// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Removing a worktree of a repository (worktree.remove; worktrees.rs): which folders may be removed, what would be
//! lost, and the removal itself. The sessions in the worktree are ended before `removeWorktree` runs (remove.zig). Also
//! the worktrees made for subtasks, and what was changed in them. What is returned lives in the arena given.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");
const gitmod = @import("git.zig");

/// `git worktree remove` deletes the folder's files, node_modules included: it may take a while. So may
/// `git worktree add`, which writes every file of the commit.
const files_timeout_ms: i64 = 90_000;
const quick_ms: i64 = 15_000;

pub const Error = error{ Failed, OutOfMemory, Canceled };

const Git = struct {
    arena: Allocator,
    io: Io,
    failure: util.RunError = .{},

    /// git as git.ts runs it: no optional locks, stable English output; with `env` too, and `stdin` written to it.
    fn with(g: *Git, cwd: []const u8, args: []const []const u8, timeout_ms: i64, env: []const util.EnvVar, stdin: ?[]const u8) util.Error![]const u8 {
        const all = try std.mem.concat(g.arena, []const u8, &.{ &.{ "-C", cwd }, args });
        const vars = try std.mem.concat(g.arena, util.EnvVar, &.{ &.{ .{ "GIT_OPTIONAL_LOCKS", "0" }, .{ "LC_ALL", "C" } }, env });
        return util.run(g.arena, g.io, "git", all, .{ .timeout_ms = timeout_ms, .max_buffer = 32 * 1024 * 1024, .env = vars, .stdin = stdin }, &g.failure);
    }

    fn run(g: *Git, cwd: []const u8, args: []const []const u8, timeout_ms: i64) util.Error![]const u8 {
        return g.with(cwd, args, timeout_ms, &.{}, null);
    }

    /// The output, or null when git fails.
    fn maybe(g: *Git, cwd: []const u8, args: []const []const u8, timeout_ms: i64) Io.Cancelable!?[]const u8 {
        return g.run(cwd, args, timeout_ms) catch |e| switch (e) {
            error.Canceled => error.Canceled,
            else => null,
        };
    }

    /// git's error, in short.
    fn message(g: *Git) Allocator.Error![]const u8 {
        const text = if (common.trim(g.failure.stderr).len == 0) g.failure.message else g.failure.stderr;
        var lines = std.mem.splitScalar(u8, common.trim(text), '\n');
        var out: std.ArrayList(u8) = .empty;
        for (0..3) |i| {
            const line = lines.next() orelse break;
            if (i != 0) try out.append(g.arena, ' ');
            try out.appendSlice(g.arena, line);
        }
        // At most 400 characters.
        var n: usize = 0;
        var end: usize = 0;
        while (end < out.items.len and n < 400) : (n += 1) end += std.unicode.utf8ByteSequenceLength(out.items[end]) catch 1;
        return out.items[0..@min(end, out.items.len)];
    }
};

/// `str::lines`.
fn linesOf(arena: Allocator, text: []const u8) Allocator.Error!std.ArrayList([]const u8) {
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, text, '\n');
    while (it.next()) |line| {
        if (line.len == 0 and it.peek() == null) break;
        try out.append(arena, std.mem.cutSuffix(u8, line, "\r") orelse line);
    }
    return out;
}

fn fail(why: *[]const u8, text: []const u8) error{Failed} {
    why.* = text;
    return error.Failed;
}

fn failFmt(arena: Allocator, why: *[]const u8, comptime fmt: []const u8, args: anytype) error{ Failed, OutOfMemory } {
    why.* = try std.fmt.allocPrint(arena, fmt, args);
    return error.Failed;
}

/// A worktree that may be removed.
pub const Removable = struct {
    /// Its top folder, as git names it (a real path).
    path: []const u8,
    /// The folder of its repository's main worktree.
    repo: []const u8,
    branch: ?[]const u8 = null,
};

/// `dir.join(path)`.
fn join(arena: Allocator, dir: []const u8, path: []const u8) Allocator.Error![]const u8 {
    return if (std.fs.path.isAbsolute(path)) path else std.fmt.allocPrint(arena, "{s}/{s}", .{ dir, path });
}

fn realOf(arena: Allocator, io: Io, path: []const u8) Io.Cancelable!?[]const u8 {
    return fs.canonicalize(arena, io, path) catch |e| switch (e) {
        error.Canceled => error.Canceled,
        else => null,
    };
}

/// Whether `top` is the main worktree of its repository: its git folder is the one that the repository's worktrees
/// share, where each of the others has a folder of its own. Its place in `git worktree list` does not tell: a bare
/// repository has no main worktree, and that of a submodule is listed by its git folder.
fn isMainWorktree(g: *Git, top: []const u8) error{ OutOfMemory, Canceled }!?bool {
    const out = try g.maybe(top, &.{ "rev-parse", "--git-dir", "--git-common-dir" }, quick_ms) orelse return null;
    const lines = try linesOf(g.arena, out);
    if (lines.items.len < 2) return null;
    const own = try realOf(g.arena, g.io, try join(g.arena, top, lines.items[0])) orelse return null;
    const shared = try realOf(g.arena, g.io, try join(g.arena, top, lines.items[1])) orelse return null;
    return std.mem.eql(u8, own, shared);
}

