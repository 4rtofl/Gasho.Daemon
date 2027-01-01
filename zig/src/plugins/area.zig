// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! プラグイン（wasm）。手本の Rust: wasm_plugins*, plugins.rs, plugin_runs.rs, plugin_host.rs, daemon/plugin_work.rs, daemon/wasm_parts.rs, plugin-host/。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const http = @import("../base/http.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const config = @import("../core/config.zig");
const daemon_mod = @import("../core/daemon.zig");
const Daemon = daemon_mod.Daemon;
const hubs = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const embed = @import("embed");
const wp = @import("daemon/wasm_plugins.zig");
const plugins_mod = @import("daemon/plugins.zig");
const Plugins = plugins_mod.Plugins;
const glue = @import("daemon/glue.zig");
const parts_host = @import("daemon/parts_host.zig");
const attachments_mod = @import("daemon/attachments.zig");
const Assets = @import("daemon/assets.zig").Assets;
const assets_mod = @import("daemon/assets.zig");

/// This area's state, a field of Daemon. It has its own lock.
pub const State = struct {
    live: ?*Live = null,
};

/// What runs the plugins, made by `init`.
const Live = struct {
    d: *Daemon,
    /// The texts that last as long as this.
    arena: std.heap.ArenaAllocator,
    ca: std.crypto.Certificate.Bundle,
    host: parts_host.Host,
    attachment_web: attachments_mod.Http,
    attachments: attachments_mod.Attachments,
    assets: Assets,
    fetch: wp.HttpFetch,
    wasm: *wp.WasmPlugins,
    plugins: *Plugins,
};

fn live(d: *Daemon) ?*Live {
    return d.plugins.live;
}

fn send(ctx: *anyopaque, m: protocol.DaemonToHub) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    d.hub.send(m);
}

/// What runs changed (plugin.status).
fn changed(ctx: *anyopaque) void {
    const x: *Live = @ptrCast(@alignCast(ctx));
    x.plugins.status(false);
}

fn assetsOnly(ctx: *anyopaque, ids: []const []const u8) void {
    const x: *Live = @ptrCast(@alignCast(ctx));
    x.assets.only(ids) catch |e| log("could not remove the images of plugins that are gone: {t}", .{e});
}

fn foldersNow(ctx: *anyopaque, arena: Allocator) error{OutOfMemory}![]const []const u8 {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    const s = d.repo.service orelse return &.{};
    s.mutex.lockUncancelable(s.io);
    defer s.mutex.unlock(s.io);
    return clone(arena, s.folder_list);
}

fn hostname(a: Allocator) ![]const u8 {
    var buf: [256]u8 = undefined;
    if (std.c.gethostname(&buf, buf.len) != 0) return "";
    return util.utf8Lossy(a, try a.dupe(u8, std.mem.sliceTo(&buf, 0)));
}

