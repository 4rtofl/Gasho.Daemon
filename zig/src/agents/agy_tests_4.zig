// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! antigravity/tests.rs's tests of the orchestration tools, of a subtask's mode, and of what an input switches (Plan and
//! the orchestration tools). Against the stand-in for `agy acp`: never the real agy.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const agy = @import("agy.zig");
const mcp = @import("../visual/mcp.zig");
const orchestration_mod = @import("../system/orchestration.zig");
const OneKey = @import("../session/session_args.zig").OneKey;
const codex = @import("../codex/sessions_testing.zig");
const h = @import("agy_testing.zig");
const first = @import("agy_tests.zig");

const Setup = h.Setup;
const Value = h.Value;
const at = h.at;
const strAt = h.strAt;
const expectStrings = h.expectStrings;
const contains = h.contains;
const went = codex.went;
const wentWithout = codex.wentWithout;

const SERVER = "[{\"name\":\"gasho\",\"command\":\"/opt/gasho/current/gasho-daemon\",\"args\":[\"mcp\",\"--tools\",\"orchestration\"]," ++
    "\"env\":[{\"name\":\"GASHO_SCREEN_KEY\",\"value\":\"the-key\"},{\"name\":\"GASHO_SCREEN_SOCKET\",\"value\":\"/state/control.sock\"}]}]";

/// The sessions of `s` with a key for the tools that gasho-daemon answers.
fn keyed(s: *Setup, keys: *OneKey) void {
    s.keys = keys.keys();
    s.s = s.make();
}

fn modeOf(s: *Setup, id: []const u8) []const u8 {
    return s.conversation(id).mode;
}

fn newOf(s: *Setup, i: usize, path: []const []const u8) ?Value {
    var v = s.received("session/new")[i].get("params").?;
    for (path) |k| v = at(v, &.{k}) orelse return null;
    return v;
}

const RULE: []const []const u8 = &.{ "_meta", "antigravity", "systemPrompt", "append" };

fn aboutOf(s: *Setup, id: []const u8) Value {
    for ([_][]const u8{ "session/load", "session/resume" }) |method| {
        for (s.received(method)) |m| if (std.mem.eql(u8, strAt(m, &.{ "params", "sessionId" }), id)) return m;
    }
    @panic("not opened");
}

// 4rtofl/Gasho.Daemon#500
test "a conversation has the orchestration tools when its start asks and again when opened again" {
    var keys: OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const s = try Setup.create();
    defer s.destroy();
    keyed(s, &keys);
    const off = try s.launch();
    const on = (try s.tryStart(.{ .cwd = "", .options = .{ .orchestration = true } })).session_id;
    try h.expectJson(s.a(), "[]", newOf(s, 0, &.{"mcpServers"}));
    try testing.expectEqualStrings("worktree のルール", Value.asString(newOf(s, 0, RULE)).?);
    try h.expectJson(s.a(), SERVER, newOf(s, 1, &.{"mcpServers"}));
    try testing.expectEqualStrings("worktree のルール＋委譲", Value.asString(newOf(s, 1, RULE)).?);
    try testing.expectEqual(@as(?bool, true), s.s.orchestration(on));
    try testing.expectEqual(@as(?bool, null), s.s.orchestration(off));
    try expectStrings(&.{on}, keys.bound.items);

    // gasho-daemon starts again: the record keeps it, and the conversation is opened again with them.
    try s.s.hibernateIdle(0);
    try s.runs(0);
    s.s = s.make();
    try s.s.load();
    try testing.expectEqual(@as(?bool, true), s.s.orchestration(on));
    try testing.expectEqual(@as(?bool, null), s.s.orchestration(off));
    for ([_][]const u8{ on, off }) |id| {
        s.s.wake(id);
        try s.awake(id);
    }
    try h.expectJson(s.a(), SERVER, at(aboutOf(s, on), &.{ "params", "mcpServers" }));
    try h.expectJson(s.a(), "[]", at(aboutOf(s, off), &.{ "params", "mcpServers" }));
}

