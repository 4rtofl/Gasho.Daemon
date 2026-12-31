// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The folders sessions can start in (launchableFolders in managed.ts), the repositories they are in (foldersRepos),
//! and the repositories registered with this gasho-daemon (repo.register) in repos.json in its state folder
//! (repos.rs), whose worktrees the sidebar lists also when they have no session.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const logmod = @import("../base/log.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");
const gitmod = @import("git.zig");

pub const unreadable = "リポジトリを読めません。フォルダーが無くなったか、git のリポジトリではなくなっています。";
/// Repositories named in the message when a folder holds several.
const named: usize = 5;
/// How often the registered repositories are read with git whatever their files say: for what the fingerprint does not
/// see (a file the config includes, for one).
const full_read: Io.Duration = .fromSeconds(5 * 60);

fn under(dir: []const u8, root: []const u8) bool {
    return std.mem.startsWith(u8, dir, root) and (dir.len == root.len or dir[root.len] == '/');
}

fn textLess(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.order(u8, a, b) == .lt;
}

fn isDir(io: Io, path: []const u8) Io.Cancelable!bool {
    const st = Dir.cwd().statFile(io, path, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return false,
    };
    return st.kind == .directory;
}

fn contains(list: []const []const u8, x: []const u8) bool {
    for (list) |item| if (std.mem.eql(u8, item, x)) return true;
    return false;
}

/// Folders Claude Code already trusts (from ~/.claude.json, an internal file) plus the given ones, if they exist; not
/// the home folder itself, nor scratch folders.
pub fn launchableFolders(arena: Allocator, io: Io, home: []const u8, extra: []const []const u8) (Allocator.Error || Io.Cancelable)![]const []const u8 {
    var candidates: std.ArrayList([]const u8) = .empty;
    for (extra) |e| if (!contains(candidates.items, e)) try candidates.append(arena, e);
    const config = try std.fs.path.join(arena, &.{ home, ".claude.json" });
    if (fs.readText(arena, io, config)) |text| {
        const data: ?json.Value = json.parse(arena, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => null,
        };
        const projects = if (data) |d| json.Value.asObject(d.get("projects")) else null;
        if (projects) |object| {
            for (object.keys(), object.values()) |dir, project| {
                if (json.Value.asBool(project.get("hasTrustDialogAccepted")) != true) continue;
                if (!contains(candidates.items, dir)) try candidates.append(arena, dir);
            }
        }
    } else |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {},
    }
    const tmp = util.tmpDir();
    var out: std.ArrayList([]const u8) = .empty;
    for (candidates.items) |dir| {
        if (std.mem.eql(u8, dir, home) or (under(dir, tmp) and !under(dir, home))) continue;
        if (try isDir(io, dir)) try out.append(arena, dir);
    }
    std.mem.sort([]const u8, out.items, {}, textLess);
    return out.items;
}

const Finding = struct {
    arena: Allocator,
    io: Io,
    dirs: []const []const u8,
    repos: []?[]const u8,

    /// The repository of the worktree that `dirs[i]` is in.
    fn worktreeRepo(f: *Finding, i: usize) void {
        const w = gitmod.worktreeOf(f.arena, f.io, f.dirs[i]) catch null;
        f.repos[i] = if (w) |x| x.repo else null;
    }

    fn repoOfDir(f: *Finding, i: usize) void {
        var why: []const u8 = "";
        f.repos[i] = repoOf(f.arena, f.io, f.dirs[i], &why) catch null;
    }

    /// What `f` found of each of `dirs`, each once, sorted.
    fn each(arena: Allocator, io: Io, dirs: []const []const u8, comptime f: fn (*Finding, usize) void) (Allocator.Error || Io.Cancelable)![]const []const u8 {
        var finding: Finding = .{ .arena = arena, .io = io, .dirs = dirs, .repos = try arena.alloc(?[]const u8, dirs.len) };
        @memset(finding.repos, null);
        const indexes = try arena.alloc(usize, dirs.len);
        for (indexes, 0..) |*i, at| i.* = at;
        try common.forEach(io, indexes, &finding, f);
        var out: std.ArrayList([]const u8) = .empty;
        for (finding.repos) |r| if (r) |repo| if (!contains(out.items, repo)) try out.append(arena, repo);
        std.mem.sort([]const u8, out.items, {}, textLess);
        return out.items;
    }
};

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// The repository `dir` is in, or else the one repository whose worktrees are directly inside it; or why there is none.
fn repoOf(arena: Allocator, io: Io, dir: []const u8, why: *[]const u8) Error![]const u8 {
    if (try gitmod.worktreeOf(arena, io, dir)) |w| return w.repo;
    const inside = try gitmod.findRepos(arena, io, dir, 1, 400, 50);
    const repos = try Finding.each(arena, io, inside, Finding.worktreeRepo);
    switch (repos.len) {
        1 => return repos[0],
        0 => {
            why.* = "このフォルダーは git のリポジトリの中になく、直下にもリポジトリがありません。";
            return error.Failed;
        },
        else => |n| {
            var names: std.ArrayList([]const u8) = .empty;
            for (repos[0..@min(n, named)]) |r| {
                const base = std.fs.path.basename(r);
                try names.append(arena, std.mem.cutSuffix(u8, base, ".git") orelse base);
            }
            const more = if (n > named) try std.fmt.allocPrint(arena, " ほか {d} 個", .{n - named}) else "";
            why.* = try std.fmt.allocPrint(arena, "このフォルダーの直下には、別々のリポジトリが {d} 個あります（{s}{s}）。登録するリポジトリのフォルダーを選んでください。", .{ n, try std.mem.join(arena, "、", names.items), more });
            return error.Failed;
        },
    }
}