pub fn init(d: *Daemon) !void {
    const gpa = d.gpa;
    const io = d.io;
    const cfg = &d.cfg;
    const service = d.repo.service orelse return;
    const x = try gpa.create(Live);
    errdefer gpa.destroy(x);
    x.d = d;
    x.arena = .init(gpa);
    errdefer x.arena.deinit();
    const a = x.arena.allocator();
    x.ca = try http.bundleFromPem(gpa, io, embed.cacert_pem);
    errdefer x.ca.deinit(gpa);
    x.host = try parts_host.Host.init(d);
    errdefer x.host.deinit();

    const user_agent = try std.fmt.allocPrint(a, "gasho-daemon/{s}", .{daemon_mod.version});
    x.attachment_web = .{ .ca = &x.ca, .user_agent = user_agent };
    x.attachments = .init(gpa, io, attachments_mod.proxyTokens(&service.github), x.attachment_web.web());
    // Not a plugin's id (which starts with a letter): daemon.js's versions are kept beside them.
    x.assets = .init(gpa, io, try std.fs.path.join(a, &.{ cfg.plugin_cache_dir, "_images" }), assets_mod.MAX_BYTES);

    var why: Why = .{};
    var origin_error: ?[]const u8 = null;
    const origin = config.serverUrl(a, cfg.hub_url, &why) catch |e| origin: {
        if (e == error.OutOfMemory) return error.OutOfMemory;
        origin_error = why.text;
        break :origin "";
    };
    x.fetch = .{
        .origin = origin,
        .origin_error = origin_error,
        .auth = try std.fmt.allocPrint(a, "Bearer {s}.{s}", .{ cfg.machine_id, cfg.token }),
        .user_agent = user_agent,
        .io = io,
        .ca = &x.ca,
    };
    const name = try hostname(a);

    x.wasm = try wp.WasmPlugins.create(gpa, io, .{
        .cache_dir = try std.fs.path.join(a, &.{ cfg.plugin_cache_dir, "_components" }),
        .data_dir = cfg.plugin_data_dir,
        .machine_id = cfg.machine_id,
        .machine_name = name,
        .send_ctx = d,
        .send = send,
        .fetch = x.fetch.fetch(),
        .host = x.host.partHost(),
        .changed_ctx = x,
        .changed = changed,
        .services = .{
            .github = &service.github,
            .attachments = &x.attachments,
            .assets = &x.assets,
            .home = util.homeDir(),
            .ctx = x,
            .assets_only = assetsOnly,
        },
    });
    errdefer x.wasm.destroy();
    x.plugins = try Plugins.create(gpa, io, .{
        .cache_dir = cfg.plugin_cache_dir,
        .data_dir = cfg.plugin_data_dir,
        .machine = .{ .id = cfg.machine_id, .name = name },
        .send = .{ .ctx = d, .send = send },
        .session = x.host.sessionsOf(),
        .folders = .{ .ctx = d, .get = foldersNow },
        .github = &service.github,
        .run = x.host.runOf(),
        .enabled = cfg.run_plugins,
        .wasm = glue.forPlugins(x.wasm),
    });
    d.plugins.live = x;
}

/// Starts its background tasks (into d.tasks) before the Hub connects.
pub fn start(d: *Daemon) !void {
    const x = live(d) orelse return;
    try d.tasks.concurrent(d.io, parts_host.Host.sweep, .{&x.host});
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    const x = live(d) orelse return;
    x.plugins.stopAll();
    if (x.host.copies) |c| c.stopAll();
}

pub fn deinit(d: *Daemon) void {
    const x = live(d) orelse return;
    d.plugins.live = null;
    const gpa = d.gpa;
    x.plugins.destroy();
    x.wasm.destroy();
    x.assets.deinit();
    x.attachments.deinit();
    x.host.deinit();
    x.ca.deinit(gpa);
    x.arena.deinit();
    gpa.destroy(x);
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities): that it takes
/// who calls a plugin's method. What runs is told by plugin.status.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = d;
    _ = arena;
    c.can_take_plugin_caller = true;
}

/// Whether the connection lasted until now.
fn stillConnected(ctx: *anyopaque, _: u64) bool {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    const x = live(d) orelse return false;
    const t = d.hub.connectedFor() orelse return false;
    // `.max` since a connection that was never made, which does not fit in toMilliseconds.
    return t.nanoseconds >= @as(i96, x.wasm.view_wait_ms) * std.time.ns_per_ms;
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    const x = live(d) orelse return;
    // Also tells the Gasho server that this gasho-daemon runs plugins.
    x.plugins.status(true);
    x.plugins.connected();
    // Said again by this connection's Gasho server, if it relays them (hub.features).
    // Whether they run now or not (component_host): they may start after this.
    if (x.plugins.componentHost() != null) {
        x.wasm.relaysHubCalls(false);
        x.wasm.connected(d, stillConnected, 0);
    }
}

/// hub.features: whether the Gasho server relays hub.call to the plugins' hub parts.
pub fn onHubFeatures(d: *Daemon, features: []const protocol.HubFeature) void {
    const x = live(d) orelse return;
    if (x.plugins.componentHost() == null) return;
    for (features) |f| {
        if (f == .@"plugin.hub") return x.wasm.relaysHubCalls(true);
    }
    x.wasm.relaysHubCalls(false);
}

