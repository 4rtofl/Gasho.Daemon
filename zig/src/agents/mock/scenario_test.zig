// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of scenario.zig (mock_agents/scenario.rs's).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const embed = @import("embed");
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const shlex = @import("../../base/shlex.zig");
const Why = @import("../../base/why.zig").Why;
const steps_tool = @import("../../session/steps.zig");
const turn_titles = @import("../../session/turn_titles.zig");
const visuals = @import("../../visual/visuals.zig");
const cards_mod = @import("../../visual/cards.zig");
const protocol = @import("../../proto/protocol.zig");
const sc = @import("scenario.zig");
const t_ = sc.testing_;
const Agent = sc.Agent;
const Step = sc.Step;

const IDS = [39][]const u8{
    "plain",                "handoff",             "ask",             "error",              "limit",
    "long",                 "images",              "figures",         "g2-choose",          "g2-move",
    "g2-draw",              "g2-solid",            "g2-sound",        "g2-live",            "g2-wrong",
    "steps",                "wait",                "question",        "turn-done",          "turn-ask",
    "plan",                 "files",               "background",      "subagent",           "reaction",
    "screen",               "screen-operate",      "screen-refused",  "older-page-error",   "orchestrate-read",
    "orchestrate-worktree", "orchestrate-ask",     "orchestrate-mixed", "orchestrate-limit", "orchestrate-near",
    "orchestrate-stop",     "limit-near",          "switches",        "leave-plan",
};

const Ctx = struct {
    arena: std.heap.ArenaAllocator,

    fn init() Ctx {
        return .{ .arena = .init(testing.allocator) };
    }

    fn al(c: *Ctx) Allocator {
        return c.arena.allocator();
    }

    fn choose(c: *Ctx, s: sc.Scenarios, text: []const u8, skill: ?[]const u8, agent: Agent) ![]const u8 {
        return (try s.choose(c.al(), text, skill, agent)).id;
    }

    fn reply(c: *Ctx, text: []const u8, n: usize, agent: Agent) !sc.Reply {
        return sc.replyTo(c.al(), text, null, n, agent);
    }

    fn deinit(c: *Ctx) void {
        c.arena.deinit();
    }
};

