const std = @import("std");
const builtin = @import("builtin");

pub fn addStep(b: *std.Build, target: std.Build.ResolvedTarget, parser: *std.Build.Module, flat: *std.Build.Module) void {
    const exe = b.addExecutable(.{
        .name = "bench-memory",
        .root_module = b.createModule(.{
            .root_source_file = b.path("build/bench-memory.zig"),
            .target = target,
            .optimize = .ReleaseSafe,
            .imports = &.{
                .{ .name = "oxc", .module = parser },
                .{ .name = "oxc_flat", .module = flat },
            },
        }),
    });
    const run = b.addRunArtifact(exe);
    // Only the benchmark needs these files. Zig caches each download independently.
    for (fixtures) |fixture| {
        const fetch = b.addSystemCommand(&.{ "curl", "-fsSL", "--retry", "3", "--max-time", "60", fixture.url, "-o" });
        run.addFileArg(fetch.addOutputFileArg(std.fs.path.basename(fixture.url)));
    }
    run.addPassthruArgs();
    b.step("bench-memory", "Compare peak and retained parser allocations").dependOn(&run.step);
}

const fixtures = [_]struct { label: []const u8, url: []const u8, sha256: []const u8 }{
    .{
        .label = "Lodash",
        .url = "https://cdn.jsdelivr.net/npm/lodash@4.17.21/lodash.js",
        .sha256 = "4c04561befdf653aef017a42ac5addf68ea943cdfca6bdee5ce04e04e8139f54",
    },
    .{
        .label = "Lodash (minified)",
        .url = "https://cdn.jsdelivr.net/npm/lodash@4.17.21/lodash.min.js",
        .sha256 = "a9705dfc47c0763380d851ab1801be6f76019f6b67e40e9b873f8b4a0603f7a9",
    },
    .{
        .label = "TypeScript parser.ts",
        .url = "https://raw.githubusercontent.com/microsoft/TypeScript/v5.9.3/src/compiler/parser.ts",
        .sha256 = "dcddb577aa14f455193ca98c7c069217a0c523466fc777b985a7aefbd8dafc8e",
    },
    .{
        .label = "React index.d.ts",
        .url = "https://cdn.jsdelivr.net/npm/@types/react@19.1.9/index.d.ts",
        .sha256 = "d4d7d3f832882a4b2d611a7eaaa80c780c3342b5732090130fa9af4a40bd051e",
    },
    .{
        .label = "TanStack Router link.tsx",
        .url = "https://raw.githubusercontent.com/TanStack/router/v1.120.5/packages/react-router/src/link.tsx",
        .sha256 = "3e67679882433e93b4d88c6596dccced84a434040e958b396330a982839bcd43",
    },
};

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const args = (try init.minimal.args.toSlice(arena))[1..];
    if (args.len < fixtures.len) return error.MissingFixture;
    const options = args[fixtures.len..];

    var report: std.Io.Writer.Allocating = .init(arena);
    const w = &report.writer;
    if (options.len != 0) {
        if (options.len != 2 or !std.mem.eql(u8, options[0], "--update-readme")) return error.ExpectedUpdateReadmeAndTag;
        try w.print("`{s}` · ", .{options[1]});
    }
    try w.print("`{s}-{s}` · All sizes in KiB\n\n", .{ @tagName(builtin.cpu.arch), @tagName(builtin.os.tag) });
    try w.writeAll(
        \\| Input | Source | Regular peak | Flat peak | Peak savings | Regular retained | Flat retained | Retained savings |
        \\| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
        \\
    );
    for (fixtures, args[0..fixtures.len]) |fixture, path| {
        const name = std.fs.path.basename(fixture.url);
        const source = try std.Io.Dir.cwd().readFileAlloc(init.io, path, arena, .unlimited);
        var digest: [32]u8 = undefined;
        std.crypto.hash.sha2.Sha256.hash(source, &digest, .{});
        if (!std.mem.eql(u8, &std.fmt.bytesToHex(digest, .lower), fixture.sha256)) {
            std.log.err("Unexpected contents for {s}", .{fixture.url});
            return error.ChecksumMismatch;
        }
        const regular = try measure(.regular, name, source);
        const flat = try measure(.flat, name, source);
        try w.print("| [{s}]({s}) | {d:.1} | {d:.1} | {d:.1} | {d:.1}% | {d:.1} | {d:.1} | {d:.1}% |\n", .{
            fixture.label,     fixture.url,    kib(source.len),
            kib(regular.peak), kib(flat.peak), savingsPercent(regular.peak, flat.peak),
            kib(regular.live), kib(flat.live), savingsPercent(regular.live, flat.live),
        });
    }

    if (options.len != 0) try updateReadme(init.io, arena, report.written());
    try std.Io.File.stdout().writeStreamingAll(init.io, report.written());
}

