// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/automations/tests.rs: the automations run by the daemon against a fake gh, with the start of a session
//! recorded in its place (State.started).

const std = @import("std");
const t = std.testing;
const Io = std.Io;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const hooks = @import("../core/hooks.zig");
const managed = @import("../session/managed.zig");
const session_area = @import("../session/area.zig");
const run = @import("automations_run.zig");
const am = @import("automations.zig");
const world = @import("automations_world.zig");

const io = t.io;
const World = world.World;
const at = world.at;
const text = world.text;
const ok = world.ok;

const TRIAGE = "{\"name\":\"triage\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"Approver\",\"body\":\"判定: ❌ Reject\"},\"folder\":{\"type\":\"worktree\"},\"prompt\":\"/auto-review-triage {number}\"}";
const DAY: i64 = 24 * 3600 * 1000;

/// A pull request updated with these reviews, its title `title`.
fn prWith(w: *World, number: i64, branch: []const u8, title: []const u8, updated_at: []const u8, reviews: []const u8) []const u8 {
    return w.fmt("{{\"updated\":{{\"nodes\":[{{\"__typename\":\"PullRequest\",\"number\":{0d},\"title\":\"{1s}\",\"url\":\"https://github.com/O/R/pull/{0d}\",\"updatedAt\":\"{2s}\",\"headRefName\":\"{3s}\",\"isCrossRepository\":false,\"reviews\":{{\"nodes\":[{4s}]}},\"comments\":{{\"nodes\":[]}}}}]}}}}", .{ number, title, updated_at, branch, reviews });
}

fn prWithReviews(w: *World, number: i64, branch: []const u8, reviews: []const u8) []const u8 {
    return prWith(w, number, branch, "直す", w.iso(util.nowMs()), reviews);
}

fn review(w: *World, id: []const u8, body: []const u8, when: i64) []const u8 {
    return w.fmt("{{\"id\":\"{s}\",\"url\":\"https://github.com/O/R/pull/12#r\",\"state\":\"COMMENTED\",\"body\":\"{s}\",\"submittedAt\":\"{s}\",\"author\":{{\"login\":\"approver\"}}}}", .{ id, body, w.iso(when) });
}

fn expectStart(w: *World, i: usize, cwd: []const u8, name: []const u8, prompt: []const u8) !void {
    const s = w.starts()[i];
    try t.expectEqualStrings(cwd, s.cwd);
    try t.expectEqualStrings(name, s.name);
    try t.expectEqualStrings(prompt, s.prompt);
}

fn nothing(w: *World) !void {
    try t.expectEqual(0, w.starts().len);
    try t.expectEqual(0, w.runs().len);
}

test "a review that matches starts a session in its pull request's worktree once, also after a restart" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    const soon = util.nowMs() + 1000;
    try w.answer(prWithReviews(&w, 12, "feat/1", w.fmt("{s},{s}", .{ review(&w, "R1", "判定: ✅ Accept", soon), review(&w, "R2", "判定: ❌ Reject です", soon) })));
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try expectStart(&w, 0, "/w/1", "triage #12", "/auto-review-triage 12");
    try t.expect(std.mem.find(u8, w.ghCalls(), "updated=repo:o/r updated:>=") != null);

    // The same review again: nothing more, also from a gasho-daemon started again on the same state folder.
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try w.restart();
    try w.look();
    try t.expectEqual(0, w.starts().len);
    const r = w.runs();
    try t.expectEqual(1, r.len);
    try t.expectEqualStrings("s1", r[0].session_id.?);
    try t.expectEqualStrings("/w/1", r[0].cwd.?);
    try t.expectEqual(12, r[0].event.number.?);
    const x = w.store();
    defer x.release();
    try t.expect(x.s.automations.items[0].v.last_run_at != null);
}

test "a review given while gasho-daemon was stopped starts a session once it runs" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    try w.look();
    // Given after that read, while no gasho-daemon ran.
    try w.answer(prWithReviews(&w, 12, "feat/1", review(&w, "R3", "判定: ❌ Reject", util.nowMs() + 1000)));
    try w.restart();
    try w.look();
    try t.expectEqual(1, w.starts().len);
}

test "an event without a worktree, or over the day's limit, is let pass and recorded" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    const soon = util.nowMs() + 1000;
    try w.answer(prWithReviews(&w, 13, "feat/none", review(&w, "R4", "判定: ❌ Reject", soon)));
    try w.look();
    try t.expectEqual(0, w.starts().len);
    const r = w.runs();
    try t.expectEqual(protocol.AutomationSkip.noWorktree, r[0].skipped.?);
    try t.expect(std.mem.find(u8, r[0].@"error".?, "feat/none") != null);

    // The sessions started today count up to the limit.
    {
        const x = w.store();
        defer x.release();
        for (0..am.DAILY_LIMIT) |i| {
            var one = r[0];
            one.id = w.fmt("x{d}", .{i});
            one.skipped = null;
            one.session_id = w.fmt("x{d}", .{i});
            one.at = util.nowMs();
            try x.s.addRun(one);
        }
    }
    try w.answer(prWithReviews(&w, 12, "feat/1", review(&w, "R5", "判定: ❌ Reject", soon)));
    try w.look();
    try t.expectEqual(0, w.starts().len);
    try t.expectEqual(protocol.AutomationSkip.dailyLimit, w.runs()[0].skipped.?);
}

