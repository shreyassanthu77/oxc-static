const std = @import("std");

pub fn build(b: *std.Build) !void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const local_lib = b.option(bool, "local", "Use locally built rslib/target/liboxc_*_bare.a instead of lazy release binaries") orelse false;

    const oxc = try Oxc.get(b, target, local_lib);

    const oxc_mod = b.addModule("oxc", .{
        .root_source_file = b.path("src/oxc.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
    });
    oxc_mod.addObjectFile(oxc.parser);

    const oxc_semantic_mod = b.addModule("oxc_semantic", .{
        .root_source_file = b.path("src/semantic.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
        .imports = &.{
            .{ .name = "oxc", .module = oxc_mod },
        },
    });
    oxc_semantic_mod.addObjectFile(oxc.semantic);

    const exe = b.addExecutable(.{
        .name = "oxc-test",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = false,
            .imports = &.{
                .{ .name = "oxc", .module = oxc_mod },
                .{ .name = "oxc_semantic", .module = oxc_semantic_mod },
            },
        }),
    });
    b.installArtifact(exe);

    const run_cmd = b.addRunArtifact(exe);
    run_cmd.step.dependOn(b.getInstallStep());
    const run_step = b.step("run", "Run the demo");
    run_step.dependOn(&run_cmd.step);

    // Regenerates build.zig.zon after a release has been published:
    //   zig build update-zon -- v0.161.0-patch7
    const update_zon_step = b.step("update-zon", "Update build.zig.zon release URLs and hashes");
    const run_update_zon = addZigRun(b, "update-zon", b.path("build/update-zon.zig"));
    run_update_zon.addArg(b.graph.zig_exe);
    run_update_zon.addPassthruArgs();
    update_zon_step.dependOn(&run_update_zon.step);

    const unit_tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = false,
            .imports = &.{
                .{ .name = "oxc", .module = oxc_mod },
                .{ .name = "oxc_semantic", .module = oxc_semantic_mod },
            },
        }),
    });
    const run_tests = b.addRunArtifact(unit_tests);

    const layout_tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/ast_layout_test.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = false,
        }),
    });
    const run_layout_tests = b.addRunArtifact(layout_tests);

    const test_step = b.step("test", "Run unit tests");
    test_step.dependOn(&run_tests.step);
    test_step.dependOn(&run_layout_tests.step);
}

const Oxc = struct {
    const Libs = struct {
        parser: std.Build.LazyPath,
        semantic: std.Build.LazyPath,
    };

    pub fn get(b: *std.Build, target: std.Build.ResolvedTarget, local_lib: bool) !Libs {
        if (local_lib) return getLocalLib(b, target);
        return getPrebuilt(b, target);
    }

    fn getPrebuilt(b: *std.Build, target: std.Build.ResolvedTarget) !Libs {
        const suffix = switch (target.result.os.tag) {
            .linux, .freebsd, .netbsd, .openbsd => switch (target.result.cpu.arch) {
                .x86_64 => "x86_64_linux",
                .aarch64 => "aarch64_linux",
                .riscv64 => "riscv64_linux",
                .arm => "arm_linux",
                .x86 => "x86_linux",
                else => @panic("unsupported ELF architecture"),
            },
            .freestanding => switch (target.result.cpu.arch) {
                .wasm32 => "wasm32",
                .x86_64 => "x86_64_linux",
                .aarch64 => "aarch64_linux",
                .riscv64 => "riscv64_linux",
                .arm => "arm_linux",
                .x86 => "x86_linux",
                else => @panic("unsupported freestanding architecture"),
            },
            .wasi => switch (target.result.cpu.arch) {
                .wasm32 => "wasm32",
                else => @panic("unsupported WASI architecture"),
            },
            .macos => switch (target.result.cpu.arch) {
                .x86_64 => "x86_64_macos",
                .aarch64 => "aarch64_macos",
                else => @panic("unsupported macos architecture"),
            },
            .windows => switch (target.result.cpu.arch) {
                .x86_64 => "x86_64_windows",
                .aarch64 => "aarch64_windows",
                .x86 => "x86_windows",
                else => @panic("unsupported windows architecture"),
            },
            else => @panic("unsupported target OS"),
        };

        const parser_dep_name = b.fmt("oxc_parser_{s}", .{suffix});
        const parser = try b.dependencyLazy(parser_dep_name, .{});

        const semantic_dep_name = b.fmt("oxc_semantic_{s}", .{suffix});
        const semantic = try b.dependencyLazy(semantic_dep_name, .{});

        return .{
            .parser = parser.path("liboxc_parser.a"),
            .semantic = semantic.path("liboxc_semantic.a"),
        };
    }

    fn getLocalLib(b: *std.Build, target: std.Build.ResolvedTarget) !Libs {
        const rust_triple = try getRustTriple(b, target);

        const target_dir = b.fmt("rslib/target/{s}/release", .{rust_triple});

        const parser_path = b.path(b.pathJoin(&.{ target_dir, "liboxc_parser_zig.a" }));
        const semantic_path = b.path(b.pathJoin(&.{ target_dir, "liboxc_semantic_zig.a" }));

        return .{ .parser = parser_path, .semantic = semantic_path };
    }

    fn getRustTriple(b: *std.Build, target: std.Build.ResolvedTarget) ![]const u8 {
        const arch = switch (target.result.cpu.arch) {
            .x86_64 => "x86_64",
            .aarch64 => "aarch64",
            .riscv64 => "riscv64gc",
            .arm => "armv7",
            .x86 => "i686",
            .wasm32 => "wasm32",
            else => return error.UnsupportedTarget,
        };
        const os = switch (target.result.os.tag) {
            .windows => "pc-windows",
            .macos => "apple-darwin",
            .linux, .freebsd, .netbsd, .openbsd => "unknown-linux",
            .wasi => "unknown",
            else => return error.UnsupportedTarget,
        };
        const abi = switch (target.result.os.tag) {
            .macos => "",
            .windows, .linux, .freebsd, .netbsd, .openbsd => switch (target.result.abi) {
                .gnu => "gnu",
                .musl => "musl",
                .msvc => "msvc",
                else => return error.UnsupportedTarget,
            },
            .wasi => "unknown",
            else => return error.UnsupportedTarget,
        };
        return b.fmt("{s}-{s}-{s}", .{ arch, os, abi });
    }
};

fn addZigRun(
    b: *std.Build,
    name: []const u8,
    file: std.Build.LazyPath,
) *std.Build.Step.Run {
    const exe = b.addExecutable(.{
        .name = name,
        .root_module = b.createModule(.{
            .root_source_file = file,
            .target = b.graph.host,
            .optimize = .Debug,
        }),
    });

    return b.addRunArtifact(exe);
}
