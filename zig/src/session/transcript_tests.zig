// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of transcript.rs.

const std = @import("std");
const Allocator = std.mem.Allocator;
const testing = std.testing;
const Io = std.Io;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const t = @import("transcript.zig");
const text_of = @import("transcript_text.zig");

const Value = json.Value;
const Meta = t.TranscriptMeta;
const Entry = p.TranscriptEntry;
const Block = p.TranscriptBlock;
const io = testing.io;

/// What a test uses: an arena for the records and entries, and a meta.
const Ctx = struct {
    arena: std.heap.ArenaAllocator,
    meta: Meta,

    fn init() Ctx {
        return .{ .arena = .init(testing.allocator), .meta = .init(testing.allocator) };
    }

    fn deinit(c: *Ctx) void {
        c.meta.deinit();
        c.arena.deinit();
    }

    fn a(c: *Ctx) Allocator {
        return c.arena.allocator();
    }

    fn j(c: *Ctx, x: anytype) !Value {
        return json.from(c.a(), x);
    }

    fn raw(c: *Ctx, text: []const u8) !Value {
        return json.parse(c.a(), text);
    }

    fn record(c: *Ctx, x: anytype) !?Entry {
        // A round trip through text, so that the record is as one read from a file.
        const line = try json.stringifyAlloc(c.a(), try c.j(x));
        return t.parseRecord(c.a(), try json.parse(c.a(), line), &c.meta);
    }

    fn parse(c: *Ctx, records: []const Value) ![]Entry {
        var out: std.ArrayList(Entry) = .empty;
        for (records) |r| {
            if (try t.parseRecord(c.a(), r, &c.meta)) |e| try out.append(c.a(), e);
        }
        return out.items;
    }

    /// The entry of one record, as it is sent (JSON), or null when the record has none.
    fn one(c: *Ctx, x: anytype) !Value {
        const e = try c.record(x) orelse return .null;
        return p.toJson(c.a(), e);
    }

    /// `text` is a JSON text.
    fn expectJson(c: *Ctx, want: []const u8, got: Value) !void {
        const w = try c.raw(want);
        if (!w.eql(got)) {
            std.debug.print("want {s}\ngot  {s}\n", .{ want, try json.stringifyAlloc(c.a(), got) });
            return error.TestExpectedEqual;
        }
    }

    /// What a slash command printed, as a user message.
    fn printed(c: *Ctx, said: []const u8) !Value {
        const content = try std.fmt.allocPrint(c.a(), "<local-command-stdout>{s}</local-command-stdout>", .{said});
        return c.one(.{ .type = "user", .uuid = said, .message = .{ .role = "user", .content = content } });
    }

    fn call(c: *Ctx, id: []const u8, name: []const u8, input: []const u8, ts: []const u8) !Value {
        return c.j(.{
            .type = "assistant",
            .uuid = try std.fmt.allocPrint(c.a(), "a-{s}", .{id}),
            .timestamp = ts,
            .message = .{ .model = "claude-haiku-5-5", .content = .{.{ .type = "tool_use", .id = id, .name = name, .input = try c.raw(input) }} },
        });
    }

    /// `kept`: a JSON text of the record's toolUseResult.
    fn result(c: *Ctx, id: []const u8, said: []const u8, kept: ?[]const u8, ts: []const u8) !Value {
        var r = try c.j(.{
            .type = "user",
            .uuid = try std.fmt.allocPrint(c.a(), "u-{s}", .{id}),
            .timestamp = ts,
            .message = .{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = id, .content = said }} },
        });
        if (kept) |k| try json.put(c.a(), &r, "toolUseResult", try c.raw(k));
        return r;
    }

    fn lines(c: *Ctx, records: []const Value) ![]const u8 {
        var out: std.ArrayList(u8) = .empty;
        for (records) |r| {
            try out.appendSlice(c.a(), try json.stringifyAlloc(c.a(), r));
            try out.append(c.a(), '\n');
        }
        return out.items;
    }

    fn ids(c: *Ctx) ![]const []const u8 {
        const list = try c.meta.background.list(c.a());
        const out = try c.a().alloc([]const u8, list.len);
        for (list, out) |task, *o| o.* = task.id;
        return out;
    }
};

fn ms(s: []const u8) i64 {
    return js.dateParse(s).?;
}

fn expectStrings(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn firstText(e: Entry) []const u8 {
    return e.blocks[0].text.text;
}

/// The entries read by a tail, kept in `arena`.
const Kept = struct {
    arena: Allocator,
    entries: std.ArrayList(Entry) = .empty,

    fn each(k: *Kept, _: Allocator, _: *Meta, entries: []Entry) Allocator.Error!void {
        for (entries) |e| {
            const v = p.toJson(k.arena, e) catch return error.OutOfMemory;
            const text = try json.stringifyAlloc(k.arena, v);
            const copy = p.parse(Entry, k.arena, text) catch return error.OutOfMemory;
            try k.entries.append(k.arena, copy);
        }
    }
};

fn read(tail: *t.TranscriptTail, meta: *Meta, kept: *Kept) !void {
    try tail.read(io, meta, kept, Kept.each);
}

fn expectEntries(c: *Ctx, want: []const Entry, got: []const Entry) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(try p.stringify(c.a(), w), try p.stringify(c.a(), g));
    }
}

fn writeFile(path: []const u8, text: []const u8) !void {
    try fs.write(io, path, text, .{});
}

fn appendFile(path: []const u8, text: []const u8) !void {
    const fh = try Io.Dir.cwd().openFile(io, path, .{ .mode = .write_only });
    defer fh.close(io);
    try fh.writePositionalAll(io, text, try fh.length(io));
}

/// The files of a test.
fn tempDir() !fs.TempDir {
    return fs.TempDir.init(io, testing.allocator, "transcript-");
}

test "names of models" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    try testing.expectEqualStrings("Opus 5.5", try t.modelLabel(a, "claude-opus-5-5"));
    try testing.expectEqualStrings("Sonnet 4.5", try t.modelLabel(a, "claude-sonnet-4-5-20250929"));
    try testing.expectEqualStrings("Haiku 5", try t.modelLabel(a, "claude-haiku-5"));
    try testing.expectEqualStrings("claude-3-5-sonnet", try t.modelLabel(a, "claude-3-5-sonnet"));
    try testing.expectEqualStrings("Opus 4.6", t.baseModel("Opus 4.6 (1M context)"));
    try testing.expectEqualStrings("Opus 4.6", t.baseModel("Opus 4.6"));
    try testing.expectEqualStrings("a (b) c", t.baseModel("a (b) c"));
}

test "user text assistant tools and meta" {
    var c: Ctx = .init();
    defer c.deinit();
    const long = try c.a().alloc(u8, 5000);
    @memset(long, 'a');
    const input = try c.raw(try std.fmt.allocPrint(c.a(), "{{\"file_path\":\"/x.ts\",\"n\":1.0,\"content\":\"{s}\"}}", .{long}));
    const pr = .{ .type = "pr-link", .prNumber = 12, .prUrl = "https://github.com/o/r/pull/12", .prRepository = "o/r" };
    const entries = try c.parse(&.{
        try c.j(.{ .type = "user", .uuid = "u1", .timestamp = "2026-11-11T08:56:45.000Z", .gitBranch = "main", .message = .{ .role = "user", .content = "[Request interrupted by user]" } }),
        try c.j(.{ .type = "assistant", .uuid = "a1", .effort = "high", .message = .{ .model = "claude-opus-5-5", .content = .{
            .{ .type = "thinking", .thinking = "..." },
            .{ .type = "text", .text = "実行します" },
            .{ .type = "tool_use", .id = "t1", .name = "Write", .input = input },
        } } }),
        try c.j(.{ .type = "ai-title", .aiTitle = "Title" }),
        try c.j(pr),
        try c.j(pr),
        try c.j(.{ .type = "cost-state", .totalCostUSD = 0.25 }),
        try c.j(.{ .type = "bridge-session", .bridgeSessionId = "cse_abc" }),
        try c.j(.{ .type = "user", .isMeta = true, .message = .{ .content = "hidden" } }),
    });
    try testing.expectEqual(2, entries.len);
    try testing.expectEqual(true, entries[0].interrupted);
    try testing.expectEqual(.user, entries[0].role);
    const use = entries[1].blocks[1].tool_use;
    try testing.expectEqualStrings("/x.ts", use.summary.?);
    try testing.expect(std.mem.startsWith(u8, use.input, "{\"file_path\":\"/x.ts\",\"n\":1,\"content\":\"aaa"));
    try testing.expect(std.mem.endsWith(u8, use.input, "… (+3040 chars)"));
    try testing.expectEqualStrings("main", c.meta.git_branch.?);
    try testing.expectEqual(ms("2026-11-11T08:56:45.000Z"), c.meta.last_activity_at.?);
    try testing.expectEqualStrings("Opus 5.5", c.meta.model.?);
    try testing.expectEqual(.high, c.meta.effort.?);
    try testing.expectEqualStrings("Title", c.meta.title.?);
    try testing.expectEqual(1, c.meta.pr_links.items.len);
    try testing.expectEqual(0.25, c.meta.cost_usd.?);
    try testing.expectEqualStrings("session_abc", c.meta.bridge_session_id.?);
}

