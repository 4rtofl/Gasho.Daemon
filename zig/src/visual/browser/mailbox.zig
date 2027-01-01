// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! An unbounded queue of one consumer, with a wait that may end at a time (tokio's unbounded channel with a sleep
//! beside it). Any task may put; only one gets.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;

pub fn Mailbox(comptime T: type) type {
    return struct {
        const Self = @This();

        mutex: Io.Mutex = .init,
        items: std.ArrayList(T) = .empty,
        /// The first of `items` not taken yet.
        head: usize = 0,
        more: Io.Event = .unset,
        closed: bool = false,

        /// False when it is closed (or there is no memory): `item` is still the caller's.
        pub fn put(m: *Self, io: Io, gpa: Allocator, item: T) bool {
            {
                m.mutex.lockUncancelable(io);
                defer m.mutex.unlock(io);
                if (m.closed) return false;
                m.items.append(gpa, item) catch return false;
            }
            m.more.set(io);
            return true;
        }

        /// The first that waits, without waiting.
        pub fn tryGet(m: *Self, io: Io) ?T {
            m.mutex.lockUncancelable(io);
            defer m.mutex.unlock(io);
            return m.takeLocked();
        }

        fn takeLocked(m: *Self) ?T {
            if (m.head == m.items.items.len) return null;
            const item = m.items.items[m.head];
            m.head += 1;
            if (m.head == m.items.items.len) {
                m.items.clearRetainingCapacity();
                m.head = 0;
            } else if (m.head > 64 and m.head * 2 > m.items.items.len) {
                const left = m.items.items.len - m.head;
                @memmove(m.items.items[0..left], m.items.items[m.head..]);
                m.items.items.len = left;
                m.head = 0;
            }
            return item;
        }

        /// The first that comes by `deadline` (awake clock), waiting for it. Null: none came by then, or the queue is
        /// closed and empty.
        pub fn get(m: *Self, io: Io, deadline: ?Io.Timestamp) Io.Cancelable!?T {
            while (true) {
                {
                    m.mutex.lockUncancelable(io);
                    defer m.mutex.unlock(io);
                    if (m.takeLocked()) |item| return item;
                    if (m.closed) return null;
                    // Only this one waits, so the event is not reset under anybody.
                    m.more.reset();
                }
                if (deadline) |at| {
                    const now = Io.Clock.awake.now(io);
                    const left = now.durationTo(at);
                    if (left.nanoseconds <= 0) return null;
                    m.more.waitTimeout(io, .{ .duration = .{ .raw = left, .clock = .awake } }) catch |e| switch (e) {
                        error.Canceled => return error.Canceled,
                        error.Timeout => {},
                    };
                } else try m.more.wait(io);
            }
        }

        /// Nothing more is taken in; what waits can still be got.
        pub fn close(m: *Self, io: Io) void {
            {
                m.mutex.lockUncancelable(io);
                defer m.mutex.unlock(io);
                m.closed = true;
            }
            m.more.set(io);
        }

        /// Frees the list. What is still in it is the caller's to free first (tryGet).
        pub fn deinit(m: *Self, gpa: Allocator) void {
            m.items.deinit(gpa);
        }
    };
}
