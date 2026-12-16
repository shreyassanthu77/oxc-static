//! Private editor state and redirect layout shared across editor submodules.
//!
//! A redirected original subtree `[start, end)` fills `tags[start..end]` with
//! `marker` (255) and writes `Redirect{ .size = end - start, .target }` to both
//! `links[start]` (read by forward/region walks) and `links[end - 1]` (read by
//! reverse child walks). `Redirect.size` intentionally shares offset 0 with
//! `types.Data.subtree_size`.
const std = @import("std");
const Ast = @import("oxc_flat");
const Staging = @import("staging.zig");
const types = Ast.types;
const State = @This();

tree: ?Ast = null,
staging: Staging = .{},
// Mutable views aliasing `tree.?.tags` and `tree.?.data`. Retired rows hold
// `marker` in `tags`, so access them as raw bytes, never as `Tag`.
tags: []u8 = &.{},
links: []Redirect = &.{},
/// Logical node count after applied edits (distinct from `tags.len`).
result_len: u32 = 0,
has_edits: bool = false,
has_redirects: bool = false,
// Direct leaf patches have no redirect marker, so track them in safety builds
// to assert that edits remain disjoint.
patched: std.bit_set.Dynamic = .{},

pub fn deinit(self: *State) void {
    if (self.tree) |*tree| {
        self.staging.deinit(tree.allocator);
        self.patched.deinit(tree.allocator);
        // Rust reconstructs a typed `Tag` slice when freeing an abandoned tree.
        if (self.has_redirects) @memset(self.tags, @backingInt(types.Tag.this_expression));
        tree.deinit();
    }
    self.* = .{};
}

pub fn replace(self: *State, target: types.Node, replacement: Staging.Subtree) !void {
    std.debug.assert(self.tree != null);
    std.debug.assert(self.staging.open_depth == 0);
    const tree = &self.tree.?;
    const i = target.index();
    const j = replacement.index();
    std.debug.assert(i < self.tags.len and j < self.staging.tags.items.len);
    std.debug.assert(self.tags[i] != marker);

    const range = subtreeRange(tree.view(), target);
    std.debug.assert(!self.hasOverlap(range));

    const tag = self.staging.tags.items[j];
    const data = self.staging.data.items[j];
    if (inlineEnd(tree.tags[i], tree.data[i]) and inlineEnd(tag, data)) {
        // Compatible leaf edit: no compressed ends, byte pool or structural indices change.
        if (std.debug.runtime_safety) {
            if (self.patched.capacity() == 0) {
                self.patched = try .initEmpty(tree.allocator, self.tags.len);
            }
            self.patched.set(i);
        }
        self.has_edits = true;
        self.tags[i] = @backingInt(tag);
        tree.data[i] = data;
        tree.starts[i] = self.staging.starts.items[j];
        return;
    }

    const old_size: u32 = @intCast(range.len());
    const new_size = self.staging.subtreeSize(replacement);
    self.result_len = std.math.add(u32, self.result_len - old_size, new_size) catch
        return error.TooManyNodes;
    self.has_edits = true;
    self.has_redirects = true;

    // Mark the whole range to catch overlapping edits. Forward/region walks read
    // the first link, while reverse child iteration reads the last.
    @memset(self.tags[range.start..range.end], marker);
    const redirect: Redirect = .{ .size = old_size, .target = replacement };
    self.links[range.start] = redirect;
    self.links[i] = redirect;
}

pub fn copyOriginalSubtree(self: *State, node: types.Node) !Staging.Subtree {
    std.debug.assert(self.tree != null);
    const tree = &self.tree.?;
    const i = node.index();
    std.debug.assert(i < self.tags.len and self.tags[i] != marker);
    const range = subtreeRange(tree.view(), node);
    std.debug.assert(!self.hasRedirectsIn(range));
    return self.staging.copySubtree(tree.allocator, tree.view(), node, null);
}

/// Physical subtree size of slot `i` in the original buffer, whether `i` is a
/// leaf, an interior node, or the end of a redirected range.
pub inline fn slotSize(self: *const State, i: usize) u32 {
    // `marker` (255) >= Tag.program and `Redirect.size` shares offset 0 with
    // `Data.subtree_size`, so one comparison covers all three slot kinds.
    return if (self.tags[i] < @backingInt(types.Tag.program)) 1 else self.links[i].size;
}

pub fn nextMarker(self: *const State, start: usize) usize {
    if (!self.has_redirects) return self.tags.len;
    return std.mem.findScalarPos(u8, self.tags, start, marker) orelse self.tags.len;
}

pub inline fn subtreeRange(view: Ast.View, node: types.Node) Staging.Range {
    const end = node.index() + 1;
    return .{ .start = end - view.subtreeSize(node), .end = end };
}

pub inline fn inlineEnd(tag: types.Tag, data: types.Data) bool {
    return tag.hasTokenLen() or (tag.isText() and !data.text.len.in_bytes);
}

inline fn hasRedirectsIn(self: *const State, range: Staging.Range) bool {
    return self.has_redirects and std.mem.findScalar(u8, self.tags[range.start..range.end], marker) != null;
}

inline fn hasOverlap(self: *const State, range: Staging.Range) bool {
    if (self.patched.capacity() != 0) {
        for (range.start..range.end) |k| {
            if (self.patched.isSet(k)) return true;
        }
    }
    if (self.has_redirects and range.len() > 1) {
        if (std.mem.findScalar(u8, self.tags[range.start .. range.end - 1], marker) != null) {
            return true;
        }
    }
    return false;
}

/// A node yielded by `Editor.Walk`.
pub const Ref = struct {
    state: *const State,
    index: u32,
    staged: bool,

    pub fn isOriginal(self: Ref) bool {
        return !self.staged;
    }

    pub fn originalNode(self: Ref) ?types.Node {
        return if (self.staged) null else .from(self.index);
    }

    pub fn tag(self: Ref) types.Tag {
        return if (self.staged)
            self.state.staging.tags.items[self.index]
        else
            self.state.tree.?.tags[self.index];
    }

    pub fn data(self: Ref) types.Data {
        return if (self.staged)
            self.state.staging.data.items[self.index]
        else
            self.state.tree.?.data[self.index];
    }

    pub fn span(self: Ref) types.Span {
        if (self.staged) {
            return .{
                .start = self.state.staging.starts.items[self.index],
                .end = self.state.staging.ends.items[self.index],
            };
        }
        return self.state.tree.?.view().span(.from(self.index));
    }

    pub fn decoded(self: Ref, source: []const u8) ?[]const u8 {
        if (self.staged) return self.state.staging.decoded(self.index, source);
        return self.state.tree.?.view().decoded(.from(self.index), source);
    }
};

pub const marker = 255;

pub const Redirect = extern struct { size: u32, target: Staging.Subtree };

comptime {
    for (std.meta.tags(types.Tag)) |tag| {
        if (@backingInt(tag) == marker) @compileError("editor redirect collides with a parser tag");
    }
    if (marker < @backingInt(types.Tag.program) or @sizeOf(types.Tag) != 1 or
        @sizeOf(Redirect) != @sizeOf(types.Data) or @alignOf(Redirect) > @alignOf(types.Data) or
        @offsetOf(Redirect, "size") != 0)
    {
        @compileError("incompatible flat layout");
    }
}
