// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! antigravity/tests.rs's tests of turns, permissions, questions, hibernating and past conversations. Against the
//! stand-in for `agy acp`: never the real agy.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const agy = @import("agy.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const acp = @import("../codex/acp_rpc.zig");
const rpc_mod = @import("../codex/rpc.zig");
const h = @import("agy_testing.zig");

const Setup = h.Setup;
const Said = h.Said;
const Value = h.Value;
const at = h.at;
const strAt = h.strAt;
const expectTexts = h.expectTexts;
const expectStrings = h.expectStrings;
const contains = h.contains;

fn effort(level: []const u8) agy.AgySwitch {
    return .{ .effort = level };
}

fn says(s: *Setup, id: []const u8, text: []const u8) !void {
    const r = try s.send(id, text);
    try testing.expect(r.ok);
}

/// A session with one thing said, and hibernated.
pub fn hibernated(s: *Setup) ![]const u8 {
    const id = try s.launch();
    _ = try s.send(id, "最初");
    try s.idle(id);
    try s.s.hibernateIdle(0);
    try s.runs(0);
    return id;
}

test "a session starts as gasho with the rule and its answer is recorded with its title context and commands" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const init = at(s.received("initialize")[0], &.{"params"}).?;
    try testing.expectEqualStrings("gasho-daemon", strAt(init, &.{ "clientInfo", "name" }));
    try h.expectJson(s.a(), "{\"form\":{}}", at(init, &.{ "clientCapabilities", "elicitation" }));
    try h.expectJson(s.a(), "{\"terminal\":true}", at(init, &.{ "clientCapabilities", "auth" }));
    try testing.expectEqualStrings("worktree のルール", s.conversation(id).append.?);
    var info = s.info(id);
    try testing.expectEqual(p.AgentKind.antigravity, info.agent.?);
    try testing.expectEqual(p.SessionStatus.idle, info.status);
    // The model by its id, as agy lists it (AgentInfo.models), and its thinking level as agy names it.
    try testing.expectEqualStrings("gemini-4-neon", info.model.?);
    try testing.expectEqualStrings("high", info.agent_effort.?);
    try testing.expectEqual(p.EffortLevel.high, info.effort.?);
    try testing.expectEqual(@as(i64, 1_048_576), info.context.?.size);
    const skills = s.s.skills(s.a(), id).skills.?;
    try testing.expectEqual(@as(usize, 2), skills.len);
    try testing.expectEqualStrings("goal", skills[0].name);
    try testing.expectEqualStrings("compact", skills[1].name);

    const r = try s.send(id, "こんにちは");
    try testing.expect(r.ok and r.queued == null);
    try s.idle(id);
    try s.event_("Stop");
    try expectTexts(&.{
        .{ .role = .user, .text = "こんにちは" },
        .{ .role = .assistant, .text = "応答：こんにちは（text）" },
    }, s.texts(id));
    info = s.info(id);
    // Named after its first message; agy's title is kept beside it.
    try testing.expectEqualStrings("こんにちは", info.name.?);
    try testing.expectEqualStrings("題：こんにちは", info.title.?);
    try testing.expectEqual(@as(i64, 9769), info.context.?.used);
    try expectStrings(&.{ "UserPromptSubmit", "Stop" }, s.events());
    try testing.expectEqualStrings("応答：こんにちは（text）", s.eventAt(1).summary.?);
    try testing.expectEqual(@as(usize, 2), s.appended().len);
}

// 4rtofl/Gasho.Daemon#554, #577: the screens read in them which sessions were started, and how each goes.
fn longReplies(a: std.mem.Allocator) ![]const u8 {
    var reply: std.ArrayList(u8) = .empty;
    const line = "`src/main.rs` の \"入口\" を直しました。\n";
    var n: usize = 0;
    while (n < 1500) {
        var it = (try std.unicode.Utf8View.init(line)).iterator();
        while (it.nextCodepointSlice()) |c| {
            if (n >= 1500) break;
            try reply.appendSlice(a, c);
            n += 1;
        }
    }
    var subtasks: std.ArrayList(Value) = .empty;
    for (0..8) |i| try subtasks.append(a, try json.from(a, .{
        .session = try std.fmt.allocPrint(a, "00000000-0000-4000-8000-{d:0>12}", .{i}),
        .name = try std.fmt.allocPrint(a, "作業 {d}", .{i}),
        .reply = reply.items,
    }));
    return json.stringifyAlloc(a, try json.from(a, .{ .subtasks = subtasks.items }));
}

test "the answers of orchestration delegate and collect are shown whole and the other tools answers are cut" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const answer = try longReplies(s.a());
    const cases = [_]struct { tool: []const u8, shown: []const u8 }{
        .{ .tool = "mcp_gasho_orchestration_delegate", .shown = answer },
        .{ .tool = "mcp_gasho_orchestration_collect", .shown = answer },
        .{ .tool = "mcp_gasho_orchestration_roster", .shown = try util.clip(s.a(), answer, 2000) },
    };
    for (cases) |c| {
        {
            s.stand.lock();
            defer s.stand.unlock();
            s.stand.world.tool = .{ .name = c.tool, .answer = answer };
        }
        try says(s, id, "道具を使って");
        const result = try std.fmt.allocPrint(s.a(), "tool_result false {s}", .{c.shown});
        try s.until(Setup.hasText, .{ id, p.TranscriptEntryRole.user, result });
        try s.idle(id);
    }
}

/// What agy 1.6.2 tells of a call of the tool `tool` of an MCP server, with its answer.
fn agyAnswers(a: std.mem.Allocator, server: []const u8, tool: []const u8, answer: Value) ![]const Value {
    const call = try std.fmt.allocPrint(a, "{s}-{s}", .{ server, tool });
    const title = try std.fmt.allocPrint(a, "MCP Tool {s}", .{tool});
    const first = try json.from(a, .{ .sessionUpdate = "tool_call", .toolCallId = call, .name = "call_mcp_tool", .kind = "other", .title = title, .status = "in_progress", .rawInput = .{ .Arguments = json.empty_object, .ServerName = server, .ToolName = tool } });
    var done = try json.from(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call, .name = "call_mcp_tool", .kind = "other", .title = title, .status = "completed", .rawInput = .{ .Arguments = json.empty_object, .ServerName = server, .ToolName = tool } });
    try json.put(a, &done, "content", answer);
    return a.dupe(Value, &.{ first, done });
}

