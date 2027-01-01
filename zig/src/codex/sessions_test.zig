// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's sessions (codex_sessions/tests.rs), against a stand-in for its app-server on a Unix socket: starting,
//! sending, turns, tools, approvals and the conversation.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const h = @import("sessions_testing.zig");
const Setup = h.Setup;
const Value = h.Value;
const Reply = h.Reply;
const Server = h.FakeAppServer;
const THREAD = h.THREAD;
const said = h.said;
const typed = h.typed;
const switching = h.switching;
const pause = h.pause;
const rep = @import("../visual/screen_fixtures.zig").rep;
const sessions_mod = @import("sessions.zig");
const Why = @import("../base/why.zig").Why;
const map = @import("map.zig");
const p = @import("../proto/protocol.zig");

const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

test {
    _ = @import("sessions_test_2.zig");
    _ = @import("sessions_test_3.zig");
    _ = @import("sessions_test_4.zig");
    _ = @import("sessions_test_5.zig");
}

test "a_session_starts_with_its_folder_and_the_rule_and_shows_as_a_session_of_codex" {
    const t = try Setup.init();
    defer t.deinit();
    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work", .name = "調査" }));
    try t.expectJson("{\"cwd\":\"/work\"}", t.called("config/read")[0]);
    try t.expectJson("{\"cwd\":\"/work\",\"developerInstructions\":\"RULE\"}", t.called("thread/start")[0]);
    try t.expectJson("{\"threadId\":\"thread-1\",\"name\":\"調査\"}", t.called("thread/name/set")[0]);
    const s = t.info();
    const wire = try p.toJson(t.arena, s);
    try expectEqualStrings("codex", t.str(wire, &.{"agent"}).?);
    try expectEqual(p.SessionStatus.idle, s.status);
    try expectEqual(true, s.managed);
    try expectEqualStrings("none", t.str(wire, &.{"rcMode"}).?);
    try expectEqualStrings("gpt-test", s.model.?);
    try expectEqualStrings("調査", s.name.?);
    try expectEqualStrings("調査", s.title.?);
    try expectEqualStrings("main", s.git_branch.?);
    try expect(s.pid == null);
    try expectEqual(@as(?i64, 100_000), s.started_at);
}

test "the_rule_follows_the_persons_own_developer_instructions_which_the_threads_would_replace" {
    const t = try Setup.init();
    defer t.deinit();
    t.reply("config/read", "{\"config\":{\"developer_instructions\":\"日本語で答える。\"},\"origins\":{}}");
    try t.launch();
    try expectEqualStrings("日本語で答える。\n\nRULE", t.str(t.called("thread/start")[0], &.{"developerInstructions"}).?);
}

test "a_thread_starts_without_the_rule_when_the_persons_config_cannot_be_read" {
    const t = try Setup.init();
    defer t.deinit();
    t.refuse("config/read", "no config");
    try t.launch();
    try t.expectJson("{\"cwd\":\"/work\"}", t.called("thread/start")[0]);
}

test "an_effort_level_the_model_codex_would_use_does_not_offer_starts_no_thread" {
    const t = try Setup.init();
    defer t.deinit();
    // Two pages of models: Codex's default one, and another that offers more.
    t.on("model/list", struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            if (Value.asString(params.get("cursor")) == null) return .{ .ok = s.parse(
                \\{"data":[{"id":"a","model":"a","isDefault":true,"supportedReasoningEfforts":[
                \\{"reasoningEffort":"low","description":""},{"reasoningEffort":"medium","description":""}]}],"nextCursor":"2"}
            ) };
            // The last is hidden: Gasho does not list it, so its levels are not taken either.
            return .{ .ok = s.parse(
                \\{"data":[{"id":"b","model":"b","isDefault":false,"supportedReasoningEfforts":[
                \\{"reasoningEffort":"low","description":""},{"reasoningEffort":"ultra","description":""}]},
                \\{"id":"h","model":"h","hidden":true,"supportedReasoningEfforts":[{"reasoningEffort":"xhigh","description":""}]}
                \\],"nextCursor":null}
            ) };
        }
    }.call);
    // No model in the configuration: Codex's default one.
    t.reply("config/read", "{\"config\":{\"model\":null}}");
    try expectEqualStrings(
        "Codex（a）は Effort「ultra」を受け付けません。受け付けるのは low・medium です。",
        try t.launchFails(.{ .cwd = "/work", .effort = "ultra" }),
    );
    try t.expectJson("{\"cwd\":\"/work\"}", t.called("config/read")[0]);
    // Read as the models Gasho lists are read: without the hidden ones.
    // The models read as the connection opens are read beside these, so the two readings may be interleaved.
    const pages = t.called("model/list");
    try t.expectJson("{\"cursor\":null}", pages[0]);
    var second_page = false;
    for (pages) |x| {
        if (x.eql(t.parse("{\"cursor\":\"2\"}"))) second_page = true;
    }
    try expect(second_page);
    t.reply("config/read", "{\"config\":{\"model\":\"b\"}}");
    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work", .effort = "ultra" }));
    // A model model/list does not have: a level that some listed model offers.
    t.reply("config/read", "{\"config\":{\"model\":\"private\"}}");
    try expectEqualStrings(
        "Codex（private）は Effort「xhigh」を受け付けません。受け付けるのは low・medium・ultra です。",
        try t.launchFails(.{ .cwd = "/work", .effort = "xhigh" }),
    );
    // A hidden model is as one model/list does not have.
    t.reply("config/read", "{\"config\":{\"model\":\"h\"}}");
    try expectEqualStrings(
        "Codex（h）は Effort「xhigh」を受け付けません。受け付けるのは low・medium・ultra です。",
        try t.launchFails(.{ .cwd = "/work", .effort = "xhigh" }),
    );
    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work", .effort = "medium" }));
    // config/read once a launch.
    try expectEqual(@as(usize, 5), t.count("config/read"));
    try t.expectJson(
        \\[{"cwd":"/work","config":{"model_reasoning_effort":"ultra"},"developerInstructions":"RULE"},
        \\ {"cwd":"/work","config":{"model_reasoning_effort":"medium"},"developerInstructions":"RULE"}]
    , t.called("thread/start"));
}

