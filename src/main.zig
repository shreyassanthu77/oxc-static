const std = @import("std");
const oxc = @import("oxc");
const oxc_semantic = @import("oxc_semantic");

pub fn main(init: std.process.Init) !void {
    const io = init.io;
    const gpa = init.gpa;

    const source =
        \\const re = /^[a-z]+(\d+)$/gi;
        \\const x: number = 1 + 2;
        \\function hello(name: string): string {
        \\    return `Hello, ${name}!`;
        \\}
        \\export default hello("world");
    ;

    var result = oxc.parse(gpa, source, .{
        .source_type = .ts,
        .parse_regular_expression = true,
    });
    defer result.deinit();

    var stdout_buf: [4096]u8 = undefined;
    var stdout_writer = std.Io.File.stdout().writer(io, &stdout_buf);
    const out = &stdout_writer.interface;

    const stmts = result.program.body.slice();
    try out.print("Parsed {d} statements (errors={d}, fatal={})\n", .{
        stmts.len,
        result.diagnostics.len,
        result.fatal_error,
    });

    for (stmts, 0..) |*stmt, i| {
        switch (stmt.unpack()) {
            .variable_declaration => |decl| {
                const d = &decl.declarations.slice()[0];
                const name = switch (d.id.unpack()) {
                    .binding_identifier => |bi| bi.name.slice(),
                    else => "<pattern>",
                };
                try out.print("  [{d}] VariableDeclaration ({s}) {s}", .{ i, @tagName(decl.kind), name });
                if (d.init.unpack()) |init_expr| {
                    if (init_expr == .reg_exp_literal) {
                        const rel = init_expr.reg_exp_literal;
                        if (rel.regex.pattern.pattern) |regex_ast| {
                            try out.print(" = /{s}/ (g={} i={} m={} alternatives={d})", .{
                                rel.regex.pattern.text.slice(),
                                rel.regex.flags.g,
                                rel.regex.flags.i,
                                rel.regex.flags.m,
                                regex_ast.body.body.slice().len,
                            });
                        }
                    }
                }
                try out.writeAll("\n");
            },
            .function_declaration => |func| {
                const fname = if (func.id.get()) |id| id.name.slice() else "<anon>";
                try out.print("  [{d}] FunctionDeclaration {s} (params={d})\n", .{
                    i,
                    fname,
                    func.params.items.slice().len,
                });
            },
            .export_default_declaration => |exp| {
                try out.print("  [{d}] ExportDefaultDeclaration (span={d}..{d})\n", .{
                    i,
                    exp.span.start,
                    exp.span.end,
                });
            },
            else => |other| {
                try out.print("  [{d}] {s}\n", .{ i, @tagName(other) });
            },
        }
    }

    try stdout_writer.flush();
}

test "parse valid TypeScript with regex AST and packed bitflags" {
    const source = "const re = /(foo|bar)+/gi; export const n: number = 42;";
    var res = oxc.parse(std.testing.allocator, source, .{
        .source_type = .ts,
        .parse_regular_expression = true,
    });
    defer res.deinit();

    try std.testing.expect(!res.fatal_error);
    try std.testing.expectEqual(@as(usize, 0), res.diagnostics.len);

    const stmts = res.program.body.slice();
    try std.testing.expectEqual(@as(usize, 2), stmts.len);

    const decl = stmts[0].unpack().variable_declaration;
    const init_expr = decl.declarations.slice()[0].init.unpack().?.reg_exp_literal;
    try std.testing.expect(init_expr.regex.pattern.pattern != null);
    try std.testing.expectEqualStrings("(foo|bar)+", init_expr.regex.pattern.text.slice());
    try std.testing.expect(init_expr.regex.flags.g);
    try std.testing.expect(init_expr.regex.flags.i);
    try std.testing.expect(!init_expr.regex.flags.m);
    try std.testing.expect(!init_expr.regex.flags.s);
}

test "niche optionals: None and Some cases" {
    const source =
        \\#!/usr/bin/env node
        \\let uninitialized;
        \\try {} catch {}
        \\export default function() {}
    ;
    var res = oxc.parse(std.testing.allocator, source, .{ .source_type = .mjs });
    defer res.deinit();

    try std.testing.expectEqual(@as(usize, 0), res.diagnostics.len);

    // Hashbang Some (OptPtrNiche)
    const hb = res.program.hashbang.get().?;
    try std.testing.expectEqualStrings("/usr/bin/env node", hb.value.slice());

    const stmts = res.program.body.slice();
    try std.testing.expectEqual(@as(usize, 3), stmts.len);

    // let uninitialized; -> init is None (OptUnion)
    const var_decl = stmts[0].unpack().variable_declaration;
    try std.testing.expect(var_decl.declarations.slice()[0].init.unpack() == null);

    // try {} catch {} -> catch param is None (OptUnionNiche)
    const try_stmt = stmts[1].unpack().try_statement;
    const handler = try_stmt.handler.?;
    try std.testing.expect(handler.param.get() == null);

    // export default function() {} -> function id is None (OptPtrNiche)
    const exp = stmts[2].unpack().export_default_declaration;
    const func = exp.declaration.unpack().function_declaration;
    try std.testing.expect(func.id.get() == null);
}

