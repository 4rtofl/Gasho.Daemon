// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's sessions (codex_sessions/tests.rs), continued: turns, waiting inputs, loading again after a connection
//! ends or gasho-daemon starts again.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const h = @import("sessions_testing.zig");
const first = @import("sessions_test.zig");
const Setup = h.Setup;
const Value = h.Value;
const Reply = h.Reply;
const Server = h.FakeAppServer;
const CodexSessions = h.CodexSessions;
const THREAD = h.THREAD;
const said = h.said;
const typed = h.typed;
const pause = h.pause;
const rep = @import("../visual/screen_fixtures.zig").rep;
const sessions_mod = @import("sessions.zig");
const simplify = @import("../visual/simplify.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");

const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

const EMPTY_LIST = "{\"data\":[],\"nextCursor\":null}";

pub fn strEql(a: ?[]const u8, b: []const u8) bool {
    return std.mem.eql(u8, a orelse return false, b);
}

/// Waits until `ok(t)` with `t.sessions` (which may be the ones that started again).
fn idleNow(t: *Setup) bool {
    return t.info().status == .idle;
}

pub fn untilClients(t: *Setup, n: usize) !void {
    var waited: usize = 0;
    while (t.server.clients() != n) : (waited += 1) {
        if (waited > 8000) return error.TestTimeout;
        try pause(1);
    }
}

pub fn expectUuids(t: *Setup, expected: []const []const u8) !void {
    const got = t.appended();
    try expectEqual(expected.len, got.len);
    for (expected, got) |x, u| try expectEqualStrings(x, u);
}

// 4rtofl/Gasho.Daemon#410: a thread that ran over codex-acp has what was told with a message in it.
test "a_message_read_again_whole_is_without_the_note_told_with_it" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"t1\",\"status\":\"completed\"}],\"nextCursor\":null}");
    t.on("thread/items/list", struct {
        fn call(s: *Setup, a: Allocator, _: Value, _: *Server) Reply {
            const long = rep("あ", 50_000);
            const sent = std.fmt.allocPrint(a, "{s}終わり\n\n{s}", .{ long, simplify.note(a) catch @panic("oom") }) catch @panic("oom");
            const quoted = json.stringifyAlloc(a, Value{ .string = sent }) catch @panic("oom");
            return .{ .ok = s.parse(std.fmt.allocPrint(a,
                \\{{"data":[{{"turnId":"t1","item":{{"type":"userMessage","id":"u1","content":[{{"type":"text","text":{s}}}]}}}}],"nextCursor":null}}
            , .{quoted}) catch @panic("oom")) };
        }
    }.call);
    var why: Why = .{};
    const whole = try t.sessions.wholeTexts(t.arena, THREAD, &.{"u1"}, &why);
    const long = rep("あ", 50_000);
    try expectEqualStrings(long.* ++ "終わり", first.wholeOf(whole, "u1"));
}

test "the_turns_of_a_conversation_read_are_known_a_message_after_begins_one_and_a_completed_turn_is_told" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // Not read yet: no turn is known, and a message coming meanwhile tells none.
    try expect(t.sessions.knownTurns(t.arena, THREAD) == null);
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"t1\",\"status\":\"completed\"}],\"nextCursor\":null}");
    t.reply("thread/items/list",
        \\{"data":[
        \\{"turnId":"t1","item":{"type":"userMessage","id":"u1","content":[{"type":"text","text":"直して"}]}},
        \\{"turnId":"t1","item":{"type":"agentMessage","id":"m1","text":"直しました。続けて"}}
        \\],"nextCursor":null}
    );
    const turns = (try t.sessions.turns(t.arena, THREAD)).?;
    try expectEqual(@as(usize, 1), turns.len);
    try expectEqual(0, turns[0].index);
    try expectEqualStrings("u1", turns[0].uuid);
    try expectEqualStrings("直して", turns[0].prompt);
    try expectEqualStrings("直しました。", turns[0].answer.?);

    t.notify("item/completed",
        \\{"item":{"type":"userMessage","id":"u2","content":[{"type":"text","text":"見直して"}]}}
    );
    try t.until("the turn told", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.lenOf(&s.turns) > 0;
        }
    }.ok);
    try expectEqual(@as(usize, 1), t.lenOf(&t.turns));
    try expectEqual(2, t.turns.items[0].index);
    try expectEqualStrings("見直して", t.turns.items[0].prompt);
    // An agent's message is no turn of its own.
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m2\",\"text\":\"見直しました。\"}}");
    t.notify("turn/completed", "{\"turn\":{\"id\":\"t2\",\"status\":\"completed\",\"items\":[]}}");
    try t.until("the end told", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.lenOf(&s.ended) > 0;
        }
    }.ok);
    try expectEqual(@as(usize, 1), t.lenOf(&t.ended));
    try expectEqualStrings("見直しました。", t.ended.items[0]);
    try expectEqual(@as(usize, 1), t.lenOf(&t.turns));
    try expectEqual(@as(usize, 2), t.sessions.knownTurns(t.arena, THREAD).?.len);
    // An interrupted turn is not titled.
    t.notify("turn/completed", "{\"turn\":{\"id\":\"t3\",\"status\":\"interrupted\",\"items\":[]}}");
    try pause(50);
    try expectEqual(@as(usize, 1), t.lenOf(&t.ended));
}

