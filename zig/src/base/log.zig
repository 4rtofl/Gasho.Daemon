// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The daemon's log line on stdout (util.ts's `log`, util.rs's print_log). A line that cannot be written (the log is on
//! a full disk) is dropped. Callable from any thread; it takes no Io.

const std = @import("std");
const util = @import("util.zig");

/// Every line logged so far, kept by the tests only, for those that check something is (never) logged.
pub var captured: std.ArrayList([]u8) = .empty;
var capture_lock: std.atomic.Mutex = .unlocked;

pub fn log(comptime fmt: []const u8, args: anytype) void {
    var buf: [4096]u8 = undefined;
    var w: std.Io.Writer = .fixed(&buf);
    // A line too long for the buffer is cut.
    w.print(fmt, args) catch {};
    line(w.buffered());
}

pub fn line(text: []const u8) void {
    if (@import("builtin").is_test) {
        while (!capture_lock.tryLock()) std.atomic.spinLoopHint();
        defer capture_lock.unlock();
        const gpa = std.heap.page_allocator;
        const copy = gpa.dupe(u8, text) catch return;
        captured.append(gpa, copy) catch return;
        return;
    }
    var buf: [4096 + 64]u8 = undefined;
    var w: std.Io.Writer = .fixed(&buf);
    var t: [32]u8 = undefined;
    w.print("{s} [gasho-daemon] {s}\n", .{ util.isoTime(&t, util.nowMs()), text }) catch {};
    var rest = w.buffered();
    while (rest.len > 0) {
        const n = std.c.write(1, rest.ptr, rest.len);
        if (n <= 0) return;
        rest = rest[@intCast(n)..];
    }
}
