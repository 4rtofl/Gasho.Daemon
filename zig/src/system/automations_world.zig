// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of the automations and the Reactions run on: a daemon of a temporary state folder (session/
//! daemon_test.zig's) with its launched sessions, whose gh is a script that prints `dir/answer.json` and notes its
//! arguments, and whose starts of sessions are recorded in their place.

const std = @import("std");
const t = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const dt = @import("../session/daemon_test.zig");
const launched = @import("../session/launched.zig");
const wiring = @import("../session/wiring.zig");
const area = @import("automations_area.zig");
const run = @import("automations_run.zig");
const am = @import("automations.zig");

const io = t.io;

pub const WORKTREES = [_]protocol.RepoWorktree{ .{ .path = "/w/main", .branch = "main" }, .{ .path = "/w/1", .branch = "feat/1" } };
pub const REGISTERED = [_]protocol.RegisteredRepo{.{
    .path = "/w/main",
    .github = .{ .owner = "O", .name = "R", .url = "https://github.com/O/R" },
    .worktrees = &WORKTREES,
}};

pub const World = struct {
    t: dt.Test,
    started: area.Started,
    chats: area.Chats,
    /// Where the conversations' folders are, under the state folder; null keeps the daemon's own.
    reactions_under: ?[]const u8 = null,

    pub fn init(w: *World) !void {
        w.reactions_under = null;
        try w.t.init(.{});
        w.started = .{ .arena = .init(t.allocator) };
        w.chats = .{ .arena = .init(t.allocator) };
        const gh = try w.t.path("gh", .{});
        try util.writeProgram(io, gh, try std.fmt.allocPrint(w.al(), "#!/bin/sh\necho \"$@\" >> '{0s}/gh-calls'\ncat '{0s}/answer.json'\n", .{w.t.dir}));
        try w.answer("{}");
        try w.setUp();
    }

    /// Gives the daemon of `w` its launched sessions and the automations kept in its folder.
    fn setUp(w: *World) !void {
        const dm = w.d();
        dm.cfg.gh_bin = try w.t.path("gh", .{});
        if (w.reactions_under) |sub| dm.cfg.reactions_dir = try w.t.path("{s}", .{sub});
        const l = try launched.Launched.create(w.t.c, null, "gasho-terminal-host");
        dm.session.launched = l;
        w.t.c.launched = l;
        dm.session.wiring = try wiring.Wiring.create(l);
        try area.init(dm);
        area.attach(dm);
        dm.system.automations.started = &w.started;
        dm.system.automations.test_registered = &REGISTERED;
    }

    pub fn setReactionsDir(w: *World, sub: []const u8) !void {
        w.reactions_under = sub;
        w.d().cfg.reactions_dir = try w.t.path("{s}", .{sub});
    }

    /// A gasho-daemon started again on the same state folder; the starts recorded are forgotten.
    pub fn restart(w: *World) !void {
        w.t.close();
        _ = w.started.arena.reset(.free_all);
        w.started.list = .empty;
        try w.t.open(.{});
        try w.setUp();
    }

    pub fn deinit(w: *World) void {
        w.t.deinit();
        w.started.arena.deinit();
        w.chats.arena.deinit();
    }

    pub fn d(w: *World) *Daemon {
        return w.t.d;
    }

    pub fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    pub fn fmt(w: *World, comptime f: []const u8, args: anytype) []const u8 {
        return std.fmt.allocPrint(w.al(), f, args) catch unreachable;
    }

    pub fn parse(w: *World, source: []const u8) !json.Value {
        return json.parse(w.al(), source);
    }

    pub fn str(w: *World, v: anytype) []const u8 {
        return json.stringifyAlloc(w.al(), json.from(w.al(), v) catch unreachable) catch unreachable;
    }

    /// What gh answers from now on: `data` of its GraphQL.
    pub fn answer(w: *World, data: []const u8) !void {
        try w.t.write(try w.t.path("answer.json", .{}), w.fmt("{{\"data\":{s}}}", .{data}));
    }

    pub fn iso(w: *World, ms: i64) []const u8 {
        var buf: [40]u8 = undefined;
        return w.al().dupe(u8, util.isoTime(&buf, ms)) catch unreachable;
    }

    pub fn ghCalls(w: *World) []const u8 {
        const file = w.t.path("gh-calls", .{}) catch unreachable;
        return fs.readText(w.al(), io, file) catch "";
    }

    pub fn control(w: *World, op: []const u8, req: []const u8) !json.Value {
        return run.onControl(w.d(), w.al(), op, try w.parse(req));
    }

    /// automation.add, which must succeed: the automation it made.
    pub fn add(w: *World, automation: []const u8) !json.Value {
        const r = try w.control("automation.add", w.fmt("{{\"automation\":{s}}}", .{automation}));
        if (!ok(r)) {
            std.debug.print("{s}\n", .{w.str(r)});
            return error.NotAdded;
        }
        return r.get("automation").?;
    }

    pub fn look(w: *World) !void {
        try run.lookAtAutomations(w.d());
    }

    pub fn lookStops(w: *World) !void {
        try run.lookAtStops(w.d());
    }

    pub fn starts(w: *World) []const area.Started.Item {
        return w.started.list.items;
    }

    /// The runs, the latest first.
    pub fn runs(w: *World) []const am.Run {
        const x = run.lockStore(w.d()).?;
        defer x.release();
        return x.s.runsOf(w.al(), null, 500) catch unreachable;
    }

    pub fn store(w: *World) run.Locked {
        return run.lockStore(w.d()).?;
    }

    /// Changes the automation `i` as `f` says.
    pub fn edit(w: *World, i: usize, ctx: anytype, f: fn (@TypeOf(ctx), *am.Automation) void) !void {
        const x = w.store();
        defer x.release();
        var v = x.s.automations.items[i].v;
        f(ctx, &v);
        try x.s.replace(i, v);
    }

    /// The last message of the type `kind` sent; what was sent before is dropped.
    pub fn lastOf(w: *World, kind: []const u8) !json.Value {
        try w.t.drain();
        var found: ?json.Value = null;
        for (w.t.inbox.items) |m| {
            if (std.mem.eql(u8, util.strOf(m.get("type")) orelse "", kind)) found = m;
        }
        w.t.inbox.clearRetainingCapacity();
        return found orelse error.NotSent;
    }
};

pub fn ok(r: json.Value) bool {
    return json.Value.asBool(r.get("ok")) == true;
}

/// The value at the keys of `path`, separated by "."; a number is an index. Null when not there.
pub fn at(v: json.Value, path: []const u8) json.Value {
    var x = v;
    var it = std.mem.splitScalar(u8, path, '.');
    while (it.next()) |k| {
        if (std.fmt.parseInt(usize, k, 10)) |i| {
            const list = json.Value.asArray(x) orelse return .null;
            if (i >= list.len) return .null;
            x = list[i];
        } else |_| x = x.get(k) orelse return .null;
    }
    return x;
}

pub fn text(v: json.Value, path: []const u8) []const u8 {
    return util.strOf(at(v, path)) orelse "";
}
