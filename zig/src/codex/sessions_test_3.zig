// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's sessions (codex_sessions/tests.rs), continued: hibernation, saved inputs, token usage and the history.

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
const said = h.said;
const typed = h.typed;
const pause = h.pause;
const rep = @import("../visual/screen_fixtures.zig").rep;
const sessions_mod = @import("sessions.zig");
const kept_mod = @import("sessions_kept.zig");
const token_days = @import("../session/token_days.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");
const map = @import("map.zig");

const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;
const kept = second.kept;
const kept0 = second.kept0;

/// A turn of the thread ended, and it is idle: it has a conversation that Codex keeps.
fn finishTurn(t: *Setup, turn: []const u8) !void {
    t.notify("turn/completed", try std.fmt.allocPrint(t.arena, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"completed\",\"items\":[]}}}}", .{turn}));
    t.idle();
    try t.untilStatus(.idle);
}

fn nameIs(t: *Setup, name: []const u8) bool {
    const all = t.sessions.sessions(t.arena);
    return all.len > 0 and second.strEql(all[0].name, name);
}

fn nameCalled(t: *Setup) bool {
    return t.count("thread/name/set") > 0;
}

test "a_session_started_without_a_name_is_named_after_its_first_message_in_gasho_and_in_codex" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try expectEqual(true, kept0(t).get("autoName").?.bool);
    const text = rep("あ", 70) ++ "\n2 行目";
    _ = try t.input(said(text));
    const name = rep("あ", 60);
    try t.until("named", 5000, struct {
        fn ok(s: *Setup) bool {
            return nameIs(s, rep("あ", 60));
        }
    }.ok);
    try t.until("told to Codex", 5000, nameCalled);
    try expectEqual(@as(usize, 1), t.count("thread/name/set"));
    try t.expectJson("{\"threadId\":\"thread-1\",\"name\":\"" ++ name ++ "\"}", t.called("thread/name/set")[0]);
    try t.untilSaved(struct {
        fn ok(thread: Value) bool {
            return second.strEql(Value.asString(thread.get("name")), rep("あ", 60));
        }
    }.ok);
    try expect(kept0(t).get("autoName") == null);

    // Only after the first message.
    try finishTurn(t, "turn-1");
    _ = try t.input(said("2つ目"));
    try t.untilCalled("turn/start", 2);
    try pause(100);
    try expectEqual(@as(usize, 1), t.count("thread/name/set"));
}

test "a_session_named_before_its_first_message_keeps_that_name" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.notify("thread/name/updated", "{\"threadName\":\"Codex で付けた名前\"}");
    try t.until("named", 5000, struct {
        fn ok(s: *Setup) bool {
            return nameIs(s, "Codex で付けた名前");
        }
    }.ok);
    _ = try t.input(said("最初の発言"));
    try pause(100);
    try expectEqual(@as(usize, 0), t.count("thread/name/set"));
    try expectEqualStrings("Codex で付けた名前", t.info().name.?);
}

test "a_first_message_sent_while_gasho_daemon_was_away_names_the_session_once_it_is_loaded_again" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.dropClients();
    t.reply("thread/resume",
        \\{"thread":{"id":"thread-1","cwd":"/work","status":{"type":"idle"},"name":null,
        \\"preview":"ターミナルから送った発言","createdAt":100,"updatedAt":200},"model":"gpt-test"}
    );
    try t.remake().load();
    try t.until("named", 5000, struct {
        fn ok(s: *Setup) bool {
            return nameIs(s, "ターミナルから送った発言");
        }
    }.ok);
    try t.until("told to Codex", 5000, nameCalled);
}

fn awake(t: *Setup) bool {
    return t.info().hibernation == null;
}

fn savedAwake(thread: Value) bool {
    return thread.get("hibernated") == null;
}