/// What Qwen Code 0.30.3 tells of one.
fn qwenAnswers(a: std.mem.Allocator, server: []const u8, tool: []const u8, answer: Value) ![]const Value {
    const call = try std.fmt.allocPrint(a, "{s}-{s}", .{ server, tool });
    const name = try std.fmt.allocPrint(a, "mcp__{s}__{s}", .{ server, tool });
    const preparing = try json.from(a, .{ .sessionUpdate = "tool_call", .toolCallId = call, .kind = "other", .title = tool, .status = "pending", .rawInput = json.empty_object, ._meta = .{ .toolName = name, .phase = "preparing" } });
    const running = try json.from(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call, .kind = "other", .title = tool, .status = "in_progress", .rawInput = json.empty_object, ._meta = .{ .toolName = name } });
    var done = try json.from(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call, .kind = "other", .title = tool, .status = "completed", .rawInput = json.empty_object, ._meta = .{ .toolName = name } });
    try json.put(a, &done, "content", answer);
    return a.dupe(Value, &.{ preparing, running, done });
}

// 4rtofl/Gasho.Daemon#577
test "the answers on subtasks are shown whole as agy and qwen code name the tools and those of others are cut" {
    for ([_]bool{ false, true }) |is_qwen| {
        const s = if (is_qwen) try Setup.qwen() else try Setup.create();
        defer s.destroy();
        const a = s.a();
        const answer = try longReplies(a);
        const content = try json.from(a, &[_]Value{try json.from(a, .{ .type = "content", .content = .{ .type = "text", .text = answer } })});
        const cut = try util.clip(a, answer, 2000);
        const id = try s.launch();
        _ = try s.send(id, "区切り");
        try s.receives("session/prompt", 1);
        for ([_][2][]const u8{
            .{ "gasho", "orchestration_delegate" },
            .{ "gasho", "orchestration_collect" },
            .{ "gasho", "orchestration_roster" },
            .{ "other", "orchestration_collect" },
        }) |x| {
            const updates = if (is_qwen) try qwenAnswers(a, x[0], x[1], content) else try agyAnswers(a, x[0], x[1], content);
            for (updates) |u| s.stand.tell(id, u);
        }
        s.stand.release();
        try s.event_("Stop");
        try s.idle(id);
        var shown: std.ArrayList([]const u8) = .empty;
        for (s.texts(id)) |t| if (std.mem.startsWith(u8, t.text, "tool_result false ")) {
            try shown.append(a, t.text["tool_result false ".len..]);
        };
        try expectStrings(&.{ answer, answer, cut, cut }, shown.items);
    }
}

// Gasho's hook answers force_ask to a file written into /tmp (agy_hooks.zig): agy asks as for a command, with the same
// two options (agy 1.5.26), and a write denied fails.
test "a write outside the folder that the hook asks about is allowed or denied in gasho" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "/tmp に書いて");
    const permission = try s.waiting(id);
    const req = s.info(id).permission_requests.?[0];
    try testing.expectEqualStrings("write_file", req.tool_name);
    try testing.expect(contains(req.input, "/tmp/agy-check.txt"));
    try testing.expect(s.answer(id, permission, .deny, null) == null);
    try s.idle(id);
    try testing.expectEqualStrings("deny", strAt(s.lastAnswer(), &.{ "result", "outcome", "optionId" }));
}

test "a permission is allowed once or denied once and always is refused" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "権限を試す");
    var permission = try s.waiting(id);
    const info = s.info(id);
    try testing.expectEqual(p.SessionStatus.waiting, info.status);
    const req = info.permission_requests.?[0];
    try testing.expectEqualStrings("run_command", req.tool_name);
    try testing.expectEqualStrings("touch x.txt", req.summary.?);
    try testing.expect(req.always == null);
    try testing.expect(contains(req.input, "\"CommandLine\": \"touch x.txt\""));
    // The command is told once, as it begins (gasho-daemon reads `gasho-daemon session wait` from it).
    const told = s.commands();
    try testing.expectEqual(@as(usize, 1), told.len);
    try testing.expectEqualStrings(id, told[0][0]);
    try testing.expectEqualStrings("touch x.txt", told[0][1]);
    const notified = s.eventAt(null);
    try testing.expectEqualStrings("Notification", notified.event);
    try testing.expectEqualStrings("permission_prompt", notified.notification_type.?);

    try testing.expectEqualStrings(pure.noAlways(s.a(), &agy.ANTIGRAVITY), s.answer(id, permission, .always, null).?);
    try testing.expect(s.answer(id, permission, .allow, null) == null);
    try s.idle(id);
    try h.expectJson(
        s.a(),
        "{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"result\":{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"allow\"}}}",
        s.lastAnswer(),
    );
    try testing.expect(s.hasText(id, .assistant, "許可を受けました"));
    try testing.expect(s.hasText(id, .user, "tool_result false Command exited with code 0."));

    _ = try s.send(id, "もう一度権限を");
    permission = try s.waiting(id);
    try testing.expect(s.answer(id, permission, .deny, null) == null);
    try s.idle(id);
    try testing.expect(std.mem.startsWith(u8, s.lastText(id), "tool_result true permission check failed"));
    try testing.expectEqualStrings(pure.ANSWERED, s.answer(id, permission, .allow, null).?);
}

test "a question comes as a form and is answered by the value of the option picked" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "質問して");
    const permission = try s.waiting(id);
    const req = s.info(id).permission_requests.?[0];
    try testing.expectEqualStrings("AskUserQuestion", req.tool_name);
    const q = req.questions.?[0];
    try testing.expectEqualStrings("A と B のどちらで進めますか？", q.question);
    try testing.expectEqual(@as(usize, 2), q.options.len);
    try testing.expectEqualStrings("A", q.options[0].label);
    try testing.expectEqualStrings("B", q.options[1].label);
    const answers = [_]p.QuestionAnswer{.{ .picked = &.{1}, .text = "急ぎで" }};
    try testing.expect(s.answer(id, permission, .allow, &answers) == null);
    try s.idle(id);
    try testing.expectEqualStrings("答え：{\"q1\":\"2\",\"q1_other\":\"急ぎで\"}", s.lastText(id));
    // agy ends ask_question with nothing in its result: the question and the answer are recorded in it.
    try testing.expect(s.hasText(id, .user, "tool_result false 「A と B のどちらで進めますか？」→「B、急ぎで」"));
}

