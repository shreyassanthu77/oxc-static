//! Native flat syntax tree parser C ABI.

use std::{mem::offset_of, ptr::NonNull};

use oxc_allocator::{Allocator, Vec as ArenaVec};
use oxc_diagnostics::{Diagnostics, Severity};
use oxc_flat_parser::{ParseOptions, Parser, convert::decode_source_type};
pub use oxc_flat_parser::types::{self, Buffer, Data, ParseResult, Tag};
use oxc_span::Span;
use oxc_syntax::module_record::{self, ModuleRecord};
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
    // Only module entries borrow parser scratch space. Diagnostics can be
    // copied into a small separate arena on error and need no arena on success.
    let scratch = Allocator::new();
    let mut owner = (options.module_record && !expression).then(|| Box::new(Allocator::new()));
    let arena = owner.as_deref().unwrap_or(&scratch);
    let parser = Parser::new(arena, source, decode_source_type(options.source_type))
        .with_options(ParseOptions {
            parse_regular_expression: options.parse_regular_expression,
            allow_return_outside_function: options.allow_return_outside_function,
            preserve_parens: options.preserve_parens,
            allow_v8_intrinsics: options.allow_v8_intrinsics,
            enable_ident_hashes: false,
            module_record: options.module_record && !expression,
        });
    let mut module_record = None;
    let (buffer, errors, panicked, is_flow_language) = if expression {
        match parser.parse_expression() {
            Ok(buffer) => (buffer, Default::default(), false, false),
            Err(errors) => (empty_buffer(), errors, true, false),
        }
    } else {
        let ret = parser.parse();
        if options.module_record {
            let record = arena.alloc(into_module_record(ret.module_record));
            // The C result owns the arena; the caller keeps source alive.
            module_record = Some(NonNull::from(record));
        }
        (ret.buffer, ret.errors, ret.panicked, ret.is_flow_language)
    };
    let (diagnostics_ptr, diagnostics_len) = if errors.is_empty() {
        (None, 0)
    } else {
        let arena = owner.get_or_insert_with(|| Box::new(Allocator::new()));
        flatten_diagnostics(arena, &errors)
    };
    ParseResult {
        buffer,
        panicked,
        diagnostics_ptr,
        allocator: owner.map(|arena| NonNull::from(Box::leak(arena)).cast()),
        diagnostics_len,
        module_record,
        is_flow_language,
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

fn into_module_record(mr: ModuleRecord<'_>) -> types::ModuleRecord {
    let (import_entries_ptr, import_entries_len) = slice_parts(mr.import_entries);
    let (local_export_entries_ptr, local_export_entries_len) = slice_parts(mr.local_export_entries);
    let (indirect_export_entries_ptr, indirect_export_entries_len) =
        slice_parts(mr.indirect_export_entries);
    let (star_export_entries_ptr, star_export_entries_len) = slice_parts(mr.star_export_entries);
    let (dynamic_imports_ptr, dynamic_imports_len) = slice_parts(mr.dynamic_imports);
    let (import_metas_ptr, import_metas_len) = slice_parts(mr.import_metas);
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

fn slice_parts<Dst, Src>(vec: ArenaVec<'_, Src>) -> (Option<NonNull<Dst>>, usize) {
    let slice = vec.into_arena_slice();
    if slice.is_empty() {
        (None, 0)
    } else {
        (NonNull::new(slice.as_ptr().cast_mut().cast()), slice.len())
    }
}

// Verify that zero-copy slices in `into_module_record` match upstream Oxc layouts.
const _: () = {
    assert!(size_of::<Span>() == size_of::<types::Span>());
    assert!(offset_of!(Span, start) == offset_of!(types::Span, start));
    assert!(offset_of!(Span, end) == offset_of!(types::Span, end));

    assert!(size_of::<module_record::DynamicImport>() == size_of::<types::DynamicImport>());
    assert!(
        offset_of!(module_record::DynamicImport, span) == offset_of!(types::DynamicImport, span)
    );
    assert!(
        offset_of!(module_record::DynamicImport, module_request)
            == offset_of!(types::DynamicImport, module_request)
    );

    assert!(size_of::<module_record::NameSpan<'_>>() == size_of::<types::NameSpan>());
    assert!(offset_of!(module_record::NameSpan<'_>, span) == offset_of!(types::NameSpan, span));
    assert!(offset_of!(module_record::NameSpan<'_>, name) == offset_of!(types::NameSpan, name));
    assert!(size_of::<Option<module_record::NameSpan<'_>>>() == size_of::<types::NameSpan>());

    assert!(size_of::<module_record::ImportEntry<'_>>() == size_of::<types::ImportEntry>());
    assert!(
        offset_of!(module_record::ImportEntry<'_>, statement_span)
            == offset_of!(types::ImportEntry, statement_span)
    );
    assert!(
        offset_of!(module_record::ImportEntry<'_>, module_request)
            == offset_of!(types::ImportEntry, module_request)
    );
    assert!(
        offset_of!(module_record::ImportEntry<'_>, import_name)
            == offset_of!(types::ImportEntry, import_name_tag)
    );
    assert!(
        offset_of!(module_record::ImportEntry<'_>, local_name)
            == offset_of!(types::ImportEntry, local_name)
    );
    assert!(
        offset_of!(module_record::ImportEntry<'_>, is_type)
            == offset_of!(types::ImportEntry, is_type)
    );

    assert!(size_of::<module_record::ExportEntry<'_>>() == size_of::<types::ExportEntry>());
    assert!(
        offset_of!(module_record::ExportEntry<'_>, span) == offset_of!(types::ExportEntry, span)
    );
    assert!(
        offset_of!(module_record::ExportEntry<'_>, statement_span)
            == offset_of!(types::ExportEntry, statement_span)
    );
    assert!(
        offset_of!(module_record::ExportEntry<'_>, module_request)
            == offset_of!(types::ExportEntry, module_request)
    );
    assert!(
        offset_of!(module_record::ExportEntry<'_>, import_name)
            == offset_of!(types::ExportEntry, import_name_tag)
    );
    assert!(
        offset_of!(module_record::ExportEntry<'_>, export_name)
            == offset_of!(types::ExportEntry, export_name_tag)
    );
    assert!(
        offset_of!(module_record::ExportEntry<'_>, local_name)
            == offset_of!(types::ExportEntry, local_name_tag)
    );
    assert!(
        offset_of!(module_record::ExportEntry<'_>, is_type)
            == offset_of!(types::ExportEntry, is_type)
    );
};

/// Release both the flat columns and any retained metadata.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_flat_free(result: ParseResult) {
    unsafe {
        free_buffer(result.buffer);
        if let Some(arena) = result.allocator {
            drop(Box::from_raw(arena.cast::<Allocator>().as_ptr()));
        }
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
        free_slice(buffer.comments, buffer.comments_len);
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
