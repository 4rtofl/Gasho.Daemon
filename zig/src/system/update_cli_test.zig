// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// update_cli/tests.rs: `gasho-daemon update` against a made-up daemon: its answers on the control socket are given in
// order, and the files of the layout (current, trial.json, rollback.json) are written as the daemons would.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const install = @import("install.zig");
const self_update = @import("self_update.zig");
const update_cli = @import("update_cli.zig");
const Layout = install.Layout;
const t = std.testing;
const eql = t.expectEqualStrings;
const contains = @import("test_support.zig").contains;

/// An answer to daemon.status: JSON, or why nothing answers.
const Answer = union(enum) { ok: []const u8, err: []const u8 };

const Daemon = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    layout: Layout,
    /// The answers to daemon.status, in order; past the last, the last again.
    statuses: []const Answer = &.{},
    next: usize = 0,
    /// The answer to daemon.update.
    started: []const u8 = "{\"ok\":true}",
    asked: std.ArrayList(json.Value) = .empty,
    /// How many times the latest release was looked up.
    looked_up: usize = 0,
    latest_answer: Answer = .{ .ok = "" },
    out: std.ArrayList([]const u8) = .empty,
    /// Run at each wait, as time goes by (the daemons write their files).
    tick: ?*const fn (d: *Daemon) anyerror!void = null,

    fn init(d: *Daemon) !void {
        d.* = .{ .arena = .init(t.allocator), .dir = try fs.TempDir.init(t.io, t.allocator, "gasho-update-cli-"), .layout = undefined };
        d.layout = try install.layoutIn(d.arena.allocator(), d.dir.path);
    }

    fn deinit(d: *Daemon) void {
        d.dir.deinit();
        d.arena.deinit();
    }

    fn answers(d: *Daemon, statuses: []const Answer) void {
        d.statuses = statuses;
        d.next = 0;
        d.asked = .empty;
        d.out = .empty;
        d.looked_up = 0;
        d.tick = null;
        d.started = "{\"ok\":true}";
    }

    fn status(d: *Daemon, version: []const u8, update: []const u8) !Answer {
        return .{ .ok = try std.fmt.allocPrint(d.arena.allocator(), "{{\"ok\":true,\"version\":\"{s}\",\"home\":\"{s}\",\"update\":{s}}}", .{ version, d.layout.root, update }) };
    }

    fn list(d: *Daemon, statuses: []const Answer) ![]const Answer {
        return d.arena.allocator().dupe(Answer, statuses);
    }

    fn request(ctx: *anyopaque, arena: Allocator, req: json.Value, why: *Why) update_cli.Error!json.Value {
        const d: *Daemon = @ptrCast(@alignCast(ctx));
        const a = d.arena.allocator();
        try d.asked.append(a, json.parse(a, try std.fmt.allocPrint(a, "{f}", .{req})) catch return why.fail(arena, "bad request", .{}));
        const text = if (std.mem.eql(u8, json.Value.asString(req.get("op")).?, "daemon.update")) d.started else switch (d.statuses[@min(d.next, d.statuses.len - 1)]) {
            .ok => |x| x,
            .err => |e| {
                d.next += 1;
                return why.fail(arena, "{s}", .{e});
            },
        };
        if (!std.mem.eql(u8, json.Value.asString(req.get("op")).?, "daemon.update")) d.next += 1;
        return json.parse(arena, text) catch return why.fail(arena, "bad test answer", .{});
    }

    fn latest(ctx: *anyopaque, arena: Allocator, why: *Why) update_cli.Error!?[]const u8 {
        const d: *Daemon = @ptrCast(@alignCast(ctx));
        d.looked_up += 1;
        return switch (d.latest_answer) {
            .ok => |v| if (v.len == 0) null else v,
            .err => |e| why.fail(arena, "{s}", .{e}),
        };
    }

    fn print(ctx: *anyopaque, line: []const u8) void {
        const d: *Daemon = @ptrCast(@alignCast(ctx));
        const a = d.arena.allocator();
        d.out.append(a, a.dupe(u8, line) catch return) catch {};
    }

    fn sleep(ctx: *anyopaque, _: Io.Duration) error{Canceled}!void {
        const d: *Daemon = @ptrCast(@alignCast(ctx));
        if (d.tick) |f| f(d) catch {};
    }

    fn now(_: *anyopaque) i64 {
        return 10;
    }

    fn run(d: *Daemon, args: []const []const u8, latest_release: Answer, why: *Why) !u8 {
        d.latest_answer = latest_release;
        const c: update_cli.CliIo = .{
            .ctx = d,
            .request = request,
            .latest = latest,
            .out = print,
            .sleep = sleep,
            .now = now,
            .install_command = "curl -fsSL https://r/install.sh | sh",
            .releases = "https://r",
            .log_hint = "journalctl --user -u gasho-daemon -n 100",
            .poll = .fromSeconds(1),
            .switch_wait = .fromSeconds(30),
        };
        return update_cli.updateCommand(d.arena.allocator(), t.io, args, &c, why);
    }

    /// The failure of a run.
    fn fails(d: *Daemon, args: []const []const u8, latest_release: Answer) ![]const u8 {
        var why: Why = .{};
        try t.expectError(error.Failed, d.run(args, latest_release, &why));
        return why.text;
    }

    fn installed(d: *Daemon, v: []const u8) !void {
        try Dir.cwd().createDirPath(t.io, try install.versionDir(d.arena.allocator(), d.layout, v));
    }

    fn switchTo(d: *Daemon, v: []const u8) !void {
        try self_update.switchTo(d.arena.allocator(), t.io, d.layout, v);
    }

    fn expectAsked(d: *Daemon, i: usize, expected: []const u8) !void {
        try t.expect(d.asked.items[i].eql(try json.parse(d.arena.allocator(), expected)));
    }

    fn lastLine(d: *Daemon) []const u8 {
        return d.out.items[d.out.items.len - 1];
    }
};

