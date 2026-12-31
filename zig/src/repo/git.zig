// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a session's folder is in git: its GitHub repository, its worktree, and the repositories inside a folder that
//! holds several (git.rs; git.ts, the parts the list of sessions needs). What is returned is in `arena`, which has to
//! be an arena that several tasks may allocate from at once (std.heap.ArenaAllocator).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const Dir = std.Io.Dir;
const p = @import("../proto/protocol.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");

/// A Unicode White_Space character (Rust's `char::is_whitespace`).
fn isWhitespace(c: u21) bool {
    return switch (c) {
        0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// Rust's `str::trim`.
fn trim(s: []const u8) []const u8 {
    var start: usize = 0;
    var end: usize = 0;
    var i: usize = 0;
    var seen = false;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const len = @min(n, s.len - i);
        const c: u21 = std.unicode.utf8Decode(s[i..][0..len]) catch 0xfffd;
        if (!isWhitespace(c)) {
            if (!seen) start = i;
            seen = true;
            end = i + len;
        }
        i += len;
    }
    return s[start..end];
}

/// Accepts https (optionally with credentials) and ssh remotes. Never returns the raw URL.
/// (`github\.com[:/]([^/\s]+)\/([^/\s]+?)(?:\.git)?\/?$` on the trimmed URL.)
pub fn parseGithubUrl(arena: Allocator, url_: []const u8) Allocator.Error!?p.GitHubRepo {
    const url = trim(url_);
    var from: usize = 0;
    // The regular expression takes the first "github.com" from which the rest matches.
    while (std.mem.findPos(u8, url, from, "github.com")) |start| {
        const rest = url[start + "github.com".len ..];
        if (try matchOwnerName(arena, rest)) |r| return r;
        from = start + 1;
    }
    return null;
}

fn matchOwnerName(arena: Allocator, rest_: []const u8) Allocator.Error!?p.GitHubRepo {
    if (rest_.len == 0 or (rest_[0] != ':' and rest_[0] != '/')) return null;
    const rest = rest_[1..];
    const path = if (std.mem.endsWith(u8, rest, "/")) rest[0 .. rest.len - 1] else rest;
    const slash = std.mem.findScalar(u8, path, '/') orelse return null;
    const owner = path[0..slash];
    var name = path[slash + 1 ..];
    if (std.mem.endsWith(u8, name, ".git") and name.len > ".git".len) name = name[0 .. name.len - ".git".len];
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
        const len = @min(std.unicode.utf8ByteSequenceLength(s[i]) catch 1, s.len - i);
        const c: u21 = std.unicode.utf8Decode(s[i..][0..len]) catch 0xfffd;
        if (isWhitespace(c)) return false;
        i += len;
    }
    return true;
}

pub fn githubRepoOf(arena: Allocator, io: Io, cwd: []const u8) error{ OutOfMemory, Canceled }!?p.GitHubRepo {
    return githubRepoWith(arena, io, cwd, &.{});
}

