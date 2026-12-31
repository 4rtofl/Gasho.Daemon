// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! claude_tmp/tests.rs (claude-tmp.test.ts, 4rtofl/Gasho.Legacy 91a86d8).

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const tmp_mod = @import("claude_tmp.zig");

const UID: u32 = 1000;
const A = "0b4d15fc-2468-4535-a574-5db3ba695366";
const B = "8b2865d0-3f0c-4a4c-9e0c-14092681530e";
const C = "e2f97bb2-a44c-41b3-a9a6-24b4ade72272";
const HOUR: i64 = 3_600_000;
/// 2026-11-18T12:00:00Z.
const NOW: i64 = 1_795_521_600_000;
const MAX_AGE: i64 = 72 * HOUR;
const MINUTE: i64 = 60_000;
const P1 = "123456789012";
const P2 = "607163714066";
const P3 = "000000000001";

const T = struct {
    arena: std.heap.ArenaAllocator,
    temp: fs.TempDir,
    dir: []const u8,
    root: []const u8,
    project: []const u8,

    fn init() !T {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        errdefer arena.deinit();
        var temp = try fs.TempDir.init(testing.io, testing.allocator, "gasho-claude-tmp-");
        errdefer temp.deinit();
        const dir = try fs.canonicalize(arena.allocator(), testing.io, temp.path);
        var t: T = .{ .arena = arena, .temp = temp, .dir = dir, .root = "", .project = "" };
        t.root = try t.path(&.{ dir, "root" });
        t.project = try t.path(&.{ t.root, "claude-1000", "-home-rg-repo" });
        try fs.makeDirs(testing.io, t.project, 0o700);
        return t;
    }

    fn deinit(t: *T) void {
        t.temp.deinit();
        t.arena.deinit();
    }

    fn a(t: *T) std.mem.Allocator {
        return t.arena.allocator();
    }

    fn path(t: *T, parts: []const []const u8) ![]const u8 {
        return std.fs.path.join(t.a(), parts);
    }

    fn setTime(t: *T, file: []const u8, at: i64) !void {
        const z = try t.a().dupeSentinel(u8, file, 0);
        const ts: std.c.timespec = .{ .sec = @intCast(@divFloor(at, 1000)), .nsec = @intCast(@mod(at, 1000) * 1_000_000) };
        const times = [2]std.c.timespec{ ts, ts };
        try testing.expectEqual(@as(c_int, 0), std.c.utimensat(std.c.AT.FDCWD, z, &times, 0));
    }

    /// Sets the time of a folder and all that is in it.
    fn age(t: *T, dir: []const u8, at: i64) !void {
        var d = try Dir.cwd().openDir(testing.io, dir, .{ .iterate = true });
        defer d.close(testing.io);
        var it = d.iterate();
        while (try it.next(testing.io)) |e| {
            const file = try t.path(&.{ dir, e.name });
            if (e.kind == .directory) try t.age(file, at) else try t.setTime(file, at);
        }
        try t.setTime(dir, at);
    }

    fn write(t: *T, file: []const u8, text: []const u8) !void {
        _ = t;
        try fs.write(testing.io, file, text, .{ .mode = 0o666 });
    }

    /// A session's folder as Claude Code leaves it, last changed at `at`.
    fn session(t: *T, project: []const u8, id: []const u8, at: i64) ![]const u8 {
        const dir = try t.path(&.{ project, id });
        try fs.makeDirs(testing.io, try t.path(&.{ dir, "scratchpad" }), 0o700);
        try fs.makeDirs(testing.io, try t.path(&.{ dir, "tasks" }), 0o700);
        try t.write(try t.path(&.{ dir, "scratchpad", "note.txt" }), "x");
        try t.age(dir, at);
        return dir;
    }

    /// A process's folder (`s/<name>`) as Claude Code leaves it, last changed at `at`.
    fn process(t: *T, root: []const u8, name: []const u8, at: i64) ![]const u8 {
        const dir = try t.path(&.{ root, "claude-1000", "s", name });
        try fs.makeDirs(testing.io, try t.path(&.{ dir, "scratchpad" }), 0o700);
        try t.write(try t.path(&.{ dir, "scratchpad", "note.txt" }), "x");
        try t.age(dir, at);
        return dir;
    }

    fn symlink(t: *T, target: []const u8, link: []const u8) !void {
        try Dir.cwd().symLink(testing.io, target, link, .{});
        _ = t;
    }

    fn sweep(t: *T, root: []const u8, now: i64) !tmp_mod.SweepResult {
        return tmp_mod.sweepClaudeTmp(t.a(), testing.io, root, {}, nobody, now, tmp_mod.CLAUDE_TMP_MAX_AGE_MS, UID);
    }

    fn remove(t: *T, root: []const u8, id: []const u8) ![]const []const u8 {
        return tmp_mod.removeSessionTmp(t.a(), testing.io, root, id, UID);
    }
};

