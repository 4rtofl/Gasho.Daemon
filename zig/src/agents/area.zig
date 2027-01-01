// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Antigravity・Qwen・モック。手本の Rust: antigravity.rs, agy_*.rs, mock_agents*, daemon/antigravity.rs。session.* のうち それらのセッションのものは、先に ここ で受ける。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const task = @import("../base/task.zig");
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const AgySessions = @import("agy.zig").AgySessions;
const agy = @import("agy.zig");
const AgyUsageCache = @import("agy_usage.zig").AgyUsageCache;
pub const daemon = @import("daemon.zig");

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {
    /// The sessions of each flavor (`init`).
    antigravity: ?*AgySessions = null,
    qwen: ?*AgySessions = null,
    /// Codex's sessions over codex-acp (daemon.rs's codex_acp).
    codex_acp: ?*AgySessions = null,
    mutex: Io.Mutex = .init,
    /// What `agy` and `qwen` were found to be (under `mutex`).
    antigravity_info: ?protocol.AgentInfo = null,
    qwen_info: ?protocol.AgentInfo = null,
    /// How many times each has been looked for: a read that a later one overtook is left.
    agy_read: std.atomic.Value(u64) = .init(0),
    qwen_read: std.atomic.Value(u64) = .init(0),
    /// What `agy usage` last told (usage.get with agent antigravity).
    agy_usage: AgyUsageCache = .{ .gpa = undefined, .io = undefined },
    /// The tests' stand-ins for the agents' CLIs.
    stand: ?daemon.Stand = null,
};

pub fn init(d: *Daemon) !void {
    try daemon.create(d);
    d.system.accounts.antigravity = .{
        .ctx = d,
        .sessionsWithAccount = sessionsWithAccount,
        .stopAccount = stopAccount,
        .moveAccount = moveAccount,
    };
}

// What the accounts ask of Antigravity's sessions (accounts_area.Sessions).

fn sessionsWithAccount(ctx: *anyopaque, a: Allocator, account: []const u8) anyerror![]const []const u8 {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    const s = d.agents.antigravity orelse return &.{};
    return s.sessionsWithAccount(a, account);
}

/// agy's processes are not kept apart from the sessions' turns: there is nothing to stop before the logout.
fn stopAccount(_: *anyopaque, _: []const u8) usize {
    return 0;
}

fn moveAccount(ctx: *anyopaque, from: []const u8, to: []const u8) usize {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    const s = d.agents.antigravity orelse return 0;
    return s.moveAccount(from, to) catch 0;
}

/// Loads the sessions kept from before, looks for agy and Qwen Code, and reads the sessions' folders again now and
/// then.
pub fn start(d: *Daemon) !void {
    if (d.agents.antigravity == null) return;
    daemon.takeScreenKeys(d);
    try daemon.load(d);
    // The attachments of the sessions kept (Codex's are loaded before) are told apart from old ones only once they are
    // loaded.
    if (d.session.launched) |l| l.pruneAttachments() catch |e| log("could not remove old attachments: {t}", .{e});
    try task.every(d.io, &d.tasks, daemon.DETAILS, daemon.refreshDetails, .{d});
    try d.tasks.concurrent(d.io, refreshAgyTask, .{d});
    try d.tasks.concurrent(d.io, refreshQwenTask, .{d});
    try task.every(d.io, &d.tasks, daemon.REFRESH, refreshOnce, .{d});
}

fn refreshAgyTask(d: *Daemon) Io.Cancelable!void {
    daemon.refreshAntigravity(d, false) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => log("a task failed: {t}", .{e}),
    };
}

fn refreshQwenTask(d: *Daemon) Io.Cancelable!void {
    daemon.refreshQwen(d) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => log("a task failed: {t}", .{e}),
    };
}

fn refreshOnce(d: *Daemon) void {
    refreshAgyTask(d) catch return;
    refreshQwenTask(d) catch return;
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    daemon.detachAll(d);
    for (daemon.all(d)) |s| if (s) |x| x.closeAll();
}

pub fn deinit(d: *Daemon) void {
    for ([_]*?*AgySessions{ &d.agents.antigravity, &d.agents.qwen, &d.agents.codex_acp }) |s| {
        if (s.*) |x| x.destroy();
        s.* = null;
    }
    d.agents.agy_usage.deinit();
    d.agents.agy_usage = .init(d.gpa, d.io);
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    var agents = c.agents orelse return;
    const agy_models = if (d.agents.antigravity) |s| s.models(arena) else null;
    const qwen_models = if (d.agents.qwen) |s| s.models(arena) else null;
    {
        d.agents.mutex.lockUncancelable(d.io);
        defer d.agents.mutex.unlock(d.io);
        if (d.agents.antigravity_info) |x| {
            agents.antigravity = .{
                .status = x.status,
                .version = if (x.version) |v| try arena.dupe(u8, v) else null,
                .can_launch = true,
                .operations = try daemon.agyOperations(arena, agy_models),
                .models = agy_models,
            };
            c.can_read_antigravity_usage = true;
        }
        // Once found (refresh_qwen).
        if (d.agents.qwen_info) |x| agents.qwen = .{
            .status = x.status,
            .version = if (x.version) |v| try arena.dupe(u8, v) else null,
            .can_launch = true,
            .operations = try daemon.qwenOperations(arena, qwen_models),
            .models = qwen_models,
        };
    }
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

/// A request of the control socket (`gasho-daemon <command>`), after control.zig has read it. Null: not this
/// area's op. The answer is in `arena`.
pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    _ = d;
    _ = arena;
    _ = req;
    _ = op;
    return null;
}
