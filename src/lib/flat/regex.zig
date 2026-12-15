//! Flat regular expression AST (`Regex`) and standalone parser (`Regex.parse`).
const std = @import("std");
const oxc_alloc = @import("oxc_alloc");
const types = @import("types.zig");
const Regex = @This();

tags: []const types.RegexTag,
data: []const types.RegexData,
spans: []const types.Span,
bytes: []const u8,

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

/// Owned result of parsing a standalone regular expression pattern and flags.
pub const Result = struct {
    regex: Regex,
    diagnostics: []const types.Diagnostic,
    allocator: std.mem.Allocator,
    raw: types.RegexParseResult,

    pub fn deinit(self: *Result) void {
        const prev = oxc_alloc.setTlsAllocator(self.allocator);
        defer oxc_alloc.restoreTlsAllocator(prev);
        oxc_flat_regex_free(self.raw);
        self.* = undefined;
    }

    /// Postorder root (`.pattern`) when parsing succeeded, or null on error.
    pub fn root(self: *const Result) ?types.RegexNode {
        if (self.regex.tags.len == 0) return null;
        return types.RegexNode.from(self.regex.tags.len - 1);
    }
};

pub const ChildIterator = struct {
    regex: *const Regex,
    first: usize,
    end: usize,

    pub fn next(self: *ChildIterator) ?types.RegexNode {
        if (self.end == self.first) return null;
        const child = types.RegexNode.from(self.end - 1);
        self.end -= self.regex.subtreeSize(child);
        return child;
    }
};

/// Left-to-right preorder traversal over a `Regex` with a reusable stack.
pub const Walk = struct {
    pub const Event = union(enum) {
        enter: types.RegexNode,
        leave: types.RegexNode,
    };

    regex: ?*const Regex = null,
    stack: std.ArrayList(Event) = .empty,
    pending_enter: types.OptRegexNode = .none,

    pub const empty: Walk = .{};

    pub fn deinit(self: *Walk, gpa: std.mem.Allocator) void {
        self.stack.deinit(gpa);
        self.* = undefined;
    }

    /// Reset and start walking `root_node` in `regex`, reusing stack capacity.
    pub fn start(self: *Walk, gpa: std.mem.Allocator, regex: *const Regex, root_node: types.RegexNode) std.mem.Allocator.Error!void {
        self.regex = regex;
        self.pending_enter = .none;
        self.stack.clearRetainingCapacity();
        try self.stack.append(gpa, .{ .enter = root_node });
    }

    pub fn next(self: *Walk, gpa: std.mem.Allocator) std.mem.Allocator.Error!?Event {
        if (self.pending_enter.unwrap()) |n| {
            self.pending_enter = .none;
            const regex = self.regex.?;
            if (regex.tags[n.index()].isLeaf()) {
                return .{ .leave = n };
            }
            var it = regex.childrenReverse(n);
            const first_rev = it.next() orelse return .{ .leave = n };
            try self.stack.append(gpa, .{ .leave = n });
            try self.stack.append(gpa, .{ .enter = first_rev });
            while (it.next()) |child| {
                try self.stack.append(gpa, .{ .enter = child });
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

pub fn span(self: *const Regex, n: types.RegexNode) types.Span {
    return self.spans[n.index()];
}

pub fn subtreeSize(self: *const Regex, n: types.RegexNode) u32 {
    const i = n.index();
    return if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
}

/// Direct child nodes in reverse visitor order, skipping descendants.
pub fn childrenReverse(self: *const Regex, n: types.RegexNode) ChildIterator {
    return .{
        .regex = self,
        .first = n.index() + 1 - self.subtreeSize(n),
        .end = n.index(),
    };
}

pub fn quantifier(self: *const Regex, n: types.RegexNode) ?Quantifier {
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

pub fn unicodePropertyEscape(self: *const Regex, n: types.RegexNode) ?UnicodePropertyEscape {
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

pub fn capturingGroupName(self: *const Regex, n: types.RegexNode) ?[]const u8 {
    const i = n.index();
    if (self.tags[i] != .capturing_group) return null;
    const offset = self.data[i].capturing_group.name_offset;
    if (offset == 0xffff_ffff) return null;
    return self.prefixed(offset);
}

pub fn namedReference(self: *const Regex, n: types.RegexNode) ?[]const u8 {
    const i = n.index();
    if (self.tags[i] != .named_reference) return null;
    const text = self.data[i].named_reference;
    return self.bytes[text.offset..][0..text.len];
}

fn prefixed(self: *const Regex, offset: usize) []const u8 {
    const len = std.mem.bytesToValue(u32, self.bytes[offset..][0..4]);
    return self.bytes[offset + 4 ..][0..len];
}

extern fn oxc_flat_parse_regex(
    pattern_ptr: [*]const u8,
    pattern_len: usize,
    flags_ptr: [*]const u8,
    flags_len: usize,
) callconv(.c) types.RegexParseResult;
extern fn oxc_flat_regex_free(result: types.RegexParseResult) callconv(.c) void;
