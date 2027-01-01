// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's sessions (codex_sessions/tests.rs), continued: the plan's limits, accounts, chats, Gasho's tools, cards,
//! the orchestration tools, subtasks and what an input switches.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const h = @import("sessions_testing.zig");
const first = @import("sessions_test.zig");
const second = @import("sessions_test_2.zig");
const Setup = h.Setup;
const Value = h.Value;
const Reply = h.Reply;
const Server = h.FakeAppServer;
const CodexSessions = h.CodexSessions;
const THREAD = h.THREAD;
const HOME = h.HOME;
const said = h.said;
const typed = h.typed;
const pause = h.pause;
const went = h.went;
const wentWithout = h.wentWithout;
const sessions_mod = @import("sessions.zig");
const state = @import("sessions_thread.zig");
const simplify = @import("../visual/simplify.zig");
const visuals = @import("../visual/visuals.zig");
const mcp = @import("../visual/mcp.zig");
const steps = @import("../session/steps.zig");
const session_args = @import("../session/session_args.zig");
const g = @import("../visual/g2rusl/root.zig");
const check_of = @import("../visual/check.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");

const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;
const expectError = testing.expectError;
const kept = second.kept;
const kept0 = second.kept0;

fn finishTurn(t: *Setup, turn: []const u8) !void {
    t.notify("turn/completed", try std.fmt.allocPrint(t.arena, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"completed\",\"items\":[]}}}}", .{turn}));
    t.idle();
    try t.untilStatus(.idle);
}

// ---- the limits of the plan ----

/// The share of each window of the plan's limits a session shows, and its plan, as text ("" without limits).
fn limitsSeen(t: *Setup, s: p.SessionInfo) []const u8 {
    const l = s.codex_limits orelse return "";
    return std.fmt.allocPrint(t.arena, "{?d}|{?d}|{?s}", .{
        if (l.primary) |w| @as(?f64, w.percent) else null,
        if (l.secondary) |w| @as(?f64, w.percent) else null,
        l.plan,
    }) catch @panic("oom");
}

fn infoBy(t: *Setup, id: []const u8) p.SessionInfo {
    for (t.sessions.sessions(t.arena)) |s| if (std.mem.eql(u8, s.session_id, id)) return s;
    @panic("a session");
}

fn allSee(t: *Setup, n: usize, expected: []const u8) bool {
    const all = t.sessions.sessions(t.arena);
    if (all.len != n) return false;
    for (all) |s| if (!std.mem.eql(u8, limitsSeen(t, s), expected)) return false;
    return true;
}

fn seesIs(t: *Setup, expected: []const u8) bool {
    return std.mem.eql(u8, limitsSeen(t, t.info()), expected);
}

const READ_12 = "{\"rateLimits\":{\"limitId\":\"codex\",\"primary\":{\"usedPercent\":12},\"planType\":\"plus\"}}";
const READ_30_PLUS = "{\"rateLimits\":{\"limitId\":\"codex\",\"primary\":{\"usedPercent\":30},\"planType\":\"plus\"}}";

fn sees12(t: *Setup) bool {
    return seesIs(t, "12|null|plus");
}

test "the_limits_of_the_plan_codex_tells_are_in_every_session_and_follow_its_updates" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("account/rateLimits/read",
        \\{"rateLimits":{"limitId":"codex","primary":{"usedPercent":12,"windowDurationMins":300,"resetsAt":1800000000},
        \\"secondary":{"usedPercent":40,"windowDurationMins":10080,"resetsAt":1800400000},"planType":"plus"}}
    );
    try t.writeFile("[{ \"threadId\": \"thread-1\", \"cwd\": \"/work\" }, { \"threadId\": \"thread-2\", \"cwd\": \"/x\" }]");
    try t.remake().load();
    try t.until("read", 5000, struct {
        fn ok(s: *Setup) bool {
            return allSee(s, 2, "12|40|plus");
        }
    }.ok);
    const primary = t.info().codex_limits.?.primary.?;
    try expectEqual(@as(?i64, 300), primary.minutes);
    try expectEqual(@as(?i64, 1_800_000_000_000), primary.resets_at);

    t.server.notifyAccount("account/rateLimits/updated",
        \\{"rateLimits":{"limitId":"codex","primary":{"usedPercent":15},"secondary":{"usedPercent":41}}}
    );
    try t.until("updated", 5000, struct {
        fn ok(s: *Setup) bool {
            return allSee(s, 2, "15|41|plus");
        }
    }.ok);
}

test "when_codex_tells_no_limits_a_session_goes_on_without_them" {
    for ([_]bool{ false, true }) |fails| {
        const t = try Setup.init();
        defer t.deinit();
        if (fails) t.refuse("account/rateLimits/read", "chatgpt authentication required") else t.reply("account/rateLimits/read", "{}");
        try t.launch();
        try t.untilCalled("account/rateLimits/read", 1);
        try h.expectSent(try t.input(said("続けて")), false);
        try expectEqual(@as(usize, 1), t.count("turn/start"));
        try pause(50);
        try expect(t.info().codex_limits == null);
    }
}

test "a_new_connection_reads_the_limits_again_and_shows_none_when_it_tells_none" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("account/rateLimits/read", READ_12);
    try t.launch();
    try t.until("read", 5000, sees12);

    // The app-server started again with another login: the limits are read again, and what the first told goes.
    const next = [_]struct { answer: ?[]const u8, seen: []const u8 }{
        .{ .answer = "{\"rateLimits\":{\"limitId\":\"codex\",\"primary\":{\"usedPercent\":30},\"planType\":\"pro\"}}", .seen = "30|null|pro" },
        .{ .answer = "{\"rateLimits\":{\"primary\":null,\"secondary\":null}}", .seen = "" },
        .{ .answer = null, .seen = "" },
    };
    for (next, 0..) |n, round| {
        if (n.answer) |a| t.reply("account/rateLimits/read", a) else t.refuse("account/rateLimits/read", "chatgpt authentication required");
        t.server.dropClients();
        try t.untilCalled("account/rateLimits/read", round + 2);
        try t.untilStatus(.idle);
        try pause(50);
        try expectEqualStrings(n.seen, limitsSeen(t, t.info()));
    }
}

