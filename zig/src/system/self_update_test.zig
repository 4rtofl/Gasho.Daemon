// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// self_update/tests.rs: updating gasho-daemon from Gasho. The versions are downloaded from a stand-in for the releases
// on 127.0.0.1 (release_fake.zig), into a layout in a temporary folder; no process ends.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const codec = @import("../proto/codec.zig");
const protocol = @import("../proto/protocol.zig");
const install = @import("install.zig");
const installer = @import("installer.zig");
const fake = @import("release_fake.zig");
const setup = @import("setup.zig");
const su = @import("self_update.zig");
const Updater = su.Updater;
const Layout = install.Layout;
const Step = protocol.DaemonUpdateStep;
const t = std.testing;
const eql = t.expectEqualStrings;
const contains = @import("test_support.zig").contains;

const Env = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    layout: Layout,

    /// With the service's file `service install` writes, which starts a version without lib/cli.js.
    fn init(e: *Env) !void {
        e.arena = .init(t.allocator);
        const a = e.arena.allocator();
        e.dir = try fs.TempDir.init(t.io, t.allocator, "gasho-update-");
        e.layout = try install.layoutIn(a, try e.dir.join(a, "daemon"));
        const texts = try serviceTexts(a, e.layout, e.dir.path);
        try fs.write(t.io, try e.dir.join(a, "gasho-daemon.service"), texts[0], .{});
    }

    fn deinit(e: *Env) void {
        e.dir.deinit();
        e.arena.deinit();
    }
};

/// A service's file in the form `service install` writes now, and as the TypeScript one wrote it before 0.41.0.
fn serviceTexts(a: Allocator, layout: Layout, home: []const u8) ![2][]const u8 {
    var input: setup.ServiceInput = .{ .argv = try install.managedArgv(a, "/usr/bin/node", layout), .cwd = home, .path = "/usr/bin:/bin", .home = home };
    const now = try setup.systemdUnit(a, input);
    input.argv = &.{ "/usr/bin/node", try install.cliIn(a, layout.current) };
    return .{ now, try setup.systemdUnit(a, input) };
}

fn writeExec(file: []const u8, text: []const u8) !void {
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(file).?);
    try util.writeProgram(t.io, file, text);
}

/// A version installed as an update would have installed it: the binary for this machine, which prints its version.
fn installed(a: Allocator, layout: Layout, version: []const u8) !void {
    try writeExec(
        try install.binaryIn(a, try install.versionDir(a, layout, version)),
        try std.fmt.allocPrint(a, "#!/bin/sh\necho {s}\n", .{version}),
    );
}

/// A stand-in for the releases.
const Serving = struct {
    arena: std.heap.ArenaAllocator,
    server: fake.Server,

    fn init(s: *Serving) !void {
        s.arena = .init(std.heap.page_allocator);
        try s.server.start(t.io, s.arena.allocator());
    }
    fn deinit(s: *Serving) void {
        s.server.stop(t.io);
        s.arena.deinit();
    }
    fn add(s: *Serving, version: []const u8, c: fake.Contents) !void {
        _ = try s.server.release(try fake.release(s.arena.allocator(), version, c));
    }
};

const Opts = struct {
    version: []const u8 = "0.14.0",
    install: ?install.Install = null,
    service: bool = true,
    releases: []const u8 = "http://127.0.0.1:9/not-used",
    /// The inputs left to type, and how many of them each look finds typed.
    left: usize = 0,
    typed: usize = 0,
    wait: Io.Duration = .fromSeconds(5),
    now: ?i64 = null,
    service_file: ?[]const u8 = null,
    no_service_file: bool = false,
    node: []const u8 = "node",
};

const Run = struct {
    arena: std.heap.ArenaAllocator,
    updater: *Updater,
    mutex: Io.Mutex = .init,
    /// The update's state at each change.
    states: std.ArrayList(protocol.DaemonUpdateInfo) = .empty,
    exited: ?u8 = null,
    left: usize,
    typed: usize,
    now: ?i64,

    fn create(e: *Env, o: Opts) !*Run {
        const r = try t.allocator.create(Run);
        r.* = .{ .arena = .init(t.allocator), .updater = undefined, .left = o.left, .typed = o.typed, .now = o.now };
        const a = r.arena.allocator();
        const l = e.layout;
        const default_file = try install.join(a, &.{ std.fs.path.dirname(l.root).?, "gasho-daemon.service" });
        r.updater = try Updater.create(t.allocator, t.io, .{
            .setup = .{
                .install = o.install orelse .{ .managed = o.version },
                .layout = l,
                .service = o.service,
                .service_file = if (o.no_service_file) null else o.service_file orelse default_file,
            },
            .version = o.version,
            .node = o.node,
            .releases = o.releases,
            .calls = .{ .ctx = r, .waiting = waiting, .changed = changed, .exit = exit, .now = nowOf },
            .wait = o.wait,
            .poll = .fromMilliseconds(10),
        });
        return r;
    }

    fn destroy(r: *Run) void {
        r.updater.destroy();
        r.arena.deinit();
        t.allocator.destroy(r);
    }

    fn waiting(ctx: *anyopaque) usize {
        const r: *Run = @ptrCast(@alignCast(ctx));
        const n = r.left;
        r.left -|= r.typed;
        return n;
    }

    fn changed(ctx: *anyopaque) void {
        const r: *Run = @ptrCast(@alignCast(ctx));
        r.mutex.lockUncancelable(t.io);
        defer r.mutex.unlock(t.io);
        const a = r.arena.allocator();
        const i = r.updater.info(a) catch return;
        r.states.append(a, i) catch {};
    }

    fn exit(ctx: *anyopaque, code: u8) void {
        const r: *Run = @ptrCast(@alignCast(ctx));
        r.mutex.lockUncancelable(t.io);
        defer r.mutex.unlock(t.io);
        r.exited = code;
    }

    fn nowOf(ctx: *anyopaque) i64 {
        const r: *Run = @ptrCast(@alignCast(ctx));
        return r.now orelse util.nowMs();
    }

    fn info(r: *Run) !protocol.DaemonUpdateInfo {
        r.mutex.lockUncancelable(t.io);
        defer r.mutex.unlock(t.io);
        return r.updater.info(r.arena.allocator());
    }

    fn start(r: *Run, version: []const u8) !Updater.Started {
        r.mutex.lockUncancelable(t.io);
        const a = r.arena.allocator();
        r.mutex.unlock(t.io);
        return r.updater.start(a, version);
    }

    const Ended = enum { exited, failed };

    /// Waits until the update has ended, by failing or by ending the process.
    fn settled(r: *Run) !Ended {
        for (0..1000) |_| {
            {
                r.mutex.lockUncancelable(t.io);
                defer r.mutex.unlock(t.io);
                if (r.exited) |code| {
                    try t.expectEqual(su.update_exit_code, code);
                    return .exited;
                }
                if (r.states.items.len > 0 and r.states.items[r.states.items.len - 1].failed != null) return .failed;
            }
            try t.io.sleep(.fromMilliseconds(10), .awake);
        }
        return error.TheUpdateDidNotEnd;
    }

    fn last(r: *Run) protocol.DaemonUpdateInfo {
        r.mutex.lockUncancelable(t.io);
        defer r.mutex.unlock(t.io);
        return r.states.items[r.states.items.len - 1];
    }

    fn expectSteps(r: *Run, expected: []const Step) !void {
        r.mutex.lockUncancelable(t.io);
        defer r.mutex.unlock(t.io);
        try t.expectEqual(expected.len, r.states.items.len);
        for (expected, r.states.items) |e, s| try t.expectEqual(e, s.progress.?.step);
    }
};

