// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What session/stopped.zig needs of the automations (daemon/stopped.rs's calls of the Store).

const std = @import("std");
const Allocator = std.mem.Allocator;
const clone = @import("../base/clone.zig").clone;
const Daemon = @import("../core/daemon.zig").Daemon;
const stopped = @import("../session/stopped.zig");
const automations = @import("automations.zig");
const reactions = @import("reactions.zig");
const run = @import("automations_run.zig");

pub fn of(d: *Daemon) stopped.Automations {
    return .{ .ctx = d, .vtable = &vtable };
}

const vtable: stopped.Automations.VTable = .{
    .onStop = onStop,
    .matches = matches,
    .excluded = excluded,
    .done = done,
    .ended = ended,
    .allEnded = allEnded,
    .setEnded = setEnded,
    .asked = asked,
    .setAsked = setAsked,
};

fn daemonOf(ctx: *anyopaque) *Daemon {
    return @ptrCast(@alignCast(ctx));
}

fn onStop(ctx: *anyopaque, a: Allocator, how: @import("../proto/protocol.zig").AutomationSessionState) Allocator.Error![]const stopped.Watching {
    const x = run.lockStore(daemonOf(ctx)) orelse return &.{};
    defer x.release();
    var out: std.ArrayList(stopped.Watching) = .empty;
    for (x.s.automations.items) |h| {
        if (!h.v.enabled) continue;
        const def = automations.definition(h.v) orelse continue;
        const session = switch (def.trigger) {
            .session => |s| s,
            else => continue,
        };
        if (session.state != null and session.state.? != how) continue;
        try out.append(a, .{ .id = try a.dupe(u8, h.v.id), .active_since = h.v.active_since });
    }
    return out.items;
}

fn matches(ctx: *anyopaque, id: []const u8, e: stopped.Event) bool {
    const d = daemonOf(ctx);
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const trigger = trigger: {
        const x = run.lockStore(d) orelse return false;
        defer x.release();
        const v = x.s.byId(id) orelse return false;
        break :trigger clone(a, v.trigger orelse return false) catch return false;
    };
    return automations.matches(a, d.io, trigger, .{
        .key = e.key,
        .kind = .session,
        .at = e.at,
        .title = e.title,
        .state = e.state,
        .body = e.body,
        .session_id = e.session_id,
        .cwd = e.cwd,
    }) catch false;
}

fn excluded(ctx: *anyopaque, cwd: []const u8, session_id: []const u8) bool {
    const d = daemonOf(ctx);
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    if ((reactions.reactionOfFolder(d, a, cwd) catch null) != null) return true;
    return (run.reactionThatStarted(d, a, session_id) catch null) != null;
}

fn done(ctx: *anyopaque, automation: []const u8, key: []const u8) bool {
    const d = daemonOf(ctx);
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const k = automations.Events.key(arena.allocator(), automation, key) catch return false;
    const x = run.lockStore(d) orelse return false;
    defer x.release();
    return x.s.events.done.map.contains(k);
}

fn ended(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?stopped.EndedTurn {
    const x = run.lockStore(daemonOf(ctx)) orelse return null;
    defer x.release();
    const h = x.s.events.ended.map.get(id) orelse return null;
    return try clone(a, h.v);
}

fn allEnded(ctx: *anyopaque, a: Allocator) Allocator.Error![]const stopped.Ended {
    const x = run.lockStore(daemonOf(ctx)) orelse return &.{};
    defer x.release();
    const m = &x.s.events.ended.map;
    const out = try a.alloc(stopped.Ended, m.count());
    for (m.keys(), m.values(), out) |k, h, *o| o.* = .{ .session_id = try a.dupe(u8, k), .turn = try clone(a, h.v) };
    std.mem.sort(stopped.Ended, out, {}, struct {
        fn lt(_: void, p: stopped.Ended, q: stopped.Ended) bool {
            return std.mem.lessThan(u8, p.session_id, q.session_id);
        }
    }.lt);
    return out;
}

fn setEnded(ctx: *anyopaque, id: []const u8, t: ?stopped.EndedTurn) void {
    const x = run.lockStore(daemonOf(ctx)) orelse return;
    defer x.release();
    x.s.events.setEnded(id, t) catch return;
    x.s.saveEvents();
}

fn asked(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?stopped.OpenQuestion {
    const x = run.lockStore(daemonOf(ctx)) orelse return null;
    defer x.release();
    const h = x.s.events.asked.map.get(id) orelse return null;
    return try clone(a, h.v);
}

fn setAsked(ctx: *anyopaque, id: []const u8, q: ?stopped.OpenQuestion) void {
    const x = run.lockStore(daemonOf(ctx)) orelse return;
    defer x.release();
    x.s.events.setAsked(id, q) catch return;
    x.s.saveEvents();
}
