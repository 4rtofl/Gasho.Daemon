// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What Claude Code reports to its status line, for the sessions Gasho starts: the context window, the Claude.ai plan's
//! usage limits (statusline.ts) and whether fast mode is on. The relay (gasho-terminal-host statusline-relay) posts it
//! to /statusline.

const std = @import("std");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const int = @import("../proto/int.zig");
const protocol = @import("../proto/protocol.zig");

/// What a status line update says about a session. `session_id` points into the body.
pub const StatusLineReport = struct {
    session_id: []const u8,
    context: ?protocol.ContextWindow = null,
    limits: ?protocol.PlanLimits = null,
    /// `fast_mode`: whether fast mode is on for the session.
    fast: ?bool = null,
};

/// A finite number from 0 to `max`.
fn count(v: ?json.Value, max: f64) ?f64 {
    const n = json.Value.asFloat(v) orelse return null;
    return if (std.math.isFinite(n) and n >= 0 and n <= max) n else null;
}

/// `v && typeof v === "object"`: an object, or an array.
fn object(v: ?json.Value) ?json.Value {
    const x = v orelse return null;
    return switch (x) {
        .object, .array => x,
        else => null,
    };
}

fn windowOf(v: ?json.Value, now: i64) ?protocol.UsageWindow {
    const w = object(v) orelse return null;
    const percent = count(w.get("used_percentage"), 1000.0) orelse return null;
    // Unix time in seconds; up to a year ahead.
    const resets_at = count(w.get("resets_at"), @as(f64, @floatFromInt(now)) / 1000.0 + 366.0 * 86_400.0) orelse return null;
    return .{ .percent = percent, .resets_at = int.fromF64(resets_at * 1000.0) orelse return null };
}

/// The context window and the plan's limits in what the relay sent (`session_id`, `context_window` and
/// `rate_limits`). The context window counts once the session has replied (`current_usage`); before that, Claude Code
/// knows only its size. The tokens in it are the latest reply's input, cache writes and cache reads (`current_usage`).
/// Its share is those tokens over `context_window_size`, rounded to a whole number as Claude Code rounds; not
/// `used_percentage`, which is of the auto-compact window when there is one. Its token counts are integers in the
/// protocol: a fraction is rounded.
pub fn statusLineOf(body: json.Value, now: i64) ?StatusLineReport {
    _ = object(body) orelse return null;
    const session_id = util.strOf(body.get("session_id")) orelse return null;
    if (session_id.len == 0 or util.jsLen(session_id) > 200) return null;
    var report: StatusLineReport = .{ .session_id = session_id, .fast = json.Value.asBool(body.get("fast_mode")) };
    context: {
        const c = object(body.get("context_window")) orelse break :context;
        const u = object(c.get("current_usage")) orelse break :context;
        var used: f64 = 0;
        for ([_][]const u8{ "input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens" }) |k| {
            used += count(u.get(k), 1e9) orelse break :context;
        }
        if (!(used <= 1e9)) break :context;
        const size = count(c.get("context_window_size"), 1e9) orelse break :context;
        const used_int = int.fromF64(used) orelse break :context;
        const size_int = int.fromF64(size) orelse break :context;
        if (size_int <= 0) break :context;
        // Math.round(used / size * 100), kept to 0-100.
        const percent = @min(@round(@as(f64, @floatFromInt(used_int)) / @as(f64, @floatFromInt(size_int)) * 100.0), 100.0);
        report.context = .{ .used = used_int, .size = size_int, .percent = percent, .at = now };
    }
    if (object(body.get("rate_limits"))) |r| {
        const five_hour = windowOf(r.get("five_hour"), now);
        const seven_day = windowOf(r.get("seven_day"), now);
        if (five_hour != null or seven_day != null) {
            report.limits = .{ .five_hour = five_hour, .seven_day = seven_day, .at = now };
        }
    }
    return report;
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

const NOW: i64 = 1_764_547_200_000;

fn of(a: std.mem.Allocator, text: []const u8) ?StatusLineReport {
    return statusLineOf(json.parse(a, text) catch unreachable, NOW);
}

fn expectContext(c: ?protocol.ContextWindow, used: i64, size: i64, percent: f64) !void {
    try testing.expectEqual(used, c.?.used);
    try testing.expectEqual(size, c.?.size);
    try testing.expectEqual(percent, c.?.percent);
}

test "reads the context window once the session replied" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const r = of(a, "{\"session_id\":\"s\",\"context_window\":{\"total_input_tokens\":1000,\"context_window_size\":200000,\"used_percentage\":0.5,\"current_usage\":{\"input_tokens\":10,\"output_tokens\":20,\"cache_creation_input_tokens\":300,\"cache_read_input_tokens\":690}}}").?;
    try expectContext(r.context, 1000, 200000, 1.0);
    try testing.expectEqual(NOW, r.context.?.at);
    const before = "{\"session_id\":\"s\",\"context_window\":{\"total_input_tokens\":0,\"context_window_size\":200000,\"used_percentage\":0}}";
    try testing.expect(of(a, before).?.context == null);
    const null_usage = "{\"session_id\":\"s\",\"context_window\":{\"total_input_tokens\":0,\"context_window_size\":200000,\"used_percentage\":0,\"current_usage\":null}}";
    try testing.expect(of(a, null_usage).?.context == null);
}

