// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon update [VERSION]` (update_cli.rs, #26): has the gasho-daemon running as the service update itself, as
//! the "更新" of Gasho's screen does (daemon.update), and waits for the end. Without VERSION, the latest release
//! (<releases>/latest.json): there is one version of gasho-daemon, always the latest, whatever the app
//! (4rtofl/Gasho.Daemon#343). One older than the version that runs is no update: no version goes back by it (a version
//! is gone back to only when named). It asks through the control socket (daemon.status, daemon.update), says each step of
//! the update as the daemon reports it, and once the daemon has switched `current` and ended, waits for the new version's
//! trial by the files of the layout, as `gasho-daemon install` does (installer.zig):
//!
//!   0  the version runs and is confirmed (or ran already)
//!   1  the update failed (nothing changed), or the new version did not start well and went back by itself
//!   2  it had not ended when this stopped waiting

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const codec = @import("../proto/codec.zig");
const install = @import("install.zig");
const installer = @import("installer.zig");
const release = @import("release.zig");
const self_update = @import("self_update.zig");
const Step = protocol.DaemonUpdateStep;

pub const UPDATE_USAGE =
    "  update [VERSION]                                 update the gasho-daemon that runs as a service to VERSION (default:\n" ++
    "                                                   the latest release, unless it is older than the one that runs),\n" ++
    "                                                   as Gasho's screen does, and wait until it runs\n" ++
    "                                                   and is confirmed (0), or failed or went back (1), or is not settled (2)";

/// How long the daemon may take to download, check and switch: the download (release.zig), the check and the inputs
/// still to type (trial.zig), and some time besides.
pub const SWITCH_WAIT: Io.Duration = .fromSeconds((10 + 1 + 5 + 2) * 60);

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// What `gasho-daemon update` needs: the control socket, the latest release, where to print, and time.
pub const CliIo = struct {
    ctx: *anyopaque,
    /// One request on the control socket; its failure is said in `why`.
    request: *const fn (ctx: *anyopaque, arena: Allocator, req: json.Value, why: *Why) Error!json.Value,
    /// The latest release's version (release.latestVersion); null while there is none.
    latest: *const fn (ctx: *anyopaque, arena: Allocator, why: *Why) Error!?[]const u8,
    out: *const fn (ctx: *anyopaque, line: []const u8) void,
    sleep: *const fn (ctx: *anyopaque, d: Io.Duration) error{Canceled}!void,
    /// Date.now().
    now: *const fn (ctx: *anyopaque) i64,
    /// What runs install.sh, for a daemon that does not run as the service.
    install_command: []const u8,
    /// Where the releases are, for the messages.
    releases: []const u8,
    /// Where the service's log is, for the messages.
    log_hint: []const u8,
    poll: Io.Duration,
    switch_wait: Io.Duration,

    fn say(c: *const CliIo, arena: Allocator, comptime fmt: []const u8, args: anytype) Allocator.Error!void {
        c.out(c.ctx, try std.fmt.allocPrint(arena, fmt, args));
    }
};

/// The daemon's state on the control socket.
const Status = struct {
    version: []const u8,
    home: ?[]const u8,
    update: protocol.DaemonUpdateInfo,
};

fn statusOf(arena: Allocator, v: json.Value, why: *Why) Error!Status {
    const ok = v.get("ok");
    if (ok == null or !ok.?.eql(.{ .bool = true })) {
        const text = json.Value.asString(v.get("error")) orelse "no answer";
        return why.fail(arena, "gasho-daemon could not say how it runs: {s}", .{text});
    }
    var said: Why = .{};
    const update = codec.fromJsonWhy(protocol.DaemonUpdateInfo, arena, v.get("update") orelse .null, &said) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "a bad answer from gasho-daemon: {s}", .{said.text}),
    };
    return .{
        .version = json.Value.asString(v.get("version")) orelse "",
        .home = json.Value.asString(v.get("home")),
        .update = update,
    };
}

fn ask(c: *const CliIo, arena: Allocator, why: *Why) Error!Status {
    var req = json.empty_object;
    try json.put(arena, &req, "op", .{ .string = "daemon.status" });
    return statusOf(arena, try c.request(c.ctx, arena, req, why), why);
}

fn stepLine(arena: Allocator, step: Step, version: []const u8) Allocator.Error!?[]const u8 {
    return switch (step) {
        .install => try std.fmt.allocPrint(arena, "installing gasho-daemon {s} (downloading it unless it is installed)", .{version}),
        .check => try std.fmt.allocPrint(arena, "checking that gasho-daemon {s} starts", .{version}),
        .wait => "waiting for the inputs still to be typed into sessions",
        .restart => try std.fmt.allocPrint(arena, "switched to gasho-daemon {s}; the service starts it", .{version}),
        .trial, .unrecognized => null,
    };
}

const usage_text = "usage: gasho-daemon\n" ++ UPDATE_USAGE;

