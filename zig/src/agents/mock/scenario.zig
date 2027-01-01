// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The scenarios the mock agents follow (mock_agents/scenario.rs), the same for Claude Code, Codex and Antigravity:
//! what they answer a message with, and the sample conversation that is put back at each start of the daemon. No AI is
//! asked.
//!
//! A scenario is a file of daemon/src/mock_agents/scenarios/ (docs/mock-agents.md), embedded by build.zig: its id, name
//! and description, the agents that offer it, the words that choose it, and its steps. "/" offers it as /mock:<id>, and
//! a message that names it there runs it; else the words of the message choose one, and the fallback answers the rest.
//! What is written here is only the kinds of the steps (Step) and what they read from a file; each mock shows them as
//! its agent does (claude.zig, codex.zig, agy.zig).

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const embed = @import("embed");
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const steps_tool = @import("../../session/steps.zig");
const g2_check = @import("../../visual/check.zig");
const ticket = @import("../../visual/ticket.zig").ticket;
const orchestration_names = @import("../../system/orchestration.zig").NAMES;
const Limit = @import("limits.zig").Limit;
const mock = @import("mock.zig");
const screen = @import("screen.zig");
const orchestration = @import("orchestration.zig");
const SUBTASKS = orchestration.SUBTASKS;
const Value = json.Value;

pub const File = embed.File;
/// The files of scenarios/, by name.
pub const FILES: []const File = &embed.mock_scenarios;
/// The sample files of samples/ that a step send_file sends, by name.
pub const SAMPLES: []const File = &embed.mock_samples;

/// The bytes of the sample file `name`.
pub fn sample(name: []const u8) ?[]const u8 {
    for (SAMPLES) |f| if (std.mem.eql(u8, f.name, name)) return f.data;
    return null;
}

/// What "/" lists a scenario as: this and its id.
pub const PREFIX = "mock:";

/// What the agent says when the command it asked for is refused.
pub const DECLINED_TEXT = "わかりました。コマンドは実行しませんでした。";

/// What the agent says when its question is not answered (refused, or answered with nothing), and when its plan is
/// refused with a message: the turn ends there.
pub const UNANSWERED_TEXT = "わかりました。答えをいただけなかったので、ここで止めます。";
pub const PLAN_REFUSED_TEXT = "わかりました。計画は進めずに、ここで止めます。";

/// What the agent says once work it left in the background has ended (Claude Code is told so, and answers).
pub fn endedText(arena: Allocator, title: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "バックグラウンドの「{s}」が終わりました。", .{title});
}

/// What the text of a step is replaced in: the message (cut to 40 characters), and the words that choose the
/// scenarios of the agent, a line each. A text after a question also has ANSWER replaced, as the mock runs, with what
/// was answered, and one after a call of an orchestration tool SUBTASKS, with how the subtasks go.
const QUOTED = "{quoted}";
const WORDS = "{words}";
const ANSWER = "{answer}";

/// What a text has replaced, as the mock runs, with what is switched on in the session (Switches).
const SWITCHES = "{switches}";

/// What a text after a step "card" has replaced, as the file is read, with the line that places the card before it.
const CARD = "{card}";

/// One thing the agent does in a turn.
pub const Step = union(enum) {
    /// A text, written a piece at a time.
    text: []const u8,
    /// A command, run (as the mock says) without asking, or once it is allowed.
    command: struct { command: []const u8, output: []const u8, ask: bool },
    /// A tool of Gasho's MCP server (toolAnswer), called with `input`, which answers `output`. A step "card" is one of
    /// g2_check, given a file of scenarios/ (`<name>.g2`).
    tool: struct { name: []const u8, input: Value, output: []const u8 },
    /// `gasho-daemon session wait --for … --then …` (waitCommand), run as the agent of a session Gasho started runs
    /// it: the turn is to go on later by itself.
    wait: struct { waits_for: []const u8, then: []const u8 },
    /// `gasho-daemon automation edit <id> …` with these arguments, FOLDER in them replaced with the sample folder, run
    /// as Claude Code runs it in a Reaction's conversation (only Claude Code's scenarios). Out of a Reaction's
    /// conversation, the mock says so (NOT_A_REACTION) and the turn ends.
    automation: []const []const u8,
    /// A question with options, waited on: the texts after it have ANSWER replaced with the answer (answered). Not
    /// answered, the turn ends (UNANSWERED_TEXT).
    question: Question,
    /// A plan to approve (Claude Code's ExitPlanMode; only Claude Code's scenarios): approved, the turn goes on;
    /// refused, it stops.
    plan: []const u8,
    /// IMAGE written at this path of the session's folder (writeImage), before a text shows it. Not shown.
    image: []const u8,
    /// Sample files of samples/ (SAMPLES), sent to the person (Claude Code's SendUserFile; only Claude Code's
    /// scenarios). The mock puts them in its folder first.
    send_file: struct { files: []const []const u8, caption: ?[]const u8 },
    /// A command started in the background, which runs on after the turn and then ends with `output` (endedText).
    background: Background,
    /// A subagent (Claude Code's Agent; only Claude Code's scenarios), whose own conversation is written aside.
    subagent: Subagent,
    /// A tool of Gasho's MCP server that gasho-daemon answers, called with `input` by what gasho-daemon gave the session
    /// for it (screen.zig): a screen tool or an orchestration tool. A session not given the tool says so, and the turn
    /// ends; so does a call refused, unless `may_refuse`, which goes on.
    call: struct { tool: []const u8, input: Value, may_refuse: bool },
    /// The session's next read of an older page of its conversation fails with this message, once (only Claude Code's
    /// scenarios). Not shown.
    older_page_error: []const u8,
    /// The agent puts the session in Plan, or leaves it, by itself.
    plan_mode: bool,
    /// The usage limit of the model is marked as nearly used up, or the turn stops at it as the agent's do, unless
    /// another's is used up already (limits.zig).
    limit: Limit,
    /// The turn fails with this message.
    fail: []const u8,
};

pub const Background = struct {
    command: []const u8,
    output: []const u8,
    description: ?[]const u8,

    /// What the list of the work in the background calls it.
    pub fn title(b: Background) []const u8 {
        return b.description orelse b.command;
    }
};

pub const Subagent = struct {
    description: []const u8,
    /// What kind of subagent it is (Agent's subagent_type).
    kind: []const u8,
    prompt: []const u8,
    result: []const u8,
    background: bool,
};

/// The kind of a subagent a step does not name.
pub const SUBAGENT_KIND = "general-purpose";

/// A question that a step asks, with its options, one of which is picked (or something else written).
pub const Question = struct {
    /// A short heading: Claude Code's dialog and Gasho's card show it above the question.
    header: []const u8,
    question: []const u8,
    options: []const Choice,

    pub fn toValue(q: Question, arena: Allocator) Allocator.Error!Value {
        return json.from(arena, q);
    }
};

pub const Choice = struct {
    label: []const u8,
    description: []const u8 = "",
};

const Kind = struct { name: []const u8, more: []const []const u8 = &.{} };

/// The kinds of the steps of a file: the key that names the kind, and the other keys the step may have.
const KINDS = [19]Kind{
    .{ .name = "text" },
    .{ .name = "text_file" },
    .{ .name = "command", .more = &.{ "output", "ask" } },
    .{ .name = "tool", .more = &.{"input"} },
    .{ .name = "card", .more = &.{"refused"} },
    .{ .name = "screen", .more = &.{ "input", "may_refuse" } },
    .{ .name = "orchestration", .more = &.{"input"} },
    .{ .name = "wait", .more = &.{"then"} },
    .{ .name = "automation" },
    .{ .name = "question", .more = &.{ "header", "options" } },
    .{ .name = "plan" },
    .{ .name = "send_file", .more = &.{"caption"} },
    .{ .name = "background", .more = &.{ "output", "description" } },
    .{ .name = "subagent", .more = &.{ "type", "prompt", "result", "in_background" } },
    .{ .name = "image" },
    .{ .name = "older_page_error" },
    .{ .name = "plan_mode" },
    .{ .name = "limit" },
    .{ .name = "fail" },
};

/// The kinds of steps only Claude Code shows: a scenario that has one is offered by Claude Code only.
const CLAUDE_ONLY = [5][]const u8{ "plan", "send_file", "subagent", "automation", "older_page_error" };

/// How many options a question has: as Claude Code's AskUserQuestion takes them.
const OPTIONS_MIN: usize = 2;
const OPTIONS_MAX: usize = 4;

/// What a step automation's arguments have replaced with the sample folder.
pub const FOLDER = "{folder}";

