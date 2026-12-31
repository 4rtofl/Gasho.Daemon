// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The temporary folders of the Claude Codes that Gasho starts (claude_tmp.rs). Claude Code keeps a session's
//! scratchpad and the output of its background work in `<CLAUDE_CODE_TMPDIR>/claude-<uid>/<folder>/<session id>/`, and
//! leaves them there when the session ends. By default that is in /tmp, which is RAM on a machine where /tmp is a
//! tmpfs. Claude Code 2.1.34x and later keep them in `claude-<uid>/s/<12 digits>/` instead, a folder of each process:
//! made when it starts (0.2 to 5.7 s before the start `claude agents` tells), new each time it is started again or
//! woken.
//!
//! What is returned is in `arena`.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const Dir = std.Io.Dir;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const why_mod = @import("../base/why.zig");

/// A folder nothing has changed in for this long, of a session that does not run, is removed.
pub const CLAUDE_TMP_MAX_AGE_MS: i64 = 72 * 3600 * 1000;
/// How often the folders left behind are looked for.
pub const CLAUDE_TMP_SWEEP_MS: i64 = 3600 * 1000;

/// Whether a name is a session's id (a UUID in lowercase), as Claude Code names a session's folder.
pub fn isSessionId(s: []const u8) bool {
    if (s.len != 36) return false;
    for (s, 0..) |c, i| switch (i) {
        8, 13, 18, 23 => if (c != '-') return false,
        else => if (!(std.ascii.isDigit(c) or (c >= 'a' and c <= 'f'))) return false,
    };
    return true;
}

/// The folder in `claude-<uid>` that the processes' folders are in.
pub const PROCESS_TMP_DIR = "s";
/// How long before a Claude Code started, and how long after, its folder in `s` may have been made.
pub const MADE_BEFORE_START_MS: i64 = 10 * 60 * 1000;
pub const MADE_AFTER_START_MS: i64 = 60 * 1000;

/// Whether a name is that of a process's folder in `s`: exactly 12 ASCII digits.
pub fn isProcessTmpName(s: []const u8) bool {
    if (s.len != 12) return false;
    for (s) |c| if (!std.ascii.isDigit(c)) return false;
    return true;
}

/// This process's user id.
pub fn uid() u32 {
    return std.c.getuid();
}

fn join(arena: Allocator, parts: []const []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, parts);
}

fn ownDir(arena: Allocator, root: []const u8, id: u32) Allocator.Error![]const u8 {
    return join(arena, &.{ root, try std.fmt.allocPrint(arena, "claude-{d}", .{id}) });
}

/// What Claude Code is given as CLAUDE_CODE_TMPDIR: a folder of this daemon's own, in GASHO_CLAUDE_TMPDIR when that is
/// an absolute path, or else in gasho's cache folder. A daemon knows only its own sessions, and would take the folders
/// of another daemon's on the same machine for ones left behind. The daemons are told apart by their state folders.
pub fn claudeTmpRoot(arena: Allocator, state_dir: []const u8, chosen: ?[]const u8, cache_home: ?[]const u8) Allocator.Error![]const u8 {
    const base = base: {
        if (chosen) |c| if (std.fs.path.isAbsolute(c)) break :base c;
        const cache = if (cache_home) |c| (if (c.len > 0) c else null) else null;
        break :base try join(arena, &.{ cache orelse try join(arena, &.{ util.homeDir(), ".cache" }), "gasho", "claude-tmp" });
    };
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(try util.utf8Lossy(arena, try util.resolve(arena, state_dir)), &digest, .{});
    const hex = std.fmt.bytesToHex(digest, .lower);
    return join(arena, &.{ base, hex[0..12] });
}

/// Makes the folder Claude Code puts its own in, and tries making one there, as it will. It ends right after it starts
/// when it cannot, and a folder that is already there can be read-only. Fails when the folder cannot be used.
pub fn prepareClaudeTmp(arena: Allocator, io: Io, root: []const u8, id: u32) !void {
    const own = try ownDir(arena, root, id);
    try fs.makeDirs(io, own, 0o700);
    var random: [4]u8 = undefined;
    io.random(&random);
    const hex = std.fmt.bytesToHex(random, .lower);
    const try_dir = try join(arena, &.{ own, try std.fmt.allocPrint(arena, ".gasho-try-{s}", .{&hex}) });
    try Dir.cwd().createDir(io, try_dir, .default_dir);
    try Dir.cwd().deleteDir(io, try_dir);
}

fn lstat(io: Io, path: []const u8) !Dir.Stat {
    return Dir.cwd().statFile(io, path, .{ .follow_symlinks = false });
}

