// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! オーケストレーションの部の口（daemon/orchestration.rs・daemon/orchestration/）。

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const profiles = @import("orchestration_profiles.zig");
const state = @import("orchestration_state.zig");
const call = @import("orchestration_call.zig");
const handoff = @import("orchestration_handoff.zig");

pub const State = struct {
    o: ?*state.Orchestration = null,
};

pub fn init(d: *Daemon) !void {
    d.system.orchestration.o = try state.Orchestration.create(d.gpa, d.io, d, d.cfg.state_dir);
}

pub fn start(d: *Daemon) !void {
    _ = d;
}

pub fn stop(d: *Daemon) void {
    _ = d;
}

pub fn deinit(d: *Daemon) void {
    if (d.system.orchestration.o) |o| o.destroy();
    d.system.orchestration.o = null;
}

pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = d;
    c.can_launch_orchestration = true;
    c.orchestration_defaults = try profiles.defaults(arena);
}

pub fn onReady(d: *Daemon) void {
    _ = d;
}

pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"session.handoff" => {},
        else => return false,
    }
    d.tasks.concurrent(d.io, answerHandoff, .{ d, in }) catch |e| {
        log("a task failed: {t}", .{e});
        in.deinit();
    };
    return true;
}

/// Answers session.handoff. Takes `in`.
fn answerHandoff(d: *Daemon, in: *hub.Incoming) Io.Cancelable!void {
    defer in.deinit();
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const x = in.msg.@"session.handoff";
    const result = handoff.answerHandoff(d, arena.allocator(), x.session_id, x.handoff, x.to) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("a task failed: {t}", .{e}),
    };
    d.hub.send(.{ .@"command.result" = .{ .request_id = x.request_id, .result = result } });
}

pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    if (!std.mem.eql(u8, op, "orchestration.call")) return null;
    return call.orchestrationCall(d, arena, req) catch |e| {
        log("a task failed: {t}", .{e});
        return null;
    };
}
