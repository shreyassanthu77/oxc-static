//! Edit a flat AST by replacing disjoint subtrees with parsed snippets,
//! copied subtrees, or directly built nodes. Use `editor.walk(gpa)` until
//! `finish()` returns an ordinary flat AST with dense postorder indices.
const std = @import("std");
const Ast = @import("oxc_flat");
const Staging = @import("staging.zig");
const State = @import("state.zig");
const compaction = @import("compact.zig");
const Editor = @This();

pub const Walk = @import("walk.zig");
pub const Subtree = Staging.Subtree;
pub const Mark = Staging.Mark;
pub const Ref = State.Ref;

state: State = .{},

pub const empty: Editor = .{};

/// Move `ast` into an editor, leaving `ast` as `Ast.empty` so `ast.deinit()`
/// can still be called unconditionally.
pub fn take(ast: *Ast) Editor {
    std.debug.assert(ast.tags.len != 0);
    const editor: Editor = .{
        .state = .{
            .tree = ast.*,
            .tags = @ptrCast(ast.tags),
            .links = @ptrCast(ast.data),
            .result_len = @intCast(ast.tags.len),
        },
    };
    ast.* = .empty;
    return editor;
}

pub fn deinit(self: *Editor) void {
    self.state.deinit();
}

/// Parse a single JS/TS expression snippet into a reusable replacement subtree.
pub fn parseExpression(self: *Editor, source: []const u8, options: Ast.types.Options) !Subtree {
    std.debug.assert(self.state.tree != null);
    var opts = options;
    opts.module_record = false;
    var tmp = Ast.parseExpression(self.state.tree.?.allocator, source, opts);
    defer tmp.deinit();
    if (tmp.panicked or tmp.tags.len == 0 or tmp.diagnostics.len != 0) return error.ParseError;
    return self.copySubtreeFrom(tmp.view(), tmp.view().root(), source);
}

/// Parse a single JS/TS statement (e.g. a function or declaration) into a
/// reusable replacement subtree, unwrapping the outer `.program`.
pub fn parseStatement(self: *Editor, source: []const u8, options: Ast.types.Options) !Subtree {
    std.debug.assert(self.state.tree != null);
    var opts = options;
    opts.module_record = false;
    var tmp = Ast.parse(self.state.tree.?.allocator, source, opts);
    defer tmp.deinit();
    if (tmp.panicked or tmp.tags.len == 0 or tmp.diagnostics.len != 0) return error.ParseError;
    const v = tmp.view();
    var children = v.childrenReverse(v.root());
    const stmt = children.next() orelse return error.ParseError;
    if (children.next() != null) return error.ParseError;
    return self.copySubtreeFrom(v, stmt, source);
}

/// Parse a JS/TS program into a reusable `.program` replacement subtree.
pub fn parse(self: *Editor, source: []const u8, options: Ast.types.Options) !Subtree {
    std.debug.assert(self.state.tree != null);
    var opts = options;
    opts.module_record = false;
    var tmp = Ast.parse(self.state.tree.?.allocator, source, opts);
    defer tmp.deinit();
    if (tmp.panicked or tmp.tags.len == 0 or tmp.diagnostics.len != 0) return error.ParseError;
    return self.copySubtreeFrom(tmp.view(), tmp.view().root(), source);
}

/// Clone an untouched subtree from the edited tree itself, preserving its
/// original spans into the source.
pub fn copySubtree(self: *Editor, node: Ast.types.Node) !Subtree {
    return self.state.copyOriginalSubtree(node);
}

/// Copy a subtree from another `Ast.View` into the editor's staging buffer.
/// Text and regex patterns are internalized, so the source AST can be freed
/// immediately afterward.
pub fn copySubtreeFrom(self: *Editor, view: Ast.View, node: Ast.types.Node, source: []const u8) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.copySubtree(self.state.tree.?.allocator, view, node, source);
}

/// Build a synthetic token-length leaf (e.g. `.null_literal`, `.this_expression`).
pub fn leaf(self: *Editor, tag: Ast.types.Tag) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.leaf(self.state.tree.?.allocator, tag);
}

/// Build a synthetic boolean literal leaf.
pub fn booleanLiteral(self: *Editor, value: bool) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.booleanLiteral(self.state.tree.?.allocator, value);
}

/// Build a synthetic numeric literal leaf.
pub fn numericLiteral(self: *Editor, value: f64) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.numericLiteral(self.state.tree.?.allocator, value);
}

/// Build a synthetic text leaf (e.g. `.identifier_reference`, `.string_literal`).
pub fn text(self: *Editor, tag: Ast.types.Tag, value: []const u8) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.text(self.state.tree.?.allocator, tag, value);
}

/// Build a synthetic regular expression literal leaf.
pub fn regExpLiteral(self: *Editor, pattern: []const u8, flags: Ast.types.RegExpFlags) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.regExpLiteral(self.state.tree.?.allocator, pattern, flags);
}

/// Begin building an interior node; emit its children in visitor order, then
/// call `end(mark, data)`.
pub fn begin(self: *Editor, tag: Ast.types.Tag) !Mark {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.begin(self.state.tree.?.allocator, tag);
}

/// Finish an interior node started by `begin`. `data.subtree_size` is filled in
/// automatically.
pub fn end(self: *Editor, mark: Mark, data: Ast.types.Data) !Subtree {
    std.debug.assert(self.state.tree != null);
    return self.state.staging.end(self.state.tree.?.allocator, mark, data);
}

/// Replace an original subtree with a staged subtree. Edits may be made in any
/// order. During traversal, use `walk.replaceCurrent` instead.
pub fn replace(self: *Editor, target: Ast.types.Node, replacement: Subtree) !void {
    try self.state.replace(target, replacement);
}

/// Start a preorder walk over the edited tree. Supports `walk.replaceCurrent`
/// on original `.enter` events.
pub fn walk(self: *Editor, gpa: std.mem.Allocator) std.mem.Allocator.Error!Walk {
    std.debug.assert(self.state.tree != null);
    var w: Walk = .{
        .allocator = gpa,
        .state = &self.state,
        .graft = .{ .allocator = gpa },
    };
    errdefer w.deinit();
    try w.stack.append(gpa, .{ .enter = self.state.tree.?.view().root() });
    return w;
}

/// Return the edited tree, leaving the editor empty so `deinit()` can still be
/// called unconditionally. On allocation failure the editor can be retried.
pub fn finish(self: *Editor) !Ast {
    std.debug.assert(self.state.tree != null);
    std.debug.assert(self.state.staging.open_depth == 0);
    if (self.state.has_redirects) try compaction.compact(&self.state);

    var result = self.state.tree.?;
    self.state.staging.deinit(result.allocator);
    if (self.state.has_edits) {
        self.state.patched.deinit(result.allocator);
        result.module_record = null;
        result.raw.?.module_record = null;
    }
    self.state = .{};
    return result;
}
