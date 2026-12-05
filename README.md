# oxc-parser-zig

Zero-dependency (no libc, no `libm`, no I/O, no `malloc`), zero-copy [`oxc_parser`](https://github.com/oxc-project/oxc) static library and bindings for **Zig** (0.17+) and **C / C++** (C11+).

- All allocations are routed through your allocator (`std.mem.Allocator` in Zig, or 3 allocator hooks in C).
- AST nodes are read directly out of Oxc's arena via `#[repr(C)]` structs (comptime/`_Static_assert` layout-checked against `oxc_ast`).
- Prebuilt bare static archives are shipped per target (`x86_64`/`aarch64` × `linux`/`macos`/`windows`, ~530 KB compressed) and lazily fetched by Zig.

## Zig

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

## C / C++

Download `oxc_parser-<target>.tar.gz` from [Releases](https://github.com/shreyassanthu77/oxc-parser-zig/releases) — it contains `liboxc_parser.a` and `oxc_parser.h` (no `-lm` or external libs required).

Either implement the 3 allocator hooks yourself (`oxc_zig_alloc`, `oxc_zig_dealloc`, `oxc_zig_realloc`), or define `OXC_PARSER_DEFAULT_ALLOCATOR` in **one** `.c` file to use `posix_memalign`/`_aligned_malloc`:

```c
#define _POSIX_C_SOURCE 200112L
#include <stdio.h>
#include <string.h>

#define OXC_PARSER_DEFAULT_ALLOCATOR
#include "oxc_parser.h"

int main(void) {
    const char *src = "const x: number = 1 + 2;";
    OxcParseOptions opts = {
        .language = OXC_LANGUAGE_TYPE_SCRIPT,
        .module_kind = OXC_MODULE_KIND_MODULE,
        .variant = OXC_LANGUAGE_VARIANT_STANDARD,
        .parse_regular_expression = true,
        .preserve_parens = true,
    };

    OxcParseResult res = oxc_parse((const uint8_t *)src, strlen(src), &opts);

    for (size_t i = 0; i < res.diagnostics_len; i++) {
        OxcStr msg = res.diagnostics_ptr[i].message;
        fprintf(stderr, "error: %.*s\n", (int)msg.len, (const char *)msg.ptr);
    }

    for (uint32_t i = 0; i < res.program->body.len; i++) {
        OxcStatement stmt = res.program->body.ptr[i];
        if (stmt.tag == OXC_STATEMENT_VARIABLE_DECLARATION) {
            const OxcVariableDeclaration *vd = stmt.payload.variable_declaration;
            const OxcVariableDeclarator *d = &vd->declarations.ptr[0];
            if (d->id.tag == OXC_BINDING_PATTERN_BINDING_IDENTIFIER) {
                OxcIdent id = d->id.payload.binding_identifier->name;
                printf("var %.*s\n", (int)oxc_ident_len(id), (const char *)id.ptr);
            }
        }
    }

    oxc_free(res.allocator);
    return 0;
}
```

Compile:

```sh
cc -std=c11 -O3 main.c liboxc_parser.a -o main
```

For custom / `nostd` allocators, omit `#define OXC_PARSER_DEFAULT_ALLOCATOR` and define:

```c
void *oxc_zig_alloc(size_t size, size_t align);
void  oxc_zig_dealloc(void *ptr, size_t size, size_t align);
void *oxc_zig_realloc(void *ptr, size_t old_size, size_t align, size_t new_size);
```

## Development

```sh
# Build local bare static lib (requires Rust nightly + rust-src + llvm/lld)
./rslib/build.sh

# Regenerate src/ast.zig, src/ast_layout_test.zig, and include/oxc_parser.h
cargo run --release --manifest-path rslib/gen_zig_ast/Cargo.toml

# Run Zig tests & C11 header layout checks
zig build test
cc -std=c11 -Wall -Wextra -Werror -x c -fsyntax-only include/oxc_parser.h
```

## License

MIT. Wraps [Oxc](https://github.com/oxc-project/oxc) (MIT) — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
