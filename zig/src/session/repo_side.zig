// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the repo area needs of the sessions (repo/sessions.zig): their folders, the files their conversations sent, and
//! what uses a worktree (daemon/plugin_work.rs's used_by and worktree_in_use).

const std = @import("std");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const repo = @import("../repo/sessions.zig");
const sessions = @import("sessions.zig");
const reading = @import("reading.zig");
const reads = @import("reads.zig");
const write_side = @import("write_side.zig");
const Central = @import("state.zig").Central;

/// Why a worktree is taken to be used when gasho-daemon cannot tell.
const not_connected = "Gasho サーバーとつながっていないので、どの画面に出ているか分かりません。";
const just_connected = "Gasho サーバーとつながり直したばかりなので、どの画面に出ているか分かりません。";
const not_listed = "セッションの一覧を読めなかったので、使っているか分かりません。";
const starting = "この worktree でセッションを起動している途中です。";
/// How long after gasho-daemon has connected the screens' questions may not have come again.
const asked_again: Io.Duration = .fromSeconds(30);

pub fn of(c: *Central) repo.Sessions {
    return .{
        .ctx = c,
        .folder_of = folderOf,
        .media_folder = mediaFolder,
        .attachment_dirs = attachmentDirs,
        .until_followed = untilFollowed,
        .sent_file = sentFile,
        .cwds = cwds,
        .refresh_wait = refreshWait,
        .in_use = inUse,
        .inside = inside,
        .end = end,
        .remove = remove,
        .starting_inside = startingInside,
        .names = names,
        .forget_name = forgetName,
    };
}

fn central(ctx: *anyopaque) *Central {
    return @ptrCast(@alignCast(ctx));
}

/// The errors that the repo area's side takes: anything else is logged and answered as nothing known.
fn narrow(e: anyerror) repo.Error {
    return switch (e) {
        error.Canceled => error.Canceled,
        error.OutOfMemory => error.OutOfMemory,
        else => blk: {
            log("a task failed: {t}", .{e});
            break :blk error.OutOfMemory;
        },
    };
}

fn folderOf(ctx: *anyopaque, arena: Allocator, id: []const u8) repo.Error!?[]const u8 {
    return reads.folderOf(central(ctx), arena, id) catch |e| return narrow(e);
}

fn mediaFolder(ctx: *anyopaque, arena: Allocator, id: []const u8) repo.Error!?[]const u8 {
    return reads.mediaFolder(central(ctx), arena, id) catch |e| return narrow(e);
}

fn attachmentDirs(ctx: *anyopaque, arena: Allocator, id: []const u8) repo.Error![]const []const u8 {
    return write_side.attachmentDirs(central(ctx), arena, id);
}

fn untilFollowed(ctx: *anyopaque, id: []const u8) repo.Error!void {
    const c = central(ctx);
    if (c.reading.get(c.io, id)) |conv| return conv.release();
    try c.firstRefresh();
}

fn sentFile(ctx: *anyopaque, arena: Allocator, id: []const u8, path: []const u8) repo.Error!?bool {
    _ = arena;
    return reading.sentFile(central(ctx), id, path) catch |e| return narrow(e);
}

fn cwds(ctx: *anyopaque, arena: Allocator) repo.Error![]const []const u8 {
    const c = central(ctx);
    var out: std.ArrayList([]const u8) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        for (c.tracked.values()) |t| try out.append(arena, try arena.dupe(u8, t.info.cwd));
    }
    for (codex_daemon.list(c.d, arena)) |s| try out.append(arena, s.cwd);
    for (agents.list(c.d, arena)) |s| try out.append(arena, s.cwd);
    return out.items;
}

fn refreshWait(ctx: *anyopaque) repo.Error!void {
    try central(ctx).refreshWait();
}

/// Why the worktree of the session `i` is used, for the person; null when it is not. `now`: ms.
pub fn usedBy(
    arena: Allocator,
    i: protocol.SessionInfo,
    scheduled: bool,
    unused_ms: i64,
    now: i64,
) Allocator.Error!?[]const u8 {
    const last: ?i64 = if (i.last_activity_at) |a| @max(a, i.started_at orelse a) else i.started_at;
    const why: []const u8 = if (i.status == .busy or i.hibernation == .resuming)
        "が作業中です"
    else if (i.status == .waiting or (i.permission_requests != null and i.permission_requests.?.len > 0))
        "が答えを待っています"
    else if (i.pending_inputs != null and i.pending_inputs.? > 0)
        "に、送る入力が待っています"
    else if (i.background != null and i.background.?.len > 0)
        "が裏で作業中です"
    else if (i.awaiting) |a|
        try std.fmt.allocPrint(arena, "が待っています（{s}）", .{a.for_})
    else if (scheduled)
        "に、予約した送信があります"
    else if (last != null and @max(now -% last.?, 0) < unused_ms)
        "は、使ったばかりです"
    else
        return null;
    const name = if (i.name) |n| (if (n.len > 0) n else i.session_id) else i.session_id;
    return try std.fmt.allocPrint(arena, "セッション「{s}」{s}。", .{ name, why });
}

fn inUse(ctx: *anyopaque, arena: Allocator, top: []const u8, unused_ms: i64) repo.Error!?[]const u8 {
    return inUseOf(central(ctx), arena, top, unused_ms) catch |e| return narrow(e);
}

