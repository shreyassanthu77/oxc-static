//! Private append-only flat postorder staging buffer owned by `Editor`.
const std = @import("std");
const Ast = @import("oxc_flat");
const types = Ast.types;
const Allocator = std.mem.Allocator;
const Staging = @This();

tags: std.ArrayList(types.Tag) = .empty,
data: std.ArrayList(types.Data) = .empty,
starts: std.ArrayList(u32) = .empty,
ends: std.ArrayList(u32) = .empty,
bytes: std.ArrayList(u8) = .empty,
regions: Regions = .empty,
regex: Regex = .empty,
/// Offsets in `bytes` holding a non-none `OptRegexNode` for `in_bytes` regex
/// literals, relocated once during compaction.
regex_byte_offsets: std.ArrayList(u32) = .empty,
open_depth: u32 = 0,

/// Handle to a replacement subtree staged inside an `Editor`.
pub const Subtree = enum(u32) {
    _,

    pub inline fn index(self: Subtree) usize {
        return @backingInt(self);
    }

    pub inline fn from(i: usize) Subtree {
        return @fromBackingInt(@as(u32, @intCast(i)));
    }
};

/// Open interior node started by `Editor.begin` and closed by `Editor.end`.
pub const Mark = struct {
    start: u32,
    tag: types.Tag,
    region: types.OptRegionId,
};

pub fn deinit(self: *Staging, gpa: Allocator) void {
    self.tags.deinit(gpa);
    self.data.deinit(gpa);
    self.starts.deinit(gpa);
    self.ends.deinit(gpa);
    self.bytes.deinit(gpa);
    self.regions.deinit(gpa);
    self.regex.deinit(gpa);
    self.regex_byte_offsets.deinit(gpa);
    self.* = .{};
}

pub fn leaf(self: *Staging, gpa: Allocator, tag: types.Tag) !Subtree {
    std.debug.assert(tag.hasTokenLen() and tag != .boolean_literal);
    return self.appendRow(gpa, tag, .{ .token_len = 0 }, 0, 0);
}

pub fn booleanLiteral(self: *Staging, gpa: Allocator, value: bool) !Subtree {
    return self.appendRow(gpa, .boolean_literal, .{ .boolean_literal = .{ .len = 0, .value = value } }, 0, 0);
}

pub fn numericLiteral(self: *Staging, gpa: Allocator, value: f64) !Subtree {
    return self.appendRow(gpa, .numeric_literal, .{ .numeric_literal = value }, 0, 0);
}

pub fn text(self: *Staging, gpa: Allocator, tag: types.Tag, value: []const u8) !Subtree {
    std.debug.assert(tag.isText());
    if (value.len > std.math.maxInt(u31)) return error.PoolTooLarge;
    const saved_bytes = self.bytes.items.len;
    errdefer self.bytes.shrinkRetainingCapacity(saved_bytes);

    const off = try self.appendBytes(gpa, value);
    const row_data: types.Data = .{
        .text = .{
            .offset = off,
            .len = .{ .len = @intCast(value.len), .in_bytes = true },
        },
    };
    return self.appendRow(gpa, tag, row_data, 0, 0);
}

pub fn regExpLiteral(self: *Staging, gpa: Allocator, pattern: []const u8, flags: types.RegExpFlags) !Subtree {
    const saved_bytes = self.bytes.items.len;
    errdefer self.bytes.shrinkRetainingCapacity(saved_bytes);

    const off = try self.appendRegexBytes(gpa, .none, pattern);
    const row_data: types.Data = .{
        .reg_exp_literal = .{
            .pattern = @fromBackingInt(off),
            .flags = flags,
            .in_bytes = true,
        },
    };
    return self.appendRow(gpa, .reg_exp_literal, row_data, 0, 0);
}

pub fn begin(self: *Staging, gpa: Allocator, tag: types.Tag) !Mark {
    std.debug.assert(!tag.isLeaf());
    if (self.tags.items.len >= std.math.maxInt(u32)) return error.TooManyNodes;
    const start: u32 = @intCast(self.tags.items.len);
    const region = if (tag.isRegion()) try self.regions.open(gpa, .from(start)) else types.OptRegionId.none;
    self.open_depth += 1;
    return .{ .start = start, .tag = tag, .region = region };
}

