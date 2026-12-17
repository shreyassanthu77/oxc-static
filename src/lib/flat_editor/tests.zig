const std = @import("std");
const Ast = @import("oxc_flat");
const Editor = @import("oxc_flat_editor");
const testing = std.testing;
const gpa = testing.allocator;

test "take transfers ownership, leaves source empty, and finish without edits returns the original tree" {
    var original = Ast.parseExpression(gpa, "a + b", .{});
    defer original.deinit();

    const ptr = original.tags.ptr;
    var editor = Editor.take(&original);
    defer editor.deinit();
    try testing.expectEqual(0, original.tags.len);

    var result = try editor.finish();
    defer result.deinit();
    try testing.expect(ptr == result.tags.ptr);
    editor.deinit();
}

test "in-place leaf patches with token-length builders finish without compaction" {
    const source = "f(a, b, 42, c)";
    var original = Ast.parseExpression(gpa, source, .{});
    defer original.deinit();

    const ptr = original.tags.ptr;
    var editor = Editor.take(&original);
    defer editor.deinit();

    const t = try editor.booleanLiteral(true);
    const n = try editor.leaf(.null_literal);
    try editor.replace(.from(2), t);
    try editor.replace(.from(1), n);

    var result = try editor.finish();
    defer result.deinit();
    try testing.expect(ptr == result.tags.ptr);
    const rv = result.view();
    try testing.expectEqual(.null_literal, rv.tags[1]);
    try testing.expectEqual(.boolean_literal, rv.tags[2]);
    try testing.expect(rv.data[2].boolean_literal.value);
    try testing.expectEqualStrings("42", rv.span(.from(3)).text(source));
}

test "replace on enter with walk, Ref queries, and synthetic text decoding using original source" {
    const source = "a + b";
    var original = Ast.parseExpression(gpa, source, .{});
    defer original.deinit();

    var editor = Editor.take(&original);
    defer editor.deinit();

    const repl = try editor.text(.identifier_reference, "newName");

    var walk = try editor.walk(gpa);
    defer walk.deinit();

    var visited_staged: usize = 0;
    while (try walk.next()) |event| switch (event) {
        .enter => |ref| {
            if (!ref.isOriginal()) {
                visited_staged += 1;
                try testing.expectEqual(null, ref.originalNode());
                try testing.expectEqualStrings("newName", ref.decoded(source).?);
            } else if (ref.tag() == .identifier_reference) {
                const orig = ref.originalNode().?;
                try walk.replaceCurrent(repl, if (orig.index() == 0) .visit else .skip);
            }
        },
        .leave => {},
    };
    try testing.expectEqual(1, visited_staged);

    var result = try editor.finish();
    defer result.deinit();
    const rv = result.view();
    for (0..2) |i| {
        try testing.expectEqualStrings("newName", rv.decoded(.from(i), source).?);
        try testing.expectEqualStrings("", rv.span(.from(i)).text(source));
    }
}

test "retry after OOM in replaceCurrent, restart a walk and abandon a redirected root" {
    var original = Ast.parseExpression(gpa, "x+y", .{});
    defer original.deinit();

    const root = original.view().root();
    var editor = Editor.take(&original);
    defer editor.deinit();
    const repl = try editor.parseExpression("f(z)", .{});

    var failing = testing.FailingAllocator.init(gpa, .{});
    var walk = try editor.walk(failing.allocator());
    defer walk.deinit();

    try testing.expectEqual(root, (try walk.next()).?.enter.originalNode().?);
    failing.fail_index = failing.alloc_index;
    try testing.expectError(error.OutOfMemory, walk.replaceCurrent(repl, .visit));
    failing.fail_index = std.math.maxInt(usize);
    try walk.replaceCurrent(repl, .skip);
    try testing.expect(try walk.next() == null);

    try walk.restart();
    try testing.expectEqual(.call_expression, (try walk.next()).?.enter.tag());
    walk.skip();
    try testing.expect(try walk.next() == null);
}

