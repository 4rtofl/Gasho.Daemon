// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a session's folder is in git (git.rs): its GitHub repository, its worktree, and the repositories inside a
//! folder that holds several. What is returned lives in the arena given (which tasks share: it is thread safe).

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");

pub const Env = []const util.EnvVar;

pub const Error = util.Error;

/// Accepts https (optionally with credentials) and ssh remotes. Never returns the raw URL.
/// (`github\.com[:/]([^/\s]+)\/([^/\s]+?)(?:\.git)?\/?$` on the trimmed URL.)
pub fn parseGithubUrl(arena: Allocator, url_in: []const u8) Allocator.Error!?p.GitHubRepo {
    const url = common.trim(url_in);
    var from: usize = 0;
    // The regular expression takes the first "github.com" from which the rest matches.
    while (std.mem.findPos(u8, url, from, "github.com")) |start| {
        if (try matchOwnerName(arena, url[start + "github.com".len ..])) |r| return r;
        from = start + 1;
    }
    return null;
}

fn matchOwnerName(arena: Allocator, rest_in: []const u8) Allocator.Error!?p.GitHubRepo {
    if (rest_in.len == 0 or (rest_in[0] != ':' and rest_in[0] != '/')) return null;
    var path = rest_in[1..];
    if (std.mem.endsWith(u8, path, "/")) path = path[0 .. path.len - 1];
    const slash = std.mem.findScalar(u8, path, '/') orelse return null;
    const owner = path[0..slash];
    var name = path[slash + 1 ..];
    if (std.mem.endsWith(u8, name, ".git") and name.len > 4) name = name[0 .. name.len - 4];
    if (!isPart(owner) or !isPart(name)) return null;
    return .{
        .owner = try arena.dupe(u8, owner),
        .name = try arena.dupe(u8, name),
        .url = try std.fmt.allocPrint(arena, "https://github.com/{s}/{s}", .{ owner, name }),
    };
}

fn isPart(s: []const u8) bool {
    if (s.len == 0 or std.mem.findScalar(u8, s, '/') != null) return false;
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const c = if (i + n <= s.len) std.unicode.utf8Decode(s[i..][0..n]) catch 0xfffd else 0xfffd;
        if (common.isRustSpace(c)) return false;
        i += n;
    }
    return true;
}

/// The GitHub repository of the origin of `cwd`; git is given `env` too.
pub fn githubRepoOf(arena: Allocator, io: Io, cwd: []const u8, env: Env) Io.Cancelable!?p.GitHubRepo {
    var failure: util.RunError = .{};
    const out = util.run(arena, io, "git", &.{ "-C", cwd, "remote", "get-url", "origin" }, .{ .timeout_ms = 5_000, .env = env }, &failure) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return null,
    };
    return parseGithubUrl(arena, out) catch null;
}

/// Read-only git: no optional locks (git status would otherwise refresh the index), stable English output; with `env`
/// too.
pub fn gitWith(arena: Allocator, io: Io, cwd: []const u8, args: []const []const u8, env: Env, failure: *util.RunError) Error![]const u8 {
    const all = try std.mem.concat(arena, []const u8, &.{ &.{ "-C", cwd }, args });
    const vars = try std.mem.concat(arena, util.EnvVar, &.{ &.{ .{ "GIT_OPTIONAL_LOCKS", "0" }, .{ "LC_ALL", "C" } }, env });
    return util.run(arena, io, "git", all, .{ .timeout_ms = 15_000, .max_buffer = 32 * 1024 * 1024, .env = vars }, failure);
}

pub fn git(arena: Allocator, io: Io, cwd: []const u8, args: []const []const u8, failure: *util.RunError) Error![]const u8 {
    return gitWith(arena, io, cwd, args, &.{}, failure);
}

/// What git says, or null when it fails.
pub fn gitMaybe(arena: Allocator, io: Io, cwd: []const u8, args: []const []const u8) Io.Cancelable!?[]const u8 {
    var failure: util.RunError = .{};
    return git(arena, io, cwd, args, &failure) catch |e| switch (e) {
        error.Canceled => error.Canceled,
        else => null,
    };
}

/// The branch checked out in `dir`, if any.
fn branchOf(arena: Allocator, io: Io, dir: []const u8) Io.Cancelable!?[]const u8 {
    const out = try gitMaybe(arena, io, dir, &.{ "symbolic-ref", "--quiet", "--short", "HEAD" }) orelse return null;
    const s = common.trim(out);
    return if (s.len == 0) null else s;
}