fn expectWaiting(t: *Setup, expected: []const []const u8) !void {
    const got = t.sessions.waiting(t.arena, THREAD);
    try expectEqual(expected.len, got.len);
    for (expected, got) |x, i| try expectEqualStrings(x, i.id orelse "");
}

pub fn kept(t: *Setup) Value {
    return t.parse(t.fileText());
}

/// The first thread that codex-threads.json keeps.
pub fn kept0(t: *Setup) Value {
    return Value.asArray(kept(t)).?[0];
}

test "the_inputs_waiting_for_a_thread_are_listed_and_may_be_cancelled_until_they_are_sent" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(.{ .id = "r1", .text = "1つ目" });
    try expectEqual(p.SessionStatus.busy, t.info().status);
    _ = try t.input(.{ .id = "r2", .text = "2つ目" });
    _ = try t.input(.{ .id = "r3", .text = "3つ目" });
    // The one sent is no longer waiting.
    try expectWaiting(t, &.{ "r2", "r3" });
    try expect(try t.sessions.cancelInput(THREAD, "r2"));
    try expect(!try t.sessions.cancelInput(THREAD, "r1"));
    try expect(!try t.sessions.cancelInput(THREAD, "r9"));
    try expectWaiting(t, &.{"r3"});
    try expectEqual(@as(?i64, 1), t.info().pending_inputs);
    // Kept in the file with the id of its request.
    try expectEqualStrings("r3", t.str(Value.asArray(kept0(t).get("inputs")).?[0], &.{"id"}).?);

    t.idle();
    try t.untilCalled("turn/start", 2);
    try expectEqualStrings("3つ目", t.textOfInput(t.called("turn/start")[1]));
    try t.until("none waiting", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.sessions.waiting(s.arena, THREAD).len == 0;
        }
    }.ok);
    try expect(!try t.sessions.cancelInput(THREAD, "r3"));
}

test "a_thread_with_no_message_yet_has_an_empty_conversation" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.refuse("thread/turns/list", "thread thread-1 is not materialized yet; thread/turns/list is unavailable before first user message");
    try expectEmptyPage(t);
    try expectEqual(@as(usize, 0), t.count("thread/items/list"));
}

fn expectEmptyPage(t: *Setup) !void {
    const page = try t.sessions.page(t.arena, THREAD, null, 80);
    try expectEqual(@as(usize, 0), page.entries.len);
    try expectEqual(@as(i64, 0), page.start);
    try expectEqual(@as(i64, 0), page.total);
    try expect(page.why == null);
}

test "after_the_connection_ends_it_connects_again_the_thread_is_loaded_waiting_inputs_go_and_an_approval_is_not_told_twice" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.ask(.{ .int = 15 }, "item/commandExecution/requestApproval", "{\"command\":\"ls\"}");
    try t.until("the request", 5000, hasRequest);

    t.server.dropClients();
    try t.untilStatus(.unknown);
    try expect(t.info().permission_requests == null);
    try expectEqual(@as(?bool, true), (try t.input(said("待っている発言"))).queued);

    try t.untilCalled("thread/resume", 1);
    try t.expectJson("{\"threadId\":\"thread-1\",\"excludeTurns\":true}", t.called("thread/resume")[0]);
    try t.untilCalled("turn/start", 1);

    try untilClients(t, 1);
    t.server.ask(.{ .int = 15 }, "item/commandExecution/requestApproval", "{\"command\":\"ls\"}");
    try t.until("the request again", 5000, hasRequest);
    try expectEqual(@as(usize, 1), t.named("Notification").len);
}

