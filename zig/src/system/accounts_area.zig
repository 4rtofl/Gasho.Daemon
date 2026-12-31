// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! アカウントの部の口（daemon/accounts.rs）。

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
        inline .@"account.login.start",
        .@"account.login.code",
        .@"account.login.cancel",
        .@"account.logout",
        .@"account.default.set",
        .@"account.api.add",
        => |_, tag| @panic("unported: hub message " ++ @tagName(tag)),
        else => return false,
    }
}

pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    _ = d;
    _ = arena;
    _ = req;
    if (std.mem.startsWith(u8, op, "account.")) @panic("unported: control account.*");
    return null;
}