/// What the mock says for a step automation out of a Reaction's conversation, ending the turn.
pub const NOT_A_REACTION = "この会話は Reaction の会話ではないので、Reaction を決められません。Reactions の画面の「新しい Reaction」から作った会話で頼んでください。";

fn replaceAll(arena: Allocator, text: []const u8, needle: []const u8, with: []const u8) Allocator.Error![]const u8 {
    return std.mem.replaceOwned(u8, arena, text, needle, with);
}

fn has(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

/// The arguments of `gasho-daemon automation` for a step automation of the Reaction `id`.
pub fn automationArgs(arena: Allocator, id: []const u8, args: []const []const u8, folder: []const u8) Allocator.Error![]const []const u8 {
    const all_args = try arena.alloc([]const u8, args.len + 2);
    all_args[0] = "edit";
    all_args[1] = id;
    for (args, all_args[2..]) |a, *out| out.* = try replaceAll(arena, a, FOLDER, folder);
    return all_args;
}

// ---- shlex 1.3's try_join ------------------------------------------------------------------------------------------

const UNQUOTED_OK: u3 = 1;
const SINGLE_OK: u3 = 2;
const DOUBLE_OK: u3 = 4;

/// The quoting a prefix of `in` can have, and how long it is.
fn quotingStrategy(in: []const u8) struct { usize, u3 } {
    var prev: u3 = SINGLE_OK | DOUBLE_OK | UNQUOTED_OK;
    var i: usize = 0;
    if (in[0] == '^') {
        prev = SINGLE_OK;
        i = 1;
    }
    while (i < in.len) : (i += 1) {
        const c = in[i];
        var cur = prev;
        if (c >= 0x80) {
            cur &= ~UNQUOTED_OK;
        } else {
            switch (c) {
                '+', '-', '.', '/', ':', '@', ']', '_', '0'...'9', 'A'...'Z', 'a'...'z' => {},
                else => cur &= ~UNQUOTED_OK,
            }
            if (c == '\'' or c == '^' or c == '\\') cur &= ~SINGLE_OK;
            if (c == '`' or c == '$' or c == '!' or c == '^') cur &= ~DOUBLE_OK;
        }
        if (cur == 0) break;
        prev = cur;
    }
    const strategy: u3 = if (prev & UNQUOTED_OK != 0) UNQUOTED_OK else if (prev & SINGLE_OK != 0) SINGLE_OK else DOUBLE_OK;
    return .{ i, strategy };
}

/// `shlex::try_quote` of a word without NUL.
pub fn shQuote(arena: Allocator, word: []const u8) Allocator.Error![]const u8 {
    if (word.len == 0) return "''";
    var out: std.ArrayList(u8) = .empty;
    var rest = word;
    while (rest.len > 0) {
        const len, const strategy = quotingStrategy(rest);
        if (len == rest.len and strategy == UNQUOTED_OK and out.items.len == 0) return rest;
        const chunk = rest[0..len];
        rest = rest[len..];
        switch (strategy) {
            UNQUOTED_OK => try out.appendSlice(arena, chunk),
            SINGLE_OK => {
                try out.append(arena, '\'');
                try out.appendSlice(arena, chunk);
                try out.append(arena, '\'');
            },
            else => {
                try out.append(arena, '"');
                for (chunk) |c| {
                    if (c == '$' or c == '`' or c == '"' or c == '\\') try out.append(arena, '\\');
                    try out.append(arena, c);
                }
                try out.append(arena, '"');
            },
        }
    }
    return out.items;
}

/// `shlex::try_join` of words without NUL.
pub fn shJoin(arena: Allocator, words: []const []const u8) Allocator.Error![]const u8 {
    const quoted = try arena.alloc([]const u8, words.len);
    for (words, quoted) |w, *q| q.* = try shQuote(arena, w);
    return std.mem.join(arena, " ", quoted);
}

/// The command of a step automation, as Claude Code writes it: `gasho-daemon automation` with `args`
/// (automationArgs).
pub fn automationCommand(arena: Allocator, args: []const []const u8) Allocator.Error![]const u8 {
    const words = try arena.alloc([]const u8, args.len + 2);
    words[0] = "gasho-daemon";
    words[1] = "automation";
    @memcpy(words[2..], args);
    return shJoin(arena, words);
}

/// The command of a step wait, as an agent writes it.
pub fn waitCommand(arena: Allocator, waits_for: []const u8, then: []const u8) Allocator.Error![]const u8 {
    return shJoin(arena, &.{ "gasho-daemon", "session", "wait", "--for", waits_for, "--then", then });
}

/// What `gasho-daemon session wait` prints for the session `session_id` (control.rs).
pub fn waitOutput(arena: Allocator, session_id: []const u8, waits_for: []const u8, then: []const u8) Allocator.Error![]const u8 {
    return json.prettyAlloc(arena, try json.from(arena, .{ .sessionId = session_id, .@"for" = waits_for, .then = then }));
}

/// A text after a question, with what was answered to it.
pub fn answered(arena: Allocator, text: []const u8, answer: ?[]const u8) Allocator.Error![]const u8 {
    return if (answer) |a| replaceAll(arena, text, ANSWER, a) else text;
}

/// What is switched on in a session of a mock, by the inputs or by itself.
pub const Switches = struct {
    plan: bool = false,
    /// Null in an agent without Fast.
    fast: ?bool = null,
    /// The goal it was given last.
    goal: ?[]const u8 = null,
    /// It was given the orchestration tools.
    orchestration: bool = false,

    /// A text of a scenario, with SWITCHES replaced with these, a line each.
    pub fn told(s: Switches, arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
        const on = struct {
            fn f(b: bool) []const u8 {
                return if (b) "オン" else "オフ";
            }
        }.f;
        var lines: std.ArrayList([]const u8) = .empty;
        try lines.append(arena, try std.fmt.allocPrint(arena, "- Plan：{s}", .{on(s.plan)}));
        if (s.fast) |f| try lines.append(arena, try std.fmt.allocPrint(arena, "- Fast：{s}", .{on(f)}));
        try lines.append(arena, try std.fmt.allocPrint(arena, "- ゴール：{s}", .{s.goal orelse "なし"}));
        const tools = if (s.orchestration) "あり" else "なし";
        try lines.append(arena, try std.fmt.allocPrint(arena, "- オーケストレーションの道具：{s}", .{tools}));
        return replaceAll(arena, text, SWITCHES, try std.mem.join(arena, "\n", lines.items));
    }
};

/// The goal that `prompt` gives by the command /goal, as Claude Code, Antigravity and Qwen Code take it.
pub fn goalOf(prompt: []const u8) ?[]const u8 {
    if (!std.mem.startsWith(u8, prompt, "/goal ")) return null;
    const goal = mock.trim(prompt["/goal ".len..]);
    return if (goal.len > 0) goal else null;
}

/// The PNG that a step image writes: bars of four colours in a checked frame, 192 × 120.
pub const IMAGE: []const u8 = embed.mock_image;

/// `{:?}` of a str.
pub fn debugStr(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try out.append(arena, '"');
    for (s) |c| switch (c) {
        '"' => try out.appendSlice(arena, "\\\""),
        '\\' => try out.appendSlice(arena, "\\\\"),
        '\n' => try out.appendSlice(arena, "\\n"),
        '\r' => try out.appendSlice(arena, "\\r"),
        '\t' => try out.appendSlice(arena, "\\t"),
        0 => try out.appendSlice(arena, "\\0"),
        1...8, 11, 12, 14...31, 127 => try out.appendSlice(arena, try std.fmt.allocPrint(arena, "\\u{{{x}}}", .{c})),
        else => try out.append(arena, c),
    };
    try out.append(arena, '"');
    return out.items;
}

/// Writes IMAGE at `rel` in the session's folder `cwd`, making the folders it needs. A mock writes it and goes on even
/// if it cannot: the screen then shows the image as a link.
pub fn writeImage(arena: Allocator, io: Io, cwd: []const u8, rel: []const u8, why: *Why) mock.Error!void {
    if (!std.fs.path.isAbsolute(cwd))
        return why.fail(arena, "the session's folder is not known: {s}", .{try debugStr(arena, cwd)});
    const file = try mock.join(arena, cwd, rel);
    try mock.writeFile(arena, io, file, IMAGE, why);
}

/// The agents a scenario is offered to.
pub const Agent = enum {
    claude,
    codex,
    antigravity,

    pub const ALL = [3]Agent{ .claude, .codex, .antigravity };
};

/// A turn of the sample conversation: in which place, and the message it answers.
pub const Sample = struct {
    order: i64,
    prompt: []const u8,
};

/// A scenario, read and checked.
pub const Scenario = struct {
    id: []const u8,
    name: []const u8,
    description: []const u8,
    agents: []const Agent,
    /// Where it is in the lists and among the words: the smaller first.
    order: i64,
    /// What answers a message that chooses no other.
    fallback: bool,
    words: []const []const u8,
    sample: ?Sample,
    /// Their texts before QUOTED and WORDS are replaced.
    steps: []const Step,

    pub fn offeredTo(s: *const Scenario, agent: Agent) bool {
        return std.mem.findScalar(Agent, s.agents, agent) != null;
    }

    /// What "/" lists it as.
    pub fn command(s: *const Scenario, arena: Allocator) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, PREFIX ++ "{s}", .{s.id});
    }

    /// Its description in the list of "/": its name, then what it does.
    pub fn listed(s: *const Scenario, arena: Allocator) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, "{s}：{s}", .{ s.name, s.description });
    }
};