fn hasRequest(t: *Setup) bool {
    return t.info().permission_requests != null;
}

fn oneStop(t: *Setup) bool {
    return t.named("Stop").len == 1;
}

test "a_turn_that_ended_while_the_connection_was_gone_is_told_and_its_messages_reach_the_browsers" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.sessions.page(t.arena, THREAD, null, 80);
    _ = try t.input(said("長い作業"));
    try expectEqual(p.SessionStatus.busy, t.info().status);

    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"turn-1\",\"status\":\"completed\"}],\"nextCursor\":null}");
    t.reply("thread/items/list",
        \\{"data":[{"turnId":"turn-1","item":{"type":"agentMessage","id":"m1","text":"終わりました"}}],"nextCursor":null}
    );
    t.server.dropClients();
    try t.until("the Stop", 8000, oneStop);
    try expectEqualStrings("終わりました", t.named("Stop")[0].summary.?);
    try expectUuids(t, &.{"m1"});
}

/// Makes the next reconnection stop while it reads the folder, and ends that connection there; setting what is
/// returned lets it go on.
fn dropWhileReadingTheFolder(t: *Setup, hold: *Io.Event) !void {
    t.mutex.lockUncancelable(testing.io);
    t.hold = hold;
    t.mutex.unlock(testing.io);
    t.server.dropClients();
    try t.until("reading the folder", 8000, struct {
        fn ok(s: *Setup) bool {
            return s.reading.load(.seq_cst);
        }
    }.ok);
    t.mutex.lockUncancelable(testing.io);
    t.hold = null;
    t.mutex.unlock(testing.io);
    t.server.dropClients();
    try untilClients(t, 0);
}

test "when_the_connection_ends_during_a_reconnection_a_session_with_its_conversation_open_connects_again" {
    var hold: Io.Event = .unset;
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.sessions.page(t.arena, THREAD, null, 80);

    try dropWhileReadingTheFolder(t, &hold);
    hold.set(testing.io);
    try t.untilCalled("thread/resume", 2);
    try t.untilStatus(.idle);
    try expectEmptyPage(t);
}

test "when_the_retry_comes_during_a_reconnection_that_then_fails_another_retry_follows" {
    var hold: Io.Event = .unset;
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();

    try dropWhileReadingTheFolder(t, &hold);
    // The retry after the connection ended finds the reconnection still going on.
    try pause(1300);
    hold.set(testing.io);
    try t.untilCalled("thread/resume", 2);
    try t.untilStatus(.idle);
}

/// What codex-threads.json keeps of a thread started before Codex reported its tokens.
pub const NO_USAGE_YET =
    \\    "usage": {
    \\      "seen": {
    \\        "input": 0,
    \\        "output": 0,
    \\        "cacheWrite": 0,
    \\        "cacheRead": 0
    \\      },
    \\      "total": {
    \\        "input": 0,
    \\        "output": 0,
    \\        "cacheWrite": 0,
    \\        "cacheRead": 0
    \\      },
    \\      "hours": [],
    \\      "days": []
    \\    }
    \\
;

// codex-sessions.test.ts:429
test "after_a_restart_of_gasho_daemon_the_sessions_are_loaded_again_from_the_file" {
    const t = try Setup.init();
    defer t.deinit();
    _ = try t.launchWith(.{ .cwd = "/work", .name = "続きの作業" });
    const stat = try Io.Dir.cwd().statFile(testing.io, t.file, .{});
    try expectEqual(@as(u32, 0o600), @as(u32, @intCast(stat.permissions.toMode())) & 0o777);
    const at = Value.asInt(kept0(t).get("launchedAt")).?;
    // As the TypeScript version writes it: two spaces, and a line's end at the end. The account is this version's.
    try expectEqualStrings(
        try std.fmt.allocPrint(t.arena, "[\n  {{\n    \"threadId\": \"{s}\",\n    \"cwd\": \"/work\",\n    \"name\": \"続きの作業\",\n    \"launchedAt\": {d},\n    \"account\": \"home\",\n{s}  }}\n]\n", .{ THREAD, at, NO_USAGE_YET }),
        t.fileText(),
    );
    t.server.dropClients();

    t.server.setStatus("{\"type\":\"active\",\"activeFlags\":[]}");
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"turn-7\",\"status\":\"inProgress\"}],\"nextCursor\":null}");
    const again = t.remake();
    try again.load();
    try t.until("loaded", 5000, struct {
        fn ok(s: *Setup) bool {
            const all = s.sessions.sessions(s.arena);
            return all.len > 0 and all[0].status == .busy;
        }
    }.ok);
    try expectEqualStrings("続きの作業", t.info().name.?);
    try expect((try again.interrupt(t.arena, THREAD)).ok);
    const calls = t.called("turn/interrupt");
    try expectEqualStrings("turn-7", t.str(calls[calls.len - 1], &.{"turnId"}).?);
}

