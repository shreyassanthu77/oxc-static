const std = @import("std");
const releases = @import("releases.zig");

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;

    var args = try init.minimal.args.iterateAllocator(arena);
    _ = args.skip();

    const zig_exe = args.next() orelse return error.MissingZigExe;
    const tag = args.next() orelse return error.MissingTag;
    const from_dist = if (args.next()) |arg| std.mem.eql(u8, arg, "--from-dist") else false;

    const download_base = releases.repo ++ "/releases/download";

    // Fetch hashes concurrently, then write the manifest once. Concurrent
    // `zig fetch --save` processes can overwrite each other's changes.
    var archives: [releases.dependency_names.len]Archive = undefined;
    var wg: std.Io.Group = .init;
    defer wg.cancel(io);

    for (&archives, releases.release_artifact_names) |*archive, artifact_name| {
        archive.* = .{ .url = try std.fmt.allocPrint(arena, "{s}/{s}/{s}", .{ download_base, tag, artifact_name }) };
        // Before publishing, seed Zig's cache from the exact tarballs to be
        // uploaded. The manifest still records the public download URLs.
        const source = if (from_dist) try std.fs.path.join(arena, &.{ "dist", artifact_name }) else archive.url;
        wg.async(io, fetch, .{ init, zig_exe, source, archive });
    }

    try wg.await(io);
    const cwd = std.Io.Dir.cwd();
    const path = "build.zig.zon";
    const manifest = try cwd.readFileAlloc(io, path, arena, .unlimited);
    const begin = "        // BEGIN release archives (zig build update-zon)\n";
    const end = "        // END release archives";
    const start = (std.mem.indexOf(u8, manifest, begin) orelse return error.MissingReleaseBlock) + begin.len;
    const stop = std.mem.indexOfPos(u8, manifest, start, end) orelse return error.MissingReleaseBlock;

    var output: std.Io.Writer.Allocating = .init(arena);
    const w = &output.writer;
    try w.writeAll(manifest[0..start]);
    for (releases.dependency_names, archives) |name, archive| {
        try w.print(
            \\        .{s} = .{{
            \\            .url = "{f}",
            \\            .hash = "{f}",
            \\            .lazy = true,
            \\        }},
            \\
        , .{ name, std.zig.fmtString(archive.url), std.zig.fmtString(archive.hash orelse return error.FetchFailed) });
    }
    try w.writeAll(manifest[stop..]);
    var file = try cwd.createFileAtomic(io, path, .{ .replace = true });
    defer file.deinit(io);
    try file.file.writeStreamingAll(io, output.written());
    try file.replace(io);
}

const Archive = struct {
    url: []const u8,
    hash: ?[]const u8 = null,
};

fn fetch(init: std.process.Init, zig_exe: []const u8, source: []const u8, archive: *Archive) std.Io.Cancelable!void {
    const res = std.process.run(init.arena.allocator(), init.io, .{
        .argv = &.{ zig_exe, "fetch", source },
        .environ_map = init.environ_map,
    }) catch |err| {
        if (err == error.Canceled) return error.Canceled;
        std.log.err("Failed to fetch {s}: {t}", .{ source, err });
        return;
    };
    const hash = std.mem.trim(u8, res.stdout, " \r\n\t");
    if (!res.term.success() or hash.len == 0) {
        std.log.err("Failed to fetch {s}: {s}", .{ source, res.stderr });
        return;
    }
    archive.hash = hash;
}
