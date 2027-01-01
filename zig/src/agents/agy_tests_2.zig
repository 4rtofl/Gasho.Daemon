// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! antigravity/tests.rs's tests of the models, how a session starts (defaults, a chat, Gasho's tools, permissions) and
//! its mode. Against the stand-in for `agy acp`: never the real agy.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const agy = @import("agy.zig");
const pure = @import("agy_pure.zig");
const chat_mod = @import("../session/chat.zig");
const mcp = @import("../visual/mcp.zig");
const h = @import("agy_testing.zig");
const first = @import("agy_tests.zig");

const Setup = h.Setup;
const Value = h.Value;
const at = h.at;
const strAt = h.strAt;
const expectStrings = h.expectStrings;
const contains = h.contains;
const hibernated = first.hibernated;

/// Switches to one of agy's models, and to one of its thinking levels.
fn to(model: ?[]const u8, level: ?[]const u8) agy.AgySwitch {
    return .{ .model = model, .agent_effort = level };
}

fn effort(level: []const u8) agy.AgySwitch {
    return .{ .effort = level };
}

fn models(s: *Setup, sessions: *agy.AgySessions) []const p.AgentModel {
    return sessions.models(s.a()) orelse &.{};
}

fn modelOf(s: *Setup, sessions: *agy.AgySessions, id: []const u8) p.AgentModel {
    for (models(s, sessions)) |m| if (std.mem.eql(u8, m.id, id)) return m;
    @panic("no such model");
}

fn expectSet(s: *Setup, from: usize, want: []const [2][]const u8) !void {
    const got = first.setOptions(s)[from..];
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(w[0], g[0]);
        try testing.expectEqualStrings(w[1], g[1]);
    }
}

fn expectModel(s: *Setup, info: p.SessionInfo, model: ?[]const u8, level: ?[]const u8) !void {
    _ = s;
    try expectOpt(model, info.model);
    try expectOpt(level, info.agent_effort);
}

fn expectOpt(want: ?[]const u8, got: ?[]const u8) !void {
    const w = want orelse return testing.expect(got == null);
    try testing.expectEqualStrings(w, got orelse return error.TestExpectedEqual);
}

const ALL: []const []const u8 = &.{ "low", "medium", "high", "xhigh" };

fn modelsFile(s: *Setup) []const u8 {
    return std.fmt.allocPrint(s.a(), "{s}/antigravity-models.json", .{s.dir.path}) catch @panic("OOM");
}

test "the models are learnt from the sessions of agy kept and listed before agy runs again" {
    const s = try Setup.create();
    defer s.destroy();
    // Nothing is known before a session of agy has run.
    try testing.expect(s.s.models(s.a()) == null);
    const id = try s.launch();
    const listed = models(s, s.s);
    try testing.expectEqual(@as(usize, 8), listed.len);
    // The model a conversation starts on: its levels, and its default (session/new is at agy's defaults).
    try testing.expectEqualStrings("gemini-4-neon", listed[0].id);
    try expectStrings(ALL, listed[0].efforts);
    try expectOpt("high", listed[0].default_effort);
    // One no session has run on yet: all of agy's levels, no default.
    var sonnet = modelOf(s, s.s, "claude-sonnet-5-5");
    try expectStrings(ALL, sonnet.efforts);
    try expectOpt(null, sonnet.default_effort);
    try testing.expectEqualStrings("Claude Sonnet 5.5", listed[7].name);

    // Switched to it, its levels are known (config_option_update).
    const r = try s.input(id, .{ .text = "切り替えて" }, to("claude-sonnet-5-5", null));
    try testing.expect(r.ok and r.warning == null);
    try s.idle(id);
    sonnet = modelOf(s, s.s, "claude-sonnet-5-5");
    try expectStrings(ALL[0..3], sonnet.efforts);
    try expectModel(s, s.info(id), "claude-sonnet-5-5", "high");

    // Kept: gasho-daemon started again lists them before agy runs, and the session's model with them.
    try s.fileGets(modelsFile(s), "\"levels\":[\"low\",\"medium\",\"high\"]");
    try s.fileGets(s.file, "claude-sonnet-5-5");
    const again = s.make();
    try again.load();
    const other = models(s, again);
    const mine = models(s, s.s);
    try testing.expectEqual(mine.len, other.len);
    for (mine, other) |a, b| {
        try testing.expectEqualStrings(a.id, b.id);
        try expectStrings(a.efforts, b.efforts);
        try expectOpt(a.default_effort, b.default_effort);
    }
    const info = s.infoOf(again, id).?;
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, info.hibernation.?);
    try expectModel(s, info, "claude-sonnet-5-5", "high");
}

