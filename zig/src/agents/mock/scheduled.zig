// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sample messages to send at a time of the mocks (mock_agents/scheduled.rs; docs/mock-agents.md): one waiting, one
//! that failed because gasho-daemon was stopped at its time, and one whose session was not there, put back at each
//! start with the same ids, so that the screens of the scheduled messages have each state to show. They go to the
//! sample conversation of Claude Code (opened, it is that session), and the last to a session that is never there.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const codec = @import("../../proto/codec.zig");
const protocol = @import("../../proto/protocol.zig");
const daemon_scheduled = @import("../../session/scheduled.zig");
const mock = @import("mock.zig");
const SAMPLE_PREFIX = @import("reactions.zig").SAMPLE_PREFIX;
const Message = protocol.ScheduledMessage;

const HOUR: i64 = 3600 * 1000;
const QUARTER: i64 = 15 * 60 * 1000;

fn message(id: []const u8, session_id: []const u8, text: []const u8, send_at: i64, now: i64) Message {
    return .{
        .id = id,
        .session_id = session_id,
        .text = text,
        .send_at = send_at,
        .created_at = now - 26 * HOUR,
        .state = .waiting,
        .@"error" = null,
    };
}

fn failed(m: Message, why: []const u8) Message {
    var out = m;
    out.state = .failed;
    out.@"error" = why;
    return out;
}

/// The samples, as of `now`.
fn samples(now: i64) [3]Message {
    // On a quarter of an hour, as the screens offer them.
    const next_day = @divFloor(now + 24 * HOUR, QUARTER) * QUARTER;
    return .{
        message(
            SAMPLE_PREFIX ++ "scheduled-waiting",
            mock.SAMPLE_CLAUDE,
            "使用量が戻ったので、続きをお願いします。",
            next_day,
            now,
        ),
        failed(message(
            SAMPLE_PREFIX ++ "scheduled-stopped",
            mock.SAMPLE_CLAUDE,
            "朝の結果をまとめてください。",
            now - 2 * HOUR,
            now,
        ), daemon_scheduled.STOPPED),
        failed(message(
            SAMPLE_PREFIX ++ "scheduled-no-session",
            SAMPLE_PREFIX ++ "session-gone",
            "レビューの指摘を直してください。",
            now - 5 * HOUR,
            now,
        ), daemon_scheduled.NO_SESSION),
    };
}

/// Puts the samples back in `file` (gasho-daemon's scheduled-messages.json), in place of those of an earlier start;
/// the messages made meanwhile stay.
pub fn putSampleMessages(arena: Allocator, io: Io, file: []const u8, why: *Why) mock.Error!void {
    var kept: []const Message = &.{};
    if (fs.readText(arena, io, file)) |text| {
        var read_why: Why = .{};
        kept = codec.parseWhy([]const Message, arena, text, &read_why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return why.fail(arena, "{s}: {s}", .{ file, read_why.text }),
        };
    } else |e| switch (e) {
        error.FileNotFound => {},
        error.OutOfMemory => return error.OutOfMemory,
        error.InvalidUtf8 => return why.fail(arena, "{s}: stream did not contain valid UTF-8", .{file}),
        else => return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) }),
    }
    var list: std.ArrayList(Message) = .empty;
    try list.appendSlice(arena, &samples(util.nowMs()));
    for (kept) |m| if (!std.mem.startsWith(u8, m.id, SAMPLE_PREFIX)) try list.append(arena, m);
    const text = codec.stringify(arena, @as([]const Message, list.items)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{s}", .{@errorName(e)}),
    };
    fs.writePrivate(io, file, try std.fmt.allocPrint(arena, "{s}\n", .{text})) catch |e|
        return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) });
}

const testing = std.testing;

test "the_samples_are_put_back_at_each_start_beside_the_messages_made_and_load_in_each_state" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    const file = try t.join(a, "scheduled-messages.json");
    try putSampleMessages(a, io, file, &why);
    var made = samples(0)[0];
    made.id = "made";
    var list: std.ArrayList(Message) = .empty;
    try list.appendSlice(a, try codec.parse([]const Message, a, try fs.readText(a, io, file)));
    try list.append(a, made);
    try fs.writePrivate(io, file, try codec.stringify(a, @as([]const Message, list.items)));
    try putSampleMessages(a, io, file, &why);

    var store = try daemon_scheduled.Scheduled.load(testing.allocator, io, file, util.nowMs());
    defer store.deinit();
    const loaded = try store.list(a);
    const want = [_]struct { []const u8, protocol.ScheduledMessageState, ?[]const u8 }{
        .{ "mock-scheduled-waiting", .waiting, null },
        .{ "mock-scheduled-stopped", .failed, daemon_scheduled.STOPPED },
        .{ "mock-scheduled-no-session", .failed, daemon_scheduled.NO_SESSION },
        .{ "made", .failed, daemon_scheduled.STOPPED },
    };
    try testing.expectEqual(want.len, loaded.len);
    for (want, loaded) |w, m| {
        try testing.expectEqualStrings(w[0], m.id);
        try testing.expectEqual(w[1], m.state);
        if (w[2]) |text| try testing.expectEqualStrings(text, m.@"error".?) else try testing.expect(m.@"error" == null);
    }
    try testing.expectEqual(0, @rem(loaded[0].send_at, QUARTER));
}