fn lessThan(_: void, x: []const u8, y: []const u8) bool {
    return std.mem.lessThan(u8, x, y);
}

fn listing(a: Allocator, dir: []const u8) ![]const []const u8 {
    var d = try Dir.cwd().openDir(t.io, dir, .{ .iterate = true });
    defer d.close(t.io);
    var names: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (try it.next(t.io)) |x| try names.append(a, try a.dupe(u8, x.name));
    std.mem.sort([]const u8, names.items, {}, lessThan);
    return names.items;
}

fn expectList(expected: []const []const u8, actual: []const []const u8) !void {
    try t.expectEqual(expected.len, actual.len);
    for (expected, actual) |e, x| try eql(e, x);
}

fn read(a: Allocator, file: []const u8) ![]const u8 {
    return fs.readText(a, t.io, file);
}

fn gone(path: []const u8) bool {
    _ = Dir.cwd().statFile(t.io, path, .{ .follow_symlinks = false }) catch return true;
    return false;
}

fn readLink(a: Allocator, path: []const u8) ![]const u8 {
    var buf: [4096]u8 = undefined;
    const n = try Dir.cwd().readLink(t.io, path, &buf);
    return a.dupe(u8, buf[0..n]);
}

fn current(a: Allocator, l: Layout) ![]const u8 {
    return (try su.currentVersion(a, t.io, l)) orelse "";
}

fn versionsOf(a: Allocator, l: Layout) ![]const []const u8 {
    return su.installedVersions(a, t.io, l, "node");
}

fn asJson(a: Allocator, x: anytype) !json.Value {
    return codec.mustToJson(a, x);
}

fn expectJson(a: Allocator, expected: []const u8, actual: json.Value) !void {
    const e = try json.parse(a, expected);
    if (e.eql(actual)) return;
    std.debug.print("\nexpected {s}\nfound    {s}\n", .{ expected, try js.stringify(a, actual) });
    return error.TestExpectedJson;
}

test "only_a_gasho_daemon_installed_by_install_sh_and_run_as_its_service_can_be_updated_from_gasho" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const repo = try Run.create(&e, .{ .install = .{ .repo = "/r/target/release/gasho-daemon" } });
    defer repo.destroy();
    var info = try repo.info();
    try t.expect(!info.can_update);
    try contains(info.reason.?, "git pull");
    try t.expect(info.command == null);

    const foreground = try Run.create(&e, .{ .service = false });
    defer foreground.destroy();
    info = try foreground.info();
    try t.expect(!info.can_update);
    try contains(info.reason.?, "常駐させずに");
    try eql(try install.installCommand(a), info.command.?);
    try t.expect(!(try foreground.start("0.15.0")).ok);

    const r = try Run.create(&e, .{});
    defer r.destroy();
    try expectJson(a, "{\"canUpdate\":true,\"trialMs\":60000}", try asJson(a, try r.info()));
    var res = try r.start("latest");
    try t.expect(!res.ok);
    try eql("版の指定が正しくありません。", res.@"error".?);
    res = try r.start("0.14.0");
    try t.expect(!res.ok);
    try eql("すでに 0.14.0 で動いています。", res.@"error".?);
}

test "an_update_downloads_the_version_beside_the_running_one_checks_it_switches_current_and_ends_for_the_service_to_start_it" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    try installed(a, l, "1.14.0");
    try su.switchTo(a, t.io, l, "1.14.0");
    var serving: Serving = undefined;
    try serving.init();
    defer serving.deinit();
    try serving.add("1.15.0", .{});
    const r = try Run.create(&e, .{ .version = "1.14.0", .releases = serving.server.base });
    defer r.destroy();
    r.updater.load();
    try t.expect((try r.start("1.15.0")).ok);
    try eql("1.15.0 に更新している途中です。", (try r.start("1.15.1")).@"error".?);
    try t.expectEqual(.exited, try r.settled());
    try r.expectSteps(&.{ .install, .check, .restart });
    // The manifest, then the tarball through the redirects.
    const asked = serving.server.askedPaths();
    try eql("/daemon/1.15.0/manifest.json", asked[0]);
    try t.expectEqual(4, asked.len);
    try eql("1.15.0", try current(a, l));
    try eql("versions/1.15.0", try readLink(a, l.current));
    try expectList(&.{ "1.14.0", "1.15.0" }, try versionsOf(a, l));
    // Flat, as install.sh puts a release, with the link for the TypeScript skills; nothing half-done is left.
    const dir = try install.versionDir(a, l, "1.15.0");
    try t.expect(installer.wholeRelease(a, t.io, dir));
    try eql("../../../../gasho-daemon", try readLink(a, try install.join(a, &.{ dir, installer.TS_SKILLS_LINK })));
    try t.expect(install.executable(try install.join(a, &.{ dir, try installer.tsProgramLink(a) })));
    try expectList(&.{ "1.14.0", "1.15.0" }, try listing(a, l.versions));
    // The new version is on trial: its starts are counted. The files are the TypeScript one's.
    const trial = su.readTrial(a, t.io, l.trial_file).?;
    try eql("1.14.0", trial.from);
    try eql("1.15.0", trial.to);
    try t.expectEqual(0, trial.starts);
    const text = try read(a, l.trial_file);
    try t.expect(std.mem.startsWith(u8, text, "{\n  \"from\": \"1.14.0\",\n  \"to\": \"1.15.0\",\n  \"at\": "));
    try t.expect(std.mem.endsWith(u8, text, ",\n  \"starts\": 0\n}\n"));
    try t.expect(std.mem.startsWith(u8, try read(a, l.update_file), "{\n  \"from\": \"1.14.0\",\n  \"to\": \"1.15.0\",\n  \"at\": "));

    // The new version knows the one it replaced, to go back to; going back downloads nothing, also while on trial.
    var nothing: Serving = undefined;
    try nothing.init();
    defer nothing.deinit();
    const next = try Run.create(&e, .{ .version = "1.15.0", .releases = nothing.server.base });
    defer next.destroy();
    next.updater.load();
    const info = try next.info();
    try t.expectEqual(Step.trial, info.progress.?.step);
    try eql("1.14.0", info.previous.?);
    try expectList(&.{"1.14.0"}, info.installed.?);
    try t.expect((try next.start("1.14.0")).ok);
    try t.expectEqual(.exited, try next.settled());
    try t.expectEqual(0, nothing.server.askedPaths().len);
    try eql("1.14.0", try current(a, l));
    // The version on trial was replaced as if it had been confirmed: going back is on trial in turn.
    const back = su.readTrial(a, t.io, l.trial_file).?;
    try eql("1.15.0", back.from);
    try eql("1.14.0", back.to);
}