test "a subtask is put in the mode it is kept to when it starts and when it is opened again" {
    const s = try Setup.create();
    defer s.destroy();
    const kept: orchestration_mod.Subtask = .{ .access = .edit, .isolation = .worktree, .base = "c0ffee" };
    const started = try s.tryStart(.{ .cwd = "", .options = .{ .subtask = kept } });
    const id = started.session_id;
    try testing.expectEqualStrings("accept-edits", modeOf(s, id));
    try testing.expect(started.warning == null);
    try testing.expectEqual(orchestration_mod.Access.edit, s.s.access(id));

    // agy keeps the mode it was last in, a wider one; the record keeps the subtask's.
    _ = try s.send(id, "最初");
    try s.idle(id);
    try s.s.hibernateIdle(0);
    try s.runs(0);
    {
        s.stand.lock();
        defer s.stand.unlock();
        s.stand.world.conversations.get(id).?.mode = "auto";
    }
    try s.startAgain();
    const got = s.s.subtask(s.a(), id).?;
    try testing.expectEqual(kept.access, got.access);
    try testing.expectEqual(kept.isolation, got.isolation);
    try testing.expectEqualStrings(kept.base.?, got.base.?);
    try testing.expect(got.foreign == kept.foreign and got.elsewhere == kept.elsewhere and got.commander == kept.commander);
    s.s.wake(id);
    try s.awake(id);
    // Shown awake before the mode is set again (as in Rust): waited for, as this runs on several threads.
    try s.until(inMode, .{ id, "accept-edits" });
}

fn inMode(s: *Setup, id: []const u8, mode: []const u8) bool {
    return std.mem.eql(u8, modeOf(s, id), mode);
}

test "a subtask whose mode cannot be set works only in one that asks" {
    const s = try Setup.create();
    defer s.destroy();
    s.stand.world.refuse_auto = true;
    const started = try s.tryStart(.{ .cwd = "", .options = .{ .subtask = .{ .access = .auto, .isolation = .worktree } } });
    try testing.expectEqualStrings("default", modeOf(s, started.session_id));
    try testing.expect(contains(started.warning.?, "既定のモードのまま"));
}

// ---- what an input switches: Plan and the orchestration tools (4rtofl/Gasho.Daemon#585) ------------------------------

fn plan(on: bool) agy.AgySwitch {
    return .{ .plan = on };
}

fn orchestration(on: bool) agy.AgySwitch {
    return .{ .orchestration = on };
}

/// Which of `methods` the agent received, in the order it did.
fn order(s: *Setup, methods: []const []const u8) []const []const u8 {
    s.stand.lock();
    defer s.stand.unlock();
    var out: std.ArrayList([]const u8) = .empty;
    for (s.stand.world.received.items) |m| {
        const got = Value.asString(m.get("method")) orelse continue;
        for (methods) |x| if (std.mem.eql(u8, got, x)) out.append(s.a(), x) catch @panic("OOM");
    }
    return out.items;
}

fn expectEndsWith(s: *Setup, methods: []const []const u8, end: []const []const u8) !void {
    const got = order(s, methods);
    try testing.expect(got.len >= end.len);
    try expectStrings(end, got[got.len - end.len ..]);
}

/// Sends `text` with `sw`, all of which is switched, and waits until its turn has ended.
fn sent(s: *Setup, id: []const u8, text: []const u8, sw: agy.AgySwitch) !void {
    const n = s.received("session/prompt").len;
    try went(try s.input(id, .{ .text = text }, sw));
    try s.receives("session/prompt", n + 1);
    try s.idle(id);
}

/// The texts of the last prompt the agent was sent.
fn lastPrompt(s: *Setup) []const []const u8 {
    const all = s.received("session/prompt");
    var out: std.ArrayList([]const u8) = .empty;
    for (at(all[all.len - 1], &.{ "params", "prompt" }).?.array.items) |b| out.append(s.a(), strAt(b, &.{"text"})) catch @panic("OOM");
    return out.items;
}

/// The mode the agent has the session in, and whether Gasho shows it in Plan.
fn expectPlanning(s: *Setup, id: []const u8, mode: []const u8, shown: ?bool) !void {
    try testing.expectEqualStrings(mode, modeOf(s, id));
    try testing.expectEqual(shown, s.info(id).plan);
}

fn accessIs(s: *Setup, id: []const u8, access: orchestration_mod.Access) bool {
    return s.s.access(id) == access;
}

fn planIs(s: *Setup, id: []const u8, shown: ?bool) bool {
    return s.info(id).plan == shown;
}

const CONFIG_AND_PROMPT: []const []const u8 = &.{ "session/set_config_option", "session/prompt" };

