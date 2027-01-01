// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 自動処理と Reactions の部の口（daemon/automations.rs・daemon/reactions.rs）。

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const task = @import("../base/task.zig");
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const automations = @import("automations.zig");
const run = @import("automations_run.zig");
const reactions = @import("reactions.zig");
const stops = @import("automations_stops.zig");

/// The tests' stand-in for starting a session: what would have been started (folder, name, prompt, chrome).
pub const Started = struct {
    arena: std.heap.ArenaAllocator,
    list: std.ArrayList(Item) = .empty,

    pub const Item = struct { cwd: []const u8, name: []const u8, prompt: []const u8, chrome: bool };

    pub fn add(s: *Started, gpa: Allocator, cwd: []const u8, name: []const u8, prompt: []const u8, chrome: bool) Allocator.Error!void {
        _ = gpa;
        const a = s.arena.allocator();
        try s.list.append(a, .{ .cwd = try a.dupe(u8, cwd), .name = try a.dupe(u8, name), .prompt = try a.dupe(u8, prompt), .chrome = chrome });
    }
};

/// The tests' stand-in for the sessions of the conversations: those started (folder, name, opened again from), those
/// removed, and the automation each was said to be the conversation of while it started.
pub const Chats = struct {
    arena: std.heap.ArenaAllocator,
    list: std.ArrayList(Item) = .empty,
    removed: std.ArrayList([]const u8) = .empty,
    views: std.ArrayList(?[]const u8) = .empty,

    pub const Item = struct { dir: []const u8, name: []const u8, resume_from: ?[]const u8 };

    pub fn standIn(c: *Chats, d: *Daemon, scratch: Allocator, dir: []const u8, name: []const u8, resume_from: ?[]const u8) run.Error![]const u8 {
        const a = c.arena.allocator();
        try c.list.append(a, .{ .dir = try a.dupe(u8, dir), .name = try a.dupe(u8, name), .resume_from = if (resume_from) |x| try a.dupe(u8, x) else null });
        const id = try std.fmt.allocPrint(scratch, "chat{d}", .{c.list.items.len});
        const l = run.launchedOf(d) orelse return id;
        const terminal = try std.fmt.allocPrint(scratch, "t-{s}", .{id});
        {
            l.lock();
            defer l.unlock();
            try l.managed.add(.init(id, terminal, 1, dir, name));
        }
        var one = [_]protocol.SessionInfo{@import("../session/state.zig").newSession(.{ .session_id = id, .cwd = dir })};
        const shown = @import("../session/launch.zig").view(l, scratch, &one);
        const said: ?[]const u8 = if (shown.len > 0) (if (shown[0].automation_id) |x| try a.dupe(u8, x) else null) else null;
        {
            l.lock();
            defer l.unlock();
            l.managed.remove(id);
        }
        try c.views.append(a, said);
        return id;
    }
};

pub const State = struct {
    /// The automations, their runs and the events done with (under `mutex`). Null before `init`.
    store: ?automations.Store = null,
    mutex: Io.Mutex = .init,
    /// A look at GitHub is under way: the next one waits for the one after.
    looking: std.atomic.Value(bool) = .init(false),
    /// …and one at the sessions that stopped: apart, for someone waits for those, and GitHub may answer late.
    looking_at_stops: std.atomic.Value(bool) = .init(false),
    /// The sessions of both are started one at a time, so that together they keep to the day's limit.
    starting: Io.Mutex = .init,
    /// The list as last sent to the Gasho server (under `sent_mutex`): the same is not sent again.
    sent: std.ArrayList(u8) = .empty,
    sent_mutex: Io.Mutex = .init,
    /// The sessions of the conversations are started or opened again one at a time.
    chatting: Io.Mutex = .init,
    /// The automations being made (automation.create) while their conversation's session starts: id → name.
    making: std.array_hash_map.String([]const u8) = .empty,
    making_mutex: Io.Mutex = .init,
    // What the tests put in place of real sessions and repositories.
    started: ?*Started = null,
    chats: ?*Chats = null,
    test_registered: ?[]const protocol.RegisteredRepo = null,

    pub fn addMaking(s: *State, d: *Daemon, id: []const u8, name: []const u8) Allocator.Error!void {
        s.making_mutex.lockUncancelable(d.io);
        defer s.making_mutex.unlock(d.io);
        const k = try d.gpa.dupe(u8, id);
        errdefer d.gpa.free(k);
        const v = try d.gpa.dupe(u8, name);
        errdefer d.gpa.free(v);
        try s.making.put(d.gpa, k, v);
    }

    pub fn removeMaking(s: *State, d: *Daemon, id: []const u8) void {
        s.making_mutex.lockUncancelable(d.io);
        defer s.making_mutex.unlock(d.io);
        const i = s.making.getIndex(id) orelse return;
        const k = s.making.keys()[i];
        const v = s.making.values()[i];
        _ = s.making.orderedRemoveAt(i);
        d.gpa.free(k);
        d.gpa.free(v);
    }
};

pub fn init(d: *Daemon) !void {
    d.system.automations.store = try automations.Store.load(d.gpa, d.io, d.cfg.automationsStateDir());
}

/// The session area's side is there by now (every area's init ran): the sessions that stopped are told to the
/// automations, and both looks start.
pub fn start(d: *Daemon) !void {
    attach(d);
    try task.every(d.io, &d.tasks, run.AUTOMATIONS_EVERY, run.lookAtAutomations, .{d});
    try task.every(d.io, &d.tasks, run.AUTOMATIONS_EVERY, run.lookAtStops, .{d});
}

/// Gives the sessions that stopped their automations.
pub fn attach(d: *Daemon) void {
    if (d.session.launched) |l| l.automations = stops.of(d);
}

pub fn stop(d: *Daemon) void {
    _ = d;
}

pub fn deinit(d: *Daemon) void {
    const s = &d.system.automations;
    if (s.store) |*x| x.deinit();
    s.store = null;
    s.sent.deinit(d.gpa);
    s.sent = .empty;
    for (s.making.keys(), s.making.values()) |k, v| {
        d.gpa.free(k);
        d.gpa.free(v);
    }
    s.making.deinit(d.gpa);
    s.making = .empty;
}

pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    _ = d;
    _ = arena;
    c.can_automations = true;
    c.can_reactions = true;
}

pub fn onReady(d: *Daemon) void {
    run.forgetSent(d);
}

/// daemon.rs on_ready: the list is told after the capabilities.
pub fn afterCapabilities(d: *Daemon) void {
    run.emitAutomations(d);
}

pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"automation.set", .@"automation.runs" => {
            _ = run.onMessage(d, in.msg);
            in.deinit();
            return true;
        },
        else => return reactions.onMessage(d, in),
    }
}

pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    if (!std.mem.startsWith(u8, op, "automation.")) return null;
    return run.onControl(d, arena, op, req);
}
