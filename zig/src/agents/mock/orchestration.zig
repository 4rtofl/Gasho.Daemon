// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The orchestration tools in the mock agents (mock_agents/orchestration.rs): a step call of one goes to gasho-daemon as
//! a screen tool's does (screen.zig), which starts the subtasks as real sessions, of the mocks. A file cannot know what
//! the machine offers nor the ids of the sessions started: the mock fills them in, as an agent would from the answers
//! before.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const codec = @import("../../proto/codec.zig");
const Why = @import("../../base/why.zig").Why;
const names = @import("../../system/orchestration.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const Value = json.Value;
const DELEGATE = names.DELEGATE;
const COLLECT = names.COLLECT;
const ROSTER = names.ROSTER;

/// Replaced in a text after a call with what the last call answered of each subtask, a line each.
pub const SUBTASKS = "{subtasks}";

/// What the mock says when its session has no orchestration tools, and the turn ends.
pub const NO_TOOLS_TEXT = "このセッションには、オーケストレーションの道具がありません。オーケストレーションを On にして、もう一度送ってください（入力から切り替えられない画面では、On にして新しいセッションを起動します）。ここで止めます。";

/// What the mock says when a call was refused as a whole, and the turn ends.
pub const REFUSED_TEXT = "オーケストレーションの道具が断ったので、ここで止めます。";

/// How much of a subtask's reply is shown, in characters.
const REPLY_SHOWN = 80;

/// A subtask and the calls, as the tools take them (orchestration.rs).
const Task = struct {
    prompt: []const u8,
    isolation: names.Isolation,
    name: ?[]const u8 = null,
    role: ?[]const u8 = null,
    agent: ?enum { claude, codex, antigravity, qwen } = null,
    model: ?[]const u8 = null,
    account: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    folder: ?[]const u8 = null,
    include_uncommitted: ?bool = null,

    pub const json_keys = [_][]const u8{ "prompt", "isolation", "name", "role", "agent", "model", "account", "effort", "folder", "includeUncommitted" };
    pub const deny_unknown = true;
};

const Delegate = struct {
    tasks: []const Task,

    pub const deny_unknown = true;
};

const Collect = struct {
    sessions: ?[]const []const u8 = null,
    wait_seconds: ?u64AsInt = null,
    wait_for: ?enum { all, any } = null,
    reply_from: ?u64AsInt = null,

    const u64AsInt = @import("../../proto/int.zig").Int;
    pub const json_keys = [_][]const u8{ "sessions", "waitSeconds", "waitFor", "replyFrom" };
    pub const deny_unknown = true;
};

fn reads(comptime T: type, arena: Allocator, input: Value, why: *Why) Allocator.Error!bool {
    _ = codec.fromJsonWhy(T, arena, input, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Invalid => return false,
    };
    return true;
}

/// Checks a step call of a file: the tool is one of the orchestration tools, and its input is as the tool takes it. Why
/// it is not, or null.
pub fn check(arena: Allocator, tool: []const u8, input: Value) Allocator.Error!?[]const u8 {
    var why: Why = .{};
    const ok = if (std.mem.eql(u8, tool, ROSTER)) blk: {
        why.text = "引数はありません";
        break :blk input == .object and input.object.count() == 0;
    } else if (std.mem.eql(u8, tool, DELEGATE))
        try reads(Delegate, arena, input, &why)
    else if (std.mem.eql(u8, tool, COLLECT))
        try reads(Collect, arena, input, &why)
    else blk: {
        why.text = try std.fmt.allocPrint(arena, "orchestration はオーケストレーションの道具（{s}）のどれかです", .{
            try std.mem.join(arena, "・", &names.NAMES),
        });
        break :blk false;
    };
    return if (ok) null else try std.fmt.allocPrint(arena, "{s}：{s}", .{ tool, why.text });
}

/// What a turn of the mock knows of the subtasks it gives. Everything it keeps is in `arena`.
pub const Giving = struct {
    arena: Allocator,
    /// The first model of each agent of the roster: its agent and its name there.
    models: std.ArrayList(Model) = .empty,
    /// The sessions of the subtasks the turn gave; none before it gave any, and while one still starts: that one has no
    /// id to ask for, and a collect without sessions waits for it too.
    started: ?[]const Value = null,
    /// SUBTASKS, by the last answer.
    subtasks: []const u8 = "",

    const Model = struct { agent: Value, model: Value };

    pub fn init(arena: Allocator) Giving {
        return .{ .arena = arena };
    }

    /// The input of a call as the mock makes it: a subtask that names neither a role nor an agent goes to the agents of
    /// the roster in turn, and a collect without sessions waits for those that the turn gave.
    pub fn input(g: *const Giving, tool: []const u8, given: Value) Allocator.Error!Value {
        const a = g.arena;
        if (std.mem.eql(u8, tool, DELEGATE) and g.models.items.len > 0) {
            if (given != .object) return given;
            const tasks = Value.asArray(given.get("tasks")) orelse return given;
            var changed: json.Array = .empty;
            try changed.ensureTotalCapacity(a, tasks.len);
            for (tasks, 0..) |task, i| {
                var t = task;
                if (t == .object and t.get("role") == null and t.get("agent") == null) {
                    const to = g.models.items[i % g.models.items.len];
                    t = .{ .object = try task.object.clone(a) };
                    try json.put(a, &t, "agent", to.agent);
                    try json.put(a, &t, "model", to.model);
                }
                changed.appendAssumeCapacity(t);
            }
            var out: Value = .{ .object = try given.object.clone(a) };
            try json.put(a, &out, "tasks", .{ .array = changed });
            return out;
        }
        if (std.mem.eql(u8, tool, COLLECT) and given == .object and given.get("sessions") == null) {
            if (g.started) |ids| {
                var list: json.Array = .empty;
                try list.appendSlice(a, ids);
                var out: Value = .{ .object = try given.object.clone(a) };
                try json.put(a, &out, "sessions", .{ .array = list });
                return out;
            }
        }
        return given;
    }

    /// Takes in the answer to a call.
    pub fn heard(g: *Giving, tool: []const u8, called: screen.Called) Allocator.Error!void {
        const a = g.arena;
        const answer: Value = json.parse(a, try called.text(a)) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => .null,
        };
        if (std.mem.eql(u8, tool, ROSTER)) {
            g.models.clearRetainingCapacity();
            // An API connection is asked for by its account.
            next: for (listOf(answer, "models")) |m| {
                if (m.get("account") != null) continue;
                const agent = m.get("agent") orelse .null;
                for (g.models.items) |had| if (had.agent.eql(agent)) continue :next;
                try g.models.append(a, .{ .agent = agent, .model = m.get("model") orelse .null });
            }
        } else if (std.mem.eql(u8, tool, DELEGATE)) {
            const tasks = listOf(answer, "tasks");
            var starting = false;
            var ids: std.ArrayList(Value) = .empty;
            for (tasks) |t| {
                if (std.mem.eql(u8, Value.asString(t.get("status")) orelse "", "starting")) starting = true;
                if (t.get("session")) |s| try ids.append(a, s);
            }
            g.started = if (starting) null else ids.items;
            g.subtasks = try lines(a, tasks);
        } else if (std.mem.eql(u8, tool, COLLECT)) {
            g.subtasks = try lines(a, listOf(answer, "subtasks"));
        }
    }

    /// A text of a scenario, with what is known of the subtasks.
    pub fn told(g: *const Giving, arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
        return std.mem.replaceOwned(u8, arena, text, SUBTASKS, g.subtasks);
    }
};

