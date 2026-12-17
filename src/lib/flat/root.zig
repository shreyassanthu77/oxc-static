//! Parse JavaScript, TypeScript and JSX directly into owned postorder columns.
//! Keep the source for spans, unescaped text, raw directives and module records.
const std = @import("std");
const oxc_alloc = @import("oxc_alloc");
const Ast = @This();

pub const types = @import("types.zig");
pub const View = @import("view.zig");
pub const Walk = @import("walk.zig");
pub const Regex = @import("regex.zig");

tags: []types.Tag = &.{},
data: []types.Data = &.{},
starts: []u32 = &.{},
ends: []u32 = &.{},
end_bases: []u32 = &.{},
end_bits: []u64 = &.{},
bytes: []u8 = &.{},
atoms: []types.Atom = &.{},
comments: []types.Comment = &.{},
regex: Regex = .empty,
stats: types.ParseStats = .{},
diagnostics: []const types.Diagnostic = &.{},
module_record: ?*const types.ModuleRecord = null,
panicked: bool = false,
is_flow_language: bool = false,
allocator: std.mem.Allocator = .failing,
raw: ?types.ParseResult = null,

pub const empty: Ast = .{};

/// Keep the source alive until deinit when requesting a module record.
pub fn parse(allocator: std.mem.Allocator, source: []const u8, options: types.Options) Ast {
    const prev = oxc_alloc.setTlsAllocator(allocator);
    defer oxc_alloc.restoreTlsAllocator(prev);
    return init(allocator, oxc_flat_parse(source.ptr, source.len, &options));
}

/// Parse a single expression directly into a flat syntax tree.
/// On syntax error the tree is empty and diagnostics describe the failure.
pub fn parseExpression(allocator: std.mem.Allocator, source: []const u8, options: types.Options) Ast {
    const prev = oxc_alloc.setTlsAllocator(allocator);
    defer oxc_alloc.restoreTlsAllocator(prev);
    return init(allocator, oxc_flat_parse_expression(source.ptr, source.len, &options));
}

pub fn deinit(self: *Ast) void {
    if (self.raw) |raw| {
        const prev = oxc_alloc.setTlsAllocator(self.allocator);
        defer oxc_alloc.restoreTlsAllocator(prev);
        oxc_flat_free(raw);
    }
    self.* = .empty;
}

/// Return an immutable, non-owning view of this tree.
pub fn view(self: *const Ast) View {
    return .{
        .tags = self.tags,
        .data = self.data,
        .starts = self.starts,
        .ends = self.ends,
        .end_bases = self.end_bases,
        .end_bits = self.end_bits,
        .bytes = self.bytes,
        .atoms = self.atoms,
        .comments = self.comments,
        .regex = self.regex.view(),
    };
}

fn init(allocator: std.mem.Allocator, raw: types.ParseResult) Ast {
    const buffer = raw.buffer;
    const chunks = std.math.divCeil(usize, buffer.len, 64) catch unreachable;
    return .{
        .tags = if (buffer.len == 0) &.{} else buffer.tags[0..buffer.len],
        .data = if (buffer.len == 0) &.{} else buffer.data[0..buffer.len],
        .starts = if (buffer.len == 0) &.{} else buffer.starts[0..buffer.len],
        .ends = if (buffer.ends_len == 0) &.{} else buffer.ends[0..buffer.ends_len],
        .end_bases = if (chunks == 0) &.{} else buffer.end_bases[0..chunks],
        .end_bits = if (chunks == 0) &.{} else buffer.end_bits[0..chunks],
        .bytes = if (buffer.bytes_len == 0) &.{} else buffer.bytes[0..buffer.bytes_len],
        .atoms = if (buffer.atoms_len == 0) &.{} else buffer.atoms[0..buffer.atoms_len],
        .comments = if (buffer.comments_len == 0) &.{} else buffer.comments[0..buffer.comments_len],
        .regex = Regex.fromBuffer(raw.regex),
        .stats = raw.stats,
        .diagnostics = if (raw.diagnostics_len == 0) &.{} else raw.diagnostics_ptr.?[0..raw.diagnostics_len],
        .module_record = raw.module_record,
        .panicked = raw.panicked,
        .is_flow_language = raw.is_flow_language,
        .allocator = allocator,
        .raw = raw,
    };
}

comptime {
    _ = oxc_alloc;
}

extern fn oxc_flat_parse(source_ptr: [*]const u8, source_len: usize, options: *const types.Options) callconv(.c) types.ParseResult;
extern fn oxc_flat_parse_expression(source_ptr: [*]const u8, source_len: usize, options: *const types.Options) callconv(.c) types.ParseResult;
extern fn oxc_flat_free(result: types.ParseResult) callconv(.c) void;