fn nobody(_: void, _: []const u8) bool {
    return false;
}

fn exists(f: []const u8) bool {
    _ = Dir.cwd().statFile(testing.io, f, .{ .follow_symlinks = false }) catch return false;
    return true;
}

fn expectList(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want) |w| {
        for (got) |g| {
            if (std.mem.eql(u8, w, g)) break;
        } else return error.TestExpectedEqual;
    }
}

test "the folder is in the one chosen with an absolute path, or in gasho's in the cache folder" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const own = std.fs.path.basename(try tmp_mod.claudeTmpRoot(a, "/state", null, null));
    // As the TypeScript gasho-daemon names it: the first 12 hex digits of SHA-256 of the state folder.
    try testing.expectEqualStrings("7ac1387d11b1", own);
    const root = struct {
        fn f(al: std.mem.Allocator, chosen: ?[]const u8, cache: ?[]const u8) ![]const u8 {
            return tmp_mod.claudeTmpRoot(al, "/state", chosen, cache);
        }
    }.f;
    const at = struct {
        fn f(al: std.mem.Allocator, base: []const u8, name: []const u8) ![]const u8 {
            return std.fs.path.join(al, &.{ base, name });
        }
    }.f;
    try testing.expectEqualStrings(try at(a, "/data/tmp/", own), try root(a, "/data/tmp/", "/c"));
    try testing.expectEqualStrings(try at(a, "/c/gasho/claude-tmp", own), try root(a, null, "/c"));
    try testing.expectEqualStrings(try at(a, "/c/gasho/claude-tmp", own), try root(a, "relative/tmp", "/c"));
    try testing.expectEqualStrings(try at(a, "/c/gasho/claude-tmp", own), try root(a, "", "/c"));
    try testing.expectEqualStrings(try std.fs.path.join(a, &.{ util.homeDir(), ".cache/gasho/claude-tmp", own }), try root(a, null, null));
    // A daemon with another state folder has another folder; the same folder, the same one.
    try testing.expect(!std.mem.eql(u8, try tmp_mod.claudeTmpRoot(a, "/state/one", null, null), try tmp_mod.claudeTmpRoot(a, "/state/two", null, null)));
    try testing.expectEqualStrings(try tmp_mod.claudeTmpRoot(a, "/state/one/", null, null), try tmp_mod.claudeTmpRoot(a, "/state/one", null, null));
}

test "a daemon with another state folder leaves the first one's sessions alone" {
    var t = try T.init();
    defer t.deinit();
    const first = try tmp_mod.claudeTmpRoot(t.a(), "/state/one", t.root, null);
    const second = try tmp_mod.claudeTmpRoot(t.a(), "/state/two", t.root, null);
    const running = try t.session(try t.path(&.{ first, "claude-1000", "-home-rg-app" }), A, NOW - 100 * HOUR);
    const left = try t.session(try t.path(&.{ second, "claude-1000", "-home-rg-app" }), B, NOW - 100 * HOUR);
    try expectList(&.{left}, (try t.sweep(second, NOW)).removed);
    try testing.expect(exists(running));
}

