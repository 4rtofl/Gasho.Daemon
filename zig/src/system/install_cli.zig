// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! main.rs's commands of installing and updating: `install`, `doctor`, `service`, `update`, the start of the service
//! by `register`, and what `run` does before and after the daemon (the service's copy on macOS, the trial).

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const config = @import("../core/config.zig");
const control = @import("../core/control.zig");
const hooks = @import("../core/hooks.zig");
const daemon = @import("../core/daemon.zig");
const terminal = @import("../session/terminal.zig");
const install = @import("install.zig");
const installer = @import("installer.zig");
const release = @import("release.zig");
const self_update = @import("self_update.zig");
const setup = @import("setup.zig");
const update_cli = @import("update_cli.zig");
const doctor_agy = @import("doctor_agy.zig");
const Layout = install.Layout;
const Install = install.Install;

const version = daemon.version;

/// What every command here gets. A command that fails says why in `why`, for main to print.
pub const Ctx = struct {
    arena: Allocator,
    io: Io,
    why: *Why,

    fn fail(c: Ctx, comptime format: []const u8, args: anytype) error{ Failed, OutOfMemory } {
        return c.why.fail(c.arena, format, args);
    }

    fn print(c: Ctx, comptime format: []const u8, args: anytype) error{OutOfMemory}!void {
        const text = try std.fmt.allocPrint(c.arena, format, args);
        var left: []const u8 = text;
        while (left.len > 0) {
            const n = std.c.write(1, left.ptr, left.len);
            if (n <= 0) return;
            left = left[@intCast(n)..];
        }
    }

    /// The state folder: beside the registration.
    fn stateDir(c: Ctx) ![]const u8 {
        return std.fs.path.dirname(try config.credentialsPath(c.arena)) orelse "";
    }
};

/// How this copy was installed, and the command to suggest.
pub const Here = struct {
    layout: Layout,
    install: Install,

    pub fn of(c: Ctx) !Here {
        const layout = try install.layoutOf(c.arena);
        return .{ .layout = layout, .install = try install.thisInstall(c.arena, c.io, layout) };
    }

    fn command(h: Here) []const u8 {
        return install.commandOf(h.install);
    }
};

fn thisPlatform() []const u8 {
    const m = install.machine();
    return m[0 .. std.mem.findScalar(u8, m, '-') orelse m.len];
}

/// The Node.js the service runs the TypeScript gasho-daemon with (when `current` goes back to it), as a path Homebrew
/// keeps across its versions. "node" when there is none.
fn serviceNode(c: Ctx) ![]const u8 {
    const node = try self_update.nodeOf(c.arena, c.io);
    const resolver: setup.Resolver = .{ .io = c.io };
    const real = resolver.realpath(c.arena, node) orelse node;
    return setup.stableNode(c.arena, real, resolver);
}

/// The service's file (a systemd unit, a launchd agent) that runs gasho-daemon as `how` says.
fn serviceText(c: Ctx, how: Install, layout: Layout, command: []const u8) ![]const u8 {
    const a = c.arena;
    const home = util.homeDir();
    const node = try serviceNode(c);
    const run = try install.serviceCommand(a, how, node, home, layout);
    const input: setup.ServiceInput = .{
        .argv = run.argv,
        .cwd = run.cwd,
        .path = try setup.servicePath(a, node, util.getenv("PATH")),
        .home = home,
    };
    if (builtin.os.tag == .linux) return setup.systemdUnit(a, input);
    if (builtin.os.tag == .macos) return setup.launchdPlist(a, input);
    return c.fail("no service file for {s}; run the daemon with: {s} run", .{ thisPlatform(), command });
}

/// The name of the user running this (`os.userInfo().username`).
fn userName() []const u8 {
    if (std.c.getpwuid(std.c.getuid())) |pw| {
        if (pw.name) |n| return std.mem.span(n);
    }
    return util.getenv("USER") orelse "";
}

