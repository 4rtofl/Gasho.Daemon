// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the person and the agent said in a session, whole, for the components of plugins (daemon/said.rs): from the end
//! of Claude Code's transcript (plugins/messages.zig), a page at a time from the end; Codex's by pages of its threads.
//! The conversations of the other agents are their area's. Tools, thinking, subagents, commands run after "!" and their output, and what gasho-daemon
//! says itself in a conversation are left out.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const Why = @import("../base/why.zig").Why;
const messages = @import("../plugins/messages.zig");
const orchestration = @import("../system/orchestration.zig");
const reading = @import("reading.zig");
const Central = @import("state.zig").Central;
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const codex_map = @import("../codex/map.zig");

const Message = messages.Message;

/// How many entries of a conversation are looked at at a time.
const page: i64 = 200;
/// How many times that, from the end, the last steps of a session are looked for in.
const step_pages = 20;

/// Whether an entry of the person's role is one the person said (antigravity.rs's said_by_person).
pub fn saidByPerson(e: protocol.TranscriptEntry) bool {
    if (e.role != .user or e.compaction != null) return false;
    if (e.blocks.len == 0) return false;
    const text = switch (e.blocks[0]) {
        .text => |t| t.text,
        else => return false,
    };
    for (e.blocks) |b| if (b == .tool_result) return false;
    if (std.mem.startsWith(u8, text, "<bash-stdout>")) return false;
    return !(std.mem.startsWith(u8, text, "<bash-input>") and std.mem.endsWith(u8, text, "</bash-input>"));
}

/// The text of an entry that is the person's or the agent's message, joined (null: it is none).
pub fn messageText(arena: Allocator, e: protocol.TranscriptEntry) Allocator.Error!?[]const u8 {
    if (e.is_sidechain == true or e.compaction != null) return null;
    switch (e.role) {
        .assistant => {},
        // The mark of an interrupted turn is no message of the person's.
        .user => if (e.interrupted == true or !saidByPerson(e)) return null,
        else => return null,
    }
    var texts: std.ArrayList([]const u8) = .empty;
    for (e.blocks) |b| switch (b) {
        .text => |t| try texts.append(arena, t.text),
        else => {},
    };
    if (texts.items.len == 0) return null;
    return try std.mem.join(arena, "\n", texts.items);
}

/// Whether a conversation ends with a turn that was cut: marked as interrupted, with nothing said since.
pub fn endsCut(arena: Allocator, entries: []const protocol.TranscriptEntry) Allocator.Error!bool {
    var i = entries.len;
    while (i > 0) {
        i -= 1;
        const e = entries[i];
        if (e.interrupted == true) return true;
        if (try messageText(arena, e) != null) return false;
    }
    return false;
}

/// codex_map.rs's turn_error: the error that ends a turn, as a system entry. TURN_ERROR ends its uuid.
pub fn turnErrorOf(e: protocol.TranscriptEntry) ?[]const u8 {
    if (e.role != .system or !std.mem.endsWith(u8, e.uuid, ":error") or e.blocks.len == 0) return null;
    return switch (e.blocks[0]) {
        .text => |t| t.text,
        else => null,
    };
}

/// The error that a conversation ends with: that of its last turn, with nothing said since.
pub fn endsWithError(arena: Allocator, entries: []const protocol.TranscriptEntry) Allocator.Error!?[]const u8 {
    var i = entries.len;
    while (i > 0) {
        i -= 1;
        const e = entries[i];
        if (turnErrorOf(e)) |x| return x;
        if (try messageText(arena, e) != null) return null;
    }
    return null;
}

/// Whether the last turn of the session `id` of Codex was cut: the person stopped it, or its agent stopped with
/// gasho-daemon. Not told of Claude Code's sessions.
pub fn wasTurnCut(c: *Central, arena: Allocator, id: []const u8) !bool {
    if (agents.of(c.d, id)) |acp| return endsCut(arena, (try acp.readPage(arena, id, null, page)).entries);
    const s = c.d.codex.sessions orelse return false;
    const p = try s.page(arena, id, null, page);
    return endsCut(arena, p.entries);
}