test "an_update_told_before_the_answer_to_the_read_stays_and_the_read_gives_its_plan" {
    const t = try Setup.init();
    defer t.deinit();
    t.on("account/rateLimits/read", struct {
        fn call(s: *Setup, _: Allocator, _: Value, server: *Server) Reply {
            server.notifyAccount("account/rateLimits/updated",
                \\{"rateLimits":{"limitId":"codex","primary":{"usedPercent":15}}}
            );
            return .{ .ok = s.parse(READ_12) };
        }
    }.call);
    try t.launch();
    const updated = struct {
        fn ok(s: *Setup) bool {
            return seesIs(s, "15|null|plus");
        }
    }.ok;
    try t.until("read", 5000, updated);
    try pause(50);
    try expect(updated(t));
}

test "the_limits_are_read_now_on_the_running_app_server_and_not_without_one" {
    const t = try Setup.init();
    defer t.deinit();
    try expect(try t.sessions.readLimitsNow(t.arena, HOME) == null);
    try expectEqual(@as(usize, 0), t.count("account/rateLimits/read"));
    t.reply("account/rateLimits/read", READ_12);
    try t.launch();
    try t.untilCalled("account/rateLimits/read", 1);

    t.reply("account/rateLimits/read", READ_30_PLUS);
    const got = (try t.sessions.readLimitsNow(t.arena, HOME)).?;
    try t.expectJson(READ_30_PLUS, got.ok);
    try expectEqual(@as(usize, 2), t.count("account/rateLimits/read"));
    // Not on another account's.
    try expect(try t.sessions.readLimitsNow(t.arena, "other") == null);
}

test "what_an_older_connection_tells_of_the_limits_is_left_out" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("account/rateLimits/read", READ_12);
    try t.launch();
    try t.until("read", 5000, sees12);

    t.sessions.mutex.lockUncancelable(testing.io);
    const older = t.sessions.inner.connection - 1;
    t.sessions.mutex.unlock(testing.io);
    const pro = t.parse("{\"rateLimits\":{\"limitId\":\"codex\",\"primary\":{\"usedPercent\":90},\"planType\":\"pro\"}}");
    t.sessions.takeReadLimits(older, pro);
    t.sessions.takeReadLimits(older, null);
    t.sessions.takeUpdatedLimits(older, pro.get("rateLimits"));
    try expect(sees12(t));
}

// ---- an app-server for each account (4rtofl/Gasho.Epic#499) ----

/// The account besides "home" whose sessions run in an app-server of their own.
const WORK = "acc-work";

/// An app-server of `work`'s whose threads have their own ids, and whose plan's limits are `percent` used; and
/// sessions whose threads run in `home`'s app-server or in `work`'s by their account.
fn ofTwo(t: *Setup, percent: i64) !*Server {
    const work = try t.another("work.sock");
    work.handle("thread/start", .{ .ctx = t, .call = struct {
        fn call(ctx: ?*anyopaque, a: Allocator, params: Value, _: *Server) Reply {
            const s: *Setup = @ptrCast(@alignCast(ctx.?));
            _ = s;
            return .{ .ok = json.parse(a, std.fmt.allocPrint(a,
                \\{{"thread":{{"id":"thread-w","cwd":"{s}","status":{{"type":"idle"}}}},"model":"gpt-test"}}
            , .{Value.asString(params.get("cwd")).?}) catch @panic("oom")) catch @panic("json") };
        }
    }.call });
    t.replyOn(work, "account/rateLimits/read", try std.fmt.allocPrint(t.arena, "{{\"rateLimits\":{{\"limitId\":\"codex\",\"primary\":{{\"usedPercent\":{d}}},\"planType\":\"pro\"}}}}", .{percent}));
    try t.sockets.put(t.arena, HOME, t.server.socket);
    try t.sockets.put(t.arena, WORK, work.socket);
    t.start_server = struct {
        fn call(s: *Setup, a: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer {
            const socket = s.sockets.get(account) orelse return why.fail(a, "no such account", .{});
            return .{ .socket = socket, .started = true };
        }
    }.call;
    return work;
}

fn expectStops(t: *Setup, expected: []const []const u8) !void {
    try expectEqual(expected.len, t.lenOf(&t.stops));
    for (expected, t.stops.items) |x, a| try expectEqualStrings(x, a);
}

/// The threads loaded again into `server`, in order.
fn expectResumed(t: *Setup, server: *Server, expected: []const []const u8) !void {
    const calls = server.called(t.arena, "thread/resume");
    try expectEqual(expected.len, calls.len);
    for (expected, calls) |x, c| try expectEqualStrings(x, Value.asString(c.get("threadId")).?);
}

fn untilWorkCalls(t: *Setup, server: *Server, method: []const u8, n: usize) !void {
    var waited: usize = 0;
    while (server.count(method) < n) : (waited += 1) {
        if (waited > 8000) return error.TestTimeout;
        try pause(1);
    }
    _ = t;
}

fn seesBoth(t: *Setup) bool {
    return std.mem.eql(u8, limitsSeen(t, infoBy(t, THREAD)), "12|null|plus") and
        std.mem.eql(u8, limitsSeen(t, infoBy(t, "thread-w")), "70|null|pro");
}

test "each_account_has_an_app_server_of_its_own_whose_limits_its_sessions_show_and_they_keep_it" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("account/rateLimits/read", READ_12);
    const work = try ofTwo(t, 70);

    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work" }));
    try expectEqualStrings("thread-w", try t.launchWith(.{ .cwd = "/work", .account = WORK }));
    try expectEqual(@as(usize, 1), t.count("thread/start"));
    try expectEqual(@as(usize, 1), work.count("thread/start"));
    try expectEqualStrings(HOME, infoBy(t, THREAD).account.?);
    try expectEqualStrings(WORK, infoBy(t, "thread-w").account.?);
    try t.until("read", 5000, seesBoth);

    // Its inputs go to its account's app-server, and so does a copy of it.
    _ = try t.sessions.input(t.arena, "thread-w", said("続けて"));
    try expectEqual(@as(usize, 0), t.count("turn/start"));
    try expectEqual(@as(usize, 1), work.count("turn/start"));
    var why: Why = .{};
    const fork = try t.sessions.fork(t.arena, "thread-w", "写し", null, &why);
    try expectEqual(@as(usize, 0), t.count("thread/fork"));
    try expectEqual(@as(usize, 1), work.count("thread/fork"));
    try expectEqualStrings(WORK, infoBy(t, fork).account.?);

    // Once gasho-daemon starts again, each is loaded again into its account's.
    t.server.dropClients();
    work.dropClients();
    try t.remake().load();
    try untilWorkCalls(t, work, "thread/resume", 2);
    try t.untilCalled("thread/resume", 1);
    try expectEqualStrings(THREAD, t.str(t.called("thread/resume")[0], &.{"threadId"}).?);
    try expectEqualStrings(WORK, infoBy(t, "thread-w").account.?);
}

