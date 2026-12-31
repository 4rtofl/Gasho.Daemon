// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Files and folders as the Rust version writes them. Paths are absolute or relative to the working folder.
//!
//!     try fs.makeDirs(io, dir, 0o700);                        // DirBuilder::new().recursive(true).mode(0o700)
//!     try fs.writePrivate(io, path, text);                    // terminal.rs write_private: 0600 if made, else kept
//!     try fs.replacePrivate(io, arena, path, text);           // terminal.rs replace_private: `<path>.tmp`, renamed
//!     try fs.replace(io, path, tmp, text, .{ .sync = true }); // any other: the caller names the temporary file
//!     const tmp = try fs.tmpWithExtension(arena, path, "json.tmp"); // path.with_extension("json.tmp")
//!     const tmp2 = try fs.tmpWithPid(arena, path);            // `<path>.<pid>.tmp`
//!     const text = try fs.readFile(arena, io, path);          // std::fs::read
//!     const s = try fs.readText(arena, io, path);             // read_to_string (error.InvalidUtf8)
//!     var t = try fs.TempDir.init(io, gpa, "gasho-");  defer t.deinit();  // t.path
//!
//! Errors are those of std.Io; `why.osError(arena, err)` words them as Rust does.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;

fn perms(mode: u32) std.Io.File.Permissions {
    return @fromBackingInt(@intCast(mode));
}

/// Makes `path` and what is missing above it, each made folder with `mode` (less the umask). One that is there is left
/// as it is.
pub fn makeDirs(io: Io, path: []const u8, mode: u32) !void {
    _ = try Dir.cwd().createDirPathStatus(io, path, perms(mode));
}

/// `set_permissions(path, from_mode(mode))`: exactly `mode`, whatever the umask. Follows links.
pub fn setMode(io: Io, path: []const u8, mode: u32) !void {
    try Dir.cwd().setFilePermissions(io, path, perms(mode), .{});
}

pub const WriteOptions = struct {
    /// Of a file that is made (less the umask); one that is there keeps its mode (unless `chmod`).
    mode: u32 = 0o600,
    /// create_new: fail with error.PathAlreadyExists when it is there.
    exclusive: bool = false,
    /// sync_all before it is closed.
    sync: bool = false,
    /// set_permissions(mode) after the write.
    chmod: bool = false,
};

pub fn write(io: Io, path: []const u8, text: []const u8, o: WriteOptions) !void {
    const file = try Dir.cwd().createFile(io, path, .{ .exclusive = o.exclusive, .permissions = perms(o.mode) });
    defer file.close(io);
    try file.writeStreamingAll(io, text);
    if (o.sync) try file.sync(io);
    if (o.chmod) try file.setPermissions(io, perms(o.mode));
}

/// terminal.rs `write_private`.
pub fn writePrivate(io: Io, path: []const u8, text: []const u8) !void {
    try write(io, path, text, .{});
}

pub fn rename(io: Io, from: []const u8, to: []const u8) !void {
    try Dir.rename(Dir.cwd(), from, Dir.cwd(), to, io);
}

/// Removes a file; one that cannot be removed (or is not there) is left (`let _ = remove_file`).
pub fn removeQuietly(io: Io, path: []const u8) void {
    Dir.cwd().deleteFile(io, path) catch {};
}

pub const ReplaceOptions = struct {
    mode: u32 = 0o600,
    exclusive: bool = false,
    sync: bool = false,
    chmod: bool = false,
    /// Whether the temporary file is removed when the write or the rename fails.
    remove_on_error: bool = true,
};

/// Writes `text` to `tmp` and renames it over `path`, so that a write that fails or is cut short leaves `path` as it
/// was. A `tmp` that was not made here (exclusive) is not removed.
pub fn replace(io: Io, path: []const u8, tmp: []const u8, text: []const u8, o: ReplaceOptions) !void {
    const file = try Dir.cwd().createFile(io, tmp, .{ .exclusive = o.exclusive, .permissions = perms(o.mode) });
    errdefer if (o.remove_on_error) {
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        removeQuietly(io, tmp);
    };
    {
        defer file.close(io);
        try file.writeStreamingAll(io, text);
        if (o.sync) try file.sync(io);
        if (o.chmod) try file.setPermissions(io, perms(o.mode));
    }
    try rename(io, tmp, path);
}

