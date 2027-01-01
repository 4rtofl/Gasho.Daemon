// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! orchestration/tests.rs and orchestration/handoff/tests.rs: the tools as the sessions are told of them, the data the
//! tools go by, and what a session that takes work on is told.

const std = @import("std");
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const codec = @import("../proto/codec.zig");
const p = @import("../proto/protocol.zig");
const control = @import("../core/control.zig");
const mcp = @import("../visual/mcp.zig");
const input = @import("../session/input.zig");
const profiles = @import("orchestration_profiles.zig");
const tools = @import("orchestration_tools.zig");
const story = @import("orchestration_story.zig");
const Message = @import("../plugins/messages.zig").Message;

const RULE_TEXT = mcp.ORCHESTRATION_RULE_TEXT;

fn has(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) == null) {
        std.debug.print("\"{s}\" is not in:\n{s}\n", .{ part, text });
        return error.TestExpectedContains;
    }
}

fn parse(a: Allocator, text: []const u8) !json.Value {
    return json.parse(a, text);
}

fn guideOf(a: Allocator, settings: []const u8) !profiles.Guide {
    return profiles.Guide.init(a, try codec.fromJson(p.OrchestrationSettings, a, try parse(a, settings)));
}

/// The value at `path` ("inputSchema.properties.tasks"); a number is an index.
fn at(v: json.Value, path: []const u8) json.Value {
    var x = v;
    var parts = std.mem.splitScalar(u8, path, '.');
    while (parts.next()) |k| {
        x = if (std.fmt.parseInt(usize, k, 10)) |i| x.array.items[i] else |_| x.get(k).?;
    }
    return x;
}

fn str(v: json.Value, path: []const u8) []const u8 {
    return at(v, path).string;
}

fn toolList(a: Allocator) !json.Value {
    return parse(a, tools.LIST);
}

const EFFORT_OF_TASKS = "1.inputSchema.properties.tasks.items.properties.";

test "every_candidate_of_a_role_has_a_note_and_is_there_once" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const guide = try profiles.Guide.init(a, .{});
    for ((try profiles.defaults(a)).roles) |r| {
        try testing.expect(r.candidates.len > 0);
        for (r.candidates, 0..) |c, i| {
            for (r.candidates[0..i]) |other| try testing.expect(other.agent != c.agent or !std.mem.eql(u8, other.model, c.model));
            const x = guide.profile(c.agent, null, c.model) orelse return error.TestNoProfile;
            try testing.expect(x.tags.len > 0 and x.note.len > 0);
        }
    }
    // A model whose makers say nothing of it that Gasho knows has none, and Qwen Code's are the person's own.
    try testing.expect(guide.profile(.claude, null, "claude-mythos-5-2") == null);
    try testing.expect(guide.profile(.qwen, null, "qwen4-coder") == null);
    try testing.expect(guide.role("設計") != null and guide.role("調査") == null);
}

test "the_roles_have_their_first_models_and_recommended_effort_levels_in_the_order_of_the_work" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const expected = [_]struct { []const u8, p.AgentKind, []const u8, ?[]const u8, ?[]const u8 }{
        .{ "コード調査", .claude, "opus", "low", null },
        .{ "設計", .antigravity, "gemini-4-neon", "high", null },
        .{ "設計レビュー", .codex, "gpt-6.3-astra", "medium", null },
        .{ "実装", .claude, "opus", "medium", "xhigh" },
        .{ "コードレビュー", .codex, "gpt-6.3-astra", "medium", null },
        .{ "UI・フロントエンド", .codex, "gpt-6.3-astra", null, null },
        .{ "軽量作業", .claude, "haiku", null, null },
    };
    const roles = (try profiles.defaults(a)).roles;
    try testing.expectEqual(expected.len, roles.len);
    for (expected, roles) |e, r| {
        try testing.expectEqualStrings(e[0], r.name);
        try testing.expectEqual(e[1], r.candidates[0].agent);
        try testing.expectEqualStrings(e[2], r.candidates[0].model);
        const got: ?[]const u8 = if (r.recommended) |x| @tagName(x.effort) else null;
        try testing.expectEqualDeep(e[3], got);
        const hard: ?[]const u8 = if (r.recommended) |x| (if (x.hard) |h| @tagName(h) else null) else null;
        try testing.expectEqualDeep(e[4], hard);
    }
}

