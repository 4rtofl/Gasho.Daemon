// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reads the events of a repository on GitHub with gh's GraphQL (with gh's own login): the reviews and comments of the
//! issues and pull requests updated since a time, the reviews requested of people on those pull requests, and the
//! checks of the open pull requests' head commits. One call of gh for a repository each time (automations/github.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const gh = @import("../repo/github.zig");
const automations = @import("automations.zig");
const Event = automations.Event;
const OVERLAP_MS = automations.OVERLAP_MS;

/// The issues and pull requests a read lists, and the reviews and comments of each (the latest).
const PAGE: usize = 50;
const TIMEOUT_MS: i64 = 60_000;
const MAX_OUTPUT: usize = 32 * 1024 * 1024;

const QUERY =
    \\query($updated: String!, $open: String!, $withUpdated: Boolean!, $withOpen: Boolean!, $withRequests: Boolean!) {
    \\  viewer @include(if: $withRequests) { login }
    \\  updated: search(query: $updated, type: ISSUE, first: 50) @include(if: $withUpdated) {
    \\    nodes {
    \\      __typename
    \\      ... on PullRequest {
    \\        number title url updatedAt headRefName isCrossRepository
    \\        reviews(last: 20) { nodes { id url state body submittedAt author { login } } }
    \\        comments(last: 20) { nodes { id url body createdAt author { login } } }
    \\        author @include(if: $withRequests) { login }
    \\        timelineItems(itemTypes: [REVIEW_REQUESTED_EVENT], last: 20) @include(if: $withRequests) {
    \\          nodes { ... on ReviewRequestedEvent { id createdAt requestedReviewer { __typename ... on User { login } } } }
    \\        }
    \\      }
    \\      ... on Issue {
    \\        number title url updatedAt
    \\        comments(last: 20) { nodes { id url body createdAt author { login } } }
    \\      }
    \\    }
    \\  }
    \\  open: search(query: $open, type: ISSUE, first: 50) @include(if: $withOpen) {
    \\    nodes {
    \\      ... on PullRequest {
    \\        number title url headRefName isCrossRepository
    \\        commits(last: 1) { nodes { commit { oid statusCheckRollup { state
    \\          contexts(first: 100) { nodes { __typename ... on CheckRun { completedAt } ... on StatusContext { createdAt } } }
    \\        } } } }
    \\      }
    \\    }
    \\  }
    \\}
;

/// What a read found, all in the arena given.
pub const Read = struct {
    events: []const Event,
    /// Where the next read of updates begins: this read's start, or, when it listed a whole page, after the last one it
    /// listed (the rest come next time).
    until: i64,
};

/// A time as GitHub's search takes it ("2026-12-10T01:02:03Z").
fn searchTime(a: Allocator, ms: i64) Allocator.Error![]const u8 {
    var buf: [40]u8 = undefined;
    const iso = util.isoTime(&buf, ms);
    return std.fmt.allocPrint(a, "{s}Z", .{iso[0..19]});
}

/// What a read of a repository reads.
pub const Wants = struct {
    /// The issues and pull requests updated: their reviews and comments.
    updates: bool = false,
    /// The open pull requests' checks.
    checks: bool = false,
    /// The reviews requested on the pull requests updated, and who gh is logged in as (also reads the updates).
    requests: bool = false,
};

/// The arguments of gh for a read of `repo` from `since`, of what `wants` says.
pub fn args(a: Allocator, repo: []const u8, since: i64, wants: Wants) Allocator.Error![]const []const u8 {
    return a.dupe([]const u8, &.{
        "api",
        "graphql",
        "-f",
        "query=" ++ QUERY,
        "-f",
        try std.fmt.allocPrint(a, "updated=repo:{s} updated:>={s} sort:updated-asc", .{ repo, try searchTime(a, since) }),
        "-f",
        try std.fmt.allocPrint(a, "open=repo:{s} is:pr is:open sort:updated-desc", .{repo}),
        "-F",
        try std.fmt.allocPrint(a, "withUpdated={}", .{wants.updates or wants.requests}),
        "-F",
        try std.fmt.allocPrint(a, "withOpen={}", .{wants.checks}),
        "-F",
        try std.fmt.allocPrint(a, "withRequests={}", .{wants.requests}),
    });
}

pub const Answer = union(enum) { ok: Read, err: []const u8 };

/// Reads `repo` with gh (`program`: its path), from `since`; `now` is when the read began.
pub fn read(a: Allocator, io: Io, program: []const u8, repo: []const u8, since: i64, now: i64, wants: Wants) error{ OutOfMemory, Canceled }!Answer {
    const out = switch (try gh.exec(a, io, program, try args(a, repo, since, wants), TIMEOUT_MS, MAX_OUTPUT)) {
        .ok => |o| o,
        .err => |e| {
            const said = js.trim(e.stderr);
            return .{ .err = if (said.len == 0) e.message else said };
        },
    };
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(a, out.stdout, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return .{ .err = try std.fmt.allocPrint(a, "gh の答えを読めません：{f}", .{diag}) },
    };
    if (json.Value.asArray(v.get("errors"))) |errors| if (errors.len > 0) {
        var said: std.ArrayList(u8) = .empty;
        for (errors) |x| if (util.strOf(x.get("message"))) |m| {
            if (said.items.len > 0) try said.appendSlice(a, " / ");
            try said.appendSlice(a, m);
        };
        return .{ .err = said.items };
    };
    const data = v.get("data") orelse return .{ .err = "gh の答えに data がありません" };
    return .{ .ok = try readOf(a, data, repo, now) };
}