/// The repositories that `folders` are in, each once, with how many worktrees each has.
pub fn foldersRepos(arena: Allocator, io: Io, folders: []const []const u8) (Allocator.Error || Io.Cancelable)![]const p.FolderRepo {
    const repos = try Finding.each(arena, io, folders, Finding.repoOfDir);
    var out: std.ArrayList(p.FolderRepo) = .empty;
    for (repos) |path| {
        var failure: util.RunError = .{};
        const w = gitmod.listWorktrees(arena, io, path, &.{}, &failure) catch |e| switch (e) {
            error.Failed => continue,
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        try out.append(arena, .{ .path = path, .worktree_count = @intCast(w.len) });
    }
    return out.items;
}

/// What git answered for a registered repository, and what its files were before it was asked.
const Known = struct {
    arena: std.heap.ArenaAllocator,
    fingerprint: ?Fingerprint,
    /// None: git could not list them.
    worktrees: ?[]const p.RepoWorktree,
    github: ?p.GitHubRepo,
};

/// What git's answers for a repository are made of, read without git (the contents, not the times, of its files).
const Fingerprint = struct {
    /// Its config, which `git remote get-url` reads (and `git worktree list`: core.worktree, core.bare).
    config: []const u8,
    /// Its HEADs, its worktrees, and where their folders are.
    layout: []const u8,
};

/// The global config files git reads, as git finds them.
fn globalConfigs(arena: Allocator) Allocator.Error![]const []const u8 {
    const home = util.homeDir();
    const xdg_given = util.getenv("XDG_CONFIG_HOME") orelse "";
    const xdg = if (xdg_given.len != 0) xdg_given else try std.fs.path.join(arena, &.{ home, ".config" });
    var files: std.ArrayList([]const u8) = .empty;
    if (util.getenv("GIT_CONFIG_GLOBAL")) |f| try files.append(arena, try arena.dupe(u8, f));
    try files.append(arena, try std.fs.path.join(arena, &.{ home, ".gitconfig" }));
    try files.append(arena, try std.fs.path.join(arena, &.{ xdg, "git", "config" }));
    return files.items;
}

/// Adds `data` to `out` under `tag`, so that no two different lists of parts come out the same.
fn put(arena: Allocator, out: *std.ArrayList(u8), tag: []const u8, data: ?[]const u8) Allocator.Error!void {
    try out.appendSlice(arena, tag);
    if (data) |d| {
        try out.print(arena, " {d}:", .{d.len});
        try out.appendSlice(arena, d);
    } else try out.append(arena, '-');
    try out.append(arena, '\n');
}

fn readIfCan(arena: Allocator, io: Io, path: []const u8) (Allocator.Error || Io.Cancelable)!?[]const u8 {
    return fs.readFile(arena, io, path) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => error.Canceled,
        else => null,
    };
}

fn real(arena: Allocator, io: Io, path: []const u8) (Allocator.Error || Io.Cancelable)!?[]const u8 {
    return fs.canonicalize(arena, io, path) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => error.Canceled,
        else => null,
    };
}

const spaces = " \t\n\x0c\r";

/// A path written in a file of git's, relative to `base`.
fn pathIn(arena: Allocator, base: []const u8, text_in: []const u8) Allocator.Error!?[]const u8 {
    const text = std.mem.trim(u8, text_in, spaces);
    if (text.len == 0) return null;
    return if (text[0] == '/') text else try std.fmt.allocPrint(arena, "{s}/{s}", .{ base, text });
}

fn statOf(io: Io, path: []const u8) Io.Cancelable!?Dir.Stat {
    return Dir.cwd().statFile(io, path, .{}) catch |e| switch (e) {
        error.Canceled => error.Canceled,
        else => null,
    };
}

const GitDirs = struct { git_dir: []const u8, common_dir: []const u8 };