test "a paused automation starts nothing, and resumed starts on later events only" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = try w.add(TRIAGE);
    try w.t.fromHub(.{ .type = "automation.set", .requestId = "p", .id = text(a, "id"), .enabled = false });
    try t.expectEqual(true, json.Value.asBool(at(try w.lastOf("command.result"), "result.ok")).?);
    const soon = util.nowMs() + 1000;
    try w.answer(prWithReviews(&w, 12, "feat/1", review(&w, "R6", "判定: ❌ Reject", soon)));
    try w.look();
    try nothing(&w);

    // Resumed after the review: the review was given while it was paused.
    try io.sleep(.fromMilliseconds(1100), .awake);
    const r = try w.control("automation.set", "{\"id\":\"triage\",\"enabled\":true}");
    try t.expectEqual(true, json.Value.asBool(at(r, "automation.enabled")).?);
    try w.look();
    try t.expectEqual(0, w.starts().len);
}

test "the list is told and the Gasho server's requests are answered whatever the Beta features" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    const list = try w.control("automation.list", "{}");
    try t.expectEqual(true, json.Value.asBool(at(list, "active")).?);
    try t.expectEqual(1, json.Value.asArray(at(list, "automations")).?.len);
    try w.answer(prWithReviews(&w, 12, "feat/1", review(&w, "R7", "判定: ❌ Reject", util.nowMs() + 1000)));
    // No Beta feature told (Stable): the list is told all the same, and the Gasho server's requests answered.
    const told = try w.lastOf("automations");
    try t.expectEqualStrings("triage", text(told, "automations.0.name"));
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try w.t.fromHub(.{ .type = "automation.runs", .requestId = "r2", .id = text(told, "automations.0.id"), .limit = 10 });
    const r = try w.lastOf("command.result");
    try t.expectEqualStrings("s1", text(r, "result.automationRuns.0.sessionId"));
}

test "a schedule runs once for the last time passed, in its folder" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const folder = w.t.dir;
    _ = try w.add(w.fmt("{{\"name\":\"morning\",\"trigger\":{{\"type\":\"schedule\",\"at\":\"00:00\"}},\"folder\":{{\"type\":\"path\",\"path\":\"{s}\"}},\"prompt\":\"/status-brief\"}}", .{folder}));
    // Added two days before: the last midnight has passed since.
    try w.edit(0, {}, struct {
        fn f(_: void, v: *am.Automation) void {
            v.active_since = util.nowMs() - 2 * DAY;
        }
    }.f);
    try w.look();
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try expectStart(&w, 0, folder, "morning", "/status-brief");
    // A schedule reads nothing on GitHub.
    try t.expectEqualStrings("", w.ghCalls());
}

test "a session that cannot start is recorded with why" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // The real start: this daemon cannot make terminals.
    w.d().system.automations.started = null;
    _ = try w.add(TRIAGE);
    try w.answer(prWithReviews(&w, 12, "feat/1", review(&w, "R8", "判定: ❌ Reject", util.nowMs() + 1000)));
    try w.look();
    const r = w.runs();
    try t.expectEqual(protocol.AutomationSkip.launchFailed, r[0].skipped.?);
    try t.expectEqual(null, r[0].session_id);
    try t.expect(r[0].@"error" != null);
}

test "an error of GitHub is told on the automation, and the read is done again" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    try w.t.write(try w.t.path("answer.json", .{}), "{\"errors\":[{\"message\":\"Could not resolve to a Repository\"}]}");
    try w.look();
    const told = try w.lastOf("automations");
    try t.expect(std.mem.find(u8, text(told, "automations.0.error"), "Could not resolve") != null);
    {
        const x = w.store();
        defer x.release();
        try t.expectEqual(0, x.s.events.read.map.count());
    }
    try w.answer("{}");
    try w.look();
    try t.expectEqualStrings("", text(try w.lastOf("automations"), "automations.0.error"));
}

