// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/conversation/tests.rs that need the write side: the pages' turns, and the tokens of a fork and of
// a hibernated session.

const std = @import("std");
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const reading = @import("reading.zig");
const state = @import("state.zig");
const kit = @import("input_test.zig");
const World = kit.World;
const SID = kit.SID;

const io = testing.io;

/// The daemon of `World` with its write side, and its session tracked.
fn open(w: *World, status: protocol.SessionStatus) !void {
    w.t.c.launched = w.l;
    var info = state.newSession(.{ .session_id = SID, .cwd = w.t.dir });
    info.status = status;
    try w.t.trackInfo(info);
}

fn transcript(w: *World, text: []const u8) ![]const u8 {
    try fs.makeDirs(io, try w.t.path("claude/projects/p", .{}), 0o700);
    const file = try w.t.path("claude/projects/p/" ++ SID ++ ".jsonl", .{});
    try fs.write(io, file, text, .{});
    return file;
}

fn reply(w: *World, id: []const u8, at: []const u8, n: i64) ![]const u8 {
    return std.fmt.allocPrint(w.al(), "{{\"type\":\"assistant\",\"timestamp\":\"{s}\",\"message\":{{\"id\":\"{s}\",\"model\":\"claude-opus-5-5\",\"usage\":{{\"input_tokens\":{d}}},\"content\":[{{\"type\":\"text\",\"text\":\"はい\"}}]}}}}\n", .{ at, id, n });
}

fn iso(w: *World, ms: i64) ![]const u8 {
    var buf: [64]u8 = undefined;
    return w.al().dupe(u8, util.isoTime(&buf, ms));
}

/// The days counted, as JSON.
fn counted(w: *World) ![]const u8 {
    w.t.c.reading.days_mutex.lockUncancelable(io);
    defer w.t.c.reading.days_mutex.unlock(io);
    const days = try w.t.c.reading.token_days.all(w.al(), util.nowMs());
    return json.stringifyAlloc(w.al(), try json.from(w.al(), days));
}

/// The session's tokens and their hours, as JSON.
fn tokensOf(w: *World) !struct { []const u8, []const u8 } {
    const info = try w.t.infoOf(SID);
    return .{
        try json.stringifyAlloc(w.al(), try json.from(w.al(), info.tokens)),
        try json.stringifyAlloc(w.al(), try json.from(w.al(), info.token_hours)),
    };
}

fn has(text: []const u8, needle: []const u8) !void {
    if (std.mem.indexOf(u8, text, needle) == null) {
        std.debug.print("{s} does not have {s}\n", .{ text, needle });
        return error.TestUnexpectedResult;
    }
}

test "a fork removed and opened again from the history still leaves out the conversation it was forked from" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // Dates counted back from now: the days are kept for a while only.
    const now = util.nowMs();
    _ = try transcript(&w, try std.mem.concat(w.al(), u8, &.{ try reply(&w, "m1", try iso(&w, now - 90 * 60_000), 1100), try reply(&w, "m2", try iso(&w, now - 30 * 60_000), 1100) }));
    // As resume records it: nothing in the session's own record says that it is a fork. The fork was remembered when it
    // was made, between the two replies.
    {
        w.t.c.reading.days_mutex.lockUncancelable(io);
        defer w.t.c.reading.days_mutex.unlock(io);
        try w.t.c.reading.token_days.rememberFork(SID, now - 60 * 60_000);
    }
    try open(&w, .busy);
    try w.t.follow(SID);
    try reading.countTokens(w.t.c, null);
    const days = try counted(&w);
    try has(days, "1100");
    try testing.expect(std.mem.indexOf(u8, days, "2200") == null);
}

