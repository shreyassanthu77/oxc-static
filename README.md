# oxc-static

Parse **JavaScript, TypeScript, JSX, and TSX** from **Zig, C, or C++** with [Oxc](https://github.com/oxc-project/oxc).

Prebuilt static libraries for [11 targets](#supported-targets), including WebAssembly and freestanding environments. No Rust toolchain, libc, `libm`, or I/O required. You supply the source and allocator.

[Zig](#zig) · [C / C++](#c-and-c) · [Flat AST](#bottom-up-analysis-with-oxc_flat) · [Semantic analysis](#semantic-analysis) · [Memory benchmarks](#memory-benchmarks) · [Releases](https://github.com/shreyassanthu77/oxc-static/releases)

## Regular or flat?

Both parsers give you a full syntax tree. You can build a linter, formatter, or compiler on either one.

**`oxc`** wraps the official upstream parser. Read typed nodes directly from Oxc's arena without copying them. You get named fields like `expr.left`, detailed diagnostics, import/export records, an optional regex AST, and access to [`oxc_semantic`](#semantic-analysis).

**`oxc_flat`** stores the tree in compact parallel arrays. It [uses less memory](#memory-benchmarks), and you can scan contiguous node tags without chasing pointers. Every subtree occupies a consecutive range. Every node has a dense `u32` index, so you can store scope IDs, inferred types, or other analysis results in arrays alongside the tree.

Our [parser fork](rslib/flat_parser) emits the flat tree directly, without building a pointer tree or linking `oxc_parser`. We [test it against upstream](rslib/flat/src/oracle_tests.rs). Both parsers provide diagnostics and module records. Only `oxc` exposes `oxc_semantic` and the nested regex AST.

### One expression, two layouts

Parse `a + b * c` with `parseExpression`. The regular tree has named children. The flat tree stores children before their parent (postorder):

```text
Regular AST                        Flat AST
                                   Index   Node                   Subtree size
BinaryExpression (+)                 0     IdentifierReference a       1
├─ left:  a                          1     IdentifierReference b       1
└─ right: BinaryExpression (*)       2     IdentifierReference c       1
   ├─ left:  b                       3     BinaryExpression    *       3
   └─ right: c                       4     BinaryExpression    +       5
```

In the regular tree, `add.right` gives you `b * c`. In the flat tree, that subtree ends at index `3` and has size `3`, so its tags are `ast.tags[1..4]`. A forward pass reaches `b` and `c` before `*`, then `*` before `+`. You can [compute a result for every subtree](#bottom-up-analysis-with-oxc_flat) without recursion.

## Zig

With **Zig 0.17.1** or later, add the package from your project directory:

```sh
zig fetch --save git+https://github.com/shreyassanthu77/oxc-static
```

In `build.zig`, add the imports you need before `b.installArtifact(exe)`:

```zig
const dep = b.dependency("oxc_static", .{ .target = target, .optimize = optimize });
exe.root_module.addImport("oxc", dep.module("oxc"));
// exe.root_module.addImport("oxc_semantic", dep.module("oxc_semantic")); // add to oxc
// exe.root_module.addImport("oxc_flat", dep.module("oxc_flat"));         // works on its own
```

For a local build, pass `.local = true` to `b.dependency`.

Set `.source_type` to `.mjs`, `.cjs`, `.js`, `.jsx`, `.ts`, `.tsx`, `.d_ts`, or `.fromPath("app.tsx")`. For `.js` files, `.fromPath` lets the parser infer script vs module. The explicit `.js` preset forces script mode.

### Imports and diagnostics with `oxc`

This program prints `./math` and the local name `double`:

```zig
const std = @import("std");
const oxc = @import("oxc");

pub fn main(init: std.process.Init) !void {
    const source =
        \\import { double } from "./math";
        \\export const answer: number = double(21);
    ;
    var result = oxc.parse(init.gpa, source, .{ .source_type = .ts });
    defer result.deinit();

    for (result.diagnostics) |d| {
        std.debug.print("{s}\n", .{d.message.slice()});
        for (d.labels.slice()) |label| {
            std.debug.print("  bytes {d}..{d}\n", .{ label.span.start, label.span.end });
        }
    }
    if (result.fatal_error) return error.ParseFailed;

    for (result.module_record.import_entries.slice()) |entry| {
        std.debug.print("{s}: {s}\n", .{ entry.module_request.name.slice(), entry.local_name.name.slice() });
    }
}
```

The parser can recover and return a tree with diagnostics. Check `fatal_error` before using it. For a single expression, use `oxc.parseExpression(init.gpa, source, .{})` and check `result.expression` for `null`.

`import_entries` lists bindings. A side-effect import like `import "./setup"` has none. To find every static import, inspect the statements directly:

```zig
for (result.program.body.slice()) |*stmt| {
    switch (stmt.unpack()) {
        .import_declaration => |decl| std.debug.print("{s}\n", .{decl.source.value.slice()}),
        else => {},
    }
}
```

The [generated types](src/lib/oxc/ast.zig) use `.slice()` for strings and vectors, `.unpack()` for tagged unions, and `.get()` for encoded IDs and optional values. See [parser options](src/lib/oxc/root.zig) for settings such as `parse_regular_expression` and `preserve_parens`.

### Bottom-up analysis with `oxc_flat`

Compute the maximum nesting depth of calls in one pass. Store the depth of each subtree at its node index. When you reach a parent, you already know the depth of each child:

```zig
const std = @import("std");
const Ast = @import("oxc_flat");

pub fn main(init: std.process.Init) !void {
    const source = "max(read(a), abs(parse(b)))";
    var ast = Ast.parseExpression(init.gpa, source, .{});
    defer ast.deinit();
    if (ast.tags.len == 0) return error.InvalidExpression;

    const depth = try init.gpa.alloc(u32, ast.tags.len);
    defer init.gpa.free(depth);
    for (ast.tags, 0..) |tag, i| {
        var children = ast.childrenReverse(Ast.types.Node.from(i));
        var deepest: u32 = 0;
        while (children.next()) |child| {
            deepest = @max(deepest, depth[child.index()]);
        }
        depth[i] = deepest + @as(u32, @intFromBool(tag == .call_expression));
    }
    std.debug.print("{d}\n", .{depth[ast.root().index()]}); // 3: max → abs → parse
}
```

`childrenReverse` visits direct children from right to left, skipping their descendants. For a node at `i`, the full subtree occupies `i + 1 - ast.subtreeSize(node)..i + 1`. Check `ast.tags[i]` before reading the matching [payload](src/lib/flat/types.zig) from `ast.data[i]`.

Use `ast.span(node).text(source)` for the original spelling and `ast.decoded(node, source)` for decoded names and strings. For example, `\u0061` decodes to `a`. Comments are in `ast.comments` in source order. Use `ast.end(node)` for end offsets because `ast.ends` is compressed.

Read errors from `ast.diagnostics`. To get `ast.module_record`, pass `.module_record = true` in the [parse options](src/lib/flat/types.zig) and keep the source alive until `ast.deinit()`.

### Top-down traversal

Use `Ast.parse` for a whole file and [`Ast.Walk`](src/lib/flat/walk.zig) when you need context from enclosing nodes. This prints `outside()` and skips `inside()`:

```zig
const source = "outside(); function f() { inside(); }";
var ast = Ast.parse(init.gpa, source, .{});
defer ast.deinit();
if (ast.panicked or ast.diagnostics.len != 0) return error.ParseFailed;

var walk: Ast.Walk = .empty;
defer walk.deinit(init.gpa);
try walk.start(init.gpa, &ast, ast.root());
while (try walk.next(init.gpa)) |event| switch (event) {
    .enter => |n| switch (ast.tags[n.index()]) {
        .function_body => walk.skip(),
        .call_expression => std.debug.print("{s}\n", .{ast.span(n).text(source)}),
        else => {},
    },
    .leave => {},
};
```

`skip()` after `.enter` skips the subtree and matching `.leave` in O(1). Call `start` again to reuse the walker's stack. A failed `parseExpression` returns an empty tree, so check `ast.tags.len` before calling `root()`.

### Semantic analysis

Import `oxc_semantic` alongside `oxc` and enable identifier hashes **before parsing**. To find which declaration a use of `x` refers to, follow its reference ID to a symbol:

```zig
const semantic = @import("oxc_semantic");
var parsed = oxc.parse(init.gpa, "const x = 42; x + 1;", .{ .enable_ident_hashes = true });
defer parsed.deinit();
if (parsed.fatal_error or parsed.diagnostics.len != 0) return error.ParseFailed;

const sem = semantic.analyze(&parsed, .{ .check_syntax_error = true });
if (sem.diagnostics.len != 0) return error.SemanticError;

// The second statement is x + 1. For arbitrary input, switch on the tags first.
const stmt = parsed.program.body.slice()[1].unpack().expression_statement;
const use = stmt.expression.unpack().binary_expression.left.unpack().identifier;
const ref = sem.references[use.reference_id.get().?];
const id = ref.symbol_id.get() orelse return error.UnresolvedName;
const symbol = sem.symbols[id];
std.debug.print("{s} declared at byte {d}\n", .{ symbol.name.slice(), symbol.span.start });
```

[`analyze`](src/lib/oxc/semantic.zig) populates IDs on the AST and returns scopes, symbols, references, and diagnostics. An unresolved reference may be a global. `check_syntax_error` enables additional checks such as duplicate declarations. This pass doesn't type-check TypeScript.

## C and C++

Download and extract the archive for your [target](#supported-targets) from [Releases](https://github.com/shreyassanthu77/oxc-static/releases). Each archive contains a header and a static library. Use matching releases for all headers and libraries.

Define one default allocator macro in exactly one translation unit, or [provide your own hooks](#memory-and-ownership). Both libraries use the same allocation symbols.

### Regular parser (C11 or C++17)

Extract `oxc_parser-<target>.tar.gz` and save this as `main.c`:

```c
#define _POSIX_C_SOURCE 200112L
#define OXC_PARSER_DEFAULT_ALLOCATOR
#include "oxc_parser.h"
#include <stdio.h>

int main(void) {
    const char src[] = "const answer: number = 42;";
    OxcParseOptions opts = {0};
    opts.language = OXC_LANGUAGE_TYPE_SCRIPT;
    opts.module_kind = OXC_MODULE_KIND_MODULE;
    opts.preserve_parens = true;

    OxcParseResult result = oxc_parse((const uint8_t *)src, sizeof(src) - 1, &opts);
    int failed = result.fatal_error || result.diagnostics_len != 0;
    if (!failed) printf("%u statement(s)\n", (unsigned)result.program->body.len);
    oxc_free(result.allocator);
    return failed;
}
```

```sh
cc -std=c11 main.c liboxc_parser.a -o main
./main
```

For C++17, use `OxcParseOptions opts{};` and compile with `c++ -std=c++17 main.cpp liboxc_parser.a -o main`.

For semantic analysis, also extract `oxc_semantic-<target>.tar.gz`, include `oxc_semantic.h`, and link `liboxc_semantic.a`. Set `opts.enable_ident_hashes = true` before parsing. On success, run this before `oxc_free`:

```c
OxcSemanticOptions checks = { true };
OxcSemanticResult sem = oxc_semantic_analyze(&result, &checks);
for (size_t i = 0; i < sem.symbols_len; ++i) {
    OxcStr name = sem.symbols_ptr[i].name;
    printf("%.*s\n", (int)name.len, (const char *)name.ptr);
}
```

### Flat parser (C23 or C++17)

Extract `oxc_flat-<target>.tar.gz`. This standalone example prints the source of each call, innermost first:

```c
#define OXC_FLAT_DEFAULT_ALLOCATOR
#include "oxc_flat.h"
#include <stdio.h>

int main(void) {
    const char src[] = "const answer: number = double(parse(input));";
    OxcFlatSourceType type = {
        OXC_FLAT_LANGUAGE_TYPE_SCRIPT,
        OXC_FLAT_MODULE_KIND_MODULE,
        OXC_FLAT_LANGUAGE_VARIANT_STANDARD,
        255 /* no file extension supplied */
    };
    OxcFlatOptions options = {};
    options.source_type = type;
    OxcFlatParseResult result = oxc_flat_parse((const uint8_t *)src, sizeof(src) - 1, &options);
    const OxcFlatBuffer *buf = &result.buffer;
    int failed = result.panicked || result.diagnostics_len != 0;
    if (!failed) {
        for (size_t i = 0; i < buf->len; ++i) {
            if (buf->tags[i] != OXC_FLAT_CALL_EXPRESSION) continue;
            uint32_t start = buf->starts[i];
            uint32_t end = oxc_flat_end(buf, (OxcFlatNode)i);
            printf("%.*s\n", (int)(end - start), src + start);
        }
    }
    oxc_flat_free(result);
    return failed;
}
```

```sh
cc -std=c23 flat.c liboxc_flat.a -o flat
# C++17 with Zig or Clang:
zig c++ -std=c++17 flat.cpp liboxc_flat.a -o flat
# GCC needs the C++ spellings for the header's layout checks:
g++ -std=c++17 -D_Static_assert=static_assert -D_Alignof=alignof flat.cpp liboxc_flat.a -o flat
```

To parse a single expression, call `oxc_parse_expression` and check `result.ok`, or call `oxc_flat_parse_expression` and check `result.buffer.len != 0` before reading the root.

## Memory and ownership

Pass valid UTF-8. Spans are half-open byte ranges `[start, end)`. Keep the source unchanged while using regular results. Flat trees own their arrays, but reading spans and decoded text can still require the original source.

Release each result once, even on a parse error. In Zig, use `defer result.deinit()` and keep the allocator alive until then. In C, call `oxc_free(result.allocator)` for regular trees or `oxc_flat_free(result)` for flat trees. The regular result owns its semantic tables and diagnostics.

The default C allocator macros use the platform C runtime. For freestanding builds or custom allocation, omit both macros and implement these functions with C linkage:

```c
void *oxc_alloc(size_t size, size_t align);
void  oxc_dealloc(void *ptr, size_t size, size_t align);
void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size);
```

## Memory benchmarks

> [!WARNING]
> Benchmarks don't mean shit, the're just a fun comparison that i (well my agent but same thing) put in to make us look better.
> Take the following numbers with a grain of salt and do your own testing. kthxbye.

**Peak** is the maximum memory allocated at any one time during parsing. **Retained** is what remains allocated when parsing finishes, including the regular parser's arena and module record. Both savings columns show the percentage reduction from regular to flat.

<!-- BEGIN memory benchmark -->
`v0.163.0` · `x86_64-linux` · All sizes in KiB

| Input | Source | Regular peak | Flat peak | Peak savings | Regular retained | Flat retained | Retained savings |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Lodash](https://cdn.jsdelivr.net/npm/lodash@4.17.21/lodash.js) | 531.3 | 2050.7 | 570.0 | 72.2% | 2031.9 | 482.8 | 76.2% |
| [Lodash (minified)](https://cdn.jsdelivr.net/npm/lodash@4.17.21/lodash.min.js) | 71.3 | 2050.7 | 548.5 | 73.3% | 2031.9 | 435.0 | 78.6% |
| [TypeScript parser.ts](https://raw.githubusercontent.com/microsoft/TypeScript/v5.9.3/src/compiler/parser.ts) | 526.9 | 4080.1 | 1124.0 | 72.5% | 4079.9 | 777.7 | 80.9% |
| [React index.d.ts](https://cdn.jsdelivr.net/npm/@types/react@19.1.9/index.d.ts) | 168.9 | 1007.9 | 486.2 | 51.8% | 1007.9 | 248.6 | 75.3% |
| [TanStack Router link.tsx](https://raw.githubusercontent.com/TanStack/router/v1.120.5/packages/react-router/src/link.tsx) | 14.8 | 112.1 | 86.9 | 22.5% | 112.0 | 32.2 | 71.3% |
<!-- END memory benchmark -->

Run `zig build bench-memory` with the prebuilt libraries, or add `-Dlocal=true` to benchmark the checkout. CI refreshes the table on each release.

The [benchmark](build/bench-memory.zig) downloads checksum-pinned files with `curl` and measures live bytes requested through Zig's allocator hooks. It excludes the source buffer, allocator overhead, and semantic analysis. Each parse must succeed and return to zero live bytes after cleanup.

## Supported targets

Zig selects the archive from your build target. For C and C++, substitute the suffix below for `<target>`, for example `oxc_flat-aarch64-macos.tar.gz`.

| Platform | Archive suffixes |
| --- | --- |
| Linux, FreeBSD, NetBSD, OpenBSD, freestanding ELF | `x86_64-linux`, `aarch64-linux`, `riscv64-linux`, `arm-linux`, `x86-linux` |
| macOS | `x86_64-macos`, `aarch64-macos` |
| Windows | `x86_64-windows`, `aarch64-windows`, `x86-windows` |
| WebAssembly (freestanding or WASI) | `wasm32` |

The `-linux` archives contain bare ELF objects. Check CPU and ABI compatibility when embedding them: x86 and x86-64 builds enable SSE4.1, and `arm-linux` targets ARMv7 hard-float. See [target definitions](build/releases.zig) for exact triples and flags.

## Development

```sh
zig build run                # Inspect a TypeScript program and a regex AST
zig build test               # Test the prebuilt libraries
zig build test -Dlocal=true  # Build from source and test (Rust nightly + rust-src)
zig build rslib              # Package archives for the current target in dist/
zig build rslib -- --all     # Package all release targets

# Regenerate the regular Zig bindings and C header
cargo +nightly run --release --manifest-path rslib/Cargo.toml -p gen_zig_ast

# Regenerate Rust and C from src/lib/flat/types.zig and check parity with upstream
zig build flat-types
cargo +nightly test --manifest-path rslib/Cargo.toml -p oxc_flat_zig --features oracle
```

See [upgrading Oxc](docs/upgrade-oxc.md) for the fork sync and release process.

## License

[MIT](LICENSE). Wraps [Oxc](https://github.com/oxc-project/oxc) (MIT). See [third-party licenses](THIRD_PARTY_LICENSES).
