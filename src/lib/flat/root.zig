//! Parse JavaScript, TypeScript and JSX directly into owned postorder columns.
//! Keep the source for spans, unescaped text, raw directives and module records.
const std = @import("std");
const oxc_alloc = @import("oxc_alloc");
const Ast = @This();

comptime {
    _ = oxc_alloc;
}

pub const types = @import("types.zig");
pub const Walk = @import("walk.zig");
pub const Regions = @import("regions.zig");
pub const Regex = @import("regex.zig");

tags: []const types.Tag,
data: []const types.Data,
starts: []const u32,
ends: []const u32,
end_bases: []const u32,
end_bits: []const u64,
bytes: []const u8,
comments: []const types.Comment,
regions: Regions,
regex: Regex,
diagnostics: []const types.Diagnostic,
module_record: ?*const types.ModuleRecord,
panicked: bool,
is_flow_language: bool,
allocator: std.mem.Allocator,
raw: types.ParseResult,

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
    const prev = oxc_alloc.setTlsAllocator(self.allocator);
    defer oxc_alloc.restoreTlsAllocator(prev);
    oxc_flat_free(self.raw);
    self.* = undefined;
}

pub fn root(self: *const Ast) types.Node {
    return types.Node.from(self.tags.len - 1);
}

/// Visit structural boundaries and uninterrupted runs of postorder nodes.
/// With regions disabled a nonempty AST yields a single run.
pub fn regionWalk(self: *const Ast) Regions.Walk {
    return .{ .regions = &self.regions, .len = self.tags.len };
}

pub fn end(self: *const Ast, n: types.Node) u32 {
    const i = n.index();
    const t = self.tags[i];
    if (t.hasTokenLen()) return self.starts[i] + self.data[i].token_len;
    if (t.isText() and !self.data[i].text.len.in_bytes) return self.starts[i] + self.data[i].text.offset;
    const chunk = i >> 6;
    const mask = ~@as(u64, 0) >> @intCast(63 - (i & 63));
    const rank = self.end_bases[chunk] + @popCount(self.end_bits[chunk] & mask);
    return self.ends[rank - 1];
}

pub fn span(self: *const Ast, n: types.Node) types.Span {
    return .{ .start = self.starts[n.index()], .end = self.end(n) };
}

/// Decoded names, strings, bigints, regex patterns, directives, hashbangs
/// and JSX text. For template elements returns cooked text or null for an
/// invalid tagged escape. JS strings can contain WTF-8 lone surrogates.
pub fn decoded(self: *const Ast, n: types.Node, source: []const u8) ?[]const u8 {
    const i = n.index();
    if (self.tags[i].isText()) {
        const value = self.data[i].text;
        const len: usize = value.len.len;
        if (value.len.in_bytes) return self.bytes[value.offset..][0..len];
        const prefix: usize = switch (self.tags[i]) {
            .private_identifier, .string_literal => 1,
            else => 0,
        };
        const pos = self.starts[i] + prefix;
        if (pos > source.len or len > source.len - pos) return null;
        return source[pos..][0..len];
    }
    switch (self.tags[i]) {
        .directive => {
            if (i == 0 or self.tags[i - 1] != .string_literal) return null;
            const child = self.span(types.Node.from(i - 1));
            if (child.end > source.len or child.end -| child.start < 2) return null;
            return source[child.start + 1 .. child.end - 1];
        },
        .reg_exp_literal => {
            const s = self.span(n);
            const flags_len: u32 = @popCount(@as(u8, @bitCast(self.data[i].reg_exp_literal.flags)));
            if (s.end > source.len or s.end -| s.start < 2 + flags_len) return null;
            return source[s.start + 1 .. s.end - 1 - flags_len];
        },
        .template_element => {
            const element = self.data[i].template_element;
            if (!element.has_cooked) return null;
            const raw = self.prefixed(element.offset);
            return self.prefixed(raw.len + 4 + element.offset);
        },
        else => return null,
    }
}

pub fn templateRaw(self: *const Ast, n: types.Node) ?[]const u8 {
    const i = n.index();
    if (self.tags[i] != .template_element) return null;
    return self.prefixed(self.data[i].template_element.offset);
}

/// Postorder root of the parsed regex AST in `self.regex` for a `.reg_exp_literal` node,
/// or null if `parse_regular_expression` was false, the pattern was invalid, or `n` is not a regex.
pub fn regexRoot(self: *const Ast, n: types.Node) ?types.RegexNode {
    const i = n.index();
    if (self.tags[i] != .reg_exp_literal) return null;
    return self.data[i].reg_exp_literal.pattern.unwrap();
}

pub fn subtreeSize(self: *const Ast, n: types.Node) u32 {
    const i = n.index();
    return if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
}

pub const ChildIterator = struct {
    ast: *const Ast,
    first: usize,
    end: usize,

    pub fn next(self: *ChildIterator) ?types.Node {
        if (self.end == self.first) return null;
        const child = types.Node.from(self.end - 1);
        self.end -= self.ast.subtreeSize(child);
        return child;
    }
};

/// Direct child nodes in reverse visitor order, skipping descendants.
pub fn childrenReverse(self: *const Ast, n: types.Node) ChildIterator {
    return .{
        .ast = self,
        .first = n.index() + 1 - self.subtreeSize(n),
        .end = n.index(),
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
        .comments = if (buffer.comments_len == 0) &.{} else buffer.comments[0..buffer.comments_len],
        .regions = Regions.fromBuffer(buffer.regions),
        .regex = Regex.fromBuffer(raw.regex),
        .diagnostics = if (raw.diagnostics_len == 0) &.{} else raw.diagnostics_ptr.?[0..raw.diagnostics_len],
        .module_record = raw.module_record,
        .panicked = raw.panicked,
        .is_flow_language = raw.is_flow_language,
        .allocator = allocator,
        .raw = raw,
    };
}

fn prefixed(self: *const Ast, offset: usize) []const u8 {
    const len = std.mem.bytesToValue(u32, self.bytes[offset..][0..4]);
    return self.bytes[offset + 4 ..][0..len];
}

extern fn oxc_flat_parse(source_ptr: [*]const u8, source_len: usize, options: *const types.Options) callconv(.c) types.ParseResult;
extern fn oxc_flat_parse_expression(source_ptr: [*]const u8, source_len: usize, options: *const types.Options) callconv(.c) types.ParseResult;
extern fn oxc_flat_free(result: types.ParseResult) callconv(.c) void;