pub fn end(self: *Staging, gpa: Allocator, mark: Mark, data: types.Data) !Subtree {
    std.debug.assert(self.open_depth > 0);
    std.debug.assert(mark.region == .none or mark.region == self.regions.current);
    const size = std.math.add(u32, @intCast(self.tags.items.len - mark.start), 1) catch
        return error.TooManyNodes;
    var row_data = data;
    row_data.subtree_size = size;
    const sub = try self.appendRow(gpa, mark.tag, row_data, 0, 0);
    self.open_depth -= 1;
    if (mark.region.unwrap()) |rid| self.regions.close(rid, .from(sub.index()));
    return sub;
}

/// Copy a subtree from `view` into staging. When `source` is null (copying from
/// the edited tree itself), original spans and unescaped text references are
/// preserved. When `source` is provided (external tree), spans become synthetic
/// `(0, 0)` and text/regex patterns are internalized into the byte pool.
pub fn copySubtree(
    self: *Staging,
    gpa: Allocator,
    view: Ast.View,
    node: types.Node,
    source: ?[]const u8,
) !Subtree {
    const sub_end = node.index() + 1;
    const sub_start = sub_end - view.subtreeSize(node);
    const count = sub_end - sub_start;
    if (self.tags.items.len + count > std.math.maxInt(u32)) return error.TooManyNodes;

    const saved_nodes = self.tags.items.len;
    const saved_bytes = self.bytes.items.len;
    const saved_regions = self.regions.len();
    const saved_regex_nodes = self.regex.tags.items.len;
    const saved_regex_bytes = self.regex.bytes.items.len;
    const saved_regex_offsets = self.regex_byte_offsets.items.len;
    errdefer {
        self.tags.shrinkRetainingCapacity(saved_nodes);
        self.data.shrinkRetainingCapacity(saved_nodes);
        self.starts.shrinkRetainingCapacity(saved_nodes);
        self.ends.shrinkRetainingCapacity(saved_nodes);
        self.bytes.shrinkRetainingCapacity(saved_bytes);
        self.regions.shrink(saved_regions);
        self.regex.shrink(saved_regex_nodes, saved_regex_bytes);
        self.regex_byte_offsets.shrinkRetainingCapacity(saved_regex_offsets);
    }

    try self.tags.ensureUnusedCapacity(gpa, count);
    try self.data.ensureUnusedCapacity(gpa, count);
    try self.starts.ensureUnusedCapacity(gpa, count);
    try self.ends.ensureUnusedCapacity(gpa, count);

    for (sub_start..sub_end) |i| {
        const tag = view.tags[i];
        var row_data = view.data[i];
        const start_pos: u32 = if (source == null) view.starts[i] else 0;
        const end_pos: u32 = if (source == null) view.end(.from(i)) else 0;

        if (tag.isText()) {
            if (row_data.text.len.in_bytes) {
                const len: usize = row_data.text.len.len;
                const off = try self.appendBytes(gpa, view.bytes[row_data.text.offset..][0..len]);
                row_data.text.offset = off;
            } else if (source) |src| {
                const txt = view.decoded(.from(i), src) orelse "";
                if (txt.len > std.math.maxInt(u31)) return error.PoolTooLarge;
                const off = try self.appendBytes(gpa, txt);
                row_data.text = .{
                    .offset = off,
                    .len = .{ .len = @intCast(txt.len), .in_bytes = true },
                };
            }
        } else if (tag == .template_element) {
            const old_off: usize = row_data.template_element.offset;
            const raw = prefixed(view.bytes, old_off);
            var total = 4 + raw.len;
            if (row_data.template_element.has_cooked) {
                total += 4 + prefixed(view.bytes, old_off + total).len;
            }
            const off = try self.appendBytes(gpa, view.bytes[old_off..][0..total]);
            row_data.template_element.offset = off;
        } else if (tag == .reg_exp_literal) {
            const copied_regex: ?types.RegexNode = if (view.regexRoot(.from(i))) |rr|
                try self.regex.copySubtree(gpa, view.regex, rr, source == null)
            else
                null;
            const new_pat: types.OptRegexNode = if (copied_regex) |r| r.opt() else .none;

            if (source != null or row_data.reg_exp_literal.in_bytes) {
                const pat_text = view.decoded(.from(i), source orelse "") orelse "";
                const off = try self.appendRegexBytes(gpa, new_pat, pat_text);
                if (copied_regex != null) try self.regex_byte_offsets.append(gpa, off);
                row_data.reg_exp_literal.pattern = @fromBackingInt(off);
                row_data.reg_exp_literal.in_bytes = true;
            } else {
                row_data.reg_exp_literal.pattern = new_pat;
            }
        }

        self.tags.appendAssumeCapacity(tag);
        self.data.appendAssumeCapacity(row_data);
        self.starts.appendAssumeCapacity(start_pos);
        self.ends.appendAssumeCapacity(end_pos);
    }

    if (!view.tags[sub_end - 1].isLeaf() and view.regions.first.len != 0) {
        try self.regions.copyRange(gpa, view.regions, sub_start, sub_end, saved_nodes);
    }

    return .from(self.tags.items.len - 1);
}