/// The git folder of the repository `repo` and its common folder (they differ in a linked worktree): its `.git` folder,
/// or the folders its `.git` file leads to, or `repo` itself when it is a git folder (a bare repository, or the one of a
/// submodule in .git/modules). None when they cannot be found.
fn gitDirs(arena: Allocator, io: Io, repo: []const u8) (Allocator.Error || Io.Cancelable)!?GitDirs {
    const dot = try std.fs.path.join(arena, &.{ repo, ".git" });
    if (try statOf(io, dot)) |m| {
        if (m.kind == .directory) return .{ .git_dir = dot, .common_dir = dot };
        if (m.kind != .file) return null;
        const text = try readIfCan(arena, io, dot) orelse return null;
        var lines = std.mem.splitScalar(u8, text, '\n');
        const said = std.mem.cutPrefix(u8, lines.first(), "gitdir:") orelse return null;
        const git_dir = try pathIn(arena, repo, said) orelse return null;
        const commondir = try std.fs.path.join(arena, &.{ git_dir, "commondir" });
        const common_dir = if (fs.readFile(arena, io, commondir)) |c|
            try pathIn(arena, git_dir, c) orelse return null
        else |e| switch (e) {
            error.FileNotFound => git_dir,
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return null,
        };
        return .{ .git_dir = git_dir, .common_dir = common_dir };
    }
    for ([_][]const u8{ "HEAD", "config" }) |name| {
        const m = try statOf(io, try std.fs.path.join(arena, &.{ repo, name })) orelse return null;
        if (m.kind != .file) return null;
    }
    return .{ .git_dir = repo, .common_dir = repo };
}

/// The core.worktree of a config: the main worktree of a git folder that is not in it (a submodule's).
fn coreWorktree(config: []const u8) ?[]const u8 {
    var core = false;
    var found: ?[]const u8 = null;
    var lines = std.mem.splitScalar(u8, config, '\n');
    while (lines.next()) |line_in| {
        const line = std.mem.trim(u8, line_in, spaces);
        if (std.mem.cutPrefix(u8, line, "[")) |header| {
            var parts = std.mem.splitScalar(u8, header, ']');
            core = std.ascii.eqlIgnoreCase(std.mem.trim(u8, parts.first(), spaces), "core");
        } else if (core) if (std.mem.findScalar(u8, line, '=')) |at| {
            if (!std.ascii.eqlIgnoreCase(std.mem.trim(u8, line[0..at], spaces), "worktree")) continue;
            const value = std.mem.trim(u8, line[at + 1 ..], spaces);
            found = if (value.len >= 2 and value[0] == '"' and value[value.len - 1] == '"') value[1 .. value.len - 1] else value;
        };
    }
    return found;
}

/// The fingerprint of the repository `repo`: the contents of its config and HEAD, the names of its worktrees and their
/// HEAD, gitdir and lock, whether the folder each gitdir names is there, and the real folders of its worktrees. None
/// when its git folder cannot be found (it is then read with git each time).
fn fingerprint(arena: Allocator, io: Io, repo: []const u8) (Allocator.Error || Io.Cancelable)!?Fingerprint {
    const dirs = try gitDirs(arena, io, repo) orelse return null;
    const config = try readIfCan(arena, io, try std.fs.path.join(arena, &.{ dirs.common_dir, "config" }));
    var layout: std.ArrayList(u8) = .empty;
    try put(arena, &layout, "main", try real(arena, io, repo));
    if (config) |c| if (coreWorktree(c)) |w| if (try pathIn(arena, dirs.git_dir, w)) |path| {
        try put(arena, &layout, "core.worktree", try real(arena, io, path));
    };
    try put(arena, &layout, "HEAD", try readIfCan(arena, io, try std.fs.path.join(arena, &.{ dirs.git_dir, "HEAD" })));
    if (!std.mem.eql(u8, dirs.git_dir, dirs.common_dir)) {
        try put(arena, &layout, "common HEAD", try readIfCan(arena, io, try std.fs.path.join(arena, &.{ dirs.common_dir, "HEAD" })));
    }
    const worktrees = try std.fs.path.join(arena, &.{ dirs.common_dir, "worktrees" });
    var names: std.ArrayList([]const u8) = .empty;
    if (Dir.cwd().openDir(io, worktrees, .{ .iterate = true })) |opened| {
        var d = opened;
        defer d.close(io);
        var it = d.iterate();
        while (it.next(io) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => null,
        }) |entry| try names.append(arena, try arena.dupe(u8, entry.name));
    } else |e| switch (e) {
        error.FileNotFound => {},
        error.Canceled => return error.Canceled,
        else => return null,
    }
    std.mem.sort([]const u8, names.items, {}, textLess);
    for (names.items) |name| {
        const d = try std.fs.path.join(arena, &.{ worktrees, name });
        try put(arena, &layout, "worktree", name);
        try put(arena, &layout, "HEAD", try readIfCan(arena, io, try std.fs.path.join(arena, &.{ d, "HEAD" })));
        const gitdir = try readIfCan(arena, io, try std.fs.path.join(arena, &.{ d, "gitdir" }));
        try put(arena, &layout, "gitdir", gitdir);
        const locked = try statOf(io, try std.fs.path.join(arena, &.{ d, "locked" })) != null;
        try put(arena, &layout, "locked", if (locked) "" else null);
        if (gitdir) |g| if (try pathIn(arena, d, g)) |to| {
            const there = try statOf(io, to) != null;
            try put(arena, &layout, "there", if (there) "" else null);
            try put(arena, &layout, "folder", if (std.fs.path.dirname(to)) |parent| try real(arena, io, parent) else null);
        };
    }
    return .{ .config = config orelse "", .layout = layout.items };
}

/// What one read asks git for a repository.
const Ask = struct { list: bool = true, github: bool = true };