/// `githubRepoOf`, with git given `env` too (the tests' global config).
pub fn githubRepoWith(arena: Allocator, io: Io, cwd: []const u8, env: []const util.EnvVar) error{ OutOfMemory, Canceled }!?p.GitHubRepo {
    var failure: util.RunError = .{};
    const dir = try util.utf8Lossy(arena, cwd);
    const out = util.run(arena, io, "git", &.{ "-C", dir, "remote", "get-url", "origin" }, .{
        .timeout_ms = 5_000,
        .env = env,
    }, &failure) catch |e| switch (e) {
        error.Failed => return null,
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
    return parseGithubUrl(arena, out);
}

/// Read-only git: no optional locks (git status would otherwise refresh the index), stable English output.
pub fn git(arena: Allocator, io: Io, cwd: []const u8, args: []const []const u8, failure: *util.RunError) util.Error![]const u8 {
    return gitWith(arena, io, cwd, args, &.{}, failure);
}

/// `git`, with `env` too.
fn gitWith(arena: Allocator, io: Io, cwd: []const u8, args: []const []const u8, env: []const util.EnvVar, failure: *util.RunError) util.Error![]const u8 {
    const all = try arena.alloc([]const u8, args.len + 2);
    all[0] = "-C";
    all[1] = try util.utf8Lossy(arena, cwd);
    @memcpy(all[2..], args);
    const all_env = try std.mem.concat(arena, util.EnvVar, &.{
        &.{ .{ "GIT_OPTIONAL_LOCKS", "0" }, .{ "LC_ALL", "C" } },
        env,
    });
    return util.run(arena, io, "git", all, .{
        .timeout_ms = 15_000,
        .max_buffer = 32 * 1024 * 1024,
        .env = all_env,
    }, failure);
}

/// git's output, or null when it failed.
fn gitQuiet(arena: Allocator, io: Io, cwd: []const u8, args: []const []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    var failure: util.RunError = .{};
    return git(arena, io, cwd, args, &failure) catch |e| switch (e) {
        error.Failed => null,
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => error.Canceled,
    };
}

/// The branch checked out in `dir`, if any.
fn branchOf(arena: Allocator, io: Io, dir: []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    const out = try gitQuiet(arena, io, dir, &.{ "symbolic-ref", "--quiet", "--short", "HEAD" }) orelse return null;
    const s = trim(out);
    return if (s.len == 0) null else s;
}

/// The real folder of `path`, or null when there is none.
fn realFolder(arena: Allocator, io: Io, path: []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    return fs.canonicalize(arena, io, path) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => error.Canceled,
        else => null,
    };
}

/// `Path::join`: an absolute `name` takes the place of `dir`.
fn join(arena: Allocator, dir: []const u8, name: []const u8) Allocator.Error![]const u8 {
    if (dir.len == 0 or std.mem.startsWith(u8, name, "/")) return name;
    const sep = if (std.mem.endsWith(u8, dir, "/")) "" else "/";
    return std.mem.concat(arena, u8, &.{ dir, sep, name });
}

/// The worktree that contains `cwd`, and the repository it belongs to; none outside a repository.
pub fn worktreeOf(arena: Allocator, io: Io, cwd: []const u8) error{ OutOfMemory, Canceled }!?p.SessionWorktree {
    const out = try gitQuiet(arena, io, cwd, &.{ "rev-parse", "--show-toplevel", "--git-common-dir" }) orelse return null;
    var lines = std.mem.splitScalar(u8, out, '\n');
    const top = lines.next() orelse return null;
    if (top.len == 0) return null;
    const common = lines.next() orelse return null;
    if (common.len == 0) return null;
    // The common folder is given relative to `cwd` in the main worktree ("../.git") and may go through a symbolic link,
    // so the worktrees of one repository would name it differently. `cwd` may be a link too: its ".." is that of the
    // folder it leads to.
    const shared = try realFolder(arena, io, try join(arena, cwd, common)) orelse return null;
    const branch = try branchOf(arena, io, cwd);
    const repo = if (std.mem.eql(u8, std.fs.path.basename(shared), ".git"))
        std.fs.path.dirname(shared) orelse shared
    else
        shared;
    return .{ .path = top, .repo = try util.utf8Lossy(arena, repo), .branch = branch };
}

/// The worktrees in `git worktree list --porcelain`, as git recorded their folders. A bare repository and a prunable
/// worktree are left out. The strings point into `out`.
pub fn parseWorktreeList(arena: Allocator, out: []const u8) Allocator.Error![]p.RepoWorktree {
    var list: std.ArrayList(p.RepoWorktree) = .empty;
    // `out.split(/\n\n+/)`.
    var rest = out;
    while (std.mem.find(u8, rest, "\n\n")) |at| {
        if (parseBlock(rest[0..at])) |w| try list.append(arena, w);
        rest = std.mem.trimStart(u8, rest[at..], "\n");
    }
    if (parseBlock(rest)) |w| try list.append(arena, w);
    return list.toOwnedSlice(arena);
}

