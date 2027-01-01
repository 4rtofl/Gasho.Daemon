// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! automations/tests.rs.

const std = @import("std");
const t = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const am = @import("automations.zig");
const github = @import("automations_github.zig");
const schedule = am.schedule;

const Event = am.Event;
const Folder = am.Folder;
const Trigger = am.Trigger;
const Scratch = std.heap.ArenaAllocator;

fn trigger(a: std.mem.Allocator, text: []const u8) !Trigger {
    return protocol.fromJson(Trigger, a, try json.parse(a, text));
}

/// A review request's trigger of o/r with `more` (JSON members, without braces).
fn request(a: std.mem.Allocator, more: []const u8) !Trigger {
    return trigger(a, try std.fmt.allocPrint(a, "{{\"type\":\"reviewRequest\",\"repo\":\"o/r\"{s}{s}}}", .{ if (more.len > 0) "," else "", more }));
}

fn reviewEvent() Event {
    return .{
        .key = "review:R1",
        .kind = .review,
        .at = 1,
        .repo = "O/R",
        .number = 12,
        .title = "直す",
        .url = "https://github.com/O/R/pull/12",
        .author = "Approver",
        .state = "changes_requested",
        .branch = "feat/1",
        .body = "判定: ❌ Reject",
        .pr = true,
    };
}

fn requestEvent(reviewer: []const u8, author: []const u8) Event {
    return .{
        .key = "review-request:RR1",
        .kind = .review_request,
        .at = 1,
        .repo = "O/R",
        .number = 12,
        .author = author,
        .reviewer = reviewer,
        .viewer = "Me",
        .branch = "epic/730",
        .pr = true,
    };
}

fn matches(a: std.mem.Allocator, tr: Trigger, e: Event) !bool {
    return am.matches(a, t.io, tr, e);
}

fn check(a: std.mem.Allocator, name: []const u8, tr: Trigger, f: Folder, prompt: []const u8) !?[]const u8 {
    return am.check(a, name, tr, f, prompt);
}

test "a review requested matches by whom it is requested of and who opened the pull request" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const e = requestEvent("me", "gasho-bot[bot]");
    try t.expect(try matches(a, try request(a, ""), e));
    // @me is the one gh is logged in as when it is read.
    try t.expect(try matches(a, try request(a, "\"reviewer\":\"@me\""), e));
    try t.expect(try matches(a, try request(a, "\"reviewer\":\"ME\",\"author\":\"Gasho-Bot[bot]\""), e));
    try t.expect(!try matches(a, try request(a, "\"reviewer\":\"@me\""), requestEvent("other", "x")));
    try t.expect(!try matches(a, try request(a, "\"reviewer\":\"other\""), e));
    try t.expect(!try matches(a, try request(a, "\"author\":\"someone\""), e));
    // Not known who gh is logged in as: not of @me.
    var unknown = e;
    unknown.viewer = null;
    try t.expect(!try matches(a, try request(a, "\"reviewer\":\"@me\""), unknown));
    // Another repository, another kind of event.
    try t.expect(!try matches(a, try trigger(a, "{\"type\":\"reviewRequest\",\"repo\":\"o/x\"}"), e));
    try t.expect(!try matches(a, try request(a, ""), reviewEvent()));
    try t.expect(!try matches(a, try trigger(a, "{\"type\":\"review\",\"repo\":\"o/r\"}"), e));
    try t.expectEqual(protocol.AutomationEventKind.reviewRequest, e.toProtocol().kind);
    try t.expectEqualStrings("me", e.toProtocol().reviewer.?);

    // Checked: no team, no line breaks; a worktree and {branch} are of its pull request.
    const wt: Folder = .worktree;
    try t.expectEqual(null, try check(a, "n", try request(a, "\"reviewer\":\"@me\""), wt, "/epic-review {number} {branch}"));
    try t.expect(std.mem.find(u8, (try check(a, "n", try request(a, "\"reviewer\":\"o/team\""), wt, "p")).?, "チーム") != null);
    try t.expect(try check(a, "n", try request(a, "\"author\":\"a\\nb\""), wt, "p") != null);
    try t.expect(try check(a, "n", try request(a, "\"reviewer\":\"\""), wt, "p") != null);
}

