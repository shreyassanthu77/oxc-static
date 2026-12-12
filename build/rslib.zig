const std = @import("std");
const releases = @import("releases.zig");
const localize = @import("localize.zig");

const Io = std.Io;

const Options = struct {
    zig_exe: []const u8,
    target_names: []const []const u8,
    build_all: bool = false,
    quiet: bool = false,
    rslib_dir: []const u8 = "rslib",
    dist_dir: ?[]const u8 = null,
    out_parser: ?[]const u8 = null,
    out_semantic: ?[]const u8 = null,
    out_flat: ?[]const u8 = null,
};

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;

    const opts = try parseArgs(arena, init.minimal.args);

    if (opts.build_all) {
        for (releases.targets) |target| {
            try buildTarget(arena, io, init.environ_map, opts, target);
        }
        return;
    }

    for (opts.target_names) |name| {
        const target = releases.findTarget(name) orelse {
            std.log.err("Unsupported target: {s}", .{name});
            return error.UnsupportedTarget;
        };
        try buildTarget(arena, io, init.environ_map, opts, target);
    }
}

fn parseArgs(allocator: std.mem.Allocator, raw_args: std.process.Args) !Options {
    var it = try raw_args.iterateAllocator(allocator);
    _ = it.skip(); // program name

    const zig_exe = it.next() orelse return error.MissingZigExe;

    var target_names: std.ArrayList([]const u8) = .empty;
    var default_target: ?[]const u8 = null;
    var build_all = false;
    var quiet = false;
    var rslib_dir: []const u8 = "rslib";
    var dist_dir: ?[]const u8 = null;
    var out_parser: ?[]const u8 = null;
    var out_semantic: ?[]const u8 = null;
    var out_flat: ?[]const u8 = null;

    while (it.next()) |arg| {
        if (std.mem.eql(u8, arg, "--all")) {
            build_all = true;
        } else if (std.mem.eql(u8, arg, "--quiet")) {
            quiet = true;
        } else if (std.mem.eql(u8, arg, "--rslib-dir")) {
            rslib_dir = it.next() orelse return error.MissingFlagValue;
        } else if (std.mem.eql(u8, arg, "--dist-dir")) {
            dist_dir = it.next() orelse return error.MissingFlagValue;
        } else if (std.mem.eql(u8, arg, "--out-parser")) {
            out_parser = it.next() orelse return error.MissingFlagValue;
        } else if (std.mem.eql(u8, arg, "--out-semantic")) {
            out_semantic = it.next() orelse return error.MissingFlagValue;
        } else if (std.mem.eql(u8, arg, "--out-flat")) {
            out_flat = it.next() orelse return error.MissingFlagValue;
        } else if (std.mem.eql(u8, arg, "--default-target")) {
            default_target = it.next() orelse return error.MissingFlagValue;
        } else if (std.mem.eql(u8, arg, "--target")) {
            const name = it.next() orelse return error.MissingFlagValue;
            try target_names.append(allocator, name);
        } else if (std.mem.startsWith(u8, arg, "-")) {
            std.log.err("Unknown option: {s}", .{arg});
            return error.UnknownOption;
        } else {
            try target_names.append(allocator, arg);
        }
    }

    if (!build_all and target_names.items.len == 0) {
        try target_names.append(allocator, default_target orelse "x86_64-linux");
    }

    return .{
        .zig_exe = zig_exe,
        .target_names = target_names.items,
        .build_all = build_all,
        .quiet = quiet,
        .rslib_dir = rslib_dir,
        .dist_dir = dist_dir,
        .out_parser = out_parser,
        .out_semantic = out_semantic,
        .out_flat = out_flat,
    };
}

fn buildTarget(
    allocator: std.mem.Allocator,
    io: Io,
    base_env: *const std.process.Environ.Map,
    opts: Options,
    target: releases.Target,
) !void {
    if (!opts.quiet) {
        std.log.info("Building oxc_parser + oxc_semantic + oxc_flat for {s} ({s})", .{ target.name, target.rust_triple });
    }

    try runCargo(allocator, io, base_env, target, opts);

    for (releases.crates) |crate| {
        const out_archive: ?[]const u8 = if (std.mem.eql(u8, crate.pkg_prefix, "oxc_parser"))
            opts.out_parser
        else if (std.mem.eql(u8, crate.pkg_prefix, "oxc_semantic"))
            opts.out_semantic
        else if (std.mem.eql(u8, crate.pkg_prefix, "oxc_flat"))
            opts.out_flat
        else
            null;

        try packageCrate(allocator, io, base_env, opts, target, crate, out_archive);
    }
}

