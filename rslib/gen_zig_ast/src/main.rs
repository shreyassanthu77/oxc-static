use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::{Attribute, Expr, Fields, GenericArgument, Item, Lit, PathArguments, Type, UnOp};

#[derive(Debug, Clone)]
struct LayoutInfo {
    size: usize,
    align: usize,
    fields: Vec<(String, usize)>, // (field_name, byte_offset)
}

#[derive(Debug, Clone)]
struct StructDef {
    name: String,
    fields: HashMap<String, String>, // field_name -> simplified Rust type string
    field_order: Vec<String>,
    is_tuple: bool,
    tuple_types: Vec<String>,
}

#[derive(Debug, Clone)]
struct EnumVariant {
    name: String,
    discriminant: Option<u64>,
    payload: Option<String>, // None for unit variant, Some(rust_type) for tuple(1)
    is_inherit: bool,
    inherit_target: Option<String>,
}

#[derive(Debug, Clone)]
struct EnumDef {
    name: String,
    variants: Vec<EnumVariant>,
}

#[derive(Debug, Clone)]
struct BitflagsDef {
    name: String,
    repr: String, // "u8", "u16", "u32"
    bits: Vec<(u32, String)>, // (bit_index, flag_name)
}

fn find_crate_dirs(lock_path: &Path) -> HashMap<String, PathBuf> {
    let lock = fs::read_to_string(lock_path).expect("read Cargo.lock");
    let wanted = [
        "oxc_ast",
        "oxc_span",
        "oxc_syntax",
        "oxc_regular_expression",
    ];
    let mut versions: HashMap<String, String> = HashMap::new();
    let mut cur_name: Option<String> = None;
    for line in lock.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            cur_name = None;
        } else if let Some(rest) = trimmed.strip_prefix("name = \"") {
            if let Some(name) = rest.strip_suffix('"') {
                cur_name = Some(name.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("version = \"") {
            if let Some(ver) = rest.strip_suffix('"') {
                if let Some(ref name) = cur_name {
                    if wanted.contains(&name.as_str()) {
                        versions.insert(name.clone(), ver.to_string());
                    }
                }
            }
        }
    }

    let cargo_home = std::env::var("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap()).join(".cargo"));
    let reg_src = cargo_home.join("registry/src");

    let mut result = HashMap::new();
    for entry in fs::read_dir(&reg_src).expect("read registry/src").flatten() {
        let index_dir = entry.path();
        if !index_dir.is_dir() {
            continue;
        }
        for (name, ver) in &versions {
            let candidate = index_dir.join(format!("{name}-{ver}"));
            if candidate.is_dir() {
                result.insert(name.clone(), candidate);
            }
        }
    }
    for w in wanted {
        assert!(result.contains_key(w), "Could not find crate {w} in cargo registry");
    }
    result
}

fn parse_assert_layouts(
    path: &Path,
    ptr_width: &str,
    layouts: &mut BTreeMap<String, LayoutInfo>,
) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    let needle = format!("target_pointer_width = \"{ptr_width}\"");
    let mut in_block = false;
    let mut brace_depth: i32 = 0;

    for line in content.lines() {
        let t = line.trim();
        if t.contains(&needle) {
            in_block = true;
            brace_depth = 0;
            continue;
        }
        if !in_block {
            continue;
        }
        for ch in t.chars() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
                if brace_depth <= 0 {
                    in_block = false;
                }
            }
        }
        if !in_block {
            continue;
        }

        // assert!(size_of::<Foo>() == 144);
        if let Some(rest) = t.strip_prefix("assert!(size_of::<") {
            if let Some((ty, val)) = rest.split_once(">() == ") {
                let ty = clean_type_name(ty);
                let sz: usize = val.trim_end_matches(");").parse().unwrap();
                layouts.entry(ty).or_insert(LayoutInfo {
                    size: sz,
                    align: 1,
                    fields: Vec::new(),
                }).size = sz;
            }
        } else if let Some(rest) = t.strip_prefix("assert!(align_of::<") {
            if let Some((ty, val)) = rest.split_once(">() == ") {
                let ty = clean_type_name(ty);
                let al: usize = val.trim_end_matches(");").parse().unwrap();
                layouts.entry(ty).or_insert(LayoutInfo {
                    size: 0,
                    align: al,
                    fields: Vec::new(),
                }).align = al;
            }
        } else if let Some(rest) = t.strip_prefix("assert!(offset_of!(") {
            if let Some((args, val)) = rest.split_once(") == ") {
                if let Some((ty, field)) = args.split_once(", ") {
                    let ty = clean_type_name(ty);
                    let off: usize = val.trim_end_matches(");").parse().unwrap();
                    let entry = layouts.entry(ty).or_insert(LayoutInfo {
                        size: 0,
                        align: 1,
                        fields: Vec::new(),
                    });
                    entry.fields.push((field.trim().to_string(), off));
                }
            }
        }
    }
}

fn clean_type_name(ty: &str) -> String {
    let s = ty.trim();
    // Strip generics like Program<'_> -> Program
    let s = s.split('<').next().unwrap_or(s);
    // Strip module prefixes like crate::ast::Foo -> Foo
    s.rsplit("::").next().unwrap_or(s).to_string()
}

fn simplify_type(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => {
            let seg = tp.path.segments.last().unwrap();
            let ident = seg.ident.to_string();
            match &seg.arguments {
                PathArguments::None => ident,
                PathArguments::AngleBracketed(ab) => {
                    let args: Vec<String> = ab
                        .args
                        .iter()
                        .filter_map(|a| match a {
                            GenericArgument::Type(inner) => Some(simplify_type(inner)),
                            _ => None, // skip lifetimes
                        })
                        .collect();
                    if args.is_empty() {
                        ident
                    } else {
                        format!("{ident}<{}>", args.join(", "))
                    }
                }
                _ => ident,
            }
        }
        Type::Reference(tr) => {
            let inner = simplify_type(&tr.elem);
            if inner == "str" {
                "Str".to_string()
            } else {
                format!("&{inner}")
            }
        }
        Type::Tuple(tt) if tt.elems.is_empty() => "()".to_string(),
        _ => quote::quote!(#ty).to_string(),
    }
}

fn eval_discriminant(expr: &Expr) -> Option<u64> {
    match expr {
        Expr::Lit(el) => match &el.lit {
            Lit::Int(li) => li.base10_parse::<u64>().ok(),
            _ => None,
        },
        Expr::Unary(eu) if matches!(eu.op, UnOp::Neg(_)) => None,
        _ => None,
    }
}

fn has_ast_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "ast")
    })
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "generated") {
                continue;
            }
            collect_rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

fn parse_source_file(
    path: &Path,
    structs: &mut HashMap<String, StructDef>,
    enums: &mut HashMap<String, EnumDef>,
    bitflags: &mut HashMap<String, BitflagsDef>,
) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    let Ok(file) = syn::parse_file(&content) else {
        return;
    };

    for item in file.items {
        match item {
            Item::Struct(s) => {
                let name = s.ident.to_string();
                let mut fields_map = HashMap::new();
                let mut field_order = Vec::new();
                let mut is_tuple = false;
                let mut tuple_types = Vec::new();

                match s.fields {
                    Fields::Named(named) => {
                        for f in named.named {
                            let fname = f.ident.unwrap().to_string();
                            let fty = simplify_type(&f.ty);
                            fields_map.insert(fname.clone(), fty);
                            field_order.push(fname);
                        }
                    }
                    Fields::Unnamed(unnamed) => {
                        is_tuple = true;
                        for f in unnamed.unnamed {
                            tuple_types.push(simplify_type(&f.ty));
                        }
                    }
                    Fields::Unit => {}
                }

                // Prefer #[ast]-marked definitions if duplicate names exist across crates
                if !structs.contains_key(&name) || has_ast_attr(&s.attrs) {
                    structs.insert(
                        name.clone(),
                        StructDef {
                            name,
                            fields: fields_map,
                            field_order,
                            is_tuple,
                            tuple_types,
                        },
                    );
                }
            }
            Item::Enum(e) => {
                let name = e.ident.to_string();
                let mut variants = Vec::new();
                for v in e.variants {
                    let vname = v.ident.to_string();
                    if vname == "INHERIT" {
                        if let Fields::Unnamed(u) = v.fields {
                            if let Some(first) = u.unnamed.first() {
                                let target = clean_type_name(&simplify_type(&first.ty));
                                variants.push(EnumVariant {
                                    name: vname,
                                    discriminant: None,
                                    payload: None,
                                    is_inherit: true,
                                    inherit_target: Some(target),
                                });
                            }
                        }
                        continue;
                    }
                    let disc = v.discriminant.and_then(|(_, expr)| eval_discriminant(&expr));
                    let payload = match v.fields {
                        Fields::Unit => None,
                        Fields::Unnamed(u) if u.unnamed.len() == 1 => {
                            Some(simplify_type(&u.unnamed.first().unwrap().ty))
                        }
                        _ => None,
                    };
                    variants.push(EnumVariant {
                        name: vname,
                        discriminant: disc,
                        payload,
                        is_inherit: false,
                        inherit_target: None,
                    });
                }

                if !enums.contains_key(&name) || has_ast_attr(&e.attrs) {
                    enums.insert(name.clone(), EnumDef { name, variants });
                }
            }
            Item::Macro(m) => {
                if m.mac
                    .path
                    .segments
                    .last()
                    .is_some_and(|s| s.ident == "bitflags")
                {
                    parse_bitflags_macro(m.mac.tokens, bitflags);
                }
            }
            _ => {}
        }
    }
}

