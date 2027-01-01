// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's sessions (codex_sessions/tests.rs), continued: what an input switches (Fast, Plan, a goal and the
//! orchestration tools, 4rtofl/Gasho.Daemon#585), and the background commands of a turn.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const h = @import("sessions_testing.zig");
const second = @import("sessions_test_2.zig");
const Setup = h.Setup;
const Value = h.Value;
const Reply = h.Reply;
const Server = h.FakeAppServer;
const CodexSessions = h.CodexSessions;
const THREAD = h.THREAD;
const said = h.said;
const pause = h.pause;
const went = h.went;
const wentWithout = h.wentWithout;
const sessions_mod = @import("sessions.zig");
const state = @import("sessions_thread.zig");
const mcp = @import("../visual/mcp.zig");
const session_args = @import("../session/session_args.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");

const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;
const kept0 = second.kept0;

fn finishTurn(t: *Setup, turn: []const u8) !void {
    t.notify("turn/completed", try std.fmt.allocPrint(t.arena, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"completed\",\"items\":[]}}}}", .{turn}));
    t.idle();
    try t.untilStatus(.idle);
}

const SETTINGS = "thread/settings/update";

/// Codex's list of models, of which only "gpt-a" has Fast (as model/list of 0.180.0 tells it), and threads that start
/// on it; a thread on "gpt-a", with the models read.
fn onAFastModel() !*Setup {
    const t = try Setup.init();
    errdefer t.deinit();
    t.reply("model/list",
        \\{"data":[{"id":"gpt-a","model":"gpt-a","displayName":"GPT-A",
        \\"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}],
        \\"serviceTiers":[{"id":"priority","name":"Fast","description":"1.5x speed"}]},
        \\{"id":"gpt-b","model":"gpt-b","displayName":"GPT-B","supportedReasoningEfforts":[{"reasoningEffort":"high"}],
        \\"serviceTiers":[]}],"nextCursor":null}
    );
    t.on("thread/start", struct {
        fn call(s: *Setup, a: Allocator, params: Value, _: *Server) Reply {
            return .{ .ok = s.parse(std.fmt.allocPrint(a,
                \\{{"thread":{{"id":"thread-1","cwd":"{s}","status":{{"type":"idle"}},"name":null}},"model":"gpt-a","reasoningEffort":"high"}}
            , .{Value.asString(params.get("cwd")).?}) catch @panic("oom")) };
        }
    }.call);
    try t.launch();
    try t.until("the models", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.sessions.models(s.arena) != null;
        }
    }.ok);
    return t;
}

fn fast(text: []const u8, on: bool) h.Input {
    return .{ .text = text, .fast = on };
}

fn plan(text: []const u8, on: bool) h.Input {
    return .{ .text = text, .plan = on };
}

fn goal(text: []const u8) h.Input {
    return .{ .text = text, .goal = true };
}

fn orchestrating(text: []const u8, on: bool) h.Input {
    return .{ .text = text, .orchestration = on };
}

fn expectOrder(t: *Setup, methods: []const []const u8, from: usize, expected: []const []const u8) !void {
    // The stand records what it reads on its own task: under load it may be behind the caller.
    var all = t.server.order(t.arena, methods);
    for (0..1000) |_| {
        if (all.len >= from + expected.len) break;
        try std.testing.io.sleep(.fromMilliseconds(5), .awake);
        all = t.server.order(t.arena, methods);
    }
    const got = all[@min(from, all.len)..];
    try expectEqual(expected.len, got.len);
    for (expected, got) |x, m| try expectEqualStrings(x, m);
}

fn isFast(t: *Setup) bool {
    return t.info().fast == true;
}

fn notFast(t: *Setup) bool {
    return t.info().fast == null;
}

