// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The turns of a conversation (turns.rs), for the session screen that shows a turn at a time (Gasho.Hub's
//! docs/session-paging.md): one instruction of the person's, and what came of it until the next. They are found as the
//! transcript is read, entry by entry (TranscriptTail), so that the screen lists them all without loading the whole
//! conversation.

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");

const Turn = p.TranscriptTurn;
const Entry = p.TranscriptEntry;

/// How much of an instruction, and of the first sentence of a reply, a turn holds: enough for a line of the list.
const PROMPT_CHARS = 300;
const ANSWER_CHARS = 120;

/// The slash commands Gasho types just before an instruction that switches the model, the effort level or fast mode:
/// their notes begin the turn of the instruction that follows, not one of their own.
const SWITCHES = [_][]const u8{ "/model", "/effort", "/fast" };

const Instruction = union(enum) {
    /// Begins a turn, with the instruction as the list shows it.
    prompt: []const u8,
    /// A switch's note: the next instruction's turn begins here.
    @"switch",
};

/// The turns of a conversation, oldest first. It owns its strings (with the allocator given to `take`, the same one for
/// every call and for `deinit`). `title` is never set here.
pub const Turns = struct {
    turns: std.ArrayList(Turn) = .empty,
    /// Where the notes of a switch begin, while neither a reply nor an instruction has come after them.
    switch_at: ?i64 = null,

    pub fn deinit(t: *Turns, gpa: Allocator) void {
        for (t.turns.items) |turn| freeTurn(gpa, turn);
        t.turns.deinit(gpa);
        t.* = .{};
    }

    pub fn list(t: *const Turns) []const Turn {
        return t.turns.items;
    }

    /// Takes the entry at `index` of the conversation; whether it begins a turn. `command`: the entry is a slash
    /// command's own record (its note); Claude Code's other notes, such as that remote control is on, begin none.
    pub fn take(t: *Turns, gpa: Allocator, e: Entry, index: i64, command: bool) Allocator.Error!bool {
        if (e.is_sidechain == true) return false;
        var scratch: std.heap.ArenaAllocator = .init(gpa);
        defer scratch.deinit();
        if (try instruction(scratch.allocator(), e, command)) |ins| switch (ins) {
            .prompt => |prompt| {
                try t.turns.ensureUnusedCapacity(gpa, 1);
                const uuid = try gpa.dupe(u8, e.uuid);
                errdefer gpa.free(uuid);
                const ts = try dupeOpt(gpa, e.ts);
                errdefer if (ts) |x| gpa.free(x);
                const end_ts = try dupeOpt(gpa, e.ts);
                errdefer if (end_ts) |x| gpa.free(x);
                const owned = try gpa.dupe(u8, prompt);
                const at = t.switch_at orelse index;
                t.switch_at = null;
                t.turns.appendAssumeCapacity(.{ .index = at, .uuid = uuid, .ts = ts, .prompt = owned, .end_ts = end_ts });
                return true;
            },
            .@"switch" => {
                if (t.switch_at == null) t.switch_at = index;
            },
        } else if (e.role == .assistant) {
            t.switch_at = null;
        }
        // The notes of a switch wait to see whose they are.
        if (t.switch_at != null or t.turns.items.len == 0) return false;
        const last = &t.turns.items[t.turns.items.len - 1];
        if (e.ts) |ts| try replaceOpt(gpa, &last.end_ts, ts);
        if (e.role == .assistant) {
            if (replyText(e)) |said| {
                if (try firstSentence(scratch.allocator(), said)) |answer| try replaceOpt(gpa, &last.answer, answer);
            }
        }
        return false;
    }
};

fn dupeOpt(gpa: Allocator, s: ?[]const u8) Allocator.Error!?[]const u8 {
    return if (s) |x| try gpa.dupe(u8, x) else null;
}

fn replaceOpt(gpa: Allocator, field: *?[]const u8, value: []const u8) Allocator.Error!void {
    const new = try gpa.dupe(u8, value);
    if (field.*) |old| gpa.free(old);
    field.* = new;
}

fn freeTurn(gpa: Allocator, t: Turn) void {
    gpa.free(t.uuid);
    gpa.free(t.prompt);
    if (t.ts) |x| gpa.free(x);
    if (t.end_ts) |x| gpa.free(x);
    if (t.answer) |x| gpa.free(x);
}