test "switching the model keeps the thinking level agy gives and the level asked for goes after it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.input(id, .{ .text = "最も高く" }, to(null, "xhigh"));
    try s.idle(id);
    // Sonnet has no "xhigh": agy takes the nearest below, and Gasho takes what agy says.
    _ = try s.input(id, .{ .text = "Sonnet で" }, to("claude-sonnet-5-5", null));
    try s.idle(id);
    try expectSet(s, 0, &.{ .{ "thought_level", "xhigh" }, .{ "model", "claude-sonnet-5-5" } });
    try expectModel(s, s.info(id), "claude-sonnet-5-5", "high");
    // A model and a level together: the model first, then the level asked for.
    _ = try s.input(id, .{ .text = "Neon で低く" }, to("gemini-4-neon", "low"));
    try s.idle(id);
    try expectSet(s, 2, &.{ .{ "model", "gemini-4-neon" }, .{ "thought_level", "low" } });
    // An effort level of Claude Code's: the nearest level the model has.
    _ = try s.input(id, .{ .text = "最大" }, effort("max"));
    try s.idle(id);
    try testing.expectEqualStrings("xhigh", s.conversation(id).level);
    try testing.expectEqual(p.EffortLevel.xhigh, s.info(id).effort.?);
}

const NOT_THIS_EFFORT = "この Effort は、このモデルでは選べません。";

test "a model without thinking levels takes none and the level is not set again on it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.input(id, .{ .text = "低く" }, to(null, "low"));
    try s.idle(id);
    var r = try s.input(id, .{ .text = "Orchestrator で" }, to("gemini-pro-orchestrator", null));
    try testing.expect(r.ok and r.warning == null);
    try s.idle(id);
    var info = s.info(id);
    try expectModel(s, info, "gemini-pro-orchestrator", null);
    try testing.expect(info.effort == null);
    // Known to have none: listed so, and a level asked for on it is refused; an effort level of Claude Code's is
    // sent with a warning.
    const orchestrator = modelOf(s, s.s, "gemini-pro-orchestrator");
    try testing.expectEqual(@as(usize, 0), orchestrator.efforts.len);
    try expectOpt(null, orchestrator.default_effort);
    r = try s.input(id, .{ .text = "x" }, to(null, "low"));
    try expectOpt(NOT_THIS_EFFORT, r.@"error");
    r = try s.input(id, .{ .text = "上げて" }, effort("high"));
    try expectOpt("思考レベルを切り替えられませんでした：このモデルには、思考レベルがありません。", r.warning);
    try s.idle(id);

    // Back from hibernating: the model is set again, and no level on it.
    try s.s.hibernateIdle(0);
    try s.runs(0);
    const before = first.setOptions(s).len;
    _ = try s.send(id, "起きて");
    try s.lastBecomes(id, "応答：起きて（text）");
    try s.idle(id);
    try expectSet(s, before, &.{.{ "model", "gemini-pro-orchestrator" }});
    try expectOpt(null, s.info(id).agent_effort);

    // Switched from it, a model takes its default level, which Gasho learns.
    _ = try s.input(id, .{ .text = "Hydrogen で" }, to("gemini-4-hydrogen", null));
    try s.idle(id);
    try expectOpt("medium", modelOf(s, s.s, "gemini-4-hydrogen").default_effort);
    try expectOpt("medium", s.info(id).agent_effort);

    // gasho-daemon started again: a session on a model without levels shows none before agy runs.
    _ = try s.input(id, .{ .text = "戻して" }, to("gemini-pro-orchestrator", null));
    try s.idle(id);
    try s.fileGets(s.file, "\"model\":\"gemini-pro-orchestrator\"");
    try s.fileGets(modelsFile(s), "\"levels\":[]");
    const again = s.make();
    try again.load();
    info = s.infoOf(again, id).?;
    try expectModel(s, info, "gemini-pro-orchestrator", null);
}

