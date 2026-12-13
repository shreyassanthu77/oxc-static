//! Convert an Oxc program or expression into owned postorder columns.
//! Keep the source for spans, unescaped text and raw directives. Semantic IDs, the
//! optional nested regex AST, diagnostics and module records are not copied.
//! Rebuild consumers with the matching header/library: Buffer is returned by value.
const std = @import("std");
const oxc = @import("oxc");
const types = @import("types.zig");
const Buffer = types.Buffer;

pub const Data = types.Data;
pub const Leaf = types.Leaf;
pub const BooleanLiteral = types.BooleanLiteral;
pub const Tag = types.Tag;
pub const isLeaf = Tag.isLeaf;
pub const Text = types.Text;
pub const TextLen = types.TextLen;
pub const Accessibility = types.Accessibility;
pub const ImportPhase = types.ImportPhase;
pub const MappedModifier = types.MappedModifier;
pub const TypeParameterFlags = types.TypeParameterFlags;
pub const SourceType = types.SourceType;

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
    tags: []const Tag,
    data: []const Data,
    starts: []const u32,
    ends: []const u32,
    end_bases: []const u32,
    end_bits: []const u64,
    bytes: []const u8,
    comments: []const oxc.ast.Comment,
    allocator: std.mem.Allocator,

    pub fn deinit(self: *Tree) void {
        const prev = oxc.setTlsAllocator(self.allocator);
        defer oxc.restoreTlsAllocator(prev);
        oxc_flat_free(.{
            .tags = self.tags.ptr,
            .data = self.data.ptr,
            .starts = self.starts.ptr,
            .len = self.tags.len,
            .ends = self.ends.ptr,
            .ends_len = self.ends.len,
            .end_bases = self.end_bases.ptr,
            .end_bits = self.end_bits.ptr,
            .bytes = self.bytes.ptr,
            .bytes_len = self.bytes.len,
            .comments = self.comments.ptr,
            .comments_len = self.comments.len,
        });
        self.* = undefined;
    }

    pub fn root(self: *const Tree) usize {
        return self.tags.len - 1;
    }

    pub fn sourceType(self: *const Tree) ?SourceType {
        const i = self.root();
        return if (self.tags[i] == .program) self.data[i].program.source_type else null;
    }

    /// Retained bytes including the tree handle, excluding source and allocator overhead.
    pub fn retainedBytes(self: *const Tree) usize {
        return @sizeOf(Tree) + self.tags.len * (@sizeOf(Tag) + @sizeOf(Data) + @sizeOf(u32)) +
            self.ends.len * @sizeOf(u32) + self.end_bits.len * (@sizeOf(u32) + @sizeOf(u64)) +
            self.bytes.len + self.comments.len * @sizeOf(oxc.ast.Comment);
    }

    pub fn span(self: *const Tree, i: usize) oxc.ast.Span {
        return .{ .start = self.start(i), .end = self.end(i) };
    }

    pub fn start(self: *const Tree, i: usize) u32 {
        return self.starts[i];
    }

    pub fn end(self: *const Tree, i: usize) u32 {
        const tag = self.tags[i];
        if (tag.hasTokenLen()) return self.starts[i] + self.data[i].token_len;
        if (tag.isText() and !self.data[i].text.len.in_bytes) return self.starts[i] + self.data[i].text.offset;
        const chunk = i >> 6;
        const mask = ~@as(u64, 0) >> @intCast(63 - (i & 63));
        const rank = self.end_bases[chunk] + @popCount(self.end_bits[chunk] & mask);
        return self.ends[rank - 1];
    }

    pub fn text(self: *const Tree, i: usize, source: []const u8) []const u8 {
        return source[self.start(i)..self.end(i)];
    }

    /// Span of the keyword itself, excluding modifiers and annotations.
    pub fn keywordSpan(self: *const Tree, i: usize) oxc.ast.Span {
        const pos = self.start(i);
        switch (self.tags[i]) {
            .ts_this_parameter => return .{ .start = pos, .end = pos + 4 },
            .ts_global_declaration => {
                const global = pos + self.data[i].ts_global_declaration.keyword.global_offset;
                return .{ .start = global, .end = global + 6 };
            },
            else => unreachable,
        }
    }

    /// Decoded names, strings, bigints, regex patterns, directives, hashbangs
    /// and JSX text. For template elements returns cooked text or null for an
    /// invalid tagged escape. JS strings can contain WTF-8 lone surrogates.
    pub fn decoded(self: *const Tree, i: usize, source: []const u8) ?[]const u8 {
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
                const child = self.span(i - 1);
                if (child.end > source.len or child.end -| child.start < 2) return null;
                return source[child.start + 1 .. child.end - 1];
            },
            .reg_exp_literal => {
                const regex = self.data[i].reg_exp_literal;
                const len = std.mem.readInt(u24, &regex.len, .little);
                const offset: usize = regex.offset;
                if (len == 0xffffff) return self.prefixed(offset - 4);
                return self.bytes[offset..][0..len];
            },
            .template_element => {
                const element = self.data[i].template_element;
                if (!element.has_cooked) return null;
                const raw = self.prefixed(element.offset);
                return self.prefixed(raw.len + 4 + element.offset);
            },
            else => return null,
        }
    }

    pub fn templateRaw(self: *const Tree, i: usize) ?[]const u8 {
        if (self.tags[i] != .template_element) return null;
        return self.prefixed(self.data[i].template_element.offset);
    }

    pub fn number(self: *const Tree, i: usize) ?f64 {
        return if (self.tags[i] == .numeric_literal) self.data[i].numeric_literal else null;
    }

    pub fn subtreeSize(self: *const Tree, i: usize) u32 {
        return if (self.tags[i].isLeaf()) 1 else self.data[i].subtree_size;
    }

    pub fn subtreeStart(self: *const Tree, i: usize) usize {
        return i + 1 - self.subtreeSize(i);
    }

    /// Direct child indices in reverse visitor order, skipping descendants.
    pub fn childrenReverse(self: *const Tree, index: usize) ChildIterator {
        return .{
            .tree = self,
            .first = self.subtreeStart(index),
            .end = index,
        };
    }

    pub const BinaryExpression = struct {
        left: usize,
        right: usize,
        operator: oxc.ast.BinaryOperator,
    };

    pub fn binaryExpression(self: *const Tree, index: usize) BinaryExpression {
        std.debug.assert(self.tags[index] == .binary_expression);
        var it = self.childrenReverse(index);
        const right = it.next().?;
        return .{ .left = it.next().?, .right = right, .operator = self.data[index].binary_expression.operator };
    }

    pub const ForStatement = struct {
        init: ?usize,
        test_expr: ?usize,
        update: ?usize,
        body: usize,
    };

    pub fn forStatement(self: *const Tree, index: usize) ForStatement {
        std.debug.assert(self.tags[index] == .for_statement);
        const loop = self.data[index].for_statement;
        var it = self.childrenReverse(index);
        const body = it.next().?;
        const update = if (loop.has_update) it.next().? else null;
        const test_expr = if (loop.has_test) it.next().? else null;
        const init_expr = if (loop.has_init) it.next().? else null;
        return .{ .init = init_expr, .test_expr = test_expr, .update = update, .body = body };
    }

    /// Missing destructuring slots have their own index (`.missing_element`).
    /// A rest element, when present, follows all slots in source order.
    pub fn arraySlotsReverse(self: *const Tree, index: usize) ChildIterator {
        const has_rest = switch (self.tags[index]) {
            .array_pattern => self.data[index].array_pattern.has_rest,
            .array_assignment_target => self.data[index].array_assignment_target.has_rest,
            else => unreachable,
        };
        var it = self.childrenReverse(index);
        if (has_rest) _ = it.next().?;
        return it;
    }

    pub const TypeParameter = struct {
        name: usize,
        constraint: ?usize,
        default: ?usize,
        flags: TypeParameterFlags,
    };

    pub fn typeParameter(self: *const Tree, index: usize) TypeParameter {
        std.debug.assert(self.tags[index] == .ts_type_parameter);
        const flags = self.data[index].ts_type_parameter.flags;
        var it = self.childrenReverse(index);
        const default = if (flags.has_default) it.next().? else null;
        const constraint = if (flags.has_constraint) it.next().? else null;
        return .{ .name = it.next().?, .constraint = constraint, .default = default, .flags = flags };
    }

    fn prefixed(self: *const Tree, offset: usize) []const u8 {
        const len = std.mem.bytesToValue(u32, self.bytes[offset..][0..4]);
        return self.bytes[offset + 4 ..][0..len];
    }

    fn init(allocator: std.mem.Allocator, buffer: Buffer) Tree {
        const chunks = std.math.divCeil(usize, buffer.len, 64) catch unreachable;
        return .{
            .tags = buffer.tags[0..buffer.len],
            .data = buffer.data[0..buffer.len],
            .starts = buffer.starts[0..buffer.len],
            .ends = buffer.ends[0..buffer.ends_len],
            .end_bases = buffer.end_bases[0..chunks],
            .end_bits = buffer.end_bits[0..chunks],
            .bytes = buffer.bytes[0..buffer.bytes_len],
            .comments = buffer.comments[0..buffer.comments_len],
            .allocator = allocator,
        };
    }
};

pub const ChildIterator = struct {
    tree: *const Tree,
    first: usize,
    end: usize,

    pub fn next(self: *ChildIterator) ?usize {
        if (self.end == self.first) return null;
        const child = self.end - 1;
        self.end -= self.tree.subtreeSize(child);
        return child;
    }
};

extern fn oxc_flat_from_program(program: *const oxc.ast.Program) callconv(.c) Buffer;
extern fn oxc_flat_from_expression(expression: *const oxc.ast.Expression) callconv(.c) Buffer;
extern fn oxc_flat_free(buffer: Buffer) callconv(.c) void;