test "an_effort_level_starts_no_thread_when_codex_cannot_tell_its_config_or_models" {
    const t = try Setup.init();
    defer t.deinit();
    t.refuse("config/read", "method not found");
    _ = try t.launchFails(.{ .cwd = "/work", .effort = "low" });
    t.reply("config/read", "{\"config\":{\"model\":null}}");
    t.refuse("model/list", "method not found");
    _ = try t.launchFails(.{ .cwd = "/work", .effort = "low" });
    // Pages without end: read up to MODEL_PAGES, as the models Gasho lists are.
    t.reply("model/list",
        \\{"data":[{"id":"a","model":"a","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"low","description":""}]}],"nextCursor":"more"}
    );
    // Besides the models read when Codex is connected (see listModels).
    try pause(50);
    const before = t.count("model/list");
    try expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work", .effort = "low" }));
    try expectEqual(before + 10, t.count("model/list"));
    try t.expectJson(
        "[{\"cwd\":\"/work\",\"config\":{\"model_reasoning_effort\":\"low\"},\"developerInstructions\":\"RULE\"}]",
        t.called("thread/start"),
    );
}

test "the_defaults_go_as_they_are_when_codex_cannot_say_what_it_offers" {
    const t = try Setup.init();
    defer t.deinit();
    t.refuse("model/list", "no models");
    t.reply("config/read", "{\"config\":{\"model\":null}}");
    var why: Why = .{};
    const started = try t.sessions.launch(t.arena, .{ .cwd = "/work", .defaults = .{ .model = "gpt-x", .effort = "max" } }, &why);
    try expect(started.warning == null);
    try t.expectJson(
        "[{\"cwd\":\"/work\",\"model\":\"gpt-x\",\"config\":{\"model_reasoning_effort\":\"max\"},\"developerInstructions\":\"RULE\"}]",
        t.called("thread/start"),
    );
}

test "a_threads_status_follows_what_codex_says_and_the_name_codex_gives_it_is_taken" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.notify("thread/status/changed", "{\"status\":{\"type\":\"active\",\"activeFlags\":[\"waitingOnApproval\"]}}");
    try t.untilStatus(.waiting);
    t.notify("thread/name/updated", "{\"threadName\":\"テストの追加\"}");
    try t.until("named", 5000, struct {
        fn ok(s: *Setup) bool {
            return std.mem.eql(u8, s.info().name orelse "", "テストの追加");
        }
    }.ok);
    try expectEqualStrings("テストの追加", t.info().title.?);
}

test "an_input_to_an_idle_session_starts_a_turn_while_it_works_inputs_wait_and_go_one_at_a_time" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try h.expectSent(try t.input(said("1つ目")), false);
    try t.expectJson("[{\"type\":\"text\",\"text\":\"1つ目\",\"text_elements\":[]}]", t.called("turn/start")[0].get("input"));
    try expectEqual(p.SessionStatus.busy, t.info().status);

    try expectEqual(@as(?bool, true), (try t.input(said("2つ目"))).queued);
    try expectEqual(@as(?bool, true), (try t.input(said("3つ目"))).queued);
    try expectEqual(@as(?i64, 2), t.info().pending_inputs);
    try expectEqual(@as(usize, 1), t.count("turn/start"));

    t.idle();
    try t.untilCalled("turn/start", 2);
    try expectEqualStrings("2つ目", t.textOfInput(t.called("turn/start")[1]));
    try t.until("one left", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.info().pending_inputs == 1;
        }
    }.ok);
    try expectEqual(@as(usize, 2), t.count("turn/start"));
}