fn has(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

fn figures() []const u8 {
    return std.mem.trimEnd(u8, t_.file("figures.md"), " \t\r\n");
}

fn hasAll(a: Allocator, agent: Agent, id: []const u8) !bool {
    for (try sc.all().offered(a, agent)) |s| if (std.mem.eql(u8, s.id, id)) return true;
    return false;
}

test "the_turns_that_end_done_and_asking_are_titled_by_the_mark_of_their_last_reply" {
    var c: Ctx = .init();
    defer c.deinit();
    const cases = [_]struct { []const u8, []const u8, protocol.TurnTitleState }{
        .{ "turn-done", "フォルダーの中を見た", .done },
        .{ "turn-ask", "どちらの進め方にしますか", .ask },
    };
    for (cases) |case| {
        const s = sc.all().get(case[0]).?;
        for (Agent.ALL) |a| try testing.expect(s.offeredTo(a));
        var i = s.steps.len;
        const last = while (i > 0) {
            i -= 1;
            if (s.steps[i] == .text) break s.steps[i].text;
        } else return error.NoText;
        const made = (try turn_titles.byMark(c.al(), last)).?;
        try testing.expectEqualStrings(case[1], made.text);
        try testing.expectEqual(case[2], made.state);
    }
}

test "every_file_of_the_folder_is_embedded_and_read_as_a_scenario" {
    var c: Ctx = .init();
    defer c.deinit();
    // The files are listed by build.zig from the folder itself, sorted.
    for (sc.FILES[0 .. sc.FILES.len - 1], sc.FILES[1..]) |first, second| try testing.expect(std.mem.lessThan(u8, first.name, second.name));
    const all = sc.all();
    try testing.expectEqual(IDS.len, all.list.len);
    for (IDS, all.list) |id, s| try testing.expectEqualStrings(id, s.id);
    // The plan, the files, the subagents, the Reactions and the older page that fails only in Claude Code; the work in
    // the background in Claude Code and Codex.
    try testing.expectEqual(39, (try all.offered(c.al(), .claude)).len);
    try testing.expectEqual(34, (try all.offered(c.al(), .codex)).len);
    try testing.expectEqual(33, (try all.offered(c.al(), .antigravity)).len);
    for ([_][]const u8{ "plan", "files", "subagent", "reaction", "older-page-error" }) |id|
        try testing.expect(!try hasAll(c.al(), .codex, id));
    try testing.expect(try hasAll(c.al(), .codex, "background"));
    try testing.expect(!try hasAll(c.al(), .antigravity, "background"));
}

/// Why `more`, with the scenarios of scenarios/ but those of the same name, are not scenarios.
fn refused(a: Allocator, more: []const sc.File) ![]const u8 {
    var files: std.ArrayList(sc.File) = .empty;
    outer: for (sc.FILES) |f| {
        for (more) |m| if (std.mem.eql(u8, m.name, f.name)) continue :outer;
        try files.append(a, f);
    }
    try files.appendSlice(a, more);
    var why: Why = .{};
    _ = sc.Scenarios.load(a, files.items, &why) catch |e| switch (e) {
        error.Failed => return why.text,
        error.OutOfMemory => return error.OutOfMemory,
    };
    return error.NotRefused;
}

// Questions of a step: of two options, and wrong ones.
const Q2 =
    \\{ "question": "?", "header": "h", "options": [{ "label": "a" }, { "label": "b" }] }
;
const Q1 =
    \\{ "question": "?", "header": "h", "options": [{ "label": "a" }] }
;
const QSAME =
    \\{ "question": "?", "header": "h", "options": [{ "label": "a" }, { "label": " a" }] }
;
const QCOLOUR =
    \\{ "question": "?", "header": "h", "options": [{ "label": "a", "colour": 1 }, { "label": "b" }] }
;

fn one(comptime id: []const u8, comptime rest: []const u8) []const u8 {
    return "{ \"id\": \"" ++ id ++ "\", \"name\": \"名\", \"description\": \"説明\", \"agents\": [\"claude\"], \"order\": 1" ++ rest ++ " }";
}

fn whole(comptime name: []const u8, comptime agents: []const u8, comptime steps: []const u8) []const u8 {
    return "{ \"id\": \"x\", \"name\": \"" ++ name ++ "\", \"description\": \"説明\", \"agents\": " ++ agents ++ ", \"order\": 1, \"steps\": " ++ steps ++ " }";
}

fn x(comptime steps: []const u8) []const u8 {
    return one("x", ", \"steps\": " ++ steps);
}

fn sampled(comptime steps: []const u8) []const u8 {
    return one("x", ", \"sample\": { \"order\": 9, \"prompt\": \"p\" }, \"steps\": " ++ steps);
}

test "a_file_of_a_wrong_shape_or_with_a_kind_of_step_not_known_is_refused" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const cases = [_]struct { []const u8, []const u8 }{
        .{ x("[{ \"sleep\": 3 }]"), "種類" },
        .{ x("[{ \"wait\": \"CI\" }]"), "then" },
        .{ x("[{ \"wait\": \"CI\", \"then\": \" \" }]"), "then" },
        .{ x("[{ \"wait\": 3, \"then\": \"b\" }]"), "文字列" },
        .{ x("[" ++ Q1 ++ "]"), "options" },
        .{ x("[" ++ QSAME ++ "]"), "options" },
        .{ x("[" ++ QCOLOUR ++ "]"), "colour" },
        .{ x("[{ \"question\": \"?\", \"options\": [] }]"), "header" },
        .{ x("[{ \"text\": \"{answer}\" }, " ++ Q2 ++ "]"), "{answer}" },
        .{ x("[{ \"text\": \"{answer}\" }]"), "{answer}" },
        .{ x("[{ \"text\": \"{subtasks}\" }, { \"orchestration\": \"orchestration_collect\" }]"), "{subtasks}" },
        .{ x("[{ \"orchestration\": \"orchestration_nope\" }]"), "orchestration_nope" },
        .{ x("[{ \"orchestration\": \"orchestration_delegate\" }]"), "tasks" },
        .{ sampled("[{ \"orchestration\": \"orchestration_roster\" }]"), "sample" },
        .{ x("[{ \"plan\": \"\" }]"), "plan" },
        .{ x("[{ \"plan_mode\": \"off\" }]"), "plan_mode" },
        .{ sampled("[{ \"plan_mode\": true }]"), "sample" },
        .{ sampled("[{ \"text\": \"{switches}\" }]"), "sample" },
        .{ x("[{ \"automation\": \"--on\" }]"), "引数" },
        .{ x("[{ \"automation\": [] }]"), "引数" },
        .{ x("[{ \"automation\": [\"--on\", \"\"] }]"), "引数" },
        .{ whole("名", "[\"claude\", \"codex\"]", "[{ \"automation\": [\"--on\", \"schedule\"] }]"), "automation" },
        .{ whole("名", "[\"claude\", \"codex\"]", "[{ \"plan\": \"p\" }]"), "plan" },
        .{ sampled("[" ++ Q2 ++ "]"), "sample" },
        .{ sampled("[{ \"wait\": \"a\", \"then\": \"b\" }]"), "sample" },
        .{ sampled("[{ \"image\": \"a.png\" }]"), "sample" },
        .{ x("[{ \"image\": \"/tmp/a.png\" }]"), "image" },
        .{ x("[{ \"image\": \"../a.png\" }]"), "image" },
        .{ x("[{ \"image\": \"a//b.png\" }]"), "image" },
        .{ x("[{ \"image\": \"a.txt\" }]"), "image" },
        .{ x("[{ \"image\": \"a.png\", \"alt\": \"b\" }]"), "alt" },
        .{ x("[{ \"send_file\": [] }]"), "send_file" },
        .{ x("[{ \"send_file\": \"gasho-mock-sample.png\" }]"), "send_file" },
        .{ x("[{ \"send_file\": [\"nope.png\"] }]"), "nope.png" },
        .{ x("[{ \"send_file\": [\"gasho-mock-sample.png\"], \"display\": \"a\" }]"), "display" },
        .{ whole("名", "[\"claude\", \"codex\"]", "[{ \"send_file\": [\"gasho-mock-sample.png\"] }]"), "send_file" },
        .{ x("[{ \"background\": \" \" }]"), "background" },
        .{ x("[{ \"background\": \"a\", \"seconds\": 3 }]"), "seconds" },
        .{ whole("名", "[\"claude\", \"antigravity\"]", "[{ \"background\": \"a\" }]"), "antigravity" },
        .{ x("[{ \"subagent\": \"a\", \"prompt\": \"p\" }]"), "result" },
        .{ x("[{ \"subagent\": \"a\", \"result\": \"r\" }]"), "prompt" },
        .{ x("[{ \"subagent\": \"a\", \"prompt\": \"p\", \"result\": \"r\", \"in_background\": 1 }]"), "in_background" },
        .{ whole("名", "[\"codex\"]", "[{ \"subagent\": \"a\", \"prompt\": \"p\", \"result\": \"r\" }]"), "subagent" },
        .{ sampled("[{ \"background\": \"a\" }]"), "sample" },
        .{ x("[{ \"text\": \"a\", \"fail\": \"b\" }]"), "ちょうど 1 つ" },
        .{ x("[{ \"command\": \"ls\", \"outptu\": \"\" }]"), "outptu" },
        .{ x("[{ \"command\": \"ls\", \"ask\": \"yes\" }]"), "ask" },
        .{ x("[{ \"text\": 3 }]"), "文字列" },
        .{ x("[{ \"text_file\": \"nope.md\" }]"), "nope.md" },
        .{ x("[{ \"text_file\": \"plain.json\" }]"), "plain.json" },
        .{ x("[{ \"tool\": \"nope\" }]"), "nope" },
        .{ x("[{ \"tool\": \"set_steps\", \"input\": {} }]"), "set_steps" },
        .{ x("[{ \"fail\": \"a\" }, { \"text\": \"b\" }]"), "最後" },
        .{ x("[]"), "steps" },
        .{ one("x", ", \"steps\": [{ \"text\": \"a\" }], \"colour\": 1"), "colour" },
        .{ one("x", ", \"steps\": [{ \"text\": \"a\" }], \"words\": [\"Hello\"]"), "小文字" },
        .{ one("x", ""), "steps" },
        .{ whole("名", "[\"gemini\"]", "[{ \"text\": \"a\" }]"), "gemini" },
        .{ whole("名", "[]", "[{ \"text\": \"a\" }]"), "agents" },
        .{ whole("", "[\"codex\"]", "[{ \"text\": \"a\" }]"), "name" },
        .{ "not json", "x.json" },
    };
    for (cases) |case| {
        const e = try refused(a, &.{.{ .name = "x.json", .data = case[0] }});
        if (!std.mem.startsWith(u8, e, "x.json: ") or !has(e, case[1])) {
            std.debug.print("{s}\n{s}\n", .{ case[0], e });
            return error.TestUnexpectedResult;
        }
    }
    // The file is named after its id.
    try testing.expect(has(try refused(a, &.{.{ .name = "y.json", .data = x("[{ \"text\": \"a\" }]") }}), "x.json"));
    // One fallback, offered to every agent.
    const two = try refused(a, &.{.{ .name = "x.json", .data = one("x", ", \"fallback\": true, \"steps\": [{ \"text\": \"a\" }]") }});
    try testing.expect(has(two, "ちょうど 1 つ"));
    const plain = try std.mem.replaceOwned(u8, a, t_.file("plain.json"), "\n    \"codex\",", "");
    try testing.expect(has(try refused(a, &.{.{ .name = "plain.json", .data = plain }}), "どのエージェント"));
}

