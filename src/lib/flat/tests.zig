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
    const js = js_ast.view();
    try testing.expectEqual(0, js_ast.diagnostics.len);
    try testing.expect(!js_ast.panicked);
    try testing.expectEqual(.program, js.tags[js.root().index()]);
    const js_st = js.data[js.root().index()].program.source_type;
    try testing.expectEqual(Ast.types.Language.java_script, js_st.language);
    try testing.expectEqual(Ast.types.ModuleKind.module, js_st.module_kind);

    var ts_ast = Ast.parse(testing.allocator, "const x: number = 1;", .{ .source_type = .fromPath("a.ts") });
    defer ts_ast.deinit();
    const ts = ts_ast.view();
    try testing.expectEqual(0, ts_ast.diagnostics.len);
    try testing.expect(!ts_ast.panicked);
    const ts_st = ts.data[ts.root().index()].program.source_type;
    try testing.expectEqual(Ast.types.Language.type_script, ts_st.language);
    try testing.expectEqual(Ast.types.ModuleKind.module, ts_st.module_kind);
}

test "parseExpression parses valid expressions and returns empty ast on syntax error" {
    const source = "f<T>(x, y + 1)";
    var ok = Ast.parseExpression(testing.allocator, source, .{ .source_type = .ts });
    defer ok.deinit();
    const v = ok.view();
    try testing.expectEqual(0, ok.diagnostics.len);
    try testing.expect(!ok.panicked);
    try testing.expectEqual(.call_expression, v.tags[v.root().index()]);

    var children = v.childrenReverse(v.root());
    for ([_][]const u8{ "y + 1", "x", "<T>", "f" }) |expected| {
        try testing.expectEqualStrings(expected, v.span(children.next().?).text(source));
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
        .module_record = false,
    });
    defer program.deinit();
    try testing.expectEqual(0, program.diagnostics.len);
    try testing.expect(program.module_record == null);
    try testing.expect(std.mem.indexOfScalar(Ast.types.Tag, program.tags, .v8_intrinsic_expression) != null);

    var expr = Ast.parseExpression(testing.allocator, "(x)", .{
        .preserve_parens = false,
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
    var ast = Ast.parse(testing.allocator, source, .{});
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
    const v = ast.view();
    try testing.expectEqual(0, ast.diagnostics.len);
    try testing.expect(!ast.panicked);

    try testing.expectEqual(1, ast.comments.len);
    try testing.expectEqualStrings("// leading", ast.comments[0].span.text(source));
    try testing.expectEqual(v.root(), ast.comments[0].node);

    var saw_directive = false;
    var saw_escaped_id = false;
    var saw_plain_str = false;
    var saw_surrogate_str = false;
    var saw_number = false;
    var saw_regex = false;
    var saw_cooked_tpl = false;
    var saw_invalid_tpl = false;

    for (v.tags, v.data, 0..) |tag, data, i| {
        const n = Ast.types.Node.from(i);
        const sp = v.span(n);
        try testing.expectEqual(v.starts[n.index()], sp.start);
        try testing.expectEqual(v.end(n), sp.end);

        switch (tag) {
            .directive => {
                saw_directive = true;
                try testing.expectEqualStrings("use\\x20strict", v.decoded(n, source).?);
            },
            .binding_identifier => {
                saw_escaped_id = true;
                try testing.expect(data.binding_identifier.len.in_bytes);
                try testing.expectEqualStrings("\\u0061", sp.text(source));
                try testing.expectEqualStrings("a", v.decoded(n, source).?);
            },
            .string_literal => {
                const raw = sp.text(source);
                if (std.mem.eql(u8, raw, "\"plain\"")) {
                    saw_plain_str = true;
                    try testing.expect(!data.string_literal.len.in_bytes);
                    try testing.expectEqualStrings("plain", v.decoded(n, source).?);
                } else if (std.mem.eql(u8, raw, "\"\\uD800\"")) {
                    saw_surrogate_str = true;
                    try testing.expect(data.string_literal.len.in_bytes);
                    try testing.expectEqualStrings("\xed\xa0\x80", v.decoded(n, source).?);
                }
            },
            .numeric_literal => {
                saw_number = true;
                try testing.expectEqual(42.0, v.data[n.index()].numeric_literal);
                try testing.expectEqualStrings("0x2a", sp.text(source));
            },
            .reg_exp_literal => {
                saw_regex = true;
                try testing.expect(data.reg_exp_literal.flags.g and data.reg_exp_literal.flags.i and !data.reg_exp_literal.flags.m);
                try testing.expectEqualStrings("abc", v.decoded(n, source).?);
            },
            .template_element => {
                const raw = v.templateRaw(n).?;
                if (std.mem.eql(u8, raw, "a\\n")) {
                    saw_cooked_tpl = true;
                    try testing.expectEqualStrings("a\n", v.decoded(n, source).?);
                } else if (std.mem.eql(u8, raw, "\\unicode")) {
                    saw_invalid_tpl = true;
                    try testing.expect(v.decoded(n, source) == null);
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
    const v = ast.view();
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
    try testing.expectEqualSlices(Ast.types.Tag, &expected_tags, v.tags);
    for (expected_sizes, 0..) |size, i| {
        try testing.expectEqual(size, v.subtreeSize(Ast.types.Node.from(i)));
    }

    const add = Ast.types.Node.from(5);
    try testing.expectEqual(Ast.types.BinaryOperator.addition, v.data[add.index()].binary_expression.operator);

    var children = v.childrenReverse(add);
    try testing.expectEqual(Ast.types.Node.from(4), children.next().?);
    const lhs = children.next().?;
    try testing.expectEqual(Ast.types.Node.from(1), lhs);
    try testing.expectEqualStrings("a", v.span(lhs).text(source));
    try testing.expect(children.next() == null);
}

test "regions: preorder navigation and stackless postorder runs" {
    var ast = Ast.parse(testing.allocator, "function f() { if (x) {} } f();", .{});
    defer ast.deinit();
    const v = ast.view();
    const r = v.regions;
    const Id = Ast.types.RegionId;
    const expected = [_]Ast.types.Tag{ .program, .function, .formal_parameters, .function_body, .if_statement, .block_statement };
    try testing.expectEqual(expected.len, r.first.len);
    try testing.expectEqualSlices(u32, &.{ 6, 6, 3, 6, 6, 6 }, r.after);
    try testing.expectEqual(Id.from(2), r.firstChild(Id.from(1)).?);
    try testing.expectEqual(Id.from(3), r.nextSibling(Id.from(2)).?);
    try testing.expect(r.firstChild(Id.from(2)) == null);
    try testing.expect(r.nextSibling(Id.from(3)) == null);

    var walk = v.regionWalk();
    var current: ?Id = null;
    var entered: usize = 0;
    var row: usize = 0;
    while (walk.next()) |event| switch (event) {
        .enter => |id| {
            try testing.expectEqual(entered, id.index());
            try testing.expectEqual(expected[entered], v.tags[r.last[entered].index()]);
            try testing.expectEqual(current, r.parent[entered].unwrap());
            try testing.expectEqual(row, r.first[entered].index());
            current = id;
            entered += 1;
        },
        .nodes => |run| {
            try testing.expectEqual(row, run.start);
            try testing.expect(run.end > row);
            row = run.end;
        },
        .leave => |id| {
            try testing.expectEqual(id, current.?);
            try testing.expectEqual(row, r.last[id.index()].index() + 1);
            current = r.parent[id.index()].unwrap();
        },
    };
    try testing.expect(current == null);
    try testing.expectEqual(v.tags.len, row);
    try testing.expectEqual(expected.len, entered);
}

test "regions: skip an expression subtree, including nested arrows, and visit trailing rows" {
    const source = "use(x => () => x, y => y)";
    var ast = Ast.parseExpression(testing.allocator, source, .{});
    defer ast.deinit();
    const v = ast.view();
    const r = v.regions;
    var walk = v.regionWalk();
    try testing.expectEqual(1, walk.next().?.nodes.end);
    const first = walk.next().?.enter;
    try testing.expect(r.parent[first.index()].unwrap() == null);
    walk.skip();
    const second = walk.next().?.enter;
    try testing.expectEqual(r.nextSibling(first).?, second);
    try testing.expectEqualStrings("y => y", v.span(r.last[second.index()]).text(source));
    walk.skip();
    try testing.expectEqual(v.root().index(), walk.next().?.nodes.start);
    try testing.expect(walk.next() == null);

    var plain = Ast.parseExpression(testing.allocator, source, .{ .regions = false });
    defer plain.deinit();
    const pv = plain.view();
    try testing.expectEqual(0, pv.regions.first.len);
    try testing.expectEqualSlices(Ast.types.Tag, v.tags, pv.tags);
    var all = pv.regionWalk();
    try testing.expectEqual(v.tags.len, all.next().?.nodes.end);
    try testing.expect(all.next() == null);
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

    const v1 = ast1.view();
    var w = try v1.walk(testing.allocator, v1.root());
    defer w.deinit();
    for (full) |exp| {
        const ev: Ast.Walk.Event = (try w.next()).?;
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
        try testing.expectEqual(exp.tag, v1.tags[node.index()]);
        try testing.expectEqualStrings(exp.text, v1.span(node).text(src1));
    }
    try testing.expect((try w.next()) == null);

    // O(1) skip omits children and matching leave.
    try w.reset(v1.tags, v1.data, v1.root());
    const skipped = [_]Expected{
        .{ .tag = .binary_expression, .text = "a + b * c", .enter = true },
        .{ .tag = .identifier_reference, .text = "a", .enter = true },
        .{ .tag = .identifier_reference, .text = "a", .enter = false },
        .{ .tag = .binary_expression, .text = "b * c", .enter = true },
        .{ .tag = .binary_expression, .text = "a + b * c", .enter = false },
    };
    for (skipped) |exp| {
        const ev = (try w.next()).?;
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
        const text = v1.span(node).text(src1);
        try testing.expectEqual(exp.tag, v1.tags[node.index()]);
        try testing.expectEqualStrings(exp.text, text);
        if (ev == .enter and std.mem.eql(u8, text, "b * c")) {
            w.skip();
        }
    }
    try testing.expect((try w.next()) == null);

    // Reuse a Walk cursor via reset() across two ASTs.
    const src2 = "const y = 1;";
    var ast2 = Ast.parse(testing.allocator, src2, .{});
    defer ast2.deinit();
    const v2 = ast2.view();

    var cursor = try v1.walk(testing.allocator, v1.root());
    defer cursor.deinit();

    var count1: usize = 0;
    while (try cursor.next()) |ev| {
        if (ev == .enter) count1 += 1;
    }
    try testing.expectEqual(v1.tags.len, count1);

    try cursor.reset(v2.tags, v2.data, v2.root());
    var count2: usize = 0;
    while (try cursor.next()) |ev| {
        if (ev == .enter) count2 += 1;
    }
    try testing.expectEqual(v2.tags.len, count2);
}

test "cover grammar, non-overlapping TS index signatures, JSX and syntax-error recovery" {
    const source =
        \\({ a, b } = obj);
        \\const f = async (x: number) => <Card title="ok">{x}</Card>;
        \\interface A { [k: string]: number }
    ;
    var ast = Ast.parse(testing.allocator, source, .{ .source_type = .tsx });
    defer ast.deinit();
    const v = ast.view();
    try testing.expectEqual(0, ast.diagnostics.len);
    try testing.expect(!ast.panicked);

    var saw_obj_target = false;
    var saw_async_arrow = false;
    var saw_jsx = false;
    var saw_index_sig = false;

    for (v.tags, v.data, 0..) |tag, data, i| {
        const n = Ast.types.Node.from(i);
        switch (tag) {
            .object_assignment_target => saw_obj_target = true,
            .arrow_function_expression => if (data.arrow_function_expression.is_async) {
                saw_async_arrow = true;
            },
            .jsx_element => saw_jsx = true,
            .ts_index_signature => {
                saw_index_sig = true;
                var ch = v.childrenReverse(n);
                const ret_type = ch.next().?;
                const key_type = ch.next().?;
                const key_name = ch.next().?;
                try testing.expect(ch.next() == null);
                try testing.expectEqual(.ts_type_annotation, v.tags[ret_type.index()]);
                try testing.expectEqualStrings(": number", v.span(ret_type).text(source));
                try testing.expectEqual(.ts_type_annotation, v.tags[key_type.index()]);
                try testing.expectEqualStrings(": string", v.span(key_type).text(source));
                try testing.expectEqual(.ts_index_signature_name, v.tags[key_name.index()]);
                try testing.expectEqualStrings("k", v.span(key_name).text(source));
                try testing.expectEqualStrings("k", v.decoded(key_name, source).?);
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
    const bv = bad.view();
    try testing.expect(bad.diagnostics.len > 0);
    try testing.expect(bad.panicked);
    try testing.expectEqual(1, bad.tags.len);
    const root = bv.root();
    try testing.expectEqual(.program, bv.tags[root.index()]);
    try testing.expectEqual(Ast.types.Span{ .start = 0, .end = 0 }, bv.span(root));
}

test "embedded flat regex ASTs (B1): groups, quantifiers, classes, modifiers, and opt-in" {
    const source =
        \\const r1 = /^(?<word>[a-z]+)\k<word>(?i-m:foo|bar)\1(?=\d{2,5}?)$/gi;
        \\const r2 = /[\p{Script=Latin}--\q{ab|cd}]/v;
    ;

    // Opt-in: when disabled, regex buffer is empty and regexRoot is null.
    var off = Ast.parse(testing.allocator, source, .{});
    defer off.deinit();
    const off_view = off.view();
    try testing.expectEqual(0, off.regex.tags.len);
    for (off.tags, 0..) |tag, i| {
        if (tag == .reg_exp_literal) {
            try testing.expect(off_view.regexRoot(Ast.types.Node.from(i)) == null);
        }
    }

    // Enabled: both regexes share `ast.regex`, each RegExpLiteral points to its own Pattern root.
    var ast = Ast.parse(testing.allocator, source, .{ .parse_regular_expression = true });
    defer ast.deinit();
    const v = ast.view();
    try testing.expectEqual(0, ast.diagnostics.len);
    try testing.expect(ast.regex.tags.len > 0);
    // JS AST node count is identical whether regex ASTs are enabled or not.
    try testing.expectEqual(off.tags.len, ast.tags.len);

    var roots: [2]Ast.types.RegexNode = undefined;
    var root_count: usize = 0;
    for (ast.tags, 0..) |tag, i| {
        if (tag == .reg_exp_literal) {
            roots[root_count] = v.regexRoot(Ast.types.Node.from(i)).?;
            try testing.expectEqual(.pattern, ast.regex.tags[roots[root_count].index()]);
            root_count += 1;
        }
    }
    try testing.expectEqual(2, root_count);

    // Walk r1 and inspect payloads.
    var saw_named_group = false;
    var saw_named_ref = false;
    var saw_indexed_ref = false;
    var saw_modifiers = false;
    var saw_lookahead = false;
    var saw_lazy_quant = false;
    var saw_boundary_start = false;
    var w = try v.regex.walk(testing.allocator, roots[0]);
    defer w.deinit();
    while (try w.next()) |ev| {
        if (ev != .enter) continue;
        const rn = ev.enter;
        switch (v.regex.tags[rn.index()]) {
            .boundary_assertion => {
                if (v.regex.data[rn.index()].boundary_assertion.kind == .start) {
                    saw_boundary_start = true;
                    try testing.expectEqualStrings("^", v.regex.span(rn).text(source));
                }
            },
            .capturing_group => {
                if (v.regex.capturingGroupName(rn)) |name| {
                    saw_named_group = true;
                    try testing.expectEqualStrings("word", name);
                }
            },
            .named_reference => {
                saw_named_ref = true;
                try testing.expectEqualStrings("word", v.regex.namedReference(rn).?);
            },
            .indexed_reference => {
                saw_indexed_ref = true;
                try testing.expectEqual(1, v.regex.data[rn.index()].indexed_reference.index);
            },
            .modifiers => {
                saw_modifiers = true;
                const mods = v.regex.data[rn.index()].modifiers;
                try testing.expect(mods.enabling.i);
                try testing.expect(!mods.enabling.m);
                try testing.expect(mods.disabling.m);
            },
            .look_around_assertion => {
                saw_lookahead = true;
                try testing.expectEqual(.lookahead, v.regex.data[rn.index()].look_around_assertion.kind);
            },
            .quantifier => {
                const q = v.regex.quantifier(rn).?;
                if (!q.greedy) {
                    saw_lazy_quant = true;
                    try testing.expectEqual(2, q.min);
                    try testing.expectEqual(@as(?u64, 5), q.max);
                }
            },
            else => {},
        }
    }
    try testing.expect(saw_boundary_start);
    try testing.expect(saw_named_group);
    try testing.expect(saw_named_ref);
    try testing.expect(saw_indexed_ref);
    try testing.expect(saw_modifiers);
    try testing.expect(saw_lookahead);
    try testing.expect(saw_lazy_quant);

    // Walk r2 (/v flag: subtraction character class, unicode property, class string disjunction).
    var saw_subtraction = false;
    var saw_unicode_prop = false;
    var saw_string_disj = false;
    try w.reset(v.regex, roots[1]);
    while (try w.next()) |ev| {
        if (ev != .enter) continue;
        const rn = ev.enter;
        switch (v.regex.tags[rn.index()]) {
            .character_class => {
                const cc = v.regex.data[rn.index()].character_class;
                if (cc.kind == .subtraction) saw_subtraction = true;
            },
            .unicode_property_escape => {
                saw_unicode_prop = true;
                const u = v.regex.unicodePropertyEscape(rn).?;
                try testing.expectEqualStrings("Script", u.name);
                try testing.expectEqualStrings("Latin", u.value.?);
                try testing.expect(!u.negative);
            },
            .class_string_disjunction => saw_string_disj = true,
            else => {},
        }
    }
    try testing.expect(saw_subtraction);
    try testing.expect(saw_unicode_prop);
    try testing.expect(saw_string_disj);
}

test "standalone Regex.parse (B2): valid AST, large quantifier bounds, and diagnostics" {
    const pattern = "(foo|bar){1,5000000000}";
    var re = Ast.Regex.parse(testing.allocator, pattern, "gi");
    defer re.deinit();
    const rv = re.regex.view();
    try testing.expectEqual(0, re.diagnostics.len);
    const root = re.root().?;
    try testing.expectEqual(.pattern, rv.tags[root.index()]);
    try testing.expectEqualStrings(pattern, rv.span(root).text(pattern));

    // Verify large u64 quantifier max round-trips cleanly.
    var saw_quant = false;
    for (rv.tags, 0..) |tag, i| {
        if (tag == .quantifier) {
            saw_quant = true;
            const q = rv.quantifier(Ast.types.RegexNode.from(i)).?;
            try testing.expectEqual(1, q.min);
            try testing.expectEqual(@as(?u64, 5000000000), q.max);
            try testing.expect(q.greedy);
        }
    }
    try testing.expect(saw_quant);

    // Invalid regex produces diagnostics, null root, and zero leaks.
    var bad = Ast.Regex.parse(testing.allocator, "(unclosed", "u");
    defer bad.deinit();
    try testing.expect(bad.root() == null);
    try testing.expectEqual(1, bad.diagnostics.len);
}

test "Ast columns are natively mutable, view() is immutable, and deinit leaves empty state" {
    const source = "function f() { return a + b; }";
    var ast = Ast.parse(testing.allocator, source, .{});
    defer ast.deinit();

    // Columns are directly mutable without const casts.
    ast.tags[0] = ast.tags[0];
    ast.starts[0] = ast.starts[0];

    // View provides immutable slices and standalone traversal.
    const v: Ast.View = ast.view();
    try testing.expectEqualStrings(source, v.span(v.root()).text(source));
    var children = v.childrenReverse(v.root());
    try testing.expect(children.next() != null);
    var rw = v.regionWalk();
    try testing.expectEqual(.program, v.tags[v.regions.last[rw.next().?.enter.index()].index()]);

    // deinit resets to Ast.empty and can be called unconditionally.
    ast.deinit();
    try testing.expectEqual(0, ast.tags.len);
    try testing.expectEqual(0, ast.regions.first.len);
    ast.deinit();
}
