// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex と ACP。手本の Rust: codex*.rs, acp_*.rs, daemon/codex.rs。session.* のうち Codex のセッションのものは、先に ここ で受ける。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const task = @import("../base/task.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const CodexSessions = @import("sessions.zig").CodexSessions;
const server = @import("server.zig");
pub const daemon = @import("daemon.zig");
const accounts_area = @import("../system/accounts_area.zig");

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {
    /// Codex's sessions (`init`).
    sessions: ?*CodexSessions = null,
    /// The app-servers gasho-daemon started (codex-app-servers.json).
    started: ?server.StartedServers = null,
};

pub fn init(d: *Daemon) !void {
    const a = d.arena.allocator();
    d.codex.started = try server.StartedServers.load(d.gpa, d.io, try std.fs.path.join(a, &.{ d.cfg.state_dir, "codex-app-servers.json" }));
    const launched = d.session.launched;
    d.codex.sessions = CodexSessions.create(d.gpa, d.io, &d.tasks, .{
        .file = try std.fs.path.join(a, &.{ d.cfg.state_dir, "codex-threads.json" }),
        .version = @import("embed").daemon_version,
        .mcp = if (launched) |l| if (l.mcp_program) |p| .{ .program = p, .tools = .{}, .screen = null } else null else null,
        .screen_keys = if (launched) |l| l.screen_keys else null,
        .started_before = try d.codex.started.?.accounts(a),
        .ctx = d,
        .vtable = &daemon.vtable,
    });
    d.system.accounts.codex = .{
        .ctx = d,
        .sessionsWithAccount = sessionsWithAccount,
        .stopAccount = stopAccount,
        .moveAccount = moveAccount,
    };
}

// What the accounts ask of Codex's sessions (accounts_area.Sessions): those over its app-server and over codex-acp.

fn sessionsWithAccount(ctx: *anyopaque, a: Allocator, account: []const u8) anyerror![]const []const u8 {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    var out: std.ArrayList([]const u8) = .empty;
    if (d.codex.sessions) |s| try out.appendSlice(a, s.sessionsWithAccount(a, account));
    if (d.agents.codex_acp) |s| try out.appendSlice(a, s.sessionsWithAccount(a, account));
    return out.items;
}

fn stopAccount(ctx: *anyopaque, account: []const u8) usize {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    var n: usize = 0;
    if (d.codex.sessions) |s| n += s.stopAccount(account) catch 0;
    // codex-acp's sessions go on with the same account: its processes only are ended.
    if (d.agents.codex_acp) |s| n += s.moveAccount(account, account) catch 0;
    return n;
}

fn moveAccount(ctx: *anyopaque, from: []const u8, to: []const u8) usize {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    if (d.codex.sessions) |s| s.moveAccount(from, to) catch {};
    if (d.agents.codex_acp) |s| return s.moveAccount(from, to) catch 0;
    return 0;
}

/// Loads the sessions of Codex kept from before, and reads their folders again now and then.
pub fn start(d: *Daemon) !void {
    const s = d.codex.sessions orelse return;
    // The keys of the screen tools are made once every area has been (`init`), by the session area's start.
    if (d.session.launched) |l| s.o.screen_keys = l.screen_keys;
    try s.load();
    try task.every(d.io, &d.tasks, daemon.DETAILS, details, .{s});
}

fn details(s: *CodexSessions) void {
    s.refreshDetails() catch return;
    s.stopIdle() catch return;
}

/// Ends what it runs (daemon.rs's exit): the threads go on in their app-servers, which are left running.
pub fn stop(d: *Daemon) void {
    const s = d.codex.sessions orelse return;
    s.detachAll() catch {};
}

pub fn deinit(d: *Daemon) void {
    if (d.codex.sessions) |s| s.destroy();
    d.codex.sessions = null;
    if (d.codex.started) |*s| s.deinit();
    d.codex.started = null;
}

/// What Codex's sessions can do from Gasho's screen (CODEX_OPERATIONS, and those its models say).
fn operations(a: Allocator, models: ?[]const protocol.AgentModel) Allocator.Error![]const protocol.AgentOperation {
    var out: std.ArrayList(protocol.AgentOperation) = .empty;
    try out.appendSlice(a, &.{ .files, .skills, .shell, .fork, .background, .simplify, .plan, .goal, .orchestration });
    const list = models orelse return out.items;
    if (list.len > 0) try out.append(a, .model);
    for (list) |m| if (m.efforts.len > 0) {
        try out.append(a, .effort);
        break;
    };
    for (list) |m| if (m.fast == true) {
        try out.append(a, .fast);
        break;
    };
    return out.items;
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    var agents = c.agents orelse return;
    const info = if (agents.codex) |*x| x else return;
    const models = try daemon.models(d, arena);
    info.can_launch = true;
    info.operations = try operations(arena, models);
    info.models = models;
    c.agents = agents;
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    _ = d;
}

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    return daemon.onMessage(d, in);
}

/// Before Codex is looked for again (refresh_codex): codex-acp's models, once, while Codex's sessions start over it.
pub fn beforeRefresh(d: *Daemon) void {
    d.tasks.concurrent(d.io, acpModelsTask, .{d}) catch {};
}

fn acpModelsTask(d: *Daemon) Io.Cancelable!void {
    daemon.readAcpModels(d) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => log("a task failed: {t}", .{e}),
    };
}

/// Codex was found changed and the capabilities sent. Its models are read, not waited for: the capabilities are sent
/// again once they are. Not at each refresh, which would start the app-server of a Codex that does not say them again
/// and again.
pub fn afterRefresh(d: *Daemon) void {
    if (d.codex.sessions == null or !daemon.available(d)) return;
    d.tasks.concurrent(d.io, modelsTask, .{d}) catch {};
}

fn modelsTask(d: *Daemon) Io.Cancelable!void {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    var why: Why = .{};
    daemon.readModels(d, arena.allocator(), &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => log("a task failed: {t}", .{e}),
        error.Failed => log("could not read the models of Codex {s}", .{why.text}),
    };
}

/// A request of the control socket (`gasho-daemon <command>`), after control.zig has read it. Null: not this
/// area's op. The answer is in `arena`.
pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    _ = d;
    _ = arena;
    _ = req;
    _ = op;
    return null;
}
