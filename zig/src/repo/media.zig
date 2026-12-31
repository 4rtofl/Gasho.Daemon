// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The files Claude sends to the person with Claude Code's SendUserFile tool, for the conversation on the Gasho screen
//! (media.rs): what each is shown as, and the parts of them that the Gasho server asks for as a browser shows or
//! downloads them. The files are read where they are on the working server, when they are asked for. The daemon checks
//! that a file is one the session may read before reading it.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");
const files = @import("files.zig");

/// The tool, and the most files one call names that are shown (Claude sends a few at a time).
pub const send_file_tool = "SendUserFile";
const max_files_per_call: usize = 50;
const max_path: usize = 4096;

/// The most a part of a file can hold: about 1.4 MB as base64, well within a WebSocket message (16 MB).
pub const max_media_part: i64 = 1024 * 1024;

/// The type a browser is told for a file that is neither an image nor a video.
const other_mime = "application/octet-stream";

const Type = struct { kind: p.SentFileKind, mime: []const u8 };

/// Images and videos, by the extension of their names, and the type a browser is told. SVG is shown as an image too
/// (it runs no script there). Any other file is told as bytes only, for a browser to download.
fn mediaType(file: []const u8) ?Type {
    const ext = extname(file);
    const table = [_]struct { []const u8, p.SentFileKind, []const u8 }{
        .{ ".png", .image, "image/png" },       .{ ".jpg", .image, "image/jpeg" },
        .{ ".jpeg", .image, "image/jpeg" },     .{ ".gif", .image, "image/gif" },
        .{ ".webp", .image, "image/webp" },     .{ ".avif", .image, "image/avif" },
        .{ ".bmp", .image, "image/bmp" },       .{ ".svg", .image, "image/svg+xml" },
        .{ ".mp4", .video, "video/mp4" },       .{ ".m4v", .video, "video/mp4" },
        .{ ".mov", .video, "video/quicktime" }, .{ ".webm", .video, "video/webm" },
        .{ ".ogv", .video, "video/ogg" },
    };
    for (table) |row| if (std.ascii.eqlIgnoreCase(ext, row[0])) return .{ .kind = row[1], .mime = row[2] };
    return null;
}

/// The type a browser is told of the file `file`, by its name.
pub fn mimeOf(file: []const u8) []const u8 {
    return if (mediaType(file)) |m| m.mime else other_mime;
}

/// `path.extname(p)`: from the last "." of the last part of the path, unless the part starts with it.
pub fn extname(path_in: []const u8) []const u8 {
    const path = std.mem.trimEnd(u8, path_in, "/");
    const base = if (std.mem.findScalarLast(u8, path, '/')) |i| path[i + 1 ..] else path;
    const dot = std.mem.findScalarLast(u8, base, '.') orelse return "";
    return if (dot == 0) "" else base[dot..];
}

/// `path.normalize(p)` of an absolute path: without "." and "..", and the slashes doubled, keeping a trailing one.
fn normalizeAbs(arena: Allocator, path: []const u8) Allocator.Error![]const u8 {
    const out = try util.resolve(arena, path);
    if (std.mem.endsWith(u8, path, "/") and !std.mem.eql(u8, out, "/")) return std.mem.concat(arena, u8, &.{ out, "/" });
    return out;
}

/// What a file is shown as, by the extension of its name.
pub fn sentFileKind(file: []const u8) p.SentFileKind {
    return if (mediaType(file)) |m| m.kind else .file;
}

/// The files a call of SendUserFile names (`files`, from `cwd` when not absolute), or null when its input is not that
/// shape (an older or newer Claude Code): the call is then shown as a tool call. In `arena`.
pub fn sentFiles(arena: Allocator, input: ?json.Value, cwd: ?[]const u8) Allocator.Error!?[]const p.SentFile {
    const i = input orelse return null;
    if (i != .object) return null;
    const list = json.Value.asArray(i.object.get("files")) orelse return null;
    if (list.len == 0) return null;
    for (list) |v| if (v != .string) return null;
    var out: std.ArrayList(p.SentFile) = .empty;
    for (list[0..@min(list.len, max_files_per_call)]) |v| {
        const given = v.string;
        const path = js.trim(given);
        const abs: ?[]const u8 = if (std.mem.startsWith(u8, path, "/"))
            try normalizeAbs(arena, path)
        else if (cwd) |c|
            if (std.mem.startsWith(u8, c, "/") and path.len > 0) try util.resolve(arena, try std.fmt.allocPrint(arena, "{s}/{s}", .{ c, path })) else null
        else
            null;
        if (abs) |a| if (util.jsLen(a) <= max_path and std.mem.findScalar(u8, a, 0) == null) {
            try out.append(arena, .{ .kind = sentFileKind(a), .path = a });
            continue;
        };
        try out.append(arena, .{ .path = given, .kind = .file });
    }
    return out.items;
}

