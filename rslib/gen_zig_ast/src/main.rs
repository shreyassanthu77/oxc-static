use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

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

fn parse_assert_layouts(path: &Path, layouts: &mut BTreeMap<String, LayoutInfo>) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    let mut in_64 = false;
    let mut brace_depth: i32 = 0;

    for line in content.lines() {
        let t = line.trim();
        if t.contains("target_pointer_width = \"64\"") {
            in_64 = true;
            brace_depth = 0;
            continue;
        }
        if !in_64 {
            continue;
        }
        for ch in t.chars() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
                if brace_depth <= 0 {
                    in_64 = false;
                }
            }
        }
        if !in_64 {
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
                    let tokens = m.mac.tokens.to_string();
                    for part in tokens.split("pub struct ").skip(1) {
                        if let Some((head, body_rest)) = part.split_once('{') {
                            let body = body_rest.split('}').next().unwrap_or("");
                            if let Some((name, repr)) = head.split_once(':') {
                                let name = name.trim().to_string();
                                let repr = repr.trim().to_string();
                                if !name.is_empty()
                                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                                    && matches!(repr.as_str(), "u8" | "u16" | "u32" | "u64")
                                {
                                    let mut bits: Vec<(u32, String)> = Vec::new();
                                    for stmt in body.split(';') {
                                        if let Some(after_const) = stmt.split("const ").nth(1) {
                                            if let Some((fname, expr)) = after_const.split_once('=') {
                                                let fname = fname.trim();
                                                let expr = expr.trim();
                                                if let Some((lhs, rhs)) = expr.split_once("<<") {
                                                    if lhs.trim() == "1" {
                                                        if let Ok(bit) = rhs.trim().parse::<u32>() {
                                                            bits.push((bit, fname.to_string()));
                                                        }
                                                    }
                                                } else if expr == "1" || expr == "0x1" || expr == "0b1" {
                                                    bits.push((0, fname.to_string()));
                                                }
                                            }
                                        }
                                    }
                                    bits.sort_by_key(|(b, _)| *b);
                                    bits.dedup_by_key(|(b, _)| *b);
                                    bitflags.insert(name.clone(), BitflagsDef { name, repr, bits });
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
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
        "Str" | "JSStr" => return "Str".into(),
        "Ident" => return "Ident".into(),
        "NodeId" | "ScopeId" | "SymbolId" | "ReferenceId" | "LabelId" => return "u32".into(),
        "NonZeroU32" => return "u32".into(),
        "NonMaxU32" => return "u32".into(),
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
        // Option<Str> / Option<JSStr> -> OptStr (16 bytes, ptr == null means none)
        if matches!(inner, "Str" | "JSStr") {
            return "OptStr".into();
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
        // Option<ScopeId/SymbolId/ReferenceId/LabelId/NodeId/NonZeroU32/NonMaxU32> -> OptId (u32)
        if matches!(
            inner,
            "ScopeId" | "SymbolId" | "ReferenceId" | "LabelId" | "NodeId" | "NonZeroU32" | "NonMaxU32"
        ) {
            return "OptId".into();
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
    let mut structs: HashMap<String, StructDef> = HashMap::new();
    let mut enums: HashMap<String, EnumDef> = HashMap::new();
    let mut bitflags: HashMap<String, BitflagsDef> = HashMap::new();

    for crate_name in ["oxc_span", "oxc_syntax", "oxc_regular_expression", "oxc_ast"] {
        let dir = &crate_dirs[crate_name];
        parse_assert_layouts(&dir.join("src/generated/assert_layouts.rs"), &mut layouts);
        let mut rs_files = Vec::new();
        collect_rs_files(&dir.join("src"), &mut rs_files);
        for f in rs_files {
            parse_source_file(&f, &mut structs, &mut enums, &mut bitflags);
        }
    }

    // Remove non-AST helper types that shouldn't be emitted or have special handling
    layouts.remove("Span");
    layouts.remove("AstKind");
    layouts.remove("AstType");
    layouts.remove("ContentEq");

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

pub const Span = extern struct {
    start: u32 align(8),
    end: u32,

    pub fn text(self: Span, source: []const u8) []const u8 {
        return source[self.start..self.end];
    }
};

pub const OptSpan = extern struct {
    tag: u32,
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

pub const Ident = extern struct {
    ptr: [*]const u8,
    len_and_hash: u64,

    pub fn slice(self: Ident) []const u8 {
        const len: usize = @as(u32, @truncate(self.len_and_hash));
        if (len == 0) return &.{};
        return self.ptr[0..len];
    }
};

pub const OptIdent = extern struct {
    ptr: ?[*]const u8,
    len_and_hash: u64,

    pub fn slice(self: OptIdent) ?[]const u8 {
        const p = self.ptr orelse return null;
        const len: usize = @as(u32, @truncate(self.len_and_hash));
        if (len == 0) return &.{};
        return p[0..len];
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
        alloc: *const anyopaque,

        pub fn slice(self: @This()) ?[]const T {
            const p = self.ptr orelse return null;
            if (self.len == 0) return &.{};
            return p[0..self.len];
        }
    };
}

pub const OptId = extern struct {
    raw: u32,

    pub fn get(self: OptId) ?u32 {
        if (self.raw == std.math.maxInt(u32)) return null;
        return self.raw;
    }
};

pub const OptU64 = extern struct {
    tag: u64,
    value: u64,

    pub fn get(self: OptU64) ?u64 {
        if (self.tag == 0) return null;
        return self.value;
    }
};

pub const OptU32 = extern struct {
    tag: u32,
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
            const vals = @typeInfo(T).@"enum".tag_values;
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

    let out_path = repo_root.join("src/ast.zig");
    fs::write(&out_path, out).expect("write src/ast.zig");

    // Emit comptime layout assertions to a sibling test file so normal builds stay lazy & fast
    let mut layout_test = String::new();
    layout_test.push_str(
        "// Auto-generated by rslib/gen_zig_ast. DO NOT EDIT DIRECTLY.\n\nconst ast = @import(\"ast.zig\");\n\ntest \"AST layout assertions\" {\n    comptime {\n",
    );
    for name in &emitted_types {
        let layout = &layouts[name];
        layout_test.push_str(&format!(
            "        if (@sizeOf(ast.{name}) != {}) @compileError(\"{name} size mismatch\");\n",
            layout.size
        ));
        layout_test.push_str(&format!(
            "        if (@alignOf(ast.{name}) != {}) @compileError(\"{name} align mismatch\");\n",
            layout.align
        ));
        for (fname, off) in &layout.fields {
            let zname = zig_ident(fname);
            let field_str = zname.trim_start_matches("@\"").trim_end_matches('"');
            layout_test.push_str(&format!(
                "        if (@offsetOf(ast.{name}, \"{field_str}\") != {off}) @compileError(\"{name}.{field_str} offset mismatch\");\n"
            ));
        }
    }
    layout_test.push_str("    }\n}\n");

    let layout_test_path = repo_root.join("src/ast_layout_test.zig");
    fs::write(&layout_test_path, layout_test).expect("write src/ast_layout_test.zig");
    eprintln!(
        "Wrote {} and {} ({} types)",
        out_path.display(),
        layout_test_path.display(),
        emitted_types.len()
    );
}