test "an_idle_session_left_alone_is_hibernated_and_an_input_loads_it_again_and_goes" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // A thread with no message yet would be gone once unloaded.
    try t.sessions.hibernateIdle(0);
    try expectEqual(@as(usize, 0), t.count("thread/unsubscribe"));
    _ = try t.input(said("最初の発言"));
    try finishTurn(t, "turn-1");
    // Used just now.
    try t.sessions.hibernateIdle(60_000);
    try expectEqual(@as(usize, 0), t.count("thread/unsubscribe"));

    try t.sessions.hibernateIdle(0);
    try expectEqual(@as(usize, 1), t.count("thread/unsubscribe"));
    try t.expectJson("{\"threadId\":\"thread-1\"}", t.called("thread/unsubscribe")[0]);
    const s = t.info();
    try expectEqual(p.SessionInfoHibernation.hibernated, s.hibernation.?);
    try expectEqual(p.SessionStatus.idle, s.status);
    try expect(Value.asInt(t.at(kept0(t), &.{ "hibernated", "at" })) != null);
    // The app-server unloads it: it stays so.
    t.notify("thread/closed", "{}");
    try pause(200);
    try expectEqual(@as(usize, 0), t.count("thread/resume"));
    // Its conversation is read without loading it.
    try expect((try t.sessions.page(t.arena, THREAD, null, 80)).why == null);
    try expectEqual(@as(usize, 0), t.count("thread/resume"));

    try expectEqual(@as(?bool, true), (try t.input(said("続き"))).queued);
    try t.untilCalled("thread/resume", 1);
    try t.untilCalled("turn/start", 2);
    try expectEqualStrings("続き", t.textOfInput(t.called("turn/start")[1]));
    try expect(t.info().hibernation == null);
    try t.untilSaved(savedAwake);
}

const LOADED =
    \\{"thread":{"id":"thread-1","cwd":"/work","status":{"type":"idle"},"name":null,"createdAt":100,"updatedAt":200},"model":"gpt-test"}
;

fn resumeError(t: *Setup) bool {
    return t.info().resume_error != null;
}

test "a_hibernated_session_stays_unloaded_after_a_restart_until_it_is_woken_and_says_why_it_could_not_come_back" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("最初の発言"));
    try finishTurn(t, "turn-1");
    try t.sessions.hibernateIdle(0);
    t.server.dropClients();

    const again = t.remake();
    try again.load();
    try pause(300);
    try expectEqual(@as(usize, 0), t.server.clients());
    try expectEqual(@as(usize, 0), t.count("thread/resume"));
    try expectEqual(p.SessionInfoHibernation.hibernated, t.info().hibernation.?);
    try expectEqual(@as(usize, 0), again.waitingInputs());

    t.refuse("thread/resume", "the thread is busy loading");
    try expectEqual(@as(?bool, true), (try t.input(said("戻ってから送る"))).queued);
    try t.until("the failed load", 5000, resumeError);
    var s = t.info();
    try expectEqual(p.SessionInfoHibernation.hibernated, s.hibernation.?);
    try expectEqual(@as(?i64, 1), s.pending_inputs);
    try expectEqual(@as(usize, 0), again.waitingInputs());
    try t.expectJson("[{\"text\":\"戻ってから送る\"}]", kept0(t).get("inputs"));

    t.reply("thread/resume", LOADED);
    again.wake(THREAD);
    try t.untilCalled("turn/start", 2);
    try expectEqualStrings("戻ってから送る", t.textOfInput(t.called("turn/start")[1]));
    s = t.info();
    try expect(s.hibernation == null and s.resume_error == null);
}

fn busyNow(t: *Setup) bool {
    return t.info().status == .busy;
}

fn idleNow(t: *Setup) bool {
    return t.info().status == .idle;
}

test "inputs_waiting_when_gasho_daemon_stops_are_kept_and_sent_after_a_restart_once_the_thread_is_idle" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("1つ目"));
    try expectEqual(@as(?bool, true), (try t.input(said("2つ目"))).queued);
    try t.expectJson("[{\"text\":\"2つ目\"}]", kept0(t).get("inputs"));
    t.server.dropClients();

    t.server.setStatus("{\"type\":\"active\",\"activeFlags\":[]}");
    try t.remake().load();
    try t.until("loaded", 5000, busyNow);
    try expectEqual(@as(?i64, 1), t.info().pending_inputs);
    try expectEqual(@as(usize, 1), t.count("turn/start"));
    t.idle();
    try t.untilCalled("turn/start", 2);
    try expectEqualStrings("2つ目", t.textOfInput(t.called("turn/start")[1]));
    try t.untilSaved(struct {
        fn ok(thread: Value) bool {
            return thread.get("inputs") == null;
        }
    }.ok);
}

