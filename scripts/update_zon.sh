#!/usr/bin/env bash
set -euo pipefail

# Usage: ./scripts/update_zon.sh <tag> <repo>
# Example: ./scripts/update_zon.sh v0.161.0 shreyassanthu77/oxc-parser-zig

TAG="${1:?missing tag (e.g. v0.161.0)}"
REPO="${2:-shreyassanthu77/oxc-parser-zig}"
VERSION="${TAG#v}"

TARGETS=(
    "x86_64-linux:oxc_parser_x86_64_linux"
    "aarch64-linux:oxc_parser_aarch64_linux"
    "x86_64-macos:oxc_parser_x86_64_macos"
    "aarch64-macos:oxc_parser_aarch64_macos"
    "x86_64-windows:oxc_parser_x86_64_windows"
    "aarch64-windows:oxc_parser_aarch64_windows"
)

cat << EOF > build.zig.zon
.{
    .name = .oxc_parser_zig,
    .version = "${VERSION}",
    .minimum_zig_version = "0.17.1",
    .fingerprint = 0xa7e1cdeee655935c,
    .dependencies = .{
EOF

for entry in "${TARGETS[@]}"; do
    target="${entry%%:*}"
    dep_name="${entry##*:}"
    url="https://github.com/${REPO}/releases/download/${TAG}/oxc_parser-${target}.tar.gz"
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

cat << 'EOF' >> build.zig.zon
    },
    .paths = .{
        "build.zig",
        "build.zig.zon",
        "src",
        "LICENSE",
        "THIRD_PARTY_LICENSES",
        "README.md",
    },
}
EOF

echo "Updated build.zig.zon for ${TAG}"