fn kib(bytes: usize) f64 {
    return @as(f64, @floatFromInt(bytes)) / 1024;
}

fn savingsPercent(regular: usize, flat: usize) f64 {
    return 100 * (1 - @as(f64, @floatFromInt(flat)) / @as(f64, @floatFromInt(regular)));
}

fn measure(comptime parser: enum { regular, flat }, name: []const u8, source: []const u8) !Counter {
    const oxc = @import("oxc");
    const Flat = @import("oxc_flat");
    var counter: Counter = .{};
    var result = switch (parser) {
        .regular => oxc.parse(counter.allocator(), source, .{ .source_type = .fromPath(name) }),
        .flat => Flat.parse(counter.allocator(), source, .{ .source_type = .fromPath(name) }),
    };
    const failed = switch (parser) {
        .regular => result.fatal_error or result.diagnostics.len != 0,
        .flat => result.panicked or result.diagnostics.len != 0,
    };
    const snapshot = counter;
    result.deinit();
    if (failed or snapshot.live == 0 or counter.live != 0) {
        std.log.err("{t} parser on {s}: failed={}, retained={d}, leaked={d}", .{
            parser, name, failed, snapshot.live, counter.live,
        });
        return error.InvalidMeasurement;
    }
    return snapshot;
}

const Counter = struct {
    live: usize = 0,
    peak: usize = 0,

    const backing = std.heap.smp_allocator;

    fn allocator(self: *Counter) std.mem.Allocator {
        return .{ .ptr = self, .vtable = &.{
            .alloc = alloc,
            .resize = std.mem.Allocator.noResize,
            .remap = remap,
            .free = free,
        } };
    }

    fn alloc(ctx: *anyopaque, len: usize, alignment: std.mem.Alignment, ra: usize) ?[*]u8 {
        const self: *Counter = @ptrCast(@alignCast(ctx));
        const ptr = backing.rawAlloc(len, alignment, ra) orelse return null;
        self.live += len;
        self.peak = @max(self.peak, self.live);
        return ptr;
    }

    fn remap(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, len: usize, ra: usize) ?[*]u8 {
        const self: *Counter = @ptrCast(@alignCast(ctx));
        // If remap fails, oxc_realloc calls alloc and free, counting both buffers during the copy.
        const ptr = backing.rawRemap(memory, alignment, len, ra) orelse return null;
        self.live = self.live - memory.len + len;
        self.peak = @max(self.peak, self.live);
        return ptr;
    }

    fn free(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, ra: usize) void {
        const self: *Counter = @ptrCast(@alignCast(ctx));
        self.live -= memory.len;
        backing.rawFree(memory, alignment, ra);
    }
};

fn updateReadme(io: std.Io, arena: std.mem.Allocator, report: []const u8) !void {
    const cwd = std.Io.Dir.cwd();
    const readme = try cwd.readFileAlloc(io, "README.md", arena, .unlimited);
    const begin = "<!-- BEGIN memory benchmark -->\n";
    const end = "<!-- END memory benchmark -->";
    const start = (std.mem.indexOf(u8, readme, begin) orelse return error.MissingBenchmarkBlock) + begin.len;
    const stop = std.mem.indexOfPos(u8, readme, start, end) orelse return error.MissingBenchmarkBlock;
    var file = try cwd.createFileAtomic(io, "README.md", .{ .replace = true });
    defer file.deinit(io);
    try file.file.writeStreamingAll(io, readme[0..start]);
    try file.file.writeStreamingAll(io, report);
    try file.file.writeStreamingAll(io, readme[stop..]);
    try file.replace(io);
}
