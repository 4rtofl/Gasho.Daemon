// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The times of the automations that start at a time of day (trigger "schedule"), in the working server's local time
//! (automations/schedule.rs).

const std = @import("std");
const protocol = @import("../proto/protocol.zig");

const Day = protocol.AutomationDay;

pub const Tm = extern struct {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: ?[*:0]const u8,
};

pub extern "c" fn localtime_r(t: *const i64, tm: *Tm) ?*Tm;
extern "c" fn mktime(tm: *Tm) i64;

pub const Clock = struct { h: c_int, m: c_int };

/// "HH:MM" as hours and minutes.
pub fn clockOf(at: []const u8) ?Clock {
    const colon = std.mem.findScalar(u8, at, ':') orelse return null;
    const h = at[0..colon];
    const m = at[colon + 1 ..];
    if (h.len != 2 or m.len != 2) return null;
    const hh = parseInt(h) orelse return null;
    const mm = parseInt(m) orelse return null;
    if (hh < 0 or hh >= 24 or mm < 0 or mm >= 60) return null;
    return .{ .h = hh, .m = mm };
}

/// Rust's `str::parse::<i32>`: an optional sign and digits.
fn parseInt(s: []const u8) ?c_int {
    var rest = s;
    var negative = false;
    if (rest.len > 0 and (rest[0] == '+' or rest[0] == '-')) {
        negative = rest[0] == '-';
        rest = rest[1..];
    }
    if (rest.len == 0) return null;
    var n: c_int = 0;
    for (rest) |c| {
        if (!std.ascii.isDigit(c)) return null;
        n = n * 10 + (c - '0');
    }
    return if (negative) -n else n;
}

fn dayOf(wday: c_int) Day {
    const days = [_]Day{ .sun, .mon, .tue, .wed, .thu, .fri, .sat };
    return days[@intCast(@mod(wday, 7))];
}

const At = struct { at: i64, day: Day };

/// The local date of `now`, `back` days before, at h:m: its time (ms) and day of the week. mktime puts a time that a
/// change of the clock skips into the hour after.
fn localAt(now: i64, back: c_int, h: c_int, m: c_int) ?At {
    var secs: i64 = @divFloor(now, 1000);
    var tm = std.mem.zeroes(Tm);
    if (localtime_r(&secs, &tm) == null) return null;
    tm.mday -= back;
    tm.hour = h;
    tm.min = m;
    tm.sec = 0;
    tm.isdst = -1;
    const t = mktime(&tm);
    if (t == -1) return null;
    return .{ .at = t * 1000, .day = dayOf(tm.wday) };
}

fn contains(days: []const Day, d: Day) bool {
    for (days) |x| if (x == d) return true;
    return false;
}

/// The last time at `at` ("HH:MM") not after `now`, on one of `days` (any day when none): within the last 8 days, so
/// that a time missed while gasho-daemon was stopped is run once.
pub fn latest(at: []const u8, days: ?[]const Day, now: i64) ?i64 {
    const c = clockOf(at) orelse return null;
    var back: c_int = 0;
    while (back < 8) : (back += 1) {
        const x = localAt(now, back, c.h, c.m) orelse continue;
        if (x.at <= now and (days == null or contains(days.?, x.day))) return x.at;
    }
    return null;
}

/// The local midnight that began the day of `now`: the day the limit of sessions counts.
pub fn midnight(now: i64) i64 {
    return if (localAt(now, 0, 0, 0)) |x| x.at else now - @mod(now, 86_400_000);
}
