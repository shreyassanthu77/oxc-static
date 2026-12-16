//! Flat regular expression AST (`Regex`) and standalone parser (`Regex.parse`).
const std = @import("std");
const oxc_alloc = @import("oxc_alloc");
const types = @import("types.zig");
const Regex = @This();

tags: []types.RegexTag = &.{},
data: []types.RegexData = &.{},
spans: []types.Span = &.{},
bytes: []u8 = &.{},

pub const empty: Regex = .{};

/// Parse a standalone regular expression pattern and flags into a flat regex AST.
pub fn parse(allocator: std.mem.Allocator, pattern: []const u8, flags: []const u8) Result {
    const prev = oxc_alloc.setTlsAllocator(allocator);
    defer oxc_alloc.restoreTlsAllocator(prev);
    const raw = oxc_flat_parse_regex(pattern.ptr, pattern.len, flags.ptr, flags.len);
    return .{
        .regex = fromBuffer(raw.buffer),
        .diagnostics = if (raw.diagnostics_len == 0) &.{} else raw.diagnostics_ptr.?[0..raw.diagnostics_len],
        .allocator = allocator,
        .raw = raw,
    };
}

pub fn fromBuffer(buffer: types.RegexBuffer) Regex {
    return .{
        .tags = if (buffer.len == 0) &.{} else buffer.tags[0..buffer.len],
        .data = if (buffer.len == 0) &.{} else buffer.data[0..buffer.len],
        .spans = if (buffer.len == 0) &.{} else buffer.spans[0..buffer.len],
        .bytes = if (buffer.bytes_len == 0) &.{} else buffer.bytes[0..buffer.bytes_len],
    };
}

pub fn view(self: *const Regex) View {
    return .{
        .tags = self.tags,
        .data = self.data,
        .spans = self.spans,
        .bytes = self.bytes,
    };
}

/// Owned result of parsing a standalone regular expression pattern and flags.
pub const Result = struct {
    regex: Regex = .empty,
    diagnostics: []const types.Diagnostic = &.{},
    allocator: std.mem.Allocator = .failing,
    raw: ?types.RegexParseResult = null,

    pub const empty: Result = .{};

    pub fn deinit(self: *Result) void {
        if (self.raw) |raw| {
            const prev = oxc_alloc.setTlsAllocator(self.allocator);
            defer oxc_alloc.restoreTlsAllocator(prev);
            oxc_flat_regex_free(raw);
        }
        self.* = .empty;
    }

    /// Postorder root (`.pattern`) when parsing succeeded, or null on error.
    pub fn root(self: *const Result) ?types.RegexNode {
        if (self.regex.tags.len == 0) return null;
        return types.RegexNode.from(self.regex.tags.len - 1);
    }
};

/// Immutable, non-owning view of a flat regular expression AST.
pub const View = struct {
    tags: []const types.RegexTag = &.{},
    data: []const types.RegexData = &.{},
    spans: []const types.Span = &.{},
    bytes: []const u8 = &.{},

    pub const empty: View = .{};

    /// Top-down preorder traversal starting at `root_node`.
    pub fn walk(self: View, gpa: std.mem.Allocator, root_node: types.RegexNode) std.mem.Allocator.Error!Walk {
        var w: Walk = .{ .allocator = gpa, .view = self };
        errdefer w.deinit();
        try w.stack.append(gpa, .{ .enter = root_node });
        return w;
    }

    pub fn span(self: View, n: types.RegexNode) types.Span {
        return self.spans[n.index()];
    }

    pub fn subtreeSize(self: View, n: types.RegexNode) u32 {
        const i = n.index();
        return if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
    }

    /// Direct child nodes in reverse visitor order, skipping descendants.
    pub fn childrenReverse(self: View, n: types.RegexNode) ChildIterator {
        return .{
            .tags = self.tags,
            .data = self.data,
            .first = n.index() + 1 - self.subtreeSize(n),
            .end = n.index(),
        };
    }

    pub fn quantifier(self: View, n: types.RegexNode) ?Quantifier {
        const i = n.index();
        if (self.tags[i] != .quantifier) return null;
        const offset: usize = self.data[i].quantifier.offset;
        const flags = self.bytes[offset];
        const greedy = (flags & 1) != 0;
        const has_max = (flags & 2) != 0;
        const min = std.mem.bytesToValue(u64, self.bytes[offset + 1 ..][0..8]);
        const max = if (has_max) std.mem.bytesToValue(u64, self.bytes[offset + 9 ..][0..8]) else null;
        return .{ .min = min, .max = max, .greedy = greedy };
    }

    pub fn unicodePropertyEscape(self: View, n: types.RegexNode) ?UnicodePropertyEscape {
        const i = n.index();
        if (self.tags[i] != .unicode_property_escape) return null;
        const u = self.data[i].unicode_property_escape;
        const name = self.prefixed(u.offset);
        const value = if (u.has_value) self.prefixed(u.offset + 4 + name.len) else null;
        return .{
            .name = name,
            .value = value,
            .negative = u.negative,
            .strings = u.strings,
        };
    }

    pub fn capturingGroupName(self: View, n: types.RegexNode) ?[]const u8 {
        const i = n.index();
        if (self.tags[i] != .capturing_group) return null;
        const offset = self.data[i].capturing_group.name_offset;
        if (offset == 0xffff_ffff) return null;
        return self.prefixed(offset);
    }

    pub fn namedReference(self: View, n: types.RegexNode) ?[]const u8 {
        const i = n.index();
        if (self.tags[i] != .named_reference) return null;
        const text = self.data[i].named_reference;
        return self.bytes[text.offset..][0..text.len];
    }

    fn prefixed(self: View, offset: usize) []const u8 {
        const len = std.mem.bytesToValue(u32, self.bytes[offset..][0..4]);
        return self.bytes[offset + 4 ..][0..len];
    }
};