/// On Linux, a user service stops when its user logs out, unless lingering is on.
fn lingerHint(c: Ctx) !void {
    if (builtin.os.tag != .linux) return;
    const user = userName();
    const linger = linger: {
        const out = std.process.run(c.arena, c.io, .{
            .argv = &.{ "loginctl", "show-user", user, "-p", "Linger", "--value" },
        }) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => break :linger "",
        };
        if (out.term != .exited or out.term.exited != 0) break :linger "";
        break :linger std.mem.trim(u8, out.stdout, " \t\r\n");
    };
    if (std.mem.eql(u8, linger, "no"))
        try c.print("to keep it running while you are logged out: loginctl enable-linger {s}\n", .{user});
}

fn serviceFileOrErr(c: Ctx, command: []const u8) ![]const u8 {
    return try setup.serviceFile(c.arena, util.homeDir()) orelse
        c.fail("no service for {s}; run the daemon with: {s} run", .{ thisPlatform(), command });
}

/// `service install`: writes the service's file again for the version installed (`current`, as `gasho-daemon install`
/// set it up) or, built from a clone, for this program, and has the service manager (re)start the daemon with it. It
/// installs nothing: install.sh does.
fn serviceInstall(c: Ctx, h: Here) !void {
    const a = c.arena;
    const command = h.command();
    const file = try serviceFileOrErr(c, command);
    const text = try serviceText(c, h.install, h.layout, command);
    // The copy launchd starts (macOS): current's gasho-daemon, or this one when current has none (the TypeScript one).
    const current = try install.binaryIn(a, h.layout.current);
    const program = if (install.executable(current))
        fs.canonicalize(a, c.io, current) catch current
    else
        install.thisProgram(a, c.io);
    try installer.placeCopyFor(a, c.io, h.layout, text, program, c.why);
    _ = try installer.writeServiceFile(a, c.io, file, text, c.why);
    try installer.activate(a, c.io, file, c.why);
    switch (h.install) {
        .managed => |v| try c.print("gasho-daemon {s} runs as a service; Gasho can update it from now on\n", .{v}),
        .repo => try c.print("gasho-daemon runs as a service (from this clone)\n", .{}),
    }
    try lingerHint(c);
}

/// `service install|print`. `usage` is what to fail with for anything else.
pub fn service(c: Ctx, args: []const []const u8, usage: []const u8) !u8 {
    const h = try Here.of(c);
    const action: []const u8 = if (args.len > 0) args[0] else "";
    if (std.mem.eql(u8, action, "install")) {
        try serviceInstall(c, h);
    } else if (std.mem.eql(u8, action, "print")) {
        try c.print("{s}", .{try serviceText(c, h.install, h.layout, h.command())});
    } else return c.fail("{s}", .{usage});
    return 0;
}

fn hostname(arena: Allocator) ![]const u8 {
    var buf: [256]u8 = @splat(0);
    if (std.c.gethostname(&buf, buf.len) != 0) return "";
    const end = std.mem.findScalar(u8, &buf, 0) orelse buf.len;
    return util.utf8Lossy(arena, try arena.dupe(u8, buf[0..end]));
}

/// Registers with the Gasho server and saves the registration.
pub fn registerWith(c: Ctx, server: []const u8, code: []const u8, name: ?[]const u8, allow_http: bool) !void {
    const a = c.arena;
    const called = name orelse util.getenv("GASHO_MACHINE") orelse try hostname(a);
    const creds = try config.register(a, c.io, server, code, called, allow_http, c.why);
    const file = try config.credentialsPath(a);
    config.saveCredentials(a, c.io, file, creds) catch |e| return c.fail("{s}: {s}", .{ file, try osError(a, e) });
    try c.print("registered \"{s}\" ({s}) with {s}\n", .{ creds.name, creds.machine_id, creds.server });
    try c.print("saved to {s}\n", .{file});
    if (try config.httpNotice(a, creds.server)) |notice| try c.print("{s}\n", .{notice});
}

/// After `register`: installed by `gasho-daemon install` without a registration, its service starts now.
pub fn startInstalledService(c: Ctx) !void {
    const a = c.arena;
    const file = try setup.serviceFile(a, util.homeDir()) orelse return;
    if (!fs.exists(c.io, file)) return;
    if (try self_update.currentVersion(a, c.io, try install.layoutOf(a)) == null) return;
    try installer.activate(a, c.io, file, c.why);
    try c.print("started the service ({s})\n", .{file});
}

