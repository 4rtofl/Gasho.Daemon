// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What Codex's app-server says, in Gasho's terms (codex_map/tests.rs).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const orchestration = @import("../system/orchestration.zig");
const map = @import("map.zig");

const Value = json.Value;
const Entry = p.TranscriptEntry;

const A = struct {
    state: std.heap.ArenaAllocator,

    fn init() A {
        return .{ .state = .init(testing.allocator) };
    }

    fn deinit(a: *A) void {
        a.state.deinit();
    }

    fn al(a: *A) Allocator {
        return a.state.allocator();
    }
};

fn v(a: Allocator, text: []const u8) Value {
    return json.parse(a, text) catch @panic(text);
}

fn str(s: []const u8) Value {
    return .{ .string = s };
}

/// `base` with the members of `extra` over it.
fn extend(a: Allocator, base: []const u8, extra: []const u8) Value {
    var c = v(a, base);
    const x = v(a, extra);
    for (x.object.keys(), x.object.values()) |k, val| json.put(a, &c, k, val) catch @panic("oom");
    return c;
}

const COMMAND =
    \\{"type":"commandExecution","id":"exec-1","command":"touch a.txt","status":"completed","aggregatedOutput":"done",
    \\"exitCode":0,"startedAtMs":1000,"completedAtMs":2000}
;

fn command(a: Allocator, extra: []const u8) Value {
    return extend(a, COMMAND, extra);
}

fn entries(a: Allocator, item: Value, started: bool) []const Entry {
    return map.entriesOfItem(a, item, started) catch @panic("oom");
}

fn asJson(a: Allocator, e: Entry) Value {
    return e.toJson(a) catch @panic("oom");
}

fn expectJson(a: Allocator, expected: []const u8, got: Value) !void {
    const want = v(a, expected);
    if (!want.eql(got)) {
        std.debug.print("expected {s}\n     got {s}\n", .{ expected, try json.stringifyAlloc(a, got) });
        return error.TestExpectedEqual;
    }
}

fn expectEntries(a: Allocator, expected: []const u8, got: []const Entry) !void {
    var list: json.Array = .empty;
    for (got) |e| try list.append(a, asJson(a, e));
    try expectJson(a, expected, .{ .array = list });
}

/// The first block of each entry.
fn blocks(a: Allocator, item: Value, started: bool) []const Value {
    const es = entries(a, item, started);
    const out = a.alloc(Value, es.len) catch @panic("oom");
    for (es, out) |e, *o| o.* = asJson(a, e).get("blocks").?.array.items[0];
    return out;
}

fn member(x: Value, key: []const u8) []const u8 {
    return x.get(key).?.string;
}

test "a_threads_status_an_answer_waited_for_is_waiting_and_work_without_one_is_busy" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const cases = [_]struct { []const u8, p.SessionStatus }{
        .{ "{\"type\":\"idle\"}", .idle },
        .{ "{\"type\":\"active\",\"activeFlags\":[]}", .busy },
        .{ "{\"type\":\"active\",\"activeFlags\":[\"waitingOnApproval\"]}", .waiting },
        .{ "{\"type\":\"active\",\"activeFlags\":[\"waitingOnUserInput\"]}", .waiting },
        .{ "{\"type\":\"systemError\"}", .idle },
        .{ "{\"type\":\"notLoaded\"}", .unknown },
    };
    for (cases) |c| try testing.expectEqual(c[1], map.sessionStatusOf(v(a, c[0])));
    try testing.expectEqual(p.SessionStatus.unknown, map.sessionStatusOf(null));
}

test "what_the_person_and_the_agent_say_are_the_conversations_text_reasoning_is_not_shown" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const user = v(a,
        \\{"type":"userMessage","id":"u1","content":[{"type":"text","text":"こんにちは"},{"type":"localImage","path":"/x.png"}],"startedAtMs":1000}
    );
    try expectEntries(a,
        \\[{"uuid":"u1","ts":"1970-01-01T00:00:01.000Z","role":"user","blocks":[{"type":"text","text":"こんにちは"},{"type":"image"}]}]
    , entries(a, user, false));
    try testing.expectEqual(0, entries(a, user, true).len);
    // An image sent from Gasho shows by the line that mentions it.
    const from_gasho = v(a,
        \\{"type":"userMessage","id":"u2","content":[{"type":"text","text":"見て\n\n@/att/1-x.png"},{"type":"localImage","path":"/att/1-x.png"}]}
    );
    try expectJson(a, "[{\"type\":\"text\",\"text\":\"見て\\n\\n@/att/1-x.png\"}]", asJson(a, entries(a, from_gasho, false)[0]).get("blocks").?);
    const image_alone = v(a, "{\"type\":\"userMessage\",\"id\":\"u3\",\"content\":[{\"type\":\"localImage\",\"path\":\"/tmp/p.png\"}]}");
    try expectJson(a, "[{\"type\":\"image\"}]", asJson(a, entries(a, image_alone, false)[0]).get("blocks").?);
    const said = entries(a, v(a, "{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"はい\"}"), false);
    try expectEntries(a, "[{\"uuid\":\"m1\",\"role\":\"assistant\",\"blocks\":[{\"type\":\"text\",\"text\":\"はい\"}]}]", said);
    try testing.expectEqual(0, entries(a, v(a, "{\"type\":\"agentMessage\",\"id\":\"m2\",\"text\":\"\"}"), false).len);
    // The plan a turn in Plan ends with (0.180.0): Codex asks nothing about it. Not while it is still written.
    const plan = v(a, "{\"type\":\"plan\",\"id\":\"p1\",\"text\":\"1. 入口を直す\"}");
    try expectEntries(a, "[{\"uuid\":\"p1\",\"role\":\"assistant\",\"blocks\":[{\"type\":\"text\",\"text\":\"1. 入口を直す\"}]}]", entries(a, plan, false));
    try testing.expectEqual(0, entries(a, v(a, "{\"type\":\"plan\",\"id\":\"p1\",\"text\":\"\"}"), true).len);
    try testing.expectEqual(0, entries(a, v(a, "{\"type\":\"reasoning\",\"id\":\"r1\",\"summary\":[\"…\"]}"), false).len);
}