fn listOf(v: Value, key: []const u8) []const Value {
    return Value.asArray(v.get(key)) orelse &.{};
}

/// A line for each subtask of an answer (orchestration_delegate's or orchestration_collect's).
fn lines(arena: Allocator, subtasks: []const Value) Allocator.Error![]const u8 {
    if (subtasks.len == 0) return "- サブタスクはありません";
    const all = try arena.alloc([]const u8, subtasks.len);
    for (subtasks, all) |t, *to| to.* = try line(arena, t);
    return std.mem.join(arena, "\n", all);
}

fn str(v: Value, key: []const u8) []const u8 {
    return Value.asString(v.get(key)) orelse "";
}

/// Without its marks of code: one cut off its pair would take in what follows.
fn shownText(arena: Allocator, t: Value, key: []const u8) Allocator.Error![]const u8 {
    return scenario.clip(arena, try std.mem.replaceOwned(u8, arena, str(t, key), "`", ""), REPLY_SHOWN);
}

fn line(a: Allocator, t: Value) Allocator.Error![]const u8 {
    const agent = str(t, "agent");
    const model = str(t, "model");
    const who = if (agent.len == 0)
        ""
    else if (model.len == 0)
        try std.fmt.allocPrint(a, "（{s}）", .{agent})
    else
        try std.fmt.allocPrint(a, "（{s}・{s}）", .{ agent, model });
    const status = str(t, "status");
    const eq = std.mem.eql;
    const how = if (eq(u8, status, "started"))
        "起動しました"
    else if (eq(u8, status, "starting"))
        "起動しています"
    else if (eq(u8, status, "working"))
        "作業中"
    else if (eq(u8, status, "waiting"))
        try std.fmt.allocPrint(a, "確認待ち（{s}）", .{try shownText(a, t, "reason")})
    else if (eq(u8, status, "done"))
        try std.fmt.allocPrint(a, "完了「{s}」", .{try shownText(a, t, "reply")})
    else
        try std.fmt.allocPrint(a, "失敗（{s}）", .{str(t, "error")});
    const changes: Value = t.get("changes") orelse .null;
    const branch_name: ?[]const u8 = if (str(t, "branch").len > 0) str(t, "branch") else Value.asString(changes.get("branch"));
    const branch = if (branch_name) |b| try std.fmt.allocPrint(a, "。ブランチ `{s}`", .{b}) else "";
    const left = if (Value.asArray(changes.get("uncommitted"))) |l|
        try std.fmt.allocPrint(a, "、コミットしていない変更 {d} 件", .{l.len})
    else
        "";
    var from: std.ArrayList(u8) = .empty;
    for (listOf(t, "rerouted")) |r| {
        const was: Value = r.get("from") orelse .null;
        try from.appendSlice(a, try std.fmt.allocPrint(a, "。{s}・{s} から替えた：{s}", .{ str(was, "agent"), str(was, "model"), str(r, "reason") }));
    }
    return std.fmt.allocPrint(a, "- {s}{s}：{s}{s}{s}{s}", .{ str(t, "name"), who, how, branch, left, from.items });
}