fn untilServerClients(server: *Server, n: usize) !void {
    var waited: usize = 0;
    while (server.clients() != n) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
}

test "an_account_s_app_server_stops_once_no_session_runs_with_it_and_none_stops_with_gasho_daemon" {
    const t = try Setup.init();
    defer t.deinit();
    const work = try ofTwo(t, 70);
    _ = try t.launchWith(.{ .cwd = "/work" });
    _ = try t.launchWith(.{ .cwd = "/work", .account = WORK });

    // Used still: nothing stops.
    try t.sessions.stopIdle();
    try expectStops(t, &.{});
    _ = try t.sessions.remove(t.arena, "thread-w");
    try t.sessions.stopIdle();
    try expectStops(t, &.{WORK});
    try untilServerClients(work, 0);
    // The default's stays for the next session.
    _ = try t.sessions.remove(t.arena, THREAD);
    try t.sessions.stopIdle();
    try expectStops(t, &.{WORK});

    // Started again by its next session; gasho-daemon leaves both as it ends.
    _ = try t.launchWith(.{ .cwd = "/work", .account = WORK });
    try t.sessions.detachAll();
    try untilServerClients(t.server, 0);
    try untilServerClients(work, 0);
    try expectStops(t, &.{WORK});
}

test "the_app_server_an_earlier_gasho_daemon_started_for_an_account_stops_once_no_session_runs_with_it" {
    const t = try Setup.init();
    defer t.deinit();
    try t.writeFile("[{\"threadId\":\"thread-1\",\"cwd\":\"/work\",\"account\":\"acc-work\",\"hibernated\":{\"at\":1}}]");
    t.started_before = &.{ HOME, WORK };
    try t.remake().load();
    // A hibernated session runs with it, without a connection.
    try t.sessions.stopIdle();
    try expectStops(t, &.{});
    _ = try t.sessions.remove(t.arena, THREAD);
    try t.sessions.stopIdle();
    try expectStops(t, &.{WORK});
    // Once, and not the default's.
    try t.sessions.stopIdle();
    try expectStops(t, &.{WORK});
}

test "the_app_server_an_earlier_gasho_daemon_started_for_an_account_stops_as_it_is_logged_out" {
    const t = try Setup.init();
    defer t.deinit();
    t.started_before = &.{WORK};
    const sessions = t.remake();
    try expectEqual(@as(usize, 0), try sessions.stopAccount(WORK));
    try expectStops(t, &.{WORK});
    // One that no gasho-daemon started is left.
    try expectEqual(@as(usize, 0), try sessions.stopAccount(HOME));
    try expectStops(t, &.{WORK});
}

test "the_sessions_of_an_account_logged_out_go_on_in_the_default_s_app_server" {
    const t = try Setup.init();
    defer t.deinit();
    _ = try ofTwo(t, 70);
    _ = try t.launchWith(.{ .cwd = "/work", .account = WORK });
    _ = try t.sessions.input(t.arena, "thread-w", said("長い作業"));
    try expectEqual(p.SessionStatus.busy, infoBy(t, "thread-w").status);
    const with = t.sessions.sessionsWithAccount(t.arena, WORK);
    try expectEqual(@as(usize, 1), with.len);
    try expectEqualStrings("thread-w", with[0]);

    try expectEqual(@as(usize, 1), try t.sessions.stopAccount(WORK));
    try expectStops(t, &.{WORK});
    try t.sessions.moveAccount(WORK, HOME);
    try t.untilCalled("thread/resume", 1);
    try expectEqualStrings("thread-w", t.str(t.called("thread/resume")[0], &.{"threadId"}).?);
    try expectEqualStrings(HOME, infoBy(t, "thread-w").account.?);
    try expectEqual(@as(usize, 0), t.sessions.sessionsWithAccount(t.arena, WORK).len);
}

/// A session of each account, `home`'s first: both app-servers are connected.
fn launchInBoth(t: *Setup) !void {
    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work" }));
    try expectEqualStrings("thread-w", try t.launchWith(.{ .cwd = "/work", .account = WORK }));
}

test "the_sessions_of_an_account_logged_out_go_on_in_the_default_s_app_server_connected_already" {
    const t = try Setup.init();
    defer t.deinit();
    _ = try ofTwo(t, 70);
    try launchInBoth(t);
    _ = try t.sessions.input(t.arena, "thread-w", said("長い作業"));
    try expectEqual(p.SessionStatus.busy, infoBy(t, "thread-w").status);

    try expectEqual(@as(usize, 1), try t.sessions.stopAccount(WORK));
    try expectEqual(p.SessionStatus.unknown, infoBy(t, "thread-w").status);
    try t.sessions.moveAccount(WORK, HOME);
    try t.until("loaded into the default's", 5000, struct {
        fn ok(s: *Setup) bool {
            return infoBy(s, "thread-w").status == .idle;
        }
    }.ok);
    try t.untilEvents("StopFailure", 1);
    const stop = t.named("StopFailure")[0];
    try expectEqualStrings("thread-w", stop.session_id);
    try expectEqualStrings(sessions_mod.STOPPED_BY_SWITCH, stop.summary.?);

    _ = try t.sessions.input(t.arena, "thread-w", said("続けて"));
    try t.untilCalled("turn/start", 1);
    const sent = t.called("turn/start");
    try expectEqualStrings("thread-w", t.str(sent[0], &.{"threadId"}).?);
    try expectEqualStrings("続けて", t.textOfInput(sent[0]));
    // Once, and not the session that ran there already.
    try pause(200);
    try expectResumed(t, t.server, &.{"thread-w"});
}

