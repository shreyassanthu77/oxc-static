//! Conversion from a redirected editor buffer back to dense flat AST columns.
const std = @import("std");
const Ast = @import("oxc_flat");
const Staging = @import("staging.zig");
const State = @import("state.zig");
const types = Ast.types;
const Allocator = std.mem.Allocator;

// Rust delegates to this Zig allocator. Each column must have exactly the
// length in the receipt because oxc_flat_free reconstructs a boxed slice.
pub fn compact(s: *State) !void {
    const tree = &s.tree.?;
    const gpa = tree.allocator;
    const staging = &s.staging;
    const len = s.result_len;

    const pool_len = std.math.add(usize, tree.bytes.len, staging.bytes.items.len) catch return error.PoolTooLarge;
    if (pool_len > std.math.maxInt(u32)) return error.PoolTooLarge;

    var out = try OwnedColumns.alloc(gpa, len, pool_len);
    errdefer out.deinit(gpa);
    @memcpy(out.bytes[0..tree.bytes.len], tree.bytes);
    @memcpy(out.bytes[tree.bytes.len..], staging.bytes.items);

    var atom_remap: []types.AtomId = &.{};
    defer if (atom_remap.len != 0) gpa.free(atom_remap);
    if (staging.atoms.items.len != 0) {
        const merged = try mergeAtoms(gpa, tree.atoms, tree.bytes.len, staging.atoms.items, out.bytes);
        out.atoms = merged.atoms;
        atom_remap = merged.remap;
    }

    if (staging.regex.tags.items.len != 0) {
        out.regex = try mergeRegex(gpa, tree.regex, staging);
        // Relocate embedded OptRegexNode headers for `in_bytes` regex literals once.
        const orig_regex_len = tree.regex.tags.len;
        if (orig_regex_len != 0) {
            for (staging.regex_byte_offsets.items) |off| {
                const slot = out.bytes[tree.bytes.len + off ..][0..4];
                const pat = std.mem.bytesToValue(types.OptRegexNode, slot).unwrap().?;
                const shifted = types.RegexNode.from(pat.index() + orig_regex_len).opt();
                @memcpy(slot, &std.mem.toBytes(shifted));
            }
        }
    }

    var end_writer = try EndWriter.init(gpa, len);
    defer end_writer.deinit(gpa);

    var deltas: SubtreeDeltas = .{};
    defer deltas.stack.deinit(gpa);

    const tree_view = tree.view();

    var src: usize = 0;
    var dst: usize = 0;
    while (src < s.tags.len) {
        if (s.tags[src] == State.marker) {
            const link = s.links[src];
            try copyStagedSubtree(gpa, tree.bytes.len, tree.regex.tags.len, atom_remap, staging, &out, &end_writer, &deltas, src, link, &dst);
            src += link.size;
        } else {
            const end = std.mem.findScalarPos(u8, s.tags, src, State.marker) orelse s.tags.len;
            try copyOriginalRun(gpa, tree_view, &out, &end_writer, &deltas, src, end, &dst);
            src = end;
        }
    }
    std.debug.assert(dst == len);

    const ends = try end_writer.finish(gpa);
    // Commit only after all fallible work succeeds.
    out.commit(gpa, tree, s.tags, ends);
}

fn copyOriginalRun(
    gpa: Allocator,
    tree: Ast.View,
    out: *OwnedColumns,
    end_writer: *EndWriter,
    deltas: *SubtreeDeltas,
    start: usize,
    end: usize,
    dst: *usize,
) !void {
    const count = end - start;
    const base_dst = dst.*;
    @memcpy(out.tags[base_dst..][0..count], tree.tags[start..end]);
    @memcpy(out.starts[base_dst..][0..count], tree.starts[start..end]);
    @memcpy(out.data[base_dst..][0..count], tree.data[start..end]);

    const need_sizes = deltas.stack.items.len != 0;
    for (start..end, base_dst..) |i, d| {
        const tag = tree.tags[i];
        if (need_sizes and !tag.isLeaf()) {
            out.data[d].subtree_size = deltas.adjustedSize(i, tree.data[i].subtree_size);
        }
        try end_writer.push(gpa, d, tag, out.data[d], if (State.inlineEnd(tag, out.data[d])) 0 else tree.end(.from(i)));
    }
    dst.* = base_dst + count;
}