// ---- reading the files ---------------------------------------------------------------------------------------------

const ReadError = error{ Failed, OutOfMemory };

const StepReader = struct {
    arena: Allocator,
    step: json.Object,
    kind: []const u8,
    why: *Why,

    fn string(r: StepReader, key: []const u8) ReadError!?[]const u8 {
        const v = r.step.get(key) orelse return null;
        return switch (v) {
            .string => |s| s,
            else => r.why.fail(r.arena, "{s} は文字列です：{f}", .{ key, v }),
        };
    }

    fn text(r: StepReader, key: []const u8) ReadError![]const u8 {
        return try r.string(key) orelse "";
    }

    fn flag(r: StepReader, key: []const u8) ReadError!bool {
        const v = r.step.get(key) orelse return false;
        return switch (v) {
            .bool => |b| b,
            else => r.why.fail(r.arena, "{s} は true か false です：{f}", .{ key, v }),
        };
    }

    fn needed(r: StepReader, key: []const u8) ReadError![]const u8 {
        const t = try r.text(key);
        if (mock.trim(t).len == 0) return r.why.fail(r.arena, "{s} の歩みには、空でない {s} が要ります", .{ r.kind, key });
        return t;
    }

    fn input(r: StepReader) Value {
        return r.step.get("input") orelse json.empty_object;
    }

    fn strings(r: StepReader, key: []const u8) ReadError!?[]const []const u8 {
        const items = Value.asArray(r.step.get(key)) orelse return null;
        const out = try r.arena.alloc([]const u8, items.len);
        for (items, out) |item, *o| o.* = switch (item) {
            .string => |s| s,
            else => return null,
        };
        return out;
    }
};

fn fileNamed(files: []const File, name: []const u8) ?[]const u8 {
    for (files) |f| if (std.mem.eql(u8, f.name, name)) return f.data;
    return null;
}

/// The tools of Gasho's MCP server that a step can call, and what the server answers to their input, or why it
/// refuses it.
fn toolAnswer(arena: Allocator, name: []const u8, input: Value, why: *Why) ReadError![]const u8 {
    if (!std.mem.eql(u8, name, "set_steps")) return why.fail(arena, "Gasho の MCP に {s} という道具はありません", .{name});
    return switch (try steps_tool.check(arena, input)) {
        .ok => (try steps_tool.answer(arena, input)).text,
        .refused => |reasons| why.fail(arena, "{s}", .{try std.mem.join(arena, " ", reasons)}),
    };
}

/// serde's words for a field of a struct with deny_unknown_fields.
fn known(arena: Allocator, o: json.Object, fields: []const []const u8, why: *Why) ReadError!void {
    outer: for (o.keys()) |k| {
        for (fields) |f| if (std.mem.eql(u8, k, f)) continue :outer;
        var expected: std.ArrayList([]const u8) = .empty;
        for (fields) |f| try expected.append(arena, try std.fmt.allocPrint(arena, "`{s}`", .{f}));
        return why.fail(arena, "unknown field `{s}`, expected one of {s}", .{ k, try std.mem.join(arena, ", ", expected.items) });
    }
}

fn required(arena: Allocator, o: json.Object, field: []const u8, why: *Why) ReadError!Value {
    return o.get(field) orelse why.fail(arena, "missing field `{s}`", .{field});
}

fn asStr(arena: Allocator, v: Value, why: *Why) ReadError![]const u8 {
    return switch (v) {
        .string => |s| s,
        else => why.fail(arena, "invalid type: {f}, expected a string", .{v}),
    };
}

fn questionOf(arena: Allocator, o: json.Object, why: *Why) ReadError!Question {
    try known(arena, o, &.{ "header", "question", "options" }, why);
    const header = try asStr(arena, try required(arena, o, "header", why), why);
    const question = try asStr(arena, try required(arena, o, "question", why), why);
    const options = try required(arena, o, "options", why);
    if (options != .array) return why.fail(arena, "invalid type: {f}, expected a sequence", .{options});
    const choices = try arena.alloc(Choice, options.array.items.len);
    for (options.array.items, choices) |item, *c| {
        if (item != .object) return why.fail(arena, "invalid type: {f}, expected struct Choice", .{item});
        try known(arena, item.object, &.{ "label", "description" }, why);
        c.* = .{ .label = try asStr(arena, try required(arena, item.object, "label", why), why) };
        if (item.object.get("description")) |d| c.description = try asStr(arena, d, why);
    }
    return .{ .header = header, .question = question, .options = choices };
}