test "the reviews requested of people are read each time they are requested" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const data = try json.parse(a,
        \\{"viewer":{"login":"me"},"updated":{"nodes":[
        \\{"__typename":"PullRequest","number":5,"title":"Epic","url":"https://github.com/O/R/pull/5","updatedAt":"2026-12-10T01:00:00Z",
        \\"headRefName":"epic/730","isCrossRepository":false,"author":{"login":"bot"},"reviews":{"nodes":[]},"comments":{"nodes":[]},
        \\"timelineItems":{"nodes":[
        \\{"id":"RR1","createdAt":"2026-12-10T00:50:00Z","requestedReviewer":{"__typename":"User","login":"me"}},
        \\{"id":"RR2","createdAt":"2026-12-10T00:51:00Z","requestedReviewer":{"__typename":"Team"}},
        \\{"id":"RR3","createdAt":"2026-12-10T00:59:00Z","requestedReviewer":{"__typename":"User","login":"me"}}]}}]}}
    );
    const read = try github.readOf(a, data, "O/R", 9);
    try t.expectEqual(2, read.events.len);
    for (read.events, [_][]const u8{ "review-request:RR1", "review-request:RR3" }) |e, key| {
        try t.expectEqualStrings(key, e.key);
        try t.expectEqual(am.Kind.review_request, e.kind);
        try t.expectEqualStrings("me", e.reviewer.?);
        try t.expectEqualStrings("bot", e.author.?);
        try t.expectEqualStrings("me", e.viewer.?);
    }
    try t.expectEqualStrings("epic/730", read.events[0].branch.?);
    try t.expectEqual(5, read.events[0].number.?);
    try t.expect(read.events[0].pr);
}

test "a definition is checked before it is kept" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const review = try trigger(a, "{\"type\":\"review\",\"repo\":\"o/r\"}");
    const comment = try trigger(a, "{\"type\":\"comment\",\"repo\":\"o/r\"}");
    const at = try trigger(a, "{\"type\":\"schedule\",\"at\":\"09:00\"}");
    const worktree: Folder = .worktree;
    const folder: Folder = .{ .path = "/w" };
    try t.expectEqual(null, try check(a, "triage", review, worktree, "/auto-review-triage {number}"));
    const Wrong = struct { []const u8, Trigger, Folder, []const u8 };
    for ([_]Wrong{
        .{ " triage", review, worktree, "x" },
        .{ "t", try trigger(a, "{\"type\":\"review\",\"repo\":\"o\"}"), worktree, "x" },
        // The worktree of a pull request is had only for an event of one.
        .{ "t", comment, worktree, "x" },
        .{ "t", try trigger(a, "{\"type\":\"schedule\",\"at\":\"9:00\"}"), folder, "x" },
        .{ "t", try trigger(a, "{\"type\":\"schedule\",\"at\":\"09:00\",\"days\":[\"mon\",\"mon\"]}"), folder, "x" },
        .{ "t", review, .{ .path = "w" }, "x" },
        .{ "t", review, worktree, "{pr} を見る" },
        // No pull request's branch for a comment on an issue, nor anything for a time.
        .{ "t", comment, folder, "{branch}" },
        .{ "t", at, folder, "{number}" },
        .{ "t", review, worktree, " " },
    }) |w| try t.expect(try check(a, w[0], w[1], w[2], w[3]) != null);
    // Braces that are no placeholder are text.
    try t.expectEqual(null, try check(a, "t", review, worktree, "{\"a\": 1} {}"));
}

