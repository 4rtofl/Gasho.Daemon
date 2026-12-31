// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Between gasho-daemon's messages and the components (wasm_plugins.rs's session_of, app_of, view_of and tree_of; the
//! views' messages of daemon/wasm_parts.rs; and what plugins.zig asks of them).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const protocol = @import("../../proto/protocol.zig");
const media = @import("../../repo/media.zig");
const values = @import("../wasm/values.zig");
const views = @import("../wasm/views.zig");
const screens = @import("../wasm/screens.zig");
const wp = @import("wasm_plugins.zig");
const WasmPlugins = wp.WasmPlugins;
const plugins = @import("plugins.zig");

fn text(v: json.Value, key: []const u8) ?[]const u8 {
    return json.Value.asString(v.get(key) orelse return null);
}

fn number(v: json.Value, key: []const u8) ?u64 {
    return json.Value.asU64(v.get(key) orelse return null);
}

fn count(n: ?u64) u32 {
    return if (n) |x| std.math.cast(u32, x) orelse std.math.maxInt(u32) else 0;
}

fn repoOf(v: ?json.Value) ?values.Repo {
    const g = v orelse return null;
    return .{ .owner = text(g, "owner") orelse return null, .name = text(g, "name") orelse return null };
}

fn nonEmpty(s: ?[]const u8) ?[]const u8 {
    const x = s orelse return null;
    return if (x.len == 0) null else x;
}

/// A session of gasho-daemon's (SessionInfo or SessionWire, as JSON) as the components are told of it. In `arena`, or
/// of `v`.
pub fn sessionOf(arena: Allocator, machine: []const u8, v: json.Value) Allocator.Error!values.Session {
    const cwd = text(v, "cwd") orelse "";
    var repos: std.ArrayList(values.RepoOf) = .empty;
    if (v.get("repos")) |x| if (json.Value.asArray(x)) |list| for (list) |r| {
        const path = text(r, "path") orelse "";
        try repos.append(arena, .{
            .path = path,
            .dir = text(r, "dir") orelse try std.fmt.allocPrint(arena, "{s}/{s}", .{ cwd, path }),
            .github = repoOf(r.get("github")),
            .branch = text(r, "branch"),
        });
    };
    var previous: std.ArrayList([]const u8) = .empty;
    if (v.get("previousSessionIds")) |x| if (json.Value.asArray(x)) |list| for (list) |s| {
        if (json.Value.asString(s)) |id| try previous.append(arena, id);
    };
    const told = text(v, "status") orelse "";
    var background: u64 = 0;
    if (v.get("background")) |x| if (json.Value.asArray(x)) |list| {
        background = list.len;
    };
    return .{
        .id = text(v, "sessionId") orelse "",
        .machine = machine,
        .agent = text(v, "agent") orelse "claude",
        .cwd = cwd,
        .name = nonEmpty(text(v, "name")),
        .managed = if (v.get("managed")) |m| json.Value.asBool(m) == true else false,
        .profile = text(v, "profile"),
        .status = for ([_][]const u8{ "idle", "busy", "waiting" }) |s| {
            if (std.mem.eql(u8, s, told)) break s;
        } else "unknown",
        .github = repoOf(v.get("github")),
        .branch = text(v, "gitBranch"),
        .repos = repos.items,
        .title = nonEmpty(text(v, "title")),
        .started_at = number(v, "startedAt"),
        .last_activity_at = number(v, "lastActivityAt"),
        .pending_inputs = count(number(v, "pendingInputs")),
        .background = count(background),
        .awaiting = if (v.get("awaiting")) |a| text(a, "for") else null,
        .previous_ids = previous.items,
        .model = text(v, "model"),
    };
}

/// A sorted list of a protocol map's entries.
fn pairs(arena: Allocator, map: ?std.array_hash_map.String([]const u8)) Allocator.Error![]const [2][]const u8 {
    const m = map orelse return &.{};
    const out = try arena.alloc([2][]const u8, m.count());
    for (out, m.keys(), m.values()) |*o, k, v| o.* = .{ k, v };
    std.mem.sort([2][]const u8, out, {}, struct {
        fn less(_: void, a: [2][]const u8, b: [2][]const u8) bool {
            return std.mem.lessThan(u8, a[0], b[0]);
        }
    }.less);
    return out;
}

pub fn appOf(arena: Allocator, app: protocol.PluginAppInfo) Allocator.Error!values.AppInfo {
    const revision = protocol.toJson(arena, app.revision) catch json.Value{ .null = {} };
    var utc: i32 = 0;
    if (app.utc_offset) |m| {
        const v = protocol.toJson(arena, m) catch json.Value{ .null = {} };
        if (json.Value.asInt(v)) |n| utc = std.math.cast(i32, n) orelse 0;
    }
    return .{
        .kind = app.kind,
        .revision = if (json.Value.asInt(revision)) |n| std.math.cast(u32, n) orelse 1 else 1,
        .narrow = app.narrow,
        .settings = try json.stringifyAlloc(arena, .{ .object = app.settings }),
        .utc_offset = utc,
        .hidden = app.visible == false,
        .kept = try pairs(arena, app.kept),
    };
}