fn expectOut(d: *Daemon, expected: []const []const u8) !void {
    try t.expectEqual(expected.len, d.out.items.len);
    for (expected, d.out.items) |e, x| try eql(e, x);
}

const updatable = "{\"canUpdate\":true,\"trialMs\":1000}";

fn progress(comptime version: []const u8, comptime step: []const u8) []const u8 {
    return "{\"canUpdate\":true,\"trialMs\":1000,\"progress\":{\"version\":\"" ++ version ++ "\",\"step\":\"" ++ step ++ "\",\"at\":5}}";
}

const no_release: Answer = .{ .ok = "" };

test "a_daemon_that_does_not_run_as_the_service_is_not_updated_and_install_sh_is_named" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    d.answers(&.{.{ .err = "gasho-daemon is not running: nothing answers on /x/control.sock" }});
    var e = try d.fails(&.{"1.0.1"}, no_release);
    try t.expect(std.mem.startsWith(u8, e, "gasho-daemon is not running"));
    try t.expect(std.mem.endsWith(u8, e, "\n  curl -fsSL https://r/install.sh | sh"));

    d.answers(try d.list(&.{try d.status("1.0.0", "{\"canUpdate\":false,\"reason\":\"常駐させずに動かしているので、Gasho からは更新できません。\",\"command\":\"curl … | sh\"}")}));
    e = try d.fails(&.{"1.0.1"}, no_release);
    try eql("常駐させずに動かしているので、Gasho からは更新できません。\n  curl … | sh", e);
    // No update was asked for.
    try t.expectEqual(1, d.asked.items.len);

    for ([_][]const []const u8{ &.{"latest"}, &.{"1.0"}, &.{ "1.0.1", "1.0.2" }, &.{"--now"} }) |bad| _ = try d.fails(bad, no_release);
}

test "without_a_version_it_takes_the_latest_release_and_without_one_it_says_to_name_the_version" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    const statuses = try d.list(&.{try d.status("1.0.1", updatable)});
    d.answers(statuses);
    var e = try d.fails(&.{}, no_release);
    try t.expect(std.mem.startsWith(u8, e, "no release is the latest yet at https://r/latest.json"));
    e = try d.fails(&.{}, .{ .err = "https://r/latest.json を読めませんでした：HTTP 500" });
    try contains(e, "HTTP 500");

    // The latest runs already.
    var why: Why = .{};
    try t.expectEqual(0, try d.run(&.{}, .{ .ok = "1.0.1" }, &why));
    try expectOut(&d, &.{"gasho-daemon 1.0.1 runs already"});
    try t.expectEqual(3, d.looked_up);
}