test "a_scenario_of_the_kinds_of_steps_there_are_is_added_with_its_file_and_runs_where_it_is_offered" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const s = try t_.with(a, &.{t_.ADDED});
    const listed = try s.offered(a, .claude);
    try testing.expectEqualStrings("hello", listed[listed.len - 1].id);
    var codex = false;
    for (try s.offered(a, .codex)) |y| if (std.mem.eql(u8, y.id, "hello")) {
        codex = true;
    };
    try testing.expect(codex);
    for (try s.offered(a, .antigravity)) |y| try testing.expect(!std.mem.eql(u8, y.id, "hello"));
    for ([_][]const u8{ "/mock:hello", "こんばんは" }) |text| {
        const hello = try s.choose(a, text, null, .claude);
        try testing.expectEqualStrings("hello", hello.id);
        const r = try s.answer(a, hello, text, 0, .claude);
        try testing.expectEqualStrings(try std.fmt.allocPrint(a, "「{s}」、こんばんは。", .{text}), r.steps[0].text);
        try testing.expect(!r.steps[1].command.ask);
        try testing.expectEqualStrings("date", r.steps[1].command.command);
    }
    // Not where it is not offered; nor are its words listed there.
    try testing.expectEqualStrings("plain", try c.choose(s, "/mock:hello", null, .antigravity));
    const in_codex = try s.answer(a, try s.choose(a, "やあ", null, .codex), "やあ", 0, .codex);
    try testing.expect(has(in_codex.steps[2].text, "「こんばんは」：あいさつを返す"));
    const in_agy = try s.answer(a, try s.choose(a, "やあ", null, .antigravity), "やあ", 0, .antigravity);
    try testing.expect(!has(in_agy.steps[2].text, "こんばんは"));
}