test "a folder is ready when claude code can make its own in it, and leaves nothing of the try behind" {
    var t = try T.init();
    defer t.deinit();
    const io = testing.io;
    const fresh = try t.path(&.{ t.dir, "a", "fresh" });
    try tmp_mod.prepareClaudeTmp(t.a(), io, fresh, UID);
    {
        var d = try Dir.cwd().openDir(io, try t.path(&.{ fresh, "claude-1000" }), .{ .iterate = true });
        defer d.close(io);
        var it = d.iterate();
        try testing.expect(try it.next(io) == null);
    }
    const file = try t.path(&.{ t.dir, "file" });
    try t.write(file, "x");
    try testing.expect(std.meta.isError(tmp_mod.prepareClaudeTmp(t.a(), io, try t.path(&.{ file, "below" }), UID)));
    // Root writes in read-only folders.
    if (tmp_mod.uid() == 0) return;
    // Already there, so that making it succeeds: read-only itself, and with a read-only claude-<uid> in it.
    const read_only = try t.path(&.{ t.dir, "read-only" });
    try fs.makeDirs(io, read_only, 0o555);
    defer fs.setMode(io, read_only, 0o755) catch {};
    try testing.expect(std.meta.isError(tmp_mod.prepareClaudeTmp(t.a(), io, read_only, UID)));
    const inner = try t.path(&.{ t.dir, "inner" });
    try fs.makeDirs(io, inner, 0o755);
    const own = try t.path(&.{ inner, "claude-1000" });
    try fs.makeDirs(io, own, 0o555);
    defer fs.setMode(io, own, 0o755) catch {};
    try testing.expect(std.meta.isError(tmp_mod.prepareClaudeTmp(t.a(), io, inner, UID)));
}

test "removing a session removes its folder in every working folder, and nothing else" {
    var t = try T.init();
    defer t.deinit();
    const other = try t.path(&.{ t.root, "claude-1000", "-home-rg-other" });
    const mine = try t.session(t.project, A, NOW);
    const moved = try t.session(other, A, NOW);
    const kept = try t.session(t.project, B, NOW);
    try expectList(&.{ mine, moved }, try t.remove(t.root, A));
    try testing.expect(!exists(mine) and !exists(moved) and exists(kept));
}

test "only a session's id is looked for; a path in its place finds nothing" {
    var t = try T.init();
    defer t.deinit();
    _ = try t.session(t.project, A, NOW);
    var upper: [A.len]u8 = undefined;
    for ([_][]const u8{ "..", "../..", "../" ++ A, "", "*", std.ascii.upperString(&upper, A) }) |id|
        try testing.expectEqual(@as(usize, 0), (try tmp_mod.sessionTmpDirs(t.a(), testing.io, t.root, id, UID)).len);
    try testing.expect(exists(try t.path(&.{ t.project, A })));
}

test "a symbolic link is not followed at any level" {
    var t = try T.init();
    defer t.deinit();
    const io = testing.io;
    const outside = try t.path(&.{ t.dir, "outside" });
    const precious = try t.session(outside, A, NOW);
    // In place of the session's folder, of the working folder, and of claude-<uid>.
    const link = try t.path(&.{ t.project, A });
    try t.symlink(precious, link);
    try testing.expectEqual(@as(usize, 0), (try t.remove(t.root, A)).len);
    fs.removeQuietly(io, link);
    try t.symlink(outside, try t.path(&.{ t.root, "claude-1000", "-link" }));
    try testing.expectEqual(@as(usize, 0), (try t.remove(t.root, A)).len);
    const other = try t.path(&.{ t.dir, "other-root" });
    try fs.makeDirs(io, other, 0o700);
    try t.symlink(outside, try t.path(&.{ other, "claude-1000" }));
    try testing.expectEqual(@as(usize, 0), (try t.remove(other, A)).len);
    try testing.expectEqual(@as(usize, 0), (try t.sweep(other, NOW + 365 * 24 * HOUR)).removed.len);
    try testing.expect(exists(try t.path(&.{ precious, "scratchpad", "note.txt" })));
}