/// The turns of a conversation that gasho-daemon holds whole (Codex's and Antigravity's sessions), oldest first. Such a
/// conversation has no record of a slash command's own: "/compact" of Codex's is a compaction, more of the turn before.
pub fn turnsOf(arena: Allocator, entries: []const Entry) Allocator.Error![]const Turn {
    var turns: Turns = .{};
    for (entries, 0..) |e, i| _ = try turns.take(arena, e, @intCast(i), false);
    return turns.turns.items;
}

/// The turns that the entries just added began, among the turns of the conversation they were added to. The strings are
/// those of `turns`.
pub fn begunBy(arena: Allocator, turns: []const Turn, added: []const Entry) Allocator.Error![]const Turn {
    var out: std.ArrayList(Turn) = .empty;
    for (turns) |t| {
        for (added) |e| {
            if (std.mem.eql(u8, e.uuid, t.uuid)) {
                try out.append(arena, t);
                break;
            }
        }
    }
    return out.items;
}

/// What an entry is as an instruction: the person's message (not one Claude took in during its work, which is more of
/// the same turn), a shell command, or a slash command's note.
fn instruction(arena: Allocator, e: Entry, command: bool) Allocator.Error!?Instruction {
    if (e.compaction != null or e.interrupted == true) return null;
    var texts: std.ArrayList([]const u8) = .empty;
    var image = false;
    for (e.blocks) |b| switch (b) {
        .text => |x| try texts.append(arena, x.text),
        .image => image = true,
        else => {},
    };
    const text = js.trim(try std.mem.join(arena, "\n", texts.items));
    switch (e.role) {
        .user => {
            if (e.queued == true or (text.len == 0 and !image) or
                std.mem.startsWith(u8, text, "<bash-stdout>") or std.mem.startsWith(u8, text, "<bash-stderr>"))
                return null;
            if (std.mem.startsWith(u8, text, "<bash-input>")) {
                var cmd = text["<bash-input>".len..];
                if (std.mem.endsWith(u8, cmd, "</bash-input>")) cmd = cmd[0 .. cmd.len - "</bash-input>".len];
                const shown = try std.fmt.allocPrint(arena, "!{s}", .{js.trim(cmd)});
                return .{ .prompt = try head(arena, shown, PROMPT_CHARS) };
            }
            return .{ .prompt = try head(arena, text, PROMPT_CHARS) };
        },
        .system => {
            if (!command or texts.items.len != 1 or !std.mem.startsWith(u8, text, "/")) return null;
            var end: usize = 0;
            while (end < text.len) {
                const n = charLen(text, end);
                if (isRustSpace(decode(text[end..][0..n]))) break;
                end += n;
            }
            for (SWITCHES) |s| {
                if (std.mem.eql(u8, text[0..end], s)) return .@"switch";
            }
            return .{ .prompt = try head(arena, text, PROMPT_CHARS) };
        },
        else => return null,
    }
}

/// The text of a reply: its last text block (one before it led to the tools that followed).
pub fn replyText(e: Entry) ?[]const u8 {
    var i = e.blocks.len;
    while (i > 0) {
        i -= 1;
        switch (e.blocks[i]) {
            .text => |x| if (js.trim(x.text).len != 0) return x.text,
            else => {},
        }
    }
    return null;
}

/// The first sentence of a text: its first line that says something, without the marks of a heading or a list, up to
/// the end of its first sentence.
pub fn firstSentence(arena: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    var lines = std.mem.splitScalar(u8, text, '\n');
    const line = while (lines.next()) |raw| {
        const l = js.trim(std.mem.trimStart(u8, std.mem.trimEnd(u8, raw, "\r"), "#>-* \t"));
        if (l.len != 0 and !std.mem.startsWith(u8, l, "```")) break l;
    } else return null;
    var end = line.len;
    var i: usize = 0;
    while (i < line.len) {
        const n = charLen(line, i);
        const c = decode(line[i..][0..n]);
        const after = i + n;
        const stop = switch (c) {
            0x3002, 0xff01, 0xff1f => true,
            '.', '!', '?' => after >= line.len or isRustSpace(decode(line[after..][0..charLen(line, after)])),
            else => false,
        };
        if (stop) {
            end = after;
            break;
        }
        i = after;
    }
    return try head(arena, line[0..end], ANSWER_CHARS);
}