/// Whether the daemon's hook server answers (it runs), waiting up to `wait` for it. `older`: a version that may be from
/// before the hook socket, and listens on the port alone.
fn waitListening(c: Ctx, wait: Io.Duration, older: bool) !bool {
    const a = c.arena;
    var why: Why = .{};
    const port = config.hookPort(a, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return false,
    };
    const socket = try hooks.hookSocketOf(a, try c.stateDir(), port);
    const until = Io.Clock.awake.now(c.io).addDuration(wait);
    while (true) {
        if (Io.net.UnixAddress.init(socket)) |address| {
            if (address.connect(c.io)) |stream| {
                stream.close(c.io);
                return true;
            } else |_| {}
        } else |_| {}
        if (older) {
            const tcp: Io.net.IpAddress = .{ .ip4 = .loopback(port) };
            if (tcp.connect(c.io, .{ .mode = .stream })) |stream| {
                stream.close(c.io);
                return true;
            } else |_| {}
        }
        if (Io.Clock.awake.now(c.io).durationTo(until).nanoseconds <= 0) return false;
        try c.io.sleep(.fromMilliseconds(500), .awake);
    }
}

/// `install` (installer.rs): run from what install.sh unpacked. `env_code` is the registration code of the environment;
/// `usage` is the commands' usage, after what is wrong with the arguments.
pub fn installRelease(c: Ctx, args: []const []const u8, env_code: ?[]const u8, usage: []const u8) !u8 {
    const a = c.arena;
    const io = c.io;
    const parsed = installer.parseArgs(a, args, env_code, c.why) catch |e| switch (e) {
        error.Failed => return c.fail("{s}\n\n{s}", .{ c.why.text, usage }),
        else => return e,
    };
    const layout = try install.layoutOf(a);
    const command = install.PROGRAM;
    const file = try serviceFileOrErr(c, command);
    const home = util.homeDir();
    const program = install.thisProgram(a, io);
    const from = std.fs.path.dirname(program) orelse "";
    const found = try installer.found(a, io, layout, version);

    // Registered first: a wrong code changes nothing.
    if (parsed.server) |server| if (parsed.code) |code|
        try registerWith(c, server, code, parsed.name, parsed.allow_http);
    var ignored: Why = .{};
    const registered = if (config.loadCredentials(a, io, try config.credentialsPath(a), &ignored)) |_| true else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => false,
    };

    try c.print("installing gasho-daemon {s} in {s}\n", .{ version, layout.versions });
    const node = try serviceNode(c);
    const dir = try installer.placeRelease(a, io, layout, version, from, c.why);
    try self_update.checkVersion(a, io, dir, version, node, c.why);

    const linked = installer.linkBin(a, io, layout, home) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return c.fail("{s}: {s}", .{ try installer.binDir(a, home), try osError(a, e) }),
    };
    const current = try install.binaryIn(a, layout.current);
    switch (linked) {
        .linked => |link| try c.print("linked {s} to {s}\n", .{ link, current }),
        .taken => |link| try c.print("left {s} as it is (it is not a link); run {s} instead\n", .{ link, current }),
    }
    const bin = try installer.binDir(a, home);
    if (!installer.onPath(bin, util.getenv("PATH") orelse "")) {
        const rc = try installer.rcFor(a, io, home, util.getenv("SHELL") orelse "", util.getenv("ZDOTDIR"), builtin.os.tag == .macos);
        if (installer.addLine(a, io, rc.file, rc.line)) |added| {
            if (added)
                try c.print("added {s} to PATH in {s}\n", .{ bin, rc.file })
            else
                try c.print("{s} puts {s} on PATH already\n", .{ rc.file, bin });
        } else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => try c.print("could not add {s} to PATH in {s}: {s}\n", .{ bin, rc.file, try osError(a, e) }),
        }
        try c.print("open a new shell to use gasho-daemon (or run: {s})\n", .{rc.line});
    }

    const text = try serviceText(c, installer.managed(version), layout, command);
    try installer.placeCopyFor(a, io, layout, text, try install.binaryIn(a, dir), c.why);
    var code: u8 = 0;
    take: {
        switch (found) {
            .this => {
                const changed = try installer.writeServiceFile(a, io, file, text, c.why);
                if (changed and registered) {
                    try installer.activate(a, io, file, c.why);
                    try c.print("gasho-daemon {s} was installed already; restarted it with the service's file written again\n", .{version});
                } else try c.print("gasho-daemon {s} is installed already\n", .{version});
                break :take;
            },
            .other => |before| if (registered) {
                const since = util.nowMs();
                try installer.takeOver(a, io, layout, file, text, before, version, since, .{}, c.why);
                const trial_ms = self_update.trialMsOf(util.getenv("GASHO_DAEMON_PROBATION_MS"));
                const wait = installer.trialWait(trial_ms);
                try c.print("waiting for gasho-daemon {s} to start and be confirmed (its trial takes {d} s; up to {d} s)\n", .{
                    version, @divTrunc(trial_ms, 1000), wait.toSeconds(),
                });
                const hint = try installer.logHint(a, home);
                if (try installer.waitForTrial(a, io, layout, before, version, since, wait)) |end| switch (end) {
                    .confirmed => try c.print("gasho-daemon {s} runs and is confirmed\n", .{version}),
                    .rolled_back => |why| {
                        try c.print("gasho-daemon {s} did not start well, so it went back to {s}: {s}\n", .{ version, before, why orelse "no reason recorded" });
                        try c.print("see the log: {s}\n", .{hint});
                        // The version before starts once the service manager starts it again (systemd waits 5 s).
                        _ = try waitListening(c, .fromSeconds(30), true);
                        code = installer.EXIT_ROLLED_BACK;
                    },
                } else {
                    try c.print("gasho-daemon {s} is not confirmed yet; it goes back to {s} by itself if it does not start well. See the log: {s}\n", .{ version, before, hint });
                    code = installer.EXIT_UNSETTLED;
                }
                break :take;
            },
            .nothing => {},
        }
        _ = try installer.writeServiceFile(a, io, file, text, c.why);
        self_update.switchTo(a, io, layout, version) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return c.fail("{s}: {s}", .{ layout.current, try osError(a, e) }),
        };
        if (registered) {
            try installer.activate(a, io, file, c.why);
            try c.print("gasho-daemon {s} runs as a service\n", .{version});
            _ = try waitListening(c, .fromSeconds(15), false);
        } else try c.print("gasho-daemon {s} is installed; register this machine to start it:\n  {s} register --server http://<Gasho server>:7742 --code <code>\n", .{ version, command });
    }
    try lingerHint(c);
    try c.print("\n", .{});
    // What hooks install writes from now on: `current`'s gasho-daemon.
    const hooks_program = try install.lastingProgramOf(a, .{ .managed = version }, layout);
    const checks = try doctorChecks(c, command, hooks_program);
    try c.print("{s}\n", .{try setup.formatChecks(a, checks, version)});
    return code;
}