pub inline fn subtreeSize(self: *const Staging, sub: Subtree) u32 {
    const i = sub.index();
    return if (self.tags.items[i].isLeaf()) 1 else self.data.items[i].subtree_size;
}

pub inline fn subtreeRange(self: *const Staging, sub: Subtree) Range {
    const end_idx = sub.index() + 1;
    return .{ .start = end_idx - self.subtreeSize(sub), .end = end_idx };
}

pub fn decoded(self: *const Staging, i: usize, source: []const u8) ?[]const u8 {
    const tag = self.tags.items[i];
    if (tag.isText()) {
        const value = self.data.items[i].text;
        const len: usize = value.len.len;
        if (value.len.in_bytes) return self.bytes.items[value.offset..][0..len];
        const prefix: usize = switch (tag) {
            .private_identifier, .string_literal => 1,
            else => 0,
        };
        const pos = self.starts.items[i] + prefix;
        if (pos > source.len or len > source.len - pos) return null;
        return source[pos..][0..len];
    }
    switch (tag) {
        .directive => {
            if (i == 0 or self.tags.items[i - 1] != .string_literal) return null;
            const s = self.starts.items[i - 1];
            const e = self.ends.items[i - 1];
            if (e -| s >= 2) {
                if (e > source.len) return null;
                return source[s + 1 .. e - 1];
            }
            return self.decoded(i - 1, source);
        },
        .reg_exp_literal => {
            const re = self.data.items[i].reg_exp_literal;
            if (re.in_bytes) return prefixed(self.bytes.items, @as(usize, @backingInt(re.pattern)) + 4);
            const s = self.starts.items[i];
            const e = self.ends.items[i];
            const flags_len: u32 = @popCount(@as(u8, @bitCast(re.flags)));
            if (e > source.len or e -| s < 2 + flags_len) return null;
            return source[s + 1 .. e - 1 - flags_len];
        },
        .template_element => {
            const element = self.data.items[i].template_element;
            if (!element.has_cooked) return null;
            const raw_text = prefixed(self.bytes.items, element.offset);
            return prefixed(self.bytes.items, element.offset + 4 + raw_text.len);
        },
        else => return null,
    }
}

fn appendRow(
    self: *Staging,
    gpa: Allocator,
    tag: types.Tag,
    row_data: types.Data,
    start: u32,
    end_pos: u32,
) !Subtree {
    if (self.tags.items.len >= std.math.maxInt(u32)) return error.TooManyNodes;
    try self.tags.ensureUnusedCapacity(gpa, 1);
    try self.data.ensureUnusedCapacity(gpa, 1);
    try self.starts.ensureUnusedCapacity(gpa, 1);
    try self.ends.ensureUnusedCapacity(gpa, 1);
    const idx = self.tags.items.len;
    self.tags.appendAssumeCapacity(tag);
    self.data.appendAssumeCapacity(row_data);
    self.starts.appendAssumeCapacity(start);
    self.ends.appendAssumeCapacity(end_pos);
    return .from(idx);
}

fn appendBytes(self: *Staging, gpa: Allocator, slice: []const u8) !u32 {
    const new_len = std.math.add(usize, self.bytes.items.len, slice.len) catch return error.PoolTooLarge;
    if (new_len > std.math.maxInt(u32)) return error.PoolTooLarge;
    const off: u32 = @intCast(self.bytes.items.len);
    try self.bytes.appendSlice(gpa, slice);
    return off;
}