fn parse_bitflags_macro(tokens: TokenStream, bitflags: &mut HashMap<String, BitflagsDef>) {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < trees.len() {
        // Skip #[...] attributes (including doc comments)
        if let TokenTree::Punct(p) = &trees[i] {
            if p.as_char() == '#' {
                i += 1;
                if i < trees.len() {
                    if let TokenTree::Group(g) = &trees[i] {
                        if g.delimiter() == Delimiter::Bracket {
                            i += 1;
                        }
                    }
                }
                continue;
            }
        }
        // Look for `struct <Name> : <Repr> { ... }`
        if let TokenTree::Ident(kw) = &trees[i] {
            if kw == "struct" && i + 4 < trees.len() {
                if let (
                    TokenTree::Ident(name_id),
                    TokenTree::Punct(colon),
                    TokenTree::Ident(repr_id),
                    TokenTree::Group(body_group),
                ) = (&trees[i + 1], &trees[i + 2], &trees[i + 3], &trees[i + 4])
                {
                    if colon.as_char() == ':' && body_group.delimiter() == Delimiter::Brace {
                        let name = name_id.to_string();
                        let repr = repr_id.to_string();
                        if matches!(repr.as_str(), "u8" | "u16" | "u32" | "u64") {
                            let bits = parse_bitflags_body(body_group.stream());
                            bitflags.insert(name.clone(), BitflagsDef { name, repr, bits });
                        }
                        i += 5;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
}

fn parse_bitflags_body(tokens: TokenStream) -> Vec<(u32, String)> {
    let trees: Vec<TokenTree> = tokens.into_iter().collect();
    let mut bits: Vec<(u32, String)> = Vec::new();
    let mut i = 0;
    while i < trees.len() {
        // Skip #[...] attributes (including doc comments)
        if let TokenTree::Punct(p) = &trees[i] {
            if p.as_char() == '#' {
                i += 1;
                if i < trees.len() {
                    if let TokenTree::Group(g) = &trees[i] {
                        if g.delimiter() == Delimiter::Bracket {
                            i += 1;
                        }
                    }
                }
                continue;
            }
        }
        // Match `const <NAME> = <expr> ;`
        if let TokenTree::Ident(kw) = &trees[i] {
            if kw == "const" && i + 3 < trees.len() {
                if let (TokenTree::Ident(fname), TokenTree::Punct(eq)) = (&trees[i + 1], &trees[i + 2]) {
                    if eq.as_char() == '=' {
                        let start = i + 3;
                        let mut end = start;
                        while end < trees.len() {
                            if let TokenTree::Punct(semi) = &trees[end] {
                                if semi.as_char() == ';' {
                                    break;
                                }
                            }
                            end += 1;
                        }
                        let expr_str: String = trees[start..end]
                            .iter()
                            .map(|t| t.to_string())
                            .collect::<Vec<_>>()
                            .join(" ");
                        let expr_compact = expr_str.replace(' ', "");
                        if let Some((lhs, rhs)) = expr_compact.split_once("<<") {
                            if lhs == "1" {
                                if let Ok(bit) = rhs.parse::<u32>() {
                                    bits.push((bit, fname.to_string()));
                                }
                            }
                        } else if matches!(expr_compact.as_str(), "1" | "0x1" | "0b1") {
                            bits.push((0, fname.to_string()));
                        }
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    bits.sort_by_key(|(b, _)| *b);
    bits.dedup_by_key(|(b, _)| *b);
    bits
}

fn flatten_enum_variants(
    name: &str,
    enums: &HashMap<String, EnumDef>,
    visited: &mut HashSet<String>,
) -> Vec<EnumVariant> {
    if !visited.insert(name.to_string()) {
        return Vec::new();
    }
    let Some(def) = enums.get(name) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for v in &def.variants {
        if v.is_inherit {
            if let Some(ref target) = v.inherit_target {
                out.extend(flatten_enum_variants(target, enums, visited));
            }
        } else {
            out.push(v.clone());
        }
    }
    out
}

fn to_snake_case(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let prev_lower = i > 0 && chars[i - 1].is_lowercase();
            let next_lower = i + 1 < chars.len() && chars[i + 1].is_lowercase();
            if i > 0 && (prev_lower || (chars[i - 1].is_uppercase() && next_lower)) {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn zig_ident(s: &str) -> String {
    let s = s.strip_prefix("r#").unwrap_or(s);
    const KEYWORDS: &[&str] = &[
        "addrspace", "align", "allowzero", "and", "anyframe", "anytype", "asm", "async", "await",
        "break", "callconv", "catch", "comptime", "const", "continue", "defer", "else", "enum",
        "errdefer", "error", "export", "extern", "fn", "for", "if", "inline", "linksection",
        "noalias", "noinline", "nosuspend", "opaque", "or", "orelse", "packed", "pub", "resume",
        "return", "struct", "suspend", "switch", "test", "threadlocal", "try", "type", "union",
        "unreachable", "usingnamespace", "var", "volatile", "while",
    ];
    if KEYWORDS.contains(&s) {
        format!("@\"{s}\"")
    } else {
        s.to_string()
    }
}

fn strip_cell(ty: &str) -> &str {
    if let Some(inner) = ty.strip_prefix("Cell<").and_then(|s| s.strip_suffix('>')) {
        inner
    } else {
        ty
    }
}

/// Map a Rust type string to its Zig C-ABI type.
/// `field_slot_size` is the distance to the next field (or end of struct) from assert_layouts.rs,
/// used to handle Option<T> layouts cleanly.
fn rust_to_zig_type(
    raw_ty: &str,
    layouts: &BTreeMap<String, LayoutInfo>,
    enums: &HashMap<String, EnumDef>,
    bitflags: &HashMap<String, BitflagsDef>,
    structs: &HashMap<String, StructDef>,
    field_slot_size: Option<usize>,
) -> String {
    let ty = strip_cell(raw_ty.trim());

    match ty {
        "bool" => return "bool".into(),
        "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "f64" | "f32" => {
            return ty.into();
        }
        "char" => return "u32".into(),
        "Span" => return "Span".into(),
        "Str" => return "Str".into(),
        "JSStr" => return "JSStr".into(),
        "Ident" => return "Ident".into(),
        "NodeId" | "ScopeId" | "SymbolId" | "ReferenceId" | "LabelId" | "NonMaxU32" => {
            return "Id".into();
        }
        "NonZeroU32" => return "u32".into(),
        "NodeIdCounter" => return "*u32".into(),
        _ => {}
    }

    // Box<T> / ArenaBox<T> -> *const T
    if let Some(inner) = ty
        .strip_prefix("Box<")
        .or_else(|| ty.strip_prefix("ArenaBox<"))
        .and_then(|s| s.strip_suffix('>'))
    {
        let z = rust_to_zig_type(inner, layouts, enums, bitflags, structs, None);
        return format!("*const {z}");
    }

    // Vec<T> / ArenaVec<T> -> Vec(T)
    if let Some(inner) = ty
        .strip_prefix("Vec<")
        .or_else(|| ty.strip_prefix("ArenaVec<"))
        .and_then(|s| s.strip_suffix('>'))
    {
        let z = rust_to_zig_type(inner, layouts, enums, bitflags, structs, None);
        return format!("Vec({z})");
    }

    // Option<...>
    if let Some(inner) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        // Option<Box<T>> / Option<ArenaBox<T>> -> ?*const T
        if let Some(boxed) = inner
            .strip_prefix("Box<")
            .or_else(|| inner.strip_prefix("ArenaBox<"))
            .and_then(|s| s.strip_suffix('>'))
        {
            let z = rust_to_zig_type(boxed, layouts, enums, bitflags, structs, None);
            return format!("?*const {z}");
        }
        // Option<Str> -> OptStr (ptr == null means none)
        if inner == "Str" {
            return "OptStr".into();
        }
        // Option<JSStr> -> OptJSStr (ptr == null means none)
        if inner == "JSStr" {
            return "OptJSStr".into();
        }
        // Option<Ident> -> OptIdent (16 bytes, ptr == null means none)
        if inner == "Ident" {
            return "OptIdent".into();
        }
        // Option<Vec<T>> -> OptVec(T) (24 bytes, ptr == null means none)
        if let Some(vec_inner) = inner
            .strip_prefix("Vec<")
            .or_else(|| inner.strip_prefix("ArenaVec<"))
            .and_then(|s| s.strip_suffix('>'))
        {
            let z = rust_to_zig_type(vec_inner, layouts, enums, bitflags, structs, None);
            return format!("OptVec({z})");
        }
        // Option<ScopeId/SymbolId/ReferenceId/LabelId/NodeId/NonMaxU32> -> OptId (u32, XOR-encoded)
        if matches!(
            inner,
            "ScopeId" | "SymbolId" | "ReferenceId" | "LabelId" | "NodeId" | "NonMaxU32"
        ) {
            return "OptId".into();
        }
        // Option<NonZeroU32> -> u32 (0 = None, otherwise raw value)
        if inner == "NonZeroU32" {
            return "u32".into();
        }
        // Option<u64> -> OptU64 (16 bytes: tag + val)
        if inner == "u64" {
            return "OptU64".into();
        }
        // Option<u32> -> OptU32 (8 bytes: tag + val)
        if inner == "u32" {
            return "OptU32".into();
        }
        // Option<u8> -> OptU8 (2 bytes)
        if inner == "u8" {
            return "OptU8".into();
        }
        // Option<bool> -> u8 (0 = false, 1 = true, 2 = none)
        if inner == "bool" {
            return "OptBool".into();
        }
        // Option<Span> -> OptSpan (12 bytes)
        if inner == "Span" {
            return "OptSpan".into();
        }
        // Option<Enum> where Enum is in layouts
        if let Some(e) = enums.get(inner) {
            let is_fieldless = e.variants.iter().all(|v| v.payload.is_none() && !v.is_inherit);
            if is_fieldless {
                // Niche-optimized 1-byte optional enum
                return format!("OptEnum({inner})");
            } else {
                // Tagged union enum (16 bytes) -> Option<TaggedUnion> is STILL 16 bytes (niche on tag byte!)
                return format!("OptUnion({inner})");
            }
        }
        // Option<Struct>
        if let Some(li) = layouts.get(inner) {
            // Check if niche-optimized (slot_size < li.size + li.align) or tagged
            if let Some(slot) = field_slot_size {
                if slot < li.size + li.align {
                    // Niche-optimized! Same size & align as inner struct!
                    return match inner {
                        "LabelIdentifier" | "BindingIdentifier" | "NameSpan" => {
                            format!("OptPtrNiche({inner}, \"name\")")
                        }
                        "Hashbang" => format!("OptPtrNiche({inner}, \"value\")"),
                        "CatchParameter" => format!("OptUnionNiche({inner}, \"pattern\")"),
                        "ClassHeritage" => format!("OptUnionNiche({inner}, \"expression\")"),
                        _ => inner.into(),
                    };
                }
            } else {
                return inner.into();
            }
            // Tagged Option<Struct> (no niche): align-padded tag + value
            return format!("OptTagged({inner})");
        }
    }

    if let Some(bf) = bitflags.get(ty) {
        return bf.name.clone();
    }

    if layouts.contains_key(ty) || enums.contains_key(ty) || structs.contains_key(ty) {
        return ty.into();
    }

    // Fallback: check if it's a known newtype struct
    format!("u32 /* UNKNOWN: {ty} */")
}

fn main() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let lock_path = repo_root.join("rslib/Cargo.lock");
    let crate_dirs = find_crate_dirs(&lock_path);

    let mut layouts: BTreeMap<String, LayoutInfo> = BTreeMap::new();
    let mut layouts_32: BTreeMap<String, LayoutInfo> = BTreeMap::new();
    let mut structs: HashMap<String, StructDef> = HashMap::new();
    let mut enums: HashMap<String, EnumDef> = HashMap::new();
    let mut bitflags: HashMap<String, BitflagsDef> = HashMap::new();

    for crate_name in ["oxc_span", "oxc_syntax", "oxc_regular_expression", "oxc_ast"] {
        let dir = &crate_dirs[crate_name];
        let assert_path = dir.join("src/generated/assert_layouts.rs");
        parse_assert_layouts(&assert_path, "64", &mut layouts);
        parse_assert_layouts(&assert_path, "32", &mut layouts_32);
        let mut rs_files = Vec::new();
        collect_rs_files(&dir.join("src"), &mut rs_files);
        for f in rs_files {
            parse_source_file(&f, &mut structs, &mut enums, &mut bitflags);
        }
    }

    // Remove non-AST helper types that shouldn't be emitted or have special handling
    for skip in ["Span", "AstKind", "AstType", "ContentEq"] {
        layouts.remove(skip);
        layouts_32.remove(skip);
    }

    // Verify field order matches between 64-bit and 32-bit layouts
    for (name, l64) in &layouts {
        if let Some(l32) = layouts_32.get(name) {
            let mut f64 = l64.fields.clone();
            let mut f32 = l32.fields.clone();
            f64.sort_by_key(|(_, off)| *off);
            f32.sort_by_key(|(_, off)| *off);
            let n64: Vec<&str> = f64.iter().map(|(n, _)| n.as_str()).collect();
            let n32: Vec<&str> = f32.iter().map(|(n, _)| n.as_str()).collect();
            if n64 != n32 {
                eprintln!("WARNING: field order differs 64 vs 32 for {name}: {n64:?} vs {n32:?}");
            }
        }
    }

    eprintln!(
        "Loaded {} layout specs, {} structs, {} enums, {} bitflags",
        layouts.len(),
        structs.len(),
        enums.len(),
        bitflags.len()
    );

    let mut out = String::new();
    out.push_str(
        r#"// Auto-generated by rslib/gen_zig_ast from oxc_ast/oxc_span/oxc_syntax/oxc_regular_expression.
// DO NOT EDIT DIRECTLY.

const std = @import("std");

pub const Span = if (@sizeOf(usize) == 8) extern struct {
    start: u32 align(8),
    end: u32,

    pub fn text(self: Span, source: []const u8) []const u8 {
        return source[self.start..self.end];
    }
} else extern struct {
    start: u32,
    end: u32,

    pub fn text(self: Span, source: []const u8) []const u8 {
        return source[self.start..self.end];
    }
};

pub const OptSpan = extern struct {
    tag: u8,
    span: Span,

    pub fn get(self: OptSpan) ?Span {
        if (self.tag == 0) return null;
        return self.span;
    }
};

pub const Str = extern struct {
    ptr: [*]const u8,
    len: usize,

    pub fn slice(self: Str) []const u8 {
        if (self.len == 0) return &.{};
        return self.ptr[0..self.len];
    }
};

pub const OptStr = extern struct {
    ptr: ?[*]const u8,
    len: usize,

    pub fn slice(self: OptStr) ?[]const u8 {
        const p = self.ptr orelse return null;
        if (self.len == 0) return &.{};
        return p[0..self.len];
    }
};

pub const JSStr = if (@sizeOf(usize) == 8) extern struct {
    ptr: [*]const u8,
    /// Lower 32 bits = length, upper 32 bits = lone surrogate flag.
    len_and_flags: u64,

    pub fn len(self: JSStr) u32 {
        return @truncate(self.len_and_flags);
    }

    pub fn hasLoneSurrogate(self: JSStr) bool {
        return (self.len_and_flags >> 32) != 0;
    }

    pub fn slice(self: JSStr) []const u8 {
        const n = self.len();
        if (n == 0) return &.{};
        return self.ptr[0..n];
    }
} else extern struct {
    ptr: [*]const u8,
    len: u32,
    flags: u32,

    pub fn hasLoneSurrogate(self: JSStr) bool {
        return self.flags != 0;
    }

    pub fn slice(self: JSStr) []const u8 {
        if (self.len == 0) return &.{};
        return self.ptr[0..self.len];
    }
};

pub const OptJSStr = if (@sizeOf(usize) == 8) extern struct {
    ptr: ?[*]const u8,
    len_and_flags: u64,

    pub fn get(self: OptJSStr) ?JSStr {
        const ptr = self.ptr orelse return null;
        return .{ .ptr = ptr, .len_and_flags = self.len_and_flags };
    }

    pub fn slice(self: OptJSStr) ?[]const u8 {
        const js = self.get() orelse return null;
        return js.slice();
    }
} else extern struct {
    ptr: ?[*]const u8,
    len: u32,
    flags: u32,

    pub fn get(self: OptJSStr) ?JSStr {
        const ptr = self.ptr orelse return null;
        return .{ .ptr = ptr, .len = self.len, .flags = self.flags };
    }

    pub fn slice(self: OptJSStr) ?[]const u8 {
        const js = self.get() orelse return null;
        return js.slice();
    }
};

pub const Ident = if (@sizeOf(usize) == 8) extern struct {
    ptr: [*]const u8,
    len_and_hash: u64,

    pub fn slice(self: Ident) []const u8 {
        const len: usize = @as(u32, @truncate(self.len_and_hash));
        if (len == 0) return &.{};
        return self.ptr[0..len];
    }
} else extern struct {
    ptr: [*]const u8,
    len: u32,
    hash: u32,

    pub fn slice(self: Ident) []const u8 {
        if (self.len == 0) return &.{};
        return self.ptr[0..self.len];
    }
};

pub const OptIdent = if (@sizeOf(usize) == 8) extern struct {
    ptr: ?[*]const u8,
    len_and_hash: u64,

    pub fn slice(self: OptIdent) ?[]const u8 {
        const p = self.ptr orelse return null;
        const len: usize = @as(u32, @truncate(self.len_and_hash));
        if (len == 0) return &.{};
        return p[0..len];
    }
} else extern struct {
    ptr: ?[*]const u8,
    len: u32,
    hash: u32,

    pub fn slice(self: OptIdent) ?[]const u8 {
        const p = self.ptr orelse return null;
        if (self.len == 0) return &.{};
        return p[0..self.len];
    }
};

pub fn Vec(comptime T: type) type {
    return extern struct {
        ptr: [*]const T,
        len: u32,
        cap: u32,
        alloc: *const anyopaque,

        pub fn slice(self: @This()) []const T {
            if (self.len == 0) return &.{};
            return self.ptr[0..self.len];
        }
    };
}

pub fn OptVec(comptime T: type) type {
    return extern struct {
        ptr: ?[*]const T,
        len: u32,
        cap: u32,
        alloc: ?*const anyopaque,

        pub fn slice(self: @This()) ?[]const T {
            const p = self.ptr orelse return null;
            if (self.len == 0) return &.{};
            return p[0..self.len];
        }
    };
}

pub const Id = extern struct {
    raw: u32,

    /// Decodes Rust `NonMaxU32` (`raw ^ u32::MAX`).
    pub fn get(self: Id) u32 {
        return self.raw ^ std.math.maxInt(u32);
    }
};

pub const OptId = extern struct {
    raw: u32,

    /// Decodes Rust `Option<NonMaxU32>` (`0` = null, otherwise `raw ^ u32::MAX`).
    pub fn get(self: OptId) ?u32 {
        if (self.raw == 0) return null;
        return self.raw ^ std.math.maxInt(u32);
    }
};

pub const OptU64 = extern struct {
    tag: u8,
    value: u64,

    pub fn get(self: OptU64) ?u64 {
        if (self.tag == 0) return null;
        return self.value;
    }
};

pub const OptU32 = extern struct {
    tag: u8,
    value: u32,

    pub fn get(self: OptU32) ?u32 {
        if (self.tag == 0) return null;
        return self.value;
    }
};

pub const OptU8 = extern struct {
    tag: u8,
    value: u8,

    pub fn get(self: OptU8) ?u8 {
        if (self.tag == 0) return null;
        return self.value;
    }
};

pub const OptBool = enum(u8) {
    false_val = 0,
    true_val = 1,
    none = 2,

    pub fn get(self: OptBool) ?bool {
        return switch (self) {
            .false_val => false,
            .true_val => true,
            .none => null,
        };
    }
};

pub fn OptTagged(comptime T: type) type {
    return extern struct {
        tag: u8,
        value: T,

        pub fn get(self: *const @This()) ?*const T {
            if (self.tag == 0) return null;
            return &self.value;
        }
    };
}

pub fn OptEnum(comptime T: type) type {
    const Backing = @typeInfo(T).@"enum".tag_type;
    return extern struct {
        raw: Backing,

        pub fn get(self: @This()) ?T {
            const vals = @typeInfo(T).@"enum".field_values;
            inline for (vals) |v| {
                if (self.raw == v) return @fromBackingInt(self.raw);
            }
            return null;
        }
    };
}

pub fn OptUnion(comptime T: type) type {
    return extern struct {
        inner: T,

        pub fn unpack(self: *const @This()) ?T.Unpacked {
            return self.inner.unpackOpt();
        }

        pub fn get(self: *const @This()) ?*const T {
            if (self.inner.unpackOpt() == null) return null;
            return &self.inner;
        }
    };
}

/// Niche-optimized Option<Struct> where `ptr_field` (Str/Ident) has ptr == 0 for None.
pub fn OptPtrNiche(comptime T: type, comptime ptr_field: []const u8) type {
    return extern struct {
        raw: [@sizeOf(T)]u8 align(@alignOf(T)),

        pub fn get(self: *const @This()) ?*const T {
            const off = @offsetOf(T, ptr_field);
            const ptr_val = std.mem.bytesToValue(usize, self.raw[off .. off + @sizeOf(usize)]);
            if (ptr_val == 0) return null;
            return @ptrCast(&self.raw);
        }
    };
}

/// Niche-optimized Option<Struct> where `union_field` (tagged union) has an out-of-range tag for None.
pub fn OptUnionNiche(comptime T: type, comptime union_field: []const u8) type {
    return extern struct {
        raw: [@sizeOf(T)]u8 align(@alignOf(T)),

        pub fn get(self: *const @This()) ?*const T {
            const val: *const T = @ptrCast(&self.raw);
            if (@field(val, union_field).unpackOpt() == null) return null;
            return val;
        }
    };
}

"#,
    );

    // Emit bitflags as Zig packed structs
    let mut bf_names: Vec<&String> = bitflags.keys().collect();
    bf_names.sort();
    for name in bf_names {
        let bf = &bitflags[name];
        let total_bits: u32 = match bf.repr.as_str() {
            "u8" => 8,
            "u16" => 16,
            "u32" => 32,
            "u64" => 64,
            _ => 8,
        };
        if bf.bits.is_empty() {
            out.push_str(&format!("pub const {} = {};\n\n", bf.name, bf.repr));
            continue;
        }
        out.push_str(&format!("pub const {} = packed struct({}) {{\n", bf.name, bf.repr));
        let mut cursor: u32 = 0;
        let mut pad_idx: u32 = 0;
        for (bit, fname) in &bf.bits {
            if *bit >= total_bits {
                continue;
            }
            if *bit > cursor {
                let gap = *bit - cursor;
                out.push_str(&format!("    _pad{pad_idx}: u{gap} = 0,\n"));
                pad_idx += 1;
            }
            let zname = zig_ident(&to_snake_case(fname));
            out.push_str(&format!("    {zname}: bool = false,\n"));
            cursor = *bit + 1;
        }
        if cursor < total_bits {
            let rem = total_bits - cursor;
            out.push_str(&format!("    _pad{pad_idx}: u{rem} = 0,\n"));
        }
        out.push_str("};\n\n");
    }

    // Track which types we actually emitted so we can emit comptime layout assertions for all of them
    let mut emitted_types: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    for (name, layout) in &layouts {
        if bitflags.contains_key(name) {
            continue;
        }

        if let Some(edef) = enums.get(name) {
            let mut visited = HashSet::new();
            let variants = flatten_enum_variants(name, &enums, &mut visited);
            let is_fieldless = variants.iter().all(|v| v.payload.is_none());

            if is_fieldless {
                let backing = match layout.size {
                    1 => "u8",
                    2 => "u16",
                    4 => "u32",
                    _ => "u8",
                };
                out.push_str(&format!("pub const {name} = enum({backing}) {{\n"));
                let mut next_disc: u64 = 0;
                for v in &variants {
                    let d = v.discriminant.unwrap_or(next_disc);
                    next_disc = d + 1;
                    let vname = zig_ident(&to_snake_case(&v.name));
                    out.push_str(&format!("    {vname} = {d},\n"));
                }
                out.push_str("};\n\n");
                emitted_types.push(name.clone());
            } else {
                // Tagged union enum (#[repr(C, u8)])
                out.push_str(&format!("pub const {name} = extern struct {{\n"));
                out.push_str("    tag: Tag,\n");
                out.push_str("    payload: Payload,\n\n");

                out.push_str("    pub const Tag = enum(u8) {\n");
                let mut next_disc: u64 = 0;
                let mut resolved_variants: Vec<(String, u64, Option<String>)> = Vec::new();
                for v in &variants {
                    let d = v.discriminant.unwrap_or(next_disc);
                    next_disc = d + 1;
                    let vname = zig_ident(&to_snake_case(&v.name));
                    out.push_str(&format!("        {vname} = {d},\n"));
                    let zig_payload = v.payload.as_ref().map(|p| {
                        rust_to_zig_type(p, &layouts, &enums, &bitflags, &structs, None)
                    });
                    resolved_variants.push((vname, d, zig_payload));
                }
                out.push_str("        _,\n");
                out.push_str("    };\n\n");

                out.push_str("    pub const Payload = extern union {\n");
                let mut has_any_payload = false;
                for (vname, _, zpay) in &resolved_variants {
                    if let Some(zp) = zpay {
                        out.push_str(&format!("        {vname}: {zp},\n"));
                        has_any_payload = true;
                    }
                }
                if !has_any_payload {
                    out.push_str("        _empty: u8,\n");
                }
                out.push_str("    };\n\n");

                // Unpacked Zig tagged union for ergonomic `switch (node.unpack())`
                out.push_str("    pub const Unpacked = union(enum) {\n");
                for (vname, _, zpay) in &resolved_variants {
                    if let Some(zp) = zpay {
                        out.push_str(&format!("        {vname}: {zp},\n"));
                    } else {
                        out.push_str(&format!("        {vname},\n"));
                    }
                }
                out.push_str("    };\n\n");

                out.push_str("    pub fn unpack(self: *const @This()) Unpacked {\n");
                out.push_str("        return self.unpackOpt() orelse unreachable;\n");
                out.push_str("    }\n\n");

                out.push_str("    pub fn unpackOpt(self: *const @This()) ?Unpacked {\n");
                out.push_str("        return switch (self.tag) {\n");
                for (vname, _, zpay) in &resolved_variants {
                    if zpay.is_some() {
                        out.push_str(&format!(
                            "            .{vname} => .{{ .{vname} = self.payload.{vname} }},\n"
                        ));
                    } else {
                        out.push_str(&format!("            .{vname} => .{vname},\n"));
                    }
                }
                out.push_str("            _ => null,\n");
                out.push_str("        };\n");
                out.push_str("    }\n");

                out.push_str("};\n\n");
                emitted_types.push(name.clone());
            }
        } else if let Some(sdef) = structs.get(name) {
            if sdef.is_tuple {
                if sdef.tuple_types.len() == 1 {
                    let inner = rust_to_zig_type(
                        &sdef.tuple_types[0],
                        &layouts,
                        &enums,
                        &bitflags,
                        &structs,
                        Some(layout.size),
                    );
                    out.push_str(&format!("pub const {name} = extern struct {{\n"));
                    out.push_str(&format!("    value: {inner},\n"));
                    out.push_str("};\n\n");
                    emitted_types.push(name.clone());
                } else {
                    skipped.push(name.clone());
                }
                continue;
            }

            if layout.fields.is_empty() && !sdef.fields.is_empty() {
                skipped.push(name.clone());
                continue;
            }

            // Sort fields by byte offset from assert_layouts.rs
            let mut sorted_fields = layout.fields.clone();
            sorted_fields.sort_by_key(|(_, off)| *off);

            out.push_str(&format!("pub const {name} = extern struct {{\n"));
            for (idx, (fname, off)) in sorted_fields.iter().enumerate() {
                let next_off = if idx + 1 < sorted_fields.len() {
                    sorted_fields[idx + 1].1
                } else {
                    layout.size
                };
                let slot_size = next_off.saturating_sub(*off);
                let Some(rust_ty) = sdef.fields.get(fname) else {
                    out.push_str(&format!("    // MISSING FIELD IN RUST SRC: {fname} @ {off}\n"));
                    continue;
                };
                let zig_ty = rust_to_zig_type(
                    rust_ty,
                    &layouts,
                    &enums,
                    &bitflags,
                    &structs,
                    Some(slot_size),
                );
                let zname = zig_ident(fname);
                out.push_str(&format!("    {zname}: {zig_ty},\n"));
            }
            out.push_str("};\n\n");
            emitted_types.push(name.clone());
        } else {
            skipped.push(name.clone());
        }
    }

    if !skipped.is_empty() {
        eprintln!("Skipped {} types: {:?}", skipped.len(), skipped);
    }

    let oxc_dir = repo_root.join("src/lib/oxc");
    let out_path = oxc_dir.join("ast.zig");
    fs::write(&out_path, out).expect("write ast.zig");

    // Emit comptime layout assertions to a sibling test file so normal builds stay lazy & fast
    let mut layout_test = String::new();
    layout_test.push_str(
        "// Auto-generated by rslib/gen_zig_ast. DO NOT EDIT DIRECTLY.\n\nconst ast = @import(\"ast.zig\");\n\ntest \"AST layout assertions\" {\n    comptime {\n        if (@sizeOf(usize) == 8) {\n",
    );
    for name in &emitted_types {
        let layout = &layouts[name];
        layout_test.push_str(&format!(
            "            if (@sizeOf(ast.{name}) != {}) @compileError(\"{name} size mismatch\");\n",
            layout.size
        ));
        layout_test.push_str(&format!(
            "            if (@alignOf(ast.{name}) != {}) @compileError(\"{name} align mismatch\");\n",
            layout.align
        ));
        for (fname, off) in &layout.fields {
            let zname = zig_ident(fname);
            let field_str = zname.trim_start_matches("@\"").trim_end_matches('"');
            layout_test.push_str(&format!(
                "            if (@offsetOf(ast.{name}, \"{field_str}\") != {off}) @compileError(\"{name}.{field_str} offset mismatch\");\n"
            ));
        }
    }
    layout_test.push_str("        } else if (@sizeOf(usize) == 4 and @alignOf(u64) == 8) {\n");
    for name in &emitted_types {
        let Some(layout) = layouts_32.get(name) else {
            continue;
        };
        layout_test.push_str(&format!(
            "            if (@sizeOf(ast.{name}) != {}) @compileError(\"{name} 32-bit size mismatch\");\n",
            layout.size
        ));
        layout_test.push_str(&format!(
            "            if (@alignOf(ast.{name}) != {}) @compileError(\"{name} 32-bit align mismatch\");\n",
            layout.align
        ));
        for (fname, off) in &layout.fields {
            let zname = zig_ident(fname);
            let field_str = zname.trim_start_matches("@\"").trim_end_matches('"');
            layout_test.push_str(&format!(
                "            if (@offsetOf(ast.{name}, \"{field_str}\") != {off}) @compileError(\"{name}.{field_str} 32-bit offset mismatch\");\n"
            ));
        }
    }
    layout_test.push_str("        }\n    }\n}\n");

    let layout_test_path = oxc_dir.join("ast_layout_test.zig");
    fs::write(&layout_test_path, layout_test).expect("write ast_layout_test.zig");

    let c_header_path = repo_root.join("include/oxc_parser.h");
    fs::create_dir_all(c_header_path.parent().unwrap()).expect("mkdir include");
    let c_header = emit_c_header(&emitted_types, &layouts, &layouts_32, &structs, &enums, &bitflags);
    fs::write(&c_header_path, c_header).expect("write include/oxc_parser.h");

    eprintln!(
        "Wrote {}, {}, and {} ({} types)",
        out_path.display(),
        layout_test_path.display(),
        c_header_path.display(),
        emitted_types.len()
    );
}

fn c_ident(s: &str) -> String {
    let s = s.strip_prefix("r#").unwrap_or(s);
    const C_KEYWORDS: &[&str] = &[
        "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
        "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
        "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
        "union", "unsigned", "void", "volatile", "while", "bool", "true", "false", "typeof", "asm",
        // C++ keywords too so header works in C++
        "class", "namespace", "template", "typename", "operator", "new", "delete", "try", "catch",
        "throw", "export", "import", "public", "private", "protected", "virtual", "override",
        "final", "explicit", "friend", "mutable", "nullptr", "this", "using", "and", "or", "not",
        "xor", "bitand", "bitor", "compl",
    ];
    if C_KEYWORDS.contains(&s) {
        format!("{s}_")
    } else {
        s.to_string()
    }
}

fn rust_to_c_type(
    raw_ty: &str,
    layouts: &BTreeMap<String, LayoutInfo>,
    enums: &HashMap<String, EnumDef>,
    bitflags: &HashMap<String, BitflagsDef>,
    structs: &HashMap<String, StructDef>,
    field_slot_size: Option<usize>,
    value_deps: &mut Vec<String>,
) -> String {
    let ty = strip_cell(raw_ty.trim());

    match ty {
        "bool" => return "bool".into(),
        "u8" => return "uint8_t".into(),
        "u16" => return "uint16_t".into(),
        "u32" | "char" | "NodeId" | "ScopeId" | "SymbolId" | "ReferenceId" | "LabelId"
        | "NonZeroU32" | "NonMaxU32" => return "uint32_t".into(),
        "u64" => return "uint64_t".into(),
        "usize" => return "size_t".into(),
        "i8" => return "int8_t".into(),
        "i16" => return "int16_t".into(),
        "i32" => return "int32_t".into(),
        "i64" => return "int64_t".into(),
        "f32" => return "float".into(),
        "f64" => return "double".into(),
        "Span" => return "OxcSpan".into(),
        "Str" => return "OxcStr".into(),
        "JSStr" => return "OxcJSStr".into(),
        "Ident" => return "OxcIdent".into(),
        "NodeIdCounter" => return "uint32_t *".into(),
        _ => {}
    }

    // Box<T> / ArenaBox<T> -> const OxcT *
    if let Some(inner) = ty
        .strip_prefix("Box<")
        .or_else(|| ty.strip_prefix("ArenaBox<"))
        .and_then(|s| s.strip_suffix('>'))
    {
        let mut dummy = Vec::new();
        let ct = rust_to_c_type(inner, layouts, enums, bitflags, structs, None, &mut dummy);
        return format!("const {ct} *");
    }

    // Vec<T> / ArenaVec<T> -> inline typed struct
    if let Some(inner) = ty
        .strip_prefix("Vec<")
        .or_else(|| ty.strip_prefix("ArenaVec<"))
        .and_then(|s| s.strip_suffix('>'))
    {
        let mut dummy = Vec::new();
        let ct = rust_to_c_type(inner, layouts, enums, bitflags, structs, None, &mut dummy);
        return format!("struct {{ const {ct} *ptr; uint32_t len; uint32_t cap; const void *alloc; }}");
    }

    // Option<...>
    if let Some(inner) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        if let Some(boxed) = inner
            .strip_prefix("Box<")
            .or_else(|| inner.strip_prefix("ArenaBox<"))
            .and_then(|s| s.strip_suffix('>'))
        {
            let mut dummy = Vec::new();
            let ct = rust_to_c_type(boxed, layouts, enums, bitflags, structs, None, &mut dummy);
            return format!("const {ct} *");
        }
        if inner == "Str" {
            return "OxcStr".into();
        }
        if inner == "JSStr" {
            return "OxcOptJSStr".into();
        }
        if inner == "Ident" {
            return "OxcIdent".into();
        }
        if let Some(vec_inner) = inner
            .strip_prefix("Vec<")
            .or_else(|| inner.strip_prefix("ArenaVec<"))
            .and_then(|s| s.strip_suffix('>'))
        {
            let mut dummy = Vec::new();
            let ct = rust_to_c_type(vec_inner, layouts, enums, bitflags, structs, None, &mut dummy);
            return format!("struct {{ const {ct} *ptr; uint32_t len; uint32_t cap; const void *alloc; }}");
        }
        if matches!(
            inner,
            "ScopeId" | "SymbolId" | "ReferenceId" | "LabelId" | "NodeId" | "NonZeroU32" | "NonMaxU32"
        ) {
            return "uint32_t".into();
        }
        if inner == "u64" {
            return "OxcOptU64".into();
        }
        if inner == "u32" {
            return "OxcOptU32".into();
        }
        if inner == "u8" {
            return "OxcOptU8".into();
        }
        if inner == "bool" {
            return "uint8_t".into();
        }
        if inner == "Span" {
            return "OxcOptSpan".into();
        }
        if let Some(e) = enums.get(inner) {
            let is_fieldless = e.variants.iter().all(|v| v.payload.is_none() && !v.is_inherit);
            if is_fieldless {
                return "uint8_t".into();
            } else {
                value_deps.push(inner.to_string());
                return format!("Oxc{inner}");
            }
        }
        if let Some(li) = layouts.get(inner) {
            value_deps.push(inner.to_string());
            if let Some(slot) = field_slot_size {
                if slot < li.size + li.align {
                    return format!("Oxc{inner}");
                }
            } else {
                return format!("Oxc{inner}");
            }
            return format!("struct {{ uint8_t tag; Oxc{inner} value; }}");
        }
    }

    if let Some(bf) = bitflags.get(ty) {
        return format!("Oxc{}", bf.name);
    }

    if layouts.contains_key(ty) || enums.contains_key(ty) || structs.contains_key(ty) {
        value_deps.push(ty.to_string());
        return format!("Oxc{ty}");
    }

    format!("uint32_t /* UNKNOWN: {ty} */")
}

fn emit_c_header(
    emitted_types: &[String],
    layouts: &BTreeMap<String, LayoutInfo>,
    layouts_32: &BTreeMap<String, LayoutInfo>,
    structs: &HashMap<String, StructDef>,
    enums: &HashMap<String, EnumDef>,
    bitflags: &HashMap<String, BitflagsDef>,
) -> String {
    let mut out = String::new();
    out.push_str(
        r#"/* Auto-generated by rslib/gen_zig_ast. DO NOT EDIT DIRECTLY. */
#ifndef OXC_PARSER_H
#define OXC_PARSER_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if (defined(__cplusplus) && __cplusplus >= 201103L) || (defined(__STDC_VERSION__) && __STDC_VERSION__ >= 202311L)
#define OXC_ENUM_BEGIN(Name, Underlying) typedef enum Name : Underlying
#define OXC_ENUM_END(Name) Name
#elif (defined(__GNUC__) || defined(__clang__)) && !defined(_MSC_VER)
#define OXC_ENUM_BEGIN(Name, Underlying) typedef enum __attribute__((packed)) Name
#define OXC_ENUM_END(Name) Name
#else
#define OXC_ENUM_BEGIN(Name, Underlying) typedef Underlying Name; enum Name##Enum
#define OXC_ENUM_END(Name)
#endif

/* --- Core primitive types --- */

#if UINTPTR_MAX == UINT32_MAX
#define OXC_32BIT 1
#endif

typedef struct OxcSpan {
#if !defined(OXC_32BIT)
#if (defined(__cplusplus) && __cplusplus >= 201103L) || (defined(__STDC_VERSION__) && __STDC_VERSION__ >= 202311L)
    alignas(8) uint32_t start;
#elif defined(_MSC_VER)
    __declspec(align(8)) uint32_t start;
#else
    _Alignas(8) uint32_t start;
#endif
#else
    uint32_t start;
#endif
    uint32_t end;
} OxcSpan;

typedef struct OxcOptSpan {
    uint8_t tag;
    OxcSpan span;
} OxcOptSpan;

typedef struct OxcStr {
    const uint8_t *ptr; /* NULL when Option<Str> is None */
    size_t len;
} OxcStr;

typedef struct OxcJSStr {
    const uint8_t *ptr;
#if defined(OXC_32BIT)
    uint32_t len;
    uint32_t flags;
#else
    uint64_t len_and_flags; /* lower 32 bits = length, upper 32 bits = lone surrogate flag */
#endif
} OxcJSStr;

typedef struct OxcOptJSStr {
    const uint8_t *ptr; /* NULL when Option<JSStr> is None */
#if defined(OXC_32BIT)
    uint32_t len;
    uint32_t flags;
#else
    uint64_t len_and_flags;
#endif
} OxcOptJSStr;

static inline bool oxc_opt_js_str_is_some(OxcOptJSStr s) {
    return s.ptr != NULL;
}

typedef struct OxcIdent {
    const uint8_t *ptr; /* NULL when Option<Ident> is None */
#if defined(OXC_32BIT)
    uint32_t len;
    uint32_t hash;
#else
    uint64_t len_and_hash; /* lower 32 bits = byte length */
#endif
} OxcIdent;

static inline uint32_t oxc_ident_len(OxcIdent id) {
#if defined(OXC_32BIT)
    return id.len;
#else
    return (uint32_t)(id.len_and_hash & 0xFFFFFFFFu);
#endif
}

/* Decode Rust NonMaxU32 (NodeId / ScopeId / SymbolId / ReferenceId / LabelId). */
static inline uint32_t oxc_id_decode(uint32_t raw) {
    return raw ^ UINT32_MAX;
}

/* Decode Rust Option<NonMaxU32>: returns UINT32_MAX when None, otherwise the index. */
static inline uint32_t oxc_opt_id_decode(uint32_t raw) {
    return raw == 0 ? UINT32_MAX : (raw ^ UINT32_MAX);
}

typedef struct OxcOptU64 {
    uint8_t tag;
    uint64_t value;
} OxcOptU64;

typedef struct OxcOptU32 {
    uint8_t tag;
    uint32_t value;
} OxcOptU32;

typedef struct OxcOptU8 {
    uint8_t tag;
    uint8_t value;
} OxcOptU8;

/* --- Bitflags --- */

"#,
    );

    let mut bf_names: Vec<&String> = bitflags.keys().collect();
    bf_names.sort();
    for name in bf_names {
        let bf = &bitflags[name];
        let c_repr = match bf.repr.as_str() {
            "u8" => "uint8_t",
            "u16" => "uint16_t",
            "u32" => "uint32_t",
            "u64" => "uint64_t",
            _ => "uint8_t",
        };
        out.push_str(&format!("typedef {c_repr} Oxc{};\n", bf.name));
        let prefix = to_snake_case(&bf.name).to_ascii_uppercase();
        for (bit, fname) in &bf.bits {
            let cname = to_snake_case(fname).to_ascii_uppercase();
            out.push_str(&format!("#define OXC_{prefix}_{cname} (({c_repr})(1u << {bit}))\n"));
        }
        out.push('\n');
    }

    // Forward declarations for all structs and tagged unions
    out.push_str("/* --- Forward declarations --- */\n\n");
    let emitted_set: HashSet<&String> = emitted_types.iter().collect();
    for name in emitted_types {
        if let Some(edef) = enums.get(name) {
            let mut visited = HashSet::new();
            let variants = flatten_enum_variants(name, enums, &mut visited);
            let is_fieldless = variants.iter().all(|v| v.payload.is_none());
            if !is_fieldless {
                out.push_str(&format!("typedef struct Oxc{name} Oxc{name};\n"));
            }
            let _ = edef;
        } else {
            out.push_str(&format!("typedef struct Oxc{name} Oxc{name};\n"));
        }
    }
    out.push('\n');

    // Emit all fieldless enums first (no dependencies)
    out.push_str("/* --- Fieldless enums --- */\n\n");
    for name in emitted_types {
        if enums.contains_key(name) {
            let mut visited = HashSet::new();
            let variants = flatten_enum_variants(name, enums, &mut visited);
            if variants.iter().all(|v| v.payload.is_none()) {
                let layout = &layouts[name];
                let c_repr = match layout.size {
                    1 => "uint8_t",
                    2 => "uint16_t",
                    4 => "uint32_t",
                    _ => "uint8_t",
                };
                out.push_str(&format!("OXC_ENUM_BEGIN(Oxc{name}, {c_repr}) {{\n"));
                let prefix = to_snake_case(name).to_ascii_uppercase();
                let mut next_disc: u64 = 0;
                for v in &variants {
                    let d = v.discriminant.unwrap_or(next_disc);
                    next_disc = d + 1;
                    let vname = to_snake_case(&v.name).to_ascii_uppercase();
                    out.push_str(&format!("    OXC_{prefix}_{vname} = {d},\n"));
                }
                out.push_str(&format!("}} OXC_ENUM_END(Oxc{name});\n\n"));
            }
        }
    }

    // Build body + value dependencies for every struct & tagged union
    let mut bodies: HashMap<String, String> = HashMap::new();
    let mut deps_map: HashMap<String, Vec<String>> = HashMap::new();

    for name in emitted_types {
        let layout = &layouts[name];
        let mut deps = Vec::new();

        if enums.contains_key(name) {
            let mut visited = HashSet::new();
            let variants = flatten_enum_variants(name, enums, &mut visited);
            if variants.iter().all(|v| v.payload.is_none()) {
                continue;
            }
            let mut body = String::new();
            let prefix = to_snake_case(name).to_ascii_uppercase();
            let mut next_disc: u64 = 0;
            let mut resolved: Vec<(String, u64, Option<String>)> = Vec::new();
            body.push_str(&format!("OXC_ENUM_BEGIN(Oxc{name}Tag, uint8_t) {{\n"));
            for v in &variants {
                let d = v.discriminant.unwrap_or(next_disc);
                next_disc = d + 1;
                let cname = to_snake_case(&v.name).to_ascii_uppercase();
                body.push_str(&format!("    OXC_{prefix}_{cname} = {d},\n"));
                let c_pay = v.payload.as_ref().map(|p| {
                    rust_to_c_type(p, layouts, enums, bitflags, structs, None, &mut deps)
                });
                resolved.push((c_ident(&to_snake_case(&v.name)), d, c_pay));
            }
            body.push_str(&format!("}} OXC_ENUM_END(Oxc{name}Tag);\n"));
            body.push_str(&format!("struct Oxc{name} {{\n"));
            body.push_str(&format!("    Oxc{name}Tag tag;\n"));
            body.push_str("    union {\n");
            let mut any_pay = false;
            for (vname, _, cpay) in &resolved {
                if let Some(cp) = cpay {
                    body.push_str(&format!("        {cp} {vname};\n"));
                    any_pay = true;
                }
            }
            if !any_pay {
                body.push_str("        uint8_t _empty;\n");
            }
            body.push_str("    } payload;\n");
            body.push_str("};\n\n");
            bodies.insert(name.clone(), body);
            deps_map.insert(name.clone(), deps);
        } else if let Some(sdef) = structs.get(name) {
            let mut body = String::new();
            body.push_str(&format!("struct Oxc{name} {{\n"));
            if sdef.is_tuple && sdef.tuple_types.len() == 1 {
                let ct = rust_to_c_type(
                    &sdef.tuple_types[0],
                    layouts,
                    enums,
                    bitflags,
                    structs,
                    Some(layout.size),
                    &mut deps,
                );
                body.push_str(&format!("    {ct} value;\n"));
            } else {
                let mut sorted_fields = layout.fields.clone();
                sorted_fields.sort_by_key(|(_, off)| *off);
                for (idx, (fname, off)) in sorted_fields.iter().enumerate() {
                    let next_off = if idx + 1 < sorted_fields.len() {
                        sorted_fields[idx + 1].1
                    } else {
                        layout.size
                    };
                    let slot = next_off.saturating_sub(*off);
                    if let Some(rty) = sdef.fields.get(fname) {
                        let ct = rust_to_c_type(
                            rty,
                            layouts,
                            enums,
                            bitflags,
                            structs,
                            Some(slot),
                            &mut deps,
                        );
                        let cname = c_ident(fname);
                        body.push_str(&format!("    {ct} {cname};\n"));
                    }
                }
            }
            body.push_str("};\n\n");
            bodies.insert(name.clone(), body);
            deps_map.insert(name.clone(), deps);
        }
    }

    // Topological sort so value-embedded structs are defined before use
    let mut visited: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    fn topo_visit(
        name: &str,
        deps_map: &HashMap<String, Vec<String>>,
        bodies: &HashMap<String, String>,
        visited: &mut HashSet<String>,
        order: &mut Vec<String>,
    ) {
        if !bodies.contains_key(name) || !visited.insert(name.to_string()) {
            return;
        }
        if let Some(deps) = deps_map.get(name) {
            for d in deps {
                topo_visit(d, deps_map, bodies, visited, order);
            }
        }
        order.push(name.to_string());
    }
    for name in emitted_types {
        topo_visit(name, &deps_map, &bodies, &mut visited, &mut order);
    }

    out.push_str("/* --- AST structs & tagged unions --- */\n\n");
    for name in &order {
        out.push_str(&bodies[name]);
    }

    // FFI Parse API
    out.push_str(
        r#"/* --- Parser FFI API --- */

typedef struct OxcParseOptions {
    OxcLanguage language;
    OxcModuleKind module_kind;
    OxcLanguageVariant variant;
    bool parse_regular_expression;
    bool allow_return_outside_function;
    bool preserve_parens;
    bool allow_v8_intrinsics;
    bool enable_ident_hashes;
} OxcParseOptions;

/* Zig parser defaults: JavaScript module, parentheses preserved. */
static inline OxcParseOptions oxc_parse_options_default(void) {
    OxcParseOptions options;
    options.language = OXC_LANGUAGE_JAVA_SCRIPT;
    options.module_kind = OXC_MODULE_KIND_MODULE;
    options.variant = OXC_LANGUAGE_VARIANT_STANDARD;
    options.parse_regular_expression = false;
    options.allow_return_outside_function = false;
    options.preserve_parens = true;
    options.allow_v8_intrinsics = false;
    options.enable_ident_hashes = false;
    return options;
}

OXC_ENUM_BEGIN(OxcSeverity, uint8_t) {
    OXC_SEVERITY_WARNING = 0,
    OXC_SEVERITY_ERROR   = 1,
    OXC_SEVERITY_ADVICE  = 2,
} OXC_ENUM_END(OxcSeverity);

typedef struct OxcLabeledSpan {
    OxcSpan span;
    OxcStr label;
    bool primary;
} OxcLabeledSpan;

typedef struct OxcDiagnostic {
    OxcStr message;
    OxcStr help;
    struct { const OxcLabeledSpan *ptr; uint32_t len; uint32_t cap; const void *alloc; } labels;
    OxcSeverity severity;
} OxcDiagnostic;

typedef struct OxcModuleRecord {
    bool has_module_syntax;
    struct { const OxcImportEntry *ptr; uint32_t len; uint32_t cap; const void *alloc; } import_entries;
    struct { const OxcExportEntry *ptr; uint32_t len; uint32_t cap; const void *alloc; } local_export_entries;
    struct { const OxcExportEntry *ptr; uint32_t len; uint32_t cap; const void *alloc; } indirect_export_entries;
    struct { const OxcExportEntry *ptr; uint32_t len; uint32_t cap; const void *alloc; } star_export_entries;
    struct { const OxcDynamicImport *ptr; uint32_t len; uint32_t cap; const void *alloc; } dynamic_imports;
    struct { const OxcSpan *ptr; uint32_t len; uint32_t cap; const void *alloc; } import_metas;
} OxcModuleRecord;

typedef struct OxcParseResult {
    void *allocator;
    const OxcProgram *program;
    const OxcModuleRecord *module_record;
    const OxcDiagnostic *diagnostics_ptr;
    size_t diagnostics_len;
    bool fatal_error;
    bool is_flow_language;
} OxcParseResult;

typedef struct OxcExpressionResult {
    void *allocator;
    const OxcExpression *expression;
    const OxcDiagnostic *diagnostics_ptr;
    size_t diagnostics_len;
    bool ok;
} OxcExpressionResult;

/* Allocator hooks that the host program must provide (or define OXC_PARSER_DEFAULT_ALLOCATOR in one .c file). */
extern void *oxc_alloc(size_t size, size_t align);
extern void  oxc_dealloc(void *ptr, size_t size, size_t align);
extern void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size);

extern OxcParseResult oxc_parse(const uint8_t *source_ptr, size_t source_len, const OxcParseOptions *options);
extern OxcExpressionResult oxc_parse_expression(const uint8_t *source_ptr, size_t source_len, const OxcParseOptions *options);
extern void oxc_free(void *allocator);

#ifdef OXC_PARSER_DEFAULT_ALLOCATOR
#include <stdlib.h>
#include <string.h>

void *oxc_alloc(size_t size, size_t align) {
    if (size == 0) return NULL;
#ifdef _WIN32
    return _aligned_malloc(size, align < sizeof(void *) ? sizeof(void *) : align);
#else
    void *p = NULL;
    if (align < sizeof(void *)) align = sizeof(void *);
    if (posix_memalign(&p, align, size) != 0) return NULL;
    return p;
#endif
}

void oxc_dealloc(void *ptr, size_t size, size_t align) {
    (void)size;
    (void)align;
#ifdef _WIN32
    _aligned_free(ptr);
#else
    free(ptr);
#endif
}

void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size) {
    void *p = oxc_alloc(new_size, align);
    if (p && ptr) {
        size_t n = old_size < new_size ? old_size : new_size;
        memcpy(p, ptr, n);
    }
    oxc_dealloc(ptr, old_size, align);
    return p;
}
#endif /* OXC_PARSER_DEFAULT_ALLOCATOR */

"#,
    );

    // Emit C11 _Static_assert checks (64-bit and 32-bit with 8-byte u64 alignment)
    out.push_str("#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L\n");
    out.push_str("#if !defined(OXC_32BIT)\n");
    for name in &order {
        if !emitted_set.contains(name) {
            continue;
        }
        let layout = &layouts[name];
        out.push_str(&format!(
            "_Static_assert(sizeof(Oxc{name}) == {}, \"Oxc{name} size mismatch\");\n",
            layout.size
        ));
        for (fname, off) in &layout.fields {
            let cname = c_ident(fname);
            out.push_str(&format!(
                "_Static_assert(offsetof(Oxc{name}, {cname}) == {off}, \"Oxc{name}.{cname} offset mismatch\");\n"
            ));
        }
    }
    out.push_str("#else\n");
    for name in &order {
        if !emitted_set.contains(name) {
            continue;
        }
        let Some(layout) = layouts_32.get(name) else {
            continue;
        };
        out.push_str(&format!(
            "_Static_assert(_Alignof(uint64_t) != 8 || sizeof(Oxc{name}) == {}, \"Oxc{name} 32-bit size mismatch\");\n",
            layout.size
        ));
        for (fname, off) in &layout.fields {
            let cname = c_ident(fname);
            out.push_str(&format!(
                "_Static_assert(_Alignof(uint64_t) != 8 || offsetof(Oxc{name}, {cname}) == {off}, \"Oxc{name}.{cname} 32-bit offset mismatch\");\n"
            ));
        }
    }
    out.push_str("#endif\n");
    out.push_str("#endif\n\n");

    out.push_str("#ifdef __cplusplus\n}\n#endif\n\n#endif /* OXC_PARSER_H */\n");
    out
}