/// A step as a file writes it; `files` are those of scenarios/, for `text_file`.
fn stepOf(arena: Allocator, step: json.Object, files: []const File, why: *Why) ReadError!Step {
    var named: ?Kind = null;
    var count: usize = 0;
    for (KINDS) |k| if (step.contains(k.name)) {
        named = k;
        count += 1;
    };
    if (count != 1) {
        var kinds: [KINDS.len][]const u8 = undefined;
        for (KINDS, &kinds) |k, *o| o.* = k.name;
        return why.fail(arena, "歩みには、種類（{s}）の鍵がちょうど 1 つ要ります：{f}", .{
            try std.mem.join(arena, "・", &kinds),
            Value{ .object = step },
        });
    }
    const kind = named.?.name;
    outer: for (step.keys()) |k| {
        if (std.mem.eql(u8, k, kind)) continue;
        for (named.?.more) |m| if (std.mem.eql(u8, k, m)) continue :outer;
        return why.fail(arena, "{s} の歩みに、知らない鍵 {s} があります", .{ kind, k });
    }
    const r: StepReader = .{ .arena = arena, .step = step, .kind = kind, .why = why };
    const K = enum {
        text,
        text_file,
        command,
        tool,
        card,
        screen,
        orchestration,
        wait,
        automation,
        question,
        plan,
        send_file,
        background,
        subagent,
        image,
        older_page_error,
        plan_mode,
        limit,
        fail,
    };
    switch (std.meta.stringToEnum(K, kind).?) {
        .text => return .{ .text = try r.text("text") },
        .text_file => {
            const name = try r.text("text_file");
            const body = (if (std.mem.endsWith(u8, name, ".json")) null else fileNamed(files, name)) orelse
                return why.fail(arena, "text_file の {s} が scenarios/ にありません", .{name});
            return .{ .text = mock.trimEnd(body) };
        },
        .command => return .{ .command = .{
            .command = try r.text("command"),
            .output = try r.text("output"),
            .ask = try r.flag("ask"),
        } },
        .tool => {
            const name = try r.text("tool");
            const input = r.input();
            var said: Why = .{};
            const output = toolAnswer(arena, name, input, &said) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => return why.fail(arena, "{s} の歩み：{s}", .{ name, said.text }),
            };
            return .{ .tool = .{ .name = name, .input = input, .output = output } };
        },
        .card => {
            const name = try r.text("card");
            const source = (if (std.mem.endsWith(u8, name, ".g2")) fileNamed(files, name) else null) orelse
                return why.fail(arena, "card の {s} が scenarios/ にありません", .{name});
            const refused = try r.flag("refused");
            const answer = try g2_check.answer(arena, source);
            if (Value.asBool(answer.told.get("ok")) == refused) {
                if (refused) return why.fail(arena, "card の {s} は、g2_check を通ります（refused は、通らない文に付けます）", .{name});
                return why.fail(arena, "card の {s} は、g2_check を通りません：{s}", .{ name, answer.text });
            }
            return .{ .tool = .{
                .name = "g2_check",
                .input = try json.from(arena, .{ .source = source }),
                .output = answer.text,
            } };
        },
        .screen => {
            const tool = try r.text("screen");
            const input = r.input();
            if (try screen.check(arena, tool, input)) |e| return why.fail(arena, "{s} の歩み：{s}", .{ tool, e });
            return .{ .call = .{ .tool = tool, .input = input, .may_refuse = try r.flag("may_refuse") } };
        },
        .orchestration => {
            const tool = try r.text("orchestration");
            const input = r.input();
            if (try orchestration.check(arena, tool, input)) |e| return why.fail(arena, "{s}", .{e});
            return .{ .call = .{ .tool = tool, .input = input, .may_refuse = false } };
        },
        .wait => {
            const waits_for = try r.text("wait");
            const then = try r.text("then");
            if (mock.trim(waits_for).len == 0 or mock.trim(then).len == 0)
                return why.fail(arena, "wait の歩みには、待つもの（wait）と、終わったらすること（then）が要ります", .{});
            return .{ .wait = .{ .waits_for = waits_for, .then = then } };
        },
        .automation => {
            const args = try r.strings("automation") orelse
                return why.fail(arena, "automation は、gasho-daemon automation edit <ID> の後ろの引数の並びです", .{});
            var empty = args.len == 0;
            for (args) |a| if (a.len == 0 or std.mem.findScalar(u8, a, 0) != null) {
                empty = true;
            };
            if (empty) return why.fail(arena, "automation には、空でない引数が要ります", .{});
            return .{ .automation = args };
        },
        .question => {
            var said: Why = .{};
            const q = questionOf(arena, step, &said) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => return why.fail(arena, "question の歩み：{s}", .{said.text}),
            };
            if (mock.trim(q.question).len == 0 or mock.trim(q.header).len == 0)
                return why.fail(arena, "question の歩みには、質問（question）と見出し（header）が要ります", .{});
            var bad = q.options.len < OPTIONS_MIN or q.options.len > OPTIONS_MAX;
            for (q.options, 0..) |o, i| {
                const label = mock.trim(o.label);
                if (label.len == 0) bad = true;
                for (q.options[0..i]) |other| if (std.mem.eql(u8, label, mock.trim(other.label))) {
                    bad = true;
                };
            }
            if (bad) return why.fail(arena, "question の options は {d}〜{d} 個で、label は空でなく、重ねずに書きます", .{ OPTIONS_MIN, OPTIONS_MAX });
            return .{ .question = q };
        },
        .plan => {
            const plan = try r.text("plan");
            if (mock.trim(plan).len == 0) return why.fail(arena, "plan の歩みには、計画の文が要ります", .{});
            return .{ .plan = plan };
        },
        .send_file => {
            const names = try r.strings("send_file") orelse
                return why.fail(arena, "send_file は、samples/ のファイルの名前の並びです", .{});
            if (names.len == 0) return why.fail(arena, "send_file には、送るファイルが要ります", .{});
            for (names) |f| if (sample(f) == null) return why.fail(arena, "send_file の {s} が samples/ にありません", .{f});
            const caption = if (try r.string("caption")) |c| (if (mock.trim(c).len > 0) c else null) else null;
            return .{ .send_file = .{ .files = names, .caption = caption } };
        },
        .background => {
            const command = try r.needed("background");
            const output = try r.text("output");
            const description = if (try r.string("description")) |d| (if (mock.trim(d).len > 0) d else null) else null;
            return .{ .background = .{ .command = command, .output = output, .description = description } };
        },
        .subagent => {
            const description = try r.needed("subagent");
            const t = try r.string("type");
            const agent_kind = if (t != null and mock.trim(t.?).len > 0) t.? else SUBAGENT_KIND;
            const prompt = try r.needed("prompt");
            const result = try r.needed("result");
            return .{ .subagent = .{
                .description = description,
                .kind = agent_kind,
                .prompt = prompt,
                .result = result,
                .background = try r.flag("in_background"),
            } };
        },
        .image => {
            const rel = try r.text("image");
            var parts_ok = !std.mem.startsWith(u8, rel, "/");
            var parts = std.mem.splitScalar(u8, rel, '/');
            while (parts.next()) |p| if (p.len == 0 or std.mem.eql(u8, p, ".") or std.mem.eql(u8, p, "..")) {
                parts_ok = false;
            };
            if (!parts_ok or !std.mem.endsWith(u8, rel, ".png"))
                return why.fail(arena, "image の歩みには、セッションのフォルダーの中の .png の相対パスを書きます：{s}", .{try debugStr(arena, rel)});
            return .{ .image = rel };
        },
        .older_page_error => return .{ .older_page_error = try r.needed("older_page_error") },
        .plan_mode => return .{ .plan_mode = try r.flag("plan_mode") },
        .limit => {
            const l = try r.text("limit");
            if (std.mem.eql(u8, l, "near")) return .{ .limit = .near };
            if (std.mem.eql(u8, l, "reached")) return .{ .limit = .reached };
            return why.fail(arena, "limit は near か reached です：{s}", .{try debugStr(arena, l)});
        },
        .fail => return .{ .fail = try r.text("fail") },
    }
}

/// The kind of a step, as its file names it; null for a text.
fn kindOf(step: Step) ?[]const u8 {
    return switch (step) {
        .text => null,
        .call => |c| if (gives(c.tool)) "orchestration" else "screen",
        else => @tagName(step),
    };
}

/// Whether `tool` is one of the orchestration tools.
fn gives(tool: []const u8) bool {
    for (orchestration_names) |n| if (std.mem.eql(u8, n, tool)) return true;
    return false;
}

