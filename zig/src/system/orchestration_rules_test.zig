// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! orchestration/access/tests.rs and orchestration/limits/tests.rs.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const codec = @import("../proto/codec.zig");
const p = @import("../proto/protocol.zig");
const own = @import("orchestration.zig");
const access = @import("orchestration_access.zig");
const limits = @import("orchestration_limits.zig");

const io = testing.io;
const Access = own.Access;
const Isolation = own.Isolation;
const Subtask = own.Subtask;
const ALL = [_]Access{ .read, .ask, .edit, .auto };
const HOUR: i64 = 3_600_000;

fn parse(a: Allocator, source: []const u8) !json.Value {
    return json.parse(a, source);
}

fn subtask(x: Access, isolation: Isolation, foreign: bool) Subtask {
    return .{ .access = x, .isolation = isolation, .foreign = foreign };
}

test "the_modes_of_each_agent_are_put_on_one_scale_and_one_that_cannot_be_told_is_the_narrowest" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_]struct { ?[]const u8, Access }{
        .{ "plan", .read },              .{ "manual", .ask },       .{ "default", .ask },
        .{ "dontAsk", .ask },            .{ "acceptEdits", .edit }, .{ "auto", .auto },
        .{ "bypassPermissions", .auto }, .{ "a new mode", .read },  .{ null, .read },
    }) |x| try testing.expectEqual(x[1], access.ofClaude(x[0]));
    for ([_]struct { []const u8, Access }{
        .{ "{\"sandbox\":{\"type\":\"readOnly\"}}", .read },
        .{ "{\"sandbox\":{\"type\":\"workspaceWrite\"}}", .edit },
        .{ "{\"sandboxPolicy\":{\"type\":\"workspaceWrite\"},\"approvalPolicy\":\"on-request\"}", .edit },
        .{ "{\"sandbox\":{\"type\":\"dangerFullAccess\"},\"approvalPolicy\":\"never\"}", .auto },
        .{ "{\"sandbox\":{\"type\":\"dangerFullAccess\"},\"approvalPolicy\":\"untrusted\"}", .ask },
        .{ "{\"sandbox\":{\"type\":\"externalSandbox\"}}", .read },
        .{ "{}", .read },
    }) |x| try testing.expectEqual(x[1], access.ofCodex(try parse(a, x[0])));
    for ([_]struct { ?[]const u8, Access }{
        .{ "plan", .read },              .{ "read-only", .read }, .{ "default", .ask },
        .{ "accept-edits", .edit },      .{ "agent", .edit },     .{ "auto", .auto },
        .{ "agent-full-access", .auto }, .{ null, .read },
    }) |x| try testing.expectEqual(x[1], access.ofAcp(x[0]));
}

test "the_mode_that_claude_code_noted_last_is_read_from_its_transcript" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const mode = struct {
        fn of(al: Allocator, m: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "{{\"type\":\"permission-mode\",\"permissionMode\":\"{s}\",\"sessionId\":\"s\"}}\n", .{m});
        }
    }.of;
    const told = struct {
        fn of(al: Allocator, m: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "{{\"type\":\"user\",\"permissionMode\":\"{s}\",\"message\":{{\"role\":\"user\",\"content\":\"\\\"permissionMode\\\":\\\"auto\\\"\"}}}}\n", .{m});
        }
    }.of;
    const limit = "{\"type\":\"assistant\",\"isApiErrorMessage\":true,\"error\":\"rate_limit\"}\n";
    const noted = struct {
        fn of(al: Allocator, lines: []const []const u8) !?Access {
            return access.notedByClaude(al, try std.mem.concat(al, u8, lines));
        }
    }.of;
    try testing.expectEqual(@as(?Access, .auto), try noted(a, &.{ try mode(a, "default"), try mode(a, "auto"), limit }));
    try testing.expectEqual(@as(?Access, .ask), try noted(a, &.{ try mode(a, "auto"), try told(a, "default"), limit }));
    try testing.expectEqual(@as(?Access, .read), try noted(a, &.{ try mode(a, "auto"), try mode(a, "a new mode") }));
    // What a tool was given or a message says is no note.
    const used = "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"x\",\"input\":{\"permissionMode\":\"auto\"}}]}}\n";
    try testing.expectEqual(@as(?Access, null), try noted(a, &.{ used, limit }));
}