/// The worktree whose top folder is `dir`, when it may be removed: one that `git worktree list` lists, other than the
/// repository's main worktree. Any other folder is refused.
pub fn removableWorktree(arena: Allocator, io: Io, dir: []const u8, why: *[]const u8) Error!Removable {
    if (!std.fs.path.isAbsolute(dir)) return fail(why, "フォルダーを絶対パスで指定してください。");
    const found = try realOf(arena, io, dir) orelse return failFmt(arena, why, "フォルダーがありません：{s}", .{dir});
    const real = try common.lossy(arena, found);
    const own = try gitmod.worktreeOf(arena, io, real) orelse return fail(why, "このフォルダーは git のリポジトリではありません。");
    if (!std.mem.eql(u8, own.path, real)) return fail(why, "worktree の中のフォルダーは削除できません。worktree のフォルダーそのものを指定してください。");
    var g: Git = .{ .arena = arena, .io = io };
    const main = try isMainWorktree(&g, real) orelse return fail(why, "このフォルダーの git の情報を読めませんでした。");
    if (main) return fail(why, "リポジトリの main の worktree（リポジトリのフォルダーそのもの）は削除できません。");
    var failure: util.RunError = .{};
    const listed: []const p.RepoWorktree = gitmod.listWorktrees(arena, io, own.repo, &.{}, &failure) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => &.{},
    };
    for (listed) |w| if (std.mem.eql(u8, w.path, real)) return .{ .path = real, .repo = own.repo, .branch = w.branch };
    return fail(why, "このフォルダーは、リポジトリの worktree の一覧にありません。");
}

fn isSha(s: []const u8) bool {
    if (s.len < 7 or s.len > 40) return false;
    for (s) |c| if (!std.ascii.isHex(c)) return false;
    return true;
}

/// Whether the repository of the worktree `dir` is bare and has no remote branches: `git clone --bare` takes the
/// remote's branches as its own, and is not set up to fetch them as the remote's.
fn bareWithoutRemoteBranches(g: *Git, dir: []const u8) error{ OutOfMemory, Canceled }!bool {
    const refs = try g.maybe(dir, &.{ "for-each-ref", "--count=1", "refs/remotes" }, quick_ms) orelse return false;
    if (common.trim(refs).len != 0) return false;
    const shared = try g.maybe(dir, &.{ "rev-parse", "--git-common-dir" }, quick_ms) orelse return false;
    // Asked there: in a worktree the answer is always "false".
    const bare = try g.maybe(try join(g.arena, dir, std.mem.trimEnd(u8, shared, "\n")), &.{ "rev-parse", "--is-bare-repository" }, quick_ms) orelse return false;
    return std.mem.eql(u8, common.trim(bare), "true");
}

/// What removing the worktree would lose: uncommitted changes (untracked files included, ignored ones not), and the
/// commits of its HEAD that no remote branch has (in a bare repository without remote branches, that no other branch
/// has). Commits given as `pushed` (and those before them) count as pushed, such as the head of a pull request merged by
/// squashing, whose branch on GitHub was then deleted.
pub fn worktreeChanges(arena: Allocator, io: Io, dir: []const u8, pushed: []const []const u8, why: *[]const u8) Error!p.WorktreeChanges {
    var g: Git = .{ .arena = arena, .io = io };
    const status = g.run(dir, &.{ "status", "--porcelain", "--untracked-files=all" }, quick_ms) catch |e| return ownError(e, why, g.failure.message);
    var uncommitted: p.Int = 0;
    var lines = std.mem.splitScalar(u8, status, '\n');
    while (lines.next()) |l| if (common.trim(l).len != 0) {
        uncommitted += 1;
    };
    if (try g.maybe(dir, &.{ "rev-parse", "--verify", "--quiet", "HEAD" }, quick_ms) == null) return .{ .uncommitted = uncommitted, .unpushed = 0 };
    // A commit this clone does not have cannot be one of HEAD's.
    var known: std.ArrayList([]const u8) = .empty;
    for (pushed, 0..) |s, i| {
        if (!isSha(s)) continue;
        const seen = for (pushed[0..i]) |other| {
            if (std.mem.eql(u8, other, s)) break true;
        } else false;
        if (seen) continue;
        const spec = try std.fmt.allocPrint(arena, "{s}^{{commit}}", .{s});
        if (try g.maybe(dir, &.{ "rev-parse", "--verify", "--quiet", spec }, quick_ms)) |out| {
            const sha = common.trim(out);
            if (sha.len != 0) try known.append(arena, sha);
        }
    }
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(arena, &.{ "rev-list", "--count", "HEAD", "--not", "--remotes" });
    if (try bareWithoutRemoteBranches(&g, dir)) {
        // Not by the short name git gives, which is "heads/…" when a tag has the same one: --exclude would miss it.
        if (try g.maybe(dir, &.{ "symbolic-ref", "--quiet", "HEAD" }, quick_ms)) |head| {
            if (std.mem.cutPrefix(u8, common.trim(head), "refs/heads/")) |own| try args.append(arena, try std.fmt.allocPrint(arena, "--exclude={s}", .{own}));
        }
        try args.append(arena, "--branches");
    }
    try args.appendSlice(arena, known.items);
    // Without "--" git refuses "HEAD" in a folder that has something of that name.
    try args.append(arena, "--");
    const out = g.run(dir, args.items, quick_ms) catch |e| return ownError(e, why, g.failure.message);
    return .{ .uncommitted = uncommitted, .unpushed = std.fmt.parseInt(i64, common.trim(out), 10) catch 0 };
}