fn parseBlock(block: []const u8) ?p.RepoWorktree {
    var top: ?[]const u8 = null;
    var branch: ?[]const u8 = null;
    var lines = std.mem.splitScalar(u8, block, '\n');
    while (lines.next()) |l| {
        if (std.mem.eql(u8, l, "bare") or std.mem.eql(u8, l, "prunable") or std.mem.startsWith(u8, l, "prunable ")) return null;
        if (top == null and std.mem.startsWith(u8, l, "worktree ")) top = l["worktree ".len..];
        if (branch == null and std.mem.startsWith(u8, l, "branch refs/heads/")) branch = l["branch refs/heads/".len..];
    }
    const t = top orelse return null;
    if (t.len == 0) return null;
    return .{ .path = t, .branch = branch };
}

/// The worktrees of the repository whose folder is `repo`, the main one first, named by their real folder.
pub fn listWorktrees(arena: Allocator, io: Io, repo: []const u8, failure: *util.RunError) util.Error![]p.RepoWorktree {
    return listWorktreesWith(arena, io, repo, &.{}, failure);
}

/// `listWorktrees`, with git given `env` too (the tests' global config).
pub fn listWorktreesWith(arena: Allocator, io: Io, repo: []const u8, env: []const util.EnvVar, failure: *util.RunError) util.Error![]p.RepoWorktree {
    const listed = try parseWorktreeList(arena, try gitWith(arena, io, repo, &.{ "worktree", "list", "--porcelain" }, env, failure));
    var found: std.ArrayList(p.RepoWorktree) = .empty;
    for (listed) |w| {
        const top = try realFolder(arena, io, w.path) orelse continue;
        try found.append(arena, .{ .path = try util.utf8Lossy(arena, top), .branch = w.branch });
    }
    return found.toOwnedSlice(arena);
}

const Entry = struct {
    name: []const u8,
    is_dir: bool,

    fn lessThan(_: void, a: Entry, b: Entry) bool {
        return std.mem.lessThan(u8, a.name, b.name);
    }
};

/// The entries of a folder, as Node.js's readdir gives them: sorted by name. What cannot be read is left out.
fn readDirSorted(arena: Allocator, io: Io, path: []const u8) error{ OutOfMemory, Canceled }![]Entry {
    var out: std.ArrayList(Entry) = .empty;
    var dir = Dir.cwd().openDir(io, path, .{ .iterate = true }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return out.items,
    };
    defer dir.close(io);
    var it = dir.iterate();
    while (it.next(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => null,
    }) |e| {
        var kind = e.kind;
        if (kind == .unknown) {
            const st = dir.statFile(io, e.name, .{ .follow_symlinks = false }) catch |err| switch (err) {
                error.Canceled => return error.Canceled,
                else => continue,
            };
            kind = st.kind;
        }
        const name = try arena.dupe(u8, e.name);
        try out.append(arena, .{ .name = try util.utf8Lossy(arena, name), .is_dir = kind == .directory });
    }
    std.mem.sort(Entry, out.items, {}, Entry.lessThan);
    return out.items;
}