test "an event matches a trigger by its repository, author, verdict and text" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const e = reviewEvent();
    for ([_][]const u8{
        "{\"type\":\"review\",\"repo\":\"o/r\"}",
        "{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"approver\",\"state\":\"changes_requested\",\"body\":\"❌ Reject\"}",
    }) |yes| try t.expect(try matches(a, try trigger(a, yes), e));
    for ([_][]const u8{
        "{\"type\":\"review\",\"repo\":\"o/x\"}",
        "{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"someone\"}",
        "{\"type\":\"review\",\"repo\":\"o/r\",\"state\":\"approved\"}",
        "{\"type\":\"review\",\"repo\":\"o/r\",\"body\":\"Accept\"}",
        "{\"type\":\"comment\",\"repo\":\"o/r\"}",
        "{\"type\":\"checks\",\"repo\":\"o/r\"}",
    }) |no| try t.expect(!try matches(a, try trigger(a, no), e));
    var comment = reviewEvent();
    comment.kind = .comment;
    comment.pr = false;
    try t.expect(try matches(a, try trigger(a, "{\"type\":\"comment\",\"repo\":\"o/r\",\"on\":\"issue\"}"), comment));
    try t.expect(!try matches(a, try trigger(a, "{\"type\":\"comment\",\"repo\":\"o/r\",\"on\":\"pr\"}"), comment));
    var checks = reviewEvent();
    checks.kind = .checks;
    checks.state = "failure";
    try t.expect(try matches(a, try trigger(a, "{\"type\":\"checks\",\"repo\":\"o/r\",\"conclusion\":\"failure\"}"), checks));
    try t.expect(!try matches(a, try trigger(a, "{\"type\":\"checks\",\"repo\":\"o/r\",\"conclusion\":\"success\"}"), checks));
}

test "a prompt is filled in with the event's values" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try t.expectEqualStrings(
        "/auto-review-triage 12 (O/R feat/1) https://github.com/O/R/pull/12 by Approver: 直す {other}",
        try am.fill(a, "/auto-review-triage {number} ({repo} {branch}) {url} by {author}: {title} {other}", reviewEvent()),
    );
    // A value is put in as it is, once: no placeholder in it is filled, and no control character goes to the terminal.
    var e = reviewEvent();
    e.title = "{branch}\x1b[2J\r直す";
    try t.expectEqualStrings("PR {branch}[2J直す {12}", try am.fill(a, "PR {title} {{number}}", e));
}

fn of(branch: ?[]const u8, title: []const u8) Event {
    var e = reviewEvent();
    e.branch = branch;
    e.title = title;
    return e;
}

// 4rtofl/Gasho.Epic#1424: the same rule as the templates of Gasho.Plugins' github-review.
test "a value that starts the text loses its leading symbols and spaces" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "!直す", "  ! 直す", "/直す", " \u{200b}\t!/ 直す", "\x1b!直す" }) |title| {
        const e = of("!/feat", title);
        try t.expectEqualStrings("直す を見て", try am.fill(a, "{title} を見て", e));
        try t.expectEqualStrings(" \n直す", try am.fill(a, " \n{title}", e));
        // The value before it came to nothing: none, or symbols only.
        try t.expectEqualStrings("直す", try am.fill(a, "{branch}{title}", of(null, title)));
        try t.expectEqualStrings("直す", try am.fill(a, "{branch} {title}", of("!/", title)));
    }
    try t.expectEqualStrings("feat: !直す", try am.fill(a, "{branch}: {title}", of("!/feat", "!直す")));
    // The text's own words that a value which came to nothing leaves at the start lose them too.
    try t.expectEqualStrings("直す", try am.fill(a, "{branch}!{title}", of(null, "/直す")));
    try t.expectEqualStrings("other} 12", try am.fill(a, "{branch} / {other} {number}", of(null, "")));
    try t.expectEqualStrings("", try am.fill(a, "{title}", of(null, "!!!")));
}