test "a_hibernated_session_with_an_input_waiting_wakes_in_the_connected_app_server_it_is_moved_to" {
    const t = try Setup.init();
    defer t.deinit();
    const work = try ofTwo(t, 70);
    try launchInBoth(t);
    _ = try t.sessions.input(t.arena, "thread-w", said("最初の発言"));
    work.notify("turn/completed", "{\"threadId\":\"thread-w\",\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}");
    work.notify("thread/status/changed", "{\"threadId\":\"thread-w\",\"status\":{\"type\":\"idle\"}}");
    try t.until("idle", 5000, struct {
        fn ok(s: *Setup) bool {
            return infoBy(s, "thread-w").status == .idle;
        }
    }.ok);
    try t.sessions.hibernateIdle(0);
    // It could not come back with its own account: the input stays with it.
    work.handle("thread/resume", .{ .ctx = null, .call = struct {
        fn call(_: ?*anyopaque, _: Allocator, _: Value, _: *Server) Reply {
            return .{ .err = "the thread is busy loading" };
        }
    }.call });
    _ = try t.sessions.input(t.arena, "thread-w", said("戻ってから送る"));
    try t.until("the failed load", 5000, struct {
        fn ok(s: *Setup) bool {
            return infoBy(s, "thread-w").resume_error != null;
        }
    }.ok);

    try expectEqual(@as(usize, 0), try t.sessions.stopAccount(WORK));
    try t.sessions.moveAccount(WORK, HOME);
    try t.untilCalled("turn/start", 1);
    const sent = t.called("turn/start");
    try expectEqualStrings("thread-w", t.str(sent[0], &.{"threadId"}).?);
    try expectEqualStrings("戻ってから送る", t.textOfInput(sent[0]));
    const s = infoBy(t, "thread-w");
    try expect(s.hibernation == null and s.resume_error == null);
    try expectResumed(t, t.server, &.{"thread-w"});
}

test "sessions_that_keep_their_account_are_not_loaded_again_into_its_connected_app_server" {
    const t = try Setup.init();
    defer t.deinit();
    const work = try ofTwo(t, 70);
    try launchInBoth(t);
    // As after a logout that failed, connected again meanwhile: opening the connection loaded them.
    try t.sessions.moveAccount(WORK, WORK);
    try pause(200);
    try expectResumed(t, work, &.{});
    try expectEqualStrings(WORK, infoBy(t, "thread-w").account.?);
}

// ---- chats (chat.rs) ----

const CHAT_RESUME =
    \\{"threadId":"thread-1","excludeTurns":true,"sandbox":"read-only","approvalPolicy":"never","config":{"web_search":"live"}}
;

fn launchChat(t: *Setup) !void {
    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/chat", .chat = true }));
}

test "a_chat_starts_read_only_never_asking_with_live_web_search_without_the_rule_and_is_marked_and_kept" {
    const t = try Setup.init();
    defer t.deinit();
    try launchChat(t);
    try t.expectJson(
        \\{"cwd":"/chat","sandbox":"read-only","approvalPolicy":"never","config":{"web_search":"live"}}
    , t.called("thread/start")[0]);
    try expectEqual(p.SessionProfile.chat, t.info().profile.?);
    try expectEqualStrings("chat", t.str(try p.toJson(t.arena, t.info()), &.{"profile"}).?);
    try expect(t.sessions.isChat(THREAD));
    try expectEqualStrings("chat", t.str(kept0(t), &.{"profile"}).?);
    // An ordinary session has neither the settings nor the mark.
    const o = try Setup.init();
    defer o.deinit();
    try o.launch();
    try expect(o.info().profile == null);
    try expect(kept0(o).get("profile") == null);
    try expect(o.called("thread/start")[0].get("sandbox") == null);
}

test "a_chat_runs_no_command_for_the_shell_its_text_goes_to_the_model" {
    const t = try Setup.init();
    defer t.deinit();
    try launchChat(t);
    try expect((try t.input(typed("!ls -la"))).ok);
    try expectEqual(@as(usize, 0), t.count("thread/shellCommand"));
    try expectEqualStrings("!ls -la", t.textOfInput(t.called("turn/start")[0]));
}

test "a_chat_comes_back_after_hibernation_and_a_restart_with_its_settings_and_its_mark" {
    const t = try Setup.init();
    defer t.deinit();
    try launchChat(t);
    _ = try t.input(said("最初の発言"));
    try finishTurn(t, "turn-1");
    try t.sessions.hibernateIdle(0);
    t.server.dropClients();

    try t.remake().load();
    try expectEqual(p.SessionProfile.chat, t.info().profile.?);
    try expectEqual(@as(?bool, true), (try t.input(said("続き"))).queued);
    try t.untilCalled("thread/resume", 1);
    try t.expectJson(CHAT_RESUME, t.called("thread/resume")[0]);
    try t.untilCalled("turn/start", 2);
    try expectEqual(p.SessionProfile.chat, t.info().profile.?);
}

test "a_fork_of_a_chat_is_a_chat" {
    const t = try Setup.init();
    defer t.deinit();
    try launchChat(t);
    var why: Why = .{};
    try expectEqualStrings("fork-1", try t.sessions.fork(t.arena, THREAD, "コピー", null, &why));
    try t.expectJson(CHAT_RESUME, t.called("thread/fork")[0]);
    try expect(t.sessions.isChat("fork-1"));
}

fn inFolder(ctx: *anyopaque, cwd: []const u8) bool {
    const t: *Setup = @ptrCast(@alignCast(ctx));
    return std.mem.eql(u8, cwd, t.dir.path);
}

fn chatThread(t: *Setup, a: Allocator, params: Value, _: *Server) Reply {
    return .{ .ok = t.parse(std.fmt.allocPrint(a,
        \\{{"thread":{{"id":"{s}","cwd":"{s}","status":{{"type":"idle"}},"preview":"天気","createdAt":100,"updatedAt":200}},"model":"gpt-test"}}
    , .{ Value.asString(params.get("threadId")).?, t.dir.path }) catch @panic("oom")) };
}