// The tokens of the latest reply, over the window's size (300,287 / 1,000,000).
test "counts the tokens of the latest reply" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const body =
        \\{"session_id":"s","context_window":{
        \\  "total_input_tokens": 121117,
        \\  "total_output_tokens": 4210,
        \\  "context_window_size": 1000000,
        \\  "current_usage": {"input_tokens": 3, "output_tokens": 812, "cache_creation_input_tokens": 1520, "cache_read_input_tokens": 298764},
        \\  "used_percentage": 30,
        \\  "remaining_percentage": 70
        \\}}
    ;
    try expectContext(of(arena.allocator(), body).?.context, 300_287, 1_000_000, 30.0);
}

// used_percentage is of the auto-compact window (about 400,000 here), not of context_window_size (#102).
test "works the share out of the size not used percentage" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const window = "\"total_input_tokens\":183862,\"context_window_size\":1000000,\"current_usage\":{\"input_tokens\":6,\"output_tokens\":377,\"cache_creation_input_tokens\":2104,\"cache_read_input_tokens\":181752},\"remaining_percentage\":54";
    const whole = try std.fmt.allocPrint(a, "{{\"session_id\":\"s\",\"context_window\":{{{s},\"used_percentage\":46}}}}", .{window});
    try expectContext(of(a, whole).?.context, 183_862, 1_000_000, 18.0);
    // It needs no used_percentage, and leaves out one that does not look right.
    for ([_][]const u8{ ",\"used_percentage\":null", ",\"used_percentage\":140", ",\"used_percentage\":\"46\"", "" }) |v| {
        const body = try std.fmt.allocPrint(a, "{{\"session_id\":\"s\",\"context_window\":{{{s}{s}}}}}", .{ window, v });
        try testing.expectEqual(@as(f64, 18.0), of(a, body).?.context.?.percent);
    }
}

// Rounded as Math.round, and no more than 100 when the context is over the size.
test "rounds the share to a whole number from 0 to 100" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { []const u8, []const u8, ?f64 }{
        .{ "0", "200000", 0.0 },
        .{ "999", "200000", 0.0 },
        .{ "1000", "200000", 1.0 },
        .{ "184999", "1000000", 18.0 },
        .{ "185000", "1000000", 19.0 },
        .{ "200000", "200000", 100.0 },
        .{ "250000", "200000", 100.0 },
        .{ "1000", "0", null },
        .{ "1000", "0.4", null },
    };
    for (cases) |c| {
        const body = try std.fmt.allocPrint(a, "{{\"session_id\":\"s\",\"context_window\":{{\"context_window_size\":{s},\"current_usage\":{{\"input_tokens\":{s},\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}}}", .{ c[1], c[0] });
        const got = of(a, body).?.context;
        try testing.expectEqual(c[2], if (got) |g| g.percent else null);
    }
}

test "needs every part of the latest reply" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const keys = [_][]const u8{ "input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens" };
    const usage = [_][]const u8{ "10", "300", "690" };
    for (keys, 0..) |_, k| {
        for ([_]?[]const u8{ null, "\"10\"", "-1", "2e9" }) |v| {
            var u: std.ArrayList(u8) = .empty;
            for (keys, usage, 0..) |name, n, i| {
                const value = if (i == k) v orelse continue else n;
                if (u.items.len > 0) try u.append(a, ',');
                try u.print(a, "\"{s}\":{s}", .{ name, value });
            }
            const body = try std.fmt.allocPrint(a, "{{\"session_id\":\"s\",\"context_window\":{{\"total_input_tokens\":1000,\"context_window_size\":200000,\"used_percentage\":0.5,\"current_usage\":{{{s}}}}}}}", .{u.items});
            try testing.expect(of(a, body).?.context == null);
        }
    }
    const over = "{\"session_id\":\"s\",\"context_window\":{\"context_window_size\":200000,\"used_percentage\":0.5,\"current_usage\":{\"input_tokens\":6e8,\"cache_creation_input_tokens\":6e8,\"cache_read_input_tokens\":0}}}";
    try testing.expect(of(a, over).?.context == null);
}