fn ownError(e: util.Error, why: *[]const u8, text: []const u8) Error {
    if (e == error.Failed) why.* = text;
    return e;
}

/// Says what keeps a worktree from being removed, or null when nothing would be lost.
pub fn changesProblem(arena: Allocator, c: p.WorktreeChanges) Allocator.Error!?[]const u8 {
    var parts: std.ArrayList([]const u8) = .empty;
    if (c.uncommitted > 0) try parts.append(arena, try std.fmt.allocPrint(arena, "未コミットの変更が {d} 件", .{c.uncommitted}));
    if (c.unpushed > 0) try parts.append(arena, try std.fmt.allocPrint(arena, "push していない commit が {d} 件", .{c.unpushed}));
    if (parts.items.len == 0) return null;
    return try std.fmt.allocPrint(arena, "この worktree には{s}あるため、削除していません。", .{try std.mem.join(arena, "、", parts.items)});
}

/// A worktree made for a subtask.
pub const Added = struct {
    worktree: Removable,
    /// The folder in it that stands for the one it was made from.
    cwd: []const u8,
    /// The commit it was made at.
    base: []const u8,
};

/// Makes a worktree `name` of the repository of `cwd`, on a new branch of the same name, at the commit `at` or else the
/// one checked out there: in `<repository>-worktrees` beside the repository, or beside `cwd`'s own worktree when that is
/// in such a folder. The hooks of the repository are not run.
pub fn addWorktree(arena: Allocator, io: Io, cwd: []const u8, name: []const u8, at: ?[]const u8, why: *[]const u8) Error!Added {
    var g: Git = .{ .arena = arena, .io = io };
    // The superproject of a submodule: beside the submodule itself, the worktree would be a new file of it.
    const out = try g.maybe(cwd, &.{ "rev-parse", "--show-toplevel", "--show-prefix", "--show-superproject-working-tree" }, quick_ms) orelse
        return fail(why, "このフォルダーは git のリポジトリではないため、worktree を作れません。");
    const lines = try linesOf(arena, out);
    const top: []const u8 = if (lines.items.len > 0) lines.items[0] else "";
    const inside: []const u8 = if (lines.items.len > 1) lines.items[1] else "";
    const outer: []const u8 = if (lines.items.len > 2) lines.items[2] else top;
    const base_out = try g.maybe(cwd, &.{ "rev-parse", "--verify", "--quiet", at orelse "HEAD" }, quick_ms) orelse
        return fail(why, "このリポジトリにはまだコミットがないため、worktree を作れません。");
    const base = common.trim(base_out);
    const beside: ?[]const u8 = if (std.fs.path.dirname(top)) |d|
        (if (std.mem.endsWith(u8, std.fs.path.basename(d), "-worktrees")) d else null)
    else
        null;
    const folder = beside orelse blk: {
        const parent = std.fs.path.dirname(outer);
        const own = std.fs.path.basename(top);
        if (parent == null or own.len == 0) return failFmt(arena, why, "worktree を置く場所がありません：{s}", .{top});
        break :blk try std.fmt.allocPrint(arena, "{s}/{s}-worktrees", .{ std.mem.trimEnd(u8, parent.?, "/"), own });
    };
    const path = try std.fs.path.join(arena, &.{ folder, name });
    _ = g.run(cwd, &.{ "-c", "core.hooksPath=/dev/null", "worktree", "add", "--quiet", "-b", name, path, base }, files_timeout_ms) catch |e| {
        if (e != error.Failed) return e;
        return failFmt(arena, why, "worktree を作れませんでした：{s}", .{try g.message()});
    };
    // PathBuf::join: the separator git ends the prefix with stays, and joining "" ends the path with one.
    const same = try std.fmt.allocPrint(arena, "{s}/{s}", .{ path, inside });
    const is_dir = if (Dir.cwd().statFile(io, same, .{})) |st| st.kind == .directory else |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => false,
    };
    return .{
        .cwd = if (is_dir) same else path,
        .worktree = .{ .path = path, .repo = top, .branch = try arena.dupe(u8, name) },
        .base = base,
    };
}

/// How many uncommitted changes are listed.
const uncommitted_shown: usize = 20;

/// Lists each uncommitted change. No program that the repository's settings name to watch the files is run.
const status_args = [_][]const u8{ "-c", "core.fsmonitor=false", "-c", "core.quotePath=false", "status", "--porcelain", "--untracked-files=all" };

/// The first of `changes`, and how many more there are.
fn firstOf(arena: Allocator, changes: []const []const u8) Allocator.Error![]const []const u8 {
    if (changes.len <= uncommitted_shown) return changes;
    const out = try arena.alloc([]const u8, uncommitted_shown + 1);
    @memcpy(out[0..uncommitted_shown], changes[0..uncommitted_shown]);
    out[uncommitted_shown] = try std.fmt.allocPrint(arena, "… ほか {d} 件", .{changes.len - uncommitted_shown});
    return out;
}

