// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The branches and the history of a session's repository, for the git graph of the Gasho screen (git_graph.rs). What
//! is returned lives in the arena given.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const proto_int = @import("../proto/int.zig");
const common = @import("common.zig");
const gitmod = @import("git.zig");

/// Commits sent per graph, newest first.
pub const graph_limit: usize = 300;
const ref_format = "%(refname)%00%(objectname)%00%(*objectname)%00%(upstream:short)%00%(upstream:track,nobracket)";
const log_format = "%H%x00%P%x00%an%x00%at%x00%s";

pub const Track = struct { ahead: ?p.Int = null, behind: ?p.Int = null, gone: ?bool = null };

/// `%(upstream:track,nobracket)`: "ahead 2, behind 1", "ahead 2", "gone" or "".
pub fn parseTrack(track: []const u8) Track {
    if (std.mem.eql(u8, common.trim(track), "gone")) return .{ .gone = true };
    return .{ .ahead = count(track, "ahead "), .behind = count(track, "behind ") };
}

fn count(track: []const u8, word: []const u8) ?p.Int {
    const at = (std.mem.find(u8, track, word) orelse return null) + word.len;
    var end = at;
    while (end < track.len and std.ascii.isDigit(track[end])) end += 1;
    // Number("…") of digits: big ones lose precision, as there.
    const n = std.fmt.parseFloat(f64, track[at..end]) catch return null;
    return proto_int.fromF64(n);
}

pub const Tips = std.StringHashMapUnmanaged(std.ArrayList(p.GitRef));
pub const Refs = struct { branches: []const p.GitBranch, tips: Tips };

/// Branches, and the branches and tags that point at each commit, from `git for-each-ref --format=ref_format`.
pub fn parseRefs(arena: Allocator, out: []const u8) Allocator.Error!Refs {
    var branches: std.ArrayList(p.GitBranch) = .empty;
    var tips: Tips = .empty;
    var lines = std.mem.splitScalar(u8, out, '\n');
    while (lines.next()) |line| {
        var f = std.mem.splitScalar(u8, line, 0);
        const refname = f.next() orelse "";
        const hash = f.next() orelse "";
        const peeled = f.next() orelse "";
        const upstream = f.next() orelse "";
        const track = f.next() orelse "";
        if (hash.len == 0) continue;
        if (std.mem.cutPrefix(u8, refname, "refs/heads/")) |name| {
            const tr = parseTrack(track);
            try branches.append(arena, .{
                .name = name,
                .remote = false,
                .hash = hash,
                .upstream = if (upstream.len == 0) null else upstream,
                .ahead = tr.ahead,
                .behind = tr.behind,
                .upstream_gone = tr.gone,
            });
            try tip(arena, &tips, hash, name, .local);
        } else if (std.mem.cutPrefix(u8, refname, "refs/remotes/")) |name| {
            // origin/HEAD only names the default branch.
            if (std.mem.endsWith(u8, name, "/HEAD")) continue;
            try branches.append(arena, .{ .name = name, .remote = true, .hash = hash });
            try tip(arena, &tips, hash, name, .remote);
        } else if (std.mem.cutPrefix(u8, refname, "refs/tags/")) |name| {
            // An annotated tag points at a tag object; the commit is the peeled object.
            try tip(arena, &tips, if (peeled.len == 0) hash else peeled, name, .tag);
        }
    }
    return .{ .branches = branches.items, .tips = tips };
}

fn tip(arena: Allocator, tips: *Tips, hash: []const u8, name: []const u8, kind: p.GitRefKind) Allocator.Error!void {
    const got = try tips.getOrPut(arena, hash);
    if (!got.found_existing) got.value_ptr.* = .empty;
    try got.value_ptr.append(arena, .{ .name = name, .kind = kind });
}

fn isHash(h: []const u8) bool {
    if (h.len < 40 or h.len > 64) return false;
    for (h) |b| if (!std.ascii.isDigit(b) and !(b >= 'a' and b <= 'f')) return false;
    return true;
}

/// Commits from `git log --format=log_format`. Subjects and names cannot contain newlines.
pub fn parseLog(arena: Allocator, out: []const u8, tips: *const Tips) Allocator.Error![]p.GitCommit {
    var commits: std.ArrayList(p.GitCommit) = .empty;
    var lines = std.mem.splitScalar(u8, out, '\n');
    while (lines.next()) |line| {
        var f = std.mem.splitScalar(u8, line, 0);
        const hash = f.next() orelse "";
        const parents_text = f.next() orelse "";
        const author = f.next() orelse "";
        const at = common.trim(f.next() orelse "0");
        const subject = f.next() orelse "";
        if (!isHash(hash)) continue;
        // Number(at) * 1000: an empty field is 0.
        const secs: ?f64 = if (at.len == 0) 0 else std.fmt.parseFloat(f64, at) catch null;
        var parents: std.ArrayList([]const u8) = .empty;
        if (parents_text.len != 0) {
            var it = std.mem.splitScalar(u8, parents_text, ' ');
            while (it.next()) |x| try parents.append(arena, x);
        }
        try commits.append(arena, .{
            .hash = hash,
            .parents = parents.items,
            .subject = subject,
            .author = author,
            .at = if (secs) |s| proto_int.fromF64(s * 1000.0) orelse 0 else 0,
            .refs = if (tips.get(hash)) |l| l.items else &.{},
        });
    }
    return commits.items;
}

