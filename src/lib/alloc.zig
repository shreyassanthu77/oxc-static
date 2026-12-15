const std = @import("std");
const builtin = @import("builtin");

pub fn setTlsAllocator(alloc: std.mem.Allocator) ?std.mem.Allocator {
    const prev = tls_allocator;
    tls_allocator = alloc;
    return prev;
}

pub fn restoreTlsAllocator(prev: ?std.mem.Allocator) void {
    tls_allocator = prev;
}

threadlocal var tls_allocator: ?std.mem.Allocator = null;

comptime {
    if (!builtin.link_libc and builtin.os.tag == .windows) {
        @export(&_fltused_val, .{ .name = "_fltused" });
    }
}
const _fltused_val: i32 = 0;

export fn oxc_alloc(size: usize, align_bytes: usize) callconv(.c) ?[*]u8 {
    if (size == 0) return null;
    const alloc = tls_allocator orelse @panic("oxc_alloc called without active allocator");
    const alignment = std.mem.Alignment.fromByteUnits(align_bytes);
    return alloc.rawAlloc(size, alignment, @returnAddress());
}

export fn oxc_dealloc(ptr: ?[*]u8, size: usize, align_bytes: usize) callconv(.c) void {
    const p = ptr orelse return;
    if (size == 0) return;
    const alloc = tls_allocator orelse @panic("oxc_dealloc called without active allocator");
    const alignment = std.mem.Alignment.fromByteUnits(align_bytes);
    alloc.rawFree(p[0..size], alignment, @returnAddress());
}

export fn oxc_realloc(ptr: ?[*]u8, old_size: usize, align_bytes: usize, new_size: usize) callconv(.c) ?[*]u8 {
    const p = ptr orelse return oxc_alloc(new_size, align_bytes);
    if (new_size == 0) {
        oxc_dealloc(p, old_size, align_bytes);
        return null;
    }
    const alloc = tls_allocator orelse @panic("oxc_realloc called without active allocator");
    const alignment = std.mem.Alignment.fromByteUnits(align_bytes);
    return alloc.rawRemap(p[0..old_size], alignment, new_size, @returnAddress()) orelse blk: {
        const fresh = alloc.rawAlloc(new_size, alignment, @returnAddress()) orelse return null;
        const copy_len = @min(old_size, new_size);
        @memcpy(fresh[0..copy_len], p[0..copy_len]);
        alloc.rawFree(p[0..old_size], alignment, @returnAddress());
        break :blk fresh;
    };
}