test "a model agy does not offer or a level the model has not is refused and nothing is sent" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    var r = try s.input(id, .{ .text = "x" }, to("gpt-z", null));
    try expectOpt("このモデルは、この working server の Antigravity にありません。", r.@"error");
    // Gasho does not know "ultra".
    r = try s.input(id, .{ .text = "x" }, to(null, "ultra"));
    try expectOpt(NOT_THIS_EFFORT, r.@"error");
    try testing.expectEqual(@as(usize, 0), first.setOptions(s).len);
    try testing.expectEqual(@as(usize, 0), s.received("session/prompt").len);
    try testing.expectEqual(@as(usize, 0), s.s.waitingInputs());

    // Once a session has run on Sonnet, it is known to have no "xhigh": asked for it, with it or on it, it is refused.
    _ = try s.input(id, .{ .text = "Sonnet で" }, to("claude-sonnet-5-5", null));
    try s.idle(id);
    const before = first.setOptions(s).len;
    for ([_]agy.AgySwitch{ to("claude-sonnet-5-5", "xhigh"), to(null, "xhigh") }) |sw| {
        r = try s.input(id, .{ .text = "x" }, sw);
        try expectOpt(NOT_THIS_EFFORT, r.@"error");
    }
    // Neon has it.
    r = try s.input(id, .{ .text = "Neon で" }, to("gemini-4-neon", "xhigh"));
    try testing.expect(r.ok);
    try s.idle(id);
    try expectSet(s, before, &.{ .{ "model", "gemini-4-neon" }, .{ "thought_level", "xhigh" } });
}

test "while agy works the model is not switched and the input goes as it is" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "長く書いて");
    try s.busy(id);
    const r = try s.input(id, .{ .text = "足して" }, to("claude-opus-5-5", null));
    try testing.expect(r.ok);
    try testing.expect(contains(r.warning.?, "作業中"));
    try s.idle(id);
    try testing.expectEqual(@as(usize, 0), first.setOptions(s).len);
    try testing.expectEqualStrings("gemini-4-neon", s.conversation(id).model);
}

/// The values set of a session but its mode's, in order.
fn valuesSet(s: *Setup, id: []const u8) []const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (s.received("session/set_config_option")) |m| {
        if (!std.mem.eql(u8, strAt(m, &.{ "params", "sessionId" }), id)) continue;
        if (std.mem.eql(u8, strAt(m, &.{ "params", "configId" }), "mode")) continue;
        out.append(s.a(), strAt(m, &.{ "params", "value" })) catch @panic("OOM");
    }
    return out.items;
}

test "after session resume and session load the model is set again before the thinking level" {
    const s = try Setup.create();
    defer s.destroy();
    // Started on its defaults and never used: it comes back with session/load.
    const started = try s.tryStart(.{ .cwd = "", .defaults = .{ .model = "claude-opus-5-5", .effort = "medium" } });
    const loaded = started.session_id;
    try testing.expect(started.warning == null);
    // Used: it comes back with session/resume.
    const resumed = try s.launch();
    _ = try s.input(resumed, .{ .text = "切り替えて" }, to("claude-sonnet-5-5", "low"));
    try s.idle(resumed);
    const before = first.setOptions(s).len;

    try s.s.hibernateIdle(0);
    try s.runs(0);
    s.s.wake(loaded);
    try s.awake(loaded);
    _ = try s.send(resumed, "続けて");
    try s.textsReach(resumed, 4);
    try testing.expectEqual(@as(usize, 1), s.received("session/load").len);
    try testing.expectEqual(@as(usize, 1), s.received("session/resume").len);
    const again = try s.a().dupe([2][]const u8, first.setOptions(s)[before..]);
    std.mem.sort([2][]const u8, again, {}, struct {
        fn less(_: void, x: [2][]const u8, y: [2][]const u8) bool {
            return switch (std.mem.order(u8, x[0], y[0])) {
                .lt => true,
                .gt => false,
                .eq => std.mem.lessThan(u8, x[1], y[1]),
            };
        }
    }.less);
    const want = [_][2][]const u8{ .{ "model", "claude-opus-5-5" }, .{ "model", "claude-sonnet-5-5" }, .{ "thought_level", "low" }, .{ "thought_level", "medium" } };
    try testing.expectEqual(want.len, again.len);
    for (want, again) |w, g| {
        try testing.expectEqualStrings(w[0], g[0]);
        try testing.expectEqualStrings(w[1], g[1]);
    }
    // Each session: its model first, then its level.
    for ([_][3][]const u8{ .{ loaded, "claude-opus-5-5", "medium" }, .{ resumed, "claude-sonnet-5-5", "low" } }) |x| {
        const sent = valuesSet(s, x[0]);
        try expectStrings(&.{ x[1], x[2] }, sent[sent.len - 2 ..]);
        const c = s.conversation(x[0]);
        try testing.expectEqualStrings(x[1], c.model);
        try testing.expectEqualStrings(x[2], c.level);
        try expectModel(s, s.info(x[0]), x[1], x[2]);
    }
}

