// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The images that the plugins' screens show (wasm_plugins/assets.rs). They are kept by their SHA-256.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const log = @import("../../base/log.zig");
const media = @import("../../repo/media.zig");
const p = @import("../../proto/generated.zig");
const cache = @import("../wasm/cache.zig");

/// The most a plugin may keep.
pub const MAX_BYTES: u64 = 100_000_000;

/// "image/png" … of what starts as one; null for anything else.
pub fn imageType(start: []const u8) ?[]const u8 {
    const eql = std.mem.startsWith;
    if (eql(u8, start, "\x89PNG\r\n\x1a\n")) return "image/png";
    if (eql(u8, start, "\xff\xd8\xff")) return "image/jpeg";
    if (eql(u8, start, "GIF87a") or eql(u8, start, "GIF89a")) return "image/gif";
    if (start.len >= 12 and eql(u8, start, "RIFF") and std.mem.eql(u8, start[8..12], "WEBP")) return "image/webp";
    return null;
}

fn notThere(out: *media.Failed) media.Error {
    out.* = .{ .text = "この画像はありません。", .not_found = true };
    return error.Failed;
}

/// Notes that the image was used now: by its time of access, so that the time of its content stays.
fn used(io: Io, file: Io.File) void {
    file.setTimestamps(io, .{ .access_timestamp = .now }) catch {};
}

