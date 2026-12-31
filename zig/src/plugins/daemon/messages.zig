// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the person and the agent said, from the end of Claude Code's transcript (wasm_plugins/messages.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const js = @import("../../base/js.zig");
const json = @import("../../base/json.zig");
const transcript_text = @import("../../session/transcript_text.zig");

/// How much of the end of a transcript is read.
pub const TAIL_BYTES: u64 = 2 << 20;
/// The most messages a part is given.
pub const MAX_MESSAGES = 50;
/// What a user line starts with when the person did not type it.
const NOT_TYPED = [_][]const u8{ "<command-", "<local-command-", "<task-notification", "<bash-", "<user-memory-input" };
const REMINDER_OPEN = "<system-reminder>";
const REMINDER_CLOSE = "</system-reminder>";

pub const Message = struct {
    id: ?[]const u8,
    /// "user" or "assistant".
    role: []const u8,
    text: []const u8,
    /// ms since the epoch.
    at: ?u64,
};

/// `length` bytes (at most) of `file` from `start`, or from its end when `start` is null. In `arena`.
fn readRange(arena: Allocator, io: Io, file: []const u8, bytes: u64, tail: bool) !struct { data: []const u8, start: u64 } {
    const f = try Io.Dir.cwd().openFile(io, file, .{});
    defer f.close(io);
    const size = (try f.stat(io)).size;
    const start = if (tail) size -| bytes else 0;
    const want: usize = @intCast(@min(bytes, size - start));
    const buf = try arena.alloc(u8, want);
    const n = try f.readPositionalAll(io, buf, start);
    return .{ .data = buf[0..n], .start = start };
}

/// The last `bytes` of `file`, from the start of a line.
pub fn readTail(arena: Allocator, io: Io, file: []const u8, bytes: u64) ![]const u8 {
    const r = try readRange(arena, io, file, bytes, true);
    var data = r.data;
    if (r.start > 0) {
        if (std.mem.findScalar(u8, data, '\n')) |i| data = data[i + 1 ..];
    }
    return util.utf8Lossy(arena, data);
}

/// The first `bytes` of `file`.
pub fn readHead(arena: Allocator, io: Io, file: []const u8, bytes: u64) ![]const u8 {
    return util.utf8Lossy(arena, (try readRange(arena, io, file, bytes, false)).data);
}

fn escaped(s: []const u8) ?u16 {
    if (s.len < 6 or s[0] != '\\' or s[1] != 'u') return null;
    for (s[2..6]) |c| if (!std.ascii.isHex(c)) return null;
    return std.fmt.parseInt(u16, s[2..6], 16) catch null;
}

/// `line` with the escapes of half a surrogate pair replaced, so that it parses.
fn wholePairs(arena: Allocator, line: []const u8) Allocator.Error![]const u8 {
    if (std.mem.find(u8, line, "\\u") == null) return line;
    const out = try arena.dupe(u8, line);
    var i: usize = 0;
    while (std.mem.findScalarPos(u8, out, i, '\\')) |at| {
        const unit = escaped(out[at..]) orelse {
            i = @min(at + 2, out.len);
            continue;
        };
        if (unit >= 0xd800 and unit <= 0xdbff) {
            if (escaped(out[at + 6 ..])) |low| if (low >= 0xdc00 and low <= 0xdfff) {
                i = at + 12;
                continue;
            };
        }
        // As long as the escape it replaces.
        if (unit >= 0xd800 and unit <= 0xdfff) @memcpy(out[at..][0..6], "\\ufffd");
        i = at + 6;
    }
    return out;
}

/// A message's content as text: a string, or its blocks of type "text".
fn textOf(arena: Allocator, content: json.Value) Allocator.Error![]const u8 {
    if (content.asString()) |s| return s;
    var parts: std.ArrayList([]const u8) = .empty;
    if (content.asArray()) |blocks| for (blocks) |b| {
        const kind = b.get("type") orelse continue;
        if (!std.mem.eql(u8, kind.asString() orelse continue, "text")) continue;
        const text = b.get("text") orelse continue;
        try parts.append(arena, text.asString() orelse continue);
    };
    return std.mem.join(arena, "\n", parts.items);
}