test "parseStatement replaces one function with another and rejects invalid or multi-statement snippets" {
    const source = "function oldFn(a) { return a + 1; } const x = oldFn(2);";
    var original = Ast.parse(gpa, source, .{});
    defer original.deinit();

    const old_fn = find(&original, .function);
    var editor = Editor.take(&original);
    defer editor.deinit();

    try testing.expectError(error.ParseError, editor.parseExpression("1 +", .{}));
    try testing.expectError(error.ParseError, editor.parseStatement("const a = 1; const b = 2;", .{}));
    try testing.expectError(error.ParseError, editor.parseStatement("", .{}));

    const new_fn = try editor.parseStatement("function newFn(b) { return b * 2; }", .{});
    try editor.replace(old_fn, new_fn);

    var result = try editor.finish();
    defer result.deinit();

    var expected = Ast.parse(gpa, "function newFn(b) { return b * 2; } const x = oldFn(2);", .{});
    defer expected.deinit();

    try expectSameTreeShape(expected.view(), result.view());
    const rv = result.view();
    try testing.expectEqualStrings("newFn", rv.decoded(find(&result, .binding_identifier), source).?);
}

test "begin/end wrap a copied subtree while preserving its original spans" {
    const source = "if (cond) { keep(a + b); }";
    var original = Ast.parse(gpa, source, .{});
    defer original.deinit();

    const if_node = find(&original, .if_statement);
    const call_node = find(&original, .call_expression);

    var editor = Editor.take(&original);
    defer editor.deinit();

    // Wrap the existing call in a new block_statement > expression_statement > unary `!call`.
    const block_mark = editor.begin(.block_statement);
    const stmt_mark = editor.begin(.expression_statement);
    const unary_mark = editor.begin(.unary_expression);
    _ = try editor.copySubtree(call_node);
    _ = try editor.end(unary_mark, .{
        .unary_expression = .{ .subtree_size = 0, .operator = .logical_not },
    });
    _ = try editor.end(stmt_mark, .{ .expression_statement = .{ .subtree_size = 0 } });
    const block = try editor.end(block_mark, .{ .block_statement = .{ .subtree_size = 0 } });

    try editor.replace(if_node, block);

    var result = try editor.finish();
    defer result.deinit();

    var expected = Ast.parse(gpa, "{ !keep(a + b); }", .{});
    defer expected.deinit();

    try expectSameTreeShape(expected.view(), result.view());
    const rv = result.view();
    // Cloned call kept its real span into `source`!
    try testing.expectEqualStrings("keep(a + b)", rv.span(find(&result, .call_expression)).text(source));
}

test "copySubtreeFrom detaches from external Ast immediately and direct builders work" {
    const source = "const a = old;";
    var original = Ast.parse(gpa, source, .{});
    defer original.deinit();

    const old_id = find(&original, .identifier_reference);
    var editor = Editor.take(&original);
    defer editor.deinit();

    const imported = blk: {
        const other_src = "foo(`hello\\nworld`) + 3.5";
        var other = Ast.parseExpression(gpa, other_src, .{});
        defer other.deinit();
        break :blk try editor.copySubtreeFrom(other.view(), other.view().root(), other_src);
    };
    try editor.replace(old_id, imported);

    var result = try editor.finish();
    defer result.deinit();
    const rv = result.view();
    try testing.expectEqualStrings("foo", rv.decoded(find(&result, .identifier_reference), source).?);
    try testing.expectEqualStrings("hello\nworld", rv.decoded(find(&result, .template_element), source).?);
    try testing.expectEqual(3.5, rv.data[find(&result, .numeric_literal).index()].numeric_literal);
}

test "compact updates enclosing subtree sizes when replacing their first child" {
    var original = Ast.parse(gpa, "{{old();} tail();}", .{});
    defer original.deinit();

    const inner_block = find(&original, .block_statement);
    var editor = Editor.take(&original);
    defer editor.deinit();
    const stmt = try editor.parseStatement("use(()=>x);", .{});
    try editor.replace(inner_block, stmt);

    var result = try editor.finish();
    defer result.deinit();
    var expected = Ast.parse(gpa, "{use(()=>x); tail();}", .{});
    defer expected.deinit();

    try expectSameTreeShape(expected.view(), result.view());
}

