// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The files of git repositories that a plugin's daemon part reads (wasm_plugins/files.rs). Every error is a sentence
//! for the person in `Why`.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;

pub const OUTSIDE = "git のリポジトリの外のファイルは、プラグインから読めません。";
pub const NOT_ABSOLUTE = "ファイルは、/ から始まるパスで指定してください。";
pub const NOTHING = "ファイルがありません。";
pub const NOT_A_FILE = "ふつうのファイルではないので、読めません。";
pub const NOT_A_FOLDER = "フォルダーではありません。";
pub const TOO_LARGE = "1 MB より大きいファイルは、プラグインから読めません。";
pub const FAILED = "ファイルを読めませんでした。";
pub const MAX_TEXT = 1 << 20;
pub const MAX_ENTRIES = 10_000;

pub const FileKind = enum { file, folder, link, other };

pub const FileInfo = struct {
    kind: FileKind,
    size: u64,
    /// ms since the epoch.
    modified: u64,
    /// Another one once the file was written or replaced.
    stamp: []const u8,
};

pub const Entry = struct { name: []const u8, kind: FileKind };

pub const Error = error{ Failed, OutOfMemory };

const Raw = struct {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,

    fn kind(r: Raw) FileKind {
        return switch (r.mode & std.c.S.IFMT) {
            std.c.S.IFLNK => .link,
            std.c.S.IFDIR => .folder,
            std.c.S.IFREG => .file,
            else => .other,
        };
    }
};

/// stat(2) or lstat(2), with the device and the inode; null when it fails (errno says why).
fn rawStat(z: [*:0]const u8, follow: bool) ?Raw {
    switch (builtin.os.tag) {
        .linux => {
            const linux = std.os.linux;
            var st: linux.Statx = undefined;
            const flags: u32 = if (follow) 0 else linux.AT.SYMLINK_NOFOLLOW;
            const rc = std.c.statx(linux.AT.FDCWD, z, flags, .{ .TYPE = true, .INO = true, .SIZE = true, .MTIME = true, .CTIME = true }, &st);
            if (rc != 0) return null;
            // makedev(3).
            const major: u64 = st.dev_major;
            const minor: u64 = st.dev_minor;
            return .{
                .dev = ((major & 0xfffff000) << 32) | ((major & 0xfff) << 8) | ((minor & 0xffffff00) << 12) | (minor & 0xff),
                .ino = st.ino,
                .size = st.size,
                .mode = st.mode,
                .mtime = st.mtime.sec,
                .mtime_nsec = st.mtime.nsec,
                .ctime = st.ctime.sec,
                .ctime_nsec = st.ctime.nsec,
            };
        },
        else => {
            var st: std.c.Stat = undefined;
            const flags: u32 = if (follow) 0 else std.c.AT.SYMLINK_NOFOLLOW;
            if (std.c.fstatat(std.c.AT.FDCWD, z, &st, flags) != 0) return null;
            return .{
                .dev = @intCast(st.dev),
                .ino = st.ino,
                .size = @intCast(st.size),
                .mode = st.mode,
                .mtime = st.mtime().sec,
                .mtime_nsec = st.mtime().nsec,
                .ctime = st.ctime().sec,
                .ctime_nsec = st.ctime().nsec,
            };
        },
    }
}

/// ENOENT or ENOTDIR: there is nothing there.
fn nothing() bool {
    const e = std.c._errno().*;
    return e == @backingInt(std.c.E.NOENT) or e == @backingInt(std.c.E.NOTDIR);
}

fn said(arena: Allocator, why: *Why, text: []const u8) Error {
    return why.fail(arena, "{s}", .{text});
}

/// Of the errno of the last call.
fn failedByErrno(arena: Allocator, why: *Why) Error {
    return said(arena, why, if (nothing()) NOTHING else FAILED);
}

fn lstatOf(arena: Allocator, path: []const u8, follow: bool) Allocator.Error!?Raw {
    const z = try arena.dupeSentinel(u8, path, 0);
    return rawStat(z.ptr, follow);
}

fn isGitFolder(arena: Allocator, dir: []const u8) Allocator.Error!bool {
    if (try lstatOf(arena, try join(arena, dir, "HEAD"), false) == null) return false;
    if (try lstatOf(arena, try join(arena, dir, "objects"), true)) |st| if (st.kind() == .folder) return true;
    const common = try lstatOf(arena, try join(arena, dir, "commondir"), true) orelse return false;
    return common.kind() == .file;
}