/// The uncommitted changes in the worktree of `cwd`, which one that addWorktree makes at its commit does not have: the
/// lines of `git status --porcelain`, with each untracked file, and how many more there are.
pub fn uncommittedChanges(arena: Allocator, io: Io, cwd: []const u8, why: *[]const u8) Error![]const []const u8 {
    var g: Git = .{ .arena = arena, .io = io };
    const out = g.run(cwd, &status_args, quick_ms) catch |e| {
        if (e != error.Failed) return e;
        return fail(why, try g.message());
    };
    return firstOf(arena, (try linesOf(arena, out)).items);
}

/// The uncommitted changes of a worktree as a commit, for addWorktree.
pub const Carried = struct {
    /// Its parent is the commit checked out there, which it is itself when there is nothing to carry.
    commit: []const u8,
    /// What it does not have, as `uncommittedChanges` lists it: the changes in submodules and in other repositories
    /// inside.
    left: []const []const u8,
};

/// Makes a commit of the uncommitted changes in the worktree of `cwd`, with its untracked files and without its ignored
/// ones. The files, the index, the branches and the stash there stay as they are: it is made with a copy of the index,
/// and is on no branch.
pub fn carryUncommitted(arena: Allocator, io: Io, cwd: []const u8, why: *[]const u8) Error!Carried {
    var random: [8]u8 = undefined;
    io.random(&random);
    const scratch = try std.fmt.allocPrint(arena, "{s}/gasho-index-{s}", .{ util.tmpDir(), &std.fmt.bytesToHex(random, .lower) });
    defer {
        const was = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(was);
        Dir.cwd().deleteTree(io, scratch) catch {};
    }
    return carryWith(arena, io, cwd, scratch, why);
}

fn carryWith(arena: Allocator, io: Io, cwd: []const u8, scratch: []const u8, why: *[]const u8) Error!Carried {
    var g: Git = .{ .arena = arena, .io = io };
    const out = g.run(cwd, &.{ "rev-parse", "--show-toplevel", "--git-path", "index", "HEAD", "HEAD^{tree}" }, quick_ms) catch |e| {
        if (e != error.Failed) return e;
        return fail(why, try g.message());
    };
    const asked = (try linesOf(arena, out)).items;
    if (asked.len != 4) return failFmt(arena, why, "git rev-parse の答えを読めませんでした：{s}", .{out});
    const top, const index, const head, const tree = asked[0..4].*;
    const copy = try std.fmt.allocPrint(arena, "{s}/index", .{scratch});
    copyIndex(io, scratch, try join(arena, cwd, index), copy) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return failFmt(arena, why, "index を写せませんでした：{s}", .{try common.osError(arena, e)}),
    };
    var in: Carrying = .{ .g = &g, .top = top, .copy = copy, .why = why };
    _ = try in.git(&.{ "add", "--update" }, null);
    const untracked = try in.git(&.{ "ls-files", "-z", "--others", "--exclude-standard" }, null);
    // Another repository inside is listed as a folder. `git add --all` would take it for a submodule.
    var wanted: std.ArrayList(u8) = .empty;
    var it = std.mem.splitScalar(u8, untracked, 0);
    while (it.next()) |f| {
        if (it.peek() == null and f.len == 0) break;
        if (std.mem.endsWith(u8, f, "/")) continue;
        try wanted.appendSlice(arena, f);
        try wanted.append(arena, 0);
    }
    _ = try in.git(&.{ "update-index", "--add", "--remove", "-z", "--stdin" }, wanted.items);
    const now = common.trim(try in.git(&.{"write-tree"}, null));
    const commit = if (std.mem.eql(u8, now, tree))
        head
    else
        common.trim(try in.git(&.{ "commit-tree", now, "-p", head, "-m", "任せたときの、コミットしていない変更（Gasho）" }, null));
    // What still differs from the index that has all of it.
    const status = try in.git(&status_args, null);
    var left: std.ArrayList([]const u8) = .empty;
    for ((try linesOf(arena, status)).items) |l| if (l.len < 2 or l[1] != ' ') try left.append(arena, l);
    return .{ .commit = commit, .left = try firstOf(arena, left.items) };
}

const Carrying = struct {
    g: *Git,
    top: []const u8,
    copy: []const u8,
    why: *[]const u8,

    fn git(c: *Carrying, args: []const []const u8, stdin: ?[]const u8) Error![]const u8 {
        const quiet = [_][]const u8{ "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null" };
        const env = [_]util.EnvVar{
            .{ "GIT_INDEX_FILE", c.copy },
            .{ "GIT_AUTHOR_NAME", "Gasho" },
            .{ "GIT_AUTHOR_EMAIL", "gasho@localhost" },
            .{ "GIT_COMMITTER_NAME", "Gasho" },
            .{ "GIT_COMMITTER_EMAIL", "gasho@localhost" },
        };
        const all = try std.mem.concat(c.g.arena, []const u8, &.{ &quiet, args });
        return c.g.with(c.top, all, files_timeout_ms, &env, stdin) catch |e| {
            if (e != error.Failed) return e;
            return fail(c.why, try c.g.message());
        };
    }
};