/// The error that the last turn of a session ended with, in words.
pub fn turnError(c: *Central, arena: Allocator, id: []const u8) !?[]const u8 {
    if (codex_daemon.has(c.d, id) or agents.has(c.d, id)) {
        var why: Why = .{};
        const before = pageBefore(c, arena, id, null, &why) catch |e| switch (e) {
            error.Failed => return null,
            else => |other| return other,
        };
        return endsWithError(arena, before.entries);
    }
    const error_line = try claudeError(c, arena, id) orelse return null;
    const content = error_line.get("message") orelse return null;
    const list = content.get("content") orelse return null;
    if (list != .array or list.array.items.len == 0) return null;
    return util.strOf(list.array.items[0].get("text"));
}

/// The error that the transcript of the session `id` of Claude Code ends with.
pub fn claudeError(c: *Central, arena: Allocator, id: []const u8) !?json.Value {
    const file = try reading.transcriptFile(c, arena, id) orelse return null;
    const tail = messages.readTail(arena, c.io, file, messages.tail_bytes) catch return null;
    return orchestration.claudeError(arena, tail);
}

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// The end of what was said in a session, the oldest first: `max` messages, or more, or all there are.
pub fn saidIn(c: *Central, arena: Allocator, id: []const u8, max: usize, why: *Why) ![]const Message {
    return messages.joined(arena, try eachSaidIn(c, arena, id, max, why));
}

/// The same, with each message as it was said: not joined to what the same side said before it.
pub fn eachSaidIn(c: *Central, arena: Allocator, id: []const u8, max: usize, why: *Why) ![]const Message {
    if (codex_daemon.has(c.d, id) or agents.has(c.d, id)) return saidInPages(c, arena, id, max, why);
    if (!c.isTracked(id)) return why.fail(arena, "{s}", .{orchestration.no_session});
    // Claude Code writes it on the first message.
    const file = try reading.transcriptFile(c, arena, id) orelse return &.{};
    const tail = messages.readTail(arena, c.io, file, messages.tail_bytes) catch |e| {
        return why.fail(arena, "セッションの会話を読めませんでした：{s}", .{try @import("../base/why.zig").osError(arena, e)});
    };
    return messages.eachOfTranscript(arena, tail);
}

/// The first message of the person's in a session.
pub fn saidFirst(c: *Central, arena: Allocator, id: []const u8) !?[]const u8 {
    if (codex_daemon.has(c.d, id) or agents.has(c.d, id)) {
        var why: Why = .{};
        const first = pageBefore(c, arena, id, page, &why) catch |e| switch (e) {
            error.Failed => return null,
            else => |other| return other,
        };
        var said: std.ArrayList(Message) = .empty;
        for (first.entries) |e| if (try messageOf(arena, e)) |m| try said.append(arena, m);
        for (try messages.joined(arena, said.items)) |m| {
            if (std.mem.eql(u8, m.role, "user")) return m.text;
        }
        return null;
    }
    const file = try reading.transcriptFile(c, arena, id) orelse return null;
    const head = messages.readHead(arena, c.io, file, messages.tail_bytes) catch return null;
    for (try messages.ofTranscript(arena, head)) |m| {
        if (std.mem.eql(u8, m.role, "user")) return m.text;
    }
    return null;
}

/// The steps that a session wrote last (set_steps), as the call's input has them.
pub fn stepsIn(c: *Central, arena: Allocator, id: []const u8) !?json.Value {
    var before: ?i64 = null;
    for (0..step_pages) |_| {
        var why: Why = .{};
        const p = pageBefore(c, arena, id, before, &why) catch |e| switch (e) {
            error.Failed => return null,
            else => |other| return other,
        };
        if (try orchestration.lastSteps(arena, p.entries)) |steps| return steps;
        if (p.start == 0) break;
        before = p.start;
    }
    return null;
}

