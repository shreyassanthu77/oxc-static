const std = @import("std");
const releases = @import("build/releases.zig");

pub fn build(b: *std.Build) !void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const local_lib = b.option(bool, "local", "Build and link local rslib static archives instead of prebuilt release binaries") orelse false;

    const oxc = try Oxc.get(b, target, local_lib);

    const alloc_mod = b.createModule(.{
        .root_source_file = b.path("src/lib/alloc.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
    });

    const oxc_mod = b.addModule("oxc", .{
        .root_source_file = b.path("src/lib/oxc/root.zig"),
        .target = target,
        .optimize = optimize,
        .link_libc = false,
        .imports = &.{
            .{ .name = "oxc_alloc", .module = alloc_mod },
        },
    });
    oxc_mod.addObjectFile(oxc.parser);

    const oxc_semantic_mod = b.addModule("oxc_semantic", .{
        .root_source_file = b.path("src/lib/oxc/semantic.zig"),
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
            },
        }),
    });
    b.installArtifact(exe);

    const run_cmd = b.addRunArtifact(exe);
    run_cmd.step.dependOn(b.getInstallStep());
    const run_step = b.step("run", "Run the demo");
    run_step.dependOn(&run_cmd.step);

    // Build and package bare static archives into dist/<pkg>-<target>.tar.gz:
    //   zig build rslib                   (builds for -Dtarget / host)
    //   zig build rslib -- aarch64-macos  (builds for explicit target)
    //   zig build rslib -- --all          (builds all release targets)
    const rslib_step = b.step("rslib", "Build and package Rust static libraries into dist/");
    const run_rslib = addZigRun(b, "rslib", b.path("build/rslib.zig"));
    run_rslib.addArg(b.graph.zig_exe);
    run_rslib.addArgs(&.{ "--dist-dir", "dist" });
    if (releases.targetForResolved(target.result)) |rel_target| {
        run_rslib.addArgs(&.{ "--default-target", rel_target.name });
    }
    run_rslib.addPassthruArgs();
    rslib_step.dependOn(&run_rslib.step);

    // Regenerate build.zig.zon from a published release or local tarballs:
    //   zig build update-zon -- v0.161.0-patch7
    //   zig build update-zon -- v0.161.0-patch7 --from-dist
    const update_zon_step = b.step("update-zon", "Update build.zig.zon release URLs and hashes");
    const run_update_zon = addZigRun(b, "update-zon", b.path("build/update-zon.zig"));
    run_update_zon.addArg(b.graph.zig_exe);
    run_update_zon.addPassthruArgs();
    update_zon_step.dependOn(&run_update_zon.step);

    const unit_tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/lib/oxc/tests.zig"),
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
            .root_source_file = b.path("src/lib/oxc/ast_layout_test.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = false,
        }),
    });
    const run_layout_tests = b.addRunArtifact(layout_tests);

    const localize_tests = b.addTest(.{
        .root_module = b.createModule(.{
            .root_source_file = b.path("build/localize.zig"),
            .target = b.graph.host,
            .optimize = .Debug,
        }),
    });
    const run_localize_tests = b.addRunArtifact(localize_tests);

    const check_step = b.step("check", "Check if builds compile");
    check_step.dependOn(&exe.step);
    check_step.dependOn(&unit_tests.step);
    check_step.dependOn(&layout_tests.step);
    check_step.dependOn(&localize_tests.step);

    const test_step = b.step("test", "Run unit tests");
    test_step.dependOn(&run_tests.step);
    test_step.dependOn(&run_layout_tests.step);
    test_step.dependOn(&run_localize_tests.step);

    if (oxc.flat) |archive| {
        const flat_mod = b.addModule("oxc_flat", .{
            .root_source_file = b.path("src/lib/flat/root.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = false,
            .imports = &.{
                .{ .name = "oxc_alloc", .module = alloc_mod },
            },
        });
        flat_mod.addObjectFile(archive);

        const editor_mod = b.addModule("oxc_flat_editor", .{
            .root_source_file = b.path("src/lib/flat_editor/root.zig"),
            .target = target,
            .optimize = optimize,
            .link_libc = false,
            .imports = &.{
                .{ .name = "oxc_flat", .module = flat_mod },
            },
        });

        const flat_tests = b.addTest(.{
            .root_module = b.createModule(.{
                .root_source_file = b.path("src/lib/flat/tests.zig"),
                .target = target,
                .optimize = optimize,
                .imports = &.{
                    .{ .name = "oxc_flat", .module = flat_mod },
                },
            }),
        });
        test_step.dependOn(&b.addRunArtifact(flat_tests).step);
        check_step.dependOn(&flat_tests.step);

        const editor_tests = b.addTest(.{
            .root_module = b.createModule(.{
                .root_source_file = b.path("src/lib/flat_editor/tests.zig"),
                .target = target,
                .optimize = optimize,
                .imports = &.{
                    .{ .name = "oxc_flat", .module = flat_mod },
                    .{ .name = "oxc_flat_editor", .module = editor_mod },
                },
            }),
        });
        test_step.dependOn(&b.addRunArtifact(editor_tests).step);
        check_step.dependOn(&editor_tests.step);

        if (b.dep_prefix.len == 0) {
            @import("build/bench-memory.zig").addStep(b, target, oxc_mod, flat_mod);
        }
    }

    // Only developers regenerating the bindings need ffizz.
    if (b.dep_prefix.len == 0) {
        const ffizz = b.lazyImport(@This(), "ffizz") orelse return;
        const gen = ffizz.init(b);
        const types = b.path("src/lib/flat/types.zig");
        const update = b.addUpdateSourceFiles();
        update.addCopyFileToSource(gen.gen(types, .rust), "rslib/flat_parser/src/types.rs");
        update.addCopyFileToSource(gen.gen(types, .c), "include/oxc_flat.h");
        b.step("flat-types", "Regenerate oxc_flat Rust types and C header").dependOn(&update.step);
    }
}