fn copyStagedSubtree(
    gpa: Allocator,
    orig_bytes_len: usize,
    orig_regex_len: usize,
    atom_remap: []const types.AtomId,
    staging: *const Staging,
    out: *OwnedColumns,
    end_writer: *EndWriter,
    deltas: *SubtreeDeltas,
    src_first: usize,
    link: State.Redirect,
    dst: *usize,
) !void {
    const sub = staging.subtreeRange(link.target);
    const count = sub.len();
    try deltas.add(gpa, src_first, @intCast(count), link.size);

    const base_dst = dst.*;
    const pool_base: u32 = @intCast(orig_bytes_len);
    @memcpy(out.tags[base_dst..][0..count], staging.tags.items[sub.start..sub.end]);
    @memcpy(out.starts[base_dst..][0..count], staging.starts.items[sub.start..sub.end]);

    for (sub.start..sub.end, base_dst..) |i, d| {
        const tag = staging.tags.items[i];
        var row_data = staging.data.items[i];
        if (tag.isIdent() and !row_data.ident.atom.isPredefined()) {
            row_data.ident.atom = atom_remap[row_data.ident.atom.dynamicIndex()];
        } else if (tag.isText() and row_data.text.len.in_bytes) {
            row_data.text.offset += pool_base;
        }
        if (tag == .template_element) row_data.template_element.offset += pool_base;
        if (tag == .reg_exp_literal) {
            if (row_data.reg_exp_literal.in_bytes) {
                row_data.reg_exp_literal.pattern = @fromBackingInt(@backingInt(row_data.reg_exp_literal.pattern) + pool_base);
            } else if (row_data.reg_exp_literal.pattern.unwrap()) |pattern| {
                row_data.reg_exp_literal.pattern = types.RegexNode.from(pattern.index() + orig_regex_len).opt();
            }
        }
        out.data[d] = row_data;
        try end_writer.push(gpa, d, tag, row_data, staging.ends.items[i]);
    }
    dst.* = base_dst + count;
}

const OwnedColumns = struct {
    tags: []types.Tag,
    data: []types.Data,
    starts: []u32,
    bytes: []u8,
    atoms: ?[]types.Atom = null,
    regex: ?Ast.Regex = null,

    fn alloc(gpa: Allocator, len: usize, pool_len: usize) !OwnedColumns {
        const tags = try gpa.alloc(types.Tag, len);
        errdefer gpa.free(tags);
        const data = try gpa.alloc(types.Data, len);
        errdefer gpa.free(data);
        const starts = try gpa.alloc(u32, len);
        errdefer gpa.free(starts);
        const bytes = try gpa.alloc(u8, pool_len);
        return .{ .tags = tags, .data = data, .starts = starts, .bytes = bytes };
    }

    fn deinit(self: *OwnedColumns, gpa: Allocator) void {
        gpa.free(self.tags);
        gpa.free(self.data);
        gpa.free(self.starts);
        gpa.free(self.bytes);
        if (self.atoms) |atoms| gpa.free(atoms);
        if (self.regex) |regex| freeRegex(gpa, regex);
    }

    fn commit(self: OwnedColumns, gpa: Allocator, tree: *Ast, old_tags: []u8, ends: EndWriter.Result) void {
        // Free `old_tags` as bytes because retired rows contain `marker` (255).
        // Keep the original comments and arena; comments attach to the root.
        gpa.free(old_tags);
        gpa.free(tree.data);
        gpa.free(tree.starts);
        gpa.free(tree.end_bases);
        gpa.free(tree.end_bits);
        gpa.free(tree.ends);
        gpa.free(tree.bytes);
        if (self.atoms) |atoms| {
            gpa.free(tree.atoms);
            tree.atoms = atoms;
        }

        tree.tags = self.tags;
        tree.data = self.data;
        tree.starts = self.starts;
        tree.end_bases = ends.bases;
        tree.end_bits = ends.bits;
        tree.ends = ends.ends;
        tree.bytes = self.bytes;
        const root = tree.view().root();
        for (tree.comments) |*comment| comment.node = root;
        tree.raw.?.buffer = .{
            .tags = self.tags.ptr,
            .data = self.data.ptr,
            .starts = self.starts.ptr,
            .len = self.tags.len,
            .end_bases = ends.bases.ptr,
            .end_bits = ends.bits.ptr,
            .ends = ends.ends.ptr,
            .ends_len = ends.ends.len,
            .bytes = self.bytes.ptr,
            .bytes_len = self.bytes.len,
            .atoms = if (self.atoms) |atoms| atoms.ptr else tree.raw.?.buffer.atoms,
            .atoms_len = tree.atoms.len,
            .comments = tree.raw.?.buffer.comments,
            .comments_len = tree.comments.len,
        };
        if (self.regex) |regex| {
            freeRegex(gpa, tree.regex);
            tree.regex = regex;
            tree.raw.?.regex = .{
                .tags = regex.tags.ptr,
                .data = regex.data.ptr,
                .spans = regex.spans.ptr,
                .len = regex.tags.len,
                .bytes = regex.bytes.ptr,
                .bytes_len = regex.bytes.len,
            };
        }
    }
};

