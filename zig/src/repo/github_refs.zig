// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The issues and pull requests that the cards of a reply's numbers show (github.refs; github_refs.rs), read with the
//! working server's GitHub CLI (`gh api graphql`, with gh's own login) in one query. GitHub's API allows only so much an
//! hour (GraphQL 5000 points), and a card is opened again and again: what was read of a number is kept 60 s, a number
//! asked while it is read waits for that read, and once GitHub says its limit was reached it is not asked for a minute.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");
const github = @import("github.zig");
const folders = @import("folders.zig");

/// How many numbers one github.refs asks at most.
pub const max_refs: usize = 20;
/// How long what was read of a number is kept (ms).
const keep_ms: i64 = 60_000;
/// How long GitHub is not asked once it said its limit was reached (ms).
const limited_ms: i64 = 60_000;
/// gh's time for one query: the Gasho server waits about 15 s for the answer.
const timeout_ms: i64 = 10_000;
const buffer_bytes: usize = 4 * 1024 * 1024;

const rate_limited = "GitHub の API の上限に当たりました。しばらくしてから、もう一度開いてください。";
const logged_out = "この working server の GitHub CLI（gh）のログインが切れています。working server で gh auth login を実行してください。";

/// What a card shows of an issue or a pull request. `state` has an alias for each: GraphQL refuses one name of two enum
/// types (IssueState, PullRequestState) in the same selection.
const fragment = "fragment Ref on IssueOrPullRequest { __typename " ++
    "... on Issue { title url issueState: state stateReason createdAt closedAt " ++
    "author { __typename login avatarUrl(size: 64) } labels(first: 20) { nodes { name } } comments { totalCount } " ++
    "subIssuesSummary { total completed } } " ++
    "... on PullRequest { title url prState: state isDraft createdAt closedAt mergedAt " ++
    "author { __typename login avatarUrl(size: 64) } labels(first: 20) { nodes { name } } comments { totalCount } " ++
    "additions deletions changedFiles headRefName baseRefName " ++
    "commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 1) { totalCount " ++
    "checkRunCountsByState { state count } statusContextCountsByState { state count } } } } } } } }";

/// Why GitHub could not be read: githubError, and the error for the person.
pub const Failed = struct {
    kind: p.GitHubRefsError = .failed,
    message: []const u8 = "",
};

/// A number of a repository, its owner and name in lower case (GitHub does not tell them by case).
const Key = struct {
    owner: []const u8,
    repo: []const u8,
    number: i64,
};

/// The key as one text, for the maps.
fn keyText(arena: Allocator, k: Key) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{d}:{s}{d}:{s}#{d}", .{ k.owner.len, k.owner, k.repo.len, k.repo, k.number });
}

var owner_re: common.Regex = .{ .pattern = "^[A-Za-z0-9][A-Za-z0-9_-]{0,38}$" };
var repo_re: common.Regex = .{ .pattern = "^[A-Za-z0-9._-]{1,100}$" };

/// Whether GitHub may have this number: an owner's name and a repository's name as GitHub makes them, and a number from
/// 1. One that cannot is null without asking.
fn mayBe(r: p.GitHubRefKey) bool {
    return r.number >= 1 and owner_re.isMatch(r.owner) and repo_re.isMatch(r.repo) and
        !std.mem.eql(u8, r.repo, ".") and !std.mem.eql(u8, r.repo, "..");
}