fn busyNow(t: *Setup) bool {
    return t.info().status == .busy;
}

// 4rtofl/Gasho.Daemon#528: an update of gasho-daemon stopped the app-server it had started, and the turns in it.
test "a_turn_goes_on_in_the_app_server_while_gasho_daemon_starts_again_and_the_next_one_tells_its_end" {
    const t = try Setup.init();
    defer t.deinit();
    t.start_server = struct {
        fn call(s: *Setup, _: Allocator, _: []const u8, _: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer {
            return .{ .socket = s.server.socket, .started = true };
        }
    }.call;
    const before = t.sessions;
    try t.launch();
    _ = try t.input(said("長い作業"));
    try expectEqual(p.SessionStatus.busy, t.info().status);

    try before.detachAll();
    try untilClients(t, 0);
    try expectEqual(@as(usize, 0), t.lenOf(&t.stops));

    t.server.setStatus("{\"type\":\"active\",\"activeFlags\":[]}");
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"turn-1\",\"status\":\"inProgress\"}],\"nextCursor\":null}");
    try t.remake().load();
    try t.until("the turn goes on", 5000, busyNow);
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"終わりました\"}}");
    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}");
    t.idle();
    try t.until("the end", 5000, oneStop);
    try expectEqualStrings("終わりました", t.named("Stop")[0].summary.?);
    try expectUuids(t, &.{"m1"});
    try t.until("idle", 5000, idleNow);
    try expectEqual(@as(usize, 0), t.named("StopFailure").len);
}

/// The thread's only turn, as the app-server tells it once it is loaded again.
fn theTurnIs(t: *Setup, status: []const u8) void {
    t.reply("thread/turns/list", std.fmt.allocPrint(t.arena, "{{\"data\":[{{\"id\":\"turn-1\",\"status\":\"{s}\"}}],\"nextCursor\":null}}", .{status}) catch @panic("oom"));
}

/// gasho-daemon ends, and the next one (now `t.sessions`) loads what it kept.
fn startedAgain(t: *Setup) !void {
    try t.sessions.detachAll();
    try untilClients(t, 0);
    try t.remake().load();
    try t.until("loaded", 5000, idleNow);
}

fn oneFailure(t: *Setup) bool {
    return t.named("StopFailure").len == 1;
}

fn someFailure(t: *Setup) bool {
    return t.named("StopFailure").len > 0;
}

// 4rtofl/Gasho.Daemon#530: a turn that stopped with gasho-daemon and the app-server left no word to the person. Codex
// marks it as interrupted in the conversation by itself.
test "a_turn_cut_with_gasho_daemon_and_the_app_server_is_told_once_however_often_gasho_daemon_starts_again" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("長い作業"));
    theTurnIs(t, "interrupted");
    for (0..3) |_| {
        try startedAgain(t);
        try t.until("the failure", 5000, someFailure);
        const page = try t.sessions.page(t.arena, THREAD, null, 80);
        var marks: usize = 0;
        for (page.entries) |e| if (e.interrupted == true) {
            marks += 1;
        };
        try expectEqual(@as(usize, 1), marks);
    }
    try pause(30);
    // A conversation open in a browser is told of Codex's mark too: it does not read the conversation again.
    try expectUuids(t, &.{"turn-1:interrupted"});
    try expectEqual(@as(usize, 1), t.named("StopFailure").len);
    try expectEqualStrings(sessions_mod.TURN_CUT, t.named("StopFailure")[0].summary.?);
    try expectEqual(@as(usize, 0), t.named("Stop").len);
    try expectEqual(@as(usize, 1), t.count("turn/start"));
}