fn hasGit(arena: Allocator, dir: []const u8) Allocator.Error!bool {
    const git = try join(arena, dir, ".git");
    const st = try lstatOf(arena, git, true) orelse return false;
    switch (st.kind()) {
        .folder => return isGitFolder(arena, git),
        .file => {
            const z = try arena.dupeSentinel(u8, git, 0);
            const fd = std.c.open(z.ptr, .{ .ACCMODE = .RDONLY, .NONBLOCK = true, .NOFOLLOW = true, .CLOEXEC = true }, @as(c_uint, 0));
            if (fd < 0) return false;
            defer _ = std.c.close(fd);
            var start: [8]u8 = undefined;
            var n: usize = 0;
            while (n < start.len) {
                const got = std.c.read(fd, start[n..].ptr, start.len - n);
                if (got <= 0) return false;
                n += @intCast(got);
            }
            return std.mem.eql(u8, &start, "gitdir: ");
        },
        else => return false,
    }
}

fn join(arena: Allocator, dir: []const u8, name: []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, &.{ dir, name });
}

/// `Path::starts_with` of two canonical paths.
fn within(path: []const u8, dir: []const u8) bool {
    if (!std.mem.startsWith(u8, path, dir)) return false;
    return path.len == dir.len or dir.len == 1 or path[dir.len] == '/';
}

