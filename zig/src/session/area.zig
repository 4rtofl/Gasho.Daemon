// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! セッションの中心。手本の Rust: daemon/ の大部分, launch.rs, transcript.rs, asleep*, tokens.rs ほか。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const hooks = @import("../core/hooks.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const util = @import("../base/util.zig");
const terminal = @import("terminal.zig");
const terminal_env = @import("terminal_env.zig");
const shells_mod = @import("shells.zig");
const state_mod = @import("state.zig");
const reads = @import("reads.zig");
const write_side = @import("write_side.zig");

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {
    /// The shells of the sessions' folders (terminal.open).
    shells: ?*shells_mod.Shells = null,
    /// The sessions tracked, their conversations and states.
    central: ?*state_mod.Central = null,
};

pub fn init(d: *Daemon) !void {
    d.session.central = try state_mod.Central.create(d);
    d.repo.sessions = @import("repo_side.zig").of(d.session.central.?);
    const a = d.arena.allocator();
    const self = std.process.executablePathAlloc(d.io, a) catch "gasho-daemon";
    d.session.shells = try shells_mod.Shells.create(
        d.gpa,
        d.io,
        try std.fs.path.join(a, &.{ d.cfg.state_dir, "shells" }),
        try terminal_env.ownCleanEnv(a),
        try terminal.nativeHost(a, self),
        true,
        .{ .context = d, .call = sendToHub },
        .{ .context = d, .call = hubPending },
    );
}

fn sendToHub(ctx: *anyopaque, m: protocol.DaemonToHub) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    d.hub.send(m);
}

fn hubPending(ctx: *anyopaque) usize {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    return d.hub.pending.load(.seq_cst);
}

fn openTask(d: *Daemon, o: shells_mod.Opening, in: *hub.Incoming) Io.Cancelable!void {
    defer in.deinit();
    const m = in.msg.@"terminal.open";
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    // plugin_session of daemon.rs: the folder of the session, null when there is no such session.
    const cwd = cwd: {
        const c = d.session.central orelse break :cwd null;
        const info = c.trackedSession(arena.allocator(), m.session_id) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => break :cwd null,
        };
        break :cwd if (info) |i| i.cwd else null;
    };
    d.session.shells.?.openBegun(o, cwd, m.cols, m.rows) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
}

fn endTask(d: *Daemon, in: *hub.Incoming) Io.Cancelable!void {
    defer in.deinit();
    d.session.shells.?.end(in.msg.@"terminal.end".terminal) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
}

/// terminal.* of the Gasho server's. Takes `in`.
fn onTerminal(d: *Daemon, in: *hub.Incoming) !void {
    const shells = d.session.shells.?;
    switch (in.msg) {
        .@"terminal.open" => |m| {
            const o = try shells.begin(m.terminal);
            try d.tasks.concurrent(d.io, openTask, .{ d, o, in });
            return;
        },
        .@"terminal.end" => {
            try d.tasks.concurrent(d.io, endTask, .{ d, in });
            return;
        },
        .@"terminal.input" => |m| try shells.input(m.terminal, m.data),
        .@"terminal.resize" => |m| try shells.resize(m.terminal, m.cols, m.rows),
        .@"terminal.close" => |m| shells.close(m.terminal),
        .@"terminal.redraw" => |m| shells.redraw(m.terminal),
        else => unreachable,
    }
    in.deinit();
}

/// Starts its background tasks (into d.tasks) before the Hub connects.
pub fn start(d: *Daemon) !void {
    if (d.session.central) |c| try c.start();
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    if (d.session.shells) |s| s.closeAll();
    if (d.session.central) |c| c.stop();
}

pub fn deinit(d: *Daemon) void {
    if (d.session.shells) |s| s.destroy();
    d.session.shells = null;
    if (d.session.central) |c| c.destroy();
    d.session.central = null;
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = d;
    _ = arena;
    c.can_pin_sessions = true;
    c.can_list_skills = true;
    c.can_read_usage = true;
    c.can_terminal = true;
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    if (d.session.shells) |s| s.closeAll();
    if (d.session.central) |c| c.onReady();
}

/// session.pin, answered at once. Takes `in`.
fn onPin(d: *Daemon, in: *hub.Incoming) void {
    defer in.deinit();
    const m = in.msg.@"session.pin";
    const failed = d.session.central.?.pin(m.session_id, m.pinned);
    d.hub.send(.{ .@"command.result" = .{ .request_id = m.request_id, .result = .{ .ok = failed == null, .@"error" = failed } } });
}

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"transcript.get", .@"usage.get", .@"session.skills" => {
            const c = d.session.central.?;
            d.tasks.concurrent(d.io, reads.onMessage, .{ c, in }) catch |e| {
                log("a task failed: {t}", .{e});
                in.deinit();
            };
            return true;
        },
        .@"session.pin" => {
            onPin(d, in);
            return true;
        },
        .@"sessions.get" => {
            d.session.central.?.askWhole();
            in.deinit();
            return true;
        },
        inline .@"session.launch",
        .@"session.handoff",
        .@"session.input",
        .@"session.cancelInput",
        .@"session.rename",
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
        => |_, tag| @panic("unported: hub message " ++ @tagName(tag)),
        .@"terminal.open",
        .@"terminal.input",
        .@"terminal.resize",
        .@"terminal.close",
        .@"terminal.end",
        .@"terminal.redraw",
        => {
            onTerminal(d, in) catch |e| {
                log("a task failed: {t}", .{e});
                in.deinit();
            };
            return true;
        },
        else => return false,
    }
}

/// A request of the control socket (`gasho-daemon <command>`), after control.zig has read it. Null: not this
/// area's op. The answer is in `arena`.
pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    const c = d.session.central orelse return null;
    if (std.mem.eql(u8, op, "session.list")) return listed(c, arena, if (req.get("fresh")) |v| v == .bool and v.bool else false) catch null;
    if (std.mem.eql(u8, op, "session.wait")) return sessionWait(c, arena, req) catch null;
    for ([_][]const u8{ "session.launch", "session.fork", "session.input", "session.rename", "session.answer", "session.remove", "worktree.name", "schedule.create", "schedule.list", "schedule.cancel" }) |known| if (std.mem.eql(u8, op, known)) @panic("unported: control " ++ "session");
    return null;
}

/// `gasho-daemon session list`: the sessions Gasho started (the write side's).
fn listed(c: *state_mod.Central, arena: Allocator, fresh: bool) !json.Value {
    if (fresh) try c.refreshWait() else try c.firstRefresh();
    return json.from(arena, .{ .ok = true, .sessions = try write_side.controlSessions(c, arena) });
}

fn sessionWait(c: *state_mod.Central, arena: Allocator, req: json.Value) !json.Value {
    const id = util.strOf(req.get("sessionId")) orelse "";
    const failed = try c.setAwaiting(arena, id, util.strOf(req.get("for")) orelse "", util.strOf(req.get("then")) orelse "");
    if (failed) |e| return json.from(arena, .{ .ok = false, .@"error" = e });
    return json.from(arena, .{ .ok = true });
}

/// What the hook server passes on (daemon.rs's start_hooks). Called from the connection's task. The answer of a held
/// request, or null.
pub fn onHook(d: *Daemon, arena: Allocator, received: hooks.Received) ?hooks.Hold {
    const c = d.session.central orelse return null;
    return c.onReceived(arena, received);
}