test "a text that starts with its own words is filled in as it is" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const e = of("!feat", "!/ 直す");
    for ([_][2][]const u8{
        .{ "/auto-review-triage {number}", "/auto-review-triage 12" },
        .{ "/triage {branch} {title}", "/triage !feat !/ 直す" },
        .{ "次の PR を見て：{title}", "次の PR を見て：!/ 直す" },
        .{ "!{title}", "!!/ 直す" },
        .{ "- {title}", "- !/ 直す" },
        .{ "/毎朝のまとめ", "/毎朝のまとめ" },
    }) |c| try t.expectEqualStrings(c[1], try am.fill(a, c[0], e));
}

test "GitHub's answer gives the submitted reviews, the comments and the ended checks" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const data = try json.parse(a,
        \\{"updated":{"nodes":[
        \\{"__typename":"PullRequest","number":12,"title":"直す","url":"https://github.com/O/R/pull/12",
        \\"updatedAt":"2026-12-10T01:00:00Z","headRefName":"feat/1","isCrossRepository":false,
        \\"reviews":{"nodes":[
        \\{"id":"R1","url":"u1","state":"CHANGES_REQUESTED","body":"b","submittedAt":"2026-12-10T00:59:00Z","author":{"login":"a"}},
        \\{"id":"R2","state":"PENDING","body":"","submittedAt":null,"author":{"login":"a"}}]},
        \\"comments":{"nodes":[{"id":"C1","url":"u2","body":"c","createdAt":"2026-12-10T00:58:00Z","author":null}]}},
        \\{"__typename":"Issue","number":3,"title":"i","url":"https://github.com/O/R/issues/3","updatedAt":"2026-12-10T01:01:00Z",
        \\"comments":{"nodes":[{"id":"C2","url":"u3","body":"d","createdAt":"2026-12-10T00:57:00Z","author":{"login":"b"}}]}}]},
        \\"open":{"nodes":[
        \\{"number":12,"title":"直す","url":"https://github.com/O/R/pull/12","headRefName":"feat/1","isCrossRepository":true,
        \\"commits":{"nodes":[{"commit":{"oid":"abc","statusCheckRollup":{"state":"ERROR","contexts":{"nodes":[
        \\{"__typename":"CheckRun","completedAt":"2026-12-10T00:50:00Z"},
        \\{"__typename":"StatusContext","createdAt":"2026-12-10T00:55:00Z"}]}}}}]}},
        \\{"number":14,"commits":{"nodes":[{"commit":{"oid":"def","statusCheckRollup":{"state":"PENDING","contexts":{"nodes":[]}}}}]}}]}}
    );
    const read = try github.readOf(a, data, "O/R", 9);
    const Want = struct { []const u8, am.Kind, ?[]const u8 };
    const want = [_]Want{
        .{ "checks:o/r#12@abc:failure", .checks, "failure" },
        .{ "comment:C2", .comment, null },
        .{ "comment:C1", .comment, null },
        .{ "review:R1", .review, "changes_requested" },
    };
    try t.expectEqual(want.len, read.events.len);
    for (read.events, want) |e, w| {
        try t.expectEqualStrings(w[0], e.key);
        try t.expectEqual(w[1], e.kind);
        if (w[2]) |s| try t.expectEqualStrings(s, e.state.?) else try t.expectEqual(null, e.state);
    }
    const issue_comment = read.events[1];
    try t.expect(!issue_comment.pr);
    try t.expectEqual(null, issue_comment.branch);
    try t.expectEqual(3, issue_comment.number.?);
    try t.expect(read.events[0].fork);
    try t.expectEqualStrings("feat/1", read.events[3].branch.?);
    // Less than a page: the next read begins where this one began.
    try t.expectEqual(9, read.until);

    var page: std.ArrayList(u8) = .empty;
    try page.appendSlice(a, "{\"updated\":{\"nodes\":[");
    for (0..50) |i| {
        try page.print(a, "{s}{{\"__typename\":\"Issue\",\"number\":{d},\"updatedAt\":\"2026-12-10T01:00:00Z\",\"comments\":{{\"nodes\":[]}}}}", .{ if (i > 0) "," else "", i });
    }
    try page.appendSlice(a, "]}}");
    const full = try github.readOf(a, try json.parse(a, page.items), "O/R", 9);
    try t.expectEqual(js.dateParse("2026-12-10T01:00:00Z").? + am.OVERLAP_MS, full.until);
}