fn appendRegexBytes(self: *Staging, gpa: Allocator, pattern: types.OptRegexNode, text_bytes: []const u8) !u32 {
    const extra = std.math.add(usize, 8, text_bytes.len) catch return error.PoolTooLarge;
    const new_len = std.math.add(usize, self.bytes.items.len, extra) catch return error.PoolTooLarge;
    if (new_len > std.math.maxInt(u32)) return error.PoolTooLarge;
    const off: u32 = @intCast(self.bytes.items.len);
    try self.bytes.ensureUnusedCapacity(gpa, extra);
    self.bytes.appendSliceAssumeCapacity(&std.mem.toBytes(pattern));
    self.bytes.appendSliceAssumeCapacity(&std.mem.toBytes(@as(u32, @intCast(text_bytes.len))));
    self.bytes.appendSliceAssumeCapacity(text_bytes);
    return off;
}

fn prefixed(bytes: []const u8, offset: usize) []const u8 {
    const len = std.mem.bytesToValue(u32, bytes[offset..][0..4]);
    return bytes[offset + 4 ..][0..len];
}

pub const Range = struct {
    start: usize,
    end: usize,

    pub inline fn len(self: Range) usize {
        return self.end - self.start;
    }
};

// Lower bound in preorder, excluding ancestors that share the first row.
pub fn regionStart(r: Ast.Regions.View, start: usize, end_idx: usize) usize {
    var lo: usize = 0;
    var hi = r.first.len;
    while (lo < hi) {
        const mid = lo + (hi - lo) / 2;
        const first = r.first[mid].index();
        if (first < start or (first == start and r.last[mid].index() >= end_idx))
            lo = mid + 1
        else
            hi = mid;
    }
    return lo;
}

const Regions = struct {
    first: std.ArrayList(types.Node) = .empty,
    last: std.ArrayList(types.Node) = .empty,
    parent: std.ArrayList(types.OptRegionId) = .empty,
    after: std.ArrayList(u32) = .empty,
    current: types.OptRegionId = .none,

    const empty: Regions = .{};

    fn deinit(self: *Regions, gpa: Allocator) void {
        self.first.deinit(gpa);
        self.last.deinit(gpa);
        self.parent.deinit(gpa);
        self.after.deinit(gpa);
        self.* = .empty;
    }

    fn len(self: *const Regions) usize {
        return self.first.items.len;
    }

    fn shrink(self: *Regions, new_len: usize) void {
        self.first.shrinkRetainingCapacity(new_len);
        self.last.shrinkRetainingCapacity(new_len);
        self.parent.shrinkRetainingCapacity(new_len);
        self.after.shrinkRetainingCapacity(new_len);
    }

    pub fn view(self: *const Regions) Ast.Regions.View {
        return .{
            .first = self.first.items,
            .last = self.last.items,
            .parent = self.parent.items,
            .after = self.after.items,
        };
    }

    fn open(self: *Regions, gpa: Allocator, first_node: types.Node) !types.OptRegionId {
        if (self.first.items.len >= std.math.maxInt(u32)) return error.TooManyNodes;
        try self.first.ensureUnusedCapacity(gpa, 1);
        try self.last.ensureUnusedCapacity(gpa, 1);
        try self.parent.ensureUnusedCapacity(gpa, 1);
        try self.after.ensureUnusedCapacity(gpa, 1);
        const id: u32 = @intCast(self.first.items.len);
        self.first.appendAssumeCapacity(first_node);
        self.last.appendAssumeCapacity(undefined);
        self.parent.appendAssumeCapacity(self.current);
        self.after.appendAssumeCapacity(undefined);
        const opt: types.OptRegionId = @fromBackingInt(id);
        self.current = opt;
        return opt;
    }

    fn close(self: *Regions, id: types.RegionId, last_node: types.Node) void {
        const i = id.index();
        self.last.items[i] = last_node;
        self.after.items[i] = @intCast(self.first.items.len);
        self.current = self.parent.items[i];
    }

    fn copyRange(
        self: *Regions,
        gpa: Allocator,
        src: Ast.Regions.View,
        sub_start: usize,
        sub_end: usize,
        base_node: usize,
    ) !void {
        const r_start = regionStart(src, sub_start, sub_end);
        var r_end = r_start;
        while (r_end < src.first.len and src.first[r_end].index() < sub_end) {
            r_end = src.after[r_end];
        }
        const count = r_end - r_start;
        if (count == 0) return;

        const base_reg = self.first.items.len;
        if (base_reg + count >= std.math.maxInt(u32)) return error.TooManyNodes;
        try self.first.ensureUnusedCapacity(gpa, count);
        try self.last.ensureUnusedCapacity(gpa, count);
        try self.parent.ensureUnusedCapacity(gpa, count);
        try self.after.ensureUnusedCapacity(gpa, count);

        for (r_start..r_end) |k| {
            self.first.appendAssumeCapacity(.from(base_node + (src.first[k].index() - sub_start)));
            self.last.appendAssumeCapacity(.from(base_node + (src.last[k].index() - sub_start)));
            const new_parent: types.OptRegionId = if (src.parent[k].unwrap()) |p| blk: {
                if (p.index() >= r_start) {
                    break :blk @fromBackingInt(@as(u32, @intCast(base_reg + (p.index() - r_start))));
                }
                break :blk self.current;
            } else self.current;
            self.parent.appendAssumeCapacity(new_parent);
            self.after.appendAssumeCapacity(@intCast(base_reg + (src.after[k] - r_start)));
        }
    }
};

