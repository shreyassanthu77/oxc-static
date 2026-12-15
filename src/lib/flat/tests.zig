const std = @import("std");
const Ast = @import("oxc_flat");
const testing = std.testing;

test "parse JS/TS programs, SourceType presets and fromPath" {
    try testing.expectEqual(Ast.types.SourceType.ts, Ast.types.SourceType.fromPath("app.ts"));
    try testing.expectEqual(Ast.types.SourceType.tsx, Ast.types.SourceType.fromPath("view.tsx"));
    try testing.expectEqual(Ast.types.SourceType.d_ts, Ast.types.SourceType.fromPath("types.d.ts"));
    try testing.expectEqual(Ast.types.SourceType.jsx, Ast.types.SourceType.fromPath("view.jsx"));
    try testing.expectEqual(Ast.types.SourceType.mjs, Ast.types.SourceType.fromPath("mod.mjs"));
    try testing.expectEqual(Ast.types.SourceType.cjs, Ast.types.SourceType.fromPath("mod.cjs"));
    try testing.expectEqual(Ast.types.SourceType.unambiguous, Ast.types.SourceType.fromPath("script.js"));

    var js_ast = Ast.parse(testing.allocator, "const x = 1;", .{});
    defer js_ast.deinit();
    try testing.expectEqual(0, js_ast.diagnostics.len);
    try testing.expect(!js_ast.panicked);
    try testing.expectEqual(.program, js_ast.tags[js_ast.root().index()]);
    const js_st = js_ast.data[js_ast.root().index()].program.source_type;
    try testing.expectEqual(Ast.types.Language.java_script, js_st.language);
    try testing.expectEqual(Ast.types.ModuleKind.module, js_st.module_kind);

    var ts_ast = Ast.parse(testing.allocator, "const x: number = 1;", .{ .source_type = .fromPath("a.ts") });
    defer ts_ast.deinit();
    try testing.expectEqual(0, ts_ast.diagnostics.len);
    try testing.expect(!ts_ast.panicked);
    const ts_st = ts_ast.data[ts_ast.root().index()].program.source_type;
    try testing.expectEqual(Ast.types.Language.type_script, ts_st.language);
    try testing.expectEqual(Ast.types.ModuleKind.module, ts_st.module_kind);
}

test "parseExpression parses valid expressions and returns empty ast on syntax error" {
    const source = "f<T>(x, y + 1)";
    var ok = Ast.parseExpression(testing.allocator, source, .{ .source_type = .ts });
    defer ok.deinit();
    try testing.expectEqual(0, ok.diagnostics.len);
    try testing.expect(!ok.panicked);
    try testing.expectEqual(.call_expression, ok.tags[ok.root().index()]);

    var children = ok.childrenReverse(ok.root());
    for ([_][]const u8{ "y + 1", "x", "<T>", "f" }) |expected| {
        try testing.expectEqualStrings(expected, ok.span(children.next().?).text(source));
    }
    try testing.expect(children.next() == null);

    var bad = Ast.parseExpression(testing.allocator, "1 + * 2", .{});
    defer bad.deinit();
    try testing.expect(bad.diagnostics.len > 0);
    try testing.expect(bad.panicked);
    try testing.expectEqual(0, bad.tags.len);
}

test "flat options apply to programs and expressions" {
    var program = Ast.parse(testing.allocator, "return %DebugPrint(1);", .{
        .allow_return_outside_function = true,
        .allow_v8_intrinsics = true,
    });
    defer program.deinit();
    try testing.expectEqual(0, program.diagnostics.len);
    try testing.expect(program.module_record == null);
    try testing.expect(std.mem.indexOfScalar(Ast.types.Tag, program.tags, .v8_intrinsic_expression) != null);

    var expr = Ast.parseExpression(testing.allocator, "(x)", .{
        .preserve_parens = false,
        .module_record = true,
    });
    defer expr.deinit();
    try testing.expect(expr.module_record == null);
    try testing.expectEqualSlices(Ast.types.Tag, &.{.identifier_reference}, expr.tags);
}

