# oxc-static

Zero-dependency (no libc, no `libm`, no I/O, no `malloc`), zero-copy [`oxc_parser`](https://github.com/oxc-project/oxc), optional `oxc_semantic`, and optional standalone `oxc_flat` (flat postorder syntax tree, zero dependency on `oxc_parser`) static libraries and bindings for **Zig** (0.17+) and **C / C++** (C11+; C23 / C++17 for `oxc_flat.h`).

- All allocations are routed through your allocator (`std.mem.Allocator` in Zig, or 3 allocator hooks in C).
- `oxc_parser` AST nodes are read directly out of Oxc's arena via `#[repr(C)]` structs (comptime/`_Static_assert` layout-checked against `oxc_ast`); `oxc_flat` emits compact owned postorder columns directly without `oxc_parser`.
- Prebuilt bare static archives are shipped for **11 targets** (`x86_64`/`aarch64`/`riscv64`/`arm`/`x86` Linux/ELF/BSD/freestanding, `x86_64`/`aarch64` macOS, `x86_64`/`aarch64`/`x86` Windows, and `wasm32` for `wasm32-freestanding`/`wasi`): `oxc_parser` (~430–620 KB), optional `oxc_semantic` (~110–180 KB), and optional standalone `oxc_flat`, each lazily fetched by Zig only when imported.

## Zig

```sh
zig fetch --save git+https://github.com/shreyassanthu77/oxc-static
```

In `build.zig`:

```zig
const oxc_dep = b.dependency("oxc_static", .{
    .target = target,
    .optimize = optimize,
});
exe.root_module.addImport("oxc", oxc_dep.module("oxc"));
// Optional: only fetches liboxc_semantic.a if imported
exe.root_module.addImport("oxc_semantic", oxc_dep.module("oxc_semantic"));
// Optional standalone flat postorder AST (zero dependency on `oxc`)
exe.root_module.addImport("oxc_flat", oxc_dep.module("oxc_flat"));
```

```zig
const std = @import("std");
const oxc = @import("oxc");
const oxc_semantic = @import("oxc_semantic");

pub fn main(init: std.process.Init) !void {
    const source =
        \\import { foo } from "./foo";
        \\const x: number = 1 + 2;
        \\export const bar = foo(x);
    ;

    var result = oxc.parse(init.gpa, source, .{
        .source_type = .ts, // .mjs, .cjs, .js, .jsx, .ts, .tsx, .d_ts, or .fromPath("app.tsx")
        .parse_regular_expression = true,
        .enable_ident_hashes = true, // required if calling oxc_semantic.analyze
    });
    defer result.deinit();

    // Parse a single expression:
    // var expr_res = oxc.parseExpression(init.gpa, "1 + 2 * 3", .{ .source_type = .ts });
    // defer expr_res.deinit();

    // Static ESM imports/exports:
    _ = result.module_record.import_entries.slice();

    // Optional semantic analysis (in-place AST IDs + flat scope/symbol/reference tables,
    // allocated in `result`'s arena and freed by `result.deinit()`):
    const sem = oxc_semantic.analyze(&result, .{ .check_syntax_error = true });
    for (sem.symbols) |sym| {
        std.debug.print("symbol {s} (scope={d})\n", .{ sym.name.slice(), sym.scope_id });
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

Or use standalone `oxc_flat` (no dependency on `oxc`):

```zig
const std = @import("std");
const Ast = @import("oxc_flat");

pub fn main(init: std.process.Init) !void {
    const source = "const x: number = 1 + 2;";
    var ast = Ast.parse(init.gpa, source, .ts);
    defer ast.deinit();

    var walk: Ast.Walk = .empty;
    defer walk.deinit(init.gpa);
    try walk.start(init.gpa, &ast, ast.root());
    while (try walk.next(init.gpa)) |ev| switch (ev) {
        .enter => |n| switch (ast.tags[n.index()]) {
            .binding_identifier => std.debug.print("var {s} ({s})\n", .{
                ast.decoded(n, source).?,
                ast.span(n).text(source),
            }),
            else => {},
        },
        .leave => {},
    };
}
```

## C / C++

Download `oxc_parser-<target>.tar.gz` (and optionally `oxc_semantic-<target>.tar.gz` or standalone `oxc_flat-<target>.tar.gz`) from [Releases](https://github.com/shreyassanthu77/oxc-static/releases) — they contain `liboxc_parser.a` + `oxc_parser.h`, `liboxc_semantic.a` + `oxc_semantic.h`, and `liboxc_flat.a` + `oxc_flat.h`.

Either implement the 3 allocator hooks yourself (`oxc_alloc`, `oxc_dealloc`, `oxc_realloc`), or define `OXC_PARSER_DEFAULT_ALLOCATOR` (or `OXC_FLAT_DEFAULT_ALLOCATOR` for standalone `oxc_flat`) in **one** `.c`/`.cpp` file:

```c
#define _POSIX_C_SOURCE 200112L
#include <stdio.h>
#include <string.h>

#define OXC_PARSER_DEFAULT_ALLOCATOR
#include "oxc_parser.h"
#include "oxc_semantic.h" /* optional */

int main(void) {
    const char *src = "const x: number = 1 + 2; export const y = x;";
    OxcParseOptions opts = {
        .language = OXC_LANGUAGE_TYPE_SCRIPT,
        .module_kind = OXC_MODULE_KIND_MODULE,
        .variant = OXC_LANGUAGE_VARIANT_STANDARD,
        .parse_regular_expression = true,
        .preserve_parens = true,
        .enable_ident_hashes = true, /* required for oxc_semantic_analyze */
    };

    OxcParseResult res = oxc_parse((const uint8_t *)src, strlen(src), &opts);

    /* Optional semantic analysis (lives in res.allocator, freed by oxc_free) */
    OxcSemanticOptions sem_opts = { .check_syntax_error = true };
    OxcSemanticResult sem = oxc_semantic_analyze(&res, &sem_opts);
    for (size_t i = 0; i < sem.symbols_len; i++) {
        OxcStr name = sem.symbols_ptr[i].name;
        printf("symbol %.*s\n", (int)name.len, (const char *)name.ptr);
    }

    oxc_free(res.allocator);
    return 0;
}
```

Compile:

```sh
# Parser only:
cc -std=c11 -O3 main.c liboxc_parser.a -o main

# Parser + semantic:
cc -std=c11 -O3 main.c liboxc_parser.a liboxc_semantic.a -o main
```

Standalone `oxc_flat` (C23 / C++17):

```c
#define _POSIX_C_SOURCE 200112L
#include <stdio.h>
#include <string.h>

#define OXC_FLAT_DEFAULT_ALLOCATOR
#include "oxc_flat.h"

int main(void) {
    const char *src = "const x: number = 1 + 2;";
    OxcFlatSourceType st = {
        .language = OXC_FLAT_LANGUAGE_TYPE_SCRIPT,
        .module_kind = OXC_FLAT_MODULE_KIND_MODULE,
        .variant = OXC_FLAT_LANGUAGE_VARIANT_STANDARD,
        .extension = 255,
    };

    OxcFlatParseResult res = oxc_flat_parse((const uint8_t *)src, strlen(src), st);
    printf("nodes=%zu errors=%zu\n", res.buffer.len, res.error_count);
    oxc_flat_free(res.buffer);
    return 0;
}
```

```sh
cc -std=c23 -O3 main.c liboxc_flat.a -o main
```

For custom / `nostd` allocators, omit `#define OXC_PARSER_DEFAULT_ALLOCATOR` / `#define OXC_FLAT_DEFAULT_ALLOCATOR` and define:

```c
void *oxc_alloc(size_t size, size_t align);
void  oxc_dealloc(void *ptr, size_t size, size_t align);
void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size);
```

## Development

```sh
# Build & package bare static libs into dist/ (requires Rust nightly + rust-src + Zig 0.17+)
zig build rslib            # current target (or pass -Dtarget=...)
zig build rslib -- --all   # all 11 release targets

# Regenerate src/lib/oxc/{ast,ast_layout_test}.zig and include/oxc_parser.h
cargo run --release --manifest-path rslib/Cargo.toml -p gen_zig_ast

# Regenerate the Rust and C bindings from src/lib/flat/types.zig
zig build flat-types

# Build local rslib automatically and run Zig tests & C header layout checks
zig build test -Dlocal=true
cc -std=c11 -Wall -Wextra -Werror -x c -fsyntax-only include/oxc_parser.h
cc -std=c11 -Wall -Wextra -Werror -x c -fsyntax-only include/oxc_semantic.h
zig cc -std=c23 -Wall -Wextra -Werror -x c -fsyntax-only include/oxc_flat.h
```

## License

MIT. Wraps [Oxc](https://github.com/oxc-project/oxc) (MIT) — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