test "a_command_shows_as_a_call_when_it_starts_and_with_its_result_when_it_ends" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const started = entries(a, command(a, "{\"status\":\"inProgress\"}"), true);
    try testing.expectEqual(1, started.len);
    try expectJson(a,
        \\[{"type":"tool_use","id":"exec-1","name":"Bash","input":"{\"command\":\"touch a.txt\"}","summary":"touch a.txt"}]
    , asJson(a, started[0]).get("blocks").?);
    const done = entries(a, command(a, "{}"), false);
    try testing.expectEqualStrings(started[0].uuid, done[0].uuid);
    try testing.expectEqual(p.TranscriptEntryRole.user, done[1].role);
    try testing.expectEqualStrings("1970-01-01T00:00:02.000Z", done[1].ts.?);
    try expectJson(a, "[{\"type\":\"tool_result\",\"toolUseId\":\"exec-1\",\"content\":\"done\",\"isError\":false}]", asJson(a, done[1]).get("blocks").?);
}

const Shown = struct { []const u8, []const u8 };

fn shown(a: Allocator, line: []const u8) !Shown {
    var item = command(a, "{}");
    try json.put(a, &item, "command", str(line));
    const call = (try map.toolOf(a, item)).?;
    try testing.expectEqualStrings("Bash", call.name);
    return .{ member(call.input, "command"), try call.hookSummary(a) };
}