fn expectArgs(expected: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(expected.len, got.len);
    for (expected, got) |x, y| try testing.expectEqualStrings(x, y);
}

fn hasArg(args: []const []const u8, x: []const u8) bool {
    for (args) |a| if (std.mem.eql(u8, a, x)) return true;
    return false;
}

test "a_subtask_of_claude_code_goes_no_further_than_the_mode_of_its_giver_and_reads_no_settings_for_another_agent" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for (ALL, [_][]const u8{ "manual", "manual", "acceptEdits", "auto" }) |x, m| {
        try testing.expectEqualStrings(m, (try subtask(x, .worktree, false).claudeArgs(a))[1]);
    }
    try expectArgs(&.{ "--permission-mode", "acceptEdits" }, try subtask(.edit, .worktree, false).claudeArgs(a));
    // To change nothing, it has not the tools that write.
    try expectArgs(&.{ "--permission-mode", "auto", "--disallowedTools=Edit,Write,NotebookEdit" }, try subtask(.auto, .read, false).claudeArgs(a));
    // What the person and the folder allow Claude Code was not allowed the other agent, whatever its mode.
    for (ALL) |x| {
        const args = try subtask(x, .read, true).claudeArgs(a);
        try testing.expect(hasArg(args, "--restricted"));
        const list = for (args) |arg| {
            if (std.mem.startsWith(u8, arg, "--tools=")) break arg["--tools=".len..];
        } else return error.TestNoTools;
        try testing.expect(std.mem.find(u8, list, "Edit") == null and std.mem.find(u8, list, "Write") == null);
    }
    const args = try subtask(.edit, .worktree, true).claudeArgs(a);
    const writes = for (args) |arg| {
        if (std.mem.endsWith(u8, arg, ",Edit,Write,NotebookEdit")) break true;
    } else false;
    try testing.expect(writes);
}

test "a_claude_code_that_goes_on_with_the_work_of_one_in_plan_mode_plans_too" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const next = struct {
        fn of(x: Access, foreign: bool) Subtask {
            var s = subtask(x, .worktree, foreign);
            s.commander = true;
            return s;
        }
    }.of;
    try expectArgs(&.{ "--permission-mode", "plan" }, try next(.read, false).claudeArgs(a));
    try expectArgs(&.{ "--permission-mode", "manual" }, try next(.ask, false).claudeArgs(a));
    // The tools it is held to have none to show a plan with.
    try testing.expectEqualStrings("manual", (try next(.read, true).claudeArgs(a))[1]);
}

fn given(a: Allocator, s: Subtask, cwd: []const u8, config: json.Value, params_text: []const u8) !json.Value {
    var params = try parse(a, params_text);
    try access.codexParams(s, a, cwd, config, &params);
    return params;
}

fn text(v: json.Value, key: []const u8) []const u8 {
    return v.get(key).?.string;
}