test "an input puts a session in plan and back in the mode it was in" {
    for ([_]bool{ false, true }) |is_qwen| {
        const s = if (is_qwen) try Setup.qwen() else try Setup.create();
        defer s.destroy();
        const id = try s.launch();
        // The person's, chosen in the agent's own screen: not the one it was started in.
        s.stand.switchMode(id, "accept-edits");
        try s.until(accessIs, .{ id, orchestration_mod.Access.edit });
        try sent(s, id, "計画して", plan(true));
        try expectPlanning(s, id, "plan", true);
        try expectEndsWith(s, CONFIG_AND_PROMPT, CONFIG_AND_PROMPT);
        // It stays until it is switched back.
        try sent(s, id, "続けて", .{});
        try expectPlanning(s, id, "plan", true);
        try sent(s, id, "進めて", plan(false));
        try expectPlanning(s, id, "accept-edits", null);
    }
}

test "plan that the agent leaves or takes by itself shows and is left for the mode before it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try sent(s, id, "計画して", plan(true));
    s.stand.switchMode(id, "accept-edits");
    try s.until(planIs, .{ id, @as(?bool, null) });
    // Its mode alone is told, too.
    s.stand.tell(id, try json.parse(s.a(), "{\"sessionUpdate\":\"current_mode_update\",\"currentModeId\":\"plan\"}"));
    try s.until(planIs, .{ id, @as(?bool, true) });
    try sent(s, id, "進めて", plan(false));
    try expectPlanning(s, id, "accept-edits", null);
}

// agy opens a conversation again in its default mode.
test "a session in plan is put in it again after hibernating and a restart and left for the mode before it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try sent(s, id, "計画して", plan(true));
    try s.s.hibernateIdle(0);
    try s.runs(0);
    try testing.expectEqual(@as(?bool, true), s.info(id).plan);
    try s.startAgain();
    try testing.expectEqual(@as(?bool, true), s.info(id).plan);
    s.s.wake(id);
    try s.awake(id);
    try expectPlanning(s, id, "plan", true);
    try sent(s, id, "進めて", plan(false));
    try expectPlanning(s, id, "auto", null);
}

fn refuse(s: *Setup, mode: ?[]const u8) void {
    s.stand.lock();
    defer s.stand.unlock();
    s.stand.world.refuse = mode;
}

fn modesSet(s: *Setup) []const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (s.received("session/set_config_option")) |m| {
        if (std.mem.eql(u8, strAt(m, &.{ "params", "configId" }), "mode")) out.append(s.a(), strAt(m, &.{ "params", "value" })) catch @panic("OOM");
    }
    return out.items;
}

test "plan that cannot be switched is left with why and the text goes" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    refuse(s, "plan");
    var r = try s.input(id, .{ .text = "計画して" }, plan(true));
    try wentWithout(r, .plan, "not available");
    try s.receives("session/prompt", 1);
    try s.idle(id);
    try expectPlanning(s, id, "auto", null);

    _ = try s.send(id, "長く書いて");
    try s.busy(id);
    r = try s.input(id, .{ .text = "足して" }, plan(true));
    try wentWithout(r, .plan, "作業中");
    try s.idle(id);
    try testing.expectEqual(@as(usize, 3), s.received("session/prompt").len);
    try expectStrings(&.{ "auto", "plan" }, modesSet(s));

    // Out of Plan, too: it goes on planning, not in a mode nobody chose.
    refuse(s, null);
    try sent(s, id, "計画して", plan(true));
    s.stand.world.refuse_auto = true;
    r = try s.input(id, .{ .text = "進めて" }, plan(false));
    try wentWithout(r, .plan, "not available");
    try expectPlanning(s, id, "plan", true);
}

fn hasAnswer(s: *Setup, call: []const u8) bool {
    return s.answerTo(call) != null;
}

test "allowing the plan qwen code asks to go ahead with leaves plan" {
    const s = try Setup.qwen();
    defer s.destroy();
    const id = try s.launch();
    try sent(s, id, "計画して", plan(true));
    var params = try json.parse(s.a(),
        \\{"toolCall":{"toolCallId":"p1","status":"pending","title":"Would you like to proceed?","kind":"switch_mode",
        \\"content":[],"locations":[],"rawInput":{"plan":"1. 入口を直す"},"_meta":{"toolName":"exit_plan_mode"}},
        \\"options":[
        \\{"optionId":"restore_previous","name":"Yes, restore previous mode","kind":"allow_once"},
        \\{"optionId":"proceed_always","name":"Yes, and auto-accept edits","kind":"allow_always"},
        \\{"optionId":"proceed_once","name":"Yes, and manually approve edits","kind":"allow_once"},
        \\{"optionId":"cancel","name":"No, keep planning (esc)","kind":"reject_once"}]}
    );
    try json.put(s.a(), &params, "sessionId", .{ .string = id });
    s.stand.ask("p1", "session/request_permission", params);
    const permission = try s.waiting(id);
    // Not as Claude Code's plan, whose card asks for the mode to go on in and what to change: Qwen Code takes neither.
    const card = s.info(id).permission_requests.?[0];
    try testing.expect(card.plan == null and contains(card.input, "1. 入口を直す"));
    try testing.expect(s.answer(id, permission, .allow, null) == null);
    try s.until(hasAnswer, .{"p1"});
    try h.expectJson(s.a(), "{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"restore_previous\"}}", s.answerTo("p1"));
    s.stand.tell(id, try json.parse(s.a(), "{\"sessionUpdate\":\"current_mode_update\",\"currentModeId\":\"default\"}"));
    try s.until(planIs, .{ id, @as(?bool, null) });
}