/// One query of gh that several may wait for. Refcounted: each of its numbers in the map of what runs, the task, and
/// each that waits.
const Batch = struct {
    arena: std.heap.ArenaAllocator,
    refs: std.atomic.Value(u32) = .init(1),
    done: Io.Event = .unset,
    gh: []const u8 = "",
    keys: []const Key = &.{},
    texts: []const []const u8 = &.{},
    /// What was read of `keys`, or why nothing was.
    items: []const ?p.GitHubRefItem = &.{},
    failed: ?Failed = .{ .message = "GitHub から取れませんでした：canceled" },

    fn release(b: *Batch) void {
        if (b.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = b.arena.child_allocator;
        b.arena.deinit();
        gpa.destroy(b);
    }
};

const Stored = struct { arena: std.heap.ArenaAllocator, at: i64, item: ?p.GitHubRefItem };

/// Reads GitHub's issues and pull requests for github.refs, keeping what was read.
pub const Reader = struct {
    gpa: Allocator,
    io: Io,
    clock: github.Clock,
    mutex: Io.Mutex = .init,
    /// What was read of each number, and when (ms). The keys are owned.
    stored: std.StringHashMapUnmanaged(Stored) = .empty,
    /// The numbers being read, with the read. The keys live in the batch.
    running: std.StringHashMapUnmanaged(*Batch) = .empty,
    /// Until when GitHub is not asked (ms): it said its limit was reached.
    limited_until: i64 = 0,
    group: Io.Group = .init,

    pub fn init(gpa: Allocator, io: Io, clock: github.Clock) Reader {
        return .{ .gpa = gpa, .io = io, .clock = clock };
    }

    pub fn deinit(x: *Reader) void {
        x.group.cancel(x.io);
        var running = x.running.valueIterator();
        while (running.next()) |b| b.*.release();
        x.running.deinit(x.gpa);
        var stored = x.stored.iterator();
        while (stored.next()) |e| {
            x.gpa.free(e.key_ptr.*);
            e.value_ptr.arena.deinit();
        }
        x.stored.deinit(x.gpa);
    }

    fn forgetOld(x: *Reader, now: i64) void {
        again: while (true) {
            var it = x.stored.iterator();
            while (it.next()) |e| {
                if (now - e.value_ptr.at < keep_ms) continue;
                const key = e.key_ptr.*;
                e.value_ptr.arena.deinit();
                x.stored.removeByPtr(e.key_ptr);
                x.gpa.free(key);
                continue :again;
            }
            break;
        }
    }

    /// github.refs: what `gh` (its path) reads of these numbers (1 to max_refs), each once, in the order asked. Those
    /// kept and those being read are not asked again; the others are asked in one query. In `arena`; error.Failed with
    /// why in `out`.
    pub fn read(x: *Reader, arena: Allocator, gh: []const u8, refs: []const p.GitHubRefKey, out: *Failed) error{ Failed, OutOfMemory, Canceled }![]const p.GitHubRefResult {
        if (refs.len == 0 or refs.len > max_refs) {
            out.* = .{ .message = try std.fmt.allocPrint(arena, "github.refs は 1〜{d} 件の番号で頼んでください。", .{max_refs}) };
            return error.Failed;
        }
        const Asked = struct { r: p.GitHubRefKey, key: Key, text: []const u8, found: bool = false, item: ?p.GitHubRefItem = null };
        var asked: std.ArrayList(Asked) = .empty;
        for (refs) |r| {
            const key: Key = .{ .owner = try github.lower(arena, r.owner), .repo = try github.lower(arena, r.repo), .number = r.number };
            const text = try keyText(arena, key);
            const seen = for (asked.items) |a| {
                if (std.mem.eql(u8, a.text, text)) break true;
            } else false;
            if (!seen) try asked.append(arena, .{ .r = r, .key = key, .text = text });
        }
        var waits: std.ArrayList(*Batch) = .empty;
        defer for (waits.items) |b| b.release();
        {
            try x.mutex.lock(x.io);
            defer x.mutex.unlock(x.io);
            const now = x.clock.now(x.clock.ctx);
            x.forgetOld(now);
            var missing: std.ArrayList(Key) = .empty;
            for (asked.items) |*a| {
                if (!mayBe(a.r)) {
                    a.found = true;
                } else if (x.stored.get(a.text)) |s| {
                    a.found = true;
                    a.item = if (s.item) |item| try common.dupe(arena, item) else null;
                } else if (x.running.get(a.text)) |b| {
                    if (std.mem.findScalar(*Batch, waits.items, b) == null) {
                        try waits.ensureUnusedCapacity(arena, 1);
                        _ = b.refs.fetchAdd(1, .monotonic);
                        waits.appendAssumeCapacity(b);
                    }
                } else try missing.append(arena, a.key);
            }
            if (missing.items.len != 0) {
                if (now < x.limited_until) {
                    out.* = .{ .kind = .@"rate-limit", .message = rate_limited };
                    return error.Failed;
                }
                try waits.ensureUnusedCapacity(arena, 1);
                waits.appendAssumeCapacity(try x.start(gh, missing.items));
            }
        }
        for (waits.items) |b| {
            try b.done.wait(x.io);
            if (b.failed) |f| {
                out.* = .{ .kind = f.kind, .message = try arena.dupe(u8, f.message) };
                return error.Failed;
            }
            for (asked.items) |*a| {
                if (a.found) continue;
                for (b.texts, b.items) |text, item| {
                    if (!std.mem.eql(u8, text, a.text)) continue;
                    a.found = true;
                    a.item = if (item) |i| try common.dupe(arena, i) else null;
                    break;
                }
            }
        }
        const results = try arena.alloc(p.GitHubRefResult, asked.items.len);
        for (asked.items, results) |a, *r| r.* = .{ .owner = a.r.owner, .repo = a.r.repo, .number = a.r.number, .item = a.item };
        return results;
    }

    /// Reads these numbers with one gh, to the end even when the one who asked is gone (the others wait for it), and
    /// keeps what it read. Called with the lock held; the batch returned holds a reference for the caller.
    fn start(x: *Reader, gh: []const u8, keys: []const Key) Allocator.Error!*Batch {
        const b = try x.gpa.create(Batch);
        b.* = .{ .arena = .init(x.gpa) };
        errdefer b.release();
        const a = b.arena.allocator();
        b.gh = try a.dupe(u8, gh);
        b.keys = try common.dupe(a, keys);
        const texts = try a.alloc([]const u8, keys.len);
        for (b.keys, texts) |k, *text| text.* = try keyText(a, k);
        b.texts = texts;
        try x.running.ensureUnusedCapacity(x.gpa, @intCast(keys.len));
        for (texts) |text| {
            x.running.putAssumeCapacity(text, b);
            _ = b.refs.fetchAdd(1, .monotonic);
        }
        _ = b.refs.fetchAdd(1, .monotonic);
        x.group.concurrent(x.io, land, .{ x, b }) catch {
            for (texts) |text| if (x.running.remove(text)) b.release();
            b.release();
            b.failed = .{ .message = "GitHub から取れませんでした：it cannot be asked now" };
            b.done.set(x.io);
        };
        return b;
    }

    fn land(x: *Reader, b: *Batch) void {
        defer b.release();
        var failed: Failed = .{};
        const items: ?[]const ?p.GitHubRefItem = fetch(b.arena.allocator(), x.io, b.gh, b.keys, &failed) catch |e| switch (e) {
            error.Failed => null,
            else => blk: {
                failed = .{ .message = "GitHub から取れませんでした：canceled" };
                break :blk null;
            },
        };
        {
            x.mutex.lockUncancelable(x.io);
            defer x.mutex.unlock(x.io);
            const at = x.clock.now(x.clock.ctx);
            if (items) |got| {
                b.items = got;
                b.failed = null;
                for (b.texts, got) |text, item| x.keep(text, at, item) catch {};
            } else {
                b.failed = failed;
                if (failed.kind == .@"rate-limit") x.limited_until = at + limited_ms;
            }
            for (b.texts) |text| {
                if (x.running.get(text) == b) {
                    _ = x.running.remove(text);
                    b.release();
                }
            }
        }
        b.done.set(x.io);
    }

    fn keep(x: *Reader, text: []const u8, at: i64, item: ?p.GitHubRefItem) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        errdefer arena.deinit();
        const own: ?p.GitHubRefItem = if (item) |i| try common.dupe(arena.allocator(), i) else null;
        try x.stored.ensureUnusedCapacity(x.gpa, 1);
        const got = x.stored.getOrPutAssumeCapacity(text);
        if (got.found_existing) {
            got.value_ptr.arena.deinit();
        } else {
            got.key_ptr.* = x.gpa.dupe(u8, text) catch |e| {
                x.stored.removeByPtr(got.key_ptr);
                return e;
            };
        }
        got.value_ptr.* = .{ .arena = arena, .at = at, .item = own };
    }
};