test "a_subtask_of_codex_writes_only_where_its_giver_does_and_the_person_answers_what_it_asks" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const config = try parse(a, "{\"config\":{\"mcp_servers\":{\"github\":{\"command\":\"x\"},\"db_1\":{\"url\":\"y\"}}}}");
    for ([_]struct { Access, Isolation, []const u8, []const u8 }{
        .{ .read, .read, "read-only", "never" },
        .{ .auto, .read, "read-only", "never" },
        .{ .ask, .worktree, "read-only", "on-request" },
        .{ .edit, .worktree, "workspace-write", "on-request" },
        .{ .auto, .worktree, "workspace-write", "on-request" },
    }) |x| for ([_]bool{ false, true }) |foreign| {
        const out = try given(a, subtask(x[0], x[1], foreign), "/w", config, "{\"cwd\":\"/w\",\"config\":{\"model_reasoning_effort\":\"high\"}}");
        try testing.expectEqualStrings(x[2], text(out, "sandbox"));
        try testing.expectEqualStrings(x[3], text(out, "approvalPolicy"));
        // Below the widest, its approvals are the person's, and its sandbox is no wider than its folder.
        const below = x[0] != .auto;
        const reviewer = if (out.get("approvalsReviewer")) |r| std.mem.eql(u8, r.string, "user") else false;
        try testing.expectEqual(below, reviewer);
        const set = out.get("config").?;
        if (set.get("sandbox_workspace_write.network_access")) |v| {
            try testing.expect(below and v.bool == false);
        } else try testing.expect(!below);
        // Codex runs MCP servers outside its sandbox: those of the person are not another agent's.
        for ([_][]const u8{ "mcp_servers.github.enabled", "mcp_servers.db_1.enabled" }) |key| {
            if (set.get(key)) |v| {
                try testing.expect(below and foreign and v.bool == false);
            } else try testing.expect(!(below and foreign));
        }
        try testing.expectEqualStrings("high", text(set, "model_reasoning_effort"));
    };
}

test "a_subtask_of_codex_in_another_folder_goes_without_the_settings_there_and_leaves_it_untrusted" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const config = try parse(a, "{\"config\":{}}");
    for ([_]Isolation{ .worktree, .read }) |isolation| {
        var s = subtask(.auto, isolation, true);
        var params = try given(a, s, "/a/b.c", config, "{}");
        try testing.expect(params.get("config") == null);

        s.elsewhere = true;
        try access.codexParams(s, a, "/a/b.c", config, &params);
        // Those above it too: Codex looks at each up to the top of the repository by itself.
        const expected = try parse(a, "{\"projects\":{\"/a/b.c\":{\"trust_level\":\"untrusted\"},\"/a\":{\"trust_level\":\"untrusted\"},\"/\":{\"trust_level\":\"untrusted\"}}}");
        try testing.expect(json.Value.eql(params.get("config").?, expected));
    }
}

test "a_subtask_over_acp_is_put_in_a_mode_that_goes_no_further_than_its_giver" {
    for ([_]struct { p.AgentKind, [4][]const u8 }{
        .{ .antigravity, .{ "default", "default", "accept-edits", "auto" } },
        .{ .qwen, .{ "default", "default", "auto-edit", "auto" } },
        .{ .codex, .{ "read-only", "read-only", "agent", "agent" } },
    }) |x| for (ALL, x[1]) |level, mode| {
        try testing.expectEqualStrings(mode, access.acpMode(subtask(level, .worktree, false), x[0]));
        // To change nothing, it asks about each change.
        try testing.expectEqualStrings(x[1][0], access.acpMode(subtask(level, .read, false), x[0]));
    };
}

fn write(a: Allocator, path: []const u8, data: []const u8) !void {
    _ = a;
    try fs.makeDirs(io, std.fs.path.dirname(path).?, 0o700);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = path, .data = data });
}