fn has(args: []const []const u8, x: []const u8) bool {
    for (args) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

test "a read of GitHub asks for what its automations need" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var args = try github.args(a, "o/r", 1_796_697_175_123, .{ .updates = true });
    try t.expect(has(args, "updated=repo:o/r updated:>=2026-12-08T02:32:55Z sort:updated-asc"));
    try t.expect(has(args, "withUpdated=true") and has(args, "withOpen=false"));
    try t.expect(has(args, "withRequests=false"));
    // The reviews requested are of the pull requests updated.
    args = try github.args(a, "o/r", 1_796_697_175_123, .{ .requests = true });
    try t.expect(has(args, "withUpdated=true") and has(args, "withRequests=true"));
}

/// The local time of `ms`: hours, minutes, and the day of the week (0 is Sunday).
fn local(ms: i64) schedule.Tm {
    var secs: i64 = @divFloor(ms, 1000);
    var tm = std.mem.zeroes(schedule.Tm);
    _ = schedule.localtime_r(&secs, &tm);
    return tm;
}

test "a schedule gives the last time of the day not after now" {
    try t.expectEqual(schedule.Clock{ .h = 9, .m = 5 }, schedule.clockOf("09:05").?);
    for ([_][]const u8{ "9:05", "24:00", "09:60", "09-05", "" }) |wrong| try t.expectEqual(null, schedule.clockOf(wrong));
    const now = util.nowMs();
    var at = schedule.latest("07:30", null, now).?;
    try t.expect(at <= now and now - at < 25 * 3600 * 1000);
    try t.expectEqual(7, local(at).hour);
    try t.expectEqual(30, local(at).min);
    // Only on another day of the week than today's: before today.
    const days = [_]protocol.AutomationDay{ .sun, .mon, .tue, .wed, .thu, .fri, .sat };
    const tomorrow: usize = @intCast(@mod(local(now).wday + 1, 7));
    at = schedule.latest("23:59", &.{days[tomorrow]}, now).?;
    try t.expect(now - at > 24 * 3600 * 1000 and now - at < 7 * 24 * 3600 * 1000);
    try t.expectEqual(tomorrow, @as(usize, @intCast(local(at).wday)));
    const m = schedule.midnight(now);
    try t.expect(m <= now and now - m < 25 * 3600 * 1000);
    try t.expectEqual(0, local(m).hour);
    try t.expectEqual(0, local(m).min);
}

test "the events done with are kept while a read may list them again" {
    const day = 24 * 3600 * 1000;
    const now = 100 * day;
    var e: am.Events = .{ .gpa = t.allocator };
    defer e.deinit();
    try e.setRead("o/r", now - 30 * day);
    try e.setDone("a old", now - 31 * day);
    try e.setDone("a kept", now - 30 * day - am.OVERLAP_MS);
    e.prune(now);
    try t.expectEqual(1, e.done.map.count());
    try t.expectEqualStrings("a kept", e.done.map.keys()[0]);
    // Read just now: a week and a day back are kept, for a schedule.
    try e.setRead("o/r", now);
    try e.setDone("a schedule", now - 7 * day);
    e.prune(now);
    try t.expectEqual(1, e.done.map.count());
    try t.expectEqualStrings("a schedule", e.done.map.keys()[0]);
}

fn testRun(id: []const u8, automation: []const u8, at: i64, session: ?[]const u8) am.Run {
    return .{ .id = id, .automation_id = automation, .name = "t", .at = at, .event = reviewEvent().toProtocol(), .session_id = session };
}

