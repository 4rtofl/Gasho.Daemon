// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of this area share: a folder of their own, files in it, git run without the person's settings, and a
//! fake gh.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");

const testing = std.testing;

pub const Env = struct {
    io: Io,
    tmp: fs.TempDir,
    arena: std.heap.ArenaAllocator,
    /// The folder by its real path.
    root: []const u8,

    pub fn init(prefix: []const u8) !Env {
        const io = testing.io;
        var tmp = try fs.TempDir.init(io, testing.allocator, prefix);
        errdefer tmp.deinit();
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        errdefer arena.deinit();
        const root = try fs.canonicalize(arena.allocator(), io, tmp.path);
        return .{ .io = io, .tmp = tmp, .arena = arena, .root = root };
    }

    pub fn deinit(e: *Env) void {
        e.tmp.deinit();
        e.arena.deinit();
    }

    pub fn path(e: *Env, rel: []const u8) ![]const u8 {
        if (rel.len > 0 and rel[0] == '/') return rel;
        return std.fs.path.join(e.arena.allocator(), &.{ e.root, rel });
    }

    pub fn dir(e: *Env, rel: []const u8) !void {
        try fs.makeDirs(e.io, try e.path(rel), 0o755);
    }

    pub fn file(e: *Env, rel: []const u8, text: []const u8) !void {
        const p = try e.path(rel);
        if (std.fs.path.dirname(p)) |d| try fs.makeDirs(e.io, d, 0o755);
        try fs.write(e.io, p, text, .{ .mode = 0o644 });
    }

    pub fn read(e: *Env, rel: []const u8) ![]const u8 {
        return fs.readFile(e.arena.allocator(), e.io, try e.path(rel));
    }

    pub fn exists(e: *Env, rel: []const u8) !bool {
        return fs.exists(e.io, try e.path(rel));
    }

    /// A symbolic link at `rel` to `target` (as given).
    pub fn link(e: *Env, target: []const u8, rel: []const u8) !void {
        try Dir.cwd().symLink(e.io, target, try e.path(rel), .{});
    }

    /// Runs git in `cwd` without the person's settings; its stdout, trimmed.
    pub fn git(e: *Env, cwd: []const u8, args: []const []const u8) ![]const u8 {
        const a = e.arena.allocator();
        var failure: util.RunError = .{};
        const out = util.run(a, e.io, "git", args, .{
            .cwd = cwd,
            .env = &.{ .{ "GIT_CONFIG_GLOBAL", "/dev/null" }, .{ "GIT_CONFIG_NOSYSTEM", "1" } },
        }, &failure) catch |err| {
            std.debug.print("git {s}: {s}\n", .{ try std.mem.join(a, " ", args), failure.stderr });
            return err;
        };
        return std.mem.trim(u8, out, " \n");
    }

    pub fn commit(e: *Env, cwd: []const u8, msg: []const u8) ![]const u8 {
        const a = e.arena.allocator();
        const name = try a.dupe(u8, msg);
        for (name) |*c| if (!std.ascii.isAlphanumeric(c.*)) {
            c.* = '-';
        };
        try e.file(try std.fmt.allocPrint(a, "{s}/{s}.txt", .{ cwd, name }), msg);
        _ = try e.git(cwd, &.{ "add", "-A" });
        _ = try e.git(cwd, &.{ "-c", "user.name=Ama", "-c", "user.email=a@example.com", "commit", "-m", msg });
        return e.git(cwd, &.{ "rev-parse", "HEAD" });
    }

    /// A fake `gh` that logs its arguments, folder and environment, then runs `body` (sh). The path and the log's.
    pub fn fakeGh(e: *Env, name: []const u8, body: []const u8) ![2][]const u8 {
        const a = e.arena.allocator();
        const gh = try e.path(name);
        const log = try std.fmt.allocPrint(a, "{s}.log", .{gh});
        const script = try std.fmt.allocPrint(a, "#!/bin/sh\nprintf '%s\\n' \"$*\" \"$PWD\" \"GH_PROMPT_DISABLED=$GH_PROMPT_DISABLED GIT_TERMINAL_PROMPT=$GIT_TERMINAL_PROMPT\" >> '{s}'\n{s}\n", .{ log, body });
        try util.writeProgram(e.io, gh, script);
        return .{ gh, log };
    }

    /// The lines of a log that start with `prefix`.
    pub fn logged(e: *Env, log: []const u8, prefix: []const u8) ![]const []const u8 {
        const a = e.arena.allocator();
        const text = fs.readFile(a, e.io, log) catch "";
        var out: std.ArrayList([]const u8) = .empty;
        var it = std.mem.tokenizeScalar(u8, text, '\n');
        while (it.next()) |l| if (std.mem.startsWith(u8, l, prefix)) try out.append(a, l);
        return out.items;
    }
};

pub fn expectStrings(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

pub fn expectContains(said: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, said, part) == null) {
        std.debug.print("no \"{s}\" in \"{s}\"\n", .{ part, said });
        return error.TestExpectedEqual;
    }
}

/// A repository pushed to a bare remote, with two worktrees beside it: "done" (pushed) and "wip".
pub const Repo = struct {
    env: Env,
    dir: []const u8,
    repo: []const u8,
    remote: []const u8,
    done: []const u8,
    wip: []const u8,

    pub fn init() !Repo {
        var env = try Env.init("gasho-wt-");
        errdefer env.deinit();
        var r: Repo = undefined;
        r.dir = env.root;
        r.remote = try env.path("remote.git");
        r.repo = try env.path("repo");
        r.done = try env.path("repo-done");
        r.wip = try env.path("repo-wip");
        _ = try env.git(r.dir, &.{ "init", "--bare", "-b", "main", r.remote });
        _ = try env.git(r.dir, &.{ "init", "-b", "main", r.repo });
        _ = try env.commit(r.repo, "first");
        _ = try env.git(r.repo, &.{ "remote", "add", "origin", r.remote });
        _ = try env.git(r.repo, &.{ "push", "-u", "origin", "main" });
        _ = try env.git(r.repo, &.{ "worktree", "add", "-b", "feat/done", r.done });
        _ = try env.commit(r.done, "done work");
        _ = try env.git(r.done, &.{ "push", "origin", "feat/done" });
        _ = try env.git(r.repo, &.{ "worktree", "add", "-b", "feat/wip", r.wip });
        r.env = env;
        return r;
    }

    pub fn deinit(r: *Repo) void {
        r.env.deinit();
    }

    /// The branches of the repository, sorted.
    pub fn branches(r: *Repo) ![]const []const u8 {
        const a = r.env.arena.allocator();
        const out = try r.env.git(r.repo, &.{ "branch", "--format=%(refname:short)" });
        var list: std.ArrayList([]const u8) = .empty;
        var it = std.mem.splitScalar(u8, out, '\n');
        while (it.next()) |l| try list.append(a, l);
        std.mem.sort([]const u8, list.items, {}, struct {
            fn less(_: void, x: []const u8, y: []const u8) bool {
                return std.mem.lessThan(u8, x, y);
            }
        }.less);
        return list.items;
    }
};

/// `s` written `n` times.
pub fn repeat(comptime s: []const u8, comptime n: usize) []const u8 {
    const Out = struct {
        const bytes: [s.len * n]u8 = blk: {
            var out: [s.len * n]u8 = undefined;
            for (0..n) |i| @memcpy(out[i * s.len ..][0..s.len], s);
            break :blk out;
        };
    };
    return &Out.bytes;
}