/// Makes the folder `scratch` (0700) and copies the index `from` into it, if there is one, with its time: git takes a
/// file changed since that for one that may differ, and by a later one would miss a change made just after the index was
/// written.
fn copyIndex(io: Io, scratch: []const u8, from_path: []const u8, to_path: []const u8) !void {
    try Dir.cwd().createDir(io, scratch, .fromMode(0o700));
    const from = Dir.cwd().openFile(io, from_path, .{}) catch |e| switch (e) {
        error.FileNotFound => return,
        else => return e,
    };
    defer from.close(io);
    const to = try Dir.cwd().createFile(io, to_path, .{});
    defer to.close(io);
    var buffer: [16 * 1024]u8 = undefined;
    var reader = from.reader(io, &.{});
    var writer = to.writer(io, &buffer);
    _ = try writer.interface.sendFileAll(&reader, .unlimited);
    try writer.interface.flush();
    const st = try from.stat(io);
    try to.setTimestamps(io, .{ .modify_timestamp = .{ .new = st.mtime } });
}

/// What was done in a subtask's worktree, in short: the first of each, and how many there are.
pub const Changes = struct {
    /// None when no branch is checked out.
    branch: ?[]const u8,
    /// `git log --oneline`, the latest first.
    commits: []const []const u8,
    /// `git diff --stat` from the start to the files as they are now.
    diff_stat: []const []const u8,
    /// `git status --porcelain`: what is not committed.
    uncommitted: []const []const u8,

    pub fn toJson(c: Changes, arena: Allocator) Allocator.Error!json.Value {
        return json.from(arena, .{ .branch = c.branch, .commits = c.commits, .diffStat = c.diff_stat, .uncommitted = c.uncommitted });
    }
};

/// How many lines of each of Changes are given.
const changes_shown: usize = 30;
const changes_timeout_ms: i64 = 8_000;

const Asked = struct {
    g: Git,
    top: []const u8,
    args: []const []const u8,
    result: util.Error![]const u8 = error.Failed,

    fn run(_: void, a: *Asked) void {
        a.result = a.g.run(a.top, a.args, changes_timeout_ms);
    }

    /// The lines it said, the first changes_shown of them.
    fn lines(a: *Asked, why: *[]const u8) Error![]const []const u8 {
        const out = a.result catch |e| {
            if (e != error.Failed) return e;
            return failFmt(a.g.arena, why, "変更を読めませんでした：{s}", .{try a.g.message()});
        };
        var all = try linesOf(a.g.arena, out);
        // The last line of a diffstat is its total.
        const total = all.pop();
        if (all.items.len > changes_shown) {
            const over = all.items.len - changes_shown;
            all.shrinkRetainingCapacity(changes_shown);
            try all.append(a.g.arena, try std.fmt.allocPrint(a.g.arena, "… ほか {d} 行", .{over}));
        }
        if (total) |last| try all.append(a.g.arena, last);
        return all.items;
    }
};

/// What was changed in the worktree `top` since its commit `base`. No program that the repository's settings name to
/// watch the files or to compare them is run.
pub fn changesSince(arena: Allocator, io: Io, top: []const u8, base: []const u8, why: *[]const u8) Error!Changes {
    const quiet = [_][]const u8{ "-c", "core.fsmonitor=false", "-c", "core.quotePath=false" };
    const since = try std.fmt.allocPrint(arena, "{s}..HEAD", .{base});
    var branch: Asked = .{ .g = .{ .arena = arena, .io = io }, .top = top, .args = &.{ "symbolic-ref", "--quiet", "--short", "HEAD" } };
    var log: Asked = .{ .g = .{ .arena = arena, .io = io }, .top = top, .args = try std.mem.concat(arena, []const u8, &.{ &quiet, &.{ "log", "--oneline", "--no-decorate", since } }) };
    var diff: Asked = .{ .g = .{ .arena = arena, .io = io }, .top = top, .args = try std.mem.concat(arena, []const u8, &.{ &quiet, &.{ "diff", "--stat=100", "--no-color", "--no-ext-diff", "--no-textconv", "--ignore-submodules=all", base } }) };
    var status: Asked = .{ .g = .{ .arena = arena, .io = io }, .top = top, .args = try std.mem.concat(arena, []const u8, &.{ &quiet, &.{ "status", "--porcelain", "--ignore-submodules=all" } }) };
    const all = [_]*Asked{ &branch, &log, &diff, &status };
    try common.forEach(io, &all, {}, Asked.run);
    return .{
        .branch = if (branch.result) |b| common.trim(b) else |_| null,
        .commits = try log.lines(why),
        .diff_stat = try diff.lines(why),
        .uncommitted = try status.lines(why),
    };
}