// A read of GitHub that lists a whole page goes on from the last one it listed: a review given before that on a pull
// request of the next page starts a session too, once.
test "a review on a pull request after a whole page starts a session once" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    // Made an hour ago; the events are of the last 50 minutes, as after gasho-daemon was stopped.
    const t0 = util.nowMs() - 50 * 60_000;
    try w.edit(0, t0, struct {
        fn f(x: i64, v: *am.Automation) void {
            v.active_since = x - 10 * 60_000;
        }
    }.f);
    var page: std.ArrayList(u8) = .empty;
    for (0..50) |i| {
        try page.print(w.al(), "{s}{{\"__typename\":\"PullRequest\",\"number\":{d},\"title\":\"x\",\"url\":\"https://github.com/O/R/pull/100\",\"updatedAt\":\"{s}\",\"headRefName\":\"main\",\"isCrossRepository\":false,\"reviews\":{{\"nodes\":[]}},\"comments\":{{\"nodes\":[]}}}}", .{ if (i > 0) "," else "", 100 + i, w.iso(t0 + 60_000 + @as(i64, @intCast(i)) * 1000) });
    }
    try w.answer(w.fmt("{{\"updated\":{{\"nodes\":[{s}]}}}}", .{page.items}));
    try w.look();
    try t.expectEqual(0, w.starts().len);

    try w.answer(prWith(&w, 12, "feat/1", "直す", w.iso(t0 + 200_000), review(&w, "R1", "判定: ❌ Reject", t0 + 10_000)));
    try w.look();
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try expectStart(&w, 0, "/w/1", "triage #12", "/auto-review-triage 12");
}

// The end of a pull request's checks is read anew each time, and its time moves on when a check ends again (run again)
// after the event was done with: it does not start a second session once the first time is forgotten, 8 days on.
test "checks that end again on the same commit do not start a session again days after" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = try w.add("{\"name\":\"ci\",\"trigger\":{\"type\":\"checks\",\"repo\":\"o/r\",\"conclusion\":\"failure\"},\"folder\":{\"type\":\"worktree\"},\"prompt\":\"/fix {number}\"}");
    const now = util.nowMs();
    try w.edit(0, now, struct {
        fn f(x: i64, v: *am.Automation) void {
            v.active_since = x - 9 * DAY;
        }
    }.f);
    {
        const x = w.store();
        defer x.release();
        // Done with when its first check failed, a little over 8 days ago; another one ended 3 minutes later.
        try x.s.events.setDone(w.fmt("{s} checks:o/r#12@abc:failure", .{text(a, "id")}), now - 8 * DAY - 60_000);
        try x.s.events.setRead("o/r", now - 60_000);
    }
    try w.answer(w.fmt("{{\"open\":{{\"nodes\":[{{\"number\":12,\"title\":\"x\",\"url\":\"https://github.com/O/R/pull/12\",\"headRefName\":\"feat/1\",\"isCrossRepository\":false,\"commits\":{{\"nodes\":[{{\"commit\":{{\"oid\":\"abc\",\"statusCheckRollup\":{{\"state\":\"FAILURE\",\"contexts\":{{\"nodes\":[{{\"__typename\":\"CheckRun\",\"completedAt\":\"{s}\"}}]}}}}}}}}]}}}}]}}}}", .{w.iso(now - 8 * DAY + 3 * 60_000)}));
    try w.look();
    try nothing(&w);
}

/// A pull request updated, opened by `author`, with these reviews requested; gh is logged in as "me".
fn prWithRequests(w: *World, number: i64, author: []const u8, requests: []const struct { []const u8, []const u8, i64 }) []const u8 {
    var nodes: std.ArrayList(u8) = .empty;
    for (requests, 0..) |q, i| {
        nodes.print(w.al(), "{s}{{\"id\":\"{s}\",\"createdAt\":\"{s}\",\"requestedReviewer\":{{\"__typename\":\"User\",\"login\":\"{s}\"}}}}", .{ if (i > 0) "," else "", q[0], w.iso(q[2]), q[1] }) catch unreachable;
    }
    return w.fmt("{{\"viewer\":{{\"login\":\"me\"}},\"updated\":{{\"nodes\":[{{\"__typename\":\"PullRequest\",\"number\":{0d},\"title\":\"Epic\",\"url\":\"https://github.com/O/R/pull/{0d}\",\"updatedAt\":\"{1s}\",\"headRefName\":\"feat/1\",\"isCrossRepository\":false,\"author\":{{\"login\":\"{2s}\"}},\"reviews\":{{\"nodes\":[]}},\"comments\":{{\"nodes\":[]}},\"timelineItems\":{{\"nodes\":[{3s}]}}}}]}}}}", .{ number, w.iso(util.nowMs()), author, nodes.items });
}

fn epicReview(chrome: bool, author: []const u8) []const u8 {
    _ = author;
    return if (chrome)
        "{\"name\":\"epic-review\",\"trigger\":{\"type\":\"reviewRequest\",\"repo\":\"o/r\",\"reviewer\":\"@me\"},\"folder\":{\"type\":\"path\",\"path\":\"/\"},\"prompt\":\"/epic-review {number} {author}\",\"chrome\":true}"
    else
        "{\"name\":\"epic-review\",\"trigger\":{\"type\":\"reviewRequest\",\"repo\":\"o/r\",\"reviewer\":\"@me\"},\"folder\":{\"type\":\"path\",\"path\":\"/\"},\"prompt\":\"/epic-review {number} {author}\"}";
}

