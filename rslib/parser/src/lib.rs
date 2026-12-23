use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, Program};
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;
use oxc_zig_common::{
    FfiDiagnostic, FfiModuleRecord, FfiParseResult, ZigGlobalAlloc, flatten_diagnostics,
};

#[global_allocator]
static ALLOC: ZigGlobalAlloc = ZigGlobalAlloc;

// BigInt formatting calls ceil on ARMv7. Packaging keeps this symbol local to oxc_parser.o.
#[cfg(target_arch = "arm")]
#[unsafe(no_mangle)]
pub extern "C" fn ceil(x: f64) -> f64 {
    libm::ceil(x)
}

#[repr(C)]
pub struct FfiParseOptions {
    pub language: u8,
    pub module_kind: u8,
    pub variant: u8,
    pub parse_regular_expression: bool,
    pub allow_return_outside_function: bool,
    pub preserve_parens: bool,
    pub allow_v8_intrinsics: bool,
    pub enable_ident_hashes: bool,
}

#[repr(C)]
pub struct FfiExpressionResult {
    pub allocator: *mut Allocator,
    pub expression: *const Expression<'static>,
    pub diagnostics_ptr: *const FfiDiagnostic<'static>,
    pub diagnostics_len: usize,
    pub ok: bool,
}

fn make_source_type(opts: &FfiParseOptions) -> SourceType {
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
    source_type.with_jsx(opts.variant == 1)
}

fn make_parse_options(opts: &FfiParseOptions) -> ParseOptions {
    ParseOptions {
        parse_regular_expression: opts.parse_regular_expression,
        allow_return_outside_function: opts.allow_return_outside_function,
        preserve_parens: opts.preserve_parens,
        allow_v8_intrinsics: opts.allow_v8_intrinsics,
        enable_ident_hashes: opts.enable_ident_hashes,
        build_module_record: true,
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

    let ret = Parser::new(allocator_ref, source, make_source_type(opts))
        .with_options(make_parse_options(opts))
        .parse();

    let program = allocator_ref.alloc(ret.program);
    let module_record = allocator_ref.alloc(FfiModuleRecord::from_module_record(ret.module_record.expect("module record requested")));
    let (diagnostics_ptr, diagnostics_len) = flatten_diagnostics(allocator_ref, &ret.diagnostics);

    FfiParseResult {
        allocator,
        program: program as *const Program<'static>,
        module_record: module_record as *const FfiModuleRecord<'static>,
        diagnostics_ptr,
        diagnostics_len,
        fatal_error: ret.fatal_error,
        is_flow_language: ret.is_flow_language,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_parse_expression(
    source_ptr: *const u8,
    source_len: usize,
    options: *const FfiParseOptions,
) -> FfiExpressionResult {
    let opts = unsafe { &*options };
    let source = unsafe {
        let slice = std::slice::from_raw_parts(source_ptr, source_len);
        std::str::from_utf8_unchecked(slice)
    };

    let allocator = Box::into_raw(Box::new(Allocator::new()));
    let allocator_ref: &'static Allocator = unsafe { &*allocator };

    match Parser::new(allocator_ref, source, make_source_type(opts))
        .with_options(make_parse_options(opts))
        .parse_expression()
    {
        Ok(expr) => {
            let expr_ptr = allocator_ref.alloc(expr);
            FfiExpressionResult {
                allocator,
                expression: expr_ptr as *const Expression<'static>,
                diagnostics_ptr: std::ptr::null(),
                diagnostics_len: 0,
                ok: true,
            }
        }
        Err(diags) => {
            let (diagnostics_ptr, diagnostics_len) = flatten_diagnostics(allocator_ref, &diags);
            FfiExpressionResult {
                allocator,
                expression: std::ptr::null(),
                diagnostics_ptr,
                diagnostics_len,
                ok: false,
            }
        }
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
