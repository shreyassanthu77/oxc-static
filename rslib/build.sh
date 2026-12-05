#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

ALL_TARGETS=(
    "x86_64-linux"
    "aarch64-linux"
    "x86_64-macos"
    "aarch64-macos"
    "x86_64-windows"
    "aarch64-windows"
)

rust_triple_for() {
    case "$1" in
        x86_64-linux)    echo "x86_64-unknown-linux-gnu" ;;
        aarch64-linux)   echo "aarch64-unknown-linux-gnu" ;;
        x86_64-macos)    echo "x86_64-apple-darwin" ;;
        aarch64-macos)   echo "aarch64-apple-darwin" ;;
        x86_64-windows)  echo "x86_64-pc-windows-msvc" ;;
        aarch64-windows) echo "aarch64-pc-windows-msvc" ;;
        *) echo "Unsupported target: $1" >&2; exit 1 ;;
    esac
}

build_one() {
    local zig_target="$1"
    local rust_triple
    rust_triple="$(rust_triple_for "$zig_target")"

    echo "==> Building ${zig_target} (${rust_triple})"

    local rustflags="-Zunstable-options -Cpanic=immediate-abort"
    if [[ "$zig_target" == x86_64-* ]]; then
        rustflags="${rustflags} -Ctarget-feature=+sse4.1"
    fi
    if [[ "$zig_target" != *-windows ]]; then
        rustflags="${rustflags} -Cforce-unwind-tables=no"
    fi

    RUSTFLAGS="${rustflags}" \
        cargo +nightly build --release \
        -Z build-std=std,panic_abort \
        --target "${rust_triple}"

    local out_dir="target/${rust_triple}/release"
    local raw_archive
    if [[ "$zig_target" == *-windows ]]; then
        raw_archive="${out_dir}/oxc_parser_zig.lib"
    else
        raw_archive="${out_dir}/liboxc_parser_zig.a"
    fi

    local tmp_dir
    tmp_dir="$(mktemp -d)"
    trap 'rm -rf "${tmp_dir}"' RETURN

    local obj
    obj="$(llvm-ar t "${raw_archive}" | grep '^oxc_parser_zig')"

    local final_obj="${tmp_dir}/oxc_parser.o"
    case "$zig_target" in
        *-linux)
            (cd "${tmp_dir}" && llvm-ar x "${OLDPWD}/${raw_archive}" "${obj}")
            llvm-objcopy \
                --keep-global-symbol=oxc_parse \
                --keep-global-symbol=oxc_free \
                "${tmp_dir}/${obj}" "${tmp_dir}/localized.o"
            ld.lld -r --gc-sections \
                -u oxc_parse -u oxc_free \
                -o "${final_obj}" "${tmp_dir}/localized.o"
            llvm-strip --strip-unneeded "${final_obj}"
            ;;
        *-macos)
            (cd "${tmp_dir}" && llvm-ar x "${OLDPWD}/${raw_archive}" "${obj}")
            llvm-objcopy \
                --keep-global-symbol=_oxc_parse \
                --keep-global-symbol=_oxc_free \
                "${tmp_dir}/${obj}" "${final_obj}"
            ;;
        *-windows)
            (cd "${tmp_dir}" && llvm-ar x "${OLDPWD}/${raw_archive}" "${obj}")
            cp "${tmp_dir}/${obj}" "${final_obj}"
            ;;
    esac

    mkdir -p ../dist "${tmp_dir}/pkg"
    llvm-ar rcs "${tmp_dir}/pkg/liboxc_parser.a" "${final_obj}"
    cp ../LICENSE ../THIRD_PARTY_LICENSES "${tmp_dir}/pkg/"
    if [[ -f ../include/oxc_parser.h ]]; then
        cp ../include/oxc_parser.h "${tmp_dir}/pkg/"
    fi

    local tarball="../dist/oxc_parser-${zig_target}.tar.gz"
    tar -czf "${tarball}" -C "${tmp_dir}/pkg" .
    echo "    Packaged ${tarball} ($(du -h "${tarball}" | cut -f1))"

    # Also copy host linux archive to target/liboxc_parser_bare.a for local dev
    if [[ "$zig_target" == "x86_64-linux" ]]; then
        cp "${tmp_dir}/pkg/liboxc_parser.a" target/liboxc_parser_bare.a
    fi
}

if [[ "${1:-}" == "--all" ]]; then
    for t in "${ALL_TARGETS[@]}"; do
        build_one "$t"
    done
else
    build_one "${1:-x86_64-linux}"
fi