test "a link inside a session's folder is removed, and what it points to stays" {
    var t = try T.init();
    defer t.deinit();
    const outside = try t.path(&.{ t.dir, "outside.txt" });
    try t.write(outside, "keep");
    const mine = try t.session(t.project, A, NOW);
    try t.symlink(outside, try t.path(&.{ mine, "scratchpad", "link" }));
    _ = try t.remove(t.root, A);
    try testing.expect(!exists(mine));
    try testing.expectEqualStrings("keep", try fs.readFile(t.a(), testing.io, outside));
}

test "the clean-up removes what has not changed for 72 hours and keeps what has" {
    var t = try T.init();
    defer t.deinit();
    const old = try t.session(t.project, A, NOW - MAX_AGE - HOUR);
    const recent = try t.session(t.project, B, NOW - MAX_AGE + HOUR);
    // Old itself, but with one file written lately, deep inside.
    const touched = try t.session(t.project, C, NOW - MAX_AGE - HOUR);
    try t.setTime(try t.path(&.{ touched, "scratchpad", "note.txt" }), NOW - HOUR);
    const r = try t.sweep(t.root, NOW);
    try expectList(&.{old}, r.removed);
    try testing.expectEqual(@as(usize, 0), r.failed.len);
    try testing.expect(exists(recent) and exists(touched));
}

test "the empty folder claude code makes at each start goes after 72 hours too" {
    var t = try T.init();
    defer t.deinit();
    const dir = try t.path(&.{ t.project, B });
    try fs.makeDirs(testing.io, try t.path(&.{ dir, "scratchpad" }), 0o700);
    try t.age(dir, NOW - MAX_AGE + HOUR);
    try testing.expectEqual(@as(usize, 0), (try t.sweep(t.root, NOW)).removed.len);
    try t.age(dir, NOW - MAX_AGE - HOUR);
    try expectList(&.{dir}, (try t.sweep(t.root, NOW)).removed);
}

test "the clean-up keeps the folder of a session in use however old" {
    var t = try T.init();
    defer t.deinit();
    const running = try t.session(t.project, A, NOW - 30 * 24 * HOUR);
    const isA = struct {
        fn f(_: void, id: []const u8) bool {
            return std.mem.eql(u8, id, A);
        }
    }.f;
    const r = try tmp_mod.sweepClaudeTmp(t.a(), testing.io, t.root, {}, isA, NOW, tmp_mod.CLAUDE_TMP_MAX_AGE_MS, UID);
    try testing.expectEqual(@as(usize, 0), r.removed.len);
    try testing.expect(exists(running));
}

test "a session opened again while its folder is being read is kept" {
    var t = try T.init();
    defer t.deinit();
    const dir = try t.session(t.project, A, NOW - 30 * 24 * HOUR);
    var asked: u32 = 0;
    const later = struct {
        fn f(count: *u32, _: []const u8) bool {
            count.* += 1;
            return count.* > 1;
        }
    }.f;
    const r = try tmp_mod.sweepClaudeTmp(t.a(), testing.io, t.root, &asked, later, NOW, tmp_mod.CLAUDE_TMP_MAX_AGE_MS, UID);
    try testing.expectEqual(@as(usize, 0), r.removed.len);
    try testing.expectEqual(@as(u32, 2), asked);
    try testing.expect(exists(dir));
}