test "compact mixed growth and shrinkage, byte pools and comments" {
    const source = "// hi\nfunction f(){return x + big(a,b,c);} if (y) { old(); }";
    var original = Ast.parse(gpa, source, .{});
    defer original.deinit();

    const call = find(&original, .call_expression);
    const if_node = find(&original, .if_statement);
    const x = find(&original, .identifier_reference);
    var editor = Editor.take(&original);
    defer editor.deinit();

    const block = try editor.parseStatement("{ probe(()=>z); }", .{});
    const wrap_id = try editor.text(.identifier_reference, "wrap");
    const wrap_call = try editor.parseExpression("wrap(`\\u0061`)", .{});

    try editor.replace(if_node, block);
    try editor.replace(call, wrap_id);
    try editor.replace(x, wrap_call);

    var expected = Ast.parse(gpa, "function f(){return wrap(`a`) + wrap;} { probe(()=>z); }", .{});
    defer expected.deinit();

    var walk = try editor.walk(gpa);
    defer walk.deinit();
    var row: usize = 0;
    while (try walk.next()) |event| switch (event) {
        .enter => {},
        .leave => |ref| {
            try testing.expectEqual(expected.tags[row], ref.tag());
            row += 1;
        },
    };
    try testing.expectEqual(expected.tags.len, row);

    var result = try editor.finish();
    defer result.deinit();
    const rv = result.view();
    try expectSameTreeShape(expected.view(), rv);
    try testing.expectEqualStrings("wrap", rv.decoded(find(&result, .identifier_reference), source).?);
    try testing.expectEqualStrings("a", rv.decoded(find(&result, .template_element), source).?);
    try testing.expectEqual(rv.root(), result.comments[0].node);
    try testing.expect(result.module_record == null);
}

test "finish can retry after allocation failure and handles root growth" {
    const source = "x";
    var failing = testing.FailingAllocator.init(gpa, .{});
    var original = Ast.parseExpression(failing.allocator(), source, .{});
    defer original.deinit();

    var editor = Editor.take(&original);
    defer editor.deinit();
    const repl = try editor.parseExpression("a + f(1)", .{});
    try editor.replace(.from(0), repl);

    var expected = Ast.parseExpression(gpa, "a + f(1)", .{});
    defer expected.deinit();

    const live = failing.allocated_bytes - failing.freed_bytes;
    for (0..32) |n| {
        failing.fail_index = failing.alloc_index + n;
        var result = editor.finish() catch |err| {
            try testing.expectEqual(error.OutOfMemory, err);
            try testing.expectEqual(live, failing.allocated_bytes - failing.freed_bytes);
            continue;
        };
        defer result.deinit();
        const rv = result.view();
        try expectSameTreeShape(expected.view(), rv);
        try testing.expectEqualStrings("f", rv.decoded(.from(1), source).?);
        return;
    }
    return error.FinishNeverSucceeded;
}

