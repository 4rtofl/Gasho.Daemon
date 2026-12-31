// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The files of a plugin's data-dir that gh is given, as copies (wasm_plugins/data_files.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;

/// GitHub takes 65,536 characters in a body.
pub const MAX_TEXT = 1 << 20;
pub const NOT_IN_DATA_DIR = "gh に渡せるのは、プラグインの data-dir の中の、普通のファイルだけです。";
var COPIES: std.atomic.Value(u64) = .init(0);

/// `args` with copies in the place of the files, and the copies made for this run of gh: removed by `remove`.
pub const Copied = struct {
    args: []const []const u8,
    copies: []const []const u8,

    pub fn remove(c: Copied, io: Io) void {
        for (c.copies) |f| fs.removeQuietly(io, f);
    }
};

extern "c" fn strerror(errnum: c_int) [*:0]const u8;

/// Why a file could not be opened or written, as Rust's io::Error says it.
const Refused = union(enum) {
    os: c_int,
    invalid_input,

    fn text(r: Refused, arena: Allocator) Allocator.Error![]const u8 {
        return switch (r) {
            .os => |n| std.fmt.allocPrint(arena, "{s} (os error {d})", .{ std.mem.span(strerror(n)), n }),
            .invalid_input => "invalid input parameter",
        };
    }
};

fn errno() Refused {
    return .{ .os = std.c._errno().* };
}

/// `args` with a copy in the place of each of `files` (entries with `.index` of the argument and `.start` of the path in
/// it), which must be in `data_dir`; or a sentence for the person in `why`. All in `arena`.
pub fn copied(
    arena: Allocator,
    io: Io,
    data_dir: []const u8,
    args: []const []const u8,
    files: anytype,
    why: *Why,
) error{ Failed, OutOfMemory }!Copied {
    const given = try arena.dupe([]const u8, args);
    var copies: std.ArrayList([]const u8) = .empty;
    errdefer for (copies.items) |f| fs.removeQuietly(io, f);
    try copies.ensureTotalCapacity(arena, files.len);
    for (files) |f| {
        const arg = args[f.index];
        const path = arg[f.start..];
        var not: []const u8 = "";
        const text = read(arena, io, data_dir, path, &not) catch |e| switch (e) {
            error.Failed => return why.fail(arena, "このプラグインは、gh に「{s}」を渡せません。{s}", .{ path, not }),
            error.OutOfMemory => return error.OutOfMemory,
        };
        var refused: Refused = .invalid_input;
        const copy = write(arena, text, &refused) catch |e| switch (e) {
            error.Failed => return why.fail(arena, "gh に渡すファイルを作れませんでした：{s}", .{try refused.text(arena)}),
            error.OutOfMemory => return error.OutOfMemory,
        };
        copies.appendAssumeCapacity(copy);
        given[f.index] = try std.mem.concat(arena, u8, &.{ arg[0..f.start], copy });
    }
    return .{ .args = given, .copies = copies.items };
}

/// The components of `path` after `dir`'s (Path::strip_prefix); null when it is not under it.
fn stripPrefix(dir: []const u8, path: []const u8) ?std.mem.TokenIterator(u8, .scalar) {
    if ((dir.len != 0 and dir[0] == '/') != (path.len != 0 and path[0] == '/')) return null;
    var of = std.mem.tokenizeScalar(u8, dir, '/');
    var it = std.mem.tokenizeScalar(u8, path, '/');
    while (nextPart(&of)) |part| {
        if (!std.mem.eql(u8, part, nextPart(&it) orelse return null)) return null;
    }
    return it;
}

fn nextPart(it: *std.mem.TokenIterator(u8, .scalar)) ?[]const u8 {
    while (it.next()) |part| if (!std.mem.eql(u8, part, ".")) return part;
    return null;
}