test "the clean-up touches only sessions' folders in claude-uid of the folder it is given" {
    var t = try T.init();
    defer t.deinit();
    const long = NOW + 365 * 24 * HOUR;
    // Another user's, one beside claude-<uid>, one with another name, a file, and a folder outside.
    const others = [_][]const u8{
        try t.session(try t.path(&.{ t.root, "claude-1001", "-home-x" }), A, NOW),
        try t.session(try t.path(&.{ t.root, "not-claude" }), A, NOW),
        try t.session(try t.path(&.{ t.dir, "outside" }), A, NOW),
    };
    const named = try t.path(&.{ t.project, "not-a-session" });
    try fs.makeDirs(testing.io, named, 0o700);
    const file = try t.path(&.{ t.project, C });
    try t.write(file, "x");
    try testing.expectEqual(@as(usize, 0), (try t.sweep(t.root, long)).removed.len);
    for (others ++ [_][]const u8{ named, file }) |f| try testing.expect(exists(f));
}

test "a folder that does not exist yet is nothing to clean up" {
    var t = try T.init();
    defer t.deinit();
    const none = try t.path(&.{ t.dir, "none" });
    const r = try t.sweep(none, NOW);
    try testing.expectEqual(@as(usize, 0), r.removed.len + r.failed.len);
    try testing.expectEqual(@as(u64, 0), r.removed_bytes);
    try testing.expectEqual(@as(usize, 0), (try t.remove(none, A)).len);
}

fn expectOf(want: ?[]const u8, file: []const u8) !void {
    const got = tmp_mod.sessionOfTmpFile(file, UID);
    if (want) |w| try testing.expectEqualStrings(w, got orelse return error.TestExpectedEqual) else try testing.expect(got == null);
}

test "a file in a session's temporary folder names that session, other paths name none" {
    try expectOf(A, "/c/claude-1000/-w/" ++ A ++ "/scratchpad/a.png");
    try expectOf(null, "/c/claude-1000/-w/" ++ A);
    try expectOf(null, "/c/claude-1000/-w/not-a-session/a.png");
    try expectOf(null, "/c/claude-1/-w/" ++ A ++ "/a.png");
    try expectOf(null, "/home/rg/" ++ A ++ "/a.png");
}

test "a process's folder is named with exactly 12 digits" {
    try testing.expect(tmp_mod.isProcessTmpName(P1));
    for ([_][]const u8{ "", "12345678901", "1234567890123", "12345678901a", "１２３４５６７８９０１２", A, "foo", "../12345678" }) |name|
        try testing.expect(!tmp_mod.isProcessTmpName(name));
}

test "the clean-up removes a process's folder that has not changed for 72 hours and keeps what has" {
    var t = try T.init();
    defer t.deinit();
    const old = try t.process(t.root, P1, NOW - MAX_AGE - HOUR);
    const recent = try t.process(t.root, P2, NOW - MAX_AGE + HOUR);
    // Old itself, but with one file written lately, deep inside.
    const touched = try t.process(t.root, P3, NOW - MAX_AGE - HOUR);
    try t.setTime(try t.path(&.{ touched, "scratchpad", "note.txt" }), NOW - HOUR);
    // The sessions' folders of the earlier layout are cleaned up as before, beside them.
    const session_old = try t.session(t.project, A, NOW - MAX_AGE - HOUR);
    const r = try t.sweep(t.root, NOW);
    try expectList(&.{ old, session_old }, r.removed);
    try testing.expectEqual(@as(usize, 0), r.failed.len);
    // The two note.txt of one byte each.
    try testing.expectEqual(@as(u64, 2), r.removed_bytes);
    try testing.expect(exists(recent) and exists(touched));
    // claude-<uid>/s itself stays, for the Claude Codes that start next.
    try testing.expect(exists(try t.path(&.{ t.root, "claude-1000", "s" })));
}