const AT: i64 = 1_796_000_000_000;

test "an_input_codex_took_before_gasho_daemon_stopped_is_not_sent_again_one_it_did_not_take_is" {
    const t = try Setup.init();
    defer t.deinit();
    try t.writeFile(try std.fmt.allocPrint(t.arena,
        \\[{{"threadId":"thread-1","cwd":"/work","launchedAt":1,"inputs":[{{"text":"送った","typingAt":{d}}},{{"text":"まだ"}}]}}]
    , .{AT}));
    t.reply("thread/turns/list", try std.fmt.allocPrint(t.arena,
        \\{{"data":[
        \\{{"id":"turn-9","status":"completed","startedAt":{d},"items":[
        \\{{"type":"userMessage","id":"u9","startedAtMs":{d},"content":[{{"type":"text","text":"送った","text_elements":[]}}]}}]}},
        \\{{"id":"turn-8","status":"completed","items":[
        \\{{"type":"userMessage","id":"u8","startedAtMs":{d},"content":[{{"type":"text","text":"まだ","text_elements":[]}}]}}]}}
        \\],"nextCursor":null}}
    , .{ AT / 1000, AT + 20, AT - 60_000 }));
    try t.remake().load();
    try t.untilCalled("turn/start", 1);
    try expectEqualStrings("まだ", t.textOfInput(t.called("turn/start")[0]));
    try pause(100);
    try expectEqual(@as(usize, 1), t.count("turn/start"));
}

test "a_command_for_the_shell_that_may_have_run_before_gasho_daemon_stopped_is_not_sent_again" {
    const t = try Setup.init();
    defer t.deinit();
    // Saved with the mark of Gasho's screen; a "!" from the control socket is saved without it, and goes as a message.
    try t.writeFile(try std.fmt.allocPrint(t.arena,
        \\[{{"threadId":"thread-1","cwd":"/work","launchedAt":1,"inputs":[{{"text":"!git push","typingAt":{d},"shell":true}},
        \\{{"text":"!echo 発言として","shell":false}}]}}]
    , .{AT}));
    try t.remake().load();
    try t.untilCalled("turn/start", 1);
    try expectEqualStrings("!echo 発言として", t.textOfInput(t.called("turn/start")[0]));
    try expectEqual(@as(usize, 0), t.count("thread/shellCommand"));
    try t.untilEvents("StopFailure", 1);
    try expect(h.contains(t.named("StopFailure")[0].summary.?, "実行されたかどうか分かりません"));
}

test "an_input_with_images_waiting_when_gasho_daemon_stops_is_sent_with_its_images_after_a_restart" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("1つ目"));
    const images = [_][]const u8{"/a/1-x.png"};
    try expectEqual(@as(?bool, true), (try t.input(.{ .text = "見て\n\n@/a/1-x.png\n@/a/2-notes.txt", .images = &images })).queued);
    try t.expectJson("[{\"text\":\"見て\\n\\n@/a/1-x.png\\n@/a/2-notes.txt\",\"images\":[\"/a/1-x.png\"]}]", kept0(t).get("inputs"));
    t.server.dropClients();

    t.server.setStatus("{\"type\":\"active\",\"activeFlags\":[]}");
    try t.remake().load();
    try t.until("loaded", 5000, busyNow);
    t.idle();
    try t.untilCalled("turn/start", 2);
    try t.expectJson(
        \\[{"type":"text","text":"見て\n\n@/a/1-x.png\n@/a/2-notes.txt","text_elements":[]},{"type":"localImage","path":"/a/1-x.png"}]
    , t.called("turn/start")[1].get("input"));
}

