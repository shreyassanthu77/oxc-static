const std = @import("std");
const elf = std.elf;

/// Marks all defined global/weak ELF symbols not in `keep` as STB_LOCAL,
/// reorders `.symtab` so all local symbols precede non-locals (updating `sh_info`),
/// and remaps symbol indices in REL, RELA, GROUP, and SYMTAB_SHNDX sections.
pub fn localize(allocator: std.mem.Allocator, data: []u8, keep: []const []const u8) !void {
    if (data.len < elf.EI_NIDENT) return error.InvalidElf;
    if (!std.mem.eql(u8, data[0..4], elf.MAGIC)) return error.InvalidElf;
    if (data[elf.EI_DATA] != elf.ELFDATA2LSB) return error.UnsupportedElfEndianness;

    switch (data[elf.EI_CLASS]) {
        elf.ELFCLASS64 => try localizeClass(
            elf.Elf64_Ehdr,
            elf.Elf64_Shdr,
            elf.Elf64_Sym,
            elf.Elf64_Rel,
            elf.Elf64_Rela,
            true,
            allocator,
            data,
            keep,
        ),
        elf.ELFCLASS32 => try localizeClass(
            elf.Elf32_Ehdr,
            elf.Elf32_Shdr,
            elf.Elf32_Sym,
            elf.Elf32_Rel,
            elf.Elf32_Rela,
            false,
            allocator,
            data,
            keep,
        ),
        else => return error.InvalidElf,
    }
}