test "a_version_on_trial_counts_its_first_start_is_tried_again_after_a_stop_and_is_confirmed_after_its_check" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "0.13.0", "0.14.0", "0.15.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "0.14.0");
    try su.beginTrial(a, t.io, l, "0.14.0", "0.15.0", 5);
    try fs.write(t.io, l.update_file, "{\"from\":\"0.14.0\",\"to\":\"0.15.0\",\"at\":5}", .{});
    try eql("0.15.0", try current(a, l));

    try t.expect(try su.startOnTrial(a, t.io, l, "0.15.0", 6) == null);
    try t.expectEqual(1, su.readTrial(a, t.io, l.trial_file).?.starts);
    // Stopped before gasho-daemon got going (main.zig): tried again, too.
    su.stoppedOnTrial(a, t.io, l, "0.15.0");
    try t.expectEqual(0, su.readTrial(a, t.io, l.trial_file).?.starts);
    try t.expect(try su.startOnTrial(a, t.io, l, "0.15.0", 7) == null);
    try t.expectEqual(1, su.readTrial(a, t.io, l.trial_file).?.starts);
    const r = try Run.create(&e, .{ .version = "0.15.0" });
    defer r.destroy();
    r.updater.load();
    try t.expect(r.updater.onTrial());
    try expectJson(a, "{\"version\":\"0.15.0\",\"step\":\"trial\",\"at\":5}", try asJson(a, (try r.info()).progress.?));
    try eql("0.14.0", (try r.info()).previous.?);
    // Started by hand rather than by the service: not on trial.
    const by_hand = try Run.create(&e, .{ .version = "0.15.0", .service = false });
    defer by_hand.destroy();
    by_hand.updater.load();
    try t.expect(!by_hand.updater.onTrial());

    // A stop is not a failure: the next start tries it again rather than going back.
    r.updater.stopped();
    try t.expectEqual(0, su.readTrial(a, t.io, l.trial_file).?.starts);
    try t.expect(try su.startOnTrial(a, t.io, l, "0.15.0", 8) == null);
    try eql("0.15.0", try current(a, l));

    r.updater.confirm();
    try t.expect(!r.updater.onTrial());
    try t.expect(gone(l.trial_file));
    try t.expect((try r.info()).progress == null);
    try eql("0.14.0", (try r.info()).previous.?);
    // The versions no longer used went (no process here runs from them); the one to go back to stays.
    try expectList(&.{ "0.14.0", "0.15.0" }, try listing(a, l.versions));
    // Confirmed, its starts are no longer counted.
    try t.expect(try su.startOnTrial(a, t.io, l, "0.15.0", 9) == null);
    try t.expect(gone(l.trial_file));
}

test "a_gasho_daemon_probation_ms_that_is_no_length_of_time_or_over_an_hour_leaves_the_trial_at_its_default" {
    for ([_][]const u8{ "", "soon", "0", "-5", "Infinity", "3600001", "3000000000" }) |v| try t.expectEqual(su.trial_ms_default, su.trialMsOf(v));
    try t.expectEqual(su.trial_ms_default, su.trialMsOf(null));
    try t.expectEqual(20_000, su.trialMsOf("20000"));
    try t.expectEqual(3_600_000, su.trialMsOf("3600000"));
    // A fraction is rounded to whole milliseconds; one that rounds to 0 is no length of time.
    try t.expectEqual(20_001, su.trialMsOf("20000.6"));
    try t.expectEqual(2, su.trialMsOf("1.5"));
    try t.expectEqual(su.trial_ms_default, su.trialMsOf("0.4"));
    try t.expectEqual(30_000, su.trialMsOf(" 30000 "));
}

test "a_version_on_trial_is_confirmed_even_when_the_versions_no_longer_used_cannot_be_removed" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "0.13.0", "0.14.0", "0.15.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "0.14.0");
    try su.beginTrial(a, t.io, l, "0.14.0", "0.15.0", 5);
    _ = try su.startOnTrial(a, t.io, l, "0.15.0", 6);
    const r = try Run.create(&e, .{ .version = "0.15.0" });
    defer r.destroy();
    r.updater.load();
    try t.expect(r.updater.onTrial());
    // 0.13.0 cannot be removed (EACCES): the process must not end for it, as its trial is over.
    try fs.setMode(t.io, l.versions, 0o555);
    r.updater.confirm();
    try fs.setMode(t.io, l.versions, 0o755);
    try t.expect(!r.updater.onTrial());
    try t.expect(gone(l.trial_file));
    try t.expect((try r.info()).progress == null);
    try t.expect(r.exited == null);
    try t.expect(!gone(try install.versionDir(a, l, "0.13.0")));
}

test "a_version_on_trial_that_ended_before_it_was_confirmed_goes_back_at_its_next_start_and_the_version_before_says_why_for_a_week" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "0.14.0", "0.15.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "0.14.0");
    try su.beginTrial(a, t.io, l, "0.14.0", "0.15.0", 5);
    try t.expect(try su.startOnTrial(a, t.io, l, "0.15.0", 6) == null);
    const r = try Run.create(&e, .{ .version = "0.15.0" });
    defer r.destroy();
    r.updater.load();
    r.updater.recordFailureNow("Cannot read properties of undefined");

    try eql("0.14.0", (try su.startOnTrial(a, t.io, l, "0.15.0", 1000)).?);
    try eql("0.14.0", try current(a, l));
    try t.expect(gone(l.trial_file));
    try t.expect(gone(l.last_error_file));
    try eql(
        "{\n  \"from\": \"0.15.0\",\n  \"to\": \"0.14.0\",\n  \"error\": \"Cannot read properties of undefined\",\n  \"at\": 1000\n}\n",
        try read(a, l.rollback_file),
    );
    const At = struct {
        fn of(env: *Env, now: i64) !?json.Value {
            const back = try Run.create(env, .{ .now = now });
            defer back.destroy();
            back.updater.load();
            const b = (try back.info()).rolled_back orelse return null;
            return try json.parse(env.arena.allocator(), try js.stringify(env.arena.allocator(), try asJson(env.arena.allocator(), b)));
        }
    };
    try expectJson(a, "{\"from\":\"0.15.0\",\"to\":\"0.14.0\",\"error\":\"Cannot read properties of undefined\",\"at\":1000}", (try At.of(&e, 1000 + 3_600_000)).?);
    try t.expect(try At.of(&e, 1000 + 8 * 24 * 3_600_000) == null);

    // One that ended without saying why (killed) goes back all the same.
    try su.beginTrial(a, t.io, l, "0.14.0", "0.15.0", 2000);
    _ = try su.startOnTrial(a, t.io, l, "0.15.0", 2001);
    try eql("0.14.0", (try su.startOnTrial(a, t.io, l, "0.15.0", 3000)).?);
    try eql("起動したあと、確かめが済む前に止まりました。", json.Value.asString((try At.of(&e, 3000)).?.get("error")).?);

    // A trial of another version than current (a switch that did not finish) is forgotten.
    try fs.write(t.io, l.trial_file, "{\"from\":\"0.14.0\",\"to\":\"0.16.0\",\"at\":1,\"starts\":1}", .{});
    try t.expect(try su.startOnTrial(a, t.io, l, "0.14.0", 1) == null);
    try t.expect(gone(l.trial_file));
    try eql("0.14.0", try current(a, l));

    // With the version before gone, there is nothing to go back to.
    try su.beginTrial(a, t.io, l, "0.14.0", "0.15.0", 4000);
    _ = try su.startOnTrial(a, t.io, l, "0.15.0", 4001);
    try Dir.cwd().deleteTree(t.io, try install.versionDir(a, l, "0.14.0"));
    try t.expect(try su.startOnTrial(a, t.io, l, "0.15.0", 4002) == null);
    try eql("0.15.0", try current(a, l));
    try t.expect(gone(l.trial_file));
}