/// Git repositories below `dir` (not `dir` itself), at most `max_depth` folders down. A repository's own folders are
/// not searched further. Hidden folders, node_modules and symbolic links are skipped, and the search stops after
/// `max_dirs` folders or `max_repos` repositories.
pub fn findRepos(arena: Allocator, io: Io, dir: []const u8, max_depth: usize, max_dirs: usize, max_repos: usize) error{ OutOfMemory, Canceled }![][]const u8 {
    const Folder = struct { path: []const u8, depth: usize };
    var found: std.ArrayList([]const u8) = .empty;
    var visited: usize = 0;
    // Depth first, in the order of the entries, as git.ts walks.
    var stack: std.ArrayList(Folder) = .empty;
    try stack.append(arena, .{ .path = dir, .depth = 0 });
    while (stack.pop()) |f| {
        if (visited >= max_dirs or found.items.len >= max_repos) break;
        visited += 1;
        const entries = try readDirSorted(arena, io, f.path);
        // .git is a folder in a normal clone and a file in a worktree or submodule.
        if (f.depth > 0) {
            const is_repo = for (entries) |e| {
                if (std.mem.eql(u8, e.name, ".git")) break true;
            } else false;
            if (is_repo) {
                try found.append(arena, f.path);
                continue;
            }
        }
        if (f.depth == max_depth) continue;
        var i = entries.len;
        while (i > 0) {
            i -= 1;
            const e = entries[i];
            if (!e.is_dir or std.mem.startsWith(u8, e.name, ".") or std.mem.eql(u8, e.name, "node_modules")) continue;
            try stack.append(arena, .{ .path = try join(arena, f.path, e.name), .depth = f.depth + 1 });
        }
    }
    // As strings, as JavaScript sorts them ("a-b" before "a/b").
    std.mem.sort([]const u8, found.items, {}, lessString);
    return found.items;
}

fn lessString(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.lessThan(u8, a, b);
}

/// One repository's branch and GitHub repository, asked for by tasks of their own.
const Asked = struct {
    branch: ?[]const u8 = null,
    github: ?p.GitHubRepo = null,
    out_of_memory: bool = false,

    fn askBranch(a: *Asked, arena: Allocator, io: Io, dir: []const u8) Io.Cancelable!void {
        a.branch = branchOf(arena, io, dir) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => {
                @atomicStore(bool, &a.out_of_memory, true, .monotonic);
                return;
            },
        };
    }

    fn askGithub(a: *Asked, arena: Allocator, io: Io, dir: []const u8) Io.Cancelable!void {
        a.github = githubRepoOf(arena, io, dir) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => {
                @atomicStore(bool, &a.out_of_memory, true, .monotonic);
                return;
            },
        };
    }
};

/// The repositories inside `cwd`, for a folder that is not itself in a repository: none when it is in one, or holds
/// none.
pub fn nestedRepos(arena: Allocator, io: Io, cwd: []const u8) error{ OutOfMemory, Canceled }!?[]p.SessionRepo {
    if (try gitQuiet(arena, io, cwd, &.{ "rev-parse", "--is-inside-work-tree" })) |out| {
        if (std.mem.eql(u8, trim(out), "true")) return null;
    }
    const dirs = try findRepos(arena, io, cwd, 2, 400, 50);
    if (dirs.len == 0) return null;
    const asked = try arena.alloc(Asked, dirs.len);
    @memset(asked, .{});
    var group: Io.Group = .init;
    defer group.cancel(io);
    for (dirs, asked) |d, *a| {
        group.concurrent(io, Asked.askBranch, .{ a, arena, io, d }) catch try Asked.askBranch(a, arena, io, d);
        group.concurrent(io, Asked.askGithub, .{ a, arena, io, d }) catch try Asked.askGithub(a, arena, io, d);
    }
    try group.await(io);
    const repos = try arena.alloc(p.SessionRepo, dirs.len);
    for (repos, dirs, asked) |*r, d, a| {
        if (a.out_of_memory) return error.OutOfMemory;
        r.* = .{
            .path = try util.utf8Lossy(arena, try util.relative(arena, cwd, d)),
            .branch = a.branch,
            .github = a.github,
        };
    }
    return repos;
}

test "github urls" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const eq = std.testing.expectEqualStrings;

    var r = (try parseGithubUrl(a, "https://user:tok@github.com/4rtofl/Gasho.Daemon.git\n")).?;
    try eq("4rtofl", r.owner);
    try eq("Gasho.Daemon", r.name);
    try eq("https://github.com/4rtofl/Gasho.Daemon", r.url);
    r = (try parseGithubUrl(a, "git@github.com:o/n")).?;
    try eq("o", r.owner);
    try eq("n", r.name);
    try eq("n", (try parseGithubUrl(a, "https://github.com/o/n/")).?.name);
    try std.testing.expect(try parseGithubUrl(a, "https://gitlab.com/o/n") == null);
    try std.testing.expect(try parseGithubUrl(a, "https://github.com/o") == null);
    try std.testing.expect(try parseGithubUrl(a, "https://github.com/o/n/x") == null);
}

