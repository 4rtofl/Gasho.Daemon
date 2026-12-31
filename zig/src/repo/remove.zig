// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Removing a worktree with the sessions in it (launch.rs's remove_worktree_if and control_remove_worktree).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const control = @import("../core/control.zig");
const p = @import("../proto/protocol.zig");
const worktrees = @import("worktrees.zig");
const sessions_mod = @import("sessions.zig");
const Service = @import("area.zig").Service;
const Sessions = sessions_mod.Sessions;

pub const Error = sessions_mod.Error;

pub const starting = "この worktree でセッションを起動している途中です。";

/// What came of it: the answer, or what uses the worktree (only when `unused_ms` was given; nothing was ended then).
pub const Outcome = union(enum) { result: p.CommandResult, used: []const u8 };

fn refused(why: []const u8) p.CommandResult {
    return .{ .ok = false, .@"error" = why };
}

fn withEnded(r: p.CommandResult, ended: []const []const u8) p.CommandResult {
    var out = r;
    out.ended = if (ended.len != 0) ended else null;
    return out;
}

const Removal = struct {
    s: *Service,
    arena: Allocator,
    sessions: Sessions,
    w: worktrees.Removable,
    force: bool,
    pushed: []const []const u8,
    unused_ms: ?i64,

    fn used(r: *Removal) Error!?[]const u8 {
        const ms = r.unused_ms orelse return null;
        return r.sessions.in_use(r.sessions.ctx, r.arena, r.w.path, ms);
    }

    /// Why the changes keep it from being removed.
    fn check(r: *Removal) Error!?p.CommandResult {
        if (r.force) return null;
        var why: []const u8 = "";
        const changes = worktrees.worktreeChanges(r.arena, r.s.io, r.w.path, r.pushed, &why) catch |e| switch (e) {
            error.Failed => return refused(why),
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        const problem = try worktrees.changesProblem(r.arena, changes) orelse return null;
        var out = refused(problem);
        out.changes = changes;
        return out;
    }
};

/// Removes a worktree with the sessions in it (worktree.remove). Nothing is removed while the worktree has changes that
/// would be lost (unless `force`), nor when a session in it does not end. Those started outside Gasho are ended first
/// (that can fail); those started from Gasho are then removed as with remove. The changes are counted again after the
/// sessions have ended, as a session may have written files meanwhile. With `unused_ms`, only when nothing uses it.
pub fn removeWorktreeIf(s: *Service, arena: Allocator, path: []const u8, branch: ?[]const u8, force: bool, pushed: []const []const u8, unused_ms: ?i64) Error!Outcome {
    var why: []const u8 = "";
    const w = worktrees.removableWorktree(arena, s.io, path, &why) catch |e| switch (e) {
        error.Failed => return .{ .result = refused(why) },
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
    const sessions = s.sessions() orelse @panic("unported: the sessions of a worktree, for worktree.remove");
    var r: Removal = .{ .s = s, .arena = arena, .sessions = sessions, .w = w, .force = force, .pushed = pushed, .unused_ms = unused_ms };
    if (try r.used()) |used| return .{ .used = used };
    if (branch) |b| {
        const same = if (w.branch) |own| std.mem.eql(u8, b, own) else false;
        if (!same) return .{ .result = refused(try std.fmt.allocPrint(arena, "ブランチ {s} は、この worktree が checkout しているブランチではありません。", .{b})) };
    }
    if (try r.check()) |no| return .{ .result = no };
    // Looked at again right before the sessions are ended: counting the changes took a while. One left out of the list
    // meanwhile would be taken as ended below.
    if (unused_ms != null) try sessions.refresh_wait(sessions.ctx);
    if (try r.used()) |used| return .{ .used = used };
    const inside = try sessions.inside(sessions.ctx, arena, w.path);
    var ended: std.ArrayList([]const u8) = .empty;
    if (inside.outside.len != 0) {
        const got = try sessions.end(sessions.ctx, arena, inside.outside);
        if (got.ended) |ids| try ended.appendSlice(arena, ids);
        if (!got.ok or got.warning != null) {
            const said = got.@"error" orelse got.warning orelse "";
            return .{ .result = withEnded(refused(try std.fmt.allocPrint(arena, "{s} worktree は削除していません。", .{said})), ended.items) };
        }
    }
    var failed: std.ArrayList([]const u8) = .empty;
    for (inside.own) |id| {
        if ((try sessions.remove(sessions.ctx, arena, id)).ok) try ended.append(arena, id) else try failed.append(arena, id);
    }
    if (failed.items.len != 0) {
        const text = try std.fmt.allocPrint(arena, "終了できないセッションがあるため、worktree は削除していません：{s}", .{try std.mem.join(arena, "、", failed.items)});
        return .{ .result = withEnded(refused(text), ended.items) };
    }
    if (try r.check()) |late| return .{ .result = withEnded(late, ended.items) };
    // One began to start while the others were ended.
    if (unused_ms != null and sessions.starting_inside(sessions.ctx, w.path)) {
        if (ended.items.len == 0) return .{ .used = starting };
        return .{ .result = withEnded(refused(starting ++ " worktree は削除していません。"), ended.items) };
    }
    const warning = worktrees.removeWorktree(arena, s.io, w, force, branch != null, &why) catch |e| switch (e) {
        error.Failed => return .{ .result = withEnded(refused(why), ended.items) },
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
    log("removed worktree {s}{s}{s}{s}{s}", .{
        w.path,
        if (branch != null and warning == null) try std.fmt.allocPrint(arena, " and branch {s}", .{branch.?}) else "",
        if (force) " (forced)" else "",
        if (ended.items.len != 0) try std.fmt.allocPrint(arena, "; ended {d} session(s)", .{ended.items.len}) else "",
        "",
    });
    if (warning) |said| log("{s}", .{said});
    s.forgetFolder(w.path);
    // A worktree made later in the same folder is another one: it does not get this one's name.
    if (s.hub.connected()) sessions.forget_name(sessions.ctx, w.path);
    try s.refreshRepos();
    s.refreshFoldersSoon();
    return .{ .result = .{ .ok = true, .ended = ended.items, .warning = warning } };
}

/// worktree.remove as the Gasho server asks it: removed though it is used.
pub fn removeWorktree(s: *Service, arena: Allocator, path: []const u8, branch: ?[]const u8, force: bool, pushed: []const []const u8) Error!p.CommandResult {
    return switch (try removeWorktreeIf(s, arena, path, branch, force, pushed, null)) {
        .result => |r| r,
        .used => unreachable,
    };
}

/// worktree.remove from the control socket: as from Gasho's screen (no branch deleted, nothing counted as pushed but
/// what a remote has), and the answer also names the worktree's folder and branch, and the sessions that ended.
pub fn controlRemoveWorktree(s: *Service, arena: Allocator, dir: []const u8, force: bool) Error!json.Value {
    var why: []const u8 = "";
    const w = worktrees.removableWorktree(arena, s.io, dir, &why) catch |e| switch (e) {
        error.Failed => return control.failure(arena, why),
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
    const sessions = s.sessions() orelse @panic("unported: the sessions of a worktree, for worktree.remove");
    // Their names as they are before they end: once ended, they are gone from the lists.
    const names = try sessions.names(sessions.ctx, arena);
    const r = try removeWorktree(s, arena, w.path, null, force, &.{});
    var ended: std.ArrayList(json.Value) = .empty;
    for (r.ended orelse &.{}) |id| {
        const name: ?[]const u8 = for (names) |n| {
            if (std.mem.eql(u8, n.id, id)) break n.name;
        } else null;
        try ended.append(arena, if (name) |n|
            try json.from(arena, .{ .sessionId = id, .name = n })
        else
            try json.from(arena, .{ .sessionId = id }));
    }
    const text = p.stringify(arena, r) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return control.failure(arena, "could not answer"),
    };
    var v = json.parse(arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return control.failure(arena, "could not answer"),
    };
    if (v == .object) {
        try v.object.put(arena, "path", .{ .string = w.path });
        if (w.branch) |b| try v.object.put(arena, "branch", .{ .string = b });
        if (ended.items.len != 0) try v.object.put(arena, "endedSessions", try json.from(arena, ended.items));
    }
    return v;
}