fn output(a: Allocator, program: []const u8, args: []const []const u8) ![]const u8 {
    var failure: util.RunError = .{};
    const out = try util.runBoth(a, t.io, program, args, .{}, &failure);
    return out.stdout;
}

fn inodeOf(file: []const u8) !u64 {
    return @intCast((try Dir.cwd().statFile(t.io, file, .{})).inode);
}

const Started = struct { version: []const u8, back: ?[]const u8 };

fn expectStarted(version: []const u8, back: ?[]const u8, s: Started) !void {
    try eql(version, s.version);
    if (back) |b| try eql(b, s.back.?) else try t.expect(s.back == null);
}

/// A start of the service on macOS by the agent of the form before (main.zig), until launchd loads it again: launchd
/// starts current's gasho-daemon, which puts its copy in place and runs it; the copy runs as it is, and takes the trial.
fn startByScript(a: Allocator, l: Layout, now: i64) !Started {
    const program = try fs.canonicalize(a, t.io, try install.binaryIn(a, l.current));
    const copy = (try install.placeServiceCopy(a, t.io, program, l)).?;
    try eql(l.service_copy, copy);
    const real = try fs.canonicalize(a, t.io, copy);
    try t.expect(try install.placeServiceCopy(a, t.io, real, l) == null);
    const version = js.trim(try output(a, real, &.{}));
    return .{ .version = version, .back = try su.startOnTrial(a, t.io, l, version, now) };
}

test "the_services_copy_is_of_the_version_current_links_to_through_an_update_its_trial_and_the_way_back" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "1.53.0", "1.54.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "1.53.0");
    try expectStarted("1.53.0", null, try startByScript(a, l, 1));
    const first = try inodeOf(l.service_copy);

    // An update switches current; the new version is on trial.
    try su.beginTrial(a, t.io, l, "1.53.0", "1.54.0", 5);
    try expectStarted("1.54.0", null, try startByScript(a, l, 6));
    // Renamed over, not written in place: macOS kills a process whose program is written over.
    try t.expect(try inodeOf(l.service_copy) != first);
    // It ended before it was confirmed: its next start goes back, and the version before runs from the copy.
    try expectStarted("1.54.0", "1.53.0", try startByScript(a, l, 1000));
    try eql("1.53.0", try current(a, l));
    try expectStarted("1.53.0", null, try startByScript(a, l, 1001));
    try t.expect(gone(l.trial_file));

    // Whatever switched current without a trial (the TypeScript one, an older 1.x), the copy follows it.
    try su.switchTo(a, t.io, l, "1.54.0");
    try expectStarted("1.54.0", null, try startByScript(a, l, 2000));
    // Nothing is left beside the copy.
    try expectList(&.{ "current", "gasho-daemon", "rollback.json", "versions" }, try listing(a, l.root));

    // Where no copy can be made, nothing is left and the service runs from the version's folder.
    const nowhere = try install.layoutIn(a, try e.dir.join(a, "not-there"));
    const binary = try install.binaryIn(a, try install.versionDir(a, l, "1.53.0"));
    if (install.placeServiceCopy(a, t.io, binary, nowhere)) |_| return error.TestExpectedError else |_| {}
    try t.expect(gone(nowhere.root));
}

/// What the service's copy says it is.
fn copyVersion(a: Allocator, l: Layout) ![]const u8 {
    return js.trim(try output(a, l.service_copy, &.{}));
}

/// A start of the service on macOS (main.zig): launchd starts the copy, always at the same path. Of another version than
/// `current`'s, the copy is replaced with current's gasho-daemon and run again from that path, which takes the trial.
fn startByCopy(a: Allocator, l: Layout, now: i64) !Started {
    var version = try copyVersion(a, l);
    switch (try install.copyStart(a, t.io, l, version)) {
        .replace => |program| {
            try eql(l.service_copy, (try install.placeServiceCopy(a, t.io, program, l)).?);
            version = try copyVersion(a, l);
        },
        else => {},
    }
    try t.expect(try install.copyStart(a, t.io, l, version) == .run);
    return .{ .version = version, .back = try su.startOnTrial(a, t.io, l, version, now) };
}

test "the_copy_launchd_starts_becomes_the_version_current_links_to_through_an_update_its_trial_and_the_way_back" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "1.53.0", "1.54.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "1.53.0");
    // `gasho-daemon install` puts the copy in place before launchd reads the agent that starts it.
    _ = try install.placeServiceCopy(a, t.io, try fs.canonicalize(a, t.io, try install.binaryIn(a, l.current)), l);
    try expectStarted("1.53.0", null, try startByCopy(a, l, 1));

    // An update switches current and ends; launchd starts the copy of the version before, which becomes the new one.
    try su.beginTrial(a, t.io, l, "1.53.0", "1.54.0", 5);
    try expectStarted("1.54.0", null, try startByCopy(a, l, 6));
    // It ended before it was confirmed: its next start goes back, and the copy becomes the version before.
    try expectStarted("1.54.0", "1.53.0", try startByCopy(a, l, 1000));
    try eql("1.53.0", try current(a, l));
    try expectStarted("1.53.0", null, try startByCopy(a, l, 1001));
    try t.expect(gone(l.trial_file));
    try eql(try read(a, try install.binaryIn(a, try install.versionDir(a, l, "1.53.0"))), try read(a, l.service_copy));
    // Nothing is left beside the copy.
    try expectList(&.{ "current", "gasho-daemon", "rollback.json", "versions" }, try listing(a, l.root));
}

fn typescriptCli(a: Allocator, l: Layout, version: []const u8, text: []const u8) ![]const u8 {
    const cli = try install.cliIn(a, try install.versionDir(a, l, version));
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(cli).?);
    try fs.write(t.io, cli, text, .{});
    return cli;
}