test "an_input_switches_the_thread_to_fast_and_back_and_it_shows" {
    const t = try onAFastModel();
    defer t.deinit();
    const models = t.sessions.models(t.arena).?;
    try expectEqual(@as(usize, 2), models.len);
    try expectEqual(@as(?bool, true), models[0].fast);
    try expectEqual(@as(?bool, null), models[1].fast);
    try expect(t.info().fast == null);

    try went(try t.input(fast("一つめ", true)));
    try expectEqual(@as(usize, 1), t.count(SETTINGS));
    try t.expectJson("{\"threadId\":\"thread-1\",\"serviceTier\":\"priority\"}", t.called(SETTINGS)[0]);
    try expectOrder(t, &.{ SETTINGS, "turn/start" }, 0, &.{ SETTINGS, "turn/start" });
    try expectEqualStrings("一つめ", t.textOfInput(t.called("turn/start")[0]));
    try expect(isFast(t));
    try expectEqual(true, kept0(t).get("fast").?.bool);
    try finishTurn(t, "turn-1");

    // It stays until it is switched back.
    try went(try t.input(said("二つめ")));
    try expectEqual(@as(usize, 1), t.count(SETTINGS));
    try expect(isFast(t));
    try finishTurn(t, "turn-2");
    try went(try t.input(fast("三つめ", false)));
    try t.expectJson("{\"threadId\":\"thread-1\",\"serviceTier\":null}", t.called(SETTINGS)[1]);
    try expect(notFast(t));
    try expect(kept0(t).get("fast") == null);

    // What Codex says of it, switched elsewhere, shows too.
    t.notify("thread/settings/updated", "{\"threadSettings\":{\"serviceTier\":\"priority\"}}");
    try t.until("the tier", 5000, isFast);
    t.notify("thread/settings/updated", "{\"threadSettings\":{\"serviceTier\":\"default\"}}");
    try t.until("the tier", 5000, notFast);
}

test "fast_asked_for_on_a_model_without_it_is_left_and_the_text_goes" {
    const t = try onAFastModel();
    defer t.deinit();
    var first_input = fast("一つめ", true);
    first_input.model = "gpt-b";
    try wentWithout(try t.input(first_input), .fast, "GPT-B");
    try finishTurn(t, "turn-1");
    // The thread runs on it now.
    try wentWithout(try t.input(fast("二つめ", true)), .fast, "GPT-B");
    try expectEqual(@as(usize, 0), t.count(SETTINGS));
    try expectEqual(@as(usize, 2), t.count("turn/start"));
    try expect(t.info().fast == null);
}

fn mode(t: *Setup, name: []const u8, model: []const u8) []const u8 {
    return std.fmt.allocPrint(t.arena,
        \\{{"threadId":"thread-1","collaborationMode":{{"mode":"{s}",
        \\"settings":{{"model":"{s}","reasoning_effort":"high","developer_instructions":null}}}}}}
    , .{ name, model }) catch @panic("oom");
}

fn planning(t: *Setup) bool {
    return t.info().plan == true;
}

fn notPlanning(t: *Setup) bool {
    return t.info().plan == null;
}

test "an_input_switches_the_thread_to_plan_and_back_and_what_codex_leaves_by_itself_shows" {
    const t = try onAFastModel();
    defer t.deinit();
    try went(try t.input(plan("計画して", true)));
    try expectEqual(@as(usize, 1), t.count(SETTINGS));
    try t.expectJson(mode(t, "plan", "gpt-a"), t.called(SETTINGS)[0]);
    try expectOrder(t, &.{ SETTINGS, "turn/start" }, 0, &.{ SETTINGS, "turn/start" });
    try expect(planning(t));
    try expectEqual(true, kept0(t).get("plan").?.bool);
    try finishTurn(t, "turn-1");
    try went(try t.input(said("続けて")));
    try expectEqual(@as(usize, 1), t.count(SETTINGS));
    try expect(planning(t));
    try finishTurn(t, "turn-2");

    var to_b = plan("進めて", false);
    to_b.model = "gpt-b";
    try went(try t.input(to_b));
    try t.expectJson(mode(t, "default", "gpt-b"), t.called(SETTINGS)[1]);
    try expect(notPlanning(t));
    try expect(kept0(t).get("plan") == null);

    // Codex goes into it, and leaves it, by itself.
    t.notify("thread/settings/updated", "{\"threadSettings\":{\"collaborationMode\":{\"mode\":\"plan\"}}}");
    try t.until("the mode", 5000, planning);
    t.notify("thread/settings/updated", "{\"threadSettings\":{\"collaborationMode\":{\"mode\":\"default\"}}}");
    try t.until("the mode", 5000, notPlanning);
}

test "what_codex_does_not_switch_is_left_with_why_and_the_text_goes" {
    const t = try onAFastModel();
    defer t.deinit();
    t.on(SETTINGS, struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            if (params.get("collaborationMode") != null) return .{ .err = "requires experimentalApi" };
            return .{ .ok = s.parse("{}") };
        }
    }.call);
    var both = plan("計画して", true);
    both.fast = true;
    try wentWithout(try t.input(both), .plan, "requires experimentalApi");
    try expect(isFast(t) and notPlanning(t));
    try expectEqualStrings("計画して", t.textOfInput(t.called("turn/start")[0]));
    try expect(kept0(t).get("inputs") == null);
}