test "a_scenario_named_after_the_slash_or_by_the_skill_of_codex_runs_before_the_words" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const all = sc.all();
    for (Agent.ALL) |agent| for (IDS) |id| {
        if (!all.get(id).?.offeredTo(agent)) continue;
        const text = try std.fmt.allocPrint(a, "/mock:{s}", .{id});
        try testing.expectEqualStrings(id, try c.choose(all, text, null, agent));
        try testing.expectEqualStrings(id, try c.choose(all, try std.fmt.allocPrint(a, "  {s} 長い 許可", .{text}), null, agent));
    };
    const cases = [_]struct { []const u8, ?[]const u8, Agent, []const u8 }{
        .{ "/mock:long", "mock:steps", .codex, "steps" },
        // Not where it is not offered.
        .{ "/mock:plan", null, .codex, "plain" },
        .{ "/mock:plan", null, .antigravity, "plain" },
        // Without the prefix, or not a scenario: the words choose, else the fallback.
        .{ "/long", null, .claude, "long" },
        .{ "/ask", null, .claude, "plain" },
        .{ "/mock:nope", null, .claude, "plain" },
        .{ "話の中の /mock:ask", null, .claude, "plain" },
    };
    for (cases) |case| try testing.expectEqualStrings(case[3], try c.choose(all, case[0], case[1], case[2]));
}

test "the_head_of_an_id_runs_the_one_scenario_it_begins" {
    var c: Ctx = .init();
    defer c.deinit();
    const all = sc.all();
    for (Agent.ALL) |agent| {
        try testing.expectEqualStrings("ask", try c.choose(all, "/mock:as", null, agent));
        try testing.expectEqualStrings("question", try c.choose(all, "/mock:qu 何か", null, agent));
        const r = try c.reply("/mock:as", 0, agent);
        try testing.expect(r.steps[1].command.ask);
    }
    const cases = [_]struct { []const u8, ?[]const u8, Agent, []const u8 }{
        .{ "/mock:st", null, .codex, "steps" },
        .{ "/mock:st", null, .claude, "steps" },
        .{ "/mock:su", null, .claude, "subagent" },
        .{ "/mock:s", null, .codex, "plain" },
        .{ "/mock:s", null, .claude, "plain" },
        .{ "/mock:pla", null, .claude, "plain" },
        .{ "/mock:plan", null, .claude, "plan" },
        .{ "/mock:pla", null, .codex, "plain" },
        .{ "/mock:p", null, .codex, "plain" },
        .{ "/mock:b", "mock:b", .codex, "background" },
    };
    for (cases) |case| try testing.expectEqualStrings(case[3], try c.choose(all, case[0], case[1], case[2]));
}

test "a_mock_command_that_names_no_scenario_gets_the_list_of_those_the_agent_offers" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    for (Agent.ALL) |agent| {
        const several: [2][]const u8 = if (agent == .claude)
            .{ "/mock:p", "「/mock:p」で始まるシナリオが、いくつかあります。" }
        else
            .{ "/mock:w-", "「/mock:w-」というシナリオはありません。" };
        const cases = [_][2][]const u8{
            .{ "/mock:nope", "「/mock:nope」というシナリオはありません。" },
            .{ "/mock:", "「/mock:」というシナリオはありません。" },
            several,
            .{ "  /mock:zz 長い 許可", "「/mock:zz」というシナリオはありません。" },
        };
        for (cases) |case| {
            const r = try c.reply(case[0], 0, agent);
            try testing.expectEqual(1, r.steps.len);
            const said = r.steps[0].text;
            try testing.expect(std.mem.startsWith(u8, said, case[1]));
            const offered = try sc.all().offered(a, agent);
            var lines = std.mem.splitScalar(u8, said, '\n');
            var i: usize = 0;
            while (lines.next()) |l| {
                if (!std.mem.startsWith(u8, l, "- `/mock:")) continue;
                const s = offered[i];
                try testing.expectEqualStrings(try std.fmt.allocPrint(a, "- `/{s}`（{s}）：{s}", .{ try s.command(a), s.name, s.description }), l);
                i += 1;
            }
            try testing.expectEqual(offered.len, i);
            try testing.expect(r.usage.output > 40);
        }
    }
    // Not where it is not offered: the plan is none of Codex's.
    const plan = try c.reply("/mock:plan", 0, .codex);
    try testing.expectEqual(1, plan.steps.len);
    try testing.expect(std.mem.startsWith(u8, plan.steps[0].text, "「/mock:plan」というシナリオはありません。"));
    try testing.expect(!has(plan.steps[0].text, "/mock:plan`"));
    // Not a /mock:…: as before.
    const ask = try c.reply("/ask", 0, .claude);
    try testing.expectEqualStrings("ls", ask.steps[1].command.command);
}