/// The first `max` characters (UTF-16 units, as the screen counts) of a text, with "…" when it goes on. The result is
/// `s` itself when it fits.
pub fn head(arena: Allocator, s: []const u8, max: usize) Allocator.Error![]const u8 {
    if (util.jsLen(s) <= max) return s;
    var units: usize = 0;
    var i: usize = 0;
    var half = false;
    while (i < s.len and units < max) {
        const n = charLen(s, i);
        const u: usize = if (n == 4) 2 else 1;
        if (units + u > max) {
            // Half of a character outside the BMP: U+FFFD, as String::from_utf16_lossy.
            half = true;
            break;
        }
        units += u;
        i += n;
    }
    return std.fmt.allocPrint(arena, "{s}{s}…", .{ s[0..i], if (half) "\u{fffd}" else "" });
}

fn charLen(s: []const u8, i: usize) usize {
    const n: usize = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
    return @min(n, s.len - i);
}

fn decode(bytes: []const u8) u21 {
    return std.unicode.utf8Decode(bytes) catch 0xfffd;
}

/// Rust's char::is_whitespace (Unicode's White_Space).
fn isRustSpace(c: u21) bool {
    return switch (c) {
        0x09...0x0d, ' ', 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const Block = p.TranscriptBlock;

fn entry(a: Allocator, uuid: []const u8, role: p.TranscriptEntryRole, text: []const u8) !Entry {
    const blocks = try a.alloc(Block, 1);
    blocks[0] = .{ .text = .{ .text = text } };
    return .{
        .uuid = uuid,
        .ts = try std.fmt.allocPrint(a, "2026-12-10T10:{s}{s}:00Z", .{ if (uuid.len < 2) "0" else "", uuid }),
        .role = role,
        .blocks = blocks,
        .is_sidechain = false,
    };
}
fn user(a: Allocator, uuid: []const u8, text: []const u8) !Entry {
    return entry(a, uuid, .user, text);
}
fn reply(a: Allocator, uuid: []const u8, text: []const u8) !Entry {
    return entry(a, uuid, .assistant, text);
}
fn note(a: Allocator, uuid: []const u8, text: []const u8) !Entry {
    return entry(a, uuid, .system, text);
}
fn results(a: Allocator, uuid: []const u8) !Entry {
    const blocks = try a.alloc(Block, 1);
    blocks[0] = .{ .tool_result = .{ .tool_use_id = "t", .content = "ok", .is_error = false } };
    var e = try user(a, uuid, "");
    e.blocks = blocks;
    return e;
}
/// `commands`: the entries that are slash commands' own records.
fn read(a: Allocator, entries: []const Entry, commands: []const []const u8) !Turns {
    var turns: Turns = .{};
    errdefer turns.deinit(a);
    for (entries, 0..) |e, i| {
        const command = for (commands) |c| {
            if (std.mem.eql(u8, c, e.uuid)) break true;
        } else false;
        _ = try turns.take(a, e, @intCast(i), command);
    }
    return turns;
}
const Shape = struct { i64, []const u8, []const u8 };
fn expectShape(turns: []const Turn, want: []const Shape) !void {
    try testing.expectEqual(want.len, turns.len);
    for (turns, want) |t, w| {
        try testing.expectEqual(w[0], t.index);
        try testing.expectEqualStrings(w[1], t.prompt);
        try testing.expectEqualStrings(w[2], t.answer orelse "");
    }
}

test "a turn begins at each instruction and holds what came of it until the next" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var queued = try user(a, "5", "PR の本文も直して");
    queued.queued = true;
    var compacted = try note(a, "10", "Conversation compacted");
    compacted.compaction = .mark;
    var interrupted = try user(a, "11", "[Request interrupted by user]");
    interrupted.interrupted = true;
    var side = try user(a, "12", "a subagent's prompt");
    side.is_sidechain = true;
    var turns = try read(testing.allocator, &.{
        try note(a, "0", "Claude Code の注記"),
        try user(a, "1", "  直して  "),
        try reply(a, "2", "直します。まず読みます"),
        try results(a, "3"),
        try reply(a, "4", "## 直しました。\n\n- 1 つめ"),
        // Taken in during the work: more of the same turn.
        queued,
        try reply(a, "6", "PR の本文も直しました！続けて"),
        // A switch typed with an instruction begins that instruction's turn, its notes included.
        try note(a, "7", "/model opus"),
        try note(a, "8", "Set model to Opus 5.5"),
        try user(a, "9", "見直して"),
        compacted,
        interrupted,
        side,
        // A slash command and a shell command are turns of their own; what the shell printed is not.
        try note(a, "13", "/compact"),
        try user(a, "14", "<bash-input>git status</bash-input>"),
        try user(a, "15", "<bash-stdout>On branch main</bash-stdout><bash-stderr></bash-stderr>"),
        // A note of Claude Code's own that reads like a command.
        try note(a, "16", "/remote-control is active · Continue here"),
    }, &.{ "7", "13" });
    defer turns.deinit(testing.allocator);
    try expectShape(turns.list(), &.{
        .{ 1, "直して", "PR の本文も直しました！" },
        .{ 7, "見直して", "" },
        .{ 13, "/compact", "" },
        .{ 14, "!git status", "" },
    });
    const first = turns.list()[0];
    try testing.expectEqualStrings("1", first.uuid);
    try testing.expectEqualStrings("2026-12-10T10:06:00Z", first.end_ts.?);
    try testing.expectEqualStrings("9", turns.list()[1].uuid);
}

test "a switch that a reply follows begins no turn" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // /model typed alone: its notes stay in the turn before, and the next instruction begins at itself.
    var turns = try read(testing.allocator, &.{
        try user(a, "1", "a"),
        try reply(a, "2", "b"),
        try note(a, "3", "/effort high"),
        try reply(a, "4", "c"),
        try user(a, "5", "d"),
    }, &.{"3"});
    defer turns.deinit(testing.allocator);
    try testing.expectEqual(2, turns.list().len);
    try testing.expectEqual(0, turns.list()[0].index);
    try testing.expectEqual(4, turns.list()[1].index);
}