// ---- what gasho-daemon answers, for the tests of the mocks ----------------------------------------------------------

const testing = std.testing;
const tools = @import("../../visual/senju/tools.zig");

/// A turn that gives two subtasks, one of which waits for the person.
pub const helpers = struct {
    /// SUBTASKS after `answers`' orchestration_delegate, and after its orchestration_collect.
    pub const GIVEN = "- 許可の要る作業（claude・opus）：起動しました\n- 構成を調べる（codex・gpt-mock）：起動しました";
    pub const COLLECTED = "- 許可の要る作業（claude・opus）：確認待ち（コマンドの実行の許可）\n- 構成を調べる（codex・gpt-mock）：完了「見ました。」";

    const ANSWERS = [3][]const u8{
        \\{"roles":[],"maxTasks":8,"models":[{"agent":"claude","model":"local","account":"api-1"},{"agent":"claude","model":"opus"},{"agent":"claude","model":"sonnet"},{"agent":"codex","model":"gpt-mock"}]}
        ,
        \\{"tasks":[{"session":"s-1","name":"許可の要る作業","agent":"claude","model":"opus","status":"started","isolation":"read"},{"session":"s-2","name":"構成を調べる","agent":"codex","model":"gpt-mock","status":"started","isolation":"read"}]}
        ,
        \\{"note":"確認待ちのものは、…","subtasks":[{"session":"s-1","name":"許可の要る作業","agent":"claude","model":"opus","status":"waiting","reason":"コマンドの実行の許可"},{"session":"s-2","name":"構成を調べる","agent":"codex","model":"gpt-mock","status":"done","reply":"見ました。"}]}
        ,
    };

    /// The answers to orchestration_roster, orchestration_delegate and orchestration_collect.
    pub fn answers(arena: Allocator) ![3]Value {
        var out: [3]Value = undefined;
        for (ANSWERS, &out) |text, *v| v.* = try tools.textAnswer(arena, text, false);
        return out;
    }

    /// Checks what `d` was asked in a turn of /mock:orchestrate-ask, and how the turn ended (`last`: its last text).
    pub fn checkTurn(d: *screen.FakeDaemon, last: []const u8) !void {
        const asked = d.asked.items;
        try testing.expectEqual(3, asked.len);
        for (asked, [_][]const u8{ ROSTER, DELEGATE, COLLECT }) |a, t| {
            try testing.expectEqualStrings(t, a.get("tool").?.string);
            try testing.expectEqualStrings(names.CALL_OP, a.get("op").?.string);
            try testing.expectEqualStrings("key-1", a.get("key").?.string);
        }
        const tasks = asked[1].get("arguments").?.get("tasks").?.array.items;
        try testing.expectEqualStrings("claude", tasks[0].get("agent").?.string);
        try testing.expectEqualStrings("codex", tasks[1].get("agent").?.string);
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        try testing.expect(asked[2].get("arguments").?.eql(try json.parse(arena.allocator(), "{\"sessions\":[\"s-1\",\"s-2\"]}")));
        try testing.expect(std.mem.startsWith(u8, last, "任せた作業の、いまの様子です。"));
        try testing.expect(std.mem.find(u8, last, COLLECTED) != null);
    }
};