fn localizeClass(
    comptime Ehdr: type,
    comptime Shdr: type,
    comptime Sym: type,
    comptime Rel: type,
    comptime Rela: type,
    comptime is_64: bool,
    allocator: std.mem.Allocator,
    data: []u8,
    keep: []const []const u8,
) !void {
    if (data.len < @sizeOf(Ehdr)) return error.InvalidElf;
    const ehdr = readStruct(Ehdr, data, 0);
    if (ehdr.e_shoff == 0) return;

    const shoff: usize = @intCast(ehdr.e_shoff);
    const shentsize: usize = ehdr.e_shentsize;
    if (shentsize < @sizeOf(Shdr)) return error.InvalidElf;

    var shnum: usize = ehdr.e_shnum;
    if (shnum == 0) {
        if (shoff + @sizeOf(Shdr) > data.len) return error.InvalidElf;
        const shdr0 = readStruct(Shdr, data, shoff);
        shnum = @intCast(shdr0.sh_size);
    }
    if (shoff + shnum * shentsize > data.len) return error.InvalidElf;

    // Locate SHT_SYMTAB and optional SHT_SYMTAB_SHNDX.
    var symtab_idx: ?usize = null;
    for (0..shnum) |i| {
        const shdr = readStruct(Shdr, data, shoff + i * shentsize);
        if (shdr.sh_type == elf.SHT_SYMTAB) {
            symtab_idx = i;
            break;
        }
    }
    const st_idx = symtab_idx orelse return;
    var symtab_shdr = readStruct(Shdr, data, shoff + st_idx * shentsize);
    if (symtab_shdr.sh_link >= shnum) return error.InvalidElf;

    const strtab_shdr = readStruct(Shdr, data, shoff + @as(usize, symtab_shdr.sh_link) * shentsize);
    const strtab_off: usize = @intCast(strtab_shdr.sh_offset);
    const strtab_size: usize = @intCast(strtab_shdr.sh_size);
    if (strtab_off + strtab_size > data.len) return error.InvalidElf;
    const strtab = data[strtab_off .. strtab_off + strtab_size];

    var shndx_tab_off: ?usize = null;
    for (0..shnum) |i| {
        const shdr = readStruct(Shdr, data, shoff + i * shentsize);
        if (shdr.sh_type == elf.SHT_SYMTAB_SHNDX and shdr.sh_link == st_idx) {
            shndx_tab_off = @intCast(shdr.sh_offset);
            break;
        }
    }

    const sym_off: usize = @intCast(symtab_shdr.sh_offset);
    const sym_size: usize = @intCast(symtab_shdr.sh_size);
    const sym_entsize: usize = @intCast(symtab_shdr.sh_entsize);
    if (sym_entsize != @sizeOf(Sym) or sym_size % sym_entsize != 0) return error.InvalidElf;
    if (sym_off + sym_size > data.len) return error.InvalidElf;

    const nsyms = sym_size / sym_entsize;
    if (nsyms <= 1) return;

    const syms = try allocator.alloc(Sym, nsyms);
    defer allocator.free(syms);
    for (0..nsyms) |i| {
        syms[i] = readStruct(Sym, data, sym_off + i * @sizeOf(Sym));
    }

    // Mutate binding of non-kept defined global/weak symbols to STB_LOCAL.
    for (1..nsyms) |i| {
        const sym = &syms[i];
        const bind = sym.st_info >> 4;
        if (bind != elf.STB_GLOBAL and bind != elf.STB_WEAK) continue;

        const is_defined = blk: {
            if (sym.st_shndx == elf.SHN_UNDEF) break :blk false;
            if (sym.st_shndx == 0xffff) { // SHN_XINDEX
                const off = shndx_tab_off orelse return error.InvalidElf;
                const real_shndx = std.mem.readInt(u32, data[off + i * 4 ..][0..4], .little);
                break :blk real_shndx != elf.SHN_UNDEF;
            }
            break :blk true;
        };
        if (!is_defined) continue;

        const name = cstrAt(strtab, sym.st_name) orelse return error.InvalidElf;
        if (!contains(keep, name)) {
            sym.st_info = (@as(u8, elf.STB_LOCAL) << 4) | (sym.st_info & 0x0f);
        }
    }

    // Partition symbols: [0 (null), all STB_LOCAL, all non-local].
    const old_to_new = try allocator.alloc(u32, nsyms);
    defer allocator.free(old_to_new);
    const new_syms = try allocator.alloc(Sym, nsyms);
    defer allocator.free(new_syms);

    var next_idx: u32 = 0;
    old_to_new[0] = 0;
    new_syms[0] = syms[0];
    next_idx = 1;

    for (1..nsyms) |i| {
        if ((syms[i].st_info >> 4) == elf.STB_LOCAL) {
            old_to_new[i] = next_idx;
            new_syms[next_idx] = syms[i];
            next_idx += 1;
        }
    }
    const first_non_local = next_idx;

    for (1..nsyms) |i| {
        if ((syms[i].st_info >> 4) != elf.STB_LOCAL) {
            old_to_new[i] = next_idx;
            new_syms[next_idx] = syms[i];
            next_idx += 1;
        }
    }

    // Write reordered symbol table and updated sh_info.
    for (0..nsyms) |i| {
        writeStruct(Sym, data, sym_off + i * @sizeOf(Sym), new_syms[i]);
    }
    symtab_shdr.sh_info = first_non_local;
    writeStruct(Shdr, data, shoff + st_idx * shentsize, symtab_shdr);

    // Reorder SHT_SYMTAB_SHNDX if present.
    if (shndx_tab_off) |off| {
        if (off + nsyms * 4 > data.len) return error.InvalidElf;
        const old_shndx = try allocator.alloc(u32, nsyms);
        defer allocator.free(old_shndx);
        for (0..nsyms) |i| {
            old_shndx[i] = std.mem.readInt(u32, data[off + i * 4 ..][0..4], .little);
        }
        for (0..nsyms) |i| {
            const dst = old_to_new[i];
            std.mem.writeInt(u32, data[off + @as(usize, dst) * 4 ..][0..4], old_shndx[i], .little);
        }
    }

    // Remap symbol indices in all sections referencing SHT_SYMTAB.
    for (0..shnum) |i| {
        const shdr_off = shoff + i * shentsize;
        var shdr = readStruct(Shdr, data, shdr_off);
        if (shdr.sh_link != st_idx) continue;

        switch (shdr.sh_type) {
            elf.SHT_RELA => {
                const off: usize = @intCast(shdr.sh_offset);
                const size: usize = @intCast(shdr.sh_size);
                if (off + size > data.len or size % @sizeOf(Rela) != 0) return error.InvalidElf;
                const count = size / @sizeOf(Rela);
                for (0..count) |r_idx| {
                    const pos = off + r_idx * @sizeOf(Rela);
                    var r = readStruct(Rela, data, pos);
                    r.r_info = remapRelInfo(is_64, r.r_info, old_to_new);
                    writeStruct(Rela, data, pos, r);
                }
            },
            elf.SHT_REL => {
                const off: usize = @intCast(shdr.sh_offset);
                const size: usize = @intCast(shdr.sh_size);
                if (off + size > data.len or size % @sizeOf(Rel) != 0) return error.InvalidElf;
                const count = size / @sizeOf(Rel);
                for (0..count) |r_idx| {
                    const pos = off + r_idx * @sizeOf(Rel);
                    var r = readStruct(Rel, data, pos);
                    r.r_info = remapRelInfo(is_64, r.r_info, old_to_new);
                    writeStruct(Rel, data, pos, r);
                }
            },
            elf.SHT_GROUP => {
                if (shdr.sh_info < nsyms) {
                    shdr.sh_info = old_to_new[shdr.sh_info];
                    writeStruct(Shdr, data, shdr_off, shdr);
                }
            },
            else => {},
        }
    }
}