test "what_the_person_or_the_folder_has_allowed_the_agent_is_found" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp: fs.TempDir = try .init(io, testing.allocator, "gasho-access-");
    defer tmp.deinit();
    const dir = tmp.path;
    const join = struct {
        fn of(al: Allocator, x: []const u8, y: []const u8) ![]const u8 {
            return std.fs.path.join(al, &.{ x, y });
        }
    }.of;
    const home = try join(a, dir, "home");
    const top = try join(a, dir, "repo");
    const folder = try join(a, top, "crate");
    try fs.makeDirs(io, folder, 0o700);
    try fs.makeDirs(io, try join(a, home, "rules"), 0o700);
    const found = struct {
        fn of(al: Allocator, agent: p.AgentKind, h: []const u8, f: []const u8, t: []const u8) !?[]const u8 {
            return access.alreadyAllowed(al, io, agent, h, f, t);
        }
    }.of;
    for ([_]p.AgentKind{ .codex, .antigravity, .qwen }) |agent| try testing.expect(try found(a, agent, home, folder, top) == null);

    const rules = try join(a, home, "rules/default.rules");
    try write(a, rules, "# nothing yet\n\n");
    try testing.expect(try found(a, .codex, home, folder, top) == null);
    try write(a, rules, "prefix_rule(pattern=[\"git\", \"push\"], decision=\"allow\")\n");
    try testing.expect(std.mem.find(u8, (try found(a, .codex, home, folder, top)).?, "今後も許可") != null);
    try Io.Dir.cwd().deleteFile(io, rules);

    // agy's settings, then Qwen Code's: each in the folder it is given.
    const settings = try join(a, home, "settings.json");
    for ([_]struct { p.AgentKind, []const u8, bool }{
        .{ .antigravity, "{\"toolPermission\":\"request-review\"}", false },
        .{ .antigravity, "{\"permissions\":{\"allow\":[],\"deny\":[\"command(rm)\"]}}", false },
        .{ .antigravity, "{\"toolPermission\":\"always-proceed\"}", true },
        .{ .antigravity, "{\"permissions\":{\"allow\":[\"command(*)\"]}}", true },
        .{ .antigravity, "{\"allowNonWorkspaceAccess\":true}", true },
        .{ .antigravity, "not JSON", true },
        .{ .qwen, "{\"tools\":{\"approvalMode\":\"yolo\"}}", false },
        .{ .qwen, "{\"permissions\":{\"allow\":[\"Bash(npm *)\"]}}", true },
        .{ .qwen, "{\"mcpServers\":{\"x\":{\"command\":\"x\",\"trust\":true}}}", true },
    }) |x| {
        try write(a, settings, x[1]);
        try testing.expectEqual(x[2], try found(a, x[0], home, folder, top) != null);
    }
    try Io.Dir.cwd().deleteFile(io, settings);

    // What the repository has the agent run, in the folder or above it, but nothing above the repository.
    for ([_]struct { p.AgentKind, []const u8 }{
        .{ .codex, ".codex/config.toml" },
        .{ .antigravity, ".agents/hooks.json" },
        .{ .qwen, ".qwen/settings.json" },
    }) |x| {
        try write(a, try join(a, dir, x[1]), "{}");
        try testing.expect(try found(a, x[0], home, folder, top) == null);
        for ([_][]const u8{ folder, top }) |where| {
            const file = try join(a, where, x[1]);
            try write(a, file, "{}");
            try testing.expect(std.mem.find(u8, (try found(a, x[0], home, folder, top)).?, x[1]) != null);
            try Io.Dir.cwd().deleteFile(io, file);
        }
    }
    // The home folder has the agent's own settings, which are the person's.
    const mine = try join(a, top, ".codex");
    try write(a, try join(a, mine, "config.toml"), "");
    try testing.expect(try found(a, .codex, mine, folder, top) == null);
    try testing.expect(try found(a, .codex, home, folder, top) != null);
    // Claude Code reads neither when it is started for another agent's session.
    try testing.expect(try found(a, .claude, home, folder, top) == null);
}

// ---- usage limits (orchestration/limits/tests.rs) ---------------------------------------------------------------

fn fromText(comptime T: type, a: Allocator, source: []const u8) !T {
    return codec.fromJson(T, a, try parse(a, source));
}