test "a question without the id of its tool call is recorded on the ask question running and one declined says so" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "質問して（番号なし）");
    var permission = try s.waiting(id);
    const answers = [_]p.QuestionAnswer{.{ .picked = &.{0} }};
    try testing.expect(s.answer(id, permission, .allow, &answers) == null);
    try s.idle(id);
    try testing.expect(s.hasText(id, .user, "tool_result false 「A と B のどちらで進めますか？」→「A」"));

    _ = try s.send(id, "また質問して");
    permission = try s.waiting(id);
    try testing.expect(s.answer(id, permission, .deny, null) == null);
    try s.idle(id);
    var last: []const u8 = "";
    for (s.texts(id)) |t| if (std.mem.startsWith(u8, t.text, "tool_result")) {
        last = t.text;
    };
    try testing.expectEqualStrings("tool_result false 答えませんでした", last);
}

test "an interrupted turn ends as cancelled and what agy asked is answered as cancelled" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try testing.expectEqualStrings(pure.NOT_WORKING, s.s.interrupt(s.a(), id).@"error".?);
    _ = try s.send(id, "長く書いて");
    try s.busy(id);
    try s.receives("session/prompt", 1);
    try testing.expect(s.s.interrupt(s.a(), id).ok);
    try s.idle(id);
    try h.expectJson(s.a(), try std.fmt.allocPrint(s.a(), "{{\"sessionId\":\"{s}\"}}", .{id}), at(s.received("session/cancel")[0], &.{"params"}));
    const texts = s.texts(id);
    try testing.expectEqual(p.TranscriptEntryRole.system, texts[texts.len - 1].role);
    try testing.expectEqualStrings("割り込まれました", texts[texts.len - 1].text);
    const entries = s.entries(id);
    try testing.expectEqual(@as(?bool, true), entries[entries.len - 1].interrupted);

    // A permission open when it is interrupted.
    _ = try s.send(id, "権限を");
    _ = try s.waiting(id);
    try testing.expect(s.s.interrupt(s.a(), id).ok);
    try s.idle(id);
    try testing.expect(s.info(id).permission_requests == null);
    try h.expectJson(s.a(), "{\"outcome\":{\"outcome\":\"cancelled\"}}", s.lastAnswer().get("result"));
}

test "a message sent while agy works joins the turn which goes on until its answer" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "長く書いて");
    try s.receives("session/prompt", 1);
    // What agy wrote first has come, as it has in the Rust test by the time it looks again.
    try s.until(Setup.writing, .{ id, "書きはじめ。" });
    const r = try s.send(id, "ついでにこれも");
    try testing.expect(r.ok and r.queued == null);
    // The first prompt is answered at once without its usage, and the text goes on: the turn is not over.
    try s.receives("session/prompt", 2);
    try s.idle(id);
    try s.event_("Stop");
    try testing.expectEqual(@as(usize, 1), s.countEvents("Stop"));
    try expectTexts(&.{
        .{ .role = .user, .text = "長く書いて" },
        .{ .role = .assistant, .text = "書きはじめ。" },
        .{ .role = .user, .text = "ついでにこれも" },
        .{ .role = .assistant, .text = "書きおわり。足された発言：ついでにこれも" },
    }, s.texts(id));
    // One turn, told as it began: the message sent while agy worked is more of it (queued), and its end is told with
    // what agy said last, to title it.
    const entries = s.entries(id);
    try testing.expectEqual(@as(?bool, true), entries[2].queued);
    try testing.expectEqual(@as(?bool, null), entries[0].queued);
    var turns = s.s.turns(s.a(), id).?;
    try testing.expectEqual(@as(usize, 1), turns.len);
    try testing.expectEqual(@as(i64, 0), turns[0].index);
    try testing.expectEqualStrings("長く書いて", turns[0].prompt);
    try testing.expectEqualStrings("書きおわり。", turns[0].answer.?);
    const told = s.turnsTold();
    try testing.expectEqual(@as(usize, 1), told.len);
    try testing.expectEqualStrings(entries[0].uuid, told[0].uuid);
    try s.until(endedReach, .{@as(usize, 1)});
    try expectStrings(&.{"書きおわり。足された発言：ついでにこれも"}, s.ended());

    // The next message begins a turn of its own.
    _ = try s.send(id, "次");
    try s.idle(id);
    try s.until(endedReach, .{@as(usize, 2)});
    turns = s.s.turns(s.a(), id).?;
    try testing.expectEqual(@as(usize, 2), turns.len);
    try testing.expectEqual(@as(i64, 0), turns[0].index);
    try testing.expectEqual(@as(i64, 4), turns[1].index);
    try testing.expectEqual(@as(usize, 2), s.turnsTold().len);
}

fn endedReach(s: *Setup, n: usize) bool {
    return s.ended().len >= n;
}

fn queuedLen(s: *Setup, id: []const u8, n: usize) bool {
    const q = s.info(id).queued_inputs orelse return false;
    return q.len == n;
}

test "the inputs waiting while a session comes back are listed and may be cancelled until they are sent" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try hibernated(s);
    const gate = s.hold("session/resume");
    s.s.wake(id);
    try s.receives("session/resume", 1);
    for ([_][2][]const u8{ .{ "r1", "戻ったら" }, .{ "r2", "これも" } }) |x| {
        const sent = try s.input(id, .{ .id = x[0], .text = x[1], .files = &.{"/att/1765000000000-0-notes.txt"} }, .{});
        try testing.expectEqual(@as(?bool, true), sent.queued);
    }
    // The first begins a turn; the next goes into it, as it is sent while agy works.
    const listed = s.info(id).queued_inputs.?;
    try testing.expectEqual(@as(usize, 2), listed.len);
    for (listed, [_][]const u8{ "r1", "r2" }, [_][]const u8{ "戻ったら", "これも" }, [_]bool{ true, false }) |w, wid, text, next| {
        try testing.expectEqualStrings(wid, w.id);
        try testing.expectEqualStrings(text, w.text);
        try expectStrings(&.{"notes.txt"}, w.files.?);
        try testing.expectEqual(next, w.next);
    }
    try testing.expect(try s.s.cancelInput(id, "r2"));
    try testing.expect(!try s.s.cancelInput(id, "r9"));
    try testing.expectEqual(@as(usize, 1), s.info(id).queued_inputs.?.len);
    gate.notifyOne(s.io);
    try s.until(queuedLen, .{ id, @as(usize, 0) });
    // Sent: it can no longer be cancelled.
    try testing.expect(!try s.s.cancelInput(id, "r1"));
}