/// A real folder: not a symbolic link, and not a file.
fn isRealDir(io: Io, dir: []const u8) bool {
    const st = lstat(io, dir) catch return false;
    return st.kind == .directory;
}

fn lessThan(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.lessThan(u8, a, b);
}

/// The real folders directly in `dir`, by name.
fn realDirsIn(arena: Allocator, io: Io, dir: []const u8) Allocator.Error![]const []const u8 {
    var d = Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch return &.{};
    defer d.close(io);
    var names: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (it.next(io) catch null) |e| {
        if (e.kind != .directory or !std.unicode.utf8ValidateSlice(e.name)) continue;
        try names.append(arena, try arena.dupe(u8, e.name));
    }
    std.mem.sort([]const u8, names.items, {}, lessThan);
    return names.items;
}

/// The `<folder>` level of Claude Code's layout, as it is on disk, but `s`. Nothing when `claude-<uid>` is not a real
/// folder.
fn projectDirs(arena: Allocator, io: Io, root: []const u8, id: u32) Allocator.Error![]const []const u8 {
    const own = try ownDir(arena, root, id);
    if (!isRealDir(io, own)) return &.{};
    var out: std.ArrayList([]const u8) = .empty;
    for (try realDirsIn(arena, io, own)) |n| {
        if (std.mem.eql(u8, n, PROCESS_TMP_DIR)) continue;
        try out.append(arena, try join(arena, &.{ own, n }));
    }
    return out.items;
}

/// The processes' folders in `claude-<uid>/s`, by name, as they are on disk. Nothing when `claude-<uid>` or `s` is not
/// a real folder.
fn processDirs(arena: Allocator, io: Io, root: []const u8, id: u32) Allocator.Error![]const []const u8 {
    const own = try ownDir(arena, root, id);
    const s = try join(arena, &.{ own, PROCESS_TMP_DIR });
    if (!isRealDir(io, own) or !isRealDir(io, s)) return &.{};
    var out: std.ArrayList([]const u8) = .empty;
    for (try realDirsIn(arena, io, s)) |n| if (isProcessTmpName(n)) try out.append(arena, n);
    return out.items;
}

/// Whether `dir` is a session's folder that may be removed: a real folder whose real path is inside `root`.
fn removable(arena: Allocator, io: Io, root: []const u8, dir: []const u8) Allocator.Error!bool {
    return removableAs(arena, io, root, dir, isSessionId);
}

/// Whether `dir` is a folder named as `named` allows that may be removed: a real folder whose real path is inside
/// `root`.
fn removableAs(arena: Allocator, io: Io, root: []const u8, dir: []const u8, named: *const fn ([]const u8) bool) Allocator.Error!bool {
    if (!named(std.fs.path.basename(dir)) or !isRealDir(io, dir)) return false;
    const real_root = fs.canonicalize(arena, io, root) catch return false;
    const real_dir = fs.canonicalize(arena, io, dir) catch return false;
    return !std.mem.eql(u8, real_dir, real_root) and try util.isInside(arena, real_dir, real_root);
}

/// The session whose temporary folder a file is in, by Claude Code's layout (`claude-<uid>/<folder>/<session id>/…`), or
/// the process's folder, as `s/<12 digits>`, in the later one (`claude-<uid>/s/<12 digits>/…`): the names sweepClaudeTmp
/// asks to keep. A fork's conversation still names the files of the one it was forked from. The result is part of
/// `file`.
pub fn sessionOfTmpFile(file: []const u8, id: u32) ?[]const u8 {
    var buf: [32]u8 = undefined;
    const own = std.fmt.bufPrint(&buf, "claude-{d}", .{id}) catch unreachable;
    var it = std.mem.splitScalar(u8, file, '/');
    while (it.next()) |part| {
        if (!std.mem.eql(u8, part, own)) continue;
        const next = it.next() orelse return null;
        const third = it.next() orelse return null;
        // Something after it.
        const more = it.peek() != null;
        if (std.mem.eql(u8, next, PROCESS_TMP_DIR) and isProcessTmpName(third)) {
            if (!more) return null;
            const start = @intFromPtr(next.ptr) - @intFromPtr(file.ptr);
            return file[start .. start + next.len + 1 + third.len];
        }
        return if (more and isSessionId(third)) third else null;
    }
    return null;
}