/// The answers and the sample conversation as `replies.json` keeps them, the figures as "<figures.md>".
fn hide(v: *json.Value) void {
    switch (v.*) {
        .string => |s| if (std.mem.eql(u8, s, figures())) {
            v.* = .{ .string = "<figures.md>" };
        },
        .array => |arr| for (arr.items) |*item| hide(item),
        .object => |o| for (o.values()) |*item| hide(item),
        else => {},
    }
}

fn stepJson(a: Allocator, s: Step) !json.Value {
    return switch (s) {
        .text => |t| json.from(a, .{ .text = t }),
        .command => |x_| json.from(a, .{ .command = x_.command, .output = x_.output, .ask = x_.ask }),
        .tool => |x_| json.from(a, .{ .tool = x_.name, .input = x_.input, .output = x_.output }),
        .call => |x_| json.from(a, .{ .call = x_.tool, .input = x_.input, .may_refuse = x_.may_refuse }),
        .wait => |x_| json.from(a, .{ .wait = x_.waits_for, .then = x_.then }),
        .automation => |args| json.from(a, .{ .automation = args }),
        .question => |q| json.from(a, .{ .question = q }),
        .plan => |p| json.from(a, .{ .plan = p }),
        .image => |rel| json.from(a, .{ .image = rel }),
        .send_file => |x_| json.from(a, .{ .send_file = x_.files, .caption = x_.caption }),
        .background => |b| json.from(a, .{ .background = b.command, .output = b.output, .description = b.description }),
        .subagent => |x_| json.from(a, .{ .subagent = x_.description, .type = x_.kind, .prompt = x_.prompt, .result = x_.result, .in_background = x_.background }),
        .older_page_error => |m| json.from(a, .{ .older_page_error = m }),
        .plan_mode => |on| json.from(a, .{ .plan_mode = on }),
        .limit => |l| json.from(a, .{ .limit = l }),
        .fail => |m| json.from(a, .{ .fail = m }),
    };
}

fn expectJson(a: Allocator, want: json.Value, got: json.Value) !void {
    if (want.eql(got)) return;
    try testing.expectEqualStrings(try json.prettyAlloc(a, want), try json.prettyAlloc(a, got));
    return error.TestExpectedEqual;
}

test "the_answers_by_the_words_and_the_sample_conversation_are_as_they_were" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const kept = try json.parse(a, embed.mock_replies_json);
    for (Agent.ALL) |agent| {
        for (kept.get("replies").?.array.items) |want| {
            const prompt = want.get("prompt").?.string;
            const n: usize = @intCast(want.get("n").?.int);
            const r = try c.reply(prompt, n, agent);
            var steps: json.Array = .empty;
            for (r.steps) |s| try steps.append(a, try stepJson(a, s));
            var got = try json.from(a, .{ .prompt = prompt, .n = n, .steps = json.Value{ .array = steps }, .usage = r.usage });
            hide(&got);
            try expectJson(a, want, got);
        }
        var sample = try (try sc.sampleConversation(a, "s1", "/w", 10_000_000, agent)).toJson(a);
        hide(&sample);
        try expectJson(a, kept.get("sample").?, sample);
    }
}

fn allText(r: sc.Reply) ![]const u8 {
    try testing.expectEqual(1, r.steps.len);
    return r.steps[0].text;
}

test "the_words_of_a_message_choose_its_scenario_and_the_fallback_tells_of_the_slash_and_the_words" {
    var c: Ctx = .init();
    defer c.deinit();
    var asks = false;
    for ((try c.reply("許可をください", 0, .claude)).steps) |s| if (s == .command and s.command.ask) {
        asks = true;
    };
    try testing.expect(asks);
    const err = try c.reply("Show me an ERROR", 0, .claude);
    try testing.expectEqualStrings(t_.failMessage(), err.steps[err.steps.len - 1].fail);
    const long = std.mem.trimEnd(u8, t_.file("long.md"), " \t\r\n");
    try testing.expectEqualStrings(long, try allText(try c.reply("長い返事を", 0, .claude)));
    for ([_][]const u8{ "図を見せて", "Show me the VISUALS", "gasho-ui のブロックを" }) |text|
        try testing.expectEqualStrings(figures(), try allText(try c.reply(text, 0, .claude)));
    // The first in their order comes first.
    try testing.expectEqualStrings(long, try allText(try c.reply("長い返事で、図も", 0, .claude)));
    const hello = try c.reply("こんにちは", 0, .claude);
    try testing.expectEqualStrings("ls", hello.steps[1].command.command);
    try testing.expect(!hello.steps[1].command.ask);
    for ([_][]const u8{ "「/」", "/mock:", "「許可」", "「図」", "「工程」", "「画像」" }) |part|
        try testing.expect(has(hello.steps[2].text, part));
}