/// Why a file Claude sent cannot be read (`not_found`: it is not there), for the person who wants to see it.
pub const Failed = struct {
    text: []const u8 = "",
    not_found: bool = false,
};

pub const Error = error{ Failed, OutOfMemory, Canceled };

fn fail(out: *Failed, text: []const u8) error{Failed} {
    out.* = .{ .text = text };
    return error.Failed;
}

const not_a_file = "ふつうのファイルではありません。";

fn failedBy(arena: Allocator, e: std.c.E, err: anyerror, out: *Failed) error{ Failed, OutOfMemory } {
    switch (e) {
        .NOENT, .NOTDIR => out.* = .{ .text = "ファイルがありません（消されたか、移された）。", .not_found = true },
        .ACCES, .PERM => out.* = .{ .text = "ファイルを読む権限がありません。" },
        .ISDIR => out.* = .{ .text = "フォルダーです。" },
        else => out.* = .{ .text = try std.fmt.allocPrint(arena, "ファイルを読めませんでした：{s}", .{try common.osError(arena, err)}) },
    }
    return error.Failed;
}

fn failedByError(arena: Allocator, e: anyerror, out: *Failed) error{ Failed, OutOfMemory } {
    return failedBy(arena, common.errnoOf(e) orelse .SUCCESS, e, out);
}

extern "c" fn strerror(errnum: c_int) [*:0]u8;

fn failedByErrno(arena: Allocator, out: *Failed) error{ Failed, OutOfMemory } {
    const e: std.c.E = @fromBackingInt(@intCast(std.c._errno().*));
    switch (e) {
        .NOENT, .NOTDIR, .ACCES, .PERM, .ISDIR => return failedBy(arena, e, error.Unexpected, out),
        else => {
            out.* = .{ .text = try std.fmt.allocPrint(arena, "ファイルを読めませんでした：{s} (os error {d})", .{ std.mem.span(strerror(@backingInt(e))), @backingInt(e) }) };
            return error.Failed;
        },
    }
}

/// A file in one of the folders `dirs` a session shows the files of: its attachment folders, where gasho-daemon saved
/// what the user attached, and its own folder. Null when `file` is not in one of them, also when a link there points
/// out of it. Else the file it names with the links followed, to read, or why it cannot be (`out`, error.Failed).
pub fn fileIn(arena: Allocator, io: Io, dirs: []const []const u8, file: []const u8, out: *Failed) Error!?[]const u8 {
    if (!std.mem.startsWith(u8, file, "/")) return null;
    const asked = try util.resolve(arena, file);
    var failed = false;
    // One of the folders may be in another: a file is read when any of them holds it.
    for (dirs) |d| {
        const dir = try util.resolve(arena, d);
        if (std.mem.eql(u8, asked, dir)) continue;
        const real_dir: anyerror![]const u8 = fs.canonicalize(arena, io, dir);
        const real: anyerror![]const u8 = fs.canonicalize(arena, io, asked);
        const bad: anyerror = blk: {
            const rd = real_dir catch |e| break :blk e;
            const r = real catch |e| break :blk e;
            // Also by another path of the folder: one through a link to it.
            if (within(r, rd)) return r;
            continue;
        };
        if (bad == error.OutOfMemory) return error.OutOfMemory;
        if (bad == error.Canceled) return error.Canceled;
        // Whether a file is there is told of a path in the folder alone, one through a link out of it too.
        if (within(asked, dir)) {
            failed = true;
            switch (failedByError(arena, bad, out)) {
                error.Failed => {},
                error.OutOfMemory => return error.OutOfMemory,
            }
        }
    }
    return if (failed) error.Failed else null;
}

/// `Path::starts_with` of two normalized paths.
fn within(path: []const u8, dir: []const u8) bool {
    if (!std.mem.startsWith(u8, path, dir)) return false;
    return path.len == dir.len or dir.len == 1 or path[dir.len] == '/';
}

/// The file opened to read, and what it is, when it is a plain file. One may be put in its place after it was known to
/// be one: O_NONBLOCK keeps the open of a FIFO from waiting for a writer, and what was opened is known again. On a
/// plain file the flag changes nothing (Linux and macOS alike).
const Plain = struct {
    file: Io.File,
    st: Io.File.Stat,
};

