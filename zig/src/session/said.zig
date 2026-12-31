// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the person and the agent said in a session, whole, for the components of plugins (daemon/said.rs): from the end
//! of Claude Code's transcript (plugins/messages.zig), a page at a time from the end. The conversations of the other
//! agents are their areas'. Tools, thinking, subagents, commands run after "!" and their output, and what gasho-daemon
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

/// The error that the last turn of a session of Claude Code ended with, in words.
pub fn turnError(c: *Central, arena: Allocator, id: []const u8) !?[]const u8 {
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
pub fn saidIn(c: *Central, arena: Allocator, id: []const u8, why: *Why) ![]const Message {
    return messages.joined(arena, try eachSaidIn(c, arena, id, why));
}

/// The same, with each message as it was said: not joined to what the same side said before it.
pub fn eachSaidIn(c: *Central, arena: Allocator, id: []const u8, why: *Why) ![]const Message {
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
        const p = try reading.transcriptPage(c, arena, id, before, page) orelse return null;
        if (try orchestration.lastSteps(arena, p.entries)) |steps| return steps;
        if (p.start == 0) break;
        before = p.start;
    }
    return null;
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
