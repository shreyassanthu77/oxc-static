use std::alloc::{GlobalAlloc, Layout};

use oxc_allocator::{Allocator, Vec as ArenaVec};
use oxc_ast::ast::Program;
use oxc_diagnostics::{Diagnostics, Severity};
use oxc_span::Span;
use oxc_str::Str;
use oxc_syntax::module_record::{DynamicImport, ExportEntry, ImportEntry, ModuleRecord};

unsafe extern "C" {
    fn oxc_zig_alloc(size: usize, align: usize) -> *mut u8;
    fn oxc_zig_dealloc(ptr: *mut u8, size: usize, align: usize);
    fn oxc_zig_realloc(ptr: *mut u8, old_size: usize, align: usize, new_size: usize) -> *mut u8;
}

pub struct ZigGlobalAlloc;

unsafe impl GlobalAlloc for ZigGlobalAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { oxc_zig_alloc(layout.size(), layout.align()) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { oxc_zig_dealloc(ptr, layout.size(), layout.align()) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe { oxc_zig_realloc(ptr, layout.size(), layout.align(), new_size) }
    }
}

#[repr(u8)]
pub enum FfiSeverity {
    Warning = 0,
    Error = 1,
    Advice = 2,
}

#[repr(C)]
pub struct FfiLabeledSpan<'a> {
    pub span: Span,
    pub label: Str<'a>,
    pub primary: bool,
}

#[repr(C)]
pub struct FfiDiagnostic<'a> {
    pub message: Str<'a>,
    pub help: Str<'a>,
    pub labels: ArenaVec<'a, FfiLabeledSpan<'a>>,
    pub severity: FfiSeverity,
}

#[repr(C)]
pub struct FfiModuleRecord<'a> {
    pub has_module_syntax: bool,
    pub import_entries: ArenaVec<'a, ImportEntry<'a>>,
    pub local_export_entries: ArenaVec<'a, ExportEntry<'a>>,
    pub indirect_export_entries: ArenaVec<'a, ExportEntry<'a>>,
    pub star_export_entries: ArenaVec<'a, ExportEntry<'a>>,
    pub dynamic_imports: ArenaVec<'a, DynamicImport>,
    pub import_metas: ArenaVec<'a, Span>,
}

impl<'a> FfiModuleRecord<'a> {
    pub fn from_module_record(mr: ModuleRecord<'a>) -> Self {
        Self {
            has_module_syntax: mr.has_module_syntax,
            import_entries: mr.import_entries,
            local_export_entries: mr.local_export_entries,
            indirect_export_entries: mr.indirect_export_entries,
            star_export_entries: mr.star_export_entries,
            dynamic_imports: mr.dynamic_imports,
            import_metas: mr.import_metas,
        }
    }
}

#[repr(C)]
pub struct FfiParseResult {
    pub allocator: *mut Allocator,
    pub program: *const Program<'static>,
    pub module_record: *const FfiModuleRecord<'static>,
    pub diagnostics_ptr: *const FfiDiagnostic<'static>,
    pub diagnostics_len: usize,
    pub fatal_error: bool,
    pub is_flow_language: bool,
}

pub fn alloc_str<'a>(allocator: &'a Allocator, s: &str) -> Str<'a> {
    if s.is_empty() {
        Str::from("")
    } else {
        Str::from(allocator.alloc_str(s))
    }
}

pub fn flatten_diagnostics(
    allocator_ref: &'static Allocator,
    diagnostics: &Diagnostics,
) -> (*const FfiDiagnostic<'static>, usize) {
    if diagnostics.is_empty() {
        return (std::ptr::null(), 0);
    }

    let mut diag_vec: ArenaVec<'static, FfiDiagnostic<'static>> =
        ArenaVec::with_capacity_in(diagnostics.len(), &allocator_ref);

    for diag in diagnostics.iter() {
        let mut labels_vec: ArenaVec<'static, FfiLabeledSpan<'static>> =
            ArenaVec::with_capacity_in(diag.labels.len(), &allocator_ref);
        for lbl in &diag.labels {
            labels_vec.push(FfiLabeledSpan {
                span: lbl.span(),
                label: match lbl.label() {
                    Some(text) => alloc_str(allocator_ref, text),
                    None => Str::from(""),
                },
                primary: lbl.primary(),
            });
        }

        let severity = match diag.severity {
            Severity::Warning => FfiSeverity::Warning,
            Severity::Error => FfiSeverity::Error,
            Severity::Advice => FfiSeverity::Advice,
        };

        diag_vec.push(FfiDiagnostic {
            message: alloc_str(allocator_ref, &diag.message),
            help: match &diag.help {
                Some(h) => alloc_str(allocator_ref, h),
                None => Str::from(""),
            },
            labels: labels_vec,
            severity,
        });
    }

    let slice = diag_vec.into_arena_slice();
    (slice.as_ptr(), slice.len())
}