const Asked = struct {
    arena: std.mem.Allocator,
    names: std.ArrayList([]const u8) = .empty,

    fn keep(a: *Asked, name: []const u8) bool {
        a.names.append(a.arena, a.arena.dupe(u8, name) catch unreachable) catch unreachable;
        return std.mem.eql(u8, name, "s/" ++ P1);
    }
};

test "the clean-up asks about a process's folder as s/ and its name, and keeps it however old" {
    var t = try T.init();
    defer t.deinit();
    const kept = try t.process(t.root, P1, NOW - 30 * 24 * HOUR);
    const gone = try t.process(t.root, P2, NOW - 30 * 24 * HOUR);
    var asked: Asked = .{ .arena = t.a() };
    const r = try tmp_mod.sweepClaudeTmp(t.a(), testing.io, t.root, &asked, Asked.keep, NOW, tmp_mod.CLAUDE_TMP_MAX_AGE_MS, UID);
    try expectList(&.{gone}, r.removed);
    try testing.expect(exists(try t.path(&.{ kept, "scratchpad", "note.txt" })));
    for (asked.names.items) |n| try testing.expect(std.mem.eql(u8, n, "s/" ++ P1) or std.mem.eql(u8, n, "s/" ++ P2));
    var seen: [2]bool = .{ false, false };
    for (asked.names.items) |n| seen[if (std.mem.eql(u8, n, "s/" ++ P1)) 0 else 1] = true;
    try testing.expect(seen[0] and seen[1]);
}

test "only folders named with 12 digits in s are removed, and a symbolic link is not followed" {
    var t = try T.init();
    defer t.deinit();
    const long = NOW + 365 * 24 * HOUR;
    const s = try t.path(&.{ t.root, "claude-1000", "s" });
    var others: std.ArrayList([]const u8) = .empty;
    for ([_][]const u8{ "foo", A, "123", "1234567890123" }) |name| try others.append(t.a(), try t.process(t.root, name, NOW));
    // A link named as a process's folder, and the folder it points to.
    const outside = try t.path(&.{ t.dir, "outside" });
    const precious = try t.process(outside, P1, NOW);
    try t.symlink(precious, try t.path(&.{ s, P2 }));
    // A file named as one.
    try t.write(try t.path(&.{ s, P3 }), "x");
    // Another user's, and one outside claude-<uid>.
    try others.append(t.a(), try t.process(try t.path(&.{ t.root, "claude-1001" }), P1, NOW));
    const beside = try t.path(&.{ t.root, "s", P1 });
    try fs.makeDirs(testing.io, beside, 0o700);
    try t.age(beside, NOW);
    try others.append(t.a(), beside);
    try others.append(t.a(), try t.path(&.{ s, P2 }));
    try others.append(t.a(), try t.path(&.{ s, P3 }));
    const r = try t.sweep(t.root, long);
    try testing.expectEqual(@as(usize, 0), r.removed.len);
    for (others.items) |f| try testing.expect(exists(f));
    try testing.expect(exists(try t.path(&.{ precious, "scratchpad", "note.txt" })));
}

test "a symbolic link in place of s is not followed" {
    var t = try T.init();
    defer t.deinit();
    const outside = try t.path(&.{ t.dir, "outside" });
    const precious = try t.process(outside, P1, NOW);
    try t.symlink(std.fs.path.dirname(precious).?, try t.path(&.{ t.root, "claude-1000", "s" }));
    try testing.expectEqual(@as(usize, 0), (try t.sweep(t.root, NOW + 365 * 24 * HOUR)).removed.len);
    try testing.expect(exists(try t.path(&.{ precious, "scratchpad", "note.txt" })));
}

test "removing a session leaves the processes' folders alone" {
    var t = try T.init();
    defer t.deinit();
    const dir = try t.process(t.root, P1, NOW - 30 * 24 * HOUR);
    // As if a folder of the earlier layout had a session's id in s.
    const named = try t.process(t.root, A, NOW - 30 * 24 * HOUR);
    try testing.expectEqual(@as(usize, 0), (try t.remove(t.root, A)).len);
    try testing.expect(exists(dir) and exists(named));
}