test "a review requested of me starts a session once for each request, with Claude in Chrome" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = try w.add(epicReview(true, ""));
    try t.expectEqual(true, json.Value.asBool(at(a, "chrome")).?);
    try t.expectEqualStrings("@me", text(a, "trigger.reviewer"));
    const soon = util.nowMs() + 1000;
    try w.answer(prWithRequests(&w, 5, "bot", &.{.{ "RR1", "me", soon }}));
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try expectStart(&w, 0, "/", "epic-review #5", "/epic-review 5 bot");
    try t.expect(w.starts()[0].chrome);
    try t.expect(std.mem.find(u8, w.ghCalls(), "withRequests=true") != null);
    const r = w.runs();
    try t.expectEqual(protocol.AutomationEventKind.reviewRequest, r[0].event.kind);
    try t.expectEqualStrings("me", r[0].event.reviewer.?);
    try t.expectEqualStrings("bot", r[0].event.author.?);

    // The same request read again: nothing more. Requested again: once more.
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try w.answer(prWithRequests(&w, 5, "bot", &.{ .{ "RR1", "me", soon }, .{ "RR2", "me", soon + 1 } }));
    try w.look();
    try t.expectEqual(2, w.starts().len);
    try w.look();
    try t.expectEqual(2, w.starts().len);
}

test "a review requested of another, or on another one's pull request, starts nothing" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add("{\"name\":\"epic-review\",\"trigger\":{\"type\":\"reviewRequest\",\"repo\":\"o/r\",\"reviewer\":\"@me\",\"author\":\"bot\"},\"folder\":{\"type\":\"path\",\"path\":\"/\"},\"prompt\":\"/epic-review {number} {author}\"}");
    const soon = util.nowMs() + 1000;
    try w.answer(prWithRequests(&w, 5, "bot", &.{.{ "RR1", "other", soon }}));
    try w.look();
    try w.answer(prWithRequests(&w, 6, "person", &.{.{ "RR2", "me", soon }}));
    try w.look();
    try nothing(&w);
    // One that matches, without --chrome: started without Claude in Chrome.
    try w.answer(prWithRequests(&w, 7, "bot", &.{.{ "RR3", "me", soon }}));
    try w.look();
    try t.expect(!w.starts()[0].chrome);
}

test "the reviews requested are read only for an automation of a review requested" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add(TRIAGE);
    const list = try w.control("automation.list", "{}");
    try t.expectEqual(true, json.Value.asBool(at(list, "reviewRequestActive")).?);
    const soon = util.nowMs() + 1000;
    try w.answer(prWithRequests(&w, 5, "bot", &.{.{ "RR1", "me", soon }}));
    try w.look();
    try nothing(&w);
    try t.expect(std.mem.find(u8, w.ghCalls(), "withRequests=false") != null);

    _ = try w.add(epicReview(true, ""));
    try w.look();
    try t.expectEqual(1, w.starts().len);
    try t.expect(std.mem.find(u8, w.ghCalls(), "withRequests=true") != null);
}

fn triageWith(w: *World, chrome: []const u8) []const u8 {
    return w.fmt("{s},\"chrome\":{s}}}", .{ TRIAGE[0 .. TRIAGE.len - 1], chrome });
}

test "Claude in Chrome is put on and taken off an automation" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = try w.add(TRIAGE);
    try t.expect(a.get("chrome") == null);
    const id = text(a, "id");
    var r = try w.control("automation.update", w.fmt("{{\"id\":\"{s}\",\"automation\":{s}}}", .{ id, triageWith(&w, "true") }));
    try t.expectEqual(true, json.Value.asBool(at(r, "automation.chrome")).?);
    r = try w.control("automation.update", w.fmt("{{\"id\":\"{s}\",\"automation\":{s}}}", .{ id, TRIAGE }));
    try t.expect(r.get("automation").?.get("chrome") == null);
    r = try w.control("automation.add", w.fmt("{{\"automation\":{s}}}", .{triageWith(&w, "\"yes\"")}));
    try t.expect(!ok(r));
}

// The session a run starts is marked as the automation's (SessionInfo.reactionId; launch_test.zig has it kept).
test "the session of a run is launched marked as the automation's" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const r = try run.launchRequest(a, "a1", "/w/1", "triage #12", false);
    try t.expect(json.Value.eql(try json.parse(a, "{\"op\":\"session.launch\",\"cwd\":\"/w/1\",\"name\":\"triage #12\",\"reactionId\":\"a1\"}"), r));
    try t.expectEqual(true, json.Value.asBool((try run.launchRequest(a, "a1", "/w/1", "review", true)).get("chrome")).?);
}