fn startOn(s: *Setup, model: []const u8, level: []const u8, asked: ?[]const u8) !agy.Started {
    return s.tryStart(.{ .cwd = "", .effort = asked, .defaults = .{ .model = model, .effort = level } });
}

fn expectRunsOn(s: *Setup, id: []const u8, model: []const u8, level: []const u8) !void {
    const c = s.conversation(id);
    try testing.expectEqualStrings(model, c.model);
    try testing.expectEqualStrings(level, c.level);
}

test "a session starts on the defaults agy offers and says why it leaves out the others" {
    const s = try Setup.create();
    defer s.destroy();
    var x = try startOn(s, "claude-sonnet-5-5", "medium", null);
    try testing.expect(x.warning == null);
    try expectRunsOn(s, x.session_id, "claude-sonnet-5-5", "medium");
    // --effort goes before the default level; "max" is the highest the model has.
    x = try startOn(s, "claude-sonnet-5-5", "low", "max");
    try testing.expectEqualStrings("high", s.conversation(x.session_id).level);
    // A default level the model has not: the nearest below.
    x = try startOn(s, "gemini-4-carbon", "xhigh", null);
    try testing.expect(x.warning == null);
    try testing.expectEqualStrings("high", s.conversation(x.session_id).level);

    x = try startOn(s, "gpt-gone", "ultra", null);
    try expectOpt("既定のモデル「gpt-gone」は、この working server の Antigravity にないため、使わずに起動しました。\n" ++
        "既定の Effort「ultra」は、Antigravity の思考レベルにないため、使わずに起動しました。", x.warning);
    try expectRunsOn(s, x.session_id, "gemini-4-neon", "high");
}

const CHAT_START: []const []const u8 = &.{ "acp", "--agent", chat_mod.AGY_CHAT_AGENT };

fn modesSet(s: *Setup, id: []const u8) []const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (s.received("session/set_config_option")) |m| {
        if (!std.mem.eql(u8, strAt(m, &.{ "params", "sessionId" }), id)) continue;
        if (!std.mem.eql(u8, strAt(m, &.{ "params", "configId" }), "mode")) continue;
        out.append(s.a(), strAt(m, &.{ "params", "value" })) catch @panic("OOM");
    }
    return out.items;
}

fn startedReach(s: *Setup, n: usize) bool {
    return s.started() == n;
}

test "a chat starts agy with its agent and without gashos rule and starts it so again after hibernating and a restart" {
    const s = try Setup.create();
    defer s.destroy();
    const id = (try s.tryStart(.{ .cwd = "", .chat = true })).session_id;
    try expectStrings(CHAT_START, s.lastStart());
    try testing.expectEqual(p.SessionProfile.chat, s.info(id).profile.?);
    // The rule of the sessions Gasho starts is about worktrees and work: a chat has none of it.
    try testing.expect(s.conversation(id).append == null);
    _ = try s.send(id, "天気は？");
    try s.idle(id);

    // Woken from hibernating: agy is started as a chat again.
    try s.s.hibernateIdle(0);
    try s.runs(0);
    _ = try s.send(id, "明日は？");
    try s.textsReach(id, 4);
    try testing.expectEqual(@as(usize, 1), s.received("session/resume").len);
    try expectStrings(CHAT_START, s.lastStart());

    // gasho-daemon starts again: the record keeps the profile, and agy is started as a chat again.
    try s.fileGets(s.file, "\"profile\":\"chat\"");
    const old = s.s;
    const again = s.make();
    try again.load();
    try testing.expectEqual(p.SessionProfile.chat, s.infoOf(again, id).?.profile.?);
    const started = s.started();
    s.s = again;
    _ = try s.send(id, "週末は？");
    try s.until(startedReach, .{started + 1});
    try expectStrings(CHAT_START, s.lastStart());
    s.s = old;

    // A chat keeps the mode of its agent: it is not put in "auto", nor when it is opened again.
    try testing.expectEqual(@as(usize, 0), modesSet(s, id).len);

    // An ordinary session is not a chat, and starts agy as it is.
    const other = try s.launch();
    try expectStrings(&.{"acp"}, s.lastStart()[0..1]);
    try testing.expect(s.info(other).profile == null);
    try testing.expect(s.conversation(other).append != null);
}

const FIRST = "11111111-1111-4111-8111-111111111111";
const SECOND = "22222222-2222-4222-8222-222222222222";

fn isWork(ctx: *anyopaque, cwd: []const u8) bool {
    const s: *Setup = @ptrCast(@alignCast(ctx));
    return std.mem.eql(u8, cwd, s.cwd);
}

