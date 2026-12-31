// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The working servers with their sessions and worktrees, as gasho-hub told them (plugin-host/src/world.rs). What is
//! read is copied out under the lock.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const protocol = @import("../../proto/protocol.zig");
const values = @import("../wasm/values.zig");

const Error = Allocator.Error;

pub const World = struct {
    mutex: Io.Mutex = .init,
    /// Of the lists held now.
    arena: ?std.heap.ArenaAllocator = null,
    machines: []const protocol.HubPartMachine = &.{},
    sessions: []const protocol.HubPartSession = &.{},
    worktrees: []const protocol.HubPartWorktree = &.{},
    /// The JSON of each list, to tell what changed.
    last: ?[3][]const u8 = null,

    pub fn deinit(w: *World) void {
        if (w.arena) |*a| a.deinit();
        w.arena = null;
    }

    pub const Changed = struct { machines: bool, sessions: bool, worktrees: bool };

    /// Takes the lists (and the arena they are in). What changed since the last ones.
    pub fn update(
        w: *World,
        io: Io,
        arena: std.heap.ArenaAllocator,
        machines: []const protocol.HubPartMachine,
        sessions: []const protocol.HubPartSession,
        worktrees: []const protocol.HubPartWorktree,
    ) Changed {
        var owned = arena;
        const a = owned.allocator();
        const now: ?[3][]const u8 = .{
            protocol.stringify(a, machines) catch "",
            protocol.stringify(a, sessions) catch "",
            protocol.stringify(a, worktrees) catch "",
        };
        w.mutex.lockUncancelable(io);
        defer w.mutex.unlock(io);
        const changed: Changed = if (w.last) |was| .{
            .machines = !std.mem.eql(u8, was[0], now.?[0]),
            .sessions = !std.mem.eql(u8, was[1], now.?[1]),
            .worktrees = !std.mem.eql(u8, was[2], now.?[2]),
        } else .{ .machines = true, .sessions = true, .worktrees = true };
        if (w.arena) |*old| old.deinit();
        w.arena = owned;
        w.machines = machines;
        w.sessions = sessions;
        w.worktrees = worktrees;
        w.last = now;
        return changed;
    }

    pub fn session(w: *World, io: Io, arena: Allocator, machine: ?[]const u8, id: ?[]const u8) Error!?values.Session {
        const want = id orelse return null;
        w.mutex.lockUncancelable(io);
        defer w.mutex.unlock(io);
        for (w.sessions) |s| {
            if (!std.mem.eql(u8, s.session_id, want)) continue;
            if (machine) |m| if (!std.mem.eql(u8, s.machine, m)) continue;
            return try sessionOf(arena, s);
        }
        return null;
    }

    pub fn worktree(w: *World, io: Io, arena: Allocator, machine: ?[]const u8, path: ?[]const u8) Error!?values.Worktree {
        const want = path orelse return null;
        w.mutex.lockUncancelable(io);
        defer w.mutex.unlock(io);
        for (w.worktrees) |t| {
            if (!std.mem.eql(u8, t.path, want)) continue;
            if (machine) |m| if (!std.mem.eql(u8, t.machine, m)) continue;
            return try worktreeOf(arena, t);
        }
        return null;
    }

    pub fn allSessions(w: *World, io: Io, arena: Allocator) Error!json.Value {
        w.mutex.lockUncancelable(io);
        defer w.mutex.unlock(io);
        var out: json.Array = .empty;
        for (w.sessions) |s| try out.append(arena, try values.session(arena, try sessionOf(arena, s)));
        return .{ .array = out };
    }

    pub fn allWorktrees(w: *World, io: Io, arena: Allocator) Error!json.Value {
        w.mutex.lockUncancelable(io);
        defer w.mutex.unlock(io);
        var out: json.Array = .empty;
        for (w.worktrees) |t| try out.append(arena, try values.worktree(arena, try worktreeOf(arena, t)));
        return .{ .array = out };
    }

    /// The working servers as the plugin `plugin` sees them (daemons.all).
    pub fn servers(w: *World, io: Io, arena: Allocator, plugin: []const u8) Error!json.Value {
        w.mutex.lockUncancelable(io);
        defer w.mutex.unlock(io);
        var out: json.Array = .empty;
        for (w.machines) |m| {
            var agents: json.Array = .empty;
            for (m.agents orelse &.{}) |a| try agents.append(arena, try agentOf(arena, a));
            const version: json.Value = if (m.plugins.get(plugin)) |v| try dupe(arena, v) else .null;
            try out.append(arena, try values.resource(arena, 0, &.{
                .{ "machine", try json.from(arena, .{ .id = try arena.dupe(u8, m.id), .name = try arena.dupe(u8, m.name) }) },
                .{ "online", .{ .bool = m.online } },
                .{ "plugin-version", version },
                .{ "agents", .{ .array = agents } },
                .{ "profiles", try values.strings(arena, try dupeAll(arena, m.profiles orelse &.{})) },
            }));
        }
        return .{ .array = out };
    }

    fn agentOf(arena: Allocator, a: protocol.HubPartAgent) Error!json.Value {
        var models: json.Array = .empty;
        for (a.models) |m| {
            try models.append(arena, try values.resource(arena, 0, &.{
                .{ "id", try dupe(arena, m.id) },
                .{ "name", try dupe(arena, m.name) },
                .{ "efforts", try values.strings(arena, try dupeAll(arena, m.efforts)) },
                .{ "default-effort", if (m.default_effort) |e| try dupe(arena, e) else .null },
            }));
        }
        return values.resource(arena, 0, &.{
            .{ "id", try dupe(arena, a.id) },
            .{ "status", try dupe(arena, a.status) },
            .{ "can-launch", .{ .bool = a.can_launch } },
            .{ "operations", try values.strings(arena, try dupeAll(arena, a.operations)) },
            .{ "models", .{ .array = models } },
        });
    }
};