fn switches(d: *Daemon) anyerror!void {
    try d.installed("1.0.2");
    try d.switchTo("1.0.2");
}

// 4rtofl/Gasho.Daemon#343: there is one version of gasho-daemon, always the latest. The channel an older gasho-daemon
// says in daemon.status changes nothing: the latest release is the one of latest.json.
test "whatever_channel_an_older_daemon_says_it_takes_the_latest_release" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    const a = d.arena.allocator();
    for ([_][]const u8{ "stable", "beta", "nightly" }) |channel| {
        const s = try d.status("1.0.1", updatable);
        const on_channel: Answer = .{ .ok = try std.fmt.allocPrint(a, "{{\"channel\":\"{s}\",{s}", .{ channel, s.ok[1..] }) };
        d.answers(try d.list(&.{on_channel}));
        const e = try d.fails(&.{}, no_release);
        try t.expect(std.mem.startsWith(u8, e, "no release is the latest yet at https://r/latest.json"));
        try t.expect(std.mem.indexOf(u8, e, "stable") == null);

        d.answers(try d.list(&.{ on_channel, .{ .err = "ended" } }));
        d.tick = switches;
        var why: Why = .{};
        _ = d.run(&.{}, .{ .ok = "1.0.2" }, &why) catch {};
        try d.expectAsked(1, "{\"op\":\"daemon.update\",\"version\":\"1.0.2\"}");
        try t.expectEqual(1, d.looked_up);
    }
}

test "a_latest_release_older_than_the_version_that_runs_is_no_update_but_a_named_one_is" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    var why: Why = .{};
    // A version put in by hand, newer than the latest release.
    const s = try d.list(&.{try d.status("1.2.0", updatable)});
    d.answers(s);
    try t.expectEqual(0, try d.run(&.{}, .{ .ok = "1.1.9" }, &why));
    try expectOut(&d, &.{"gasho-daemon 1.2.0 runs, which is newer than the latest release (1.1.9): it stays at 1.2.0 until a newer one is out"});
    // No update was asked for.
    try t.expectEqual(1, d.asked.items.len);
    d.answers(s);
    // 1.10.0 is newer than 1.2.0.
    _ = d.run(&.{}, .{ .ok = "1.10.0" }, &why) catch {};
    try eql("daemon.update", json.Value.asString(d.asked.items[1].get("op")).?);

    // A version named goes back to it: the way back by hand.
    d.answers(try d.list(&.{ s[0], .{ .err = "ended" } }));
    _ = d.run(&.{"1.1.9"}, .{ .ok = "1.2.0" }, &why) catch {};
    try d.expectAsked(1, "{\"op\":\"daemon.update\",\"version\":\"1.1.9\"}");
    // The latest was not looked up.
    try t.expectEqual(0, d.looked_up);
}

fn switchesToNext(d: *Daemon) anyerror!void {
    try d.installed("1.0.1");
    try d.switchTo("1.0.1");
}

test "it_says_each_step_and_ends_with_0_once_the_new_version_is_confirmed" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    try d.installed("1.0.0");
    try d.switchTo("1.0.0");
    d.answers(try d.list(&.{
        try d.status("1.0.0", updatable),
        try d.status("1.0.0", progress("1.0.1", "install")),
        try d.status("1.0.0", progress("1.0.1", "install")),
        try d.status("1.0.0", progress("1.0.1", "check")),
        try d.status("1.0.0", progress("1.0.1", "wait")),
        try d.status("1.0.0", progress("1.0.1", "restart")),
    }));
    // The daemon switched `current`; the new version is confirmed at once (no trial.json is left).
    d.tick = switchesToNext;
    var why: Why = .{};
    try t.expectEqual(0, try d.run(&.{"1.0.1"}, no_release, &why));
    try expectOut(&d, &.{
        "updating gasho-daemon 1.0.0 to 1.0.1",
        "installing gasho-daemon 1.0.1 (downloading it unless it is installed)",
        "checking that gasho-daemon 1.0.1 starts",
        "waiting for the inputs still to be typed into sessions",
        "switched to gasho-daemon 1.0.1; the service starts it",
        "waiting for gasho-daemon 1.0.1 to start and be confirmed (its trial takes 1 s; up to 121 s)",
        "gasho-daemon 1.0.1 runs and is confirmed",
    });
    try d.expectAsked(1, "{\"op\":\"daemon.update\",\"version\":\"1.0.1\"}");
}