test "commands and what they printed" {
    var c: Ctx = .init();
    defer c.deinit();
    const entries = try c.parse(&.{
        try c.j(.{ .type = "user", .message = .{ .content = "<command-message>model</command-message>\n<command-name>/model</command-name>\n<command-args>opus</command-args>" } }),
        try c.j(.{ .type = "user", .message = .{ .content = "<local-command-stdout>Set model to Opus 4.6 (1M context) for this session only</local-command-stdout>" } }),
        try c.j(.{ .type = "user", .message = .{ .content = "<local-command-stdout>Set effort level to xhigh</local-command-stdout>" } }),
        try c.j(.{ .type = "system", .content = "<local-command-stdout>Ultracode on</local-command-stdout>" }),
        try c.j(.{ .type = "user", .message = .{ .content = "<command-name>/rename</command-name>" } }),
        try c.j(.{ .type = "user", .message = .{ .content = "<local-command-stdout>Session renamed to: x</local-command-stdout>" } }),
        try c.j(.{ .type = "system", .commandRun = .{ .command = "rename" }, .content = "anything" }),
    });
    const shown = [_][]const u8{ "/model opus", "Set model to Opus 4.6 (1M context) for this session only", "Set effort level to xhigh", "Ultracode on" };
    try testing.expectEqual(shown.len, entries.len);
    for (shown, entries) |w, e| {
        try testing.expectEqualStrings(w, firstText(e));
        try testing.expectEqual(.system, e.role);
    }
    try testing.expectEqualStrings("Opus 4.6 (1M context)", c.meta.named_model.?);
    try testing.expectEqual(1, c.meta.session_switches.?);
    try testing.expectEqual(.xhigh, c.meta.effort.?);
    try testing.expectEqual(true, c.meta.ultracode.?);
}

test "pasted text notices and compaction" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    try testing.expectEqualStrings("hello", try t.unwrapPasted(a, "<pasted_content id=\"x\">\nhello\n</pasted_content id=\"x\">"));
    try testing.expectEqualStrings("a b c", try t.unwrapPasted(a, "a <pasted_content>b</pasted_content> c"));
    try testing.expectEqualStrings("<pasted_contentX>b</pasted_content>", try t.unwrapPasted(a, "<pasted_contentX>b</pasted_content>"));
    const notice = "<task-notification><task-id>b1</task-id><status>completed</status><summary>Done</summary></task-notification>";
    const split = try t.splitNotices(a, notice ++ " and more");
    try expectStrings(&.{"Done"}, split.notes);
    try testing.expectEqualStrings("and more", split.rest);
    const summary = "This session is being continued.\nSummary:\n<summary>The work</summary>\n\nIf you need specific details from before compaction, read it.";
    try testing.expectEqualStrings("The work", t.compactSummaryText(summary));
    const entries = try c.parse(&.{
        try c.j(.{ .type = "system", .subtype = "compact_boundary" }),
        try c.j(.{ .type = "user", .isCompactSummary = true, .message = .{ .content = summary } }),
        try c.j(.{ .type = "user", .message = .{ .content = notice } }),
    });
    try testing.expectEqual(.mark, entries[0].compaction.?);
    try testing.expectEqualStrings("Conversation compacted", firstText(entries[0]));
    try testing.expectEqual(.summary, entries[1].compaction.?);
    try testing.expectEqualStrings("Done", firstText(entries[2]));
    try testing.expectEqual(.system, entries[2].role);
}

test "background work and what claude code says of it" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.parse(&.{
        try c.call("a1", "Agent", "{\"description\":\"reader 2\",\"prompt\":\"…\"}", "2026-11-14T16:23:04.000Z"),
        try c.result("a1", "Async agent launched successfully.", "{\"status\":\"async_launched\",\"agentId\":\"aeec7\"}", "2026-11-14T16:23:04.500Z"),
        try c.call("t1", "Bash", "{\"command\":\"sleep 900\\nmore\",\"run_in_background\":true}", "2026-11-14T16:30:00.000Z"),
        try c.result("t1", "Command running in background with ID: b1.", null, "2026-11-14T16:30:00.500Z"),
        try c.call("m1", "Monitor", "{\"ws\":{\"url\":\"wss://x\"}}", "2026-11-14T16:30:01.000Z"),
        try c.result("m1", "Monitor started (task m-1)", null, "2026-11-14T16:30:01.500Z"),
        try c.call("w1", "Workflow", "{\"script\":\"export const meta = { name: 'review-all' }\"}", "2026-11-14T16:30:02.000Z"),
        try c.result("w1", "Workflow launched in background. Task ID: w-1", null, "2026-11-14T16:30:02.500Z"),
        try c.call("s1", "TaskStop", "{\"task_id\":\"m-1\"}", "2026-11-14T16:30:03.000Z"),
        try c.result("s1", "stopped", null, "2026-11-14T16:30:03.500Z"),
    });
    const list = try c.meta.background.list(c.a());
    try testing.expectEqual(3, list.len);
    try testing.expectEqualStrings("aeec7", list[0].id);
    try testing.expectEqual(.agent, list[0].kind);
    try testing.expectEqualStrings("reader 2", list[0].title);
    try testing.expect(list[0].command == null);
    try testing.expectEqualStrings("b1", list[1].id);
    try testing.expectEqual(.shell, list[1].kind);
    try testing.expectEqualStrings("sleep 900", list[1].title);
    try testing.expectEqualStrings("sleep 900\nmore", list[1].command.?);
    try testing.expectEqualStrings("w-1", list[2].id);
    try testing.expectEqual(.workflow, list[2].kind);
    try testing.expectEqualStrings("review-all", list[2].title);
    const claude: t.ClaudeState = .{ .status = "shell", .at = @floatFromInt(ms("2026-11-14T16:31:00.000Z")) };
    try c.meta.background.settle(testing.allocator, claude, runs);
    try expectStrings(&.{"b1"}, try c.ids());
    // The end that a notice tells.
    var meta2: Meta = .init(testing.allocator);
    defer meta2.deinit();
    try meta2.background.notices(testing.allocator, "<task-notification><task-id> b1 </task-id><status> killed </status></task-notification>");
    try testing.expect(meta2.background.ended.contains("b1"));
}

fn runs(claude: t.ClaudeState, task: p.BackgroundTask) bool {
    return t.mayRun(task, claude, null);
}

test "claude codes state says what still runs" {
    var c: Ctx = .init();
    defer c.deinit();
    const task = struct {
        fn f(id: []const u8, kind: p.BackgroundTaskKind, at: i64) p.BackgroundTask {
            return .{ .id = id, .kind = kind, .title = id, .started_at = at };
        }
    }.f;
    const all = [_]p.BackgroundTask{ task("s", .shell, 2000), task("m", .monitor, 2000), task("a", .agent, 2000), task("w", .workflow, 2000), task("old", .shell, 500) };
    const Case = struct { t.ClaudeState, ?i64, []const []const u8 };
    const cases = [_]Case{
        .{ .{ .status = "idle" }, 1000, &.{} },
        .{ .{ .status = "shell" }, 1000, &.{ "s", "m" } },
        .{ .{ .status = "busy" }, 1000, &.{ "s", "m", "a", "w" } },
        .{ .{ .status = "waiting" }, null, &.{ "s", "m", "a", "w", "old" } },
        .{ .{ .status = "idle", .at = 1500 }, 1000, &.{ "s", "m", "a", "w" } },
        .{ .{ .status = "idle", .at = 2500 }, 1000, &.{} },
    };
    for (cases) |case| {
        const got = try t.runningTasks(c.a(), &all, case[0], case[1]);
        try testing.expectEqual(case[2].len, got.len);
        for (case[2], got) |w, g| try testing.expectEqualStrings(w, g.id);
    }
}

test "files claude sent and questions" {
    var c: Ctx = .init();
    defer c.deinit();
    const entries = try c.parse(&.{try c.raw(
        \\{"type":"assistant","cwd":"/work","message":{"content":[
        \\{"type":"tool_use","id":"f1","name":"SendUserFile","input":{"files":["shot.png","/tmp/a.pdf"],"caption":" look ","display":"attach"}},
        \\{"type":"tool_use","id":"q1","name":"AskUserQuestion","input":{"questions":[]}}]}}
    )});
    const sent = entries[0].blocks[0].tool_use.sent.?;
    try testing.expectEqualStrings("look", sent.caption.?);
    try testing.expectEqual(true, sent.attach);
    // Any file, not only an image or a video: the screen may download it.
    try expectStrings(&.{ "/work/shot.png", "/tmp/a.pdf" }, c.meta.sent_files.?.keys());
    try testing.expectEqualStrings("q1", c.meta.question.?.tool_use_id);
    try testing.expectEqual(2, c.meta.openCalls().?.len);
}

/// The answers as orchestration/tests.rs makes them: long, with quotes and line ends.
fn longAnswer(c: *Ctx) ![]const u8 {
    var tasks: std.ArrayList(Value) = .empty;
    for (0..8) |i| {
        var reason: std.ArrayList(u8) = .empty;
        for (0..40) |_| try reason.appendSlice(c.a(), "Claude Code の 5 時間の利用枠を 95% まで使っています。");
        try tasks.append(c.a(), try c.j(.{ .name = i, .status = "failed", .@"error" = reason.items }));
    }
    return json.stringifyAlloc(c.a(), try c.j(.{ .tasks = tasks.items }));
}

fn longReplies(c: *Ctx) ![]const u8 {
    var reply: std.ArrayList(u8) = .empty;
    for (0..50) |_| try reply.appendSlice(c.a(), "`src/main.rs` の \"入口\" を直しました。\n");
    var subtasks: std.ArrayList(Value) = .empty;
    for (0..8) |i| try subtasks.append(c.a(), try c.j(.{ .session = i, .reply = reply.items }));
    return json.stringifyAlloc(c.a(), try c.j(.{ .subtasks = subtasks.items }));
}