test "a_thread_in_a_chats_folder_is_opened_again_as_a_chat_and_never_with_the_persons_settings" {
    const t = try Setup.init();
    defer t.deinit();
    t.on("thread/read", chatThread);
    t.on("thread/resume", chatThread);
    const chat_folder: sessions_mod.ChatFolder = .{ .ctx = t, .call = inFolder };
    var why: Why = .{};
    try expectEqualStrings("old", try t.sessions.reopen(t.arena, "old", chat_folder, null, &why));
    try t.expectJson("{\"threadId\":\"old\"}", t.called("thread/read")[0]);
    try t.expectJson(
        \\{"threadId":"old","excludeTurns":true,"sandbox":"read-only","approvalPolicy":"never","config":{"web_search":"live"}}
    , t.called("thread/resume")[0]);
    try expect(t.sessions.isChat("old"));

    // Its folder could not be read first: once opened with the person's settings, it is left again.
    t.refuse("thread/read", "cannot read");
    try expectError(error.Failed, t.sessions.reopen(t.arena, "other", chat_folder, null, &why));
    try expect(h.contains(why.text, "チャットの設定で開けませんでした"));
    try expectEqual(@as(usize, 1), t.count("thread/unsubscribe"));
    try t.expectJson("{\"threadId\":\"other\"}", t.called("thread/unsubscribe")[0]);
    try expect(!t.sessions.has("other"));
}

// ---- the figures of a reply (visuals.rs) and the steps of a piece of work (steps.rs) ----

/// Gasho's MCP server in a thread's config, as the tests' options give it, with the tools `tools`.
fn gashoMcp(comptime tools: []const u8) []const u8 {
    return "\"config\":{\"mcp_servers.gasho\":{\"command\":\"/opt/gasho/current/gasho-daemon\",\"args\":[\"mcp\",\"--tools\",\"" ++ tools ++ "\"]}}";
}

const THREAD_AGAIN = "\"threadId\":\"thread-1\",\"excludeTurns\":true,";

fn hibernateAndForgetConnection(t: *Setup) !void {
    _ = try t.input(said("最初の発言"));
    try finishTurn(t, "turn-1");
    try t.sessions.hibernateIdle(0);
    t.server.dropClients();
}

test "a_thread_has_gashos_mcp_server_with_the_figures_tools_and_the_paragraph_also_when_kept_without_them" {
    // Without the figures' tools (as an older gasho-daemon started it): neither.
    const off = try Setup.init();
    defer off.deinit();
    try off.launch();
    try off.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE\"}", off.called("thread/start")[0]);
    try expect(kept0(off).get("visuals") == null);

    const t = try Setup.init();
    defer t.deinit();
    t.visuals.store(true, .seq_cst);
    try t.launch();
    try t.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE+VISUALS\"," ++ comptime gashoMcp("visuals") ++ "}", t.called("thread/start")[0]);
    try expectEqual(true, kept0(t).get("visuals").?.bool);
    // The thread kept without them is given them when it is loaded again and in its forks, as a thread started now is.
    off.visuals.store(true, .seq_cst);
    try hibernateAndForgetConnection(off);
    const again = off.remake();
    try again.load();
    try expectEqual(@as(?bool, true), (try off.input(said("続き"))).queued);
    try off.untilCalled("thread/resume", 1);
    try off.expectJson("{" ++ THREAD_AGAIN ++ comptime gashoMcp("visuals") ++ "}", off.called("thread/resume")[0]);
    var why: Why = .{};
    try expectEqualStrings("fork-1", try again.fork(off.arena, THREAD, "コピー", null, &why));
    try off.expectJson("{" ++ THREAD_AGAIN ++ comptime gashoMcp("visuals") ++ "}", off.called("thread/fork")[0]);
}

fn expectChatStart(t: *Setup, tools: []const u8, rule: []const u8) !void {
    const expected = try std.fmt.allocPrint(t.arena,
        \\{{"cwd":"/chat","sandbox":"read-only","approvalPolicy":"never","config":{{"web_search":"live",
        \\"mcp_servers.gasho":{{"command":"/opt/gasho/current/gasho-daemon","args":["mcp","--tools","{s}"]}}}},
        \\"developerInstructions":{s}}}
    , .{ tools, try json.stringifyAlloc(t.arena, Value{ .string = try std.fmt.allocPrint(t.arena, "日本語で答える。\n\n{s}", .{rule}) }) });
    try t.expectJson(expected, t.called("thread/start")[0]);
}

const JAPANESE = "{\"config\":{\"developer_instructions\":\"日本語で答える。\"},\"origins\":{}}";

test "a_chat_has_gashos_mcp_server_with_the_figures_tools_and_their_paragraph_alone" {
    const t = try Setup.init();
    defer t.deinit();
    t.visuals.store(true, .seq_cst);
    t.reply("config/read", JAPANESE);
    try launchChat(t);
    try expectChatStart(t, "visuals", visuals.RULE_TEXT);
}

test "a_thread_has_set_steps_and_the_paragraph_and_one_kept_with_fewer_tools_is_given_them_again" {
    const t = try Setup.init();
    defer t.deinit();
    t.steps.store(true, .seq_cst);
    try t.launch();
    try t.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE+STEPS\"," ++ comptime gashoMcp("steps") ++ "}", t.called("thread/start")[0]);
    try expectEqual(true, kept0(t).get("steps").?.bool);
    try expect(kept0(t).get("visuals") == null);
    // Kept with set_steps alone (an older gasho-daemon gave no more): loaded again and forked with every tool a
    // thread started now has.
    t.visuals.store(true, .seq_cst);
    try hibernateAndForgetConnection(t);
    const again = t.remake();
    try again.load();
    try expectEqual(@as(?bool, true), (try t.input(said("続き"))).queued);
    try t.untilCalled("thread/resume", 1);
    try t.expectJson("{" ++ THREAD_AGAIN ++ comptime gashoMcp("visuals,steps") ++ "}", t.called("thread/resume")[0]);
    var why: Why = .{};
    try expectEqualStrings("fork-1", try again.fork(t.arena, THREAD, "コピー", null, &why));
    try t.expectJson("{" ++ THREAD_AGAIN ++ comptime gashoMcp("visuals,steps") ++ "}", t.called("thread/fork")[0]);

    // Both: every tool, and both paragraphs.
    const both = try Setup.init();
    defer both.deinit();
    both.visuals.store(true, .seq_cst);
    both.steps.store(true, .seq_cst);
    try both.launch();
    try both.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE+VISUALS+STEPS\"," ++ comptime gashoMcp("visuals,steps") ++ "}", both.called("thread/start")[0]);
}

