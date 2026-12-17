//! Native flat syntax tree parser C ABI.

use std::ptr::NonNull;

use oxc_allocator::{Allocator, Vec as ArenaVec};
use oxc_diagnostics::{Diagnostics, Severity};
use oxc_flat_parser::{
    ParseOptions, Parser, convert::decode_source_type, empty_regex_buffer, parse_regex,
};
pub use oxc_flat_parser::types::{self, Buffer, Data, ParseResult, Tag};
use types::{RegexBuffer, RegexParseResult};
use oxc_span::Span;
use oxc_syntax::module_record::{
    ExportExportName, ExportImportName, ExportLocalName, ImportImportName, ModuleRecord, NameSpan,
};
#[cfg(not(test))]
use oxc_zig_common::ZigGlobalAlloc;

#[cfg(feature = "oracle")]
mod oracle;
#[cfg(feature = "oracle")]
pub use oracle::{oxc_flat_from_expression, oxc_flat_from_program};
#[cfg(all(test, feature = "oracle"))]
mod oracle_tests;

#[cfg(not(test))]
#[global_allocator]
static ALLOC: ZigGlobalAlloc = ZigGlobalAlloc;

/// Keep the source alive until `oxc_flat_free` if requesting a module record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_parse(
    source_ptr: *const u8,
    source_len: usize,
    options: &types::Options,
) -> ParseResult {
    let source = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(source_ptr, source_len))
    };
    parse(source, options, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_parse_expression(
    source_ptr: *const u8,
    source_len: usize,
    options: &types::Options,
) -> ParseResult {
    let source = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(source_ptr, source_len))
    };
    parse(source, options, true)
}

fn parse(source: &str, options: &types::Options, expression: bool) -> ParseResult {
    // Parser scratch space is always dropped before returning. Non-empty module
    // records and diagnostics are copied into a small dedicated arena only when present.
    let scratch = Allocator::new();
    let mut owner: Option<Box<Allocator>> = None;
    let parser = Parser::new(&scratch, source, decode_source_type(options.source_type))
        .with_options(ParseOptions {
            parse_regular_expression: options.parse_regular_expression,
            allow_return_outside_function: options.allow_return_outside_function,
            preserve_parens: options.preserve_parens,
            allow_v8_intrinsics: options.allow_v8_intrinsics,
            module_record: options.module_record && !expression,
        });
    let mut module_record = None;
    let (buffer, regex, stats, errors, panicked, is_flow_language) = if expression {
        match parser.parse_expression() {
            Ok((buffer, regex, stats)) => (buffer, regex, stats, Default::default(), false, false),
            Err(errors) => {
                (empty_buffer(), empty_regex_buffer(), empty_stats(), errors, true, false)
            }
        }
    } else {
        let ret = parser.parse();
        if options.module_record {
            module_record = Some(if is_empty_module_record(&ret.module_record) {
                NonNull::from(&EMPTY_MODULE_RECORD.0)
            } else {
                let cap = module_record_capacity(&ret.module_record);
                let arena = owner.get_or_insert_with(|| Box::new(Allocator::with_capacity(cap)));
                let record = arena.alloc(copy_module_record(arena, source, &ret.module_record));
                NonNull::from(record)
            });
        }
        (ret.buffer, ret.regex, ret.stats, ret.errors, ret.panicked, ret.is_flow_language)
    };
    let (diagnostics_ptr, diagnostics_len) = if errors.is_empty() {
        (None, 0)
    } else {
        let arena = owner.get_or_insert_with(|| Box::new(Allocator::new()));
        flatten_diagnostics(arena, &errors)
    };
    ParseResult {
        buffer,
        regex,
        stats,
        panicked,
        diagnostics_ptr,
        allocator: owner.map(|arena| NonNull::from(Box::leak(arena)).cast()),
        diagnostics_len,
        module_record,
        is_flow_language,
    }
}

/// Parse a standalone regular expression pattern and flags into a flat [`RegexBuffer`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_parse_regex(
    pattern_ptr: *const u8,
    pattern_len: usize,
    flags_ptr: *const u8,
    flags_len: usize,
) -> RegexParseResult {
    let pattern = if pattern_len == 0 {
        ""
    } else {
        unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(pattern_ptr, pattern_len))
        }
    };
    let flags = if flags_len == 0 {
        ""
    } else {
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(flags_ptr, flags_len)) }
    };
    let scratch = Allocator::new();
    match parse_regex(&scratch, pattern, Some(flags)) {
        Ok(buffer) => RegexParseResult {
            buffer,
            allocator: None,
            diagnostics_ptr: None,
            diagnostics_len: 0,
        },
        Err(err) => {
            let mut diagnostics = Diagnostics::new();
            diagnostics.push(err);
            let arena = Box::new(Allocator::new());
            let (diagnostics_ptr, diagnostics_len) = flatten_diagnostics(&arena, &diagnostics);
            RegexParseResult {
                buffer: empty_regex_buffer(),
                allocator: Some(NonNull::from(Box::leak(arena)).cast()),
                diagnostics_ptr,
                diagnostics_len,
            }
        }
    }
}