/// A scenario of the file `name`, among `files`.
fn scenarioOf(arena: Allocator, name: []const u8, text: []const u8, files: []const File, why: *Why) ReadError!Scenario {
    const v = json.parse(arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(arena, "expected value", .{}),
    };
    if (v != .object) return why.fail(arena, "invalid type: {f}, expected struct ScenarioFile", .{v});
    const o = v.object;
    try known(arena, o, &.{ "id", "name", "description", "agents", "order", "fallback", "words", "sample", "steps" }, why);
    const id = try asStr(arena, try required(arena, o, "id", why), why);
    const title = try asStr(arena, try required(arena, o, "name", why), why);
    const description = try asStr(arena, try required(arena, o, "description", why), why);
    const agents_value = try required(arena, o, "agents", why);
    if (agents_value != .array) return why.fail(arena, "invalid type: {f}, expected a sequence", .{agents_value});
    const agents = try arena.alloc(Agent, agents_value.array.items.len);
    for (agents_value.array.items, agents) |item, *a| {
        const s = try asStr(arena, item, why);
        a.* = std.meta.stringToEnum(Agent, s) orelse
            return why.fail(arena, "unknown variant `{s}`, expected one of `claude`, `codex`, `antigravity`", .{s});
    }
    const order_value = try required(arena, o, "order", why);
    const order = Value.asInt(order_value) orelse return why.fail(arena, "invalid type: {f}, expected i64", .{order_value});
    var fallback = false;
    if (o.get("fallback")) |f| fallback = Value.asBool(f) orelse return why.fail(arena, "invalid type: {f}, expected a boolean", .{f});
    var words: []const []const u8 = &.{};
    if (o.get("words")) |w| {
        if (w != .array) return why.fail(arena, "invalid type: {f}, expected a sequence", .{w});
        const list = try arena.alloc([]const u8, w.array.items.len);
        for (w.array.items, list) |item, *out| out.* = try asStr(arena, item, why);
        words = list;
    }
    var sample_turn: ?Sample = null;
    if (o.get("sample")) |s| if (s != .null) {
        if (s != .object) return why.fail(arena, "invalid type: {f}, expected struct Sample", .{s});
        try known(arena, s.object, &.{ "order", "prompt" }, why);
        const n = try required(arena, s.object, "order", why);
        sample_turn = .{
            .order = Value.asInt(n) orelse return why.fail(arena, "invalid type: {f}, expected i64", .{n}),
            .prompt = try asStr(arena, try required(arena, s.object, "prompt", why), why),
        };
    };
    const steps_value = try required(arena, o, "steps", why);
    if (steps_value != .array) return why.fail(arena, "invalid type: {f}, expected a sequence", .{steps_value});
    for (steps_value.array.items) |item| if (item != .object) return why.fail(arena, "invalid type: {f}, expected a map", .{item});

    var id_ok = id.len > 0;
    for (id) |c| if (!(std.ascii.isLower(c) or std.ascii.isDigit(c) or c == '-')) {
        id_ok = false;
    };
    if (!id_ok) return why.fail(arena, "id は英小文字・数字・- です：{s}", .{id});
    if (!std.mem.eql(u8, name, try std.fmt.allocPrint(arena, "{s}.json", .{id})))
        return why.fail(arena, "ファイルの名前は、id の {s}.json です", .{id});
    if (mock.trim(title).len == 0 or mock.trim(description).len == 0) return why.fail(arena, "name と description が要ります", .{});
    var repeated = agents.len == 0;
    for (agents, 0..) |a, i| if (std.mem.findScalar(Agent, agents[0..i], a) != null) {
        repeated = true;
    };
    if (repeated) return why.fail(arena, "agents には、出すエージェントを 1 つ以上、重ねずに書きます", .{});
    for (words) |w| if (w.len == 0 or !std.mem.eql(u8, try lower(arena, w), w))
        return why.fail(arena, "words は、空でない小文字の言葉です：{s}", .{try debugStr(arena, w)});
    if (fallback and words.len > 0) return why.fail(arena, "fallback のシナリオは、言葉では選ばないので、words を持ちません", .{});
    const steps = try arena.alloc(Step, steps_value.array.items.len);
    for (steps_value.array.items, steps, 0..) |item, *s, i| {
        var said: Why = .{};
        s.* = stepOf(arena, item.object, files, &said) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return why.fail(arena, "steps[{d}]：{s}", .{ i, said.text }),
        };
    }
    if (steps.len == 0) return why.fail(arena, "steps が要ります", .{});
    var placed: ?[]const u8 = null;
    for (steps, 0..) |*step, i| switch (step.*) {
        .tool => |t| if (std.mem.eql(u8, t.name, "g2_check")) {
            placed = if (Value.asString(t.input.get("source"))) |source|
                try std.fmt.allocPrint(arena, "[g2:{s}]", .{&ticket(source)})
            else
                null;
        },
        .text => |t| if (has(t, CARD)) {
            const line = placed orelse return why.fail(arena, "{s} は、card の歩みより後の文にだけ書けます（steps[{d}]）", .{ CARD, i });
            step.* = .{ .text = try replaceAll(arena, t, CARD, line) };
        },
        else => {},
    };
    for (steps[0 .. steps.len - 1]) |s| if (s == .fail) return why.fail(arena, "fail の歩みは、最後にだけ置けます", .{});
    var asked: ?usize = null;
    var quoting_answer: ?usize = null;
    var called: ?usize = null;
    var told: ?usize = null;
    var background = false;
    var live = false;
    var claude_only: ?[]const u8 = null;
    for (steps, 0..) |s, i| {
        switch (s) {
            .question => if (asked == null) {
                asked = i;
            },
            .call => |c| if (called == null and gives(c.tool)) {
                called = i;
            },
            .text => |t| {
                if (quoting_answer == null and has(t, ANSWER)) quoting_answer = i;
                if (told == null and has(t, SUBTASKS)) told = i;
                if (has(t, SWITCHES)) live = true;
            },
            .background => background = true,
            else => {},
        }
        switch (s) {
            .wait, .automation, .question, .plan, .send_file, .background, .subagent, .image, .call, .older_page_error, .plan_mode, .limit => live = true,
            else => {},
        }
        if (claude_only == null) if (kindOf(s)) |k| for (CLAUDE_ONLY) |c| if (std.mem.eql(u8, c, k)) {
            claude_only = k;
        };
    }
    if (quoting_answer) |i| if (asked == null or asked.? > i)
        return why.fail(arena, "{s} は、question の歩みより後の文にだけ書けます（steps[{d}]）", .{ ANSWER, i });
    if (told) |i| if (called == null or called.? > i)
        return why.fail(arena, "{s} は、orchestration の歩みより後の文にだけ書けます（steps[{d}]）", .{ SUBTASKS, i });
    if (claude_only) |k| if (!(agents.len == 1 and agents[0] == .claude))
        return why.fail(arena, "{s} の歩みは Claude Code だけが見せるので、agents は [\"claude\"] にします", .{k});
    if (background and std.mem.findScalar(Agent, agents, .antigravity) != null)
        return why.fail(arena, "background の歩みは、Antigravity が見せないので、agents に antigravity を入れません", .{});
    if (sample_turn != null and live) return why.fail(
        arena,
        "wait・automation・question・plan・send_file・background・subagent・image・screen・orchestration・older_page_error・plan_mode・limit の歩みと、{{switches}} のある text は、動いているところを見るものなので、sample に入れません",
        .{},
    );
    return .{
        .id = id,
        .name = title,
        .description = description,
        .agents = agents,
        .order = order,
        .fallback = fallback,
        .words = words,
        .sample = sample_turn,
        .steps = steps,
    };
}

extern fn gs_char_lower(c: u32) u32;

/// `str::to_lowercase` (without the final sigma's own form). In `arena`.
pub fn lower(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < text.len) {
        const n = std.unicode.utf8ByteSequenceLength(text[i]) catch 1;
        const part = text[i..@min(i + n, text.len)];
        i += part.len;
        const c: u21 = std.unicode.utf8Decode(part) catch {
            try out.appendSlice(arena, part);
            continue;
        };
        var buf: [4]u8 = undefined;
        const len = std.unicode.utf8Encode(@intCast(gs_char_lower(c)), &buf) catch {
            try out.appendSlice(arena, part);
            continue;
        };
        try out.appendSlice(arena, buf[0..len]);
    }
    return out.items;
}

fn before(_: void, a: Scenario, b: Scenario) bool {
    if (a.order != b.order) return a.order < b.order;
    return std.mem.lessThan(u8, a.id, b.id);
}

/// The scenarios, in their order.
pub const Scenarios = struct {
    list: []const Scenario,

    /// The scenarios of `files` (each `<id>.json`; the others are the texts a step names), or why one is not.
    pub fn load(arena: Allocator, files: []const File, why: *Why) ReadError!Scenarios {
        var out: std.ArrayList(Scenario) = .empty;
        for (files) |f| {
            if (!std.mem.endsWith(u8, f.name, ".json")) continue;
            var said: Why = .{};
            try out.append(arena, scenarioOf(arena, f.name, f.data, files, &said) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => return why.fail(arena, "{s}: {s}", .{ f.name, said.text }),
            });
        }
        std.mem.sort(Scenario, out.items, {}, before);
        var fallbacks: usize = 0;
        var found: ?Scenario = null;
        for (out.items) |s| if (s.fallback) {
            fallbacks += 1;
            found = s;
        };
        if (fallbacks != 1) return why.fail(arena, "fallback のシナリオが、ちょうど 1 つ要ります", .{});
        for (Agent.ALL) |a| if (!found.?.offeredTo(a))
            return why.fail(arena, "{s}.json: fallback のシナリオは、どのエージェントにも出します", .{found.?.id});
        return .{ .list = out.items };
    }

    /// The scenarios `agent` offers, in their order. In `arena`.
    pub fn offered(s: Scenarios, arena: Allocator, agent: Agent) Allocator.Error![]const *const Scenario {
        var out: std.ArrayList(*const Scenario) = .empty;
        for (s.list) |*x| if (x.offeredTo(agent)) try out.append(arena, x);
        return out.items;
    }

    pub fn get(s: Scenarios, id: []const u8) ?*const Scenario {
        for (s.list) |*x| if (std.mem.eql(u8, x.id, id)) return x;
        return null;
    }

    fn fallbackScenario(s: Scenarios) *const Scenario {
        for (s.list) |*x| if (x.fallback) return x;
        unreachable; // one fallback (load)
    }

    /// What a `/mock:…` names.
    const Named = union(enum) {
        one: *const Scenario,
        /// No scenario, or several with that head.
        unknown: struct { name: []const u8, several: bool },
    };

    /// What `text` (or `skill`, the skill Codex was given with it) names after "/" as a scenario of `agent`
    /// (`/mock:<id>`); null when it names none.
    fn named(s: Scenarios, text: []const u8, skill: ?[]const u8, agent: Agent) ?Named {
        const name = skill orelse slash: {
            const t = mock.trimStart(text);
            if (!std.mem.startsWith(u8, t, "/")) return null;
            const word = firstWord(t[1..]) orelse return null;
            break :slash word;
        };
        if (!std.mem.startsWith(u8, name, PREFIX)) return null;
        const id = name[PREFIX.len..];
        var starting: ?*const Scenario = null;
        var count: usize = 0;
        for (s.list) |*x| {
            if (!x.offeredTo(agent)) continue;
            if (std.mem.eql(u8, x.id, id)) return .{ .one = x };
            // The head of an id, typed and sent before "/" put the whole in the box, when it is that of one only.
            if (id.len > 0 and std.mem.startsWith(u8, x.id, id)) {
                starting = x;
                count += 1;
            }
        }
        if (count == 1) return .{ .one = starting.? };
        return .{ .unknown = .{ .name = name, .several = count > 1 } };
    }

    /// The scenario that answers `text` in `agent`: the one it names after "/" (or `skill`; the head of its id will
    /// do), else the first whose words it has, else the fallback.
    pub fn choose(s: Scenarios, arena: Allocator, text: []const u8, skill: ?[]const u8, agent: Agent) Allocator.Error!*const Scenario {
        if (s.named(text, skill, agent)) |n| switch (n) {
            .one => |x| return x,
            .unknown => {},
        };
        const low = try lower(arena, text);
        for (s.list) |*x| {
            if (!x.offeredTo(agent)) continue;
            for (x.words) |w| if (has(low, w)) return x;
        }
        return s.fallbackScenario();
    }

    /// What the agent says to a `/mock:…` that names no scenario of `agent`: that there is none (or more than one with
    /// that head), and the scenarios it offers, as "/" lists them.
    fn unknownText(s: Scenarios, arena: Allocator, name: []const u8, several: bool, agent: Agent) Allocator.Error![]const u8 {
        const first = if (several)
            try std.fmt.allocPrint(arena, "「/{s}」で始まるシナリオが、いくつかあります。", .{name})
        else
            try std.fmt.allocPrint(arena, "「/{s}」というシナリオはありません。", .{name});
        var list: std.ArrayList([]const u8) = .empty;
        for (s.list) |*x| if (x.offeredTo(agent))
            try list.append(arena, try std.fmt.allocPrint(arena, "- `/{s}`（{s}）：{s}", .{ try x.command(arena), x.name, x.description }));
        return std.fmt.allocPrint(arena, "{s}選べるシナリオは次のとおりです。入力欄で「/」を打つと並ぶので、そこから選んでください。\n\n{s}", .{
            first,
            try std.mem.join(arena, "\n", list.items),
        });
    }

    /// The words that choose the scenarios of `agent`, as the fallback lists them: the first of each, and what it does.
    fn wordsText(s: Scenarios, arena: Allocator, agent: Agent) Allocator.Error![]const u8 {
        var list: std.ArrayList([]const u8) = .empty;
        for (s.list) |x| {
            if (!x.offeredTo(agent) or x.words.len == 0) continue;
            try list.append(arena, try std.fmt.allocPrint(arena, "- 「{s}」：{s}", .{ x.words[0], x.description }));
        }
        return std.mem.join(arena, "\n", list.items);
    }

    /// The steps of `x` for the message `text`, and the tokens the turn counts. `n` is how many turns came before, so
    /// the context grows from turn to turn.
    pub fn answer(s: Scenarios, arena: Allocator, x: *const Scenario, text: []const u8, n: usize, agent: Agent) Allocator.Error!Reply {
        const quoted = try clip(arena, mock.trim(text), 40);
        const steps = try arena.dupe(Step, x.steps);
        for (steps) |*step| switch (step.*) {
            .text => |t| {
                var filled = try replaceAll(arena, t, QUOTED, quoted);
                if (has(filled, WORDS)) filled = try replaceAll(arena, filled, WORDS, try s.wordsText(arena, agent));
                step.* = .{ .text = filled };
            },
            else => {},
        };
        return .{ .steps = steps, .usage = usageOf(text, steps, n) };
    }
};

