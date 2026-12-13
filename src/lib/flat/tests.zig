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

    try testing.expectEqual(196, std.meta.fieldNames(flat.Tag).len);
    try testing.expectEqual(1, @sizeOf(flat.Tag));
    try testing.expectEqual(8, @sizeOf(flat.Data));
    try testing.expectEqual(@alignOf(f64), @alignOf(flat.Data));
    try testing.expectEqual(8, @sizeOf(flat.Text));
    try testing.expectEqual(@alignOf(u32), @alignOf(flat.Text));
    try testing.expectEqual(4, @sizeOf(flat.SourceType));
    try testing.expect(flat.isLeaf(.missing_element));
    try testing.expect(!flat.isLeaf(.program));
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
    try testing.expectEqualSlices(flat.Tag, &tags, tree.tags);
    try testing.expectEqual(tags.len, tree.data.len);
    try testing.expectEqualSlices(u32, &.{ 6, 10, 14, 18, 14, 10, 6, 0, 0 }, tree.starts);
    try testing.expectEqualSlices(u32, &.{ 19, 20 }, tree.ends);
    try testing.expectEqualSlices(u64, &.{0b10010000}, tree.end_bits);
    try testing.expectEqual(0, tree.bytes.len);
    for (sizes, 0..) |size, i| {
        try testing.expectEqual(size, tree.subtreeSize(i));
    }
    try testing.expectEqual(.multiplication, tree.data[4].binary_expression.operator);
    try testing.expectEqual(.addition, tree.data[5].binary_expression.operator);
    try testing.expectEqual(5, tree.data[5].binary_expression.subtree_size);
    const sum = tree.binaryExpression(5);
    try testing.expectEqual(1, sum.left);
    try testing.expectEqual(4, sum.right);
    try testing.expectEqual(.@"const", tree.data[7].variable_declaration.kind);
    try testing.expectEqual(.module, tree.sourceType().?.module_kind);
    try testing.expect(tree.data[6].variable_declarator.has_init);
    try testing.expectEqualStrings("b * c", tree.text(4, source));
    try testing.expectEqualStrings("a", tree.text(tree.subtreeStart(5), source));
    var children = tree.childrenReverse(5);
    try testing.expectEqual(4, children.next().?);
    try testing.expectEqual(1, children.next().?);
    try testing.expect(children.next() == null);
}

test "for statement preserves missing child slots and update position" {
    const source = "for (; x; ++i) f?.();";
    var parsed = oxc.parse(testing.allocator, source, .{});
    defer parsed.deinit();
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    const loop = tree.root() - 1;
    const flags = tree.data[loop].for_statement;
    const parts = tree.forStatement(loop);
    try testing.expect(parts.init == null);
    try testing.expectEqualStrings("x", tree.text(parts.test_expr.?, source));
    try testing.expectEqualStrings("++i", tree.text(parts.update.?, source));
    try testing.expect(!flags.has_init and flags.has_test and flags.has_update);
    var children = tree.childrenReverse(loop);
    const body = children.next().?;
    const update = children.next().?;
    try testing.expectEqual(.increment, tree.data[update].update_expression.operator);
    try testing.expect(tree.data[update].update_expression.prefix);
    try testing.expect(tree.data[body - 2].call_expression.optional);
}

