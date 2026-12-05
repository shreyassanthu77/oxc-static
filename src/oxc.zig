const std = @import("std");
const builtin = @import("builtin");

pub const ast = @import("ast.zig");

comptime {
    if (!builtin.link_libc and builtin.os.tag == .windows) {
        @export(&_fltused_val, .{ .name = "_fltused" });
    }
    if (!builtin.link_libc and builtin.cpu.arch == .arm) {
        @export(&oxc_ceil, .{ .name = "ceil", .linkage = .weak });
    }
}
const _fltused_val: i32 = 0;

fn oxc_ceil(x: f64) callconv(.c) f64 {
    return std.math.ceil(x);
}

pub const SourceType = struct {
    language: ast.Language = .java_script,
    module_kind: ast.ModuleKind = .module,
    variant: ast.LanguageVariant = .standard,

    pub const mjs: SourceType = .{ .language = .java_script, .module_kind = .module, .variant = .standard };
    pub const cjs: SourceType = .{ .language = .java_script, .module_kind = .common_js, .variant = .standard };
    pub const js: SourceType = .{ .language = .java_script, .module_kind = .script, .variant = .standard };
    pub const jsx: SourceType = .{ .language = .java_script, .module_kind = .module, .variant = .jsx };
    pub const ts: SourceType = .{ .language = .type_script, .module_kind = .module, .variant = .standard };
    pub const tsx: SourceType = .{ .language = .type_script, .module_kind = .module, .variant = .jsx };
    pub const d_ts: SourceType = .{ .language = .type_script_definition, .module_kind = .module, .variant = .standard };

    pub fn fromPath(path: []const u8) SourceType {
        if (std.mem.endsWith(u8, path, ".d.ts") or std.mem.endsWith(u8, path, ".d.mts") or std.mem.endsWith(u8, path, ".d.cts")) {
            return d_ts;
        }
        const ext = std.fs.path.extension(path);
        if (std.mem.eql(u8, ext, ".tsx")) return tsx;
        if (std.mem.eql(u8, ext, ".ts") or std.mem.eql(u8, ext, ".mts") or std.mem.eql(u8, ext, ".cts")) return ts;
        if (std.mem.eql(u8, ext, ".jsx")) return jsx;
        if (std.mem.eql(u8, ext, ".cjs")) return cjs;
        if (std.mem.eql(u8, ext, ".mjs")) return mjs;
        return .{ .language = .java_script, .module_kind = .unambiguous, .variant = .standard };
    }
};

pub const Options = struct {
    source_type: SourceType = .mjs,
    parse_regular_expression: bool = false,
    allow_return_outside_function: bool = false,
    preserve_parens: bool = true,
    allow_v8_intrinsics: bool = false,
    /// Enable if you plan to pass the result to `oxc_semantic.analyze`.
    enable_ident_hashes: bool = false,
};

pub const Severity = enum(u8) {
    warning = 0,
    @"error" = 1,
    advice = 2,
};

pub const LabeledSpan = extern struct {
    span: ast.Span,
    label: ast.Str,
    primary: bool,
};

pub const Diagnostic = extern struct {
    message: ast.Str,
    help: ast.Str,
    labels: ast.Vec(LabeledSpan),
    severity: Severity,
};

pub const ModuleRecord = extern struct {
    has_module_syntax: bool,
    import_entries: ast.Vec(ast.ImportEntry),
    local_export_entries: ast.Vec(ast.ExportEntry),
    indirect_export_entries: ast.Vec(ast.ExportEntry),
    star_export_entries: ast.Vec(ast.ExportEntry),
    dynamic_imports: ast.Vec(ast.DynamicImport),
    import_metas: ast.Vec(ast.Span),
};

pub const FfiParseResult = extern struct {
    allocator: ?*anyopaque,
    program: *const ast.Program,
    module_record: *const ModuleRecord,
    diagnostics_ptr: ?[*]const Diagnostic,
    diagnostics_len: usize,
    fatal_error: bool,
    is_flow_language: bool,
};

pub const ParseResult = struct {
    program: *const ast.Program,
    module_record: *const ModuleRecord,
    diagnostics: []const Diagnostic,
    fatal_error: bool,
    is_flow_language: bool,

    allocator: std.mem.Allocator,
    raw: FfiParseResult,

    pub fn deinit(self: *ParseResult) void {
        if (self.raw.allocator) |arena| {
            const prev = setTlsAllocator(self.allocator);
            defer restoreTlsAllocator(prev);
            oxc_free(arena);
            self.raw.allocator = null;
        }
    }
};

pub const ExpressionResult = struct {
    expression: ?*const ast.Expression,
    diagnostics: []const Diagnostic,

    allocator: std.mem.Allocator,
    raw_arena: ?*anyopaque,

    pub fn deinit(self: *ExpressionResult) void {
        if (self.raw_arena) |arena| {
            const prev = setTlsAllocator(self.allocator);
            defer restoreTlsAllocator(prev);
            oxc_free(arena);
            self.raw_arena = null;
        }
    }
};