/// `doctor`'s checks, with `command` in its hints.
fn doctorChecks(c: Ctx, command: []const u8, hooks_program: []const u8) ![]const setup.Check {
    const a = c.arena;
    const io = c.io;
    const claude_dir = util.getenv("GASHO_CLAUDE_DIR");
    const settings_file = if (claude_dir) |d|
        (if (d.len == 0) "settings.json" else try std.fs.path.join(a, &.{ d, "settings.json" }))
    else
        try std.fs.path.join(a, &.{ util.homeDir(), ".claude", "settings.json" });
    const state_dir = try c.stateDir();
    const hook_port = try config.hookPort(a, c.why);
    var why: Why = .{};
    const request = try json.from(a, .{ .op = "daemon.status" });
    const status: ?json.Value = control.controlRequest(a, io, try control.controlSocketOf(a, state_dir), request, .fromSeconds(5), &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => null,
    };
    const found = try setup.doctor(a, io, .{
        .claude_bin = util.getenv("GASHO_CLAUDE_BIN") orelse "claude",
        .gh_bin = util.getenv("GASHO_GH_BIN") orelse "gh",
        .hook_port = hook_port,
        .hook_socket = try hooks.hookSocketOf(a, state_dir, hook_port),
        .status = status,
        .settings_file = settings_file,
        .service_file = try setup.serviceFile(a, util.homeDir()),
        .command = command,
        .node = try self_update.nodeOf(a, io),
        .terminal_host = try terminal.nativeHost(a, try install.thisReleaseProgram(a, io)),
        .hooks_program = hooks_program,
    });
    var checks: std.ArrayList(setup.Check) = .empty;
    try checks.appendSlice(a, found);
    try checks.append(a, try setup.modesCheck(a, io, state_dir));
    var agy_bin: []const u8 = util.getenv("GASHO_AGY_BIN") orelse "";
    if (agy_bin.len == 0) agy_bin = "agy";
    const agy = self_update.isFile(io, agy_bin) or try self_update.which(a, io, agy_bin) != null;
    if (try doctor_agy.check(a, io, try doctor_agy.defaultFile(a), state_dir, hooks_program, agy)) |check|
        try checks.append(a, check);
    return checks.items;
}