/// The worktree that contains `cwd`, and the repository it belongs to; none outside a repository.
pub fn worktreeOf(arena: Allocator, io: Io, cwd: []const u8) Io.Cancelable!?p.SessionWorktree {
    const out = try gitMaybe(arena, io, cwd, &.{ "rev-parse", "--show-toplevel", "--git-common-dir" }) orelse return null;
    var lines = std.mem.splitScalar(u8, out, '\n');
    const top = lines.next() orelse return null;
    const common_dir = lines.next() orelse return null;
    if (top.len == 0 or common_dir.len == 0) return null;
    // The common folder is given relative to `cwd` in the main worktree ("../.git") and may go through a symbolic link,
    // so the worktrees of one repository would name it differently. `cwd` may be a link too: its ".." is that of the
    // folder it leads to.
    const joined = if (std.fs.path.isAbsolute(common_dir)) common_dir else std.fmt.allocPrint(arena, "{s}/{s}", .{ cwd, common_dir }) catch return null;
    const shared = fs.canonicalize(arena, io, joined) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return null,
    };
    const branch = try branchOf(arena, io, cwd);
    const repo = if (std.mem.eql(u8, std.fs.path.basename(shared), ".git")) std.fs.path.dirname(shared) orelse shared else shared;
    // to_string_lossy: what goes to the Gasho server is UTF-8.
    return .{ .path = top, .repo = common.lossy(arena, repo) catch return null, .branch = branch };
}

/// The worktrees in `git worktree list --porcelain`, as git recorded their folders. A bare repository and a prunable
/// worktree are left out. The texts are parts of `out`.
pub fn parseWorktreeList(arena: Allocator, out: []const u8) Allocator.Error![]p.RepoWorktree {
    var list: std.ArrayList(p.RepoWorktree) = .empty;
    var blocks = std.mem.splitSequence(u8, out, "\n\n");
    block: while (blocks.next()) |block_in| {
        const block = std.mem.trimStart(u8, block_in, "\n");
        var top: ?[]const u8 = null;
        var branch: ?[]const u8 = null;
        var lines = std.mem.splitScalar(u8, block, '\n');
        while (lines.next()) |l| {
            if (top == null) if (std.mem.cutPrefix(u8, l, "worktree ")) |found_top| {
                top = found_top;
            };
            if (std.mem.eql(u8, l, "bare") or std.mem.eql(u8, l, "prunable") or std.mem.startsWith(u8, l, "prunable ")) continue :block;
            if (branch == null) branch = std.mem.cutPrefix(u8, l, "branch refs/heads/");
        }
        const found = top orelse continue;
        if (found.len == 0) continue;
        try list.append(arena, .{ .path = found, .branch = branch });
    }
    return list.items;
}

/// The worktrees of the repository whose folder is `repo`, the main one first, named by their real folder.
pub fn listWorktrees(arena: Allocator, io: Io, repo: []const u8, env: Env, failure: *util.RunError) Error![]const p.RepoWorktree {
    const out = try gitWith(arena, io, repo, &.{ "worktree", "list", "--porcelain" }, env, failure);
    var found: std.ArrayList(p.RepoWorktree) = .empty;
    for (try parseWorktreeList(arena, out)) |w| {
        const top = fs.canonicalize(arena, io, w.path) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        try found.append(arena, .{ .path = try common.lossy(arena, top), .branch = w.branch });
    }
    return found.items;
}

const Entry = struct {
    name: []const u8,
    kind: Io.File.Kind,

    fn less(_: void, a: Entry, b: Entry) bool {
        return std.mem.order(u8, a.name, b.name) == .lt;
    }
};

/// The entries of a folder, as Node.js's readdir gives them: sorted by name.
fn readDirSorted(arena: Allocator, io: Io, dir: []const u8) (Allocator.Error || Io.Cancelable)![]Entry {
    var out: std.ArrayList(Entry) = .empty;
    var d = Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return out.items,
    };
    defer d.close(io);
    var it = d.iterate();
    while (it.next(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => null,
    }) |entry| {
        var kind = entry.kind;
        if (kind == .unknown) {
            const st = d.statFile(io, entry.name, .{ .follow_symlinks = false }) catch continue;
            kind = st.kind;
        }
        try out.append(arena, .{ .name = try common.lossy(arena, try arena.dupe(u8, entry.name)), .kind = kind });
    }
    std.mem.sort(Entry, out.items, {}, Entry.less);
    return out.items;
}