test "a_turn_that_completed_while_gasho_daemon_was_away_is_told_as_ended_and_not_as_cut" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("長い作業"));
    theTurnIs(t, "completed");
    try startedAgain(t);
    try t.until("the end", 5000, oneStop);
    try startedAgain(t);
    try pause(30);
    try expectEqual(@as(usize, 1), t.named("Stop").len);
    try expectEqual(@as(usize, 0), t.named("StopFailure").len);
}

test "a_turn_that_ended_before_gasho_daemon_did_is_not_told_again" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("長い作業"));
    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}");
    t.idle();
    try t.until("the end", 5000, oneStop);
    // Written as the turn ends, not as gasho-daemon does: it may be killed.
    try t.untilSaved(struct {
        fn ok(thread: Value) bool {
            return thread.get("turn") == null;
        }
    }.ok);
    theTurnIs(t, "completed");
    try startedAgain(t);
    try pause(30);
    try expectEqual(@as(usize, 1), t.named("Stop").len);
    try expectEqual(@as(usize, 0), t.named("StopFailure").len);
}

test "a_turn_cut_with_the_app_server_while_gasho_daemon_goes_on_is_told_as_cut_and_not_as_ended" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // Read before: what it lacks of the conversation is told as the thread is loaded again.
    _ = try t.sessions.page(t.arena, THREAD, null, 80);
    _ = try t.input(said("長い作業"));
    theTurnIs(t, "interrupted");
    t.server.dropClients();
    try t.until("the failure", 8000, oneFailure);
    try expectUuids(t, &.{"turn-1:interrupted"});
    try expectEqualStrings(sessions_mod.TURN_CUT, t.named("StopFailure")[0].summary.?);
    try expectEqual(@as(usize, 0), t.named("Stop").len);
}

/// The items of the turn "turn-1", as thread/items/list gives them: what the person said (u1), and the agent's
/// messages.
fn itsItemsAre(t: *Setup, messages: []const []const u8) void {
    var data: std.ArrayList(u8) = .empty;
    data.appendSlice(t.arena,
        \\{"data":[{"turnId":"turn-1","item":{"type":"userMessage","id":"u1","content":[{"type":"text","text":"長い作業"}]}}
    ) catch @panic("oom");
    for (messages) |id| {
        data.print(t.arena, ",{{\"turnId\":\"turn-1\",\"item\":{{\"type\":\"agentMessage\",\"id\":\"{s}\",\"text\":\"{s} の文\"}}}}", .{ id, id }) catch @panic("oom");
    }
    data.appendSlice(t.arena, "],\"nextCursor\":null}") catch @panic("oom");
    t.reply("thread/items/list", data.items);
}

fn appendedIs(t: *Setup, expected: []const []const u8) bool {
    const got = t.appended();
    if (got.len != expected.len) return false;
    for (got, expected) |a, b| if (!std.mem.eql(u8, a, b)) return false;
    return true;
}

/// A turn under way whose instruction (u1) and first message (m1) the browsers have.
fn working(t: *Setup) !void {
    try t.launch();
    _ = try t.input(said("長い作業"));
    t.notify("item/completed", "{\"item\":{\"type\":\"userMessage\",\"id\":\"u1\",\"content\":[{\"type\":\"text\",\"text\":\"長い作業\"}]}}");
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"m1 の文\"}}");
    try t.until("the first message", 5000, struct {
        fn ok(s: *Setup) bool {
            return appendedIs(s, &.{ "u1", "m1" });
        }
    }.ok);
}

// 4rtofl/Gasho.Daemon#536: a browser reads a conversation once, as it opens it: what Codex said while gasho-daemon was
// away did not reach one that stayed open. No page is read here, as none is by such a browser.
test "what_codex_said_while_gasho_daemon_was_away_reaches_the_browsers_once_the_turn_has_ended" {
    const t = try Setup.init();
    defer t.deinit();
    try working(t);
    theTurnIs(t, "completed");
    itsItemsAre(t, &.{ "m1", "m2", "m3" });
    try startedAgain(t);
    try t.until("the end", 5000, oneStop);
    // Those told before gasho-daemon ended are not told again.
    try expectUuids(t, &.{ "u1", "m1", "m2", "m3" });
    try expectEqualStrings("m3 の文", t.named("Stop")[0].summary.?);
    try startedAgain(t);
    try pause(30);
    try expectUuids(t, &.{ "u1", "m1", "m2", "m3" });
}

test "what_codex_said_while_gasho_daemon_was_away_reaches_the_browsers_while_the_turn_goes_on" {
    const t = try Setup.init();
    defer t.deinit();
    try working(t);
    theTurnIs(t, "inProgress");
    itsItemsAre(t, &.{ "m1", "m2" });
    t.server.setStatus("{\"type\":\"active\",\"activeFlags\":[]}");
    try t.sessions.detachAll();
    try untilClients(t, 0);
    try t.remake().load();
    try t.until("what it said", 5000, struct {
        fn ok(s: *Setup) bool {
            return appendedIs(s, &.{ "u1", "m1", "m2" });
        }
    }.ok);
    // Told by the app-server too, as it was read.
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m2\",\"text\":\"続き\"}}");
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m3\",\"text\":\"続き\"}}");
    try t.until("the next message", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.wasAppended("m3");
        }
    }.ok);
    try expectUuids(t, &.{ "u1", "m1", "m2", "m3" });
}