const Oxc = struct {
    const Libs = struct {
        parser: std.Build.LazyPath,
        semantic: std.Build.LazyPath,
        flat: ?std.Build.LazyPath,
    };

    pub fn get(b: *std.Build, target: std.Build.ResolvedTarget, local_lib: bool) !Libs {
        if (local_lib) return getLocalLib(b, target);
        return getPrebuilt(b, target);
    }

    fn getPrebuilt(b: *std.Build, target: std.Build.ResolvedTarget) !Libs {
        const rel_target = releases.targetForResolved(target.result) orelse @panic("unsupported target");

        const parser_dep_name = b.fmt("oxc_parser_{s}", .{rel_target.dep_suffix});
        const parser = try b.dependencyLazy(parser_dep_name, .{});

        const semantic_dep_name = b.fmt("oxc_semantic_{s}", .{rel_target.dep_suffix});
        const semantic = try b.dependencyLazy(semantic_dep_name, .{});

        // Releases before oxc_flat only have parser and semantic archives.
        const flat_dep_name = b.fmt("oxc_flat_{s}", .{rel_target.dep_suffix});
        const flat = for (b.available_deps) |dep| {
            if (std.mem.eql(u8, dep[0], flat_dep_name)) {
                const pkg = try b.dependencyLazy(flat_dep_name, .{});
                // ParseResult crosses the ABI by value. A mismatched archive
                // can corrupt memory even when every symbol resolves.
                b.dependOnFileContents(pkg.path("oxc_flat.h"));
                const header = try pkg.builder.root.openFile(b.graph.io, "oxc_flat.h", .{});
                defer header.close(b.graph.io);
                var reader = header.reader(b.graph.io, &.{});
                const contents = try reader.interface.allocRemaining(b.allocator, .unlimited);
                const expected = flatAbiVersion(@embedFile("include/oxc_flat.h")).?;
                if (!std.mem.eql(u8, flatAbiVersion(contents) orelse "", expected)) {
                    b.root.access(b.graph.io, "rslib/Cargo.toml", .{}) catch break null;
                    break (try getLocalLib(b, target)).flat;
                }
                break pkg.path("liboxc_flat.a");
            }
        } else null;

        return .{
            .parser = parser.path("liboxc_parser.a"),
            .semantic = semantic.path("liboxc_semantic.a"),
            .flat = flat,
        };
    }

    fn flatAbiVersion(header: []const u8) ?[]const u8 {
        _, const rest = std.mem.cut(u8, header, "#define OXC_FLAT_ABI_VERSION ") orelse return null;
        return std.mem.trimEnd(u8, std.mem.sliceTo(rest, '\n'), "\r");
    }

    fn getLocalLib(b: *std.Build, target: std.Build.ResolvedTarget) !Libs {
        const rel_target = releases.targetForResolved(target.result) orelse @panic("unsupported target");

        const run_rslib = addZigRun(b, "rslib", b.path("build/rslib.zig"));
        run_rslib.has_side_effects = true;
        run_rslib.addArg(b.graph.zig_exe);
        run_rslib.addArgs(&.{ "--quiet", "--target", rel_target.name });
        run_rslib.addArg("--rslib-dir");
        run_rslib.addDirectoryArg(b.path("rslib"));
        run_rslib.addArg("--out-parser");
        const parser_path = run_rslib.addOutputFileArg("liboxc_parser.a");
        run_rslib.addArg("--out-semantic");
        const semantic_path = run_rslib.addOutputFileArg("liboxc_semantic.a");
        run_rslib.addArg("--out-flat");
        const flat_path = run_rslib.addOutputFileArg("liboxc_flat.a");

        return .{ .parser = parser_path, .semantic = semantic_path, .flat = flat_path };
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