// 4rtofl/Gasho.Daemon#554, #577: the screens read in them which sessions were started, and how each goes.
test "the answers of orchestration delegate and collect are shown whole also first on a page and others are cut" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    const answer = try longAnswer(&c);
    const replies = try longReplies(&c);
    try testing.expect(util.jsLen(answer) > 2000 and util.jsLen(replies) > 2000);
    const at = "2026-12-25T00:00:00.000Z";
    var prompt: std.ArrayList(u8) = .empty;
    for (0..5000) |_| try prompt.appendSlice(a, "調");
    const input = try std.fmt.allocPrint(a, "{{\"tasks\":[{{\"prompt\":\"{s}\"}}]}}", .{prompt.items});
    const lines = try c.lines(&.{
        try c.call("t1", "mcp__gasho__orchestration_delegate", input, at),
        try c.result("t1", answer, null, at),
        try c.call("t2", "mcp__gasho__orchestration_collect", "{}", at),
        try c.result("t2", replies, null, at),
        try c.call("t3", "mcp__gasho__orchestration_roster", "{}", at),
        try c.result("t3", answer, null, at),
    });
    var dir = try tempDir();
    defer dir.deinit();
    const file = try dir.join(a, "s.jsonl");
    try writeFile(file, lines);
    var tail = try t.TranscriptTail.init(testing.allocator, file);
    defer tail.deinit();
    var kept: Kept = .{ .arena = a };
    try read(&tail, &c.meta, &kept);
    const got = kept.entries.items;
    const shown = struct {
        fn f(e: Entry) []const u8 {
            return switch (e.blocks[0]) {
                .tool_result => |r| r.content,
                .tool_use => |u| u.input,
                else => unreachable,
            };
        }
    }.f;
    try testing.expect(std.mem.endsWith(u8, shown(got[0]), " chars)"));
    try testing.expectEqualStrings(answer, shown(got[1]));
    try testing.expectEqualStrings(replies, shown(got[3]));
    try testing.expectEqualStrings(try util.clip(a, answer, 2000), shown(got[5]));
    for ([_][2]usize{ .{ 2, 1 }, .{ 4, 3 }, .{ 6, 5 } }) |pair| {
        const page = try tail.page(io, a, @intCast(pair[0]), 1);
        try expectEntries(&c, got[pair[1]..][0..1], page.entries);
    }
}

fn userLine(c: *Ctx, i: usize) ![]const u8 {
    return std.fmt.allocPrint(c.a(), "{{\"type\":\"user\",\"uuid\":\"u{d}\",\"message\":{{\"content\":\"m{d}\"}}}}\n", .{ i, i });
}

test "tail reads what is appended and pages" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    var dir = try tempDir();
    defer dir.deinit();
    const file = try dir.join(a, "s.jsonl");
    var text: std.ArrayList(u8) = .empty;
    for (0..5) |i| try text.appendSlice(a, try userLine(&c, i));
    try writeFile(file, text.items);
    var tail, var meta = try t.followTranscript(testing.allocator, io, file);
    defer tail.deinit();
    defer meta.deinit();
    var page = try tail.page(io, a, null, 2);
    try testing.expectEqual(3, page.start);
    try testing.expectEqual(5, page.total);
    try testing.expectEqualStrings("u3", page.entries[0].uuid);
    try testing.expectEqualStrings("u4", page.entries[1].uuid);
    try testing.expectEqual(2, page.entries.len);
    page = try tail.page(io, a, 3, 10);
    try testing.expectEqual(0, page.start);
    try testing.expectEqual(3, page.entries.len);
    try testing.expectEqual(0, (try tail.page(io, a, 0, 10)).entries.len);
    // A line written in two pieces is read once whole.
    const more = try userLine(&c, 5);
    try appendFile(file, more[0..10]);
    var kept: Kept = .{ .arena = a };
    try read(&tail, &meta, &kept);
    try testing.expectEqual(0, kept.entries.items.len);
    try appendFile(file, more[10..]);
    try read(&tail, &meta, &kept);
    try testing.expectEqual(1, kept.entries.items.len);
    try testing.expectEqualStrings("u5", kept.entries.items[0].uuid);
    try testing.expectEqual(6, (try tail.page(io, a, null, 1)).total);
    // Batches that fit in a message.
    const twice = [_]Entry{ kept.entries.items[0], kept.entries.items[0] };
    try testing.expectEqual(2, (try t.appendBatches(a, &twice, 10)).len);
}

// transcript.test.ts:47
test "assistant tool use and user tool result thinking is dropped" {
    var c: Ctx = .init();
    defer c.deinit();
    const a1 = try c.one(.{ .type = "assistant", .uuid = "a1", .message = .{ .content = .{
        .{ .type = "thinking", .thinking = "..." },
        .{ .type = "text", .text = "実行します" },
        .{ .type = "tool_use", .id = "toolu_1", .name = "Bash", .input = .{ .command = "touch perm-1.txt" } },
    } } });
    const blocks = a1.get("blocks").?.array.items;
    try testing.expectEqual(2, blocks.len);
    try testing.expectEqualStrings("text", blocks[0].get("type").?.string);
    try testing.expectEqualStrings("tool_use", blocks[1].get("type").?.string);
    try testing.expectEqualStrings("touch perm-1.txt", blocks[1].get("summary").?.string);
    // The summary is taken before the input is clipped, so long inputs still get one.
    const content = try c.a().alloc(u8, 5000);
    @memset(content, 'a');
    const long = try c.one(.{ .type = "assistant", .uuid = "a2", .message = .{ .content = .{.{ .type = "tool_use", .id = "t2", .name = "Write", .input = .{ .file_path = "/x.ts", .content = content } }} } });
    const block = long.get("blocks").?.array.items[0];
    try testing.expectEqualStrings("/x.ts", block.get("summary").?.string);
    try testing.expect(try std.unicode.utf8CountCodepoints(block.get("input").?.string) < 2100);
    const r = try c.one(.{ .type = "user", .uuid = "u2", .message = .{ .content = .{.{ .type = "tool_result", .tool_use_id = "toolu_1", .content = .{.{ .type = "text", .text = "ok" }}, .is_error = false }} } });
    try c.expectJson("{\"type\":\"tool_result\",\"toolUseId\":\"toolu_1\",\"content\":\"ok\",\"isError\":false}", r.get("blocks").?.array.items[0]);
}

// transcript.test.ts:97
test "long texts are sent whole only a runaway text is cut" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    // An answer with diagrams and tables: one of 8,229 characters was cut at 4,000, in the middle of a diagram.
    var answer: std.ArrayList(u8) = .empty;
    for (0..1000) |_| try answer.appendSlice(a, "│ 図の行 │\n");
    const e1 = (try c.record(.{ .type = "assistant", .uuid = "a1", .message = .{ .content = .{.{ .type = "text", .text = answer.items }} } })).?;
    try testing.expectEqualStrings(answer.items, firstText(e1));
    // Gasho sends messages of up to 20,000 characters.
    var message: std.ArrayList(u8) = .empty;
    for (0..20000) |_| try message.appendSlice(a, "あ");
    const e2 = (try c.record(.{ .type = "user", .uuid = "u1", .message = .{ .role = "user", .content = message.items } })).?;
    try testing.expectEqualStrings(message.items, firstText(e2));
    // Past 40,000 characters, the rest is left out and how much is noted.
    const runaway = try a.alloc(u8, 40010);
    @memset(runaway, 'x');
    const e3 = (try c.record(.{ .type = "assistant", .uuid = "a2", .message = .{ .content = .{.{ .type = "text", .text = runaway }} } })).?;
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s}… (+10 chars)", .{runaway[0..40000]}), firstText(e3));
}

// transcript.test.ts:135
test "is meta records and account records are skipped" {
    var c: Ctx = .init();
    defer c.deinit();
    try testing.expectEqual(Value.null, try c.one(.{ .type = "user", .isMeta = true, .message = .{ .content = "caveat" } }));
    try testing.expectEqual(Value.null, try c.one(.{ .type = "session-owner", .accountUuid = "x" }));
}

// transcript.test.ts:141
test "to url session id maps cse to session" {
    var c: Ctx = .init();
    defer c.deinit();
    try testing.expectEqualStrings("session_01X", try t.toUrlSessionId(c.a(), "cse_01X"));
    try testing.expectEqualStrings("session_01X", try t.toUrlSessionId(c.a(), "session_01X"));
}

// transcript.test.ts:146
test "tail returns only complete lines even when a multibyte character is split across writes" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    var dir = try tempDir();
    defer dir.deinit();
    const file = try dir.join(a, "s.jsonl");
    try writeFile(file, "{\"type\":\"user\",\"uuid\":\"1\",\"message\":{\"content\":\"最初\"}}\n");
    var tail, var first = try t.followTranscript(testing.allocator, io, file);
    defer tail.deinit();
    defer first.deinit();
    try testing.expectEqual(1, (try tail.page(io, a, null, 80)).total);

    const line = "{\"type\":\"assistant\",\"uuid\":\"2\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"日本語の応答\"}]}}\n";
    // Inside the 3-byte character.
    const cut = std.mem.find(u8, line, "本").? + 1;
    try appendFile(file, line[0..cut]);
    var kept: Kept = .{ .arena = a };
    try read(&tail, &c.meta, &kept);
    try testing.expectEqual(0, kept.entries.items.len);
    try testing.expectEqual(1, (try tail.page(io, a, null, 80)).entries.len);
    try appendFile(file, line[cut..]);
    try read(&tail, &c.meta, &kept);
    try testing.expectEqual(1, kept.entries.items.len);
    try testing.expectEqual(1, kept.entries.items[0].blocks.len);
    try testing.expectEqualStrings("日本語の応答", firstText(kept.entries.items[0]));
}

