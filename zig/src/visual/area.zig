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
const embed = @import("embed");
const log = @import("../base/log.zig").log;
const http = @import("../base/http.zig");
const task = @import("../base/task.zig");
const terminal_env = @import("../session/terminal_env.zig");
const browser = @import("browser/browser.zig");

/// How often the browsers are held against the lists of sessions.
const browsers_sweep: std.Io.Duration = .fromSeconds(60);

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {
    /// The browsers of the sessions.
    browsers: ?*browser.Browsers = null,
    /// What the downloads are verified with.
    ca: ?std.crypto.Certificate.Bundle = null,
};

pub fn init(d: *Daemon) !void {
    const a = d.arena.allocator();
    const b = try browser.Browsers.create(d.gpa, d.io, d.cfg.state_dir, try terminal_env.ownCleanEnv(a), .{
        .ctx = d,
        .send = sendToHub,
        .pending = hubPending,
        .changed = sessionsChanged,
    });
    d.visual.browsers = b;
    d.visual.ca = try http.bundleFromPem(d.gpa, d.io, embed.cacert_pem);
    b.web = .{
        .user_agent = try std.fmt.allocPrint(a, "gasho-daemon/{s}", .{embed.daemon_version}),
        .ca = &d.visual.ca.?,
    };
}

fn sendToHub(ctx: *anyopaque, m: protocol.DaemonToHub) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    d.hub.send(m);
}

fn hubPending(ctx: *anyopaque) usize {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    return d.hub.pending.load(.seq_cst);
}

fn sessionsChanged(ctx: *anyopaque) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    if (d.session.central) |c| c.scheduleEmit();
}

/// Starts its background tasks (into d.tasks) before the Hub connects.
pub fn start(d: *Daemon) !void {
    try task.every(d.io, &d.tasks, browsers_sweep, sweepBrowsers, .{d});
}

/// Ends the browsers of the sessions that are over without having been removed here.
fn sweepBrowsers(d: *Daemon) !void {
    const b = d.visual.browsers orelse return;
    const c = d.session.central orelse return;
    try c.firstRefresh();
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    for (try b.sessionIds(a)) |session| b.seen(session, try c.info(a, session) != null);
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    if (d.visual.browsers) |b| b.stopAll();
}

pub fn deinit(d: *Daemon) void {
    if (d.visual.browsers) |b| b.destroy();
    d.visual.browsers = null;
    if (d.visual.ca) |*ca| ca.deinit(d.gpa);
    d.visual.ca = null;
}

/// Puts into the sessions shown what their browsers have.
pub fn withBrowsers(d: *Daemon, sessions: []protocol.SessionInfo) void {
    const b = d.visual.browsers orelse return;
    for (sessions) |*s| s.browser = b.info(s.session_id);
}

/// A session removed here: its browser ends and its data is deleted.
pub fn removeSession(d: *Daemon, session_id: []const u8) void {
    if (d.visual.browsers) |b| b.remove(session_id);
}

/// A session goes on under another id.
pub fn rekey(d: *Daemon, from: []const u8, to: []const u8) void {
    if (d.visual.browsers) |b| b.rekey(from, to);
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = arena;
    if (d.visual.browsers != null) c.can_browser = true;
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    // The views belonged to the connection before: the Gasho server opens them again.
    if (d.visual.browsers) |b| b.closeViews();
}

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"browser.open" => openBrowser(d, in),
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
        => if (d.visual.browsers) |b| b.onMessage(in) else in.deinit(),
        else => return false,
    }
    return true;
}

/// browser.open. Takes `in`.
fn openBrowser(d: *Daemon, in: *hub.Incoming) void {
    const b = d.visual.browsers orelse return in.deinit();
    // Before anything is waited for: a browser.close may come next.
    const opening = b.begin(in.msg.@"browser.open".view) catch |e| {
        log("a task could not start: {t}", .{e});
        return in.deinit();
    };
    d.tasks.concurrent(d.io, openTask, .{ d, opening, in }) catch |e| {
        log("a task could not start: {t}", .{e});
        b.noSession(opening);
        in.deinit();
    };
}

fn openTask(d: *Daemon, opening: browser.Opening, in: *hub.Incoming) std.Io.Cancelable!void {
    defer in.deinit();
    const b = d.visual.browsers.?;
    const m = in.msg.@"browser.open";
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    // As a terminal finds its session.
    const codex = @import("../codex/daemon.zig").has(d, m.session_id) or @import("../agents/daemon.zig").has(d, m.session_id);
    const there = codex or if (d.session.central) |c| (c.trackedSession(arena.allocator(), m.session_id) catch |e| switch (e) {
        error.Canceled => {
            d.gpa.free(opening.view);
            return error.Canceled;
        },
        else => null,
    }) != null else false;
    if (there) {
        b.openBegun(opening, m.session_id, .{ m.width, m.height, m.scale }, m.url);
    } else {
        b.noSession(opening);
    }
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