test "a_command_shows_as_the_agent_wrote_it_without_the_shell_codex_runs_it_in" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const ls = try shown(a, "/bin/zsh -lc 'ls -la'");
    try testing.expectEqualStrings("ls -la", ls[0]);
    try testing.expectEqualStrings("ls -la", ls[1]);
    // As app-server 0.162.0 wrote a command with single quotes in it.
    try testing.expectEqualStrings("pwd && sed -n '1,200p' hello.txt", (try shown(a, "/bin/zsh -lc \"pwd && sed -n '1,200p' hello.txt\""))[0]);
    try testing.expectEqualStrings(
        \\echo "$HOME" \` 
    , (try shown(a,
        \\/bin/bash -c "echo \"\$HOME\" \\\` "
    ))[0]);
    // Quoted otherwise, or not run in a shell: as Codex says it.
    for ([_][]const u8{
        \\/bin/zsh -lc 'it'\''s'
        ,
        \\/bin/zsh -lc "a $b"
        ,
        "rg -n foo src",
        "/bin/zsh -lc ls",
    }) |c| try testing.expectEqualStrings(c, (try shown(a, c))[0]);
    const long = try std.fmt.allocPrint(a, "/bin/zsh -lc 'echo {s}'", .{try repeat(a, "x", 400)});
    const summary = (try shown(a, long))[1];
    try testing.expect(std.mem.startsWith(u8, summary, try std.mem.concat(a, u8, &.{ "echo ", try repeat(a, "x", 195), "… (+" })));
}

fn isError(a: Allocator, item: Value) bool {
    return entries(a, item, false)[1].blocks[0].tool_result.is_error;
}

test "a_command_that_failed_or_was_declined_is_an_error" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    try testing.expect(isError(a, command(a, "{\"exitCode\":1}")));
    try testing.expect(isError(a, command(a, "{\"status\":\"declined\",\"exitCode\":null,\"aggregatedOutput\":null}")));
    try testing.expect(isError(a, command(a, "{\"status\":\"failed\",\"exitCode\":null}")));
    try testing.expect(!isError(a, command(a, "{\"exitCode\":null}")));
}

test "a_file_change_is_an_apply_patch_call_with_the_files_it_changes" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const item = v(a,
        \\{"type":"fileChange","id":"p1","status":"completed","changes":[{"path":"a.txt","kind":{"type":"update"},"diff":"+1"}]}
    );
    const e = entries(a, item, false);
    const use = e[0].blocks[0].tool_use;
    try testing.expectEqualStrings("apply_patch", use.name);
    try testing.expectEqualStrings("{\"changes\":[{\"path\":\"a.txt\",\"kind\":\"update\",\"diff\":\"+1\"}]}", use.input);
    const two = v(a,
        \\{"type":"fileChange","id":"p2","status":"inProgress","changes":[
        \\{"path":"/w/a.txt","kind":{"type":"update"},"diff":"+1"},{"path":"/w/b.txt","kind":{"type":"add"},"diff":"b"}]}
    );
    try testing.expectEqualStrings("/w/a.txt, /w/b.txt", member(blocks(a, two, true)[0], "summary"));
    try expectJson(a, "[{\"type\":\"tool_result\",\"toolUseId\":\"p1\",\"content\":\"a.txt\",\"isError\":false}]", asJson(a, e[1]).get("blocks").?);
}

/// An answer of orchestration_delegate as long as one call can give (orchestration/tests.rs's long_answer).
fn longAnswer(a: Allocator) ![]const u8 {
    const reason = "Claude Code の 5 時間の利用枠を 95% まで使っています（リセット：12/25 21:42）";
    var passed: json.Array = .empty;
    for ([_][]const u8{ "claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5" }) |m| {
        try passed.append(a, try json.from(a, .{ .from = .{ .agent = "claude", .model = m }, .reason = reason }));
    }
    var files: json.Array = .empty;
    for (0..20) |n| try files.append(a, str(try std.fmt.allocPrint(a, " M {s}{d:0>2}.rs", .{ try repeat(a, "folder/", 8), n })));
    var tasks: json.Array = .empty;
    for (0..orchestration.MAX_TASKS) |i| {
        const name = try std.fmt.allocPrint(a, "作業 {d}", .{i});
        try tasks.append(a, if (i % 2 == 0) try json.from(a, .{
            .name = name,
            .status = "started",
            .session = try std.fmt.allocPrint(a, "00000000-0000-4000-8000-{d:0>12}", .{i}),
            .agent = "antigravity",
            .model = "gemini-4-carbon",
            .isolation = "worktree",
            .effort = "high",
            .rerouted = Value{ .array = passed },
            .folder = try std.fmt.allocPrint(a, "/home/{s}work-{d}", .{ try repeat(a, "folder/", 20), i }),
            .branch = try std.fmt.allocPrint(a, "work-{d}", .{i}),
            .warning = try repeat(a, "入っていない変更があります。", 10),
            .notIncluded = Value{ .array = files },
        }) else try json.from(a, .{
            .name = name,
            .status = "failed",
            .@"error" = try repeat(a, try std.fmt.allocPrint(a, "候補 {d}：{s}。", .{ i, reason }), 10),
        }));
    }
    return json.stringifyAlloc(a, try json.from(a, .{ .tasks = Value{ .array = tasks } }));
}

fn repeat(a: Allocator, s: []const u8, n: usize) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (0..n) |_| try out.appendSlice(a, s);
    return out.items;
}

/// An answer of orchestration_collect, each subtask with a reply longer than its share of the answer.
fn longReplies(a: Allocator) ![]const u8 {
    const line = "`src/main.rs` の \"入口\" を直しました。\n";
    var reply: std.ArrayList(u8) = .empty;
    var n: usize = 0;
    while (n < 1500) {
        var it: std.unicode.Utf8Iterator = .{ .bytes = line, .i = 0 };
        while (it.nextCodepointSlice()) |c| {
            if (n == 1500) break;
            try reply.appendSlice(a, c);
            n += 1;
        }
    }
    var files: json.Array = .empty;
    for (0..10) |i| try files.append(a, str(try std.fmt.allocPrint(a, " {s}{d:0>2}.rs | 12 ++++++------", .{ try repeat(a, "folder/", 8), i })));
    var subtasks: json.Array = .empty;
    for (0..orchestration.MAX_TASKS) |i| {
        try subtasks.append(a, try json.from(a, .{
            .session = try std.fmt.allocPrint(a, "00000000-0000-4000-8000-{d:0>12}", .{i}),
            .name = try std.fmt.allocPrint(a, "作業 {d}", .{i}),
            .agent = "claude",
            .model = "opus",
            .status = "done",
            .reply = reply.items,
            .replyCut = "長いので、はじめを省いています。このセッションの ID だけを渡すと、長く読めます。",
            .changes = .{
                .branch = try std.fmt.allocPrint(a, "work-{d}", .{i}),
                .commits = .{"0123456 入口を直す"},
                .diffStat = Value{ .array = files },
                .uncommitted = @as([]const Value, &.{}),
            },
        }));
    }
    return json.stringifyAlloc(a, try json.from(a, .{ .subtasks = Value{ .array = subtasks } }));
}

fn shownOf(a: Allocator, tool: []const u8, answer: []const u8) !struct { []const u8, []const u8 } {
    var call = v(a, "{\"type\":\"mcpToolCall\",\"id\":\"c1\",\"server\":\"gasho\",\"status\":\"completed\",\"error\":null}");
    try json.put(a, &call, "tool", str(tool));
    try json.put(a, &call, "arguments", try json.from(a, .{ .tasks = .{.{ .prompt = try repeat(a, "調", 5000) }} }));
    try json.put(a, &call, "result", try json.from(a, .{ .content = .{.{ .type = "text", .text = answer }} }));
    const b = blocks(a, call, false);
    return .{ member(b[0], "input"), member(b[1], "content") };
}

fn chars(s: []const u8) usize {
    return std.unicode.utf8CountCodepoints(s) catch unreachable;
}

test "the_answers_of_orchestration_delegate_and_collect_are_shown_whole_and_what_they_are_given_and_others_are_cut" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const answer = try longAnswer(a);
    const replies = try longReplies(a);
    const got = try shownOf(a, "orchestration_delegate", answer);
    try testing.expectEqualStrings(answer, got[1]);
    try testing.expect(std.mem.endsWith(u8, got[0], " chars)") and chars(got[0]) < 2100);
    try testing.expectEqualStrings(replies, (try shownOf(a, "orchestration_collect", replies))[1]);
    try testing.expectEqualStrings(try util.clip(a, answer, 2000), (try shownOf(a, "orchestration_roster", answer))[1]);
    // Not without an end.
    for ([_][]const u8{ "orchestration_delegate", "orchestration_collect" }) |tool| {
        const endless = (try shownOf(a, tool, try repeat(a, "あ", 1_000_000)))[1];
        try testing.expect(chars(endless) < 50_000);
    }
}

test "an_mcp_tool_is_named_as_claude_code_names_one_with_its_arguments_and_the_text_it_gave" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const call =
        \\{"type":"mcpToolCall","id":"c1","server":"github","tool":"get_issue","status":"inProgress",
        \\"arguments":{"owner":"4rtofl","number":60},"result":null,"error":null}
    ;
    const started = blocks(a, v(a, call), true);
    try testing.expectEqual(1, started.len);
    try expectJson(a,
        \\{"type":"tool_use","id":"c1","name":"mcp__github__get_issue","input":"{\"owner\":\"4rtofl\",\"number\":60}","summary":"{\"owner\":\"4rtofl\",\"number\":60}"}
    , started[0]);
    var done = extend(a, call,
        \\{"status":"completed","result":{"content":[{"type":"text","text":"a"},{"type":"image"},{"type":"text","text":"b"}]}}
    );
    try expectJson(a, "{\"type\":\"tool_result\",\"toolUseId\":\"c1\",\"content\":\"a\\nb\",\"isError\":false}", blocks(a, done, false)[1]);
    try json.put(a, &done, "result", v(a, "{\"content\":[],\"structuredContent\":{\"n\":1}}"));
    try testing.expectEqualStrings("{\"n\":1}", member(blocks(a, done, false)[1], "content"));
    try json.put(a, &done, "status", str("failed"));
    try json.put(a, &done, "result", .null);
    try json.put(a, &done, "error", v(a, "{\"message\":\"not found\"}"));
    try expectJson(a, "{\"type\":\"tool_result\",\"toolUseId\":\"c1\",\"content\":\"not found\",\"isError\":true}", blocks(a, done, false)[1]);
}

test "starting_a_subagent_is_an_agent_call_and_the_other_calls_about_subagents_say_what_they_did" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    // As app-server 0.162.0 sent them.
    const spawn =
        \\{"type":"collabAgentToolCall","id":"s1","tool":"spawnAgent","status":"inProgress","senderThreadId":"t",
        \\"receiverThreadIds":[],"prompt":"Read hello.txt and report its content.","model":"","reasoningEffort":"medium","agentsStates":{}}
    ;
    const started = blocks(a, v(a, spawn), true);
    try testing.expectEqual(1, started.len);
    try expectJson(a,
        \\{"type":"tool_use","id":"s1","name":"Agent","input":"{\"prompt\":\"Read hello.txt and report its content.\"}","summary":"Read hello.txt and report its content."}
    , started[0]);
    const spawned = extend(a, spawn,
        \\{"status":"completed","receiverThreadIds":["a1"],"model":"gpt-5.6-luna","agentsStates":{"a1":{"status":"pendingInit","message":null}}}
    );
    const done = blocks(a, spawned, false);
    try testing.expect(done[0].eql(started[0]));
    try expectJson(a, "{\"type\":\"tool_result\",\"toolUseId\":\"s1\",\"content\":\"a1: pendingInit\",\"isError\":false}", done[1]);
    const agents = try map.agentsOf(a, spawned);
    try testing.expectEqual(1, agents.len);
    try testing.expectEqualStrings("a1", agents[0]);

    const wait = v(a,
        \\{"type":"collabAgentToolCall","id":"w1","tool":"wait","status":"completed","senderThreadId":"t",
        \\"receiverThreadIds":["a1","a2"],"prompt":null,
        \\"agentsStates":{"a1":{"status":"completed","message":"hi"},"a2":{"status":"errored","message":null}}}
    );
    const got = blocks(a, wait, false);
    try testing.expectEqualStrings("wait", member(got[0], "name"));
    try testing.expectEqualStrings("{\"agents\":[\"a1\",\"a2\"]}", member(got[0], "input"));
    try testing.expectEqualStrings("a1, a2", member(got[0], "summary"));
    try testing.expectEqualStrings("a1: completed\nhi\n\na2: errored", member(got[1], "content"));
}

test "a_web_search_shows_once_it_is_done_and_looking_at_an_image_is_a_read" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const search = v(a, "{\"type\":\"webSearch\",\"id\":\"w1\",\"query\":\"\",\"action\":null,\"results\":null}");
    try testing.expectEqual(0, blocks(a, search, true).len);
    const done = v(a,
        \\{"type":"webSearch","id":"w1","query":"gasho","action":{"type":"search","query":"gasho","queries":["gasho","gasho daemon"]},"results":null}
    );
    const got = blocks(a, done, false);
    try testing.expectEqual(2, got.len);
    try expectJson(a,
        \\{"type":"tool_use","id":"w1","name":"WebSearch","input":"{\"query\":\"gasho\",\"queries\":[\"gasho\",\"gasho daemon\"]}","summary":"gasho"}
    , got[0]);
    try expectJson(a, "{\"type\":\"tool_result\",\"toolUseId\":\"w1\",\"content\":\"\",\"isError\":false}", got[1]);
    const page = v(a, "{\"type\":\"webSearch\",\"id\":\"w2\",\"query\":\"\",\"action\":{\"type\":\"open_page\",\"url\":\"https://example.com\"}}");
    try testing.expectEqualStrings("https://example.com", member(blocks(a, page, false)[0], "summary"));
    const image = v(a, "{\"type\":\"imageView\",\"id\":\"v1\",\"path\":\"/w/shot.png\"}");
    const read = blocks(a, image, true);
    try testing.expectEqual(1, read.len);
    try expectJson(a,
        \\{"type":"tool_use","id":"v1","name":"Read","input":"{\"file_path\":\"/w/shot.png\"}","summary":"/w/shot.png"}
    , read[0]);
}

fn shellItem(a: Allocator, extra: []const u8) Value {
    var c = command(a,
        \\{"source":"userShell","command":"/bin/zsh -lc \"echo \\\"it's\\\" | tr a-z A-Z\"",
        \\"commandActions":[{"type":"unknown","command":"echo \"it's\" | tr a-z A-Z"}],"aggregatedOutput":"IT'S\n"}
    );
    const x = v(a, extra);
    for (x.object.keys(), x.object.values()) |k, val| json.put(a, &c, k, val) catch @panic("oom");
    return c;
}

fn textAt(e: Entry) []const u8 {
    return e.blocks[0].text.text;
}

test "a_command_run_with_an_exclamation_mark_is_recorded_once_ended_as_claude_codes_shell_mode_records_one" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    // As Codex 0.162.0 gave it: wrapped in its shell, with the command as typed as its one action.
    const e = entries(a, shellItem(a, "{}"), false);
    try testing.expectEqual(2, e.len);
    try testing.expectEqualStrings("exec-1:use", e[0].uuid);
    try testing.expectEqualStrings("exec-1:result", e[1].uuid);
    for (e) |x| try testing.expectEqual(p.TranscriptEntryRole.user, x.role);
    try testing.expectEqualStrings("<bash-input>echo \"it's\" | tr a-z A-Z</bash-input>", textAt(e[0]));
    try testing.expectEqualStrings("<bash-stdout>IT'S\n</bash-stdout><bash-stderr></bash-stderr>", textAt(e[1]));
    try testing.expectEqualStrings("1970-01-01T00:00:02.000Z", e[1].ts.?);

    const failed = entries(a, shellItem(a, "{\"status\":\"failed\",\"exitCode\":3}"), false);
    try testing.expectEqualStrings("<bash-stdout></bash-stdout><bash-stderr>IT'S\n</bash-stderr>", textAt(failed[1]));
    try testing.expectEqual(0, entries(a, shellItem(a, "{}"), true).len);
    try testing.expectEqual(0, entries(a, shellItem(a, "{\"status\":\"inProgress\"}"), false).len);
    // Without one action, the command is shown as Codex ran it.
    const wrapped = entries(a, shellItem(a, "{\"commandActions\":[]}"), false);
    try testing.expectEqualStrings("<bash-input>/bin/zsh -lc \"echo \\\"it's\\\" | tr a-z A-Z\"</bash-input>", textAt(wrapped[0]));
}

test "a_compaction_is_its_mark_once_it_has_ended" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const item = v(a, "{\"type\":\"contextCompaction\",\"id\":\"c1\",\"startedAtMs\":3000}");
    try testing.expectEqual(0, entries(a, item, true).len);
    try expectEntries(a,
        \\[{"uuid":"c1","ts":"1970-01-01T00:00:03.000Z","role":"system","compaction":"mark","blocks":[{"type":"text","text":"Conversation compacted"}]}]
    , entries(a, item, false));
}

test "slash_offers_compacting_then_the_skills_that_are_on_and_a_message_naming_one_takes_its_file" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const listed = v(a,
        \\{"data":[{"cwd":"/work","errors":[],"skills":[
        \\{"name":"review-agent","description":"Review code.\nRead-only.","path":"/s/review/SKILL.md","enabled":true,"scope":"system"},
        \\{"name":"browser:control","description":"long","shortDescription":"legacy","interface":{"shortDescription":"Browser"},"path":"/s/browser/SKILL.md","enabled":true,"scope":"user"},
        \\{"name":"imagegen","description":"Images","shortDescription":"","path":"/s/imagegen/SKILL.md","enabled":true,"scope":"system"},
        \\{"name":"off","description":"Off","path":"/s/off/SKILL.md","enabled":false,"scope":"user"},
        \\{"name":"compact","description":"A skill of the same name","path":"/s/compact/SKILL.md","enabled":true,"scope":"repo"}]}]}
    );
    const offered = try map.skillsOf(a, listed);
    const want = [_]Shown{
        .{ "compact", "これまでの会話を要約して、コンテキストを空けます" },
        .{ "browser:control", "Browser" },
        .{ "imagegen", "Images" },
        .{ "review-agent", "Review code. Read-only." },
    };
    try testing.expectEqual(want.len, offered.len);
    for (want, offered) |w, s| {
        try testing.expectEqualStrings(w[0], s.name);
        try testing.expectEqualStrings(w[1], s.description.?);
    }
    try testing.expectEqual(1, (try map.skillsOf(a, v(a, "{}"))).len);

    try testing.expectEqualStrings("review-agent", map.slashName("/review-agent 直前の commit").?);
    try testing.expectEqual(null, map.slashName("/"));
    try testing.expectEqual(null, map.slashName("review-agent"));
    try testing.expectEqualStrings("/s/review/SKILL.md", map.skillPath(listed, "review-agent").?);
    try testing.expectEqual(null, map.skillPath(listed, "off"));
    try testing.expectEqualStrings("ls -la", map.inputKind("!ls -la ").shell);
    try testing.expectEqual(map.InputKind.compact, map.inputKind("/compact "));
    try testing.expectEqual(map.InputKind.message, map.inputKind("/compact では何をするか"));
}

test "any_other_item_is_a_call_named_after_its_kind" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const e = entries(a, v(a, "{\"type\":\"newKind\",\"id\":\"n1\",\"text\":\"1. 読む\",\"startedAtMs\":5}"), false);
    try testing.expectEqualStrings("n1", e[0].uuid);
    const use = e[0].blocks[0].tool_use;
    try testing.expectEqualStrings("newKind", use.name);
    try testing.expectEqualStrings("{\"text\":\"1. 読む\"}", use.input);
    try testing.expectEqual(0, entries(a, v(a, "{\"type\":\"newKind\",\"id\":\"n1\"}"), true).len);
    try testing.expectEqual(null, try map.toolOf(a, v(a, "{\"type\":\"newKind\",\"id\":\"n1\"}")));
}

test "an_interrupted_turn_leaves_its_mark_a_failed_one_its_error_and_a_completed_one_nothing" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const mark = (try map.entriesOfTurnEnd(a, v(a, "{\"id\":\"t1\",\"status\":\"interrupted\",\"completedAt\":3}")))[0];
    try testing.expectEqual(true, mark.interrupted.?);
    try testing.expectEqualStrings("t1:interrupted", mark.uuid);
    try testing.expectEqualStrings("1970-01-01T00:00:03.000Z", mark.ts.?);
    const failed = (try map.entriesOfTurnEnd(a, v(a, "{\"id\":\"t2\",\"status\":\"failed\",\"error\":{\"message\":\"usage limit\"}}")))[0];
    try expectJson(a, "[{\"type\":\"text\",\"text\":\"usage limit\"}]", asJson(a, failed).get("blocks").?);
    try testing.expectEqual(p.TranscriptEntryRole.system, failed.role);
    try testing.expectEqualStrings("usage limit", map.turnError(failed).?);
    try testing.expectEqual(null, map.turnError(mark));
    try testing.expectEqual(0, (try map.entriesOfTurnEnd(a, v(a, "{\"id\":\"t3\",\"status\":\"completed\"}"))).len);
}

test "a_conversation_is_read_turn_by_turn_in_order" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const e = try map.transcriptOf(a, &.{
        v(a, "{\"id\":\"t1\",\"status\":\"completed\"}"),
        v(a, "{\"id\":\"t2\",\"status\":\"interrupted\"}"),
    }, &.{
        .{ .turn_id = "t1", .item = v(a, "{\"type\":\"userMessage\",\"id\":\"u1\",\"content\":[{\"type\":\"text\",\"text\":\"1\"}]}") },
        .{ .turn_id = "t1", .item = v(a, "{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"2\"}") },
        .{ .turn_id = "t2", .item = v(a, "{\"type\":\"userMessage\",\"id\":\"u2\",\"content\":[{\"type\":\"text\",\"text\":\"3\"}]}") },
        .{ .turn_id = "t2", .item = v(a, "{\"type\":\"reasoning\",\"id\":\"r1\"}") },
    });
    const want = [_][]const u8{ "u1", "m1", "u2", "t2:interrupted" };
    try testing.expectEqual(want.len, e.len);
    for (want, e) |w, x| try testing.expectEqualStrings(w, x.uuid);
}

test "the_last_thing_the_agent_said_is_the_turns_summary" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const items = v(a,
        \\[{"type":"agentMessage","id":"1","text":"a"},{"type":"reasoning","id":"2"},{"type":"agentMessage","id":"3","text":"b"}]
    );
    try testing.expectEqualStrings("b", map.lastAgentText(items).?);
    try testing.expectEqual(null, map.lastAgentText(v(a, "[]")));
    try testing.expectEqual(null, map.lastAgentText(null));
}

fn request(a: Allocator, id: Value, method: []const u8, params: Value, item: ?Value) !?map.CodexRequest {
    return map.requestOf(a, id, method, params, item, 100);
}

const COMMAND_APPROVAL = "item/commandExecution/requestApproval";
const FILE_APPROVAL = "item/fileChange/requestApproval";
const PERMISSIONS_APPROVAL = "item/permissions/requestApproval";

fn commandRequest(a: Allocator, extra: []const u8) !map.CodexRequest {
    const params = extend(a, "{\"threadId\":\"t\",\"command\":\"touch a.txt\",\"cwd\":\"/w\"}", extra);
    return (try request(a, .{ .int = 7 }, COMMAND_APPROVAL, params, null)).?;
}

/// The decisions Codex 0.162.0 lists for a command it proposes a rule for.
const OFFERED_WITH_RULE =
    \\["accept",{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["touch","a.txt"]}},"cancel"]
;

const RULE_NAME = "ずっと・すべての Codex で、「touch a.txt」で始まるコマンド";
const RULE_REPLY =
    \\{"decision":{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["touch","a.txt"]}}}
;

fn expectReply(a: Allocator, r: map.CodexRequest, decision: p.PermissionDecision, answers: ?[]const p.QuestionAnswer, want: []const u8) !void {
    var why: Why = .{};
    const got = try map.replyOf(a, r, decision, answers, &why);
    try testing.expectEqualStrings(want, try json.stringifyAlloc(a, got));
}

fn expectNoReply(a: Allocator, r: map.CodexRequest, decision: p.PermissionDecision) !void {
    var why: Why = .{};
    try testing.expectError(error.Failed, map.replyOf(a, r, decision, null, &why));
    try testing.expectEqualStrings("この確認には「今後も許可」を使えません。", why.text);
}

test "a_commands_approval_allow_deny_and_always_with_the_rule_codex_offers" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const r = try commandRequest(a, "{\"proposedExecpolicyAmendment\":[\"touch\",\"a.txt\"],\"availableDecisions\":" ++ OFFERED_WITH_RULE ++ "}");
    try testing.expectEqualStrings("codex-7", r.info.id);
    try testing.expectEqualStrings("Bash", r.info.tool_name);
    try testing.expectEqualStrings("touch a.txt", r.info.summary.?);
    try testing.expectEqualStrings(RULE_NAME, r.info.always.?);
    try testing.expectEqualStrings("{\n  \"command\": \"touch a.txt\",\n  \"cwd\": \"/w\"\n}", r.info.input);
    try expectReply(a, r, .allow, null, "{\"decision\":\"accept\"}");
    try expectReply(a, r, .deny, null, "{\"decision\":\"decline\"}");
    try expectReply(a, r, .always, null, RULE_REPLY);
}

test "a_codex_that_lists_no_decisions_offers_the_rule_it_proposes" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const r = try commandRequest(a, "{\"proposedExecpolicyAmendment\":[\"touch\",\"a.txt\"]}");
    try testing.expectEqualStrings(RULE_NAME, r.info.always.?);
    try expectReply(a, r, .always, null, RULE_REPLY);
}

const HOST_RULE =
    \\{"applyNetworkPolicyAmendment":{"network_policy_amendment":{"host":"example.com","action":"allow"}}}
;
const NETWORK_CONTEXT = "\"networkApprovalContext\":{\"host\":\"example.com\",\"protocol\":\"https\"}";

test "without_a_rule_offered_always_allows_the_command_or_the_host_for_the_session" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const r = try commandRequest(a, "{\"availableDecisions\":[\"accept\",\"acceptForSession\",\"cancel\"]}");
    try testing.expectEqualStrings("このセッションの間、同じコマンド", r.info.always.?);
    try expectReply(a, r, .always, null, "{\"decision\":\"acceptForSession\"}");
    const network = try commandRequest(a, "{" ++ NETWORK_CONTEXT ++ ",\"availableDecisions\":[\"accept\",\"acceptForSession\"," ++ HOST_RULE ++ ",\"cancel\"]}");
    try testing.expectEqualStrings("このセッションの間、example.com への接続", network.info.always.?);
    try expectReply(a, network, .always, null, "{\"decision\":\"acceptForSession\"}");
    // Only the rule for the host (a network policy amendment): not offered as "always".
    const host_rule_only = try commandRequest(a, "{" ++ NETWORK_CONTEXT ++ ",\"availableDecisions\":[\"accept\"," ++ HOST_RULE ++ ",\"cancel\"]}");
    try testing.expectEqual(null, host_rule_only.info.always);
    try expectNoReply(a, host_rule_only, .always);
    // Both offered: the rule, as before Codex listed its decisions.
    const both = try commandRequest(a,
        \\{"availableDecisions":["accept","acceptForSession",{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["touch","a.txt"]}},"cancel"]}
    );
    try testing.expectEqualStrings(RULE_NAME, both.info.always.?);
}

test "always_that_codex_does_not_offer_is_not_shown_and_cannot_be_answered" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    // A command with more permissions: Codex proposes a rule but does not offer it.
    const r = try commandRequest(a, "{\"proposedExecpolicyAmendment\":[\"touch\",\"a.txt\"],\"availableDecisions\":[\"accept\",\"cancel\"]}");
    try testing.expectEqual(null, r.info.always);
    try expectNoReply(a, r, .always);
    const bare = try commandRequest(a, "{}");
    try testing.expectEqual(null, bare.info.always);
    try expectNoReply(a, bare, .always);
}

fn fileChangeRequest(a: Allocator, changes: []const u8, extra: []const u8) !map.CodexRequest {
    var item = v(a, "{\"type\":\"fileChange\",\"id\":\"p1\",\"status\":\"inProgress\"}");
    try json.put(a, &item, "changes", v(a, changes));
    const params = extend(a, "{\"threadId\":\"t\",\"itemId\":\"p1\",\"reason\":\"write\",\"grantRoot\":null}", extra);
    return (try request(a, str("f"), FILE_APPROVAL, params, item)).?;
}

const OFFERED = "{\"availableDecisions\":[\"accept\",\"acceptForSession\",\"cancel\"]}";

test "a_file_changes_approval_says_what_the_change_is_from_the_item_as_it_started" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const r = try fileChangeRequest(a, "[{\"path\":\"a.txt\",\"kind\":{\"type\":\"add\"},\"diff\":\"+x\"}]", "{\"availableDecisions\":[\"accept\",\"acceptForSession\",\"decline\",\"cancel\"]}");
    try testing.expectEqualStrings("apply_patch", r.info.tool_name);
    try testing.expectEqualStrings("a.txt", r.info.summary.?);
    try testing.expect(std.mem.indexOf(u8, r.info.input, "\"reason\": \"write\"") != null);
    try testing.expectEqualStrings("このセッションの間、a.txt", r.info.always.?);
    try testing.expectEqualStrings("codex-f", r.info.id);
    try expectReply(a, r, .allow, null, "{\"decision\":\"accept\"}");
    try expectReply(a, r, .deny, null, "{\"decision\":\"decline\"}");
    try expectReply(a, r, .always, null, "{\"decision\":\"acceptForSession\"}");
}

test "a_file_change_is_allowed_from_now_on_only_when_codex_offers_it" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    // Codex 0.162.0 lists no decisions for a file change.
    const unlisted = try fileChangeRequest(a, "[{\"path\":\"a.txt\"}]", "{}");
    const not_offered = try fileChangeRequest(a, "[{\"path\":\"a.txt\"}]", "{\"availableDecisions\":[\"accept\",\"decline\",\"cancel\"]}");
    for ([_]map.CodexRequest{ unlisted, not_offered }) |r| {
        try testing.expectEqual(null, r.info.always);
        try expectNoReply(a, r, .always);
        try expectReply(a, r, .allow, null, "{\"decision\":\"accept\"}");
    }
}

test "a_file_change_that_moves_a_file_shows_where_it_moves_it_to" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const r = try fileChangeRequest(a, "[{\"path\":\"a.txt\",\"kind\":{\"type\":\"update\",\"move_path\":\"b.txt\"},\"diff\":\"\"}]", OFFERED);
    try testing.expectEqualStrings("a.txt → b.txt", r.info.summary.?);
    try testing.expect(std.mem.indexOf(u8, r.info.input, "\"move_path\": \"b.txt\"") != null);
    try testing.expectEqualStrings("このセッションの間、a.txt → b.txt", r.info.always.?);
    const kept = try fileChangeRequest(a, "[{\"path\":\"a.txt\",\"kind\":{\"type\":\"update\",\"move_path\":null},\"diff\":\"\"}]", "{}");
    try testing.expectEqualStrings("a.txt", kept.info.summary.?);
    try testing.expect(std.mem.indexOf(u8, kept.info.input, "move_path") == null);
}

test "a_file_change_whose_files_are_not_all_known_or_that_grants_a_root_is_allowed_once_only" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const params = v(a, "{\"threadId\":\"t\",\"itemId\":\"p1\",\"availableDecisions\":[\"accept\",\"acceptForSession\",\"cancel\"]}");
    const unknown = (try request(a, str("f"), FILE_APPROVAL, params, null)).?;
    const pathless = try fileChangeRequest(a, "[{\"path\":\"a.txt\"},{\"kind\":{\"type\":\"add\"}}]", OFFERED);
    const root = try fileChangeRequest(a, "[{\"path\":\"a.txt\"}]", "{\"grantRoot\":\"/w\",\"availableDecisions\":[\"accept\",\"acceptForSession\",\"cancel\"]}");
    for ([_]map.CodexRequest{ unknown, pathless, root }) |r| {
        try testing.expectEqual(null, r.info.always);
        try expectNoReply(a, r, .always);
        try expectReply(a, r, .allow, null, "{\"decision\":\"accept\"}");
    }
}

test "a_request_for_more_permissions_grants_what_it_asks_for_this_turn_the_session_or_nothing" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const params = v(a,
        \\{"threadId":"t","cwd":"/w","reason":"needs network","permissions":{"network":{"enabled":true},"fileSystem":null}}
    );
    const r = (try request(a, .{ .int = 1 }, PERMISSIONS_APPROVAL, params, null)).?;
    try testing.expectEqualStrings("needs network", r.info.summary.?);
    try testing.expectEqualStrings("このセッションの間、要求された権限", r.info.always.?);
    try expectReply(a, r, .allow, null, "{\"permissions\":{\"network\":{\"enabled\":true}},\"scope\":\"turn\"}");
    try expectReply(a, r, .always, null, "{\"permissions\":{\"network\":{\"enabled\":true}},\"scope\":\"session\"}");
    try expectReply(a, r, .deny, null, "{\"permissions\":{},\"scope\":\"turn\"}");
}

test "more_permissions_than_the_card_shows_are_granted_for_this_turn_only" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    var paths: json.Array = .empty;
    for (0..100) |i| try paths.append(a, str(try std.fmt.allocPrint(a, "/w/dir-{d}", .{i})));
    var params = v(a, "{\"threadId\":\"t\",\"cwd\":\"/w\"}");
    try json.put(a, &params, "permissions", try json.from(a, .{ .network = null, .fileSystem = .{ .read = null, .write = Value{ .array = paths } } }));
    const r = (try request(a, .{ .int = 1 }, PERMISSIONS_APPROVAL, params, null)).?;
    try testing.expect(std.mem.indexOf(u8, r.info.input, "… (+") != null);
    try testing.expectEqual(null, r.info.always);
    try expectNoReply(a, r, .always);
    const want = try std.fmt.allocPrint(a, "{{\"permissions\":{{\"fileSystem\":{{\"read\":null,\"write\":{s}}}}},\"scope\":\"turn\"}}", .{try json.stringifyAlloc(a, .{ .array = paths })});
    try expectReply(a, r, .allow, null, want);
}

test "a_question_of_codex_is_a_question_card_and_its_answers_go_back_by_the_questions_id" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const params = v(a,
        \\{"threadId":"t","questions":[
        \\{"id":"q1","header":"進め方","question":"どちらにしますか？","isOther":true,"isSecret":false,
        \\"options":[{"label":"A","description":"先に"},{"label":"B","description":""}]},
        \\{"id":"q2","header":"","question":"名前は？","isOther":true,"isSecret":false,"options":null}]}
    );
    const r = (try request(a, .{ .int = 2 }, "item/tool/requestUserInput", params, null)).?;
    try testing.expectEqualStrings("AskUserQuestion", r.info.tool_name);
    const asked = (try r.info.toJson(a)).get("questions").?;
    try expectJson(a,
        \\[{"question":"どちらにしますか？","header":"進め方","options":[{"label":"A","description":"先に"},{"label":"B"}]},{"question":"名前は？","options":[]}]
    , asked);
    try testing.expect(std.mem.startsWith(u8, r.info.input, "{\n  \"questions\": [\n    {\n      \"question\": \"どちらにしますか？\",\n      \"header\": \"進め方\",\n      \"options\": ["));
    try testing.expectEqualStrings("どちらにしますか？", r.info.summary.?);
    const answers = [_]p.QuestionAnswer{ .{ .picked = &.{1} }, .{ .picked = &.{}, .text = " がしょう " } };
    try expectReply(a, r, .allow, &answers, "{\"answers\":{\"q1\":{\"answers\":[\"B\"]},\"q2\":{\"answers\":[\"がしょう\"]}}}");
    try expectReply(a, r, .deny, null, "{\"answers\":{}}");
}

test "a_request_that_gashos_cards_cannot_show_is_not_taken" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    try testing.expectEqual(null, try request(a, .{ .int = 3 }, "mcpServer/elicitation/request", v(a, "{\"threadId\":\"t\"}"), null));
}

test "json_is_written_with_two_spaces_as_javascript_does" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    try testing.expectEqualStrings("{}", try map.stringifyPretty(a, v(a, "{}")));
    try testing.expectEqualStrings("[]", try map.stringifyPretty(a, v(a, "[]")));
    try testing.expectEqualStrings(
        "{\n  \"a\": [\n    1,\n    2.5,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": {}\n}",
        try map.stringifyPretty(a, v(a, "{\"a\":[1,2.5,{\"b\":null}],\"c\":{}}")),
    );
}

test "a_decision_this_version_does_not_know_is_answered_as_typescript_does" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const u: p.PermissionDecision = .unrecognized;
    const with_rule = try commandRequest(a, "{\"proposedExecpolicyAmendment\":[\"ls\"]}");
    try expectReply(a, with_rule, u, null, "{\"decision\":{\"acceptWithExecpolicyAmendment\":{\"execpolicy_amendment\":[\"ls\"]}}}");
    try expectNoReply(a, try commandRequest(a, "{}"), u);
    const item = v(a, "{\"type\":\"fileChange\",\"id\":\"p1\",\"changes\":[]}");
    const change = (try request(a, .{ .int = 1 }, FILE_APPROVAL, v(a, "{\"threadId\":\"t\",\"itemId\":\"p1\"}"), item)).?;
    try expectReply(a, change, u, null, "{\"decision\":\"decline\"}");
    const more = (try request(a, .{ .int = 2 }, PERMISSIONS_APPROVAL, v(a, "{\"threadId\":\"t\",\"permissions\":{\"network\":{\"enabled\":true}}}"), null)).?;
    try expectReply(a, more, u, null, "{\"permissions\":{\"network\":{\"enabled\":true}},\"scope\":\"turn\"}");
}

const MODELS_PAGE =
    \\{"data":[
    \\{"id":"preset","model":"gpt-a","displayName":"GPT-A","hidden":false,
    \\"supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Fast"},{"reasoningEffort":"high"}],"defaultReasoningEffort":"low"},
    \\{"id":"gpt-hidden","model":"gpt-hidden","displayName":"Hidden","hidden":true},
    \\{"id":"gpt-b","displayName":""},
    \\{"displayName":"No id"}]}
;

test "the_models_are_those_codexs_picker_lists_with_what_turn_start_takes_and_their_effort_levels" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    var list: json.Array = .empty;
    for (try map.modelsOf(a, v(a, MODELS_PAGE))) |m| try list.append(a, try m.agentModel().toJson(a));
    try expectJson(a,
        \\[{"id":"gpt-a","name":"GPT-A","efforts":["low","high"],"defaultEffort":"low"},{"id":"gpt-b","name":"gpt-b","efforts":[]}]
    , .{ .array = list });
    try testing.expectEqual(0, (try map.modelsOf(a, v(a, "{}"))).len);
}

test "the_models_codex_offers_leave_out_the_hidden_ones_and_tell_its_default" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const got = try map.modelsOf(a, v(a,
        \\{"data":[
        \\{"id":"gpt-a","model":"gpt-a","displayName":"GPT A","isDefault":true,"defaultReasoningEffort":"medium",
        \\"supportedReasoningEfforts":[{"reasoningEffort":"low","description":""},{"reasoningEffort":"medium","description":""}]},
        \\{"id":"gpt-old","model":"gpt-old","hidden":true,"supportedReasoningEfforts":[]},
        \\{"id":"gpt-b","supportedReasoningEfforts":[]},
        \\{"displayName":"名前だけ"}]}
    ));
    try testing.expectEqual(2, got.len);
    try testing.expectEqualStrings("gpt-a", got[0].id);
    try testing.expectEqualStrings("GPT A", got[0].name);
    try testing.expectEqual(2, got[0].efforts.len);
    try testing.expectEqualStrings("medium", got[0].efforts[1]);
    try testing.expectEqualStrings("medium", got[0].default_effort.?);
    try testing.expect(got[0].is_default and !got[0].fast);
    try testing.expectEqualStrings("gpt-b", got[1].id);
    try testing.expectEqualStrings("gpt-b", got[1].name);
    try testing.expectEqual(0, got[1].efforts.len);
    try testing.expectEqual(null, got[1].default_effort);
    try testing.expect(!got[1].is_default and !got[1].fast);
}

test "a_message_naming_a_skill_takes_its_images_and_the_skill" {
    var ar: A = .init();
    defer ar.deinit();
    const a = ar.al();
    const got = try map.skillInput(a, "/review 見て", &.{"/a/1-x.png"}, "review", "/s/review/SKILL.md");
    try testing.expectEqualStrings(
        "[{\"type\":\"text\",\"text\":\"/review 見て\",\"text_elements\":[]},{\"type\":\"localImage\",\"path\":\"/a/1-x.png\"},{\"type\":\"skill\",\"name\":\"review\",\"path\":\"/s/review/SKILL.md\"}]",
        try json.stringifyAlloc(a, got),
    );
}