pub const Assets = struct {
    gpa: Allocator,
    io: Io,
    /// `<plugin's id>/<SHA-256>` under it.
    dir: []const u8,
    max: u64,
    mutex: Io.Mutex = .init,
    /// The plugins that are there: no other one keeps or shows an image.
    plugins: std.StringHashMapUnmanaged(void) = .empty,

    /// `dir` must outlive it. Tests give a smaller `max` than MAX_BYTES.
    pub fn init(gpa: Allocator, io: Io, dir: []const u8, max: u64) Assets {
        return .{ .gpa = gpa, .io = io, .dir = dir, .max = max };
    }

    pub fn deinit(a: *Assets) void {
        a.forget();
        a.plugins.deinit(a.gpa);
    }

    fn forget(a: *Assets) void {
        var it = a.plugins.keyIterator();
        while (it.next()) |k| a.gpa.free(k.*);
        a.plugins.clearRetainingCapacity();
    }

    /// The plugins that are there now: the images of any other one go.
    pub fn only(a: *Assets, plugins: []const []const u8) Allocator.Error!void {
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        a.forget();
        for (plugins) |name| {
            const got = try a.plugins.getOrPut(a.gpa, name);
            if (got.found_existing) continue;
            got.key_ptr.* = a.gpa.dupe(u8, name) catch |e| {
                a.plugins.removeByPtr(got.key_ptr);
                return e;
            };
        }
        var dir = Io.Dir.cwd().openDir(a.io, a.dir, .{ .iterate = true }) catch return;
        defer dir.close(a.io);
        var it = dir.iterate();
        while (it.next(a.io) catch null) |e| {
            if (a.plugins.contains(e.name)) continue;
            dir.deleteTree(a.io, e.name) catch |err| log.log("the images of a plugin that was removed could not be removed: {t}", .{err});
        }
    }

    fn there(a: *Assets, plugin: []const u8) bool {
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        return a.plugins.contains(plugin);
    }

    /// Keeps the image `bytes` of `plugin`, whose SHA-256 is `name`; what is no such image is not kept.
    pub fn keep(a: *Assets, plugin: []const u8, name: []const u8, bytes: []const u8) void {
        var arena_state: std.heap.ArenaAllocator = .init(a.gpa);
        defer arena_state.deinit();
        const arena = arena_state.allocator();
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        if (!a.plugins.contains(plugin) or imageType(bytes) == null) return;
        const dir = std.fs.path.join(arena, &.{ a.dir, plugin }) catch return;
        const path = std.fs.path.join(arena, &.{ dir, name }) catch return;
        if (Io.Dir.cwd().openFile(a.io, path, .{})) |f| {
            defer f.close(a.io);
            if (f.stat(a.io)) |st| {
                if (st.size == bytes.len) return used(a.io, f);
            } else |_| {}
        } else |_| {}
        // The images of private repositories: for this user alone.
        const made: anyerror!void = if (fs.makeDirs(a.io, dir, 0o700)) cache.writeAtomic(arena, a.io, path, bytes) else |e| e;
        made catch |e| return log.log("plugin {s}: an image it shows could not be kept: {t}", .{ plugin, e });
        if (Io.Dir.cwd().openFile(a.io, path, .{})) |f| {
            used(a.io, f);
            f.close(a.io);
        } else |_| {}
        a.prune(arena, dir, name) catch {};
    }

    const Kept = struct {
        atime: i96,
        len: u64,
        name: []const u8,

        fn older(_: void, x: Kept, y: Kept) bool {
            if (x.atime != y.atime) return x.atime < y.atime;
            if (x.len != y.len) return x.len < y.len;
            return std.mem.lessThan(u8, x.name, y.name);
        }
    };

    /// Removes the images not used for the longest until the others are small enough: never `newest`.
    fn prune(a: *Assets, arena: Allocator, path: []const u8, newest: []const u8) !void {
        var dir = try Io.Dir.cwd().openDir(a.io, path, .{ .iterate = true });
        defer dir.close(a.io);
        var files: std.ArrayList(Kept) = .empty;
        var bytes: u64 = 0;
        var it = dir.iterate();
        while (try it.next(a.io)) |e| {
            const st = dir.statFile(a.io, e.name, .{ .follow_symlinks = false }) catch continue;
            const atime = st.atime orelse continue;
            try files.append(arena, .{ .atime = atime.nanoseconds, .len = st.size, .name = try arena.dupe(u8, e.name) });
            bytes += st.size;
        }
        std.mem.sort(Kept, files.items, {}, Kept.older);
        for (files.items) |f| {
            if (bytes <= a.max) break;
            if (std.mem.eql(u8, f.name, newest)) continue;
            dir.deleteFile(a.io, f.name) catch continue;
            bytes -= f.len;
        }
    }

    /// Part of the image `name` of `plugin` (plugin.asset.get), as media.get's. Why not, in `out`.
    pub fn read(
        a: *Assets,
        arena: Allocator,
        plugin: []const u8,
        name: []const u8,
        offset: i64,
        length: i64,
        out: *media.Failed,
    ) media.Error!p.MediaPart {
        if (!cache.isSha256(name) or !a.there(plugin)) return notThere(out);
        const path = try std.fs.path.join(arena, &.{ a.dir, plugin, name });
        const z = try arena.dupeSentinel(u8, path, 0);
        const fd = std.c.open(z.ptr, .{ .ACCMODE = .RDONLY, .NONBLOCK = true, .CLOEXEC = true }, @as(c_uint, 0));
        if (fd < 0) return notThere(out);
        var start: [16]u8 = undefined;
        var n: usize = 0;
        {
            const f: Io.File = .{ .handle = fd, .flags = .{ .nonblocking = false } };
            defer f.close(a.io);
            while (n < start.len) {
                const got = std.c.read(fd, start[n..].ptr, start.len - n);
                if (got < 0) return notThere(out);
                if (got == 0) break;
                n += @intCast(got);
            }
            used(a.io, f);
        }
        const mime = imageType(start[0..n]) orelse return notThere(out);
        return media.readPartAs(arena, a.io, path, mime, offset, length, out);
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

/// An image of `len` bytes that starts as a PNG does, unlike the others of another `n`.
fn png(arena: Allocator, n: u8, len: usize) ![]const u8 {
    const b = try arena.alloc(u8, len);
    @memset(b, 0);
    @memcpy(b[0..8], "\x89PNG\r\n\x1a\n");
    b[8] = n;
    return b;
}

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    images: []const u8,
    a: Assets,

    fn init(x: *Fixture, max: u64, plugins: []const []const u8) !void {
        x.arena = .init(testing.allocator);
        x.dir = try .init(testing.io, testing.allocator, "gasho-assets");
        x.images = try x.dir.join(x.arena.allocator(), "images");
        x.a = .init(testing.allocator, testing.io, x.images, max);
        try x.a.only(plugins);
    }

    fn deinit(x: *Fixture) void {
        x.a.deinit();
        x.dir.deinit();
        x.arena.deinit();
    }

    fn keep(x: *Fixture, plugin: []const u8, bytes: []const u8) ![]const u8 {
        const hex = cache.sha256Hex(bytes);
        const name = try x.arena.allocator().dupe(u8, &hex);
        x.a.keep(plugin, name, bytes);
        return name;
    }

    fn read(x: *Fixture, plugin: []const u8, name: []const u8, offset: i64, length: i64) !p.MediaPart {
        var out: media.Failed = .{};
        return x.a.read(x.arena.allocator(), plugin, name, offset, length, &out);
    }

    fn notFound(x: *Fixture, plugin: []const u8, name: []const u8) !void {
        var out: media.Failed = .{};
        try testing.expectError(error.Failed, x.a.read(x.arena.allocator(), plugin, name, 0, 10, &out));
        try testing.expect(out.not_found);
    }
};

test "an image is read part by part also after gasho daemon started again" {
    var x: Fixture = undefined;
    try x.init(MAX_BYTES, &.{"p"});
    defer x.deinit();
    const arena = x.arena.allocator();
    const image = try png(arena, 1, 3000);
    const name = try x.keep("p", image);
    x.a.deinit();
    x.a = .init(testing.allocator, testing.io, x.images, MAX_BYTES);
    try x.a.only(&.{"p"});
    var got: std.ArrayList(u8) = .empty;
    const decoder = std.base64.standard.Decoder;
    for ([_]i64{ 0, 1000, 2000, 3000 }) |offset| {
        const part = try x.read("p", name, offset, 1000);
        try testing.expectEqualStrings("image/png", part.mime);
        try testing.expectEqual(3000, part.size);
        try testing.expectEqual(offset, part.offset);
        const bytes = try arena.alloc(u8, try decoder.calcSizeForSlice(part.data));
        try decoder.decode(bytes, part.data);
        try got.appendSlice(arena, bytes);
    }
    try testing.expectEqualSlices(u8, image, got.items);
    const part = try x.read("p", name, 0, 0);
    try testing.expectEqual(3000, part.size);
    try testing.expectEqualStrings("", part.data);
}

test "an image of another plugin or of no such name is not found" {
    var x: Fixture = undefined;
    try x.init(MAX_BYTES, &.{ "p", "q" });
    defer x.deinit();
    const arena = x.arena.allocator();
    const image = try png(arena, 1, 100);
    const name = try x.keep("p", image);
    try Io.Dir.cwd().writeFile(testing.io, .{ .sub_path = try x.dir.join(arena, "secret"), .data = image });
    const other = cache.sha256Hex("other");
    const upper = try std.ascii.allocUpperString(arena, name);
    for ([_][2][]const u8{
        .{ "q", name },
        .{ "p", &other },
        .{ "p", upper },
        .{ "p", "../../secret" },
        .{ "p", "" },
        .{ "../images/p", name },
        .{ "", name },
    }) |c| try x.notFound(c[0], c[1]);
    _ = try x.read("p", name, 0, 10);
}

/// The clock of a file's times may be coarse.
fn wait() !void {
    try testing.io.sleep(.fromMilliseconds(20), .awake);
}

test "the images not used for the longest go first" {
    var x: Fixture = undefined;
    try x.init(1000, &.{ "p", "q" });
    defer x.deinit();
    const arena = x.arena.allocator();
    const of_q = try x.keep("q", try png(arena, 1, 400));
    try wait();
    const first = try x.keep("p", try png(arena, 1, 400));
    try wait();
    const second = try x.keep("p", try png(arena, 2, 400));
    try wait();
    // Used again: the second is now the one not used for the longest.
    _ = try x.read("p", first, 0, 1);
    try wait();
    const third = try x.keep("p", try png(arena, 3, 400));
    try x.notFound("p", second);
    for ([_][2][]const u8{ .{ "p", first }, .{ "p", third }, .{ "q", of_q } }) |c| _ = try x.read(c[0], c[1], 0, 1);
    try testing.expectEqual(100_000_000, MAX_BYTES);
}

test "the images of a plugin that was removed go" {
    var x: Fixture = undefined;
    try x.init(MAX_BYTES, &.{ "p", "q" });
    defer x.deinit();
    const arena = x.arena.allocator();
    const image = try png(arena, 1, 100);
    const name = try x.keep("p", image);
    _ = try x.keep("q", image);
    try x.a.only(&.{"q"});
    _ = try x.keep("p", image);
    try testing.expect(!fs.exists(testing.io, try std.fs.path.join(arena, &.{ x.images, "p" })));
    try x.a.only(&.{ "p", "q" });
    try x.notFound("p", name);
    _ = try x.read("q", name, 0, 1);
}

test "only the images a browser shows safely are given" {
    var x: Fixture = undefined;
    try x.init(MAX_BYTES, &.{"p"});
    defer x.deinit();
    const arena = x.arena.allocator();
    for ([_][2][]const u8{
        .{ "image/png", try png(arena, 1, 20) },
        .{ "image/jpeg", "\xff\xd8\xff\xe0 jpeg" },
        .{ "image/gif", "GIF89a gif" },
        .{ "image/gif", "GIF87a gif" },
        .{ "image/webp", "RIFF\x10\x00\x00\x00WEBPVP8 " },
    }) |c| {
        const name = try x.keep("p", c[1]);
        try testing.expectEqualStrings(c[0], (try x.read("p", name, 0, 10)).mime);
    }
    for ([_][]const u8{
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>", "<!doctype html>", "RIFF\x10\x00\x00\x00WAVEfmt ", "",
    }) |other| {
        const name = try x.keep("p", other);
        try x.notFound("p", name);
        try Io.Dir.cwd().createDirPath(testing.io, try std.fs.path.join(arena, &.{ x.images, "p" }));
        try Io.Dir.cwd().writeFile(testing.io, .{ .sub_path = try std.fs.path.join(arena, &.{ x.images, "p", name }), .data = other });
        try x.notFound("p", name);
    }
}