fn strAt(v: json.Value, k: []const u8) ?[]const u8 {
    return util.strOf(v.get(k));
}

fn nodes(a: Allocator, v: ?json.Value) Allocator.Error![]const json.Value {
    const c = v orelse return &.{};
    const list = json.Value.asArray(c.get("nodes")) orelse return &.{};
    var out: std.ArrayList(json.Value) = .empty;
    for (list) |n| if (n == .object) try out.append(a, n);
    return out.items;
}

fn msAt(v: json.Value, k: []const u8) ?i64 {
    return js.dateParse(strAt(v, k) orelse return null);
}

fn intAt(v: json.Value, k: []const u8) ?i64 {
    return json.Value.asInt(v.get(k));
}

fn isFork(v: json.Value) bool {
    const x = v.get("isCrossRepository") orelse return false;
    return x == .bool and x.bool;
}

fn loginOf(v: json.Value) ?[]const u8 {
    return strAt(v.get("author") orelse return null, "login");
}

/// The events in what GitHub answered (`data`) for `repo`; `now` is when the read began.
pub fn readOf(a: Allocator, data: json.Value, repo: []const u8, now: i64) Allocator.Error!Read {
    var events: std.ArrayList(Event) = .empty;
    const viewer: ?[]const u8 = if (data.get("viewer")) |v| strAt(v, "login") else null;
    const updated = try nodes(a, data.get("updated"));
    for (updated) |n| {
        const pr = if (strAt(n, "__typename")) |t| std.mem.eql(u8, t, "PullRequest") else false;
        const base: Event = .{
            .repo = repo,
            .number = intAt(n, "number"),
            .title = strAt(n, "title"),
            .url = strAt(n, "url"),
            .branch = if (pr) strAt(n, "headRefName") else null,
            .pr = pr,
            .fork = isFork(n),
        };
        for (try nodes(a, n.get("reviews"))) |r| {
            // A review still pending has not been submitted.
            const id = strAt(r, "id") orelse continue;
            const at = msAt(r, "submittedAt") orelse continue;
            const state = strAt(r, "state") orelse continue;
            if (std.mem.eql(u8, state, "PENDING")) continue;
            var e = base;
            e.key = try std.fmt.allocPrint(a, "review:{s}", .{id});
            e.kind = .review;
            e.at = at;
            e.url = strAt(r, "url") orelse base.url;
            e.author = loginOf(r);
            e.state = try std.ascii.allocLowerString(a, state);
            e.body = strAt(r, "body");
            try events.append(a, e);
        }
        for (try nodes(a, n.get("comments"))) |c| {
            const id = strAt(c, "id") orelse continue;
            const at = msAt(c, "createdAt") orelse continue;
            var e = base;
            e.key = try std.fmt.allocPrint(a, "comment:{s}", .{id});
            e.kind = .comment;
            e.at = at;
            e.url = strAt(c, "url") orelse base.url;
            e.author = loginOf(c);
            e.body = strAt(c, "body");
            try events.append(a, e);
        }
        // A review requested of a person (one of a team has no login), each time it is requested.
        for (try nodes(a, n.get("timelineItems"))) |q| {
            const reviewer = if (q.get("requestedReviewer")) |r| strAt(r, "login") else null;
            const id = strAt(q, "id") orelse continue;
            const at = msAt(q, "createdAt") orelse continue;
            const who = reviewer orelse continue;
            var e = base;
            e.key = try std.fmt.allocPrint(a, "review-request:{s}", .{id});
            e.kind = .review_request;
            e.at = at;
            e.author = loginOf(n);
            e.reviewer = who;
            e.viewer = viewer;
            try events.append(a, e);
        }
    }
    for (try nodes(a, data.get("open"))) |n| {
        const number = intAt(n, "number") orelse continue;
        for (try nodes(a, n.get("commits"))) |c| {
            const commit = c.get("commit") orelse continue;
            const rollup = commit.get("statusCheckRollup");
            const rs: []const u8 = (if (rollup) |r| strAt(r, "state") else null) orelse "";
            const state: []const u8 = if (std.mem.eql(u8, rs, "SUCCESS"))
                "success"
            else if (std.mem.eql(u8, rs, "FAILURE") or std.mem.eql(u8, rs, "ERROR"))
                "failure"
            else
                // Still running (PENDING, EXPECTED), or none at all.
                continue;
            var ended: ?i64 = null;
            for (try nodes(a, if (rollup) |r| r.get("contexts") else null)) |x| {
                const t = msAt(x, "completedAt") orelse msAt(x, "createdAt") orelse continue;
                if (ended == null or t > ended.?) ended = t;
            }
            const at = ended orelse continue;
            const oid = strAt(commit, "oid") orelse continue;
            const low = try std.ascii.allocLowerString(a, repo);
            try events.append(a, .{
                .key = try std.fmt.allocPrint(a, "checks:{s}#{d}@{s}:{s}", .{ low, number, oid, state }),
                .kind = .checks,
                .at = at,
                .repo = repo,
                .number = number,
                .title = strAt(n, "title"),
                .url = strAt(n, "url"),
                .state = state,
                .branch = strAt(n, "headRefName"),
                .pr = true,
                .fork = isFork(n),
            });
        }
    }
    var until = now;
    if (updated.len >= PAGE) {
        if (msAt(updated[updated.len - 1], "updatedAt")) |t| until = t + OVERLAP_MS;
    }
    std.sort.insertion(Event, events.items, {}, struct {
        fn lt(_: void, x: Event, y: Event) bool {
            return x.at < y.at;
        }
    }.lt);
    return .{ .events = events.items, .until = until };
}