test "regex decoding, parsed regex AST merging, reuse at multiple sites, and multi-round cloning" {
    const source = "const a = /(?<orig>[a-z]{2,4})\\k<orig>/u; const b = x; const c = y; const d = z;";
    const opts: Ast.types.Options = .{ .parse_regular_expression = true };

    var original = Ast.parse(gpa, source, opts);
    defer original.deinit();

    var idents: [3]Ast.types.Node = undefined;
    var ident_count: usize = 0;
    for (original.tags, 0..) |tag, i| {
        if (tag == .identifier_reference) {
            idents[ident_count] = .from(i);
            ident_count += 1;
        }
    }
    try testing.expectEqual(3, ident_count);

    var editor = Editor.take(&original);
    defer editor.deinit();

    const parsed_re = try editor.parseExpression("/(?<repl>\\p{Script=Latin}+)(foo)\\k<repl>{1,3}?/u", opts);
    const synth_re = try editor.regExpLiteral("abc+", .{ .g = true, .i = true });

    // Reuse the same parsed regex subtree at TWO sites, plus a synthetic regex literal.
    try editor.replace(idents[0], parsed_re);
    try editor.replace(idents[1], parsed_re);
    try editor.replace(idents[2], synth_re);

    var result = try editor.finish();
    defer result.deinit();
    const rv = result.view();

    var regex_nodes: [4]Ast.types.Node = undefined;
    var regex_count: usize = 0;
    for (rv.tags, 0..) |tag, i| {
        if (tag == .reg_exp_literal) {
            regex_nodes[regex_count] = .from(i);
            regex_count += 1;
        }
    }
    try testing.expectEqual(4, regex_count);

    // 1. Original regex intact.
    try testing.expectEqualStrings("(?<orig>[a-z]{2,4})\\k<orig>", rv.decoded(regex_nodes[0], source).?);
    const orig_root = rv.regexRoot(regex_nodes[0]).?;
    try testing.expectEqualStrings("(?<orig>[a-z]{2,4})\\k<orig>", rv.regex.span(orig_root).text(source));

    // 2 & 3. Both grafted copies decode pattern AND walk their relocated parsed regex AST!
    for (regex_nodes[1..3]) |re_node| {
        try testing.expectEqualStrings("(?<repl>\\p{Script=Latin}+)(foo)\\k<repl>{1,3}?", rv.decoded(re_node, source).?);
        const repl_root = rv.regexRoot(re_node).?;

        var saw_named_group = false;
        var saw_unnamed_group = false;
        var saw_named_ref = false;
        var saw_unicode_prop = false;
        var saw_lazy_quant = false;

        var walk = try rv.regex.walk(gpa, repl_root);
        defer walk.deinit();
        while (try walk.next()) |ev| {
            if (ev != .enter) continue;
            const rn = ev.enter;
            switch (rv.regex.tags[rn.index()]) {
                .capturing_group => {
                    if (rv.regex.capturingGroupName(rn)) |name| {
                        saw_named_group = true;
                        try testing.expectEqualStrings("repl", name);
                    } else {
                        saw_unnamed_group = true;
                    }
                },
                .named_reference => {
                    saw_named_ref = true;
                    try testing.expectEqualStrings("repl", rv.regex.namedReference(rn).?);
                },
                .unicode_property_escape => {
                    saw_unicode_prop = true;
                    const u = rv.regex.unicodePropertyEscape(rn).?;
                    try testing.expectEqualStrings("Script", u.name);
                    try testing.expectEqualStrings("Latin", u.value.?);
                },
                .quantifier => {
                    const q = rv.regex.quantifier(rn).?;
                    if (!q.greedy) {
                        saw_lazy_quant = true;
                        try testing.expectEqual(1, q.min);
                        try testing.expectEqual(@as(?u64, 3), q.max);
                    }
                },
                else => {},
            }
        }
        try testing.expect(saw_named_group);
        try testing.expect(saw_unnamed_group);
        try testing.expect(saw_named_ref);
        try testing.expect(saw_unicode_prop);
        try testing.expect(saw_lazy_quant);
    }

    // 4. Synthetic regex literal decodes pattern and flags with original source.
    try testing.expectEqualStrings("abc+", rv.decoded(regex_nodes[3], source).?);
    try testing.expect(rv.data[regex_nodes[3].index()].reg_exp_literal.flags.g);
    try testing.expect(rv.data[regex_nodes[3].index()].reg_exp_literal.flags.i);
    try testing.expectEqual(null, rv.regexRoot(regex_nodes[3]));

    // Round 2: clone the previously-edited `in_bytes` regex onto the first regex slot.
    var editor2 = Editor.take(&result);
    defer editor2.deinit();
    const cloned_re = try editor2.copySubtree(regex_nodes[1]);
    try editor2.replace(regex_nodes[0], cloned_re);

    var result2 = try editor2.finish();
    defer result2.deinit();
    const rv2 = result2.view();
    try testing.expectEqualStrings("(?<repl>\\p{Script=Latin}+)(foo)\\k<repl>{1,3}?", rv2.decoded(regex_nodes[0], source).?);
    try testing.expect(rv2.regexRoot(regex_nodes[0]) != null);
}