pub const Files = struct {
    /// Canonical. A repository as wide as it gives only its git folder.
    home: []const u8,

    /// `home` is kept (in `arena`) without symbolic links, or as given.
    pub fn init(arena: Allocator, io: Io, home: []const u8) Allocator.Error!Files {
        const real_home = fs.canonicalize(arena, io, home) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => try arena.dupe(u8, home),
        };
        return .{ .home = real_home };
    }

    fn inRepository(f: Files, arena: Allocator, real_path: []const u8, folder: bool) Allocator.Error!bool {
        var at: ?[]const u8 = if (folder) real_path else std.fs.path.dirname(real_path);
        while (at) |dir| : (at = std.fs.path.dirname(dir)) {
            if (!within(f.home, dir) and try hasGit(arena, dir)) return true;
            if (!within(f.home, dir) and try isGitFolder(arena, dir)) return true;
        }
        return false;
    }

    const Real = struct { path: []const u8, st: Raw };

    fn real(f: Files, arena: Allocator, io: Io, path: []const u8, why: *Why) Error!Real {
        if (path.len == 0 or path[0] != '/') return said(arena, why, NOT_ABSOLUTE);
        const at = fs.canonicalize(arena, io, path) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.FileNotFound, error.NotDir => return said(arena, why, NOTHING),
            else => return said(arena, why, FAILED),
        };
        const st = try lstatOf(arena, at, false) orelse return failedByErrno(arena, why);
        if (!try f.inRepository(arena, at, st.kind() == .folder)) return said(arena, why, OUTSIDE);
        return .{ .path = at, .st = st };
    }

    /// What `path` itself is (a link is not followed); null when nothing is there.
    pub fn stat(f: Files, arena: Allocator, io: Io, path: []const u8, why: *Why) Error!?FileInfo {
        if (path.len == 0 or path[0] != '/') return said(arena, why, NOT_ABSOLUTE);
        const base = std.fs.path.basenamePosix(path);
        const named = base.len != 0 and !std.mem.eql(u8, base, ".") and !std.mem.eql(u8, base, "..");
        const parent = if (named) std.fs.path.dirnamePosix(path) orelse "/" else path;
        var at: []const u8 = fs.canonicalize(arena, io, parent) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.FileNotFound, error.NotDir => return null,
            else => return said(arena, why, FAILED),
        };
        if (named) at = try join(arena, at, base);
        const st = try lstatOf(arena, at, false) orelse {
            if (nothing()) return null;
            return said(arena, why, FAILED);
        };
        if (!try f.inRepository(arena, at, st.kind() == .folder)) return said(arena, why, OUTSIDE);
        const modified = @as(i128, st.mtime) * 1000 + @divTrunc(st.mtime_nsec, 1_000_000);
        return .{
            .kind = st.kind(),
            .size = st.size,
            .modified = @intCast(std.math.clamp(modified, 0, std.math.maxInt(u64))),
            .stamp = try std.fmt.allocPrint(arena, "{x}-{x}-{x}-{d}.{d:0>9}-{d}.{d:0>9}", .{
                st.dev,                            st.ino,   st.size,                           st.mtime,
                @as(u64, @intCast(st.mtime_nsec)), st.ctime, @as(u64, @intCast(st.ctime_nsec)),
            }),
        };
    }

    /// What is in the folder `path` leads to, by name; at most MAX_ENTRIES.
    pub fn readFolder(f: Files, arena: Allocator, io: Io, path: []const u8, why: *Why) Error![]const Entry {
        const at = try f.real(arena, io, path, why);
        if (at.st.kind() != .folder) return said(arena, why, NOT_A_FOLDER);
        var dir = Io.Dir.cwd().openDir(io, at.path, .{ .iterate = true }) catch return said(arena, why, FAILED);
        defer dir.close(io);
        var list: std.ArrayList(Entry) = .empty;
        var it = dir.iterate();
        while (it.next(io) catch return said(arena, why, FAILED)) |e| {
            const kind: FileKind = switch (e.kind) {
                .sym_link => .link,
                .directory => .folder,
                .file => .file,
                // The file system may not say what it is.
                .unknown => if (try lstatOf(arena, try join(arena, at.path, e.name), false)) |st| st.kind() else .other,
                else => .other,
            };
            try list.append(arena, .{ .name = try util.utf8Lossy(arena, try arena.dupe(u8, e.name)), .kind = kind });
        }
        std.mem.sort(Entry, list.items, {}, struct {
            fn less(_: void, a: Entry, b: Entry) bool {
                return std.mem.lessThan(u8, a.name, b.name);
            }
        }.less);
        return list.items[0..@min(list.items.len, MAX_ENTRIES)];
    }

    /// The text of the file `path` leads to.
    pub fn readText(f: Files, arena: Allocator, io: Io, path: []const u8, why: *Why) Error![]const u8 {
        const at = try f.real(arena, io, path, why);
        if (at.st.kind() != .file) return said(arena, why, NOT_A_FILE);
        const z = try arena.dupeSentinel(u8, at.path, 0);
        // It was known to be a file: what is put in its place after does not block the open.
        const fd = std.c.open(z.ptr, .{ .ACCMODE = .RDONLY, .NONBLOCK = true, .NOFOLLOW = true, .CLOEXEC = true }, @as(c_uint, 0));
        if (fd < 0) return failedByErrno(arena, why);
        defer _ = std.c.close(fd);
        const buf = try arena.alloc(u8, MAX_TEXT + 1);
        var n: usize = 0;
        while (n < buf.len) {
            const got = std.c.read(fd, buf[n..].ptr, buf.len - n);
            if (got < 0) {
                if (std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
                return said(arena, why, FAILED);
            }
            if (got == 0) break;
            n += @intCast(got);
        }
        if (n > MAX_TEXT) return said(arena, why, TOO_LARGE);
        return util.utf8Lossy(arena, buf[0..n]);
    }

    /// `path` without symbolic links and "..".
    pub fn realPath(f: Files, arena: Allocator, io: Io, path: []const u8, why: *Why) Error![]const u8 {
        const at = try f.real(arena, io, path, why);
        if (!std.unicode.utf8ValidateSlice(at.path)) return said(arena, why, FAILED);
        return at.path;
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

/// A home folder with a repository `repo` (a worktree and a submodule of it beside it, their git folders in its own),
/// and a file outside of it.
const Home = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    home: []const u8,
    files: Files,

    fn init(h: *Home) !void {
        const io = testing.io;
        h.arena = .init(testing.allocator);
        h.dir = try .init(io, testing.allocator, "gasho-files");
        const a = h.arena.allocator();
        h.home = try join(a, try fs.canonicalize(a, io, h.dir.path), "home");
        try h.gitFolder("repo/.git");
        try h.write("repo/src/a.txt", "こんにちは");
        try h.write("repo/.git/worktrees/w/HEAD", "ref: refs/heads/w\n");
        try h.write("repo/.git/worktrees/w/commondir", "../..\n");
        try h.write("w/.git", try std.fmt.allocPrint(a, "gitdir: {s}\n", .{try h.path("repo/.git/worktrees/w")}));
        try h.write("w/b.txt", "worktree");
        try h.gitFolder("repo/.git/modules/m");
        try h.write("repo/m/.git", "gitdir: ../.git/modules/m\n");
        try h.write("repo/m/c.txt", "submodule");
        try h.write("secret.txt", "secret");
        try h.write("private/key", "key");
        h.files = try .init(a, io, h.home);
    }

    fn deinit(h: *Home) void {
        h.dir.deinit();
        h.arena.deinit();
    }

    fn path(h: *Home, p: []const u8) ![]const u8 {
        const a = h.arena.allocator();
        if (p.len == 0) return h.home;
        return std.mem.concat(a, u8, &.{ h.home, "/", p });
    }

    fn write(h: *Home, p: []const u8, body: []const u8) !void {
        const at = try h.path(p);
        try Io.Dir.cwd().createDirPath(testing.io, std.fs.path.dirname(at).?);
        try Io.Dir.cwd().writeFile(testing.io, .{ .sub_path = at, .data = body });
    }

    fn mkdir(h: *Home, p: []const u8) !void {
        try Io.Dir.cwd().createDirPath(testing.io, try h.path(p));
    }

    /// A git folder, as `git init` makes one.
    fn gitFolder(h: *Home, p: []const u8) !void {
        const a = h.arena.allocator();
        try h.write(try join(a, p, "HEAD"), "ref: refs/heads/main\n");
        try h.mkdir(try join(a, p, "objects"));
    }

    fn link(h: *Home, to: []const u8, from: []const u8) !void {
        const a = h.arena.allocator();
        const t = try a.dupeSentinel(u8, to, 0);
        const f = try a.dupeSentinel(u8, try h.path(from), 0);
        try testing.expectEqual(0, std.c.symlink(t.ptr, f.ptr));
    }

    fn text(h: *Home, p: []const u8) ![]const u8 {
        var why: Why = .{};
        return h.files.readText(h.arena.allocator(), testing.io, try h.path(p), &why);
    }

    fn info(h: *Home, p: []const u8) !?FileInfo {
        var why: Why = .{};
        return h.files.stat(h.arena.allocator(), testing.io, try h.path(p), &why);
    }

    fn textFails(h: *Home, p: []const u8, expected: []const u8) !void {
        var why: Why = .{};
        try testing.expectError(error.Failed, h.files.readText(h.arena.allocator(), testing.io, p, &why));
        try testing.expectEqualStrings(expected, why.text);
    }

    fn folderFails(h: *Home, p: []const u8, expected: []const u8) !void {
        var why: Why = .{};
        try testing.expectError(error.Failed, h.files.readFolder(h.arena.allocator(), testing.io, p, &why));
        try testing.expectEqualStrings(expected, why.text);
    }

    fn statFails(h: *Home, p: []const u8, expected: []const u8) !void {
        var why: Why = .{};
        try testing.expectError(error.Failed, h.files.stat(h.arena.allocator(), testing.io, p, &why));
        try testing.expectEqualStrings(expected, why.text);
    }

    /// That `p` is refused in every way, with words that say nothing of it.
    fn refused(h: *Home, p: []const u8) !void {
        const at = try h.path(p);
        try h.textFails(at, OUTSIDE);
        try h.folderFails(at, OUTSIDE);
        var why: Why = .{};
        try testing.expectError(error.Failed, h.files.realPath(h.arena.allocator(), testing.io, at, &why));
        try testing.expectEqualStrings(OUTSIDE, why.text);
    }

    fn realOf(h: *Home, p: []const u8) ![]const u8 {
        var why: Why = .{};
        return h.files.realPath(h.arena.allocator(), testing.io, try h.path(p), &why);
    }
};

test "the files of a repository a worktree a submodule and their git folders are read" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    for ([_][2][]const u8{
        .{ "repo/src/a.txt", "こんにちは" },
        .{ "w/b.txt", "worktree" },
        .{ "repo/m/c.txt", "submodule" },
        .{ "repo/.git/HEAD", "ref: refs/heads/main\n" },
        .{ "repo/.git/worktrees/w/HEAD", "ref: refs/heads/w\n" },
        .{ "repo/.git/modules/m/HEAD", "ref: refs/heads/main\n" },
    }) |c| {
        try testing.expectEqualStrings(c[1], try h.text(c[0]));
        const info = (try h.info(c[0])).?;
        try testing.expectEqual(.file, info.kind);
        try testing.expectEqual(c[1].len, info.size);
        try testing.expect(info.modified > 1_600_000_000_000);
    }
    var why: Why = .{};
    const listed = try h.files.readFolder(h.arena.allocator(), testing.io, try h.path("repo"), &why);
    try testing.expectEqual(3, listed.len);
    for (listed, [_][]const u8{ ".git", "m", "src" }) |e, name| {
        try testing.expectEqualStrings(name, e.name);
        try testing.expectEqual(.folder, e.kind);
    }
    try testing.expectEqual(.folder, (try h.info("repo")).?.kind);
    // ".." is followed as the system follows it.
    try testing.expectEqualStrings(try h.path("repo/m/c.txt"), try h.realOf("repo/src/../m/c.txt"));
}

