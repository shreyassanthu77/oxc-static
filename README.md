# oxc-parser-zig

Zero-dependency (no libc, no I/O, no `malloc`), zero-copy [`oxc_parser`](https://github.com/oxc-project/oxc) bindings for Zig 0.17+.

- All allocations are routed through your `std.mem.Allocator`.
- AST nodes are read directly out of Oxc's arena via `extern struct`s (comptime layout-checked against `oxc_ast`).
- Prebuilt bare static archives are lazily fetched per target (`x86_64`/`aarch64` × `linux`/`macos`/`windows`).

## Install

```sh
zig fetch --save git+https://github.com/shreyassanthu77/oxc-parser-zig
```

In `build.zig`:

```zig
const oxc_dep = b.dependency("oxc_parser_zig", .{
    .target = target,
    .optimize = optimize,
});
exe.root_module.addImport("oxc", oxc_dep.module("oxc"));
```

## Usage

```zig
const std = @import("std");
const oxc = @import("oxc");

pub fn main(init: std.process.Init) !void {
    const source = "const x: number = 1 + 2;";

    var result = oxc.parse(init.gpa, source, .{
        .source_type = .ts, // .mjs, .cjs, .js, .jsx, .ts, .tsx, .d_ts, or .fromPath("app.tsx")
        .parse_regular_expression = true,
    });
    defer result.deinit();

    for (result.diagnostics) |diag| {
        std.log.err("{s}", .{diag.message.slice()});
    }

    for (result.program.body.slice()) |*stmt| {
        switch (stmt.unpack()) {
            .variable_declaration => |decl| {
                for (decl.declarations.slice()) |*d| {
                    if (d.id.unpack() == .binding_identifier) {
                        std.debug.print("var {s}\n", .{d.id.unpack().binding_identifier.name.slice()});
                    }
                }
            },
            else => {},
        }
    }
}
```

## Development

```sh
# Build local bare static lib (requires Rust nightly + rust-src + llvm/lld)
./rslib/build.sh

# Regenerate src/ast.zig & src/ast_layout_test.zig from oxc_ast
cargo run --release --manifest-path rslib/gen_zig_ast/Cargo.toml

# Run tests (add -Dlocal_lib=true to test against locally built .a)
zig build test
```

## License

MIT. Wraps [Oxc](https://github.com/oxc-project/oxc) (MIT) — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
