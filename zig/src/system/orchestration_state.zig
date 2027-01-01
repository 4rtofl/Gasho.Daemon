// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What gasho-daemon keeps for the orchestration tools (the daemon's fields of daemon/orchestration/), and what its
//! parts share.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const Central = @import("../session/state.zig").Central;
const Launched = @import("../session/launched.zig").Launched;
const protocol = @import("../proto/protocol.zig");
const profiles = @import("orchestration_profiles.zig");
const Known = @import("orchestration_known.zig").Known;
const Reroutes = @import("orchestration_reroute.zig").Reroutes;
const Handoffs = @import("orchestration_handoff.zig").Handoffs;
const Subtasks = @import("orchestration_delegate.zig").Subtasks;

pub const Orchestration = struct {
    d: *Daemon,
    gpa: Allocator,
    io: Io,
    subtasks: Subtasks,
    limits: Known,
    reroutes: Reroutes,
    handoffs: Handoffs,

    pub fn create(gpa: Allocator, io: Io, d: *Daemon, state_dir: []const u8) !*Orchestration {
        const o = try gpa.create(Orchestration);
        errdefer gpa.destroy(o);
        o.* = .{
            .d = d,
            .gpa = gpa,
            .io = io,
            .subtasks = .{ .gpa = gpa, .io = io },
            .limits = .{ .gpa = gpa, .io = io },
            .reroutes = try Reroutes.init(gpa, io, state_dir),
            .handoffs = try Handoffs.init(gpa, io, state_dir),
        };
        return o;
    }

    pub fn destroy(o: *Orchestration) void {
        o.subtasks.deinit();
        o.limits.deinit();
        o.reroutes.deinit();
        o.handoffs.deinit();
        o.gpa.destroy(o);
    }

    pub fn central(o: *Orchestration) *Central {
        return o.d.session.central.?;
    }

    pub fn launched(o: *Orchestration) *Launched {
        return o.d.session.launched.?;
    }
};

pub fn of(d: *Daemon) ?*Orchestration {
    return d.system.orchestration.o;
}

/// The sessions Gasho shows, as it shows them now (plugin_sessions).
pub fn sessionsNow(d: *Daemon, a: Allocator) ![]protocol.SessionInfo {
    const c = d.session.central orelse return &.{};
    var list: std.ArrayList(protocol.SessionInfo) = .empty;
    for (try c.trackedIds(a)) |id| {
        if (try c.info(a, id)) |i| try list.append(a, i);
    }
    return c.viewOf(a, list.items);
}

/// The session `id` as it is shown now.
pub fn infoOf(d: *Daemon, a: Allocator, id: []const u8) !?protocol.SessionInfo {
    for (try sessionsNow(d, a)) |i| if (std.mem.eql(u8, i.session_id, id)) return i;
    return null;
}

/// What the orchestration tools go by now: what the person changed (orchestration.settings, as long as the Gasho server
/// does not connect again), over what Gasho has. In `a`.
pub fn guide(d: *Daemon, a: Allocator) Allocator.Error!profiles.Guide {
    var settings: protocol.OrchestrationSettings = .{};
    var told: ?json.Value = null;
    {
        d.mutex.lockUncancelable(d.io);
        defer d.mutex.unlock(d.io);
        if (d.pushedLocked(.orchestration_settings)) |m| {
            told = try copy(a, try m.@"orchestration.settings".settings.toJson(a));
        }
    }
    if (told) |v| settings = protocol.OrchestrationSettings.parse(a, v) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Invalid => settings,
    };
    return profiles.Guide.init(a, settings);
}

/// `v` with its texts copied into `a`.
pub fn copy(a: Allocator, v: json.Value) Allocator.Error!json.Value {
    const text = try json.stringifyAlloc(a, v);
    return json.parse(a, text) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Syntax => unreachable,
    };
}

/// A copy of `x`, of the protocol, in `a`.
pub fn clone(comptime T: type, a: Allocator, x: T) Allocator.Error!T {
    const v = try copy(a, try x.toJson(a));
    return T.parse(a, v) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Invalid => unreachable,
    };
}

/// What a task that goes on when it is no longer waited for gives: the one that waits and the task hold it, and the
/// last of them frees it. `T` lives in `arena`.
pub fn Detached(comptime T: type) type {
    return struct {
        gpa: Allocator,
        io: Io,
        arena: std.heap.ArenaAllocator,
        done: Io.Event = .unset,
        result: ?T = null,
        refs: std.atomic.Value(u8) = .init(2),

        const Self = @This();

        pub fn create(gpa: Allocator, io: Io) !*Self {
            const s = try gpa.create(Self);
            s.* = .{ .gpa = gpa, .io = io, .arena = .init(gpa) };
            return s;
        }

        /// The task's last use of it.
        pub fn finish(s: *Self, result: T) void {
            s.result = result;
            s.done.set(s.io);
            s.release();
        }

        /// The result, when it is there by `until` (Io.Clock.awake).
        pub fn wait(s: *Self, until: Io.Clock.Timestamp) Io.Cancelable!?T {
            s.done.waitTimeout(s.io, .{ .deadline = until }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => return null,
            };
            return s.result;
        }

        pub fn release(s: *Self) void {
            if (s.refs.fetchSub(1, .acq_rel) != 1) return;
            const gpa = s.gpa;
            s.arena.deinit();
            gpa.destroy(s);
        }
    };
}

/// `ms` from now, for Detached.wait.
pub fn deadline(io: Io, ms: i64) Io.Clock.Timestamp {
    return Io.Clock.Timestamp.now(io, .awake).addDuration(.{ .raw = .fromMilliseconds(ms), .clock = .awake });
}
