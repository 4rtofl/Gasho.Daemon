// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The usage limits of the mock agents (mock_agents/limits.rs): a step Limit of a scenario marks the limit of the model
//! it runs on as nearly used up, or used up, in the mocks' folder, and every mock tells its usage by that mark until the
//! limit is reset, a few minutes later. One limit is marked at a time: with another's used up, a step that would stop at
//! its own goes on, as the session does that takes over from the one that stopped.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const Why = @import("../../base/why.zig").Why;
const mock = @import("mock.zig");

const FILE = "limit.json";
/// How long after it was marked a limit is reset: long enough to look at, short enough to try it again.
pub const RESETS_MS: i64 = 5 * 60_000;

pub const CODEX = "codex";
pub const AGY = "antigravity";
pub const QWEN = "qwen";

/// What Codex's mock ends a turn with that stops at its limit.
pub const CODEX_TEXT = "You've hit your usage limit. Try again later.";
/// The same of Qwen Code's: its own words before those of the server of its model.
pub const QWEN_TEXT = "Quota exhausted: Your weekly quota has been exceeded. It will reset at a later time.";

pub const Limit = enum {
    /// Nearly used up: the turn goes on.
    near,
    /// Used up: the turn stops, as the agent's do.
    reached,
};

const Mark = struct {
    /// CODEX, AGY, QWEN, or one of Claude Code's (Claude.who).
    who: []const u8,
    percent: u64,
    resets_at: i64,
};

fn markOf(arena: Allocator, io: Io, home: []const u8, now: i64) Allocator.Error!?Mark {
    const text = fs.readFile(arena, io, try mock.join(arena, home, FILE)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return null,
    };
    const v = json.parse(arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const m: Mark = .{
        .who = json.Value.asString(v.get("who")) orelse return null,
        .percent = json.Value.asU64(v.get("percent")) orelse return null,
        .resets_at = json.Value.asInt(v.get("resets_at")) orelse return null,
    };
    return if (m.resets_at > now) m else null;
}

pub const Used = struct { percent: u64, resets_at: i64 };

/// The share (%) of the limit of `who` that is marked as used, and when it is reset (ms); none when it is not marked.
pub fn used(arena: Allocator, io: Io, home: []const u8, who: []const u8, now: i64) Allocator.Error!?Used {
    const m = try markOf(arena, io, home, now) orelse return null;
    if (!std.mem.eql(u8, m.who, who)) return null;
    return .{ .percent = m.percent, .resets_at = m.resets_at };
}

/// Does a step Limit of `who`: when the turn stops there, when the limit is reset (ms).
pub fn step(arena: Allocator, io: Io, home: []const u8, who: []const u8, limit: Limit, now: i64) Allocator.Error!?i64 {
    if (limit == .reached) {
        if (try markOf(arena, io, home, now)) |m| if (m.percent >= 100 and !std.mem.eql(u8, m.who, who)) return null;
    }
    const m: Mark = .{ .who = who, .percent = if (limit == .near) 96 else 100, .resets_at = now + RESETS_MS };
    var why: Why = .{};
    const text = try json.stringifyAlloc(arena, try json.from(arena, m));
    mock.writeFile(arena, io, try mock.join(arena, home, FILE), text, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => {},
    };
    return if (limit == .reached) m.resets_at else null;
}

/// A limit of Claude Code's: the week of Opus's or Sonnet's, or the 5 hours of all.
pub const Claude = struct {
    who: []const u8,
    /// As rate_limit_info names it (rateLimitType).
    kind: []const u8,
    /// As the message calls it ("You've hit your … limit").
    name: []const u8,

    /// The one that the model `id` stops at.
    pub fn of(id: []const u8) Claude {
        if (std.mem.find(u8, id, "opus") != null) return .{ .who = "claude-opus", .kind = "seven_day_opus", .name = "Opus" };
        if (std.mem.find(u8, id, "sonnet") != null)
            return .{ .who = "claude-sonnet", .kind = "seven_day_sonnet", .name = "Sonnet" };
        return .{ .who = "claude", .kind = "five_hour", .name = "session" };
    }
};

/// What agy's mock says last in a turn that stops at its limit, `left` ms before it is reset: as agy 1.6.4 did, which
/// ends such a turn without an error.
pub fn agyText(arena: Allocator, left: i64) Allocator.Error![]const u8 {
    const s = @divTrunc(left, 1000);
    return std.fmt.allocPrint(
        arena,
        "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in {d}h{d}m{d}s.\n",
        .{ @divTrunc(s, 3600), @rem(@divTrunc(s, 60), 60), @rem(s, 60) },
    );
}

const testing = std.testing;

// 4rtofl/Gasho.Daemon#511
test "a_limit_is_marked_until_it_is_reset_and_another_model_goes_on_past_its_own" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    const home = t.path;
    const opus = Claude.of("claude-opus-5-5").who;
    try testing.expect(try used(a, io, home, opus, 0) == null);
    try testing.expectEqual(null, try step(a, io, home, opus, .near, 1000));
    try testing.expectEqual(Used{ .percent = 96, .resets_at = 1000 + RESETS_MS }, (try used(a, io, home, opus, 1000)).?);
    // Near is no reason for another to go on.
    try testing.expectEqual(2000 + RESETS_MS, try step(a, io, home, AGY, .reached, 2000));
    try testing.expect(try used(a, io, home, opus, 2000) == null);
    try testing.expectEqual(100, (try used(a, io, home, AGY, 2000)).?.percent);
    try testing.expectEqual(null, try step(a, io, home, CODEX, .reached, 3000));
    try testing.expectEqual(3000 + RESETS_MS, try step(a, io, home, AGY, .reached, 3000));
    const later = 3000 + RESETS_MS;
    try testing.expect(try used(a, io, home, AGY, later) == null);
    try testing.expectEqual(later + RESETS_MS, try step(a, io, home, CODEX, .reached, later));
    // As the real ones are told from other failures (orchestration/limits.rs's antigravity_hit reads this text; it is
    // the system area's).
    try testing.expectEqualStrings(
        "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 0h5m0s.\n",
        try agyText(a, RESETS_MS),
    );
}