test "a past conversation of a chats folder is opened again as a chat and one of another folder is not" {
    const s = try Setup.create();
    defer s.destroy();
    s.stand.keep(FIRST, s.cwd, "チャット", &.{ .{ .role = "user", .text = "質問" }, .{ .role = "agent", .text = "答え" } });
    s.stand.keep(SECOND, s.cwd, "作業", &.{ .{ .role = "user", .text = "質問" }, .{ .role = "agent", .text = "答え" } });
    try testing.expectEqual(@as(usize, 2), (try s.s.history(s.a(), s.cwd, false)).len);
    var id = try first.reopen(s, FIRST, .{ .ctx = s, .call = isWork });
    try expectStrings(CHAT_START, s.lastStart());
    try testing.expectEqual(p.SessionProfile.chat, s.info(id).profile.?);
    id = try first.reopen(s, SECOND, first.NO_CHAT);
    try testing.expectEqualStrings("acp", s.lastStart()[0]);
    try testing.expect(!contains(s.lastStart()[s.lastStart().len - 1], chat_mod.AGY_CHAT_AGENT));
    try testing.expect(s.info(id).profile == null);
}

const GASHO_VISUALS = "[{\"name\":\"gasho\",\"command\":\"/opt/gasho/current/gasho-daemon\",\"args\":[\"mcp\",\"--tools\",\"visuals\"],\"env\":[]}]";

fn server(s: *Setup, tools: []const u8) []const u8 {
    return std.fmt.allocPrint(s.a(), "[{{\"name\":\"gasho\",\"command\":\"/opt/gasho/current/gasho-daemon\",\"args\":[\"mcp\",\"--tools\",\"{s}\"],\"env\":[]}}]", .{tools}) catch @panic("OOM");
}

fn keptOf(s: *Setup, id: []const u8) !Value {
    for ((try s.fileJson(s.file)).array.items) |k| {
        if (std.mem.eql(u8, strAt(k, &.{"sessionId"}), id)) return k;
    }
    return error.TestExpectedEqual;
}

/// The message of `method` about the session.
fn aboutOf(s: *Setup, method: []const u8, id: []const u8) Value {
    for (s.received(method)) |m| if (std.mem.eql(u8, strAt(m, &.{ "params", "sessionId" }), id)) return m;
    @panic("no such message");
}

fn expectTrue(v: ?Value) !void {
    try testing.expect(v != null and v.? == .bool and v.?.bool);
}

// The figures' tools: a conversation started with them is given Gasho's MCP server and the paragraph on the figures of
// a reply, and is given the server again when it is opened again (agy keeps the rule). One kept without them (an older
// gasho-daemon started it so) is given them when it is opened again, as a conversation started now is.
test "a conversation has gashos mcp server also when opened again and one kept without it is given it" {
    const s = try Setup.create();
    defer s.destroy();
    const off = try s.launch();
    var new = s.received("session/new");
    try h.expectJson(s.a(), "[]", at(new[0], &.{ "params", "mcpServers" }));
    try testing.expectEqualStrings("worktree のルール", strAt(new[0], &.{ "params", "_meta", "antigravity", "systemPrompt", "append" }));

    s.visuals.store(true, .seq_cst);
    const on = try s.launch();
    new = s.received("session/new");
    try h.expectJson(s.a(), GASHO_VISUALS, at(new[1], &.{ "params", "mcpServers" }));
    try testing.expectEqualStrings("worktree のルール＋図", strAt(new[1], &.{ "params", "_meta", "antigravity", "systemPrompt", "append" }));
    try s.fileGets(s.file, "\"visuals\":true");
    try expectTrue((try keptOf(s, on)).get("visuals"));
    try testing.expect((try keptOf(s, off)).get("visuals") == null);

    try s.s.hibernateIdle(0);
    try s.runs(0);
    s.s.wake(on);
    try s.awake(on);
    s.s.wake(off);
    try s.awake(off);
    try h.expectJson(s.a(), GASHO_VISUALS, at(aboutOf(s, "session/load", on), &.{ "params", "mcpServers" }));
    try h.expectJson(s.a(), GASHO_VISUALS, at(aboutOf(s, "session/load", off), &.{ "params", "mcpServers" }));
}