fn runCargo(
    allocator: std.mem.Allocator,
    io: Io,
    base_env: *const std.process.Environ.Map,
    target: releases.Target,
    opts: Options,
) !void {
    const rustflags = if (target.extra_rustflags.len > 0)
        try std.fmt.allocPrint(allocator, "-Zunstable-options -Cpanic=immediate-abort {s}", .{target.extra_rustflags})
    else
        "-Zunstable-options -Cpanic=immediate-abort";

    var env = try base_env.clone(allocator);
    try env.put("RUSTFLAGS", rustflags);

    const argv = &.{
        "cargo",
        "+nightly",
        "build",
        "--release",
        "-p",
        "oxc_parser_zig",
        "-p",
        "oxc_semantic_zig",
        "-p",
        "oxc_flat_zig",
        "-Z",
        "build-std=std,panic_abort",
        "--target",
        target.rust_triple,
    };

    if (opts.quiet) {
        const res = try std.process.run(allocator, io, .{
            .argv = argv,
            .cwd = .{ .path = opts.rslib_dir },
            .environ_map = &env,
        });
        if (!res.term.success()) {
            std.log.err("cargo build failed:\n{s}", .{res.stderr});
            return error.CargoFailed;
        }
    } else {
        try spawnAndWait(io, .{
            .argv = argv,
            .cwd = .{ .path = opts.rslib_dir },
            .environ_map = &env,
        });
    }
}

fn packageCrate(
    allocator: std.mem.Allocator,
    io: Io,
    env: *const std.process.Environ.Map,
    opts: Options,
    target: releases.Target,
    crate: releases.Crate,
    out_archive: ?[]const u8,
) !void {
    const zig_exe = opts.zig_exe;
    const cwd = Io.Dir.cwd();
    const release_dir = try std.fs.path.join(allocator, &.{ opts.rslib_dir, "target", target.rust_triple, "release" });
    const raw_name = try target.rawArchiveNameAlloc(allocator, crate.cargo_name);
    const raw_archive = try std.fs.path.join(allocator, &.{ release_dir, raw_name });

    const tmp_dir = try std.fs.path.join(allocator, &.{ release_dir, try std.fmt.allocPrint(allocator, ".pkg-{s}", .{crate.pkg_prefix}) });
    cwd.deleteTree(io, tmp_dir) catch {};
    try cwd.createDirPath(io, tmp_dir);
    defer cwd.deleteTree(io, tmp_dir) catch {};

    // 1. Find and extract the crate's object member from the Cargo staticlib.
    const obj_member = try findArchiveMember(allocator, io, env, zig_exe, raw_archive, crate.cargo_name);
    try spawnAndWait(io, .{
        .argv = &.{ zig_exe, "ar", "x", "--output", tmp_dir, raw_archive, obj_member },
        .environ_map = env,
    });

    // 2. Localize non-exported symbols in-place.
    const extracted_obj = try std.fs.path.join(allocator, &.{ tmp_dir, obj_member });
    const obj_bytes = try cwd.readFileAlloc(io, extracted_obj, allocator, .unlimited);
    try localize.localize(allocator, target.format, obj_bytes, crate.exports);

    // 3. For ELF, run relocatable GC + discard unreferenced locals + strip debug via `zig ld.lld`.
    const final_obj = try std.fs.path.join(allocator, &.{ tmp_dir, try std.fmt.allocPrint(allocator, "{s}.o", .{crate.pkg_prefix}) });
    if (target.format == .elf) {
        const localized_obj = try std.fs.path.join(allocator, &.{ tmp_dir, "localized.o" });
        try cwd.writeFile(io, .{ .sub_path = localized_obj, .data = obj_bytes });

        var lld_argv: std.ArrayList([]const u8) = .empty;
        try lld_argv.appendSlice(allocator, &.{
            zig_exe,
            "ld.lld",
            "-r",
            "--gc-sections",
            "--discard-all",
            "--strip-debug",
        });
        for (crate.exports) |sym| {
            try lld_argv.appendSlice(allocator, &.{ "-u", sym });
        }
        try lld_argv.appendSlice(allocator, &.{ "-o", final_obj, localized_obj });

        try spawnAndWait(io, .{
            .argv = lld_argv.items,
            .environ_map = env,
        });
    } else {
        try cwd.writeFile(io, .{ .sub_path = final_obj, .data = obj_bytes });
    }

    // 4. Repack into a clean static archive with `zig ar rcs`.
    const archive_filename = try std.fmt.allocPrint(allocator, "lib{s}.a", .{crate.pkg_prefix});
    const packaged_archive = try std.fs.path.join(allocator, &.{ tmp_dir, archive_filename });
    try spawnAndWait(io, .{
        .argv = &.{ zig_exe, "ar", "rcs", packaged_archive, final_obj },
        .environ_map = env,
    });

    // 5. Copy to explicit output path if requested (used by `zig build -Dlocal=true`).
    if (out_archive) |dest| {
        if (std.fs.path.dirname(dest)) |parent| {
            try cwd.createDirPath(io, parent);
        }
        try cwd.copyFile(packaged_archive, cwd, dest, io, .{});
    }

    // 6. Package release tarball if requested (used by `zig build rslib`).
    if (opts.dist_dir) |ddir| {
        try cwd.createDirPath(io, ddir);
        const tarball_name = try std.fmt.allocPrint(allocator, "{s}-{s}.tar.gz", .{ crate.pkg_prefix, target.name });
        const tarball_path = try std.fs.path.join(allocator, &.{ ddir, tarball_name });

        try writeTarGz(allocator, io, tarball_path, archive_filename, packaged_archive, crate.header_file);

        const st = try cwd.statFile(io, tarball_path, .{});
        std.log.info("  Packaged {s} ({d} KiB)", .{ tarball_path, st.size / 1024 });
    }
}