test "a_chat_has_set_steps_and_its_paragraph_alone" {
    const t = try Setup.init();
    defer t.deinit();
    t.steps.store(true, .seq_cst);
    t.reply("config/read", JAPANESE);
    try launchChat(t);
    try expectChatStart(t, "steps", steps.RULE_TEXT);
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ----

const Fixtures = struct {
    bike: []const u8,
    choose: []const u8,

    fn read(a: Allocator, name: []const u8) ![]const u8 {
        const path = try std.fmt.allocPrint(a, "../g2rusl/fixtures/good/{s}", .{name});
        return Io.Dir.cwd().readFileAlloc(testing.io, path, a, .unlimited);
    }

    fn load(a: Allocator) !Fixtures {
        return .{ .bike = try read(a, "bike.g2"), .choose = try read(a, "choose.g2") };
    }
};

fn quote(a: Allocator, s: []const u8) []const u8 {
    return json.stringifyAlloc(a, Value{ .string = s }) catch @panic("oom");
}

/// A finished call of g2_check on `server`, as the app-server lists it.
fn checked(a: Allocator, id: []const u8, server: []const u8, source: []const u8) ![]const u8 {
    const answer = try check_of.answer(a, source);
    return std.fmt.allocPrint(a,
        \\{{"type":"mcpToolCall","id":"{s}","server":"{s}","tool":"g2_check","status":"completed",
        \\"arguments":{{"source":{s}}},"result":{{"content":[{{"type":"text","text":{s}}}]}}}}
    , .{ id, server, quote(a, source), quote(a, answer.text) });
}

fn saidWithCard(a: Allocator, id: []const u8, source: []const u8) ![]const u8 {
    const ticket = g.ticket(source);
    const text = try std.fmt.allocPrint(a, "結論です。\n\n[g2:{s}]\n\n以上です。", .{&ticket});
    return std.fmt.allocPrint(a, "{{\"type\":\"agentMessage\",\"id\":\"{s}\",\"text\":{s}}}", .{ id, quote(a, text) });
}

/// The cards of the entry `uuid` are those of `expected`.
fn expectSources(entries: []const h.Entry, uuid: []const u8, expected: []const []const u8) !void {
    const e = for (entries) |e| {
        if (std.mem.eql(u8, e.uuid, uuid)) break e;
    } else return error.TestExpectedEqual;
    for (e.blocks) |b| if (b == .text) {
        const cards = b.text.cards orelse &.{};
        try expectEqual(expected.len, cards.len);
        for (expected, cards) |x, c| try expectEqualStrings(x, c.source);
        return;
    };
    return error.TestExpectedEqual;
}

fn entriesOf(t: *Setup, id: []const u8) ![]const h.Entry {
    const page = try t.sessions.page(t.arena, id, null, 100);
    try expect(page.why == null);
    return page.entries;
}

fn told(t: *Setup) []const h.Entry {
    t.mutex.lockUncancelable(testing.io);
    defer t.mutex.unlock(testing.io);
    return t.arena.dupe(h.Entry, t.appended_entries.items) catch @panic("oom");
}

fn itemsOf(t: *Setup, turn: []const u8, items: []const []const u8) !void {
    var data: std.ArrayList(u8) = .empty;
    try data.appendSlice(t.arena, "{\"data\":[");
    for (items, 0..) |item, i| {
        if (i > 0) try data.append(t.arena, ',');
        try data.print(t.arena, "{{\"turnId\":\"{s}\",\"item\":{s}}}", .{ turn, item });
    }
    try data.appendSlice(t.arena, "],\"nextCursor\":null}");
    t.reply("thread/items/list", data.items);
}

test "the_cards_of_a_thread_are_read_from_its_items_live_and_opened_again_and_in_its_forks" {
    const t = try Setup.init();
    defer t.deinit();
    const a = t.arena;
    const f = try Fixtures.load(a);
    try t.launch();
    _ = try entriesOf(t, THREAD);
    // As they come. Another server's g2_check gives no card.
    for ([_][]const u8{
        try checked(a, "i1", "gasho", f.bike),
        try checked(a, "i2", "other", f.choose),
        try saidWithCard(a, "m1", f.bike),
        try saidWithCard(a, "m2", f.choose),
    }) |item| t.notify("item/completed", try std.fmt.allocPrint(a, "{{\"item\":{s}}}", .{item}));
    try t.until("the replies", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.wasAppended("m2");
        }
    }.ok);
    try expectSources(told(t), "m1", &.{f.bike});
    try expectSources(told(t), "m2", &.{});
    try expectSources(try entriesOf(t, THREAD), "m1", &.{f.bike});

    // Read again from Codex: after a restart, and in a fork.
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"t1\",\"status\":\"completed\"}],\"nextCursor\":null}");
    try itemsOf(t, "t1", &.{ try checked(a, "i1", "gasho", f.bike), try saidWithCard(a, "m1", f.bike), try saidWithCard(a, "m2", f.choose) });
    const again = t.remake();
    try again.load();
    try t.until("loaded", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.sessions.sessions(s.arena).len > 0;
        }
    }.ok);
    const entries = try entriesOf(t, THREAD);
    try expectSources(entries, "m1", &.{f.bike});
    try expectSources(entries, "m2", &.{});
    var why: Why = .{};
    try expectEqualStrings("fork-1", try again.fork(a, THREAD, "写し", null, &why));
    try expectSources(try entriesOf(t, "fork-1"), "m1", &.{f.bike});
}

// No page is read here: the reply is read with its turn alone, as gasho-daemon starts again.
test "a_reply_codex_wrote_while_gasho_daemon_was_away_has_its_cards" {
    const t = try Setup.init();
    defer t.deinit();
    const a = t.arena;
    const f = try Fixtures.load(a);
    try t.launch();
    _ = try t.input(said("長い作業"));
    t.notify("item/completed", "{\"item\":{\"type\":\"userMessage\",\"id\":\"u1\",\"content\":[{\"type\":\"text\",\"text\":\"長い作業\"}]}}");
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"m1 の文\"}}");
    try t.until("the first message", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.appended().len == 2;
        }
    }.ok);
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"turn-1\",\"status\":\"completed\"}],\"nextCursor\":null}");
    try itemsOf(t, "turn-1", &.{ try checked(a, "i1", "gasho", f.bike), try saidWithCard(a, "m2", f.bike), try saidWithCard(a, "m3", f.choose) });
    try t.sessions.detachAll();
    try second.untilClients(t, 0);
    try t.remake().load();
    try t.until("the replies", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.wasAppended("m3");
        }
    }.ok);
    try expectSources(told(t), "m2", &.{f.bike});
    try expectSources(told(t), "m3", &.{});
}

