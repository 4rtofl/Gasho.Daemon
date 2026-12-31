// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! セッションの中心。手本の Rust: daemon/ の大部分, launch.rs, transcript.rs, asleep*, tokens.rs ほか。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const hooks = @import("../core/hooks.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {};

pub fn init(d: *Daemon) !void {
    _ = d;
}

/// Starts its background tasks (into d.tasks) before the Hub connects.
pub fn start(d: *Daemon) !void {
    _ = d;
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    _ = d;
}

pub fn deinit(d: *Daemon) void {
    _ = d;
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = d;
    _ = arena;
    _ = c;
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    _ = d;
}

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    _ = d;
    switch (in.msg) {
        inline .@"transcript.get",
        .@"usage.get",
        .@"session.skills",
        .@"session.launch",
        .@"session.handoff",
        .@"session.input",
        .@"session.cancelInput",
        .@"session.rename",
        .@"session.pin",
        .@"session.end",
        .@"session.remove",
        .@"session.interrupt",
        .@"session.stopTask",
        .@"permission.answer",
        .@"session.fork",
        .@"session.history",
        .@"session.resume",
        .@"session.switchAccount",
        .@"session.wake",
        .@"schedule.create",
        .@"schedule.edit",
        .@"schedule.cancel",
        .@"terminal.open",
        .@"terminal.input",
        .@"terminal.resize",
        .@"terminal.close",
        .@"terminal.end",
        .@"terminal.redraw",
        => |_, tag| @panic("unported: hub message " ++ @tagName(tag)),
        else => return false,
    }
}

/// A request of the control socket (`gasho-daemon <command>`), after control.zig has read it. Null: not this
/// area's op. The answer is in `arena`.
pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    _ = d;
    _ = arena;
    _ = req;
    for ([_][]const u8{ "session.launch", "session.fork", "session.input", "session.rename", "session.wait", "session.answer", "session.list", "session.remove", "worktree.name", "schedule.create", "schedule.list", "schedule.cancel" }) |known| if (std.mem.eql(u8, op, known)) @panic("unported: control " ++ "session");
    return null;
}

/// What the hook server passes on (daemon.rs's start_hooks). Called from the connection's task. The answer of a held
/// request, or null.
pub fn onHook(d: *Daemon, arena: Allocator, received: hooks.Received) ?hooks.Hold {
    _ = d;
    _ = arena;
    log("unported: a {t} of a session was not taken", .{received});
    return null;
}