/// Release a [`RegexParseResult`] returned by [`oxc_flat_parse_regex`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_regex_free(result: RegexParseResult) {
    unsafe {
        free_regex_buffer(result.buffer);
        if let Some(arena) = result.allocator {
            drop(Box::from_raw(arena.cast::<Allocator>().as_ptr()));
        }
    }
}

fn flatten_diagnostics(
    arena: &Allocator,
    diagnostics: &Diagnostics,
) -> (Option<NonNull<types::Diagnostic>>, usize) {
    let mut out = ArenaVec::with_capacity_in(diagnostics.len(), &arena);
    for diag in diagnostics.iter() {
        let mut labels = ArenaVec::with_capacity_in(diag.labels.len(), &arena);
        for lbl in &diag.labels {
            let span = lbl.span();
            labels.push(types::LabeledSpan {
                span: types::Span { start: span.start, end: span.end },
                label: lbl.label().map_or(empty_str(), |s| alloc_str(arena, s)),
                primary: lbl.primary(),
            });
        }
        let labels = labels.into_arena_slice();
        let (labels_ptr, labels_len) = if labels.is_empty() {
            (None, 0)
        } else {
            (NonNull::new(labels.as_ptr().cast_mut()), labels.len())
        };
        out.push(types::Diagnostic {
            message: alloc_str(arena, &diag.message),
            help: diag.help.as_deref().map_or(empty_str(), |s| alloc_str(arena, s)),
            labels_ptr,
            labels_len,
            severity: match diag.severity {
                Severity::Warning => types::Severity::Warning,
                Severity::Error => types::Severity::Error,
                Severity::Advice => types::Severity::Advice,
            },
        });
    }
    let slice = out.into_arena_slice();
    (NonNull::new(slice.as_ptr().cast_mut()), slice.len())
}

fn alloc_str(arena: &Allocator, s: &str) -> types::Str {
    if s.is_empty() {
        return empty_str();
    }
    let s = arena.alloc_str(s);
    types::Str { ptr: NonNull::new(s.as_ptr().cast_mut()), len: s.len() }
}

const fn empty_str() -> types::Str {
    types::Str { ptr: None, len: 0 }
}

struct SyncModuleRecord(types::ModuleRecord);
// SAFETY: `EMPTY_MODULE_RECORD` is immutable and contains only null pointers.
unsafe impl Sync for SyncModuleRecord {}

static EMPTY_MODULE_RECORD: SyncModuleRecord = SyncModuleRecord(types::ModuleRecord {
    has_module_syntax: false,
    import_entries_ptr: None,
    import_entries_len: 0,
    local_export_entries_ptr: None,
    local_export_entries_len: 0,
    indirect_export_entries_ptr: None,
    indirect_export_entries_len: 0,
    star_export_entries_ptr: None,
    star_export_entries_len: 0,
    dynamic_imports_ptr: None,
    dynamic_imports_len: 0,
    import_metas_ptr: None,
    import_metas_len: 0,
});

fn is_empty_module_record(mr: &ModuleRecord<'_>) -> bool {
    !mr.has_module_syntax
        && mr.import_entries.is_empty()
        && mr.local_export_entries.is_empty()
        && mr.indirect_export_entries.is_empty()
        && mr.star_export_entries.is_empty()
        && mr.dynamic_imports.is_empty()
        && mr.import_metas.is_empty()
}

fn module_record_capacity(mr: &ModuleRecord<'_>) -> usize {
    let exports = mr.local_export_entries.len()
        + mr.indirect_export_entries.len()
        + mr.star_export_entries.len();
    size_of::<types::ModuleRecord>()
        + mr.import_entries.len() * size_of::<types::ImportEntry>()
        + exports * size_of::<types::ExportEntry>()
        + mr.dynamic_imports.len() * size_of::<types::DynamicImport>()
        + mr.import_metas.len() * size_of::<types::Span>()
        + 64
}