/// `text` without its <system-reminder>s; one that is not closed stays.
fn withoutReminders(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    if (std.mem.find(u8, text, REMINDER_OPEN) == null) return text;
    var out: std.ArrayList(u8) = .empty;
    var rest = text;
    while (std.mem.find(u8, rest, REMINDER_OPEN)) |open| {
        const close = std.mem.findPos(u8, rest, open + REMINDER_OPEN.len, REMINDER_CLOSE) orelse break;
        try out.appendSlice(arena, rest[0..open]);
        rest = rest[close + REMINDER_CLOSE.len ..];
    }
    try out.appendSlice(arena, rest);
    return out.items;
}

fn stringAt(v: json.Value, key: []const u8) ?[]const u8 {
    return (v.get(key) orelse return null).asString();
}

fn boolAt(v: json.Value, key: []const u8) bool {
    const x = v.get(key) orelse return false;
    return x.asBool() == true;
}

/// The messages of the lines of `jsonl`, each as it is. In `arena`.
pub fn eachOfTranscript(arena: Allocator, jsonl: []const u8) Allocator.Error![]const Message {
    var said: std.ArrayList(Message) = .empty;
    var lines = std.mem.splitScalar(u8, jsonl, '\n');
    while (lines.next()) |line| {
        if (std.mem.find(u8, line, "\"message\"") == null) continue;
        const e = json.parse(arena, try wholePairs(arena, line)) catch |err| switch (err) {
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        const role = stringAt(e, "type") orelse continue;
        const user = std.mem.eql(u8, role, "user");
        if (!user and !std.mem.eql(u8, role, "assistant")) continue;
        if (boolAt(e, "isMeta") or boolAt(e, "isSidechain")) continue;
        const message = e.get("message") orelse continue;
        // Claude Code's own words (on resuming), but for what the API said went wrong.
        if (stringAt(message, "model")) |m| {
            if (std.mem.eql(u8, m, "<synthetic>") and !boolAt(e, "isApiErrorMessage")) continue;
        }
        const content = message.get("content") orelse continue;
        var text = js.trim(try withoutReminders(arena, try textOf(arena, content)));
        if (user) {
            const not = for (NOT_TYPED) |start| {
                if (std.mem.startsWith(u8, text, start)) break true;
            } else false;
            if (not) continue;
            text = try transcript_text.unwrapPasted(arena, text);
        }
        try said.append(arena, .{
            .id = stringAt(e, "uuid"),
            .role = if (user) "user" else "assistant",
            .text = text,
            .at = if (stringAt(e, "timestamp")) |ts| timeOf(ts) else null,
        });
    }
    return said.items;
}

/// The messages of `jsonl`, those of one side in a row as one.
pub fn ofTranscript(arena: Allocator, jsonl: []const u8) Allocator.Error![]const Message {
    return joined(arena, try eachOfTranscript(arena, jsonl));
}

pub fn timeOf(ts: []const u8) ?u64 {
    const ms = js.dateParse(ts) orelse return null;
    return std.math.cast(u64, ms);
}

/// The messages of the same side that follow each other, as one; those without text are left out.
pub fn joined(arena: Allocator, said: []const Message) Allocator.Error![]const Message {
    var out: std.ArrayList(Message) = .empty;
    for (said) |m| {
        const text = js.trim(m.text);
        if (text.len == 0) continue;
        if (out.items.len != 0 and std.mem.eql(u8, out.items[out.items.len - 1].role, m.role)) {
            const last = &out.items[out.items.len - 1];
            last.text = try std.mem.concat(arena, u8, &.{ last.text, "\n\n", text });
            last.id = m.id orelse last.id;
            last.at = m.at orelse last.at;
        } else {
            var one = m;
            one.text = text;
            try out.append(arena, one);
        }
    }
    return out.items;
}

/// The last `max` of `said`.
pub fn newest(said: []const Message, max: usize) []const Message {
    return said[said.len - @min(max, said.len) ..];
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn jsonLine(arena: Allocator, x: anytype) ![]const u8 {
    return json.stringifyAlloc(arena, try json.from(arena, x));
}

fn userLine(arena: Allocator, content: []const u8) ![]const u8 {
    return jsonLine(arena, .{ .type = "user", .message = .{ .role = "user", .content = content } });
}

fn assistantLine(arena: Allocator, uuid: []const u8, text: []const u8) ![]const u8 {
    return jsonLine(arena, .{ .type = "assistant", .uuid = uuid, .message = .{ .role = "assistant", .content = .{.{ .type = "text", .text = text }} } });
}

fn expectTexts(said: []const Message, expected: []const [2][]const u8) !void {
    try testing.expectEqual(expected.len, said.len);
    for (said, expected) |m, e| {
        try testing.expectEqualStrings(e[0], m.role);
        try testing.expectEqualStrings(e[1], m.text);
    }
}

fn expectMessages(said: []const Message, expected: []const Message) !void {
    try testing.expectEqual(expected.len, said.len);
    for (said, expected) |m, e| {
        try testing.expectEqualStrings(e.role, m.role);
        try testing.expectEqualStrings(e.text, m.text);
        try testing.expectEqualStrings(e.id orelse "", m.id orelse "");
        try testing.expectEqual(e.at, m.at);
    }
}

test "what the person typed and claudes texts are kept and the rest is left out" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const lines = [_][]const u8{
        "{\"type\":\"mode\",\"mode\":\"normal\"}",
        "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"role\":\"user\",\"content\":\"<local-command-caveat>caveat</local-command-caveat>\"}}",
        try userLine(a, "<command-name>/model</command-name>"),
        try userLine(a, "<local-command-stdout>Set model</local-command-stdout>"),
        try userLine(a, "テストを足して<system-reminder>secret</system-reminder>"),
        "{\"type\":\"assistant\",\"uuid\":\"r1\",\"message\":{\"content\":[{\"type\":\"thinking\",\"thinking\":\"hmm\"}]}}",
        "{\"type\":\"assistant\",\"uuid\":\"r2\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Bash\",\"input\":{}}]}}",
        "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"content\":\"ok\"}]}}",
        "{\"type\":\"assistant\",\"isSidechain\":true,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"subagent\"}]}}",
        try assistantLine(a, "r3", "足しました。"),
        try assistantLine(a, "r4", "コミットしますか？"),
        "not json",
    };
    const said = try ofTranscript(a, try std.mem.join(a, "\n", &lines));
    try expectTexts(said, &.{
        .{ "user", "テストを足して" },
        .{ "assistant", "足しました。\n\nコミットしますか？" },
    });
    try testing.expectEqual(null, said[0].id);
    try testing.expectEqualStrings("r4", said[1].id.?);
}

test "the tags claude code puts around pasted text are left out of what the person said only" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const open = "<pasted_content id=\"7f3a\">\n";
    const close = "\n</pasted_content id=\"7f3a\">";
    const quoted = "記録では " ++ open ++ "例" ++ close ++ " になります。";
    const lines = [_][]const u8{
        try userLine(a, "直して。\n" ++ open ++ "一行目\n二行目" ++ close),
        try assistantLine(a, "r1", quoted),
        // Pasted by the person: not a command's own line.
        try userLine(a, open ++ "<bash-input>ls</bash-input>" ++ close),
    };
    try expectTexts(try ofTranscript(a, try std.mem.join(a, "\n", &lines)), &.{
        .{ "user", "直して。\n一行目\n二行目" },
        .{ "assistant", quoted },
        .{ "user", "<bash-input>ls</bash-input>" },
    });
}