// transcript.test.ts:240
test "appended entries are sent in runs that each stay within the limit in order" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    var text: std.ArrayList(u8) = .empty;
    for (0..300) |_| try text.appendSlice(a, "あ");
    const entries = try a.alloc(Entry, 50);
    const blocks = [_]Block{.{ .text = .{ .text = text.items } }};
    for (entries, 0..) |*e, i| e.* = .{ .uuid = try std.fmt.allocPrint(a, "u{d:0>2}", .{i}), .role = .user, .blocks = &blocks, .is_sidechain = false };
    const size = (try p.stringify(a, entries[0])).len;
    const batches = try t.appendBatches(a, entries, size * 8);
    try testing.expectEqual(7, batches.len);
    var at: usize = 0;
    for (batches) |b| {
        var bytes: usize = 0;
        for (b) |e| {
            bytes += (try p.stringify(a, e)).len;
            try testing.expectEqualStrings(entries[at].uuid, e.uuid);
            at += 1;
        }
        try testing.expect(bytes <= size * 8);
    }
    try testing.expectEqual(50, at);
    // An entry larger than the limit goes alone.
    const alone = try t.appendBatches(a, entries[0..2], size - 1);
    try testing.expectEqual(2, alone.len);
    try testing.expectEqual(1, alone[0].len);
    try testing.expectEqualStrings(entries[1].uuid, alone[1][0].uuid);
}

// transcript.test.ts:253 (records as Claude Code v2.1.322 writes them)
test "slash commands and their output become notes and a model switch updates the sessions model" {
    var c: Ctx = .init();
    defer c.deinit();
    const command = try c.one(.{ .type = "user", .uuid = "c1", .message = .{ .role = "user", .content = "<command-name>/model</command-name>\n            <command-message>model</command-message>\n            <command-args>sonnet</command-args>" } });
    try testing.expectEqualStrings("system", command.get("role").?.string);
    try c.expectJson("[{\"type\":\"text\",\"text\":\"/model sonnet\"}]", command.get("blocks").?);
    const output = try c.printed("Set model to `Haiku 5.5` for this session only");
    try testing.expectEqualStrings("system", output.get("role").?.string);
    try c.expectJson("[{\"type\":\"text\",\"text\":\"Set model to `Haiku 5.5` for this session only\"}]", output.get("blocks").?);
    try testing.expectEqualStrings("Haiku 5.5", c.meta.model.?);
    _ = try c.printed("Kept model as `Haiku 5.5`");
    try testing.expectEqualStrings("Haiku 5.5", c.meta.model.?);
}

// transcript.test.ts:279
test "a skill called as a slash command is a note with its arguments not the tags" {
    var c: Ctx = .init();
    defer c.deinit();
    // Claude Code writes `<command-message>` first for a skill (#83).
    const e = try c.one(.{ .type = "user", .uuid = "k1", .message = .{ .role = "user", .content = "<command-message>launch-gasho-session</command-message>\n<command-name>/launch-gasho-session</command-name>\n<command-args>#6</command-args>" } });
    try testing.expectEqualStrings("system", e.get("role").?.string);
    try c.expectJson("[{\"type\":\"text\",\"text\":\"/launch-gasho-session #6\"}]", e.get("blocks").?);
    const bare = try c.one(.{ .type = "user", .uuid = "k2", .message = .{ .role = "user", .content = "<command-message>simplify</command-message>\n<command-name>/simplify</command-name>" } });
    try c.expectJson("[{\"type\":\"text\",\"text\":\"/simplify\"}]", bare.get("blocks").?);
}

fn saidBy(c: *Ctx, uuid: []const u8, model: []const u8, text: []const u8, side: bool) !void {
    _ = try c.record(.{ .type = "assistant", .uuid = uuid, .isSidechain = side, .message = .{ .model = model, .content = .{.{ .type = "text", .text = text }} } });
}

// transcript.test.ts:302
test "the model comes from the model attachment and from replies but not from subagents" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.record(.{ .type = "attachment", .attachment = .{ .type = "model", .identity = .{ .modelId = "claude-opus-5-5", .marketingName = "Opus 5.5" } } });
    try testing.expectEqualStrings("Opus 5.5", c.meta.model.?);
    try saidBy(&c, "a1", "claude-haiku-5-5", "x", true);
    try testing.expectEqualStrings("Opus 5.5", c.meta.model.?);
    try saidBy(&c, "a2", "claude-fable-5-1", "y", false);
    try testing.expectEqualStrings("Fable 5.1", c.meta.model.?);
    try saidBy(&c, "a3", "<synthetic>", "API Error", false);
    try testing.expectEqualStrings("Fable 5.1", c.meta.model.?);
    try testing.expectEqualStrings("Sonnet 5.5", try t.modelLabel(c.a(), "claude-sonnet-5-5"));
    try testing.expectEqualStrings("gpt-x", try t.modelLabel(c.a(), "gpt-x"));
}

fn queuedRecord(c: *Ctx, prompt: []const u8, origin: []const u8, side: bool) !Value {
    return c.one(.{
        .type = "attachment",
        .uuid = "q1",
        .timestamp = "2026-11-25T11:03:14.238Z",
        .attachment = .{ .type = "queued_command", .prompt = prompt, .commandMode = "prompt", .origin = .{ .kind = origin }, .humanTurn = true },
        .isSidechain = side,
    });
}

// transcript.test.ts:316
test "a message sent while claude worked shows as the persons but claude codes notices queued so do not" {
    var c: Ctx = .init();
    defer c.deinit();
    // Marked: Claude took it in during its work, so it begins no turn (session-paging).
    try c.expectJson(
        \\{"uuid":"q1","ts":"2026-11-25T11:03:14.238Z","role":"user","blocks":[{"type":"text","text":"QUEUED-ONE: what is 2+2?"}],"isSidechain":false,"queued":true}
    , try queuedRecord(&c, "QUEUED-ONE: what is 2+2?", "human", false));
    const notice = "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>";
    try testing.expectEqual(Value.null, try queuedRecord(&c, notice, "task-notification", false));
    try testing.expectEqual(Value.null, try queuedRecord(&c, "x", "human", true));
}

fn feedback(c: *Ctx, uuid: []const u8, said: []const u8, side: bool) !Value {
    return c.j(.{
        .type = "user",
        .uuid = uuid,
        .timestamp = "2026-12-10T12:28:07.427Z",
        .isSidechain = side,
        .isMeta = true,
        .message = .{ .role = "user", .content = try std.fmt.allocPrint(c.a(), "Stop hook feedback:\n{s}", .{said}) },
    });
}

test "where a stop hook kept claude going is an entry with no blocks and other hooks blocks are not" {
    var c: Ctx = .init();
    defer c.deinit();
    const blocked = struct {
        fn f(x: *Ctx, event: []const u8) !Value {
            return x.j(.{ .type = "attachment", .uuid = "h1", .attachment = .{ .type = "hook_blocking_error", .hookName = event, .hookEvent = event, .blockingError = .{ .blockingError = "KB に保存してから終わること", .command = "command hook 15" } } });
        }
    }.f;
    const summary = struct {
        fn f(x: *Ctx, uuid: []const u8) !Value {
            return x.j(.{ .type = "system", .subtype = "stop_hook_summary", .uuid = uuid, .hookCount = 2, .hookErrors = .{"KB に保存してから終わること"}, .preventedContinuation = false });
        }
    }.f;
    const said = struct {
        fn f(x: *Ctx, uuid: []const u8, text: []const u8) !Value {
            return x.j(.{ .type = "assistant", .uuid = uuid, .message = .{ .content = .{.{ .type = "text", .text = text }} } });
        }
    }.f;
    // As Claude Code records a Stop hook's "block" decision: what the hook said (a meta message), the block, and a
    // summary of the hooks run. For a hook that exits with 2, the same without the block.
    const entries = try c.parse(&.{
        try said(&c, "a1", "✅ 完了: 直しました"),
        try feedback(&c, "m1", "KB に保存してから終わること", false),
        try blocked(&c, "Stop"),
        try summary(&c, "s1"),
        try said(&c, "a2", "KB に保存しました"),
        try feedback(&c, "m2", "[command hook 19]: README.md を読み直してから終わること", false),
        try summary(&c, "s2"),
        try said(&c, "a3", "読み直しました"),
    });
    const uuids = [_][]const u8{ "a1", "m1", "a2", "m2", "a3" };
    try testing.expectEqual(uuids.len, entries.len);
    for (uuids, entries) |w, e| try testing.expectEqualStrings(w, e.uuid);
    try c.expectJson(
        \\{"uuid":"m1","ts":"2026-12-10T12:28:07.427Z","role":"system","blocks":[],"isSidechain":false,"stopBlocked":true}
    , try p.toJson(c.a(), entries[1]));
    try testing.expectEqual(0, (try c.parse(&.{try blocked(&c, "PreToolUse")})).len);
    // A Stop hook's feedback in a subagent's sidechain is not the session's turn.
    try testing.expectEqual(0, (try c.parse(&.{try feedback(&c, "m3", "KB に保存してから終わること", true)})).len);
}

fn localCommand(c: *Ctx, uuid: []const u8, content: []const u8) !Value {
    return c.one(.{ .type = "system", .subtype = "local_command", .uuid = uuid, .content = content });
}

// transcript.test.ts:342
test "commands recorded as system records are notes too" {
    var c: Ctx = .init();
    defer c.deinit();
    const e = try localCommand(&c, "s1", "<local-command-stdout>Kept model as `Sonnet 5.5`</local-command-stdout>");
    try c.expectJson("[{\"type\":\"text\",\"text\":\"Kept model as `Sonnet 5.5`\"}]", e.get("blocks").?);
    const command = try localCommand(&c, "s2", "<command-name>/model</command-name>\n  <command-message>model</command-message>\n  <command-args></command-args>");
    try c.expectJson("[{\"type\":\"text\",\"text\":\"/model\"}]", command.get("blocks").?);
}