// ---- tests (orchestration/tests.rs) --------------------------------------------------------------------------------

// What the scenarios leave out, the mock fills in from the answers before, as an agent would.
test "a_turn_gives_its_subtasks_to_the_agents_there_are_in_turn_and_waits_for_those_it_gave" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const answers = try helpers.answers(a);
    var turn: Giving = .init(a);
    const tasks = try json.parse(a,
        \\{"tasks":[{"prompt":"一","isolation":"read"},{"prompt":"二","isolation":"read"},{"prompt":"三","isolation":"read"},{"prompt":"四","isolation":"read","role":"実装"}]}
    );
    const empty = try json.parse(a, "{}");
    // Nothing is known yet: as the scenario says it.
    try testing.expect((try turn.input(DELEGATE, tasks)).eql(tasks));
    try testing.expect((try turn.input(COLLECT, empty)).eql(empty));

    try turn.heard(ROSTER, .{ .answer = answers[0] });
    const given = (try turn.input(DELEGATE, tasks)).get("tasks").?.array.items;
    const want = [_]?[2][]const u8{ .{ "claude", "opus" }, .{ "codex", "gpt-mock" }, .{ "claude", "opus" }, null };
    for (given, want) |t, w| {
        if (w) |to| {
            try testing.expectEqualStrings(to[0], t.get("agent").?.string);
            try testing.expectEqualStrings(to[1], t.get("model").?.string);
        } else {
            // One that names its role is left to it.
            try testing.expect(t.get("agent") == null and t.get("model") == null);
        }
    }

    try turn.heard(DELEGATE, .{ .answer = answers[1] });
    try testing.expectEqualStrings("任せた：\n" ++ helpers.GIVEN, try turn.told(a, "任せた：\n{subtasks}"));
    try testing.expect((try turn.input(COLLECT, empty)).eql(try json.parse(a, "{\"sessions\":[\"s-1\",\"s-2\"]}")));
    try turn.heard(COLLECT, .{ .answer = answers[2] });
    try testing.expectEqualStrings(helpers.COLLECTED, try turn.told(a, "{subtasks}"));
}

// One still starting has no id to ask for: a collect that named the others would leave it out.
test "a_turn_with_a_subtask_still_starting_waits_for_all_it_gave" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const empty = try json.parse(a, "{}");
    var turn: Giving = .init(a);
    try turn.heard(DELEGATE, .{ .answer = try tools.textAnswer(a,
        \\{"tasks":[{"session":"s-1","name":"一","status":"started"},{"name":"二","status":"failed","error":"起動できない"}]}
    , false) });
    try testing.expect((try turn.input(COLLECT, empty)).eql(try json.parse(a, "{\"sessions\":[\"s-1\"]}")));
    try turn.heard(DELEGATE, .{ .answer = try tools.textAnswer(a,
        \\{"tasks":[{"session":"s-1","name":"一","status":"started"},{"name":"二","status":"failed","error":"起動できない"},{"name":"三","status":"starting"}]}
    , false) });
    try testing.expect((try turn.input(COLLECT, empty)).eql(empty));
}