test "an_input_of_an_image_alone_is_rechecked_by_its_images" {
    // An image alone (no text) was being sent when gasho-daemon stopped. Codex's last message since is also an image
    // alone: the input is not sent again only if it is the same image.
    for ([_][]const u8{ "/a/1-x.png", "/a/2-y.png" }, [_]bool{ false, true }) |seen, sent_again| {
        const t = try Setup.init();
        defer t.deinit();
        try t.writeFile(try std.fmt.allocPrint(t.arena,
            \\[{{"threadId":"thread-1","cwd":"/work","launchedAt":1,"inputs":[{{"text":"","images":["/a/1-x.png"],"typingAt":{d}}},{{"text":"次"}}]}}]
        , .{AT}));
        t.reply("thread/turns/list", try std.fmt.allocPrint(t.arena,
            \\{{"data":[{{"id":"turn-9","status":"completed","startedAt":{d},"items":[
            \\{{"type":"userMessage","id":"u9","startedAtMs":{d},"content":[{{"type":"localImage","path":"{s}"}}]}}]}}],"nextCursor":null}}
        , .{ AT / 1000, AT + 20, seen }));
        try t.remake().load();
        try t.untilCalled("turn/start", 1);
        const sent = t.called("turn/start")[0];
        if (sent_again) {
            try t.expectJson("[{\"type\":\"localImage\",\"path\":\"/a/1-x.png\"}]", sent.get("input"));
        } else {
            try expectEqualStrings("次", t.textOfInput(sent));
        }
        try pause(100);
        try expectEqual(@as(usize, 1), t.count("turn/start"));
    }
}

test "session_wake_and_an_input_while_the_thread_is_being_left_load_it_once_it_has_been_left" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("最初の発言"));
    try finishTurn(t, "turn-1");
    t.on("thread/unsubscribe", struct {
        fn call(s: *Setup, _: Allocator, _: Value, _: *Server) Reply {
            // Comes in before Codex has answered.
            s.sessions.wake(THREAD);
            return .{ .ok = s.parse("{\"status\":\"unsubscribed\"}") };
        }
    }.call);
    try t.sessions.hibernateIdle(0);
    try t.untilCalled("thread/resume", 1);
    try t.until("awake", 5000, awake);
}

test "a_session_is_named_after_the_first_line_of_its_message_that_says_something" {
    const nameLine = sessions_mod.nameLine;
    try expectEqualStrings("最初の行", nameLine("最初の行\n2 行め").?);
    try expectEqualStrings("画像を見て", nameLine("\n  @/a/attachments/1-x.png @/a/2-y.png\n画像を見て").?);
    try expectEqualStrings("本文", nameLine("/review\n!ls\n本文").?);
    try expect(nameLine("@/a/attachments/1-x.png") == null);
    try expect(nameLine("/compact") == null);
    // Blanks are those of Unicode (str::trim and split_whitespace): U+3000, typed in Japanese, is one.
    try expectEqualStrings("@a　これを見て", nameLine("　@a　これを見て　").?);
    try expectEqualStrings("本文", nameLine("　\n　/review\n本文").?);
    try expect(nameLine("@a　@b") == null);
}

test "a_saved_input_is_read_without_the_fields_an_older_version_did_not_save_and_keeps_them_when_it_has_them" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const read = struct {
        fn run(arena: Allocator, text: []const u8) !sessions_mod.Input {
            return kept_mod.inputFromJson(arena, try json.parse(arena, text));
        }
    }.run;
    const old_text = "{\"text\":\"古い形\",\"typingAt\":5}";
    const old = try read(a, old_text);
    try expectEqualStrings("古い形", old.text);
    try expectEqual(@as(?i64, 5), old.typing_at);
    try expect(old.id == null and old.images.len == 0 and old.model == null and old.effort == null);
    try expect(!old.recheck and !old.shell and old.simplify == null and old.fast == null and old.plan == null);
    try expect((try json.parse(a, old_text)).eql(kept_mod.inputToJson(a, old)));
    const full =
        \\{"text":"添付つき","images":["/a/1-x.png"],"model":"gpt-test","effort":"high","typingAt":5,"recheck":true}
    ;
    const i = try read(a, full);
    try expectEqual(@as(usize, 1), i.images.len);
    try expectEqualStrings("/a/1-x.png", i.images[0]);
    try expectEqualStrings("gpt-test", i.model.?);
    try expectEqualStrings("high", i.effort.?);
    try expect((try json.parse(a, full)).eql(kept_mod.inputToJson(a, i)));
}