/// Codex's list of models: two pages, as model/list gives them.
pub fn listModels(t: *Setup) void {
    t.on("model/list", struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            const cursor = params.get("cursor");
            if (cursor == null or cursor.? == .null) return .{ .ok = s.parse(
                \\{"data":[{"id":"gpt-a","model":"gpt-a","displayName":"GPT-A",
                \\"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]}],"nextCursor":"2"}
            ) };
            return .{ .ok = s.parse(
                \\{"data":[{"id":"gpt-b","model":"gpt-b","displayName":"GPT-B",
                \\"supportedReasoningEfforts":[{"reasoningEffort":"ultra"}],"defaultReasoningEffort":"ultra"}],"nextCursor":null}
            ) };
        }
    }.call);
}

pub fn untilModels(t: *Setup) !void {
    try t.until("the models", 5000, struct {
        fn ok(s: *Setup) bool {
            const m = s.sessions.models(s.arena) orelse return false;
            return m.len == 2;
        }
    }.ok);
}

test "an_input_switches_the_thread_to_a_model_and_effort_level_codex_lists_for_its_turn_and_the_next_ones" {
    const t = try Setup.init();
    defer t.deinit();
    listModels(t);
    t.on("thread/start", struct {
        fn call(s: *Setup, a: Allocator, params: Value, _: *Server) Reply {
            const out = std.fmt.allocPrint(a,
                \\{{"thread":{{"id":"thread-1","cwd":"{s}","status":{{"type":"idle"}},"name":null}},"model":"gpt-a","reasoningEffort":"high"}}
            , .{Value.asString(params.get("cwd")).?}) catch @panic("oom");
            return .{ .ok = s.parse(out) };
        }
    }.call);
    try t.launch();
    try untilModels(t);
    var s = t.info();
    try expectEqualStrings("gpt-a", s.model.?);
    try expectEqualStrings("high", s.agent_effort.?);

    // Not in the list, or not the model's: refused, and nothing is sent.
    var r = try t.input(switching("x", "gpt-z", null));
    try expectEqualStrings("このモデルは、この working server の Codex にありません。", r.@"error".?);
    r = try t.input(switching("x", null, "ultra"));
    try expectEqualStrings("この Effort は、このモデルでは選べません。", r.@"error".?);
    try expectEqual(@as(usize, 0), t.count("turn/start"));

    r = try t.input(switching("切り替えて", "gpt-b", "ultra"));
    try h.expectSent(r, false);
    var call = t.called("turn/start")[0];
    try expectEqualStrings("gpt-b", t.str(call, &.{"model"}).?);
    try expectEqualStrings("ultra", t.str(call, &.{"effort"}).?);
    s = t.info();
    try expectEqualStrings("gpt-b", s.model.?);
    try expectEqualStrings("ultra", s.agent_effort.?);

    // While it works: the effort level is checked against the model of the input waiting before it.
    try expectEqual(@as(?bool, true), (try t.input(switching("戻して", "gpt-a", null))).queued);
    try expectEqual(@as(?bool, true), (try t.input(switching("低く", null, "low"))).queued);
    t.idle();
    try t.untilCalled("turn/start", 2);
    call = t.called("turn/start")[1];
    try expectEqualStrings("gpt-a", t.str(call, &.{"model"}).?);
    try expect(call.get("effort") == null);
}

test "a_codex_that_lists_no_models_switches_none" {
    const t = try Setup.init();
    defer t.deinit();
    t.refuse("model/list", "method not found");
    try t.launch();
    try t.untilCalled("model/list", 1);
    try pause(50);
    try expect(t.sessions.models(t.arena) == null);
    const r = try t.input(switching("x", "gpt-a", null));
    try expectEqualStrings("Codex のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。", r.@"error".?);
    try expect((try t.input(said("x"))).ok);
    try expect(t.called("turn/start")[0].get("model") == null);
}

test "an_input_with_images_typed_while_the_session_works_waits_and_goes_with_its_images" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("作業して"));
    const x_png = [_][]const u8{"/a/1-x.png"};
    try expectEqual(@as(?bool, true), (try t.input(.{ .text = "@/a/1-x.png\n@/a/2-notes.txt", .images = &x_png })).queued);
    const y_jpg = [_][]const u8{"/a/3-y.jpg"};
    try expectEqual(@as(?bool, true), (try t.input(.{ .text = "", .images = &y_jpg })).queued);

    t.idle();
    try t.untilCalled("turn/start", 2);
    try t.expectJson(
        \\[{"type":"text","text":"@/a/1-x.png\n@/a/2-notes.txt","text_elements":[]},{"type":"localImage","path":"/a/1-x.png"}]
    , t.called("turn/start")[1].get("input"));
    t.idle();
    try t.untilCalled("turn/start", 3);
    try t.expectJson("[{\"type\":\"localImage\",\"path\":\"/a/3-y.jpg\"}]", t.called("turn/start")[2].get("input"));
}

test "an_input_that_codex_refuses_is_said_to_be_refused_and_does_not_wait" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.refuse("turn/start", "thread is archived");
    const r = try t.input(said("x"));
    try expect(!r.ok);
    try expect(h.contains(r.@"error".?, "thread is archived"));
    try expect(t.info().pending_inputs == null);
}

test "when_codex_refuses_a_waiting_input_the_inputs_after_it_are_still_sent" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    for ([_][]const u8{ "1つ目", "2つ目", "3つ目" }) |text| _ = try t.input(said(text));
    t.on("turn/start", struct {
        var refused: bool = false;
        fn call(s: *Setup, _: Allocator, _: Value, _: *Server) Reply {
            if (@atomicRmw(bool, &refused, .Xchg, true, .seq_cst)) {
                return .{ .ok = s.parse("{\"turn\":{\"id\":\"turn-3\",\"status\":\"inProgress\"}}") };
            }
            return .{ .err = "too long" };
        }
    }.call);
    t.idle();
    try t.untilCalled("turn/start", 3);
    try expectEqualStrings("3つ目", t.textOfInput(t.called("turn/start")[2]));
    try t.untilNothingWaits();
    try t.untilEvents("StopFailure", 1);
    try expect(h.contains(t.named("StopFailure")[0].summary.?, "too long"));
}

fn inputTask(t: *Setup, in: h.Input, ok: *bool) Io.Cancelable!void {
    const r = t.input(in) catch return error.Canceled;
    ok.* = r.ok;
}

/// Two inputs sent at once (tokio::join!).
fn inputBoth(t: *Setup, a: h.Input, b: h.Input) !void {
    var first = false;
    var second = false;
    var group: Io.Group = .init;
    defer group.cancel(testing.io);
    try group.concurrent(testing.io, inputTask, .{ t, a, &first });
    // The first one is queued before the second, as join! polls them in order.
    var waited: usize = 0;
    while (t.count("turn/start") + t.count("thread/shellCommand") == 0 and t.info().pending_inputs == null) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
    try group.concurrent(testing.io, inputTask, .{ t, b, &second });
    try group.await(testing.io);
    try expect(first and second);
}

test "when_a_turn_ends_before_turn_start_is_answered_the_input_waiting_behind_it_is_sent" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.on("turn/start", struct {
        fn call(s: *Setup, a: Allocator, _: Value, server: *Server) Reply {
            const id = std.fmt.allocPrint(a, "fast-{d}", .{server.count("turn/start")}) catch @panic("oom");
            const turn = std.fmt.allocPrint(a, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"completed\"}}}}", .{id}) catch @panic("oom");
            s.busy();
            s.notify("turn/completed", turn);
            s.idle();
            return .{ .ok = s.parse(turn) };
        }
    }.call);
    try inputBoth(t, said("1つ目"), said("2つ目"));
    try t.untilCalled("turn/start", 2);
    try t.untilNothingWaits();
    try t.untilStatus(.idle);
}

