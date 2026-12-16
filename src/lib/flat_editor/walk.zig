//! Left-to-right preorder traversal with optional replacement on enter.
const std = @import("std");
const Ast = @import("oxc_flat");
const Staging = @import("staging.zig");
const State = @import("state.zig");
const types = Ast.types;
const Walk = @This();

allocator: std.mem.Allocator = .failing,
state: ?*State = null,
stack: std.ArrayList(Ast.Walk.Event) = .empty,
pending_enter: types.OptNode = .none,
graft: Ast.Walk = .empty,
in_graft: bool = false,

pub const empty: Walk = .{};

pub fn deinit(self: *Walk) void {
    self.stack.deinit(self.allocator);
    self.graft.deinit();
    self.* = .empty;
}

/// Restart traversal from the root of the edited tree, reusing stack capacity.
pub fn restart(self: *Walk) std.mem.Allocator.Error!void {
    const s = self.state.?;
    std.debug.assert(s.tree != null);
    self.in_graft = false;
    self.pending_enter = .none;
    self.stack.clearRetainingCapacity();
    try self.stack.append(self.allocator, .{ .enter = s.tree.?.view().root() });
}

pub const Event = union(enum) {
    enter: State.Ref,
    leave: State.Ref,
};

pub fn next(self: *Walk) std.mem.Allocator.Error!?Event {
    const s = self.state.?;
    const ast = &s.tree.?;

    if (self.pending_enter.unwrap()) |node| {
        self.pending_enter = .none;
        if (!try self.pushChildren(s, ast, node)) {
            return .{ .leave = .{ .state = s, .index = @backingInt(node), .staged = false } };
        }
    }

    while (true) {
        if (self.in_graft) {
            // Refresh slices in case staging reallocated since the last step.
            self.graft.tags = s.staging.tags.items;
            self.graft.data = s.staging.data.items;
            if (try self.graft.next()) |event| return switch (event) {
                .enter => |n| .{ .enter = .{ .state = s, .index = @backingInt(n), .staged = true } },
                .leave => |n| .{ .leave = .{ .state = s, .index = @backingInt(n), .staged = true } },
            };
            self.in_graft = false;
        }

        const ev = self.stack.pop() orelse return null;
        if (ev == .leave) return .{ .leave = .{ .state = s, .index = @backingInt(ev.leave), .staged = false } };

        const i = ev.enter.index();
        if (s.tags[i] != State.marker) {
            self.pending_enter = ev.enter.opt();
            return .{ .enter = .{ .state = s, .index = @backingInt(ev.enter), .staged = false } };
        }

        try self.graft.reset(s.staging.tags.items, s.staging.data.items, .from(s.links[i].target.index()));
        self.in_graft = true;
    }
}

/// Skip the just-entered subtree and its matching leave.
pub fn skip(self: *Walk) void {
    if (self.in_graft) return self.graft.skip();
    self.pending_enter = .none;
}

pub const Resume = enum { visit, skip };

/// Replace the just-entered original node and visit the staged subtree or skip it.
/// If replacement fails, the original enter is still pending.
pub fn replaceCurrent(self: *Walk, replacement: Staging.Subtree, action: Resume) !void {
    std.debug.assert(self.state != null);
    std.debug.assert(!self.pending_enter.isNone());
    const s = self.state.?;
    const node = self.pending_enter.unwrap().?;
    // Prepare the graft before mutating state so OOM leaves the walk intact.
    if (action == .visit) {
        try self.graft.reset(s.staging.tags.items, s.staging.data.items, .from(replacement.index()));
    }
    try s.replace(node, replacement);
    self.pending_enter = .none;
    self.in_graft = action == .visit;
}

/// Push `leave` and direct children of `node` in reverse order. Returns false
/// for leaf nodes so the caller can emit `.leave` without touching the stack.
inline fn pushChildren(self: *Walk, s: *const State, ast: *const Ast, node: types.Node) std.mem.Allocator.Error!bool {
    const range = State.subtreeRange(ast.view(), node);
    var end = node.index();
    if (end == range.start) return false;

    try self.stack.append(self.allocator, .{ .leave = node });
    while (end > range.start) {
        const i = end - 1;
        try self.stack.append(self.allocator, .{ .enter = .from(i) });
        end -= s.slotSize(i);
    }
    return true;
}