fn claudePlan(a: Allocator, more: []const u8) ![]limits.Window {
    var v = try parse(a, "{\"at\":0,\"available\":true,\"models\":[]}");
    const over = try parse(a, try std.fmt.allocPrint(a, "{{{s}}}", .{more}));
    for (over.object.keys(), over.object.values()) |k, x| try json.put(a, &v, k, x);
    return limits.windowsOfClaude(a, try codec.fromJson(p.PlanUsage, a, v));
}

const Of = struct { ?[]const u8, ?i64, ?f64 };

fn of(windows: []const limits.Window, id: []const u8, name: []const u8) ?Of {
    const w = limits.near(windows, id, name, 90.0, 0) orelse return null;
    return .{ w.name, w.minutes, w.percent };
}

fn expectOf(expected: ?Of, got: ?Of) !void {
    try testing.expectEqualDeep(expected, got);
}

test "a_model_is_spared_for_the_windows_it_is_in_and_not_for_those_of_other_models" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Claude Code: the 5 hours and the week of all models, and the week of one.
    const sonnet = try claudePlan(a,
        \\"fiveHour":{"percent":10.0,"resetsAt":3600000},"sevenDay":{"percent":60.0,"resetsAt":32400000},
        \\"sevenDaySonnet":{"percent":90.0,"resetsAt":32400000},
        \\"models":[{"name":"Opus","percent":89.9,"resetsAt":32400000}]
    );
    try expectOf(.{ "Sonnet", limits.WEEK, 90.0 }, of(sonnet, "sonnet", "Sonnet 5.5"));
    for ([_][]const u8{ "opus", "haiku", "fable" }) |id| try expectOf(null, of(sonnet, id, id));
    const opus = try claudePlan(a, "\"models\":[{\"name\":\"Opus\",\"percent\":93.0}]");
    // By the name of the model: "claude-opus-5-5" is one too.
    for ([_][]const u8{ "opus", "claude-opus-5-5" }) |id| try expectOf(.{ "Opus", null, 93.0 }, of(opus, id, "x"));
    try expectOf(null, of(opus, "sonnet", "Sonnet 5.5"));
    const all = try claudePlan(a, "\"fiveHour\":{\"percent\":100.0,\"resetsAt\":3600000}");
    try expectOf(.{ null, limits.FIVE_HOURS, 100.0 }, of(all, "haiku", "Haiku"));

    // Codex: each is of all of its models.
    const codex = try fromText(p.CodexLimits, a,
        \\{"at":0,"primary":{"percent":20.0,"minutes":300,"resetsAt":3600000},
        \\"secondary":{"percent":95.0,"minutes":10080,"resetsAt":32400000}}
    );
    try expectOf(.{ null, limits.WEEK, 95.0 }, of(try limits.windowsOfCodex(a, codex), "gpt-6.2-sol", "Sol"));

    // Antigravity: a group's, by the names of its models.
    const agy = try limits.windowsOfAntigravity(a, try fromText(p.AntigravityUsage, a,
        \\{"at":0,"groups":[{"name":"Gemini Models","models":["Gemini Neon","Gemini Carbon"],
        \\"fiveHour":{"percent":97.0,"resetsAt":3600000},"weekly":{"percent":40.0}},
        \\{"name":"Claude and GPT models","models":["Claude Sonnet 5.5"],"weekly":{"percent":0.0}}]}
    ));
    try expectOf(.{ "Gemini Models", limits.FIVE_HOURS, 97.0 }, of(agy, "gemini-4-neon", "Gemini Neon"));
    try expectOf(null, of(agy, "claude-sonnet-5-5", "Claude Sonnet 5.5"));
}

test "a_window_that_was_reset_is_no_reason_and_of_several_the_one_reset_last_is_told" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const windows = try claudePlan(a, "\"fiveHour\":{\"percent\":99.0,\"resetsAt\":3600000},\"sevenDay\":{\"percent\":92.0,\"resetsAt\":32400000}");
    try testing.expectEqual(@as(?i64, 9 * HOUR), limits.near(windows, "opus", "Opus", 90.0, 0).?.resets_at);
    try testing.expect(limits.near(windows, "opus", "Opus", 90.0, 9 * HOUR) == null);
}