const Answer = struct {
    worktrees: ?[]const p.RepoWorktree = null,
    github: ?p.GitHubRepo = null,
};

const Reading = struct {
    arena: Allocator,
    io: Io,
    env: []const util.EnvVar,
    paths: []const []const u8,
    asks: []const Ask,
    /// What is kept of each, for what is not asked.
    before: []const ?*Known,
    out: []Answer,

    fn one(r: *Reading, i: usize) void {
        const path = r.paths[i];
        const worktrees: ?[]const p.RepoWorktree = if (r.before[i] != null and !r.asks[i].list)
            r.before[i].?.worktrees
        else blk: {
            var failure: util.RunError = .{};
            break :blk gitmod.listWorktrees(r.arena, r.io, path, r.env, &failure) catch null;
        };
        const github: ?p.GitHubRepo = if (r.before[i] != null and !r.asks[i].github)
            r.before[i].?.github
        else
            gitmod.githubRepoOf(r.arena, r.io, path, r.env) catch null;
        r.out[i] = .{ .worktrees = worktrees, .github = github };
    }
};

/// The registered repositories (repos.json: their folders, in the order they were registered), and what git answered
/// for each when they were last read. One caller at a time (the area's lock of the list).
pub const Registered = struct {
    gpa: Allocator,
    io: Io,
    /// The paths of repos.json and of the global configs.
    arena: std.heap.ArenaAllocator,
    file: []const u8,
    paths: std.ArrayList([]const u8) = .empty,
    known: std.StringHashMapUnmanaged(*Known) = .empty,
    /// The global config files (~/.gitconfig and the like) as they were at the last read.
    global: ?[]const u8 = null,
    /// When the next read is with git for each repository, whatever their fingerprints say.
    full_due: ?Io.Timestamp = null,
    global_configs: []const []const u8 = &.{},
    /// Given to git besides this process's environment (the tests' global config).
    git_env: []const util.EnvVar = &.{},
    /// How many times git was started to read them (for the tests).
    gits: usize = 0,

    pub fn init(gpa: Allocator, io: Io, file: []const u8) Allocator.Error!Registered {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        errdefer arena.deinit();
        const own = try arena.allocator().dupe(u8, file);
        const configs = try globalConfigs(arena.allocator());
        return .{ .gpa = gpa, .io = io, .arena = arena, .file = own, .global_configs = configs };
    }

    pub fn deinit(r: *Registered) void {
        for (r.paths.items) |path| r.gpa.free(path);
        r.paths.deinit(r.gpa);
        var it = r.known.iterator();
        while (it.next()) |e| r.dropKnown(e.key_ptr.*, e.value_ptr.*);
        r.known.deinit(r.gpa);
        if (r.global) |g| r.gpa.free(g);
        r.arena.deinit();
    }

    fn dropKnown(r: *Registered, key: []const u8, k: *Known) void {
        k.arena.deinit();
        r.gpa.destroy(k);
        r.gpa.free(key);
    }

    fn has(r: *const Registered, repo: []const u8) bool {
        return contains(r.paths.items, repo);
    }

    fn add(r: *Registered, repo: []const u8) Allocator.Error!void {
        const own = try r.gpa.dupe(u8, repo);
        errdefer r.gpa.free(own);
        try r.paths.append(r.gpa, own);
    }

    pub fn load(r: *Registered) (Allocator.Error || Io.Cancelable)!void {
        var scratch: std.heap.ArenaAllocator = .init(r.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        for (r.paths.items) |path| r.gpa.free(path);
        r.paths.clearRetainingCapacity();
        const text = fs.readText(a, r.io, r.file) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => return,
        };
        const listed = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return,
        };
        for (json.Value.asArray(listed) orelse &.{}) |item| {
            const path = json.Value.asString(item) orelse continue;
            if (std.mem.startsWith(u8, path, "/")) try r.add(path);
        }
    }

    /// Registers the repository that the folder `dir` is in: its own folder, also when `dir` is in another of its
    /// worktrees. Outside a repository, `dir` may be the folder that a repository and its worktrees are kept side by side
    /// in. Returns the repository's folder.
    pub fn register(r: *Registered, arena: Allocator, dir: []const u8, why: *[]const u8) Error![]const u8 {
        if (!try isDir(r.io, dir)) {
            why.* = try std.fmt.allocPrint(arena, "フォルダーがありません：{s}", .{dir});
            return error.Failed;
        }
        const repo = try repoOf(arena, r.io, dir, why);
        if (!r.has(repo)) {
            try r.add(repo);
            r.save();
        }
        return repo;
    }

    pub fn unregister(r: *Registered, repo: []const u8) void {
        var i: usize = 0;
        var changed = false;
        while (i < r.paths.items.len) {
            if (std.mem.eql(u8, r.paths.items[i], repo)) {
                r.gpa.free(r.paths.orderedRemove(i));
                changed = true;
            } else i += 1;
        }
        if (changed) r.save();
    }

    /// Writes repos.json (0600, in a 0700 folder) as repos.ts does: the list, indented by two spaces. A save that fails
    /// leaves the list saved before. Callers hold the daemon's lock of the list, so one write runs at a time.
    fn save(r: *Registered) void {
        const old = r.io.swapCancelProtection(.blocked);
        defer _ = r.io.swapCancelProtection(old);
        r.write() catch |e| {
            var scratch: std.heap.ArenaAllocator = .init(r.gpa);
            defer scratch.deinit();
            const said = common.osError(scratch.allocator(), e) catch @errorName(e);
            logmod.log("could not save {s} {s}", .{ r.file, said });
        };
    }

    fn write(r: *Registered) !void {
        var scratch: std.heap.ArenaAllocator = .init(r.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        var text: std.ArrayList(u8) = .empty;
        try text.append(a, '[');
        for (r.paths.items, 0..) |path, i| {
            try text.appendSlice(a, if (i == 0) "\n  " else ",\n  ");
            try text.appendSlice(a, try p.stringify(a, path));
        }
        if (r.paths.items.len != 0) try text.append(a, '\n');
        try text.appendSlice(a, "]\n");
        if (std.fs.path.dirname(r.file)) |dir| try fs.makeDirs(r.io, dir, 0o700);
        try fs.replacePrivate(r.io, a, r.file, text.items);
    }

    /// The registered repositories with their worktrees, as git lists them now. Git is asked only about what the files of
    /// a repository say may have changed since it was last asked (its config: its GitHub repository; the rest: its
    /// worktrees), unless `fresh`, and at least every five minutes, when it is asked about each. In `arena`.
    pub fn read(r: *Registered, arena: Allocator, fresh: bool) (Allocator.Error || Io.Cancelable)![]const p.RegisteredRepo {
        const io = r.io;
        const now = Io.Clock.awake.now(io);
        const all = fresh or r.full_due == null or now.nanoseconds >= r.full_due.?.nanoseconds;
        if (all) r.full_due = now.addDuration(full_read);
        // Forget what is no longer registered.
        again: while (true) {
            var it = r.known.iterator();
            while (it.next()) |e| {
                if (r.has(e.key_ptr.*)) continue;
                const key = e.key_ptr.*;
                const k = e.value_ptr.*;
                r.known.removeByPtr(e.key_ptr);
                r.dropKnown(key, k);
                continue :again;
            }
            break;
        }
        const n = r.paths.items.len;
        const paths = try arena.alloc([]const u8, n);
        for (r.paths.items, paths) |path, *own| own.* = try arena.dupe(u8, path);
        // Read before git is asked: a change made while it answers is seen by the next read.
        var global: std.ArrayList(u8) = .empty;
        for (r.global_configs) |f| try put(arena, &global, "global", try readIfCan(arena, io, f));
        const global_changed = r.global == null or !std.mem.eql(u8, r.global.?, global.items);
        const own_global = try r.gpa.dupe(u8, global.items);
        if (r.global) |g| r.gpa.free(g);
        r.global = own_global;
        const prints = try arena.alloc(?Fingerprint, n);
        const asks = try arena.alloc(Ask, n);
        const before = try arena.alloc(?*Known, n);
        for (paths, prints, asks, before) |path, *print, *ask, *known| {
            print.* = try fingerprint(arena, io, path);
            known.* = r.known.get(path);
            ask.* = .{};
            const k = known.* orelse continue;
            const now_print = print.* orelse continue;
            const then = k.fingerprint orelse continue;
            if (all or k.worktrees == null) continue;
            const config = !std.mem.eql(u8, then.config, now_print.config);
            ask.* = .{
                .list = config or !std.mem.eql(u8, then.layout, now_print.layout),
                .github = config or global_changed,
            };
        }
        for (asks) |ask| r.gits += @as(usize, @intFromBool(ask.list)) + @intFromBool(ask.github);
        var reading: Reading = .{ .arena = arena, .io = io, .env = r.git_env, .paths = paths, .asks = asks, .before = before, .out = try arena.alloc(Answer, n) };
        const indexes = try arena.alloc(usize, n);
        for (indexes, 0..) |*i, at| i.* = at;
        try common.forEach(io, indexes, &reading, Reading.one);

        const out = try arena.alloc(p.RegisteredRepo, n);
        for (paths, reading.out, out) |path, answer, *repo| {
            repo.* = if (answer.worktrees) |w|
                .{ .path = path, .github = if (answer.github) |g| try common.dupe(arena, g) else null, .worktrees = try common.dupe(arena, w) }
            else
                .{ .path = path, .worktrees = &.{}, .@"error" = unreadable };
        }
        for (paths, prints, reading.out) |path, print, answer| try r.remember(path, print, answer);
        return out;
    }

    fn remember(r: *Registered, path: []const u8, print: ?Fingerprint, answer: Answer) Allocator.Error!void {
        const k = try r.gpa.create(Known);
        errdefer r.gpa.destroy(k);
        k.arena = .init(r.gpa);
        errdefer k.arena.deinit();
        const a = k.arena.allocator();
        k.fingerprint = if (print) |f| try common.dupe(a, f) else null;
        k.worktrees = if (answer.worktrees) |w| try common.dupe(a, w) else null;
        k.github = if (answer.github) |g| try common.dupe(a, g) else null;
        try r.known.ensureUnusedCapacity(r.gpa, 1);
        const got = r.known.getOrPutAssumeCapacity(path);
        if (got.found_existing) {
            got.value_ptr.*.arena.deinit();
            r.gpa.destroy(got.value_ptr.*);
        } else {
            got.key_ptr.* = r.gpa.dupe(u8, path) catch |e| {
                r.known.removeByPtr(got.key_ptr);
                return e;
            };
        }
        got.value_ptr.* = k;
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

/// The repository `repo` of `r` registered, its git given the global config `<r.dir>/gitconfig` (empty at first).
fn registered(r: *t.Repo, repo: []const u8) !Registered {
    const a = r.env.arena.allocator();
    const global = try r.env.path("gitconfig");
    if (!try r.env.exists(global)) try r.env.file(global, "");
    var reg = try Registered.init(testing.allocator, testing.io, try r.env.path("repos.json"));
    errdefer reg.deinit();
    try reg.add(repo);
    reg.global_configs = try a.dupe([]const u8, &.{global});
    reg.git_env = try a.dupe(util.EnvVar, &.{ .{ "GIT_CONFIG_GLOBAL", global }, .{ "GIT_CONFIG_NOSYSTEM", "1" } });
    return reg;
}

fn readNow(r: *t.Repo, reg: *Registered, fresh: bool) ![]const p.RegisteredRepo {
    return reg.read(r.env.arena.allocator(), fresh);
}

/// What git answers now, read anew.
fn truth(r: *t.Repo, repo: []const u8) ![]const p.RegisteredRepo {
    var reg = try registered(r, repo);
    defer reg.deinit();
    return readNow(r, &reg, true);
}

fn same(a: []const p.RegisteredRepo, b: []const p.RegisteredRepo) !bool {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    return std.mem.eql(u8, try p.stringify(arena.allocator(), a), try p.stringify(arena.allocator(), b));
}

/// What changes something: a git command (its folder, its arguments), or a file removed or written.
const Change = union(enum) {
    git: struct { []const u8, []const []const u8 },
    commit: struct { []const u8, []const u8 },
    remove: []const u8,
    write: struct { []const u8, []const u8 },

    fn make(c: Change, r: *t.Repo) !void {
        switch (c) {
            .git => |g| _ = try r.env.git(g[0], g[1]),
            .commit => |g| _ = try r.env.commit(g[0], g[1]),
            .remove => |path| try Dir.cwd().deleteTree(testing.io, path),
            .write => |w| try r.env.file(w[0], w[1]),
        }
    }
};

/// After `change`, the next read asks git again and gives what git answers now, which is not what it gave before.
fn sees(r: *t.Repo, reg: *Registered, repo: []const u8, change: Change) !void {
    const before = try readNow(r, reg, false);
    var gits = reg.gits;
    try change.make(r);
    const after = try readNow(r, reg, false);
    try testing.expect(reg.gits > gits);
    try testing.expect(!try same(before, after));
    try testing.expect(try same(after, try truth(r, repo)));
    gits = reg.gits;
    try testing.expect(try same(try readNow(r, reg, false), after));
    try testing.expectEqual(gits, reg.gits);
}

/// After `change`, the next read does not ask git, and what it gives is still what git answers.
fn unseen(r: *t.Repo, reg: *Registered, repo: []const u8, change: Change) !void {
    _ = try readNow(r, reg, false);
    const gits = reg.gits;
    try change.make(r);
    const after = try readNow(r, reg, false);
    try testing.expectEqual(gits, reg.gits);
    try testing.expect(try same(after, try truth(r, repo)));
}

test "a repository is read with git again only when its files changed" {
    var r = try t.Repo.init();
    defer r.deinit();
    const repo = r.repo;
    var reg = try registered(&r, repo);
    defer reg.deinit();
    const first = try readNow(&r, &reg, false);
    try testing.expectEqual(@as(usize, 2), reg.gits);
    try testing.expectEqual(@as(usize, 3), first[0].worktrees.len);
    try testing.expect(try same(try readNow(&r, &reg, false), first));
    try testing.expectEqual(@as(usize, 2), reg.gits);

    // What does not change the list: commits, fetches, packed refs.
    try unseen(&r, &reg, repo, .{ .commit = .{ r.repo, "more" } });
    try unseen(&r, &reg, repo, .{ .commit = .{ r.wip, "more wip" } });
    try unseen(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "fetch", "origin" } } });
    try unseen(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "pack-refs", "--all" } } });

    const new = try r.env.path("repo-new");
    try sees(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "worktree", "add", "-b", "feat/new", new } } });
    try sees(&r, &reg, repo, .{ .git = .{ r.wip, &.{ "switch", "-c", "feat/other" } } });
    try sees(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "switch", "-c", "feat/main" } } });
    try sees(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "branch", "-m", "feat/other", "feat/renamed" } } });
    try sees(&r, &reg, repo, .{ .git = .{ r.wip, &.{ "switch", "--detach" } } });
    try sees(&r, &reg, repo, .{ .remove = r.done });
    const moved = try r.env.path("repo-moved");
    try sees(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "worktree", "move", new, moved } } });
    try sees(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "worktree", "remove", moved } } });
    try sees(&r, &reg, repo, .{ .git = .{ r.repo, &.{ "remote", "set-url", "origin", "https://github.com/o/a.git" } } });
    try testing.expectEqualStrings("a", (try readNow(&r, &reg, false))[0].github.?.name);
    // insteadOf in the global config
    try sees(&r, &reg, repo, .{ .write = .{ try r.env.path("gitconfig"), "[url \"https://github.com/o/b.git\"]\n\tinsteadOf = https://github.com/o/a.git\n" } });
    try testing.expectEqualStrings("b", (try readNow(&r, &reg, false))[0].github.?.name);
}