const Repo = struct {
    owner: []const u8,
    repo: []const u8,
    numbers: std.ArrayList(i64) = .empty,
};

/// The numbers by repository, the repositories in the order first asked.
fn byRepo(arena: Allocator, keys: []const Key) Allocator.Error![]const Repo {
    var repos: std.ArrayList(Repo) = .empty;
    for (keys) |k| {
        const found = for (repos.items) |*r| {
            if (std.mem.eql(u8, r.owner, k.owner) and std.mem.eql(u8, r.repo, k.repo)) break r;
        } else blk: {
            try repos.append(arena, .{ .owner = k.owner, .repo = k.repo });
            break :blk &repos.items[repos.items.len - 1];
        };
        try found.numbers.append(arena, k.number);
    }
    return repos.items;
}

/// gh's arguments for one query of these numbers: `r<i>` the i-th repository (its owner and name given as the variables
/// `o<i>` and `r<i>`), and in it `n<number>` each of its numbers.
fn queryArgs(arena: Allocator, repos: []const Repo) Allocator.Error![]const []const u8 {
    var vars: std.ArrayList(u8) = .empty;
    var body: std.ArrayList(u8) = .empty;
    var given: std.ArrayList([]const u8) = .empty;
    for (repos, 0..) |r, i| {
        if (i != 0) try vars.appendSlice(arena, ", ");
        try vars.print(arena, "$o{d}: String!, $r{d}: String!", .{ i, i });
        try body.print(arena, " r{d}: repository(owner: $o{d}, name: $r{d}) {{", .{ i, i, i });
        for (r.numbers.items) |n| try body.print(arena, " n{d}: issueOrPullRequest(number: {d}) {{ ...Ref }}", .{ n, n });
        try body.appendSlice(arena, " }");
        try given.appendSlice(arena, &.{ "-f", try std.fmt.allocPrint(arena, "o{d}={s}", .{ i, r.owner }), "-f", try std.fmt.allocPrint(arena, "r{d}={s}", .{ i, r.repo }) });
    }
    const query = try std.fmt.allocPrint(arena, "query=query({s}) {{{s} }} {s}", .{ vars.items, body.items, fragment });
    return std.mem.concat(arena, []const u8, &.{ &.{ "api", "graphql", "-f", query }, given.items });
}

fn member(v: json.Value, key: []const u8) json.Value {
    return v.get(key) orelse .null;
}