test "a file in a process's folder names s and its name" {
    try expectOf("s/" ++ P1, "/c/claude-1000/s/" ++ P1 ++ "/scratchpad/a.png");
    try expectOf("s/" ++ P1, "/c/claude-1000/s/" ++ P1 ++ "/scratchpad");
    try expectOf(null, "/c/claude-1000/s/" ++ P1);
    try expectOf(null, "/c/claude-1000/s/123/a.png");
    try expectOf(null, "/c/claude-1000/s/foo/a.png");
    try expectOf(null, "/c/claude-1/s/" ++ P1 ++ "/a.png");
    try expectOf(null, "/c/x/s/" ++ P1 ++ "/a.png");
}

const Changed = struct {
    asked: ?i64 = null,

    /// Last changed a day ago.
    fn since(c: *Changed, at: i64) std.mem.Allocator.Error!bool {
        c.asked = at;
        return at <= NOW - 24 * HOUR;
    }

    fn unread(_: *Changed, _: i64) std.mem.Allocator.Error!bool {
        @panic("read only when the time it was made is unknown");
    }
};

test "a process's folder made from 10 minutes before to a minute after a claude code started is that one's" {
    const start = NOW - 30 * 24 * HOUR;
    var c: Changed = .{};
    const near = struct {
        fn f(cc: *Changed, made: i64) !bool {
            return tmp_mod.madeNearAStart(made, &.{ NOW, NOW - 30 * 24 * HOUR }, cc, Changed.unread);
        }
    }.f;
    // However old.
    try testing.expect(try near(&c, start - 10 * MINUTE));
    try testing.expect(try near(&c, start - 6 * 1000));
    try testing.expect(try near(&c, start + MINUTE));
    try testing.expect(try near(&c, NOW - 200));
    try testing.expect(!try near(&c, start - 10 * MINUTE - 1));
    try testing.expect(!try near(&c, start + MINUTE + 1));
    try testing.expect(!try near(&c, NOW - HOUR));
    // No Claude Code runs.
    try testing.expect(!try tmp_mod.madeNearAStart(start, &.{}, &c, Changed.unread));
}

test "when the time a folder was made cannot be read, what changed after the earliest start less 10 minutes is kept" {
    var c: Changed = .{};
    try testing.expect(try tmp_mod.madeNearAStart(null, &.{ NOW - HOUR, NOW - 2 * 24 * HOUR, NOW }, &c, Changed.since));
    try testing.expectEqual(@as(?i64, NOW - 2 * 24 * HOUR - 10 * MINUTE), c.asked);
    try testing.expect(!try tmp_mod.madeNearAStart(null, &.{NOW - HOUR}, &c, Changed.since));
    c.asked = null;
    try testing.expect(!try tmp_mod.madeNearAStart(null, &.{}, &c, Changed.since));
    try testing.expectEqual(@as(?i64, null), c.asked);
}

test "a folder just made is kept for a claude code just started, and one whose start is unknown keeps all" {
    var t = try T.init();
    defer t.deinit();
    // Made now: the time it was made is now, or, where that cannot be read, it changed now.
    const dir = try t.path(&.{ t.root, "claude-1000", "s", P1 });
    try fs.makeDirs(testing.io, try t.path(&.{ dir, "scratchpad" }), 0o700);
    const real_now = util.nowMs();
    try testing.expect(try tmp_mod.madeForRunning(t.a(), testing.io, dir, &.{real_now}));
    try testing.expect(!try tmp_mod.madeForRunning(t.a(), testing.io, dir, &.{}));
    const old = try t.process(t.root, P2, NOW - 30 * 24 * HOUR);
    try testing.expect(try tmp_mod.madeForRunning(t.a(), testing.io, old, &.{ real_now - 365 * 24 * HOUR, null }));
}