/// Removes the worktree (`git worktree remove`; with `force`, also with changes, and when locked), then, with
/// `delete_branch`, its branch (`git branch -D`: a branch merged by squashing is not merged as git sees it). A branch
/// that cannot be deleted leaves a warning (returned): the worktree is gone by then.
pub fn removeWorktree(arena: Allocator, io: Io, w: Removable, force: bool, delete_branch: bool, why: *[]const u8) Error!?[]const u8 {
    var g: Git = .{ .arena = arena, .io = io };
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(arena, &.{ "worktree", "remove" });
    if (force) try args.appendSlice(arena, &.{ "--force", "--force" });
    try args.append(arena, w.path);
    _ = g.run(w.repo, args.items, files_timeout_ms) catch |e| {
        if (e != error.Failed) return e;
        return failFmt(arena, why, "git worktree remove が失敗しました：{s}", .{try g.message()});
    };
    const branch = w.branch orelse return null;
    if (!delete_branch) return null;
    _ = g.run(w.repo, &.{ "branch", "-D", branch }, quick_ms) catch |e| {
        if (e != error.Failed) return e;
        return try std.fmt.allocPrint(arena, "worktree は削除しましたが、ブランチ {s} は削除できませんでした：{s}", .{ branch, try g.message() });
    };
    return null;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

// 4rtofl/Gasho.Daemon#500
test "a worktree is added beside the repository on a branch of its own without running the repositorys hooks" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    const head = try r.env.git(r.repo, &.{ "rev-parse", "HEAD" });
    try util.writeProgram(io, try r.env.path("repo/.git/hooks/post-checkout"), "#!/bin/sh\ntouch ran-the-hook\n");
    // Not committed: it stays behind.
    try r.env.file("repo/draft.txt", "x");
    const w = try addWorktree(a, io, r.repo, "fix-1", null, &why);
    const folder = try r.env.path("repo-worktrees");
    // As PathBuf::join with git's empty prefix.
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s}/fix-1/", .{folder}), w.cwd);
    try testing.expectEqualStrings(head, w.base);
    try testing.expectEqualStrings("fix-1", w.worktree.branch.?);
    try testing.expectEqualStrings("fix-1", try r.env.git(w.cwd, &.{ "rev-parse", "--abbrev-ref", "HEAD" }));
    try testing.expectEqualStrings("", try r.env.git(w.cwd, &.{ "status", "--porcelain" }));
    try testing.expect(!try r.env.exists(try std.fs.path.join(a, &.{ w.cwd, "ran-the-hook" })));
    // Its name taken: nothing is made.
    try testing.expectError(error.Failed, addWorktree(a, io, r.repo, "fix-1", null, &why));

    // From a folder in a worktree there: beside it, in the same folder of the commit checked out there.
    const inner = try std.fs.path.join(a, &.{ w.cwd, "crates/a" });
    try r.env.dir(inner);
    try r.env.file(try std.fs.path.join(a, &.{ inner, "a.txt" }), "a");
    const base = try r.env.commit(w.cwd, "inner");
    const v = try addWorktree(a, io, inner, "fix-2", null, &why);
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s}/fix-2/crates/a/", .{folder}), v.cwd);
    try testing.expectEqualStrings(base, v.base);
    try testing.expect(try r.env.exists(try std.fs.path.join(a, &.{ v.cwd, "a.txt" })));

    for ([_]Added{ v, w }) |x| {
        try testing.expectEqual(@as(?[]const u8, null), try removeWorktree(a, io, x.worktree, true, true, &why));
        try testing.expect(!try r.env.exists(x.worktree.path));
    }
    for (try r.branches()) |b| try testing.expect(!std.mem.startsWith(u8, b, "fix-"));
    try testing.expectError(error.Failed, addWorktree(a, io, r.dir, "fix-3", null, &why));
    try t.expectContains(why, "git のリポジトリではない");
}

test "what was changed in a worktree since it was made is told in short" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    const w = try addWorktree(a, io, r.repo, "fix-1", null, &why);
    const none = try changesSince(a, io, w.cwd, w.base, &why);
    try testing.expectEqualStrings("fix-1", none.branch.?);
    try testing.expect(none.commits.len == 0 and none.diff_stat.len == 0 and none.uncommitted.len == 0);

    for (0..39) |i| try r.env.file(try std.fmt.allocPrint(a, "{s}/画面{d:0>2}.txt", .{ w.cwd, i }), "x\n");
    _ = try r.env.commit(w.cwd, "many");
    try r.env.file(try std.fs.path.join(a, &.{ w.cwd, "画面00.txt" }), "y\n");
    try r.env.file(try std.fs.path.join(a, &.{ w.cwd, "new.txt" }), "n\n");
    const c = try changesSince(a, io, w.cwd, w.base, &why);
    try testing.expectEqual(@as(usize, 1), c.commits.len);
    // The first of them, how many more there are, and the total.
    try testing.expectEqual(changes_shown + 2, c.diff_stat.len);
    try t.expectContains(c.diff_stat[1], "画面00.txt");
    try testing.expectEqualStrings("… ほか 10 行", c.diff_stat[changes_shown]);
    try t.expectContains(c.diff_stat[changes_shown + 1], "40 files changed");
    try t.expectStrings(&.{ " M 画面00.txt", "?? new.txt" }, c.uncommitted);
}