test "a_conversation_that_gained_nothing_while_gasho_daemon_was_away_is_told_nothing" {
    const t = try Setup.init();
    defer t.deinit();
    try working(t);
    theTurnIs(t, "completed");
    itsItemsAre(t, &.{"m1"});
    try startedAgain(t);
    try t.until("the end", 5000, oneStop);
    try expectUuids(t, &.{ "u1", "m1" });
    // Nor is one that was idle as gasho-daemon ended read at all.
    const read = t.count("thread/items/list");
    try startedAgain(t);
    try pause(30);
    try expectUuids(t, &.{ "u1", "m1" });
    try expectEqual(read, t.count("thread/items/list"));
}

test "a_thread_with_no_message_yet_whose_command_ended_while_gasho_daemon_was_away_is_loaded_again" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(typed("!sleep 1"));
    try expectEqual(p.SessionStatus.busy, t.info().status);
    t.refuse("thread/turns/list", "thread thread-1 is not materialized yet");
    try startedAgain(t);
    try t.until("the end", 5000, oneStop);
    try expectEqual(@as(usize, 0), t.named("StopFailure").len);
}

// The session that launched a thread is kept with it, and read again after a restart of gasho-daemon.
test "the_parent_of_a_session_is_kept_in_the_file_and_loaded_again" {
    const t = try Setup.init();
    defer t.deinit();
    _ = try t.launchWith(.{ .cwd = "/work", .launched_by = .{ .session_id = "parent-1", .cwd = "/repo" } });
    const by = t.info().launched_by.?;
    try expectEqualStrings("parent-1", by.session_id);
    try expectEqualStrings("/repo", by.cwd);
    try t.expectJson("{\"sessionId\":\"parent-1\",\"cwd\":\"/repo\"}", kept0(t).get("launchedBy"));
    t.server.dropClients();

    try t.remake().load();
    const again = t.info().launched_by.?;
    try expectEqualStrings("parent-1", again.session_id);
    try expectEqualStrings("/repo", again.cwd);
}

test "the_file_of_the_typescript_version_is_read" {
    const t = try Setup.init();
    defer t.deinit();
    try t.writeFile("[\n  {\n    \"threadId\": \"thread-1\",\n    \"cwd\": \"/work\",\n    \"launchedAt\": 1764547200000.4\n  },\n  { \"threadId\": 7, \"cwd\": \"/x\" }\n]\n");
    try t.remake().load();
    const s = t.sessions.sessions(t.arena);
    try expectEqual(@as(usize, 1), s.len);
    try expectEqual(@as(?i64, 1_764_547_200_000), s[0].started_at);
    try expect(s[0].name == null);
    try t.until("loaded", 5000, idleNow);
}

const LOADED =
    \\{"thread":{"id":"thread-1","cwd":"/work","status":{"type":"idle"},"name":null,"createdAt":100,"updatedAt":200},"model":"gpt-test"}
;

test "a_thread_that_could_not_be_loaded_is_loaded_again_and_the_input_waiting_for_it_goes" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.on("thread/resume", struct {
        fn call(s: *Setup, _: Allocator, _: Value, server: *Server) Reply {
            if (server.count("thread/resume") <= 1) return .{ .err = "the thread is busy loading" };
            return .{ .ok = s.parse(LOADED) };
        }
    }.call);
    t.server.dropClients();
    try t.untilCalled("thread/resume", 1);
    try t.untilStatus(.unknown);
    try expectEqual(@as(?bool, true), (try t.input(said("待っている発言"))).queued);
    try t.untilCalled("thread/resume", 2);
    try t.untilCalled("turn/start", 1);
    try t.untilNothingWaits();
}