test "fast_and_plan_show_again_after_gasho_daemon_and_the_thread_come_back" {
    const t = try onAFastModel();
    defer t.deinit();
    var both = plan("計画して", true);
    both.fast = true;
    try went(try t.input(both));
    try finishTurn(t, "turn-1");
    try t.sessions.hibernateIdle(0);
    t.server.dropClients();
    const again = t.remake();
    try again.load();
    try expect(isFast(t) and planning(t));
    // What Codex says of the thread once it is loaded again goes before what was kept.
    t.reply("thread/resume",
        \\{"thread":{"id":"thread-1","cwd":"/work","status":{"type":"idle"}},"model":"gpt-a","serviceTier":"priority",
        \\"collaborationMode":{"mode":"default"}}
    );
    again.wake(THREAD);
    try t.until("loaded again", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.info().hibernation == null;
        }
    }.ok);
    try expect(isFast(t) and notPlanning(t));
}

test "a_text_sent_as_a_goal_becomes_the_threads_goal_and_the_next_one_is_a_message" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try went(try t.input(goal("試験が通るまで直す")));
    try expectEqualStrings("試験が通るまで直す", t.textOfInput(t.called("turn/start")[0]));
    try expectEqual(@as(usize, 1), t.count("thread/goal/set"));
    try t.expectJson("{\"threadId\":\"thread-1\",\"objective\":\"試験が通るまで直す\",\"status\":\"active\"}", t.called("thread/goal/set")[0]);
    try expectOrder(t, &.{ "turn/start", "thread/goal/set" }, 0, &.{ "turn/start", "thread/goal/set" });
    try finishTurn(t, "turn-1");
    try went(try t.input(said("ありがとう")));
    try expectEqual(@as(usize, 2), t.count("turn/start"));
    try expectEqual(@as(usize, 1), t.count("thread/goal/set"));
}

test "a_goal_is_set_when_its_turn_ended_first_and_one_codex_refuses_leaves_the_message_sent_once" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // The turn ends before turn/start is answered.
    t.on("turn/start", struct {
        fn call(s: *Setup, a: Allocator, _: Value, server: *Server) Reply {
            const turn = std.fmt.allocPrint(a, "{{\"turn\":{{\"id\":\"turn-{d}\",\"status\":\"completed\"}}}}", .{server.count("turn/start")}) catch @panic("oom");
            s.notify("turn/completed", turn);
            s.idle();
            return .{ .ok = s.parse(turn) };
        }
    }.call);
    try went(try t.input(goal("一つめ")));
    try expectEqual(@as(usize, 1), t.count("thread/goal/set"));

    t.refuse("thread/goal/set", "goals are disabled");
    const r = try t.input(goal("二つめ"));
    try wentWithout(r, .goal, "goals are disabled");
    try expectEqual(@as(?bool, false), r.queued);
    try expectEqual(@as(usize, 2), t.count("turn/start"));
    try expect(kept0(t).get("inputs") == null);
}

// ---- the orchestration tools switched by an input ----

/// A Setup whose sessions have a key for the tools that gasho-daemon answers.
const Keyed = struct {
    t: *Setup,
    keys: *session_args.OneKey,

    fn init() !Keyed {
        const keys = try testing.allocator.create(session_args.OneKey);
        keys.* = .{ .gpa = testing.allocator };
        const t = try Setup.init();
        t.screen_keys = keys.keys();
        _ = t.remake();
        return .{ .t = t, .keys = keys };
    }

    fn deinit(k: Keyed) void {
        k.t.deinit();
        k.keys.deinit();
        testing.allocator.destroy(k.keys);
    }
};

/// What the thread was told as the developer's.
fn rulesTold(t: *Setup) []const []const u8 {
    const all = t.called("thread/inject_items");
    const out = t.arena.alloc([]const u8, all.len) catch @panic("oom");
    for (all, out) |c, *o| {
        const item = Value.asArray(c.get("items")).?[0];
        o.* = Value.asString(Value.asArray(item.get("content")).?[0].get("text")).?;
    }
    return out;
}

