// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 2 画面・ブラウザー・図・MCP・G2RUSL・画面操作。手本の Rust: screen.rs, browser*.rs, g2*.rs, visuals*.rs, mcp.rs, senju*.rs, daemon/screen.rs, daemon/browser.rs。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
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
        inline .@"screen.result",
        .senju,
        .@"screen.grant",
        .@"screen.revoke",
        .@"browser.open",
        .@"browser.close",
        .@"browser.show",
        .@"browser.resize",
        .@"browser.tab.add",
        .@"browser.tab.close",
        .@"browser.tab.select",
        .@"browser.navigate",
        .@"browser.history",
        .@"browser.input",
        .@"browser.frame.ack",
        .@"browser.element.get",
        .@"browser.element.reveal",
        .@"browser.marks.set",
        .@"browser.console.get",
        .@"browser.selection.get",
        .@"browser.select.choose",
        .@"browser.ports.get",
        .@"browser.data.clear",
        .@"browser.control",
        .@"browser.install",
        .@"browser.refused",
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
    if (std.mem.eql(u8, op, "screen.call")) @panic("unported: control screen.call");
    if (std.mem.eql(u8, op, "orchestration.call")) @panic("unported: control orchestration.call");
    return null;
}
