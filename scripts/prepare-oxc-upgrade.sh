#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/prepare-oxc-upgrade.sh [--dry-run] <new_version>

Prepares an upstream Oxc upgrade for rslib/flat_parser by:
  1. Ensuring oxc_parser-<OLD> is unpacked in Cargo's registry cache
  2. Bumping oxc_* versions in rslib/Cargo.toml and rslib/flat_parser/Cargo.toml
  3. Running cargo +nightly update and fetch for <new_version>
  4. Performing a 3-way git merge-file across rslib/flat_parser/src/
  5. Printing a structured upgrade report
EOF
}

DRY_RUN=0
NEW=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
        *)
            if [[ -n "$NEW" ]]; then
                echo "error: unexpected extra argument: $1" >&2
                usage >&2
                exit 2
            fi
            NEW="$1"
            shift
            ;;
    esac
done

if [[ -z "$NEW" ]]; then
    echo "error: missing <new_version> argument" >&2
    usage >&2
    exit 2
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

UPSTREAM_VERSION_FILE="rslib/flat_parser/UPSTREAM_VERSION"
if [[ ! -f "$UPSTREAM_VERSION_FILE" ]]; then
    echo "error: $UPSTREAM_VERSION_FILE not found" >&2
    exit 1
fi

OLD="$(tr -d '[:space:]' < "$UPSTREAM_VERSION_FILE")"
if [[ -z "$OLD" ]]; then
    echo "error: $UPSTREAM_VERSION_FILE is empty" >&2
    exit 1
fi

SEMVER_RE='^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$'
if [[ ! "$NEW" =~ $SEMVER_RE ]]; then
    echo "error: invalid semver version: '$NEW'" >&2
    exit 1
fi

if [[ "$NEW" == "$OLD" ]]; then
    echo "error: new version ($NEW) is identical to current version ($OLD)" >&2
    exit 1
fi