test "flat diagnostics own labels and detect failed Flow parses" {
    const source = "// @flow\nconst x: number = 1;";
    var ast = Ast.parse(testing.allocator, source, .{});
    defer ast.deinit();
    try testing.expect(ast.is_flow_language);
    try testing.expectEqual(1, ast.diagnostics.len);
    const diagnostic = ast.diagnostics[0];
    try testing.expectEqual(.@"error", diagnostic.severity);
    try testing.expectEqualStrings("Flow is not supported", diagnostic.message.slice());
    try testing.expectEqualStrings("// @flow", diagnostic.labels()[0].span.text(source));
}

test "module records survive parsing and coexist with recoverable diagnostics" {
    const source =
        \\import {x as y} from "m\u006fd";
        \\export {y}; export * from "all";
        \\export const a = import("dynamic"); import.meta.url;
        \\export {a};
    ;
    var ast = Ast.parse(testing.allocator, source, .{ .module_record = true });
    defer ast.deinit();
    try testing.expect(!ast.panicked);
    try testing.expectEqual(1, ast.diagnostics.len);
    try testing.expectEqual(2, ast.diagnostics[0].labels().len);
    const record = ast.module_record.?;
    try testing.expect(record.has_module_syntax);
    const entry = record.importEntries()[0];
    try testing.expectEqualStrings("mod", entry.module_request.name.slice());
    try testing.expectEqual(.name, entry.import_name_tag);
    try testing.expectEqualStrings("x", entry.import_name.name.name.slice());
    try testing.expectEqualStrings("y", entry.local_name.name.slice());
    const locals = record.localExportEntries();
    try testing.expectEqual(2, locals.len);
    try testing.expect(locals[0].module_request.get() == null);
    try testing.expectEqualStrings("a", locals[1].export_name.name.name.slice());
    const indirects = record.indirectExportEntries();
    try testing.expectEqual(1, indirects.len);
    const reexport = &indirects[0];
    try testing.expectEqualStrings("mod", reexport.module_request.get().?.name.slice());
    try testing.expectEqual(.name, reexport.import_name_tag);
    try testing.expectEqualStrings("x", reexport.import_name.name.name.slice());
    try testing.expectEqual(.null, reexport.local_name_tag);
    const stars = record.starExportEntries();
    try testing.expectEqual(1, stars.len);
    try testing.expectEqual(.all_but_default, stars[0].import_name_tag);
    try testing.expectEqualStrings("\"dynamic\"", record.dynamicImports()[0].module_request.text(source));
    try testing.expectEqualStrings("import.meta", record.importMetas()[0].text(source));
}

test "regex validation is opt-in and respects program and expression recovery" {
    const source = "const π = /(/;";
    var off = Ast.parse(testing.allocator, source, .{});
    defer off.deinit();
    try testing.expectEqual(0, off.diagnostics.len);
    var on = Ast.parse(testing.allocator, source, .{ .parse_regular_expression = true });
    defer on.deinit();
    try testing.expect(!on.panicked);
    try testing.expectEqual(1, on.diagnostics.len);
    try testing.expect(on.diagnostics[0].labels()[0].span.start >= "const π = /".len);
    var bad = Ast.parseExpression(testing.allocator, "/(/", .{ .parse_regular_expression = true });
    defer bad.deinit();
    try testing.expectEqual(1, bad.diagnostics.len);
    try testing.expect(bad.panicked);
    try testing.expectEqual(0, bad.tags.len);
}

