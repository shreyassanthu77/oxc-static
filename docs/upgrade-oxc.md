# Upgrading Upstream Oxc

This playbook describes how to upgrade `oxc-static` from its current upstream Oxc version (`<OLD>`, recorded in `rslib/flat_parser/UPSTREAM_VERSION`) to a newer upstream release (`<NEW>`).

> **Toolchain requirement:** All Cargo commands in this repository require **`cargo +nightly`** (with the `rust-src` component installed for `wasm32` / `-Z build-std` builds) and Zig 0.17+ (see `AGENTS.md`).

---

## Architecture Overview

| Component | Path | Role |
|---|---|---|
| `oxc_parser_zig` / `oxc_semantic_zig` | `rslib/parser/`, `rslib/semantic/` | C ABI wrappers around upstream `oxc_parser` and `oxc_semantic`. |
| `gen_zig_ast` | `rslib/gen_zig_ast/` | Reads upstream `oxc_ast` crate sources in Cargo's cache and regenerates `src/lib/oxc/ast.zig`, `src/lib/oxc/ast_layout_test.zig`, and `include/oxc_parser.h`. |
| `oxc_flat_parser` | `rslib/flat_parser/` | Forked `oxc_parser` that emits flat postorder columns directly via `self.flat` (`FlatBuilder` / `FlatCheckpoint`), skipping intermediate AST allocation. |
| `oxc_flat_zig` | `rslib/flat/` | Minimal 3-symbol C ABI (`oxc_flat_parse`, `oxc_flat_parse_expression`, `oxc_flat_free`). Its optional `oracle` feature (`oracle.rs` + `oracle_tests.rs`) flattens upstream `oxc_parser` ASTs for differential parity testing. |
| Flat ABI schema | `src/lib/flat/types.zig` | Single source of truth for flat ABI types. `zig build flat-types` (via `ffizz`) generates `rslib/flat_parser/src/types.rs` and `include/oxc_flat.h`. |

---

## Step-by-Step Upgrade Workflow

### 1. Run the Upgrade Prep Script

```sh
scripts/prepare-oxc-upgrade.sh <NEW>
```

The script:
1. Fetches the current (`<OLD>`) crates if `oxc_parser-<OLD>` is not already unpacked in `$CARGO_HOME/registry/src/*/`.
2. Bumps all `oxc_*` versions in `rslib/Cargo.toml` and `rslib/flat_parser/Cargo.toml` to `<NEW>`.
3. Runs `cargo +nightly update` and `cargo +nightly fetch` to unpack `oxc_parser-<NEW>`.
4. Performs a 3-way `git merge-file` across `rslib/flat_parser/src/` (preserving fork-only files `types.rs`, `flat_builder.rs`, `convert.rs`, skipping upstream unit test files `**/tests.rs`, and skipping intentionally omitted files such as `ast_builder.rs`).
5. Prints a structured report containing the upstream `oxc_parser/Cargo.toml` diff and lists of `ADDED_UPSTREAM`, `DELETED_UPSTREAM`, `AUTO_MERGED`, `CONFLICT`, `SKIPPED_TESTS`, `SKIPPED_REMOVED`, and `UNCHANGED` files.

> **If `cargo +nightly update` fails:** Upstream occasionally removes or renames a Cargo feature on an `oxc_*` dependency (for example, removing a feature flag from `oxc_data_structures`). Fix the affected dependency or feature in `rslib/Cargo.toml` or `rslib/flat_parser/Cargo.toml` and re-run `scripts/prepare-oxc-upgrade.sh <NEW>` — the script is idempotent, so re-running skips the pre-bump fetch once `oxc_parser-<OLD>` is cached and safely re-applies the version bump.

Review the report carefully before making manual edits.

### 2. Sync `rslib/flat_parser/Cargo.toml`

Inspect the `oxc_parser/Cargo.toml` unified diff printed in Step 1. Mirror any added, removed, or updated dependencies or feature flags in `rslib/flat_parser/Cargo.toml` (keeping `oxc_flat_parser` free of `oxc_parser` itself). If a removed/renamed feature blocked Step 1, update `rslib/Cargo.toml` / `rslib/flat_parser/Cargo.toml` first and re-run `scripts/prepare-oxc-upgrade.sh <NEW>`.

### 3. Resolve Merge Conflicts and Port New Parser Files

Find all remaining merge conflict markers:

```sh
git grep '<<<<<<<' rslib/flat_parser/src
```