test "nothing is told of the files outside but whether they are there" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    for ([_][]const u8{ "secret.txt", "private", "private/key", "repo/../secret.txt", "." }) |p| {
        try h.refused(p);
        try h.statFails(try h.path(p), OUTSIDE);
    }
    // Where nothing is: none, in a repository or not.
    for ([_][]const u8{ "none", "private/none/x", "repo/none", "repo/src/a.txt/x" }) |p| {
        try testing.expectEqual(null, try h.info(p));
        try h.textFails(try h.path(p), NOTHING);
    }
    try h.textFails("repo/src/a.txt", NOT_ABSOLUTE);
    try h.statFails("", NOT_ABSOLUTE);
}

test "a link that leads out of the repository is refused and told as a link" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    try h.link(try h.path("secret.txt"), "repo/out");
    try h.link(try h.path("private"), "repo/out-folder");
    try h.link("src/a.txt", "repo/in");
    try h.link(try h.path("repo"), "to-repo");
    try h.link("nowhere", "repo/broken");
    try h.refused("repo/out");
    try h.refused("repo/out-folder");
    try h.refused("repo/out-folder/key");
    try h.statFails(try h.path("repo/out-folder/key"), OUTSIDE);
    // The link itself is in the repository.
    for ([_][]const u8{ "repo/out", "repo/out-folder", "repo/in", "repo/broken" }) |p| {
        try testing.expectEqual(.link, (try h.info(p)).?.kind);
    }
    try testing.expectEqualStrings("こんにちは", try h.text("repo/in"));
    try testing.expectEqualStrings(try h.path("repo/src/a.txt"), try h.realOf("repo/in"));
    // From outside into it: what it leads to counts, but the link itself is outside.
    try testing.expectEqualStrings("こんにちは", try h.text("to-repo/src/a.txt"));
    try h.statFails(try h.path("to-repo"), OUTSIDE);
}