/// terminal.rs `replace_private`: through `<path>.tmp`, which is left when it fails. One call at a time for a file.
pub fn replacePrivate(io: Io, arena: Allocator, path: []const u8, text: []const u8) !void {
    const tmp = try std.fmt.allocPrint(arena, "{s}.tmp", .{path});
    try replace(io, path, tmp, text, .{ .remove_on_error = false });
}

/// `<path>.<pid>.tmp`.
pub fn tmpWithPid(arena: Allocator, path: []const u8) Allocator.Error![]u8 {
    return std.fmt.allocPrint(arena, "{s}.{d}.tmp", .{ path, std.c.getpid() });
}

/// `Path::with_extension(ext)`: what follows the last "." of the file's name (not a leading one) is replaced.
pub fn tmpWithExtension(arena: Allocator, path: []const u8, ext: []const u8) Allocator.Error![]u8 {
    const name_at = if (std.mem.findScalarLast(u8, path, '/')) |i| i + 1 else 0;
    const name = path[name_at..];
    const stem_len = blk: {
        if (std.mem.eql(u8, name, "..")) break :blk name.len;
        const dot = std.mem.findScalarLast(u8, name, '.') orelse break :blk name.len;
        break :blk if (dot == 0) name.len else dot;
    };
    return std.fmt.allocPrint(arena, "{s}.{s}", .{ path[0 .. name_at + stem_len], ext });
}

/// The whole file, read to its end: the size a file says is not trusted (those of /proc say 0).
pub fn readFile(gpa: Allocator, io: Io, path: []const u8) ![]u8 {
    const file = try Dir.cwd().openFile(io, path, .{});
    defer file.close(io);
    var buffer: [4096]u8 = undefined;
    var reader = file.readerStreaming(io, &buffer);
    return reader.interface.allocRemaining(gpa, .unlimited) catch |e| switch (e) {
        error.ReadFailed => return reader.err.?,
        else => |other| return other,
    };
}

/// Null when the file is not there.
pub fn readFileIfExists(gpa: Allocator, io: Io, path: []const u8) !?[]u8 {
    return readFile(gpa, io, path) catch |e| switch (e) {
        error.FileNotFound => null,
        else => return e,
    };
}

/// `read_to_string`: a file that is not UTF-8 is an error ("stream did not contain valid UTF-8" in Rust).
pub fn readText(gpa: Allocator, io: Io, path: []const u8) ![]u8 {
    const text = try readFile(gpa, io, path);
    if (!std.unicode.utf8ValidateSlice(text)) {
        gpa.free(text);
        return error.InvalidUtf8;
    }
    return text;
}

/// Whether `path` is there (`Path::exists`, which follows links).
pub fn exists(io: Io, path: []const u8) bool {
    _ = Dir.cwd().statFile(io, path, .{}) catch return false;
    return true;
}

/// `fs::canonicalize`.
pub fn canonicalize(arena: Allocator, io: Io, path: []const u8) ![]const u8 {
    return Dir.cwd().realPathFileAlloc(io, path, arena);
}

/// `std::env::temp_dir()`: TMPDIR, else /tmp.
pub fn tempRoot() []const u8 {
    const t = std.c.getenv("TMPDIR") orelse return "/tmp";
    return std.mem.span(t);
}

/// A new folder (0700) under `tempRoot()`, removed with all in it by `deinit`.
pub const TempDir = struct {
    io: Io,
    gpa: Allocator,
    path: []u8,

    pub fn init(io: Io, gpa: Allocator, prefix: []const u8) !TempDir {
        const root = std.mem.trimEnd(u8, tempRoot(), "/");
        while (true) {
            var random: [6]u8 = undefined;
            io.random(&random);
            const path = try std.fmt.allocPrint(gpa, "{s}/{s}{x}", .{ root, prefix, &random });
            errdefer gpa.free(path);
            Dir.cwd().createDir(io, path, perms(0o700)) catch |e| switch (e) {
                error.PathAlreadyExists => {
                    gpa.free(path);
                    continue;
                },
                else => return e,
            };
            return .{ .io = io, .gpa = gpa, .path = path };
        }
    }

    /// `path/name`, in `arena`.
    pub fn join(t: TempDir, arena: Allocator, name: []const u8) Allocator.Error![]u8 {
        return std.fmt.allocPrint(arena, "{s}/{s}", .{ t.path, name });
    }

    pub fn deinit(t: *TempDir) void {
        const io = t.io;
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        Dir.cwd().deleteTree(io, t.path) catch {};
        t.gpa.free(t.path);
        t.* = undefined;
    }
};