// ---- the sessions that stopped (--on session; 4rtofl/Gasho.Epic#1251) ----

const Stops = struct {
    w: World,
    holds: std.ArrayList(hooks.Hold) = .empty,

    fn init(s: *Stops) !void {
        try s.w.init();
        s.holds = .empty;
    }

    fn deinit(s: *Stops) void {
        s.release();
        s.holds.deinit(t.allocator);
        s.w.deinit();
    }

    /// Lets the held hooks go, as their connections ending does.
    fn release(s: *Stops) void {
        for (s.holds.items) |h| {
            const r = h.reply;
            r.abandoned.store(true, .release);
            if (r.refs.fetchSub(1, .acq_rel) == 1) {
                if (r.body) |b| r.gpa.free(b);
                r.gpa.destroy(r);
            }
            if (h.done) |d| d.call(d.ctx, io, true);
        }
        s.holds.clearRetainingCapacity();
    }

    fn restart(s: *Stops) !void {
        s.release();
        try s.w.restart();
    }

    fn path(s: *Stops, rest: []const u8) []const u8 {
        return s.w.fmt("{s}/{s}", .{ s.w.t.dir, rest });
    }

    /// A session Gasho started in the folder `cwd`, which is made. Its Claude Code is this process.
    fn session(s: *Stops, id: []const u8, cwd: []const u8) !void {
        try fs.makeDirs(io, cwd, 0o700);
        const l = s.w.d().session.launched.?;
        {
            l.lock();
            defer l.unlock();
            try l.managed.add(.init(id, s.w.fmt("t-{s}", .{id}), std.c.getpid(), cwd, s.w.fmt("{s} の題", .{id})));
        }
        try s.w.t.track(id, cwd);
    }

    /// The state of the sessions, as Claude Code's file of this process has it.
    fn claudeIs(s: *Stops, status: []const u8) !void {
        const dir = s.path("claude/sessions");
        try fs.makeDirs(io, dir, 0o700);
        const pid = std.c.getpid();
        try s.w.t.write(s.w.fmt("{s}/{d}.json", .{ dir, pid }), s.w.fmt("{{\"pid\":{d},\"status\":\"{s}\"}}", .{ pid, status }));
    }

    fn payload(s: *Stops, id: []const u8, event: []const u8, more: []const u8) !json.Value {
        return s.w.parse(s.w.fmt("{{\"hook_event_name\":\"{s}\",\"session_id\":\"{s}\",\"cwd\":\"/w\"{s}{s}}}", .{ event, id, if (more.len > 0) "," else "", more }));
    }

    fn hook(s: *Stops, id: []const u8, event: []const u8, more: []const u8) !void {
        s.w.t.c.onHook(s.w.al(), try s.payload(id, event, more));
    }

    /// The person (or a notification) has the session go on.
    fn goesOn(s: *Stops, id: []const u8) !void {
        try aMoment();
        try s.hook(id, "UserPromptSubmit", "\"prompt\":\"続けて\"");
    }

    fn ends(s: *Stops, id: []const u8, reply: []const u8) !void {
        try s.hook(id, "Stop", s.w.fmt("\"last_assistant_message\":\"{s}\"", .{reply}));
    }

    fn question(s: *Stops, q: []const u8) []const u8 {
        return s.w.fmt("{{\"questions\":[{{\"question\":\"{s}\",\"header\":\"進め方\",\"options\":[{{\"label\":\"A 案\"}},{{\"label\":\"B 案\"}}],\"multiSelect\":false}}]}}", .{q});
    }

    /// The hook of a dialog of Claude Code's, held until it is answered.
    fn asksWith(s: *Stops, id: []const u8, tool: []const u8, tool_input: []const u8) !void {
        const c = s.w.t.c;
        const p = try s.payload(id, "PermissionRequest", s.w.fmt("\"tool_name\":\"{s}\",\"tool_input\":{s}", .{ tool, tool_input }));
        try s.holds.append(t.allocator, c.busy.holdHook(c, s.w.al(), "PermissionRequest", p).?);
    }

    fn asks(s: *Stops, id: []const u8, q: []const u8) !void {
        return s.asksWith(id, "AskUserQuestion", s.question(q));
    }

    /// The person answers the question in the terminal.
    fn answered(s: *Stops, id: []const u8, q: []const u8) !void {
        try aMoment();
        try s.hook(id, "PostToolUse", s.w.fmt("\"tool_name\":\"AskUserQuestion\",\"tool_input\":{s}", .{s.question(q)}));
    }

    fn waiting(s: *Stops, id: []const u8) void {
        const c = s.w.t.c;
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        c.tracked.get(id).?.info.status = .waiting;
    }

    /// Claude's question as the session's transcript has it, with no hook held: as after a restart of gasho-daemon.
    fn asksInTranscript(s: *Stops, id: []const u8, call: []const u8, q: []const u8) !void {
        try aMoment();
        {
            const b = &s.w.t.c.busy;
            b.mutex.lockUncancelable(io);
            defer b.mutex.unlock(io);
            const asked = try b.askedOfTest(id);
            const a = asked.transcript_arena.allocator();
            const input = try json.parse(a, try a.dupe(u8, s.question(q)));
            asked.question = .{ .tool_use_id = try a.dupe(u8, call), .input = input, .at = util.nowMs() };
        }
        s.waiting(id);
    }

    /// An automation of the sessions in `root` that stop so (either way when null), in their folder, with `body`.
    fn onStop(s: *Stops, root: []const u8, state: ?[]const u8, body: ?[]const u8) []const u8 {
        const st = if (state) |x| s.w.fmt(",\"state\":\"{s}\"", .{x}) else "";
        const b = if (body) |x| s.w.fmt(",\"body\":\"{s}\"", .{x}) else "";
        return s.w.fmt("{{\"name\":\"answer-{s}\",\"trigger\":{{\"type\":\"session\",\"in\":\"{s}\"{s}{s}}},\"folder\":{{\"type\":\"worktree\"}},\"prompt\":\"{{session}}（{{title}}）が {{cwd}} で止まった\"}}", .{ state orelse "any", root, st, b });
    }
};