fn pathLess(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.order(u8, a, b) == .lt;
}

/// Git repositories below `dir` (not `dir` itself), at most `max_depth` folders down. A repository's own folders are
/// not searched further. Hidden folders, node_modules and symbolic links are skipped, and the search stops after
/// `max_dirs` folders or `max_repos` repositories.
pub fn findRepos(arena: Allocator, io: Io, dir: []const u8, max_depth: usize, max_dirs: usize, max_repos: usize) (Allocator.Error || Io.Cancelable)![]const []const u8 {
    var found: std.ArrayList([]const u8) = .empty;
    var visited: usize = 0;
    // Depth first, in the order of the entries, as git.ts walks.
    const At = struct { []const u8, usize };
    var stack: std.ArrayList(At) = .empty;
    try stack.append(arena, .{ dir, 0 });
    while (stack.pop()) |at| {
        const d, const depth = at;
        if (visited >= max_dirs or found.items.len >= max_repos) break;
        visited += 1;
        const entries = try readDirSorted(arena, io, d);
        // .git is a folder in a normal clone and a file in a worktree or submodule.
        const is_repo = depth > 0 and for (entries) |e| {
            if (std.mem.eql(u8, e.name, ".git")) break true;
        } else false;
        if (is_repo) {
            try found.append(arena, d);
            continue;
        }
        if (depth == max_depth) continue;
        var i = entries.len;
        while (i > 0) {
            i -= 1;
            const e = entries[i];
            if (e.kind != .directory or std.mem.startsWith(u8, e.name, ".") or std.mem.eql(u8, e.name, "node_modules")) continue;
            try stack.append(arena, .{ try std.fs.path.join(arena, &.{ d, e.name }), depth + 1 });
        }
    }
    // As strings, as JavaScript sorts them ("a-b" before "a/b").
    std.mem.sort([]const u8, found.items, {}, pathLess);
    return found.items;
}

const Nested = struct {
    arena: Allocator,
    io: Io,
    cwd: []const u8,
    dirs: []const []const u8,
    out: []p.SessionRepo,

    fn read(n: *Nested, i: usize) void {
        const d = n.dirs[i];
        const branch = branchOf(n.arena, n.io, d) catch null;
        const github = githubRepoOf(n.arena, n.io, d, &.{}) catch null;
        const rel = util.relative(n.arena, n.cwd, d) catch d;
        n.out[i] = .{ .path = rel, .branch = branch, .github = github };
    }
};

/// The repositories inside `cwd`, for a folder that is not itself in a repository: none when it is in one, or holds
/// none.
pub fn nestedRepos(arena: Allocator, io: Io, cwd: []const u8) (Allocator.Error || Io.Cancelable)!?[]const p.SessionRepo {
    if (try gitMaybe(arena, io, cwd, &.{ "rev-parse", "--is-inside-work-tree" })) |s| {
        if (std.mem.eql(u8, common.trim(s), "true")) return null;
    }
    const dirs = try findRepos(arena, io, cwd, 2, 400, 50);
    if (dirs.len == 0) return null;
    var n: Nested = .{ .arena = arena, .io = io, .cwd = cwd, .dirs = dirs, .out = try arena.alloc(p.SessionRepo, dirs.len) };
    const indexes = try arena.alloc(usize, dirs.len);
    for (indexes, 0..) |*i, at| i.* = at;
    try common.forEach(io, indexes, &n, Nested.read);
    return n.out;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

test "github urls" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var r = (try parseGithubUrl(a, "https://user:tok@github.com/4rtofl/Gasho.Daemon.git\n")).?;
    try testing.expectEqualStrings("4rtofl", r.owner);
    try testing.expectEqualStrings("Gasho.Daemon", r.name);
    try testing.expectEqualStrings("https://github.com/4rtofl/Gasho.Daemon", r.url);
    r = (try parseGithubUrl(a, "git@github.com:o/n")).?;
    try testing.expectEqualStrings("o", r.owner);
    try testing.expectEqualStrings("n", r.name);
    try testing.expectEqualStrings("n", (try parseGithubUrl(a, "https://github.com/o/n/")).?.name);
    for ([_][]const u8{ "https://gitlab.com/o/n", "https://github.com/o", "https://github.com/o/n/x" }) |bad| {
        try testing.expectEqual(@as(?p.GitHubRepo, null), try parseGithubUrl(a, bad));
    }
}