test "a_thread_whose_start_asked_for_the_cards_has_their_tools_and_keeps_them" {
    const t = try Setup.init();
    defer t.deinit();
    t.visuals.store(true, .seq_cst);
    _ = try t.launchWith(.{ .cwd = "/work", .options = .{ .g2rusl = true } });
    try t.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE+VISUALS\"," ++ comptime gashoMcp("visuals,g2rusl") ++ "}", t.called("thread/start")[0]);
    try expectEqual(true, kept0(t).get("g2rusl").?.bool);
    try expect(t.sessions.hasG2rusl(THREAD) and !t.sessions.hasTables(THREAD));
    try hibernateAndForgetConnection(t);
    try t.remake().load();
    _ = try t.input(said("続き"));
    try t.untilCalled("thread/resume", 1);
    try t.expectJson("{" ++ THREAD_AGAIN ++ comptime gashoMcp("visuals,g2rusl") ++ "}", t.called("thread/resume")[0]);
}

// ---- 「回答を簡略化」 ----

test "while_replies_are_to_be_simple_codex_is_told_so_before_each_message_and_the_message_is_as_typed" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    const simply = struct {
        fn of(text: []const u8, on: ?bool) h.Input {
            return .{ .text = text, .simplify = on };
        }
    }.of;
    _ = try t.input(simply("一つめ", true));
    var injected = t.called("thread/inject_items");
    try expectEqual(@as(usize, 1), injected.len);
    try expectEqualStrings(THREAD, t.str(injected[0], &.{"threadId"}).?);
    const item = Value.asArray(injected[0].get("items")).?[0];
    try expectEqualStrings("developer", t.str(item, &.{"role"}).?);
    try expectEqualStrings(simplify.TOLD, t.str(Value.asArray(item.get("content")).?[0], &.{"text"}).?);
    try expectEqualStrings("一つめ", t.textOfInput(t.called("turn/start")[0]));
    try expectEqual(@as(?bool, true), t.info().simplify);
    try expectEqual(true, kept0(t).get("simplify").?.bool);
    try finishTurn(t, "turn-1");
    // On until it is turned off.
    _ = try t.input(simply("二つめ", null));
    try expectEqual(@as(usize, 2), t.count("thread/inject_items"));
    try finishTurn(t, "turn-2");
    _ = try t.input(simply("三つめ", false));
    injected = t.called("thread/inject_items");
    try expectEqual(@as(usize, 2), injected.len);
    try expectEqual(@as(usize, 3), t.count("turn/start"));
    try expect(t.info().simplify == null);
    try finishTurn(t, "turn-3");
    // A Codex that cannot be told: the message goes, and it does not show as on.
    t.refuse("thread/inject_items", "unknown method");
    try expect((try t.input(simply("四つめ", true))).ok);
    try expectEqual(@as(usize, 4), t.count("turn/start"));
    try expect(t.info().simplify == null);
}

// 4rtofl/Gasho.Daemon#410: what was said while the connection was gone is read beside what comes on the new one.
fn appendOne(s: *CodexSessions, a: Allocator, serial: u64, entry: *const h.Entry) Io.Cancelable!void {
    s.appended(a, THREAD, serial, entry[0..1]);
}

test "what_a_thread_appends_waits_for_what_it_appended_before" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.sessions.mutex.lockUncancelable(testing.io);
    const thread = t.sessions.inner.threads.get(THREAD).?;
    const serial = thread.serial;
    // One before it, whose cards are being checked.
    const before = thread.order.order.place();
    t.sessions.mutex.unlock(testing.io);
    const blocks = [_]p.TranscriptBlock{.{ .text = .{ .text = "あとの文" } }};
    const entry: h.Entry = .{ .blocks = &blocks, .role = .assistant, .uuid = "a" };
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    var group: Io.Group = .init;
    defer group.cancel(testing.io);
    try group.concurrent(testing.io, appendOne, .{ t.sessions, arena.allocator(), serial, &entry });
    try pause(100);
    try expect(!t.wasAppended("a"));
    before.release(testing.io);
    try group.await(testing.io);
    try expect(t.wasAppended("a"));
    try expectEqual(@as(usize, 1), t.appended().len);
}

// ---- the orchestration tools (orchestration.rs) ----

const ORCHESTRATION_SERVER = std.fmt.comptimePrint(
    \\{{"command":"/opt/gasho/current/gasho-daemon","args":["mcp","--tools","orchestration"],
    \\"env":{{"GASHO_SCREEN_KEY":"the-key","GASHO_SCREEN_SOCKET":"/state/control.sock"}},
    \\"default_tools_approval_mode":"approve","tool_timeout_sec":{d}}}
, .{mcp.TOOL_TIMEOUT_S});

/// The sessions of `t` with a key for the tools that gasho-daemon answers.
fn keyed(t: *Setup, keys: *session_args.OneKey) *CodexSessions {
    t.screen_keys = keys.keys();
    return t.remake();
}