/// The next stop is told from the last one by its time (ms).
fn aMoment() !void {
    try io.sleep(.fromMilliseconds(2), .awake);
}

test "a session that asks a question starts a session in its folder once for each question" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const work = s.path("work");
    const folder = s.path("work/issue-1");
    try s.session("w1", folder);
    _ = try s.w.add(s.onStop(work, "question", null));
    try s.w.lookStops();
    try t.expectEqual(0, s.w.starts().len);

    try s.asks("w1", "どちらの案で進めますか？");
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
    try expectStart(&s.w, 0, folder, "answer-question", s.w.fmt("w1（w1 の題）が {s} で止まった", .{folder}));
    const e = s.w.runs()[0].event;
    try t.expectEqual(protocol.AutomationEventKind.session, e.kind);
    try t.expectEqualStrings("question", e.state.?);
    try t.expectEqualStrings("w1 の題", e.title.?);
    try t.expectEqualStrings("w1", e.session_id.?);
    try t.expectEqualStrings(folder, e.cwd.?);
    try t.expectEqualStrings("w1", text(try s.w.lastOf("automationRun"), "run.event.sessionId"));

    // The same question seen again: nothing more. The next one, though it asks the same: once more.
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
    try s.answered("w1", "どちらの案で進めますか？");
    try s.asks("w1", "どちらの案で進めますか？");
    try s.w.lookStops();
    try s.w.lookStops();
    try t.expectEqual(2, s.w.starts().len);

    // gasho-daemon starts again while it is asked: its hook is gone, and the transcript has it.
    try s.restart();
    try s.session("w1", folder);
    try s.w.lookStops();
    try s.asksInTranscript("w1", "toolu_2", "どちらの案で進めますか？");
    try s.w.lookStops();
    try t.expectEqual(0, s.w.starts().len);
    try s.asksInTranscript("w1", "toolu_3", "どちらの案で進めますか？");
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
}

test "a turn whose last reply has the words starts a session once, and one without them none" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const work = s.path("work");
    try s.session("w1", s.path("work/issue-1"));
    try s.claudeIs("idle");
    _ = try s.w.add(s.onStop(work, "ended", "❓"));

    try s.ends("w1", "✅ 完了: 直した");
    try s.w.lookStops();
    try nothing(&s.w);

    try s.goesOn("w1");
    try s.ends("w1", "❓ 確認: どちらにしますか\\n\\nA 案と B 案があります。");
    try s.w.lookStops();
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
    try t.expectEqualStrings("ended", s.w.runs()[0].event.state.?);

    // The next turn: nothing while it runs, once more when it ends so.
    try s.goesOn("w1");
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
    try s.ends("w1", "❓ 確認: いつ出しますか");
    try s.w.lookStops();
    try t.expectEqual(2, s.w.starts().len);

    // gasho-daemon starts again: the turn is done with.
    try s.restart();
    try s.session("w1", s.path("work/issue-1"));
    try s.w.lookStops();
    try t.expectEqual(0, s.w.starts().len);
}

test "a turn that a hook has go on starts a session once, when Claude is done" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    try s.session("w1", s.path("work"));
    _ = try s.w.add(s.onStop(s.w.t.dir, "ended", "❓"));
    // A Stop hook of the person's sends Claude back to work.
    try s.claudeIs("busy");
    try s.ends("w1", "❓ Which one?");
    try s.w.lookStops();
    try t.expectEqual(0, s.w.starts().len);
    const last = "\"last_assistant_message\":\"❓ 確認: どちらにしますか\",\"stop_hook_active\":true";
    try s.hook("w1", "Stop", last);
    try s.claudeIs("idle");
    try s.w.lookStops();
    // The same end told again, by the person's own hooks.
    try s.hook("w1", "Stop", last);
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
}

