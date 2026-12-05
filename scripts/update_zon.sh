#!/usr/bin/env bash
set -euo pipefail

# Usage: ./scripts/update_zon.sh <tag> <repo>
# Example: ./scripts/update_zon.sh v0.161.0-patch3 shreyassanthu77/oxc-parser-zig

TAG="${1:?missing tag (e.g. v0.161.0)}"
REPO="${2:-shreyassanthu77/oxc-static}"
VERSION="${TAG#v}"

TARGETS=(
    "x86_64-linux:x86_64_linux"
    "aarch64-linux:aarch64_linux"
    "riscv64-linux:riscv64_linux"
    "arm-linux:arm_linux"
    "x86-linux:x86_linux"
    "x86_64-macos:x86_64_macos"
    "aarch64-macos:aarch64_macos"
    "x86_64-windows:x86_64_windows"
    "aarch64-windows:aarch64_windows"
    "x86-windows:x86_windows"
    "wasm32:wasm32"
)

PACKAGES=(
    "oxc_parser"
    "oxc_semantic"
)

cat << EOF > build.zig.zon
.{
    .name = .oxc_static,
    .version = "${VERSION}",
    .minimum_zig_version = "0.17.1",
    .fingerprint = 0x32e6e1c6b23c6e03,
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
