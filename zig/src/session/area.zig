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
const launched_mod = @import("launched.zig");
const wiring_mod = @import("wiring.zig");
const hub_ops = @import("hub_ops.zig");
const control_session = @import("control_session.zig");
const scheduled_run = @import("scheduled_run.zig");
const asleep = @import("asleep.zig");
const launch = @import("launch.zig");
const input = @import("input.zig");
const task = @import("../base/task.zig");

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {
    /// The shells of the sessions' folders (terminal.open).
    shells: ?*shells_mod.Shells = null,
    /// The sessions tracked, their conversations and states.
    central: ?*state_mod.Central = null,
    /// The sessions Gasho starts and what ties their parts together.
    launched: ?*launched_mod.Launched = null,
    wiring: ?*wiring_mod.Wiring = null,
};

pub fn init(d: *Daemon) !void {
    d.session.central = try state_mod.Central.create(d);
    d.repo.sessions = @import("repo_side.zig").of(d.session.central.?);
    const a = d.arena.allocator();
    const self = try @import("../system/install.zig").thisReleaseProgram(a, d.io);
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
    const l = try launched_mod.Launched.create(d.session.central.?, null, try terminal.nativeHost(a, self));
    d.session.launched = l;
    d.session.central.?.launched = l;
    l.plugin_dir = try @import("session_args.zig").pluginDir(a, d.io);
    if (l.plugin_dir == null) log("no claude-plugin beside gasho-daemon; sessions start without the skill to launch sessions in worktrees", .{});
    l.mcp_program = try @import("../system/install.zig").lastingProgram(a, d.io);
    d.session.wiring = try wiring_mod.Wiring.create(l);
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
        if (@import("../codex/daemon.zig").cwdOf(d, arena.allocator(), m.session_id)) |x| break :cwd x;
        if (@import("../agents/daemon.zig").cwdOf(d, arena.allocator(), m.session_id)) |x| break :cwd x;
        const c = d.session.central orelse break :cwd null;
        const info = c.trackedSession(arena.allocator(), m.session_id) catch |e| switch (e) {
            // openBegun frees the id; it is not reached.
            error.Canceled => {
                d.session.shells.?.gpa.free(o.terminal);
                return error.Canceled;
            },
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
    const c = d.session.central orelse return;
    const l = d.session.launched.?;
    l.loadManaged() catch |e| log("could not read the sessions started before: {t}", .{e});
    try scheduled_run.start(l);
    try c.start();
    if (d.cfg.hibernate_after_ms != null) try task.every(d.io, &d.tasks, .fromSeconds(60), hibernateTick, .{l});
    d.session.wiring.?.startScreens() catch |e| log("cannot keep the keys of the screen tools: {t}", .{e});
    asleep.wakeInterrupted(l) catch |e| log("could not bring back the sessions a restart interrupted: {t}", .{e});
}

fn hibernateTick(l: *launched_mod.Launched) void {
    asleep.hibernateIdle(l) catch |e| log("a task failed: {t}", .{e});
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    if (d.session.shells) |s| s.closeAll();
    if (d.session.launched) |l| l.save();
    if (d.session.central) |c| c.stop();
}

pub fn deinit(d: *Daemon) void {
    if (d.session.shells) |s| s.destroy();
    d.session.shells = null;
    if (d.session.wiring) |w| w.destroy();
    d.session.wiring = null;
    if (d.session.launched) |l| l.destroy();
    d.session.launched = null;
    if (d.session.central) |c| c.destroy();
    d.session.central = null;
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    c.can_pin_sessions = true;
    c.can_list_skills = true;
    c.can_read_usage = true;
    c.can_launch = d.can_launch;
    c.can_terminal = d.can_launch;
    c.can_senju = true;
    c.can_end = true;
    c.can_cancel_input = true;
    c.can_schedule_messages = true;
    c.can_resume = true;
    c.can_launch_tables = true;
    c.can_launch_g2rusl = true;
    c.can_launch_agent_model = true;
    c.profiles = try arena.dupe(protocol.SessionProfile, &.{.chat});
    c.features = try arena.dupe(protocol.InputFeature, &.{ .model, .effort, .ultracode, .fast, .files, .simplify, .plan, .goal, .orchestration });
    if (c.agents) |*agents| if (agents.claude) |*claude| {
        claude.can_launch = true;
        claude.operations = try arena.dupe(protocol.AgentOperation, &.{ .model, .effort, .ultracode, .fast, .files, .fork, .background, .skills, .shell, .simplify, .plan, .goal, .orchestration });
    };
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    if (d.session.shells) |s| s.closeAll();
    if (d.session.central) |c| c.onReady();
    if (d.session.launched) |l| {
        // The Gasho server tells its defaults again, if it has them.
        {
            l.lock();
            defer l.unlock();
            l.launch_defaults.effort = null;
            if (l.launch_defaults.model) |m| l.gpa.free(m);
            l.launch_defaults.model = null;
            _ = l.agent_defaults_arena.reset(.retain_capacity);
            l.agent_defaults = .{};
        }
        scheduled_run.onReady(l);
    }
}

/// What on_ready tells after the capabilities and the automations.
pub fn emitScheduledOnReady(d: *Daemon) void {
    const l = d.session.launched orelse return;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    scheduled_run.emitScheduled(l, arena.allocator()) catch |e| log("could not send the scheduled messages: {t}", .{e});
}

/// launch.defaults, agent.defaults, orchestration.settings and worktree.nameResult, taken at once. Takes `in`.
fn onSettings(d: *Daemon, in: *hub.Incoming) void {
    defer in.deinit();
    const l = d.session.launched.?;
    switch (in.msg) {
        .@"launch.defaults" => |m| {
            l.lock();
            defer l.unlock();
            l.launch_defaults.effort = if (m.effort) |e| (if (e == .unrecognized) null else e) else null;
            if (l.launch_defaults.model) |x| l.gpa.free(x);
            l.launch_defaults.model = null;
            if (m.model) |v| if (!std.mem.eql(u8, v, "default") and @import("model_catalog.zig").isValue(v)) {
                l.launch_defaults.model = l.gpa.dupe(u8, v) catch null;
            };
        },
        .@"agent.defaults" => |m| {
            l.lock();
            defer l.unlock();
            _ = l.agent_defaults_arena.reset(.retain_capacity);
            l.agent_defaults = @import("../base/clone.zig").clone(l.agent_defaults_arena.allocator(), m.defaults) catch .{};
        },
        .@"worktree.name.result" => |m| control_session.onNameResult(l, m.request_id, m.result),
        else => {},
    }
}

/// session.pin, answered at once. Takes `in`.
fn onPin(d: *Daemon, in: *hub.Incoming) void {
    defer in.deinit();
    const m = in.msg.@"session.pin";
    const failed = d.session.central.?.pin(m.session_id, m.pinned);
    d.hub.send(.{ .@"command.result" = .{ .request_id = m.request_id, .result = .{ .ok = failed == null, .@"error" = failed } } });
}

/// The check of a screen tool's call, for the control socket.
pub const parseScreen = @import("screen_tools.zig").parseCall;

/// schedule.*: kept as the messages come in, so that one made is there for the edit or the cancel after it
/// (launch.rs's on_launch_message does it before it starts the answer's task). Takes `in`.
fn onSchedule(d: *Daemon, in: *hub.Incoming) void {
    defer in.deinit();
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    scheduleAnswer(d, arena.allocator(), in.msg) catch |e| log("a task failed: {t}", .{e});
}

fn scheduleAnswer(d: *Daemon, a: Allocator, msg: protocol.HubToDaemon) !void {
    const l = d.session.launched.?;
    const request_id: []const u8, const r: launched_mod.CommandResult = switch (msg) {
        .@"schedule.create" => |x| .{ x.request_id, try scheduled_run.scheduleCreate(l, a, x.session_id, x.text, x.send_at) },
        .@"schedule.edit" => |x| .{ x.request_id, try scheduled_run.scheduleEdit(l, a, x.id, x.send_at) },
        .@"schedule.cancel" => |x| .{ x.request_id, try scheduled_run.scheduleCancel(l, a, x.id) },
        else => return,
    };
    d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = r } });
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
        .@"screen.result", .senju, .@"screen.grant", .@"screen.revoke" => {
            const l = d.session.launched.?;
            if (l.screens) |screens| {
                _ = screens.onHubMessage(in.msg) catch |e| log("a task failed: {t}", .{e});
                l.screen_ready.store(screens.ready(), .seq_cst);
            }
            in.deinit();
            return true;
        },
        .@"session.pin" => {
            onPin(d, in);
            return true;
        },
        .@"schedule.create", .@"schedule.edit", .@"schedule.cancel" => {
            onSchedule(d, in);
            return true;
        },
        .@"sessions.get" => {
            d.session.central.?.askWhole();
            in.deinit();
            return true;
        },
        .@"session.launch",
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
        => {
            d.tasks.concurrent(d.io, hub_ops.run, .{ d.session.wiring.?, in }) catch |e| {
                log("a task failed: {t}", .{e});
                in.deinit();
            };
            return true;
        },
        .@"launch.defaults", .@"agent.defaults", .@"worktree.name.result" => {
            onSettings(d, in);
            return true;
        },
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
    if (std.mem.eql(u8, op, "session.wait")) return sessionWait(c, arena, req) catch null;
    const l = d.session.launched orelse return null;
    if (std.mem.eql(u8, op, "screen.call")) {
        const s = l.screens orelse return null;
        return s.call(arena, req) catch null;
    }
    return control_session.onControl(l, arena, op, req) catch |e| {
        log("a task failed: {t}", .{e});
        return json.from(arena, .{ .ok = false, .@"error" = "could not answer" }) catch null;
    };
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