test "a turn that ended to go on later by itself starts nothing" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    try s.session("w1", s.path("work"));
    try s.claudeIs("idle");
    _ = try s.w.add(s.onStop(s.w.t.dir, "ended", null));
    const wait = try s.w.parse("{\"op\":\"session.wait\",\"sessionId\":\"w1\",\"for\":\"CI の結果\",\"then\":\"落ちたら直す\"}");
    const r = session_area.onControl(s.w.d(), s.w.al(), "session.wait", wait).?;
    try t.expect(ok(r));
    try s.ends("w1", "⏳ 途中: CI を待っています");
    try s.w.lookStops();
    try nothing(&s.w);
    // What it waited for has come, and it is done.
    try s.goesOn("w1");
    try s.ends("w1", "✅ 完了: 直した");
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
}

test "a session that stops outside the automation's folder starts nothing" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const work = s.path("work");
    try s.session("in", work);
    try s.session("beside", s.path("work-2"));
    try s.session("above", s.w.t.dir);
    try s.claudeIs("idle");
    _ = try s.w.add(s.onStop(work, null, null));
    try s.asks("beside", "どちら？");
    try s.asks("above", "どちら？");
    try s.w.lookStops();
    for ([_][]const u8{ "beside", "above" }) |id| {
        try s.answered(id, "どちら？");
        try s.ends(id, "❓ 確認");
    }
    try s.w.lookStops();
    try nothing(&s.w);
    try s.ends("in", "❓ 確認");
    try s.w.lookStops();
    try t.expectEqual(1, s.w.starts().len);
}

test "a session answered or gone on before the start starts nothing" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    try s.session("w1", s.path("work"));
    try s.claudeIs("idle");
    _ = try s.w.add(s.onStop(s.w.t.dir, null, null));
    // Before the look.
    try s.asks("w1", "どちら？");
    try s.answered("w1", "どちら？");
    try s.w.lookStops();
    try s.ends("w1", "❓ 確認");
    try s.goesOn("w1");
    try s.w.lookStops();
    try nothing(&s.w);

    // Between the look and the start.
    try s.asks("w1", "いつ？");
    var due = try run.stoppedSessions(s.w.d(), s.w.al(), util.nowMs());
    try t.expectEqual(1, due.len);
    try s.answered("w1", "いつ？");
    for (due) |x| try run.runAutomation(s.w.d(), x);
    try s.ends("w1", "❓ 確認");
    due = try run.stoppedSessions(s.w.d(), s.w.al(), util.nowMs());
    try t.expectEqual(1, due.len);
    try s.goesOn("w1");
    for (due) |x| try run.runAutomation(s.w.d(), x);
    try nothing(&s.w);
}

test "the sessions of the automations start nothing when they stop" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const a = try s.w.add(s.onStop(s.w.t.dir, null, null));
    const id = text(a, "id");
    // One an automation started, and the one of an automation's conversation.
    try s.session("ran", s.path("work"));
    {
        const l = s.w.d().session.launched.?;
        l.lock();
        defer l.unlock();
        l.managed.getPtr("ran").?.reaction_id = try l.managed.allocatorOf("ran").?.dupe(u8, id);
    }
    try s.session("chat", s.w.fmt("{s}/{s}", .{ s.w.d().cfg.reactions_dir, id }));
    try s.claudeIs("idle");
    try s.asks("ran", "どちら？");
    try s.asks("chat", "どちら？");
    try s.w.lookStops();
    for ([_][]const u8{ "ran", "chat" }) |x| {
        try s.answered(x, "どちら？");
        try s.ends(x, "❓ 確認");
    }
    try s.w.lookStops();
    try nothing(&s.w);
}

test "a permission and a plan to approve start nothing" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    try s.session("w1", s.path("work"));
    try s.claudeIs("waiting");
    s.waiting("w1");
    _ = try s.w.add(s.onStop(s.w.t.dir, "question", null));
    try s.asksWith("w1", "Bash", "{\"command\":\"rm -rf x\"}");
    try s.asksWith("w1", "ExitPlanMode", "{\"plan\":\"# 計画\\n1. 直す\"}");
    try s.w.lookStops();
    try nothing(&s.w);
}

test "a stopped session's folder that is gone lets the stop pass with why" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const folder = s.path("work/issue-1");
    try s.session("w1", folder);
    _ = try s.w.add(s.onStop(s.path("work"), "question", null));
    try Io.Dir.cwd().deleteTree(io, folder);
    try s.asks("w1", "どちら？");
    try s.w.lookStops();
    try t.expectEqual(0, s.w.starts().len);
    const r = s.w.runs()[0];
    try t.expectEqual(protocol.AutomationSkip.noWorktree, r.skipped.?);
    try t.expect(std.mem.find(u8, r.@"error".?, folder) != null);
}