test "a_session_woken_without_an_input_is_not_hibernated_again_at_the_next_check" {
    const t = try Setup.init();
    defer t.deinit();
    try t.writeFile("[{\"threadId\":\"thread-1\",\"cwd\":\"/work\",\"launchedAt\":1,\"hibernated\":{\"at\":2}}]");
    // Its last activity is long past.
    t.reply("thread/resume",
        \\{"thread":{"id":"thread-1","cwd":"/work","status":{"type":"idle"},"name":null,"preview":"最初の発言",
        \\"createdAt":1,"updatedAt":1},"model":"gpt-test"}
    );
    const again = t.remake();
    try again.load();
    again.wake(THREAD);
    try t.until("awake", 5000, awake);
    try again.hibernateIdle(60_000);
    try expectEqual(@as(usize, 0), t.count("thread/unsubscribe"));
    try expect(t.info().hibernation == null);
    try t.untilSaved(savedAwake);
    try expect(Value.asInt(kept0(t).get("launchedAt")).? > 1);
}

test "a_session_loaded_again_before_its_first_message_is_still_named_after_it" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.dropClients();
    t.reply("thread/resume",
        \\{"thread":{"id":"thread-1","cwd":"/work","status":{"type":"idle"},"name":null,"preview":"",
        \\"createdAt":100,"updatedAt":200},"model":"gpt-test"}
    );
    try t.remake().load();
    try t.until("loaded", 5000, idleNow);
    _ = try t.input(said("最初の発言"));
    try t.until("named", 5000, struct {
        fn ok(s: *Setup) bool {
            return nameIs(s, "最初の発言");
        }
    }.ok);
}

test "an_input_whose_turn_start_the_connection_ended_before_answering_is_not_sent_again_if_codex_took_it" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.on("turn/start", struct {
        fn call(s: *Setup, a: Allocator, params: Value, server: *Server) Reply {
            const text = Value.asString(Value.asArray(params.get("input")).?[0].get("text")).?;
            s.reply("thread/turns/list", std.fmt.allocPrint(a,
                \\{{"data":[{{"id":"turn-1","status":"completed","items":[
                \\{{"type":"userMessage","id":"u1","startedAtMs":{d},"content":[{{"type":"text","text":"{s}"}}]}}]}}],"nextCursor":null}}
            , .{ util.nowMs(), text }) catch @panic("oom"));
            // Said idle before thread/resume is answered: nothing is sent before what Codex took is known.
            s.on("thread/resume", struct {
                fn call(x: *Setup, _: Allocator, _: Value, _: *Server) Reply {
                    x.idle();
                    return .{ .ok = x.parse(LOADED) };
                }
            }.call);
            server.dropClients();
            return .{ .ok = s.parse("{\"turn\":{\"id\":\"turn-1\",\"status\":\"inProgress\"}}") };
        }
    }.call);
    _ = try t.input(said("一度だけ"));
    try t.untilCalled("thread/resume", 1);
    try t.untilNothingWaits();
    try pause(200);
    try expectEqual(@as(usize, 1), t.count("turn/start"));
}