test "a_command_for_the_shell_and_compact_are_asked_of_codex_and_what_waits_behind_them_goes_once_their_turn_ends" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try h.expectSent(try t.input(typed("!ls -la")), false);
    try t.expectJson("[{\"threadId\":\"thread-1\",\"command\":\"ls -la\"}]", t.called("thread/shellCommand"));
    // Its turn is told only by turn/started, which has not come yet: what is sent next waits for it.
    try expectEqual(p.SessionStatus.busy, t.info().status);
    try expectEqual(@as(?bool, true), (try t.input(typed("/compact"))).queued);
    try expectEqual(@as(?bool, true), (try t.input(typed("次"))).queued);

    const turn = struct {
        fn run(s: *Setup, id: []const u8) !void {
            s.busy();
            s.notify("turn/started", try std.fmt.allocPrint(s.arena, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"inProgress\"}}}}", .{id}));
            s.notify("turn/completed", try std.fmt.allocPrint(s.arena, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"completed\"}}}}", .{id}));
            s.idle();
        }
    }.run;
    try turn(t, "shell");
    try t.untilCalled("thread/compact/start", 1);
    try t.expectJson("{\"threadId\":\"thread-1\"}", t.called("thread/compact/start")[0]);
    try expectEqual(@as(usize, 0), t.count("turn/start"));
    try turn(t, "compaction");
    try t.untilCalled("turn/start", 1);
    try expectEqualStrings("次", t.textOfInput(t.called("turn/start")[0]));
    try expectEqual(@as(usize, 1), t.count("thread/shellCommand"));
}

test "when_the_turn_of_a_command_for_the_shell_ends_before_codex_answers_the_input_behind_it_is_sent" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.on("thread/shellCommand", struct {
        fn call(s: *Setup, _: Allocator, _: Value, _: *Server) Reply {
            s.busy();
            s.notify("turn/started", "{\"turn\":{\"id\":\"fast\",\"status\":\"inProgress\"}}");
            s.notify("turn/completed", "{\"turn\":{\"id\":\"fast\",\"status\":\"completed\"}}");
            s.idle();
            return .{ .ok = s.parse("{}") };
        }
    }.call);
    try inputBoth(t, typed("!pwd"), typed("次"));
    try t.untilCalled("turn/start", 1);
    try t.untilNothingWaits();
}

test "a_command_for_the_shell_or_a_compaction_whose_answer_is_lost_with_the_connection_is_not_sent_again" {
    for ([_][]const u8{ "!git push", "/compact" }) |text| {
        const t = try Setup.init();
        defer t.deinit();
        try t.launch();
        const method: []const u8 = if (std.mem.eql(u8, text, "/compact")) "thread/compact/start" else "thread/shellCommand";
        // Codex may have taken it: the connection ends before the answer.
        const drop = struct {
            fn call(s: *Setup, _: Allocator, _: Value, server: *Server) Reply {
                server.dropClients();
                return .{ .ok = s.parse("{}") };
            }
        }.call;
        t.on(method, drop);
        const r = try t.input(typed(text));
        try expect(!r.ok);
        try expect(h.contains(r.@"error".?, "実行されたかどうか分かりません"));
        try expect(t.info().pending_inputs == null);

        // What waits behind it goes once connected again; it does not.
        try expectEqual(@as(?bool, true), (try t.input(typed("次"))).queued);
        try t.untilCalled("turn/start", 1);
        try expectEqualStrings("次", t.textOfInput(t.called("turn/start")[0]));
        try expectEqual(@as(usize, 1), t.count(method));
    }
}

test "when_codex_takes_a_command_for_the_shell_or_a_compaction_but_starts_no_turn_the_thread_does_not_stay_busy" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // Codex answers, then refuses it with an error, and the thread was in a system error already: no turn, and no
    // change of status.
    t.reply("thread/read", "{\"thread\":{\"id\":\"thread-1\",\"status\":{\"type\":\"systemError\"}}}");
    try expect((try t.input(typed("/compact"))).ok);
    try expectEqual(p.SessionStatus.busy, t.info().status);
    try expectEqual(@as(?bool, true), (try t.input(typed("次"))).queued);
    try t.untilCalled("thread/read", 1);
    try t.untilCalled("turn/start", 1);
    try expectEqualStrings("次", t.textOfInput(t.called("turn/start")[0]));
}

test "a_turn_that_starts_after_the_answer_is_not_mistaken_for_one_that_never_came" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.reply("thread/read", "{\"thread\":{\"id\":\"thread-1\",\"status\":{\"type\":\"idle\"}}}");
    try expect((try t.input(typed("!sleep 60"))).ok);
    t.busy();
    t.notify("turn/started", "{\"turn\":{\"id\":\"shell\",\"status\":\"inProgress\"}}");
    try expectEqual(@as(?bool, true), (try t.input(typed("次"))).queued);
    try pause(800);
    try expectEqual(@as(usize, 0), t.count("thread/read"));
    try expectEqual(@as(usize, 0), t.count("turn/start"));
    try expectEqual(p.SessionStatus.busy, t.info().status);
}

