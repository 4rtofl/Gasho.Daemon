// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A line of gasho-plugin-host's log, on stderr. Callable from any thread.

const std = @import("std");

/// The tests collect what is said instead of writing it.
pub var captured: ?*std.ArrayList([]u8) = null;
var lock: std.atomic.Mutex = .unlocked;

pub fn say(comptime fmt: []const u8, args: anytype) void {
    var buf: [8192]u8 = undefined;
    var w: std.Io.Writer = .fixed(&buf);
    w.writeAll("gasho-plugin-host: ") catch {};
    // A line too long for the buffer is cut.
    w.print(fmt, args) catch {};
    var text = w.buffered();
    while (!lock.tryLock()) std.atomic.spinLoopHint();
    defer lock.unlock();
    if (@import("builtin").is_test) {
        if (captured) |list| {
            const gpa = std.heap.page_allocator;
            list.append(gpa, gpa.dupe(u8, text) catch return) catch return;
        }
        return;
    }
    if (text.len == buf.len) text.len -= 1;
    buf[text.len] = '\n';
    var rest: []const u8 = buf[0 .. text.len + 1];
    while (rest.len > 0) {
        const n = std.c.write(2, rest.ptr, rest.len);
        if (n <= 0) return;
        rest = rest[@intCast(n)..];
    }
}
