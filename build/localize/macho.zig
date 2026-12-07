const std = @import("std");
const macho = std.macho;

/// Marks all defined external 64-bit Mach-O symbols not in `keep` (matching `_<sym>`)
/// as local, reorders the symbol table into [local, extdef, undef], updates LC_DYSYMTAB,
/// and remaps external relocation symbol indices.
pub fn localize(allocator: std.mem.Allocator, data: []u8, keep: []const []const u8) !void {
    if (data.len < @sizeOf(macho.mach_header_64)) return error.InvalidMachO;
    const hdr = readStruct(macho.mach_header_64, data, 0);
    if (hdr.magic != macho.MH_MAGIC_64) return error.InvalidMachO;

    var symtab_cmd: ?macho.symtab_command = null;
    var dysymtab_off: ?usize = null;

    var cmd_off: usize = @sizeOf(macho.mach_header_64);
    for (0..hdr.ncmds) |_| {
        if (cmd_off + @sizeOf(macho.load_command) > data.len) return error.InvalidMachO;
        const lc = readStruct(macho.load_command, data, cmd_off);
        if (lc.cmdsize < @sizeOf(macho.load_command) or cmd_off + lc.cmdsize > data.len) {
            return error.InvalidMachO;
        }
        switch (lc.cmd) {
            .SYMTAB => symtab_cmd = readStruct(macho.symtab_command, data, cmd_off),
            .DYSYMTAB => dysymtab_off = cmd_off,
            else => {},
        }
        cmd_off += lc.cmdsize;
    }

    const st = symtab_cmd orelse return;
    const nsyms: usize = st.nsyms;
    if (nsyms == 0) return;

    const symoff: usize = st.symoff;
    const stroff: usize = st.stroff;
    const strsize: usize = st.strsize;
    if (symoff + nsyms * @sizeOf(macho.nlist_64) > data.len) return error.InvalidMachO;
    if (stroff + strsize > data.len) return error.InvalidMachO;
    const strtab = data[stroff .. stroff + strsize];

    const syms = try allocator.alloc(macho.nlist_64, nsyms);
    defer allocator.free(syms);
    for (0..nsyms) |i| {
        syms[i] = readStruct(macho.nlist_64, data, symoff + i * @sizeOf(macho.nlist_64));
    }

    // Clear ext (and pext) on defined external symbols not in keep list.
    for (syms) |*sym| {
        if (sym.n_type.bits.is_stab != 0) continue;
        if (!sym.n_type.bits.ext) continue;
        if (sym.n_type.bits.type == .undf) continue;

        const name = cstrAt(strtab, sym.n_strx) orelse return error.InvalidMachO;
        if (!shouldKeep(name, keep)) {
            sym.n_type.bits.ext = false;
            sym.n_type.bits.pext = false;
        }
    }

    // Partition symbols into [local, extdef, undef] as required by LC_DYSYMTAB.
    const old_to_new = try allocator.alloc(u32, nsyms);
    defer allocator.free(old_to_new);
    const new_syms = try allocator.alloc(macho.nlist_64, nsyms);
    defer allocator.free(new_syms);

    var next_idx: u32 = 0;

    // 1. Local symbols (stab or non-external)
    const ilocalsym = next_idx;
    for (syms, 0..) |sym, i| {
        if (symbolBucket(sym) == .local) {
            old_to_new[i] = next_idx;
            new_syms[next_idx] = sym;
            next_idx += 1;
        }
    }
    const nlocalsym = next_idx - ilocalsym;

    // 2. External defined symbols
    const iextdefsym = next_idx;
    for (syms, 0..) |sym, i| {
        if (symbolBucket(sym) == .extdef) {
            old_to_new[i] = next_idx;
            new_syms[next_idx] = sym;
            next_idx += 1;
        }
    }
    const nextdefsym = next_idx - iextdefsym;

    // 3. Undefined external symbols
    const iundefsym = next_idx;
    for (syms, 0..) |sym, i| {
        if (symbolBucket(sym) == .undef) {
            old_to_new[i] = next_idx;
            new_syms[next_idx] = sym;
            next_idx += 1;
        }
    }
    const nundefsym = next_idx - iundefsym;

    // Write reordered symbol table.
    for (0..nsyms) |i| {
        writeStruct(macho.nlist_64, data, symoff + i * @sizeOf(macho.nlist_64), new_syms[i]);
    }

    // Update LC_DYSYMTAB counts/offsets if present.
    if (dysymtab_off) |off| {
        var dst = readStruct(macho.dysymtab_command, data, off);
        dst.ilocalsym = ilocalsym;
        dst.nlocalsym = nlocalsym;
        dst.iextdefsym = iextdefsym;
        dst.nextdefsym = nextdefsym;
        dst.iundefsym = iundefsym;
        dst.nundefsym = nundefsym;
        writeStruct(macho.dysymtab_command, data, off, dst);
    }

    // Remap r_symbolnum in all external relocations across all LC_SEGMENT_64 sections.
    cmd_off = @sizeOf(macho.mach_header_64);
    for (0..hdr.ncmds) |_| {
        const lc = readStruct(macho.load_command, data, cmd_off);
        if (lc.cmd == .SEGMENT_64) {
            const seg = readStruct(macho.segment_command_64, data, cmd_off);
            var sec_off = cmd_off + @sizeOf(macho.segment_command_64);
            for (0..seg.nsects) |_| {
                const sec = readStruct(macho.section_64, data, sec_off);
                if (sec.nreloc > 0) {
                    const rel_off: usize = sec.reloff;
                    const rel_count: usize = sec.nreloc;
                    if (rel_off + rel_count * @sizeOf(macho.relocation_info) > data.len) {
                        return error.InvalidMachO;
                    }
                    for (0..rel_count) |r_idx| {
                        const pos = rel_off + r_idx * @sizeOf(macho.relocation_info);
                        var rel = readStruct(macho.relocation_info, data, pos);
                        if (rel.r_extern == 1) {
                            rel.r_symbolnum = @intCast(old_to_new[rel.r_symbolnum]);
                            writeStruct(macho.relocation_info, data, pos, rel);
                        }
                    }
                }
                sec_off += @sizeOf(macho.section_64);
            }
        }
        cmd_off += lc.cmdsize;
    }
}