/// The folders of this working server may have changed.
pub fn foldersChanged(d: *Daemon) void {
    const x = live(d) orelse return;
    x.plugins.foldersChanged();
}

/// The sessions, as the Gasho server is about to be told them.
pub fn sessionsNow(d: *Daemon, arena: Allocator, sessions: []const protocol.SessionInfo) !void {
    const x = live(d) orelse return;
    if (x.plugins.components() == null) return;
    const out = try arena.alloc(@import("wasm/values.zig").Session, sessions.len);
    for (sessions, out) |s, *o| o.* = try glue.sessionOf(arena, d.cfg.machine_id, try protocol.toJson(arena, s));
    try x.wasm.sessionsNow(out);
}

/// Whether any daemon part hears that a session stopped.
pub fn hearsSessionStop(d: *Daemon) bool {
    const x = live(d) orelse return false;
    return x.plugins.hearsSessionStop();
}

/// What the daemon parts say of the session that stopped, in `arena`.
pub fn sessionStop(d: *Daemon, arena: Allocator, session_id: []const u8) error{ OutOfMemory, Canceled }!?protocol.PluginStopNotification {
    const x = live(d) orelse return null;
    return x.plugins.sessionStop(arena, session_id);
}

// ---- the Gasho server's messages --------------------------------------------------------------------------------

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hubs.Incoming) bool {
    switch (in.msg) {
        .plugins,
        .@"plugin.code",
        .@"plugin.request",
        .@"plugin.view.render",
        .@"plugin.view.contributions",
        .@"plugin.view.event",
        .@"plugin.view.close",
        .@"plugin.shared.result",
        .@"plugin.hub.result",
        .@"plugin.asset.get",
        .@"machine.name",
        => {},
        else => return false,
    }
    const x = live(d) orelse {
        in.deinit();
        return true;
    };
    take(x, in) catch |e| {
        log("a task failed: {t}", .{e});
        in.deinit();
    };
    return true;
}

/// Takes `in`, unless it fails.
fn take(x: *Live, in: *hubs.Incoming) !void {
    const d = x.d;
    const components = x.plugins.components() != null;
    switch (in.msg) {
        .plugins => |m| x.plugins.update(m.plugins),
        .@"plugin.code" => |m| x.plugins.onCode(m.plugin, m.hash, m.code, m.@"error"),
        .@"plugin.request" => return d.tasks.concurrent(d.io, requestTask, .{ x, in }),
        .@"plugin.view.render" => |m| {
            // Now, and not in the task: a plugin.view.close that comes next holds for this one.
            const asked = if (components) try x.wasm.askedView(m.plugin, m.instance) else null;
            errdefer if (asked) |a| a.deinit(x.wasm.gpa);
            return d.tasks.concurrent(d.io, renderTask, .{ x, in, asked });
        },
        .@"plugin.view.contributions" => return d.tasks.concurrent(d.io, contributionsTask, .{ x, in }),
        .@"plugin.view.event" => return d.tasks.concurrent(d.io, eventTask, .{ x, in }),
        .@"plugin.view.close" => |m| if (components) x.wasm.close(m.plugin, m.instance),
        .@"plugin.shared.result" => |m| if (components) x.wasm.sharedResult(m.request_id, m.@"error"),
        .@"plugin.hub.result" => |m| if (components) x.wasm.hubResult(m.request_id, m.result, m.@"error"),
        .@"machine.name" => |m| if (components) x.wasm.machineNamed(m.name),
        .@"plugin.asset.get" => return d.tasks.concurrent(d.io, assetTask, .{ x, in }),
        else => unreachable,
    }
    in.deinit();
}

fn failedTask(e: anyerror) Io.Cancelable!void {
    switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    }
}

fn requestTask(x: *Live, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    const m = in.msg.@"plugin.request";
    // Who calls (call-context.caller of a component): "app" unless the Gasho server says (daemons.call of the hub part:
    // "hub").
    const caller: []const u8 = if (m.caller) |c| switch (c) {
        .app => "app",
        .hub => "hub",
        .automation => "automation",
        else => "app",
    } else "app";
    try x.plugins.request(.{
        .request_id = m.request_id,
        .plugin = m.plugin,
        .session_id = m.session_id,
        .method = m.method,
        .params = m.params,
        .timeout_ms = m.timeout_ms,
        .write = m.write == true,
        .caller = caller,
    });
}

