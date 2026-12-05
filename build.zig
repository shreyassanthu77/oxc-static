const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const local_lib = b.option(bool, "local_lib", "Use locally built rslib/target/liboxc_*_bare.a instead of lazy release binaries") orelse false;

    const oxc_mod = b.addModule("oxc", .{
        .root_source_file = b.path("src/oxc.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
    });

    const oxc_semantic_mod = b.addModule("oxc_semantic", .{
        .root_source_file = b.path("src/semantic.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
        .imports = &.{
            .{ .name = "oxc", .module = oxc_mod },
        },
    });

    if (local_lib) {
        oxc_mod.addObjectFile(b.path("rslib/target/liboxc_parser_bare.a"));
        oxc_semantic_mod.addObjectFile(b.path("rslib/target/liboxc_semantic_bare.a"));
    } else {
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
        if (b.lazyDependency(parser_dep_name, .{})) |dep| {
            oxc_mod.addObjectFile(dep.path("liboxc_parser.a"));
        }

        const semantic_dep_name = b.fmt("oxc_semantic_{s}", .{suffix});
        if (b.lazyDependency(semantic_dep_name, .{})) |dep| {
            oxc_semantic_mod.addObjectFile(dep.path("liboxc_semantic.a"));
        }
    }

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