test "interrupting_a_session_busy_with_no_turn_reads_its_status_again" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    // Not read again on its own before the interruption: Codex says it is still at work.
    t.on("thread/read", struct {
        fn call(s: *Setup, _: Allocator, _: Value, server: *Server) Reply {
            const active = server.count("turn/interrupt") == 0 and server.count("thread/read") <= 1;
            return .{ .ok = s.parse(if (active)
                "{\"thread\":{\"id\":\"thread-1\",\"status\":{\"type\":\"active\",\"activeFlags\":[]}}}"
            else
                "{\"thread\":{\"id\":\"thread-1\",\"status\":{\"type\":\"idle\",\"activeFlags\":[]}}}") };
        }
    }.call);
    try expect((try t.input(typed("!true"))).ok);
    try expectEqual(p.SessionStatus.busy, t.info().status);
    try t.untilCalled("thread/read", 1);
    try pause(50);
    try expectEqual(p.SessionStatus.busy, t.info().status);
    const r = try t.sessions.interrupt(t.arena, THREAD);
    try expectEqualStrings("作業中ではありません。", r.@"error".?);
    try expectEqual(@as(usize, 2), t.count("thread/read"));
    try expectEqual(p.SessionStatus.idle, t.info().status);
}

test "a_message_naming_one_of_codexs_skills_after_a_slash_takes_the_skill_and_the_rest_go_as_typed" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.reply("skills/list",
        \\{"data":[{"cwd":"/work","errors":[],"skills":[
        \\{"name":"review-agent","description":"Review","path":"/s/review/SKILL.md","enabled":true,"scope":"system"}]}]}
    );
    // Each turn ends before turn/start is answered, so that the next message goes.
    t.on("turn/start", struct {
        fn call(s: *Setup, a: Allocator, _: Value, server: *Server) Reply {
            const turn = std.fmt.allocPrint(a, "{{\"turn\":{{\"id\":\"turn-{d}\",\"status\":\"completed\"}}}}", .{server.count("turn/start")}) catch @panic("oom");
            s.notify("turn/completed", turn);
            s.idle();
            return .{ .ok = s.parse(turn) };
        }
    }.call);
    _ = try t.input(typed("/review-agent 直前の commit"));
    try t.expectJson(
        \\[{"type":"text","text":"/review-agent 直前の commit","text_elements":[]},
        \\ {"type":"skill","name":"review-agent","path":"/s/review/SKILL.md"}]
    , t.called("turn/start")[0].get("input"));
    try t.expectJson("[\"/work\"]", t.called("skills/list")[0].get("cwds"));
    for ([_][]const u8{ "/plan 明日の作業", "review-agent を使って" }) |text| _ = try t.input(typed(text));
    try t.untilCalled("turn/start", 3);
    const sent = t.called("turn/start");
    try t.expectJson("[{\"type\":\"text\",\"text\":\"/plan 明日の作業\",\"text_elements\":[]}]", sent[1].get("input"));
    try expectEqual(@as(usize, 1), Value.asArray(sent[2].get("input")).?.len);
    // Asked only for a message that names something after "/".
    try expectEqual(@as(usize, 2), t.count("skills/list"));
}

test "the_events_of_a_turn_are_those_the_gasho_server_makes_notifications_from" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("お願いします"));
    t.notify("turn/started", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"inProgress\"}}");
    try t.untilEvents("UserPromptSubmit", 1);
    const start = t.named("UserPromptSubmit")[0];
    try expectEqualStrings("お願いします", start.summary.?);
    try expectEqualStrings("/work", start.cwd.?);

    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"終わりました\"}}");
    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}");
    try t.untilEvents("Stop", 1);
    try expectEqualStrings("終わりました", t.named("Stop")[0].summary.?);

    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-2\",\"status\":\"failed\",\"error\":{\"message\":\"上限です\"}}}");
    try t.untilEvents("StopFailure", 1);
    try expectEqualStrings("上限です", t.named("StopFailure")[0].summary.?);
}

// 4rtofl/Gasho.Daemon#511
test "a_turn_that_codex_ends_at_a_usage_limit_is_known_from_other_failures_until_the_next_one" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    const ended = struct {
        fn run(s: *Setup, n: usize, info: []const u8) !bool {
            s.notify("turn/completed", try std.fmt.allocPrint(s.arena,
                \\{{"turn":{{"id":"turn-{d}","status":"failed","error":{{"message":"x","codexErrorInfo":"{s}"}}}}}}
            , .{ n, info }));
            try s.untilEvents("StopFailure", n);
            return s.sessions.stoppedAtLimit(THREAD);
        }
    }.run;
    try expect(!try ended(t, 1, "rateLimitExceeded"));
    try expect(try ended(t, 2, "usageLimitExceeded"));
    t.notify("turn/started", "{\"turn\":{\"id\":\"turn-3\",\"status\":\"inProgress\"}}");
    try t.until("the next turn", 5000, struct {
        fn ok(s: *Setup) bool {
            return !s.sessions.stoppedAtLimit(THREAD);
        }
    }.ok);
}

test "an_interrupted_turn_stops_by_its_id_leaves_its_mark_and_is_no_stop" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    _ = try t.input(said("x"));
    try expect((try t.sessions.interrupt(t.arena, THREAD)).ok);
    try t.expectJson("{\"threadId\":\"thread-1\",\"turnId\":\"turn-1\"}", t.called("turn/interrupt")[0]);
    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"interrupted\"}}");
    try t.until("the mark", 5000, struct {
        fn ok(s: *Setup) bool {
            _ = s.appended();
            for (s.appended_entries.items) |e| if (e.interrupted == true) return true;
            return false;
        }
    }.ok);
    try expectEqual(@as(usize, 0), t.named("Stop").len);
    const again = try t.sessions.interrupt(t.arena, THREAD);
    try h.expectError("作業中ではありません。", again);
}

/// A command as app-server 0.162.0 sends one the agent runs. `more` is added as further members.
fn execItem(t: *Setup, id: []const u8, command: []const u8, status: []const u8, source: []const u8, more: []const u8) []const u8 {
    return std.fmt.allocPrint(t.arena,
        \\{{"item":{{"type":"commandExecution","id":"{s}","command":"/bin/zsh -lc '{s}'","source":"{s}","status":"{s}",
        \\"aggregatedOutput":null,"exitCode":null,"commandActions":[{{"type":"unknown","command":"{s}"}}]{s}}}}}
    , .{ id, command, source, status, command, more }) catch @panic("oom");
}

