const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const local_lib = b.option(bool, "local_lib", "Use locally built rslib/target/liboxc_parser_bare.a instead of lazy release binaries") orelse false;

    const oxc_mod = b.addModule("oxc", .{
        .root_source_file = b.path("src/oxc.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
    });

    if (local_lib) {
        oxc_mod.addObjectFile(b.path("rslib/target/liboxc_parser_bare.a"));
    } else {
        const dep_name = switch (target.result.os.tag) {
            .linux => switch (target.result.cpu.arch) {
                .x86_64 => "oxc_parser_x86_64_linux",
                .aarch64 => "oxc_parser_aarch64_linux",
                else => @panic("unsupported linux architecture"),
            },
            .macos => switch (target.result.cpu.arch) {
                .x86_64 => "oxc_parser_x86_64_macos",
                .aarch64 => "oxc_parser_aarch64_macos",
                else => @panic("unsupported macos architecture"),
            },
            .windows => switch (target.result.cpu.arch) {
                .x86_64 => "oxc_parser_x86_64_windows",
                .aarch64 => "oxc_parser_aarch64_windows",
                else => @panic("unsupported windows architecture"),
            },
            else => @panic("unsupported target OS"),
        };

        if (b.lazyDependency(dep_name, .{})) |dep| {
            oxc_mod.addObjectFile(dep.path("liboxc_parser.a"));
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