// 4rtofl/Gasho.Daemon#512: it has words of others too, as of the limit it is handed on for.
test "a_session_that_is_told_what_it_goes_on_with_takes_the_results_of_the_subtasks" {
    var c: Ctx = .init();
    defer c.deinit();
    // orchestration/handoff.rs's Story::told (the system area's).
    const told = "Gasho からの引き継ぎです。このフォルダーで作業していたセッション「エラーの直し」は、利用枠のために交代し（Codex の 5 時間の利用枠の上限に達しました）、利用者が、あなたを新しい司令塔に選びました。下の記録を読んで、残りの作業を続けてください。\n\n## 当初の目的（利用者のはじめの指示）\n\n長い図の工程を許可してほしい\n\n## 任せてあるサブタスク\n\n（ありません）";
    for (Agent.ALL) |agent| {
        const r = try c.reply(told, 0, agent);
        try testing.expectEqualStrings("orchestration_collect", r.steps[1].call.tool);
    }
}

// The scenario of the images: the PNG written in the session's folder before the text, then a text with it, an image of
// the web at a commit, and one of a file that is not there. Its order is before the figures'.
test "the_images_are_a_png_written_in_the_folder_one_of_the_web_and_one_not_there" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const io = testing.io;
    for (Agent.ALL) |agent| for ([_][]const u8{ "画像を見せて", "Show me an IMAGE", "/mock:images", "図と画像" }) |text| {
        const r = try c.reply(text, 0, agent);
        try testing.expectEqual(2, r.steps.len);
        const rel = r.steps[0].image;
        try testing.expectEqualStrings("gasho-mock/mock-image.png", rel);
        var found: [3][]const u8 = undefined;
        var n: usize = 0;
        var parts = std.mem.splitSequence(u8, r.steps[1].text, "![");
        _ = parts.next();
        while (parts.next()) |part| {
            const at = std.mem.find(u8, part, "](") orelse continue;
            const rest = part[at + 2 ..];
            const end = std.mem.findScalar(u8, rest, ')') orelse continue;
            try testing.expect(n < 3);
            found[n] = rest[0..end];
            n += 1;
        }
        try testing.expectEqual(3, n);
        try testing.expectEqualStrings(rel, found[0]);
        try testing.expect(std.mem.startsWith(u8, found[1], "https://raw.githubusercontent.com/4rtofl/Gasho.Web/"));
        var segments = std.mem.splitScalar(u8, found[1], '/');
        for (0..5) |_| _ = segments.next();
        const sha = segments.next().?;
        try testing.expectEqual(40, sha.len);
        for (sha) |ch| try testing.expect(std.ascii.isHex(ch));
        try testing.expectEqualStrings("gasho-mock/missing-image.png", found[2]);
    };

    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    try sc.writeImage(a, io, t.path, "gasho-mock/mock-image.png", &why);
    const png = try fs.readFile(a, io, try t.join(a, "gasho-mock/mock-image.png"));
    try testing.expectEqualSlices(u8, sc.IMAGE, png);
    // A PNG of 192 × 120: its signature, then IHDR with the width and the height.
    try testing.expect(std.mem.startsWith(u8, png, "\x89PNG\r\n\x1a\n"));
    try testing.expectEqualStrings("IHDR", png[12..16]);
    try testing.expectEqual(192, std.mem.readInt(u32, png[16..20], .big));
    try testing.expectEqual(120, std.mem.readInt(u32, png[20..24], .big));
    try testing.expect(std.mem.endsWith(u8, png, &.{ 0, 0, 0, 0, 'I', 'E', 'N', 'D', 0xAE, 0x42, 0x60, 0x82 }));
    // The one not there is not written.
    try testing.expect(!fs.exists(io, try t.join(a, "gasho-mock/missing-image.png")));
    // Not known, or not a folder: refused, and the mock goes on.
    try testing.expectError(error.Failed, sc.writeImage(a, io, "", "gasho-mock/mock-image.png", &why));
    const file = try t.join(a, "a-file");
    try fs.write(io, file, "", .{});
    try testing.expectError(error.Failed, sc.writeImage(a, io, file, "gasho-mock/mock-image.png", &why));
}

// The scenario of the steps: set_steps before the work and as each step starts, a command in each step, the steps all
// done before the last words; each list one that set_steps takes, as Gasho's MCP server answers it.
test "the_steps_are_written_with_set_steps_before_the_work_and_as_each_step_starts" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    for ([_][]const u8{ "工程に分けて", "Use STEPS", "stepper を見せて" }) |text| {
        var written = false;
        for ((try c.reply(text, 0, .codex)).steps) |s| if (s == .tool and std.mem.eql(u8, s.tool.name, "set_steps")) {
            written = true;
        };
        try testing.expect(written);
    }
    const r = try c.reply("工程に分けて調べて", 0, .codex);
    const kinds = [_]std.meta.Tag(Step){ .text, .tool, .command, .tool, .command, .tool, .tool, .text };
    try testing.expectEqual(kinds.len, r.steps.len);
    for (kinds, r.steps) |k, s| try testing.expectEqual(k, std.meta.activeTag(s));
    var done: usize = 0;
    for (r.steps) |s| if (s == .tool) {
        const taken = (try steps_tool.check(a, s.tool.input)).ok;
        try testing.expectEqualStrings((try steps_tool.answer(a, s.tool.input)).text, s.tool.output);
        try testing.expectEqual(3, taken.count);
        try testing.expectEqual(done, taken.completed);
        done += 1;
    };
    try testing.expectEqual(4, done);
}