/// thread/tokenUsage/updated as the app-server sends it: `inputTokens` holds the cached ones. `thread` is not the
/// session's when given.
fn tokenUsage(t: *Setup, thread: []const u8, input: i64, cached: i64, output: i64, context: i64, window: ?i64) []const u8 {
    const of = if (window) |w| std.fmt.allocPrint(t.arena, "{d}", .{w}) catch @panic("oom") else "null";
    return std.fmt.allocPrint(t.arena,
        \\{{"threadId":"{s}","turnId":"turn-1","tokenUsage":{{
        \\"total":{{"totalTokens":{d},"inputTokens":{d},"cachedInputTokens":{d},"outputTokens":{d},"reasoningOutputTokens":0}},
        \\"last":{{"totalTokens":{d},"inputTokens":{d},"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0}},
        \\"modelContextWindow":{s}}}}}
    , .{ thread, input + output, input, cached, output, context, context, of }) catch @panic("oom");
}

fn report(t: *Setup, input: i64, cached: i64, output: i64, context: i64, window: ?i64) void {
    t.notify("thread/tokenUsage/updated", tokenUsage(t, THREAD, input, cached, output, context, window));
}

fn sum(s: p.SessionInfo) i64 {
    const x = s.tokens orelse return 0;
    return x.input + x.output + x.cache_write + x.cache_read;
}

fn hasTokens(t: *Setup) bool {
    return t.info().tokens != null;
}

fn untilCounted(t: *Setup, n: i64) !void {
    var waited: usize = 0;
    while (t.counted() != n) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
}

test "codexs_token_usage_gives_the_context_window_and_the_tokens_which_a_restart_does_not_count_twice" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // Nothing until Codex reports it.
    const before = t.info();
    try expect(before.context == null and before.tokens == null and before.token_hours == null);

    report(t, 1000, 600, 50, 1050, 200_000);
    try t.until("the first report", 5000, hasTokens);
    const s = t.info();
    const x = s.tokens.?;
    try expectEqual(@as(i64, 400), x.input);
    try expectEqual(@as(i64, 50), x.output);
    try expectEqual(@as(i64, 0), x.cache_write);
    try expectEqual(@as(i64, 600), x.cache_read);
    const c = s.context.?;
    try expectEqual(1050, c.used);
    try expectEqual(200_000, c.size);
    try expectEqual(1.0, c.percent);
    try expectEqual(@as(usize, 1), s.token_hours.?.len);
    try untilCounted(t, 1050);

    // A report without the model's window leaves the context window as it was.
    report(t, 3000, 2000, 150, 2100, null);
    try untilCounted(t, 3150);
    try expectEqual(1050, t.info().context.?.used);

    // After a restart the kept total is the base: the days are told again, and only what is new is added.
    var waited: usize = 0;
    while (!h.contains(t.fileText(), "3150")) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
    t.mutex.lockUncancelable(testing.io);
    t.days.clearRetainingCapacity();
    t.mutex.unlock(testing.io);
    t.server.dropClients();
    try t.remake().load();
    try expectEqual(@as(?i64, 3150), t.counted());
    try expectEqual(@as(i64, 3150), sum(t.info()));
    try t.until("loaded again", 5000, idleNow);
    report(t, 4000, 2500, 200, 3000, 200_000);
    try untilCounted(t, 4200);
    try expectEqual(@as(i64, 4200), sum(t.info()));
}

fn infoOfId(t: *Setup, id: []const u8) p.SessionInfo {
    for (t.sessions.sessions(t.arena)) |s| if (std.mem.eql(u8, s.session_id, id)) return s;
    @panic("the session");
}

fn countedOf(t: *Setup, id: []const u8) ?i64 {
    t.mutex.lockUncancelable(testing.io);
    defer t.mutex.unlock(testing.io);
    const days = t.days.get(id) orelse return null;
    var total: i64 = 0;
    for (days) |d| total += d.tokens;
    return total;
}

test "a_fork_counts_only_what_it_adds_to_the_tokens_it_carries_over_from_the_session_forked" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    report(t, 9000, 0, 100, 9100, 200_000);
    try untilCounted(t, 9100);
    var why: Why = .{};
    try expectEqualStrings("fork-1", try t.sessions.fork(t.arena, THREAD, "フォーク", null, &why));
    // The fork's first report holds the conversation copied from the source: only the reply after it is the fork's.
    t.notify("thread/tokenUsage/updated", tokenUsage(t, "fork-1", 9200, 0, 130, 9330, 200_000));
    try t.until("the fork's report", 5000, struct {
        fn ok(s: *Setup) bool {
            return countedOf(s, "fork-1") == 230;
        }
    }.ok);
    try expectEqual(@as(i64, 230), sum(infoOfId(t, "fork-1")));
    // The source counts as it did.
    try expectEqual(@as(?i64, 9100), t.counted());
    try expectEqual(@as(i64, 9100), sum(infoOfId(t, THREAD)));
}

