//! Left-to-right preorder traversal over a flat `Ast` with a reusable stack.
const std = @import("std");
const Ast = @import("root.zig");
const types = Ast.types;
const Walk = @This();

pub const Event = union(enum) {
    enter: types.Node,
    leave: types.Node,
};

ast: ?*const Ast = null,
stack: std.ArrayList(Event) = .empty,
pending_enter: types.OptNode = .none,

pub const empty: Walk = .{};

pub fn deinit(self: *Walk, gpa: std.mem.Allocator) void {
    self.stack.deinit(gpa);
    self.* = undefined;
}

/// Reset and start walking `root_node` in `ast`, reusing stack capacity.
pub fn start(self: *Walk, gpa: std.mem.Allocator, ast: *const Ast, root_node: types.Node) std.mem.Allocator.Error!void {
    self.ast = ast;
    self.pending_enter = .none;
    self.stack.clearRetainingCapacity();
    try self.stack.append(gpa, .{ .enter = root_node });
}

pub fn next(self: *Walk, gpa: std.mem.Allocator) std.mem.Allocator.Error!?Event {
    if (self.pending_enter.unwrap()) |n| {
        self.pending_enter = .none;
        const ast = self.ast.?;
        if (ast.tags[n.index()].isLeaf()) {
            return .{ .leave = n };
        }
        var it = ast.childrenReverse(n);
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