const Regex = struct {
    tags: std.ArrayList(types.RegexTag) = .empty,
    data: std.ArrayList(types.RegexData) = .empty,
    spans: std.ArrayList(types.Span) = .empty,
    bytes: std.ArrayList(u8) = .empty,

    const empty: Regex = .{};

    fn deinit(self: *Regex, gpa: Allocator) void {
        self.tags.deinit(gpa);
        self.data.deinit(gpa);
        self.spans.deinit(gpa);
        self.bytes.deinit(gpa);
        self.* = .empty;
    }

    fn shrink(self: *Regex, nodes: usize, byte_len: usize) void {
        self.tags.shrinkRetainingCapacity(nodes);
        self.data.shrinkRetainingCapacity(nodes);
        self.spans.shrinkRetainingCapacity(nodes);
        self.bytes.shrinkRetainingCapacity(byte_len);
    }

    fn copySubtree(
        self: *Regex,
        gpa: Allocator,
        src: Ast.Regex.View,
        root: types.RegexNode,
        keep_spans: bool,
    ) !types.RegexNode {
        const sub_end = root.index() + 1;
        const sub_start = sub_end - src.subtreeSize(root);
        const count = sub_end - sub_start;
        if (self.tags.items.len + count >= std.math.maxInt(u32)) return error.TooManyNodes;

        try self.tags.ensureUnusedCapacity(gpa, count);
        try self.data.ensureUnusedCapacity(gpa, count);
        try self.spans.ensureUnusedCapacity(gpa, count);

        for (sub_start..sub_end) |i| {
            const tag = src.tags[i];
            var row = src.data[i];
            switch (tag) {
                .quantifier => {
                    const old_off: usize = row.quantifier.offset;
                    const len: usize = if ((src.bytes[old_off] & 2) != 0) 17 else 9;
                    row.quantifier.offset = try self.appendBytes(gpa, src.bytes[old_off..][0..len]);
                },
                .unicode_property_escape => {
                    const u = row.unicode_property_escape;
                    const old_off: usize = u.offset;
                    var total = 4 + prefixed(src.bytes, old_off).len;
                    if (u.has_value) total += 4 + prefixed(src.bytes, old_off + total).len;
                    row.unicode_property_escape.offset = try self.appendBytes(gpa, src.bytes[old_off..][0..total]);
                },
                .capturing_group => {
                    const old_off = row.capturing_group.name_offset;
                    if (old_off != 0xffff_ffff) {
                        const total = 4 + prefixed(src.bytes, old_off).len;
                        row.capturing_group.name_offset = try self.appendBytes(gpa, src.bytes[old_off..][0..total]);
                    }
                },
                .named_reference => {
                    const nr = row.named_reference;
                    row.named_reference.offset = try self.appendBytes(gpa, src.bytes[nr.offset..][0..nr.len]);
                },
                else => {},
            }

            self.tags.appendAssumeCapacity(tag);
            self.data.appendAssumeCapacity(row);
            self.spans.appendAssumeCapacity(if (keep_spans) src.spans[i] else .{ .start = 0, .end = 0 });
        }

        return .from(self.tags.items.len - 1);
    }

    fn appendBytes(self: *Regex, gpa: Allocator, slice: []const u8) !u32 {
        const new_len = std.math.add(usize, self.bytes.items.len, slice.len) catch return error.PoolTooLarge;
        if (new_len >= std.math.maxInt(u32)) return error.PoolTooLarge;
        const off: u32 = @intCast(self.bytes.items.len);
        try self.bytes.appendSlice(gpa, slice);
        return off;
    }
};