/// Counts from `git status --porcelain=v2`: staged and unstaged changes, untracked files.
pub fn parseStatus(out: []const u8) p.GitGraphChanges {
    var c: p.GitGraphChanges = .{ .staged = 0, .unstaged = 0, .untracked = 0 };
    var lines = std.mem.splitScalar(u8, out, '\n');
    while (lines.next()) |line| {
        if (std.mem.startsWith(u8, line, "? ")) {
            c.untracked += 1;
        } else if (line.len >= 2 and (line[0] == '1' or line[0] == '2' or line[0] == 'u') and line[1] == ' ') {
            if (line.len <= 2 or line[2] != '.') c.staged += 1;
            if (line.len <= 3 or line[3] != '.') c.unstaged += 1;
        }
    }
    return c;
}

const Query = struct {
    arena: Allocator,
    io: Io,
    cwd: []const u8,
    args: []const []const u8,
    failure: util.RunError = .{},
    result: util.Error![]const u8 = error.Failed,

    fn run(_: void, q: *Query) void {
        q.result = gitmod.git(q.arena, q.io, q.cwd, q.args, &q.failure);
    }

    fn trimmed(q: *const Query) ?[]const u8 {
        const s = common.trim(q.result catch return null);
        return if (s.len == 0) null else s;
    }
};

/// The branches and the latest graph_limit commits of every branch, for the repository that contains `cwd`.
pub fn readGitGraph(arena: Allocator, io: Io, cwd: []const u8, failure: *util.RunError) util.Error!p.GitGraph {
    const root = common.trim(try gitmod.git(arena, io, cwd, &.{ "rev-parse", "--show-toplevel" }, failure));
    var head: Query = .{ .arena = arena, .io = io, .cwd = cwd, .args = &.{ "symbolic-ref", "--quiet", "--short", "HEAD" } };
    var head_hash: Query = .{ .arena = arena, .io = io, .cwd = cwd, .args = &.{ "rev-parse", "--verify", "--quiet", "HEAD" } };
    var refs: Query = .{ .arena = arena, .io = io, .cwd = cwd, .args = &.{ "for-each-ref", "--format=" ++ ref_format, "refs/heads", "refs/remotes", "refs/tags" } };
    var changes: Query = .{ .arena = arena, .io = io, .cwd = cwd, .args = &.{ "status", "--porcelain=v2" } };
    const queries = [_]*Query{ &head, &head_hash, &refs, &changes };
    try common.forEach(io, &queries, {}, Query.run);
    const listed = refs.result catch |e| {
        failure.* = refs.failure;
        return e;
    };
    const parsed = try parseRefs(arena, listed);
    const head_at = head_hash.trimmed();
    var commits: []const p.GitCommit = &.{};
    if (head_at != null or parsed.branches.len != 0) {
        var args: std.ArrayList([]const u8) = .empty;
        try args.appendSlice(arena, &.{ "log", "--topo-order", std.fmt.comptimePrint("--max-count={d}", .{graph_limit + 1}), "--format=" ++ log_format });
        if (head_at != null) try args.append(arena, "HEAD");
        // Without "--" git refuses "HEAD" in a folder that has something of that name.
        try args.appendSlice(arena, &.{ "--branches", "--remotes", "--" });
        commits = try parseLog(arena, try gitmod.git(arena, io, cwd, args.items, failure), &parsed.tips);
    }
    return .{
        .root = root,
        .head = head.trimmed(),
        .head_hash = head_at,
        .branches = parsed.branches,
        .commits = commits[0..@min(commits.len, graph_limit)],
        .truncated = commits.len > graph_limit,
        .changes = if (changes.result) |s| parseStatus(s) else |_| null,
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

test "tracks" {
    try testing.expectEqualDeep(Track{ .ahead = 2, .behind = 1 }, parseTrack("ahead 2, behind 1"));
    try testing.expectEqualDeep(Track{ .behind = 3 }, parseTrack("behind 3"));
    try testing.expectEqualDeep(Track{ .gone = true }, parseTrack("gone"));
    try testing.expectEqualDeep(Track{}, parseTrack(""));
}

const h1 = t.repeat("a", 40);
const h2 = t.repeat("b", 40);

test "refs and log" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const tag = comptime t.repeat("c", 40);
    const out = "refs/heads/main\x00" ++ h1 ++ "\x00\x00origin/main\x00ahead 1\nrefs/remotes/origin/HEAD\x00" ++ h1 ++
        "\x00\x00\x00\nrefs/remotes/origin/main\x00" ++ h2 ++ "\x00\x00\x00\nrefs/tags/v1\x00" ++ tag ++ "\x00" ++ h2 ++ "\x00\x00\n";
    const refs = try parseRefs(a, out);
    try testing.expectEqual(@as(usize, 2), refs.branches.len);
    try testing.expectEqualStrings("origin/main", refs.branches[0].upstream.?);
    try testing.expectEqual(@as(?p.Int, 1), refs.branches[0].ahead);
    try testing.expect(refs.branches[1].remote);
    const at_h2 = refs.tips.get(h2).?.items;
    try testing.expectEqualStrings("origin/main", at_h2[0].name);
    try testing.expectEqual(p.GitRefKind.remote, at_h2[0].kind);
    try testing.expectEqualStrings("v1", at_h2[1].name);
    try testing.expectEqual(p.GitRefKind.tag, at_h2[1].kind);
    const log = h1 ++ "\x00" ++ h2 ++ "\x00Ann\x001700000000\x00Fix: a\n" ++ h2 ++ "\x00\x00Bob\x001600000000\x00Start\nnot a commit\n";
    const commits = try parseLog(a, log, &refs.tips);
    try testing.expectEqual(@as(usize, 2), commits.len);
    try testing.expectEqualStrings(h2, commits[0].parents[0]);
    try testing.expectEqual(@as(p.Int, 1_700_000_000_000), commits[0].at);
    try testing.expectEqual(@as(usize, 0), commits[1].parents.len);
    try testing.expectEqual(@as(usize, 2), commits[1].refs.len);
}

test "status counts" {
    const out = "1 .M N... 100644 100644 100644 a b f\n1 M. N... x\n2 RM N... y\n? new\nu UU N... z\n# branch.oid x\n";
    try testing.expectEqualDeep(p.GitGraphChanges{ .staged = 3, .unstaged = 3, .untracked = 1 }, parseStatus(out));
}

// git.test.ts:74
test "parse log and parse status read gits machine readable output" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const none: Tips = .empty;
    const log = h1 ++ "\x00" ++ h2 ++ "\x00Ama\x001700000000\x00マージする\n" ++ h2 ++ "\x00\x00Ama\x001600000000\x00最初\n";
    const commits = try parseLog(arena.allocator(), log, &none);
    try testing.expectEqual(@as(usize, 2), commits.len);
    try testing.expectEqualStrings(h1, commits[0].hash);
    try testing.expectEqualStrings(h2, commits[0].parents[0]);
    try testing.expectEqualStrings("マージする", commits[0].subject);
    try testing.expectEqual(@as(p.Int, 1_700_000_000_000), commits[0].at);
    try testing.expectEqualStrings(h2, commits[1].hash);
    try testing.expectEqualStrings("最初", commits[1].subject);
    try testing.expectEqual(@as(p.Int, 1_600_000_000_000), commits[1].at);
    const status = "# branch.oid x\n1 M. N... 100644 100644 100644 x y a.ts\n1 .M N... 100644 100644 100644 x y b.ts\n1 MM N... x\n? new.txt\n";
    try testing.expectEqualDeep(p.GitGraphChanges{ .staged = 2, .unstaged = 2, .untracked = 1 }, parseStatus(status));
}