/// A view's context, from plugin.view.render's.
pub fn viewOf(
    arena: Allocator,
    host: wp.PartHost,
    v: protocol.PluginViewContext,
    session: ?values.Session,
) !values.ViewContext {
    var worktree: ?values.Worktree = null;
    if (v.worktree) |path| worktree = try worktreeAt(arena, host, path);
    return .{
        .slot = v.slot,
        .id = v.id,
        .params = try pairs(arena, v.params),
        .session = session,
        .worktree = worktree,
        .selected_text = v.selected_text,
        .reply_text = v.reply_text,
        .text_before = v.text_before,
        .text_after = v.text_after,
        .file_path = v.file_path,
        .attachment = if (v.attachment) |x| .{ .name = x.name, .url = x.url, .media_type = x.media_type } else null,
        .drafts = v.drafts orelse &.{},
        .app = try appOf(arena, v.app),
    };
}

pub fn worktreeAt(arena: Allocator, host: wp.PartHost, path: []const u8) !?values.Worktree {
    for (try host.vtable.worktrees(host.ctx, arena)) |w| if (std.mem.eql(u8, w.path, path)) return w;
    return null;
}

/// plugin.view.tree of what was drawn, or of why not.
pub fn treeMessage(arena: Allocator, request_id: []const u8, drawn: wp.Drawn) protocol.DaemonToHub {
    switch (drawn) {
        .fail => |e| return .{ .@"plugin.view.tree" = .{ .@"error" = e, .request_id = request_id } },
        .ok => |d| {
            const tree: protocol.PluginAnyTree = blk: {
                if (d.revision == 2) {
                    const t = protocol.fromJson(protocol.PluginTree2, arena, d.tree) catch |e| {
                        return .{ .@"plugin.view.tree" = .{ .@"error" = @errorName(e), .request_id = request_id } };
                    };
                    break :blk .{ .tree2 = t };
                }
                const t = protocol.fromJson(protocol.PluginTree, arena, d.tree) catch |e| {
                    return .{ .@"plugin.view.tree" = .{ .@"error" = @errorName(e), .request_id = request_id } };
                };
                break :blk .{ .tree = t };
            };
            const revision = protocol.fromJson(protocol.Int, arena, .{ .int = d.revision }) catch unreachable;
            return .{ .@"plugin.view.tree" = .{ .request_id = request_id, .revision = revision, .tree = tree } };
        },
    }
}

/// plugin.asset.get.
pub fn assetMessage(
    w: *WasmPlugins,
    arena: Allocator,
    request_id: []const u8,
    plugin: []const u8,
    name: []const u8,
    offset: i64,
    length: i64,
) !protocol.DaemonToHub {
    var failed: media.Failed = .{};
    const part = w.opts.services.assets.read(arena, plugin, name, offset, length, &failed) catch |e| switch (e) {
        error.Failed => return .{ .@"plugin.asset" = .{
            .@"error" = failed.text,
            .not_found = if (failed.not_found) true else null,
            .request_id = request_id,
        } },
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
    return .{ .@"plugin.asset" = .{ .media = part, .request_id = request_id } };
}

// ---- what plugins.zig asks of the components ----

fn of(ctx: *anyopaque) *WasmPlugins {
    return @ptrCast(@alignCast(ctx));
}

fn update(ctx: *anyopaque, entries: []const protocol.DaemonPluginEntry) void {
    of(ctx).update(entries) catch |e| @import("../../base/log.zig").log("plugin: the list was not taken: {t}", .{e});
}

fn has(ctx: *anyopaque, plugin: []const u8) bool {
    return of(ctx).has(plugin);
}

fn sessionWireOf(arena: Allocator, machine: []const u8, session: protocol.SessionWire) Allocator.Error!values.Session {
    const v = protocol.toJson(arena, session) catch json.Value{ .null = {} };
    return sessionOf(arena, machine, v);
}

fn request(ctx: *anyopaque, arena: Allocator, r: plugins.WasmRequest) error{ OutOfMemory, Canceled }!plugins.Answer {
    const session: ?values.Session = if (r.session) |s| try sessionWireOf(arena, r.machine_id, s) else null;
    const ms: u64 = @intCast(@max(0, r.timeout.toMilliseconds()));
    const got = try of(ctx).request(arena, r.request_id, r.plugin, session, r.method, r.params, ms, r.write, r.caller);
    return switch (got) {
        .ok => |v| .{ .ok = v },
        .fail => |f| .{ .err = .{ .@"error" = f.@"error", .user = f.user } },
    };
}

fn hearsSessionStop(ctx: *anyopaque) bool {
    return of(ctx).hearsSessionStop();
}

fn sessionStop(
    ctx: *anyopaque,
    arena: Allocator,
    machine_id: []const u8,
    session: protocol.SessionWire,
) error{ OutOfMemory, Canceled }!?protocol.PluginStopNotification {
    return of(ctx).sessionStop(arena, try sessionWireOf(arena, machine_id, session));
}

fn status(ctx: *anyopaque, arena: Allocator) error{OutOfMemory}![]const protocol.DaemonPluginStatus {
    return of(ctx).status(arena);
}

fn foldersChanged(ctx: *anyopaque) void {
    of(ctx).foldersChanged();
}

fn stopAll(ctx: *anyopaque) void {
    of(ctx).stopAll();
}

const vtable: plugins.WasmPlugins.VTable = .{
    .update = update,
    .has = has,
    .request = request,
    .hears_session_stop = hearsSessionStop,
    .session_stop = sessionStop,
    .status = status,
    .folders_changed = foldersChanged,
    .stop_all = stopAll,
};

pub fn forPlugins(w: *WasmPlugins) plugins.WasmPlugins {
    return .{ .ctx = w, .vtable = &vtable };
}