/// The words of the tools the thread was loaded with, each time it was loaded again (null without Gasho's server).
fn expectLoadedWith(t: *Setup, expected: []const ?[]const u8) !void {
    const all = t.called("thread/resume");
    try expectEqual(expected.len, all.len);
    for (expected, all) |x, c| {
        const args = t.at(c, &.{ "config", "mcp_servers.gasho", "args" });
        const got: ?[]const u8 = if (args) |a| Value.asString(Value.asArray(a).?[2]) else null;
        if (x) |w| try expectEqualStrings(w, got.?) else try expect(got == null);
    }
}

const SWITCHING = [_][]const u8{ "thread/start", "thread/unsubscribe", "thread/resume", "thread/inject_items", "turn/start" };
const RELOADED = [_][]const u8{ "thread/unsubscribe", "thread/resume", "thread/inject_items", "turn/start" };

fn offIn(t: *Setup) bool {
    return t.sessions.orchestration(THREAD) == false and t.info().orchestration == null;
}

test "a_thread_started_without_the_orchestration_tools_has_them_and_the_rule_before_the_message_that_asks" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    try t.launch();
    try went(try t.input(said("一つめ")));
    try finishTurn(t, "turn-1");
    try expect(t.sessions.orchestration(THREAD) == null and t.info().orchestration == null);

    try went(try t.input(orchestrating("任せて", true)));
    // The same thread, loaded again with them: Codex takes a thread's MCP servers only then.
    try expectOrder(t, &SWITCHING, 2, &RELOADED);
    try expectEqualStrings(THREAD, t.str(t.called("thread/resume")[0], &.{"threadId"}).?);
    try expectLoadedWith(t, &.{"orchestration"});
    try expectEqual(@as(usize, 1), rulesTold(t).len);
    try expect(std.mem.endsWith(u8, rulesTold(t)[0], mcp.ORCHESTRATION_RULE_TEXT));
    try expectEqualStrings("任せて", t.textOfInput(t.called("turn/start")[1]));
    try expectEqual(@as(?bool, true), t.sessions.orchestration(THREAD));
    try expectEqual(@as(?bool, true), t.info().orchestration);
    try finishTurn(t, "turn-2");
    // Told once.
    try went(try t.input(orchestrating("続けて", true)));
    try expectEqual(@as(usize, 1), rulesTold(t).len);
    try expectEqual(@as(usize, 1), t.count("thread/resume"));
}

test "a_thread_nothing_was_said_in_is_told_the_rule_first_for_codex_to_have_one_to_load_again" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    try t.launch();
    try went(try t.input(orchestrating("任せて", true)));
    try expectOrder(t, &SWITCHING, 0, &.{ "thread/start", "thread/inject_items", "thread/unsubscribe", "thread/resume", "turn/start" });
    try expectEqual(@as(usize, 1), rulesTold(t).len);
    try expectEqual(@as(?bool, true), t.sessions.orchestration(THREAD));
}

test "orchestration_switched_off_and_on_again_stays_so_over_hibernation_a_restart_and_a_fork" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    _ = try t.launchWith(.{ .cwd = "/work", .options = .{ .orchestration = true } });
    try expectEqual(@as(?bool, true), t.info().orchestration);
    // It has them, and the rule, since its start: nothing to do.
    try went(try t.input(orchestrating("一つめ", true)));
    try finishTurn(t, "turn-1");
    try went(try t.input(orchestrating("二つめ", false)));
    try finishTurn(t, "turn-2");
    try expect(offIn(t));
    try expectEqual(@as(usize, 0), rulesTold(t).len);
    try expectEqual(@as(usize, 0), t.count("thread/resume"));

    try t.sessions.hibernateIdle(0);
    t.server.dropClients();
    const again = t.remake();
    try again.load();
    try expect(offIn(t));
    try went(try t.input(said("続き")));
    try t.untilCalled("turn/start", 3);
    try expect(offIn(t));
    // It still has the tools, which refuse: only a call tells the model so.
    try expectLoadedWith(t, &.{"orchestration"});
    var why: Why = .{};
    try expectEqualStrings("fork-1", try again.fork(t.arena, THREAD, "コピー", null, &why));
    try expectEqual(@as(?bool, false), again.orchestration("fork-1"));

    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-3\",\"status\":\"completed\",\"items\":[]}}");
    t.idle();
    try t.until("idle", 5000, struct {
        fn ok(s: *Setup) bool {
            for (s.sessions.sessions(s.arena)) |x| {
                if (std.mem.eql(u8, x.session_id, THREAD) and x.status == .idle) return true;
            }
            return false;
        }
    }.ok);
    try went(try t.input(orchestrating("また任せて", true)));
    try expectEqual(@as(?bool, true), again.orchestration(THREAD));
    // It has the rule already: only that they answer again is told.
    const told = rulesTold(t);
    try expectEqual(@as(usize, 1), told.len);
    try expect(!h.contains(told[0], mcp.ORCHESTRATION_RULE_TEXT));
    try expectEqual(@as(usize, 1), t.count("thread/resume"));
}

