#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

ALL_TARGETS=(
    "x86_64-linux"
    "aarch64-linux"
    "riscv64-linux"
    "arm-linux"
    "x86-linux"
    "x86_64-macos"
    "aarch64-macos"
    "x86_64-windows"
    "aarch64-windows"
    "x86-windows"
    "wasm32"
)

rust_triple_for() {
    case "$1" in
        x86_64-linux)    echo "x86_64-unknown-linux-gnu" ;;
        aarch64-linux)   echo "aarch64-unknown-linux-gnu" ;;
        riscv64-linux)   echo "riscv64gc-unknown-linux-gnu" ;;
        arm-linux)       echo "armv7-unknown-linux-gnueabihf" ;;
        x86-linux)       echo "i686-unknown-linux-gnu" ;;
        x86_64-macos)    echo "x86_64-apple-darwin" ;;
        aarch64-macos)   echo "aarch64-apple-darwin" ;;
        x86_64-windows)  echo "x86_64-pc-windows-msvc" ;;
        aarch64-windows) echo "aarch64-pc-windows-msvc" ;;
        x86-windows)     echo "i686-pc-windows-msvc" ;;
        wasm32)          echo "wasm32-unknown-unknown" ;;
        *) echo "Unsupported target: $1" >&2; exit 1 ;;
    esac
}

package_crate() {
    local crate_name="$1"    # "oxc_parser_zig" or "oxc_semantic_zig"
    local pkg_prefix="$2"    # "oxc_parser" or "oxc_semantic"
    local header_file="$3"   # "oxc_parser.h" or "oxc_semantic.h"
    local zig_target="$4"
    local rust_triple="$5"
    shift 5
    local exports=("$@")

    local out_dir="target/${rust_triple}/release"
    local raw_archive
    if [[ "$zig_target" == *-windows ]]; then
        raw_archive="${out_dir}/${crate_name}.lib"
    else
        raw_archive="${out_dir}/lib${crate_name}.a"
    fi

    local tmp_dir
    tmp_dir="$(mktemp -d)"

    local obj
    obj="$(llvm-ar t "${raw_archive}" | grep "^${crate_name}")"
    (cd "${tmp_dir}" && llvm-ar x "${OLDPWD}/${raw_archive}" "${obj}")

    local final_obj="${tmp_dir}/${pkg_prefix}.o"
    local objcopy_args=()
    local lld_args=()
    for sym in "${exports[@]}"; do
        if [[ "$zig_target" == *-macos ]]; then
            objcopy_args+=(--keep-global-symbol="_${sym}")
        else
            objcopy_args+=(--keep-global-symbol="${sym}")
            lld_args+=(-u "${sym}")
        fi
    done

    case "$zig_target" in
        *-linux)
            llvm-objcopy "${objcopy_args[@]}" "${tmp_dir}/${obj}" "${tmp_dir}/localized.o"
            ld.lld -r --gc-sections "${lld_args[@]}" -o "${final_obj}" "${tmp_dir}/localized.o"
            llvm-strip --strip-unneeded "${final_obj}"
            ;;
        *-macos)
            llvm-objcopy "${objcopy_args[@]}" "${tmp_dir}/${obj}" "${final_obj}"
            ;;
        *-windows)
            cp "${tmp_dir}/${obj}" "${final_obj}"
            local coff_keep=()
            for sym in "${exports[@]}"; do
                coff_keep+=("${sym}" "_${sym}")
            done
            python3 ./localize_coff.py "${final_obj}" "${coff_keep[@]}"
            ;;
        wasm32)
            cp "${tmp_dir}/${obj}" "${final_obj}"
            python3 ./localize_wasm.py "${final_obj}" "${exports[@]}"
            ;;
    esac

    mkdir -p ../dist "${tmp_dir}/pkg"
    llvm-ar rcs "${tmp_dir}/pkg/lib${pkg_prefix}.a" "${final_obj}"
    cp ../LICENSE ../THIRD_PARTY_LICENSES "${tmp_dir}/pkg/"
    if [[ -f "../include/${header_file}" ]]; then
        cp "../include/${header_file}" "${tmp_dir}/pkg/"
    fi

    local tarball="../dist/${pkg_prefix}-${zig_target}.tar.gz"
    tar -czf "${tarball}" -C "${tmp_dir}/pkg" .
    echo "    Packaged ${tarball} ($(du -h "${tarball}" | cut -f1))"

    if [[ "$zig_target" == "x86_64-linux" ]]; then
        cp "${tmp_dir}/pkg/lib${pkg_prefix}.a" "target/lib${pkg_prefix}_bare.a"
    fi
    rm -rf "${tmp_dir}"
}

build_one() {
    local zig_target="$1"
    local rust_triple
    rust_triple="$(rust_triple_for "$zig_target")"

    echo "==> Building oxc_parser + oxc_semantic for ${zig_target} (${rust_triple})"

    local rustflags="-Zunstable-options -Cpanic=immediate-abort"
    if [[ "$zig_target" == x86_64-* || "$zig_target" == x86-* ]]; then
        rustflags="${rustflags} -Ctarget-feature=+sse4.1"
    fi
    if [[ "$zig_target" != *-windows && "$zig_target" != wasm32 ]]; then
        rustflags="${rustflags} -Cforce-unwind-tables=no"
    fi

    RUSTFLAGS="${rustflags}" \
        cargo +nightly build --release \
        -p oxc_parser_zig -p oxc_semantic_zig \
        -Z build-std=std,panic_abort \
        --target "${rust_triple}"

    package_crate "oxc_parser_zig" "oxc_parser" "oxc_parser.h" "$zig_target" "$rust_triple" \
        oxc_parse oxc_parse_expression oxc_free
    package_crate "oxc_semantic_zig" "oxc_semantic" "oxc_semantic.h" "$zig_target" "$rust_triple" \
        oxc_semantic_analyze
}

if [[ "${1:-}" == "--all" ]]; then
    for t in "${ALL_TARGETS[@]}"; do
        build_one "$t"
    done
else
    build_one "${1:-x86_64-linux}"
fi
