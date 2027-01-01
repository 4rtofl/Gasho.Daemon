// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/trial.rs.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const Why = @import("../base/why.zig").Why;
const hooks = @import("../core/hooks.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const version = @import("../core/daemon.zig").version;
const Test = @import("../session/daemon_test.zig").Test;
const area = @import("update_area.zig");
const install = @import("install.zig");
const self_update = @import("self_update.zig");
const Updater = self_update.Updater;
const Layout = install.Layout;
const contains = @import("test_support.zig").contains;
const t = testing;

const from = "0.41.0";

test "no release channel is kept and the file an older version saved it in is removed" {
    var tmp: fs.TempDir = try .init(t.io, t.allocator, "gasho-trial-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const files = [_][]const u8{
        try std.fs.path.join(a, &.{ tmp.path, "release-channel" }),
        try std.fs.path.join(a, &.{ tmp.path, "release-channel.tmp" }),
    };
    for (files) |f| try Dir.cwd().writeFile(t.io, .{ .sub_path = f, .data = "beta" });
    const other = try std.fs.path.join(a, &.{ tmp.path, "daemon.json" });
    try Dir.cwd().writeFile(t.io, .{ .sub_path = other, .data = "{}" });
    area.forgetChannel(a, t.io, tmp.path);
    for (files) |f| try t.expectError(error.FileNotFound, Dir.cwd().access(t.io, f, .{}));
    try Dir.cwd().access(t.io, other, .{});
    // Nothing there: nothing to say.
    area.forgetChannel(a, t.io, tmp.path);
}

// ---- the daemon and the versions of a test ---------------------------------------------------------------------------

/// A version installed as an update would have installed it: it prints its version.
fn installed(a: Allocator, layout: Layout, v: []const u8) !void {
    const file = try install.binaryIn(a, try install.versionDir(a, layout, v));
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(file).?);
    try util.writeProgram(t.io, file, try std.fmt.allocPrint(a, "#!/bin/sh\necho {s}\n", .{v}));
}

/// `to`, just started as the service by an update from `from`: its start is counted (startOnTrial).
fn onTrial(a: Allocator, dir: []const u8, to: []const u8) !Layout {
    const layout = try install.layoutIn(a, try std.fs.path.join(a, &.{ dir, "daemon" }));
    for ([_][]const u8{ from, to }) |v| try installed(a, layout, v);
    try self_update.switchTo(a, t.io, layout, from);
    try self_update.beginTrial(a, t.io, layout, from, to, 5);
    try t.expectEqual(null, try self_update.startOnTrial(a, t.io, layout, to, 6));
    return layout;
}

fn setupOf(layout: Layout, v: []const u8) self_update.UpdateSetup {
    return .{ .install = .{ .managed = v }, .layout = layout, .service = true, .service_file = null };
}

const Quiet = struct {
    var nothing: u8 = 0;
    fn waiting(_: *anyopaque) usize {
        return 0;
    }
    fn changed(_: *anyopaque) void {}
    fn exit(_: *anyopaque, _: u8) void {}
    fn now(_: *anyopaque) i64 {
        return util.nowMs();
    }
};

fn updaterOf(layout: Layout, v: []const u8, trial_ms: i64) !*Updater {
    const u = try Updater.create(t.allocator, t.io, .{
        .setup = setupOf(layout, v),
        .version = v,
        .node = "node",
        .releases = "http://127.0.0.1:9/not-used",
        .calls = .{ .ctx = &Quiet.nothing, .waiting = Quiet.waiting, .changed = Quiet.changed, .exit = Quiet.exit, .now = Quiet.now },
        .trial_ms = trial_ms,
        .wait = .fromSeconds(5),
        .poll = .fromMilliseconds(10),
    });
    u.load();
    return u;
}