test "renaming is kept by gasho and removing closes the conversation which stays with agy" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try testing.expect((try s.s.rename(s.a(), id, "調べもの")).ok);
    try testing.expectEqualStrings("調べもの", s.info(id).name.?);
    // Not named again after its first message.
    _ = try s.send(id, "最初の発言");
    try s.idle(id);
    try testing.expectEqualStrings("調べもの", s.info(id).name.?);
    try testing.expectEqualStrings("調べもの", strAt(try s.fileJson(s.file), &.{ "0", "name" }));

    try testing.expect((try s.s.remove(s.a(), id)).ok);
    try testing.expect(!s.s.has(id));
    try h.expectJson(s.a(), try std.fmt.allocPrint(s.a(), "{{\"sessionId\":\"{s}\"}}", .{id}), at(s.received("session/close")[0], &.{"params"}));
    try testing.expectEqual(@as(usize, 0), s.received("session/delete").len);
    _ = s.conversation(id);
    try s.runs(0);
    const events = s.events();
    try testing.expectEqualStrings("SessionEnd", events[events.len - 1]);
    try h.expectJson(s.a(), "[]", try s.fileJson(s.file));
}

test "after gasho daemon restarts a session goes on with session resume and its thinking level is set again" {
    const s = try Setup.create();
    defer s.destroy();
    const id = (try s.tryStart(.{ .cwd = "", .name = "続き", .effort = "low" })).session_id;
    try testing.expectEqual(p.EffortLevel.low, s.info(id).effort.?);
    _ = try s.send(id, "覚えて");
    try s.idle(id);
    try s.fileGets(s.file, "応答：覚えて");

    // gasho-daemon starts again: the session is kept, without a process of agy, until it is used.
    const again = s.make();
    try again.load();
    var info = s.infoOf(again, id).?;
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, info.hibernation.?);
    try testing.expectEqualStrings("続き", info.name.?);
    // Its thinking level is the one Gasho chose, before agy is started again.
    try testing.expectEqual(p.EffortLevel.low, info.effort.?);
    try testing.expectEqual(@as(i64, 0), again.page(s.a(), id, null, 10).start);
    try testing.expectEqual(@as(i64, 2), again.page(s.a(), id, null, 10).total);
    const started = s.started();

    // agy goes back to its default level ("high") on session/resume; the one Gasho chose is set again.
    s.s = again;
    const r = try s.send(id, "続けて");
    try testing.expect(r.ok and r.queued.? == true);
    try s.idle(id);
    try s.awake(id);
    try s.textsReach(id, 4);
    try testing.expectEqual(started + 1, s.started());
    try testing.expectEqual(@as(usize, 1), s.received("session/resume").len);
    try testing.expectEqual(@as(usize, 0), s.received("session/load").len);
    try testing.expectEqualStrings("low", s.conversation(id).level);
    info = s.info(id);
    try testing.expectEqual(p.EffortLevel.low, info.effort.?);
}

test "an idle session hibernates its agy ends and an input brings it back at its thinking level" {
    const s = try Setup.create();
    defer s.destroy();
    const id = (try s.tryStart(.{ .cwd = "", .effort = "medium" })).session_id;
    // Something said, so that it goes on with session/resume.
    _ = try s.send(id, "最初");
    try s.idle(id);
    try s.s.hibernateIdle(0);
    try s.runs(0);
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(id).hibernation.?);
    _ = try s.send(id, "起きて");
    try s.textsReach(id, 4);
    try testing.expectEqual(@as(usize, 1), s.received("session/resume").len);
    try testing.expect(s.info(id).hibernation == null);
    // agy went back to "high" on session/resume: "medium" is set again.
    try testing.expectEqualStrings("medium", s.conversation(id).level);
    try testing.expectEqual(p.EffortLevel.medium, s.info(id).effort.?);
}

/// The connection of the session, of the test's own.
fn rpcOf(s: *Setup, id: []const u8) *agy.AcpRpc {
    s.s.lock();
    defer s.s.unlock();
    return s.s.get(id).?.rpc.?.ref();
}

test "when agy ends during a turn the turn fails and the next input starts it again" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "長く書いて");
    try s.receives("session/prompt", 1);
    // The process ends (killed, crashed).
    const rpc = rpcOf(s, id);
    rpc.close();
    rpc.unref();
    try s.event_("StopFailure");
    const texts = s.texts(id);
    try testing.expectEqual(p.TranscriptEntryRole.system, texts[texts.len - 1].role);
    try testing.expectEqualStrings("Antigravity との接続が切れました。", texts[texts.len - 1].text);
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(id).hibernation.?);
    _ = try s.send(id, "もう一度");
    try s.lastBecomes(id, "応答：もう一度（text）");
}

fn setWorld(s: *Setup, logged_in: bool, message: ?[]const u8) void {
    s.stand.lock();
    defer s.stand.unlock();
    s.stand.world.logged_in = logged_in;
    s.stand.world.login_message = message;
}

test "without a login the launch says how to log in and nothing is kept" {
    const s = try Setup.create();
    defer s.destroy();
    setWorld(s, false, null);
    const e = try s.failsToStart(.{ .cwd = "" });
    try testing.expectEqualStrings(pure.LOGIN, e);
    try testing.expect(contains(e, "agy acp --login"));
    try testing.expectEqual(@as(usize, 1), s.logged_out.load(.seq_cst));
    try testing.expectEqual(@as(usize, 0), s.s.sessions(s.a()).len);
    try s.runs(0);
}