fn copy_module_record(
    arena: &Allocator,
    source: &str,
    mr: &ModuleRecord<'_>,
) -> types::ModuleRecord {
    let (import_entries_ptr, import_entries_len) =
        copy_slice(arena, &mr.import_entries, |entry| copy_import_entry(arena, source, entry));
    let (local_export_entries_ptr, local_export_entries_len) =
        copy_slice(arena, &mr.local_export_entries, |entry| {
            copy_export_entry(arena, source, entry)
        });
    let (indirect_export_entries_ptr, indirect_export_entries_len) =
        copy_slice(arena, &mr.indirect_export_entries, |entry| {
            copy_export_entry(arena, source, entry)
        });
    let (star_export_entries_ptr, star_export_entries_len) =
        copy_slice(arena, &mr.star_export_entries, |entry| {
            copy_export_entry(arena, source, entry)
        });
    let (dynamic_imports_ptr, dynamic_imports_len) =
        copy_slice(arena, &mr.dynamic_imports, |di| types::DynamicImport {
            span: copy_span(di.span),
            module_request: copy_span(di.module_request),
        });
    let (import_metas_ptr, import_metas_len) = copy_slice(arena, &mr.import_metas, |&s| copy_span(s));
    types::ModuleRecord {
        has_module_syntax: mr.has_module_syntax,
        import_entries_ptr,
        import_entries_len,
        local_export_entries_ptr,
        local_export_entries_len,
        indirect_export_entries_ptr,
        indirect_export_entries_len,
        star_export_entries_ptr,
        star_export_entries_len,
        dynamic_imports_ptr,
        dynamic_imports_len,
        import_metas_ptr,
        import_metas_len,
    }
}

fn copy_slice<Src, Dst>(
    arena: &Allocator,
    src: &[Src],
    mut f: impl FnMut(&Src) -> Dst,
) -> (Option<NonNull<Dst>>, usize) {
    if src.is_empty() {
        return (None, 0);
    }
    let mut out = ArenaVec::with_capacity_in(src.len(), &arena);
    for item in src {
        out.push(f(item));
    }
    let slice = out.into_arena_slice();
    (NonNull::new(slice.as_ptr().cast_mut()), slice.len())
}

const fn copy_span(span: Span) -> types::Span {
    types::Span { start: span.start, end: span.end }
}

const fn empty_name_payload() -> types::NamePayload {
    types::NamePayload {
        name: types::NameSpan { span: types::Span { start: 0, end: 0 }, name: empty_str() },
    }
}

fn copy_str(arena: &Allocator, source: &str, s: &str) -> types::Str {
    if s.is_empty() {
        return empty_str();
    }
    let src_start = source.as_ptr() as usize;
    let src_end = src_start + source.len();
    let ptr = s.as_ptr() as usize;
    if ptr >= src_start && ptr + s.len() <= src_end {
        types::Str { ptr: NonNull::new(s.as_ptr().cast_mut()), len: s.len() }
    } else {
        alloc_str(arena, s)
    }
}

fn copy_name_span(arena: &Allocator, source: &str, ns: &NameSpan<'_>) -> types::NameSpan {
    types::NameSpan { span: copy_span(ns.span), name: copy_str(arena, source, ns.name.as_str()) }
}

fn copy_import_entry(
    arena: &Allocator,
    source: &str,
    entry: &oxc_syntax::module_record::ImportEntry<'_>,
) -> types::ImportEntry {
    let (import_name_tag, import_name) = match &entry.import_name {
        ImportImportName::Name(ns) => (
            types::ImportNameTag::Name,
            types::NamePayload { name: copy_name_span(arena, source, ns) },
        ),
        ImportImportName::NamespaceObject => {
            (types::ImportNameTag::NamespaceObject, empty_name_payload())
        }
        ImportImportName::Default(span) => {
            (types::ImportNameTag::Default, types::NamePayload { span: copy_span(*span) })
        }
        ImportImportName::Source(span) => {
            (types::ImportNameTag::Source, types::NamePayload { span: copy_span(*span) })
        }
    };
    types::ImportEntry {
        statement_span: copy_span(entry.statement_span),
        module_request: copy_name_span(arena, source, &entry.module_request),
        import_name_tag,
        import_name,
        local_name: copy_name_span(arena, source, &entry.local_name),
        is_type: entry.is_type,
    }
}