find_oxc_parser_dir() {
    local ver="$1"
    local cargo_home="${CARGO_HOME:-$HOME/.cargo}"
    local src_root="$cargo_home/registry/src"
    local match
    if [[ ! -d "$src_root" ]]; then
        return 1
    fi
    for match in "$src_root"/*/"oxc_parser-$ver"; do
        if [[ -d "$match" ]]; then
            printf '%s\n' "$match"
            return 0
        fi
    done
    return 1
}

bump_cargo_toml() {
    local file="$1"
    local new_ver="$2"
    local tmp
    tmp="$(mktemp "${file}.tmp.XXXXXX")"
    sed -E \
        -e "s/^(oxc_[A-Za-z0-9_-]+[[:space:]]*=[[:space:]]*)\"[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?\"/\1\"${new_ver}\"/" \
        -e "s/^(oxc_[A-Za-z0-9_-]+[[:space:]]*=[[:space:]]*\{[^}]*version[[:space:]]*=[[:space:]]*)\"[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?\"/\1\"${new_ver}\"/" \
        "$file" > "$tmp"
    mv "$tmp" "$file"
}

is_fork_only() {
    case "$1" in
        types.rs|flat_builder.rs|convert.rs) return 0 ;;
        *) return 1 ;;
    esac
}

print_list_section() {
    local title="$1"
    shift
    local items=("$@")
    echo "$title (${#items[@]}):"
    if [[ ${#items[@]} -eq 0 ]]; then
        echo "  (none)"
    else
        local item
        for item in "${items[@]}"; do
            echo "  - $item"
        done
    fi
}

# 1. Idempotent pre-bump fetch of OLD
OLD_DIR="$(find_oxc_parser_dir "$OLD" || true)"
if [[ -z "$OLD_DIR" ]]; then
    if [[ "$DRY_RUN" -eq 1 ]]; then
        echo "[dry-run] oxc_parser-$OLD not cached; would run: cargo +nightly fetch --manifest-path rslib/Cargo.toml"
    else
        echo "Fetching current upstream crate oxc_parser-$OLD..."
        cargo +nightly fetch --manifest-path rslib/Cargo.toml
        OLD_DIR="$(find_oxc_parser_dir "$OLD" || true)"
    fi
fi

# 2. Idempotent version bump & cargo update/fetch
if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] Would bump oxc_* versions in rslib/Cargo.toml and rslib/flat_parser/Cargo.toml to $NEW"
    echo "[dry-run] Would run: cargo +nightly update --manifest-path rslib/Cargo.toml"
    echo "[dry-run] Would run: cargo +nightly fetch --manifest-path rslib/Cargo.toml"
else
    bump_cargo_toml "rslib/Cargo.toml" "$NEW"
    bump_cargo_toml "rslib/flat_parser/Cargo.toml" "$NEW"

    if ! cargo +nightly update --manifest-path rslib/Cargo.toml; then
        cat >&2 <<EOF

error: 'cargo +nightly update --manifest-path rslib/Cargo.toml' failed for oxc $NEW.
Upstream may have removed, renamed, or changed a Cargo feature or dependency
(for example, a removed feature flag such as 'from_raw_parts').

Fix the affected dependency/feature in rslib/Cargo.toml or rslib/flat_parser/Cargo.toml,
then re-run:
  scripts/prepare-oxc-upgrade.sh $NEW

(The script is idempotent: oxc_parser-$OLD is already cached and version updates are safe to re-run.)
EOF
        exit 1
    fi

    cargo +nightly fetch --manifest-path rslib/Cargo.toml
fi

NEW_DIR="$(find_oxc_parser_dir "$NEW" || true)"

if [[ "$DRY_RUN" -eq 1 && ( -z "$OLD_DIR" || -z "$NEW_DIR" ) ]]; then
    echo ""
    echo "=== Oxc Upgrade Prep Report (dry-run) ==="
    echo "Old version: $OLD (${OLD_DIR:-not cached})"
    echo "New version: $NEW (${NEW_DIR:-not cached})"
    echo "Skipping Cargo.toml diff and 3-way merge preview because both versions are not unpacked in Cargo cache."
    exit 0
fi

if [[ -z "$OLD_DIR" ]]; then
    echo "error: could not locate unpacked oxc_parser-$OLD in Cargo registry cache" >&2
    exit 1
fi

if [[ -z "$NEW_DIR" ]]; then
    echo "error: could not locate unpacked oxc_parser-$NEW in Cargo registry cache" >&2
    exit 1
fi

echo ""
echo "=== Oxc Upgrade Prep Report ==="
echo "Old version: $OLD"
echo "New version: $NEW"
echo "OLD_DIR:     $OLD_DIR"
echo "NEW_DIR:     $NEW_DIR"
if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "Mode:        dry-run (no files modified)"
fi

echo ""
echo "=== Upstream oxc_parser/Cargo.toml diff ==="
diff -u "$OLD_DIR/Cargo.toml" "$NEW_DIR/Cargo.toml" || true

# 3. 3-way merge across all .rs files in OLD_DIR/src and NEW_DIR/src
ADDED_UPSTREAM=()
DELETED_UPSTREAM=()
AUTO_MERGED=()
CONFLICT=()
SKIPPED_TESTS=()
SKIPPED_REMOVED=()
UNCHANGED=0

mapfile -t all_files < <(
    {
        (cd "$OLD_DIR/src" && find . -type f -name '*.rs' | sed 's|^\./||')
        (cd "$NEW_DIR/src" && find . -type f -name '*.rs' | sed 's|^\./||')
    } | LC_ALL=C sort -u
)

for rel in "${all_files[@]}"; do
    [[ -z "$rel" ]] && continue

    # Skip upstream unit test files
    if [[ "$rel" == "tests.rs" || "$rel" == */tests.rs ]]; then
        SKIPPED_TESTS+=("$rel")
        continue
    fi

    old_f="$OLD_DIR/src/$rel"
    new_f="$NEW_DIR/src/$rel"
    dst_f="rslib/flat_parser/src/$rel"

    # Skip intentionally removed upstream file ast_builder.rs
    if [[ "$rel" == "ast_builder.rs" ]]; then
        if [[ -f "$old_f" && -f "$new_f" ]]; then
            if cmp -s "$old_f" "$new_f"; then
                SKIPPED_REMOVED+=("$rel (unchanged)")
            else
                stat="$(git diff --no-index --shortstat "$old_f" "$new_f" 2>/dev/null || true)"
                stat="${stat#"${stat%%[![:space:]]*}"}"
                if [[ -n "$stat" ]]; then
                    SKIPPED_REMOVED+=("$rel ($stat)")
                else
                    SKIPPED_REMOVED+=("$rel (changed)")
                fi
            fi
        elif [[ -f "$new_f" ]]; then
            SKIPPED_REMOVED+=("$rel (added upstream)")
        else
            SKIPPED_REMOVED+=("$rel (deleted upstream)")
        fi
        continue
    fi

    if [[ ! -f "$old_f" && -f "$new_f" ]]; then
        # Added upstream
        if [[ "$DRY_RUN" -eq 0 ]]; then
            mkdir -p "$(dirname "$dst_f")"
            cp "$new_f" "$dst_f"
        fi
        ADDED_UPSTREAM+=("$rel")
    elif [[ -f "$old_f" && ! -f "$new_f" ]]; then
        # Deleted upstream (never delete fork-only files)
        if ! is_fork_only "$rel"; then
            if [[ -f "$dst_f" && "$DRY_RUN" -eq 0 ]]; then
                rm -f "$dst_f"
            fi
            DELETED_UPSTREAM+=("$rel")
        fi
    else
        # Present in both OLD and NEW
        if cmp -s "$old_f" "$new_f"; then
            UNCHANGED=$((UNCHANGED + 1))
        elif [[ ! -f "$dst_f" ]]; then
            SKIPPED_REMOVED+=("$rel")
        else
            rc=0
            if [[ "$DRY_RUN" -eq 1 ]]; then
                git merge-file -p -L flat_parser -L "upstream-$OLD" -L "upstream-$NEW" "$dst_f" "$old_f" "$new_f" >/dev/null || rc=$?
            else
                git merge-file -L flat_parser -L "upstream-$OLD" -L "upstream-$NEW" "$dst_f" "$old_f" "$new_f" || rc=$?
            fi
            if [[ "$rc" -eq 0 ]]; then
                AUTO_MERGED+=("$rel")
            else
                CONFLICT+=("$rel")
            fi
        fi
    fi
done

echo ""
echo "=== 3-Way Merge Summary ==="
print_list_section "ADDED_UPSTREAM" "${ADDED_UPSTREAM[@]}"
print_list_section "DELETED_UPSTREAM" "${DELETED_UPSTREAM[@]}"
print_list_section "AUTO_MERGED" "${AUTO_MERGED[@]}"
print_list_section "CONFLICT" "${CONFLICT[@]}"
print_list_section "SKIPPED_TESTS" "${SKIPPED_TESTS[@]}"
print_list_section "SKIPPED_REMOVED" "${SKIPPED_REMOVED[@]}"
echo "UNCHANGED: $UNCHANGED"

exit 0