fn read(arena: Allocator, io: Io, data_dir: []const u8, path: []const u8, why: *[]const u8) error{ Failed, OutOfMemory }![]const u8 {
    var inside = stripPrefix(data_dir, path) orelse {
        why.* = NOT_IN_DATA_DIR;
        return error.Failed;
    };
    var refused: Refused = .invalid_input;
    const fd = openInside(arena, io, data_dir, &inside, &refused) catch |e| switch (e) {
        error.Failed => {
            why.* = try std.fmt.allocPrint(arena, "{s}（{s}）", .{ NOT_IN_DATA_DIR, try refused.text(arena) });
            return error.Failed;
        },
        error.OutOfMemory => return error.OutOfMemory,
    };
    defer _ = std.c.close(fd);
    const buf = try arena.alloc(u8, MAX_TEXT + 1);
    var n: usize = 0;
    while (n < buf.len) {
        const got = std.c.read(fd, buf[n..].ptr, buf.len - n);
        if (got < 0) {
            if (std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
            why.* = try std.fmt.allocPrint(arena, "読めませんでした：{s}", .{try errno().text(arena)});
            return error.Failed;
        }
        if (got == 0) break;
        n += @intCast(got);
    }
    if (n > MAX_TEXT) {
        why.* = "1 MiB を超えています。";
        return error.Failed;
    }
    return buf[0..n];
}

/// The regular file of `parts` of `dir`, each part opened in the one before it, none of them a symbolic link: what the
/// component puts there meanwhile cannot lead outside.
fn openInside(
    arena: Allocator,
    io: Io,
    dir: []const u8,
    parts: *std.mem.TokenIterator(u8, .scalar),
    refused: *Refused,
) error{ Failed, OutOfMemory }!c_int {
    const z = try arena.dupeSentinel(u8, dir, 0);
    var at = std.c.open(z.ptr, .{ .ACCMODE = .RDONLY, .CLOEXEC = true }, @as(c_uint, 0));
    if (at < 0) {
        refused.* = errno();
        return error.Failed;
    }
    errdefer _ = std.c.close(at);
    var next = nextPart(parts);
    while (next) |part| {
        next = nextPart(parts);
        if (std.mem.eql(u8, part, "..")) {
            refused.* = .invalid_input;
            return error.Failed;
        }
        const name = try arena.dupeSentinel(u8, part, 0);
        // Not blocking: a FIFO waits for a writer when it is opened.
        var flags: std.c.O = .{ .ACCMODE = .RDONLY, .NOFOLLOW = true, .NONBLOCK = true, .CLOEXEC = true };
        if (next != null) flags.DIRECTORY = true;
        const fd = std.c.openat(at, name.ptr, flags, @as(c_uint, 0));
        if (fd < 0) {
            refused.* = errno();
            return error.Failed;
        }
        _ = std.c.close(at);
        at = fd;
    }
    const file: Io.File = .{ .handle = at, .flags = .{ .nonblocking = false } };
    const st = file.stat(io) catch {
        refused.* = .invalid_input;
        return error.Failed;
    };
    if (st.kind != .file) {
        refused.* = .invalid_input;
        return error.Failed;
    }
    return at;
}

/// A new file that only this user may read, with `text`.
fn write(arena: Allocator, text: []const u8, refused: *Refused) error{ Failed, OutOfMemory }![]const u8 {
    const path = try std.fmt.allocPrintSentinel(arena, "{s}/gasho-gh-{d}-{d}-{d}", .{
        util.tmpDir(), std.c.getpid(), util.nowMs(), COPIES.fetchAdd(1, .monotonic),
    }, 0);
    // EXCL: what is there already, a symbolic link too, is not written to.
    const fd = std.c.open(path.ptr, .{ .ACCMODE = .WRONLY, .CREAT = true, .EXCL = true, .CLOEXEC = true }, @as(c_uint, 0o600));
    if (fd < 0) {
        refused.* = errno();
        return error.Failed;
    }
    defer _ = std.c.close(fd);
    var n: usize = 0;
    while (n < text.len) {
        const done = std.c.write(fd, text[n..].ptr, text.len - n);
        if (done < 0) {
            if (std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
            refused.* = errno();
            _ = std.c.unlink(path.ptr);
            return error.Failed;
        }
        n += @intCast(done);
    }
    return path;
}

const testing = std.testing;
const At = struct { index: usize, start: usize };

fn givenArg(arena: Allocator, data_dir: []const u8, arg: []const u8) !struct { before: []const u8, text: []const u8, copy: []const u8 } {
    const io = testing.io;
    const start = std.mem.findScalar(u8, arg, '/') orelse arg.len;
    var why: Why = .{};
    const got = try copied(arena, io, data_dir, &.{ "comment", arg }, &[_]At{.{ .index = 1, .start = start }}, &why);
    try testing.expectEqualStrings("comment", got.args[0]);
    const copy = got.copies[0];
    const text = try fs.readFile(arena, io, got.args[1][start..]);
    got.remove(io);
    try testing.expect(!fs.exists(io, copy));
    return .{ .before = got.args[1][0..start], .text = text, .copy = copy };
}

test "a file of the data dir is given as a copy" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const io = testing.io;
    var dir: fs.TempDir = try .init(io, testing.allocator, "gasho-data");
    defer dir.deinit();
    const data = try dir.join(arena, "data");
    try Io.Dir.cwd().createDirPath(io, try dir.join(arena, "data/tmp"));
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try dir.join(arena, "data/tmp/body.md"), .data = "本文" });
    for ([_][]const u8{ "", "--body-file=", "body=@" }) |before| {
        const got = try givenArg(arena, data, try std.fmt.allocPrint(arena, "{s}{s}/tmp/body.md", .{ before, data }));
        try testing.expectEqualStrings(before, got.before);
        try testing.expectEqualStrings("本文", got.text);
        try testing.expect(!std.mem.startsWith(u8, got.copy, data));
    }
}