/// A session for the components, from its id.
fn componentSession(x: *Live, arena: Allocator, id: ?[]const u8) !?@import("wasm/values.zig").Session {
    const sessions = x.host.sessionsOf();
    const s = try sessions.get(sessions.ctx, arena, id orelse return null) orelse return null;
    return try glue.sessionOf(arena, x.d.cfg.machine_id, try protocol.toJson(arena, s));
}

fn renderTask(x: *Live, in: *hubs.Incoming, asked: ?@import("wasm/screens.zig").AskedView) Io.Cancelable!void {
    defer in.deinit();
    render(x, in, asked) catch |e| try failedTask(e);
}

/// Takes `asked`.
fn render(x: *Live, in: *hubs.Incoming, asked: ?@import("wasm/screens.zig").AskedView) !void {
    const m = in.msg.@"plugin.view.render";
    var arena_state: std.heap.ArenaAllocator = .init(x.d.gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const a = asked orelse {
        x.d.hub.send(glue.treeMessage(arena, m.request_id, .{ .fail = parts_host.NOT_ON }));
        return;
    };
    var taken = false;
    defer if (!taken) a.deinit(x.wasm.gpa);
    const session = try componentSession(x, arena, m.view.session_id);
    const view = try glue.viewOf(arena, x.host.partHost(), m.view, session);
    taken = true;
    const drawn = try x.wasm.draw(arena, a, view);
    x.d.hub.send(glue.treeMessage(arena, m.request_id, drawn));
}

fn contributionsTask(x: *Live, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    contributions(x, in) catch |e| try failedTask(e);
}

fn contributions(x: *Live, in: *hubs.Incoming) !void {
    const m = in.msg.@"plugin.view.contributions";
    var arena_state: std.heap.ArenaAllocator = .init(x.d.gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    if (x.plugins.components() == null) {
        x.d.hub.send(glue.treeMessage(arena, m.request_id, .{ .fail = parts_host.NOT_ON }));
        return;
    }
    const session = try componentSession(x, arena, m.session_id);
    const worktree = if (m.worktree) |p| try glue.worktreeAt(arena, x.host.partHost(), p) else null;
    const app = try glue.appOf(arena, m.app);
    const drawn = try x.wasm.contributions(arena, m.plugin, m.place, session, worktree, app);
    x.d.hub.send(glue.treeMessage(arena, m.request_id, drawn));
}

fn eventTask(x: *Live, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    viewEvent(x, in) catch |e| try failedTask(e);
}

fn viewEvent(x: *Live, in: *hubs.Incoming) !void {
    const m = in.msg.@"plugin.view.event";
    var arena_state: std.heap.ArenaAllocator = .init(x.d.gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const got: wp.Screened = if (x.plugins.components() == null)
        .{ .fail = parts_host.NOT_ON }
    else
        try x.wasm.event(arena, m.request_id, m.plugin, m.instance, m.place, try protocol.toJson(arena, m.event));
    x.d.hub.send(.{ .@"plugin.view.result" = .{
        .@"error" = if (got == .fail) got.fail else null,
        .request_id = m.request_id,
        .screen = if (got == .ok) got.ok else null,
    } });
}

fn assetTask(x: *Live, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    asset(x, in) catch |e| try failedTask(e);
}

fn asset(x: *Live, in: *hubs.Incoming) !void {
    const m = in.msg.@"plugin.asset.get";
    var arena_state: std.heap.ArenaAllocator = .init(x.d.gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    if (x.plugins.components() == null) {
        x.d.hub.send(.{ .@"plugin.asset" = .{ .@"error" = parts_host.NOT_ON, .not_found = true, .request_id = m.request_id } });
        return;
    }
    x.d.hub.send(try glue.assetMessage(x.wasm, arena, m.request_id, m.plugin, m.name, m.offset, m.length));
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
