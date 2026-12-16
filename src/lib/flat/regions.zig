//! Preorder structural index over postorder AST rows. A program has one
//! root; a standalone expression may have zero or more root regions.
const types = @import("types.zig");
const Regions = @This();
const Id = types.RegionId;

first: []types.Node = &.{},
last: []types.Node = &.{},
parent: []types.OptRegionId = &.{},
after: []u32 = &.{},

pub const empty: Regions = .{};

pub fn view(self: Regions) View {
    return .{
        .first = self.first,
        .last = self.last,
        .parent = self.parent,
        .after = self.after,
    };
}

pub fn fromBuffer(raw: types.RegionBuffer) Regions {
    if (raw.len == 0) return .empty;
    return .{
        .first = raw.first[0..raw.len],
        .last = raw.last[0..raw.len],
        .parent = raw.parent[0..raw.len],
        .after = raw.after[0..raw.len],
    };
}

/// Immutable, non-owning view of structural region columns.
pub const View = struct {
    first: []const types.Node = &.{},
    last: []const types.Node = &.{},
    parent: []const types.OptRegionId = &.{},
    after: []const u32 = &.{},

    pub const empty: View = .{};

    pub fn firstChild(self: View, id: Id) ?Id {
        const next = id.index() + 1;
        return if (next < self.after[id.index()]) Id.from(next) else null;
    }

    pub fn nextSibling(self: View, id: Id) ?Id {
        const next = self.after[id.index()];
        const end = if (self.parent[id.index()].unwrap()) |p| self.after[p.index()] else self.first.len;
        return if (next < end) Id.from(next) else null;
    }
};

/// Stackless traversal. Each `nodes` run is a half-open range of postorder
/// indices, including the region's own root row just before its `leave`.
pub const Walk = struct {
    regions: View,
    len: usize,
    row: usize = 0,
    upcoming: usize = 0,
    current: ?Id = null,

    pub const Event = union(enum) {
        enter: Id,
        nodes: struct { start: usize, end: usize },
        leave: Id,
    };

    pub fn next(self: *Walk) ?Event {
        const r = self.regions;
        var end = self.len;
        if (self.current) |id| {
            end = r.last[id.index()].index() + 1;
            if (self.row == end) {
                self.current = r.parent[id.index()].unwrap();
                return .{ .leave = id };
            }
        }
        if (self.row == self.len) return null;
        if (self.upcoming < r.first.len) {
            const first = r.first[self.upcoming].index();
            if (self.row == first) {
                const id = Id.from(self.upcoming);
                self.current = id;
                self.upcoming += 1;
                return .{ .enter = id };
            }
            end = @min(end, first);
        }
        const start = self.row;
        self.row = end;
        return .{ .nodes = .{ .start = start, .end = end } };
    }

    /// Immediately after `enter`, skip this region and its `leave` in O(1).
    pub fn skip(self: *Walk) void {
        const i = self.current.?.index();
        self.row = self.regions.last[i].index() + 1;
        self.upcoming = self.regions.after[i];
        self.current = self.regions.parent[i].unwrap();
    }
};