test "a_session_removed_while_its_thread_waits_to_be_loaded_again_is_not_loaded" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.refuse("thread/resume", "the thread is busy loading");
    t.server.dropClients();
    try t.untilCalled("thread/resume", 1);
    try expect((try t.sessions.remove(t.arena, THREAD)).ok);
    try pause(1300);
    try expectEqual(@as(usize, 1), t.count("thread/resume"));
}

test "a_thread_codex_no_longer_has_is_taken_off_the_list" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.dropClients();
    t.refuse("thread/resume", "no rollout found for thread id " ++ THREAD);
    try t.remake().load();
    try t.until("gone", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.sessions.sessions(s.arena).len == 0;
        }
    }.ok);
    // Told once the file is saved without it.
    try t.untilEvents("SessionEnd", 1);
}

test "removing_a_session_stops_its_turn_and_leaves_the_thread_the_conversation_stays_with_codex" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("x"));
    try expect((try t.sessions.remove(t.arena, THREAD)).ok);
    try t.expectJson("{\"threadId\":\"thread-1\",\"turnId\":\"turn-1\"}", t.called("turn/interrupt")[0]);
    try t.expectJson("{\"threadId\":\"thread-1\"}", t.called("thread/unsubscribe")[0]);
    try expect(!t.sessions.has(THREAD));
    try expectEqual(@as(usize, 1), t.named("SessionEnd").len);
    try expectEqualStrings("removed", t.named("SessionEnd")[0].summary.?);
    try t.expectJson("[]", kept(t));
    try t.remake().load();
    try expectEqual(@as(usize, 0), t.sessions.sessions(t.arena).len);
}

test "a_fork_is_a_new_session_named_here_and_in_codex_and_the_session_forked_goes_on" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    var why: Why = .{};
    try expectEqualStrings("fork-1", try t.sessions.fork(t.arena, THREAD, "調査 のフォーク", null, &why));
    try t.expectJson("{\"threadId\":\"thread-1\",\"excludeTurns\":true}", t.called("thread/fork")[0]);
    const named = t.called("thread/name/set");
    try t.expectJson("{\"threadId\":\"fork-1\",\"name\":\"調査 のフォーク\"}", named[named.len - 1]);
    const listed = t.sessions.sessions(t.arena);
    try expectEqual(@as(usize, 2), listed.len);
    try expectEqualStrings(THREAD, listed[0].session_id);
    try expect(listed[0].name == null);
    try expectEqualStrings("fork-1", listed[1].session_id);
    try expectEqualStrings("調査 のフォーク", listed[1].name.?);
    const second = Value.asArray(kept(t)).?[1];
    try expectEqualStrings("fork-1", t.str(second, &.{"threadId"}).?);
    try expectEqualStrings("調査 のフォーク", t.str(second, &.{"name"}).?);

    // A thread with no message yet has nothing to copy.
    t.refuse("thread/fork", "no rollout found for thread id " ++ THREAD);
    try expectError(error.Failed, t.sessions.fork(t.arena, THREAD, "x", null, &why));
    try expectEqualStrings(sessions_mod.NOTHING_SAID, why.text);
    try expectError(error.Failed, t.sessions.fork(t.arena, "another", "x", null, &why));
    try expectEqual(@as(usize, 2), t.count("thread/fork"));
}

const expectError = testing.expectError;

fn notChat(_: *anyopaque, _: []const u8) bool {
    return false;
}

pub fn noChat(t: *Setup) sessions_mod.ChatFolder {
    return .{ .ctx = t, .call = notChat };
}