/// The folders Claude Code made for a session under `root`: looked up on disk, never put together from the session's
/// folder.
pub fn sessionTmpDirs(arena: Allocator, io: Io, root: []const u8, session_id: []const u8, id: u32) Allocator.Error![]const []const u8 {
    if (!isSessionId(session_id)) return &.{};
    var out: std.ArrayList([]const u8) = .empty;
    for (try projectDirs(arena, io, root, id)) |project| {
        const d = try join(arena, &.{ project, session_id });
        if (try removable(arena, io, root, d)) try out.append(arena, d);
    }
    return out.items;
}

/// Removes a session's folders under `root`, and returns them. A symbolic link inside is removed, not followed.
pub fn removeSessionTmp(arena: Allocator, io: Io, root: []const u8, session_id: []const u8, id: u32) ![]const []const u8 {
    const dirs = try sessionTmpDirs(arena, io, root, session_id, id);
    for (dirs) |dir| {
        // What is gone already is no failure.
        try Dir.cwd().deleteTree(io, dir);
        // Only when it is empty now.
        if (std.fs.path.dirname(dir)) |parent| Dir.cwd().deleteDir(io, parent) catch {};
    }
    return dirs;
}

fn mtimeMs(st: Dir.Stat) i64 {
    const ns = st.mtime.nanoseconds;
    return if (ns < 0) 0 else @intCast(@divTrunc(ns, std.time.ns_per_ms));
}

/// Whether anything in `dir` changed at `since` or later. What cannot be read counts as changed: it is then not
/// removed.
fn changedSince(arena: Allocator, io: Io, dir: []const u8, since: i64) Allocator.Error!bool {
    var folders: std.ArrayList([]const u8) = .empty;
    try folders.append(arena, dir);
    while (folders.pop()) |folder| {
        const changed = changedIn(arena, io, folder, since, &folders) catch |e| switch (e) {
            error.FileNotFound => continue,
            error.OutOfMemory => return error.OutOfMemory,
            else => return true,
        };
        if (changed) return true;
    }
    return false;
}

