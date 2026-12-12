//! Convert an Oxc program or expression into an owned postorder array.
const std = @import("std");
const oxc = @import("oxc");
const types = @import("flat_types.zig");
const Buffer = types.Buffer;

pub const Node = types.Node;
pub const Data = types.Data;
pub const NoData = types.NoData;
pub const Tag = types.Tag;
pub const Flags = types.Flags;

/// The returned tree owns its nodes, and borrows neither the arena nor source.
pub fn fromProgram(allocator: std.mem.Allocator, program: *const oxc.ast.Program) Tree {
    const prev = oxc.setTlsAllocator(allocator);
    defer oxc.restoreTlsAllocator(prev);
    return Tree.init(allocator, oxc_flat_from_program(program));
}

pub fn fromExpression(allocator: std.mem.Allocator, expression: *const oxc.ast.Expression) Tree {
    const prev = oxc.setTlsAllocator(allocator);
    defer oxc.restoreTlsAllocator(prev);
    return Tree.init(allocator, oxc_flat_from_expression(expression));
}

pub const Tree = struct {
    nodes: []const Node,
    allocator: std.mem.Allocator,

    pub fn deinit(self: *Tree) void {
        const prev = oxc.setTlsAllocator(self.allocator);
        defer oxc.restoreTlsAllocator(prev);
        oxc_flat_free(.{ .ptr = self.nodes.ptr, .len = self.nodes.len });
        self.* = undefined;
    }

    pub fn root(self: Tree) usize {
        return self.nodes.len - 1;
    }

    pub fn subtree(self: Tree, index: usize) []const Node {
        const end = index + 1;
        return self.nodes[end - self.nodes[index].subtree_size .. end];
    }

    /// Direct child indices in reverse visitor order, skipping descendants.
    pub fn childrenReverse(self: Tree, index: usize) ChildIterator {
        return .{
            .nodes = self.nodes,
            .first = index + 1 - self.nodes[index].subtree_size,
            .end = index,
        };
    }

    fn init(allocator: std.mem.Allocator, buffer: Buffer) Tree {
        return .{ .nodes = buffer.ptr[0..buffer.len], .allocator = allocator };
    }
};

pub const ChildIterator = struct {
    nodes: []const Node,
    first: usize,
    end: usize,

    pub fn next(self: *ChildIterator) ?usize {
        if (self.end == self.first) return null;
        const child = self.end - 1;
        self.end -= self.nodes[child].subtree_size;
        return child;
    }
};

extern fn oxc_flat_from_program(program: *const oxc.ast.Program) callconv(.c) Buffer;
extern fn oxc_flat_from_expression(expression: *const oxc.ast.Expression) callconv(.c) Buffer;
extern fn oxc_flat_free(buffer: Buffer) callconv(.c) void;