fn dupe(arena: Allocator, s: []const u8) Error!json.Value {
    return .{ .string = try arena.dupe(u8, s) };
}

fn dupeOpt(arena: Allocator, s: ?[]const u8) Error!?[]const u8 {
    return if (s) |x| try arena.dupe(u8, x) else null;
}

fn dupeAll(arena: Allocator, list: []const []const u8) Error![]const []const u8 {
    const out = try arena.alloc([]const u8, list.len);
    for (out, list) |*o, s| o.* = try arena.dupe(u8, s);
    return out;
}

fn repoOf(arena: Allocator, g: ?protocol.GitHubRepo) Error!?values.Repo {
    const r = g orelse return null;
    return .{ .owner = try arena.dupe(u8, r.owner), .name = try arena.dupe(u8, r.name) };
}

fn time(ms: ?i64) ?u64 {
    return std.math.cast(u64, ms orelse return null);
}

fn count(n: ?i64) u32 {
    return std.math.cast(u32, @max(n orelse 0, 0)) orelse std.math.maxInt(u32);
}

pub fn sessionOf(arena: Allocator, s: protocol.HubPartSession) Error!values.Session {
    const known = [_][]const u8{ "idle", "busy", "waiting" };
    var status: []const u8 = "unknown";
    for (known) |k| if (std.mem.eql(u8, k, s.status)) {
        status = k;
    };
    var repos: std.ArrayList(values.RepoOf) = .empty;
    for (s.repos orelse &.{}) |r| {
        const dir = if (r.dir) |d|
            try arena.dupe(u8, d)
        else
            try std.fmt.allocPrint(arena, "{s}/{s}", .{ std.mem.trimEnd(u8, s.cwd, "/"), r.path });
        try repos.append(arena, .{
            .path = try arena.dupe(u8, r.path),
            .dir = dir,
            .github = try repoOf(arena, r.github),
            .branch = try dupeOpt(arena, r.branch),
        });
    }
    const name: ?[]const u8 = if (s.name) |n| (if (n.len > 0) try arena.dupe(u8, n) else null) else null;
    const title: ?[]const u8 = if (s.title) |t| (if (t.len > 0) try arena.dupe(u8, t) else null) else null;
    return .{
        .id = try arena.dupe(u8, s.session_id),
        .machine = try arena.dupe(u8, s.machine),
        .agent = try arena.dupe(u8, s.agent orelse "claude"),
        .cwd = try arena.dupe(u8, s.cwd),
        .name = name,
        .managed = s.managed orelse false,
        .profile = try dupeOpt(arena, s.profile),
        .status = status,
        .github = try repoOf(arena, s.github),
        .branch = try dupeOpt(arena, s.git_branch),
        .repos = repos.items,
        .title = title,
        .started_at = time(s.started_at),
        .last_activity_at = time(s.last_activity_at),
        .pending_inputs = count(s.pending_inputs),
        .background = count(s.background),
        .awaiting = try dupeOpt(arena, s.awaiting),
        .previous_ids = try dupeAll(arena, s.previous_session_ids orelse &.{}),
        .model = try dupeOpt(arena, s.model),
    };
}

pub fn worktreeOf(arena: Allocator, t: protocol.HubPartWorktree) Error!values.Worktree {
    return .{
        .machine = try arena.dupe(u8, t.machine),
        .path = try arena.dupe(u8, t.path),
        .branch = try dupeOpt(arena, t.branch),
        .repo = try dupeOpt(arena, t.repo),
        .github = try repoOf(arena, t.github),
        .sessions = try dupeAll(arena, t.sessions),
    };
}
