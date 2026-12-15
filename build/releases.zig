const std = @import("std");

pub const repo = "https://github.com/shreyassanthu77/oxc-static";

pub const Format = enum {
    elf,
    macho,
    coff,
    wasm,
};

pub const Target = struct {
    /// Release / CLI target name (e.g. "x86_64-linux").
    name: []const u8,
    /// Suffix used in build.zig.zon dependency names (e.g. "x86_64_linux").
    dep_suffix: []const u8,
    /// Rust target triple passed to `cargo --target`.
    rust_triple: []const u8,
    format: Format,
    /// Extra target-specific flags appended to base RUSTFLAGS.
    extra_rustflags: []const u8 = "",

    pub fn rawArchiveName(self: Target, comptime crate_name: []const u8) []const u8 {
        return switch (self.format) {
            .coff => crate_name ++ ".lib",
            else => "lib" ++ crate_name ++ ".a",
        };
    }

    pub fn rawArchiveNameAlloc(self: Target, allocator: std.mem.Allocator, crate_name: []const u8) ![]u8 {
        return switch (self.format) {
            .coff => std.fmt.allocPrint(allocator, "{s}.lib", .{crate_name}),
            else => std.fmt.allocPrint(allocator, "lib{s}.a", .{crate_name}),
        };
    }
};

pub const Crate = struct {
    /// Cargo package / library crate name (e.g. "oxc_parser_zig").
    cargo_name: []const u8,
    /// Release package prefix (e.g. "oxc_parser").
    pkg_prefix: []const u8,
    /// Header file inside `include/` (e.g. "oxc_parser.h").
    header_file: []const u8,
    /// Public C ABI symbols to keep exported.
    exports: []const []const u8,
};

pub const targets = [_]Target{
    .{
        .name = "x86_64-linux",
        .dep_suffix = "x86_64_linux",
        .rust_triple = "x86_64-unknown-linux-gnu",
        .format = .elf,
        .extra_rustflags = "-Ctarget-feature=+sse4.1 -Cforce-unwind-tables=no",
    },
    .{
        .name = "aarch64-linux",
        .dep_suffix = "aarch64_linux",
        .rust_triple = "aarch64-unknown-linux-gnu",
        .format = .elf,
        .extra_rustflags = "-Ctarget-feature=-outline-atomics -Cforce-unwind-tables=no",
    },
    .{
        .name = "riscv64-linux",
        .dep_suffix = "riscv64_linux",
        .rust_triple = "riscv64gc-unknown-linux-gnu",
        .format = .elf,
        .extra_rustflags = "-Cforce-unwind-tables=no",
    },
    .{
        .name = "arm-linux",
        .dep_suffix = "arm_linux",
        .rust_triple = "armv7-unknown-linux-gnueabihf",
        .format = .elf,
        .extra_rustflags = "-Cforce-unwind-tables=no",
    },
    .{
        .name = "x86-linux",
        .dep_suffix = "x86_linux",
        .rust_triple = "i686-unknown-linux-gnu",
        .format = .elf,
        .extra_rustflags = "-Ctarget-feature=+sse4.1 -Cforce-unwind-tables=no",
    },
    .{
        .name = "x86_64-macos",
        .dep_suffix = "x86_64_macos",
        .rust_triple = "x86_64-apple-darwin",
        .format = .macho,
        .extra_rustflags = "-Ctarget-feature=+sse4.1 -Cforce-unwind-tables=no",
    },
    .{
        .name = "aarch64-macos",
        .dep_suffix = "aarch64_macos",
        .rust_triple = "aarch64-apple-darwin",
        .format = .macho,
        .extra_rustflags = "-Cforce-unwind-tables=no",
    },
    .{
        .name = "x86_64-windows",
        .dep_suffix = "x86_64_windows",
        .rust_triple = "x86_64-pc-windows-msvc",
        .format = .coff,
        .extra_rustflags = "-Ctarget-feature=+sse4.1",
    },
    .{
        .name = "aarch64-windows",
        .dep_suffix = "aarch64_windows",
        .rust_triple = "aarch64-pc-windows-msvc",
        .format = .coff,
        .extra_rustflags = "-Ctarget-feature=-outline-atomics",
    },
    .{
        .name = "x86-windows",
        .dep_suffix = "x86_windows",
        .rust_triple = "i686-pc-windows-msvc",
        .format = .coff,
        .extra_rustflags = "-Ctarget-feature=+sse4.1",
    },
    .{
        .name = "wasm32",
        .dep_suffix = "wasm32",
        .rust_triple = "wasm32-unknown-unknown",
        .format = .wasm,
    },
};

pub const crates = [_]Crate{
    .{
        .cargo_name = "oxc_parser_zig",
        .pkg_prefix = "oxc_parser",
        .header_file = "oxc_parser.h",
        .exports = &.{ "oxc_parse", "oxc_parse_expression", "oxc_free" },
    },
    .{
        .cargo_name = "oxc_semantic_zig",
        .pkg_prefix = "oxc_semantic",
        .header_file = "oxc_semantic.h",
        .exports = &.{"oxc_semantic_analyze"},
    },
    .{
        .cargo_name = "oxc_flat_zig",
        .pkg_prefix = "oxc_flat",
        .header_file = "oxc_flat.h",
        .exports = &.{ "oxc_flat_parse", "oxc_flat_parse_expression", "oxc_flat_free", "oxc_flat_parse_regex", "oxc_flat_regex_free" },
    },
};

pub fn findTarget(name: []const u8) ?Target {
    for (targets) |t| {
        if (std.mem.eql(u8, t.name, name)) return t;
    }
    return null;
}

pub fn targetForResolved(target: std.Target) ?Target {
    const name = switch (target.os.tag) {
        .linux, .freebsd, .netbsd, .openbsd => switch (target.cpu.arch) {
            .x86_64 => "x86_64-linux",
            .aarch64 => "aarch64-linux",
            .riscv64 => "riscv64-linux",
            .arm => "arm-linux",
            .x86 => "x86-linux",
            else => return null,
        },
        .freestanding => switch (target.cpu.arch) {
            .wasm32 => "wasm32",
            .x86_64 => "x86_64-linux",
            .aarch64 => "aarch64-linux",
            .riscv64 => "riscv64-linux",
            .arm => "arm-linux",
            .x86 => "x86-linux",
            else => return null,
        },
        .wasi => switch (target.cpu.arch) {
            .wasm32 => "wasm32",
            else => return null,
        },
        .macos => switch (target.cpu.arch) {
            .x86_64 => "x86_64-macos",
            .aarch64 => "aarch64-macos",
            else => return null,
        },
        .windows => switch (target.cpu.arch) {
            .x86_64 => "x86_64-windows",
            .aarch64 => "aarch64-windows",
            .x86 => "x86-windows",
            else => return null,
        },
        else => return null,
    };
    return findTarget(name);
}

pub const dependency_names: [crates.len * targets.len][]const u8 = blk: {
    var res: [crates.len * targets.len][]const u8 = undefined;
    for (crates, 0..) |c, i| {
        for (targets, 0..) |t, j| {
            res[i * targets.len + j] = c.pkg_prefix ++ "_" ++ t.dep_suffix;
        }
    }
    break :blk res;
};

pub const release_artifact_names: [crates.len * targets.len][]const u8 = blk: {
    var res: [crates.len * targets.len][]const u8 = undefined;
    for (crates, 0..) |c, i| {
        for (targets, 0..) |t, j| {
            res[i * targets.len + j] = c.pkg_prefix ++ "-" ++ t.name ++ ".tar.gz";
        }
    }
    break :blk res;
};