test "Node and OptNode conversions and ABI layout" {
    try testing.expectEqual(1, @sizeOf(Ast.types.Tag));
    try testing.expectEqual(8, @sizeOf(Ast.types.Data));
    try testing.expectEqual(4, @sizeOf(Ast.types.Node));
    try testing.expectEqual(4, @sizeOf(Ast.types.OptNode));
    try testing.expectEqual(8, @sizeOf(Ast.types.Span));
    try testing.expectEqual(4, @sizeOf(Ast.types.SourceType));
    try testing.expect(Ast.types.Tag.isLeaf(.missing_element));
    try testing.expect(!Ast.types.Tag.isLeaf(.program));

    const n = Ast.types.Node.from(42);
    try testing.expectEqual(42, n.index());
    const some = n.opt();
    try testing.expect(!some.isNone());
    try testing.expectEqual(n, some.unwrap().?);
    try testing.expectEqual(some, Ast.types.OptNode.from(n));

    const none: Ast.types.OptNode = .none;
    try testing.expect(none.isNone());
    try testing.expect(none.unwrap() == null);
    try testing.expectEqual(none, Ast.types.OptNode.from(null));
}

test "Ast queries: span, decoded, templateRaw and comments" {
    const source =
        \\// leading
        \\"use\x20strict";
        \\const \u0061 = ["plain", "\uD800", 0x2a, /abc/gi, `a\n${x}b`, tag`\unicode`];
    ;
    var ast = Ast.parse(testing.allocator, source, .{});
    defer ast.deinit();
    try testing.expectEqual(0, ast.diagnostics.len);
    try testing.expect(!ast.panicked);

    try testing.expectEqual(1, ast.comments.len);
    try testing.expectEqualStrings("// leading", ast.comments[0].span.text(source));
    try testing.expectEqual(ast.root(), ast.comments[0].node);

    var saw_directive = false;
    var saw_escaped_id = false;
    var saw_plain_str = false;
    var saw_surrogate_str = false;
    var saw_number = false;
    var saw_regex = false;
    var saw_cooked_tpl = false;
    var saw_invalid_tpl = false;

    for (ast.tags, ast.data, 0..) |tag, data, i| {
        const n = Ast.types.Node.from(i);
        const sp = ast.span(n);
        try testing.expectEqual(ast.starts[n.index()], sp.start);
        try testing.expectEqual(ast.end(n), sp.end);

        switch (tag) {
            .directive => {
                saw_directive = true;
                try testing.expectEqualStrings("use\\x20strict", ast.decoded(n, source).?);
            },
            .binding_identifier => {
                saw_escaped_id = true;
                try testing.expect(data.binding_identifier.len.in_bytes);
                try testing.expectEqualStrings("\\u0061", sp.text(source));
                try testing.expectEqualStrings("a", ast.decoded(n, source).?);
            },
            .string_literal => {
                const raw = sp.text(source);
                if (std.mem.eql(u8, raw, "\"plain\"")) {
                    saw_plain_str = true;
                    try testing.expect(!data.string_literal.len.in_bytes);
                    try testing.expectEqualStrings("plain", ast.decoded(n, source).?);
                } else if (std.mem.eql(u8, raw, "\"\\uD800\"")) {
                    saw_surrogate_str = true;
                    try testing.expect(data.string_literal.len.in_bytes);
                    try testing.expectEqualStrings("\xed\xa0\x80", ast.decoded(n, source).?);
                }
            },
            .numeric_literal => {
                saw_number = true;
                try testing.expectEqual(42.0, ast.data[n.index()].numeric_literal);
                try testing.expectEqualStrings("0x2a", sp.text(source));
            },
            .reg_exp_literal => {
                saw_regex = true;
                try testing.expect(data.reg_exp_literal.flags.g and data.reg_exp_literal.flags.i and !data.reg_exp_literal.flags.m);
                try testing.expectEqualStrings("abc", ast.decoded(n, source).?);
            },
            .template_element => {
                const raw = ast.templateRaw(n).?;
                if (std.mem.eql(u8, raw, "a\\n")) {
                    saw_cooked_tpl = true;
                    try testing.expectEqualStrings("a\n", ast.decoded(n, source).?);
                } else if (std.mem.eql(u8, raw, "\\unicode")) {
                    saw_invalid_tpl = true;
                    try testing.expect(ast.decoded(n, source) == null);
                }
            },
            else => {},
        }
    }

    try testing.expect(saw_directive);
    try testing.expect(saw_escaped_id);
    try testing.expect(saw_plain_str);
    try testing.expect(saw_surrogate_str);
    try testing.expect(saw_number);
    try testing.expect(saw_regex);
    try testing.expect(saw_cooked_tpl);
    try testing.expect(saw_invalid_tpl);
}