const EndWriter = struct {
    bases: []u32,
    bits: []u64,
    ends: std.ArrayList(u32) = .empty,
    committed: bool = false,

    const Result = struct { bases: []u32, bits: []u64, ends: []u32 };

    fn init(gpa: Allocator, len: usize) !EndWriter {
        const chunks = std.math.divCeil(usize, len, 64) catch unreachable;
        const bases = try gpa.alloc(u32, chunks);
        errdefer gpa.free(bases);
        const bits = try gpa.alloc(u64, chunks);
        @memset(bits, 0);
        return .{ .bases = bases, .bits = bits };
    }

    fn deinit(self: *EndWriter, gpa: Allocator) void {
        if (!self.committed) {
            gpa.free(self.bases);
            gpa.free(self.bits);
            self.ends.deinit(gpa);
        }
    }

    inline fn push(
        self: *EndWriter,
        gpa: Allocator,
        dst: usize,
        tag: types.Tag,
        row_data: types.Data,
        end_pos: u32,
    ) !void {
        if (dst % 64 == 0) self.bases[dst / 64] = @intCast(self.ends.items.len);
        if (!State.inlineEnd(tag, row_data)) {
            if (self.ends.last() != end_pos) {
                try self.ends.append(gpa, end_pos);
                self.bits[dst / 64] |= @as(u64, 1) << @intCast(dst % 64);
            }
        }
    }

    fn finish(self: *EndWriter, gpa: Allocator) !Result {
        const owned_ends = try self.ends.toOwnedSlice(gpa);
        self.committed = true;
        return .{ .bases = self.bases, .bits = self.bits, .ends = owned_ends };
    }
};

const MergedAtoms = struct {
    atoms: []types.Atom,
    remap: []types.AtomId,
};

fn mergeAtoms(
    gpa: Allocator,
    orig: []const types.Atom,
    orig_bytes_len: usize,
    extra: []const types.Atom,
    merged_bytes: []const u8,
) !MergedAtoms {
    const remap = try gpa.alloc(types.AtomId, extra.len);
    errdefer gpa.free(remap);

    var atoms: std.ArrayList(types.Atom) = .empty;
    errdefer atoms.deinit(gpa);
    try atoms.ensureTotalCapacity(gpa, orig.len + extra.len);
    atoms.appendSliceAssumeCapacity(orig);

    const pool_base: u32 = @intCast(orig_bytes_len);
    const max_dynamic = std.math.maxInt(u32) - types.AtomId.predefined_count;
    for (extra, 0..) |entry, k| {
        const new_off = entry.offset + pool_base;
        const slice = merged_bytes[new_off..][0..entry.len];
        var found: ?types.AtomId = null;
        for (orig, 0..) |orig_entry, idx| {
            if (orig_entry.hash == entry.hash and orig_entry.len == entry.len and
                std.mem.eql(u8, merged_bytes[orig_entry.offset..][0..orig_entry.len], slice))
            {
                found = .fromDynamicIndex(idx);
                break;
            }
        }
        if (found) |id| {
            remap[k] = id;
        } else {
            if (atoms.items.len >= max_dynamic) return error.TooManyNodes;
            atoms.appendAssumeCapacity(.{
                .hash = entry.hash,
                .offset = new_off,
                .len = entry.len,
            });
            remap[k] = .fromDynamicIndex(atoms.items.len - 1);
        }
    }

    return .{
        .atoms = try atoms.toOwnedSlice(gpa),
        .remap = remap,
    };
}