test "a read asked for anew and one every five minutes ask git" {
    var r = try t.Repo.init();
    defer r.deinit();
    var reg = try registered(&r, r.repo);
    defer reg.deinit();
    for ([_]struct { bool, usize }{ .{ false, 2 }, .{ false, 2 }, .{ true, 4 }, .{ false, 4 } }) |c| {
        _ = try readNow(&r, &reg, c[0]);
        try testing.expectEqual(c[1], reg.gits);
    }
    reg.full_due = Io.Clock.awake.now(testing.io);
    for (0..2) |_| {
        _ = try readNow(&r, &reg, false);
        try testing.expectEqual(@as(usize, 6), reg.gits);
    }
}

test "a worktree added to a registered submodule is seen" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const sup = try r.env.path("sup");
    _ = try r.env.git(r.dir, &.{ "init", "-q", "-b", "main", sup });
    _ = try r.env.git(sup, &.{ "-c", "protocol.file.allow=always", "submodule", "add", "-q", r.remote, "sub" });
    // As repo.register registers it: the submodule's git folder, in .git/modules.
    var first_reg = try Registered.init(testing.allocator, testing.io, try r.env.path("state/repos.json"));
    defer first_reg.deinit();
    var why: []const u8 = "";
    const module = try first_reg.register(a, try r.env.path("sup/sub"), &why);
    try testing.expectEqualStrings(try r.env.path("sup/.git/modules/sub"), module);
    var reg = try registered(&r, module);
    defer reg.deinit();
    const first = try readNow(&r, &reg, false);
    try testing.expectEqual(@as(usize, 1), first[0].worktrees.len);
    const gits = reg.gits;
    try testing.expect(try same(try readNow(&r, &reg, false), first));
    try testing.expectEqual(gits, reg.gits);
    try sees(&r, &reg, module, .{ .git = .{ try r.env.path("sup/sub"), &.{ "worktree", "add", "-b", "feat/sub", try r.env.path("sub-w") } } });
    try testing.expectEqual(@as(usize, 2), (try readNow(&r, &reg, false))[0].worktrees.len);
}