fn writeAutomations(dir: fs.TempDir, text: []const u8) !void {
    const file = try std.fs.path.join(t.allocator, &.{ dir.path, "automations.json" });
    defer t.allocator.free(file);
    try std.Io.Dir.cwd().writeFile(t.io, .{ .sub_path = file, .data = text });
}

fn loadStore(dir: fs.TempDir) !am.Store {
    return am.Store.load(t.allocator, t.io, dir.path);
}

test "the store keeps the latest runs and leaves out an automation it cannot run" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-automations-");
    defer dir.deinit();
    try writeAutomations(dir,
        \\{"automations":[
        \\{"id":"a1","name":"t","trigger":{"type":"review","repo":"o/r"},"folder":{"type":"worktree"},"prompt":"p","enabled":true,"createdAt":1,"activeSince":1},
        \\{"id":"a2","name":"u","trigger":{"type":"release","repo":"o/r"},"folder":{"type":"worktree"},"prompt":"p","enabled":true,"createdAt":1,"activeSince":1}]}
    );
    {
        var s = try loadStore(dir);
        defer s.deinit();
        try t.expectEqual(1, s.automations.items.len);
        try t.expectEqualStrings("a1", s.automations.items[0].v.id);
        for (0..am.RUNS_KEPT + 2) |i| {
            const even = i % 2 == 0;
            try s.addRun(testRun(try std.fmt.allocPrint(a, "r{d}", .{i}), if (even) "a1" else "a9", @intCast(i), if (even) try std.fmt.allocPrint(a, "s{d}", .{i}) else null));
        }
        s.saveRuns();
    }
    var s = try loadStore(dir);
    defer s.deinit();
    try t.expectEqual(am.RUNS_KEPT, s.runs.items.len);
    const two = try s.runsOf(a, "a1", 2);
    try t.expectEqual(2, two.len);
    try t.expectEqualStrings("r500", two[0].id);
    try t.expectEqualStrings("r498", two[1].id);
    try t.expectEqual(1, s.startedSince(am.RUNS_KEPT));
}

test "a draft is kept without a definition, and one with a wrong emoji is left out" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-automations-");
    defer dir.deinit();
    var text: std.ArrayList(u8) = .empty;
    try text.appendSlice(a, "{\"automations\":[");
    const defined = "\"trigger\":{\"type\":\"schedule\",\"at\":\"09:00\"},\"folder\":{\"type\":\"path\",\"path\":\"/w\"},\"prompt\":\"p\"";
    for ([_][2][]const u8{
        .{ "draft", "\"draft\":true,\"emoji\":\"🧪\",\"chatSessionId\":\"c1\"" },
        .{ "draft-defined", defined ++ ",\"draft\":true" },
        .{ "undefined", "" },
        .{ "emoji", defined ++ ",\"emoji\":\"👀\"" },
        .{ "bad-emoji", defined ++ ",\"emoji\":\"ab\"" },
        .{ "not-draft", defined ++ ",\"draft\":false" },
    }, 0..) |x, i| {
        try text.print(a, "{s}{{\"id\":\"{s}\",\"name\":\"{s}\",\"enabled\":false,\"createdAt\":1,\"activeSince\":1{s}{s}}}", .{ if (i > 0) "," else "", x[0], x[0], if (x[1].len > 0) "," else "", x[1] });
    }
    try text.appendSlice(a, "]}");
    try writeAutomations(dir, text.items);
    var s = try loadStore(dir);
    defer s.deinit();
    try t.expectEqual(3, s.automations.items.len);
    for (s.automations.items, [_][]const u8{ "draft", "emoji", "not-draft" }) |h, id| try t.expectEqualStrings(id, h.v.id);
    const draft = s.automations.items[0].v;
    try t.expectEqual(true, draft.draft.?);
    try t.expectEqualStrings("🧪", draft.emoji.?);
    try t.expectEqualStrings("c1", draft.chat_session_id.?);
    try t.expect(am.definition(draft) == null);
    try t.expect(am.definition(s.automations.items[1].v) != null);
    // `false` is read as absent, and written so.
    try t.expectEqual(null, s.automations.items[2].v.draft);
    s.saveAutomations();
    const file = try std.fs.path.join(a, &.{ dir.path, "automations.json" });
    const written = try fs.readText(a, t.io, file);
    try t.expect(std.mem.find(u8, written, "\"draft\": false") == null);
}

