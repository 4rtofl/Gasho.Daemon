// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What util.rs has that others need everywhere.

const std = @import("std");

/// Milliseconds since the epoch (`Date.now()`).
pub fn nowMs() i64 {
    var ts: std.c.timespec = undefined;
    if (std.c.clock_gettime(.REALTIME, &ts) != 0) return 0;
    return @as(i64, ts.sec) * 1000 + @divFloor(@as(i64, ts.nsec), std.time.ns_per_ms);
}

/// `new Date(ms).toISOString()`: 2026-12-01T09:30:00.000Z. `buf` holds at least 32 bytes.
pub fn isoTime(buf: []u8, ms: i64) []const u8 {
    const secs = @divFloor(ms, 1000);
    const days = @divFloor(secs, 86_400);
    const rest = @mod(secs, 86_400);
    // Howard Hinnant's days_from_civil, backwards.
    const z = days + 719_468;
    const era = @divFloor(z, 146_097);
    const doe = @mod(z, 146_097);
    const yoe = @divTrunc(doe - @divTrunc(doe, 1460) + @divTrunc(doe, 36_524) - @divTrunc(doe, 146_096), 365);
    const doy = doe - (365 * yoe + @divTrunc(yoe, 4) - @divTrunc(yoe, 100));
    const mp = @divTrunc(5 * doy + 2, 153);
    const day = doy - @divTrunc(153 * mp + 2, 5) + 1;
    const month = if (mp < 10) mp + 3 else mp - 9;
    const year = yoe + era * 400 + @intFromBool(month <= 2);
    var w: std.Io.Writer = .fixed(buf);
    w.print("{d:0>4}-{d:0>2}-{d:0>2}T{d:0>2}:{d:0>2}:{d:0>2}.{d:0>3}Z", .{
        @as(u64, @intCast(year)),
        @as(u64, @intCast(month)),
        @as(u64, @intCast(day)),
        @as(u64, @intCast(@divTrunc(rest, 3600))),
        @as(u64, @intCast(@divTrunc(@rem(rest, 3600), 60))),
        @as(u64, @intCast(@rem(rest, 60))),
        @as(u64, @intCast(@mod(ms, 1000))),
    }) catch {};
    return w.buffered();
}

test "iso time" {
    var buf: [32]u8 = undefined;
    try std.testing.expectEqualStrings("2026-12-01T09:30:00.000Z", isoTime(&buf, 1796117400000));
    try std.testing.expectEqualStrings("1969-12-31T23:59:59.999Z", isoTime(&buf, -1));
}