/// `doctor`: 1 when a check fails.
pub fn doctor(c: Ctx) !u8 {
    const h = try Here.of(c);
    const checks = try doctorChecks(c, h.command(), try install.lastingProgramOf(c.arena, h.install, h.layout));
    try c.print("{s}\n", .{try setup.formatChecks(c.arena, checks, version)});
    for (checks) |check| if (check.level == .fail) return 1;
    return 0;
}

// ---- update ----------------------------------------------------------------------------------------------------------

const Update = struct {
    c: Ctx,
    socket: []const u8,
    releases: []const u8,

    fn of(ctx: *anyopaque) *Update {
        return @ptrCast(@alignCast(ctx));
    }

    fn request(ctx: *anyopaque, arena: Allocator, req: json.Value, why: *Why) update_cli.Error!json.Value {
        const u = of(ctx);
        return control.controlRequest(arena, u.c.io, u.socket, req, control.request_wait, why);
    }

    fn latest(ctx: *anyopaque, arena: Allocator, why: *Why) update_cli.Error!?[]const u8 {
        const u = of(ctx);
        return release.latestVersion(arena, u.c.io, u.releases, why);
    }

    fn out(ctx: *anyopaque, line: []const u8) void {
        of(ctx).c.print("{s}\n", .{line}) catch {};
    }

    fn sleep(ctx: *anyopaque, duration: Io.Duration) error{Canceled}!void {
        return of(ctx).c.io.sleep(duration, .awake);
    }

    fn now(_: *anyopaque) i64 {
        return util.nowMs();
    }
};

/// `update`.
pub fn update(c: Ctx, args: []const []const u8) !u8 {
    const a = c.arena;
    var u: Update = .{
        .c = c,
        .socket = try control.controlSocketOf(a, try c.stateDir()),
        .releases = install.releasesBase(),
    };
    return update_cli.updateCommand(a, c.io, args, &.{
        .ctx = &u,
        .request = Update.request,
        .latest = Update.latest,
        .out = Update.out,
        .sleep = Update.sleep,
        .now = Update.now,
        .install_command = try install.installCommand(a),
        .releases = u.releases,
        .log_hint = try installer.logHint(a, util.homeDir()),
        .poll = .fromSeconds(1),
        .switch_wait = update_cli.SWITCH_WAIT,
    }, c.why);
}

// ---- run -------------------------------------------------------------------------------------------------------------

/// Runs `program` with `args` in place of this process; returns only when it could not.
fn exec(c: Ctx, first: []const []const u8, args: []const []const u8) anyerror {
    var argv: std.ArrayList([]const u8) = .empty;
    argv.appendSlice(c.arena, first) catch |e| return e;
    argv.appendSlice(c.arena, args) catch |e| return e;
    return std.process.replace(c.io, .{ .argv = argv.items });
}