test "rounds what the protocol has as integers" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const body = "{\"session_id\":\"s\",\"context_window\":{\"context_window_size\":2e5,\"used_percentage\":1,\"current_usage\":{\"input_tokens\":0.3,\"cache_creation_input_tokens\":0.3,\"cache_read_input_tokens\":1000}}}";
    const c = of(a, body).?.context.?;
    try testing.expectEqual(@as(i64, 1001), c.used);
    try testing.expectEqual(@as(i64, 200_000), c.size);
    const text = "{\"session_id\":\"s\",\"context_window\":{\"context_window_size\":2e5,\"used_percentage\":1,\"current_usage\":{\"input_tokens\":0,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":\"1000\"}}}";
    try testing.expect(of(a, text).?.context == null);
}

test "reads the limits" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const body = "{\"session_id\":\"s\",\"rate_limits\":{\"five_hour\":{\"used_percentage\":12.5,\"resets_at\":1764550000.4},\"seven_day\":{\"used_percentage\":-1,\"resets_at\":1}}}";
    const l = of(a, body).?.limits.?;
    try testing.expectEqual(@as(f64, 12.5), l.five_hour.?.percent);
    try testing.expectEqual(@as(i64, 1_764_550_000_400), l.five_hour.?.resets_at);
    try testing.expect(l.seven_day == null);
    try testing.expectEqual(NOW, l.at);
    const far = "{\"session_id\":\"s\",\"rate_limits\":{\"five_hour\":{\"used_percentage\":1,\"resets_at\":9e12}}}";
    try testing.expect(of(a, far).?.limits == null);
}

test "needs a session id" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(of(a, "{\"session_id\":\"\"}") == null);
    try testing.expect(of(a, try std.fmt.allocPrint(a, "{{\"session_id\":\"{s}\"}}", .{@as([201]u8, @splat('x'))})) == null);
    try testing.expect(of(a, "\"s\"") == null);
}

// statusline.test.ts:47
test "status line of leaves out what does not look right" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const window = "{\"total_input_tokens\":45615,\"total_output_tokens\":50,\"context_window_size\":1000000,\"current_usage\":{\"input_tokens\":2,\"output_tokens\":50,\"cache_creation_input_tokens\":17761,\"cache_read_input_tokens\":27852},\"used_percentage\":5,\"remaining_percentage\":95}";
    try testing.expect(of(a, "null") == null);
    try testing.expect(of(a, try std.fmt.allocPrint(a, "{{\"context_window\":{s}}}", .{window})) == null);
    try testing.expect(of(a, try std.fmt.allocPrint(a, "{{\"session_id\":\"{s}\"}}", .{@as([201]u8, @splat('x'))})) == null);
    const odd_window = try std.mem.replaceOwned(u8, a, window, "\"context_window_size\":1000000", "\"context_window_size\":0");
    const odd = try std.fmt.allocPrint(a, "{{\"session_id\":\"s1\",\"context_window\":{s},\"rate_limits\":{{\"seven_day\":{{\"used_percentage\":\"35\",\"resets_at\":1794988800}},\"five_hour\":{{\"used_percentage\":3}}}}}}", .{odd_window});
    const r = of(a, odd).?;
    try testing.expectEqualStrings("s1", r.session_id);
    try testing.expect(r.context == null and r.limits == null and r.fast == null);
}

test "fast mode is read when it is a boolean" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqual(@as(?bool, true), of(a, "{\"session_id\":\"s1\",\"fast_mode\":true}").?.fast);
    try testing.expectEqual(@as(?bool, false), of(a, "{\"session_id\":\"s1\",\"fast_mode\":false}").?.fast);
    try testing.expectEqual(@as(?bool, null), of(a, "{\"session_id\":\"s1\",\"fast_mode\":\"true\"}").?.fast);
    try testing.expectEqual(@as(?bool, null), of(a, "{\"session_id\":\"s1\"}").?.fast);
}
