const std = @import("std");
const oxc = @import("oxc");
const flat = @import("oxc_flat");
const testing = std.testing;

test "postorder, operator data and subtree navigation survive arena teardown" {
    const source = "const x = a + b * c;";
    var tree = blk: {
        var parsed = oxc.parse(testing.allocator, source, .{});
        defer parsed.deinit();
        try testing.expectEqual(0, parsed.diagnostics.len);
        break :blk flat.fromProgram(testing.allocator, parsed.program);
    };
    defer tree.deinit();

    try testing.expectEqual(16, @sizeOf(flat.Node));
    try testing.expectEqual(4, @alignOf(flat.Node));
    try testing.expectEqual(1, @sizeOf(flat.Data));
    try testing.expectEqual(2, @offsetOf(flat.Node, "data"));
    try testing.expectEqual(3, @offsetOf(flat.Node, "flags"));
    try testing.expectEqual(4, @offsetOf(flat.Node, "subtree_size"));
    try testing.expectEqual(8, @offsetOf(flat.Node, "start"));
    try testing.expectEqual(12, @offsetOf(flat.Node, "end"));
    const tags = [_]flat.Tag{
        .binding_identifier,
        .identifier_reference,
        .identifier_reference,
        .identifier_reference,
        .binary_expression,
        .binary_expression,
        .variable_declarator,
        .variable_declaration,
        .program,
    };
    const sizes = [_]u32{ 1, 1, 1, 1, 3, 5, 7, 8, 9 };
    try testing.expectEqual(tags.len, tree.nodes.len);
    for (tree.nodes, tags, sizes) |node, tag, size| {
        try testing.expectEqual(tag, node.tag);
        try testing.expectEqual(size, node.subtree_size);
    }
    try testing.expectEqual(.none, tree.nodes[0].data.binding_identifier);
    try testing.expectEqual(.multiplication, tree.nodes[4].data.binary_expression);
    try testing.expectEqual(.addition, tree.nodes[5].data.binary_expression);
    try testing.expectEqual(.@"const", tree.nodes[7].data.variable_declaration);
    try testing.expectEqual(.module, tree.nodes[8].data.program);
    try testing.expect(tree.nodes[6].flags.has_init);
    try testing.expectEqualStrings("b * c", tree.nodes[4].text(source));
    try testing.expectEqualStrings("a", tree.subtree(5)[0].text(source));
    var children = tree.childrenReverse(5);
    try testing.expectEqual(4, children.next().?);
    try testing.expectEqual(1, children.next().?);
    try testing.expect(children.next() == null);
}

test "for statement preserves missing child slots and update position" {
    var parsed = oxc.parse(testing.allocator, "for (; x; ++i) f?.();", .{});
    defer parsed.deinit();
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    const loop = tree.root() - 1;
    const flags = tree.nodes[loop].flags;
    try testing.expect(!flags.has_init and flags.has_test and flags.has_update);
    var children = tree.childrenReverse(loop);
    const body = children.next().?;
    const update = children.next().?;
    try testing.expectEqual(.increment, tree.nodes[update].data.update_expression);
    try testing.expect(tree.nodes[update].flags.prefix);
    try testing.expect(tree.nodes[body - 2].flags.optional);
}

test "tag-specific payloads across JavaScript, TypeScript and JSX" {
    const source =
        \\import type { Item } from 'items';
        \\interface Options { readonly key?: keyof Item }
        \\const view = <Panel enabled value={true} />;
        \\const match = /abc/gi;
        \\const obj = { get name() { return item ?? null; } };
    ;
    var parsed = oxc.parse(testing.allocator, source, .{ .source_type = .tsx });
    defer parsed.deinit();
    try testing.expectEqual(0, parsed.diagnostics.len);
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();

    var checked: usize = 0;
    for (tree.nodes) |node| {
        switch (node.tag) {
            .import_declaration => try testing.expectEqual(.type, node.data.import_declaration),
            .ts_property_signature => try testing.expect(node.data.ts_property_signature and node.flags.optional),
            .ts_type_operator => try testing.expectEqual(.keyof, node.data.ts_type_operator),
            .jsx_element => try testing.expect(node.data.jsx_element),
            .jsx_attribute => try testing.expectEqual(!std.mem.eql(u8, node.text(source), "enabled"), node.data.jsx_attribute),
            .boolean_literal => try testing.expect(node.data.boolean_literal),
            .reg_exp_literal => {
                const flags = node.data.reg_exp_literal;
                try testing.expect(flags.g and flags.i and !flags.m);
            },
            .object_method_property => try testing.expectEqual(.get, node.data.object_method_property),
            .return_statement => try testing.expect(node.data.return_statement),
            .logical_expression => try testing.expectEqual(.coalesce, node.data.logical_expression),
            .null_literal => try testing.expectEqual(.none, node.data.null_literal),
            else => continue,
        }
        checked += 1;
    }
    try testing.expectEqual(12, checked);
}

test "flat expression has no synthetic program or statement" {
    const source = "f<T>(x, y + 1)";
    var parsed = oxc.parseExpression(testing.allocator, source, .{ .source_type = .ts });
    defer parsed.deinit();
    var tree = flat.fromExpression(testing.allocator, parsed.expression.?);
    defer tree.deinit();
    try testing.expectEqual(.call_expression, tree.nodes[tree.root()].tag);
    var children = tree.childrenReverse(tree.root());
    for ([_][]const u8{ "y + 1", "x", "<T>", "f" }) |expected| {
        try testing.expectEqualStrings(expected, tree.nodes[children.next().?].text(source));
    }
    try testing.expect(children.next() == null);
}

test "committed tree after cover grammar, directive, TSX and top-level await reparsing" {
    const sources = [_][]const u8{
        "'use strict'; ({a, b} = obj);",
        "const f = (x: number) => <div>{x}</div>;",
        "await(x); foo(); export {};",
        "",
    };
    const wanted = [_]flat.Tag{ .object_assignment_target, .jsx_element, .await_expression, .program };
    for (sources, wanted) |source, tag| {
        var parsed = oxc.parse(testing.allocator, source, .{
            .source_type = .{ .language = .type_script, .variant = .jsx, .module_kind = .unambiguous },
        });
        defer parsed.deinit();
        try testing.expectEqual(0, parsed.diagnostics.len);
        var tree = flat.fromProgram(testing.allocator, parsed.program);
        defer tree.deinit();
        try testing.expectEqual(tree.nodes.len, tree.subtree(tree.root()).len);
        var found = false;
        for (tree.nodes, 0..) |node, i| {
            if (node.tag == tag) found = true;
            try testing.expect(node.start <= node.end and node.end <= source.len);
            try testing.expect(node.subtree_size > 0 and node.subtree_size <= i + 1);
            var it = tree.childrenReverse(i);
            while (it.next()) |child| {
                try testing.expect(child < i);
                try testing.expect(it.end >= it.first);
            }
        }
        try testing.expect(found);
    }
}
