// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 導入・更新・試しの起動の部の口（daemon/trial.rs）。
//!
//! A version on trial is confirmed once it has been up for the trial after its start, and its hook server answers.
//! Until then a panic, a failure to start or a start that does not end in `trial_start_limit` ends it with why
//! (last-error.json), and its next start goes back to the version before (self_update.startOnTrial, which main.zig
//! runs before anything else); a stop (SIGTERM, a restart of the machine) is not a failure, and the next start tries
//! it again.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const util = @import("../base/util.zig");
const task = @import("../base/task.zig");
const codec = @import("../proto/codec.zig");
const Why = @import("../base/why.zig").Why;
const Daemon = @import("../core/daemon.zig").Daemon;
const agents = @import("../agents/daemon.zig");
const daemon_mod = @import("../core/daemon.zig");
const control = @import("../core/control.zig");
const hooks = @import("../core/hooks.zig");
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const asleep = @import("../session/asleep.zig");
const install = @import("install.zig");
const self_update = @import("self_update.zig");
const Updater = self_update.Updater;
const UpdateSetup = self_update.UpdateSetup;

/// The file in the state folder where an older gasho-daemon kept the release channel the Gasho server said last.
/// There is no channel now (4rtofl/Gasho.Daemon#343): it is removed, unread.
pub const old_channel_file = "release-channel";

/// How long after starting the folders of versions no longer used are removed (see Updater.prune).
const prune_versions: Io.Duration = .fromSeconds(2 * 60);
/// How long a version on trial may take to start: past it, the start is taken to hang.
pub const trial_start_limit: Io.Duration = .fromSeconds(5 * 60);
/// How long an update waits for the inputs still to be typed, before it gives up.
const wait_inputs: Io.Duration = .fromSeconds(5 * 60);
const wait_poll: Io.Duration = .fromSeconds(1);

pub const State = struct {
    /// How this gasho-daemon was installed and runs; main.zig sets it before `Daemon.run`.
    setup: ?UpdateSetup = null,
    updater: ?*Updater = null,
    /// The trial under way, from beginTrial to trialStarted; its memory lasts to deinit.
    failing: ?*Failing = null,
    /// The tasks that watch the trial and remove old versions.
    group: Io.Group = .init,
};

/// Removes what an older gasho-daemon kept of the release channel.
pub fn forgetChannel(arena: Allocator, io: Io, state_dir: []const u8) void {
    for ([_][]const u8{ old_channel_file, old_channel_file ++ ".tmp" }) |file| {
        const path = std.fs.path.join(arena, &.{ state_dir, file }) catch return;
        if (Io.Dir.cwd().deleteFile(io, path)) {
            log("removed {s}: there is no release channel now", .{file});
        } else |e| switch (e) {
            error.FileNotFound => {},
            error.Canceled => return,
            else => log("could not remove {s}: {s}", .{
                file,
                @import("../base/why.zig").osError(arena, e) catch @errorName(e),
            }),
        }
    }
}

// ---- the updater -----------------------------------------------------------------------------------------------------

fn waiting(ctx: *anyopaque) usize {
    return inputsToType(@ptrCast(@alignCast(ctx)));
}

fn changed(ctx: *anyopaque) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    d.emitCapabilities();
}

fn exit(ctx: *anyopaque, code: u8) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    d.quit(code);
}

fn now(_: *anyopaque) i64 {
    return util.nowMs();
}

/// Makes the updater, with how this gasho-daemon was installed and runs, and reads its state (Updater.load).
pub fn startUpdates(d: *Daemon, setup: UpdateSetup) !void {
    const node = try self_update.nodeOf(d.arena.allocator(), d.io);
    const u = try Updater.create(d.gpa, d.io, .{
        .setup = setup,
        .version = daemon_mod.version,
        .node = node,
        .releases = install.releasesBase(),
        .calls = .{ .ctx = d, .waiting = waiting, .changed = changed, .exit = exit, .now = now },
        .trial_ms = self_update.trialMsOf(util.getenv("GASHO_DAEMON_PROBATION_MS")),
        .wait = wait_inputs,
        .poll = wait_poll,
    });
    u.load();
    d.system.update.updater = u;
}