test "what_another_version_knows_and_this_one_does_not_leaves_the_rest_of_the_settings_as_they_are" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const guide = try guideOf(a,
        \\{"added":{"x":1},"commander":{"agent":"claude","added":1},
        \\"models":[{"agent":"claude","model":"opus","tags":["設計"],"note":"","added":1}],
        \\"roles":[{"name":"別の版の役割","effort":"high"},
        \\{"name":"実装","effort":"ultra","added":1,"candidates":[{"agent":"another","model":"x"},
        \\{"agent":"codex","model":"gpt-6.2-sol","effort":"ultra","added":1}]}]}
    );
    try testing.expectEqual((try profiles.defaults(a)).roles.len + 1, guide.roles.len);
    const own = guide.role("別の版の役割").?;
    try testing.expectEqual(p.OrchestrationEffort.high, own.effort);
    try testing.expectEqual(0, own.candidates.len);
    const role = guide.role("実装").?;
    try testing.expectEqual(p.OrchestrationEffort.recommended, role.effort);
    try testing.expectEqual(2, role.candidates.len);
    try testing.expectEqualStrings("gpt-6.2-sol", role.candidates[1].model);
    try testing.expect(role.candidates[1].effort == null);
    const tags = guide.profile(.claude, null, "opus").?.tags;
    try testing.expectEqual(1, tags.len);
    try testing.expectEqualStrings("設計", tags[0]);
}

test "the_shares_of_the_limits_are_those_the_person_set_and_else_gashos" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_]struct { []const u8, i64, i64 }{
        .{ "{}", 90, 95 },
        .{ "{\"limits\":{}}", 90, 95 },
        .{ "{\"limits\":{\"worker\":70,\"added\":1}}", 70, 95 },
        .{ "{\"limits\":{\"worker\":1,\"commander\":100}}", 1, 100 },
        // Not a share a limit can be spared from.
        .{ "{\"limits\":{\"worker\":0,\"commander\":101}}", 90, 95 },
    }) |x| {
        const limits = (try guideOf(a, x[0])).limits;
        try testing.expectEqual(x[1], limits.worker);
        try testing.expectEqual(x[2], limits.commander);
    }
}

fn takes(comptime T: type, a: Allocator, text: []const u8) !bool {
    var why: Why = .{};
    _ = T.read(a, try parse(a, text), &why) catch |e| switch (e) {
        error.Failed => return false,
        else => return e,
    };
    return true;
}

test "the_calls_take_what_their_schemas_say_and_nothing_else" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const list = try toolList(a);
    try testing.expectEqual(tools.NAMES.len, list.array.items.len);
    for (tools.NAMES, list.array.items) |n, t| try testing.expectEqualStrings(n, str(t, "name"));
    const tasks = at(list, "1.inputSchema.properties.tasks");
    try testing.expectEqual(@as(i64, tools.MAX_TASKS), at(tasks, "maxItems").int);
    // The person can add roles while a session runs: what they are now, orchestration_roster says.
    const role = at(tasks, "items.properties.role");
    try testing.expectEqualStrings("string", str(role, "type"));
    try testing.expect(role.get("enum") == null);
    try testing.expectEqual(@as(i64, tools.MAX_WAIT_SECONDS), at(list, "2.inputSchema.properties.waitSeconds.maximum").int);

    const whole =
        \\{"tasks":[{"prompt":"調べる","isolation":"read","name":"調査","role":"設計","agent":"codex",
        \\"model":"gpt-6.3-astra","account":"a","effort":"high","folder":"/other","includeUncommitted":true}]}
    ;
    const said = at(try parse(a, whole), "tasks.0").object;
    const schema = at(tasks, "items.properties").object;
    try testing.expectEqual(schema.count(), said.count());
    for (said.keys()) |k| try testing.expect(schema.get(k) != null);
    var why: Why = .{};
    const d = try tools.Delegate.read(a, try parse(a, whole), &why);
    try testing.expect(d.tasks[0].isolation == .read);
    try testing.expectEqual(@as(?p.AgentKind, .codex), d.tasks[0].agent);
    // What an older gasho-daemon would refuse in the file of what the subtasks were given is not kept there.
    const kept = try d.tasks[0].toJson(a);
    try testing.expect(d.tasks[0].include_uncommitted and kept.get("includeUncommitted") == null);
    for ([_][]const u8{
        "{\"tasks\":[{\"prompt\":\"x\"}]}",
        "{\"tasks\":[{\"prompt\":\"x\",\"isolation\":\"none\"}]}",
        // What it may do is not the caller's to say.
        "{\"tasks\":[{\"prompt\":\"x\",\"isolation\":\"read\",\"cwd\":\"/\"}]}",
        "{\"tasks\":[{\"prompt\":\"x\",\"isolation\":\"read\",\"permissionMode\":\"bypassPermissions\"}]}",
    }) |wrong| try testing.expect(!try takes(tools.Delegate, a, wrong));
    const c = try tools.Collect.read(a, try parse(a, "{\"sessions\":[\"s\"],\"waitSeconds\":5}"), &why);
    try testing.expectEqual(1, c.sessions.?.len);
    try testing.expectEqual(@as(?u64, 5), c.wait_seconds);
    try testing.expect((try tools.Collect.read(a, json.empty_object, &why)).sessions == null);
}