/// The message of an entry, when it is one the person or the agent said.
fn messageOf(arena: Allocator, e: protocol.TranscriptEntry) Allocator.Error!?Message {
    const text = try messageText(arena, e) orelse return null;
    return .{
        .id = e.uuid,
        .role = if (e.role == .assistant) "assistant" else "user",
        .text = text,
        .at = if (e.ts) |ts| messages.timeOf(ts) else null,
    };
}

const Before = struct { entries: []const protocol.TranscriptEntry, start: i64 };

fn notRead(arena: Allocator, why: *Why, e: []const u8) Error {
    return why.fail(arena, "セッションの会話を読めませんでした：{s}", .{e});
}

/// The entries of a session's conversation just before the entry `before` (its last ones without it), and where they
/// start.
fn pageBefore(c: *Central, arena: Allocator, id: []const u8, before: ?i64, why: *Why) !Before {
    if (agents.of(c.d, id)) |acp| {
        const p = try acp.readPage(arena, id, before, page);
        if (p.why) |e| return notRead(arena, why, e);
        return .{ .entries = p.entries, .start = p.start };
    }
    if (codex_daemon.has(c.d, id)) {
        const p = try c.d.codex.sessions.?.page(arena, id, before, page);
        if (p.why) |e| return notRead(arena, why, e);
        return .{ .entries = p.entries, .start = p.start };
    }
    const got = reading.transcriptPage(c, arena, id, before, page) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => return notRead(arena, why, try @import("../base/why.zig").osError(arena, e)),
    };
    // A conversation not followed, or without a transcript yet, has nothing said in it.
    const p = got orelse return .{ .entries = &.{}, .start = 0 };
    return .{ .entries = p.entries, .start = p.start };
}

fn saidInPages(c: *Central, arena: Allocator, id: []const u8, max: usize, why: *Why) ![]const Message {
    var said: std.ArrayList(Message) = .empty;
    var before: ?i64 = null;
    while (true) {
        const p = try pageBefore(c, arena, id, before, why);
        var older: std.ArrayList(Message) = .empty;
        for (p.entries) |e| if (try messageOf(arena, e)) |m| try older.append(arena, m);
        try said.insertSlice(arena, 0, older.items);
        // One message more than asked: the first of them is then whole.
        if (p.start == 0 or (try messages.joined(arena, said.items)).len > max) break;
        before = p.start;
    }
    var cut: std.ArrayList([]const u8) = .empty;
    for (said.items) |m| {
        if (codex_map.wasCut(m.text)) if (m.id) |x| try cut.append(arena, x);
    }
    if (cut.items.len > 0 and codex_daemon.has(c.d, id)) {
        var failure: Why = .{};
        const whole = c.d.codex.sessions.?.wholeTexts(arena, id, cut.items, &failure) catch |e| switch (e) {
            error.Failed => return notRead(arena, why, failure.text),
            error.Canceled => return error.Canceled,
        };
        // Each whole text goes to one message: the first of its id.
        const used = try arena.alloc(bool, whole.len);
        @memset(used, false);
        for (said.items) |*m| {
            const x = m.id orelse continue;
            for (whole, used) |w, *u| {
                if (u.* or !std.mem.eql(u8, w.id, x)) continue;
                m.text = w.text;
                u.* = true;
                break;
            }
        }
    }
    return said.items;
}