test "end rank carries over from bit 63 to an equal end in the next chunk" {
    var buf: [64 * 2]u8 = undefined;
    for (0..64) |i| @memcpy(buf[2 * i ..][0..2], "a;");
    var parsed = oxc.parse(testing.allocator, &buf, .{});
    defer parsed.deinit();
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    try testing.expectEqualSlices(u32, &.{ 0, 32, 64 }, tree.end_bases);
    try testing.expectEqualSlices(u64, &.{ 0xaaaaaaaaaaaaaaaa, 0xaaaaaaaaaaaaaaaa, 0 }, tree.end_bits);
    try testing.expectEqual(64, tree.ends.len);
    for (0..128) |i| {
        try testing.expectEqual(i + 1, tree.end(i));
        try testing.expectEqualStrings(if (i % 2 == 0) "a" else "a;", tree.text(i, &buf));
    }
    try testing.expectEqualStrings(&buf, tree.span(128).text(&buf));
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
    for (tree.tags, tree.data, 0..) |tag, data, i| {
        switch (tag) {
            .import_declaration => try testing.expectEqual(.type, data.import_declaration.kind),
            .ts_property_signature => try testing.expect(data.ts_property_signature.readonly and data.ts_property_signature.optional),
            .ts_type_operator => try testing.expectEqual(.keyof, data.ts_type_operator.operator),
            .jsx_element => try testing.expect(data.jsx_element.self_closing),
            .jsx_attribute => try testing.expectEqual(!std.mem.eql(u8, tree.text(i, source), "enabled"), data.jsx_attribute.has_value),
            .boolean_literal => try testing.expect(data.boolean_literal.value),
            .reg_exp_literal => {
                const flags = data.reg_exp_literal.flags;
                try testing.expect(flags.g and flags.i and !flags.m);
                try testing.expectEqualStrings("abc", tree.decoded(i, source).?);
            },
            .object_method_property => try testing.expectEqual(.get, data.object_method_property.kind),
            .return_statement => try testing.expect(data.return_statement.has_argument),
            .logical_expression => try testing.expectEqual(.coalesce, data.logical_expression.operator),
            .null_literal => try testing.expectEqual(4, data.null_literal.len),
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
    try testing.expectEqual(.call_expression, tree.tags[tree.root()]);
    try testing.expect(tree.sourceType() == null);
    var children = tree.childrenReverse(tree.root());
    for ([_][]const u8{ "y + 1", "x", "<T>", "f" }) |expected| {
        try testing.expectEqualStrings(expected, tree.text(children.next().?, source));
    }
    try testing.expect(children.next() == null);
}

test "plain expression leaves need no end entries or copied text" {
    for ([_][]const u8{ "true", "false", "null", "this", "plain", "'text'", "\"\"" }) |source| {
        var parsed = oxc.parseExpression(testing.allocator, source, .{});
        defer parsed.deinit();
        var tree = flat.fromExpression(testing.allocator, parsed.expression.?);
        defer tree.deinit();
        try testing.expectEqual(1, tree.tags.len);
        try testing.expect(tree.tags[0].isLeaf());
        try testing.expectEqual(0, tree.ends.len);
        try testing.expectEqual(0, tree.bytes.len);
        try testing.expectEqualStrings(source, tree.text(0, source));
        if (tree.tags[0] == .boolean_literal) {
            try testing.expectEqual(source.len, tree.data[0].boolean_literal.len);
            try testing.expectEqual(source.len == 4, tree.data[0].boolean_literal.value);
            try testing.expect(std.mem.allEqual(u8, std.mem.asBytes(&tree.data[0])[5..], 0));
        }
    }
}

test "array elisions span the comma token" {
    const source = "[, , x]";
    var parsed = oxc.parseExpression(testing.allocator, source, .{});
    defer parsed.deinit();
    var tree = flat.fromExpression(testing.allocator, parsed.expression.?);
    defer tree.deinit();
    for ([_]u32{ 1, 3 }, 0..) |pos, i| {
        try testing.expectEqual(.elision, tree.tags[i]);
        try testing.expectEqual(pos, tree.start(i));
        try testing.expectEqualStrings(",", tree.text(i, source));
    }
}

test "synthetic this in invalid interface heritage preserves its zero-width recovery span" {
    const source = "interface A extends f() {}";
    var parsed = oxc.parse(testing.allocator, source, .{ .source_type = .ts });
    defer parsed.deinit();
    try testing.expect(parsed.diagnostics.len > 0);
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    const i = std.mem.findScalar(flat.Tag, tree.tags, .this_expression) orelse return error.MissingRecoveryNode;
    try testing.expectEqual(0, tree.start(i));
    try testing.expectEqual(0, tree.end(i));
    try testing.expectEqualStrings("", tree.text(i, source));
}

test "fromExpression preserves a decoded JSX entity with the same byte width as its source" {
    const source = "<>&acE;</>";
    const decoded = "\u{223e}\u{0333}";
    var parsed = oxc.parseExpression(testing.allocator, source, .{ .source_type = .tsx });
    defer parsed.deinit();
    try testing.expectEqual(0, parsed.diagnostics.len);

    // Oxc 0.161 keeps JSX entities raw. Model an AST with a decoded value
    // while retaining the real source span and the original parser allocation.
    var expr = parsed.expression.?.*;
    var fragment = expr.unpack().jsx_fragment.*;
    var text = fragment.children.slice()[0].unpack().text.*;
    text.value = .{ .ptr = decoded.ptr, .len = decoded.len };
    const children = [_]oxc.ast.JSXChild{.{ .tag = .text, .payload = .{ .text = &text } }};
    fragment.children.ptr = &children;
    fragment.children.cap = children.len;
    expr.payload.jsx_fragment = &fragment;

    var tree = flat.fromExpression(testing.allocator, &expr);
    defer tree.deinit();
    const i = std.mem.findScalar(flat.Tag, tree.tags, .jsx_text).?;
    try testing.expectEqualStrings("&acE;", tree.text(i, source));
    try testing.expectEqualStrings(decoded, tree.decoded(i, source).?);
}

test "numeric values are inline while different spellings keep their own spans" {
    const source = "[1, 0x01, 1e0, 1_000, 1.25, 1e999]";
    var parsed = oxc.parseExpression(testing.allocator, source, .{});
    defer parsed.deinit();
    var tree = flat.fromExpression(testing.allocator, parsed.expression.?);
    defer tree.deinit();
    try testing.expectEqual(0, tree.bytes.len);
    const tokens = [_][]const u8{ "1", "0x01", "1e0", "1_000", "1.25", "1e999" };
    const values = [_]f64{ 1, 1, 1, 1000, 1.25, std.math.inf(f64) };
    for (tokens, values, 0..) |token, value, i| {
        try testing.expectEqual(.numeric_literal, tree.tags[i]);
        try testing.expectEqual(value, tree.data[i].numeric_literal);
        try testing.expectEqualStrings(token, tree.text(i, source));
    }
}

test "directives use raw inner source even inside expression roots" {
    const source =
        \\function () { "use\x20strict"; return "\u0061"; }
    ;
    var tree = blk: {
        var parsed = oxc.parseExpression(testing.allocator, source, .{});
        defer parsed.deinit();
        try testing.expectEqual(0, parsed.diagnostics.len);
        break :blk flat.fromExpression(testing.allocator, parsed.expression.?);
    };
    defer tree.deinit();
    const directive = std.mem.indexOfScalar(flat.Tag, tree.tags, .directive).?;
    try testing.expectEqual(2, tree.subtreeSize(directive));
    try testing.expectEqual(.string_literal, tree.tags[directive - 1]);
    try testing.expectEqualStrings("use\\x20strict", tree.decoded(directive, source).?);
    try testing.expect(tree.decoded(directive, "") == null);
    try testing.expectEqualStrings("use strict", tree.decoded(directive - 1, "").?);
    try testing.expectEqualStrings("a", tree.decoded(directive + 1, "").?);
    try testing.expectEqualStrings("use stricta", tree.bytes);
}

test "metadata lives on parents and structural wrappers keep their children" {
    const source =
        \\import {} from "a"; import "b"; import source m from "m"; import.defer("x");
        \\abstract class C extends B<T> {
        \\  public static readonly ["x"] = 1;
        \\  #field;
        \\  [index: string]: number;
        \\}
        \\type M<T> = { -readonly [K in keyof T as K]+?: T };
        \\type Tuple = [x?: string];
        \\declare /* gap */ global { function f(this: T): void }
    ;
    var parsed = oxc.parse(testing.allocator, source, .{ .source_type = .ts });
    defer parsed.deinit();
    try testing.expectEqual(0, parsed.diagnostics.len);
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    try testing.expectEqual(.type_script, tree.data[tree.root()].program.source_type.language);
    var imports: usize = 0;
    var checked: usize = 0;
    for (tree.tags, tree.data, 0..) |tag, data, i| {
        switch (tag) {
            .import_declaration => {
                try testing.expectEqual(imports == 0, data.import_declaration.empty_specifiers);
                try testing.expectEqual(imports == 2, data.import_declaration.phase == .source);
                if (imports != 2) try testing.expectEqual(2, tree.subtreeSize(i));
                imports += 1;
            },
            .import_expression => try testing.expectEqual(.@"defer", data.import_expression.phase),
            .class => try testing.expect(data.class.is_abstract),
            .class_heritage => {
                var children = tree.childrenReverse(i);
                try testing.expectEqualStrings("<T>", tree.text(children.next().?, source));
                try testing.expectEqualStrings("B", tree.text(children.next().?, source));
                try testing.expect(children.next() == null);
            },
            .computed_key => {
                try testing.expectEqual(2, tree.subtreeSize(i));
                try testing.expectEqualStrings("\"x\"", tree.text(i, source));
            },
            .property_definition => if (data.property_definition.accessibility == .public) {
                try testing.expect(data.property_definition.flags.is_static);
                try testing.expect(data.property_definition.flags.readonly);
            } else continue,
            .private_identifier => {
                try testing.expect(!data.private_identifier.len.in_bytes);
                try testing.expectEqualStrings("field", tree.decoded(i, source).?);
                try testing.expectEqualStrings("#field", tree.text(i, source));
            },
            .ts_index_signature => {
                var children = tree.childrenReverse(i);
                try testing.expectEqualStrings(": number", tree.text(children.next().?, source));
                const name = children.next().?;
                try testing.expectEqual(.ts_index_signature_name, tree.tags[name]);
                try testing.expectEqualStrings("index", tree.decoded(name, source).?);
                try testing.expectEqualStrings("index: string", tree.text(name, source));
                try testing.expectEqualStrings(": string", tree.text(children.next().?, source));
                try testing.expect(children.next() == null);
            },
            .ts_mapped_type => {
                try testing.expectEqual(.minus, data.ts_mapped_type.readonly);
                try testing.expectEqual(.plus, data.ts_mapped_type.optional);
                try testing.expect(data.ts_mapped_type.has_name_type);
            },
            .ts_named_tuple_member => try testing.expect(data.ts_named_tuple_member.optional),
            .ts_this_parameter => try testing.expectEqualStrings("this", tree.keywordSpan(i).text(source)),
            .ts_global_declaration => {
                try testing.expect(data.ts_global_declaration.keyword.declare);
                try testing.expectEqualStrings("global", tree.keywordSpan(i).text(source));
            },
            else => continue,
        }
        checked += 1;
    }
    try testing.expectEqual(3, imports);
    try testing.expectEqual(14, checked);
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
        try testing.expectEqual(tree.tags.len, tree.subtreeSize(tree.root()));
        var found = false;
        for (tree.tags, 0..) |actual, i| {
            if (actual == tag) found = true;
            try testing.expect(tree.start(i) <= tree.end(i) and tree.end(i) <= source.len);
            try testing.expect(tree.subtreeSize(i) > 0 and tree.subtreeSize(i) <= i + 1);
            var it = tree.childrenReverse(i);
            while (it.next()) |child| {
                try testing.expect(child < i);
                try testing.expect(it.end >= it.first);
            }
        }
        try testing.expect(found);
    }
}

test "virtual nodes preserve destructuring holes, including consecutive and trailing slots" {
    const source =
        \\const [a,  b] = xs;
        \\const [c, ,d] = xs;
        \\[, ,a, ,...b] = xs;
        \\const [,,] = xs;
    ;
    var parsed = oxc.parse(testing.allocator, source, .{});
    defer parsed.deinit();
    try testing.expectEqual(0, parsed.diagnostics.len);
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    var pattern: usize = 0;
    for (tree.tags, 0..) |tag, i| {
        if (tag != .array_pattern and tag != .array_assignment_target) continue;
        var slots = tree.arraySlotsReverse(i);
        const expected = [_][]const u8{ "xx", "x_x", "_x__", "__" };
        for (expected[pattern]) |slot| {
            const item = slots.next().?;
            try testing.expectEqual(slot == '_', tree.tags[item] == .missing_element);
            if (slot == '_') try testing.expectEqual(tree.start(item), tree.end(item));
        }
        try testing.expect(slots.next() == null);
        pattern += 1;
    }
    try testing.expectEqual(4, pattern);
}

test "a lone type child can be either a constraint or a default" {
    const source = "type A<T extends X, U = X> = [T, U]";
    var parsed = oxc.parse(testing.allocator, source, .{ .source_type = .ts });
    defer parsed.deinit();
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    var count: usize = 0;
    for (tree.tags, 0..) |tag, i| {
        if (tag != .ts_type_parameter) continue;
        const param = tree.typeParameter(i);
        try testing.expectEqual(count == 0, param.constraint != null);
        try testing.expectEqual(count == 1, param.default != null);
        try testing.expectEqualStrings("X", tree.text(param.constraint orelse param.default.?, source));
        count += 1;
    }
    try testing.expectEqual(2, count);
}

test "all 193 Oxc tags and three structural tags occur in JS, TS and JSX" {
    const sources = [_][]const u8{
        \\import {} from "x"; import "x"; import source m from "m"; import.defer("x");
        ,
        \\abstract class A<in T, out U> extends B<T> implements I {
        \\  protected abstract foo(x: T): U;
        \\  public static readonly ["x"] = 42;
        \\  private override field!: T;
        \\  constructor(public override readonly y: T) {}
        \\  static [index: string]: number;
        \\}
        ,
        \\type M<T extends X, U = X> = { -readonly [K in keyof T as K]+?: U };
        \\enum E { "a", ["b"], [`c`] }
        \\declare global { function f(this: T): void }
        ,
        \\const o = { ["__proto__"]: 1, "__proto__": 2, [1n]: 3, get [f()]() {} };
        \\const { ["a"]: a } = o; ({ ["a"]: b } = o);
        ,
        \\const a = <A x="&amp;">hello &amp; {x}</A>; const b = <></>;
        ,
        \\for (x;;) {} for (;x;) {} for (;;x) {} for (x;y;z) {}
        \\try { throw 2 } catch { } finally {} switch (x) { case 1: break; default: }
        ,
        \\#!/usr/bin/env node
        \\"use strict"; /* hi */ const s = tag`a${1.2}b${0xff}c`;
        \\const r = /[a-z]/gi; class C { #x = 0; foo() { return this.#x; } }
        ,
        \\import def, {val as v} from "a" with {type: "json"}; import * as ns from "b";
        \\export const item = import.meta; export { v }; export { x as y } from "z";
        \\export default () => new C(...args); export * as things from "things";
        ,
        \\@dec class C extends D {
        \\  static { debugger; } accessor x = true;
        \\  #p; method() { return #p in this ? super.m() : null; }
        \\}
        \\async function* f(a = 1, ...args) {
        \\  const [x = 0, ,y, ...rest] = [,,...args];
        \\  [x = 1, ,...rest] = args; ({x, y: z, ...rest} = obj);
        \\  yield* (x, y); await a?.[0]?.(); return new.target;
        \\}
        ,
        \\; let n = 0; outer: do { if (n++ && !flag) continue outer; } while (n < 3);
        \\while (true) break; for (let name in obj) {} for (const elem of list) {}
        \\try { throw new Error() } catch (e) { console.log(e) }
        ,
        \\const view = <Ns.View {...props} xml:lang="en">{/* comment */}{...items}<svg:path /></Ns.View>;
        ,
        \\type I = intrinsic;
        \\type All = any | string | boolean | number | never | unknown | null | undefined | void | symbol | object | bigint;
        \\type Doc = [?, !Foo, ?Bar]; type Tuple = [string?, ...number[]]; type Named = [a: 1, b?: 2];
        \\type X<T> = (T & {key: number}) extends infer U ? U[keyof U] : `ok${T}`;
        \\type Fn = <T>(a: T) => a is T; type Ctor = abstract new () => X<unknown>;
        \\type Q = typeof ns.name; type From = import("pkg").Outer.Inner<string>;
        \\interface A<T> extends ns.B<T> { readonly x?: this; <V>(v: V): T; fn(): void; new (): T; }
        \\declare module "a" { export function g(): void; } namespace NS { export const x = 1; }
        \\const x = value! as X<number> satisfies I; const y = f<string>;
        ,
        \\import Foo = require("foo"); export = Foo; export as namespace Foo;
        ,
    };
    var seen: [std.meta.fieldNames(flat.Tag).len]bool = @splat(false);
    for (sources) |source| {
        try checkFixture(source, .{ .source_type = .tsx }, &seen);
    }
    try checkFixture("with (obj) { %DebugPrint(x); }", .{ .source_type = .js, .allow_v8_intrinsics = true }, &seen);
    try checkFixture("const n = <number>x;", .{ .source_type = .ts }, &seen);
    for (seen, std.meta.fieldNames(flat.Tag)) |present, tag| {
        if (!present) std.debug.print("unexercised tag: {s}\n", .{tag});
    }
    try testing.expect(std.mem.allEqual(bool, &seen, true));
}

fn checkFixture(source: []const u8, opts: oxc.Options, seen: []bool) !void {
    errdefer std.debug.print("fixture: {s}\n", .{source});
    var parsed = oxc.parse(testing.allocator, source, opts);
    defer parsed.deinit();
    for (parsed.diagnostics) |diag| std.debug.print("{s}\n", .{diag.message.slice()});
    try testing.expectEqual(0, parsed.diagnostics.len);
    var tree = flat.fromProgram(testing.allocator, parsed.program);
    defer tree.deinit();
    try testing.expectEqual(tree.tags.len, tree.subtreeSize(tree.root()));
    for (tree.tags, 0..) |tag, i| {
        seen[@backingInt(tag)] = true;
        try testing.expect(tree.start(i) <= tree.end(i) and tree.end(i) <= source.len);
    }
}

test "numbers, WTF-8, cooked and invalid template escapes and comments survive arena teardown" {
    const source =
        \\// test
        \\const \u0061 = ["plain", "\uD800", 0x2a, 0x2an, `a\n`, tag`\unicode`];
    ;
    var tree = blk: {
        var parsed = oxc.parse(testing.allocator, source, .{});
        defer parsed.deinit();
        try testing.expectEqual(0, parsed.diagnostics.len);
        break :blk flat.fromProgram(testing.allocator, parsed.program);
    };
    defer tree.deinit();
    try testing.expectEqualStrings("// test", tree.comments[0].span.text(source));
    try testing.expectEqual(tree.root(), tree.comments[0].node_id.get());
    try testing.expect(tree.data[0].binding_identifier.len.in_bytes);
    try testing.expect(!tree.data[1].string_literal.len.in_bytes);
    try testing.expect(tree.data[2].string_literal.len.in_bytes);
    try testing.expectEqualStrings("\\u0061", tree.text(0, source));
    try testing.expectEqualStrings("\"\\uD800\"", tree.text(2, source));
    try testing.expectEqualStrings("a", tree.decoded(0, source).?);
    try testing.expectEqualStrings("plain", tree.decoded(1, source).?);
    try testing.expectEqualStrings("\xed\xa0\x80", tree.decoded(2, source).?);
    try testing.expectEqual(42.0, tree.number(3).?);
    try testing.expectEqualStrings("42", tree.decoded(4, source).?);
    try testing.expectEqualStrings("a\n", tree.decoded(5, source).?);
    try testing.expectEqualStrings("a\\n", tree.templateRaw(5).?);
    try testing.expect(tree.decoded(8, source) == null);
    try testing.expectEqualStrings("\\unicode", tree.templateRaw(8).?);
}
