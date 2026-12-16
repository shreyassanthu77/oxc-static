# oxc-static

Prebuilt static libraries of [Oxc](https://github.com/oxc-project/oxc) for parsing JavaScript, TypeScript, JSX, and TSX from Zig, C, and C++.

No Rust toolchain, libc, `libm`, or I/O required. Ships for [11 targets](#supported-targets) including WebAssembly and freestanding environments—you supply the source buffer and allocator.

## Libraries

| Zig module | C archive | What it is |
| --- | --- | --- |
| `oxc` | `liboxc_parser.a` | Upstream Oxc parser. Arena-allocated pointer AST, diagnostics, module records, optional regex AST. |
| `oxc_semantic` | `liboxc_semantic.a` | Upstream Oxc semantic analysis (scopes, symbols, references). Layers on `oxc`. |
| `oxc_flat` | `liboxc_flat.a` | Forked parser emitting a flat postorder SoA AST directly. Lower memory usage, dense `u32` node indices, diagnostics, module records, flat regex AST. |
| `oxc_flat_editor` | Zig only | Replace subtrees in an `oxc_flat` AST, including during traversal. |

Both parsers produce a full syntax tree with diagnostics and module records. Pick `oxc` if you want named struct fields (`expr.left`) or `oxc_semantic`; pick `oxc_flat` if you want [lower memory usage](#memory-benchmarks) and flat arrays you can index directly.

## Setup

### Zig

Requires **Zig 0.17.1+**:

```sh
zig fetch --save git+https://github.com/shreyassanthu77/oxc-static
```

Add the modules you need in `build.zig` before `b.installArtifact(exe)`:

```zig
const dep = b.dependency("oxc_static", .{ .target = target, .optimize = optimize });
exe.root_module.addImport("oxc", dep.module("oxc"));
// exe.root_module.addImport("oxc_semantic", dep.module("oxc_semantic")); // add to oxc
// exe.root_module.addImport("oxc_flat", dep.module("oxc_flat"));         // standalone
// exe.root_module.addImport("oxc_flat_editor", dep.module("oxc_flat_editor"));
```

Pass `.local = true` to `b.dependency` to build from a local checkout instead of prebuilt archives.

Both Zig parsers accept `.source_type` as `.mjs`, `.cjs`, `.js`, `.jsx`, `.ts`, `.tsx`, `.d_ts`, or `.fromPath("app.tsx")`. For `.js`, `.fromPath` infers script vs module; `.js` forces script mode.

### C and C++

Download and extract the archive for your [target](#supported-targets) from [Releases](https://github.com/shreyassanthu77/oxc-static/releases) (matching versions across headers and libraries). Each archive contains a header and a `.a` static library.

Define one default allocator macro (`OXC_PARSER_DEFAULT_ALLOCATOR` or `OXC_FLAT_DEFAULT_ALLOCATOR`) in **one** translation unit, or omit them and [provide your own hooks](#memory-and-ownership). Both libraries share the same allocation symbols.

## Regular parser (`oxc`)

Reads typed nodes directly from Oxc's arena without copying.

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

- The parser recovers from errors and may still return a tree with diagnostics; check `fatal_error` before traversing.
- For a single expression, call `oxc.parseExpression(init.gpa, source, .{})` and check `result.expression` for `null`.
- `module_record.import_entries` only includes bound imports (not side-effect imports like `import "./setup"`). To see every static import, walk `result.program.body`:
  ```zig
  for (result.program.body.slice()) |*stmt| {
      switch (stmt.unpack()) {
          .import_declaration => |decl| std.debug.print("{s}\n", .{decl.source.value.slice()}),
          else => {},
      }
  }
  ```
- Generated types in [`src/lib/oxc/ast.zig`](src/lib/oxc/ast.zig) use `.slice()` for strings/vectors, `.unpack()` for tagged unions, and `.get()` for encoded IDs/optionals. See [`src/lib/oxc/root.zig`](src/lib/oxc/root.zig) for options like `parse_regular_expression` and `preserve_parens`.

### Semantic analysis (`oxc_semantic`)

Import `oxc_semantic` alongside `oxc` and set `.enable_ident_hashes = true` **before parsing**:

```zig
const semantic = @import("oxc_semantic");

var parsed = oxc.parse(init.gpa, "const x = 42; x + 1;", .{ .enable_ident_hashes = true });
defer parsed.deinit();
if (parsed.fatal_error or parsed.diagnostics.len != 0) return error.ParseFailed;

const sem = semantic.analyze(&parsed, .{ .check_syntax_error = true });
if (sem.diagnostics.len != 0) return error.SemanticError;

// Second statement is `x + 1`. For arbitrary input, switch on tags first.
const stmt = parsed.program.body.slice()[1].unpack().expression_statement;
const use = stmt.expression.unpack().binary_expression.left.unpack().identifier;
const ref = sem.references[use.reference_id.get().?];
const id = ref.symbol_id.get() orelse return error.UnresolvedName;
const symbol = sem.symbols[id];
std.debug.print("{s} declared at byte {d}\n", .{ symbol.name.slice(), symbol.span.start });
```

[`semantic.analyze`](src/lib/oxc/semantic.zig) populates IDs on the AST and returns scopes, symbols, references, and diagnostics. An unresolved reference may be a global. `check_syntax_error` enables checks like duplicate declarations; it does not type-check TypeScript.

### C and C++

Extract `oxc_parser-<target>.tar.gz`:

```c
#define _POSIX_C_SOURCE 200112L
#define OXC_PARSER_DEFAULT_ALLOCATOR
#include "oxc_parser.h"
#include <stdio.h>

int main(void) {
    const char src[] = "const answer: number = 42;";
    OxcParseOptions opts = oxc_parse_options_default();
    opts.language = OXC_LANGUAGE_TYPE_SCRIPT;

    OxcParseResult result = oxc_parse((const uint8_t *)src, sizeof(src) - 1, &opts);
    int failed = result.fatal_error || result.diagnostics_len != 0;
    if (!failed) printf("%u statement(s)\n", (unsigned)result.program->body.len);
    oxc_free(result.allocator);
    return failed;
}
```

```sh
cc -std=c11 main.c liboxc_parser.a -o main
c++ -std=c++17 main.cpp liboxc_parser.a -o main
```

For a single expression, call `oxc_parse_expression` and check `result.ok`.

For semantic analysis, also extract `oxc_semantic-<target>.tar.gz`, include `oxc_semantic.h`, link `liboxc_semantic.a`, and set `opts.enable_ident_hashes = true` before parsing. Run before `oxc_free`:

```c
OxcSemanticOptions checks = { true };
OxcSemanticResult sem = oxc_semantic_analyze(&result, &checks);
for (size_t i = 0; i < sem.symbols_len; ++i) {
    OxcStr name = sem.symbols_ptr[i].name;
    printf("%.*s\n", (int)name.len, (const char *)name.ptr);
}
```

## Flat parser (`oxc_flat`)

Our [parser fork](rslib/flat_parser) emits a flat postorder tree directly—without building a pointer AST or linking `oxc_parser`—and is [tested against upstream](rslib/flat/src/oracle_tests.rs).

Children appear before their parent, every subtree occupies a contiguous index range, and every node has a dense `u32` index (useful for parallel side tables like scopes or types). For `a + b * c`:

```text
Regular AST                        Flat AST
                                   Index   Node                   Subtree size
BinaryExpression (+)                 0     IdentifierReference a       1
├─ left:  a                          1     IdentifierReference b       1
└─ right: BinaryExpression (*)       2     IdentifierReference c       1
   ├─ left:  b                       3     BinaryExpression    *       3
   └─ right: c                       4     BinaryExpression    +       5
```

Subtree `b * c` ends at index `3` with size `3`, so its tags are `ast.tags[1..4]`.

### Bottom-up pass

A forward loop visits children before parents, so bottom-up passes need no recursion:

```zig
const std = @import("std");
const Ast = @import("oxc_flat");

pub fn main(init: std.process.Init) !void {
    const source = "max(read(a), abs(parse(b)))";
    var ast = Ast.parseExpression(init.gpa, source, .{});
    defer ast.deinit();
    if (ast.tags.len == 0) return error.InvalidExpression;
    const view = ast.view();

    const depth = try init.gpa.alloc(u32, view.tags.len);
    defer init.gpa.free(depth);
    for (view.tags, 0..) |tag, i| {
        var children = view.childrenReverse(Ast.types.Node.from(i));
        var deepest: u32 = 0;
        while (children.next()) |child| {
            deepest = @max(deepest, depth[child.index()]);
        }
        depth[i] = deepest + @as(u32, @intFromBool(tag == .call_expression));
    }
    std.debug.print("{d}\n", .{depth[view.root().index()]}); // 3: max -> abs -> parse
}
```

- `ast.view()` returns an immutable `Ast.View` for read-only queries and traversal (while `Ast` itself owns mutable columns).
- `childrenReverse` yields direct children right-to-left, skipping descendants.
- A node at `i` spans `i + 1 - view.subtreeSize(node)..i + 1`. Check `view.tags[i]` before reading the matching payload from `view.data[i]` ([`src/lib/flat/types.zig`](src/lib/flat/types.zig)).
- `view.span(node).text(source)` returns raw source text; `view.decoded(node, source)` decodes escapes (e.g. `\u0061` -> `a`). Use `view.end(node)` for end offsets (`view.ends` is compressed).
- Comments are in `ast.comments` in source order, diagnostics in `ast.diagnostics`, flat regex ASTs in `ast.regex` (plus standalone `Ast.Regex.parse` in [`src/lib/flat/regex.zig`](src/lib/flat/regex.zig)), and module records in `ast.module_record` (enabled by default for `Ast.parse`; pass `.module_record = false` to skip).
- A failed `parseExpression` returns an empty tree—check `ast.tags.len != 0` before calling `view.root()`.

### Structural regions

`Ast.parse` and `Ast.parseExpression` emit `ast.regions` by default. Pass `.regions = false` to save the 16 bytes per region. The four columns are in preorder: `first` and `last` bound the inclusive postorder AST subtree, `parent` identifies the enclosing region, and `after` is the first region past the subtree. `ast.tags[ast.regions.last[i].index()]` gives the region kind.

Regions cover programs, functions and arrows, parameters, function bodies, classes and their bodies, static blocks, blocks, labels, conditionals, loops, `with`, switches and cases, `try` and `catch`. These are structural boundaries, not lexical scopes.

`regionWalk()` visits contiguous runs of AST rows between boundaries without a stack or allocator. For example, to find calls outside function bodies:

```zig
const view = ast.view();
var walk = view.regionWalk();
while (walk.next()) |event| switch (event) {
    .enter => |id| {
        const node = view.regions.last[id.index()];
        if (view.tags[node.index()] == .function_body) walk.skip();
    },
    .nodes => |run| for (run.start..run.end) |i| {
        if (view.tags[i] == .call_expression)
            std.debug.print("{s}\n", .{view.span(Ast.types.Node.from(i)).text(source)});
    },
    .leave => {},
};
```

`skip()` skips the region and its matching `leave` in O(1). With regions disabled, a nonempty tree yields one run. In C, `oxc_flat_options_default()` enables regions; read them from `result.buffer.regions`.

### Top-down traversal

Use `Ast.parse` with [`Ast.Walk`](src/lib/flat/walk.zig) when you need enter and leave events for every node:

```zig
const source = "outside(); function f() { inside(); }";
var ast = Ast.parse(init.gpa, source, .{});
defer ast.deinit();
if (ast.panicked or ast.diagnostics.len != 0) return error.ParseFailed;
const view = ast.view();

var walk = try view.walk(init.gpa, view.root());
defer walk.deinit();
while (try walk.next()) |event| switch (event) {
    .enter => |n| switch (view.tags[n.index()]) {
        .function_body => walk.skip(),
        .call_expression => std.debug.print("{s}\n", .{view.span(n).text(source)}),
        else => {},
    },
    .leave => {},
};
```

Calling `walk.skip()` on `.enter` skips the subtree and its `.leave` event in O(1). Call `walk.reset(...)` to reuse the walker's stack across trees.

### Editing a flat AST (Zig)

[`oxc_flat_editor`](src/lib/flat_editor/root.zig) takes ownership of an `Ast` and lets you replace disjoint subtrees with parsed snippets, copied subtrees, or directly built nodes. For example, replace `b * c` with `f(x)`:

```zig
const Ast = @import("oxc_flat");
const Editor = @import("oxc_flat_editor");
const source = "a + b * c";
var ast = Ast.parseExpression(gpa, source, .{});
defer ast.deinit();

var editor = Editor.take(&ast);
defer editor.deinit();
const repl = try editor.parseExpression("f(x)", .{});
try editor.replace(.from(3), repl);
var result = try editor.finish();
defer result.deinit();
```

Stage reusable replacements with `parseExpression`, `parseStatement`, `parse`, `copySubtree` (clone from the edited tree), `copySubtreeFrom` (import from another `Ast.View`), or zero-FFI builders (`leaf`, `booleanLiteral`, `numericLiteral`, `text`, `regExpLiteral`, `begin`/`end`). Until `finish()`, use `try editor.walk(gpa)` to traverse the edited tree and call `try walk.replaceCurrent(subtree, .visit)` (or `.skip`) on original `.enter` events.

`finish()` returns a regular `oxc_flat` AST. Compatible token-length leaf edits happen in place; other replacements require compaction. Original and `copySubtree()` nodes keep their original spans; parsed, built, and imported nodes use synthetic `(0, 0)` spans with text and regex patterns stored in `ast.bytes` so `decoded(node, source)` works with the original `source`. Comments and diagnostics still describe the original source, and edits invalidate the module record.

### C and C++

Extract `oxc_flat-<target>.tar.gz`:

```c
#define OXC_FLAT_DEFAULT_ALLOCATOR
#include "oxc_flat.h"
#include <stdio.h>

int main(void) {
    const char src[] = "const answer: number = double(parse(input));";
    OxcFlatOptions options = oxc_flat_options_default();
    options.source_type.language = OXC_FLAT_LANGUAGE_TYPE_SCRIPT;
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
cc -std=c11 flat.c liboxc_flat.a -o flat
c++ -std=c++17 flat.cpp liboxc_flat.a -o flat
```

For a single expression, call `oxc_flat_parse_expression` and check `result.buffer.len != 0` before reading the root.

## Memory and ownership

- Input must be valid UTF-8. Spans are half-open byte ranges `[start, end)`.
- Keep the source buffer alive and unchanged while using `oxc` results. `oxc_flat` owns its arrays, but reading spans, decoded text, and module records still references the original source.
- Free every result once, even on parse error: `defer result.deinit()` in Zig (keeping the allocator alive until then), `oxc_free(result.allocator)` for C regular trees (also frees semantic tables and diagnostics), or `oxc_flat_free(result)` for C flat trees.

For freestanding builds or custom allocation in C/C++, omit the `OXC_*_DEFAULT_ALLOCATOR` macros and implement these with C linkage:

```c
void *oxc_alloc(size_t size, size_t align);
void  oxc_dealloc(void *ptr, size_t size, size_t align);
void *oxc_realloc(void *ptr, size_t old_size, size_t align, size_t new_size);
```

## Supported targets

Zig selects the archive automatically from your build target. For C/C++, substitute the suffix for `<target>` (e.g. `oxc_flat-aarch64-macos.tar.gz`).

| Platform | Archive suffixes |
| --- | --- |
| Linux, FreeBSD, NetBSD, OpenBSD, freestanding ELF | `x86_64-linux`, `aarch64-linux`, `riscv64-linux`, `arm-linux`, `x86-linux` |
| macOS | `x86_64-macos`, `aarch64-macos` |
| Windows | `x86_64-windows`, `aarch64-windows`, `x86-windows` |
| WebAssembly (freestanding or WASI) | `wasm32` |

The `-linux` archives contain bare ELF objects. x86/x86-64 builds enable SSE4.1 and `arm-linux` targets ARMv7 hard-float; see [`build/releases.zig`](build/releases.zig) for exact triples and flags.

## Memory benchmarks

> [!WARNING]
> Benchmarks don't mean shit, the're just a fun comparison that i (well my agent but same thing) put in to make us look better.
> Take the following numbers with a grain of salt and do your own testing. kthxbye.

**Peak** is maximum live bytes allocated during parsing; **Retained** is what remains after parsing finishes (including the regular parser's arena and module record). Savings show the percentage reduction from regular to flat.

<!-- BEGIN memory benchmark -->
`v0.163.0-patch3` · `x86_64-linux` · All sizes in KiB

| Input | Source | Regular peak | Flat peak | Peak savings | Regular retained | Flat retained | Retained savings |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Lodash](https://cdn.jsdelivr.net/npm/lodash@4.17.21/lodash.js) | 531.3 | 2050.7 | 631.8 | 69.2% | 2031.9 | 534.3 | 73.7% |
| [Lodash (minified)](https://cdn.jsdelivr.net/npm/lodash@4.17.21/lodash.min.js) | 71.3 | 2050.7 | 612.5 | 70.1% | 2031.9 | 474.9 | 76.6% |
| [TypeScript parser.ts](https://raw.githubusercontent.com/microsoft/TypeScript/v5.9.3/src/compiler/parser.ts) | 526.9 | 4080.1 | 1380.0 | 66.2% | 4079.9 | 983.0 | 75.9% |
| [React index.d.ts](https://cdn.jsdelivr.net/npm/@types/react@19.1.9/index.d.ts) | 168.9 | 1007.9 | 552.5 | 45.2% | 1007.9 | 252.4 | 75.0% |
| [TanStack Router link.tsx](https://raw.githubusercontent.com/TanStack/router/v1.120.5/packages/react-router/src/link.tsx) | 14.8 | 112.1 | 88.9 | 20.7% | 112.0 | 42.3 | 62.2% |
<!-- END memory benchmark -->

Run `zig build bench-memory` (or `-Dlocal=true` for a local checkout). [`build/bench-memory.zig`](build/bench-memory.zig) downloads checksum-pinned inputs via `curl` and tracks live bytes through Zig's allocator hooks, excluding the source buffer, allocator overhead, and semantic analysis. CI updates this table on each release.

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

See [`docs/upgrade-oxc.md`](docs/upgrade-oxc.md) for the fork sync and release process.

## License

[MIT](LICENSE). Wraps [Oxc](https://github.com/oxc-project/oxc) (MIT). See [third-party licenses](THIRD_PARTY_LICENSES).
