#!/usr/bin/env bash
set -euo pipefail

# Usage: ./scripts/update_zon.sh <tag> <repo>
# Example: ./scripts/update_zon.sh v0.161.0-patch3 shreyassanthu77/oxc-parser-zig

TAG="${1:?missing tag (e.g. v0.161.0)}"
REPO="${2:-shreyassanthu77/oxc-parser-zig}"
VERSION="${TAG#v}"

TARGETS=(
    "x86_64-linux:x86_64_linux"
    "aarch64-linux:aarch64_linux"
    "x86_64-macos:x86_64_macos"
    "aarch64-macos:aarch64_macos"
    "x86_64-windows:x86_64_windows"
    "aarch64-windows:aarch64_windows"
)

PACKAGES=(
    "oxc_parser"
    "oxc_semantic"
)

cat << EOF > build.zig.zon
.{
    .name = .oxc_parser_zig,
    .version = "${VERSION}",
    .minimum_zig_version = "0.17.1",
    .fingerprint = 0xa7e1cdeee655935c,
    .dependencies = .{
EOF

for pkg in "${PACKAGES[@]}"; do
    for entry in "${TARGETS[@]}"; do
        target="${entry%%:*}"
        suffix="${entry##*:}"
        dep_name="${pkg}_${suffix}"
        url="https://github.com/${REPO}/releases/download/${TAG}/${pkg}-${target}.tar.gz"
        echo "Fetching hash for ${url}..."
        hash="$(zig fetch "${url}")"
        cat << EOF >> build.zig.zon
        .${dep_name} = .{
            .url = "${url}",
            .hash = "${hash}",
            .lazy = true,
        },
EOF
    done
done

cat << 'EOF' >> build.zig.zon
    },
    .paths = .{
        "build.zig",
        "build.zig.zon",
        "src",
        "include",
        "LICENSE",
        "THIRD_PARTY_LICENSES",
        "README.md",
    },
}
EOF

echo "Updated build.zig.zon for ${TAG}"