For each conflicted file and any `ADDED_UPSTREAM` file:
- Keep upstream's parsing logic, error diagnostics, and lexer/context updates.
- Emit flat nodes via `self.flat` instead of allocating Oxc AST nodes.
- Use `oxc_parser-<NEW>/src/` (path printed in Step 1) as the authoritative upstream reference, and follow existing `FlatBuilder` (`mark`, `close`, `leaf`, `push_text`, `patch_tag`) and `FlatCheckpoint` (`checkpoint`, `rewind`) patterns in `rslib/flat_parser/src/`.
- **Heavily rewritten fork files** (`js/cover.rs`, `js/grammar.rs`, `top_level_await.rs`, `lib.rs`, `ts/statement.rs`, `ts/types.rs`) may produce large `git merge-file` conflict blocks containing deleted upstream AST code. Resolve these by keeping the fork's flat-builder structure and porting only the upstream semantic diff (`diff -u <OLD_DIR>/src/<file> <NEW_DIR>/src/<file>`).
- **Upstream unit tests:** `**/tests.rs` files are skipped automatically by the prep script. If an auto-merged file pulls in new AST-dependent `#[cfg(test)]` tests that reference nonexistent `ParserReturn` fields (`.program`, `.diagnostics`), remove those obsolete AST test blocks so `cargo +nightly test --manifest-path rslib/Cargo.toml -p oxc_flat_parser` stays green.
- **Upstream doctests:** Newly copied upstream files (`ADDED_UPSTREAM`) may contain doctests importing `oxc_parser::...` — update those doctest imports to `oxc_flat_parser::...` (or remove AST-only doctests) so `cargo +nightly test -p oxc_flat_parser` passes doctests too.

### 4. Regenerate `oxc_parser` Bindings

```sh
cargo +nightly run --release --manifest-path rslib/Cargo.toml -p gen_zig_ast
```

This updates:
- `src/lib/oxc/ast.zig`
- `src/lib/oxc/ast_layout_test.zig`
- `include/oxc_parser.h`

Check `rslib/parser/`, `rslib/semantic/`, `rslib/common/`, and `src/lib/oxc/` for any upstream API or option changes and update them if needed.

### 5. Compile-Check the Rust Workspace and Oracle

```sh
cargo +nightly check --manifest-path rslib/Cargo.toml --workspace
cargo +nightly check --manifest-path rslib/Cargo.toml -p oxc_flat_zig --features oracle
```

#### Handling Flat Schema Changes

If upstream added, renamed, or changed AST nodes, enum variants, or node metadata:
1. Update `src/lib/flat/types.zig`.
   - Keep `ffizz` 32-bit-safe layout constraints in mind: `Data` must stay 8 bytes wide with no pointer/`usize` fields; use `extern struct` and explicit integer-backed enums; follow Zig 0.17 conventions (`@backingInt` / `@fromBackingInt`, see `AGENTS.md`).
   - Preserve the `Tag` ordering invariants documented in `src/lib/flat/types.zig` (token-length leaves -> `Text` leaves -> compressed-end leaves -> interior nodes starting at `program`).
   - Bump `OXC_FLAT_ABI_VERSION` in the C preamble for incompatible ABI changes, including changes to tag values. `build.zig` checks this version before linking a prebuilt flat archive.
2. Regenerate Rust and C flat ABI bindings:
   ```sh
   zig build flat-types
   ```
   This updates `rslib/flat_parser/src/types.rs` and `include/oxc_flat.h`.
3. Update `rslib/flat_parser/src/convert.rs`, `rslib/flat/src/oracle.rs` (exhaustive `TAGS` table and `node_data`), and `src/lib/flat/` (`root.zig`, `walk.zig`, `tests.zig`) to match.

### 6. Run the Flat Parser & Differential Oracle Test Suites

```sh
cargo +nightly test --manifest-path rslib/Cargo.toml -p oxc_flat_parser
cargo +nightly test --manifest-path rslib/Cargo.toml -p oxc_flat_zig --features oracle
```

The oracle test suite compares `oxc_flat_parser` directly against upstream `oxc_parser` + `oracle` across both `parse` and `parse_expression` (panicked/fatal status, diagnostics, tags, starts, RLE-decoded ends, payloads, decoded text/templates/regexes, and comments). Hand-written and grammar-generated cases compare full diagnostics, including labels and spans. Mutation fuzzing compares diagnostic counts because error recovery can differ. Programs also compare Flow detection and, for nonfatal parses, the module record fields exposed by the ABI.