test "the uncommitted changes of a worktree are carried as a commit" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    const head = try r.env.git(r.wip, &.{ "rev-parse", "HEAD" });
    try testing.expectEqualStrings(head, (try carryUncommitted(a, io, r.wip, &why)).commit);
    try r.env.file("repo-wip/first.txt", "changed");
    try r.env.file("repo-wip/new.txt", "untracked");
    _ = try r.env.git(r.wip, &.{ "init", "-q", "inside" });
    const carried = try carryUncommitted(a, io, r.wip, &why);
    try testing.expectEqualStrings("changed", try r.env.git(r.wip, &.{ "show", try std.fmt.allocPrint(a, "{s}:first.txt", .{carried.commit}) }));
    try testing.expectEqualStrings("untracked", try r.env.git(r.wip, &.{ "show", try std.fmt.allocPrint(a, "{s}:new.txt", .{carried.commit}) }));
    try t.expectStrings(&.{"?? inside/"}, carried.left);
    // The files and the index there stay as they are.
    try t.expectStrings(&.{ " M first.txt", "?? inside/", "?? new.txt" }, try uncommittedChanges(a, io, r.wip, &why));
}

test "only a worktree that git lists other than the main one may be removed" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    try testing.expectEqualDeep(Removable{ .path = r.done, .repo = r.repo, .branch = "feat/done" }, try removableWorktree(a, io, r.done, &why));
    try r.env.dir("repo-done/sub");
    try r.env.dir("plain");
    for ([_][2][]const u8{
        .{ r.repo, "main の worktree" },
        .{ try r.env.path("repo-done/sub"), "worktree の中のフォルダー" },
        .{ try r.env.path("plain"), "git のリポジトリではありません" },
        .{ try r.env.path("nothing"), "フォルダーがありません" },
        .{ "relative", "絶対パス" },
    }) |c| {
        try testing.expectError(error.Failed, removableWorktree(a, io, c[0], &why));
        try t.expectContains(why, c[1]);
    }
    // Another repository's clone is its own main worktree.
    _ = try r.env.git(r.dir, &.{ "clone", "-q", r.remote, try r.env.path("other") });
    try testing.expectError(error.Failed, removableWorktree(a, io, try r.env.path("other"), &why));
    try t.expectContains(why, "main の worktree");
}

test "the main worktree of a submodule may not be removed and the ones beside it may" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    _ = try r.env.git(r.repo, &.{ "-c", "protocol.file.allow=always", "submodule", "add", r.remote, "sub" });
    const sub = try r.env.path("repo/sub");
    const linked = try r.env.path("sub-wt");
    _ = try r.env.git(sub, &.{ "worktree", "add", "-b", "feat/sub", linked });
    for ([_][]const u8{ sub, r.repo }) |main| {
        try testing.expectError(error.Failed, removableWorktree(a, io, main, &why));
        try t.expectContains(why, "main の worktree");
        try t.expectContains(why, "削除できません");
    }
    try testing.expectEqualStrings("feat/sub", (try removableWorktree(a, io, linked, &why)).branch.?);
}

/// `git clone --bare` of the remote, whose branches it has as its own (main and feat/done), with no worktree.
fn bareClone(r: *t.Repo) ![]const u8 {
    const bare = try r.env.path("bare.git");
    _ = try r.env.git(r.dir, &.{ "clone", "-q", "--bare", r.remote, bare });
    return bare;
}

test "every worktree of a bare repository is removed the last one too" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    const bare = try bareClone(&r);
    const tops = [_][2][]const u8{ .{ try r.env.path("one"), "one" }, .{ try r.env.path("two"), "two" } };
    for (tops) |x| _ = try r.env.git(bare, &.{ "worktree", "add", "-b", x[1], x[0] });
    for (tops) |x| {
        const w = try removableWorktree(a, io, x[0], &why);
        try testing.expectEqualDeep(Removable{ .path = x[0], .repo = bare, .branch = x[1] }, w);
        try testing.expectEqual(@as(?[]const u8, null), try changesProblem(a, try worktreeChanges(a, io, x[0], &.{}, &why)));
        try testing.expectEqual(@as(?[]const u8, null), try removeWorktree(a, io, w, false, false, &why));
        try testing.expect(!try r.env.exists(x[0]));
    }
}

fn unpushedOf(r: *t.Repo, dir: []const u8, pushed: []const []const u8) !p.Int {
    var why: []const u8 = "";
    return (try worktreeChanges(r.env.arena.allocator(), r.env.io, dir, pushed, &why)).unpushed;
}

test "in a bare clone the commits no other branch has are not pushed" {
    var r = try t.Repo.init();
    defer r.deinit();
    const bare = try bareClone(&r);
    const one = try r.env.path("one");
    const detached = try r.env.path("detached");
    _ = try r.env.git(bare, &.{ "worktree", "add", "-b", "one", one });
    _ = try r.env.git(bare, &.{ "worktree", "add", "--detach", detached, "main" });
    // git's short name of the branch is then "heads/one".
    _ = try r.env.git(bare, &.{ "tag", "one" });
    // core.bare is then no longer in the config its worktrees read.
    _ = try r.env.git(one, &.{ "sparse-checkout", "set", "--no-cone", "/*" });
    for ([_][2][]const u8{ .{ one, "on one" }, .{ detached, "on no branch" } }) |x| {
        try testing.expectEqual(@as(p.Int, 0), try unpushedOf(&r, x[0], &.{}));
        _ = try r.env.commit(x[0], x[1]);
        try testing.expectEqual(@as(p.Int, 1), try unpushedOf(&r, x[0], &.{}));
    }
    // Once it has the remote's branches, those tell what is pushed, as in any other repository.
    _ = try r.env.git(bare, &.{ "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*" });
    _ = try r.env.git(bare, &.{ "fetch", "-q" });
    _ = try r.env.git(bare, &.{ "branch", "copy", "refs/heads/one" });
    try testing.expectEqual(@as(p.Int, 1), try unpushedOf(&r, one, &.{}));
}