pub fn parse(allocator: std.mem.Allocator, source: []const u8, options: Options) ParseResult {
    const prev = setTlsAllocator(allocator);
    defer restoreTlsAllocator(prev);

    const ffi_opts = toFfiOptions(options);
    const raw = oxc_parse(source.ptr, source.len, &ffi_opts);
    const diagnostics: []const Diagnostic = if (raw.diagnostics_len == 0)
        &.{}
    else
        raw.diagnostics_ptr.?[0..raw.diagnostics_len];

    return .{
        .program = raw.program,
        .module_record = raw.module_record,
        .diagnostics = diagnostics,
        .fatal_error = raw.fatal_error,
        .is_flow_language = raw.is_flow_language,
        .allocator = allocator,
        .raw = raw,
    };
}

pub fn parseExpression(allocator: std.mem.Allocator, source: []const u8, options: Options) ExpressionResult {
    const prev = setTlsAllocator(allocator);
    defer restoreTlsAllocator(prev);

    const ffi_opts = toFfiOptions(options);
    const raw = oxc_parse_expression(source.ptr, source.len, &ffi_opts);
    const diagnostics: []const Diagnostic = if (raw.diagnostics_len == 0)
        &.{}
    else
        raw.diagnostics_ptr.?[0..raw.diagnostics_len];

    return .{
        .expression = if (raw.ok) raw.expression else null,
        .diagnostics = diagnostics,
        .allocator = allocator,
        .raw_arena = raw.allocator,
    };
}

// --- Internal TLS allocator helpers (shared with oxc_semantic) ---

threadlocal var tls_allocator: ?std.mem.Allocator = null;

pub fn setTlsAllocator(alloc: std.mem.Allocator) ?std.mem.Allocator {
    const prev = tls_allocator;
    tls_allocator = alloc;
    return prev;
}

pub fn restoreTlsAllocator(prev: ?std.mem.Allocator) void {
    tls_allocator = prev;
}

const FfiParseOptions = extern struct {
    language: u8,
    module_kind: u8,
    variant: u8,
    parse_regular_expression: bool,
    allow_return_outside_function: bool,
    preserve_parens: bool,
    allow_v8_intrinsics: bool,
    enable_ident_hashes: bool,
};

const FfiExpressionResult = extern struct {
    allocator: ?*anyopaque,
    expression: ?*const ast.Expression,
    diagnostics_ptr: ?[*]const Diagnostic,
    diagnostics_len: usize,
    ok: bool,
};

fn toFfiOptions(options: Options) FfiParseOptions {
    return .{
        .language = @backingInt(options.source_type.language),
        .module_kind = @backingInt(options.source_type.module_kind),
        .variant = @backingInt(options.source_type.variant),
        .parse_regular_expression = options.parse_regular_expression,
        .allow_return_outside_function = options.allow_return_outside_function,
        .preserve_parens = options.preserve_parens,
        .allow_v8_intrinsics = options.allow_v8_intrinsics,
        .enable_ident_hashes = options.enable_ident_hashes,
    };
}

extern fn oxc_parse(source_ptr: [*]const u8, source_len: usize, options: *const FfiParseOptions) callconv(.c) FfiParseResult;
extern fn oxc_parse_expression(source_ptr: [*]const u8, source_len: usize, options: *const FfiParseOptions) callconv(.c) FfiExpressionResult;
extern fn oxc_free(allocator: ?*anyopaque) callconv(.c) void;

export fn oxc_alloc(size: usize, align_bytes: usize) callconv(.c) ?[*]u8 {
    if (size == 0) return null;
    const alloc = tls_allocator orelse @panic("oxc_alloc called without active allocator");
    const alignment = std.mem.Alignment.fromByteUnits(align_bytes);
    return alloc.rawAlloc(size, alignment, @returnAddress());
}

export fn oxc_dealloc(ptr: ?[*]u8, size: usize, align_bytes: usize) callconv(.c) void {
    const p = ptr orelse return;
    if (size == 0) return;
    const alloc = tls_allocator orelse @panic("oxc_dealloc called without active allocator");
    const alignment = std.mem.Alignment.fromByteUnits(align_bytes);
    alloc.rawFree(p[0..size], alignment, @returnAddress());
}

export fn oxc_realloc(ptr: ?[*]u8, old_size: usize, align_bytes: usize, new_size: usize) callconv(.c) ?[*]u8 {
    const p = ptr orelse return oxc_alloc(new_size, align_bytes);
    if (new_size == 0) {
        oxc_dealloc(p, old_size, align_bytes);
        return null;
    }
    const alloc = tls_allocator orelse @panic("oxc_realloc called without active allocator");
    const alignment = std.mem.Alignment.fromByteUnits(align_bytes);
    return alloc.rawRemap(p[0..old_size], alignment, new_size, @returnAddress()) orelse blk: {
        const fresh = alloc.rawAlloc(new_size, alignment, @returnAddress()) orelse return null;
        const copy_len = @min(old_size, new_size);
        @memcpy(fresh[0..copy_len], p[0..copy_len]);
        alloc.rawFree(p[0..old_size], alignment, @returnAddress());
        break :blk fresh;
    };
}