fn modeOf(io: Io, path: []const u8) !u32 {
    const st = try Dir.cwd().statFile(io, path, .{});
    return @as(u32, st.permissions.toMode()) & 0o777;
}

test "writes, replaces and reads as the Rust version does" {
    const io = std.testing.io;
    const gpa = std.testing.allocator;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try TempDir.init(io, gpa, "gasho-fs-");
    defer t.deinit();

    const sub = try t.join(a, "a/b");
    try makeDirs(io, sub, 0o700);
    try makeDirs(io, sub, 0o700);
    try std.testing.expectEqual(@as(u32, 0o700), try modeOf(io, sub));
    try std.testing.expectEqual(@as(u32, 0o700), try modeOf(io, try t.join(a, "a")));

    const f = try t.join(a, "a/f.json");
    try writePrivate(io, f, "one");
    try std.testing.expectEqual(@as(u32, 0o600), try modeOf(io, f));
    // One that is there keeps its mode.
    try setMode(io, f, 0o644);
    try writePrivate(io, f, "2");
    try std.testing.expectEqual(@as(u32, 0o644), try modeOf(io, f));
    try std.testing.expectEqualStrings("2", try readText(a, io, f));

    try replacePrivate(io, a, f, "three\n");
    try std.testing.expectEqual(@as(u32, 0o600), try modeOf(io, f));
    try std.testing.expectEqualStrings("three\n", try readFile(a, io, f));
    try std.testing.expect(!exists(io, try t.join(a, "a/f.json.tmp")));

    const tmp = try tmpWithPid(a, f);
    try writePrivate(io, tmp, "left");
    try std.testing.expectError(error.PathAlreadyExists, replace(io, f, tmp, "x", .{ .exclusive = true }));
    try std.testing.expect(exists(io, tmp));
    try replace(io, f, tmp, "four", .{ .sync = true, .chmod = true });
    try std.testing.expectEqualStrings("four", try readFile(a, io, f));

    // A rename that fails removes the temporary file, and leaves what was there.
    try std.testing.expectError(error.IsDir, replace(io, sub, tmp, "x", .{}));
    try std.testing.expect(!exists(io, tmp));

    try std.testing.expectEqual(@as(?[]u8, null), try readFileIfExists(a, io, try t.join(a, "none")));
    try writePrivate(io, f, "\xff");
    try std.testing.expectError(error.InvalidUtf8, readText(a, io, f));
    try std.testing.expectEqualStrings(try canonicalize(a, io, f), try canonicalize(a, io, try t.join(a, "a/b/../f.json")));
}

test "with_extension" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try std.testing.expectEqualStrings("/a.b/c.json.tmp", try tmpWithExtension(a, "/a.b/c.json", "json.tmp"));
    try std.testing.expectEqualStrings("/a.b/c.json.tmp", try tmpWithExtension(a, "/a.b/c", "json.tmp"));
    try std.testing.expectEqualStrings("/a/.hidden.json.tmp", try tmpWithExtension(a, "/a/.hidden", "json.tmp"));
    try std.testing.expectEqualStrings("x.y.json.tmp", try tmpWithExtension(a, "x.y.z", "json.tmp"));
}

test "a temporary folder is removed" {
    const io = std.testing.io;
    var t = try TempDir.init(io, std.testing.allocator, "gasho-fs-");
    var buf: [512]u8 = undefined;
    const path = try std.fmt.bufPrint(&buf, "{s}", .{t.path});
    try write(io, try std.fmt.bufPrint(buf[256..], "{s}/x", .{path}), "x", .{});
    t.deinit();
    try std.testing.expect(!exists(io, path));
}

test "a file of /proc, which says it is empty, is read" {
    if (@import("builtin").os.tag != .linux) return;
    const text = try readFile(std.testing.allocator, std.testing.io, "/proc/meminfo");
    defer std.testing.allocator.free(text);
    try std.testing.expect(std.mem.startsWith(u8, text, "MemTotal:"));
}