test "worktree list" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const out = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/w\nHEAD def\ndetached\n\nworktree /gone\nprunable gitdir file points to non-existent location\n\n";
    const list = try parseWorktreeList(a, out);
    try std.testing.expectEqual(@as(usize, 2), list.len);
    try std.testing.expectEqualStrings("/r", list[0].path);
    try std.testing.expectEqualStrings("main", list[0].branch.?);
    try std.testing.expectEqualStrings("/r/w", list[1].path);
    try std.testing.expect(list[1].branch == null);
    try std.testing.expectEqual(@as(usize, 0), (try parseWorktreeList(a, "worktree /b\nbare\n")).len);
}

test "a symbolic link to a folder inside a repository is in that repository" {
    const io = std.testing.io;
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, std.testing.allocator, "gasho-git-");
    defer tmp.deinit();
    const dir = try fs.canonicalize(a, io, tmp.path);
    const dotfiles = try join(a, dir, "dotfiles");
    const config = try join(a, dir, "config");
    for ([_][]const u8{ dotfiles, config }) |repo| {
        try Dir.cwd().createDir(io, repo, .default_dir);
        var failure: util.RunError = .{};
        _ = try git(a, io, repo, &.{ "init", "-q", "-b", "main" }, &failure);
    }
    try Dir.cwd().createDirPath(io, try join(a, dotfiles, "nvim/lua"));
    // The one link is in no repository, the other in another one.
    for ([_][2][]const u8{
        .{ try join(a, dir, "lua"), "nvim/lua" },
        .{ try join(a, config, "nvim"), "nvim" },
    }) |pair| {
        try Dir.cwd().symLink(io, try join(a, dotfiles, pair[1]), pair[0], .{});
        const w = (try worktreeOf(a, io, pair[0])).?;
        try std.testing.expectEqualStrings(dotfiles, w.path);
        try std.testing.expectEqualStrings(dotfiles, w.repo);
        try std.testing.expectEqualStrings("main", w.branch.?);
    }
}

test "finds the repositories inside a folder" {
    const io = std.testing.io;
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, std.testing.allocator, "gasho-git-");
    defer tmp.deinit();
    for ([_][]const u8{
        "a/.git",
        "b/c/.git",
        "b/c/d/.git",
        ".hidden/x/.git",
        "node_modules/y/.git",
        "e/f/g/.git",
        "w",
    }) |d| try Dir.cwd().createDirPath(io, try join(a, tmp.path, d));
    try fs.write(io, try join(a, tmp.path, "w/.git"), "gitdir: /x", .{});
    const found = try findRepos(a, io, tmp.path, 2, 400, 50);
    try std.testing.expectEqual(@as(usize, 3), found.len);
    for (found, [_][]const u8{ "a", "b/c", "w" }) |f, want| {
        try std.testing.expectEqualStrings(want, try util.relative(a, tmp.path, f));
    }
    try std.testing.expectEqual(@as(usize, 1), (try findRepos(a, io, tmp.path, 2, 400, 1)).len);
}

// git.test.ts:234
test "find repos stops after the folder limit" {
    const io = std.testing.io;
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, std.testing.allocator, "gasho-git-");
    defer tmp.deinit();
    for (0..30) |i| {
        try Dir.cwd().createDirPath(io, try std.fmt.allocPrint(a, "{s}/d{d:0>2}/.git", .{ tmp.path, i }));
    }
    // The folder searched is the first of the 11.
    try std.testing.expectEqual(@as(usize, 10), (try findRepos(a, io, tmp.path, 2, 11, 50)).len);
    try std.testing.expectEqual(@as(usize, 5), (try findRepos(a, io, tmp.path, 2, 400, 5)).len);
}