extern "c" fn mkfifo(path: [*:0]const u8, mode: c_uint) c_int;

test "nothing outside the data dir is given" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const io = testing.io;
    var dir: fs.TempDir = try .init(io, testing.allocator, "gasho-data");
    defer dir.deinit();
    const data = try dir.join(arena, "data");
    try Io.Dir.cwd().createDirPath(io, try dir.join(arena, "data/folder"));
    const secret = try dir.join(arena, "secret");
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = secret, .data = "secret" });
    for ([_][2][]const u8{ .{ secret, "data/link" }, .{ dir.path, "data/up" } }) |l| {
        const to = try arena.dupeSentinel(u8, l[0], 0);
        const from = try arena.dupeSentinel(u8, try dir.join(arena, l[1]), 0);
        try testing.expectEqual(0, std.c.symlink(to.ptr, from.ptr));
    }
    const large = try arena.alloc(u8, MAX_TEXT + 1);
    @memset(large, 'a');
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try dir.join(arena, "data/large"), .data = large });
    const fifo = try arena.dupeSentinel(u8, try dir.join(arena, "data/fifo"), 0);
    try testing.expectEqual(0, mkfifo(fifo.ptr, 0o600));
    const in = struct {
        fn in(a: Allocator, d: []const u8, tail: []const u8) ![]const u8 {
            return std.mem.concat(a, u8, &.{ d, tail });
        }
    }.in;
    for ([_][]const u8{
        secret,
        try in(arena, data, "/../secret"),
        try in(arena, data, "/link"),
        try in(arena, data, "/up/secret"),
        try in(arena, data, "/folder"),
        try in(arena, data, "/fifo"),
        try in(arena, data, "/none"),
        try in(arena, data, "/large"),
        try in(arena, data, "2/secret"),
        data,
        "-",
        "body.md",
    }) |arg| {
        try testing.expectError(error.Failed, givenArg(arena, data, arg));
    }
}