fn firstWord(t: []const u8) ?[]const u8 {
    var it: Words = .{ .rest = t };
    return it.next();
}

/// `str::split_whitespace`.
pub const Words = struct {
    rest: []const u8,

    pub fn next(w: *Words) ?[]const u8 {
        w.rest = mock.trimStart(w.rest);
        if (w.rest.len == 0) return null;
        var i: usize = 0;
        while (i < w.rest.len) {
            const n = std.unicode.utf8ByteSequenceLength(w.rest[i]) catch 1;
            const end = @min(i + n, w.rest.len);
            const c = std.unicode.utf8Decode(w.rest[i..end]) catch 0;
            if (mock.isSpace(c)) break;
            i = end;
        }
        const word = w.rest[0..i];
        w.rest = w.rest[i..];
        return word;
    }
};

pub fn chars(text: []const u8) u64 {
    return std.unicode.utf8CountCodepoints(text) catch text.len;
}

/// The tokens a turn counts that answers `text` with `steps`, after `n` turns.
fn usageOf(text: []const u8, steps: []const Step, n: usize) Usage {
    var said: u64 = 0;
    for (steps) |s| said += switch (s) {
        .text => |t| chars(t),
        else => 20,
    };
    return .{
        .input = 12 + chars(text),
        .output = 40 + said,
        .cache_read = 12_000 + 3_000 * @as(u64, n),
        .cache_creation = 1_500,
    };
}

/// The tokens a turn counts.
pub const Usage = struct {
    input: u64 = 0,
    output: u64 = 0,
    cache_read: u64 = 0,
    cache_creation: u64 = 0,

    pub fn total(u: Usage) u64 {
        return u.input +% u.output +% u.cache_read +% u.cache_creation;
    }

    pub fn toJson(u: Usage, arena: Allocator) Allocator.Error!Value {
        return json.from(arena, .{ .input = u.input, .output = u.output, .cacheRead = u.cache_read, .cacheCreation = u.cache_creation });
    }
};

/// The size of the context window the mocks report.
pub const CONTEXT_WINDOW: u64 = 200_000;

pub const Reply = struct { steps: []const Step, usage: Usage };

var loaded: Scenarios = undefined;
var loaded_arena: std.heap.ArenaAllocator = undefined;
var load_state: std.atomic.Value(u8) = .init(0);

/// The scenarios of FILES, read once. They are checked by the tests, which fail on a file that is not one.
pub fn all() Scenarios {
    while (load_state.load(.acquire) != 2) {
        if (load_state.cmpxchgStrong(0, 1, .acquire, .monotonic) == null) {
            loaded_arena = .init(std.heap.page_allocator);
            var why: Why = .{};
            loaded = Scenarios.load(loaded_arena.allocator(), FILES, &why) catch
                std.debug.panic("the mock agents' scenarios: {s}", .{why.text});
            load_state.store(2, .release);
        } else std.atomic.spinLoopHint();
    }
    return loaded;
}

/// The answer of `agent` to a message (with `skill`, the skill Codex was given with it): the turn's steps and the
/// tokens it counts. `n` is how many turns came before. In `arena`.
pub fn replyTo(arena: Allocator, text: []const u8, skill: ?[]const u8, n: usize, agent: Agent) Allocator.Error!Reply {
    const s = all();
    if (s.named(text, skill, agent)) |named| switch (named) {
        .unknown => |u| {
            const steps = try arena.dupe(Step, &.{.{ .text = try s.unknownText(arena, u.name, u.several, agent) }});
            return .{ .steps = steps, .usage = usageOf(text, steps, n) };
        },
        .one => {},
    };
    return s.answer(arena, try s.choose(arena, text, skill, agent), text, n, agent);
}

/// The sample conversation's title.
pub const SAMPLE_TITLE = "モックの見本の会話";

/// `text` cut to `max` characters, with "…" when it was cut.
pub fn clip(arena: Allocator, text: []const u8, max: usize) Allocator.Error![]const u8 {
    var line: std.ArrayList(u8) = .empty;
    var words: Words = .{ .rest = text };
    while (words.next()) |w| {
        if (line.items.len > 0) try line.append(arena, ' ');
        try line.appendSlice(arena, w);
    }
    const cut = prefixChars(line.items, max);
    if (cut.len == line.items.len) return line.items;
    return std.mem.concat(arena, u8, &.{ cut, "…" });
}

/// The first `max` characters of `text`.
pub fn prefixChars(text: []const u8, max: usize) []const u8 {
    var i: usize = 0;
    var n: usize = 0;
    while (i < text.len and n < max) : (n += 1) {
        i += std.unicode.utf8ByteSequenceLength(text[i]) catch 1;
    }
    return text[0..@min(i, text.len)];
}

/// The characters of a piece, and the most pieces a text is cut into.
const PIECE_CHARS: usize = 24;
const MAX_PIECES: usize = 240;

/// A text in the pieces that are written one after another (streaming): about 3 lines or 24 characters each. A text too
/// long for MAX_PIECES of them (the figures) is cut into larger ones, whatever their lines, to be written in about 12
/// seconds (the mocks wait a third of pace() after each). The pieces point into `text`.
pub fn pieces(arena: Allocator, text: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    const total: usize = chars(text);
    if (total > PIECE_CHARS * MAX_PIECES) {
        const size = std.math.divCeil(usize, total, MAX_PIECES) catch unreachable;
        var rest = text;
        while (rest.len > 0) {
            const cut = prefixChars(rest, size);
            try out.append(arena, cut);
            rest = rest[cut.len..];
        }
        return out.items;
    }
    var start: usize = 0;
    var i: usize = 0;
    var count: usize = 0;
    var newlines: usize = 0;
    while (i < text.len) {
        const c = text[i];
        i = @min(i + (std.unicode.utf8ByteSequenceLength(c) catch 1), text.len);
        count += 1;
        if (c == '\n') newlines += 1;
        if ((c == '\n' and newlines >= 3) or count >= PIECE_CHARS) {
            try out.append(arena, text[start..i]);
            start = i;
            count = 0;
            newlines = 0;
        }
    }
    if (start < text.len) try out.append(arena, text[start..]);
    return out.items;
}