test "a repository as wide as the home folder gives only its git folder" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    try h.gitFolder(".git");
    try h.refused("secret.txt");
    try h.refused("private/key");
    try testing.expectEqualStrings("ref: refs/heads/main\n", try h.text(".git/HEAD"));
    try testing.expectEqualStrings("こんにちは", try h.text("repo/src/a.txt"));
    // One above it.
    try h.gitFolder("../.git");
    try h.refused("secret.txt");
}

test "a folder named git that is no git folder makes no repository" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    try h.mkdir("private/.git");
    try h.refused("private/key");
    try Io.Dir.cwd().deleteDir(testing.io, try h.path("private/.git"));
    try h.write("private/.git", "not a git file");
    try h.refused("private/key");
}

extern "c" fn mkfifo(path: [*:0]const u8, mode: c_uint) c_int;

test "a file larger than 1 mb and what is no file are not read" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    const a = h.arena.allocator();
    const most = try a.alloc(u8, MAX_TEXT + 1);
    @memset(most, 'a');
    try h.write("repo/most", most[0..MAX_TEXT]);
    try h.write("repo/more", most);
    try testing.expectEqual(MAX_TEXT, (try h.text("repo/most")).len);
    try h.textFails(try h.path("repo/more"), TOO_LARGE);
    try h.textFails(try h.path("repo/src"), NOT_A_FILE);
    try h.folderFails(try h.path("repo/most"), NOT_A_FOLDER);
    // One that would wait for a writer.
    const pipe = try a.dupeSentinel(u8, try h.path("repo/pipe"), 0);
    try testing.expectEqual(0, mkfifo(pipe.ptr, 0o600));
    try h.textFails(try h.path("repo/pipe"), NOT_A_FILE);
    try testing.expectEqual(.other, (try h.info("repo/pipe")).?.kind);
}

test "a file written anew or replaced has another stamp" {
    var h: Home = undefined;
    try h.init();
    defer h.deinit();
    const first = (try h.info("repo/src/a.txt")).?.stamp;
    try testing.expectEqualStrings(first, (try h.info("repo/src/a.txt")).?.stamp);
    try h.write("repo/src/a.txt", "another text");
    const second = (try h.info("repo/src/a.txt")).?.stamp;
    try testing.expect(!std.mem.eql(u8, first, second));
    try h.write("repo/new", "another text");
    try fs.rename(testing.io, try h.path("repo/new"), try h.path("repo/src/a.txt"));
    try testing.expect(!std.mem.eql(u8, second, (try h.info("repo/src/a.txt")).?.stamp));
}