fn changedIn(arena: Allocator, io: Io, folder: []const u8, since: i64, folders: *std.ArrayList([]const u8)) !bool {
    if (mtimeMs(try lstat(io, folder)) >= since) return true;
    var d = try Dir.cwd().openDir(io, folder, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    while (try it.next(io)) |e| {
        const file = try join(arena, &.{ folder, e.name });
        if (e.kind == .directory) {
            try folders.append(arena, file);
        } else if (mtimeMs(try lstat(io, file)) >= since) return true;
    }
    return false;
}

/// When a file was made (ms), or null where that cannot be read (the file system does not record it). Not following a
/// symbolic link.
fn createdMs(arena: Allocator, path: []const u8) Allocator.Error!?i64 {
    const z = try arena.dupeSentinel(u8, path, 0);
    switch (builtin.os.tag) {
        .linux => {
            const linux = std.os.linux;
            var st: linux.Statx = undefined;
            const rc = linux.statx(linux.AT.FDCWD, z, linux.AT.SYMLINK_NOFOLLOW, .{ .BTIME = true }, &st);
            if (linux.errno(rc) != .SUCCESS or !st.mask.BTIME or st.btime.sec < 0) return null;
            return @as(i64, st.btime.sec) * 1000 + @divTrunc(@as(i64, st.btime.nsec), std.time.ns_per_ms);
        },
        else => {
            var st: std.c.Stat = undefined;
            if (std.c.fstatat(std.c.AT.FDCWD, z, &st, std.c.AT.SYMLINK_NOFOLLOW) != 0) return null;
            const t = st.birthtime();
            if (t.sec < 0) return null;
            return @as(i64, t.sec) * 1000 + @divTrunc(@as(i64, t.nsec), std.time.ns_per_ms);
        },
    }
}

/// Whether a process's folder in `s` may be that of a running Claude Code, by when they started (`startedAt` of
/// `claude agents`; null when a row does not tell): one made from MADE_BEFORE_START before to MADE_AFTER_START after
/// one of them started, however old. A Claude Code whose start is not known may have any of them.
pub fn madeForRunning(arena: Allocator, io: Io, dir: []const u8, started: []const ?i64) Allocator.Error!bool {
    const known = try arena.alloc(i64, started.len);
    for (started, known) |s, *k| k.* = s orelse return true;
    const Since = struct {
        arena: Allocator,
        io: Io,
        dir: []const u8,
        fn call(c: @This(), since: i64) Allocator.Error!bool {
            return changedSince(c.arena, c.io, c.dir, since);
        }
    };
    return madeNearAStart(try createdMs(arena, dir), known, Since{ .arena = arena, .io = io, .dir = dir }, Since.call);
}

/// madeForRunning, for a folder made at `made`. Where that cannot be read, a folder that anything in changed after the
/// earliest start less MADE_BEFORE_START is kept (`changed_since`).
pub fn madeNearAStart(
    made: ?i64,
    started: []const i64,
    ctx: anytype,
    comptime changed_since: fn (@TypeOf(ctx), i64) Allocator.Error!bool,
) Allocator.Error!bool {
    if (started.len == 0) return false;
    const m = made orelse return changed_since(ctx, std.mem.min(i64, started) - MADE_BEFORE_START_MS);
    for (started) |s| if (m >= s - MADE_BEFORE_START_MS and m <= s + MADE_AFTER_START_MS) return true;
    return false;
}

/// How many bytes the files in `dir` take, as their sizes say. A symbolic link counts as itself.
fn treeBytes(arena: Allocator, io: Io, dir: []const u8) Allocator.Error!u64 {
    var bytes: u64 = 0;
    var folders: std.ArrayList([]const u8) = .empty;
    try folders.append(arena, dir);
    while (folders.pop()) |folder| {
        var d = Dir.cwd().openDir(io, folder, .{ .iterate = true }) catch continue;
        defer d.close(io);
        var it = d.iterate();
        while (it.next(io) catch null) |e| {
            const file = try join(arena, &.{ folder, e.name });
            if (e.kind == .directory) {
                try folders.append(arena, file);
            } else if (lstat(io, file)) |st| {
                bytes += st.size;
            } else |_| {}
        }
    }
    return bytes;
}

pub const Failure = struct { dir: []const u8, why: []const u8 };

pub const SweepResult = struct {
    removed: []const []const u8 = &.{},
    /// What the files in the folders removed took (treeBytes).
    removed_bytes: u64 = 0,
    failed: []const Failure = &.{},
};

fn Sweep(comptime Ctx: type) type {
    return struct {
        arena: Allocator,
        io: Io,
        root: []const u8,
        since: i64,
        ctx: Ctx,
        keep: *const fn (Ctx, []const u8) bool,
        removed: std.ArrayList([]const u8) = .empty,
        removed_bytes: u64 = 0,
        failed: std.ArrayList(Failure) = .empty,

        fn one(s: *@This(), name: []const u8, dir: []const u8, named: *const fn ([]const u8) bool) Allocator.Error!void {
            if (s.keep(s.ctx, name) or !try removableAs(s.arena, s.io, s.root, dir, named) or
                try changedSince(s.arena, s.io, dir, s.since)) return;
            // Reading a large folder takes a while: the session may have been opened again meanwhile.
            if (s.keep(s.ctx, name)) return;
            const bytes = try treeBytes(s.arena, s.io, dir);
            if (Dir.cwd().deleteTree(s.io, dir)) {
                try s.removed.append(s.arena, dir);
                s.removed_bytes += bytes;
            } else |e| {
                try s.failed.append(s.arena, .{ .dir = dir, .why = try why_mod.osError(s.arena, e) });
            }
        }
    };
}

/// Removes the sessions' folders under `root` that nothing has changed in for `max_age_ms`, except those `keep` names.
/// Only folders named as a session's id, at the level Claude Code puts them, and the processes' folders in `s`, named
/// with 12 digits, are looked at. `keep` is asked about a process's folder as `s/<12 digits>`.
pub fn sweepClaudeTmp(
    arena: Allocator,
    io: Io,
    root: []const u8,
    ctx: anytype,
    keep: *const fn (@TypeOf(ctx), []const u8) bool,
    now_ms: i64,
    max_age_ms: i64,
    id: u32,
) Allocator.Error!SweepResult {
    var sweep: Sweep(@TypeOf(ctx)) = .{ .arena = arena, .io = io, .root = root, .since = now_ms - max_age_ms, .ctx = ctx, .keep = keep };
    for (try projectDirs(arena, io, root, id)) |project| {
        for (try realDirsIn(arena, io, project)) |name|
            try sweep.one(name, try join(arena, &.{ project, name }), isSessionId);
        // Only when it is empty now.
        Dir.cwd().deleteDir(io, project) catch {};
    }
    // `s` itself stays: the Claude Codes that start next make their folders in it.
    const s = try join(arena, &.{ try ownDir(arena, root, id), PROCESS_TMP_DIR });
    for (try processDirs(arena, io, root, id)) |name| {
        const label = try std.fmt.allocPrint(arena, "{s}/{s}", .{ PROCESS_TMP_DIR, name });
        try sweep.one(label, try join(arena, &.{ s, name }), isProcessTmpName);
    }
    return .{ .removed = sweep.removed.items, .removed_bytes = sweep.removed_bytes, .failed = sweep.failed.items };
}

test {
    _ = @import("claude_tmp_test.zig");
}
