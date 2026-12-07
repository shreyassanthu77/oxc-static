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
    //   zig build update-zon -- v0.161.0-patch7 [repo]
    // The updater lives in the `UpdateZon` struct below. A small generated
    // entry point makes `main` point at it, so build.zig doubles as the tool.
    const update_zon_lib = b.createModule(.{
        .root_source_file = b.path("build.zig"),
        .target = b.graph.host,
        .optimize = .debug,
    });
    const update_zon_entry = b.addWriteFiles().add("update_zon_main.zig",
        \\const build = @import("build");
        \\
        \\pub const main = build.UpdateZon.run;
        \\
    );
    const update_zon_tool = b.addExecutable(.{
        .name = "update-zon",
        .root_module = b.createModule(.{
            .root_source_file = update_zon_entry,
            .target = b.graph.host,
            .optimize = .debug,
            .imports = &.{
                .{ .name = "build", .module = update_zon_lib },
            },
        }),
    });
    const fetch_zon_info = b.addRunArtifact(update_zon_tool);
    fetch_zon_info.addArg(b.graph.zig_exe);
    fetch_zon_info.addFileArg2(b.path("build.zig.zon"), .{ .make_absolute = true });
    fetch_zon_info.addPassthruArgs();
    const zon_contents = fetch_zon_info.captureStdOut(.{ .basename = "build.zig.zon" });

    const update_zon_file = b.addUpdateSourceFiles();
    update_zon_file.addCopyFileToSource(zon_contents, "build.zig.zon");
    const update_zon_step = b.step("update-zon", "Update build.zig.zon release URLs and hashes");
    update_zon_step.dependOn(&update_zon_file.step);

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