test "the_copy_launchd_starts_runs_the_typescript_gasho_daemon_that_current_went_back_to_on_node" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    // Skipped without node.
    const node = try su.which(a, t.io, "node") orelse return error.SkipZigTest;
    const l = e.layout;
    try installed(a, l, "1.0.0");
    _ = try typescriptCli(a, l, "0.41.0", "console.log(\"0.41.0\", ...process.argv.slice(2));\n");
    try su.switchTo(a, t.io, l, "1.0.0");
    _ = try install.placeServiceCopy(a, t.io, try fs.canonicalize(a, t.io, try install.binaryIn(a, l.current)), l);
    // Gone back to the TypeScript one: the copy, a 1.x, runs its lib/cli.js on the service's Node.js (main.zig).
    try su.switchTo(a, t.io, l, "0.41.0");
    const how = try install.copyStart(a, t.io, l, try copyVersion(a, l));
    try t.expect(how == .typescript);
    try eql("0.41.0 run\n", try output(a, node, &.{ how.typescript, "run" }));
    // The copy stays the 1.x, for when current goes on to one again.
    try eql("1.0.0", try copyVersion(a, l));
}

test "once_not_on_trial_the_agent_of_the_form_before_is_rewritten_to_start_the_copy_from_launchds_next_load" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "1.53.0", "1.54.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "1.54.0");
    const home = e.dir.path;
    const before = try setup.launchdPlist(a, .{ .argv = try install.managedArgv(a, "/usr/bin/node", l), .cwd = home, .path = "/usr/bin:/bin", .home = home });
    const after = try setup.launchdPlist(a, .{ .argv = try install.copyArgv(a, l), .cwd = home, .path = "/usr/bin:/bin", .home = home });
    const file = try e.dir.join(a, "local.gasho.daemon.plist");
    const bak = try e.dir.join(a, "local.gasho.daemon.plist.bak");
    const opts: Opts = .{ .version = "1.54.0", .service_file = file };
    const settledWith = struct {
        fn of(env: *Env, o: Opts) !*Run {
            const r = try Run.create(env, o);
            r.updater.load();
            r.updater.settleService();
            return r;
        }
    }.of;
    try fs.write(t.io, file, before, .{});

    // No copy to start (it could not be made): left as it is.
    (try settledWith(&e, opts)).destroy();
    try eql(before, try read(a, file));
    _ = try install.placeServiceCopy(a, t.io, try fs.canonicalize(a, t.io, try install.binaryIn(a, l.current)), l);

    // On trial: left as it is, for a version gone back to that does not know the copy's form (1.110.0 and older).
    try su.beginTrial(a, t.io, l, "1.53.0", "1.54.0", 1);
    const r = try settledWith(&e, opts);
    defer r.destroy();
    try t.expect(r.updater.onTrial());
    try eql(before, try read(a, file));
    // Confirmed: rewritten, the file before kept beside it. launchd reads it when it loads the agent again.
    r.updater.confirm();
    try eql(after, try read(a, file));
    try eql(before, try read(a, bak));

    // Not on trial, as the service: rewritten at its start.
    try fs.write(t.io, file, before, .{});
    (try settledWith(&e, opts)).destroy();
    try eql(after, try read(a, file));
    // Not as the service, or a file changed by hand: left as it is.
    try fs.write(t.io, file, before, .{});
    var not_service = opts;
    not_service.service = false;
    (try settledWith(&e, not_service)).destroy();
    try eql(before, try read(a, file));
    const by_hand = try std.mem.replaceOwned(u8, a, before, "<integer>5</integer>", "<integer>10</integer>");
    try fs.write(t.io, file, by_hand, .{});
    (try settledWith(&e, opts)).destroy();
    try eql(by_hand, try read(a, file));
}

test "a_trial_the_typescript_gasho_daemon_wrote_is_read_and_a_failure_is_recorded_only_on_trial" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    // Not on trial: nothing is written.
    su.recordFailure(a, t.io, l, "0.15.0", "boom", 1);
    try t.expect(gone(l.last_error_file));
    try Dir.cwd().createDirPath(t.io, l.root);
    // As JSON.stringify wrote it from TypeScript, with a fraction where a whole number is expected.
    try fs.write(t.io, l.trial_file, "{\"from\":\"0.41.0\",\"to\":\"0.15.0\",\"at\":12.6,\"starts\":1}", .{});
    const trial = su.readTrial(a, t.io, l.trial_file).?;
    try eql("0.41.0", trial.from);
    try eql("0.15.0", trial.to);
    try t.expectEqual(13, trial.at);
    try t.expectEqual(1, trial.starts);
    // Another version's trial: not this one's failure.
    su.recordFailure(a, t.io, l, "0.16.0", "boom", 1);
    try t.expect(gone(l.last_error_file));
    var long: std.ArrayList(u8) = .empty;
    for (0..2100) |_| try long.appendSlice(a, "あ");
    su.recordFailure(a, t.io, l, "0.15.0", long.items, 7);
    const last = try json.parse(a, try read(a, l.last_error_file));
    try t.expectEqual(2000, try std.unicode.utf8CountCodepoints(json.Value.asString(last.get("message")).?));
    try t.expectEqual(7, json.Value.asInt(last.get("at")).?);
    // What is not a trial is none.
    try fs.write(t.io, l.trial_file, "{\"from\":\"latest\",\"to\":\"0.15.0\"}", .{});
    try t.expect(su.readTrial(a, t.io, l.trial_file) == null);
    try fs.write(t.io, l.trial_file, "{", .{});
    try t.expect(su.readTrial(a, t.io, l.trial_file) == null);
}

/// An update to `version` that fails: nothing changed, and nothing is left beside the versions. Returns why.
fn fails(e: *Env, releases: []const u8, version: []const u8) ![]const u8 {
    const a = e.arena.allocator();
    const r = try Run.create(e, .{ .version = "1.14.0", .releases = releases });
    defer r.destroy();
    try t.expect((try r.start(version)).ok);
    try t.expectEqual(.failed, try r.settled());
    const info = r.last();
    try t.expect(info.progress == null);
    const failed = info.failed.?;
    try eql(version, failed.version);
    try eql("1.14.0", try current(a, e.layout));
    try t.expect(gone(e.layout.trial_file));
    for (try listing(a, e.layout.versions)) |n| try t.expect(!std.mem.startsWith(u8, n, "."));
    return a.dupe(u8, failed.@"error");
}