test "a conversation ends cut until something is said after the mark of it" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const text = struct {
        fn of(uuid: []const u8, role: protocol.TranscriptEntryRole, t: []const u8, interrupted: ?bool) protocol.TranscriptEntry {
            const blocks = std.testing.allocator.dupe(protocol.TranscriptBlock, &.{.{ .text = .{ .text = t } }}) catch unreachable;
            return .{ .uuid = uuid, .role = role, .blocks = blocks, .interrupted = interrupted };
        }
    }.of;
    var entries: [3]protocol.TranscriptEntry = .{
        text("u1", .user, "直して", null),
        text("m1", .user, "[Request interrupted by user]", true),
        text("a1", .assistant, "直しました。", null),
    };
    defer for (entries) |e| std.testing.allocator.free(e.blocks);
    try std.testing.expect(try endsCut(a, entries[0..2]));
    try std.testing.expect(!try endsCut(a, &entries));
    try std.testing.expect(!try endsCut(a, entries[0..1]));
    // A command the person ran is not said to the agent.
    const ran: [3]protocol.TranscriptEntry = .{ entries[0], entries[1], text("c1", .user, "<bash-input>pwd</bash-input>", null) };
    defer std.testing.allocator.free(ran[2].blocks);
    try std.testing.expect(try endsCut(a, &ran));
    try std.testing.expect(!try endsCut(a, &.{}));
}

test "of codexs conversation what the person and the agent said is kept" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const turns = try json.parse(a,
        \\[{"id":"t1","status":"completed"},{"id":"t2","status":"interrupted"}]
    );
    const items = try json.parse(a,
        \\[["t1",{"type":"userMessage","id":"u1","startedAtMs":1796117400123,"content":[{"type":"text","text":"テストを足して"},{"type":"localImage","path":"/a.png"}]}],
        \\["t1",{"type":"reasoning","id":"r1","summary":["考え中"]}],
        \\["t1",{"type":"agentMessage","id":"m1","text":"足します。"}],
        \\["t1",{"type":"commandExecution","id":"c1","command":"ls","status":"completed","aggregatedOutput":"a"}],
        \\["t1",{"type":"agentMessage","id":"m2","text":"足しました。"}],
        \\["t1",{"type":"commandExecution","id":"c2","source":"userShell","command":"pwd","status":"completed","aggregatedOutput":"/w"}],
        \\["t1",{"type":"contextCompaction","id":"k1"}],
        \\["t2",{"type":"userMessage","id":"u2","content":[{"type":"text","text":"やめて"}]}]]
    );
    const pairs = try a.alloc(codex_map.TurnItem, items.array.items.len);
    for (items.array.items, pairs) |v, *p| p.* = .{ .turn_id = v.array.items[0].string, .item = v.array.items[1] };
    const entries = try codex_map.transcriptOf(a, turns.array.items, pairs);
    var kept: std.ArrayList(Message) = .empty;
    for (entries) |e| if (try messageOf(a, e)) |m| try kept.append(a, m);
    const got = try messages.joined(a, kept.items);
    const want = [_][2][]const u8{ .{ "user", "テストを足して" }, .{ "assistant", "足します。\n\n足しました。" }, .{ "user", "やめて" } };
    try std.testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try std.testing.expectEqualStrings(w[0], g.role);
        try std.testing.expectEqualStrings(w[1], g.text);
    }
    try std.testing.expectEqual(1_796_117_400_123, got[0].at.?);
    try std.testing.expectEqualStrings("m2", got[1].id.?);
}

test "the steps of a session whose transcript went away are none" {
    const daemon_test = @import("daemon_test.zig");
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    _ = try t.projects();
    const file = try t.transcriptOf("s1");
    try t.write(file, "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"直して\"}}\n");
    try t.track("s1", t.dir);
    try t.follow("s1");
    try std.Io.Dir.cwd().deleteFile(std.testing.io, file);
    try std.testing.expect(try stepsIn(t.c, t.alloc(), "s1") == null);
    var why: Why = .{};
    try std.testing.expectError(error.Failed, pageBefore(t.c, t.alloc(), "s1", null, &why));
    // A session not followed has nothing said in it.
    try std.testing.expectEqual(0, (try pageBefore(t.c, t.alloc(), "s2", null, &why)).entries.len);
}
