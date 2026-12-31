// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A lock and a condition of pthread's, and threads of a small stack: the host has no std.Io of its own, so that it
//! keeps no thread it does not need.

const std = @import("std");
const builtin = @import("builtin");

pub const Mutex = struct {
    raw: std.c.pthread_mutex_t = .{},

    pub fn lock(m: *Mutex) void {
        _ = std.c.pthread_mutex_lock(&m.raw);
    }

    pub fn unlock(m: *Mutex) void {
        _ = std.c.pthread_mutex_unlock(&m.raw);
    }
};

pub const Cond = struct {
    raw: std.c.pthread_cond_t = .{},

    pub fn wait(c: *Cond, m: *Mutex) void {
        _ = std.c.pthread_cond_wait(&c.raw, &m.raw);
    }

    /// Waits until told or until `deadline` (nowNs); false when the time is up.
    pub fn waitUntil(c: *Cond, m: *Mutex, deadline: i64) bool {
        const left = deadline - nowNs();
        if (left <= 0) return false;
        // The clock of the condition is the realtime one, which may be set: waited in pieces.
        var ts: std.c.timespec = undefined;
        _ = std.c.clock_gettime(.REALTIME, &ts);
        const piece = @min(left, 100 * std.time.ns_per_ms);
        const total = @as(i64, ts.nsec) + piece;
        ts.sec += @intCast(@divFloor(total, std.time.ns_per_s));
        ts.nsec = @intCast(@mod(total, std.time.ns_per_s));
        _ = std.c.pthread_cond_timedwait(&c.raw, &m.raw, &ts);
        return true;
    }

    pub fn broadcast(c: *Cond) void {
        _ = std.c.pthread_cond_broadcast(&c.raw);
    }

    pub fn signal(c: *Cond) void {
        _ = std.c.pthread_cond_signal(&c.raw);
    }
};

/// Nanoseconds of the monotonic clock.
pub fn nowNs() i64 {
    var ts: std.c.timespec = undefined;
    _ = std.c.clock_gettime(.MONOTONIC, &ts);
    return @as(i64, ts.sec) * std.time.ns_per_s + ts.nsec;
}

pub fn sleepMs(ms: u64) void {
    var ts: std.c.timespec = .{ .sec = @intCast(ms / 1000), .nsec = @intCast((ms % 1000) * std.time.ns_per_ms) };
    while (std.c.nanosleep(&ts, &ts) != 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) {}
}

/// Starts `f(args)` on a thread of its own that nothing joins.
pub fn spawn(comptime f: anytype, args: std.meta.ArgsTuple(@TypeOf(f))) std.Thread.SpawnError!void {
    const thread = try std.Thread.spawn(.{ .stack_size = 512 * 1024 }, f, args);
    thread.detach();
}