test "the_figures_are_every_component_of_the_catalog_as_visual_check_gives_them_and_a_last_one_it_refuses" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    var blocks: std.ArrayList([]const u8) = .empty;
    var parts = std.mem.splitSequence(u8, figures(), "```" ++ visuals.VISUAL_LANG ++ "\n");
    _ = parts.next();
    while (parts.next()) |rest| try blocks.append(a, rest[0..std.mem.find(u8, rest, "\n```").?]);
    const wrong = blocks.pop().?;
    var shown: std.array_hash_map.String(void) = .empty;
    for (blocks.items) |text| {
        const r = try visuals.checkVisual(a, text, true);
        try testing.expect(r.ok and r.warnings.len == 0);
        try testing.expectEqualStrings(try std.fmt.allocPrint(a, "```" ++ visuals.VISUAL_LANG ++ "\n{s}\n```", .{text}), r.block.?);
        // The numbers are made up, and each figure says so.
        const v = try json.parse(a, text);
        try testing.expect(has(v.get("source").?.string, "見本"));
        if (r.component) |name| try shown.put(a, name, {});
    }
    // A component added to the catalog needs its figure here (scenarios/figures.md).
    try testing.expectEqual(visuals.CATALOG.len, shown.count());
    for (visuals.CATALOG) |e| try testing.expect(shown.contains(e.id));
    const r = try visuals.checkVisual(a, wrong, true);
    try testing.expect(!r.ok and r.errors.len > 0);
    // The daemon cuts a text of 40,000 characters (MAX_TEXT of transcript.rs and codex_map.rs).
    try testing.expect(sc.chars(figures()) < 40_000);
}

// 4rtofl/Gasho.Daemon#410: each of the interactive cards is checked before the reply that places it.
test "the_scenarios_of_cards_place_a_text_that_g2_check_passed_and_one_places_tickets_that_did_not" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    for (Agent.ALL) |agent| for (IDS) |id| {
        if (!std.mem.startsWith(u8, id, "g2-")) continue;
        const r = try c.reply(try std.fmt.allocPrint(a, "/mock:{s}", .{id}), 0, agent);
        try testing.expectEqual(2, r.steps.len);
        const tool = r.steps[0].tool;
        const said = r.steps[1].text;
        try testing.expectEqualStrings("g2_check", tool.name);
        var cards: cards_mod.Cards = .{};
        defer cards.deinit(testing.allocator);
        try cards.add(testing.allocator, tool.input.get("source").?.string);
        var entries = [_]protocol.TranscriptEntry{.{
            .uuid = "a",
            .role = .assistant,
            .blocks = try a.dupe(protocol.TranscriptBlock, &.{.{ .text = .{ .text = said, .cards = null } }}),
        }};
        try cards.attach(a, &entries);
        const attached = entries[0].blocks[0].text.cards;
        const placed = try cards_mod.tickets(a, said);
        if (std.mem.eql(u8, id, "g2-wrong")) {
            try testing.expect(std.mem.startsWith(u8, tool.output, "置けません。") and has(tool.output, "5:"));
            try testing.expectEqual(2, placed.len);
            try testing.expect(attached == null);
        } else {
            try testing.expectEqual(1, placed.len);
            try testing.expectEqual(1, attached.?.len);
            try testing.expect(has(tool.output, try std.fmt.allocPrint(a, "[g2:{s}]", .{attached.?[0].ticket})));
        }
    };
}

