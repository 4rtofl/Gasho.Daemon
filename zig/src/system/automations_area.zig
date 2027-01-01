// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 自動処理と Reactions の部の口（daemon/automations.rs・daemon/reactions.rs）。

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");

pub const State = struct {};

pub fn init(d: *Daemon) !void {
    _ = d;
}

pub fn start(d: *Daemon) !void {
    _ = d;
}

pub fn stop(d: *Daemon) void {
    _ = d;
}

pub fn deinit(d: *Daemon) void {
    _ = d;
}

pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = d;
    _ = arena;
    _ = c;
}

pub fn onReady(d: *Daemon) void {
    _ = d;
}

pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    _ = d;
    switch (in.msg) {
        inline .@"automation.set",
        .@"automation.runs",
        .@"automation.create",
        .@"automation.edit",
        .@"automation.remove",
        .@"automation.run",
        .@"automation.chat",
        => |_, tag| @panic("unported: hub message " ++ @tagName(tag)),
        else => return false,
    }
}

pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    _ = d;
    _ = arena;
    _ = req;
    if (std.mem.startsWith(u8, op, "automation.")) @panic("unported: control automation.*");
    return null;
}