fn copy_export_entry(
    arena: &Allocator,
    source: &str,
    entry: &oxc_syntax::module_record::ExportEntry<'_>,
) -> types::ExportEntry {
    let module_request = match &entry.module_request {
        Some(ns) => copy_name_span(arena, source, ns),
        None => types::NameSpan { span: types::Span { start: 0, end: 0 }, name: empty_str() },
    };
    let (import_name_tag, import_name) = match &entry.import_name {
        ExportImportName::Name(ns) => (
            types::ExportImportNameTag::Name,
            types::NamePayload { name: copy_name_span(arena, source, ns) },
        ),
        ExportImportName::All => (types::ExportImportNameTag::All, empty_name_payload()),
        ExportImportName::AllButDefault => {
            (types::ExportImportNameTag::AllButDefault, empty_name_payload())
        }
        ExportImportName::Null => (types::ExportImportNameTag::Null, empty_name_payload()),
        ExportImportName::Source(span) => {
            (types::ExportImportNameTag::Source, types::NamePayload { span: copy_span(*span) })
        }
    };
    let (export_name_tag, export_name) = match &entry.export_name {
        ExportExportName::Name(ns) => (
            types::ExportNameTag::Name,
            types::NamePayload { name: copy_name_span(arena, source, ns) },
        ),
        ExportExportName::Default(span) => {
            (types::ExportNameTag::Default, types::NamePayload { span: copy_span(*span) })
        }
        ExportExportName::Null => (types::ExportNameTag::Null, empty_name_payload()),
    };
    let (local_name_tag, local_name) = match &entry.local_name {
        ExportLocalName::Name(ns) => (
            types::ExportNameTag::Name,
            types::NamePayload { name: copy_name_span(arena, source, ns) },
        ),
        ExportLocalName::Default(ns) => (
            types::ExportNameTag::Default,
            types::NamePayload { name: copy_name_span(arena, source, ns) },
        ),
        ExportLocalName::Null => (types::ExportNameTag::Null, empty_name_payload()),
    };
    types::ExportEntry {
        span: copy_span(entry.span),
        statement_span: copy_span(entry.statement_span),
        module_request,
        import_name_tag,
        import_name,
        export_name_tag,
        export_name,
        local_name_tag,
        local_name,
        is_type: entry.is_type,
    }
}

/// Return the static UTF-8 slice for a predefined [`types::AtomId`] (`< 32`),
/// or an empty [`types::Str`] for dynamic IDs.
#[unsafe(no_mangle)]
pub extern "C" fn oxc_flat_predefined_atom(atom: types::AtomId) -> types::Str {
    match oxc_flat_parser::atom_table::predefined_text(atom) {
        Some(text) => types::Str {
            ptr: NonNull::new(text.as_ptr().cast_mut()),
            len: text.len(),
        },
        None => empty_str(),
    }
}

/// Release both the flat columns and any retained metadata.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_free(result: ParseResult) {
    unsafe {
        free_buffer(result.buffer);
        free_regex_buffer(result.regex);
        if let Some(arena) = result.allocator {
            drop(Box::from_raw(arena.cast::<Allocator>().as_ptr()));
        }
    }
}

pub(crate) unsafe fn free_regex_buffer(buffer: RegexBuffer) {
    unsafe {
        free_slice(buffer.tags, buffer.len);
        free_slice(buffer.data, buffer.len);
        free_slice(buffer.spans, buffer.len);
        free_slice(buffer.bytes, buffer.bytes_len);
    }
}

unsafe fn free_buffer(buffer: Buffer) {
    unsafe {
        let chunks = buffer.len.div_ceil(64);
        free_slice(buffer.tags, buffer.len);
        free_slice(buffer.data, buffer.len);
        free_slice(buffer.starts, buffer.len);
        free_slice(buffer.ends, buffer.ends_len);
        free_slice(buffer.end_bases, chunks);
        free_slice(buffer.end_bits, chunks);
        free_slice(buffer.bytes, buffer.bytes_len);
        free_slice(buffer.atoms, buffer.atoms_len);
        free_slice(buffer.comments, buffer.comments_len);
    }
}

fn empty_stats() -> types::ParseStats {
    types::ParseStats {
        scopes: 0,
        bindings: 0,
        references: 0,
        flags: types::ParseFlags::new(),
    }
}

fn empty_buffer() -> Buffer {
    Buffer {
        tags: freeze(Vec::new()).0,
        len: 0,
        data: freeze(Vec::new()).0,
        starts: freeze(Vec::new()).0,
        ends: freeze(Vec::new()).0,
        ends_len: 0,
        end_bases: freeze(Vec::new()).0,
        end_bits: freeze(Vec::new()).0,
        bytes: freeze(Vec::new()).0,
        bytes_len: 0,
        atoms: freeze(Vec::new()).0,
        atoms_len: 0,
        comments: freeze(Vec::new()).0,
        comments_len: 0,
    }
}

unsafe fn free_slice<T>(ptr: NonNull<T>, len: usize) {
    let slice = std::ptr::slice_from_raw_parts_mut(ptr.as_ptr(), len);
    unsafe { drop(Box::from_raw(slice)) };
}

pub(crate) fn freeze<T>(items: Vec<T>) -> (NonNull<T>, usize) {
    let slice = Box::leak(items.into_boxed_slice());
    (NonNull::from(&mut *slice).cast(), slice.len())
}