test "a_session_is_told_when_the_effort_level_is_its_own_to_choose" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const list = try toolList(arena.allocator());
    for ([_][]const u8{ str(list, "0.description"), str(list, EFFORT_OF_TASKS ++ "effort.description"), RULE_TEXT }) |said| {
        try has(said, "recommended");
        try has(said, "固定");
        try has(said, "hard");
    }
}

test "a_session_is_told_how_the_rest_of_a_long_reply_is_read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const collect = at(try toolList(a), "2");
    try has(str(collect, "description"), "replyCut");
    try testing.expectEqualStrings("integer", str(collect, "inputSchema.properties.replyFrom.type"));
    try testing.expect(std.mem.find(u8, str(collect, "inputSchema.properties.sessions.description"), "長く読める") == null);
    try has(RULE_TEXT, "replyCut");
    try testing.expect(try takes(tools.Collect, a, "{\"sessions\":[\"s\"],\"replyFrom\":6000}"));
}

test "a_session_is_told_how_to_take_the_results_as_they_come" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const collect = at(try toolList(a), "2");
    for (at(collect, "inputSchema.properties.waitFor.enum").array.items) |each| {
        try testing.expect(try takes(tools.Collect, a, try std.fmt.allocPrint(a, "{{\"waitFor\":\"{s}\"}}", .{each.string})));
    }
    try testing.expect(!try takes(tools.Collect, a, "{\"waitFor\":\"first\"}"));
    for ([_][]const u8{ str(collect, "description"), RULE_TEXT }) |said| {
        try has(said, "waitFor");
        try has(said, "残りの子の ID だけ");
    }
}

test "a_session_is_told_to_give_the_folder_of_another_repository_and_which_sessions_can" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const list = try toolList(arena.allocator());
    try has(RULE_TEXT, "別のリポジトリ");
    const said = str(list, EFFORT_OF_TASKS ++ "folder.description");
    for ([_][]const u8{ "別のリポジトリ", "絶対パス", "auto", "danger-full-access" }) |word| try has(said, word);
}

test "a_session_is_told_that_its_uncommitted_changes_are_not_in_a_worktree_and_where_it_reads_which" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const list = try toolList(arena.allocator());
    for ([_][]const u8{ str(list, EFFORT_OF_TASKS ++ "isolation.description"), RULE_TEXT }) |said| {
        try has(said, "コミットしていない変更は入らない");
        try has(said, "notIncluded");
    }
}

test "a_session_is_told_how_to_give_its_uncommitted_changes_and_how_to_take_only_what_was_changed_after" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const list = try toolList(arena.allocator());
    for ([_][]const u8{ str(list, EFFORT_OF_TASKS ++ "includeUncommitted.description"), RULE_TEXT }) |said| {
        try has(said, "base");
        try has(said, "マージ");
        // Not that of the session itself, when it gave the folder of another one.
        try has(said, "任せた元のリポジトリ");
    }
    for ([_][]const u8{ "このセッションのリポジトリ", "このセッションのフォルダーに" }) |not| {
        try testing.expect(std.mem.find(u8, RULE_TEXT, not) == null);
    }
    try has(RULE_TEXT, "includeUncommitted");
    try has(RULE_TEXT, "git apply");
}

test "a_session_is_told_what_a_usage_limit_does_to_the_work_it_gives" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const list = try toolList(arena.allocator());
    for ([_]struct { usize, []const []const u8 }{
        .{ 0, &.{"limit"} },
        .{ 1, &.{ "rerouted", "limit", "リセット" } },
        .{ 2, &.{"rerouted"} },
    }) |x| {
        const description = str(list.array.items[x[0]], "description");
        for (x[1]) |word| {
            try has(description, "利用枠");
            try has(description, word);
        }
    }
}