fn findArchiveMember(
    allocator: std.mem.Allocator,
    io: Io,
    env: *const std.process.Environ.Map,
    zig_exe: []const u8,
    archive_path: []const u8,
    prefix: []const u8,
) ![]const u8 {
    const res = try std.process.run(allocator, io, .{
        .argv = &.{ zig_exe, "ar", "t", archive_path },
        .environ_map = env,
    });
    if (!res.term.success()) {
        std.log.err("zig ar t {s} failed:\n{s}", .{ archive_path, res.stderr });
        return error.ArFailed;
    }

    var lines = std.mem.splitScalar(u8, res.stdout, '\n');
    while (lines.next()) |raw_line| {
        const line = std.mem.trimEnd(u8, raw_line, "\r");
        if (std.mem.startsWith(u8, line, prefix)) {
            return line;
        }
    }

    std.log.err("Could not find member starting with '{s}' in {s}", .{ prefix, archive_path });
    return error.ArchiveMemberNotFound;
}

fn writeTarGz(
    allocator: std.mem.Allocator,
    io: Io,
    tarball_path: []const u8,
    archive_filename: []const u8,
    archive_disk_path: []const u8,
    header_file: []const u8,
) !void {
    const cwd = Io.Dir.cwd();
    const out_file = try cwd.createFile(io, tarball_path, .{});
    defer out_file.close(io);

    var file_buf: [64 * 1024]u8 = undefined;
    var file_writer = out_file.writer(io, &file_buf);

    const comp_buf = try allocator.alloc(u8, std.compress.flate.max_window_len);
    const comp = try allocator.create(std.compress.flate.Compress);
    comp.* = try std.compress.flate.Compress.init(&file_writer.interface, comp_buf, .gzip, .default);

    var tar_writer: std.tar.Writer = .{ .underlying_writer = &comp.writer };

    try tarAddFile(allocator, io, &tar_writer, archive_filename, archive_disk_path);
    try tarAddFile(allocator, io, &tar_writer, "LICENSE", "LICENSE");
    try tarAddFile(allocator, io, &tar_writer, "THIRD_PARTY_LICENSES", "THIRD_PARTY_LICENSES");

    const header_disk_path = try std.fs.path.join(allocator, &.{ "include", header_file });
    try tarAddFile(allocator, io, &tar_writer, header_file, header_disk_path);

    try tar_writer.finishPedantically();
    try comp.finish();
    try file_writer.flush();
}

fn tarAddFile(
    allocator: std.mem.Allocator,
    io: Io,
    tar_writer: *std.tar.Writer,
    tar_name: []const u8,
    disk_path: []const u8,
) !void {
    const bytes = try Io.Dir.cwd().readFileAlloc(io, disk_path, allocator, .unlimited);
    try tar_writer.writeFileBytes(tar_name, bytes, .{ .mode = 0o644, .mtime = 0 });
}

fn spawnAndWait(io: Io, options: std.process.SpawnOptions) !void {
    var child = try std.process.spawn(io, options);
    defer child.kill(io);
    const term = try child.wait(io);
    if (!term.success()) {
        std.log.err("Command failed: {s}", .{options.argv[0]});
        return error.CommandFailed;
    }
}