fn dayOfOld(t: *Setup, day: []const u8) ?i64 {
    t.mutex.lockUncancelable(testing.io);
    defer t.mutex.unlock(testing.io);
    for (t.days.get("old") orelse return null) |d| if (std.mem.eql(u8, d.day, day)) return d.tokens;
    return null;
}

var today_for_test: [10]u8 = undefined;

test "a_thread_opened_again_adds_to_the_days_counted_for_it_before_without_counting_them_again" {
    const t = try Setup.init();
    defer t.deinit();
    t.on("thread/resume", struct {
        fn call(s: *Setup, a: Allocator, params: Value, _: *Server) Reply {
            return .{ .ok = s.parse(std.fmt.allocPrint(a, "{{\"thread\":{{\"id\":\"{s}\",\"cwd\":\"{s}\",\"status\":{{\"type\":\"idle\"}}}}}}", .{
                Value.asString(params.get("threadId")).?, s.dir.path,
            }) catch @panic("oom")) };
        }
    }.call);
    today_for_test = token_days.tokenDayOf(util.nowMs());
    // What TokenDays counted for it while Gasho had it open before.
    const days = try t.arena.dupe(token_days.DayTokens, &.{
        .{ .day = "2026-01-01", .tokens = 500 },
        .{ .day = &today_for_test, .tokens = 300 },
    });
    try t.days.put(t.arena, "old", days);
    var why: Why = .{};
    try expectEqualStrings("old", try t.sessions.reopen(t.arena, "old", second.noChat(t), null, &why));
    // Its first report is what the whole conversation has used: today's tokens stay as they were.
    t.notify("thread/tokenUsage/updated", tokenUsage(t, "old", 9000, 0, 100, 9100, 200_000));
    try t.until("the first report", 5000, struct {
        fn ok(s: *Setup) bool {
            return infoOfId(s, "old").tokens != null;
        }
    }.ok);
    try expectEqual(@as(?i64, 300), dayOfOld(t, &today_for_test));
    try expectEqual(@as(?i64, 500), dayOfOld(t, "2026-01-01"));
    // What it uses from then on adds to them.
    t.notify("thread/tokenUsage/updated", tokenUsage(t, "old", 9200, 0, 130, 9330, 200_000));
    try t.until("the next reply", 5000, struct {
        fn ok(s: *Setup) bool {
            return dayOfOld(s, &today_for_test) == 530;
        }
    }.ok);
    try expectEqual(@as(i64, 9330), sum(infoOfId(t, "old")));
}

test "a_thread_kept_without_its_tokens_counts_only_what_it_uses_from_then_on" {
    const t = try Setup.init();
    defer t.deinit();
    try t.writeFile("[{ \"threadId\": \"thread-1\", \"cwd\": \"/work\", \"launchedAt\": 1 }]");
    try t.remake().load();
    try t.until("loaded", 5000, idleNow);

    report(t, 9000, 0, 100, 9100, 400_000);
    try t.until("the first report", 5000, hasTokens);
    try expectEqual(@as(?i64, 0), t.counted());
    report(t, 9200, 0, 130, 9330, 400_000);
    try untilCounted(t, 230);
    // What it had used before is in the session's total, though not in any day.
    try expectEqual(@as(i64, 9330), sum(t.info()));
}

