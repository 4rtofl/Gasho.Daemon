// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-plugin-host check <hub.wasm>`: runs a hub part once (plugin-host/src/check.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const protocol = @import("../../proto/protocol.zig");
const api = @import("../wasm/api.zig");
const cache = @import("../wasm/cache.zig");
const parts_mod = @import("parts.zig");
const HubParts = parts_mod.HubParts;

fn maxRss() u64 {
    const u = std.posix.getrusage(std.posix.rusage.SELF);
    const rss = std.math.cast(u64, u.maxrss) orelse 0;
    return if (@import("builtin").os.tag == .macos) rss else rss * 1024;
}

/// A new folder under `parent` that only this user can enter.
pub fn workDir(arena: Allocator, io: Io, parent: []const u8) ![]const u8 {
    var random: [8]u8 = undefined;
    for (0..32) |_| {
        io.random(&random);
        const path = try std.fmt.allocPrint(arena, "{s}/gasho-plugin-host-check-{x}", .{ parent, random });
        const z = try arena.dupeSentinel(u8, path, 0);
        if (std.c.mkdir(z, 0o700) == 0) {
            try fs.setMode(io, path, 0o700);
            return path;
        }
        if (std.c.errno(-1) != .EXIST) return error.Failed;
    }
    return error.Failed;
}

fn line(text: []const u8, fd: c_int) void {
    var rest = text;
    while (rest.len > 0) {
        const n = std.c.write(fd, rest.ptr, rest.len);
        if (n <= 0) return;
        rest = rest[@intCast(n)..];
    }
}

fn quiet(_: *anyopaque, _: protocol.PluginHostToHub) void {}

pub fn main(gpa: Allocator, io: Io, arena: Allocator, args: []const []const u8, environ: std.process.Environ) u8 {
    var why: []const u8 = "";
    const out = run(gpa, io, arena, args, environ, &why) catch |e| {
        const said = if (e == error.Failed) why else @errorName(e);
        line(std.fmt.allocPrint(arena, "gasho-plugin-host check: {s}\n", .{said}) catch "gasho-plugin-host check: out of memory\n", 2);
        return 1;
    };
    line(out, 1);
    return 0;
}

fn run(gpa: Allocator, io: Io, arena: Allocator, args: []const []const u8, environ: std.process.Environ, why: *[]const u8) ![]const u8 {
    if (args.len != 1) {
        why.* = "gasho-plugin-host check <hub.wasm>";
        return error.Failed;
    }
    const file = args[0];
    const path = fs.canonicalize(arena, io, file) catch |e| {
        why.* = try std.fmt.allocPrint(arena, "{s}: {t}", .{ file, e });
        return error.Failed;
    };
    const bytes = fs.readFile(arena, io, path) catch |e| {
        why.* = try std.fmt.allocPrint(arena, "{s}: {t}", .{ file, e });
        return error.Failed;
    };
    const sha = cache.sha256Hex(bytes);
    const tmp = if (environ.getPosix("TMPDIR")) |t| (if (t.len > 0) @as([]const u8, t) else "/tmp") else "/tmp";
    const dir = workDir(arena, io, std.mem.trimEnd(u8, tmp, "/")) catch |e| {
        why.* = try std.fmt.allocPrint(arena, "$TMPDIR: {t}", .{e});
        return error.Failed;
    };
    defer std.Io.Dir.cwd().deleteTree(io, dir) catch {};
    const before = maxRss();
    var nothing: u8 = 0;
    const parts = try HubParts.create(gpa, io, try std.fmt.allocPrint(arena, "{s}/cache", .{dir}), .{ .ctx = &nothing, .send = quiet });
    defer parts.destroy();
    try parts.start(.{
        .plugin = "check",
        .version = "0.0.0",
        .api = api.version,
        .sha256 = &sha,
        .path = path,
        .data_dir = try std.fmt.allocPrint(arena, "{s}/data/check", .{dir}),
    });
    const from = Io.Clock.awake.now(io);
    while (true) {
        const status = try parts.status(arena);
        var running = true;
        for (status) |s| {
            if (s.state == .failed) {
                why.* = s.@"error" orelse "";
                return error.Failed;
            }
            if (s.state != .running) running = false;
        }
        if (running) break;
        if (from.untilNow(io, .awake).toSeconds() > 120) {
            why.* = "component が動き出しませんでした。";
            return error.Failed;
        }
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    const ran: u64 = @intCast(from.untilNow(io, .awake).toMilliseconds());
    const request = parts.request(arena, "check", "echo", try json.parse(arena, "{\"check\":true}"), .{ .kind = "read", .caller = "app" }, 30_000);
    const echo = switch (try parts.finishRequest(arena, request)) {
        .ok => |v| v,
        .fail => |f| {
            why.* = f.@"error";
            return error.Failed;
        },
    };
    const asked = try parts.asked.ask("check", "check");
    defer asked.deinit(gpa);
    const drawn = try parts.draw(arena, asked, .{
        .slot = "page",
        .id = "ok",
        .app = .{ .kind = "check", .revision = 2, .settings = "{}" },
    });
    const tree = switch (drawn) {
        .ok => |d| d.tree,
        .fail => |f| {
            why.* = f;
            return error.Failed;
        },
    };
    parts.stopAll();
    const result = try json.from(arena, .{
        .echo = echo orelse json.Value.null,
        .tree = tree,
        .startedInMs = ran,
        .maxRssBefore = before,
        .maxRssAfter = maxRss(),
    });
    return std.fmt.allocPrint(arena, "{s}\n", .{try json.stringifyAlloc(arena, result)});
}

test "check runs in a new folder only its user can enter" {
    var arena_: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    const io = std.testing.io;
    var tmp = try fs.TempDir.init(io, std.testing.allocator, "check");
    defer tmp.deinit();
    const parent = try tmp.join(arena, "");
    const p = std.mem.trimEnd(u8, parent, "/");
    const a = try workDir(arena, io, p);
    const b = try workDir(arena, io, p);
    try std.testing.expect(!std.mem.eql(u8, a, b));
    for ([_][]const u8{ a, b }) |d| {
        try std.testing.expectEqualStrings(p, std.fs.path.dirname(d).?);
        const stat = try std.Io.Dir.cwd().statFile(io, d, .{});
        try std.testing.expectEqual(@as(std.posix.mode_t, 0o700), stat.permissions.toMode() & 0o777);
    }
}