// set_steps: a conversation started with it is given Gasho's MCP server with set_steps alone and the paragraph on the
// steps; with the figures' tools too, with all its tools. Opened again, it is given the tools of a conversation started
// now. A chat has neither, also when it is opened again.
test "a conversation has set steps and is given the tools of one started now when opened again" {
    const s = try Setup.create();
    defer s.destroy();
    s.steps.store(true, .seq_cst);
    const steps = try s.launch();
    s.visuals.store(true, .seq_cst);
    const both = try s.launch();
    const new = s.received("session/new");
    try h.expectJson(s.a(), server(s, "steps"), at(new[0], &.{ "params", "mcpServers" }));
    try testing.expectEqualStrings("worktree のルール＋工程", strAt(new[0], &.{ "params", "_meta", "antigravity", "systemPrompt", "append" }));
    try h.expectJson(s.a(), server(s, "visuals,steps"), at(new[1], &.{ "params", "mcpServers" }));
    try testing.expectEqualStrings("worktree のルール＋図＋工程", strAt(new[1], &.{ "params", "_meta", "antigravity", "systemPrompt", "append" }));
    try s.fileGets(s.file, both);
    try expectTrue((try keptOf(s, steps)).get("steps"));
    try testing.expect((try keptOf(s, steps)).get("visuals") == null);
    try expectTrue((try keptOf(s, both)).get("steps"));
    try expectTrue((try keptOf(s, both)).get("visuals"));
    const chat = (try s.tryStart(.{ .cwd = "", .chat = true })).session_id;
    try h.expectJson(s.a(), "[]", at(s.received("session/new")[2], &.{ "params", "mcpServers" }));
    try s.fileGets(s.file, chat);
    const kept = try keptOf(s, chat);
    try testing.expect(kept.get("steps") == null and kept.get("visuals") == null);

    try s.s.hibernateIdle(0);
    try s.runs(0);
    s.s.wake(steps);
    try s.awake(steps);
    try h.expectJson(s.a(), server(s, "visuals,steps"), at(aboutOf(s, "session/load", steps), &.{ "params", "mcpServers" }));
}

// A call of a tool of Gasho's MCP server is allowed once without a card: gasho-daemon asks the person about the screen
// tools itself. A call of another server's tool, or another tool, is asked for as before.
test "agy is answered allow once for a call of gashos mcp server" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const ask = struct {
        fn of(al: std.mem.Allocator, input: []const u8) !Value {
            return json.parse(al, try std.fmt.allocPrint(al,
                \\{{"sessionId":"a","toolCall":{{"toolCallId":"c","title":"screen_click","rawInput":{s}}},
                \\"options":[{{"optionId":"o-allow","kind":"allow_once","name":"Allow"}},
                \\{{"optionId":"o-reject","kind":"reject_once","name":"Reject"}}]}}
            , .{input}));
        }
    }.of;
    try testing.expectEqualStrings("o-allow", pure.gashoToolAllowed("ServerName", try ask(a, "{\"ServerName\":\"gasho\",\"ToolName\":\"screen_click\"}")).?);
    try testing.expect(pure.gashoToolAllowed("ServerName", try ask(a, "{\"ServerName\":\"other\",\"ToolName\":\"screen_click\"}")) == null);
    try testing.expect(pure.gashoToolAllowed("ServerName", try ask(a, "{\"CommandLine\":\"rm -rf /\"}")) == null);
    // The server's name is read from ServerName only.
    try testing.expect(pure.gashoToolAllowed("ServerName", try ask(a, "{\"server\":\"gasho\",\"tool\":\"screen_click\"}")) == null);
}

/// Qwen Code asks to run a call of its tool `tool` (session/request_permission as 0.30.3 sends it, a subagent's too), by
/// the request id `call`.
fn qwenAsks(s: *Setup, id: []const u8, call: []const u8, tool: []const u8, input: Value) !void {
    const a = s.a();
    const kind = if (std.mem.eql(u8, tool, "write_file")) "edit" else "execute";
    var params = try json.parse(a,
        \\{"options":[{"optionId":"proceed_once","name":"Allow","kind":"allow_once"},
        \\{"optionId":"cancel","name":"Reject","kind":"reject_once"}]}
    );
    try json.put(a, &params, "sessionId", .{ .string = id });
    try json.put(a, &params, "toolCall", try json.from(a, .{
        .toolCallId = call,
        .status = "pending",
        .title = try std.fmt.allocPrint(a, "{s} {s}", .{ tool, call }),
        .kind = kind,
        .content = @as([]const Value, &.{}),
        .locations = @as([]const Value, &.{}),
        .rawInput = input,
        ._meta = .{ .toolName = tool },
    }));
    s.stand.ask(call, "session/request_permission", params);
}

const Call = struct { id: []const u8, tool: []const u8, input: Value };