test "a_subtask_is_told_in_a_line_with_what_it_changed_or_why_it_did_not_start" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const one = struct {
        fn f(al: Allocator, v: anytype) ![]const u8 {
            return lines(al, &.{try json.from(al, v)});
        }
    }.f;
    try testing.expectEqualStrings(
        "- fix（codex・m）：完了「直しました。 終わり」。ブランチ `fix-1a2b3c`、コミットしていない変更 1 件",
        try one(a, .{ .name = "fix", .agent = "codex", .model = "m", .status = "done", .reply = "直しました。\n\n終わり", .changes = .{ .branch = "fix-1a2b3c", .commits = .{}, .diffStat = .{}, .uncommitted = .{"?? a.png"} } }),
    );
    // Cut in the middle of what the reply quotes: the branch after it is quoted still.
    var long: []const u8 = "`docs/mock-agents.md` を見ました。";
    for (0..REPLY_SHOWN - 5) |_| long = try std.mem.concat(a, u8, &.{ "あ", long });
    const told = try one(a, .{ .name = "fix", .status = "done", .reply = long, .changes = .{ .branch = "fix-1a2b3c" } });
    try testing.expect(std.mem.endsWith(u8, told, "docs/…」。ブランチ `fix-1a2b3c`"));
    try testing.expectEqual(2, std.mem.count(u8, told, "`"));
    try testing.expectEqualStrings("- fix：失敗（git のリポジトリではない）", try one(a, .{ .name = "fix", .status = "failed", .@"error" = "git のリポジトリではない" }));
    try testing.expectEqualStrings("- fix（codex）：作業中", try one(a, .{ .name = "fix", .agent = "codex", .model = null, .status = "working" }));
    try testing.expectEqualStrings("- サブタスクはありません", try lines(a, &.{}));
}

test "a_step_names_an_orchestration_tool_with_an_input_it_takes" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { []const u8, []const u8, bool }{
        .{ ROSTER, "{}", true },
        .{ DELEGATE, "{\"tasks\":[{\"prompt\":\"p\",\"isolation\":\"read\"}]}", true },
        .{ COLLECT, "{\"waitSeconds\":1}", true },
        .{ ROSTER, "{\"a\":1}", false },
        .{ DELEGATE, "{}", false },
        .{ DELEGATE, "{\"tasks\":[{\"prompt\":\"p\"}]}", false },
        .{ COLLECT, "{\"wait\":1}", false },
        .{ "screen_screenshot", "{}", false },
    };
    for (cases) |c| try testing.expectEqual(c[2], try check(a, c[0], try json.parse(a, c[1])) == null);
}

// A session has the screen tools, the orchestration tools or both, by its --tools: one is not called for the other.
test "a_session_calls_only_the_tools_it_was_given" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn f(al: Allocator, t: []const u8) !?screen.ScreenEnv {
            return screen.ofServer(try json.from(al, .{ .args = [_][]const u8{ "mcp", "--tools", t }, .env = .{ .GASHO_SCREEN_KEY = "k", .GASHO_SCREEN_SOCKET = "/s/none.sock" } }));
        }
    }.f;
    try testing.expect(try of(a, "visuals,steps") == null);
    const o = (try of(a, "visuals,steps,orchestration")).?;
    try testing.expect(!o.screen and o.orchestration);
    const both = (try of(a, "visuals,steps,screen,orchestration")).?;
    try testing.expect(both.screen and both.orchestration);
    try testing.expectEqualStrings("k", both.key);
    try testing.expectEqualStrings("/s/none.sock", both.socket);
    const empty = try json.parse(a, "{}");
    var e: screen.ScreenEnv = .{ .key = "k", .socket = "/s/none.sock", .screen = true, .orchestration = false };
    try testing.expect(try screen.call(a, testing.io, e, ROSTER, empty) == null);
    e = .{ .key = "k", .socket = "/s/none.sock", .screen = false, .orchestration = true };
    try testing.expect(try screen.call(a, testing.io, e, "screen_devices", empty) == null);
    try testing.expectEqualStrings(NO_TOOLS_TEXT, try screen.noToolsText(a, testing.io, ROSTER, null));
    try testing.expectEqualStrings(REFUSED_TEXT, screen.refusedText(DELEGATE));
    try testing.expect(!std.mem.eql(u8, screen.refusedText("screen_click"), REFUSED_TEXT));
}