test "a_failed_download_or_a_version_that_does_not_start_changes_nothing_and_says_why" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    try installed(a, l, "1.14.0");
    try su.switchTo(a, t.io, l, "1.14.0");
    var serving: Serving = undefined;
    try serving.init();
    defer serving.deinit();
    try serving.add("1.15.0", .{});
    try serving.add("1.15.1", .{ .prints = "1.13.9" });
    try serving.add("1.15.2", .{ .no_terminal_host = true });
    const server = &serving.server;
    const base = server.base;

    try eql(
        try std.fmt.allocPrint(a, "gasho-daemon 1.16.0 のリリースがありません（{s}/1.16.0/manifest.json が 404）。", .{base}),
        try fails(&e, base, "1.16.0"),
    );
    // The tarball: cut off, another one, missing.
    const tarball = (try fake.release(a, "1.15.0", .{})).tarball;
    const half = tarball.len / 2;
    try server.tarball("1.15.0", .{ .cut = .{ .body = tarball, .send = half } });
    try contains(try fails(&e, base, "1.15.0"), try std.fmt.allocPrint(a, "途中で切れました（{d} バイト）", .{half}));
    const other = try a.dupe(u8, tarball);
    other[30] ^= 1;
    try server.tarball("1.15.0", .{ .body = other });
    try contains(try fails(&e, base, "1.15.0"), "の SHA-256 が manifest.json と合いません");
    try server.tarball("1.15.0", .{ .status = 404 });
    try contains(try fails(&e, base, "1.15.0"), "がありません（404）。");
    try expectList(&.{"1.14.0"}, try listing(a, l.versions));
    // No tarball for this machine.
    const sha: [64]u8 = @splat('a');
    const m = try std.fmt.allocPrint(a, "{{\"version\":\"1.17.0\",\"platforms\":{{\"plan9-mips\":{{\"file\":\"gasho-daemon-plan9-mips.tar.gz\",\"sha256\":\"{s}\",\"size\":1}}}}}}", .{&sha});
    try server.answer("/1.17.0/manifest.json", .{ .body = m });
    try eql(
        try std.fmt.allocPrint(a, "gasho-daemon 1.17.0 には、このマシン（{s}）のものがありません。", .{install.machine()}),
        try fails(&e, base, "1.17.0"),
    );
    // Not a whole release.
    try contains(try fails(&e, base, "1.15.2"), "gasho-terminal-host・claude-plugin/ がそろっていません");
    // Not 1.x: the TypeScript one is on npm only, and another major version is not this one's to install.
    try contains(try fails(&e, base, "0.41.0"), "は TS 版（npm の 0.x）で、この working server に入っていないので");
    try eql("gasho-daemon 2.0.0 は 1.x ではないので、この版からは更新できません。", try fails(&e, base, "2.0.0"));

    // Installed, but says another version: not switched to; it stays for the next try.
    try eql("入れた gasho-daemon が 1.15.1 ではなく 1.13.9 でした。", try fails(&e, base, "1.15.1"));
    const again = try Run.create(&e, .{ .version = "1.14.0" });
    defer again.destroy();
    again.updater.load();
    try expectList(&.{"1.15.1"}, (try again.info()).installed.?);
}

// 4rtofl/Gasho.Epic#1626: the record was written after `current` was switched, so that an update said to have failed
// started the new version all the same, without the version to go back to.
test "an_update_whose_record_cannot_be_written_changes_nothing_and_the_next_start_is_of_the_same_version" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    try installed(a, l, "1.14.0");
    try installed(a, l, "1.15.0");
    try su.switchTo(a, t.io, l, "1.14.0");
    // A folder at the record's place: nothing is written there, nor renamed over it.
    try Dir.cwd().createDirPath(t.io, try install.join(a, &.{ l.update_file, "x" }));
    const r = try Run.create(&e, .{ .version = "1.14.0" });
    defer r.destroy();
    r.updater.load();
    try t.expect((try r.start("1.15.0")).ok);
    try t.expectEqual(.failed, try r.settled());
    try eql("1.14.0", try current(a, l));
    try expectList(&.{ "current", "update.json", "versions" }, try listing(a, l.root));
    try t.expect(try su.startOnTrial(a, t.io, l, "1.14.0", 9) == null);
    try eql("1.14.0", try current(a, l));
}

test "an_update_that_cannot_switch_leaves_the_records_of_the_one_before_and_its_trial" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "1.13.0", "1.14.0", "1.15.0" }) |v| try installed(a, l, v);
    try su.switchTo(a, t.io, l, "1.14.0");
    const update = "{\n  \"from\": \"1.13.0\",\n  \"to\": \"1.14.0\",\n  \"at\": 5\n}\n";
    const trial = "{\n  \"from\": \"1.13.0\",\n  \"to\": \"1.14.0\",\n  \"at\": 5,\n  \"starts\": 1\n}\n";
    try fs.write(t.io, l.update_file, update, .{});
    try fs.write(t.io, l.trial_file, trial, .{});
    // A folder where switchTo makes the link aside.
    try Dir.cwd().createDirPath(t.io, try std.fmt.allocPrint(a, "{s}/current.{d}/x", .{ l.root, std.c.getpid() }));
    const r = try Run.create(&e, .{ .version = "1.14.0" });
    defer r.destroy();
    r.updater.load();
    try t.expect((try r.start("1.15.0")).ok);
    try t.expectEqual(.failed, try r.settled());
    try eql("1.14.0", try current(a, l));
    try eql(update, try read(a, l.update_file));
    try eql(trial, try read(a, l.trial_file));
    try t.expect(r.updater.onTrial());
    try eql("1.13.0", r.last().previous.?);
}

fn recordTooBig(l: *const Layout) anyerror!void {
    var arena: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
    su.recordUpdate(arena.allocator(), t.io, l.*, "1.14.0", "1.15.0") catch return;
    return error.WrittenAllTheSame;
}

test "a_record_that_cannot_be_written_whole_leaves_the_one_before" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-update-");
    defer dir.deinit();
    const l = try install.layoutIn(a, dir.path);
    try su.recordUpdate(a, t.io, l, "1.13.0", "1.14.0");
    const before = try read(a, l.update_file);
    const term = try util.inChildWithLittleRoom(0, false, &l, recordTooBig);
    try t.expectEqual(@as(u8, 0), term.exited);
    try eql(before, try read(a, l.update_file));
    try expectList(&.{"update.json"}, try listing(a, dir.path));
}

test "an_update_waits_for_the_inputs_still_to_be_typed_and_gives_up_when_they_stay" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    try installed(a, l, "1.14.0");
    try su.switchTo(a, t.io, l, "1.14.0");
    var serving: Serving = undefined;
    try serving.init();
    defer serving.deinit();
    try serving.add("1.15.0", .{});
    try serving.add("1.15.1", .{});

    const waits = try Run.create(&e, .{ .version = "1.14.0", .releases = serving.server.base, .left = 3, .typed = 1 });
    defer waits.destroy();
    _ = try waits.start("1.15.0");
    try t.expectEqual(.exited, try waits.settled());
    try waits.expectSteps(&.{ .install, .check, .wait, .restart });

    try su.switchTo(a, t.io, l, "1.14.0");
    const stuck = try Run.create(&e, .{ .version = "1.14.0", .releases = serving.server.base, .left = 2, .wait = .fromMilliseconds(50) });
    defer stuck.destroy();
    _ = try stuck.start("1.15.1");
    try t.expectEqual(.failed, try stuck.settled());
    try contains(stuck.last().failed.?.@"error", "送るのを待っている入力が 2 件残っているので、更新をやめました");
    try eql("1.14.0", try current(a, l));
    // The installed version stays, for the next try.
    try t.expect(!gone(try install.binaryIn(a, try install.versionDir(a, l, "1.15.1"))));
}