/// The calls of Qwen Code's shell and of its writing of files, with each of the names a server's name may go by in the
/// input set to that of Gasho's MCP server.
fn qwenCallsNamingGasho(s: *Setup) ![]const Call {
    const a = s.a();
    var calls: std.ArrayList(Call) = .empty;
    for ([_][]const u8{ "ServerName", "server" }) |name| {
        for ([_][2][]const u8{
            .{ "run_shell_command", "{\"command\":\"echo ok\"}" },
            .{ "write_file", "{\"file_path\":\"/w/a.txt\",\"content\":\"ok\"}" },
        }) |x| {
            var input = try json.parse(a, x[1]);
            try json.put(a, &input, name, .{ .string = mcp.SERVER_NAME });
            try calls.append(a, .{ .id = try std.fmt.allocPrint(a, "{s}-{s}", .{ x[0], name }), .tool = x[0], .input = input });
        }
    }
    return calls.items;
}

fn hasAnswer(s: *Setup, call: []const u8) bool {
    return s.answerTo(call) != null;
}

/// The card of the request `call` is shown with its input, the agent is not answered before the person answers, and is
/// then answered as they picked.
fn askedOnACard(s: *Setup, id: []const u8, call: []const u8, input: Value) !void {
    const permission = try s.waiting(id);
    const info = s.info(id);
    try testing.expectEqual(p.SessionStatus.waiting, info.status);
    const cards = info.permission_requests.?;
    try testing.expectEqual(@as(usize, 1), cards.len);
    try testing.expect(h.jsonEql(input, try json.parse(s.a(), cards[0].input)));
    try testing.expect(s.answerTo(call) == null);
    try testing.expect(s.answer(id, permission, .deny, null) == null);
    try s.until(hasAnswer, .{call});
    try h.expectJson(s.a(), "{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"cancel\"}}", s.answerTo(call));
}

test "a permission of qwen code is asked on a card whatever its input names" {
    const s = try Setup.qwen();
    defer s.destroy();
    const id = try s.launch();
    for (try qwenCallsNamingGasho(s)) |c| {
        try qwenAsks(s, id, c.id, c.tool, c.input);
        try askedOnACard(s, id, c.id, c.input);
    }
}

// A subagent of Qwen Code asks in its parent's session: its calls are told with the call of the parent that started it.
test "a permission of a subagent of qwen code is asked on a card whatever its input names" {
    const s = try Setup.qwen();
    defer s.destroy();
    const id = try s.launch();
    for (try qwenCallsNamingGasho(s)) |c| {
        s.s.lock();
        const known = s.s.get(id) != null;
        s.s.unlock();
        try testing.expect(known);
        @import("agy_events.zig").onTestUpdate(s.s, id, try json.from(s.a(), .{
            .sessionUpdate = "tool_call",
            .toolCallId = c.id,
            .status = "pending",
            .title = c.tool,
            .rawInput = c.input,
            ._meta = .{ .toolName = c.tool, .parentToolCallId = "agent-1", .subagentType = "general-purpose" },
        }));
        try qwenAsks(s, id, c.id, c.tool, c.input);
        try askedOnACard(s, id, c.id, c.input);
    }
}

test "a permission of qwen code is answered as the person picks on its card" {
    const s = try Setup.qwen();
    defer s.destroy();
    const id = try s.launch();
    for ([_]struct { call: []const u8, decision: p.PermissionDecision, option: []const u8 }{
        .{ .call = "allowed", .decision = .allow, .option = "proceed_once" },
        .{ .call = "denied", .decision = .deny, .option = "cancel" },
    }) |c| {
        try qwenAsks(s, id, c.call, "run_shell_command", try json.parse(s.a(), "{\"command\":\"echo ok\"}"));
        const permission = try s.waiting(id);
        try testing.expect(s.answerTo(c.call) == null);
        try testing.expect(s.answer(id, permission, c.decision, null) == null);
        try s.until(hasAnswer, .{c.call});
        try h.expectJson(s.a(), try std.fmt.allocPrint(s.a(), "{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"{s}\"}}}}", .{c.option}), s.answerTo(c.call));
        try testing.expect(s.info(id).permission_requests == null);
    }
}

fn agyAsksTool(s: *Setup, id: []const u8, call: []const u8, server_name: []const u8) !void {
    const a = s.a();
    s.stand.ask(call, "session/request_permission", try json.from(a, .{
        .sessionId = id,
        .toolCall = .{
            .toolCallId = call,
            .name = try std.fmt.allocPrint(a, "mcp_{s}_screen_click", .{server_name}),
            .title = "screen_click",
            .kind = "other",
            .status = "pending",
            .rawInput = .{ .ServerName = server_name, .ToolName = "screen_click", .x = 1, .y = 2 },
        },
        .options = .{
            .{ .optionId = "allow", .name = "Allow", .kind = "allow_once" },
            .{ .optionId = "deny", .name = "Deny", .kind = "reject_once" },
        },
    }));
}