// transcript.test.ts:356
test "rename or name and what it printed are not shown in the chat" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    const name = "端末画面とプラグイン画面の更新ボタン";
    const f = std.fmt.allocPrint;
    // As Claude Code records the /rename gasho-daemon sends.
    const records = [_]Value{
        try c.j(.{ .type = "system", .subtype = "local_command", .uuid = "r1", .content = "<command-name>/rename</command-name>\n            <command-message>rename</command-message>\n            <command-args>" ++ name ++ "</command-args>" }),
        try c.j(.{ .type = "system", .subtype = "local_command", .uuid = "r2", .content = "<local-command-stdout>Session renamed to: " ++ name ++ "</local-command-stdout>", .commandRun = .{ .command = "rename", .args = name } }),
        try c.j(.{ .type = "user", .uuid = "r3", .message = .{ .role = "user", .content = "<command-name>/name</command-name>\n  <command-args>" ++ name ++ "</command-args>" } }),
        try c.j(.{ .type = "user", .uuid = "r4", .message = .{ .role = "user", .content = "<local-command-stdout>Session renamed to: " ++ name ++ "</local-command-stdout>" } }),
        // What else it prints, and words it may print one day: the record says which command printed them.
        try c.j(.{ .type = "system", .subtype = "local_command", .uuid = "r5", .content = "<local-command-stdout>Session is named: " ++ name ++ " (a newer rename landed first)</local-command-stdout>", .commandRun = .{ .command = "rename", .args = "" } }),
        try c.j(.{ .type = "system", .subtype = "local_command", .uuid = "r6", .content = "<local-command-stdout>Couldn't generate a name: no conversation yet. Usage: /rename <name></local-command-stdout>", .commandRun = .{ .command = "rename", .args = "" } }),
        try c.j(.{ .type = "system", .subtype = "local_command", .uuid = "r7", .content = "<local-command-stdout>Now called " ++ name ++ "</local-command-stdout>", .commandRun = .{ .command = "name", .args = name } }),
        try c.j(.{ .type = "user", .uuid = "r8", .message = .{ .role = "user", .content = "<local-command-stdout>Session is named: " ++ name ++ " (a newer rename landed first)</local-command-stdout>" } }),
    };
    for (records) |rec| try testing.expectEqual(0, (try c.parse(&.{rec})).len);
    // Other commands are still notes, and what they print still counts.
    const other = try localCommand(&c, "r9", "<command-name>/model</command-name>");
    try c.expectJson("[{\"type\":\"text\",\"text\":\"/model\"}]", other.get("blocks").?);
    const said = "Set model to Opus 5.5 for this session only";
    const output = try c.one(.{ .type = "system", .subtype = "local_command", .uuid = "r10", .content = "<local-command-stdout>" ++ said ++ "</local-command-stdout>", .commandRun = .{ .command = "model", .args = "" } });
    try c.expectJson(try f(a, "[{{\"type\":\"text\",\"text\":\"{s}\"}}]", .{said}), output.get("blocks").?);
    try testing.expectEqualStrings("Opus 5.5", c.meta.model.?);
}

// transcript.test.ts:381
test "the effort level comes from replies and from effort and model output ultracode from effort ultracode" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.record(.{ .type = "assistant", .uuid = "a", .effort = "medium", .message = .{ .model = "claude-haiku-5-5", .content = .{.{ .type = "text", .text = "はい" }} } });
    try testing.expectEqual(.medium, c.meta.effort.?);
    _ = try c.printed("Set effort level to high (saved as your default for new sessions): Comprehensive implementation");
    try testing.expectEqual(.high, c.meta.effort.?);
    _ = try c.printed("Ultracode on (this session only): dynamic workflows on every task. Effort stays high.");
    try testing.expectEqual(true, c.meta.ultracode.?);
    _ = try c.printed("Set model to `Sonnet 5.5 (default)` for this session only with `xhigh` effort");
    try testing.expectEqual(.xhigh, c.meta.effort.?);
    try testing.expectEqualStrings("Sonnet 5.5 (default)", c.meta.model.?);
    _ = try c.printed("Ultracode off. Effort stays xhigh.");
    try testing.expectEqual(false, c.meta.ultracode.?);
    try testing.expectEqual(2, c.meta.ultracode_records);
    try testing.expectEqual(.xhigh, c.meta.effort.?);
}

test "a character of several bytes where ultracodes on or off would be leaves ultracode as it was" {
    for ([_][]const u8{ "Ultracode あ", "Ultracode 🚀", "Ultracode — on", "Ultracode oん", "Ultracode o🚀", "Ultracode o—", "Ultracode of—" }) |said| {
        for ([_]?bool{ null, true, false }) |was| {
            var c: Ctx = .init();
            defer c.deinit();
            c.meta.ultracode = was;
            const shown = try c.printed(said);
            try testing.expectEqualStrings(said, shown.get("blocks").?.array.items[0].get("text").?.string);
            try testing.expectEqual(was, c.meta.ultracode);
            try testing.expectEqual(0, c.meta.ultracode_records);
        }
    }
}

test "ultracode on and off are read without regard to case" {
    const cases = [_]struct { []const u8, bool }{
        .{ "Ultracode on", true },  .{ "Ultracode off", false },  .{ "ULTRACODE ON", true },
        .{ "ultracode Off", false }, .{ "Ultracode on—", true }, .{ "Ultracode off—", false },
    };
    for (cases) |case| {
        var c: Ctx = .init();
        defer c.deinit();
        c.meta.ultracode = !case[1];
        _ = try c.printed(case[0]);
        try testing.expectEqual(case[1], c.meta.ultracode.?);
        try testing.expectEqual(1, c.meta.ultracode_records);
    }
}

test "a message queued with a character of several bytes after ultracode is read" {
    for ([_][]const u8{ "Ultracode あ", "Ultracode 🚀", "Ultracode — on" }) |said| {
        var c: Ctx = .init();
        defer c.deinit();
        const prompt = try std.fmt.allocPrint(c.a(), "<local-command-stdout>{s}</local-command-stdout>", .{said});
        const shown = try c.one(.{ .type = "attachment", .uuid = "q1", .attachment = .{ .type = "queued_command", .prompt = prompt, .commandMode = "prompt", .origin = .{ .kind = "human" } } });
        try testing.expectEqualStrings(said, shown.get("blocks").?.array.items[0].get("text").?.string);
        try testing.expectEqual(true, shown.get("queued").?.bool);
        try testing.expect(c.meta.ultracode == null);
        try testing.expectEqual(0, c.meta.ultracode_records);
    }
}

fn userSaid(c: *Ctx, content: []const u8) !void {
    _ = try c.record(.{ .type = "user", .message = .{ .role = "user", .content = content } });
}

fn fast(c: *Ctx, args: []const u8) !void {
    try userSaid(c, try std.fmt.allocPrint(c.a(), "<command-name>/fast</command-name>\n            <command-message>fast</command-message>\n            <command-args>{s}</command-args>", .{args}));
}

fn expectFast(c: *Ctx, on: ?bool, records: i64) !void {
    try testing.expectEqual(on, c.meta.fast);
    try testing.expectEqual(records, c.meta.fast_records);
}

test "fast mode comes from what fast printed and not from the model pickers words" {
    var c: Ctx = .init();
    defer c.deinit();
    // As Claude Code 2.1.347 records /fast on in an account without usage credits.
    try fast(&c, "on");
    const why = "Fast mode unavailable: Fast mode requires usage credits · /usage-credits to turn them on";
    const shown = try c.printed(why);
    try testing.expectEqualStrings(why, shown.get("blocks").?.array.items[0].get("text").?.string);
    try expectFast(&c, null, 1);
    try testing.expectEqualStrings(why, c.meta.fast_refused.?);
    try fast(&c, "on");
    _ = try c.printed("Fast mode ON");
    try expectFast(&c, true, 2);
    try testing.expect(c.meta.fast_refused == null);
    // /model's words about fast mode are not /fast's.
    try userSaid(&c, "<command-name>/model</command-name>");
    _ = try c.printed("Set model to Opus 5.5 · Fast mode OFF (/fast turns it on)");
    _ = try c.printed("Fast mode OFF (/fast turns it on)");
    try expectFast(&c, true, 2);
    // The panel of /fast closed without a change, and "Kept …".
    try fast(&c, "");
    _ = try c.printed("Fast mode OFF");
    try expectFast(&c, false, 3);
    try fast(&c, "");
    _ = try c.printed("Kept Fast mode ON");
    try expectFast(&c, true, 4);
    // An output that follows no /fast says nothing.
    _ = try c.printed("Fast mode OFF");
    try expectFast(&c, true, 4);
    // The system record of a command run (commandRun), as newer versions write it.
    _ = try c.record(.{ .type = "system", .subtype = "local_command", .uuid = "f", .content = "<local-command-stdout>Fast mode OFF</local-command-stdout>", .commandRun = .{ .command = "fast", .args = "off" } });
    try expectFast(&c, false, 5);
}

// transcript.test.ts:398
test "session only model switches are counted so a new one can be told from earlier ones" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.printed("Set model to `Sonnet 5.5` and saved as your default for new sessions");
    try testing.expect(c.meta.session_switches == null);
    _ = try c.printed("Set model to `Haiku 5.5` for this session only with `high` effort");
    _ = try c.printed("Kept model as `Haiku 5.5`");
    _ = try c.printed("Set model to `Sonnet 5.5 (default)` for this session only");
    try testing.expectEqual(2, c.meta.session_switches.?);
}

// transcript.test.ts:409
test "the name given with rename or name is recorded as custom title and the last one counts" {
    var c: Ctx = .init();
    defer c.deinit();
    try testing.expectEqual(Value.null, try c.one(.{ .type = "custom-title", .customTitle = "フォークの試し", .sessionId = "s1" }));
    try testing.expectEqualStrings("フォークの試し", c.meta.custom_title.?);
    _ = try c.record(.{ .type = "custom-title", .customTitle = "  調査 その2 " });
    try testing.expectEqualStrings("調査 その2", c.meta.custom_title.?);
    // Nothing usable: the name stays.
    _ = try c.record(.{ .type = "custom-title", .customTitle = "   " });
    _ = try c.record(.{ .type = "custom-title" });
    try testing.expectEqualStrings("調査 その2", c.meta.custom_title.?);
    // The title Claude Code generates is another thing.
    _ = try c.record(.{ .type = "ai-title", .aiTitle = "テストの整理" });
    try testing.expectEqualStrings("調査 その2", c.meta.custom_title.?);
    try testing.expectEqualStrings("テストの整理", c.meta.title.?);
}

