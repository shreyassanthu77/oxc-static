use oxc_allocator::{Allocator, Vec as ArenaVec};
use oxc_ast::ast::Program;
use oxc_semantic::SemanticBuilder;
use oxc_span::Span;
use oxc_str::Str;
use oxc_syntax::{
    reference::{ReferenceFlags, ReferenceId},
    scope::{ScopeFlags, ScopeId},
    symbol::{SymbolFlags, SymbolId},
};
use oxc_zig_common::{FfiDiagnostic, FfiParseResult, ZigGlobalAlloc, alloc_str, flatten_diagnostics};

#[global_allocator]
static ALLOC: ZigGlobalAlloc = ZigGlobalAlloc;

// Self-contained math & Linux aarch64 std_detect shims.
// These are localized inside oxc_semantic.o during packaging so they never
// leak into the global symbol table or require -lm / libc.
#[unsafe(no_mangle)]
pub extern "C" fn fmod(x: f64, y: f64) -> f64 {
    libm::fmod(x, y)
}

#[unsafe(no_mangle)]
pub extern "C" fn pow(x: f64, y: f64) -> f64 {
    libm::pow(x, y)
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
mod aarch64_linux_stubs {
    use core::ffi::c_void;

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn open(_path: *const u8, _oflag: i32, _args: ...) -> i32 {
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn read(_fd: i32, _buf: *mut c_void, _count: usize) -> isize {
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn close(_fd: i32) -> i32 {
        -1
    }
}

#[repr(C)]
pub struct FfiSemanticOptions {
    pub check_syntax_error: bool,
}

#[repr(C)]
pub struct FfiScope {
    pub parent_id: u32, // u32::MAX if root
    pub node_id: u32,
    pub flags: u16, // ScopeFlags
}

#[repr(C)]
pub struct FfiSymbol<'a> {
    pub span: Span,
    pub name: Str<'a>,
    pub scope_id: u32,
    pub declaration_node_id: u32,
    pub flags: u32, // SymbolFlags
}

#[repr(C)]
pub struct FfiReference {
    pub symbol_id: u32, // u32::MAX if unresolved
    pub node_id: u32,
    pub scope_id: u32,
    pub flags: u8, // ReferenceFlags
}

#[repr(C)]
pub struct FfiSemanticResult {
    pub scopes_ptr: *const FfiScope,
    pub scopes_len: usize,
    pub symbols_ptr: *const FfiSymbol<'static>,
    pub symbols_len: usize,
    pub references_ptr: *const FfiReference,
    pub references_len: usize,
    pub diagnostics_ptr: *const FfiDiagnostic<'static>,
    pub diagnostics_len: usize,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oxc_semantic_analyze(
    parsed: *const FfiParseResult,
    options: *const FfiSemanticOptions,
) -> FfiSemanticResult {
    let parsed_ref = unsafe { &*parsed };
    let opts = unsafe { &*options };
    let allocator_ref: &'static Allocator = unsafe { &*parsed_ref.allocator };
    let program: &'static Program<'static> = unsafe { &*parsed_ref.program };

    let ret = SemanticBuilder::new()
        .with_check_syntax_error(opts.check_syntax_error)
        .build(program);

    let scoping = ret.semantic.scoping();

    let scopes_len = scoping.scopes_len();
    let scopes_ptr = if scopes_len == 0 {
        std::ptr::null()
    } else {
        let mut vec: ArenaVec<'static, FfiScope> =
            ArenaVec::with_capacity_in(scopes_len, &allocator_ref);
        for i in 0..scopes_len {
            let sid = ScopeId::from_usize(i);
            let parent_id = scoping
                .scope_parent_id(sid)
                .map_or(u32::MAX, |p| p.index() as u32);
            let node_id = scoping.get_node_id(sid).index() as u32;
            let flags: ScopeFlags = scoping.scope_flags(sid);
            vec.push(FfiScope {
                parent_id,
                node_id,
                flags: flags.bits(),
            });
        }
        vec.into_arena_slice().as_ptr()
    };

    let symbols_len = scoping.symbols_len();
    let symbols_ptr = if symbols_len == 0 {
        std::ptr::null()
    } else {
        let mut vec: ArenaVec<'static, FfiSymbol<'static>> =
            ArenaVec::with_capacity_in(symbols_len, &allocator_ref);
        for i in 0..symbols_len {
            let sym_id = SymbolId::from_usize(i);
            let span = scoping.symbol_span(sym_id);
            let name = alloc_str(allocator_ref, scoping.symbol_name(sym_id));
            let scope_id = scoping.symbol_scope_id(sym_id).index() as u32;
            let declaration_node_id = scoping.symbol_declaration(sym_id).index() as u32;
            let flags: SymbolFlags = scoping.symbol_flags(sym_id);
            vec.push(FfiSymbol {
                span,
                name,
                scope_id,
                declaration_node_id,
                flags: flags.bits(),
            });
        }
        vec.into_arena_slice().as_ptr()
    };

    let references_len = scoping.references_len();
    let references_ptr = if references_len == 0 {
        std::ptr::null()
    } else {
        let mut vec: ArenaVec<'static, FfiReference> =
            ArenaVec::with_capacity_in(references_len, &allocator_ref);
        for i in 0..references_len {
            let ref_id = ReferenceId::from_usize(i);
            let r = scoping.get_reference(ref_id);
            let flags: ReferenceFlags = r.flags();
            vec.push(FfiReference {
                symbol_id: r.symbol_id().map_or(u32::MAX, |s| s.index() as u32),
                node_id: r.node_id().index() as u32,
                scope_id: r.scope_id().index() as u32,
                flags: flags.bits(),
            });
        }
        vec.into_arena_slice().as_ptr()
    };

    let (diagnostics_ptr, diagnostics_len) = flatten_diagnostics(allocator_ref, &ret.diagnostics);

    FfiSemanticResult {
        scopes_ptr,
        scopes_len,
        symbols_ptr,
        symbols_len,
        references_ptr,
        references_len,
        diagnostics_ptr,
        diagnostics_len,
    }
}