// Qwen Code 0.30.0's words for each (4rtofl/Gasho.Epic#835): its model has no key, or there is no model.
test "qwen code without its api key says where the key goes and without a model how to set one" {
    const s = try Setup.qwen();
    defer s.destroy();
    setWorld(s, false, "Authentication required: Authentication failed: Missing credentials for modelProviders model 'm'. " ++
        "Current configured envKey: 'M_KEY'. Set that environment variable, or update modelProviders.openai[].envKey.");
    var e = try s.failsToStart(.{ .cwd = "" });
    try testing.expectEqualStrings(pure.QWEN_NO_KEY, e);
    try testing.expect(contains(e, "~/.qwen/.env"));
    try testing.expectEqual(@as(usize, 1), s.logged_out.load(.seq_cst));
    setWorld(s, false, "Authentication required: Use /auth to sign in or configure a model first.");
    e = try s.failsToStart(.{ .cwd = "" });
    try testing.expectEqualStrings(pure.QWEN_LOGIN, e);
}

test "a closed conversation says so when it is sent to" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    {
        s.stand.lock();
        defer s.stand.unlock();
        const ar = s.stand.arena.allocator();
        try s.stand.world.closed.put(ar, try ar.dupe(u8, id), {});
    }
    _ = try s.send(id, "まだいる？");
    try s.event_("StopFailure");
    try testing.expect(contains(s.lastText(id), "Antigravity にこの会話がありません"));
    try testing.expectEqual(p.SessionStatus.idle, s.info(id).status);
}

test "files go as images and links and the conversation shows them as paths" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.input(id, .{
        .text = "これを見て",
        .images = &.{.{ .mime_type = "image/png", .path = "/a/shot.png", .data = "iVBORw0KGgo=" }},
        .files = &.{ "/a/notes.txt", "/a/my notes #2 100%.txt" },
    }, .{});
    try s.idle(id);
    try h.expectJson(s.a(),
        \\[{"type":"image","mimeType":"image/png","data":"iVBORw0KGgo="},
        \\{"type":"resource_link","uri":"file:///a/notes.txt","name":"notes.txt"},
        \\{"type":"resource_link","uri":"file:///a/my%20notes%20%232%20100%25.txt","name":"my notes #2 100%.txt"},
        \\{"type":"text","text":"これを見て"}]
    , at(s.received("session/prompt")[0], &.{ "params", "prompt" }));
    try expectTexts(&.{
        .{ .role = .user, .text = "これを見て\n\n@/a/shot.png\n@/a/notes.txt\n@/a/my notes #2 100%.txt" },
        .{ .role = .user, .text = "image" },
    }, s.texts(id)[0..2]);
}

test "switching the effort level sets the nearest thinking level the model has" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.input(id, .{ .text = "上げて" }, effort("max"));
    try s.idle(id);
    try testing.expectEqualStrings("xhigh", s.conversation(id).level);
    try testing.expectEqual(p.EffortLevel.xhigh, s.info(id).effort.?);
    const set = s.received("session/set_config_option");
    try testing.expectEqualStrings("thought_level", strAt(set[set.len - 1], &.{ "params", "configId" }));
}

const FIRST = "11111111-1111-4111-8111-111111111111";

fn notChat(_: *anyopaque, _: []const u8) bool {
    return false;
}

pub const NO_CHAT: @import("agy_reads.zig").ChatFolder = .{ .ctx = undefined, .call = notChat };

pub fn reopen(s: *Setup, id: []const u8, chat: @import("agy_reads.zig").ChatFolder) ![]const u8 {
    var why: Why = .{};
    return s.s.reopen(s.a(), id, chat, null, &why);
}

test "past conversations are listed by agy and one is opened again with what was said" {
    const s = try Setup.create();
    defer s.destroy();
    const open = try s.launch();
    s.stand.keep(FIRST, s.cwd, "前の会話", &.{ .{ .role = "user", .text = "前の質問" }, .{ .role = "agent", .text = "前の答え" } });
    s.stand.keep("22222222-2222-4222-8222-222222222222", "/elsewhere", "よそ", &.{});
    const past = try s.s.history(s.a(), s.cwd, false);
    // The open session and another folder's are left out.
    try testing.expectEqual(@as(usize, 1), past.len);
    try testing.expectEqualStrings(FIRST, past[0].session_id);
    try testing.expectEqualStrings("前の会話", past[0].title.?);
    try testing.expectEqual(p.AgentKind.antigravity, past[0].agent.?);
    try testing.expect(!std.mem.eql(u8, past[0].session_id, open));

    s.clearAppended();
    const id = try reopen(s, FIRST, NO_CHAT);
    try testing.expectEqual(@as(usize, 1), s.received("session/load").len);
    try expectTexts(&.{ .{ .role = .user, .text = "前の質問" }, .{ .role = .assistant, .text = "前の答え" } }, s.texts(id));
    // What agy gives back goes to the browsers once each, as it comes.
    const appended = s.appended();
    try testing.expectEqual(@as(usize, 2), appended.len);
    try testing.expectEqual(p.TranscriptEntryRole.user, appended[0].role);
    try testing.expectEqual(p.TranscriptEntryRole.assistant, appended[1].role);
    try testing.expectEqualStrings("前の会話", s.info(id).name.?);
    try testing.expectError(error.Failed, reopen(s, "33333333-3333-4333-8333-333333333333", NO_CHAT));
}

test "qwen code turns thinking off only when asked by name and never shows its default as an effort" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered: []const []const u8 = &.{ "none", "low", "high", "xhigh" };
    try testing.expectEqualStrings("none", pure.levelFor(&pure.QWEN_LEVELS, "none", offered).?);
    // An effort level of Claude Code's goes to the nearest level that thinks, never to "none".
    try testing.expectEqualStrings("low", pure.levelFor(&pure.QWEN_LEVELS, "medium", offered).?);
    try testing.expectEqualStrings("high", pure.levelFor(&pure.QWEN_LEVELS, "low", offered[2..]).?);
    try testing.expectEqualStrings("xhigh", pure.levelFor(&pure.QWEN_LEVELS, "max", offered).?);
    try testing.expect(pure.levelFor(&pure.QWEN_LEVELS, "none", offered[1..]) == null);
    // agy has no "none".
    try testing.expect(pure.levelFor(&pure.LEVELS, "none", offered) == null);

    // A model whose provider default is not one of its levels: "default" is neither a level nor its default.
    const config = try json.parse(a,
        \\[{"id":"model","category":"model","currentValue":"qwen4","options":[{"value":"qwen4","name":"Qwen4"}]},
        \\{"id":"reasoning_effort","category":"thought_level","currentValue":"default","options":[
        \\{"value":"none"},{"value":"default"},{"value":"low"},{"value":"high"}]}]
    );
    const known = pure.learn(a, &.{}, config, true).?;
    const model = known[0].agentModel(a, &pure.QWEN_LEVELS);
    try expectStrings(&.{ "none", "low", "high" }, model.efforts);
    try testing.expect(model.default_effort == null);
    const unknown: pure.KnownModel = .{ .id = "m" };
    try expectStrings(&pure.QWEN_LEVELS, unknown.agentModel(a, &pure.QWEN_LEVELS).efforts);
}