test "graph of a repository" {
    var env = try t.Env.init("gasho-graph-");
    defer env.deinit();
    const a = env.arena.allocator();
    const d = env.root;
    const who = [_][]const u8{ "-c", "user.name=T", "-c", "user.email=t@example.com" };
    _ = try env.git(d, &.{ "init", "-q", "-b", "main" });
    try env.file("a", "1");
    _ = try env.git(d, &.{ "add", "a" });
    _ = try env.git(d, &(who ++ .{ "commit", "-q", "-m", "one" }));
    _ = try env.git(d, &(who ++ .{ "tag", "-a", "v1", "-m", "v1" }));
    try env.file("b", "2");
    var failure: util.RunError = .{};
    const g = try readGitGraph(a, env.io, d, &failure);
    try testing.expectEqualStrings("main", g.head.?);
    try testing.expectEqual(@as(usize, 1), g.commits.len);
    try testing.expectEqualStrings("one", g.commits[0].subject);
    try testing.expectEqualStrings("main", g.commits[0].refs[0].name);
    try testing.expectEqualStrings("v1", g.commits[0].refs[1].name);
    try testing.expectEqual(@as(p.Int, 1), g.changes.?.untracked);
    try testing.expect(!g.truncated);
    // A folder named as the revision ("head" too, on macOS) does not keep the commits from being read.
    try env.dir("HEAD");
    try testing.expectEqualDeep(g.commits, (try readGitGraph(a, env.io, d, &failure)).commits);
    var outside = try t.Env.init("gasho-graph-");
    defer outside.deinit();
    try testing.expectError(error.Failed, readGitGraph(a, env.io, outside.root, &failure));
    try testing.expect(std.ascii.findIgnoreCase(failure.stderr, "not a git repository") != null);
}
