// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Time and tasks.
//!
//!     // tokio::time::timeout: func runs on another task; over the time it is canceled, and error.Timeout.
//!     const v = try task.withTimeout(io, .fromSeconds(5), func, .{ a, b });
//!
//!     var group: std.Io.Group = .init;          // defer group.cancel(io);
//!     // daemon.rs `every`: first after one period, then each period, without waiting for the last run.
//!     try task.every(io, &group, .fromSeconds(60), func, .{d});
//!     // Once, after a delay (tokio::spawn with a sleep first).
//!     try task.after(io, &group, .fromSeconds(1), func, .{d});
//!
//! A `func` of `every` and `after` returns void or an error union of void; an error other than Canceled is logged. To
//! sleep: `try io.sleep(.fromMilliseconds(50), .awake)`.

const std = @import("std");
const Io = std.Io;
const log = @import("log.zig");

fn Return(comptime func: anytype) type {
    return @typeInfo(@TypeOf(func)).@"fn".return_type.?;
}

fn Payload(comptime R: type) type {
    return switch (@typeInfo(R)) {
        .error_union => |u| u.payload,
        else => R,
    };
}

fn Errors(comptime R: type) type {
    const own = error{ Timeout, Canceled, ConcurrencyUnavailable };
    return switch (@typeInfo(R)) {
        .error_union => |u| u.error_set || own,
        else => own,
    };
}

/// What `func(args)` gives, when it ends within `duration`. A caller that is canceled cancels it too. A result that
/// `func` had while being canceled is kept (only an error is replaced by Timeout).
pub fn withTimeout(
    io: Io,
    duration: Io.Duration,
    comptime func: anytype,
    args: std.meta.ArgsTuple(@TypeOf(func)),
) Errors(Return(func))!Payload(Return(func)) {
    const R = Return(func);
    const U = union(enum) { work: R, time: Io.Cancelable!void };
    var buffer: [2]U = undefined;
    var select: Io.Select(U) = .init(io, &buffer);
    defer select.cancelDiscard();
    try select.concurrent(.work, func, args);
    try select.concurrent(.time, Io.sleep, .{ io, duration, .awake });
    switch (try select.await()) {
        .work => |r| return r,
        .time => {
            while (select.cancel()) |other| switch (other) {
                .work => |r| if (@typeInfo(R) == .error_union) {
                    return r catch return error.Timeout;
                } else return r,
                .time => {},
            };
            return error.Timeout;
        },
    }
}

/// `func` as a task of a group: its errors are logged.
fn Job(comptime func: anytype) type {
    return struct {
        fn call(args: std.meta.ArgsTuple(@TypeOf(func))) Io.Cancelable!void {
            if (@typeInfo(Return(func)) == .error_union) {
                @call(.auto, func, args) catch |e| {
                    // Widened, so that Canceled can be asked of any error set.
                    const any: anyerror = e;
                    if (any == error.Canceled) return error.Canceled;
                    log.log("a task failed: {t}", .{any});
                };
            } else {
                @call(.auto, func, args);
            }
        }
    };
}

/// Runs `func(args)` every `period`, the first time after one, each run a task of its own in `group` (a long one does
/// not delay the next). A tick that is late moves the ones after it (MissedTickBehavior::Delay).
pub fn every(
    io: Io,
    group: *Io.Group,
    period: Io.Duration,
    comptime func: anytype,
    args: std.meta.ArgsTuple(@TypeOf(func)),
) Io.ConcurrentError!void {
    const Args = std.meta.ArgsTuple(@TypeOf(func));
    const Loop = struct {
        fn run(lio: Io, g: *Io.Group, p: Io.Duration, a: Args) Io.Cancelable!void {
            var next = Io.Clock.awake.now(lio).addDuration(p);
            while (true) {
                const now = Io.Clock.awake.now(lio);
                const left = now.durationTo(next);
                if (left.nanoseconds > 0) {
                    try lio.sleep(left, .awake);
                } else {
                    try lio.checkCancel();
                }
                const woke = Io.Clock.awake.now(lio);
                g.concurrent(lio, Job(func).call, .{a}) catch |e| log.log("a task could not start: {t}", .{e});
                // tokio's Delay: more than 5 ms late counts from now.
                const late = next.durationTo(woke).nanoseconds > 5 * std.time.ns_per_ms;
                next = (if (late) woke else next).addDuration(p);
            }
        }
    };
    try group.concurrent(io, Loop.run, .{ io, group, period, args });
}

/// Runs `func(args)` once, after `delay`, as a task in `group`.
pub fn after(
    io: Io,
    group: *Io.Group,
    delay: Io.Duration,
    comptime func: anytype,
    args: std.meta.ArgsTuple(@TypeOf(func)),
) Io.ConcurrentError!void {
    const Args = std.meta.ArgsTuple(@TypeOf(func));
    const Later = struct {
        fn run(lio: Io, d: Io.Duration, a: Args) Io.Cancelable!void {
            try lio.sleep(d, .awake);
            try Job(func).call(a);
        }
    };
    try group.concurrent(io, Later.run, .{ io, delay, args });
}

const testing = std.testing;

fn give(io: Io, ms: i64) Io.Cancelable!u32 {
    try io.sleep(.fromMilliseconds(ms), .awake);
    return 7;
}

fn fails() error{Nope}!void {
    return error.Nope;
}

test "withTimeout" {
    const io = testing.io;
    try testing.expectEqual(@as(u32, 7), try withTimeout(io, .fromSeconds(10), give, .{ io, 1 }));
    const start = Io.Clock.awake.now(io);
    try testing.expectError(error.Timeout, withTimeout(io, .fromMilliseconds(30), give, .{ io, 30_000 }));
    try testing.expect(start.untilNow(io, .awake).toSeconds() < 10);
    try testing.expectError(error.Nope, withTimeout(io, .fromSeconds(10), fails, .{}));
}

fn count(io: Io, runs: *std.atomic.Value(u32), ms: i64) !void {
    _ = runs.fetchAdd(1, .monotonic);
    try io.sleep(.fromMilliseconds(ms), .awake);
}

test "every does not wait for the last run, and after runs once" {
    const io = testing.io;
    var group: Io.Group = .init;
    var runs: std.atomic.Value(u32) = .init(0);
    var once: std.atomic.Value(u32) = .init(0);
    try every(io, &group, .fromMilliseconds(20), count, .{ io, &runs, 60_000 });
    try after(io, &group, .fromMilliseconds(10), count, .{ io, &once, 0 });
    try testing.expectEqual(@as(u32, 0), runs.load(.monotonic));
    var tries: usize = 0;
    while (runs.load(.monotonic) < 3 and tries < 500) : (tries += 1) try io.sleep(.fromMilliseconds(10), .awake);
    group.cancel(io);
    try testing.expect(runs.load(.monotonic) >= 3);
    try testing.expectEqual(@as(u32, 1), once.load(.monotonic));
}