test "parse program replacement and synthetic directive decoding" {
    const source = "const a = 1;";
    var original = Ast.parse(gpa, source, .{});
    defer original.deinit();

    const root = original.view().root();
    var editor = Editor.take(&original);
    defer editor.deinit();

    const new_prog = try editor.parse("\"use strict\"; const b = 2;", .{});
    try editor.replace(root, new_prog);

    var result = try editor.finish();
    defer result.deinit();
    const rv = result.view();
    try testing.expectEqualStrings("use strict", rv.decoded(find(&result, .directive), source).?);
    try testing.expectEqualStrings("b", rv.decoded(find(&result, .binding_identifier), source).?);
}

test "atom table deduplicates across original and staged identifiers and preserves predefined in-place patches" {
    const source = "foo + bar + baz";
    var original = Ast.parseExpression(gpa, source, .{});
    defer original.deinit();

    // Predefined atom replacement on an identifier stays in-place without compaction.
    {
        var copy = Ast.parseExpression(gpa, source, .{});
        defer copy.deinit();
        const ptr = copy.tags.ptr;
        var ed = Editor.take(&copy);
        defer ed.deinit();
        const eval_id = try ed.text(.identifier_reference, "eval");
        try ed.replace(.from(0), eval_id);
        var res = try ed.finish();
        defer res.deinit();
        try testing.expect(ptr == res.tags.ptr);
        try testing.expectEqual(Ast.types.AtomId.eval, res.view().identAtom(.from(0)));
        try testing.expectEqualStrings("eval", res.view().atomText(res.view().identAtom(.from(0))));
    }

    // Dynamic atoms merge with original atoms without duplicates.
    var editor = Editor.take(&original);
    defer editor.deinit();
    const repl = try editor.parseExpression("foo + freshName", .{});
    try editor.replace(.from(1), repl); // replace `bar`

    var result = try editor.finish();
    defer result.deinit();
    const rv = result.view();

    // `foo` in original (node 0) and `foo` in staged replacement share the exact same AtomId.
    const orig_foo = rv.identAtom(.from(0));
    var saw_dup_foo = false;
    var saw_fresh = false;
    for (rv.tags, 0..) |tag, i| {
        if (!tag.isIdent()) continue;
        const n = Ast.types.Node.from(i);
        const atom = rv.identAtom(n);
        const text = rv.atomText(atom);
        try testing.expectEqual(std.hash.Wyhash.hash(0, text), rv.atomHash(atom));
        if (i != 0 and std.mem.eql(u8, text, "foo")) {
            try testing.expectEqual(orig_foo, atom);
            saw_dup_foo = true;
        }
        if (std.mem.eql(u8, text, "freshName")) saw_fresh = true;
    }
    try testing.expect(saw_dup_foo);
    try testing.expect(saw_fresh);
    // Original atoms: foo, bar, baz (3) + freshName (1) = 4 (no duplicate for `foo`).
    try testing.expectEqual(4, rv.atoms.len);
}

fn expectSameTreeShape(expected: Ast.View, actual: Ast.View) !void {
    try testing.expectEqualSlices(Ast.types.Tag, expected.tags, actual.tags);
    for (0..expected.tags.len) |i| {
        try testing.expectEqual(expected.subtreeSize(.from(i)), actual.subtreeSize(.from(i)));
    }
}

fn find(ast: *const Ast, tag: Ast.types.Tag) Ast.types.Node {
    return .from(std.mem.findScalar(Ast.types.Tag, ast.tags, tag).?);
}