/// A sleep as Rust's mocks of Codex and Antigravity wait (tokio's timer): it ends at the next tick of a millisecond
/// after `d`, so a turn of many pieces takes as long as theirs.
pub fn timerSleep(io: std.Io, d: std.Io.Duration) std.Io.Cancelable!void {
    try io.sleep(.fromNanoseconds(d.nanoseconds + std.time.ns_per_ms), .awake);
}

/// How long the mocks wait between two steps or pieces: GASHO_MOCK_AGENTS_DELAY_MS, else 150 ms; no wait in tests.
pub fn pace() Io.Duration {
    if (builtin.is_test) return .zero;
    var ms: u64 = 150;
    if (util.getenv(mock.DELAY_ENV)) |v| {
        const t = mock.trim(v);
        if (std.mem.findScalar(u8, t, '_') == null) ms = std.fmt.parseInt(u64, t, 10) catch 150;
    }
    return .{ .nanoseconds = @as(i96, ms) * std.time.ns_per_ms };
}

/// How long work left in the background runs on after the turn (each after the one before): 20 times pace(), 3
/// seconds with the default. In tests, long enough to see it listed while it runs.
pub fn backgroundTime() Io.Duration {
    if (builtin.is_test) return .fromMilliseconds(400);
    return .{ .nanoseconds = pace().nanoseconds * 20 };
}

/// What happened in a turn, as the mocks of Codex and Antigravity keep it to give it back (their conversations opened
/// again).
pub const Event = union(enum) {
    text: struct { id: []const u8, text: []const u8 },
    command: struct {
        id: []const u8,
        command: []const u8,
        output: []const u8,
        /// completed, failed or declined.
        status: []const u8,
    },
    /// A tool of Gasho's MCP server (a step tool or call), and its answer's text. `failed`: it answered an error (a
    /// screen tool refused).
    tool: struct { id: []const u8, name: []const u8, input: Value, output: []const u8, failed: bool = false },
    /// A question (a step question), and what was answered to it; null when it was not.
    question: struct { id: []const u8, question: Question, answer: ?[]const u8 },

    pub fn toJson(e: Event, arena: Allocator) Allocator.Error!Value {
        switch (e) {
            .text => |t| return json.from(arena, .{ .kind = "text", .id = t.id, .text = t.text }),
            .command => |c| return json.from(arena, .{ .kind = "command", .id = c.id, .command = c.command, .output = c.output, .status = c.status }),
            .tool => |t| {
                var v = try json.from(arena, .{ .kind = "tool", .id = t.id, .name = t.name, .input = t.input, .output = t.output });
                if (t.failed) try json.put(arena, &v, "error", .{ .bool = true });
                return v;
            },
            .question => |q| return json.from(arena, .{ .kind = "question", .id = q.id, .question = q.question, .answer = q.answer }),
        }
    }

    fn fromValue(arena: Allocator, v: Value) ReadError!Event {
        var why: Why = .{};
        const kind = try str(v, "kind");
        const id = try str(v, "id");
        if (std.mem.eql(u8, kind, "text")) return .{ .text = .{ .id = id, .text = try str(v, "text") } };
        if (std.mem.eql(u8, kind, "command")) return .{ .command = .{
            .id = id,
            .command = try str(v, "command"),
            .output = try str(v, "output"),
            .status = try str(v, "status"),
        } };
        if (std.mem.eql(u8, kind, "tool")) {
            var failed = false;
            if (v.get("error")) |x| failed = Value.asBool(x) orelse return error.Failed;
            return .{ .tool = .{
                .id = id,
                .name = try str(v, "name"),
                .input = v.get("input") orelse return error.Failed,
                .output = try str(v, "output"),
                .failed = failed,
            } };
        }
        if (std.mem.eql(u8, kind, "question")) {
            const q = v.get("question") orelse return error.Failed;
            if (q != .object) return error.Failed;
            return .{ .question = .{ .id = id, .question = try questionOf(arena, q.object, &why), .answer = try optStr(v, "answer") } };
        }
        return error.Failed;
    }
};

fn str(v: Value, key: []const u8) ReadError![]const u8 {
    return Value.asString(v.get(key)) orelse error.Failed;
}

fn optStr(v: Value, key: []const u8) ReadError!?[]const u8 {
    const x = v.get(key) orelse return null;
    return switch (x) {
        .null => null,
        .string => |s| s,
        else => error.Failed,
    };
}

fn int(v: Value, key: []const u8) ReadError!i64 {
    return Value.asInt(v.get(key)) orelse error.Failed;
}

fn uint(v: Value, key: []const u8) ReadError!u64 {
    return Value.asU64(v.get(key)) orelse error.Failed;
}

/// How a turn ended.
pub const Outcome = enum { inProgress, completed, failed, interrupted };

pub const Turn = struct {
    id: []const u8,
    prompt: []const u8,
    events: std.ArrayList(Event) = .empty,
    outcome: Outcome,
    @"error": ?[]const u8 = null,
    usage: Usage,
    started_ms: i64,
    completed_ms: ?i64 = null,

    pub fn toJson(t: Turn, arena: Allocator) Allocator.Error!Value {
        return json.from(arena, .{
            .id = t.id,
            .prompt = t.prompt,
            .events = @as([]const Event, t.events.items),
            .outcome = t.outcome,
            .@"error" = t.@"error",
            .usage = t.usage,
            .startedMs = t.started_ms,
            .completedMs = t.completed_ms,
        });
    }

    fn fromValue(arena: Allocator, v: Value) ReadError!Turn {
        const events = Value.asArray(v.get("events")) orelse return error.Failed;
        const usage = v.get("usage") orelse return error.Failed;
        var t: Turn = .{
            .id = try str(v, "id"),
            .prompt = try str(v, "prompt"),
            .outcome = std.meta.stringToEnum(Outcome, try str(v, "outcome")) orelse return error.Failed,
            .@"error" = try optStr(v, "error"),
            .usage = .{
                .input = try uint(usage, "input"),
                .output = try uint(usage, "output"),
                .cache_read = try uint(usage, "cacheRead"),
                .cache_creation = try uint(usage, "cacheCreation"),
            },
            .started_ms = try int(v, "startedMs"),
        };
        if (v.get("completedMs")) |x| {
            if (x != .null) t.completed_ms = Value.asInt(x) orelse return error.Failed;
        }
        for (events) |e| try t.events.append(arena, try Event.fromValue(arena, e));
        return t;
    }
};

/// A conversation of the mocks of Codex and Antigravity, one file each.
pub const Conversation = struct {
    id: []const u8,
    cwd: []const u8,
    name: ?[]const u8 = null,
    created_ms: i64,
    updated_ms: i64,
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    turns: std.ArrayList(Turn) = .empty,

    pub fn new(id: []const u8, cwd: []const u8, now: i64) Conversation {
        return .{ .id = id, .cwd = cwd, .created_ms = now, .updated_ms = now };
    }

    /// The first message, as a preview.
    pub fn preview(c: *const Conversation, arena: Allocator) Allocator.Error![]const u8 {
        return if (c.turns.items.len > 0) clip(arena, c.turns.items[0].prompt, 80) else "";
    }

    pub fn tokens(c: *const Conversation) Usage {
        var a: Usage = .{};
        for (c.turns.items) |t| {
            a.input +%= t.usage.input;
            a.output +%= t.usage.output;
            a.cache_read +%= t.usage.cache_read;
            a.cache_creation +%= t.usage.cache_creation;
        }
        return a;
    }

    /// The context the last turn used.
    pub fn context(c: *const Conversation) u64 {
        return if (c.turns.items.len > 0) c.turns.items[c.turns.items.len - 1].usage.total() else 0;
    }

    pub fn toJson(c: Conversation, arena: Allocator) Allocator.Error!Value {
        return json.from(arena, .{
            .id = c.id,
            .cwd = c.cwd,
            .name = c.name,
            .createdMs = c.created_ms,
            .updatedMs = c.updated_ms,
            .model = c.model,
            .effort = c.effort,
            .turns = @as([]const Turn, c.turns.items),
        });
    }

    pub fn fromValue(arena: Allocator, v: Value) ReadError!Conversation {
        const turns = Value.asArray(v.get("turns")) orelse return error.Failed;
        var c: Conversation = .{
            .id = try str(v, "id"),
            .cwd = try str(v, "cwd"),
            .name = try optStr(v, "name"),
            .created_ms = try int(v, "createdMs"),
            .updated_ms = try int(v, "updatedMs"),
            .model = try optStr(v, "model"),
            .effort = try optStr(v, "effort"),
        };
        for (turns) |t| try c.turns.append(arena, try Turn.fromValue(arena, t));
        return c;
    }
};