/// On macOS, the service's gasho-daemon runs from its copy at a path that stays across versions, for macOS to keep what
/// the user allowed it (install.placeServiceCopy). launchd starts the copy itself, which becomes the version `current`
/// links to (install.copyStart); an agent of the form before, until launchd loads it again, starts current's
/// gasho-daemon, which puts a copy of itself there and runs it. Before the trial (startOnTrial): a start counted before
/// it would be counted again by the copy, and taken for a failure. Returns only when it runs as it is.
fn runFromServiceCopy(c: Ctx, layout: Layout, args: []const []const u8) !void {
    const a = c.arena;
    const io = c.io;
    const program = install.thisProgram(a, io);
    if (!install.isServiceCopy(a, io, program, layout)) {
        if (install.placeServiceCopy(a, io, program, layout)) |placed| {
            if (placed) |copy| {
                const e = exec(c, &.{copy}, args);
                log("could not run {s}: {s}; running from the version's folder", .{ copy, try osError(a, e) });
            }
        } else |e| log("could not copy gasho-daemon to {s}: {s}; running from the version's folder", .{ layout.service_copy, try osError(a, e) });
        return;
    }
    switch (try install.copyStart(a, io, layout, version)) {
        .run => {},
        .replace => |current| {
            if (install.placeServiceCopy(a, io, current, layout)) |_| {
                const e = exec(c, &.{layout.service_copy}, args);
                log("could not run {s}: {s}", .{ layout.service_copy, try osError(a, e) });
            } else |e| log("could not copy {s} to {s}: {s}", .{ current, layout.service_copy, try osError(a, e) });
            // From its version's folder: macOS still takes the copy for the program launchd started.
            const e = exec(c, &.{current}, args);
            log("could not run {s}: {s}; running {s} as it is", .{ current, try osError(a, e), version });
        },
        .typescript => |cli| {
            const e = exec(c, &.{ try self_update.nodeOf(a, io), cli }, args);
            log("could not run {s} on Node.js: {s}; running {s} as it is", .{ cli, try osError(a, e), version });
        },
    }
}

/// What `run` does before the daemon reads its settings.
pub const Start = struct {
    setup: self_update.UpdateSetup,
    /// Whether the starts and stops are counted (an installed version, run as its service).
    counted: bool,

    /// Why it could not start, for the version before to show once it has gone back.
    pub fn failed(s: Start, c: Ctx, why: []const u8) void {
        if (s.counted) self_update.recordFailure(c.arena, c.io, s.setup.layout, version, why, util.nowMs());
    }
};

/// Before `run`: the service's copy on macOS (`args` are this program's, without its name), then the trial. Null: a
/// version on trial that ended before it was confirmed has gone back, and gasho-daemon ends with update_exit_code.
pub fn beforeRun(c: Ctx, args: []const []const u8) !?Start {
    const a = c.arena;
    const h = try Here.of(c);
    const service_run = self_update.runAsService(a, c.io);
    if (builtin.os.tag == .macos and h.install == .managed and service_run) try runFromServiceCopy(c, h.layout, args);
    const counted = h.install == .managed and service_run;
    // After an update, a version on trial that ended before it was confirmed goes back first.
    if (counted and try self_update.startOnTrial(a, c.io, h.layout, version, util.nowMs()) != null) {
        // The version before may have no `hooks relay`: the hooks must not fail at each of its hooks.
        hooks.fitHooksToCurrent(a, c.io, versionsOf(h.layout), .{});
        return null;
    }
    return .{
        .counted = counted,
        .setup = .{
            .install = h.install,
            .layout = h.layout,
            .service = service_run,
            .service_file = if (h.install == .managed) try setup.serviceFile(a, util.homeDir()) else null,
        },
    };
}

fn versionsOf(layout: Layout) hooks.Versions {
    return .{ .versions = layout.versions, .current = layout.current };
}

/// After the daemon has ended with `code`: an update switched `current`, and to a version without `hooks relay` (back
/// to one before it), the hooks must be of the form it has. Nothing else runs then (the daemon's tasks have ended), so
/// that asking the new version cannot get what another start holds (4rtofl/Gasho.Epic#1682).
pub fn afterRun(c: Ctx, s: Start, code: u8) void {
    if (code == self_update.update_exit_code) hooks.fitHooksToCurrent(c.arena, c.io, versionsOf(s.setup.layout), .{});
}