/// Reads these numbers with one query. A repository that is not there (or cannot be seen) and a number it does not have
/// are null: GraphQL says NOT_FOUND (FORBIDDEN, when an organization's rules keep gh's login out) for those, and gh
/// ends with 1, but prints what it read.
fn fetch(arena: Allocator, io: Io, gh: []const u8, keys: []const Key, out: *Failed) error{ Failed, OutOfMemory, Canceled }![]const ?p.GitHubRefItem {
    const repos = try byRepo(arena, keys);
    var failed: ?github.ExecError = null;
    const stdout = switch (try github.exec(arena, io, gh, try queryArgs(arena, repos), timeout_ms, buffer_bytes)) {
        .ok => |o| o.stdout,
        .err => |e| blk: {
            if (e.code) |c| if (c == .name and std.mem.eql(u8, c.name, "ENOENT")) {
                out.* = .{ .kind = .@"gh-missing", .message = folders.no_gh };
                return error.Failed;
            };
            if (e.killed == true) {
                out.* = .{ .message = "GitHub から、時間内に取れませんでした。" };
                return error.Failed;
            }
            failed = e;
            break :blk e.stdout;
        },
    };
    const body: ?json.Value = json.parse(arena, stdout) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => null,
    };
    const errors: []const json.Value = if (body) |b| json.Value.asArray(b.get("errors")) orelse &.{} else &.{};
    var only_missing = true;
    for (errors) |e| {
        const kind = json.Value.asString(e.get("type")) orelse "";
        if (std.mem.eql(u8, kind, "RATE_LIMITED")) {
            out.* = .{ .kind = .@"rate-limit", .message = rate_limited };
            return error.Failed;
        }
        if (!std.mem.eql(u8, kind, "NOT_FOUND") and !std.mem.eql(u8, kind, "FORBIDDEN")) only_missing = false;
    }
    if (body) |b| {
        const data = member(b, "data");
        if (data == .object and only_missing) return readOf(arena, data, keys, repos);
    }
    out.* = try why(arena, failed, errors);
    return error.Failed;
}

/// What the query read of each number, in the order of `keys`.
fn readOf(arena: Allocator, data: json.Value, keys: []const Key, repos: []const Repo) Allocator.Error![]const ?p.GitHubRefItem {
    const items = try arena.alloc(?p.GitHubRefItem, keys.len);
    for (keys, items) |k, *item| {
        const i = for (repos, 0..) |r, i| {
            if (std.mem.eql(u8, r.owner, k.owner) and std.mem.eql(u8, r.repo, k.repo)) break i;
        } else unreachable;
        const repo = member(data, try std.fmt.allocPrint(arena, "r{d}", .{i}));
        item.* = try itemOf(arena, member(repo, try std.fmt.allocPrint(arena, "n{d}", .{k.number})));
    }
    return items;
}

fn textOf(v: json.Value) ?[]const u8 {
    const s = json.Value.asString(v) orelse return null;
    return if (s.len == 0) null else s;
}

fn intOf(v: json.Value) ?p.Int {
    return json.Value.asInt(v);
}

fn is(v: json.Value, want: []const u8) bool {
    return v == .string and std.mem.eql(u8, v.string, want);
}

/// An issue or a pull request as GraphQL gave it (fragment); none when it is neither, or lacks what a card needs.
fn itemOf(arena: Allocator, v: json.Value) Allocator.Error!?p.GitHubRefItem {
    const typename = member(v, "__typename");
    const issue = is(typename, "Issue");
    if (!issue and !is(typename, "PullRequest")) return null;
    const said = member(v, if (issue) "issueState" else "prState");
    const state: p.GitHubRefItemState = if (is(said, "OPEN"))
        .open
    else if (is(said, "CLOSED"))
        .closed
    else if (!issue and is(said, "MERGED"))
        .merged
    else
        return null;
    const reason = member(v, "stateReason");
    const author = member(v, "author");
    var labels: std.ArrayList([]const u8) = .empty;
    for (json.Value.asArray(member(v, "labels").get("nodes")) orelse &.{}) |n| {
        if (textOf(member(n, "name"))) |name| try labels.append(arena, name);
    }
    const subs = member(v, "subIssuesSummary");
    const commits = json.Value.asArray(member(v, "commits").get("nodes")) orelse &.{};
    const rollup: json.Value = if (commits.len > 0) member(member(commits[0], "commit"), "statusCheckRollup") else .null;
    return .{
        .kind = if (issue) .issue else .pr,
        .title = textOf(member(v, "title")) orelse return null,
        .url = textOf(member(v, "url")) orelse return null,
        .state = state,
        .state_reason = if (!issue) null else if (is(reason, "COMPLETED")) .completed else if (is(reason, "NOT_PLANNED")) .not_planned else if (is(reason, "REOPENED")) .reopened else if (is(reason, "DUPLICATE")) .duplicate else null,
        .draft = !issue and json.Value.asBool(member(v, "isDraft")) == true,
        .author = if (textOf(member(author, "login"))) |login| .{
            .login = login,
            .avatar_url = textOf(member(author, "avatarUrl")) orelse "",
            .bot = is(member(author, "__typename"), "Bot"),
        } else null,
        .created_at = textOf(member(v, "createdAt")) orelse return null,
        .closed_at = textOf(member(v, "closedAt")),
        .merged_at = if (issue) null else textOf(member(v, "mergedAt")),
        .labels = labels.items,
        .comments = intOf(member(member(v, "comments"), "totalCount")) orelse 0,
        .sub_issues = if (!issue) null else blk: {
            break :blk .{
                .completed = intOf(member(subs, "completed")) orelse break :blk null,
                .total = intOf(member(subs, "total")) orelse break :blk null,
            };
        },
        .additions = if (issue) null else intOf(member(v, "additions")),
        .deletions = if (issue) null else intOf(member(v, "deletions")),
        .changed_files = if (issue) null else intOf(member(v, "changedFiles")),
        .head_ref_name = if (issue) null else textOf(member(v, "headRefName")),
        .base_ref_name = if (issue) null else textOf(member(v, "baseRefName")),
        .checks = if (issue) null else checksOf(rollup),
    };
}