fn exec(t: *Setup, id: []const u8, command: []const u8, status: []const u8) []const u8 {
    return execItem(t, id, command, status, "unifiedExecStartup", "");
}

const Hook = struct { []const u8, []const u8, []const u8 };

/// The hooks of the tools told so far: the hook, the tool, the summary.
fn toldCount(t: *Setup) usize {
    var n: usize = 0;
    for (t.named("PreToolUse")) |_| n += 1;
    for (t.named("PostToolUse")) |_| n += 1;
    for (t.named("PostToolUseFailure")) |_| n += 1;
    return n;
}

fn expectTold(t: *Setup, from: usize, expected: []const Hook) !void {
    _ = t.named("");
    var got: std.ArrayList(p.HookEvent) = .empty;
    for (t.events.items) |e| {
        if (h.contains(e.event, "ToolUse")) try got.append(t.arena, e);
    }
    try expectEqual(expected.len, got.items.len - from);
    for (expected, got.items[from..]) |x, e| {
        try expectEqualStrings(x[0], e.event);
        try expectEqualStrings(x[1], e.tool_name orelse "");
        try expectEqualStrings(x[2], e.summary orelse "");
    }
}

fn turnStarted(t: *Setup) !void {
    _ = try t.input(said("お願いします"));
    t.notify("turn/started", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"inProgress\"}}");
    try t.untilEvents("UserPromptSubmit", 1);
}

fn untilAppended(t: *Setup, uuid: []const u8) !void {
    var waited: usize = 0;
    while (!t.wasAppended(uuid)) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
}

test "the_start_and_end_of_a_tool_are_told_as_claude_codes_hooks_tell_them" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try turnStarted(t);
    t.notify("item/started", exec(t, "e1", "ls -la", "inProgress"));
    t.notify("item/completed",
        \\{"item":{"type":"commandExecution","id":"e1","command":"/bin/zsh -lc 'ls -la'","source":"unifiedExecStartup",
        \\"status":"completed","aggregatedOutput":null,"exitCode":0,"commandActions":[{"type":"unknown","command":"ls -la"}]}}
    );
    t.notify("item/started",
        \\{"item":{"type":"fileChange","id":"p1","status":"inProgress",
        \\"changes":[{"path":"/work/a.txt","kind":{"type":"update"},"diff":""}]}}
    );
    t.notify("item/completed",
        \\{"item":{"type":"fileChange","id":"p1","status":"declined",
        \\"changes":[{"path":"/work/a.txt","kind":{"type":"update"},"diff":""}]}}
    );
    // A command typed after "!" is the person's: Claude Code runs no hook for its shell mode either.
    const persons = execItem(t, "e2", "pwd", "completed", "userShell", "");
    t.notify("item/started", persons);
    t.notify("item/completed", persons);
    t.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"済み\"}}");
    try untilAppended(t, "m1");
    // The agent's command, without the shell Codex wraps it in, is told as it begins; the person's is not.
    try expectEqual(@as(usize, 1), t.lenOf(&t.commands));
    try expectEqualStrings(THREAD, t.commands.items[0].id);
    try expectEqualStrings("ls -la", t.commands.items[0].command);
    try expectTold(t, 0, &.{
        .{ "PreToolUse", "Bash", "ls -la" },
        .{ "PostToolUse", "Bash", "ls -la" },
        .{ "PreToolUse", "apply_patch", "/work/a.txt" },
        .{ "PostToolUseFailure", "apply_patch", "/work/a.txt" },
    });
    const pre = t.named("PreToolUse")[0];
    try expectEqualStrings(THREAD, pre.session_id);
    try expectEqualStrings("/work", pre.cwd.?);
    try expect(pre.notification_type == null);
}

fn background(t: *Setup) []const p.BackgroundTask {
    return t.info().background orelse &.{};
}

test "a_command_still_running_when_its_turn_ends_is_listed_in_the_background_until_it_ends" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try turnStarted(t);
    t.notify("item/started", exec(t, "e1", "sleep 60 && echo done", "inProgress"));
    try t.untilEvents("PreToolUse", 1);
    // While the turn goes on, the agent may be waiting for it.
    try expect(t.info().background == null);
    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}");
    try t.untilEvents("Stop", 1);
    const listed = t.info().background.?;
    try expectEqual(@as(usize, 1), listed.len);
    try expectEqualStrings("e1", listed[0].id);
    try expectEqual(p.BackgroundTaskKind.shell, listed[0].kind);
    try expectEqualStrings("sleep 60 && echo done", listed[0].title);
    try expectEqualStrings("sleep 60 && echo done", listed[0].command.?);
    try expect(listed[0].started_at != null);
    try expectEqualStrings(
        "Codex のバックグラウンドのシェルは、Gasho からは止められません。",
        (try t.sessions.stopTask(t.arena, THREAD, "e1")).@"error".?,
    );

    t.notify("item/completed",
        \\{"item":{"type":"commandExecution","id":"e1","command":"/bin/zsh -lc 'sleep 60 && echo done'",
        \\"source":"unifiedExecStartup","status":"completed","aggregatedOutput":"done\n","exitCode":0,
        \\"commandActions":[{"type":"unknown","command":"sleep 60 && echo done"}]}}
    );
    try t.until("no longer listed", 5000, struct {
        fn ok(s: *Setup) bool {
            return s.info().background == null;
        }
    }.ok);
    try untilAppended(t, "e1:result");
    // Its turn has ended: what it works on is no longer the session's.
    try expectEqual(@as(usize, 0), t.named("PostToolUse").len);
    try expectEqualStrings("このタスクは、もう終わっています。", (try t.sessions.stopTask(t.arena, THREAD, "e1")).@"error".?);
}