test "a_session_is_told_the_roles_in_the_order_of_the_work_that_ends_in_code" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const roles = (try profiles.defaults(a)).roles;
    var names: [5][]const u8 = undefined;
    for (&names, roles[0..5]) |*to, r| to.* = r.name;
    try has(RULE_TEXT, try std.mem.join(a, " → ", &names));
}

test "a_session_goes_on_without_an_answer_and_may_keep_small_work_and_what_it_was_given_as_a_subagent" {
    for ([_][]const u8{ "返事を待たずに進めてよい", "小さな作業は、任せない判断でよい", "Subagent は、この 3 つをせず" }) |said| {
        try has(RULE_TEXT, said);
    }
}

test "a_session_is_told_to_have_the_fixes_of_a_code_review_reviewed_again_before_it_is_done" {
    for ([_][]const u8{
        "重大な指摘（High など）を直したら",
        "直した差分だけを、もう一度コードレビューに任せてから完了とする",
        "元の指摘と、直した差分の見方",
        "軽い指摘だけなら、再レビューを省いてよい",
    }) |said| try has(RULE_TEXT, said);
}

test "a_session_is_told_to_show_what_is_left_at_the_end_and_to_clean_up_only_when_the_person_says_so" {
    for ([_][]const u8{
        "結果をすべて受け取り、取り込みを終えたら",
        "取り込んだもの・取り込んでいないもの",
        "残っている worktree・ブランチ・子のセッション",
        "片付けるかを聞く",
        "返事があるまで片付けない",
        "取り込んでいない変更のあるものは、そう伝えて残す",
    }) |said| try has(RULE_TEXT, said);
}

test "a_session_is_told_the_commands_that_clean_up_and_when_a_worktree_needs_force" {
    for ([_]struct { []const u8, []const u8 }{
        .{ "worktree remove", control.worktree_usage },
        .{ "session remove", control.session_usage },
    }) |x| {
        var buf: [64]u8 = undefined;
        try has(x[1], try std.fmt.bufPrint(&buf, "  {s} <", .{x[0]}));
        try has(RULE_TEXT, try std.fmt.bufPrint(&buf, "gasho-daemon {s} <", .{x[0]}));
    }
    try has(control.worktree_usage, "[--force]");
    for ([_][]const u8{ "リモートに無いコミット", "取り込んだと確かめたものだけ、--force を付ける", "ブランチは残る", "Codex なら" }) |said| {
        try has(RULE_TEXT, said);
    }
}

// ---- what the session that takes the work on is told (orchestration/handoff/tests.rs) --------------------------------

const LIMIT: p.OrchestrationLimit = .{ .agent = .claude, .account = "home", .window = .{ .minutes = 300 }, .kind = .reached };

fn spoken(role: []const u8, text: []const u8) Message {
    return .{ .id = null, .role = role, .text = text, .at = null };
}

fn given(a: Allocator, n: usize, now: []const u8, branch: ?[]const u8) !story.Given {
    return .{
        .id = try std.fmt.allocPrint(a, "s-{d}", .{n}),
        .name = try std.fmt.allocPrint(a, "作業 {d}", .{n}),
        .on = "Codex の gpt-6.2-sol",
        .state = now,
        .branch = branch,
    };
}

test "the_new_session_is_told_what_the_work_is_for_its_steps_its_subtasks_and_what_was_said_last" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const work: story.Story = .{
        .name = "入口の直し",
        .limit = LIMIT,
        .goal = "入口を直してほしい",
        .steps = try parse(a,
            \\{"steps":[{"title":"調べる","status":"completed"},{"title":"直す","status":"in_progress"},
            \\{"title":"試す","status":"pending"}]}
        ),
        .subtasks = &.{ try given(a, 1, "返答を終えている", null), try given(a, 2, "作業中", "fix-1a2b3c") },
        .said = &.{ spoken("user", "続けて"), spoken("assistant", "2 つ任せました") },
    };
    const text = try work.told(a);
    // No agent takes it for a command.
    try testing.expect(std.mem.startsWith(u8, text, "Gasho からの引き継ぎです。"));
    var from: usize = 0;
    for ([_][]const u8{
        "「入口の直し」",
        "Claude Code の 5 時間の利用枠の上限に達しています",
        "## 当初の目的",
        "入口を直してほしい",
        "## 工程",
        "- 終わった：調べる\n- 作業中：直す\n- これから：試す",
        "## 任せてあるサブタスク",
        "- 「作業 2」（Codex の gpt-6.2-sol）：作業中。ブランチ fix-1a2b3c。ID s-2",
        "- 「作業 1」（Codex の gpt-6.2-sol）：返答を終えている。ID s-1",
        "orchestration_collect",
        "## 直近のやりとり",
        "### 利用者\n\n続けて\n\n### 前のセッション\n\n2 つ任せました",
    }) |part| {
        const found = std.mem.find(u8, text[from..], part) orelse {
            std.debug.print("{s} is not there, or not in its place: {s}\n", .{ part, text });
            return error.TestExpectedContains;
        };
        from += found;
    }
}