test "qwen code s shell command is read from the update that gives its input not from the call it prepares" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // As Qwen Code 0.30.0 told `echo` run in its shell: first the call, being prepared, then its input.
    const preparing = try json.parse(a,
        \\{"sessionUpdate":"tool_call","toolCallId":"c1","status":"pending","title":"Shell","kind":"execute","rawInput":{},
        \\"_meta":{"toolName":"run_shell_command","phase":"preparing"}}
    );
    const given = try json.parse(a,
        \\{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"in_progress","title":"Shell: echo hi (Say hi)",
        \\"kind":"execute","rawInput":{"command":"echo hi","description":"Say hi"},"_meta":{"toolName":"run_shell_command"}}
    );
    try testing.expect(pure.preparing(preparing));
    try testing.expect(!pure.preparing(given));
    try testing.expect(pure.commandLine(preparing) == null);
    try testing.expectEqualStrings("echo hi", pure.commandLine(given).?);
    const use = pure.toolUse(a, given).?.tool_use;
    try testing.expectEqualStrings("run_shell_command", use.name);
    try testing.expectEqualStrings("Shell: echo hi (Say hi)", use.summary.?);
    try testing.expect(contains(use.input, "echo hi"));
    // Another tool's `command` is no command of a shell.
    const other = try json.parse(a,
        \\{"toolCallId":"c2","rawInput":{"command":"x"},"_meta":{"toolName":"web_fetch"}}
    );
    try testing.expect(pure.commandLine(other) == null);
}

test "a session of qwen code is started with the rule as an argument and tells its agent" {
    const s = try Setup.qwen();
    defer s.destroy();
    const id = try s.launch();
    const args = s.lastStart();
    var at_: ?usize = null;
    for (args, 0..) |x, i| if (std.mem.eql(u8, x, "--append-system-prompt")) {
        at_ = i;
        break;
    };
    try testing.expectEqualStrings("worktree のルール", args[at_.? + 1]);
    // Not in session/new's _meta, which only agy reads.
    try testing.expect(s.conversation(id).append == null);
    try testing.expectEqual(p.AgentKind.qwen, s.info(id).agent.?);
    // Qwen Code's mode is left as it is.
    for (s.received("session/set_config_option")) |m| try testing.expect(!std.mem.eql(u8, strAt(m, &.{ "params", "configId" }), "mode"));
}

test "levels versions and times are read as agy gives them" {
    const all: []const []const u8 = &.{ "low", "medium", "high", "xhigh" };
    // Nothing as low: the lowest it has.
    try testing.expectEqualStrings("high", pure.levelFor(&pure.LEVELS, "low", all[2..]).?);
    try testing.expect(pure.levelFor(&pure.LEVELS, "low", &.{"fast"}) == null);
    const three = all[0..3];
    try testing.expectEqualStrings("xhigh", pure.levelFor(&pure.LEVELS, "max", all).?);
    try testing.expectEqualStrings("high", pure.levelFor(&pure.LEVELS, "max", three).?);
    try testing.expectEqualStrings("high", pure.levelFor(&pure.LEVELS, "xhigh", three).?);
    try testing.expectEqualStrings("low", pure.levelFor(&pure.LEVELS, "low", three).?);
    try testing.expect(pure.levelFor(&pure.LEVELS, "nonsense", three) == null);
    try testing.expectEqualStrings("1.5.25", pure.agyVersionOf("1.5.25\n").?);
    try testing.expectEqualStrings("1.2.3", pure.agyVersionOf("Antigravity CLI 1.2.3").?);
    try testing.expect(pure.agyVersionOf("oops") == null);
    try testing.expectEqual(@as(?i64, 1_796_697_175_000), pure.msOfIso("2026-12-08T02:32:55Z"));
    try testing.expectEqual(@as(?i64, 1500), pure.msOfIso("1970-01-01T00:00:01.5Z"));
    try testing.expectEqual(@as(?i64, 0), pure.msOfIso("1970-01-01T09:00:00+09:00"));
    // A time far out of range, as an agent may give it, does not stop the daemon.
    _ = pure.msOfIso("9000000000000000000-01-01T00:00:00+9000000000000000000:00");
}

const Listing = struct {
    fn run(s: *Setup) Io.Cancelable!void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        _ = try s.s.history(arena.allocator(), s.cwd, false);
    }
};

test "a listing given up on still ends the agy started for it" {
    const s = try Setup.create();
    defer s.destroy();
    _ = s.hold("session/list");
    var listing = try s.io.concurrent(Listing.run, .{s});
    try s.receives("session/list", 1);
    try testing.expectError(error.Canceled, listing.cancel(s.io));
    try s.runs(0);
}

test "an input sent while a session comes back is sent once it goes on with its conversation" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try hibernated(s);
    const gate = s.hold("session/resume");
    s.s.wake(id);
    try s.receives("session/resume", 1);
    const r = try s.send(id, "戻る途中");
    try testing.expectEqual(@as(?bool, true), r.queued);
    // About to be sent: an update waits for it.
    try testing.expectEqual(@as(usize, 1), s.s.waitingInputs());
    try s.io.sleep(.fromMilliseconds(100), .awake);
    try testing.expectEqual(@as(usize, 1), s.received("session/prompt").len);
    gate.notifyOne(s.io);
    try s.receives("session/prompt", 2);
    try s.idle(id);
    try s.writes(id, "応答：戻る途中");
}

