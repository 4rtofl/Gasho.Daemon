// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The commands the daemon parts of plugin API 2 run (wasm_plugins/commands.rs), each in a process group of its own.
//! One that is stopped (by its plugin, by its time, or with its part) gets SIGTERM, and SIGKILL when something of its
//! group is still there KILL_AFTER later. gasho-daemon does not end before that (`endAll`): what ignores SIGTERM would
//! go on without it. What a command leaves behind when it ends by itself stays. Whoever runs a command waits for it
//! (a child that is not reaped keeps its group).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const proc = @import("../../base/proc.zig");

const KILL_AFTER_MS = 5000;
/// What a command stopped by `endAll` has after SIGTERM, at least.
const LAST_MS = 1000;
/// How often a group that was stopped is looked at.
const POLL: Io.Duration = .fromMilliseconds(20);

/// The error of a command started once gasho-daemon ends (error.Stopped), as the person is told it.
pub const STOPPED = "プラグインが止まりました。";

const Entry = struct {
    pgid: proc.Pid,
    /// SIGTERM was sent: it is followed until nothing of it is left.
    stopping: bool,
};

/// The commands of all the parts.
pub const Commands = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    /// gasho-daemon ends: nothing more starts.
    closed: bool = false,
    serial: u64 = 0,
    /// The commands that run, and those stopped of which something is left.
    groups: std.AutoHashMapUnmanaged(u64, Entry) = .empty,
    following: Io.Group = .init,

    pub fn init(gpa: Allocator, io: Io) Commands {
        return .{ .gpa = gpa, .io = io };
    }

    pub fn deinit(c: *Commands) void {
        c.following.cancel(c.io);
        c.groups.deinit(c.gpa);
    }

    pub const Spawned = struct { child: proc.Child, group: Group };

    /// Starts `options` in a process group of its own.
    pub fn spawn(c: *Commands, arena: Allocator, options: proc.SpawnOptions) !Spawned {
        // Held while it starts: `endAll` finds it, or it does not start.
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        if (c.closed) return error.Stopped;
        try c.groups.ensureUnusedCapacity(c.gpa, 1);
        var own = options;
        own.own_group = true;
        const child = try proc.spawn(arena, c.io, own);
        c.serial += 1;
        c.groups.putAssumeCapacity(c.serial, .{ .pgid = child.pid, .stopping = false });
        return .{ .child = child, .group = .{ .id = c.serial, .pgid = child.pid, .all = c } };
    }

    fn stop(c: *Commands, id: u64, pgid: proc.Pid) void {
        {
            c.mutex.lockUncancelable(c.io);
            defer c.mutex.unlock(c.io);
            const got = c.groups.getOrPut(c.gpa, id) catch {
                proc.killGroup(pgid, .KILL);
                return;
            };
            const was = got.found_existing and got.value_ptr.stopping;
            got.value_ptr.* = .{ .pgid = pgid, .stopping = true };
            if (was) return;
            proc.killGroup(pgid, .TERM);
        }
        c.following.concurrent(c.io, follow, .{ c, id, pgid }) catch {
            // Nothing can follow it: it must not be left.
            proc.killGroup(pgid, .KILL);
            c.remove(id);
        };
    }

    fn follow(c: *Commands, id: u64, pgid: proc.Pid) Io.Cancelable!void {
        const start = Io.Clock.awake.now(c.io);
        while (proc.groupAlive(pgid)) {
            if (start.untilNow(c.io, .awake).toMilliseconds() >= KILL_AFTER_MS) {
                proc.killGroup(pgid, .KILL);
                break;
            }
            try c.io.sleep(POLL, .awake);
        }
        c.remove(id);
    }

    fn remove(c: *Commands, id: u64) void {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        _ = c.groups.remove(id);
    }

    /// Stops every command, and waits until nothing is left of those stopped, now or before; what is left after
    /// `within_ms` (LAST from now at least) gets SIGKILL. None starts after.
    pub fn endAll(c: *Commands, within_ms: i64) void {
        const limit = @max(within_ms, LAST_MS);
        const start = Io.Clock.awake.now(c.io);
        {
            c.mutex.lockUncancelable(c.io);
            defer c.mutex.unlock(c.io);
            c.closed = true;
            var it = c.groups.valueIterator();
            while (it.next()) |e| if (!e.stopping) {
                e.stopping = true;
                proc.killGroup(e.pgid, .TERM);
            };
        }
        const protection = c.io.swapCancelProtection(.blocked);
        defer _ = c.io.swapCancelProtection(protection);
        while (true) {
            {
                c.mutex.lockUncancelable(c.io);
                defer c.mutex.unlock(c.io);
                var left = false;
                var it = c.groups.valueIterator();
                while (it.next()) |e| {
                    if (proc.groupAlive(e.pgid)) left = true;
                }
                if (!left) return c.groups.clearRetainingCapacity();
                if (start.untilNow(c.io, .awake).toMilliseconds() >= limit) {
                    var rest = c.groups.valueIterator();
                    while (rest.next()) |e| proc.killGroup(e.pgid, .KILL);
                    return c.groups.clearRetainingCapacity();
                }
            }
            c.io.sleep(POLL, .awake) catch unreachable;
        }
    }

    fn running(c: *Commands, id: u64) bool {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        const e = c.groups.get(id) orelse return false;
        return !e.stopping;
    }
};

/// A command that runs. `deinit` before it has ended stops it.
pub const Group = struct {
    id: u64,
    pgid: proc.Pid,
    all: *Commands,

    /// SIGTERM to the group, then SIGKILL after KILL_AFTER to what is left of it.
    pub fn stop(g: Group) void {
        g.all.stop(g.id, g.pgid);
    }

    /// The command itself has ended. Unless it was stopped, what is left of its group is let be.
    pub fn ended(g: Group) void {
        const c = g.all;
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        if (c.groups.get(g.id)) |e| {
            if (!e.stopping) _ = c.groups.remove(g.id);
        }
    }

    pub fn deinit(g: Group) void {
        if (g.all.running(g.id)) g.stop();
    }
};

const testing = std.testing;

test "a command is stopped with its group and none starts after the end" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var c: Commands = .init(testing.allocator, testing.io);
    defer c.deinit();
    var one = try c.spawn(arena, .{ .argv = &.{ "/bin/sh", "-c", "sleep 30" }, .stdin = .ignore, .stdout = .ignore, .stderr = .ignore });
    defer one.child.deinit(testing.io);
    one.group.deinit();
    _ = try one.child.wait(testing.io);
    var two = try c.spawn(arena, .{ .argv = &.{ "/bin/sh", "-c", "sleep 30" }, .stdin = .ignore, .stdout = .ignore, .stderr = .ignore });
    defer two.child.deinit(testing.io);
    c.endAll(0);
    _ = try two.child.wait(testing.io);
    two.group.ended();
    try testing.expectError(error.Stopped, c.spawn(arena, .{ .argv = &.{"/bin/true"} }));
}