test "claude codes own words on resuming are left out and an error of the api is not" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const synthetic = struct {
        fn of(x: Allocator, is_error: bool, text: []const u8) ![]const u8 {
            return jsonLine(x, .{
                .type = "assistant",
                .uuid = "s",
                .isApiErrorMessage = is_error,
                .message = .{ .model = "<synthetic>", .role = "assistant", .content = .{.{ .type = "text", .text = text }} },
            });
        }
    }.of;
    const lines = [_][]const u8{
        try userLine(a, "直して"),
        try assistantLine(a, "r1", "直しました。"),
        try synthetic(a, false, "No response requested."),
        try userLine(a, "もう一度"),
        try synthetic(a, true, "API Error: 529"),
    };
    try expectTexts(try ofTranscript(a, try std.mem.join(a, "\n", &lines)), &.{
        .{ "user", "直して" },
        .{ "assistant", "直しました。" },
        .{ "user", "もう一度" },
        .{ "assistant", "API Error: 529" },
    });
}

test "a text is whole however long with the ends trimmed as javascript trims and with its time" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    var long: std.ArrayList(u8) = .empty;
    for (0..50_000) |_| try long.appendSlice(a, "あ");
    const one = try jsonLine(a, .{
        .type = "user",
        .uuid = "u1",
        .timestamp = "2026-12-01T09:30:00.123Z",
        .message = .{ .content = .{
            .{ .type = "text", .text = try std.mem.concat(a, u8, &.{ "\u{feff}\u{3000}", long.items }) },
            .{ .type = "image", .text = "" },
            .{ .type = "text", .text = "二つめ\n" },
        } },
    });
    const said = try ofTranscript(a, one);
    try expectTexts(said, &.{.{ "user", try std.mem.concat(a, u8, &.{ long.items, "\n二つめ" }) }});
    try testing.expectEqual(1_796_117_400_123, said[0].at);
}