fn repeat(a: Allocator, c: []const u8, n: usize) ![]const u8 {
    const out = try a.alloc(u8, c.len * n);
    for (0..n) |i| @memcpy(out[i * c.len ..][0..c.len], c);
    return out;
}

test "what_is_not_known_is_said_so_and_a_long_conversation_fits_in_one_input" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const none = try (story.Story{ .name = "x", .limit = LIMIT }).told(a);
    try testing.expectEqual(3, std.mem.count(u8, none, "（記録がありません）"));
    try testing.expectEqual(1, std.mem.count(u8, none, "（ありません）"));

    var steps: json.Array = .empty;
    for (0..100) |n| {
        var step: json.Value = json.empty_object;
        try json.put(a, &step, "title", .{ .string = try std.fmt.allocPrint(a, "{d}{s}", .{ n, try repeat(a, "工", 100) }) });
        try json.put(a, &step, "status", .{ .string = "pending" });
        try steps.append(a, step);
    }
    var list: json.Value = json.empty_object;
    try json.put(a, &list, "steps", .{ .array = steps });
    const subtasks = try a.alloc(story.Given, 200);
    for (subtasks, 0..) |*to, n| to.* = try given(a, n, "作業中", "a-branch");
    const long = struct {
        fn of(al: Allocator, before: []const u8, c: []const u8, after: []const u8) ![]const u8 {
            return std.mem.concat(al, u8, &.{ before, try repeat(al, c, 30_000), after });
        }
    }.of;
    const text = try (story.Story{
        .name = try repeat(a, "名", 60),
        .limit = LIMIT,
        .goal = try long(a, "はじめの指示", "目", ""),
        .steps = list,
        .subtasks = subtasks,
        .said = &.{
            spoken("user", try long(a, "", "古", "")),
            spoken("assistant", try long(a, "", "前", "")),
            spoken("user", try long(a, "最後の指示", "😀", "")),
            spoken("assistant", try long(a, "", "途", "これが結論です")),
        },
    }).told(a);
    try testing.expect(util.jsLen(text) < input.MAX_INPUT);
    // The start of what the person said, the end of what the agent came to, and the newest subtasks.
    for ([_][]const u8{ "はじめの指示", "最後の指示", "これが結論です", "「作業 199」", "- ほか " }) |part| try has(text, part);
    try testing.expect(std.mem.find(u8, text, "「作業 0」") == null);
}

fn entry(a: Allocator, name: []const u8, steps: json.Value) !p.TranscriptEntry {
    const v = try json.from(a, .{
        .uuid = @as([]const u8, "u"),
        .role = @as([]const u8, "assistant"),
        .blocks = .{.{ .type = @as([]const u8, "tool_use"), .name = name, .input = try json.stringifyAlloc(a, steps) }},
    });
    return codec.fromJson(p.TranscriptEntry, a, v);
}

test "the_steps_are_those_of_the_last_list_that_was_taken" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const first = try parse(a, "{\"steps\":[{\"title\":\"はじめ\",\"status\":\"in_progress\"}]}");
    const now = try parse(a, "{\"steps\":[{\"title\":\"いま\",\"status\":\"in_progress\"}]}");
    const other = try parse(a, "{\"steps\":[{\"title\":\"よそ\",\"status\":\"in_progress\"}]}");
    for ([_][]const u8{ "mcp__gasho__set_steps", "mcp_gasho_set_steps" }) |name| {
        const entries = [_]p.TranscriptEntry{
            try entry(a, name, first),
            try entry(a, name, now),
            // Refused, and another's tool of that name.
            try entry(a, name, try parse(a, "{\"steps\":[]}")),
            try entry(a, "mcp__other__set_steps", other),
        };
        const got = (try story.lastSteps(a, &entries)).?;
        try testing.expect(json.Value.eql(got, now));
    }
    const bash = [_]p.TranscriptEntry{try entry(a, "Bash", try parse(a, "{\"command\":\"ls\"}"))};
    try testing.expect(try story.lastSteps(a, &bash) == null);
}