test "a session woken is not hibernated again at once nor while it comes back" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try hibernated(s);
    {
        // It was last used long ago.
        s.s.lock();
        defer s.s.unlock();
        const one = s.s.get(id).?;
        one.info.last_activity_at = 0;
        one.saved.last_activity_at = 0;
        one.saved.launched_at = 0;
    }
    const gate = s.hold("session/resume");
    s.s.wake(id);
    try s.receives("session/resume", 1);
    try s.s.hibernateIdle(0);
    try testing.expectEqual(@as(usize, 1), s.running());
    gate.notifyOne(s.io);
    try s.awake(id);
    try s.s.hibernateIdle(60_000);
    try testing.expect(s.info(id).hibernation == null);
    try testing.expectEqual(@as(usize, 1), s.running());
}

test "an input taken from the queue as agy ends goes back to it and leaves the session idle" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const rpc = rpcOf(s, id);
    defer rpc.unref();
    const serial = serial: {
        s.s.lock();
        defer s.s.unlock();
        break :serial s.s.get(id).?.serial;
    };
    rpc.close();
    try s.hibernates(id);
    // send_waiting took it, then agy ended before it was sent.
    try testing.expect(!@import("agy_start.zig").sendPrompt(s.s, s.a(), id, serial, rpc, .{ .text = "届かない" }, 1));
    try testing.expectEqual(p.SessionStatus.idle, s.info(id).status);
    try testing.expectEqual(@as(?i64, 1), s.info(id).pending_inputs);
    try testing.expectEqual(@as(usize, 0), s.texts(id).len);
}

fn cannotStart(s: *Setup, id: []const u8) bool {
    const info = s.info(id);
    return info.hibernation == .hibernated and info.resume_error != null;
}

test "an update does not wait for an input kept by a session that cannot start and it is sent once it can" {
    const s = try Setup.qwen();
    defer s.destroy();
    const id = try hibernated(s);
    s.missing.store(true, .seq_cst);
    const r = try s.send(id, "残る発言");
    try testing.expectEqual(@as(?bool, true), r.queued);
    try s.until(cannotStart, .{id});
    try testing.expectEqual(@as(?i64, 1), s.info(id).pending_inputs);
    try testing.expectEqual(@as(usize, 0), s.s.waitingInputs());

    // Updated while it still cannot start: the input is kept, and does not hold back the next update either.
    try s.stop();
    try s.startAgain();
    try s.until(cannotStart, .{id});
    try testing.expectEqual(@as(?i64, 1), s.info(id).pending_inputs);
    try testing.expectEqual(@as(usize, 0), s.s.waitingInputs());

    s.missing.store(false, .seq_cst);
    s.s.wake(id);
    try s.receivedPrompt(id, "残る発言");
    try testing.expect(s.info(id).pending_inputs == null);
}

test "a page of a negative size is empty" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "最初");
    try s.idle(id);
    const page = s.s.page(s.a(), id, null, -1);
    try testing.expect(page.entries.len == 0 and page.why == null);
    try testing.expectEqual(@as(i64, 2), page.total);
}

test "an effort level gasho does not know is refused before agy starts" {
    const s = try Setup.create();
    defer s.destroy();
    const e = try s.failsToStart(.{ .cwd = "", .effort = "ultra" });
    try testing.expect(contains(e, "ultra"));
    try testing.expectEqual(@as(usize, 0), s.started());
}

const Ensuring = struct {
    fn run(s: *Setup, id: []const u8, ok: *std.atomic.Value(bool)) Io.Cancelable!void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        var why: Why = .{};
        s.s.ensure(arena.allocator(), id, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return,
        };
        ok.store(true, .seq_cst);
    }
};

test "a start that ends does not take away the mark of another under way" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try hibernated(s);
    const gate = s.hold("session/resume");
    var ok: std.atomic.Value(bool) = .init(false);
    var first = try s.io.concurrent(Ensuring.run, .{ s, id, &ok });
    try s.receives("session/resume", 1);
    // Another start comes to be under way meanwhile (as after one that failed).
    const other = session_mod.Gate.create(testing.allocator);
    defer other.release();
    {
        s.s.lock();
        defer s.s.unlock();
        s.s.get(id).?.setOpening(other);
    }
    gate.notifyOne(s.io);
    try first.await(s.io);
    try testing.expect(ok.load(.seq_cst));
    s.s.lock();
    defer s.s.unlock();
    try testing.expect(s.s.get(id).?.opening == other);
}

test "an image that cannot be read any more is not sent and the conversation says why" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const r = try s.input(id, .{ .text = "見て", .images = &.{.{ .mime_type = "image/png", .path = "/nonexistent/shot.png" }} }, .{});
    try testing.expect(r.ok);
    try s.until(saysOfTheImage, .{id});
    try testing.expectEqual(@as(usize, 0), s.received("session/prompt").len);
    try testing.expectEqual(@as(usize, 0), s.s.waitingInputs());
    try testing.expectEqual(p.SessionStatus.idle, s.info(id).status);
}

fn saysOfTheImage(s: *Setup, id: []const u8) bool {
    for (s.textsOf(id, .system)) |t| if (contains(t, "/nonexistent/shot.png")) return true;
    return false;
}

test "an image kept as its file is read as the bytes it is and sent" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "agy-img");
    defer dir.deinit();
    const path = try dir.join(s.a(), "shot.png");
    // The PNG signature: not UTF-8.
    try fs.write(testing.io, path, "\x89PNG\r\n\x1a\n", .{});
    const r = try s.input(id, .{ .text = "見て", .images = &.{.{ .mime_type = "image/png", .path = path }} }, .{});
    try testing.expect(r.ok);
    try s.idle(id);
    try testing.expectEqualStrings("iVBORw0KGgo=", strAt(at(s.received("session/prompt")[0], &.{ "params", "prompt" }).?.array.items[0], &.{"data"}));
}

test "a permission without a choice to reject once cannot be denied" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const ask: pure.Ask = .{ .permission = .{ .allow = "allow", .deny = null, .always = null } };
    try testing.expect(pure.replyOf(arena.allocator(), ask, .deny, null) == .err);
}