/// Returns the exit code. A failure (`why`) ends with 1.
pub fn updateCommand(arena: Allocator, io: Io, args: []const []const u8, c: *const CliIo, why: *Why) Error!u8 {
    var wanted: ?[]const u8 = null;
    if (args.len == 1 and install.isVersion(args[0])) {
        wanted = args[0];
    } else if (args.len == 1 and !std.mem.startsWith(u8, args[0], "-")) {
        return why.fail(arena, "not a version: {s} (x.y.z)\n{s}", .{ args[0], usage_text });
    } else if (args.len != 0) return why.fail(arena, "{s}", .{usage_text});

    const status = ask(c, arena, why) catch |e| switch (e) {
        error.Failed => return why.fail(
            arena,
            "{s}\n\ngasho-daemon updates itself only while it runs as the service install.sh set up. To install it (or set it up again) on this machine:\n  {s}",
            .{ why.text, c.install_command },
        ),
        else => return e,
    };
    if (!status.update.can_update) {
        const said = status.update.reason orelse "this gasho-daemon cannot update itself";
        if (status.update.command) |cmd| return why.fail(arena, "{s}\n  {s}", .{ said, cmd });
        return why.fail(arena, "{s}", .{said});
    }
    const from = status.version;
    const target = wanted orelse target: {
        const url = try release.latestUrl(arena, c.releases);
        const latest = try c.latest(c.ctx, arena, why) orelse return why.fail(
            arena,
            "no release is the latest yet at {s} (there are pre-releases only): name the version, as gasho-daemon update 1.2.3",
            .{url},
        );
        if (install.isVersion(from) and self_update.compareVersions(latest, from) == .lt) {
            try c.say(arena, "gasho-daemon {s} runs, which is newer than the latest release ({s}): it stays at {s} until a newer one is out", .{ from, latest, from });
            return 0;
        }
        break :target latest;
    };
    if (std.mem.eql(u8, target, from)) {
        try c.say(arena, "gasho-daemon {s} runs already", .{target});
        return 0;
    }
    const home = status.home orelse return why.fail(arena, "gasho-daemon did not say where its versions are", .{});
    const layout = try install.layoutIn(arena, home);
    const trial_ms = status.update.trial_ms orelse self_update.trial_ms_default;

    const since = c.now(c.ctx);
    var req = json.empty_object;
    try json.put(arena, &req, "op", .{ .string = "daemon.update" });
    try json.put(arena, &req, "version", .{ .string = target });
    const started = try c.request(c.ctx, arena, req, why);
    const ok = started.get("ok");
    if (ok == null or !ok.?.eql(.{ .bool = true })) {
        const text = json.Value.asString(started.get("error")) orelse "it did not begin";
        return why.fail(arena, "gasho-daemon {s} did not update to {s}: {s}", .{ from, target, text });
    }
    try c.say(arena, "updating gasho-daemon {s} to {s}", .{ from, target });

    // Until the daemon has switched `current` and ended (or the new version answers already).
    var said: ?Step = null;
    var waited: i96 = 0;
    while (true) {
        var ignored: Why = .{};
        if (ask(c, arena, &ignored)) |s| {
            if (std.mem.eql(u8, s.version, target)) break;
            if (s.update.failed) |f| if (std.mem.eql(u8, f.version, target) and f.at >= since) {
                try c.say(arena, "gasho-daemon {s} did not update to {s}: {s}", .{ from, target, f.@"error" });
                return 1;
            };
            if (s.update.progress) |p| if (std.mem.eql(u8, p.version, target) and said != p.step) {
                said = p.step;
                if (try stepLine(arena, p.step, target)) |line| c.out(c.ctx, line);
                if (p.step == .restart) break;
            };
        } else |e| switch (e) {
            // Ended: for the new version, once `current` is switched to it; else it ended for another reason, and the
            // service starts it again.
            error.Failed => if (try self_update.currentVersion(arena, io, layout)) |v| {
                if (std.mem.eql(u8, v, target)) break;
            },
            else => return e,
        }
        if (waited >= c.switch_wait.nanoseconds) {
            try c.say(arena, "gasho-daemon {s} has not switched to {s} yet; see the log: {s}", .{ from, target, c.log_hint });
            return installer.EXIT_UNSETTLED;
        }
        try c.sleep(c.ctx, c.poll);
        waited += c.poll.nanoseconds;
    }
    if (said != .restart) try c.say(arena, "switched to gasho-daemon {s}; the service starts it", .{target});
    const wait = installer.trialWait(trial_ms);
    try c.say(arena, "waiting for gasho-daemon {s} to start and be confirmed (its trial takes {d} s; up to {d} s)", .{ target, @divTrunc(trial_ms, 1000), wait.toSeconds() });
    const end = try installer.waitForTrial(arena, io, layout, from, target, since, wait) orelse {
        try c.say(arena, "gasho-daemon {s} is not confirmed yet; it goes back to {s} by itself if it does not start well. See the log: {s}", .{ target, from, c.log_hint });
        return installer.EXIT_UNSETTLED;
    };
    switch (end) {
        .confirmed => {
            try c.say(arena, "gasho-daemon {s} runs and is confirmed", .{target});
            return 0;
        },
        .rolled_back => |e| {
            try c.say(arena, "gasho-daemon {s} did not start well, so it went back to {s}: {s}", .{ target, from, e orelse "no reason recorded" });
            try c.say(arena, "see the log: {s}", .{c.log_hint});
            return installer.EXIT_ROLLED_BACK;
        },
    }
}

test {
    _ = @import("update_cli_test.zig");
}
