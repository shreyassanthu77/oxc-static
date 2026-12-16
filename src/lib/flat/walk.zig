//! Left-to-right preorder traversal over postorder AST columns.
const std = @import("std");
const types = @import("types.zig");
const Walk = @This();

allocator: std.mem.Allocator = .failing,
tags: []const types.Tag = &.{},
data: []const types.Data = &.{},
stack: std.ArrayList(Event) = .empty,
pending_enter: types.OptNode = .none,

pub const empty: Walk = .{};

pub fn init(
    gpa: std.mem.Allocator,
    tags: []const types.Tag,
    data: []const types.Data,
    root_node: types.Node,
) std.mem.Allocator.Error!Walk {
    var self: Walk = .{ .allocator = gpa, .tags = tags, .data = data };
    errdefer self.deinit();
    try self.stack.append(gpa, .{ .enter = root_node });
    return self;
}

pub fn deinit(self: *Walk) void {
    self.stack.deinit(self.allocator);
    self.* = .empty;
}

/// Reset and start walking `root_node`, reusing stack capacity.
pub fn reset(
    self: *Walk,
    tags: []const types.Tag,
    data: []const types.Data,
    root_node: types.Node,
) std.mem.Allocator.Error!void {
    self.tags = tags;
    self.data = data;
    self.pending_enter = .none;
    self.stack.clearRetainingCapacity();
    try self.stack.append(self.allocator, .{ .enter = root_node });
}

pub const Event = union(enum) {
    enter: types.Node,
    leave: types.Node,
};

pub fn next(self: *Walk) std.mem.Allocator.Error!?Event {
    if (self.pending_enter.unwrap()) |n| {
        self.pending_enter = .none;
        const i = n.index();
        if (self.tags[i].isLeaf()) {
            return .{ .leave = n };
        }
        const first = i + 1 - self.data[i].subtree_size;
        var end = i;
        if (end == first) return .{ .leave = n };
        try self.stack.append(self.allocator, .{ .leave = n });
        while (end > first) {
            const c = end - 1;
            try self.stack.append(self.allocator, .{ .enter = .from(c) });
            end -= if (self.tags[c].isLeaf()) 1 else self.data[c].subtree_size;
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
