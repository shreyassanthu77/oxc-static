#!/usr/bin/env python3
"""Mark all defined WebAssembly object symbols not in the keep list as local."""
import sys


def read_uleb(data: bytes, pos: int) -> tuple[int, int]:
    val, shift = 0, 0
    while True:
        b = data[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if not (b & 0x80):
            return val, pos
        shift += 7


def localize_wasm(path: str, keep: set[str]) -> None:
    data = bytearray(open(path, "rb").read())
    assert data[:8] == b"\x00asm\x01\x00\x00\x00", f"Not a wasm object: {path}"
    pos = 8
    while pos < len(data):
        sec_id = data[pos]
        pos += 1
        sec_len, pos = read_uleb(data, pos)
        sec_end = pos + sec_len
        if sec_id == 0:
            name_len, p = read_uleb(data, pos)
            name = data[p : p + name_len].decode("utf-8", "replace")
            p += name_len
            if name == "linking":
                ver, p = read_uleb(data, p)
                assert ver == 2, f"Unsupported wasm linking version: {ver}"
                while p < sec_end:
                    sub_id = data[p]
                    p += 1
                    sub_len, p = read_uleb(data, p)
                    sub_end = p + sub_len
                    if sub_id == 8:  # WASM_SYMBOL_TABLE
                        count, q = read_uleb(data, p)
                        for _ in range(count):
                            kind = data[q]
                            q += 1
                            flags_pos = q
                            flags, q = read_uleb(data, q)
                            is_undef = bool(flags & 0x10)
                            is_explicit_name = bool(flags & 0x40)
                            sym_name = None
                            if kind in (0, 2, 4, 5):  # FUNCTION, GLOBAL, EVENT, TABLE
                                _idx, q = read_uleb(data, q)
                                if not is_undef or is_explicit_name:
                                    nlen, q = read_uleb(data, q)
                                    sym_name = data[q : q + nlen].decode("utf-8", "replace")
                                    q += nlen
                            elif kind == 1:  # DATA
                                nlen, q = read_uleb(data, q)
                                sym_name = data[q : q + nlen].decode("utf-8", "replace")
                                q += nlen
                                if not is_undef:
                                    _seg, q = read_uleb(data, q)
                                    _off, q = read_uleb(data, q)
                                    _sz, q = read_uleb(data, q)
                            elif kind == 3:  # SECTION
                                _sec, q = read_uleb(data, q)
                            if not is_undef and sym_name is not None and sym_name not in keep:
                                assert flags < 0x80 and (flags | 0x02) < 0x80
                                data[flags_pos] = (flags & ~0x01) | 0x02  # clear WEAK, set LOCAL
                    p = sub_end
        pos = sec_end
    with open(path, "wb") as f:
        f.write(data)


if __name__ == "__main__":
    localize_wasm(sys.argv[1], set(sys.argv[2:]))