test "a_subagent_is_listed_while_it_works_its_tools_are_the_threads_and_stopping_it_interrupts_its_turn" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    try turnStarted(t);
    // As app-server 0.162.0 sent them.
    t.notify("item/started",
        \\{"item":{"type":"collabAgentToolCall","id":"s1","tool":"spawnAgent","status":"inProgress",
        \\"senderThreadId":"thread-1","receiverThreadIds":[],"prompt":"hello.txt を読んで\n中身を報告して",
        \\"model":"","reasoningEffort":"medium","agentsStates":{}}}
    );
    t.notify("item/completed",
        \\{"item":{"type":"collabAgentToolCall","id":"s1","tool":"spawnAgent","status":"completed",
        \\"senderThreadId":"thread-1","receiverThreadIds":["agent-1"],"prompt":"hello.txt を読んで\n中身を報告して",
        \\"model":"","reasoningEffort":"medium","agentsStates":{"agent-1":{"status":"pendingInit","message":null}}}}
    );
    t.notify("item/started", exec(t, "e1", "sleep 60", "inProgress"));
    t.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\",\"items\":[]}}");
    try t.untilEvents("Stop", 1);
    const listed = t.info().background.?;
    try expectEqual(@as(usize, 2), listed.len);
    try expectEqualStrings("agent-1", listed[0].id);
    try expectEqual(p.BackgroundTaskKind.agent, listed[0].kind);
    try expectEqualStrings("hello.txt を読んで", listed[0].title);
    try expectEqualStrings("e1", listed[1].id);
    try expectEqual(p.BackgroundTaskKind.shell, listed[1].kind);
    try expectEqualStrings("sleep 60", listed[1].title);

    // Its own thread: its tools are told as the session's; what it says is its own.
    t.notify("turn/started", "{\"threadId\":\"agent-1\",\"turn\":{\"id\":\"turn-a\",\"status\":\"inProgress\"}}");
    t.notify("item/completed", "{\"threadId\":\"agent-1\",\"item\":{\"type\":\"agentMessage\",\"id\":\"said\",\"text\":\"読みます\"}}");
    const of_agent = exec(t, "e9", "cat hello.txt", "inProgress");
    t.notify("item/started", try std.fmt.allocPrint(t.arena, "{{\"threadId\":\"agent-1\",{s}", .{of_agent[1..]}));
    try t.until("its tool", 5000, struct {
        fn ok(s: *Setup) bool {
            return toldCount(s) == 4;
        }
    }.ok);
    const prompt = "hello.txt を読んで\n中身を報告して";
    try expectTold(t, 0, &.{
        .{ "PreToolUse", "Agent", prompt },
        .{ "PostToolUse", "Agent", prompt },
        .{ "PreToolUse", "Bash", "sleep 60" },
        .{ "PreToolUse", "Bash", "cat hello.txt" },
    });
    try expectEqualStrings(THREAD, t.named("PreToolUse")[2].session_id);
    try expect(!t.wasAppended("said"));

    // The subagent stops; the command is said to be left running.
    const r = try t.sessions.stopTask(t.arena, THREAD, null);
    try expect(r.ok);
    try expectEqualStrings("Codex のバックグラウンドのシェルは、Gasho からは止められません。", r.warning.?);
    try t.expectJson("[{\"threadId\":\"agent-1\",\"turnId\":\"turn-a\"}]", t.called("turn/interrupt"));
    t.notify("turn/completed", "{\"threadId\":\"agent-1\",\"turn\":{\"id\":\"turn-a\",\"status\":\"interrupted\"}}");
    try t.until("no longer listed", 5000, struct {
        fn ok(s: *Setup) bool {
            return background(s).len == 1 and toldCount(s) == 5;
        }
    }.ok);
    // Its command ends with its turn, as app-server 0.174.0 told none of its end.
    try expectTold(t, 4, &.{.{ "PostToolUseFailure", "Bash", "cat hello.txt" }});
    // Its turn is not the session's.
    try expectEqual(@as(usize, 1), t.named("Stop").len);
    for (t.appended()) |u| try expect(!h.contains(u, "interrupted"));
}

fn requests(t: *Setup) []const p.PermissionRequestInfo {
    return t.info().permission_requests orelse &.{};
}

fn untilRequests(t: *Setup, n: usize) !void {
    var waited: usize = 0;
    while (requests(t).len != n) : (waited += 1) {
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
}

fn untilAnswered(t: *Setup, id: i64) !Value {
    var waited: usize = 0;
    while (true) : (waited += 1) {
        if (t.answerTo(id)) |x| return x;
        if (waited > 5000) return error.TestTimeout;
        try pause(1);
    }
}

test "an_approval_shows_until_it_is_answered_and_the_answer_goes_back_to_codex" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.ask(.{ .int = 11 }, "item/commandExecution/requestApproval",
        \\{"command":"rm a","proposedExecpolicyAmendment":["rm","a"]}
    );
    try untilRequests(t, 1);
    try expectEqualStrings("ずっと・すべての Codex で、「rm a」で始まるコマンド", requests(t)[0].always.?);
    try t.untilEvents("Notification", 1);
    const n = t.named("Notification")[0];
    try expectEqualStrings("permission_prompt", n.notification_type.?);
    try expectEqualStrings("Bash", n.tool_name.?);

    try expect(t.sessions.answer(t.arena, THREAD, "codex-11", .always, null) == null);
    const reply = try untilAnswered(t, 11);
    try t.expectJson(
        \\{"decision":{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["rm","a"]}}}
    , reply.get("result"));
    try expect(t.info().permission_requests == null);
    try expect(t.sessions.answer(t.arena, THREAD, "codex-11", .allow, null) != null);
}

