//! Immutable, non-owning view of a flat syntax tree's columns.
const std = @import("std");
const types = @import("types.zig");
const Regions = @import("regions.zig");
const Regex = @import("regex.zig");
const Walk = @import("walk.zig");
const View = @This();

tags: []const types.Tag = &.{},
data: []const types.Data = &.{},
starts: []const u32 = &.{},
ends: []const u32 = &.{},
end_bases: []const u32 = &.{},
end_bits: []const u64 = &.{},
bytes: []const u8 = &.{},
comments: []const types.Comment = &.{},
regions: Regions.View = .empty,
regex: Regex.View = .empty,

pub const empty: View = .{};

pub fn root(self: View) types.Node {
    return types.Node.from(self.tags.len - 1);
}

/// Top-down preorder traversal starting at `root_node`.
pub fn walk(self: View, gpa: std.mem.Allocator, root_node: types.Node) std.mem.Allocator.Error!Walk {
    return Walk.init(gpa, self.tags, self.data, root_node);
}

/// Visit structural boundaries and uninterrupted runs of postorder nodes.
/// With regions disabled a nonempty AST yields a single run.
pub fn regionWalk(self: View) Regions.Walk {
    return .{ .regions = self.regions, .len = self.tags.len };
}

pub fn end(self: View, n: types.Node) u32 {
    const i = n.index();
    const t = self.tags[i];
    if (t.hasTokenLen()) return self.starts[i] + self.data[i].token_len;
    if (t.isText() and !self.data[i].text.len.in_bytes) return self.starts[i] + self.data[i].text.offset;
    const chunk = i >> 6;
    const mask = ~@as(u64, 0) >> @intCast(63 - (i & 63));
    const rank = self.end_bases[chunk] + @popCount(self.end_bits[chunk] & mask);
    return self.ends[rank - 1];
}

pub fn span(self: View, n: types.Node) types.Span {
    return .{ .start = self.starts[n.index()], .end = self.end(n) };
}

/// Decoded names, strings, bigints, regex patterns, directives, hashbangs
/// and JSX text. For template elements returns cooked text or null for an
/// invalid tagged escape. JS strings can contain WTF-8 lone surrogates.
pub fn decoded(self: View, n: types.Node, source: []const u8) ?[]const u8 {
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
            const child_node = types.Node.from(i - 1);
            const child = self.span(child_node);
            if (child.end -| child.start >= 2) {
                if (child.end > source.len) return null;
                return source[child.start + 1 .. child.end - 1];
            }
            return self.decoded(child_node, source);
        },
        .reg_exp_literal => {
            const re = self.data[i].reg_exp_literal;
            if (re.in_bytes) return self.prefixed(@as(usize, @backingInt(re.pattern)) + 4);
            const s = self.span(n);
            const flags_len: u32 = @popCount(@as(u8, @bitCast(re.flags)));
            if (s.end > source.len or s.end -| s.start < 2 + flags_len) return null;
            return source[s.start + 1 .. s.end - 1 - flags_len];
        },
        .template_element => {
            const element = self.data[i].template_element;
            if (!element.has_cooked) return null;
            const raw_text = self.prefixed(element.offset);
            return self.prefixed(raw_text.len + 4 + element.offset);
        },
        else => return null,
    }
}

pub fn templateRaw(self: View, n: types.Node) ?[]const u8 {
    const i = n.index();
    if (self.tags[i] != .template_element) return null;
    return self.prefixed(self.data[i].template_element.offset);
}

/// Postorder root of the parsed regex AST in `self.regex` for a `.reg_exp_literal` node,
/// or null if `parse_regular_expression` was false, the pattern was invalid, or `n` is not a regex.
pub fn regexRoot(self: View, n: types.Node) ?types.RegexNode {
    const i = n.index();
    if (self.tags[i] != .reg_exp_literal) return null;
    const re = self.data[i].reg_exp_literal;
    if (re.in_bytes) {
        const offset: usize = @backingInt(re.pattern);
        return std.mem.bytesToValue(types.OptRegexNode, self.bytes[offset..][0..4]).unwrap();
    }
    return re.pattern.unwrap();
}

pub fn subtreeSize(self: View, n: types.Node) u32 {
    const i = n.index();
    return if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
}

/// Direct child nodes in reverse visitor order, skipping descendants.
pub fn childrenReverse(self: View, n: types.Node) ChildIterator {
    return .{
        .tags = self.tags,
        .data = self.data,
        .first = n.index() + 1 - self.subtreeSize(n),
        .end = n.index(),
    };
}

pub const ChildIterator = struct {
    tags: []const types.Tag,
    data: []const types.Data,
    first: usize,
    end: usize,

    pub fn next(self: *ChildIterator) ?types.Node {
        if (self.end == self.first) return null;
        const i = self.end - 1;
        const size: u32 = if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
        self.end -= size;
        return types.Node.from(i);
    }
};

fn prefixed(self: View, offset: usize) []const u8 {
    const len = std.mem.bytesToValue(u32, self.bytes[offset..][0..4]);
    return self.bytes[offset + 4 ..][0..len];
}