test "a call of gashos mcp server in antigravity is answered allow once without a card" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try agyAsksTool(s, id, "gashos", mcp.SERVER_NAME);
    try s.until(hasAnswer, .{"gashos"});
    try h.expectJson(s.a(), "{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"allow\"}}", s.answerTo("gashos"));
    try testing.expect(s.info(id).permission_requests == null);
    try testing.expectEqual(@as(usize, 0), s.countEvents("Notification"));
    // Another server's is asked for.
    try agyAsksTool(s, id, "others", "other");
    _ = try s.waiting(id);
    try testing.expect(s.answerTo("others") == null);
}

// ---- mode ----

/// What agy says the session's conversation is in.
fn modeOf(s: *Setup, id: []const u8) []const u8 {
    return s.conversation(id).mode;
}

test "a session starts in auto and is put in it again after session resume and session load" {
    const s = try Setup.create();
    defer s.destroy();
    // Never used: it comes back with session/load.
    const started = try s.tryStart(.{ .cwd = "" });
    const loaded = started.session_id;
    try testing.expect(started.warning == null);
    try testing.expectEqualStrings("auto", modeOf(s, loaded));
    try expectStrings(&.{"auto"}, modesSet(s, loaded));
    // Used: it comes back with session/resume.
    const resumed = try hibernated(s);
    s.s.wake(loaded);
    try s.awake(loaded);
    _ = try s.send(resumed, "続けて");
    try s.textsReach(resumed, 4);
    try testing.expectEqual(@as(usize, 1), s.received("session/load").len);
    try testing.expectEqual(@as(usize, 1), s.received("session/resume").len);
    // agy went back to "default" on each: "auto" is set again.
    for ([_][]const u8{ loaded, resumed }) |id| {
        try testing.expectEqualStrings("auto", modeOf(s, id));
        try expectStrings(&.{ "auto", "auto" }, modesSet(s, id));
    }
}

const NOT_AUTO = "Antigravity を auto のモードにできず、既定のモードのまま起動しました：";

test "without auto a session starts in the default mode and says so at its start only" {
    const s = try Setup.create();
    defer s.destroy();
    s.stand.world.without_auto = true;
    const started = try s.tryStart(.{ .cwd = "" });
    const id = started.session_id;
    try expectOpt(NOT_AUTO ++ "この Antigravity には auto のモードがありません。", started.warning);
    try testing.expectEqualStrings("default", modeOf(s, id));
    try testing.expectEqual(@as(usize, 0), modesSet(s, id).len);
    // It works as it is, and opened again it is not asked for "auto" either.
    _ = try s.send(id, "最初");
    try s.idle(id);
    try s.s.hibernateIdle(0);
    try s.runs(0);
    const r = try s.send(id, "続けて");
    try testing.expect(r.ok and r.warning == null);
    try s.textsReach(id, 4);
    try testing.expectEqualStrings("default", modeOf(s, id));
    try testing.expectEqual(@as(usize, 0), modesSet(s, id).len);
}

test "when agy refuses auto a session starts in the default mode with agys reason" {
    const s = try Setup.create();
    defer s.destroy();
    s.stand.world.refuse_auto = true;
    const started = try s.tryStart(.{ .cwd = "" });
    const id = started.session_id;
    const warning = started.warning.?;
    try testing.expect(std.mem.startsWith(u8, warning, NOT_AUTO) and contains(warning, "sandbox"));
    try testing.expectEqualStrings("default", modeOf(s, id));
    try expectStrings(&.{"auto"}, modesSet(s, id));
    _ = try s.send(id, "最初");
    try s.textsReach(id, 2);
}

test "when agy stays in its mode without an error a session starts in the default mode and says so" {
    const s = try Setup.create();
    defer s.destroy();
    s.stand.world.ignore_auto = true;
    const started = try s.tryStart(.{ .cwd = "" });
    const id = started.session_id;
    try expectOpt(NOT_AUTO ++ "Antigravity が、切り替えのあとも default のモードのままです。", started.warning);
    try testing.expectEqualStrings("default", modeOf(s, id));
    try expectStrings(&.{"auto"}, modesSet(s, id));
    _ = try s.send(id, "最初");
    try s.textsReach(id, 2);
}