test "fast mode typed before an instruction begins that instructions turn" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Gasho types /fast on (and /model before it) right before the text: one turn, from the first switch.
    var turns = try read(testing.allocator, &.{
        try user(a, "1", "a"),
        try reply(a, "2", "b"),
        try note(a, "3", "/model opus"),
        try note(a, "4", "Set model to Opus 5.5 for this session only"),
        try note(a, "5", "/fast on"),
        try note(a, "6", "Fast mode ON"),
        try user(a, "7", "急いで直して"),
        try reply(a, "8", "直します"),
    }, &.{ "3", "5" });
    defer turns.deinit(testing.allocator);
    try expectShape(turns.list(), &.{ .{ 0, "a", "b" }, .{ 2, "急いで直して", "直します" } });
    try testing.expectEqualStrings("7", turns.list()[1].uuid);
}

test "a conversation held whole has its turns and the entries added tell which began" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var queued = try user(a, "3", "テストも");
    queued.queued = true;
    const entries = [_]Entry{
        try user(a, "1", "直して"),
        try reply(a, "2", "直します。"),
        // Sent while the agent worked: more of the same turn.
        queued,
        try results(a, "4"),
        try user(a, "5", "<bash-input>ls</bash-input>"),
        try user(a, "6", "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>"),
        try user(a, "7", "見直して"),
        try reply(a, "8", "見直しました。"),
    };
    const turns = try turnsOf(a, &entries);
    try expectShape(turns, &.{ .{ 0, "直して", "直します。" }, .{ 4, "!ls", "" }, .{ 6, "見直して", "見直しました。" } });
    try testing.expect(turns[1].answer == null);
    const began = try begunBy(a, turns, entries[6..]);
    try testing.expectEqual(1, began.len);
    try testing.expectEqualStrings("7", began[0].uuid);
    try testing.expectEqual(0, (try begunBy(a, turns, entries[1..4])).len);
}

test "the first sentence of a reply is its first line that says something up to its end" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("見出しです", (try firstSentence(a, "\n## 見出しです\n本文")).?);
    try testing.expectEqualStrings("Done.", (try firstSentence(a, "Done. Next, the tests")).?);
    try testing.expectEqualStrings("v1.2 is out", (try firstSentence(a, "v1.2 is out")).?);
    try testing.expectEqualStrings("code", (try firstSentence(a, "```\ncode\n```\nあと")).?);
    try testing.expect(try firstSentence(a, "  \n ") == null);
    var long: [600]u8 = undefined;
    for (0..200) |i| @memcpy(long[i * 3 ..][0..3], "あ");
    try testing.expectEqual(121, try std.unicode.utf8CountCodepoints((try firstSentence(a, &long)).?));
}