// 4rtofl/Gasho.Daemon#500
test "a_thread_has_the_orchestration_tools_when_its_start_asks_and_again_when_loaded_again_and_in_its_forks" {
    // Not asked for: as before.
    const off = try Setup.init();
    defer off.deinit();
    try off.launch();
    try off.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE\"}", off.called("thread/start")[0]);
    try expect(kept0(off).get("orchestration") == null);
    try expect(off.sessions.orchestration(THREAD) == null);

    var keys: session_args.OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const t = try Setup.init();
    defer t.deinit();
    _ = keyed(t, &keys);
    _ = try t.launchWith(.{ .cwd = "/work", .options = .{ .orchestration = true } });
    const start = t.called("thread/start")[0];
    try expectEqualStrings("RULE+ORCHESTRATION", t.str(start, &.{"developerInstructions"}).?);
    try t.expectJson(ORCHESTRATION_SERVER, t.at(start, &.{ "config", "mcp_servers.gasho" }));
    try expectEqual(true, kept0(t).get("orchestration").?.bool);
    try expectEqual(@as(?bool, true), t.sessions.orchestration(THREAD));
    try expectEqual(@as(usize, 1), keys.bound.items.len);
    try expectEqualStrings(THREAD, keys.bound.items[0]);

    try hibernateAndForgetConnection(t);
    const again = keyed(t, &keys);
    try again.load();
    try expectEqual(@as(?bool, true), again.orchestration(THREAD));
    _ = try t.input(said("続き"));
    try t.untilCalled("thread/resume", 1);
    try t.expectJson(ORCHESTRATION_SERVER, t.at(t.called("thread/resume")[0], &.{ "config", "mcp_servers.gasho" }));
    var why: Why = .{};
    try expectEqualStrings("fork-1", try again.fork(t.arena, THREAD, "コピー", null, &why));
    try t.expectJson(ORCHESTRATION_SERVER, t.at(t.called("thread/fork")[0], &.{ "config", "mcp_servers.gasho" }));
    try expectEqual(@as(?bool, true), again.orchestration("fork-1"));
}

fn expectKeptTo(t: *Setup, params: Value) !void {
    try expectEqualStrings("workspace-write", t.str(params, &.{"sandbox"}).?);
    try expectEqualStrings("on-request", t.str(params, &.{"approvalPolicy"}).?);
    try expectEqualStrings("user", t.str(params, &.{"approvalsReviewer"}).?);
    try expectEqual(false, t.at(params, &.{ "config", "mcp_servers.github.enabled" }).?.bool);
    try expectEqual(false, t.at(params, &.{ "config", "sandbox_workspace_write.network_access" }).?.bool);
    // 4rtofl/Gasho.Daemon#551
    try expectEqualStrings("untrusted", t.str(params, &.{ "config", "projects", "/work", "trust_level" }).?);
}

test "a_subtask_has_its_sandbox_and_approvals_when_it_starts_is_loaded_again_and_is_forked" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("config/read", "{\"config\":{\"mcp_servers\":{\"github\":{\"command\":\"x\"}}}}");
    _ = try t.launchWith(.{ .cwd = "/work", .options = .{ .subtask = .{
        .access = .edit,
        .isolation = .worktree,
        .foreign = true,
        .elsewhere = true,
    } } });
    try expectKeptTo(t, t.called("thread/start")[0]);

    try hibernateAndForgetConnection(t);
    try t.remake().load();
    _ = try t.input(said("続き"));
    try t.untilCalled("thread/resume", 1);
    try expectKeptTo(t, t.called("thread/resume")[0]);
    var why: Why = .{};
    try expectEqualStrings("fork-1", try t.sessions.fork(t.arena, THREAD, "写し", null, &why));
    try expectKeptTo(t, t.called("thread/fork")[0]);
    const subtask = t.sessions.subtask(t.arena, "fork-1").?;
    try expect(subtask.access == .edit and subtask.isolation == .worktree and subtask.foreign and subtask.elsewhere);
    try expect(subtask.base == null and !subtask.commander);
}

// 4rtofl/Gasho.Daemon#507
test "a_subtask_without_an_effort_level_starts_at_its_models_own_and_not_at_the_persons" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("config/read", "{\"config\":{\"model\":\"gpt-a\",\"model_reasoning_effort\":\"high\"}}");
    t.reply("model/list",
        \\{"data":[{"id":"gpt-a","model":"gpt-a","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"low"},
        \\{"reasoningEffort":"medium"},{"reasoningEffort":"high"}],"defaultReasoningEffort":"medium"},
        \\{"id":"gpt-b","model":"gpt-b","supportedReasoningEfforts":[{"reasoningEffort":"low"},
        \\{"reasoningEffort":"medium"},{"reasoningEffort":"high"}],"defaultReasoningEffort":"low"}]}
    );
    const subtask: sessions_mod.StartOptions = .{ .subtask = .{ .access = .auto, .isolation = .worktree } };
    const cases = [_]struct { options: sessions_mod.StartOptions, effort: ?[]const u8, starts_at: []const u8 }{
        .{ .options = subtask, .effort = null, .starts_at = "low" },
        .{ .options = subtask, .effort = "medium", .starts_at = "medium" },
        .{ .options = .{}, .effort = null, .starts_at = "high" },
    };
    for (cases) |c| {
        _ = try t.launchWith(.{
            .cwd = "/work",
            .effort = c.effort,
            .model = "gpt-b",
            .defaults = .{ .effort = "high" },
            .options = c.options,
        });
        const calls = t.called("thread/start");
        const start = calls[calls.len - 1];
        try expectEqualStrings("gpt-b", t.str(start, &.{"model"}).?);
        try expectEqualStrings(c.starts_at, t.str(start, &.{ "config", "model_reasoning_effort" }).?);
    }
}

test "a_subtask_is_not_started_without_knowing_the_mcp_servers_it_goes_without" {
    const t = try Setup.init();
    defer t.deinit();
    t.refuse("config/read", "no config");
    const why = try t.launchFails(.{ .cwd = "/work", .options = .{ .subtask = .{
        .access = .read,
        .isolation = .read,
        .foreign = true,
    } } });
    try expect(h.contains(why, "no config"));
    try expectEqual(@as(usize, 0), t.count("thread/start"));
}

test "how_far_a_thread_goes_is_what_codex_says_of_its_sandbox_now" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("thread/start",
        \\{"thread":{"id":"thread-1","status":{"type":"idle"}},"model":"gpt-test",
        \\"sandbox":{"type":"workspaceWrite"},"approvalPolicy":"on-request"}
    );
    try expect(t.sessions.access(THREAD) == .read);
    try t.launch();
    try expect(t.sessions.access(THREAD) == .edit);
    t.notify("thread/settings/updated", "{\"threadSettings\":{\"sandboxPolicy\":{\"type\":\"dangerFullAccess\"},\"approvalPolicy\":\"never\"}}");
    try t.until("the settings", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.sessions.access(THREAD) == .auto;
        }
    }.ok);
    t.notify("thread/settings/updated", "{\"threadSettings\":{\"sandboxPolicy\":{\"type\":\"readOnly\"},\"approvalPolicy\":\"never\"}}");
    try t.until("the settings", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.sessions.access(THREAD) == .read;
        }
    }.ok);
}