fn repeated(a: std.mem.Allocator, x: []const u8, n: usize, end: []const u8) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (0..n) |_| try out.appendSlice(a, x);
    try out.appendSlice(a, end);
    return out.items;
}

test "an emoji is one emoji of any kind" {
    for ([_][]const u8{ "👀", "☀️", "☀", "🔧", "👍🏽", "👨‍👩‍👧‍👦", "🏳️‍🌈", "🇯🇵", "1️⃣", "#⃣", "🏴󠁧󠁢󠁥󠁮󠁧󠁿", "©️", "🧑🏻‍💻" }) |e| {
        try t.expect(am.isEmoji(e));
        try t.expectEqual(null, am.checkEmoji(e));
    }
    for ([_][]const u8{ "", "a", "ab", "1", "👀👀", "👀 ", " 👀", "👀a", "🇯", "🇯🇵🇺", "👀\u{200D}", "\u{200D}👀", "🏴\u{E0067}\u{E0062}", "👀\n", "あ" }) |e| {
        try t.expect(!am.isEmoji(e));
        try t.expect(am.checkEmoji(e) != null);
    }
    // At most 32 UTF-16 code units.
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const long = try repeated(arena.allocator(), "👨\u{200D}", 11, "👨");
    try t.expect(util.jsLen(long) > 32);
    try t.expect(!am.isEmoji(long));
}

test "a summary is cut at its limit" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try t.expectEqual(null, try am.summaryOf(a, "  \n "));
    try t.expectEqualStrings("直しました。", (try am.summaryOf(a, " 直しました。\n")).?);
    const exact = try repeated(a, "あ", am.MAX_SUMMARY, "");
    try t.expectEqualStrings(exact, (try am.summaryOf(a, exact)).?);
    const cut = (try am.summaryOf(a, try repeated(a, "あ", am.MAX_SUMMARY + 1, ""))).?;
    try t.expectEqual(am.MAX_SUMMARY, am.charCount(cut));
    try t.expect(std.mem.endsWith(u8, cut, "あ…"));
}

test "a run is finished once by its session" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-automations-");
    defer dir.deinit();
    var s = try loadStore(dir);
    defer s.deinit();
    try s.addRun(testRun("r1", "a1", 1, "s1"));
    try s.addRun(testRun("r2", "a1", 1, "s2"));
    const done = (try s.finishRun(a, "s1", "直しました。", 5)).?;
    try t.expectEqualStrings("r1", done.id);
    try t.expectEqualStrings("直しました。", done.summary.?);
    try t.expectEqual(5, done.finished_at.?);
    // Its next turn is not the run's.
    try t.expectEqual(null, try s.finishRun(a, "s1", "また", 6));
    try t.expectEqual(null, try s.finishRun(a, "s9", null, 6));
    try t.expectEqualStrings("直しました。", s.runs.items[0].v.summary.?);
    try t.expectEqual(null, s.runs.items[1].v.finished_at);
}

fn stopEvent(state: []const u8, cwd: []const u8, body: []const u8) Event {
    return .{ .key = "session:s1:x:1", .kind = .session, .at = 1, .title = "#241 直す", .state = state, .body = body, .session_id = "s1", .cwd = cwd };
}

