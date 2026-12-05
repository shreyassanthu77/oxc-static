const std = @import("std");
const builtin = @import("builtin");
const oxc = @import("oxc");

pub const ast = oxc.ast;

comptime {
    if (!builtin.link_libc) {
        if (builtin.os.tag == .windows) {
            @export(&oxc_fmod, .{ .name = "fmod" });
            @export(&oxc_pow, .{ .name = "pow" });
        } else {
            @export(&oxc_fmod, .{ .name = "fmod", .linkage = .weak });
            @export(&oxc_pow, .{ .name = "pow", .linkage = .weak });
        }
    }
}

fn oxc_fmod(x: f64, y: f64) callconv(.c) f64 {
    return @rem(x, y);
}

fn oxc_pow(x: f64, y: f64) callconv(.c) f64 {
    return std.math.pow(f64, x, y);
}

pub const Options = struct {
    check_syntax_error: bool = false,
};

pub const OptIndex = extern struct {
    raw: u32,

    pub fn get(self: OptIndex) ?u32 {
        if (self.raw == std.math.maxInt(u32)) return null;
        return self.raw;
    }
};

pub const Scope = extern struct {
    parent_id: OptIndex,
    node_id: u32,
    flags: ast.ScopeFlags,
};

pub const Symbol = extern struct {
    span: ast.Span,
    name: ast.Str,
    scope_id: u32,
    declaration_node_id: u32,
    flags: ast.SymbolFlags,
};

pub const Reference = extern struct {
    symbol_id: OptIndex,
    node_id: u32,
    scope_id: u32,
    flags: ast.ReferenceFlags,
};

pub const SemanticResult = struct {
    scopes: []const Scope,
    symbols: []const Symbol,
    references: []const Reference,
    diagnostics: []const oxc.Diagnostic,
};

/// Run semantic analysis on a parsed `oxc.ParseResult` in-place.
/// Populates `scope_id`, `symbol_id`, `reference_id`, `label_id`, and `node_id` on AST nodes.
/// All returned slices live in `parsed`'s arena and are freed when `parsed.deinit()` is called.
/// Make sure `parsed` was created with `.enable_ident_hashes = true`.
pub fn analyze(parsed: *const oxc.ParseResult, options: Options) SemanticResult {
    const prev = oxc.setTlsAllocator(parsed.allocator);
    defer oxc.restoreTlsAllocator(prev);

    const ffi_opts: FfiSemanticOptions = .{
        .check_syntax_error = options.check_syntax_error,
    };
    const raw = oxc_semantic_analyze(&parsed.raw, &ffi_opts);

    return .{
        .scopes = if (raw.scopes_len == 0) &.{} else raw.scopes_ptr.?[0..raw.scopes_len],
        .symbols = if (raw.symbols_len == 0) &.{} else raw.symbols_ptr.?[0..raw.symbols_len],
        .references = if (raw.references_len == 0) &.{} else raw.references_ptr.?[0..raw.references_len],
        .diagnostics = if (raw.diagnostics_len == 0) &.{} else raw.diagnostics_ptr.?[0..raw.diagnostics_len],
    };
}

const FfiSemanticOptions = extern struct {
    check_syntax_error: bool,
};

const FfiSemanticResult = extern struct {
    scopes_ptr: ?[*]const Scope,
    scopes_len: usize,
    symbols_ptr: ?[*]const Symbol,
    symbols_len: usize,
    references_ptr: ?[*]const Reference,
    references_len: usize,
    diagnostics_ptr: ?[*]const oxc.Diagnostic,
    diagnostics_len: usize,
};

extern fn oxc_semantic_analyze(
    parsed: *const oxc.FfiParseResult,
    options: *const FfiSemanticOptions,
) callconv(.c) FfiSemanticResult;