fn counted(contexts: json.Value, states: []const []const u8) i64 {
    var sum: i64 = 0;
    for ([_][]const u8{ "checkRunCountsByState", "statusContextCountsByState" }) |key| {
        for (json.Value.asArray(contexts.get(key)) orelse &.{}) |c| {
            const s = json.Value.asString(c.get("state")) orelse continue;
            for (states) |want| if (std.mem.eql(u8, s, want)) {
                sum +|= json.Value.asInt(c.get("count")) orelse 0;
                break;
            };
        }
    }
    return sum;
}

/// The checks of a pull request's last commit: check runs and commit statuses, counted by GitHub (a pull request can
/// have more of them than a page). None when it has none, or gh's login may not read them.
fn checksOf(rollup: json.Value) ?p.GitHubRefItemChecks {
    const contexts = member(rollup, "contexts");
    const total = json.Value.asInt(contexts.get("totalCount")) orelse return null;
    if (total <= 0) return null;
    const going = @min(counted(contexts, &.{ "EXPECTED", "IN_PROGRESS", "PENDING", "QUEUED", "REQUESTED", "WAITING" }), total);
    const failed = counted(contexts, &.{ "ACTION_REQUIRED", "ERROR", "FAILURE", "STARTUP_FAILURE", "TIMED_OUT" });
    const state = member(rollup, "state");
    return .{
        .state = if (failed > 0 or is(state, "FAILURE") or is(state, "ERROR")) .failure else if (going > 0) .pending else .success,
        .done = total -| going,
        .total = total,
    };
}

var bad_token_re: common.Regex = .{ .pattern = "(?i)HTTP 401|Bad credentials" };
var limit_re: common.Regex = .{ .pattern = "(?i)rate limit" };