test "launchable folders as managed ts" {
    var env = try t.Env.init("gasho-repos-");
    defer env.deinit();
    const a = env.arena.allocator();
    // Under the home folder, which is here in the scratch folder.
    try env.dir("a");
    try env.dir("b");
    const data = try std.fmt.allocPrint(a, "{{\"projects\":{{\"{s}\":{{\"hasTrustDialogAccepted\":true}},\"{s}\":{{\"hasTrustDialogAccepted\":false}},\"{s}\":{{\"hasTrustDialogAccepted\":true}},\"{s}\":{{\"hasTrustDialogAccepted\":true}}}}}}", .{ try env.path("a"), try env.path("b"), try env.path("gone"), env.root });
    try env.file(".claude.json", data);
    const found = try launchableFolders(a, env.io, env.root, &.{try env.path("b")});
    try t.expectStrings(&.{ try env.path("a"), try env.path("b") }, found);
}

test "registered repos keep the absolute paths" {
    var env = try t.Env.init("gasho-repos-");
    defer env.deinit();
    const a = env.arena.allocator();
    try env.file("repos.json", "[\"/nowhere/repo\", \"relative\", 3]");
    var reg = try Registered.init(testing.allocator, env.io, try env.path("repos.json"));
    defer reg.deinit();
    try reg.load();
    try t.expectStrings(&.{"/nowhere/repo"}, reg.paths.items);
    const read = try reg.read(a, false);
    try testing.expectEqualStrings(unreadable, read[0].@"error".?);
    try t.expectContains(try p.stringify(a, read[0]), "\"worktrees\":[]");
}