// transcript.test.ts:426 (records as Claude Code v2.1.323 writes them when it compacts the conversation)
test "a compaction is a mark and a summary not something the user said" {
    var c: Ctx = .init();
    defer c.deinit();
    const mark = try c.one(.{
        .type = "system",
        .subtype = "compact_boundary",
        .content = "Conversation compacted",
        .isMeta = false,
        .uuid = "m1",
        .timestamp = "2026-11-13T16:47:18.040Z",
        .level = "info",
        .compactMetadata = .{ .trigger = "auto", .preTokens = 237557 },
    });
    try c.expectJson(
        \\{"uuid":"m1","ts":"2026-11-13T16:47:18.040Z","role":"system","blocks":[{"type":"text","text":"Conversation compacted"}],"isSidechain":false,"compaction":"mark"}
    , mark);
    const content = "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\n" ++
        "<system-reminder>\n<tools-used-before-summary>Bash, Read</tools-used-before-summary>\n</system-reminder>\n" ++
        "Summary:\n## 依頼\n- 連続したツールをまとめる\n\n" ++
        "If you need specific details from before compaction (like exact code snippets, error messages, or content you generated), read the full transcript at: /home/u/.claude/projects/x/s.jsonl\n" ++
        "Continue the conversation from where it left off without asking the user any further questions.\n\n" ++
        "The messages after this summary are the most recent messages from before compaction, kept verbatim.";
    const summary = try c.one(.{ .type = "user", .uuid = "s1", .parentUuid = "m1", .isVisibleInTranscriptOnly = true, .isCompactSummary = true, .message = .{ .role = "user", .content = content } });
    try testing.expectEqualStrings("system", summary.get("role").?.string);
    try testing.expectEqualStrings("summary", summary.get("compaction").?.string);
    try c.expectJson("[{\"type\":\"text\",\"text\":\"## 依頼\\n- 連続したツールをまとめる\"}]", summary.get("blocks").?);
}

// transcript.test.ts:465
test "the summary of a compaction keeps text of another shape and lines it quotes" {
    try testing.expectEqualStrings("要約だけ", t.compactSummaryText("  要約だけ  "));
    const quoted = "Summary:\n- 次の行で終わる:\n\nIf you need specific details from before compaction (quoted)\n- 続き";
    try testing.expectEqualStrings(
        "- 次の行で終わる:\n\nIf you need specific details from before compaction (quoted)\n- 続き",
        t.compactSummaryText("前置き\n" ++ quoted ++ "\n\nIf you need specific details from before compaction, read …"),
    );
    // "Summary:" counts only near the start; later, it is part of the summary.
    var late: [3014]u8 = undefined;
    @memset(late[0..3000], 'x');
    @memcpy(late[3000..], "\nSummary:\nmore");
    try testing.expectEqualStrings(&late, t.compactSummaryText(&late));
    // Claude Code v2.1.323 once left the model's closing tag in.
    try testing.expectEqualStrings("1. 依頼", t.compactSummaryText("前置き\nSummary:\n1. 依頼\n</summary>\n\nIf you need specific details from before compaction …"));
}

// transcript.test.ts:479
test "claudes latest question is kept whole while it has no answer its result or a new message clears it" {
    var c: Ctx = .init();
    defer c.deinit();
    const long = try c.a().alloc(u8, 3000);
    @memset(long, 'x');
    const input = try c.j(.{ .questions = .{.{ .question = "Which color?", .header = "Color", .options = .{ .{ .label = "Red", .description = long }, .{ .label = "Blue" } } }} });
    const ask = struct {
        fn f(x: *Ctx, id: []const u8, q: Value, side: bool) !?Entry {
            return x.record(.{
                .type = "assistant",
                .uuid = try std.fmt.allocPrint(x.a(), "a-{s}", .{id}),
                .timestamp = "2026-11-14T07:53:36.089Z",
                .message = .{ .role = "assistant", .content = .{.{ .type = "tool_use", .id = id, .name = "AskUserQuestion", .input = q }} },
                .isSidechain = side,
            });
        }
    }.f;
    const answer = struct {
        fn f(x: *Ctx, id: []const u8) !void {
            _ = try x.record(.{ .type = "user", .uuid = try std.fmt.allocPrint(x.a(), "r-{s}", .{id}), .message = .{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = id, .content = "answered" }} } });
        }
    }.f;

    const e = (try ask(&c, "toolu_1", input, false)).?;
    // The entry shows the input clipped; the question is kept whole, to answer it by.
    try testing.expect(e.blocks[0].tool_use.input.len < 3000);
    const q = c.meta.question.?;
    try testing.expectEqualStrings("toolu_1", q.tool_use_id);
    try testing.expect(q.input.eql(input));
    try testing.expectEqual(ms("2026-11-14T07:53:36.089Z"), q.at.?);
    // Another call's result leaves it; its own clears it.
    try answer(&c, "toolu_other");
    try testing.expectEqualStrings("toolu_1", c.meta.question.?.tool_use_id);
    try answer(&c, "toolu_1");
    try testing.expect(c.meta.question == null);

    _ = try ask(&c, "toolu_2", input, false);
    _ = try c.record(.{ .type = "user", .uuid = "u", .message = .{ .role = "user", .content = "やっぱり別の案で" } });
    try testing.expect(c.meta.question == null);
    // A subagent's question is not the session's.
    _ = try ask(&c, "toolu_3", input, true);
    try testing.expect(c.meta.question == null);
}

// transcript.test.ts:552
test "claude codes notice that background work ended is a note not something the user said" {
    var c: Ctx = .init();
    defer c.deinit();
    const notice_text = "<task-notification>\n<task-id>blzugcwfb</task-id>\n<tool-use-id>toolu_1</tool-use-id>\n<output-file>/tmp/x.output</output-file>\n" ++
        "<status>completed</status>\n<summary>Background command \"Wait for the run\" completed (exit code 0)</summary>\n</task-notification>";
    const e = try c.one(.{ .type = "user", .uuid = "n1", .origin = .{ .kind = "task-notification" }, .message = .{ .role = "user", .content = notice_text } });
    try testing.expectEqualStrings("system", e.get("role").?.string);
    try c.expectJson("[{\"type\":\"text\",\"text\":\"Background command \\\"Wait for the run\\\" completed (exit code 0)\"}]", e.get("blocks").?);
    const arr = try c.one(.{ .type = "user", .uuid = "n2", .message = .{ .role = "user", .content = .{.{ .type = "text", .text = notice_text }} } });
    try testing.expectEqualStrings("system", arr.get("role").?.string);
    // What the person wrote alongside a notice stays theirs, without the notice.
    const mixed = try c.one(.{ .type = "user", .uuid = "n3", .message = .{ .role = "user", .content = notice_text ++ "\n直して" } });
    try testing.expectEqualStrings("user", mixed.get("role").?.string);
    try c.expectJson("[{\"type\":\"text\",\"text\":\"直して\"}]", mixed.get("blocks").?);
}

fn replyOf(c: *Ctx, uuid: []const u8, model: []const u8) !Value {
    return c.j(.{ .type = "assistant", .uuid = uuid, .timestamp = "2026-11-18T01:00:00.000Z", .message = .{ .role = "assistant", .model = model, .content = .{.{ .type = "text", .text = "はい" }} } });
}

// hibernate.test.ts:118
test "the transcript keeps the models full name past its replies until another model replies" {
    var c: Ctx = .init();
    defer c.deinit();
    var dir = try tempDir();
    defer dir.deinit();
    const file = try dir.join(c.a(), "t.jsonl");
    const named = try c.j(.{ .type = "attachment", .attachment = .{ .type = "model", .identity = .{ .modelId = "claude-opus-4-6", .marketingName = "Opus 4.6 (1M context)" } } });
    try writeFile(file, try c.lines(&.{ named, try replyOf(&c, "a1", "claude-opus-4-6") }));
    var tail, var meta = try t.followTranscript(testing.allocator, io, file);
    defer tail.deinit();
    defer meta.deinit();
    try testing.expectEqualStrings("Opus 4.6", meta.model.?);
    try testing.expectEqualStrings("Opus 4.6 (1M context)", meta.named_model.?);

    try appendFile(file, try c.lines(&.{try replyOf(&c, "a2", "claude-sonnet-5-5")}));
    try tail.readQuietly(io, &meta);
    try testing.expectEqualStrings("Sonnet 5.5", meta.model.?);
    try testing.expect(meta.named_model == null);
}

// hibernate.test.ts:162
test "work claude scheduled to run later is noticed in the transcript" {
    var c: Ctx = .init();
    defer c.deinit();
    var dir = try tempDir();
    defer dir.deinit();
    const file = try dir.join(c.a(), "t.jsonl");
    try writeFile(file, try c.lines(&.{
        try c.call("Read", "Read", "{}", "2026-11-18T01:00:00.000Z"),
        try c.call("CronCreate", "CronCreate", "{}", "2026-11-18T02:00:00.000Z"),
        try c.call("Bash", "Bash", "{}", "2026-11-18T03:00:00.000Z"),
    }));
    var tail, var meta = try t.followTranscript(testing.allocator, io, file);
    defer tail.deinit();
    defer meta.deinit();
    try testing.expectEqual(ms("2026-11-18T02:00:00.000Z"), meta.scheduled_at.?);
}

fn openCall(c: *Ctx, id: []const u8, name: []const u8, input: []const u8) !void {
    _ = try c.record(.{ .type = "assistant", .uuid = id, .timestamp = "2026-11-14T17:13:11.780Z", .cwd = "/w", .message = .{ .role = "assistant", .content = .{.{ .type = "tool_use", .id = id, .name = name, .input = try c.raw(input) }} } });
}