/// What the Gasho server is told of updates: as from a clone without the updater.
pub fn updateInfo(d: *Daemon, arena: Allocator) Allocator.Error!protocol.DaemonUpdateInfo {
    const u = d.system.update.updater orelse return self_update.repoInfo();
    return u.info(arena);
}

/// What `gasho-daemon update` and `session launch` read on the control socket (daemon.status): the running version,
/// where its versions are, its update as the Gasho server is told of it, the options of session.launch it knows, and
/// (for doctor) where it could not listen for the hooks.
pub fn controlStatus(d: *Daemon, arena: Allocator) Allocator.Error!json.Value {
    const home: ?[]const u8 = if (d.system.update.updater) |u| u.layout().root else null;
    const update = try codec.mustToJson(arena, try updateInfo(d, arena));
    return json.from(arena, .{
        .ok = true,
        .version = daemon_mod.version,
        .home = home,
        .update = update,
        .launchOptions = @as([]const []const u8, &control.launch_options),
        .hookSocketError = d.hook_socket_error,
        .hookPortError = d.hook_port_error,
    });
}

/// daemon.update: begins an update to `version`.
pub fn startUpdate(d: *Daemon, arena: Allocator, version: []const u8) Allocator.Error!protocol.CommandResult {
    const u = d.system.update.updater orelse
        return .{ .ok = false, .@"error" = self_update.repoInfo().reason orelse "" };
    const begun = try u.start(arena, version);
    return .{ .ok = begun.ok, .@"error" = begun.@"error" };
}

/// Inputs still to be typed into sessions, the one being typed included: they are not kept over a restart.
pub fn inputsToType(d: *Daemon) usize {
    const l = d.session.launched orelse return 0;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var n: usize = 0;
    // The sessions a hibernation has put to sleep: their inputs are saved with them.
    var asleep_ids: std.ArrayList([]const u8) = .empty;
    {
        l.lock();
        defer l.unlock();
        n += l.flushing.map.count();
        const all = l.managed.all(a) catch return n;
        for (all) |m| {
            if (m.hibernated == null) {
                n += l.managed.pendingInputs(m.session_id);
            } else asleep_ids.append(a, m.session_id) catch return n;
        }
    }
    // A hibernated session that is coming back: its inputs are about to be typed.
    for (asleep_ids.items) |id| {
        if (!asleep.isWaking(l, id)) continue;
        l.lock();
        defer l.unlock();
        n += l.managed.pendingInputs(id);
    }
    if (d.codex.sessions) |s| n += s.waitingInputs();
    for (agents.all(d)) |s| if (s) |x| {
        n += x.waitingInputs();
    };
    return n;
}

// ---- the trial -------------------------------------------------------------------------------------------------------

/// How a version on trial that fails ends gasho-daemon.
pub const End = struct {
    ctx: ?*anyopaque,
    call: *const fn (ctx: ?*anyopaque, why: []const u8) void,
};

/// A version on trial that is failing: the first reason ends it.
pub const Failing = struct {
    gpa: Allocator,
    io: Io,
    updater: *Updater,
    end: End,
    done: std.atomic.Value(bool) = .init(false),
    /// Until it is confirmed: a panic after that is no reason to go back.
    armed: std.atomic.Value(bool) = .init(true),
    why: ?[]const u8 = null,
    said: Io.Event = .unset,
    /// The limit of the start, until it has ended.
    limit: ?Io.Future(void) = null,

    pub fn fail(f: *Failing, why: []const u8) void {
        if (!f.armed.load(.seq_cst) or f.done.swap(true, .seq_cst)) return;
        f.why = f.gpa.dupe(u8, why) catch null;
        f.said.set(f.io);
    }

    fn endLimit(f: *Failing) void {
        if (f.limit) |*l| l.cancel(f.io);
        f.limit = null;
    }

    pub fn destroy(f: *Failing) void {
        f.endLimit();
        if (f.why) |w| f.gpa.free(w);
        f.gpa.destroy(f);
    }
};