/// A line of Claude Code's transcript: a turn that ended with an error of the API, with what a real one had besides.
fn claudeLine(a: Allocator, said: []const u8, more: []const u8) ![]const u8 {
    var v = try parse(a, "{\"type\":\"assistant\",\"isSidechain\":false,\"isApiErrorMessage\":true,\"error\":\"rate_limit\"}");
    var message = try parse(a, "{\"model\":\"<synthetic>\",\"role\":\"assistant\"}");
    var content: json.Value = json.empty_object;
    try json.put(a, &content, "type", .{ .string = "text" });
    try json.put(a, &content, "text", .{ .string = said });
    var list: json.Array = .empty;
    try list.append(a, content);
    try json.put(a, &message, "content", .{ .array = list });
    try json.put(a, &v, "message", message);
    const over = try parse(a, more);
    for (over.object.keys(), over.object.values()) |k, x| try json.put(a, &v, k, x);
    return json.stringifyAlloc(a, v);
}

fn hitOf(a: Allocator, line: []const u8) !?limits.Hit {
    const err = try limits.claudeError(a, line) orelse return null;
    return limits.claudeHit(err);
}

fn expectNoWindow(hit: limits.Hit, resets_at: ?i64) !void {
    try testing.expect(hit.window == null);
    try testing.expectEqual(resets_at, hit.resets_at);
}

test "claude_code_stopped_at_a_limit_of_the_plan_and_not_at_too_many_requests_at_a_time" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const told = struct {
        fn of(al: Allocator, kind: []const u8) ![]const u8 {
            return claudeLine(al, "You've hit your session limit · resets 3:45pm", try std.fmt.allocPrint(al, "{{\"apiError\":\"usage_limit_reached\",\"apiErrorParams\":{{\"rate_limit_info\":{{\"status\":\"rejected\",\"resetsAt\":1790000000,\"rateLimitType\":\"{s}\"}}}}}}", .{kind}));
        }
    }.of;
    const at: i64 = 1_790_000_000_000;
    for ([_]struct { []const u8, limits.Models, i64 }{
        .{ "five_hour", .all, limits.FIVE_HOURS },
        .{ "seven_day", .all, limits.WEEK },
        .{ "seven_day_opus", .{ .family = "Opus" }, limits.WEEK },
        .{ "seven_day_sonnet", .{ .family = "Sonnet" }, limits.WEEK },
    }) |x| {
        const hit = (try hitOf(a, try told(a, x[0]))).?;
        try testing.expectEqual(@as(?i64, at), hit.resets_at);
        const w = hit.window.?;
        try testing.expect(w.models.eql(x[1]));
        try testing.expectEqual(@as(?i64, x[2]), w.minutes);
        try testing.expectEqual(@as(?i64, at), w.resets_at);
    }
    // One not known, and only the text of an older version.
    try expectNoWindow((try hitOf(a, try told(a, "another"))).?, at);
    try expectNoWindow((try hitOf(a, try claudeLine(a, "You've hit your Opus limit · resets Dec 27, 3pm", "{}"))).?, null);

    for ([_][]const u8{
        "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited",
        "API Error: Request rejected (429) · this may be a temporary capacity issue",
    }) |said| try testing.expect(try hitOf(a, try claudeLine(a, said, "{}")) == null);
    try testing.expect(try hitOf(a, try claudeLine(a, "API Error: 529 Overloaded", "{\"error\":\"server_error\"}")) == null);
}