/// An agy that answers initialize and session/new, then ends.
const Brief = struct {
    group: *Io.Group,
    io: Io,

    fn start(ctx: *anyopaque, arena: std.mem.Allocator, _: []const u8, _: bool, _: ?[]const u8, _: []const u8, handler: agy.Handler, why: *Why) agy.Error!*agy.AcpRpc {
        const s: *Setup = @ptrCast(@alignCast(ctx));
        var fds: [2]std.c.fd_t = undefined;
        if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM | std.c.SOCK.CLOEXEC, 0, &fds) != 0) return why.fail(arena, "socketpair", .{});
        s.group.concurrent(s.io, serve, .{ s.io, fds[1] }) catch return why.fail(arena, "task", .{});
        const file: Io.File = .{ .handle = fds[0], .flags = .{ .nonblocking = false } };
        return agy.AcpRpc.over(s.gpa, s.io, &s.group, "Antigravity", .{ .read = file, .write = .{ .file = file, .socket = true } }, handler) catch |e| why.fail(arena, "{t}", .{e});
    }

    fn serve(io: Io, fd: std.c.fd_t) Io.Cancelable!void {
        defer _ = std.c.close(fd);
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        const file: Io.File = .{ .handle = fd, .flags = .{ .nonblocking = false } };
        var lines: @import("../base/proc.zig").LineReader = undefined;
        lines.init(testing.allocator, io, file);
        defer lines.deinit();
        for ([_][]const u8{ "{\"protocolVersion\":1,\"agentCapabilities\":{}}", "{\"sessionId\":\"s-1\",\"configOptions\":[]}" }) |result| {
            const line = (lines.next() catch return) orelse return;
            const m = json.parse(a, line) catch return;
            const id = json.stringifyAlloc(a, m.get("id") orelse return) catch return;
            const answer = std.fmt.allocPrint(a, "{{\"jsonrpc\":\"2.0\",\"id\":{s},\"result\":{s}}}\n", .{ id, result }) catch return;
            file.writeStreamingAll(io, answer) catch return;
        }
        // agy ends at once.
        _ = std.c.shutdown(fd, std.c.SHUT.WR);
    }
};

const BRIEF: agy.VTable = brief: {
    var v = Setup.VTABLE;
    v.start = Brief.start;
    break :brief v;
};

test "an agy that ends right after starting a conversation is kept as hibernated" {
    const s = try Setup.create();
    defer s.destroy();
    var o = s.options();
    o.vtable = &BRIEF;
    o.mcp = null;
    o.relay = null;
    const sessions = agy.AgySessions.create(testing.allocator, s.io, &s.group, o);
    // Its connection ends before `s` (and its group).
    defer {
        sessions.closeAll();
        s.made.append(s.gpa, sessions) catch @panic("OOM");
    }
    var why: Why = .{};
    const id = (try sessions.start(s.a(), .{ .cwd = s.cwd }, &why)).session_id;
    s.s = sessions;
    try s.hibernates(id);
}

test "an input that switches the thinking level is sent after the switch and before what comes after it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const gate = s.hold("session/set_config_option");
    var first = try s.io.concurrent(Inputting.run, .{ s, id, "下げて", effort("low") });
    try s.until(switched, .{@as(usize, 1)});
    // The session runs, and is about to be sent it: an update waits for it.
    try testing.expectEqual(@as(usize, 1), s.s.waitingInputs());
    _ = try s.send(id, "次");
    try s.io.sleep(.fromMilliseconds(100), .awake);
    try testing.expectEqual(@as(usize, 0), s.received("session/prompt").len);
    gate.notifyOne(s.io);
    try testing.expect(try first.await(s.io));
    try s.receives("session/prompt", 2);
    const prompts = s.received("session/prompt");
    try testing.expectEqualStrings("下げて", strAt(prompts[0], &.{ "params", "prompt", "0", "text" }));
    try testing.expectEqualStrings("次", strAt(prompts[1], &.{ "params", "prompt", "0", "text" }));
}

/// An input sent on a task of its own: whether it went.
pub const Inputting = struct {
    pub fn run(s: *Setup, id: []const u8, text: []const u8, sw: agy.AgySwitch) Io.Cancelable!bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const r = try s.s.input(arena.allocator(), id, .{ .text = text }, sw);
        return r.ok and r.unapplied == null and r.warning == null;
    }
};

/// The set_config_option sent to agy but its mode's: (configId, value).
pub fn setOptions(s: *Setup) []const [2][]const u8 {
    var out: std.ArrayList([2][]const u8) = .empty;
    for (s.received("session/set_config_option")) |m| {
        const config = strAt(m, &.{ "params", "configId" });
        if (std.mem.eql(u8, config, "mode")) continue;
        out.append(s.a(), .{ config, strAt(m, &.{ "params", "value" }) }) catch @panic("OOM");
    }
    return out.items;
}

pub fn switched(s: *Setup, n: usize) bool {
    return setOptions(s).len >= n;
}

test "only one other at the end makes a free answer" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const params = try json.parse(a,
        \\{"mode":"form","message":"?","requestedSchema":{"type":"object","properties":{
        \\"a":{"type":"string","title":"A?","oneOf":[{"const":"1","title":"はい"}]},
        \\"a_other_other":{"type":"string","title":"別の問い"}}}}
    );
    const asked = pure.questionOf(a, testing.io, params).?;
    try testing.expectEqual(@as(usize, 2), asked.info.questions.?.len);
}

test "a session removed and opened again while an input switches its level still sends what it is given" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const gate = s.hold("session/set_config_option");
    var first = try s.io.concurrent(Inputting.run, .{ s, id, "下げて", effort("low") });
    try s.until(switched, .{@as(usize, 1)});
    {
        // Removed, and opened again under the same id (a past conversation), meanwhile.
        s.s.lock();
        defer s.s.unlock();
        const old = s.s.take(id).?;
        const new = session_mod.Session.create(testing.allocator, s.io, s.s.nextSerial());
        new.saved.session_id = new.dupe(old.saved.session_id);
        new.saved.cwd = new.dupe(old.saved.cwd);
        new.begin(.antigravity);
        s.s.insert(new);
        if (old.rpc) |r| r.close();
        old.destroy();
    }
    gate.notifyOne(s.io);
    _ = try first.await(s.io);
    _ = try s.send(id, "入れ直した後");
    try s.until(prompted, .{"入れ直した後"});
}

fn prompted(s: *Setup, text: []const u8) bool {
    for (s.received("session/prompt")) |m| {
        if (std.mem.eql(u8, strAt(m, &.{ "params", "prompt", "0", "text" }), text)) return true;
    }
    return false;
}