test "a_hibernated_thread_is_loaded_again_with_the_orchestration_tools_an_input_asks_for" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    try t.launch();
    try went(try t.input(said("一つめ")));
    try finishTurn(t, "turn-1");
    try t.sessions.hibernateIdle(0);
    const r = try t.input(orchestrating("任せて", true));
    try expect(r.ok and r.queued == true);
    try t.untilCalled("turn/start", 2);
    // First as it was, as any input wakes it: what then keeps the tools from it is told as for one that was not asleep.
    try expectLoadedWith(t, &.{ null, "orchestration" });
    try expectEqual(@as(usize, 1), rulesTold(t).len);
    try expectOrder(t, &SWITCHING, 4, &RELOADED);
    try expectEqual(@as(?bool, true), t.sessions.orchestration(THREAD));
}

test "a_thread_that_cannot_be_loaded_again_with_the_orchestration_tools_goes_on_without_them" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    try t.launch();
    try went(try t.input(said("一つめ")));
    try finishTurn(t, "turn-1");
    t.on("thread/resume", struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            if (s.at(params, &.{ "config", "mcp_servers.gasho" }) != null) return .{ .err = "cannot start the server" };
            return .{ .ok = s.parse("{\"thread\":{\"id\":\"thread-1\",\"cwd\":\"/work\",\"status\":{\"type\":\"idle\"}},\"model\":\"gpt-test\"}") };
        }
    }.call);
    try wentWithout(try t.input(orchestrating("任せて", true)), .orchestration, "cannot start the server");
    try expectEqualStrings("任せて", t.textOfInput(t.called("turn/start")[1]));
    try expect(t.sessions.orchestration(THREAD) == null and t.info().orchestration == null);
    try expectEqual(@as(usize, 0), rulesTold(t).len);
    try finishTurn(t, "turn-2");

    // Not even without them: the message waits, and the session says why.
    t.refuse("thread/resume", "no rollout found");
    const r = try t.input(orchestrating("もう一度", true));
    try wentWithout(r, .orchestration, "no rollout found");
    try expectEqual(@as(?bool, true), r.queued);
    const s = t.info();
    try expectEqual(p.SessionInfoHibernation.hibernated, s.hibernation.?);
    try expect(h.contains(s.resume_error.?, "no rollout found"));
    try expectEqualStrings("もう一度", t.str(Value.asArray(kept0(t).get("inputs")).?[0], &.{"text"}).?);
    try expectEqual(@as(usize, 2), t.count("turn/start"));
}

fn oneTask(t: *Setup) bool {
    const b = t.info().background orelse return false;
    return b.len == 1;
}

const DEV_SERVER = "{\"turnId\":\"turn-1\",\"item\":{\"type\":\"commandExecution\",\"id\":\"c1\",\"command\":\"npm run dev\",\"status\":\"inProgress\"}}";

// Loading a thread again ends what runs in its background (seen of 0.180.0).
test "a_thread_with_work_in_the_background_is_not_loaded_again_for_the_orchestration_tools" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    try t.launch();
    try went(try t.input(said("一つめ")));
    t.notify("item/started", DEV_SERVER);
    try finishTurn(t, "turn-1");
    try t.until("the work", 5000, oneTask);
    try wentWithout(try t.input(orchestrating("任せて", true)), .orchestration, "バックグラウンド");
    try expectEqual(@as(usize, 0), t.count("thread/unsubscribe"));
    try expectEqual(@as(usize, 2), t.count("turn/start"));
}

fn onePending(t: *Setup) bool {
    return t.info().pending_inputs == 1;
}