test "a_thread_gasho_does_not_have_open_is_opened_again_in_its_folder_named_after_its_first_message_in_gasho_alone" {
    const t = try Setup.init();
    defer t.deinit();
    const cwd = t.dir.path;
    t.on("thread/resume", struct {
        fn call(s: *Setup, a: Allocator, params: Value, _: *Server) Reply {
            const id = Value.asString(params.get("threadId")).?;
            if (std.mem.eql(u8, id, "gone")) return .{ .err = "no rollout found for thread id gone" };
            if (std.mem.eql(u8, id, "moved")) return .{ .ok = s.parse(
                \\{"thread":{"id":"moved","cwd":"/no/such/folder","status":{"type":"idle"}}}
            ) };
            return .{ .ok = s.parse(std.fmt.allocPrint(a,
                \\{{"thread":{{"id":"{s}","cwd":"{s}","status":{{"type":"idle"}},"name":null,"preview":" 前の\n作業 ",
                \\"createdAt":100,"updatedAt":200}},"model":"gpt-test"}}
            , .{ id, s.dir.path }) catch @panic("oom")) };
        }
    }.call);
    var why: Why = .{};
    try expectEqualStrings("old", try t.sessions.reopen(t.arena, "old", noChat(t), null, &why));
    try t.expectJson("{\"threadId\":\"old\",\"excludeTurns\":true}", t.called("thread/resume")[0]);
    const s = t.info();
    try expectEqualStrings(cwd, s.cwd);
    try expectEqualStrings("前の 作業", s.name.?);
    try expectEqual(p.SessionStatus.idle, s.status);
    try expectEqual(@as(usize, 0), t.count("thread/name/set"));
    try expectEqualStrings("old", t.str(kept0(t), &.{"threadId"}).?);

    // Open already: nothing is asked of Codex.
    try expectEqualStrings("old", try t.sessions.reopen(t.arena, "old", noChat(t), null, &why));
    try expectEqual(@as(usize, 1), t.count("thread/resume"));

    try expectError(error.Failed, t.sessions.reopen(t.arena, "gone", noChat(t), null, &why));
    try expectEqualStrings(@import("../session/history.zig").NO_RECORD, why.text);
    // Its folder is gone: the thread is left again, and is no session.
    try expectError(error.Failed, t.sessions.reopen(t.arena, "moved", noChat(t), null, &why));
    try expectEqualStrings("会話のフォルダーがありません：/no/such/folder", why.text);
    try expectEqual(@as(usize, 1), t.count("thread/unsubscribe"));
    try t.expectJson("{\"threadId\":\"moved\"}", t.called("thread/unsubscribe")[0]);
    try expectEqual(@as(usize, 1), t.sessions.sessions(t.arena).len);
}

pub fn expectIds(threads: []const Value, expected: []const []const u8) !void {
    try expectEqual(expected.len, threads.len);
    for (expected, threads) |x, thread| try expectEqualStrings(x, Value.asString(thread.get("id")).?);
}

test "a_folders_past_threads_are_asked_for_by_it_page_by_page_the_last_used_first_without_those_open" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.on("thread/list", struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            return .{ .ok = s.parse(if (params.get("cursor") == null)
                \\{"data":[{"id":"thread-1","cwd":"/work","updatedAt":300,"preview":"thread-1"},
                \\{"id":"a","cwd":"/work","updatedAt":200,"preview":"a"}],"nextCursor":"next"}
            else
                \\{"data":[{"id":"b","cwd":"/work","updatedAt":100,"preview":"b"}],"nextCursor":null}
            ) };
        }
    }.call);
    var why: Why = .{};
    try expectIds(try t.sessions.pastThreads(t.arena, "/work", false, 30, &why), &.{ "a", "b" });
    const asked = t.called("thread/list");
    try t.expectJson("{\"sortKey\":\"updated_at\",\"limit\":50,\"cwd\":\"/work\"}", asked[0]);
    try expectEqualStrings("next", t.str(asked[1], &.{"cursor"}).?);
    // Once there are enough, the next page is not asked for.
    try expectIds(try t.sessions.pastThreads(t.arena, "/work", false, 1, &why), &.{"a"});
    try expectEqual(@as(usize, 3), t.count("thread/list"));

    t.refuse("thread/list", "Method not found: thread/list");
    try expectError(error.Failed, t.sessions.pastThreads(t.arena, "/work", false, 30, &why));
}

test "with_the_folders_inside_it_all_threads_are_read_and_those_of_the_folder_and_inside_it_kept" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("thread/list",
        \\{"data":[{"id":"inside","cwd":"/w/app/web","updatedAt":4},{"id":"beside","cwd":"/w/app-x","updatedAt":3},
        \\{"id":"top","cwd":"/w/app","updatedAt":2},{"id":"elsewhere","cwd":"/v","updatedAt":1}],"nextCursor":null}
    );
    var why: Why = .{};
    try expectIds(try t.sessions.pastThreads(t.arena, "/w/app", true, 30, &why), &.{ "inside", "top" });
    try t.expectJson("{\"sortKey\":\"updated_at\",\"limit\":50}", t.called("thread/list")[0]);
}