test "parse syntax error returns diagnostics" {
    const source = "const = ;";
    var res = oxc.parse(std.testing.allocator, source, .{ .source_type = .ts });
    defer res.deinit();

    try std.testing.expect(res.diagnostics.len > 0);
    try std.testing.expect(res.diagnostics[0].message.slice().len > 0);
}

test "parseExpression parses a single expression" {
    var res = oxc.parseExpression(std.testing.allocator, "1 + 2 * 3", .{ .source_type = .ts });
    defer res.deinit();

    try std.testing.expectEqual(@as(usize, 0), res.diagnostics.len);
    const expr = res.expression.?;
    try std.testing.expectEqual(oxc.ast.Expression.Tag.binary_expression, expr.tag);
}

test "module_record exposes imports and exports" {
    const source =
        \\import { foo } from "./foo";
        \\export const bar = foo;
    ;
    var res = oxc.parse(std.testing.allocator, source, .{ .source_type = .ts });
    defer res.deinit();

    try std.testing.expect(res.module_record.has_module_syntax);
    try std.testing.expectEqual(@as(usize, 1), res.module_record.import_entries.slice().len);
    try std.testing.expectEqual(@as(usize, 1), res.module_record.local_export_entries.slice().len);
}

test "oxc_semantic resolves symbols, scopes, references, and early syntax errors" {
    const source =
        \\const x = 1;
        \\function add(y: number) { return x + y; }
        \\add(2);
    ;
    var parsed = oxc.parse(std.testing.allocator, source, .{
        .source_type = .ts,
        .enable_ident_hashes = true,
    });
    defer parsed.deinit();

    const sem = oxc_semantic.analyze(&parsed, .{ .check_syntax_error = true });
    try std.testing.expectEqual(@as(usize, 0), sem.diagnostics.len);
    try std.testing.expect(sem.scopes.len >= 2);
    try std.testing.expectEqual(@as(usize, 3), sem.symbols.len); // x, add, y
    try std.testing.expectEqualStrings("x", sem.symbols[0].name.slice());
    try std.testing.expect(sem.references.len >= 3); // x, y, add
    // Root scope has no parent
    try std.testing.expect(sem.scopes[0].parent_id.get() == null);
    // AST node scope_id was populated in-place
    try std.testing.expect(parsed.program.scope_id.get() != null);
    // AST node_id (NonMaxU32) decodes to match semantic table node_id
    try std.testing.expectEqual(sem.scopes[0].node_id, parsed.program.node_id.get());
    try std.testing.expect(sem.symbols[0].flags.const_variable);
    try std.testing.expect(sem.symbols[0].flags.block_scoped_variable);
    try std.testing.expect(sem.symbols[1].flags.function);

    // Duplicate `let` binding should be caught by semantic early-error check
    var bad = oxc.parse(std.testing.allocator, "let a = 1; let a = 2;", .{
        .source_type = .mjs,
        .enable_ident_hashes = true,
    });
    defer bad.deinit();
    const bad_sem = oxc_semantic.analyze(&bad, .{ .check_syntax_error = true });
    try std.testing.expect(bad_sem.diagnostics.len > 0);
}

test "OptJSStr niche (tagged template cooked None vs Some) and OptU64 quantifier" {
    const source =
        \\tag`\unicode`;
        \\tag`hello`;
        \\const r1 = /a{2,}/;
        \\const r2 = /a{2,5}/;
    ;
    var res = oxc.parse(std.testing.allocator, source, .{
        .source_type = .mjs,
        .parse_regular_expression = true,
    });
    defer res.deinit();

    try std.testing.expectEqual(@as(usize, 0), res.diagnostics.len);
    const stmts = res.program.body.slice();
    try std.testing.expectEqual(@as(usize, 4), stmts.len);

    // tag`\unicode` -> cooked is None (has_lone_surrogate == 2 niche)
    const t1 = stmts[0].unpack().expression_statement.expression.unpack().tagged_template_expression;
    const q1 = &t1.quasi.quasis.slice()[0];
    try std.testing.expectEqualStrings("\\unicode", q1.value.raw.slice());
    try std.testing.expect(q1.value.cooked.get() == null);
    try std.testing.expect(q1.value.cooked.slice() == null);

    // tag`hello` -> cooked is Some("hello")
    const t2 = stmts[1].unpack().expression_statement.expression.unpack().tagged_template_expression;
    const q2 = &t2.quasi.quasis.slice()[0];
    try std.testing.expectEqualStrings("hello", q2.value.cooked.slice().?);

    // /a{2,}/ -> Quantifier.max is None
    const r1 = stmts[2].unpack().variable_declaration.declarations.slice()[0].init.unpack().?.reg_exp_literal;
    const term1 = r1.regex.pattern.pattern.?.body.body.slice()[0].body.slice()[0].unpack().quantifier;
    try std.testing.expectEqual(@as(u64, 2), term1.min);
    try std.testing.expect(term1.max.get() == null);

    // /a{2,5}/ -> Quantifier.max is Some(5)
    const r2 = stmts[3].unpack().variable_declaration.declarations.slice()[0].init.unpack().?.reg_exp_literal;
    const term2 = r2.regex.pattern.pattern.?.body.body.slice()[0].body.slice()[0].unpack().quantifier;
    try std.testing.expectEqual(@as(u64, 2), term2.min);
    try std.testing.expectEqual(@as(?u64, 5), term2.max.get());
}