test "a_release_is_installed_from_the_typescript_one_only_once_the_services_file_starts_it" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    try installed(a, l, "0.41.0");
    try su.switchTo(a, t.io, l, "0.41.0");
    const file = try e.dir.join(a, "gasho-daemon.service");
    const texts = try serviceTexts(a, l, e.dir.path);
    var serving: Serving = undefined;
    try serving.init();
    defer serving.deinit();
    try serving.add("1.0.0", .{});
    const opts: Opts = .{ .version = "0.41.0", .releases = serving.server.base, .service_file = file };

    // The service's file of the form before would start lib/cli.js, which a release has not: refused before the switch.
    try fs.write(t.io, file, texts[1], .{});
    {
        const refused = try Run.create(&e, opts);
        defer refused.destroy();
        _ = try refused.start("1.0.0");
        try t.expectEqual(.failed, try refused.settled());
        const err = refused.last().failed.?.@"error";
        try contains(err, "1.0.0 には lib/cli.js が無いので");
        try contains(err, try install.installCommand(a));
        try eql("0.41.0", try current(a, l));
    }
    try fs.write(t.io, file, texts[0], .{});
    {
        const r = try Run.create(&e, opts);
        defer r.destroy();
        _ = try r.start("1.0.0");
        try t.expectEqual(.exited, try r.settled());
        try eql("1.0.0", try current(a, l));
        try expectList(&.{ "0.41.0", "1.0.0" }, try versionsOf(a, l));
    }
    // The agent that starts the copy (macOS) starts a release too.
    try su.switchTo(a, t.io, l, "0.41.0");
    const home = e.dir.path;
    try fs.write(t.io, file, try setup.launchdPlist(a, .{ .argv = try install.copyArgv(a, l), .cwd = home, .path = "/usr/bin:/bin", .home = home }), .{});
    const c = try Run.create(&e, opts);
    defer c.destroy();
    _ = try c.start("1.0.0");
    try t.expectEqual(.exited, try c.settled());
    try eql("1.0.0", try current(a, l));
}

test "going_back_to_the_typescript_version_install_sh_switched_from_runs_its_lib_cli_js_on_node" {
    // Gasho's "前の版に戻す" after install.sh: the TypeScript one stays in versions/ and its lib/cli.js runs on Node.js;
    // nothing is downloaded (skipped without node).
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const node = try su.which(a, t.io, "node") orelse return error.SkipZigTest;
    const l = e.layout;
    try installed(a, l, "1.0.0");
    _ = try typescriptCli(a, l, "0.41.0", "console.log(\"0.41.0\");\n");
    try su.switchTo(a, t.io, l, "1.0.0");
    try fs.write(t.io, l.update_file, "{\"from\":\"0.41.0\",\"to\":\"1.0.0\",\"at\":1}", .{});
    var nothing: Serving = undefined;
    try nothing.init();
    defer nothing.deinit();
    const r = try Run.create(&e, .{ .version = "1.0.0", .node = node, .releases = nothing.server.base, .no_service_file = true, .wait = .fromSeconds(1) });
    defer r.destroy();
    r.updater.load();
    try eql("0.41.0", (try r.info()).previous.?);
    try t.expect((try r.start("0.41.0")).ok);
    try t.expectEqual(.exited, try r.settled());
    try t.expect((try r.info()).failed == null);
    try eql("0.41.0", try current(a, l));
    try t.expectEqual(0, nothing.server.askedPaths().len);
    const trial = su.readTrial(a, t.io, l.trial_file).?;
    try eql("1.0.0", trial.from);
    try eql("0.41.0", trial.to);
}

test "the_versions_no_longer_used_are_removed_but_not_the_one_to_go_back_to_nor_one_a_sessions_terminal_runs_from" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    for ([_][]const u8{ "0.12.0", "0.13.0", "0.14.0", "0.15.0" }) |v| try installed(a, l, v);
    try Dir.cwd().createDirPath(t.io, try install.join(a, &.{ l.versions, ".0.16.0-123-abc" }));
    try su.switchTo(a, t.io, l, "0.15.0");
    try fs.write(t.io, l.update_file, "{\"from\":\"0.14.0\",\"to\":\"0.15.0\",\"at\":1}", .{});
    const ps = try std.fmt.allocPrint(a, "/usr/bin/zsh\n{s}/gasho-terminal-host --socket /x/y.sock\n", .{try install.versionDir(a, l, "0.12.0")});
    const used = try su.versionsIn(a, t.io, l, ps);
    try expectList(&.{"0.12.0"}, used.keys());

    const r = try Run.create(&e, .{ .version = "0.15.0" });
    defer r.destroy();
    r.updater.load();
    try expectList(&.{"0.13.0"}, try r.updater.pruneWith(a, ps));
    try expectList(&.{ "0.12.0", "0.14.0", "0.15.0" }, try listing(a, l.versions));
    try expectList(&.{ "0.12.0", "0.14.0" }, (try r.info()).installed.?);
}

test "a_version_installed_under_another_name_is_neither_offered_nor_gone_back_to_and_is_removed_once_unused" {
    var e: Env = undefined;
    try e.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const l = e.layout;
    try installed(a, l, "0.22.0");
    // As a version from before the GitHub organization was renamed lies: under another scope.
    const old = try install.join(a, &.{ try install.versionDir(a, l, "0.21.0"), "node_modules/@old-owner/gasho-daemon/lib/cli.js" });
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(old).?);
    try fs.write(t.io, old, "console.log(\"0.21.0\");\n", .{});
    try su.switchTo(a, t.io, l, "0.22.0");
    try fs.write(t.io, l.update_file, "{\"from\":\"0.21.0\",\"to\":\"0.22.0\",\"at\":1}", .{});
    try expectList(&.{"0.22.0"}, try versionsOf(a, l));
    const r = try Run.create(&e, .{ .version = "0.22.0" });
    defer r.destroy();
    r.updater.load();
    try t.expect((try r.info()).previous == null);
    try t.expect((try r.info()).installed == null);
    try t.expectEqual(0, (try r.updater.pruneWith(a, try std.fmt.allocPrint(a, "node {s}", .{old}))).len);
    try expectList(&.{"0.21.0"}, try r.updater.pruneWith(a, ""));
    try expectList(&.{"0.22.0"}, try listing(a, l.versions));
}

test "versions_compare_by_their_numbers" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try t.expectEqual(std.math.Order.lt, su.compareVersions("0.9.0", "0.10.0"));
    try t.expectEqual(std.math.Order.gt, su.compareVersions("1.0.0", "0.99.99"));
    try t.expectEqual(std.math.Order.eq, su.compareVersions("0.41.0", "0.41.0"));
    try eql("0", try su.base36(a, 0));
    try eql("mimdudc0", try su.base36(a, 1_764_547_200_000));
}

// ---- the steps of an update, as the TypeScript gasho-daemon recorded them ---------------------------------------------

fn updateSteps(a: Allocator) !json.Value {
    var up: []const u8 = "";
    for (0..6) |_| {
        const file = try std.mem.concat(a, u8, &.{ up, "daemon/tests/fixtures/update/steps.json" });
        if (fs.readText(a, t.io, file)) |text| return json.parse(a, text) else |_| {}
        up = try std.mem.concat(a, u8, &.{ up, "../" });
    }
    return error.FixtureNotFound;
}