fn openResult(c: *Ctx, id: []const u8) !void {
    _ = try c.record(.{ .type = "user", .uuid = try std.fmt.allocPrint(c.a(), "r{s}", .{id}), .message = .{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = id, .content = "ok" }} } });
}

/// permissions.dialog_call without a dialog on the screen: the first open call that asks (not of Agent or Task).
fn dialog(meta: *const Meta) ?[]const u8 {
    next: for (meta.openCalls() orelse return null) |call| {
        for ([_][]const u8{ "AskUserQuestion", "ExitPlanMode", "Agent", "Task" }) |not| {
            if (std.mem.eql(u8, not, call.name)) continue :next;
        }
        return call.tool_use_id;
    }
    return null;
}

// permission-dialog.test.ts:211
test "the transcript keeps the calls without a result until the person writes" {
    var c: Ctx = .init();
    defer c.deinit();
    try openCall(&c, "toolu_1", "Read", "{\"file_path\":\"/a\"}");
    try openResult(&c, "toolu_1");
    try testing.expect(c.meta.open_calls == null);
    try openCall(&c, "toolu_2", "Agent", "{\"prompt\":\"調べて\"}");
    try openCall(&c, "toolu_3", "Bash", "{\"command\":\"touch first-aaa.txt\"}");
    const open = c.meta.openCalls().?;
    try testing.expectEqual(2, open.len);
    try testing.expectEqualStrings("toolu_2", open[0].tool_use_id);
    try testing.expectEqualStrings("toolu_3", open[1].tool_use_id);
    // A dialog shows paths from the folder Claude was in when it made the call.
    try testing.expectEqualStrings("/w", open[1].cwd.?);
    // A subagent asks nothing in the main transcript: the dialog is the command's.
    try testing.expectEqualStrings("toolu_3", dialog(&c.meta).?);
    try openResult(&c, "toolu_3");
    try testing.expect(dialog(&c.meta) == null);
    _ = try c.record(.{ .type = "user", .uuid = "u", .message = .{ .role = "user", .content = "やめて" } });
    try testing.expect(c.meta.open_calls == null);
}

/// A call of SendUserFile as Claude Code 2.1.318 records it.
fn sendCall(c: *Ctx, id: []const u8, input: []const u8, cwd: ?[]const u8) !?Entry {
    var r = try c.j(.{ .type = "assistant", .uuid = try std.fmt.allocPrint(c.a(), "a-{s}", .{id}), .timestamp = "2026-11-15T09:00:00.000Z", .message = .{ .model = "claude-opus-5-5", .content = .{.{ .type = "tool_use", .id = id, .name = "SendUserFile", .input = try c.raw(input) }} } });
    if (cwd) |d| try json.put(c.a(), &r, "cwd", .{ .string = d });
    return c.record(r);
}

// media.test.ts:74
test "files claude asked to offer as files are marked so a call of another shape is only a tool call" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    const here = "/home/rg/repos/Gasho";
    const attach = (try sendCall(&c, "t1", "{\"files\":[\"/w/out.png\"],\"status\":\"normal\",\"display\":\"attach\"}", here)).?;
    try c.expectJson("{\"files\":[{\"path\":\"/w/out.png\",\"kind\":\"image\"}],\"attach\":true}", try p.toJson(a, attach.blocks[0].tool_use.sent.?));
    for ([_][]const u8{ "{\"files\":[]}", "{\"files\":\"/w/a.png\"}", "{\"files\":[1]}", "{\"path\":\"/w/a.png\"}" }) |input| {
        const e = (try sendCall(&c, "t2", input, here)).?;
        try testing.expect(e.blocks[0].tool_use.sent == null);
    }
    // A relative path without the folder it is from cannot be found: it is listed as given, never read.
    const lost = (try sendCall(&c, "t3", "{\"files\":[\"shot.png\"]}", null)).?;
    try c.expectJson("{\"files\":[{\"path\":\"shot.png\",\"kind\":\"file\"}]}", try p.toJson(a, lost.blocks[0].tool_use.sent.?));
    // Another tool of that name from a subagent's or the person's side is not Claude sending files to the person.
    const other = (try c.record(.{ .type = "user", .uuid = "u", .message = .{ .content = .{.{ .type = "tool_use", .id = "t4", .name = "SendUserFile", .input = .{ .files = .{"/w/x.png"} } }} } })).?;
    try testing.expect(other.blocks[0].tool_use.sent == null);
    try expectStrings(&.{"/w/out.png"}, c.meta.sent_files.?.keys());
}

// ---- background.test.ts: work that Claude runs in the background, as the transcript tells it ----

const CALLED = "2026-11-14T16:13:41.000Z";
const ANSWERED = "2026-11-14T16:13:42.000Z";

/// Claude Code's notice about a task: one that ended with `status`, else an event of one that runs on.
fn noticeOf(c: *Ctx, task_id: []const u8, status: ?[]const u8) ![]const u8 {
    const said = if (status) |s| try std.fmt.allocPrint(c.a(), "<status>{s}</status>\n", .{s}) else "<event>tick</event>\n";
    return std.fmt.allocPrint(c.a(), "<task-notification>\n<task-id>{s}</task-id>\n{s}<summary>…</summary>\n</task-notification>", .{ task_id, said });
}

// background.test.ts:42
test "a background shell is open from its result until claude codes notice that it ended" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.parse(&.{try c.call("t1", "Bash", "{\"command\":\"sleep 300\",\"description\":\"first sleep\",\"run_in_background\":true}", CALLED)});
    // Not started yet: only the call is known.
    try testing.expectEqual(0, c.meta.background.items().len);
    _ = try c.parse(&.{try c.result("t1", "Command running in background with ID: bb5iuyc21. Output is being written to: /tmp/x", "{\"stdout\":\"\",\"backgroundTaskId\":\"bb5iuyc21\"}", ANSWERED)});
    const list = c.meta.background.items();
    try testing.expectEqual(1, list.len);
    try testing.expectEqualStrings("bb5iuyc21", list[0].id);
    try testing.expectEqual(.shell, list[0].kind);
    try testing.expectEqualStrings("first sleep", list[0].title);
    try testing.expectEqualStrings("sleep 300", list[0].command.?);
    try testing.expectEqual(ms(CALLED), list[0].started_at.?);
    // Claude Code queues its notice first; that is enough.
    _ = try c.parse(&.{try c.j(.{ .type = "queue-operation", .operation = "enqueue", .content = try noticeOf(&c, "bb5iuyc21", "killed") })});
    try testing.expectEqual(0, c.meta.background.items().len);
}

// background.test.ts:56
test "subagents monitors and workflows a monitors events do not end it but its expiry does" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.parse(&.{
        try c.call("a1", "Agent", "{\"description\":\"license reader\",\"prompt\":\"…\",\"subagent_type\":\"general-purpose\",\"run_in_background\":true}", CALLED),
        try c.result("a1", "Async agent launched successfully.\nagentId: aa43377f5d165f814", "{\"isAsync\":true,\"status\":\"async_launched\",\"agentId\":\"aa43377f5d165f814\"}", ANSWERED),
        try c.call("m1", "Monitor", "{\"command\":\"tail -f app.log | grep --line-buffered ERROR\",\"description\":\"errors in app.log\",\"timeout_ms\":30000}", CALLED),
        try c.result("m1", "Monitor started (task b1b4b0csk, expires in 30s …)", "{\"taskId\":\"b1b4b0csk\",\"timeoutMs\":30000,\"persistent\":false}", ANSWERED),
        try c.call("w1", "Workflow", "{\"script\":\"export const meta = { name: 'review-changes', description: '…' }\"}", CALLED),
        try c.result("w1", "Workflow launched in background. Task ID: wf7", "{\"taskId\":\"wf7\"}", ANSWERED),
        // A subagent that ran in the foreground started nothing.
        try c.call("a2", "Agent", "{\"description\":\"quick look\",\"prompt\":\"…\"}", CALLED),
        try c.result("a2", "Done.", "{\"status\":\"completed\",\"agentId\":\"ab1\"}", ANSWERED),
    });
    const list = c.meta.background.items();
    try testing.expectEqual(3, list.len);
    const want = [_]struct { []const u8, p.BackgroundTaskKind, []const u8 }{
        .{ "aa43377f5d165f814", .agent, "license reader" },
        .{ "b1b4b0csk", .monitor, "errors in app.log" },
        .{ "wf7", .workflow, "review-changes" },
    };
    for (want, list) |w, g| {
        try testing.expectEqualStrings(w[0], g.id);
        try testing.expectEqual(w[1], g.kind);
        try testing.expectEqualStrings(w[2], g.title);
    }
    // Delivered as a message to Claude: a monitor's event, then the end of the subagent.
    _ = try c.parse(&.{
        try c.j(.{ .type = "user", .uuid = "n1", .message = .{ .role = "user", .content = try noticeOf(&c, "b1b4b0csk", null) } }),
        try c.j(.{ .type = "attachment", .attachment = .{ .type = "queued_command", .prompt = try noticeOf(&c, "aa43377f5d165f814", "completed") } }),
    });
    try expectStrings(&.{ "b1b4b0csk", "wf7" }, try c.ids());
    // A monitor that timed out says so in an event, without a status.
    const expired = "<task-notification>\n<task-id>b1b4b0csk</task-id>\n<summary>Monitor event: \"errors in app.log\"</summary>\n" ++
        "<event>[Monitor expired after 30s with 1 event delivered. Re-arm it if you still need the watch.]</event>\n</task-notification>";
    _ = try c.parse(&.{try c.j(.{ .type = "user", .uuid = "n2", .origin = .{ .kind = "task-notification" }, .message = .{ .role = "user", .content = expired } })});
    try expectStrings(&.{"wf7"}, try c.ids());
}