/// A new repository in the folder `name`, with one commit.
fn newRepo(env: *t.Env, name: []const u8) ![]const u8 {
    try env.dir(name);
    const repo = try env.path(name);
    _ = try env.git(repo, &.{ "init", "-q" });
    _ = try env.git(repo, &.{ "-c", "user.email=a@b", "-c", "user.name=a", "commit", "-q", "--allow-empty", "-m", "x" });
    return repo;
}

/// The repositories read from `file`, as when gasho-daemon starts again.
fn saved(env: *t.Env, file: []const u8) ![]const []const u8 {
    var reg = try Registered.init(testing.allocator, env.io, file);
    defer reg.deinit();
    try reg.load();
    const a = env.arena.allocator();
    const out = try a.alloc([]const u8, reg.paths.items.len);
    for (reg.paths.items, out) |path, *o| o.* = try a.dupe(u8, path);
    return out;
}

test "a folder registers the repository it is in once and the list is saved as repos ts saves it" {
    var env = try t.Env.init("gasho-repos-");
    defer env.deinit();
    const a = env.arena.allocator();
    const app = try newRepo(&env, "app");
    try env.dir("app/src");
    const file = try env.path("state/repos.json");
    var reg = try Registered.init(testing.allocator, env.io, file);
    defer reg.deinit();
    var why: []const u8 = "";
    try testing.expectEqualStrings(app, try reg.register(a, try env.path("app/src"), &why));
    // The folder it is kept in, beside nothing else: that one repository.
    try testing.expectEqualStrings(app, try reg.register(a, env.root, &why));
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "[\n  \"{s}\"\n]\n", .{app}), try env.read("state/repos.json"));
    // Nothing else is left beside it, and only its owner reads it.
    const alone = struct {
        fn check(e: *t.Env) !void {
            var d = try Dir.cwd().openDir(e.io, try e.path("state"), .{ .iterate = true });
            defer d.close(e.io);
            var it = d.iterate();
            try testing.expectEqualStrings("repos.json", (try it.next(e.io)).?.name);
            try testing.expect(try it.next(e.io) == null);
            const st = try Dir.cwd().statFile(e.io, try e.path("state/repos.json"), .{});
            try testing.expectEqual(@as(std.posix.mode_t, 0o600), st.permissions.toMode() & 0o777);
        }
    }.check;
    try alone(&env);
    try testing.expectError(error.Failed, reg.register(a, try env.path("state"), &why));
    try t.expectContains(why, "リポジトリがありません");
    try testing.expectError(error.Failed, reg.register(a, try env.path("gone"), &why));
    try t.expectContains(why, "フォルダーがありません");
    reg.unregister(app);
    try testing.expectEqualStrings("[]\n", try env.read("state/repos.json"));
    try alone(&env);
}