test "the_scenarios_that_wait_are_chosen_from_the_slash_and_say_what_was_answered" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    for ([_][]const u8{ "wait", "question", "plan" }) |id| {
        const s = sc.all().get(id).?;
        try testing.expect(s.words.len == 0 and s.sample == null);
    }
    const Tag = std.meta.Tag(Step);
    for (Agent.ALL) |agent| {
        // A command, the wait, then a long text of many lines and a list, which ends the turn.
        const r = try c.reply("/mock:wait", 0, agent);
        const want = [_]Tag{ .text, .command, .wait, .text };
        try testing.expectEqual(want.len, r.steps.len);
        for (want, r.steps) |k, s| try testing.expectEqual(k, std.meta.activeTag(s));
        var lines = std.mem.splitScalar(u8, std.mem.trimEnd(u8, r.steps[3].text, "\n"), '\n');
        var n: usize = 0;
        var items: usize = 0;
        while (lines.next()) |l| {
            n += 1;
            if (std.mem.startsWith(u8, l, "- ")) items += 1;
        }
        try testing.expect(n >= 10 and items >= 3);
        // The texts after the question quote what was answered.
        const q = try c.reply("/mock:question", 0, agent);
        var after = false;
        for (q.steps) |s| {
            if (after and s == .text) {
                try testing.expect(has(s.text, "{answer}"));
                try testing.expect(has(try sc.answered(a, s.text, "表"), "「表」"));
            }
            if (s == .question) after = true;
        }
        try testing.expect(after);
    }
    const plan = try c.reply("/mock:plan", 0, .claude);
    const want = [_]Tag{ .text, .plan, .text, .command, .text };
    try testing.expectEqual(want.len, plan.steps.len);
    for (want, plan.steps) |k, s| try testing.expectEqual(k, std.meta.activeTag(s));
    // The command of the wait is one that its text cannot break.
    const words = (try shlex.split(a, try sc.waitCommand(a, "CI 'の' 結果", "直す \"すぐ\""))).?;
    const expected = [_][]const u8{ "gasho-daemon", "session", "wait", "--for", "CI 'の' 結果", "--then", "直す \"すぐ\"" };
    try testing.expectEqual(expected.len, words.len);
    for (expected, words) |e, w| try testing.expectEqualStrings(e, w);
}

test "the_same_message_gets_the_same_answer_and_the_context_grows_turn_by_turn" {
    var c: Ctx = .init();
    defer c.deinit();
    const x1 = try c.reply("やあ", 1, .antigravity);
    const x2 = try c.reply("やあ", 1, .antigravity);
    try testing.expectEqual(x1.usage, x2.usage);
    try testing.expectEqual(x1.steps.len, x2.steps.len);
    for (x1.steps, x2.steps) |p, q| try expectJson(c.al(), try stepJson(c.al(), p), try stepJson(c.al(), q));
    try testing.expect((try c.reply("やあ", 2, .antigravity)).usage.total() > x1.usage.total());
}

test "a_text_is_written_in_pieces_that_make_it_whole" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const long = std.mem.trimEnd(u8, t_.file("long.md"), " \t\r\n");
    const p = try sc.pieces(a, long);
    try testing.expect(p.len > 5);
    try testing.expectEqualStrings(long, try std.mem.concat(a, u8, p));
    for (p) |piece| try testing.expect(sc.chars(piece) <= 24);
    // The figures, many times longer, in pieces enough to see a block half written, yet not for minutes.
    const f = try sc.pieces(a, figures());
    try testing.expect(f.len >= 200 and f.len <= 240);
    try testing.expectEqualStrings(figures(), try std.mem.concat(a, u8, f));
}

test "the_sample_conversation_has_a_plain_answer_an_allowed_command_the_figures_the_steps_and_an_error" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const conv = try sc.sampleConversation(a, "s1", "/w", 10_000_000, .claude);
    const turns = conv.turns.items;
    try testing.expectEqual(5, turns.len);
    try testing.expectEqual(sc.Outcome.completed, turns[0].outcome);
    var allowed = false;
    for (turns[1].events.items) |e| if (e == .command and std.mem.eql(u8, e.command.command, t_.askedCommand()) and std.mem.eql(u8, e.command.status, "completed")) {
        allowed = true;
    };
    try testing.expect(allowed);
    try testing.expectEqual(1, turns[2].events.items.len);
    try testing.expectEqualStrings(figures(), turns[2].events.items[0].text.text);
    var set: usize = 0;
    for (turns[3].events.items) |e| if (e == .tool and std.mem.eql(u8, e.tool.name, "set_steps")) {
        set += 1;
    };
    try testing.expectEqual(4, set);
    try testing.expectEqual(sc.Outcome.failed, turns[4].outcome);
    try testing.expectEqualStrings(t_.failMessage(), turns[4].@"error".?);
    try testing.expectEqualStrings(sc.SAMPLE_TITLE, conv.name.?);
    // Each sample is answered as its words choose.
    for (turns) |t| {
        const again = try sc.sampleTurn(a, t.prompt, 0, t.id, 0, .claude);
        try testing.expectEqual(t.events.items.len, again.events.items.len);
        for (t.events.items, again.events.items) |p, q| try expectJson(a, try p.toJson(a), try q.toJson(a));
    }
}

test "a_store_keeps_a_conversation_by_its_id_and_refuses_an_id_that_is_a_path" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.al();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    const store: sc.Store = .{ .dir = t.path };
    const conv = try sc.sampleConversation(a, "abc-1", "/w", 10_000_000, .codex);
    try store.save(a, io, conv, &why);
    const loaded = (try store.load(a, io, "abc-1")).?;
    try expectJson(a, try conv.toJson(a), try loaded.toJson(a));
    const all = try store.all(a, io);
    try testing.expectEqual(1, all.len);
    try expectJson(a, try conv.toJson(a), try all[0].toJson(a));
    try testing.expect(try store.load(a, io, "../x") == null);
    try testing.expectError(error.Failed, store.save(a, io, sc.Conversation.new("../x", "/w", 0), &why));
}
