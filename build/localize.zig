const std = @import("std");
const releases = @import("releases.zig");

pub const coff = @import("localize/coff.zig");
pub const elf = @import("localize/elf.zig");
pub const macho = @import("localize/macho.zig");
pub const wasm = @import("localize/wasm.zig");

pub fn localize(
    allocator: std.mem.Allocator,
    format: releases.Format,
    data: []u8,
    keep: []const []const u8,
) !void {
    switch (format) {
        .elf => try elf.localize(allocator, data, keep),
        .macho => try macho.localize(allocator, data, keep),
        .coff => try coff.localize(data, keep),
        .wasm => try wasm.localize(data, keep),
    }
}

test {
    _ = coff;
    _ = elf;
    _ = macho;
    _ = wasm;
}