fn watchTask(f: *Failing) Io.Cancelable!void {
    try f.said.wait(f.io);
    const why = f.why orelse "";
    f.updater.recordFailureNow(why);
    f.end.call(f.end.ctx, why);
}

fn limitTask(f: *Failing, limit: Io.Duration) void {
    f.io.sleep(limit, .awake) catch return;
    var buf: [96]u8 = undefined;
    const minutes = @divTrunc(limit.toSeconds(), 60);
    f.fail(std.fmt.bufPrint(&buf, "起動が{d}分のうちに終わりませんでした。", .{minutes}) catch unreachable);
}

/// Watches the start of a version on trial: the first reason it fails for (a panic, a hook server that does not answer
/// after the trial, a start that does not end in `limit`) goes to last-error.json, and `end` is given it (gasho-daemon
/// ends). The caller destroys what is returned, after `group` has ended.
pub fn watchTrial(
    gpa: Allocator,
    io: Io,
    group: *Io.Group,
    u: *Updater,
    limit: Io.Duration,
    end: End,
) !*Failing {
    const f = try gpa.create(Failing);
    errdefer gpa.destroy(f);
    f.* = .{ .gpa = gpa, .io = io, .updater = u, .end = end };
    try group.concurrent(io, watchTask, .{f});
    f.limit = try io.concurrent(limitTask, .{ f, limit });
    return f;
}

fn startedTask(f: *Failing, socket: []const u8) Io.Cancelable!void {
    const u = f.updater;
    try f.io.sleep(.fromMilliseconds(@max(u.o.trial_ms, 0)), .awake);
    var arena: std.heap.ArenaAllocator = .init(f.gpa);
    defer arena.deinit();
    if (try trialProblem(arena.allocator(), f.io, socket)) |problem| return f.fail(problem);
    f.armed.store(false, .seq_cst);
    u.confirm();
}

/// The start has ended: the version is confirmed once it has been up for the trial and its hook server on `socket`
/// answers, else it fails for that. `socket` lasts as long as `group`.
pub fn started(f: *Failing, group: *Io.Group, socket: []const u8) !void {
    f.endLimit();
    try group.concurrent(f.io, startedTask, .{ f, socket });
}

/// What keeps this version on trial from being confirmed: its hook server does not answer on its socket (any answer
/// counts). Not asked on the port, where another program may answer.
fn trialProblem(arena: Allocator, io: Io, socket: []const u8) Io.Cancelable!?[]const u8 {
    var why: Why = .{};
    _ = hooks.request(arena, io, socket, "GET /", "", null, .fromSeconds(10), &why) catch |e| {
        const text = switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => "out of memory",
            error.Failed => why.text,
        };
        return std.fmt.allocPrint(arena, "hooks の待ち受け（{s}）が答えませんでした：{s}", .{ socket, text }) catch
            "hooks の待ち受けが答えませんでした：out of memory";
    };
    return null;
}

/// The trial a panic is given to (onPanic).
var armed_failing: std.atomic.Value(?*Failing) = .init(null);

/// What a panic does, from the root's panic handler: on a version on trial that is not confirmed, why goes to
/// last-error.json at once, before the process aborts.
pub fn onPanic(message: []const u8) void {
    const f = armed_failing.swap(null, .seq_cst) orelse return;
    if (f.armed.load(.seq_cst) and !f.done.load(.seq_cst)) f.updater.recordFailureNow(message);
}

/// gasho-daemon ends for a version on trial that failed.
fn endOnTrial(ctx: ?*anyopaque, why: []const u8) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx.?));
    var buf: [2048]u8 = undefined;
    var time: [40]u8 = undefined;
    const at = util.isoTime(&time, util.nowMs());
    // Not log.line, whose line has no time of its own here.
    const line = std.fmt.bufPrint(&buf, "{s} [gasho-daemon] stopped on trial: {s}\n", .{ at, why }) catch
        "[gasho-daemon] stopped on trial\n";
    _ = std.c.write(2, line.ptr, line.len);
    d.quit(1);
}

