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