const Saving = struct {
    file: []const u8,
    dir: []const u8,

    fn save(s: Saving) anyerror!void {
        var arena: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
        var reg = try Registered.init(std.heap.page_allocator, testing.io, s.file);
        try reg.load();
        // Only the write is under the limit: git is not run in the forked child.
        try reg.add(try arena.allocator().dupe(u8, s.dir));
        reg.save();
    }
};

// 4rtofl/Gasho.Epic#1582: the save is made in a child of the test where a file can be made but not one byte written
// (ulimit -f 0): with SIGXFSZ ignored the write fails, as on a full disk; else the process ends at the write.
test "a save that fails or is cut short leaves the list as it was" {
    var env = try t.Env.init("gasho-repos-");
    defer env.deinit();
    const a = env.arena.allocator();
    const first = try newRepo(&env, "a");
    const second = try newRepo(&env, "b");
    const file = try env.path("repos.json");
    var why: []const u8 = "";
    {
        var reg = try Registered.init(testing.allocator, env.io, file);
        defer reg.deinit();
        _ = try reg.register(a, first, &why);
    }
    try t.expectStrings(&.{first}, try saved(&env, file));
    for ([_]bool{ false, true }) |cut_short| {
        const term = try util.inChildWithLittleRoom(0, cut_short, Saving{ .file = file, .dir = second }, Saving.save);
        if (cut_short) {
            try testing.expectEqual(std.posix.SIG.XFSZ, term.signal);
        } else try testing.expectEqual(@as(u8, 0), term.exited);
        try t.expectStrings(&.{first}, try saved(&env, file));
    }
    // Where it can be written again, the next save writes the whole list.
    var reg = try Registered.init(testing.allocator, env.io, file);
    defer reg.deinit();
    try reg.load();
    _ = try reg.register(a, second, &why);
    try t.expectStrings(&.{ first, second }, try saved(&env, file));
}

test "a list that cannot be saved is logged and kept and is saved whole at the next change" {
    var env = try t.Env.init("gasho-repos-");
    defer env.deinit();
    const a = env.arena.allocator();
    const first = try newRepo(&env, "a");
    const second = try newRepo(&env, "b");
    // A file where the folder of the list should be.
    try env.file("state", "");
    const file = try env.path("state/repos.json");
    var reg = try Registered.init(testing.allocator, env.io, file);
    defer reg.deinit();
    var why: []const u8 = "";
    try testing.expectEqualStrings(first, try reg.register(a, first, &why));
    const want = try std.fmt.allocPrint(a, "could not save {s} ", .{file});
    const logged = for (logmod.captured.items) |line| {
        if (std.mem.startsWith(u8, line, want)) break true;
    } else false;
    try testing.expect(logged);
    try t.expectStrings(&.{first}, reg.paths.items);

    try Dir.cwd().deleteFile(env.io, try env.path("state"));
    _ = try reg.register(a, second, &why);
    try t.expectStrings(&.{ first, second }, try saved(&env, file));
}