/// How the watch of a trial ends gasho-daemon: here, why is only passed on.
const Ending = struct {
    said: Io.Event = .unset,
    why: []const u8 = "",
    buf: [1024]u8 = undefined,

    fn call(ctx: ?*anyopaque, why: []const u8) void {
        const e: *Ending = @ptrCast(@alignCast(ctx.?));
        const n = @min(why.len, e.buf.len);
        @memcpy(e.buf[0..n], why[0..n]);
        e.why = e.buf[0..n];
        e.said.set(t.io);
    }

    fn end(e: *Ending) area.End {
        return .{ .ctx = e, .call = call };
    }

    fn ended(e: *Ending) bool {
        return e.said.isSet();
    }

    fn wait(e: *Ending) ![]const u8 {
        for (0..1500) |_| {
            if (e.ended()) return e.why;
            try t.io.sleep(.fromMilliseconds(10), .awake);
        }
        return error.TheTrialDidNotEnd;
    }
};

/// The watch of a trial, with what it runs in.
const Watch = struct {
    group: Io.Group = .init,
    f: *area.Failing = undefined,
    ending: Ending = .{},

    fn start(w: *Watch, u: *Updater, limit: Io.Duration) !void {
        w.f = try area.watchTrial(t.allocator, t.io, &w.group, u, limit, w.ending.end());
    }

    fn deinit(w: *Watch) void {
        w.group.cancel(t.io);
        w.f.destroy();
    }
};

/// Why `from`, gone back to at the next start of `to`, says `to` did not start well.
fn wentBackFor(a: Allocator, layout: Layout, to: []const u8) !?[]const u8 {
    const back = try self_update.startOnTrial(a, t.io, layout, to, util.nowMs());
    try t.expectEqualStrings(from, back.?);
    try t.expectEqualStrings(from, (try self_update.currentVersion(a, t.io, layout)).?);
    const u = try updaterOf(layout, from, self_update.trial_ms_default);
    defer u.destroy();
    const info = try u.info(a);
    const back_from = info.rolled_back orelse return null;
    return if (back_from.@"error") |e| try a.dupe(u8, e) else null;
}