test "a worktree with a folder named head is removed" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    // On macOS "head" is the same name; elsewhere only "HEAD" is what git takes for the revision.
    try r.env.dir("repo-done/HEAD");
    try testing.expectEqualDeep(p.WorktreeChanges{ .uncommitted = 0, .unpushed = 0 }, try worktreeChanges(a, io, r.done, &.{}, &why));
    const w = try removableWorktree(a, io, r.done, &why);
    try testing.expectEqual(@as(?[]const u8, null), try removeWorktree(a, io, w, false, false, &why));
    try testing.expect(!try r.env.exists(r.done));
}

test "a pushed worktree is removed with its branch and without delete branch the branch stays" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    try testing.expectEqualDeep(p.WorktreeChanges{ .uncommitted = 0, .unpushed = 0 }, try worktreeChanges(a, io, r.done, &.{}, &why));
    var w = try removableWorktree(a, io, r.done, &why);
    try testing.expectEqual(@as(?[]const u8, null), try removeWorktree(a, io, w, false, true, &why));
    try testing.expect(!try r.env.exists(r.done));
    try t.expectStrings(&.{ "feat/wip", "main" }, try r.branches());
    try testing.expect(std.mem.find(u8, try r.env.git(r.repo, &.{ "worktree", "list" }), "repo-done") == null);
    w = try removableWorktree(a, io, r.wip, &why);
    _ = try removeWorktree(a, io, w, false, false, &why);
    try testing.expect(!try r.env.exists(r.wip));
    try t.expectStrings(&.{ "feat/wip", "main" }, try r.branches());
}

test "uncommitted changes and unpushed commits are counted and git refuses them without force" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    _ = try r.env.commit(r.wip, "local one");
    _ = try r.env.commit(r.wip, "local two");
    try r.env.file("repo-wip/first.txt", "changed");
    try r.env.file("repo-wip/new.txt", "untracked");
    // Ignored files are not changes that would be lost.
    try r.env.file("repo-wip/.gitignore", "build/\n");
    try r.env.file("repo-wip/build/out.js", "x");
    const changes = try worktreeChanges(a, io, r.wip, &.{}, &why);
    try testing.expectEqualDeep(p.WorktreeChanges{ .uncommitted = 3, .unpushed = 2 }, changes);
    try t.expectContains((try changesProblem(a, changes)).?, "未コミットの変更が 3 件、push していない commit が 2 件");
    try testing.expectEqual(@as(?[]const u8, null), try changesProblem(a, .{ .uncommitted = 0, .unpushed = 0 }));
    const w = try removableWorktree(a, io, r.wip, &why);
    try testing.expectError(error.Failed, removeWorktree(a, io, w, false, false, &why));
    try t.expectContains(why, "git worktree remove が失敗しました");
    try testing.expect(try r.env.exists(r.wip));
    // force removes it with the changes, and -D deletes the branch git sees as not merged.
    try testing.expectEqual(@as(?[]const u8, null), try removeWorktree(a, io, w, true, true, &why));
    try testing.expect(!try r.env.exists(r.wip));
    try t.expectStrings(&.{ "feat/done", "main" }, try r.branches());
}

test "commits given as pushed count as pushed" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const first = try r.env.commit(r.wip, "pr one");
    const head = try r.env.commit(r.wip, "pr two");
    try testing.expectEqual(@as(p.Int, 2), try unpushedOf(&r, r.wip, &.{}));
    // The head of the pull request, and those before it; abbreviated SHAs too.
    try testing.expectEqual(@as(p.Int, 0), try unpushedOf(&r, r.wip, &.{head}));
    try testing.expectEqual(@as(p.Int, 0), try unpushedOf(&r, r.wip, &.{try a.dupe(u8, head[0..10])}));
    try testing.expectEqual(@as(p.Int, 1), try unpushedOf(&r, r.wip, &.{first}));
    // A commit after the pull request's head is still not pushed.
    _ = try r.env.commit(r.wip, "after merge");
    try testing.expectEqual(@as(p.Int, 1), try unpushedOf(&r, r.wip, &.{head}));
    // A SHA this clone does not have, or that is no SHA, is ignored.
    const fake = comptime t.repeat("f", 40);
    try testing.expectEqual(@as(p.Int, 3), try unpushedOf(&r, r.wip, &.{ fake, "--all" }));
}

test "a branch that cannot be deleted leaves a warning with the worktree gone" {
    var r = try t.Repo.init();
    defer r.deinit();
    const a = r.env.arena.allocator();
    const io = r.env.io;
    var why: []const u8 = "";
    var w = try removableWorktree(a, io, r.done, &why);
    // git keeps a branch checked out in another worktree (main is, in the repository's folder).
    w.branch = "main";
    const warning = (try removeWorktree(a, io, w, false, true, &why)).?;
    try t.expectContains(warning, "worktree は削除しましたが、ブランチ main は削除できませんでした");
    try testing.expect(!try r.env.exists(r.done));
    try t.expectStrings(&.{ "feat/done", "feat/wip", "main" }, try r.branches());
}