test "only_what_the_conversation_of_claude_code_ends_with_is_its_error" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const limit = try claudeLine(a, "You've hit your session limit", "{\"apiError\":\"usage_limit_reached\"}");
    const user = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"続けて\"}}";
    // What is written after it says nothing of the turn.
    for ([_][]const u8{
        "{\"type\":\"system\",\"subtype\":\"turn_duration\"}",
        "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"role\":\"user\",\"content\":\"x\"}}",
        "{\"type\":\"assistant\",\"isSidechain\":true,\"message\":{\"role\":\"assistant\",\"content\":[]}}",
        "{\"type\":\"assis",
    }) |after| {
        const tail = try std.fmt.allocPrint(a, "{s}\n{s}\n{s}\n", .{ user, limit, after });
        try testing.expect(try limits.claudeError(a, tail) != null);
    }
    // It went on since, or the turn has not failed.
    try testing.expect(try limits.claudeError(a, try std.fmt.allocPrint(a, "{s}\n{s}\n", .{ limit, user })) == null);
    try testing.expect(try limits.claudeError(a, "") == null);
}

test "codex_stopped_at_what_the_plan_or_the_person_lets_it_spend_and_not_at_what_passes" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const turn = struct {
        fn of(al: Allocator, info: []const u8) !json.Value {
            return parse(al, try std.fmt.allocPrint(al, "{{\"status\":\"failed\",\"error\":{{\"message\":\"x\",\"codexErrorInfo\":{s}}}}}", .{info}));
        }
    }.of;
    for ([_][]const u8{
        "\"usageLimitExceeded\"",
        "\"apiKeySpendLimitExceeded\"",
        "\"projectSpendLimitExceeded\"",
        "\"organizationSpendLimitExceeded\"",
    }) |info| try testing.expect(limits.codexSpent(try turn(a, info)));
    for ([_][]const u8{
        "\"rateLimitExceeded\"",
        "\"serverOverloaded\"",
        "\"contextWindowExceeded\"",
        "{\"responseTooManyFailedAttempts\":{\"httpStatusCode\":429}}",
        "null",
    }) |info| try testing.expect(!limits.codexSpent(try turn(a, info)));
    try testing.expect(!limits.codexSpent(try parse(a, "{\"status\":\"completed\",\"error\":null}")));
}

test "antigravity_stopped_at_its_quota_when_it_says_so_last_and_not_when_a_resource_is_exhausted" {
    const quota = "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h20m47s.\n";
    const left = 4 * HOUR + 20 * 60_000 + 47_000;
    const hit = limits.antigravityHit("途中まで進めました。" ++ quota, 1000).?;
    try expectNoWindow(hit, 1000 + left);
    try testing.expectEqual(@as(?i64, null), limits.antigravityHit("⚠ third-party quota reached.", 0).?.resets_at);
    for ([_][]const u8{
        "Resource has been exhausted (e.g. check quota).",
        "⚠ Resource has been exhausted (e.g. check quota).",
        // Spoken of, not stopped at.
        "ログに「⚠ Individual quota reached.」とありました。",
        quota ++ "続けます。",
        "",
    }) |said| try testing.expect(limits.antigravityHit(said, 0) == null);
}

test "how_long_it_is_until_a_quota_is_reset_is_read_in_its_units" {
    for ([_]struct { []const u8, ?i64 }{
        .{ "47s.", 47_000 },
        .{ "4h20m47s.", 4 * HOUR + 20 * 60_000 + 47_000 },
        .{ "6d2h", 146 * HOUR },
        .{ "soon", null },
        .{ "", null },
        .{ "99999999999999999999h", null },
    }) |x| try testing.expectEqual(x[1], limits.durationMs(x[0]));
}

fn expectWindow(expected: limits.Window, got: limits.Window) !void {
    try testing.expect(expected.models.eql(got.models));
    try testing.expectEqual(expected.minutes, got.minutes);
    try testing.expectEqualDeep(expected.name, got.name);
    try testing.expectEqual(expected.percent, got.percent);
    try testing.expectEqual(expected.resets_at, got.resets_at);
}