fn mergeRegex(gpa: Allocator, orig: Ast.Regex, staging: *const Staging) !Ast.Regex {
    const extra_tags = staging.regex.tags.items;
    const extra_data = staging.regex.data.items;
    const extra_spans = staging.regex.spans.items;
    const extra_bytes = staging.regex.bytes.items;

    const len = std.math.add(usize, orig.tags.len, extra_tags.len) catch return error.TooManyNodes;
    if (len >= std.math.maxInt(u32)) return error.TooManyNodes;
    const bytes_len = std.math.add(usize, orig.bytes.len, extra_bytes.len) catch return error.PoolTooLarge;
    if (bytes_len >= std.math.maxInt(u32)) return error.PoolTooLarge;

    const tags = try gpa.alloc(types.RegexTag, len);
    errdefer gpa.free(tags);
    const data = try gpa.alloc(types.RegexData, len);
    errdefer gpa.free(data);
    const spans = try gpa.alloc(types.Span, len);
    errdefer gpa.free(spans);
    const bytes = try gpa.alloc(u8, bytes_len);
    errdefer gpa.free(bytes);

    const base = orig.tags.len;
    @memcpy(tags[0..base], orig.tags);
    @memcpy(tags[base..], extra_tags);
    @memcpy(data[0..base], orig.data);
    @memcpy(spans[0..base], orig.spans);
    @memcpy(spans[base..], extra_spans);
    @memcpy(bytes[0..orig.bytes.len], orig.bytes);
    @memcpy(bytes[orig.bytes.len..], extra_bytes);

    const bytes_base: u32 = @intCast(orig.bytes.len);
    for (extra_tags, extra_data, base..) |tag, raw_data, dst| {
        var row = raw_data;
        switch (tag) {
            .unicode_property_escape => row.unicode_property_escape.offset += bytes_base,
            .named_reference => row.named_reference.offset += bytes_base,
            .quantifier => row.quantifier.offset += bytes_base,
            .capturing_group => if (row.capturing_group.name_offset != 0xffff_ffff) {
                row.capturing_group.name_offset += bytes_base;
            },
            else => {},
        }
        data[dst] = row;
    }

    return .{ .tags = tags, .data = data, .spans = spans, .bytes = bytes };
}

fn freeRegex(gpa: Allocator, regex: Ast.Regex) void {
    gpa.free(regex.tags);
    gpa.free(regex.data);
    gpa.free(regex.spans);
    gpa.free(regex.bytes);
}

// In postorder, changed subtrees under a parent form a suffix of the stack.
// Combine them into one net size change for the next ancestor.
const SubtreeDeltas = struct {
    const Delta = struct { first: usize, delta: i64 };
    stack: std.ArrayList(Delta) = .empty,

    fn add(self: *SubtreeDeltas, gpa: Allocator, first: usize, new_size: u32, old_size: u32) !void {
        const delta = @as(i64, new_size) - old_size;
        if (delta != 0) try self.stack.append(gpa, .{ .first = first, .delta = delta });
    }

    fn adjustedSize(self: *SubtreeDeltas, src: usize, old_size: u32) u32 {
        const first = src + 1 - old_size;
        var delta: i64 = 0;
        while (self.stack.last()) |entry| {
            if (entry.first < first) break;
            delta += self.stack.pop().?.delta;
        }
        // Safe: a non-zero delta means at least one entry was popped above.
        if (delta != 0) self.stack.appendAssumeCapacity(.{ .first = first, .delta = delta });
        return @intCast(@as(i64, old_size) + delta);
    }
};