test "an automation of the sessions that stop needs a folder that is there" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const without = "{\"name\":\"answer-any\",\"trigger\":{\"type\":\"session\"},\"folder\":{\"type\":\"worktree\"},\"prompt\":\"p\"}";
    for ([_][]const u8{ without, s.onStop(s.path("nowhere"), null, null) }) |wrong| {
        const r = try s.w.control("automation.add", s.w.fmt("{{\"automation\":{s}}}", .{wrong}));
        try t.expect(!ok(r));
    }
    const x = s.w.store();
    defer x.release();
    try t.expectEqual(0, x.s.automations.items.len);
}

// The samples of the mocks have automations of a stop: mock_agents is not ported, so what they keep is written here.
test "the mocks' samples of a stop reach the screens, and run when a mock's session asks a question" {
    var s: Stops = undefined;
    try s.init();
    defer s.deinit();
    const folder = s.path("sample");
    try fs.makeDirs(io, folder, 0o700);
    const one = "{{\"id\":\"{s}\",\"name\":\"{s}\",\"trigger\":{{\"type\":\"session\",\"in\":\"{s}\",\"state\":\"{s}\"{s}}},\"folder\":{{\"type\":\"worktree\"}},\"prompt\":\"p\",\"enabled\":true,\"createdAt\":1,\"activeSince\":1}}";
    try s.w.t.write(s.path("automations.json"), s.w.fmt("{{\"automations\":[{s},{s}]}}", .{
        s.w.fmt(one, .{ "q1", "質問", folder, "question", "" }),
        s.w.fmt(one, .{ "e1", "確認", folder, "ended", ",\"body\":\"❓\"" }),
    }));
    try s.w.t.write(s.path("automation-runs.json"), "{\"runs\":[{\"id\":\"r1\",\"automationId\":\"q1\",\"name\":\"質問\",\"at\":1,\"event\":{\"kind\":\"session\",\"at\":1}}]}");
    try s.restart();
    run.emitAutomations(s.w.d());
    const told = try s.w.lastOf("automations");
    try t.expectEqualStrings("question", text(told, "automations.0.trigger.state"));
    try t.expectEqualStrings("ended", text(told, "automations.1.trigger.state"));
    try t.expectEqualStrings("❓", text(told, "automations.1.trigger.body"));
    try s.w.t.fromHub(.{ .type = "automation.runs", .requestId = "r" });
    const kept = try s.w.lastOf("command.result");
    try t.expectEqualStrings("session", text(kept, "result.automationRuns.0.event.kind"));

    try s.session("m1", folder);
    try s.asks("m1", "どの形でまとめますか？");
    try s.w.lookStops();
    const told_run = try s.w.lastOf("automationRun");
    try t.expectEqualStrings("q1", text(told_run, "run.automationId"));
    try t.expectEqualStrings("session", text(told_run, "run.event.kind"));
    try t.expectEqualStrings("question", text(told_run, "run.event.state"));
}

// 4rtofl/Gasho.Epic#1424
test "a title that starts the text of a run is sent without its leading symbols" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try w.add("{\"name\":\"by-title\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"Approver\",\"body\":\"判定: ❌ Reject\"},\"folder\":{\"type\":\"worktree\"},\"prompt\":\"{title} を見て\"}");
    _ = try w.add(TRIAGE);
    try w.answer(prWith(&w, 12, "feat/1", " !/ 直す", w.iso(util.nowMs()), review(&w, "R1", "判定: ❌ Reject", util.nowMs() + 1000)));
    try w.look();
    try t.expectEqual(2, w.starts().len);
    for ([_][]const u8{ "/auto-review-triage 12", "直す を見て" }) |want| {
        var found = false;
        for (w.starts()) |x| {
            if (std.mem.eql(u8, x.prompt, want)) found = true;
        }
        try t.expect(found);
    }
}

// 4rtofl/Gasho.Epic#1424
test "an automation whose text starts with an exclamation mark is listed after a restart" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = try w.add("{\"name\":\"triage\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/r\"},\"folder\":{\"type\":\"worktree\"},\"prompt\":\"!git status {number}\"}");
    const id = text(a, "id");
    try w.restart();
    const r = try w.control("automation.list", "{}");
    try t.expectEqual(1, json.Value.asArray(at(r, "automations")).?.len);
    try t.expectEqualStrings(id, text(r, "automations.0.id"));
    try t.expectEqualStrings("!git status {number}", text(r, "automations.0.prompt"));
    try t.expectEqual(true, json.Value.asBool(at(r, "automations.0.enabled")).?);
}