fn remapRelInfo(comptime is_64: bool, r_info: if (is_64) u64 else u32, old_to_new: []const u32) if (is_64) u64 else u32 {
    if (is_64) {
        const old_sym: u32 = @intCast(r_info >> 32);
        const r_type: u32 = @truncate(r_info);
        return (@as(u64, old_to_new[old_sym]) << 32) | r_type;
    } else {
        const old_sym: u32 = r_info >> 8;
        const r_type: u8 = @truncate(r_info);
        return (old_to_new[old_sym] << 8) | r_type;
    }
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

fn contains(list: []const []const u8, needle: []const u8) bool {
    for (list) |item| {
        if (std.mem.eql(u8, item, needle)) return true;
    }
    return false;
}

test "localize ELF64 symbols and remap relocations" {
    // Sections: 0=NULL, 1=.strtab, 2=.symtab, 3=.rela.text
    const strtab_bytes = "\x00oxc_parse\x00internal_fn\x00oxc_alloc\x00";
    const strtab_off: usize = @sizeOf(elf.Elf64_Ehdr);
    const symtab_off: usize = std.mem.alignForward(usize, strtab_off + strtab_bytes.len, 8);
    const nsyms: usize = 4;
    const rela_off: usize = symtab_off + nsyms * @sizeOf(elf.Elf64_Sym);
    const shdr_off: usize = rela_off + @sizeOf(elf.Elf64_Rela);
    const total_size: usize = shdr_off + 4 * @sizeOf(elf.Elf64_Shdr);

    const data = try std.testing.allocator.alloc(u8, total_size);
    defer std.testing.allocator.free(data);
    @memset(data, 0);

    var ehdr: elf.Elf64_Ehdr = std.mem.zeroes(elf.Elf64_Ehdr);
    @memcpy(ehdr.e_ident[0..4], elf.MAGIC);
    ehdr.e_ident[elf.EI_CLASS] = elf.ELFCLASS64;
    ehdr.e_ident[elf.EI_DATA] = elf.ELFDATA2LSB;
    ehdr.e_shoff = shdr_off;
    ehdr.e_shentsize = @sizeOf(elf.Elf64_Shdr);
    ehdr.e_shnum = 4;
    writeStruct(elf.Elf64_Ehdr, data, 0, ehdr);

    @memcpy(data[strtab_off .. strtab_off + strtab_bytes.len], strtab_bytes);

    // Sym 0: NULL
    // Sym 1: "oxc_parse" (GLOBAL, defined) -> stays GLOBAL (index 2 after reorder)
    // Sym 2: "internal_fn" (WEAK, defined) -> becomes LOCAL (index 1 after reorder)
    // Sym 3: "oxc_alloc" (GLOBAL, undef) -> stays GLOBAL (index 3 after reorder)
    const syms = [nsyms]elf.Elf64_Sym{
        std.mem.zeroes(elf.Elf64_Sym),
        .{ .st_name = 1, .st_info = (@as(u8, elf.STB_GLOBAL) << 4) | elf.STT_FUNC, .st_other = 0, .st_shndx = 1, .st_value = 0, .st_size = 0 },
        .{ .st_name = 11, .st_info = (@as(u8, elf.STB_WEAK) << 4) | elf.STT_FUNC, .st_other = 0, .st_shndx = 1, .st_value = 0, .st_size = 0 },
        .{ .st_name = 23, .st_info = (@as(u8, elf.STB_GLOBAL) << 4) | elf.STT_FUNC, .st_other = 0, .st_shndx = elf.SHN_UNDEF, .st_value = 0, .st_size = 0 },
    };
    for (syms, 0..) |s, i| writeStruct(elf.Elf64_Sym, data, symtab_off + i * @sizeOf(elf.Elf64_Sym), s);

    // Relocation pointing to old sym 1 ("oxc_parse")
    const rela: elf.Elf64_Rela = .{ .r_offset = 0, .r_info = (@as(u64, 1) << 32) | 4, .r_addend = 0 };
    writeStruct(elf.Elf64_Rela, data, rela_off, rela);

    const shdrs = [4]elf.Elf64_Shdr{
        std.mem.zeroes(elf.Elf64_Shdr),
        .{ .sh_name = 0, .sh_type = elf.SHT_STRTAB, .sh_flags = 0, .sh_addr = 0, .sh_offset = strtab_off, .sh_size = strtab_bytes.len, .sh_link = 0, .sh_info = 0, .sh_addralign = 1, .sh_entsize = 0 },
        .{ .sh_name = 0, .sh_type = elf.SHT_SYMTAB, .sh_flags = 0, .sh_addr = 0, .sh_offset = symtab_off, .sh_size = nsyms * @sizeOf(elf.Elf64_Sym), .sh_link = 1, .sh_info = 1, .sh_addralign = 8, .sh_entsize = @sizeOf(elf.Elf64_Sym) },
        .{ .sh_name = 0, .sh_type = elf.SHT_RELA, .sh_flags = 0, .sh_addr = 0, .sh_offset = rela_off, .sh_size = @sizeOf(elf.Elf64_Rela), .sh_link = 2, .sh_info = 0, .sh_addralign = 8, .sh_entsize = @sizeOf(elf.Elf64_Rela) },
    };
    for (shdrs, 0..) |sh, i| writeStruct(elf.Elf64_Shdr, data, shdr_off + i * @sizeOf(elf.Elf64_Shdr), sh);

    try localize(std.testing.allocator, data, &.{"oxc_parse"});

    // Check sh_info == 2 (null + 1 localized symbol)
    const updated_shdr = readStruct(elf.Elf64_Shdr, data, shdr_off + 2 * @sizeOf(elf.Elf64_Shdr));
    try std.testing.expectEqual(@as(u32, 2), updated_shdr.sh_info);

    // Check sym 1 is now internal_fn (LOCAL), sym 2 is oxc_parse (GLOBAL), sym 3 is oxc_alloc (GLOBAL)
    const s1 = readStruct(elf.Elf64_Sym, data, symtab_off + 1 * @sizeOf(elf.Elf64_Sym));
    const s2 = readStruct(elf.Elf64_Sym, data, symtab_off + 2 * @sizeOf(elf.Elf64_Sym));
    const s3 = readStruct(elf.Elf64_Sym, data, symtab_off + 3 * @sizeOf(elf.Elf64_Sym));
    try std.testing.expectEqual(@as(u32, 11), s1.st_name);
    try std.testing.expectEqual(@as(u8, elf.STB_LOCAL), s1.st_info >> 4);
    try std.testing.expectEqual(@as(u32, 1), s2.st_name);
    try std.testing.expectEqual(@as(u8, elf.STB_GLOBAL), s2.st_info >> 4);
    try std.testing.expectEqual(@as(u32, 23), s3.st_name);
    try std.testing.expectEqual(@as(u8, elf.STB_GLOBAL), s3.st_info >> 4);

    // Relocation that pointed to old sym 1 ("oxc_parse") must now point to sym 2
    const updated_rela = readStruct(elf.Elf64_Rela, data, rela_off);
    try std.testing.expectEqual(@as(u64, 2), updated_rela.r_info >> 32);
    try std.testing.expectEqual(@as(u32, 4), @as(u32, @truncate(updated_rela.r_info)));
}
