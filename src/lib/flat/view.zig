//! Immutable, non-owning view of a flat syntax tree's columns.
const std = @import("std");
const types = @import("types.zig");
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
atoms: []const types.Atom = &.{},
comments: []const types.Comment = &.{},
regex: Regex.View = .empty,

pub const empty: View = .{};

pub fn root(self: View) types.Node {
    return types.Node.from(self.tags.len - 1);
}

/// Top-down preorder traversal starting at `root_node`.
pub fn walk(self: View, gpa: std.mem.Allocator, root_node: types.Node) std.mem.Allocator.Error!Walk {
    return Walk.init(gpa, self.tags, self.data, root_node);
}

/// Build a dense parent-index table (`parents[child] = parent`, `parents[root] = .none`)
/// in a single O(N) pass over the postorder tree. Caller owns the returned slice.
pub fn buildParents(self: View, allocator: std.mem.Allocator) std.mem.Allocator.Error![]types.OptNode {
    const parents = try allocator.alloc(types.OptNode, self.tags.len);
    if (self.tags.len == 0) return parents;
    parents[self.tags.len - 1] = .none;
    for (0..self.tags.len) |i| {
        if (self.tags[i].isLeaf()) continue;
        const parent = types.Node.from(i).opt();
        var it = self.childrenReverse(types.Node.from(i));
        while (it.next()) |child| {
            parents[child.index()] = parent;
        }
    }
    return parents;
}

/// UTF-8 text of an interned identifier atom. Does not require the original source.
pub fn atomText(self: View, id: types.AtomId) []const u8 {
    if (id.predefinedText()) |s| return s;
    const entry = self.atoms[id.dynamicIndex()];
    return self.bytes[entry.offset..][0..entry.len];
}

/// Precomputed `Wyhash(0, atomText(id))` for an interned identifier atom.
pub fn atomHash(self: View, id: types.AtomId) u64 {
    if (id.predefinedHash()) |h| return h;
    return self.atoms[id.dynamicIndex()].hash;
}

/// Return the interned `AtomId` of an identifier leaf node (`tags[n].isIdent()`).
pub inline fn identAtom(self: View, n: types.Node) types.AtomId {
    const i = n.index();
    std.debug.assert(self.tags[i].isIdent());
    return self.data[i].ident.atom;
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
    if (self.tags[i].isIdent()) {
        return self.atomText(self.data[i].ident.atom);
    }
    if (self.tags[i].isText()) {
        const value = self.data[i].text;
        const len: usize = value.len.len;
        if (value.len.in_bytes) return self.bytes[value.offset..][0..len];
        const prefix: usize = if (self.tags[i] == .string_literal) 1 else 0;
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