// The screen asks for them with each input until the session says it has them.
test "inputs_that_waited_are_given_the_orchestration_tools_once_and_do_not_undo_switching_them_off" {
    for ([_]bool{ false, true }) |off| {
        const k = try Keyed.init();
        defer k.deinit();
        const t = k.t;
        try t.launch();
        try went(try t.input(said("一つめ")));
        for ([_][]const u8{ "任せて", "続けて" }) |text| {
            const r = try t.input(orchestrating(text, true));
            try expect(r.ok and r.queued == true and r.unapplied == null);
        }
        t.idle();
        try t.until("one left", 5000, onePending);
        if (off) try went(try t.input(orchestrating("やめて", false)));
        t.idle();
        try t.untilCalled("turn/start", 3);
        const turns = t.called("turn/start");
        try expectEqualStrings("任せて", t.textOfInput(turns[1]));
        try expectEqualStrings("続けて", t.textOfInput(turns[2]));
        try expectEqual(@as(usize, 1), t.count("thread/unsubscribe"));
        try expectEqual(@as(usize, 1), t.count("thread/resume"));
        try expectEqual(@as(usize, 1), rulesTold(t).len);
        try expectEqual(@as(?bool, !off), t.sessions.orchestration(THREAD));
    }
}

test "an_input_that_waited_is_not_said_to_go_without_the_orchestration_tools_the_thread_has" {
    const k = try Keyed.init();
    defer k.deinit();
    const t = k.t;
    try t.launch();
    try went(try t.input(orchestrating("任せて", true)));
    t.notify("item/started", DEV_SERVER);
    try finishTurn(t, "turn-1");
    try t.until("the work", 5000, oneTask);
    t.sessions.mutex.lockUncancelable(testing.io);
    const thread = t.sessions.inner.threads.get(THREAD).?;
    try thread.queue.append(testing.allocator, state.Queued.create(testing.allocator, orchestrating("続けて", true)));
    const serial = thread.serial;
    t.sessions.mutex.unlock(testing.io);
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const sent = try t.sessions.flush(arena.allocator(), THREAD, serial);
    try expect(sent.refused == null);
    try expectEqual(@as(usize, 0), sent.left.items.len);
    try expectEqualStrings("続けて", t.textOfInput(t.called("turn/start")[1]));
    try expectEqual(@as(usize, 1), t.count("thread/unsubscribe"));
    try expectEqual(@as(?bool, true), t.sessions.orchestration(THREAD));
}

// The mock of Codex (mock_agents/codex.rs, not in the Zig version yet) leaves the commands of its scenario
// "background" running when its turn ends, as Codex does: they are listed in the background, then each ends
// (4rtofl/Gasho.Daemon#216). Here the fake app-server does the same.
test "the_mock_of_codexs_commands_in_the_background_are_listed_until_they_end" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try expect((try t.input(said("/mock:background"))).ok);
    const item = struct {
        fn send(s: *Setup, comptime method: []const u8, comptime id: []const u8, comptime command: []const u8, comptime status: []const u8) void {
            s.notify(method, "{\"turnId\":\"turn-1\",\"item\":{\"type\":\"commandExecution\",\"id\":\"" ++ id ++
                "\",\"command\":\"" ++ command ++ "\",\"source\":\"unifiedExecStartup\",\"status\":\"" ++ status ++ "\"}}");
        }
    }.send;
    item(t, "item/started", "c1", "npm test", "inProgress");
    item(t, "item/started", "c2", "npm run build", "inProgress");
    try finishTurn(t, "turn-1");
    try t.until("both listed", 10_000, struct {
        fn ok(s: *Setup) bool {
            const b = s.info().background orelse return false;
            return b.len == 2;
        }
    }.ok);
    const listed = t.info().background.?;
    try expectEqual(p.BackgroundTaskKind.shell, listed[0].kind);
    try expectEqualStrings("npm test", listed[0].title);
    try expectEqual(p.BackgroundTaskKind.shell, listed[1].kind);
    try expectEqualStrings("npm run build", listed[1].title);
    try expectEqual(p.SessionStatus.idle, t.info().status);
    item(t, "item/completed", "c1", "npm test", "completed");
    try t.until("one left", 10_000, oneTask);
    try expectEqualStrings("npm run build", t.info().background.?[0].title);
    item(t, "item/completed", "c2", "npm run build", "completed");
    try t.until("none left", 10_000, struct {
        fn ok(s: *Setup) bool {
            return s.info().background == null;
        }
    }.ok);
}