/// Left-to-right preorder traversal over a `Regex.View` with a reusable stack.
pub const Walk = struct {
    allocator: std.mem.Allocator = .failing,
    view: View = .empty,
    stack: std.ArrayList(Event) = .empty,
    pending_enter: types.OptRegexNode = .none,

    pub const empty: Walk = .{};

    pub fn deinit(self: *Walk) void {
        self.stack.deinit(self.allocator);
        self.* = .empty;
    }

    /// Reset and start walking `root_node` in `r`, reusing stack capacity.
    pub fn reset(self: *Walk, r: View, root_node: types.RegexNode) std.mem.Allocator.Error!void {
        self.view = r;
        self.pending_enter = .none;
        self.stack.clearRetainingCapacity();
        try self.stack.append(self.allocator, .{ .enter = root_node });
    }

    pub const Event = union(enum) {
        enter: types.RegexNode,
        leave: types.RegexNode,
    };

    pub fn next(self: *Walk) std.mem.Allocator.Error!?Event {
        if (self.pending_enter.unwrap()) |n| {
            self.pending_enter = .none;
            if (self.view.tags[n.index()].isLeaf()) {
                return .{ .leave = n };
            }
            var it = self.view.childrenReverse(n);
            const first_rev = it.next() orelse return .{ .leave = n };
            try self.stack.append(self.allocator, .{ .leave = n });
            try self.stack.append(self.allocator, .{ .enter = first_rev });
            while (it.next()) |child| {
                try self.stack.append(self.allocator, .{ .enter = child });
            }
        }
        const ev = self.stack.pop() orelse return null;
        if (ev == .enter) {
            self.pending_enter = ev.enter.opt();
        }
        return ev;
    }

    /// When called immediately after an `.enter` event, skips descending into
    /// that node's children and skips its matching `.leave` event. O(1).
    pub fn skip(self: *Walk) void {
        self.pending_enter = .none;
    }
};

pub const ChildIterator = struct {
    tags: []const types.RegexTag,
    data: []const types.RegexData,
    first: usize,
    end: usize,

    pub fn next(self: *ChildIterator) ?types.RegexNode {
        if (self.end == self.first) return null;
        const i = self.end - 1;
        const size: u32 = if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
        self.end -= size;
        return types.RegexNode.from(i);
    }
};

pub const Quantifier = struct {
    min: u64,
    max: ?u64,
    greedy: bool,
};

pub const UnicodePropertyEscape = struct {
    name: []const u8,
    value: ?[]const u8,
    negative: bool,
    strings: bool,
};

extern fn oxc_flat_parse_regex(
    pattern_ptr: [*]const u8,
    pattern_len: usize,
    flags_ptr: [*]const u8,
    flags_len: usize,
) callconv(.c) types.RegexParseResult;
extern fn oxc_flat_regex_free(result: types.RegexParseResult) callconv(.c) void;