test "worktree list" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const out = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/w\nHEAD def\ndetached\n\nworktree /gone\nprunable gitdir file points to non-existent location\n\n";
    const list = try parseWorktreeList(a, out);
    try testing.expectEqualDeep(@as([]const p.RepoWorktree, &.{ .{ .path = "/r", .branch = "main" }, .{ .path = "/r/w", .branch = null } }), @as([]const p.RepoWorktree, list));
    try testing.expectEqual(@as(usize, 0), (try parseWorktreeList(a, "worktree /b\nbare\n")).len);
}

test "a symbolic link to a folder inside a repository is in that repository" {
    var env = try t.Env.init("gasho-git-");
    defer env.deinit();
    const a = env.arena.allocator();
    const dotfiles = try env.path("dotfiles");
    const config = try env.path("config");
    for ([_][]const u8{ "dotfiles", "config" }) |repo| {
        try env.dir(repo);
        _ = try env.git(try env.path(repo), &.{ "init", "-q", "-b", "main" });
    }
    try env.dir("dotfiles/nvim/lua");
    // The one link is in no repository, the other in another one.
    const lua = try env.path("lua");
    const nvim = try std.fs.path.join(a, &.{ config, "nvim" });
    try env.link(try env.path("dotfiles/nvim/lua"), "lua");
    try env.link(try env.path("dotfiles/nvim"), "config/nvim");
    for ([_][]const u8{ lua, nvim }) |link| {
        try testing.expectEqualDeep(@as(?p.SessionWorktree, .{ .path = dotfiles, .repo = dotfiles, .branch = "main" }), try worktreeOf(a, env.io, link));
    }
}

test "finds the repositories inside a folder" {
    var env = try t.Env.init("gasho-git-");
    defer env.deinit();
    const a = env.arena.allocator();
    for ([_][]const u8{ "a/.git", "b/c/.git", "b/c/d/.git", ".hidden/x/.git", "node_modules/y/.git", "e/f/g/.git", "w" }) |d| try env.dir(d);
    try env.file("w/.git", "gitdir: /x");
    const found = try findRepos(a, env.io, env.root, 2, 400, 50);
    const want = [_][]const u8{ "a", "b/c", "w" };
    try testing.expectEqual(want.len, found.len);
    for (want, found) |w, f| try testing.expectEqualStrings(w, try util.relative(a, env.root, f));
    try testing.expectEqual(@as(usize, 1), (try findRepos(a, env.io, env.root, 2, 400, 1)).len);
}

// git.test.ts:234
test "find repos stops after the folder limit" {
    var env = try t.Env.init("gasho-git-");
    defer env.deinit();
    const a = env.arena.allocator();
    for (0..30) |i| try env.dir(try std.fmt.allocPrint(a, "d{d:0>2}/.git", .{i}));
    // The folder searched is the first of the 11.
    try testing.expectEqual(@as(usize, 10), (try findRepos(a, env.io, env.root, 2, 11, 50)).len);
    try testing.expectEqual(@as(usize, 5), (try findRepos(a, env.io, env.root, 2, 400, 5)).len);
}

test "a repository in a folder whose name is not utf-8 is told as utf-8" {
    var env = try t.Env.init("gasho-git-");
    defer env.deinit();
    const a = env.arena.allocator();
    const odd = try env.path("r\xff");
    // Not every file system takes such a name (macOS).
    Dir.cwd().createDir(env.io, odd, .default_dir) catch return error.SkipZigTest;
    _ = try env.git(odd, &.{ "init", "-q", "-b", "main" });
    const w = (try worktreeOf(a, env.io, odd)).?;
    try testing.expect(std.unicode.utf8ValidateSlice(w.repo) and std.unicode.utf8ValidateSlice(w.path));
    var failure: util.RunError = .{};
    for (try listWorktrees(a, env.io, odd, &.{}, &failure)) |x| try testing.expect(std.unicode.utf8ValidateSlice(x.path));
}