fn inUseOf(c: *Central, arena: Allocator, top: []const u8, unused_ms: i64) !?[]const u8 {
    // Read first: the rest is looked at in one go.
    const running: ?[]const sessions.Running = sessions.readRunning(arena, c.io, c.d.cfg.claude_dir) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => null,
    };
    // Neither the plugin's refresh nor the screens' questions get through: it counts none that show the worktree.
    const connected = c.d.hub.connectedFor() orelse return not_connected;
    if (connected.nanoseconds < asked_again.nanoseconds) return just_connected;
    const listed = listed: {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        break :listed c.listed_last;
    };
    const files = running orelse return not_listed;
    if (!listed) return not_listed;
    if (write_side.startingInside(c, top)) return starting;
    var list: std.ArrayList(protocol.SessionInfo) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        for (c.tracked.values()) |t| try list.append(arena, try @import("../base/clone.zig").clone(arena, t.info));
    }
    const shown = c.viewOf(arena, list.items);
    const now = util.nowMs();
    for (shown) |i| {
        if (!try util.isInside(arena, i.cwd, top)) continue;
        if (try usedBy(arena, i, write_side.hasScheduled(c, i), unused_ms, now)) |why| return why;
    }
    const name = try runsUnlisted(c, arena, top, files, shown) orelse return null;
    return try std.fmt.allocPrint(arena, "動いているのにセッションの一覧に出ていないセッション「{s}」があります。", .{name});
}

/// The name of a Claude Code that runs in `top` and that `claude agents` left out: one of `running` (by Claude Code's
/// files), or one Gasho started, whose file may not be readable. `shown`: those Gasho shows, among them those left out
/// a short while ago, which count as left out.
fn runsUnlisted(
    c: *Central,
    arena: Allocator,
    top: []const u8,
    running: []const sessions.Running,
    shown: []const protocol.SessionInfo,
) !?[]const u8 {
    var left_out: std.array_hash_map.String(void) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        for (c.unlisted.keys()) |k| try left_out.put(arena, try arena.dupe(u8, k), {});
    }
    for (running) |r| {
        const cwd = r.info.cwd orelse continue;
        if (!try util.isInside(arena, cwd, top)) continue;
        const listed = for (shown) |i| {
            if (left_out.contains(i.session_id)) continue;
            // A hibernated one has no process: what runs its conversation was opened outside Gasho.
            const same = if (i.pid) |p| p == r.pid else i.hibernation == null and r.info.session_id != null and std.mem.eql(u8, i.session_id, r.info.session_id.?);
            if (same) break true;
        } else false;
        if (listed) continue;
        if (r.info.name) |n| if (n.len > 0) return n;
        if (r.info.session_id) |s| return s;
        return try std.fmt.allocPrint(arena, "{d}", .{r.pid});
    }
    return write_side.startedRunningUnlisted(c, arena, top, shown);
}

fn inside(ctx: *anyopaque, arena: Allocator, top: []const u8) repo.Error!repo.Inside {
    const c = central(ctx);
    var own_list: std.ArrayList([]const u8) = .empty;
    try own_list.appendSlice(arena, write_side.startedInside(c, arena, top));
    for (codex_daemon.list(c.d, arena)) |s| {
        if (try util.isInside(arena, s.cwd, top)) try own_list.append(arena, s.session_id);
    }
    for (agents.list(c.d, arena)) |s| {
        if (try util.isInside(arena, s.cwd, top)) try own_list.append(arena, s.session_id);
    }
    const own = own_list.items;
    var list: std.ArrayList(protocol.SessionInfo) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        for (c.tracked.values()) |t| try list.append(arena, try @import("../base/clone.zig").clone(arena, t.info));
    }
    var outside: std.ArrayList([]const u8) = .empty;
    outer: for (list.items) |i| {
        if (!try util.isInside(arena, i.cwd, top) or write_side.has(c, i.session_id)) continue;
        for (own) |o| if (std.mem.eql(u8, o, i.session_id)) continue :outer;
        try outside.append(arena, i.session_id);
    }
    return .{ .own = own, .outside = outside.items };
}

fn end(ctx: *anyopaque, arena: Allocator, ids: []const []const u8) repo.Error!protocol.CommandResult {
    return write_side.endOutside(central(ctx), arena, ids);
}

fn remove(ctx: *anyopaque, arena: Allocator, id: []const u8) repo.Error!protocol.CommandResult {
    return write_side.removeStarted(central(ctx), arena, id);
}

fn startingInside(ctx: *anyopaque, top: []const u8) bool {
    return write_side.startingInside(central(ctx), top);
}

fn names(ctx: *anyopaque, arena: Allocator) repo.Error![]const repo.Named {
    const c = central(ctx);
    var out: std.ArrayList(repo.Named) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        for (c.tracked.values()) |t| {
            const n = t.info.name orelse continue;
            if (n.len > 0) try out.append(arena, .{ .id = try arena.dupe(u8, t.info.session_id), .name = try arena.dupe(u8, n) });
        }
    }
    for ([_][]const protocol.SessionInfo{ codex_daemon.list(c.d, arena), agents.list(c.d, arena) }) |from| for (from) |s| {
        const n = s.name orelse continue;
        if (n.len > 0) try out.append(arena, .{ .id = s.session_id, .name = n });
    };
    return out.items;
}

fn forgetName(ctx: *anyopaque, top: []const u8) void {
    write_side.forgetWorktreeName(central(ctx), top);
}