test "half a surrogate pair in a transcript does not lose the message" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const one =
        \\{"type":"user","message":{"content":"a\ud83d b\ud83d\ude00 c\\ud83d d\udc00"}}
    ;
    try expectTexts(try ofTranscript(a, one), &.{.{ "user", "a\u{fffd} b\u{1f600} c\\ud83d d\u{fffd}" }});
}

test "the end of a long transcript is read from the start of a line" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const io = testing.io;
    var dir: fs.TempDir = try .init(io, testing.allocator, "gasho-messages");
    defer dir.deinit();
    const file = try dir.join(a, "t.jsonl");
    const last = try userLine(a, "last");
    const whole = try std.fmt.allocPrint(a, "{s}\n{s}\n", .{ &@as([100]u8, @splat('x')), last });
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = whole });
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s}\n", .{last}), try readTail(a, io, file, last.len + 10));
    try testing.expectEqual(2, std.mem.countScalar(u8, try readTail(a, io, file, TAIL_BYTES), '\n'));
    try testing.expectEqual(2 * 1024 * 1024, TAIL_BYTES);
}

test "texts of one side in a row are one message and the newest are kept" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const said = try joined(a, &.{
        .{ .role = "user", .text = "a", .id = "1", .at = 1 },
        .{ .role = "user", .text = " \n", .id = "2", .at = 2 },
        .{ .role = "user", .text = "b", .id = null, .at = null },
        .{ .role = "assistant", .text = "c", .id = "3", .at = 3 },
        .{ .role = "assistant", .text = "d", .id = "4", .at = 4 },
        .{ .role = "user", .text = "e", .id = "5", .at = 5 },
    });
    try expectMessages(said, &.{
        .{ .role = "user", .text = "a\n\nb", .id = "1", .at = 1 },
        .{ .role = "assistant", .text = "c\n\nd", .id = "4", .at = 4 },
        .{ .role = "user", .text = "e", .id = "5", .at = 5 },
    });
    try expectTexts(newest(said, 2), &.{ .{ "assistant", "c\n\nd" }, .{ "user", "e" } });
    try expectMessages(newest(said, 9), said);
    try testing.expectEqual(0, newest(said, 0).len);
}