/// What a session/load or session/resume gave the conversation: the words of its tools, and the rule.
fn expectOpenedWithThem(m: Value) !void {
    try testing.expectEqualStrings("orchestration", strAt(m, &.{ "params", "mcpServers", "0", "args", "2" }));
    try testing.expectEqualStrings(mcp.ORCHESTRATION_RULE_TEXT, strAt(m, &.{ "params", "_meta", "antigravity", "systemPrompt", "append" }));
}

test "a session started without the orchestration tools is opened again with them before the message that asks" {
    // One nothing was said in is loaded, not resumed.
    for ([_]struct { open: []const u8, used: bool }{
        .{ .open = "session/resume", .used = true },
        .{ .open = "session/load", .used = false },
    }) |c| {
        var keys: OneKey = .{ .gpa = testing.allocator };
        defer keys.deinit();
        const s = try Setup.create();
        defer s.destroy();
        keyed(s, &keys);
        const id = try s.launch();
        if (c.used) try sent(s, id, "一つめ", .{});
        try testing.expectEqual(@as(?bool, null), s.s.orchestration(id));
        try testing.expect(s.info(id).orchestration == null);
        try sent(s, id, "任せて", orchestration(true));
        try expectEndsWith(s, &.{ "session/new", c.open, "session/prompt" }, &.{ c.open, "session/prompt" });
        try expectOpenedWithThem(s.received(c.open)[0]);
        try testing.expectEqual(@as(?bool, true), s.s.orchestration(id));
        try testing.expectEqual(@as(?bool, true), s.info(id).orchestration);
        try testing.expectEqualStrings("auto", modeOf(s, id));
        try s.runs(1);
        try expectStrings(&.{"任せて"}, lastPrompt(s));

        // agy does not keep a rule it was given so: it is given again with the tools.
        try s.s.hibernateIdle(0);
        try s.runs(0);
        s.s = s.make();
        try s.s.load();
        try testing.expectEqual(@as(?bool, true), s.s.orchestration(id));
        s.s.wake(id);
        try s.awake(id);
        const resumed = s.received("session/resume");
        try expectOpenedWithThem(resumed[resumed.len - 1]);
        try testing.expectEqual(@as(?bool, true), s.info(id).orchestration);
    }
}

fn expectOff(s: *Setup, id: []const u8) !void {
    try testing.expectEqual(@as(?bool, false), s.s.orchestration(id));
    try testing.expect(s.info(id).orchestration == null);
}

test "orchestration switched off stays so over a restart and on again is told with the message" {
    var keys: OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const s = try Setup.create();
    defer s.destroy();
    keyed(s, &keys);
    const id = (try s.tryStart(.{ .cwd = "", .options = .{ .orchestration = true } })).session_id;
    try testing.expectEqual(@as(?bool, true), s.info(id).orchestration);
    // It has had them, and the rule, since its start.
    try sent(s, id, "一つめ", orchestration(true));
    try expectStrings(&.{"一つめ"}, lastPrompt(s));
    try sent(s, id, "二つめ", orchestration(false));
    try testing.expectEqual(@as(usize, 1), s.started());
    try expectOff(s, id);

    try s.s.hibernateIdle(0);
    try s.runs(0);
    s.s = s.make();
    try s.s.load();
    try expectOff(s, id);
    s.s.wake(id);
    try s.awake(id);
    try expectOff(s, id);

    try sent(s, id, "また任せて", orchestration(true));
    try testing.expectEqual(@as(?bool, true), s.s.orchestration(id));
    const told = lastPrompt(s);
    try testing.expectEqual(@as(usize, 2), told.len);
    try testing.expectEqualStrings("また任せて", told[0]);
    try testing.expect(!contains(told[1], mcp.ORCHESTRATION_RULE_TEXT));
    try sent(s, id, "続けて", .{});
    try expectStrings(&.{"続けて"}, lastPrompt(s));
    try expectStrings(&.{ "一つめ", "二つめ", "また任せて", "続けて" }, s.textsOf(id, .user));

    // Nothing is opened again to switch it off: also while agy works.
    _ = try s.send(id, "長く書いて");
    try s.busy(id);
    try went(try s.input(id, .{ .text = "足して" }, orchestration(false)));
    try expectOff(s, id);
}