/// Another program on a port of 127.0.0.1: it answers anything with 404.
const Answering = struct {
    server: Io.net.Server,
    port: u16,
    group: Io.Group = .init,

    fn start(s: *Answering) !void {
        const address: Io.net.IpAddress = .{ .ip4 = .loopback(0) };
        s.server = try address.listen(t.io, .{});
        s.port = s.server.socket.address.getPort();
        s.group = .init;
        try s.group.concurrent(t.io, serve, .{s});
    }

    fn serve(s: *Answering) Io.Cancelable!void {
        while (true) {
            const stream = s.server.accept(t.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            defer stream.close(t.io);
            var read_buf: [1024]u8 = undefined;
            var reader = stream.reader(t.io, &read_buf);
            _ = reader.interface.peekGreedy(1) catch {};
            var write_buf: [256]u8 = undefined;
            var writer = stream.writer(t.io, &write_buf);
            writer.interface.writeAll("HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n") catch {};
            writer.interface.flush() catch {};
        }
    }

    fn deinit(s: *Answering) void {
        s.group.cancel(t.io);
        s.server.deinit(t.io);
    }
};

/// Whether the trial ends well, waiting for it.
fn confirmed(u: *Updater) !bool {
    for (0..1000) |_| {
        if (!u.onTrial()) return true;
        try t.io.sleep(.fromMilliseconds(10), .awake);
    }
    return false;
}

fn fieldOf(v: json.Value, path: []const []const u8) json.Value {
    var at = v;
    for (path) |p| at = at.get(p) orelse return .null;
    return at;
}

fn textOf(v: json.Value, path: []const []const u8) []const u8 {
    return util.strOf(fieldOf(v, path)) orelse "";
}

// ---- daemon.update ---------------------------------------------------------------------------------------------------

test "gasho-daemon answers daemon.update and tells the Gasho server whether it can be updated" {
    // Built from a clone (as here): not updatable from Gasho.
    {
        var x: Test = undefined;
        try x.init(.{});
        defer x.deinit();
        x.d.emitCapabilities();
        const update = fieldOf(try x.next("capabilities"), &.{"update"});
        try t.expect(!update.get("canUpdate").?.bool);
        try contains(textOf(update, &.{"reason"}), "git pull");
        try x.fromHub(.{ .type = "daemon.update", .requestId = "r1", .version = "9.9.9" });
        const result = try x.next("command.result");
        try t.expectEqualStrings("r1", textOf(result, &.{"requestId"}));
        try t.expect(!fieldOf(result, &.{ "result", "ok" }).bool);
        try contains(textOf(result, &.{ "result", "error" }), "git pull");
    }
    // Installed by service install and run as its service: it can be.
    var x: Test = undefined;
    try x.init(.{});
    defer x.deinit();
    const a = x.alloc();
    const layout = try install.layoutIn(a, try x.path("daemon", .{}));
    try area.startUpdates(x.d, setupOf(layout, version));
    x.d.emitCapabilities();
    const update = fieldOf(try x.next("capabilities"), &.{"update"});
    try t.expect(update.get("canUpdate").?.bool);
    try t.expectEqualStrings("60000", try json.stringifyAlloc(a, update.get("trialMs").?));
    try x.fromHub(.{ .type = "daemon.update", .requestId = "r2", .version = version });
    const result = try x.next("command.result");
    const running = try std.fmt.allocPrint(a, "すでに {s} で動いています。", .{version});
    try t.expectEqualStrings(running, textOf(result, &.{ "result", "error" }));
    // Nothing is waiting to be typed.
    try t.expectEqual(0, area.inputsToType(x.d));

    // gasho-daemon update asks the same on the control socket.
    const status = try area.controlStatus(x.d, a);
    try t.expect(status.get("ok").?.bool);
    try t.expectEqualStrings(version, textOf(status, &.{"version"}));
    try t.expectEqualStrings(layout.root, textOf(status, &.{"home"}));
    try t.expect(fieldOf(status, &.{ "update", "canUpdate" }).bool);
    // gasho-daemon session launch --effort asks it whether session.launch takes an effort level.
    const options = try json.stringifyAlloc(a, status.get("launchOptions").?);
    try t.expectEqualStrings(try json.stringifyAlloc(a, try json.from(a, @as([]const []const u8, &@import("../core/control.zig").launch_options))), options);
    try contains(options, "\"effort\"");

    const req = try json.from(a, .{ .op = "daemon.update", .version = version });
    const started = area.onControl(x.d, a, "daemon.update", req).?;
    try t.expect(!started.get("ok").?.bool);
    try t.expectEqualStrings(running, textOf(started, &.{"error"}));
}

// ---- the trial of a version an update started ------------------------------------------------------------------------

test "a version on trial that fails to start ends at once and the version before says why" {
    // Another gasho-daemon has its hook socket (Daemon.run): gasho-daemon ends with 1.
    {
        var x: Test = undefined;
        try x.init(.{});
        defer x.deinit();
        const a = x.alloc();
        const layout = try onTrial(a, x.dir, version);
        try area.startUpdates(x.d, setupOf(layout, version));
        try t.expect(x.d.system.update.updater.?.onTrial());
        const why = "another gasho-daemon answers on /state/hooks-7741.sock";
        try t.expectEqual(1, area.failedToStart(x.d, why));
        try t.expectEqualStrings(why, (try wentBackFor(a, layout, version)).?);
    }
    // A failure while it starts (a panic, which the panic handler gives to the watch): it ends at once, with why.
    var tmp: fs.TempDir = try .init(t.io, t.allocator, "gasho-trial-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const layout = try onTrial(a, tmp.path, "1.0.1");
    const u = try updaterOf(layout, "1.0.1", self_update.trial_ms_default);
    defer u.destroy();
    var w: Watch = .{};
    try w.start(u, area.trial_start_limit);
    defer w.deinit();
    w.f.fail("repos.json を読めませんでした");
    // Only the first reason counts.
    w.f.fail("another");
    try t.expectEqualStrings("repos.json を読めませんでした", try w.ending.wait());
    try t.expectEqualStrings("repos.json を読めませんでした", (try wentBackFor(a, layout, "1.0.1")).?);
}

test "a version on trial whose start takes longer than the trial is confirmed once it has been up for the trial" {
    var x: Test = undefined;
    try x.init(.{});
    defer x.deinit();
    const a = x.alloc();
    const layout = try onTrial(a, x.dir, "1.0.1");
    const u = try updaterOf(layout, "1.0.1", 200);
    defer u.destroy();
    var w: Watch = .{};
    try w.start(u, area.trial_start_limit);
    defer w.deinit();
    // Past the trial, still starting (as a start that waits for terminals that do not answer): nothing ends it.
    try t.io.sleep(.fromMilliseconds(600), .awake);
    try t.expect(!w.ending.ended());
    try t.expect(u.onTrial());
    // Started, with its hook server answering: confirmed once it has been up for the trial.
    defer x.d.stop();
    try t.expect(try x.d.startHooks());
    try area.started(w.f, &w.group, try hooks.hookSocketOf(a, x.d.cfg.state_dir, x.d.cfg.hook_port));
    try t.expect(try confirmed(u));
    try t.expect(!w.ending.ended());
    try t.expectError(error.FileNotFound, Dir.cwd().access(t.io, layout.trial_file, .{}));
    try t.expectError(error.FileNotFound, Dir.cwd().access(t.io, layout.last_error_file, .{}));
    try t.expectEqualStrings("1.0.1", (try self_update.currentVersion(a, t.io, layout)).?);
}

// 4rtofl/Gasho.Epic#1425
test "a version on trial whose port another program has says so and is confirmed by its hook socket" {
    var x: Test = undefined;
    try x.init(.{});
    defer x.deinit();
    const a = x.alloc();
    const layout = try onTrial(a, x.dir, version);
    var other: Answering = undefined;
    try other.start();
    defer other.deinit();
    x.d.cfg.hook_port = other.port;
    const u = try updaterOf(layout, version, 50);
    defer u.destroy();
    var w: Watch = .{};
    try w.start(u, area.trial_start_limit);
    defer w.deinit();
    defer x.d.stop();
    try t.expect(try x.d.startHooks());
    const status = try area.controlStatus(x.d, a);
    try t.expect(status.get("hookPortError").? == .string);
    try t.expect(status.get("hookSocketError").? == .null);
    try area.started(w.f, &w.group, try hooks.hookSocketOf(a, x.d.cfg.state_dir, other.port));
    try t.expect(try confirmed(u));
    try t.expect(!w.ending.ended());
    try t.expectError(error.FileNotFound, Dir.cwd().access(t.io, layout.last_error_file, .{}));
    try t.expectEqualStrings(version, (try self_update.currentVersion(a, t.io, layout)).?);
}

// 4rtofl/Gasho.Epic#1425
test "a version on trial without its hook socket ends though its port answers and the version before says why" {
    var x: Test = undefined;
    try x.init(.{});
    defer x.deinit();
    const a = x.alloc();
    const layout = try onTrial(a, x.dir, "1.0.1");
    // A state folder whose path leaves no room for a socket's.
    const long: [100]u8 = @splat('x');
    const state = try x.path("{s}", .{@as([]const u8, &long)});
    try Dir.cwd().createDirPath(t.io, state);
    var other: Answering = undefined;
    try other.start();
    defer other.deinit();
    x.d.cfg.state_dir = state;
    x.d.cfg.hook_port = other.port;
    const u = try updaterOf(layout, "1.0.1", 50);
    defer u.destroy();
    var w: Watch = .{};
    try w.start(u, area.trial_start_limit);
    defer w.deinit();
    defer x.d.stop();
    try t.expect(try x.d.startHooks());
    const status = try area.controlStatus(x.d, a);
    try t.expect(status.get("hookSocketError").? == .string);
    const socket = try hooks.hookSocketOf(a, state, other.port);
    try area.started(w.f, &w.group, socket);
    const why = try w.ending.wait();
    const said = try std.fmt.allocPrint(a, "hooks の待ち受け（{s}）が答えませんでした：", .{socket});
    try t.expect(std.mem.startsWith(u8, why, said));
    try t.expect(u.onTrial());
    try Dir.cwd().access(t.io, layout.trial_file, .{});
    try t.expectEqualStrings(why, (try wentBackFor(a, layout, "1.0.1")).?);
}

// 4rtofl/Gasho.Epic#1555: the version on trial has made the HTTP hooks relays; the version it goes back to has no
// `hooks relay`.
test "the HTTP hooks a version on trial replaced are HTTP ones again once it goes back to one without the relay" {
    var x: Test = undefined;
    try x.init(.{});
    defer x.deinit();
    const a = x.alloc();
    const layout = try onTrial(a, x.dir, version);
    var other: Answering = undefined;
    try other.start();
    defer other.deinit();
    const port = other.port;
    x.d.cfg.hook_port = port;
    x.d.system.update.setup = setupOf(layout, version);
    const file = try std.fs.path.join(a, &.{ x.d.cfg.claude_dir, "settings.json" });
    try Dir.cwd().createDirPath(t.io, x.d.cfg.claude_dir);
    const before = try json.from(a, .{ .model = "opus", .hooks = try hooks.httpHooksConfig(a, port, "s3") });
    try Dir.cwd().writeFile(t.io, .{ .sub_path = file, .data = try json.stringifyAlloc(a, before) });

    defer x.d.stop();
    try t.expect(try x.d.startHooks());
    const text = try fs.readFile(a, t.io, file);
    try t.expectEqual(9, (try hooks.installedHookEvents(a, text, port, .command)).len);
    try t.expectEqual(0, (try hooks.installedHookEvents(a, text, port, .http)).len);
    const programs = try hooks.relayPrograms(a, text, port);
    try t.expectEqual(1, programs.len);
    try t.expectEqualStrings(try install.binaryIn(a, layout.current), programs[0]);

    // It ends before it is confirmed; its next start goes back, as main.zig does.
    try t.expectEqualStrings(from, (try self_update.startOnTrial(a, t.io, layout, version, 7)).?);
    hooks.fitHooks(a, t.io, .{ .versions = layout.versions, .current = layout.current }, file, port, "s3", .{});
    const after = try json.parse(a, try fs.readFile(a, t.io, file));
    try t.expect(json.Value.eql(before, after));
}

test "a version on trial whose start does not end in the limit ends and the version before says why" {
    var tmp: fs.TempDir = try .init(t.io, t.allocator, "gasho-trial-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const layout = try onTrial(a, tmp.path, "1.0.1");
    const u = try updaterOf(layout, "1.0.1", self_update.trial_ms_default);
    defer u.destroy();
    // A limit that is short enough to wait for; what it says counts the whole minutes of the limit.
    var w: Watch = .{};
    try w.start(u, .fromMilliseconds(300));
    defer w.deinit();
    try t.expect(!w.ending.ended());
    const why = "起動が0分のうちに終わりませんでした。";
    try t.expectEqualStrings(why, try w.ending.wait());
    try t.expectEqualStrings(why, (try wentBackFor(a, layout, "1.0.1")).?);
    try t.expectEqual(5, @divTrunc(area.trial_start_limit.toSeconds(), 60));
}

// ---- the inputs still to be typed ------------------------------------------------------------------------------------

const launched_mod = @import("../session/launched.zig");

// asleep/tests.rs, but for those waiting for Codex's threads, whose area is not ported.
test "an update waits for the inputs about to be typed not for those a hibernated session keeps" {
    var x: Test = undefined;
    try x.init(.{});
    defer x.deinit();
    const l = try launched_mod.Launched.create(x.c, null, "/nonexistent/gasho-terminal-host");
    x.d.session.launched = l;
    x.c.launched = l;
    const id = "s1";
    {
        l.lock();
        defer l.unlock();
        try l.managed.add(.{ .session_id = id, .pid = 1, .cwd = x.dir, .name = "one", .launched_at = 1 });
        _ = try l.managed.enqueue(id, .{ .id = "r1", .text = "預けた発言" });
    }
    try t.expectEqual(1, area.inputsToType(x.d));
    // Hibernated, the session keeps it (saved with it): not lost with a restart.
    {
        l.lock();
        defer l.unlock();
        l.managed.getPtr(id).?.hibernated = .{ .at = util.nowMs() };
    }
    try t.expectEqual(0, area.inputsToType(x.d));
    // Coming back, it is about to be typed.
    {
        l.lock();
        defer l.unlock();
        try l.asleep.waking.put(l.gpa, id, undefined);
    }
    // Before Launched is destroyed, which frees what is waking.
    defer _ = l.asleep.waking.swapRemove(id);
    try t.expectEqual(1, area.inputsToType(x.d));
}
