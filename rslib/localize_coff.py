#!/usr/bin/env python3
"""Mark non-exported, non-COMDAT defined COFF symbols as STATIC (local)."""
import struct
import sys


def localize_coff(path: str, keep: set[str]) -> None:
    data = bytearray(open(path, "rb").read())
    _machine, _nsecs, _ts, symtab_off, nsyms, _opt, _chars = struct.unpack_from("<HHIIIHH", data, 0)
    strtab_off = symtab_off + nsyms * 18

    i = 0
    while i < nsyms:
        off = symtab_off + i * 18
        name_bytes = data[off : off + 8]
        _val, sec_num, _ty, storage_class, naux = struct.unpack_from("<IhHBB", data, off + 8)
        if name_bytes[:4] == b"\x00\x00\x00\x00":
            str_off = struct.unpack_from("<I", name_bytes, 4)[0]
            end = data.index(0, strtab_off + str_off)
            name = data[strtab_off + str_off : end].decode("utf-8", "replace")
        else:
            name = name_bytes.rstrip(b"\x00").decode("utf-8", "replace")

        if (
            sec_num > 0
            and storage_class == 2  # IMAGE_SYM_CLASS_EXTERNAL
            and name not in keep
            and not name.startswith(("__real@", "__xmm@", "__ymm@", "__zmm@"))
        ):
            data[off + 16] = 3  # IMAGE_SYM_CLASS_STATIC

        i += 1 + naux

    with open(path, "wb") as f:
        f.write(data)


if __name__ == "__main__":
    localize_coff(sys.argv[1], set(sys.argv[2:]))