fn openPlain(arena: Allocator, io: Io, file: []const u8, out: *Failed) Error!Plain {
    const z = try arena.dupeSentinel(u8, file, 0);
    var flags: std.c.O = .{ .ACCMODE = .RDONLY, .NONBLOCK = true };
    flags.CLOEXEC = true;
    const fd = std.c.open(z.ptr, flags, @as(c_uint, 0));
    if (fd < 0) return failedByErrno(arena, out);
    const f: Io.File = .{ .handle = fd, .flags = .{ .nonblocking = false } };
    errdefer f.close(io);
    const st = f.stat(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return failedByError(arena, e, out),
    };
    if (st.kind != .file) return fail(out, not_a_file);
    return .{ .file = f, .st = st };
}

/// `length` bytes (at most max_media_part; 0 for only what the file is) from `offset` of the file `file`, an absolute
/// path. Fewer at the end of the file; none from beyond it.
pub fn readMediaPart(arena: Allocator, io: Io, file: []const u8, offset: i64, length: i64, out: *Failed) Error!p.MediaPart {
    return readPartAs(arena, io, file, mimeOf(file), offset, length, out);
}

/// The same of a file whose type is known to be `mime`.
pub fn readPartAs(arena: Allocator, io: Io, file: []const u8, mime: []const u8, offset: i64, length: i64, out: *Failed) Error!p.MediaPart {
    if (!std.mem.startsWith(u8, file, "/")) return fail(out, "パスの指定が正しくありません。");
    const safe: i64 = (1 << 53) - 1;
    if (offset < 0 or offset > safe or length < 0 or length > max_media_part) return fail(out, "読む範囲の指定が正しくありません。");
    // A FIFO or a device would block, or never end: it is not opened. The open of a FIFO waits for a writer, so this
    // is known before it (from what a symbolic link points to, as the open follows it).
    const meta = Dir.cwd().statFile(io, file, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return failedByError(arena, e, out),
    };
    if (meta.kind != .file) return fail(out, not_a_file);
    const plain = try openPlain(arena, io, file, out);
    defer plain.file.close(io);
    const size: i64 = @intCast(plain.st.size);
    const want: usize = @intCast(@max(0, @min(length, size - offset)));
    const buf = try arena.alloc(u8, want);
    var n: usize = 0;
    while (n < want) {
        const got = std.c.pread(plain.file.handle, buf[n..].ptr, want - n, @intCast(offset + @as(i64, @intCast(n))));
        if (got < 0) {
            if (std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
            return failedByErrno(arena, out);
        }
        if (got == 0) break;
        n += @intCast(got);
    }
    const data = try arena.alloc(u8, std.base64.standard.Encoder.calcSize(n));
    return .{
        .mime = mime,
        .size = size,
        .mtime = files.mtimeMs(plain.st.mtime),
        .offset = offset,
        .data = std.base64.standard.Encoder.encode(data, buf[0..n]),
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

test "kinds by extension" {
    try testing.expectEqual(p.SentFileKind.image, sentFileKind("/a/b.PNG"));
    try testing.expectEqual(p.SentFileKind.video, sentFileKind("/a/b.mov"));
    try testing.expectEqual(p.SentFileKind.file, sentFileKind("/a/b.pdf"));
    try testing.expectEqual(p.SentFileKind.file, sentFileKind("/a/.png"));
    try testing.expectEqualStrings(".gz", extname("/a/b.tar.gz"));
    try testing.expectEqualStrings(".", extname("/a/b."));
}

test "files of a call" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const input = try json.parse(a, "{\"files\": [\"/tmp/a.png\", \"shot.mp4\", \" /x/../y/z.txt \", \"\"]}");
    const got = (try sentFiles(a, input, "/work")).?;
    const want = [_]struct { []const u8, p.SentFileKind }{ .{ "/tmp/a.png", .image }, .{ "/work/shot.mp4", .video }, .{ "/y/z.txt", .file }, .{ "", .file } };
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(w[0], g.path);
        try testing.expectEqual(w[1], g.kind);
    }
    // Relative without a folder: kept as given, as a file.
    const one = (try sentFiles(a, try json.parse(a, "{\"files\":[\"a.png\"]}"), null)).?;
    try testing.expectEqualStrings("a.png", one[0].path);
    try testing.expectEqual(p.SentFileKind.file, one[0].kind);
    for ([_][]const u8{ "{\"files\":[]}", "{\"files\":[1]}", "{\"file\":\"a\"}" }) |bad| {
        try testing.expectEqual(@as(?[]const p.SentFile, null), try sentFiles(a, try json.parse(a, bad), null));
    }
}

fn expectPartError(a: Allocator, file: []const u8, offset: i64, length: i64, want: []const u8) !void {
    var why: Failed = .{};
    try testing.expectError(error.Failed, readMediaPart(a, testing.io, file, offset, length, &why));
    try testing.expectEqualStrings(want, why.text);
}

test "parts of a file" {
    var env = try t.Env.init("gasho-media-");
    defer env.deinit();
    const a = env.arena.allocator();
    try env.file("a.png", "0123456789");
    const f = try env.path("a.png");
    var why: Failed = .{};
    var part = try readMediaPart(a, env.io, f, 2, 3, &why);
    try testing.expectEqualStrings("MjM0", part.data);
    try testing.expectEqual(@as(i64, 10), part.size);
    try testing.expectEqual(@as(i64, 2), part.offset);
    try testing.expectEqualStrings("image/png", part.mime);
    part = try readMediaPart(a, env.io, f, 8, 5, &why);
    try testing.expectEqualStrings("ODk=", part.data);
    part = try readMediaPart(a, env.io, f, 20, 5, &why);
    try testing.expectEqualStrings("", part.data);
    try expectPartError(a, f, 0, max_media_part + 1, "読む範囲の指定が正しくありません。");
    try expectPartError(a, "a.png", 0, 1, "パスの指定が正しくありません。");
    try testing.expectError(error.Failed, readMediaPart(a, env.io, try env.path("gone.png"), 0, 1, &why));
    try testing.expect(why.not_found);
    // Any other file is read too, as bytes only.
    for ([_][]const u8{ "a.txt", "b.zip", "c.pdf", "d.csv", "noext" }) |name| {
        try env.file(name, "xyz");
        part = try readMediaPart(a, env.io, try env.path(name), 1, 5, &why);
        try testing.expectEqualStrings("eXo=", part.data);
        try testing.expectEqual(@as(i64, 3), part.size);
        try testing.expectEqualStrings("application/octet-stream", part.mime);
    }
    // Still only a plain file: a folder is not read.
    try env.dir("sub.zip");
    try expectPartError(a, try env.path("sub.zip"), 0, 1, not_a_file);
}

extern "c" fn mkfifo(path: [*:0]const u8, mode: std.c.mode_t) c_int;

test "a fifo is not waited for" {
    var env = try t.Env.init("gasho-media-");
    defer env.deinit();
    const a = env.arena.allocator();
    for ([_][]const u8{ "x.png", "noext" }) |name| {
        const path = try env.path(name);
        try testing.expectEqual(@as(c_int, 0), mkfifo((try a.dupeSentinel(u8, path, 0)).ptr, 0o600));
        try expectPartError(a, path, 0, 1, not_a_file);
        // As when one is put in the place of a plain file after it was known to be one: still not waited for.
        var why: Failed = .{};
        try testing.expectError(error.Failed, openPlain(a, env.io, path, &why));
        try testing.expectEqualStrings(not_a_file, why.text);
    }
    // A link to a FIFO is not waited for either.
    try env.link(try env.path("x.png"), "link.png");
    try expectPartError(a, try env.path("link.png"), 0, 1, not_a_file);
}

test "a file of the folders of a session is read and one outside them is not" {
    var env = try t.Env.init("gasho-media-");
    defer env.deinit();
    const a = env.arena.allocator();
    try env.dir("work");
    try env.file("work/a.png", "x");
    try env.file("secret", "s");
    try env.link(try env.path("secret"), "work/out");
    const dirs = [_][]const u8{try env.path("work")};
    var why: Failed = .{};
    const got = try fileIn(a, env.io, &dirs, try env.path("work/a.png"), &why);
    try testing.expectEqualStrings(try env.path("work/a.png"), got.?);
    try testing.expectEqual(@as(?[]const u8, null), try fileIn(a, env.io, &dirs, try env.path("work/out"), &why));
    try testing.expectEqual(@as(?[]const u8, null), try fileIn(a, env.io, &dirs, try env.path("secret"), &why));
    try testing.expectEqual(@as(?[]const u8, null), try fileIn(a, env.io, &dirs, try env.path("work"), &why));
    try testing.expectEqual(@as(?[]const u8, null), try fileIn(a, env.io, &dirs, "work/a.png", &why));
    try testing.expectError(error.Failed, fileIn(a, env.io, &dirs, try env.path("work/gone"), &why));
    try testing.expect(why.not_found);
}