/// A turn as it went with these steps: every command allowed, every question answered with its first option, every
/// plan approved.
fn turnOf(arena: Allocator, prompt: []const u8, reply: Reply, id: []const u8, at: i64) Allocator.Error!Turn {
    var turn: Turn = .{ .id = id, .prompt = prompt, .outcome = .completed, .usage = reply.usage, .started_ms = at, .completed_ms = at + 4_000 };
    var answer: ?[]const u8 = null;
    for (reply.steps, 0..) |step, i| {
        const event_id = try std.fmt.allocPrint(arena, "{s}-{d}", .{ id, i });
        switch (step) {
            .text => |t| try turn.events.append(arena, .{ .text = .{ .id = event_id, .text = try answered(arena, t, answer) } }),
            .wait => |w| try turn.events.append(arena, .{ .command = .{
                .id = event_id,
                .command = try waitCommand(arena, w.waits_for, w.then),
                .output = try waitOutput(arena, event_id, w.waits_for, w.then),
                .status = "completed",
            } }),
            .question => |q| {
                answer = if (q.options.len > 0) q.options[0].label else null;
                try turn.events.append(arena, .{ .question = .{ .id = event_id, .question = q, .answer = answer } });
            },
            // Not in a sample (scenarioOf).
            .plan, .send_file, .background, .subagent, .image, .call, .automation, .older_page_error, .plan_mode, .limit => {},
            .command => |c| try turn.events.append(arena, .{ .command = .{ .id = event_id, .command = c.command, .output = c.output, .status = "completed" } }),
            .tool => |t| try turn.events.append(arena, .{ .tool = .{ .id = event_id, .name = t.name, .input = t.input, .output = t.output } }),
            .fail => |m| {
                turn.outcome = .failed;
                turn.@"error" = m;
            },
        }
    }
    return turn;
}

/// The turn of `agent` that answers `prompt`, as it went: every command allowed.
pub fn sampleTurn(arena: Allocator, prompt: []const u8, n: usize, id: []const u8, at: i64, agent: Agent) Allocator.Error!Turn {
    return turnOf(arena, prompt, try replyTo(arena, prompt, null, n, agent), id, at);
}

fn sampleBefore(_: void, a: *const Scenario, b: *const Scenario) bool {
    return a.sample.?.order < b.sample.?.order;
}

/// The sample conversation for a mock of `agent`: `id`, in `cwd`, as if it ended an hour before `now`. Its turns are
/// the samples of the scenarios `agent` offers, in their order. In `arena`.
pub fn sampleConversation(arena: Allocator, id: []const u8, cwd: []const u8, now: i64, agent: Agent) Allocator.Error!Conversation {
    const start = now - 3_600_000;
    const s = all();
    var samples: std.ArrayList(*const Scenario) = .empty;
    for (try s.offered(arena, agent)) |x| if (x.sample != null) try samples.append(arena, x);
    std.mem.sort(*const Scenario, samples.items, {}, sampleBefore);
    var c: Conversation = .{
        .id = id,
        .cwd = cwd,
        .name = SAMPLE_TITLE,
        .created_ms = start,
        .updated_ms = start + @as(i64, @intCast(samples.items.len)) * 60_000,
    };
    for (samples.items, 0..) |x, n| {
        const prompt = x.sample.?.prompt;
        const reply = try s.answer(arena, x, prompt, n, agent);
        const turn_id = try std.fmt.allocPrint(arena, "sample-turn-{d}", .{n + 1});
        try c.turns.append(arena, try turnOf(arena, prompt, reply, turn_id, start + @as(i64, @intCast(n)) * 60_000));
    }
    return c;
}

/// A store of conversations: a folder with a file `<id>.json` for each.
pub const Store = struct {
    dir: []const u8,

    fn file(s: Store, arena: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        // An id is a name of a file here, never a path.
        if (id.len == 0) return null;
        for (id) |c| if (!std.ascii.isAlphanumeric(c) and c != '-' and c != '_') return null;
        return try mock.join(arena, s.dir, try std.fmt.allocPrint(arena, "{s}.json", .{id}));
    }

    pub fn load(s: Store, arena: Allocator, io: Io, id: []const u8) Allocator.Error!?Conversation {
        const path = try s.file(arena, id) orelse return null;
        const text = fs.readText(arena, io, path) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return null,
        };
        const v = json.parse(arena, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return null,
        };
        return Conversation.fromValue(arena, v) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => null,
        };
    }

    pub fn save(s: Store, arena: Allocator, io: Io, c: Conversation, why: *Why) mock.Error!void {
        const path = try s.file(arena, c.id) orelse return why.fail(arena, "not an id: {s}", .{c.id});
        fs.makeDirs(io, s.dir, 0o777) catch |e| return why.fail(arena, "{s}: {s}", .{ s.dir, try why_mod.osError(arena, e) });
        const tmp = try mock.join(arena, s.dir, try std.fmt.allocPrint(arena, ".{s}.tmp", .{c.id}));
        const text = try json.stringifyAlloc(arena, try c.toJson(arena));
        fs.write(io, tmp, text, .{ .mode = 0o666 }) catch |e| return why.fail(arena, "{s}: {s}", .{ tmp, try why_mod.osError(arena, e) });
        fs.rename(io, tmp, path) catch |e| return why.fail(arena, "{s}: {s}", .{ path, try why_mod.osError(arena, e) });
    }

    fn later(_: void, a: Conversation, b: Conversation) bool {
        return a.updated_ms > b.updated_ms;
    }

    /// Every conversation, the latest first.
    pub fn all(s: Store, arena: Allocator, io: Io) Allocator.Error![]Conversation {
        var out: std.ArrayList(Conversation) = .empty;
        var dir = Io.Dir.cwd().openDir(io, s.dir, .{ .iterate = true }) catch return out.items;
        defer dir.close(io);
        var it = dir.iterate();
        while (it.next(io) catch null) |e| {
            if (!std.mem.endsWith(u8, e.name, ".json") or std.mem.startsWith(u8, e.name, ".")) continue;
            const id = try arena.dupe(u8, e.name[0 .. e.name.len - ".json".len]);
            if (try s.load(arena, io, id)) |c| try out.append(arena, c);
        }
        std.mem.sort(Conversation, out.items, {}, later);
        return out.items;
    }
};

// ---- what the tests of the mocks read of the scenarios -------------------------------------------------------------

pub const testing_ = struct {
    /// The text of the file `name` of scenarios/.
    pub fn file(name: []const u8) []const u8 {
        return fileNamed(FILES, name).?;
    }

    /// The command the scenario "ask" asks to run.
    pub fn askedCommand() []const u8 {
        for (all().get("ask").?.steps) |s| if (s == .command and s.command.ask) return s.command.command;
        unreachable;
    }

    /// What the turn of the scenario "error" fails with.
    pub fn failMessage() []const u8 {
        const steps = all().get("error").?.steps;
        return steps[steps.len - 1].fail;
    }

    /// The input of the `i`th set_steps of the scenario "steps".
    pub fn setStepsInput(i: usize) Value {
        var n: usize = 0;
        for (all().get("steps").?.steps) |s| if (s == .tool) {
            if (n == i) return s.tool.input;
            n += 1;
        };
        unreachable;
    }

    /// The scenarios of scenarios/ and `more` files.
    pub fn with(arena: Allocator, more: []const File) !Scenarios {
        var why: Why = .{};
        return Scenarios.load(arena, try std.mem.concat(arena, File, &.{ FILES, more }), &why);
    }

    /// A scenario of a file added to scenarios/, of the kinds of steps there are, offered by Claude Code and Codex.
    pub const ADDED: File = .{
        .name = "hello.json",
        .data =
        \\{ "id": "hello", "name": "あいさつ", "description": "あいさつを返す", "agents": ["claude", "codex"],
        \\     "order": 900, "words": ["こんばんは"],
        \\     "steps": [{ "text": "「{quoted}」、こんばんは。" }, { "command": "date", "output": "Sun Dec 13" },
        \\               { "text": "以上です。" }] }
        ,
    };
};