test "a_failed_update_ends_with_1_and_says_why" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    const failed = "{\"canUpdate\":true,\"trialMs\":1000,\"failed\":{\"version\":\"1.0.1\",\"error\":\"… の SHA-256 が manifest.json と合いません\",\"at\":11}}";
    // A failure from before this update is not this one's.
    const old = "{\"canUpdate\":true,\"trialMs\":1000,\"failed\":{\"version\":\"1.0.1\",\"error\":\"old\",\"at\":9},\"progress\":{\"version\":\"1.0.1\",\"step\":\"install\",\"at\":10}}";
    d.answers(try d.list(&.{ try d.status("1.0.0", updatable), try d.status("1.0.0", old), try d.status("1.0.0", failed) }));
    var why: Why = .{};
    try t.expectEqual(1, try d.run(&.{"1.0.1"}, no_release, &why));
    try eql("gasho-daemon 1.0.0 did not update to 1.0.1: … の SHA-256 が manifest.json と合いません", d.lastLine());

    // Refused at once (an update under way, a version not from the releases).
    d.answers(try d.list(&.{try d.status("1.0.0", updatable)}));
    d.started = "{\"ok\":false,\"error\":\"1.0.2 に更新している途中です。\"}";
    try eql("gasho-daemon 1.0.0 did not update to 1.0.1: 1.0.2 に更新している途中です。", try d.fails(&.{"1.0.1"}, no_release));
}

fn rollsBack(d: *Daemon) anyerror!void {
    try fs.write(t.io, d.layout.rollback_file, "{\"from\":\"1.0.1\",\"to\":\"1.0.0\",\"error\":\"verification build: stopping 3 s after the start\",\"at\":20}", .{});
}

test "a_new_version_that_goes_back_by_itself_ends_with_1_and_one_not_settled_with_2" {
    var d: Daemon = undefined;
    try d.init();
    defer d.deinit();
    const a = d.arena.allocator();
    try d.installed("1.0.0");
    try d.switchTo("1.0.0");
    // The daemon ends as it switches: nothing answers, and `current` is the new version, on trial.
    d.answers(try d.list(&.{ try d.status("1.0.0", updatable), try d.status("1.0.0", progress("1.0.1", "check")), .{ .err = "gasho-daemon is not running" } }));
    // The daemon switched as it reported "check" (the steps after it went unseen).
    try d.installed("1.0.1");
    try self_update.beginTrial(a, t.io, d.layout, "1.0.0", "1.0.1", 11);
    // Then the new version goes back by itself (it would switch `current` back, too).
    d.tick = rollsBack;
    var why: Why = .{};
    try t.expectEqual(1, try d.run(&.{"1.0.1"}, no_release, &why));
    var said = false;
    for (d.out.items) |line| {
        if (std.mem.eql(u8, line, "switched to gasho-daemon 1.0.1; the service starts it")) said = true;
    }
    try t.expect(said);
    try eql("gasho-daemon 1.0.1 did not start well, so it went back to 1.0.0: verification build: stopping 3 s after the start", d.out.items[d.out.items.len - 2]);
    try eql("see the log: journalctl --user -u gasho-daemon -n 100", d.lastLine());

    // The daemon never gets to the switch.
    try Dir.cwd().deleteFile(t.io, d.layout.rollback_file);
    try d.switchTo("1.0.0");
    d.answers(try d.list(&.{ try d.status("1.0.0", updatable), try d.status("1.0.0", progress("1.0.1", "wait")) }));
    try t.expectEqual(2, try d.run(&.{"1.0.1"}, no_release, &why));
    try contains(d.lastLine(), "has not switched to 1.0.1 yet");
}