/// Why the query read nothing, from what gh and GraphQL said.
fn why(arena: Allocator, failed: ?github.ExecError, errors: []const json.Value) Allocator.Error!Failed {
    var said: std.ArrayList([]const u8) = .empty;
    for (errors) |e| if (json.Value.asString(e.get("message"))) |m| try said.append(arena, m);
    const text = try std.fmt.allocPrint(arena, "{s}\n{s}", .{ if (failed) |e| e.stderr else "", try std.mem.join(arena, "\n", said.items) });
    if (folders.ghLoggedOut(text)) |m| return .{ .kind = .@"gh-auth", .message = m };
    if (bad_token_re.isMatch(text)) return .{ .kind = .@"gh-auth", .message = logged_out };
    if (limit_re.isMatch(text)) return .{ .kind = .@"rate-limit", .message = rate_limited };
    if (folders.githubUnreachable(text)) |m| return .{ .message = m };
    const fallback = if (failed) |e| e.message else "gh の答えを読めませんでした";
    return .{ .message = try std.fmt.allocPrint(arena, "GitHub から取れませんでした：{s}", .{folders.lastSaid(text, fallback)}) };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

/// A clock the test moves (ms since the epoch).
const Time = struct {
    at: i64 = 1_000_000,
    reader: Reader = undefined,

    fn now(ctx: *anyopaque) i64 {
        const c: *Time = @ptrCast(@alignCast(ctx));
        return @atomicLoad(i64, &c.at, .seq_cst);
    }

    fn start(c: *Time) *Reader {
        c.reader = .init(testing.allocator, testing.io, .{ .ctx = c, .now = now });
        return &c.reader;
    }

    fn pass(c: *Time, ms: i64) void {
        _ = @atomicRmw(i64, &c.at, .Add, ms, .seq_cst);
    }
};

/// A fake `gh` that logs each run's arguments on one line, then runs `body` (sh).
fn fakeGh(env: *t.Env, name: []const u8, body: []const u8) ![2][]const u8 {
    const a = env.arena.allocator();
    const gh = try env.path(name);
    const log = try std.fmt.allocPrint(a, "{s}.log", .{gh});
    try util.writeProgram(env.io, gh, try std.fmt.allocPrint(a, "#!/bin/sh\nprintf '%s\\n' \"$*\" | tr '\\n' ' ' >> '{s}'\necho >> '{s}'\n{s}\n", .{ log, log, body }));
    return .{ gh, log };
}

/// What GitHub answers for o/r#1 (an issue), o/r#2 (a merged pull request), o/r#9999 (none) and gone/x (a repository
/// that does not exist): gh prints the answer and ends with 1, as it does when GraphQL says an error.
const mixed =
    \\cat <<'EOF'
    \\{"data":{"r0":{"n1":{"__typename":"Issue","title":"カードを出す","url":"https://github.com/o/r/issues/1","issueState":"CLOSED","stateReason":"COMPLETED","createdAt":"2026-12-01T00:00:00Z","closedAt":"2026-12-02T00:00:00Z","author":{"__typename":"User","login":"alice","avatarUrl":"https://avatars.githubusercontent.com/u/1?v=4"},"labels":{"nodes":[{"name":"beta"},{"name":"ui-ux"}]},"comments":{"totalCount":3},"subIssuesSummary":{"total":3,"completed":2}},"n2":{"__typename":"PullRequest","title":"github.refs を足す","url":"https://github.com/o/r/pull/2","prState":"MERGED","isDraft":false,"createdAt":"2026-12-03T00:00:00Z","closedAt":"2026-12-04T00:00:00Z","mergedAt":"2026-12-04T00:00:00Z","author":{"__typename":"Bot","login":"gasho-bot","avatarUrl":"https://avatars.githubusercontent.com/in/2?v=4"},"labels":{"nodes":[]},"comments":{"totalCount":0},"additions":120,"deletions":7,"changedFiles":5,"headRefName":"feat/335-github-refs","baseRefName":"main","commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"PENDING","contexts":{"totalCount":12,"checkRunCountsByState":[{"state":"SUCCESS","count":7},{"state":"SKIPPED","count":1},{"state":"IN_PROGRESS","count":2},{"state":"QUEUED","count":1}],"statusContextCountsByState":[{"state":"SUCCESS","count":1},{"state":"PENDING","count":0}]}}}}]}},"n9999":null},"r1":null},"errors":[{"type":"NOT_FOUND","path":["r0","n9999"],"message":"Could not resolve to an issue or pull request with the number of 9999."},{"type":"NOT_FOUND","path":["r1"],"message":"Could not resolve to a Repository with the name 'gone/x'."}]}
    \\EOF
    \\echo 'gh: Could not resolve to an issue or pull request with the number of 9999.' >&2
    \\exit 1
;

fn refKey(owner: []const u8, repo: []const u8, number: i64) p.GitHubRefKey {
    return .{ .owner = owner, .repo = repo, .number = number };
}

test "the issues and pull requests asked are read in one query and those not there are null" {
    var env = try t.Env.init("gasho-refs-");
    defer env.deinit();
    const a = env.arena.allocator();
    const gh = try fakeGh(&env, "gh", mixed);
    var time: Time = .{};
    const reader = time.start();
    defer reader.deinit();
    var why_not: Failed = .{};
    const got = try reader.read(a, gh[0], &.{ refKey("o", "r", 1), refKey("o", "r", 2), refKey("o", "r", 9999), refKey("gone", "x", 5), refKey("o", "r", 1) }, &why_not);
    // Each number once, in the order asked, as it was asked.
    try testing.expectEqual(@as(usize, 4), got.len);
    for ([_]p.GitHubRefKey{ refKey("o", "r", 1), refKey("o", "r", 2), refKey("o", "r", 9999), refKey("gone", "x", 5) }, got) |w, r| {
        try testing.expectEqualStrings(w.owner, r.owner);
        try testing.expectEqualStrings(w.repo, r.repo);
        try testing.expectEqual(w.number, r.number);
    }
    const issue = got[0].item.?;
    try testing.expectEqual(p.GitHubRefItemKind.issue, issue.kind);
    try testing.expectEqualStrings("カードを出す", issue.title);
    try testing.expectEqualStrings("https://github.com/o/r/issues/1", issue.url);
    try testing.expectEqual(p.GitHubRefItemState.closed, issue.state);
    try testing.expectEqual(@as(?p.GitHubRefItemStateReason, .completed), issue.state_reason);
    try testing.expect(!issue.draft);
    try testing.expectEqualStrings("alice", issue.author.?.login);
    try testing.expect(!issue.author.?.bot);
    try testing.expectEqualStrings("https://avatars.githubusercontent.com/u/1?v=4", issue.author.?.avatar_url);
    try testing.expectEqualStrings("2026-12-01T00:00:00Z", issue.created_at);
    try testing.expectEqualStrings("2026-12-02T00:00:00Z", issue.closed_at.?);
    try testing.expectEqual(@as(?[]const u8, null), issue.merged_at);
    try t.expectStrings(&.{ "beta", "ui-ux" }, issue.labels);
    try testing.expectEqual(@as(p.Int, 3), issue.comments);
    try testing.expectEqual(@as(p.Int, 2), issue.sub_issues.?.completed);
    try testing.expectEqual(@as(p.Int, 3), issue.sub_issues.?.total);
    try testing.expect(issue.additions == null and issue.head_ref_name == null and issue.checks == null);

    const pr = got[1].item.?;
    try testing.expectEqual(p.GitHubRefItemKind.pr, pr.kind);
    try testing.expectEqual(p.GitHubRefItemState.merged, pr.state);
    try testing.expectEqual(@as(?p.GitHubRefItemStateReason, null), pr.state_reason);
    try testing.expect(!pr.draft and pr.author.?.bot);
    try testing.expectEqualStrings("2026-12-04T00:00:00Z", pr.merged_at.?);
    try testing.expectEqual(@as(usize, 0), pr.labels.len);
    try testing.expectEqual(@as(p.Int, 0), pr.comments);
    try testing.expect(pr.sub_issues == null);
    try testing.expectEqual(@as(?p.Int, 120), pr.additions);
    try testing.expectEqual(@as(?p.Int, 7), pr.deletions);
    try testing.expectEqual(@as(?p.Int, 5), pr.changed_files);
    try testing.expectEqualStrings("feat/335-github-refs", pr.head_ref_name.?);
    try testing.expectEqualStrings("main", pr.base_ref_name.?);
    // 4rtofl/Gasho.Daemon#410: the checks of its last commit, all of them counted.
    try testing.expectEqualDeep(p.GitHubRefItemChecks{ .state = .pending, .done = 9, .total = 12 }, pr.checks.?);

    // No such number, no such repository: null, and written as null.
    try testing.expect(got[2].item == null and got[3].item == null);
    try t.expectContains(try p.stringify(a, got[3]), "\"item\":null");

    // One run of gh, one query: a repository each, the owner and the name given as variables.
    const runs = try env.logged(gh[1], "");
    try testing.expectEqual(@as(usize, 1), runs.len);
    const run = runs[0];
    try testing.expect(std.mem.startsWith(u8, run, "api graphql"));
    for ([_][]const u8{ "r0: repository(owner: $o0, name: $r0)", "r1: repository(owner: $o1, name: $r1)", "n9999: issueOrPullRequest(number: 9999)", "o0=o", "r0=r", "o1=gone", "r1=x" }) |part| {
        try t.expectContains(run, part);
    }
    try testing.expectEqual(@as(usize, 1), std.mem.count(u8, run, "n1: issueOrPullRequest"));
}

test "the checks of a pull request are failed going on or passed and none without any" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { []const u8, ?p.GitHubRefItemChecks }{
        .{ "{\"state\":\"SUCCESS\",\"contexts\":{\"totalCount\":6,\"checkRunCountsByState\":[{\"state\":\"SUCCESS\",\"count\":4},{\"state\":\"SKIPPED\",\"count\":1}],\"statusContextCountsByState\":[{\"state\":\"SUCCESS\",\"count\":1}]}}", .{ .state = .success, .done = 6, .total = 6 } },
        // One that failed already says so while the others go on.
        .{ "{\"state\":\"PENDING\",\"contexts\":{\"totalCount\":5,\"checkRunCountsByState\":[{\"state\":\"FAILURE\",\"count\":1},{\"state\":\"QUEUED\",\"count\":3}],\"statusContextCountsByState\":[{\"state\":\"SUCCESS\",\"count\":1}]}}", .{ .state = .failure, .done = 2, .total = 5 } },
        .{ "{\"state\":\"PENDING\",\"contexts\":{\"totalCount\":3,\"checkRunCountsByState\":[{\"state\":\"SUCCESS\",\"count\":2}],\"statusContextCountsByState\":[{\"state\":\"EXPECTED\",\"count\":1}]}}", .{ .state = .pending, .done = 2, .total = 3 } },
        .{ "{\"state\":\"FAILURE\",\"contexts\":{\"totalCount\":1,\"checkRunCountsByState\":[{\"state\":\"CANCELLED\",\"count\":1}]}}", .{ .state = .failure, .done = 1, .total = 1 } },
        .{ "{\"state\":\"SUCCESS\",\"contexts\":{\"totalCount\":0}}", null },
        .{ "null", null },
    };
    for (cases) |c| try testing.expectEqualDeep(c[1], checksOf(try json.parse(a, c[0])));
}

const Asking = struct {
    reader: *Reader,
    gh: []const u8,
    ok: bool = false,

    fn run(s: *Asking) void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        var why_not: Failed = .{};
        const got = s.reader.read(arena.allocator(), s.gh, &.{refKey("o", "r", 1)}, &why_not) catch return;
        s.ok = std.mem.eql(u8, got[0].item.?.title, "カードを出す");
    }
};

test "a number read within 60 seconds is not asked of github again nor one being read" {
    var env = try t.Env.init("gasho-refs-");
    defer env.deinit();
    const a = env.arena.allocator();
    const gh = try fakeGh(&env, "gh", "sleep 0.3\n" ++ mixed);
    var time: Time = .{};
    const reader = time.start();
    defer reader.deinit();
    var why_not: Failed = .{};

    // Asked twice at once: one run of gh.
    var one: Asking = .{ .reader = reader, .gh = gh[0] };
    var two: Asking = .{ .reader = reader, .gh = gh[0] };
    var f1 = try testing.io.concurrent(Asking.run, .{&one});
    var f2 = try testing.io.concurrent(Asking.run, .{&two});
    f1.await(testing.io);
    f2.await(testing.io);
    try testing.expect(one.ok and two.ok);
    try testing.expectEqual(@as(usize, 1), (try env.logged(gh[1], "")).len);

    // Again within 60 s, also by another case of its name: not asked.
    time.pass(59_000);
    const again = try reader.read(a, gh[0], &.{refKey("O", "R", 1)}, &why_not);
    try testing.expectEqualStrings("カードを出す", again[0].item.?.title);
    try testing.expectEqualStrings("O", again[0].owner);
    try testing.expectEqual(@as(usize, 1), (try env.logged(gh[1], "")).len);

    // With one not read yet: only that one is asked.
    _ = try reader.read(a, gh[0], &.{ refKey("o", "r", 1), refKey("o", "r", 2) }, &why_not);
    const all = try env.logged(gh[1], "");
    try testing.expectEqual(@as(usize, 2), all.len);
    try t.expectContains(all[1], "n2: issueOrPullRequest");
    try testing.expect(std.mem.find(u8, all[1], "n1: issueOrPullRequest") == null);

    // Past 60 s: asked again.
    time.pass(2_000);
    _ = try reader.read(a, gh[0], &.{refKey("o", "r", 1)}, &why_not);
    try testing.expectEqual(@as(usize, 3), (try env.logged(gh[1], "")).len);
}

fn failure(env: *t.Env, reader: *Reader, gh: []const u8, refs: []const p.GitHubRefKey) !Failed {
    var why_not: Failed = .{};
    try testing.expectError(error.Failed, reader.read(env.arena.allocator(), gh, refs, &why_not));
    return why_not;
}

test "why github could not be read no gh not logged in the limit reached" {
    var env = try t.Env.init("gasho-refs-");
    defer env.deinit();
    const one = [_]p.GitHubRefKey{refKey("o", "r", 1)};

    var time: Time = .{};
    const reader = time.start();
    defer reader.deinit();
    var e = try failure(&env, reader, try env.path("no-gh"), &one);
    try testing.expectEqual(p.GitHubRefsError.@"gh-missing", e.kind);
    try t.expectContains(e.message, "GitHub CLI（gh）がありません");

    const lo = try fakeGh(&env, "lo", "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\necho 'Alternatively, populate the GH_TOKEN environment variable with a GitHub API authentication token.' >&2\nexit 4");
    e = try failure(&env, reader, lo[0], &one);
    try testing.expectEqual(p.GitHubRefsError.@"gh-auth", e.kind);
    try t.expectContains(e.message, "ログインしていません");

    const bad = try fakeGh(&env, "bad", "echo 'HTTP 401: Bad credentials (https://api.github.com/graphql)' >&2\nexit 1");
    try testing.expectEqual(p.GitHubRefsError.@"gh-auth", (try failure(&env, reader, bad[0], &one)).kind);

    const other = try fakeGh(&env, "other", "echo 'something odd' >&2\nexit 1");
    e = try failure(&env, reader, other[0], &one);
    try testing.expectEqual(p.GitHubRefsError.failed, e.kind);
    try t.expectContains(e.message, "something odd");
    // What failed is not kept: asked again.
    _ = try failure(&env, reader, other[0], &one);
    try testing.expectEqual(@as(usize, 2), (try env.logged(other[1], "")).len);

    // GitHub's limit: said in GraphQL's errors, or by the REST API's 403.
    const limited = try fakeGh(&env, "limited",
        \\echo '{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded for user ID 1."}]}'
        \\echo 'gh: API rate limit exceeded for user ID 1.' >&2
        \\exit 1
    );
    var time2: Time = .{};
    const reader2 = time2.start();
    defer reader2.deinit();
    e = try failure(&env, reader2, limited[0], &one);
    try testing.expectEqual(p.GitHubRefsError.@"rate-limit", e.kind);
    try t.expectContains(e.message, "上限");
    // Once GitHub said so, it is not asked for a while.
    try testing.expectEqual(p.GitHubRefsError.@"rate-limit", (try failure(&env, reader2, limited[0], &.{refKey("o", "r", 2)})).kind);
    try testing.expectEqual(@as(usize, 1), (try env.logged(limited[1], "")).len);

    const secondary = try fakeGh(&env, "secondary", "echo 'HTTP 403: You have exceeded a secondary rate limit. Please wait a few minutes before you try again.' >&2\nexit 1");
    var time3: Time = .{};
    const reader3 = time3.start();
    defer reader3.deinit();
    try testing.expectEqual(p.GitHubRefsError.@"rate-limit", (try failure(&env, reader3, secondary[0], &one)).kind);
}

test "from 1 to 20 numbers are asked and those that cannot be github s are null without asking" {
    var env = try t.Env.init("gasho-refs-");
    defer env.deinit();
    const a = env.arena.allocator();
    const gh = try fakeGh(&env, "gh", mixed);
    var time: Time = .{};
    const reader = time.start();
    defer reader.deinit();
    try testing.expectEqual(p.GitHubRefsError.failed, (try failure(&env, reader, gh[0], &.{})).kind);
    var many: [21]p.GitHubRefKey = undefined;
    for (&many, 1..) |*m, n| m.* = refKey("o", "r", @intCast(n));
    try testing.expectEqual(p.GitHubRefsError.failed, (try failure(&env, reader, gh[0], &many)).kind);
    try testing.expectEqual(@as(usize, 0), (try env.logged(gh[1], "")).len);

    var why_not: Failed = .{};
    const odd = try reader.read(a, gh[0], &.{ refKey("o", "r", 0), refKey("o\"x", "r", 1), refKey("o", "r/../x", 1), refKey("", "r", 1) }, &why_not);
    for (odd) |r| try testing.expect(r.item == null);
    try testing.expectEqual(@as(usize, 0), (try env.logged(gh[1], "")).len);
}
