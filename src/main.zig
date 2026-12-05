const std = @import("std");
const oxc = @import("oxc");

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