- Fix any parity discrepancies until both suites pass 100%.
- Add targeted test cases to `rslib/flat/src/oracle_tests.rs` covering any new syntax or parser behavior introduced in `<NEW>`.

### 7. Run Full Verification Gates

1. **Rust flat parser & Zig build/unit tests against local Rust archives:**
   ```sh
   cargo +nightly test --manifest-path rslib/Cargo.toml -p oxc_flat_parser
   zig build check -Dlocal=true
   zig build test -Dlocal=true
   ```
   Confirm `oxc_flat_zig` without `oracle` has no dependency on `oxc_parser` and exports only `oxc_flat_parse`, `oxc_flat_parse_expression`, and `oxc_flat_free`.

2. **Cross-target AST layout tests (32-bit & wasm32):**
   ```sh
   zig test src/lib/oxc/ast_layout_test.zig --test-no-exec -target wasm32-wasi
   zig test src/lib/oxc/ast_layout_test.zig --test-no-exec -target arm-linux-gnueabihf
   zig test src/lib/oxc/ast_layout_test.zig --test-no-exec -target x86-windows-msvc
   ```

3. **C11 / C23 / C++17 header compilation checks:**
   Always write object files to `/tmp/opencode/check_*.o` (never `-o /dev/null`, because `zig cc` on cross targets leaves `.o`/`.obj` artifacts in the repository root):
   ```sh
   mkdir -p /tmp/opencode

   printf '#include "include/oxc_parser.h"\n#include "include/oxc_semantic.h"\n' > /tmp/opencode/check_oxc.c
   cc -std=c11 -Wall -Wextra -Werror -I. -c /tmp/opencode/check_oxc.c -o /tmp/opencode/check_oxc_c11.o
   cc -std=c23 -Wall -Wextra -Werror -I. -c /tmp/opencode/check_oxc.c -o /tmp/opencode/check_oxc_c23.o
   c++ -std=c++17 -Wall -Wextra -Werror -I. -x c++ -c /tmp/opencode/check_oxc.c -o /tmp/opencode/check_oxc_cpp17.o
   zig cc -target wasm32-freestanding -std=c11 -Wall -Wextra -Werror -I. -c /tmp/opencode/check_oxc.c -o /tmp/opencode/check_oxc_wasm32.o
   zig cc -target x86-windows-msvc -std=c11 -Wall -Wextra -Werror -I. -c /tmp/opencode/check_oxc.c -o /tmp/opencode/check_oxc_win32.o

   printf '#include "include/oxc_flat.h"\n' > /tmp/opencode/check_oxc_flat.c
   cc -std=c11 -Wall -Wextra -Werror -I. -c /tmp/opencode/check_oxc_flat.c -o /tmp/opencode/check_oxc_flat_c11.o
   zig cc -std=c23 -Wall -Wextra -Werror -I. -c /tmp/opencode/check_oxc_flat.c -o /tmp/opencode/check_oxc_flat_c23.o
   c++ -std=c++17 -Wall -Wextra -Werror -I. -x c++ -c /tmp/opencode/check_oxc_flat.c -o /tmp/opencode/check_oxc_flat_cpp17.o
   zig cc -std=c11 -DOXC_FLAT_DEFAULT_ALLOCATOR -Wall -Wextra -Werror -Wredundant-decls -I. -c /tmp/opencode/check_oxc_flat.c -o /tmp/opencode/check_oxc_flat_alloc_c11.o
   zig c++ -std=c++17 -DOXC_FLAT_DEFAULT_ALLOCATOR -Wall -Wextra -Werror -Wredundant-decls -I. -x c++ -c /tmp/opencode/check_oxc_flat.c -o /tmp/opencode/check_oxc_flat_alloc_cpp17.o
   ```

4. **32-bit `wasm32-unknown-unknown` Rust release check:**
   ```sh
   RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort" \
     cargo +nightly build --release \
       --manifest-path rslib/Cargo.toml \
       --target wasm32-unknown-unknown \
       -p oxc_parser_zig -p oxc_semantic_zig -p oxc_flat_zig \
       -Z build-std=std,panic_abort
   ```

### 8. Update Version Metadata

1. Update `rslib/flat_parser/UPSTREAM_VERSION` to `<NEW>`.
2. Update `.version = "<NEW>"` in `build.zig.zon`.
   - **Do NOT edit** the release archive URLs or hashes inside `// BEGIN release archives ... // END release archives` — CI regenerates those via `zig build update-zon` when a release tag is pushed.
3. Review `git status` and `git diff`. **Do NOT commit or push unless explicitly asked.**