test "an_approval_answered_elsewhere_goes_away" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.ask(.{ .int = 12 }, "item/commandExecution/requestApproval", "{\"command\":\"ls\"}");
    try untilRequests(t, 1);
    t.notify("serverRequest/resolved", "{\"requestId\":12}");
    try untilRequests(t, 0);
    try expect(t.answerTo(12) == null);
}

test "what_gasho_cannot_answer_is_refused_at_once_another_clients_thread_is_left_to_that_client" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.server.ask(.{ .int = 13 }, "mcpServer/elicitation/request", "{}");
    const refusal = try untilAnswered(t, 13);
    try expectEqual(@as(?i64, -32601), Value.asInt(t.at(refusal, &.{ "error", "code" })));

    t.server.ask(.{ .int = 14 }, "item/commandExecution/requestApproval", "{\"threadId\":\"someone-elses\",\"command\":\"ls\"}");
    t.notify("thread/status/changed", "{\"threadId\":\"someone-elses\",\"status\":{\"type\":\"active\",\"activeFlags\":[]}}");
    try pause(50);
    try expect(t.answerTo(14) == null);
    try expect(t.info().permission_requests == null);
    try expectEqual(p.SessionStatus.idle, t.info().status);
}

fn expectUuids(expected: []const []const u8, entries: []const h.Entry) !void {
    try expectEqual(expected.len, entries.len);
    for (expected, entries) |x, e| try expectEqualStrings(x, e.uuid);
}

test "the_conversation_is_read_page_by_page_and_what_comes_later_is_added_once" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.on("thread/turns/list", struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            return .{ .ok = s.parse(if (params.get("cursor") != null)
                "{\"data\":[{\"id\":\"t2\",\"status\":\"interrupted\"}],\"nextCursor\":null}"
            else
                "{\"data\":[{\"id\":\"t1\",\"status\":\"completed\"}],\"nextCursor\":\"next-turns\"}") };
        }
    }.call);
    t.on("thread/items/list", struct {
        fn call(s: *Setup, _: Allocator, params: Value, _: *Server) Reply {
            return .{ .ok = s.parse(if (params.get("cursor") != null)
                \\{"data":[{"turnId":"t2","item":{"type":"userMessage","id":"u2","content":[{"type":"text","text":"b"}]}}],"nextCursor":null}
            else
                \\{"data":[{"turnId":"t1","item":{"type":"userMessage","id":"u1","content":[{"type":"text","text":"a"}]}}],"nextCursor":"next-items"}
            ) };
        }
    }.call);
    const page = try t.sessions.page(t.arena, THREAD, null, 2);
    try expect(page.why == null);
    try expectUuids(&.{ "u2", "t2:interrupted" }, page.entries);
    try expectEqual(@as(i64, 1), page.start);
    try expectEqual(@as(i64, 3), page.total);
    const before = try t.sessions.page(t.arena, THREAD, 1, 2);
    try expectUuids(&.{"u1"}, before.entries);

    const item = "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m9\",\"text\":\"c\"}}";
    t.notify("item/completed", item);
    t.notify("item/completed", item);
    try untilAppended(t, "m9");
    try pause(30);
    try expectEqual(@as(usize, 1), t.appended().len);
    try expectEqual(@as(i64, 4), (try t.sessions.page(t.arena, THREAD, null, 10)).total);
}

test "a_message_the_conversation_has_cut_is_read_again_whole" {
    const t = try Setup.init();
    defer t.deinit();
    try t.launch();
    t.reply("thread/turns/list", "{\"data\":[{\"id\":\"t1\",\"status\":\"completed\"}],\"nextCursor\":null}");
    t.on("thread/items/list", struct {
        fn call(s: *Setup, a: Allocator, params: Value, _: *Server) Reply {
            const long = rep("あ", 50_000);
            const out = if (params.get("cursor") != null)
                std.fmt.allocPrint(a,
                    \\{{"data":[{{"turnId":"t1","item":{{"type":"agentMessage","id":"m1","text":"{s}終わり"}}}}],"nextCursor":null}}
                , .{long}) catch @panic("oom")
            else
                std.fmt.allocPrint(a,
                    \\{{"data":[{{"turnId":"t1","item":{{"type":"userMessage","id":"u1","content":[{{"type":"text","text":"{s}"}},{{"type":"text","text":"b"}}]}}}},
                    \\{{"turnId":"t1","item":{{"type":"agentMessage","id":"m0","text":"短い"}}}}],"nextCursor":"next-items"}}
                , .{long}) catch @panic("oom");
            return .{ .ok = s.parse(out) };
        }
    }.call);
    const long = rep("あ", 50_000);
    const page = try t.sessions.page(t.arena, THREAD, null, 10);
    var cut: std.ArrayList([]const u8) = .empty;
    for (page.entries) |e| {
        if (e.blocks[0] == .text and map.wasCut(e.blocks[0].text.text)) try cut.append(t.arena, e.uuid);
    }
    try expectEqual(@as(usize, 2), cut.items.len);
    try expectEqualStrings("u1", cut.items[0]);
    try expectEqualStrings("m1", cut.items[1]);
    var why: Why = .{};
    const whole = try t.sessions.wholeTexts(t.arena, THREAD, cut.items, &why);
    try expectEqual(@as(usize, 2), whole.len);
    try expectEqualStrings(try std.fmt.allocPrint(t.arena, "{s}\nb", .{long}), wholeOf(whole, "u1"));
    try expectEqualStrings(try std.fmt.allocPrint(t.arena, "{s}終わり", .{long}), wholeOf(whole, "m1"));
}

pub fn wholeOf(whole: []const sessions_mod.WholeText, id: []const u8) []const u8 {
    for (whole) |w| if (std.mem.eql(u8, w.id, id)) return w.text;
    return "";
}