fn shellJob(c: *Ctx, call_id: []const u8, command: []const u8, task: []const u8) !void {
    _ = try c.parse(&.{
        try c.call(call_id, "Bash", try std.fmt.allocPrint(c.a(), "{{\"command\":\"{s}\",\"run_in_background\":true}}", .{command}), CALLED),
        try c.result(call_id, try std.fmt.allocPrint(c.a(), "Command running in background with ID: {s}.", .{task}), try std.fmt.allocPrint(c.a(), "{{\"backgroundTaskId\":\"{s}\"}}", .{task}), ANSWERED),
    });
}

// background.test.ts:81
test "what ends background work and what does not" {
    var c: Ctx = .init();
    defer c.deinit();
    try shellJob(&c, "t1", "job b1", "b1");
    try shellJob(&c, "t2", "job b2", "b2");
    try shellJob(&c, "t3", "job b3", "b3");
    _ = try c.parse(&.{
        // A notice quoted in a tool's result (a file Claude read) is no notice.
        try c.result("read", try noticeOf(&c, "b1", "completed"), null, ANSWERED),
        // Claude's TaskStop.
        try c.call("s1", "TaskStop", "{\"task_id\":\"b2\"}", CALLED),
        try c.result("s1", "Successfully stopped task: b2", "{\"task_id\":\"b2\"}", ANSWERED),
        // A subagent's own work is not followed.
        try c.j(.{ .type = "user", .isSidechain = true, .uuid = "sc", .message = .{ .role = "user", .content = try noticeOf(&c, "b3", "completed") } }),
    });
    try expectStrings(&.{ "b1", "b3" }, try c.ids());
    // A failed call starts nothing; an end recorded before the start keeps the work from being opened.
    var failed = try c.result("t8", "Permission denied", null, ANSWERED);
    try json.put(c.a(), &failed, "message", try c.j(.{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = "t8", .content = "Permission denied", .is_error = true }} }));
    _ = try c.parse(&.{
        try c.j(.{ .type = "queue-operation", .content = try noticeOf(&c, "b9", "completed") }),
        try c.call("t9", "Bash", "{\"command\":\"fast\",\"run_in_background\":true}", CALLED),
        try c.result("t9", "Command running in background with ID: b9.", "{\"backgroundTaskId\":\"b9\"}", ANSWERED),
        try c.call("t8", "Bash", "{\"command\":\"nope\",\"run_in_background\":true}", CALLED),
        failed,
    });
    try expectStrings(&.{ "b1", "b3" }, try c.ids());
}

// background.test.ts:108
test "results recorded together are told apart by their text" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.parse(&.{
        try c.call("t1", "Bash", "{\"command\":\"npm run dev\",\"description\":\"dev server\",\"run_in_background\":true}", CALLED),
        try c.call("t2", "Bash", "{\"command\":\"echo with ID: x1\"}", CALLED),
        try c.raw(
            \\{"type":"user","uuid":"u","message":{"role":"user","content":[
            \\{"type":"tool_result","tool_use_id":"t1","content":"Command running in background with ID: bdev1. Output is being written to: /tmp/x"},
            \\{"type":"tool_result","tool_use_id":"t2","content":"with ID: x1"}]},
            \\"toolUseResult":{"backgroundTaskId":"bdev1"}}
        ),
    });
    const list = c.meta.background.items();
    try testing.expectEqual(1, list.len);
    try testing.expectEqualStrings("bdev1", list[0].id);
    try testing.expectEqualStrings("dev server", list[0].title);
}

// background.test.ts:147
test "a subagent whose end claude code did not record is forgotten once claude code says no subagent runs" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.parse(&.{
        try c.call("a1", "Agent", "{\"description\":\"copyright reader 2\",\"prompt\":\"…\"}", "2026-11-14T16:23:04.000Z"),
        try c.result("a1", "Async agent launched successfully.", "{\"status\":\"async_launched\",\"agentId\":\"aeec7\"}", "2026-11-14T16:23:04.500Z"),
        try c.call("t1", "Bash", "{\"command\":\"sleep 900\",\"run_in_background\":true}", "2026-11-14T16:30:00.000Z"),
        try c.result("t1", "Command running in background with ID: b1.", "{\"backgroundTaskId\":\"b1\"}", "2026-11-14T16:30:00.500Z"),
    });
    const claude: t.ClaudeState = .{ .status = "shell", .at = @floatFromInt(ms("2026-11-14T16:31:00.000Z")) };
    try c.meta.background.settle(testing.allocator, claude, runs);
    try expectStrings(&.{"b1"}, try c.ids());
    // Another subagent later makes Claude Code say "busy": the one that ended does not come back.
    _ = try c.parse(&.{
        try c.call("a2", "Agent", "{\"description\":\"copyright reader 5\",\"prompt\":\"…\"}", "2026-11-14T16:40:00.000Z"),
        try c.result("a2", "Async agent launched successfully.", "{\"status\":\"async_launched\",\"agentId\":\"a5\"}", "2026-11-14T16:40:00.500Z"),
    });
    const busy: t.ClaudeState = .{ .status = "busy", .at = @floatFromInt(ms("2026-11-14T16:40:01.000Z")) };
    const running = try t.runningTasks(c.a(), c.meta.background.items(), busy, null);
    try testing.expectEqual(2, running.len);
    try testing.expectEqualStrings("b1", running[0].id);
    try testing.expectEqualStrings("a5", running[1].id);
}

// ---- the scratchpads Claude Code told the model of (the clean-up keeps their folders, claude_tmp.rs) ----

const PAD1 = "/c/claude-1000/s/123456789012/scratchpad";
const PAD2 = "/c/claude-1000/s/607163714066/scratchpad";

/// Claude Code's environment as 2.1.348 records it at the start of a process.
fn environment(c: *Ctx, scratchpad: []const u8) !Value {
    return c.j(.{
        .type = "attachment",
        .attachment = .{ .type = "environment", .snapshot = .{ .workingDirectory = "/w", .isGitRepo = true, .platform = "linux", .scratchpadDirectory = scratchpad } },
        .uuid = "e1",
        .timestamp = "2026-12-16T08:00:00.000Z",
    });
}

test "every scratchpad the environment names is remembered once each start and wake adds one" {
    var c: Ctx = .init();
    defer c.deinit();
    _ = try c.parse(&.{
        try environment(&c, PAD1),
        try c.j(.{ .type = "user", .uuid = "u1", .message = .{ .role = "user", .content = "scratchpadDirectory" } }),
        try environment(&c, PAD2),
        try environment(&c, PAD1),
        // Another attachment, and an environment that names none.
        try c.j(.{ .type = "attachment", .attachment = .{ .type = "model", .snapshot = .{ .scratchpadDirectory = "/x" } } }),
        try c.j(.{ .type = "attachment", .attachment = .{ .type = "environment", .snapshot = .{ .scratchpadDirectory = "" } } }),
    });
    try expectStrings(&.{ PAD1, PAD2 }, c.meta.scratchpads.keys());
}

test "the scratchpads of a transcript not followed are read from the lines that name one" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    var dir = try tempDir();
    defer dir.deinit();
    const file = try dir.join(a, "t.jsonl");
    const lines = [_][]const u8{
        try json.stringifyAlloc(a, try environment(&c, PAD1)),
        "{not json \"scratchpadDirectory\"",
        try json.stringifyAlloc(a, try c.j(.{ .type = "user", .message = .{ .content = "\"scratchpadDirectory\": \"/elsewhere\"" } })),
        try json.stringifyAlloc(a, try c.j(.{ .type = "assistant", .message = .{ .content = .{.{ .type = "text", .text = "x" }} } })),
        try json.stringifyAlloc(a, try environment(&c, PAD2)),
    };
    // The last line is not ended yet.
    const text = try std.mem.join(a, "\n", &lines);
    try writeFile(file, text);
    var found = try t.scratchpadsIn(testing.allocator, io, file);
    defer t.freeSet(testing.allocator, &found);
    try expectStrings(&.{ PAD1, PAD2 }, found.keys());
    var none = try t.scratchpadsIn(testing.allocator, io, try dir.join(a, "none.jsonl"));
    defer t.freeSet(testing.allocator, &none);
    try testing.expectEqual(0, none.count());
    // As following it finds them, once the last line has ended.
    try writeFile(file, try std.mem.concat(a, u8, &.{ text, "\n" }));
    var tail, var meta = try t.followTranscript(testing.allocator, io, file);
    defer tail.deinit();
    defer meta.deinit();
    try expectStrings(&.{ PAD1, PAD2 }, meta.scratchpads.keys());
}

// findTranscript, and the cards (g2/cards.rs) kept from the record of the calls.
test "a transcript is found in any folder of projects and a link only when there is no other" {
    var c: Ctx = .init();
    defer c.deinit();
    const a = c.a();
    var dir = try tempDir();
    defer dir.deinit();
    for ([_][]const u8{ "projects", "projects/a", "projects/b" }) |d| try fs.makeDirs(io, try dir.join(a, d), 0o700);
    try testing.expect(try t.findTranscript(a, io, dir.path, "s1") == null);
    const own = try dir.join(a, "projects/b/s1.jsonl");
    try writeFile(own, "{}\n");
    try Io.Dir.cwd().symLink(io, own, try dir.join(a, "projects/a/s1.jsonl"), .{});
    try testing.expectEqualStrings(own, (try t.findTranscript(a, io, dir.path, "s1")).?);
    const call = try c.record(.{ .type = "assistant", .message = .{ .content = .{.{ .type = "tool_use", .id = "g1", .name = "mcp__gasho__g2_check", .input = .{ .source = "x" } }} } });
    _ = call;
    _ = try c.record(.{ .type = "user", .message = .{ .content = .{.{ .type = "tool_result", .tool_use_id = "g1", .content = "ok" }} } });
    try testing.expectEqual(1, c.meta.cards.texts.count());
}
