use std::alloc::{GlobalAlloc, Layout};

use oxc_allocator::{Allocator, Vec as ArenaVec};
use oxc_ast::ast::Program;
use oxc_diagnostics::Severity;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::{SourceType, Span};
use oxc_str::Str;

unsafe extern "C" {
    fn oxc_zig_alloc(size: usize, align: usize) -> *mut u8;
    fn oxc_zig_dealloc(ptr: *mut u8, size: usize, align: usize);
    fn oxc_zig_realloc(ptr: *mut u8, old_size: usize, align: usize, new_size: usize) -> *mut u8;
}

struct ZigGlobalAlloc;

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

#[global_allocator]
static ALLOC: ZigGlobalAlloc = ZigGlobalAlloc;

#[repr(C)]
pub struct FfiParseOptions {
    pub language: u8,
    pub module_kind: u8,
    pub variant: u8,
    pub parse_regular_expression: bool,
    pub allow_return_outside_function: bool,
    pub preserve_parens: bool,
    pub allow_v8_intrinsics: bool,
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
pub struct FfiParseResult {
    pub allocator: *mut Allocator,
    pub program: *const Program<'static>,
    pub diagnostics_ptr: *const FfiDiagnostic<'static>,
    pub diagnostics_len: usize,
    pub fatal_error: bool,
    pub is_flow_language: bool,
}

fn alloc_str<'a>(allocator: &'a Allocator, s: &str) -> Str<'a> {
    if s.is_empty() {
        Str::from("")
    } else {
        Str::from(allocator.alloc_str(s))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_parse(
    source_ptr: *const u8,
    source_len: usize,
    options: *const FfiParseOptions,
) -> FfiParseResult {
    let opts = unsafe { &*options };
    let source = unsafe {
        let slice = std::slice::from_raw_parts(source_ptr, source_len);
        std::str::from_utf8_unchecked(slice)
    };

    let allocator = Box::into_raw(Box::new(Allocator::new()));
    let allocator_ref: &'static Allocator = unsafe { &*allocator };

    let mut source_type = match opts.language {
        1 => SourceType::ts(),
        2 => SourceType::d_ts(),
        _ => SourceType::mjs(),
    };
    source_type = match opts.module_kind {
        0 => source_type.with_script(true),
        1 => source_type.with_module(true),
        2 => source_type.with_unambiguous(true),
        3 => source_type.with_commonjs(true),
        _ => source_type,
    };
    source_type = source_type.with_jsx(opts.variant == 1);

    let parse_options = ParseOptions {
        parse_regular_expression: opts.parse_regular_expression,
        allow_return_outside_function: opts.allow_return_outside_function,
        preserve_parens: opts.preserve_parens,
        allow_v8_intrinsics: opts.allow_v8_intrinsics,
        enable_ident_hashes: false,
    };

    let ret = Parser::new(allocator_ref, source, source_type)
        .with_options(parse_options)
        .parse();

    let program = allocator_ref.alloc(ret.program);

    let (diagnostics_ptr, diagnostics_len) = if ret.diagnostics.is_empty() {
        (std::ptr::null(), 0)
    } else {
        let mut diag_vec: ArenaVec<'static, FfiDiagnostic<'static>> =
            ArenaVec::with_capacity_in(ret.diagnostics.len(), &allocator_ref);

        for diag in ret.diagnostics.iter() {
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
    };

    FfiParseResult {
        allocator,
        program: program as *const Program<'static>,
        diagnostics_ptr,
        diagnostics_len,
        fatal_error: ret.fatal_error,
        is_flow_language: ret.is_flow_language,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_free(allocator: *mut Allocator) {
    if !allocator.is_null() {
        unsafe {
            drop(Box::from_raw(allocator));
        }
    }
}