const Bucket = enum { local, extdef, undef };

fn symbolBucket(sym: macho.nlist_64) Bucket {
    if (sym.n_type.bits.is_stab != 0 or !sym.n_type.bits.ext) {
        return .local;
    }
    if (sym.n_type.bits.type == .undf) {
        return .undef;
    }
    return .extdef;
}

fn shouldKeep(name: []const u8, keep: []const []const u8) bool {
    for (keep) |k| {
        if (name.len == k.len + 1 and name[0] == '_' and std.mem.eql(u8, name[1..], k)) return true;
    }
    return false;
}

fn readStruct(comptime T: type, data: []const u8, off: usize) T {
    return std.mem.bytesToValue(T, data[off..][0..@sizeOf(T)]);
}

fn writeStruct(comptime T: type, data: []u8, off: usize, val: T) void {
    @memcpy(data[off..][0..@sizeOf(T)], std.mem.asBytes(&val));
}

fn cstrAt(table: []const u8, offset: usize) ?[]const u8 {
    if (offset >= table.len) return null;
    const end = std.mem.findScalarPos(u8, table, offset, 0) orelse return null;
    return table[offset..end];
}

test "localize Mach-O 64-bit symbols and remap relocations" {
    const strtab_bytes = "\x00_oxc_parse\x00_helper\x00_oxc_alloc\x00";
    const seg_cmd_size = @sizeOf(macho.segment_command_64) + @sizeOf(macho.section_64);
    const cmds_size = seg_cmd_size + @sizeOf(macho.symtab_command) + @sizeOf(macho.dysymtab_command);
    const rel_off: usize = @sizeOf(macho.mach_header_64) + cmds_size;
    const sym_off: usize = rel_off + @sizeOf(macho.relocation_info);
    const str_off: usize = sym_off + 3 * @sizeOf(macho.nlist_64);
    const total_size: usize = str_off + strtab_bytes.len;

    const data = try std.testing.allocator.alloc(u8, total_size);
    defer std.testing.allocator.free(data);
    @memset(data, 0);

    var hdr: macho.mach_header_64 = std.mem.zeroes(macho.mach_header_64);
    hdr.magic = macho.MH_MAGIC_64;
    hdr.ncmds = 3;
    hdr.sizeofcmds = cmds_size;
    writeStruct(macho.mach_header_64, data, 0, hdr);

    // LC_SEGMENT_64 with 1 section referencing 1 relocation
    var off: usize = @sizeOf(macho.mach_header_64);
    var seg: macho.segment_command_64 = std.mem.zeroes(macho.segment_command_64);
    seg.cmd = .SEGMENT_64;
    seg.cmdsize = seg_cmd_size;
    seg.nsects = 1;
    writeStruct(macho.segment_command_64, data, off, seg);

    var sec: macho.section_64 = std.mem.zeroes(macho.section_64);
    sec.reloff = @intCast(rel_off);
    sec.nreloc = 1;
    writeStruct(macho.section_64, data, off + @sizeOf(macho.segment_command_64), sec);
    off += seg_cmd_size;

    // LC_SYMTAB
    var st: macho.symtab_command = std.mem.zeroes(macho.symtab_command);
    st.cmd = .SYMTAB;
    st.cmdsize = @sizeOf(macho.symtab_command);
    st.symoff = @intCast(sym_off);
    st.nsyms = 3;
    st.stroff = @intCast(str_off);
    st.strsize = strtab_bytes.len;
    writeStruct(macho.symtab_command, data, off, st);
    off += @sizeOf(macho.symtab_command);

    // LC_DYSYMTAB
    const dysym_off = off;
    var dst: macho.dysymtab_command = std.mem.zeroes(macho.dysymtab_command);
    dst.cmd = .DYSYMTAB;
    dst.cmdsize = @sizeOf(macho.dysymtab_command);
    dst.iextdefsym = 0;
    dst.nextdefsym = 2;
    dst.iundefsym = 2;
    dst.nundefsym = 1;
    writeStruct(macho.dysymtab_command, data, dysym_off, dst);

    // Relocation referencing old sym 0 ("_oxc_parse")
    const rel: macho.relocation_info = .{
        .r_address = 0,
        .r_symbolnum = 0,
        .r_pcrel = 1,
        .r_length = 2,
        .r_extern = 1,
        .r_type = 0,
    };
    writeStruct(macho.relocation_info, data, rel_off, rel);

    // Sym 0: "_oxc_parse" (N_SECT | N_EXT) -> stays extdef (moves to index 1)
    // Sym 1: "_helper"    (N_SECT | N_EXT) -> localized (moves to index 0)
    // Sym 2: "_oxc_alloc" (N_UNDF | N_EXT) -> stays undef (index 2)
    const syms = [3]macho.nlist_64{
        .{ .n_strx = 1, .n_type = .{ .bits = .{ .ext = true, .type = .sect, .pext = false, .is_stab = 0 } }, .n_sect = 1, .n_desc = @bitCast(@as(u16, 0)), .n_value = 0 },
        .{ .n_strx = 12, .n_type = .{ .bits = .{ .ext = true, .type = .sect, .pext = false, .is_stab = 0 } }, .n_sect = 1, .n_desc = @bitCast(@as(u16, 0)), .n_value = 0 },
        .{ .n_strx = 20, .n_type = .{ .bits = .{ .ext = true, .type = .undf, .pext = false, .is_stab = 0 } }, .n_sect = 0, .n_desc = @bitCast(@as(u16, 0)), .n_value = 0 },
    };
    for (syms, 0..) |s, i| writeStruct(macho.nlist_64, data, sym_off + i * @sizeOf(macho.nlist_64), s);
    @memcpy(data[str_off .. str_off + strtab_bytes.len], strtab_bytes);

    try localize(std.testing.allocator, data, &.{"oxc_parse"});

    const updated_dst = readStruct(macho.dysymtab_command, data, dysym_off);
    try std.testing.expectEqual(@as(u32, 0), updated_dst.ilocalsym);
    try std.testing.expectEqual(@as(u32, 1), updated_dst.nlocalsym);
    try std.testing.expectEqual(@as(u32, 1), updated_dst.iextdefsym);
    try std.testing.expectEqual(@as(u32, 1), updated_dst.nextdefsym);
    try std.testing.expectEqual(@as(u32, 2), updated_dst.iundefsym);
    try std.testing.expectEqual(@as(u32, 1), updated_dst.nundefsym);

    const s0 = readStruct(macho.nlist_64, data, sym_off);
    const s1 = readStruct(macho.nlist_64, data, sym_off + @sizeOf(macho.nlist_64));
    try std.testing.expectEqual(@as(u32, 12), s0.n_strx);
    try std.testing.expect(!s0.n_type.bits.ext);
    try std.testing.expectEqual(@as(u32, 1), s1.n_strx);
    try std.testing.expect(s1.n_type.bits.ext);

    const updated_rel = readStruct(macho.relocation_info, data, rel_off);
    try std.testing.expectEqual(@as(u24, 1), updated_rel.r_symbolnum);
}