/// The app-server of `t`, started then (`started`) or running already.
fn startsServer(comptime started: bool) h.StartServer {
    return struct {
        fn call(s: *Setup, _: Allocator, _: []const u8, _: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer {
            return .{ .socket = s.server.socket, .started = started };
        }
    }.call;
}

fn noCodex(_: *Setup, a: Allocator, _: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer {
    return why.fail(a, "no codex", .{});
}

fn listThreads(t: *Setup, ids: []const []const u8) void {
    var data: std.ArrayList(u8) = .empty;
    data.appendSlice(t.arena, "{\"data\":[") catch @panic("oom");
    for (ids, 0..) |id, i| {
        if (i > 0) data.append(t.arena, ',') catch @panic("oom");
        data.print(t.arena, "{{\"id\":\"{s}\",\"cwd\":\"/w/app\",\"updatedAt\":1,\"preview\":\"{s}\"}}", .{ id, id }) catch @panic("oom");
    }
    data.appendSlice(t.arena, "],\"nextCursor\":null}") catch @panic("oom");
    t.reply("thread/list", data.items);
}

const WAIT: Io.Duration = .fromSeconds(2);

fn untilStops(t: *Setup, n: usize) !void {
    var waited: usize = 0;
    while (t.lenOf(&t.stops) != n) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
}

test "without_a_connection_the_history_does_not_wait_for_codex_lists_its_threads_for_the_next_time_and_stops_the_app_server_started_for_it" {
    const t = try Setup.init();
    defer t.deinit();
    listThreads(t, &.{ "a", "b" });
    t.start_server = startsServer(true);
    // Nothing listed yet: none of Codex's, at once.
    try expectEqual(@as(usize, 0), (try t.sessions.history(t.arena, "/w/app", false, 30, WAIT)).len);
    try untilStops(t, 1);
    try expectEqual(@as(usize, 1), t.lenOf(&t.starts));
    try expectEqual(@as(usize, 1), t.count("thread/list"));
    try second.untilClients(t, 0);
    // The next time, those listed then, while they are listed again.
    const past = try t.sessions.history(t.arena, "/w/app", false, 30, WAIT);
    try second.expectIds(past, &.{ "a", "b" });
    try untilStops(t, 2);
    try expectEqual(@as(usize, 2), t.lenOf(&t.starts));
    // Another folder's are not those.
    try expectEqual(@as(usize, 0), (try t.sessions.history(t.arena, "/w/other", false, 30, WAIT)).len);
}

test "an_app_server_that_ran_already_is_left_but_not_stopped_after_the_history" {
    const t = try Setup.init();
    defer t.deinit();
    listThreads(t, &.{"a"});
    t.start_server = startsServer(false);
    _ = try t.sessions.history(t.arena, "/w/app", false, 30, WAIT);
    try t.untilCalled("thread/list", 1);
    try second.untilClients(t, 0);
    try pause(100);
    try expectEqual(@as(usize, 0), t.lenOf(&t.stops));
}

test "when_the_app_server_cannot_be_started_for_the_history_it_is_not_tried_again_for_a_while" {
    const t = try Setup.init();
    defer t.deinit();
    t.start_server = noCodex;
    try expectEqual(@as(usize, 0), (try t.sessions.history(t.arena, "/w/app", false, 30, WAIT)).len);
    var waited: usize = 0;
    while (t.lenOf(&t.starts) != 1) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
    try pause(100);
    try expectEqual(@as(usize, 0), (try t.sessions.history(t.arena, "/w/app", true, 30, WAIT)).len);
    try pause(200);
    try expectEqual(@as(usize, 1), t.lenOf(&t.starts));
}

test "with_a_session_of_codex_connected_the_history_waits_a_little_for_its_threads_and_keeps_the_connection" {
    const t = try Setup.init();
    defer t.deinit();
    listThreads(t, &.{ "a", THREAD });
    t.start_server = startsServer(true);
    try t.launch();
    // The session open is not among them.
    const past = try t.sessions.history(t.arena, "/w/app", false, 30, WAIT);
    try second.expectIds(past, &.{"a"});
    // Not listed in time: those of the last time.
    try second.expectIds(try t.sessions.history(t.arena, "/w/app", false, 30, .zero), &.{"a"});
    try t.untilCalled("thread/list", 2);
    try pause(100);
    try expectEqual(@as(usize, 0), t.lenOf(&t.stops));
    try expectEqual(@as(usize, 1), t.server.clients());
}