test "a hibernated sessions tokens counted once it slept stay as they were and are not read again until it is back" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const now = util.nowMs();
    const file = try transcript(&w, try reply(&w, "m1", try iso(&w, now - 20 * 60_000), 1100));
    try open(&w, .busy);
    try w.t.follow(SID);
    try reading.countTokens(w.t.c, null);
    // It sleeps: its Claude Code has ended, and what it wrote last is counted once it stopped working.
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.hibernated = .{};
    }
    var info = try w.t.infoOf(SID);
    info.status = .idle;
    info.pid = null;
    try w.t.trackInfo(info);
    try w.t.append(file, std.mem.trimEnd(u8, try reply(&w, "m2", try iso(&w, now - 10 * 60_000), 2200), "\n"));
    try reading.countTokens(w.t.c, null);
    const slept = try tokensOf(&w);
    const slept_days = try counted(&w);
    try has(slept[0], "\"input\":3300");
    try testing.expect(!std.mem.eql(u8, slept[1], "null"));
    // Nothing writes it while it sleeps; read again, this would be counted.
    try w.t.append(file, std.mem.trimEnd(u8, try reply(&w, "m3", try iso(&w, now - 5 * 60_000), 4400), "\n"));
    for (0..3) |_| {
        {
            const conv = w.t.c.reading.get(io, SID).?;
            defer conv.release();
            conv.mutex.lockUncancelable(io);
            defer conv.mutex.unlock(io);
            conv.tokens_at = null;
            conv.tokens_due = true;
        }
        try reading.countTokens(w.t.c, null);
        const again = try tokensOf(&w);
        try testing.expectEqualStrings(slept[0], again[0]);
        try testing.expectEqualStrings(slept[1], again[1]);
        try testing.expectEqualStrings(slept_days, try counted(&w));
    }
    // Back, it is counted again.
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.hibernated = null;
    }
    info = try w.t.infoOf(SID);
    info.status = .busy;
    try w.t.trackInfo(info);
    try reading.countTokens(w.t.c, null);
    try has((try tokensOf(&w))[0], "\"input\":7700");
}

fn userLine(w: *World, file: []const u8, uuid: []const u8) !void {
    try w.t.append(file, try std.fmt.allocPrint(w.al(), "{{\"type\":\"user\",\"uuid\":\"{s}\",\"message\":{{\"content\":\"{s}\"}}}}", .{ uuid, uuid }));
}

fn hook(w: *World, event: []const u8, last: ?[]const u8) !void {
    try w.t.onHook(.{ .hook_event_name = event, .session_id = SID, .cwd = "/w", .last_assistant_message = last });
}

fn asText(w: *World, v: ?json.Value) ![]const u8 {
    return json.stringifyAlloc(w.al(), v orelse return error.TestUnexpectedResult);
}

fn turnsOfPage(w: *World) ![]json.Value {
    try w.t.getPage(SID, 1, true);
    const page = try w.t.next("transcript.page");
    return page.get("turns").?.array.items;
}

test "a page has the turns of the whole conversation and each is told as it begins and ends" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try transcript(&w, "");
    try userLine(&w, file, "u0");
    try open(&w, .idle);
    try w.t.follow(SID);
    _ = try w.t.appended();

    // Also before the Gasho server tells any Beta feature (Stable): the turn that begins is told.
    try userLine(&w, file, "a");
    try hook(&w, "UserPromptSubmit", null);
    try io.sleep(.fromMilliseconds(400), .awake);
    var told = try w.t.sentOf(&.{"transcript.turn"});
    try testing.expectEqual(1, told.len);
    try has(try asText(&w, told[0].get("turn")), "\"uuid\":\"a\"");

    // A page of one entry has them all.
    var turns = try turnsOfPage(&w);
    try testing.expectEqual(2, turns.len);
    try has(try asText(&w, turns[0]), "\"index\":0");
    try has(try asText(&w, turns[0]), "\"uuid\":\"u0\"");
    try has(try asText(&w, turns[1]), "\"index\":1");
    try has(try asText(&w, turns[1]), "\"uuid\":\"a\"");

    // A turn that begins is told after the entry it begins with.
    try userLine(&w, file, "b");
    try hook(&w, "UserPromptSubmit", null);
    try io.sleep(.fromMilliseconds(400), .awake);
    told = try w.t.sentOf(&.{ "transcript.append", "transcript.turn" });
    try testing.expectEqual(2, told.len);
    try testing.expectEqualStrings("transcript.append", util.strOf(told[0].get("type")).?);
    try testing.expectEqualStrings("transcript.turn", util.strOf(told[1].get("type")).?);
    try has(try asText(&w, told[1].get("turn")), "\"uuid\":\"b\"");

    // It ends with a reply that titles itself (a session started from Gasho): the title is told, and kept for the pages.
    try hook(&w, "Stop", "✅ 完了: b をした\n\n本文");
    try io.sleep(.fromMilliseconds(400), .awake);
    told = try w.t.sentOf(&.{"transcript.turn"});
    try testing.expectEqual(1, told.len);
    const turn = try asText(&w, told[0].get("turn"));
    try has(turn, "\"uuid\":\"b\"");
    for ([_][]const u8{ "\"text\":\"b をした\"", "\"state\":\"done\"", "\"by\":\"mark\"" }) |part| try has(turn, part);
    turns = try turnsOfPage(&w);
    try has(try asText(&w, turns[2]), "b をした");
    try testing.expect(turns[1].get("title") == null);
}