test "the_window_stopped_at_is_the_one_the_agent_named_else_the_used_up_one_of_the_model_else_its_own" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const read = try claudePlan(a, "\"fiveHour\":{\"percent\":30.0,\"resetsAt\":3600000},\"sevenDay\":{\"percent\":100.0,\"resetsAt\":32400000}");
    var named = read[1];
    named.percent = null;
    const week: limits.Hit = .{ .window = named, .resets_at = 9 * HOUR };
    try expectWindow(read[1], try week.windowIn(a, read, .claude, "opus", "Opus"));
    const untold: limits.Hit = .{};
    try expectWindow(read[1], try untold.windowIn(a, read, .claude, "m", "M"));
    // Nothing read tells: Codex's limits are of all of its models; of the others, only this one is known to have stopped.
    try testing.expect((try untold.windowIn(a, read[0..1], .codex, "m", "M")).models.have("other", "other"));
    const mine = try untold.windowIn(a, &.{}, .antigravity, "m", "M");
    try testing.expect(mine.percent == null and mine.resets_at == null);
    try testing.expect(mine.models.have("m", "m") and !mine.models.have("other", "other"));
}

test "a_limit_is_told_with_its_agent_its_window_how_much_is_used_and_when_it_is_reset" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const when = (try limits.localTime(a, 1_790_000_000_000)).?;
    for ([_]struct { []const u8, []const u8 }{
        .{
            "{\"agent\":\"claude\",\"kind\":\"near\",\"percent\":93.7,\"resetsAt\":1790000000000,\"window\":{\"minutes\":10080,\"name\":\"Opus\"}}",
            try std.fmt.allocPrint(a, "Claude Code の Opus の週の利用枠を 93% まで使っています（リセット：{s}）", .{when}),
        },
        .{
            "{\"agent\":\"codex\",\"kind\":\"reached\",\"percent\":100.0,\"resetsAt\":1790000000000,\"window\":{\"minutes\":300}}",
            try std.fmt.allocPrint(a, "Codex の 5 時間の利用枠の上限に達しています（リセット：{s}）", .{when}),
        },
        .{
            "{\"agent\":\"antigravity\",\"kind\":\"reached\",\"window\":{}}",
            "Antigravity の利用枠の上限に達しています（リセットの時刻は分かりません）",
        },
    }) |x| try testing.expectEqualStrings(x[1], try limits.reasonOf(a, try fromText(p.OrchestrationLimit, a, x[0])));
}

test "qwen_code_stopped_at_its_quota_when_its_error_says_so_and_not_when_it_failed_otherwise" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const exhausted = "Quota exhausted: Your weekly quota has been exceeded. It will reset at 2026-12-30 09:00:00 UTC.";
    const details = struct {
        fn of(al: Allocator, said: []const u8) !json.Value {
            var v: json.Value = json.empty_object;
            try json.put(al, &v, "details", .{ .string = said });
            return v;
        }
    }.of;
    for ([_]struct { []const u8, ?json.Value, ?i64 }{
        .{ exhausted, try details(a, exhausted), null },
        .{ exhausted, null, null },
        .{ "Internal error", try details(a, exhausted), null },
        .{ "x", try parse(a, "{\"details\":\"x\",\"subscriptionQuota\":{\"type\":\"subscription_quota\",\"resetAt\":1790000000}}"), 1_790_000_000_000 },
        .{ "x", try parse(a, "{\"details\":\"x\",\"subscriptionQuota\":{\"type\":\"subscription_quota\"}}"), null },
    }) |x| try expectNoWindow(limits.qwenHit(x[0], x[1]).?, x[2]);
    for ([_]struct { []const u8, ?json.Value }{
        .{ "Rate limit exceeded. Try again later.", null },
        .{ "Internal error", try details(a, "401 Incorrect API key provided.") },
        .{ "Internal error", try details(a, "The log says \"Quota exhausted: \".") },
    }) |x| try testing.expect(limits.qwenHit(x[0], x[1]) == null);
}