/// Updates the release tag, URLs, and hashes of the prebuilt archives owned by
/// this package in build.zig.zon.
///
/// The existing manifest is the source of truth: only dependencies whose names
/// start with one of `owned_prefixes` are touched, so paths, other
/// dependencies, and formatting are preserved.
pub const UpdateZon = struct {
    pub fn run(init: std.process.Init) !void {
        const io = init.io;
        const gpa = init.gpa;
        const arena = init.arena.allocator();

        var args = try init.minimal.args.iterateAllocator(gpa);
        defer args.deinit();
        _ = args.skip();

        const zig_exe = args.next() orelse return usage("missing zig executable");
        const zon_path = args.next() orelse return usage("missing build.zig.zon path");
        const tag = args.next() orelse return usage("missing release tag (e.g. v0.161.0-patch7)");
        const repo = args.next();
        if (args.next() != null) return usage("too many arguments");

        const version = if (std.mem.startsWith(u8, tag, "v")) tag[1..] else tag;
        const contents = try std.Io.Dir.cwd().readFileAlloc(io, zon_path, arena, .limited(1 << 20));

        var output = std.Io.Writer.Allocating.init(arena);
        defer output.deinit();
        const w = &output.writer;

        var in_owned = false;
        var new_hash: []const u8 = "";
        var updated: usize = 0;
        var first_line = true;

        var lines = std.mem.splitScalar(u8, contents, '\n');
        while (lines.next()) |raw| {
            if (!first_line) try w.writeByte('\n');
            first_line = false;

            const eol = if (std.mem.endsWith(u8, raw, "\r")) "\r" else "";
            const line = raw[0 .. raw.len - eol.len];
            const indent = line[0 .. line.len - std.mem.trimStart(u8, line, " \t").len];
            const trimmed = std.mem.trim(u8, line, " \t");

            if (std.mem.startsWith(u8, trimmed, ".version = ")) {
                const quoted = try parseQuoted(trimmed);
                try w.print("{s}.version = \"{s}\"{s}{s}", .{ indent, version, quoted.trailing, eol });
            } else if (isOwnedDep(trimmed)) {
                in_owned = true;
                try w.writeAll(line);
                try w.writeAll(eol);
            } else if (in_owned and std.mem.startsWith(u8, trimmed, ".url = ")) {
                const quoted = try parseQuoted(trimmed);
                const new_url = try updatedUrl(arena, quoted.value, tag, repo);
                new_hash = try fetchHash(arena, io, zig_exe, new_url);
                updated += 1;
                try w.print("{s}.url = \"{s}\"{s}{s}", .{ indent, new_url, quoted.trailing, eol });
            } else if (in_owned and std.mem.startsWith(u8, trimmed, ".hash = ")) {
                const quoted = try parseQuoted(trimmed);
                try w.print("{s}.hash = \"{s}\"{s}{s}", .{ indent, new_hash, quoted.trailing, eol });
            } else {
                if (in_owned and (std.mem.eql(u8, trimmed, "},") or std.mem.eql(u8, trimmed, "}")))
                    in_owned = false;
                try w.writeAll(line);
                try w.writeAll(eol);
            }
        }

        if (updated == 0) {
            std.debug.print("update-zon: no owned dependencies found in {s}\n", .{zon_path});
            return error.NoOwnedDependencies;
        }

        try std.Io.File.stdout().writeStreamingAll(io, output.written());
    }

    const Quoted = struct {
        value: []const u8,
        /// Everything after the closing quote, e.g. the trailing comma.
        trailing: []const u8,
    };

    fn parseQuoted(trimmed: []const u8) !Quoted {
        const start = std.mem.indexOfScalar(u8, trimmed, '"') orelse return error.MissingValue;
        const end = std.mem.lastIndexOfScalar(u8, trimmed, '"') orelse return error.MissingValue;
        if (end <= start) return error.MissingValue;
        return .{ .value = trimmed[start + 1 .. end], .trailing = trimmed[end + 1 ..] };
    }

    const owned_prefixes = [_][]const u8{
        "oxc_parser_",
        "oxc_semantic_",
    };

    fn isOwnedDep(trimmed: []const u8) bool {
        if (!std.mem.startsWith(u8, trimmed, ".")) return false;
        if (std.mem.indexOf(u8, trimmed, "= .{") == null) return false;
        inline for (owned_prefixes) |prefix| {
            if (std.mem.startsWith(u8, trimmed[1..], prefix)) return true;
        }
        return false;
    }

    fn updatedUrl(
        arena: std.mem.Allocator,
        old_url: []const u8,
        tag: []const u8,
        repo: ?[]const u8,
    ) ![]const u8 {
        const marker = "/releases/download/";
        const marker_index = std.mem.indexOf(u8, old_url, marker) orelse return error.InvalidUrl;
        const base = if (repo) |name|
            try std.fmt.allocPrint(arena, "https://github.com/{s}", .{name})
        else
            old_url[0..marker_index];

        const rest = old_url[marker_index + marker.len ..];
        const file_index = std.mem.indexOfScalar(u8, rest, '/') orelse return error.InvalidUrl;
        const archive = rest[file_index + 1 ..];

        return std.fmt.allocPrint(arena, "{s}{s}{s}/{s}", .{ base, marker, tag, archive });
    }

    fn fetchHash(
        allocator: std.mem.Allocator,
        io: std.Io,
        zig_exe: []const u8,
        url: []const u8,
    ) ![]const u8 {
        std.debug.print("fetching {s}\n", .{url});

        const result = try std.process.run(allocator, io, .{ .argv = &.{ zig_exe, "fetch", url } });
        if (!result.term.success()) {
            std.debug.print("zig fetch failed for {s}: {f}\n{s}", .{ url, result.term, result.stderr });
            return error.FetchFailed;
        }

        return std.mem.trim(u8, result.stdout, " \t\r\n");
    }

    fn usage(comptime message: []const u8) error{InvalidArgs} {
        std.debug.print("update-zon: {s}\nusage: zig build update-zon -- <tag> [repo]\n", .{message});
        return error.InvalidArgs;
    }
};