fn sessionTrigger(a: std.mem.Allocator, in_: []const u8, more: []const u8) !Trigger {
    return trigger(a, try std.fmt.allocPrint(a, "{{\"type\":\"session\",\"in\":\"{s}\"{s}{s}}}", .{ in_, if (more.len > 0) "," else "", more }));
}

test "a session that stopped matches by its folder, how it stopped and the text" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const ended = stopEvent("ended", "/w/epic/issue-1", "❓ 確認: どちら？");
    for ([_][2][]const u8{ .{ "/w/epic", "" }, .{ "/w/epic", "\"state\":\"ended\"" }, .{ "/w/epic", "\"state\":\"ended\",\"body\":\"❓\"" }, .{ "/w/epic/issue-1", "" }, .{ "/", "" } }) |yes|
        try t.expect(try matches(a, try sessionTrigger(a, yes[0], yes[1]), ended));
    for ([_][2][]const u8{ .{ "/w/epic", "\"state\":\"question\"" }, .{ "/w/epic", "\"body\":\"✅\"" }, .{ "/w/epic/issue", "" }, .{ "/w/epic/issue-1/daemon", "" } }) |no|
        try t.expect(!try matches(a, try sessionTrigger(a, no[0], no[1]), ended));
    try t.expect(try matches(a, try sessionTrigger(a, "/w/epic", "\"state\":\"question\",\"body\":\"どちら\""), stopEvent("question", "/w/epic", "どちらにしますか？")));
    // Neither GitHub's events are a session's, nor a session's one of theirs.
    try t.expect(!try matches(a, try sessionTrigger(a, "/w/epic", ""), reviewEvent()));
    try t.expect(!try matches(a, try trigger(a, "{\"type\":\"review\",\"repo\":\"o/r\"}"), ended));

    // The folder as its symbolic links lead: a session may have been started through one.
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-automations-");
    defer dir.deinit();
    const real = try std.fs.path.join(a, &.{ dir.path, "real" });
    try fs.makeDirs(t.io, try std.fs.path.join(a, &.{ real, "issue-1" }), 0o700);
    const link = try std.fs.path.join(a, &.{ dir.path, "link" });
    try std.Io.Dir.cwd().symLink(t.io, real, link, .{});
    try t.expect(try matches(a, try sessionTrigger(a, real, ""), stopEvent("ended", try std.fs.path.join(a, &.{ link, "issue-1" }), "")));
}

test "an automation of a session that stopped starts in its folder with its values only" {
    var arena: Scratch = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const session = try sessionTrigger(a, "/w", "\"state\":\"ended\",\"body\":\"❓\"");
    const worktree: Folder = .worktree;
    const prompt = "{session}（{title}）が {cwd} で止まった";
    try t.expectEqual(null, try check(a, "answer", session, worktree, prompt));
    try t.expectEqualStrings("s1（#241 直す）が /w/1 で止まった", try am.fill(a, prompt, stopEvent("ended", "/w/1", "")));
    const review = try trigger(a, "{\"type\":\"review\",\"repo\":\"o/r\"}");
    const at = try trigger(a, "{\"type\":\"schedule\",\"at\":\"09:00\"}");
    const folder: Folder = .{ .path = "/w" };
    const Wrong = struct { Trigger, Folder, []const u8 };
    for ([_]Wrong{
        // No pull request's values for a session, nor a session's for the rest.
        .{ session, worktree, "{number}" },
        .{ session, worktree, "{branch}" },
        .{ session, worktree, "{url}" },
        .{ review, worktree, "{session}" },
        .{ review, worktree, "{cwd}" },
        .{ at, folder, "{title}" },
        .{ try sessionTrigger(a, "w", ""), worktree, "p" },
        .{ try sessionTrigger(a, "/w", "\"body\":\"\""), worktree, "p" },
        .{ try sessionTrigger(a, "/w", "\"state\":\"asleep\""), worktree, "p" },
    }) |w| try t.expect(try check(a, "answer", w[0], w[1], w[2]) != null);
}