fn pruneTask(u: *Updater) Io.Cancelable!void {
    try u.io.sleep(prune_versions, .awake);
    u.prune();
}

/// Before the daemon starts: on trial, a panic or a start that takes too long ends it with why. Not on trial, the
/// service's file of the form before is rewritten (Updater.settleService), and the folders of versions no longer used
/// are removed a while later.
pub fn beginTrial(d: *Daemon) !void {
    const s = &d.system.update;
    const u = s.updater orelse return;
    if (!u.onTrial()) {
        u.settleService();
        try s.group.concurrent(d.io, pruneTask, .{u});
        return;
    }
    const f = try watchTrial(d.gpa, d.io, &s.group, u, trial_start_limit, .{ .ctx = d, .call = endOnTrial });
    s.failing = f;
    armed_failing.store(f, .seq_cst);
    const seconds = @divTrunc(u.o.trial_ms + 500, 1000);
    log("on trial: confirmed {d} s after it has started, if all is well", .{seconds});
}

/// The daemon has started: on trial, it is confirmed once it has been up for a while and its hook server answers.
pub fn trialStarted(d: *Daemon) !void {
    const s = &d.system.update;
    const f = s.failing orelse return;
    const socket = try hooks.hookSocketOf(d.arena.allocator(), d.cfg.state_dir, d.cfg.hook_port);
    try started(f, &s.group, socket);
}

/// The daemon could not start: on trial, why goes to last-error.json, for the version before to show once this one has
/// gone back. Returns how gasho-daemon ends.
pub fn failedToStart(d: *Daemon, why: []const u8) u8 {
    if (d.system.update.updater) |u| u.recordFailureNow(why);
    return 1;
}

/// The Gasho server rejected the machine: not this version's failure, the version before would be rejected all the
/// same.
pub fn rejected(d: *Daemon) void {
    if (d.system.update.updater) |u| u.stopped();
}

/// Stopped by the service manager, kill or Ctrl+C: on trial, that is no failure, the next start tries this version
/// again.
pub fn stoppedBySignal(d: *Daemon) void {
    const setup = d.system.update.setup orelse return;
    if (!setup.service or setup.install != .managed) return;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    self_update.stoppedOnTrial(arena.allocator(), d.io, setup.layout, daemon_mod.version);
}

// ---- the part ----------------------------------------------------------------------------------------------------------

pub fn init(d: *Daemon) !void {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    // An older gasho-daemon kept the release channel the Gasho server said there; there is none now.
    forgetChannel(arena.allocator(), d.io, d.cfg.state_dir);
    const setup = d.system.update.setup orelse return;
    try startUpdates(d, setup);
    // On trial (just started by an update): a failure from here on is recorded for the version before.
    try beginTrial(d);
}

pub fn start(d: *Daemon) !void {
    _ = d;
}

pub fn stop(d: *Daemon) void {
    const s = &d.system.update;
    armed_failing.store(null, .seq_cst);
    s.group.cancel(d.io);
    if (s.updater) |u| u.group.cancel(u.io);
}

pub fn deinit(d: *Daemon) void {
    const s = &d.system.update;
    stop(d);
    if (s.failing) |f| f.destroy();
    s.failing = null;
    if (s.updater) |u| u.destroy();
    s.updater = null;
}

pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    c.update = try updateInfo(d, arena);
}

pub fn onReady(d: *Daemon) void {
    _ = d;
}

pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"daemon.update" => |m| {
            defer in.deinit();
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            const result = startUpdate(d, arena.allocator(), m.version) catch |e| {
                log("a task failed: {t}", .{e});
                return true;
            };
            d.hub.send(.{ .@"command.result" = .{ .request_id = m.request_id, .result = result } });
            return true;
        },
        else => return false,
    }
}

pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    if (!std.mem.eql(u8, op, "daemon.update")) return null;
    const version = util.strOf(req.get("version")) orelse "";
    log("daemon.update to {s} from the control socket", .{version});
    const result = startUpdate(d, arena, version) catch return null;
    return codec.mustToJson(arena, result) catch null;
}

test {
    _ = @import("update_area_test.zig");
}