test "Ast structure: postorder layout, subtreeSize and childrenReverse" {
    const source = "const x = a + b * c;";
    var ast = Ast.parse(testing.allocator, source, .{});
    defer ast.deinit();
    try testing.expectEqual(0, ast.diagnostics.len);

    const expected_tags = [_]Ast.types.Tag{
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
    const expected_sizes = [_]u32{ 1, 1, 1, 1, 3, 5, 7, 8, 9 };
    try testing.expectEqualSlices(Ast.types.Tag, &expected_tags, ast.tags);
    for (expected_sizes, 0..) |size, i| {
        try testing.expectEqual(size, ast.subtreeSize(Ast.types.Node.from(i)));
    }

    const add = Ast.types.Node.from(5);
    try testing.expectEqual(Ast.types.BinaryOperator.addition, ast.data[add.index()].binary_expression.operator);

    var children = ast.childrenReverse(add);
    try testing.expectEqual(Ast.types.Node.from(4), children.next().?);
    const lhs = children.next().?;
    try testing.expectEqual(Ast.types.Node.from(1), lhs);
    try testing.expectEqualStrings("a", ast.span(lhs).text(source));
    try testing.expect(children.next() == null);
}

test "Walk: enter/leave pairing, skip and reusable start across ASTs" {
    const src1 = "a + b * c";
    var ast1 = Ast.parseExpression(testing.allocator, src1, .{});
    defer ast1.deinit();

    const Expected = struct { tag: Ast.types.Tag, text: []const u8, enter: bool };
    const full = [_]Expected{
        .{ .tag = .binary_expression, .text = "a + b * c", .enter = true },
        .{ .tag = .identifier_reference, .text = "a", .enter = true },
        .{ .tag = .identifier_reference, .text = "a", .enter = false },
        .{ .tag = .binary_expression, .text = "b * c", .enter = true },
        .{ .tag = .identifier_reference, .text = "b", .enter = true },
        .{ .tag = .identifier_reference, .text = "b", .enter = false },
        .{ .tag = .identifier_reference, .text = "c", .enter = true },
        .{ .tag = .identifier_reference, .text = "c", .enter = false },
        .{ .tag = .binary_expression, .text = "b * c", .enter = false },
        .{ .tag = .binary_expression, .text = "a + b * c", .enter = false },
    };

    var w: Ast.Walk = .empty;
    defer w.deinit(testing.allocator);
    try w.start(testing.allocator, &ast1, ast1.root());
    for (full) |exp| {
        const ev: Ast.Walk.Event = (try w.next(testing.allocator)).?;
        const node = switch (ev) {
            .enter => |n| blk: {
                try testing.expect(exp.enter);
                break :blk n;
            },
            .leave => |n| blk: {
                try testing.expect(!exp.enter);
                break :blk n;
            },
        };
        try testing.expectEqual(exp.tag, ast1.tags[node.index()]);
        try testing.expectEqualStrings(exp.text, ast1.span(node).text(src1));
    }
    try testing.expect((try w.next(testing.allocator)) == null);

    // O(1) skip omits children and matching leave.
    try w.start(testing.allocator, &ast1, ast1.root());
    const skipped = [_]Expected{
        .{ .tag = .binary_expression, .text = "a + b * c", .enter = true },
        .{ .tag = .identifier_reference, .text = "a", .enter = true },
        .{ .tag = .identifier_reference, .text = "a", .enter = false },
        .{ .tag = .binary_expression, .text = "b * c", .enter = true },
        .{ .tag = .binary_expression, .text = "a + b * c", .enter = false },
    };
    for (skipped) |exp| {
        const ev = (try w.next(testing.allocator)).?;
        const node = switch (ev) {
            .enter => |n| blk: {
                try testing.expect(exp.enter);
                break :blk n;
            },
            .leave => |n| blk: {
                try testing.expect(!exp.enter);
                break :blk n;
            },
        };
        const text = ast1.span(node).text(src1);
        try testing.expectEqual(exp.tag, ast1.tags[node.index()]);
        try testing.expectEqualStrings(exp.text, text);
        if (ev == .enter and std.mem.eql(u8, text, "b * c")) {
            w.skip();
        }
    }
    try testing.expect((try w.next(testing.allocator)) == null);

    // Reuse a Walk.empty cursor via start() across two ASTs.
    const src2 = "const y = 1;";
    var ast2 = Ast.parse(testing.allocator, src2, .{});
    defer ast2.deinit();

    var cursor: Ast.Walk = .empty;
    defer cursor.deinit(testing.allocator);

    try cursor.start(testing.allocator, &ast1, ast1.root());
    var count1: usize = 0;
    while (try cursor.next(testing.allocator)) |ev| {
        if (ev == .enter) count1 += 1;
    }
    try testing.expectEqual(ast1.tags.len, count1);

    try cursor.start(testing.allocator, &ast2, ast2.root());
    var count2: usize = 0;
    while (try cursor.next(testing.allocator)) |ev| {
        if (ev == .enter) count2 += 1;
    }
    try testing.expectEqual(ast2.tags.len, count2);
}

test "cover grammar, non-overlapping TS index signatures, JSX and syntax-error recovery" {
    const source =
        \\({ a, b } = obj);
        \\const f = async (x: number) => <Card title="ok">{x}</Card>;
        \\interface A { [k: string]: number }
    ;
    var ast = Ast.parse(testing.allocator, source, .{ .source_type = .tsx });
    defer ast.deinit();
    try testing.expectEqual(0, ast.diagnostics.len);
    try testing.expect(!ast.panicked);

    var saw_obj_target = false;
    var saw_async_arrow = false;
    var saw_jsx = false;
    var saw_index_sig = false;

    for (ast.tags, ast.data, 0..) |tag, data, i| {
        const n = Ast.types.Node.from(i);
        switch (tag) {
            .object_assignment_target => saw_obj_target = true,
            .arrow_function_expression => if (data.arrow_function_expression.is_async) {
                saw_async_arrow = true;
            },
            .jsx_element => saw_jsx = true,
            .ts_index_signature => {
                saw_index_sig = true;
                var ch = ast.childrenReverse(n);
                const ret_type = ch.next().?;
                const key_type = ch.next().?;
                const key_name = ch.next().?;
                try testing.expect(ch.next() == null);
                try testing.expectEqual(.ts_type_annotation, ast.tags[ret_type.index()]);
                try testing.expectEqualStrings(": number", ast.span(ret_type).text(source));
                try testing.expectEqual(.ts_type_annotation, ast.tags[key_type.index()]);
                try testing.expectEqualStrings(": string", ast.span(key_type).text(source));
                try testing.expectEqual(.ts_index_signature_name, ast.tags[key_name.index()]);
                try testing.expectEqualStrings("k", ast.span(key_name).text(source));
                try testing.expectEqualStrings("k", ast.decoded(key_name, source).?);
            },
            else => {},
        }
    }
    try testing.expect(saw_obj_target);
    try testing.expect(saw_async_arrow);
    try testing.expect(saw_jsx);
    try testing.expect(saw_index_sig);

    // Fatal syntax error resets to an empty Program with [0, 0) span and zero leaks.
    var bad = Ast.parse(testing.allocator, "const = ;", .{});
    defer bad.deinit();
    try testing.expect(bad.diagnostics.len > 0);
    try testing.expect(bad.panicked);
    try testing.expectEqual(1, bad.tags.len);
    const root = bad.root();
    try testing.expectEqual(.program, bad.tags[root.index()]);
    try testing.expectEqual(Ast.types.Span{ .start = 0, .end = 0 }, bad.span(root));
}
