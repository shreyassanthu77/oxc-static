const std = @import("std");
const releases = @import("releases.zig");

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;

    var args = try init.minimal.args.iterateAllocator(arena);
    _ = args.skip();

    const zig_exe = args.next() orelse return error.MissingZigExe;
    const tag = args.next() orelse return error.MissingTag;

    const download_base = releases.repo ++ "/releases/download";

    var wg: std.Io.Group = .init;
    defer wg.cancel(io);

    for (releases.dependency_names, releases.release_artifact_names) |dep_name, artifact_name| {
        const url = try std.fmt.allocPrint(arena, "{s}/{s}/{s}", .{ download_base, tag, artifact_name });
        const save_arg = try std.fmt.allocPrint(arena, "--save={s}", .{dep_name});
        std.log.info("Running zig fetch {s} {s}", .{ save_arg, url });
        wg.async(io, fetch, .{ io, init.environ_map, zig_exe, save_arg, url });
    }

    try wg.await(io);
}

fn fetch(
    io: std.Io,
    env_map: *const std.process.Environ.Map,
    zig_exe: []const u8,
    save_arg: []const u8,
    url: []const u8,
) !void {
    var p = std.process.spawn(io, .{
        .argv = &.{ zig_exe, "fetch", save_arg, url },
        .create_no_window = true,
        .environ_map = env_map,
    }) catch |err| switch (err) {
        error.Canceled => return error.Canceled,
        else => {
            std.log.err("Failed to fetch {s} {s}: {t}", .{ save_arg, url, err });
            return error.Canceled;
        },
    };

    defer p.kill(io);
    const res = p.wait(io) catch |err| switch (err) {
        error.Canceled => return error.Canceled,
        else => {
            std.log.err("Failed to fetch {s} {s}: {t}", .{ save_arg, url, err });
            return error.Canceled;
        },
    };

    if (!res.success()) {
        std.log.err("Failed to fetch {s} {s}: exit code {d}", .{ save_arg, url, res.exited });
        return error.Canceled;
    }
}
