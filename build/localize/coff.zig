const std = @import("std");

const image_sym_class_external = 2;
const image_sym_class_static = 3;
const sym_record_size = 18;

const preserved_prefixes = [_][]const u8{
    "__real@",
    "__xmm@",
    "__ymm@",
    "__zmm@",
};

/// Marks non-exported defined COFF symbols as IMAGE_SYM_CLASS_STATIC (local).
pub fn localize(data: []u8, keep: []const []const u8) !void {
    if (data.len < 20) return error.InvalidCoff;

    const symtab_off: usize = std.mem.readInt(u32, data[8..12], .little);
    const nsyms: usize = std.mem.readInt(u32, data[12..16], .little);
    if (symtab_off == 0 or nsyms == 0) return;

    const symtab_size = std.math.mul(usize, nsyms, sym_record_size) catch return error.InvalidCoff;
    const strtab_off = std.math.add(usize, symtab_off, symtab_size) catch return error.InvalidCoff;
    if (strtab_off > data.len) return error.InvalidCoff;

    var i: usize = 0;
    while (i < nsyms) {
        const off = symtab_off + i * sym_record_size;
        const name_bytes = data[off .. off + 8];
        const sec_num = std.mem.readInt(i16, data[off + 12 ..][0..2], .little);
        const storage_class = data[off + 16];
        const naux = data[off + 17];

        const name = try resolveName(data, strtab_off, name_bytes);
        if (sec_num > 0 and
            storage_class == image_sym_class_external and
            !shouldKeep(name, keep))
        {
            data[off + 16] = image_sym_class_static;
        }

        i += 1 + @as(usize, naux);
    }
}

fn resolveName(data: []const u8, strtab_off: usize, name_bytes: []const u8) ![]const u8 {
    if (std.mem.eql(u8, name_bytes[0..4], &.{ 0, 0, 0, 0 })) {
        const str_off: usize = std.mem.readInt(u32, name_bytes[4..8], .little);
        const start = std.math.add(usize, strtab_off, str_off) catch return error.InvalidCoff;
        if (start >= data.len) return error.InvalidCoff;
        const end = std.mem.findScalarPos(u8, data, start, 0) orelse return error.InvalidCoff;
        return data[start..end];
    }
    return std.mem.trimEnd(u8, name_bytes, "\x00");
}

fn shouldKeep(name: []const u8, keep: []const []const u8) bool {
    for (keep) |k| {
        if (std.mem.eql(u8, name, k)) return true;
        if (name.len == k.len + 1 and name[0] == '_' and std.mem.eql(u8, name[1..], k)) return true;
    }
    for (preserved_prefixes) |prefix| {
        if (std.mem.startsWith(u8, name, prefix)) return true;
    }
    return false;
}

test "localize COFF symbols" {
    // 20-byte header + 4 symbols (72 bytes) + string table
    var buf: [20 + 4 * sym_record_size + 4 + 20]u8 = @splat(0);

    // symtab_off = 20, nsyms = 4
    std.mem.writeInt(u32, buf[8..12], 20, .little);
    std.mem.writeInt(u32, buf[12..16], 4, .little);
    const strtab_off: usize = 20 + 4 * sym_record_size;

    // Sym 0: short name "oxc_free", defined (sec 1), EXTERNAL -> kept
    @memcpy(buf[20..28], "oxc_free");
    std.mem.writeInt(i16, buf[20 + 12 .. 20 + 14], 1, .little);
    buf[20 + 16] = image_sym_class_external;

    // Sym 1: short name "internal", defined (sec 1), EXTERNAL -> localized
    const s1 = 20 + sym_record_size;
    @memcpy(buf[s1 .. s1 + 8], "internal");
    std.mem.writeInt(i16, buf[s1 + 12 .. s1 + 14], 1, .little);
    buf[s1 + 16] = image_sym_class_external;

    // Sym 2: long name "_oxc_parse" (x86 decorated), defined (sec 1), EXTERNAL -> kept
    const s2 = 20 + 2 * sym_record_size;
    std.mem.writeInt(u32, buf[s2 + 4 .. s2 + 8], 4, .little);
    std.mem.writeInt(i16, buf[s2 + 12 .. s2 + 14], 1, .little);
    buf[s2 + 16] = image_sym_class_external;
    @memcpy(buf[strtab_off + 4 .. strtab_off + 4 + 10], "_oxc_parse");

    // Sym 3: short name "__xmm@00", defined (sec 1), EXTERNAL -> kept (prefix)
    const s3 = 20 + 3 * sym_record_size;
    @memcpy(buf[s3 .. s3 + 8], "__xmm@00");
    std.mem.writeInt(i16, buf[s3 + 12 .. s3 + 14], 1, .little);
    buf[s3 + 16] = image_sym_class_external;

    try localize(&buf, &.{ "oxc_free", "oxc_parse" });

    try std.testing.expectEqual(@as(u8, image_sym_class_external), buf[20 + 16]);
    try std.testing.expectEqual(@as(u8, image_sym_class_static), buf[s1 + 16]);
    try std.testing.expectEqual(@as(u8, image_sym_class_external), buf[s2 + 16]);
    try std.testing.expectEqual(@as(u8, image_sym_class_external), buf[s3 + 16]);
}