fn waitingIs(s: *Setup, n: usize) bool {
    return s.s.waitingInputs() == n;
}

// The screen asks for them with each input until the session says it has them.
test "inputs sent while the session wakes open it once with the orchestration tools and the last switch stays" {
    for ([_]bool{ true, false }) |last| {
        var keys: OneKey = .{ .gpa = testing.allocator };
        defer keys.deinit();
        const s = try Setup.create();
        defer s.destroy();
        keyed(s, &keys);
        const id = try first.hibernated(s);
        const gate = s.hold("session/resume");
        s.s.wake(id);
        try s.receives("session/resume", 1);
        var one = try s.io.concurrent(first.Inputting.run, .{ s, id, "任せて", orchestration(true) });
        try s.until(waitingIs, .{@as(usize, 1)});
        var two = try s.io.concurrent(first.Inputting.run, .{ s, id, "続けて", orchestration(last) });
        try s.until(waitingIs, .{@as(usize, 2)});
        gate.notifyOne(s.io);
        try testing.expect(try one.await(s.io));
        try testing.expect(try two.await(s.io));
        try s.receives("session/prompt", 3);
        try s.idle(id);

        // As it was, which was under way, then with them.
        const opened = s.received("session/resume");
        try testing.expectEqual(@as(usize, 2), opened.len);
        try testing.expect(at(opened[0], &.{ "params", "mcpServers", "0" }) == null);
        try testing.expectEqualStrings("orchestration", strAt(opened[1], &.{ "params", "mcpServers", "0", "args", "2" }));
        try testing.expectEqual(@as(?bool, last), s.s.orchestration(id));
        try testing.expectEqual(if (last) @as(?bool, true) else null, s.info(id).orchestration);
    }
}

fn refuseOpen(s: *Setup, times: usize) void {
    s.stand.lock();
    defer s.stand.unlock();
    s.stand.world.refuse_open = times;
}

fn refusedAll(s: *Setup) bool {
    s.stand.lock();
    defer s.stand.unlock();
    return s.stand.world.refuse_open == 0;
}

fn saysWhy(s: *Setup, id: []const u8) bool {
    return s.info(id).resume_error != null;
}

test "a session that cannot be opened with the orchestration tools goes on without them" {
    var keys: OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const s = try Setup.create();
    defer s.destroy();
    keyed(s, &keys);
    const id = try s.launch();
    // agy would have to be ended.
    _ = try s.send(id, "長く書いて");
    try s.busy(id);
    var r = try s.input(id, .{ .text = "足して" }, orchestration(true));
    try wentWithout(r, .orchestration, "作業中");
    try s.idle(id);
    try testing.expectEqual(@as(usize, 2), s.received("session/prompt").len);
    try testing.expectEqual(@as(usize, 1), s.started());

    refuseOpen(s, 1);
    r = try s.input(id, .{ .text = "任せて" }, orchestration(true));
    try wentWithout(r, .orchestration, "cannot start the MCP server");
    try s.receives("session/prompt", 3);
    try s.idle(id);
    try testing.expectEqual(@as(?bool, null), s.s.orchestration(id));
    try testing.expect(s.info(id).orchestration == null);
    try testing.expectEqualStrings("auto", modeOf(s, id));

    // Not even without them: the message waits, and the session says why.
    refuseOpen(s, 3);
    r = try s.input(id, .{ .text = "もう一度" }, orchestration(true));
    try wentWithout(r, .orchestration, "cannot start the MCP server");
    try testing.expectEqual(@as(?bool, true), r.queued);
    try s.until(refusedAll, .{});
    try s.until(saysWhy, .{id});
    try testing.expectEqual(@as(usize, 3), s.received("session/prompt").len);
    s.s.wake(id);
    try s.receives("session/prompt", 4);
    try expectStrings(&.{"もう一度"}, lastPrompt(s));
    try testing.expectEqual(@as(?bool, null), s.s.orchestration(id));
}
