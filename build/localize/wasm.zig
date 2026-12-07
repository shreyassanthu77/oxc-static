const std = @import("std");

const wasm_magic = "\x00asm\x01\x00\x00\x00";
const wasm_symtab_subsection = 8;

const sym_binding_weak: u64 = 0x01;
const sym_binding_local: u64 = 0x02;
const sym_undefined: u64 = 0x10;
const sym_explicit_name: u64 = 0x40;

/// Marks all defined WebAssembly object symbols not in `keep` as local.
pub fn localize(data: []u8, keep: []const []const u8) !void {
    if (data.len < 8 or !std.mem.eql(u8, data[0..8], wasm_magic)) {
        return error.InvalidWasm;
    }

    var pos: usize = 8;
    while (pos < data.len) {
        const sec_id = data[pos];
        pos += 1;
        const sec_len: usize = @intCast(try readUleb(data, &pos));
        const sec_end = std.math.add(usize, pos, sec_len) catch return error.InvalidWasm;
        if (sec_end > data.len) return error.InvalidWasm;

        if (sec_id == 0) {
            var p = pos;
            const name_len: usize = @intCast(try readUleb(data, &p));
            if (p + name_len > sec_end) return error.InvalidWasm;
            const name = data[p .. p + name_len];
            p += name_len;

            if (std.mem.eql(u8, name, "linking")) {
                const ver = try readUleb(data, &p);
                if (ver != 2) return error.UnsupportedWasmLinkingVersion;

                while (p < sec_end) {
                    const sub_id = data[p];
                    p += 1;
                    const sub_len: usize = @intCast(try readUleb(data, &p));
                    const sub_end = std.math.add(usize, p, sub_len) catch return error.InvalidWasm;
                    if (sub_end > sec_end) return error.InvalidWasm;

                    if (sub_id == wasm_symtab_subsection) {
                        try localizeSymtab(data, p, sub_end, keep);
                    }
                    p = sub_end;
                }
            }
        }
        pos = sec_end;
    }
}

fn localizeSymtab(data: []u8, start: usize, end: usize, keep: []const []const u8) !void {
    var q = start;
    const count = try readUleb(data, &q);
    for (0..@as(usize, @intCast(count))) |_| {
        if (q >= end) return error.InvalidWasm;
        const kind = data[q];
        q += 1;

        const flags_pos = q;
        const flags = try readUleb(data, &q);
        const is_undef = (flags & sym_undefined) != 0;
        const is_explicit_name = (flags & sym_explicit_name) != 0;

        var sym_name: ?[]const u8 = null;
        switch (kind) {
            0, 2, 4, 5 => { // FUNCTION, GLOBAL, EVENT, TABLE
                _ = try readUleb(data, &q);
                if (!is_undef or is_explicit_name) {
                    const nlen: usize = @intCast(try readUleb(data, &q));
                    if (q + nlen > end) return error.InvalidWasm;
                    sym_name = data[q .. q + nlen];
                    q += nlen;
                }
            },
            1 => { // DATA
                const nlen: usize = @intCast(try readUleb(data, &q));
                if (q + nlen > end) return error.InvalidWasm;
                sym_name = data[q .. q + nlen];
                q += nlen;
                if (!is_undef) {
                    _ = try readUleb(data, &q); // segment
                    _ = try readUleb(data, &q); // offset
                    _ = try readUleb(data, &q); // size
                }
            },
            3 => { // SECTION
                _ = try readUleb(data, &q);
            },
            else => return error.InvalidWasm,
        }

        if (!is_undef) {
            if (sym_name) |sname| {
                if (!contains(keep, sname)) {
                    if (flags >= 0x80 or (flags | sym_binding_local) >= 0x80) {
                        return error.WasmFlagsMultiByte;
                    }
                    data[flags_pos] = @intCast((flags & ~sym_binding_weak) | sym_binding_local);
                }
            }
        }
    }
}

fn readUleb(data: []const u8, pos: *usize) !u64 {
    var val: u64 = 0;
    var shift: u6 = 0;
    while (true) {
        if (pos.* >= data.len) return error.InvalidWasm;
        const b = data[pos.*];
        pos.* += 1;
        val |= @as(u64, b & 0x7F) << shift;
        if ((b & 0x80) == 0) return val;
        if (shift >= 63) return error.InvalidWasm;
        shift += 7;
    }
}

fn contains(list: []const []const u8, needle: []const u8) bool {
    for (list) |item| {
        if (std.mem.eql(u8, item, needle)) return true;
    }
    return false;
}

test "localize WASM linking symbol table" {
    var buf: std.ArrayList(u8) = .empty;
    defer buf.deinit(std.testing.allocator);

    // Build linking subsection 8 with 3 symbols:
    // 0: FUNCTION "oxc_parse" (flags=0x00) -> kept
    // 1: FUNCTION "helper"    (flags=0x01 WEAK) -> localized (0x02)
    // 2: FUNCTION "oxc_alloc" (flags=0x10 UNDEF) -> untouched (0x10)
    const symtab = [_]u8{
        3, // count
        0, 0x00, 0, 9, 'o', 'x', 'c', '_', 'p', 'a', 'r', 's', 'e',
        0, 0x01, 1, 6, 'h', 'e', 'l', 'p', 'e', 'r',
        0, 0x10, 2,
    };

    const custom_payload_len: u8 = 1 + 7 + 1 + 2 + symtab.len;
    try buf.appendSlice(std.testing.allocator, wasm_magic);
    try buf.appendSlice(std.testing.allocator, &.{ 0, custom_payload_len }); // custom section
    try buf.appendSlice(std.testing.allocator, &.{ 7, 'l', 'i', 'n', 'k', 'i', 'n', 'g' });
    try buf.append(std.testing.allocator, 2); // linking version 2
    try buf.appendSlice(std.testing.allocator, &.{ wasm_symtab_subsection, symtab.len });
    const symtab_start = buf.items.len;
    try buf.appendSlice(std.testing.allocator, &symtab);

    try localize(buf.items, &.{"oxc_parse"});

    try std.testing.expectEqual(@as(u8, 0x00), buf.items[symtab_start + 2]); // kept
    try std.testing.expectEqual(@as(u8, 0x02), buf.items[symtab_start + 15]); // localized, WEAK cleared
    try std.testing.expectEqual(@as(u8, 0x10), buf.items[symtab_start + 25]); // undef untouched
}