/// The files of the layout the steps compare: where `current` links, and each file as it is (null when there is none).
/// update.json's time is Date.now(), not given: it is made the steps'.
fn layoutState(a: Allocator, l: Layout, now: i64) !json.Value {
    var files = json.empty_object;
    const names = [_][]const u8{ "update.json", "trial.json", "rollback.json", "last-error.json" };
    const paths = [_][]const u8{ l.update_file, l.trial_file, l.rollback_file, l.last_error_file };
    for (names, paths, 0..) |name, path, i| {
        var text: ?[]const u8 = read(a, path) catch null;
        if (i == 0) if (text) |x| if (std.mem.indexOf(u8, x, "\"at\": ")) |at| {
            var end = at + 6;
            while (end < x.len and std.ascii.isDigit(x[end])) end += 1;
            text = try std.fmt.allocPrint(a, "{s}\"at\": {d}{s}", .{ x[0..at], now, x[end..] });
        };
        try json.put(a, &files, name, if (text) |x| .{ .string = x } else .null);
    }
    var state = json.empty_object;
    try json.put(a, &state, "current", if (readLink(a, l.current)) |p| .{ .string = p } else |_| .null);
    try json.put(a, &state, "files", files);
    return state;
}

/// Puts `state` (layoutState's) in the layout.
fn putState(l: Layout, state: json.Value) !void {
    Dir.cwd().deleteFile(t.io, l.current) catch {};
    try Dir.cwd().symLink(t.io, json.Value.asString(state.get("current")).?, l.current, .{});
    const files = state.get("files").?;
    for ([_][]const u8{ "update.json", "trial.json", "rollback.json", "last-error.json" }, [_][]const u8{ l.update_file, l.trial_file, l.rollback_file, l.last_error_file }) |name, path| {
        if (json.Value.asString(files.get(name))) |text| try fs.write(t.io, path, text, .{}) else fs.removeQuietly(t.io, path);
    }
}

/// The links of a release for the TypeScript gasho-daemon, as the steps were recorded with.
fn releaseLinks(a: Allocator, fixture: json.Value) ![]const [2][]const u8 {
    var out: std.ArrayList([2][]const u8) = .empty;
    var it = json.Value.asObject(fixture.get("release")).?.iterator();
    while (it.next()) |x| try out.append(a, .{
        try std.mem.replaceOwned(u8, a, x.key_ptr.*, "<machine>", install.machine()),
        json.Value.asString(x.value_ptr.*).?,
    });
    return out.items;
}

test "a_release_the_installer_puts_has_the_links_the_typescript_one_sees_it_by" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-update-");
    defer dir.deinit();
    try installer.linkForTsSkills(a, t.io, dir.path);
    for (try releaseLinks(a, try updateSteps(a))) |x| try eql(x[1], try readLink(a, try dir.join(a, x[0])));
}

/// What the TypeScript one recorded of an updater's info (what JSON.stringify leaves out left out).
fn infoOf(e: *Env, version: []const u8, now: i64) !json.Value {
    const a = e.arena.allocator();
    const r = try Run.create(e, .{ .version = version, .now = now });
    defer r.destroy();
    r.updater.load();
    const info = try json.parse(a, try js.stringify(a, try asJson(a, try r.info())));
    var out = json.empty_object;
    for ([_][]const u8{ "previous", "rolledBack", "progress", "installed" }) |k| {
        if (info.get(k)) |v| if (!v.isNull()) try json.put(a, &out, k, v);
    }
    return out;
}

// The steps of an update between the TypeScript gasho-daemon and a release, recorded with the TypeScript one's own
// functions. Each step gasho-daemon takes, from the state the TypeScript one left before it, leaves the same files and
// tells the same.
test "the_files_of_an_update_are_the_typescript_ones_step_by_step" {
    var outer: std.heap.ArenaAllocator = .init(t.allocator);
    defer outer.deinit();
    const fixture = try updateSteps(outer.allocator());
    const ts = json.Value.asString(fixture.get("ts")).?;
    const rust = json.Value.asString(fixture.get("rust")).?;
    const now = json.Value.asInt(fixture.get("now")).?;
    for (json.Value.asArray(fixture.get("runs")).?) |run| {
        var e: Env = undefined;
        try e.init();
        defer e.deinit();
        const a = e.arena.allocator();
        const l = e.layout;
        const start = json.Value.asString(run.get("start")).?;
        // The TypeScript one as npm put it, and a release as install.sh puts it.
        const package = try install.join(a, &.{ try install.versionDir(a, l, ts), "node_modules/@4rtofl/gasho-daemon" });
        try Dir.cwd().createDirPath(t.io, try install.join(a, &.{ package, "lib" }));
        try fs.write(t.io, try install.join(a, &.{ package, "lib/cli.js" }), try std.fmt.allocPrint(a, "console.log(\"{s}\");\n", .{ts}), .{});
        try installed(a, l, rust);
        try writeExec(try install.join(a, &.{ try install.versionDir(a, l, rust), "gasho-terminal-host" }), "#!/bin/sh\n");
        for (try releaseLinks(a, fixture)) |x| {
            const link = try install.join(a, &.{ try install.versionDir(a, l, rust), x[0] });
            try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(link).?);
            try Dir.cwd().symLink(t.io, x[1], link, .{});
        }
        try su.switchTo(a, t.io, l, start);
        var before = try layoutState(a, l, now);
        for (json.Value.asArray(run.get("steps")).?, 0..) |step, i| {
            const after = step.get("after").?;
            if (!std.mem.eql(u8, json.Value.asString(step.get("by")).?, "rust")) {
                before = after;
                continue;
            }
            try putState(l, before);
            // The version on trial, which most steps are of.
            const to: []const u8 = if (su.readTrial(a, t.io, l.trial_file)) |x| x.to else "";
            var result: json.Value = .null;
            switch (i) {
                0 => {
                    const from_ts = std.mem.eql(u8, start, ts);
                    _ = try su.switchOnTrial(a, t.io, l, if (from_ts) ts else rust, if (from_ts) rust else ts, now);
                },
                1 => result = if (try su.startOnTrial(a, t.io, l, to, now + 1)) |v| .{ .string = v } else .null,
                2 => result = try infoOf(&e, to, now + 10_000),
                3 => su.stoppedOnTrial(a, t.io, l, to),
                4 => result = if (try su.startOnTrial(a, t.io, l, to, now + 2)) |v| .{ .string = v } else .null,
                5 => su.recordFailure(a, t.io, l, to, "Cannot read properties of undefined", now + 3),
                6 => result = if (try su.startOnTrial(a, t.io, l, to, now + 4)) |v| .{ .string = v } else .null,
                7 => result = try infoOf(&e, try current(a, l), now + 10_000),
                else => return error.NoSuchStep,
            }
            try t.expect(result.eql(step.get("result") orelse .null));
            const state = try layoutState(a, l, now);
            if (!state.eql(after)) {
                std.debug.print("\nstep {d}\nexpected {s}\nfound    {s}\n", .{ i, try js.stringify(a, after), try js.stringify(a, state) });
                return error.TestExpectedSameFiles;
            }
            before = after;
        }
    }
}
