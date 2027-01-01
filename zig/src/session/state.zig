// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sessions this daemon tracks and their states (daemon.rs): `claude agents --json` is read and each session's
//! file, Claude Code's sessions folder watched, the hooks and status lines taken, and the list sent to the Gasho server.
//!
//! `Central.mutex` guards what Rust's `State` holds. Nothing is awaited while it is held.

const std = @import("std");
const accounts_area = @import("../system/accounts_area.zig");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const task = @import("../base/task.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hooks = @import("../core/hooks.zig");
const hook_relay = @import("../core/hook_relay.zig");
const machine = @import("../core/machine.zig");
const git = @import("../repo/git.zig");
const sessions = @import("sessions.zig");
const transcript = @import("transcript.zig");
const statusline = @import("statusline.zig");
const reading_zig = @import("reading.zig");
const busy_zig = @import("busy.zig");
const sessions_sent = @import("sessions_sent.zig");
const pins_zig = @import("pins.zig");
const awaiting_zig = @import("awaiting.zig");
const plan_usage = @import("plan_usage.zig");
const claude_tmp = @import("claude_tmp.zig");
const visual = @import("../visual/area.zig");
const write_side = @import("write_side.zig");
const orchestration_state = @import("../system/orchestration_state.zig");
const orchestration_reroute = @import("../system/orchestration_reroute.zig");
const orchestration_handoff = @import("../system/orchestration_handoff.zig");

const Why = @import("../base/why.zig").Why;

const github_cache: Io.Duration = .fromSeconds(5 * 60);
const repos_cache: Io.Duration = .fromSeconds(60);
/// Status line reports come in bursts: the sessions are sent once for those that come within this time.
const emit_delay: Io.Duration = .fromMilliseconds(500);
/// After a hook or a change in Claude Code's sessions folder, the states are read again this soon.
const status_read_delay: Io.Duration = .fromMilliseconds(100);
/// How often `claude agents --json` is read while Claude Code's sessions folder is watched.
const list_while_watched_ms: u64 = 10_000;
/// A session that `claude agents` leaves out while its Claude Code still runs it is taken as gone once it has been left
/// out this many refreshes in a row, and for this long (4rtofl/Gasho.Epic#34).
const unlisted_refreshes: u32 = 3;
const unlisted_for: Io.Duration = .fromSeconds(10);
/// How long what is read of a session not known yet waits for the first refresh.
const first_refresh_wait: Io.Duration = .fromSeconds(10);

/// One tracked session; what `info` points to is in `arena`.
pub const Tracked = struct {
    arena: std.heap.ArenaAllocator,
    info: protocol.SessionInfo,

    /// Takes a copy of `info`, which may point into what it replaces.
    pub fn set(t: *Tracked, info: protocol.SessionInfo) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.arena.child_allocator);
        errdefer arena.deinit();
        const copy = try clone(arena.allocator(), info);
        t.arena.deinit();
        t.arena = arena;
        t.info = copy;
    }

    fn create(gpa: Allocator, info: protocol.SessionInfo) Allocator.Error!*Tracked {
        const t = try gpa.create(Tracked);
        errdefer gpa.destroy(t);
        t.* = .{ .arena = .init(gpa), .info = undefined };
        errdefer t.arena.deinit();
        t.info = try clone(t.arena.allocator(), info);
        return t;
    }

    fn destroy(t: *Tracked) void {
        const gpa = t.arena.child_allocator;
        t.arena.deinit();
        gpa.destroy(t);
    }
};

/// A cached answer about a folder, and when it was found.
fn Cache(comptime T: type) type {
    return struct {
        const Entry = struct { at: Io.Timestamp, arena: std.heap.ArenaAllocator, value: T };
        map: std.array_hash_map.String(Entry) = .empty,

        const Self = @This();

        fn deinit(c: *Self, gpa: Allocator) void {
            for (c.map.keys(), c.map.values()) |k, *v| {
                gpa.free(k);
                v.arena.deinit();
            }
            c.map.deinit(gpa);
        }

        fn fresh(c: *Self, a: Allocator, io: Io, key: []const u8, max: Io.Duration) Allocator.Error!?T {
            const e = c.map.getPtr(key) orelse return null;
            if (e.at.durationTo(Io.Clock.awake.now(io)).nanoseconds >= max.nanoseconds) return null;
            return try clone(a, e.value);
        }

        fn put(c: *Self, gpa: Allocator, io: Io, key: []const u8, value: T) Allocator.Error!void {
            var arena: std.heap.ArenaAllocator = .init(gpa);
            errdefer arena.deinit();
            const copy = try clone(arena.allocator(), value);
            const found = try c.map.getOrPut(gpa, key);
            if (found.found_existing) {
                found.value_ptr.arena.deinit();
            } else {
                found.key_ptr.* = try gpa.dupe(u8, key);
            }
            found.value_ptr.* = .{ .at = Io.Clock.awake.now(io), .arena = arena, .value = copy };
        }

        fn remove(c: *Self, gpa: Allocator, key: []const u8) void {
            var e = c.map.fetchSwapRemove(key) orelse return;
            gpa.free(e.key);
            e.value.arena.deinit();
        }
    };
}

const Unlisted = struct { times: u32, since: Io.Timestamp };

pub const Details = struct {
    github: ?protocol.GitHubRepo,
    repos: ?[]const protocol.SessionRepo,
    worktree: ?protocol.SessionWorktree,
};

/// Which sessions one read of the states is for: null for all of them.
const Due = struct {
    all: bool = false,
    ids: std.array_hash_map.String(void) = .empty,
    any: bool = false,

    /// Adds `only` to what the next read is asked for; a read for all of them takes in the sessions asked for meanwhile.
    fn ask(d: *Due, gpa: Allocator, only: ?[]const u8) void {
        if (only) |id| {
            if (!d.all) {
                if (!d.ids.contains(id)) {
                    const own = gpa.dupe(u8, id) catch return;
                    d.ids.put(gpa, own, {}) catch gpa.free(own);
                }
            }
        } else {
            d.all = true;
            d.clearIds(gpa);
        }
        d.any = true;
    }

    fn clearIds(d: *Due, gpa: Allocator) void {
        for (d.ids.keys()) |k| gpa.free(k);
        d.ids.clearRetainingCapacity();
    }

    fn deinit(d: *Due, gpa: Allocator) void {
        d.clearIds(gpa);
        d.ids.deinit(gpa);
    }
};

pub const Central = struct {
    d: *Daemon,
    gpa: Allocator,
    io: Io,
    /// The sessions Gasho starts; null in the tests of the read side alone.
    launched: ?*@import("launched.zig").Launched = null,
    /// Guards the fields down to `reading`.
    mutex: Io.Mutex = .init,
    tracked: std.array_hash_map.String(*Tracked) = .empty,
    sent: sessions_sent.SentSessions,
    /// Whether a refresh has ended since the start. Until then no sessions are sent.
    refreshed: bool = false,
    github: Cache(?protocol.GitHubRepo) = .{},
    repos: Cache(?[]const protocol.SessionRepo) = .{},
    worktrees: Cache(?protocol.SessionWorktree) = .{},
    emit_pending: bool = false,
    refresh_pending: bool = false,
    states_pending: bool = false,
    refresh_running: bool = false,
    states_due: Due = .{},
    screens_due: Due = .{},
    /// The sessions that Claude Code's files name in place of the tracked ones, by the tracked one.
    moved: std.array_hash_map.String([]const u8) = .empty,
    watching: bool = false,
    /// The ids of `moved` (those named in place) that the last refresh to end had found before it read `claude
    /// agents`: it has followed them.
    moved_listed: std.array_hash_map.String(void) = .empty,
    /// The tracked sessions whose file had the name `claude agents --json` listed, the last time it listed them.
    named_in_file: std.array_hash_map.String(void) = .empty,
    unlisted: std.array_hash_map.String(Unlisted) = .empty,
    listed: usize = 0,
    listed_last: bool = false,
    /// Whether a refresh has read the sessions: the first clean-up of Claude Code's temporary folders follows it.
    sessions_read: std.atomic.Value(bool) = .init(false),
    sweeping_claude_tmp: std.atomic.Value(bool) = .init(false),
    /// Counts the refreshes that started and that ended (see refreshWait).
    started: u64 = 0,
    ended: u64 = 0,
    ended_one: Io.Condition = .init,

    first_refreshed: Io.Event = .unset,
    refresh_now: Io.Event = .unset,
    states_now: Io.Event = .unset,
    screens_now: Io.Event = .unset,

    reading: reading_zig.Reading,
    busy: busy_zig.Busy,
    awaiting: awaiting_zig.Awaiting,
    pins: pins_zig.Pins,
    hook_relay: hook_relay.HookRelay,
    plan_usage: *plan_usage.PlanUsageReader,

    pub fn create(d: *Daemon) !*Central {
        const gpa = d.gpa;
        const io = d.io;
        const c = try gpa.create(Central);
        errdefer gpa.destroy(c);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var reading = try reading_zig.Reading.init(gpa, io, d.cfg.state_dir, d.cfg.claude_bin, d.cfg.plugin_data_dir);
        errdefer reading.deinit(io);
        var pins = try pins_zig.Pins.load(gpa, io, try std.fs.path.join(a, &.{ d.cfg.state_dir, "pinned-sessions.json" }));
        errdefer pins.deinit();
        // In the plugins' data folder, where no Claude Code is taken for a session.
        const usage = try plan_usage.PlanUsageReader.create(gpa, io, d.cfg.claude_bin, try std.fs.path.join(a, &.{ d.cfg.plugin_data_dir, "_usage" }));
        c.* = .{
            .d = d,
            .gpa = gpa,
            .io = io,
            .sent = .init(gpa),
            .reading = reading,
            .busy = .init(gpa),
            .awaiting = .{ .gpa = gpa },
            .pins = pins,
            .hook_relay = undefined,
            .plan_usage = usage,
        };
        c.hook_relay = .init(gpa, io, .{ .ctx = c, .send = sendHook, .asks = hearsSessionStop, .ask = askSessionStop });
        return c;
    }

    pub fn destroy(c: *Central) void {
        const gpa = c.gpa;
        c.hook_relay.deinit();
        c.plan_usage.destroy();
        for (c.tracked.keys(), c.tracked.values()) |k, t| {
            gpa.free(k);
            t.destroy();
        }
        c.tracked.deinit(gpa);
        c.sent.deinit();
        c.github.deinit(gpa);
        c.repos.deinit(gpa);
        c.worktrees.deinit(gpa);
        c.states_due.deinit(gpa);
        c.screens_due.deinit(gpa);
        for (c.moved.keys(), c.moved.values()) |k, v| {
            gpa.free(k);
            gpa.free(v);
        }
        c.moved.deinit(gpa);
        freeKeys(gpa, &c.moved_listed);
        for (c.named_in_file.keys()) |k| gpa.free(k);
        c.named_in_file.deinit(gpa);
        for (c.unlisted.keys()) |k| gpa.free(k);
        c.unlisted.deinit(gpa);
        c.reading.deinit(c.io);
        // The hooks still held are answered with no decision.
        c.busy.letGo(c.io);
        c.busy.deinit();
        c.awaiting.deinit();
        c.pins.deinit();
        gpa.destroy(c);
    }

    fn lock(c: *Central) void {
        c.mutex.lockUncancelable(c.io);
    }

    fn unlock(c: *Central) void {
        c.mutex.unlock(c.io);
    }

    // ---- what is asked of one session -------------------------------------------------------------------------

    /// Tracks `info` under its id, in place of what was tracked (a hibernated session, followed again).
    pub fn putTracked(c: *Central, info_: protocol.SessionInfo) Allocator.Error!void {
        const t = try Tracked.create(c.gpa, info_);
        errdefer t.destroy();
        c.lock();
        defer c.unlock();
        const found = try c.tracked.getOrPut(c.gpa, info_.session_id);
        if (found.found_existing) {
            found.value_ptr.*.destroy();
        } else {
            found.key_ptr.* = c.gpa.dupe(u8, info_.session_id) catch |e| {
                _ = c.tracked.swapRemove(info_.session_id);
                return e;
            };
        }
        found.value_ptr.* = t;
    }

    pub fn isTracked(c: *Central, id: []const u8) bool {
        c.lock();
        defer c.unlock();
        return c.tracked.contains(id);
    }

    /// A copy of the session, in `a`.
    pub fn info(c: *Central, a: Allocator, id: []const u8) Allocator.Error!?protocol.SessionInfo {
        c.lock();
        defer c.unlock();
        const t = c.tracked.get(id) orelse return null;
        return try clone(a, t.info);
    }

    pub fn cwdOf(c: *Central, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        c.lock();
        defer c.unlock();
        const t = c.tracked.get(id) orelse return null;
        return try a.dupe(u8, t.info.cwd);
    }

    pub fn statusOf(c: *Central, id: []const u8) ?protocol.SessionStatus {
        c.lock();
        defer c.unlock();
        const t = c.tracked.get(id) orelse return null;
        return t.info.status;
    }

    pub fn trackedIds(c: *Central, a: Allocator) Allocator.Error![]const []const u8 {
        c.lock();
        defer c.unlock();
        const out = try a.alloc([]const u8, c.tracked.count());
        for (c.tracked.keys(), out) |k, *o| o.* = try a.dupe(u8, k);
        return out;
    }

    /// The environment of Claude Code's default account.
    pub fn defaultClaudeEnv(c: *Central, a: Allocator) Allocator.Error![]const util.EnvVar {
        return accounts_area.claudeListEnv(c.d, a, null);
    }

    // ---- hooks and status lines ---------------------------------------------------------------------------------

    pub fn noteAsked(c: *Central, id: []const u8, meta: *const transcript.TranscriptMeta) void {
        c.busy.noteAsked(c.io, id, meta) catch {};
    }

    pub fn notePrompts(c: *Central, id: []const u8, entries: []const protocol.TranscriptEntry) void {
        c.busy.notePrompts(c.io, id, entries) catch {};
    }

    /// Whether the Claude Code running `session_id` in `cwd` is one that a plugin's daemon part runs in its own folder:
    /// no session of Gasho's; nor is the Claude Code of a copy of a session that is asked once (ask_copy.zig).
    pub fn runsForPlugin(c: *Central, a: Allocator, cwd: []const u8, session_id: []const u8) bool {
        // A copy's folder by its real path too, where the plugins' data folder is behind a link.
        if (c.d.plugins.live) |x| if (x.host.copies) |copies| if (copies.holds(a, cwd) catch false) return true;
        const inside = util.isInside(a, cwd, c.d.cfg.plugin_data_dir) catch false;
        return inside and !write_side.has(c, session_id);
    }

    fn isFromPlugin(c: *Central, a: Allocator, payload: json.Value) bool {
        const cwd = util.strOf(payload.get("cwd")) orelse return false;
        return c.runsForPlugin(a, cwd, util.strOf(payload.get("session_id")) orelse "");
    }

    /// What the hook server passes on: a held hook returns how.
    pub fn onReceived(c: *Central, a: Allocator, received: hooks.Received) ?hooks.Hold {
        switch (received) {
            .hook => |p| {
                // Held first, then passed on, as hooks.ts does.
                const hold = c.holdHook(a, p);
                c.onHook(a, p);
                return hold;
            },
            .status_line => |p| {
                c.applyStatusLine(a, p);
                return null;
            },
            .prompt => |p| {
                const told = write_side.toldWithPrompt(c, a, p) orelse return null;
                return hooks.Hold.answered(c.gpa, c.io, told) catch null;
            },
        }
    }

    fn holdHook(c: *Central, a: Allocator, payload: json.Value) ?hooks.Hold {
        const event = util.strOf(payload.get("hook_event_name")) orelse return null;
        const wanted = std.mem.eql(u8, event, "PermissionRequest") or std.mem.eql(u8, event, "PreToolUse");
        if (!wanted or c.isFromPlugin(a, payload)) return null;
        return c.busy.holdHook(c, a, event, payload);
    }

    pub fn onHook(c: *Central, a: Allocator, payload: json.Value) void {
        if (c.isFromPlugin(a, payload)) return;
        c.busy.hookSeen(c, a, payload);
        reading_zig.noteTranscriptPath(c, a, payload);
        reading_zig.notePermissionMode(c, a, payload);
        const ev = (hooks.summarizeHook(a, payload, util.nowMs()) catch return) orelse return;
        reading_zig.readAfterHook(c, ev.event, ev.session_id);
        if (std.mem.eql(u8, ev.event, "UserPromptSubmit")) {
            c.turnStarted(ev.session_id);
            write_side.forgetStoppedTurn(c, ev.session_id);
        }
        if (std.mem.eql(u8, ev.event, "StopFailure")) {
            write_side.subtaskStopped(c, ev.session_id);
            write_side.commanderEnded(c, ev.session_id, true);
        }
        if (std.mem.eql(u8, ev.event, "Stop")) {
            write_side.commanderEnded(c, ev.session_id, false);
            reading_zig.titleTurn(c, ev.session_id, payload);
            write_side.automationTurnEnded(c, ev.session_id, payload);
            write_side.noteEndedTurn(c, ev.session_id, payload);
        }
        c.hook_relay.pass(ev);
        // Hooks often mean the status changed: the states are read again soon.
        c.scheduleStates(ev.session_id);
        if (util.strOf(payload.get("hook_event_name"))) |n| {
            if (std.mem.eql(u8, n, "SessionStart") or std.mem.eql(u8, n, "SessionEnd")) c.scheduleRefresh(.fromMilliseconds(250));
        }
    }

    fn sendHook(ctx: *anyopaque, io: Io, ev: protocol.HookEvent) void {
        _ = io;
        const c: *Central = @ptrCast(@alignCast(ctx));
        c.d.hub.send(.{ .hook = .{ .event = ev } });
    }

    fn hearsSessionStop(ctx: *anyopaque) bool {
        const c: *Central = @ptrCast(@alignCast(ctx));
        return @import("../plugins/area.zig").hearsSessionStop(c.d);
    }

    fn askSessionStop(ctx: *anyopaque, io: Io, a: Allocator, id: []const u8) ?protocol.PluginStopNotification {
        const c: *Central = @ptrCast(@alignCast(ctx));
        return @import("../plugins/area.zig").sessionStop(c.d, a, id) catch |e| switch (e) {
            error.Canceled => {
                io.recancel();
                return null;
            },
            error.OutOfMemory => null,
        };
    }

    /// What the status line of a session reported: its context window, the plan's usage limits and fast mode. A report
    /// that changes nothing keeps the time of the one before.
    fn applyStatusLine(c: *Central, a: Allocator, payload: json.Value) void {
        const report = (statusline.statusLineOf(payload, util.nowMs())) orelse return;
        var changed = false;
        {
            c.lock();
            defer c.unlock();
            const t = c.tracked.get(report.session_id) orelse return;
            var i = t.info;
            if (report.context) |x| {
                const same_one = if (i.context) |o| o.used == x.used and o.size == x.size and o.percent == x.percent else false;
                if (!same_one) {
                    i.context = x;
                    changed = true;
                }
            }
            if (report.limits) |l| {
                const same_one = if (i.limits) |o|
                    (same(a, o.five_hour, l.five_hour) catch false) and (same(a, o.seven_day, l.seven_day) catch false)
                else
                    false;
                if (!same_one) {
                    i.limits = l;
                    changed = true;
                }
            }
            if (report.fast != null and report.fast != i.fast) {
                i.fast = report.fast;
                changed = true;
            }
            t.set(i) catch return;
        }
        if (changed) c.scheduleEmit();
    }

    pub fn turnStarted(c: *Central, session_id: []const u8) void {
        if (orchestration_state.of(c.d)) |o| o.reroutes.wentOn(session_id);
        const removed = removed: {
            c.lock();
            defer c.unlock();
            break :removed c.awaiting.remove(session_id);
        };
        if (removed) c.emitSessions();
    }

    /// The session says what it waits for (session.wait, or the command of a session of Codex or agy). The error is the
    /// answer's text.
    pub fn setAwaiting(c: *Central, a: Allocator, session_id: []const u8, waits_for: []const u8, then: []const u8) !?[]const u8 {
        const js = @import("../base/js.zig");
        if (js.trim(waits_for).len == 0 or js.trim(then).len == 0) return "session wait needs --for and --then, neither empty";
        if (!write_side.has(c, session_id) and !@import("../codex/daemon.zig").has(c.d, session_id) and !@import("../agents/daemon.zig").has(c.d, session_id)) return try std.fmt.allocPrint(a, "{s} is not a session that Gasho started", .{session_id});
        {
            c.lock();
            defer c.unlock();
            const x = try c.awaiting.set(session_id, waits_for, then, util.nowMs());
            log("{s} waits for: {s}", .{ session_id, x.for_ });
        }
        c.emitSessions();
        return null;
    }

    /// A command that a session of Codex or agy started: `gasho-daemon session wait` says what it waits for.
    pub fn commandStarted(c: *Central, a: Allocator, session_id: []const u8, command: []const u8) !void {
        const wait = try awaiting_zig.waitOfCommand(a, command) orelse return;
        if (try c.setAwaiting(a, session_id, wait.waits_for, wait.then)) |why| {
            log("{s} ran gasho-daemon session wait, which is not taken: {s}", .{ session_id, why });
        }
    }

    // ---- pins ----------------------------------------------------------------------------------------------------

    /// session.pin: the error text, or null.
    pub fn pin(c: *Central, session_id: []const u8, pinned: bool) ?[]const u8 {
        if (!c.isTracked(session_id) and !@import("../codex/daemon.zig").has(c.d, session_id) and !@import("../agents/daemon.zig").has(c.d, session_id)) return "このセッションは一覧にありません。";
        c.pins.set(session_id, pinned);
        c.emitSessions();
        return null;
    }

    // ---- sending ----------------------------------------------------------------------------------------------------

    /// The sessions as the screens are told them, from those tracked (in `a`).
    pub fn viewOf(c: *Central, a: Allocator, list: []protocol.SessionInfo) []protocol.SessionInfo {
        var viewed = write_side.view(c, a, list);
        write_side.withPermissionRequests(c, a, viewed);
        // The sessions of Codex come after Claude Code's (codex_view).
        const codex = @import("../codex/daemon.zig");
        if (codex.list(c.d, a).len > 0) joined: {
            var all: std.ArrayList(protocol.SessionInfo) = .empty;
            all.appendSlice(a, viewed) catch break :joined;
            codex.view(c.d, a, &all) catch break :joined;
            viewed = all.items;
        }
        // Then Antigravity's, Qwen Code's and codex-acp's (antigravity_view).
        const agents = @import("../agents/daemon.zig");
        if (agents.list(c.d, a).len > 0) joined: {
            var all: std.ArrayList(protocol.SessionInfo) = .empty;
            all.appendSlice(a, viewed) catch break :joined;
            agents.view(c.d, a, &all) catch break :joined;
            viewed = all.items;
        }
        const shown = viewed;
        {
            c.lock();
            defer c.unlock();
            for (shown) |*i| i.awaiting = if (c.awaiting.get(i.session_id)) |x| clone(a, x) catch null else null;
        }
        orchestration_reroute.withRerouted(c.d, a, shown);
        orchestration_reroute.withSubtasks(c.d, a, shown);
        orchestration_handoff.withHandoff(c.d, a, shown);
        for (shown) |*i| i.pinned = if (c.pins.has(i.session_id)) true else null;
        write_side.withScreen(c, a, shown);
        visual.withBrowsers(c.d, shown);
        return shown;
    }

    pub fn emitSessions(c: *Central) void {
        c.emitSessionsFailing() catch |e| log("could not send the sessions: {t}", .{e});
    }

    fn emitSessionsFailing(c: *Central) !void {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var list: std.ArrayList(protocol.SessionInfo) = .empty;
        {
            c.lock();
            defer c.unlock();
            if (!c.refreshed) return;
            for (c.tracked.values()) |t| try list.append(a, try clone(a, t.info));
        }
        // A session whose transcript is read for the first time has none of what it says yet: sent once it is read.
        var i: usize = 0;
        while (i < list.items.len) {
            if (c.reading.firstReading(c.io, list.items[i].session_id)) {
                _ = list.orderedRemove(i);
            } else i += 1;
        }
        if (write_side.followingNewIds(c)) return;
        const shown = c.viewOf(a, list.items);
        orchestration_reroute.seeSubtasks(c.d, a, shown);
        std.sort.block(protocol.SessionInfo, shown, {}, later);
        @import("../plugins/area.zig").sessionsNow(c.d, a, shown) catch |e| log("a task failed: {t}", .{e});
        c.lock();
        defer c.unlock();
        if (!c.d.hub.connected()) return;
        c.takeFeatures();
        const m = try c.sent.next(a, c.io, shown) orelse return;
        // Sent under the lock: a sessions.changed is of the list taken before it, and must reach the Gasho server after
        // the one of that list.
        c.d.hub.send(m);
    }

    /// What the Gasho server said it takes on this connection (hub.features).
    fn takeFeatures(c: *Central) void {
        c.d.mutex.lockUncancelable(c.io);
        defer c.d.mutex.unlock(c.io);
        if (c.d.pushedLocked(.hub_features)) |m| c.sent.features(m.@"hub.features".features);
    }

    fn later(_: void, x: protocol.SessionInfo, y: protocol.SessionInfo) bool {
        return (x.last_activity_at orelse 0) > (y.last_activity_at orelse 0);
    }

    pub fn askWhole(c: *Central) void {
        {
            c.lock();
            defer c.unlock();
            c.sent.askWhole();
        }
        c.emitSessions();
    }

    pub fn scheduleEmit(c: *Central) void {
        {
            c.lock();
            defer c.unlock();
            if (c.emit_pending) return;
            c.emit_pending = true;
        }
        task.after(c.io, &c.d.tasks, emit_delay, emitLater, .{c}) catch {
            c.lock();
            defer c.unlock();
            c.emit_pending = false;
        };
    }

    fn emitLater(c: *Central) void {
        {
            c.lock();
            defer c.unlock();
            c.emit_pending = false;
        }
        c.emitSessions();
    }

    /// On `welcome`: the list is sent whole.
    pub fn onReady(c: *Central) void {
        {
            c.lock();
            defer c.unlock();
            c.sent.forget();
        }
    }

    /// The days of tokens, told after the other lists of on_ready.
    pub fn emitTokenDaysOnReady(c: *Central) void {
        reading_zig.emitAllTokenDays(c);
    }

    // ---- reading again ----------------------------------------------------------------------------------------------

    pub fn scheduleRefresh(c: *Central, delay: Io.Duration) void {
        {
            c.lock();
            defer c.unlock();
            if (c.refresh_pending) return;
            c.refresh_pending = true;
        }
        task.after(c.io, &c.d.tasks, delay, notify, .{ c, &c.refresh_now }) catch {};
    }

    fn notify(c: *Central, event: *Io.Event) void {
        event.set(c.io);
    }

    /// Reads the states again soon: those of `session_id`'s session only, or of all of them (null). What is asked for
    /// meanwhile is read with it.
    pub fn scheduleStates(c: *Central, session_id: ?[]const u8) void {
        {
            c.lock();
            defer c.unlock();
            c.states_due.ask(c.gpa, session_id);
            if (c.states_pending) return;
            c.states_pending = true;
        }
        task.after(c.io, &c.d.tasks, status_read_delay, statesLater, .{c}) catch {
            c.lock();
            defer c.unlock();
            c.states_pending = false;
        };
    }

    fn statesLater(c: *Central) void {
        {
            c.lock();
            defer c.unlock();
            c.states_pending = false;
        }
        c.states_now.set(c.io);
    }

    fn readStatesSoon(c: *Central) void {
        {
            c.lock();
            defer c.unlock();
            c.states_due.ask(c.gpa, null);
        }
        c.states_now.set(c.io);
    }

    /// Refreshes one at a time; one asked for meanwhile runs after it. The states are read again the same way, beside.
    pub fn refreshLoop(c: *Central) Io.Cancelable!void {
        while (true) {
            try c.refresh_now.wait(c.io);
            c.refresh_now.reset();
            var followed: std.array_hash_map.String(void) = .empty;
            {
                c.lock();
                defer c.unlock();
                c.refresh_pending = false;
                c.refresh_running = true;
                c.started += 1;
                for (c.moved.values()) |v| {
                    if (followed.contains(v)) continue;
                    const key = c.gpa.dupe(u8, v) catch continue;
                    followed.put(c.gpa, key, {}) catch c.gpa.free(key);
                }
            }
            errdefer freeKeys(c.gpa, &followed);
            c.refresh() catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => log("refresh failed {t}", .{e}),
            };
            c.lock();
            defer c.unlock();
            c.refresh_running = false;
            freeKeys(c.gpa, &c.moved_listed);
            c.moved_listed = followed;
            c.ended += 1;
            c.ended_one.broadcast(c.io);
        }
    }

    /// What `due` was asked for since the last take: null when nothing was (already taken in by an earlier read), else
    /// `only` (null: all of the sessions).
    fn takeDue(c: *Central, due: *Due, a: Allocator) ?struct { only: ?[]const []const u8 } {
        c.lock();
        defer c.unlock();
        if (!due.any) return null;
        due.any = false;
        if (due.all) {
            due.all = false;
            return .{ .only = null };
        }
        const list = a.alloc([]const u8, due.ids.count()) catch return null;
        for (due.ids.keys(), list) |k, *o| o.* = a.dupe(u8, k) catch return null;
        due.clearIds(c.gpa);
        return .{ .only = list };
    }

    pub fn statesLoop(c: *Central) Io.Cancelable!void {
        while (true) {
            try c.states_now.wait(c.io);
            c.states_now.reset();
            var arena: std.heap.ArenaAllocator = .init(c.gpa);
            defer arena.deinit();
            const due = c.takeDue(&c.states_due, arena.allocator()) orelse continue;
            c.readStates(due.only) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => log("a task failed: {t}", .{e}),
            };
        }
    }

    /// The screens are read beside the states (a slow terminal does not hold up the next read), and what they show is
    /// sent once they are read.
    pub fn screensLoop(c: *Central) Io.Cancelable!void {
        while (true) {
            try c.screens_now.wait(c.io);
            c.screens_now.reset();
            var arena: std.heap.ArenaAllocator = .init(c.gpa);
            defer arena.deinit();
            const due = c.takeDue(&c.screens_due, arena.allocator()) orelse continue;
            write_side.readScreens(c, due.only);
            try c.io.checkCancel();
            c.emitSessions();
        }
    }

    /// Reads the sessions again, and returns once they are sent. Called while a refresh runs, it waits for the next one
    /// to end.
    pub fn refreshWait(c: *Central) Io.Cancelable!void {
        const want = want: {
            c.lock();
            defer c.unlock();
            break :want c.started + 1;
        };
        c.refresh_now.set(c.io);
        try c.waitFor(want);
    }

    /// Returns once the sessions have been read again: at the end of the refresh that runs now, else of one asked for
    /// now.
    pub fn refreshJoin(c: *Central) Io.Cancelable!void {
        var want: u64 = undefined;
        var ask = false;
        {
            c.lock();
            defer c.unlock();
            if (c.refresh_running) {
                want = c.started;
            } else {
                want = c.started + 1;
                ask = true;
            }
        }
        if (ask) c.refresh_now.set(c.io);
        try c.waitFor(want);
    }

    fn waitFor(c: *Central, want: u64) Io.Cancelable!void {
        try c.mutex.lock(c.io);
        defer c.mutex.unlock(c.io);
        while (c.ended < want) try c.ended_one.wait(c.io, &c.mutex);
    }

    fn waitFirst(c: *Central) Io.Cancelable!void {
        try c.first_refreshed.wait(c.io);
    }

    /// Returns once the first refresh has ended, or after `first_refresh_wait`.
    pub fn firstRefresh(c: *Central) Io.Cancelable!void {
        if (c.first_refreshed.isSet()) return;
        task.withTimeout(c.io, first_refresh_wait, waitFirst, .{c}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }

    /// A session this daemon tracks; one it does not is looked for again after the first refresh.
    pub fn trackedSession(c: *Central, a: Allocator, session_id: []const u8) !?protocol.SessionInfo {
        if (try c.info(a, session_id)) |i| return i;
        try c.firstRefresh();
        return c.info(a, session_id);
    }

    /// Reads the states of `only`'s sessions again without `claude agents --json`, the tokens, and sends them.
    pub fn readStates(c: *Central, only: ?[]const []const u8) !void {
        try c.readStatuses(only);
        try reading_zig.countTokens(c, only);
        c.emitSessions();
        write_side.flushWaitingInputs(c);
        {
            c.lock();
            defer c.unlock();
            if (only) |ids| {
                for (ids) |id| c.screens_due.ask(c.gpa, id);
            } else c.screens_due.ask(c.gpa, null);
        }
        c.screens_now.set(c.io);
    }

    fn wants(only: ?[]const []const u8, id: []const u8) bool {
        const list = only orelse return true;
        for (list) |x| if (std.mem.eql(u8, x, id)) return true;
        return false;
    }

    /// The state each session's Claude Code wrote last in its file, read again without the list.
    pub fn readStatuses(c: *Central, only: ?[]const []const u8) !void {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var pids: std.ArrayList(struct { id: []const u8, pid: i64 }) = .empty;
        {
            c.lock();
            defer c.unlock();
            for (c.tracked.keys(), c.tracked.values()) |k, t| {
                if (!wants(only, k)) continue;
                if (t.info.pid) |p| try pids.append(a, .{ .id = try a.dupe(u8, k), .pid = p });
            }
        }
        var read: std.ArrayList(struct { id: []const u8, reg: ?sessions.RegistryInfo }) = .empty;
        for (pids.items) |p| {
            try read.append(a, .{ .id = p.id, .reg = try sessions.readRegistry(a, c.io, c.d.cfg.claude_dir, p.pid) });
        }
        var states: std.ArrayList(struct { id: []const u8, state: transcript.ClaudeState }) = .empty;
        var relist = false;
        {
            c.lock();
            defer c.unlock();
            // A file that names another session: its Claude Code went on with another conversation (/clear).
            var moved: std.ArrayList(struct { from: []const u8, to: []const u8 }) = .empty;
            for (read.items) |r| {
                const to = if (r.reg) |reg| reg.session_id orelse continue else continue;
                if (to.len > 0 and !std.mem.eql(u8, to, r.id)) try moved.append(a, .{ .from = r.id, .to = to });
            }
            for (moved.items) |m| {
                const known = for (c.moved.values()) |v| {
                    if (std.mem.eql(u8, v, m.to)) break true;
                } else false;
                if (!known) relist = true;
            }
            if (only == null) {
                c.clearMoved();
            } else {
                for (read.items) |r| c.removeMoved(r.id);
            }
            for (moved.items) |m| try c.putMoved(m.from, m.to);
            for (read.items) |r| {
                const reg = r.reg orelse continue;
                const claude = reading_zig.registryState(reg) orelse continue;
                const t = c.tracked.get(r.id) orelse continue;
                var i = t.info;
                i.status = sessions.sessionStatus(null, reg);
                i.waiting_for = sessions.waitingForOf(null, reg);
                try t.set(i);
                _ = c.busy.sawStatus(c, r.id, t.info.status);
                try states.append(a, .{ .id = r.id, .state = claude });
            }
        }
        // As a refresh does with it. A transcript read for the first time is not waited for.
        for (states.items) |s| try reading_zig.followWith(c, s.id, s.state, false);
        if (relist) c.scheduleRefresh(.zero);
    }

    fn freeKeys(gpa: Allocator, set: *std.array_hash_map.String(void)) void {
        for (set.keys()) |k| gpa.free(k);
        set.deinit(gpa);
        set.* = .empty;
    }

    fn clearMoved(c: *Central) void {
        for (c.moved.keys(), c.moved.values()) |k, v| {
            c.gpa.free(k);
            c.gpa.free(v);
        }
        c.moved.clearRetainingCapacity();
    }

    /// Forgets the session tracked under `id`.
    pub fn forgetTracked(c: *Central, id: []const u8) void {
        c.lock();
        defer c.unlock();
        const e = c.tracked.fetchOrderedRemove(id) orelse return;
        e.value.destroy();
        c.gpa.free(e.key);
    }

    fn removeMoved(c: *Central, id: []const u8) void {
        const e = c.moved.fetchSwapRemove(id) orelse return;
        c.gpa.free(e.key);
        c.gpa.free(e.value);
    }

    /// The session's file names `to` in place of `from`: the next refresh follows it.
    pub fn noteMoved(c: *Central, from: []const u8, to: []const u8) Allocator.Error!void {
        c.lock();
        defer c.unlock();
        try c.putMoved(from, to);
    }

    fn putMoved(c: *Central, from: []const u8, to: []const u8) Allocator.Error!void {
        const v = try c.gpa.dupe(u8, to);
        errdefer c.gpa.free(v);
        const found = try c.moved.getOrPut(c.gpa, from);
        if (found.found_existing) {
            c.gpa.free(found.value_ptr.*);
        } else {
            found.key_ptr.* = try c.gpa.dupe(u8, from);
        }
        found.value_ptr.* = v;
    }

    /// Reads the sessions again and sends them.
    fn refresh(c: *Central) !void {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        if (sessions.listAgents(a, c.io, c.d.cfg.claude_bin, try c.defaultClaudeEnv(a), &why)) |rows| {
            try c.takeRows(a, rows);
        } else |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {
                const found = try machine.found(a, c.io, c.d.cfg.claude_bin);
                c.lock();
                c.listed_last = !found;
                c.unlock();
                log("refresh failed {s}", .{if (e == error.Failed) why.text else @errorName(e)});
            },
        }
        // Also after a failed one: the sessions from before the restart would otherwise show on as if they still ran.
        const first = first: {
            c.lock();
            defer c.unlock();
            const was = c.refreshed;
            c.refreshed = true;
            break :first !was;
        };
        if (first) {
            c.emitSessions();
            c.first_refreshed.set(c.io);
        }
    }

    fn takeRows(c: *Central, a: Allocator, rows: []const sessions.AgentRow) !void {
        const before = before: {
            c.lock();
            defer c.unlock();
            const b = c.listed;
            c.listed = rows.len;
            break :before b;
        };
        if (before > 0 and rows.len == 0) log("claude agents --json listed no sessions ({d} before)", .{before});
        write_side.followNewIds(c, rows);
        var seen: std.array_hash_map.String(void) = .empty;
        for (rows) |row| {
            const id = row.session_id orelse continue;
            const cwd = row.cwd orelse continue;
            if (id.len == 0 or cwd.len == 0 or c.runsForPlugin(a, cwd, id)) continue;
            try seen.put(a, id, {});
            if (write_side.hibernatedRow(c, row)) continue;
            {
                c.lock();
                defer c.unlock();
                if (!c.tracked.contains(id)) {
                    const t = try Tracked.create(c.gpa, newSession(row));
                    errdefer t.destroy();
                    const key = try c.gpa.dupe(u8, id);
                    errdefer c.gpa.free(key);
                    try c.tracked.put(c.gpa, key, t);
                }
            }
            try c.update(a, id, row);
        }
        // A hibernated session's conversation can still be read.
        const asleep = write_side.hibernatedIds(c, a);
        const kept = try c.keptUnlisted(a, &seen, asleep);
        var gone: std.ArrayList([]const u8) = .empty;
        {
            c.lock();
            defer c.unlock();
            var i: usize = 0;
            while (i < c.tracked.count()) {
                const id = c.tracked.keys()[i];
                const stays = seen.contains(id) or contains(asleep, id) or kept.contains(id);
                if (stays) {
                    i += 1;
                    continue;
                }
                try gone.append(a, try a.dupe(u8, id));
                const t = c.tracked.values()[i];
                c.tracked.orderedRemoveAt(i);
                c.gpa.free(id);
                t.destroy();
            }
            var n: usize = 0;
            while (n < c.named_in_file.count()) {
                const id = c.named_in_file.keys()[n];
                if (seen.contains(id) or contains(asleep, id) or kept.contains(id)) {
                    n += 1;
                    continue;
                }
                c.named_in_file.orderedRemoveAt(n);
                c.gpa.free(id);
            }
        }
        c.busy.sessionsGone(c, gone.items);
        write_side.afterRefresh(c, rows, &seen);
        if (!c.sessions_read.swap(true, .seq_cst)) c.d.tasks.concurrent(c.io, sweepTmp, .{c}) catch {};
        try reading_zig.forgetConversations(c);
        write_side.readScreens(c, null);
        try reading_zig.countTokens(c, null);
        c.emitSessions();
        write_side.flushWaitingInputs(c);
        c.lock();
        defer c.unlock();
        c.listed_last = true;
    }

    fn contains(list: []const []const u8, id: []const u8) bool {
        for (list) |x| if (std.mem.eql(u8, x, id)) return true;
        return false;
    }

    /// The tracked sessions that `claude agents` left out but whose Claude Code still runs them.
    fn keptUnlisted(
        c: *Central,
        a: Allocator,
        seen: *const std.array_hash_map.String(void),
        asleep: []const []const u8,
    ) !std.array_hash_map.String(void) {
        var unlisted: std.ArrayList(struct { id: []const u8, pid: i64 }) = .empty;
        {
            c.lock();
            defer c.unlock();
            for (c.tracked.keys(), c.tracked.values()) |k, t| {
                if (seen.contains(k) or contains(asleep, k)) continue;
                if (t.info.pid) |p| try unlisted.append(a, .{ .id = try a.dupe(u8, k), .pid = p });
            }
        }
        var running: std.ArrayList([]const u8) = .empty;
        for (unlisted.items) |u| {
            if (u.pid <= 0 or !proc.alive(std.math.cast(proc.Pid, u.pid) orelse continue)) continue;
            const reg = try sessions.readRegistry(a, c.io, c.d.cfg.claude_dir, u.pid) orelse continue;
            const named = reg.session_id orelse continue;
            if (std.mem.eql(u8, named, u.id)) try running.append(a, u.id);
        }
        const now = Io.Clock.awake.now(c.io);
        c.lock();
        defer c.unlock();
        // Those listed again, and those gone, start over.
        var before = c.unlisted;
        c.unlisted = .empty;
        defer {
            for (before.keys()) |k| c.gpa.free(k);
            before.deinit(c.gpa);
        }
        var kept: std.array_hash_map.String(void) = .empty;
        for (running.items) |id| {
            const was = before.get(id) orelse Unlisted{ .times = 0, .since = now };
            const times = was.times + 1;
            if (times < unlisted_refreshes or was.since.durationTo(now).nanoseconds < unlisted_for.nanoseconds) {
                const key = try c.gpa.dupe(u8, id);
                errdefer c.gpa.free(key);
                try c.unlisted.put(c.gpa, key, .{ .times = times, .since = was.since });
                try kept.put(a, id, {});
            } else {
                log("session {s} runs on but claude agents --json has left it out {d} times; it is taken as gone", .{ id, times });
            }
        }
        return kept;
    }

    fn update(c: *Central, a: Allocator, id: []const u8, row: sessions.AgentRow) !void {
        const reg: ?sessions.RegistryInfo = if (row.pid) |pid|
            (if (pid != 0) try sessions.readRegistry(a, c.io, c.d.cfg.claude_dir, pid) else null)
        else
            null;
        const cwd = try c.cwdOf(a, id) orelse "";
        const details = try c.folderDetails(a, cwd);
        const claude = try reading_zig.claudeStateOf(a, row, reg);
        // While they agree, a name changed in the file is the one `claude agents` would list.
        const named_in_file = if (row.name) |n| (if (reg) |r| (if (r.name) |m| std.mem.eql(u8, n, m) else false) else false) else false;
        {
            c.lock();
            defer c.unlock();
            const t = c.tracked.get(id) orelse return;
            var i = t.info;
            i.pid = row.pid;
            i.kind = row.kind;
            i.name = row.name;
            i.started_at = row.started_at;
            i.status = sessions.sessionStatus(row, reg);
            i.waiting_for = sessions.waitingForOf(row, reg);
            i.rc_mode = sessions.rcModeOf(reg);
            i.bridge_session_id = if (reg) |r| r.bridge_session_id else null;
            i.github = details.github;
            i.repos = details.repos;
            i.worktree = details.worktree;
            try t.set(i);
            _ = c.busy.sawStatus(c, id, t.info.status);
            if (named_in_file) {
                if (!c.named_in_file.contains(id)) {
                    const key = try c.gpa.dupe(u8, id);
                    errdefer c.gpa.free(key);
                    try c.named_in_file.put(c.gpa, key, {});
                }
            } else if (c.named_in_file.fetchOrderedRemove(id)) |e| c.gpa.free(e.key);
        }
        try reading_zig.follow(c, id, claude);
    }

    /// The GitHub repository, the repositories inside, and the worktree of a folder, each found again after a while.
    pub fn folderDetails(c: *Central, a: Allocator, cwd: []const u8) !Details {
        const io = c.io;
        var out: Details = undefined;
        var have: struct { github: bool, repos: bool, worktree: bool } = .{ .github = false, .repos = false, .worktree = false };
        {
            c.lock();
            defer c.unlock();
            if (try c.github.fresh(a, io, cwd, github_cache)) |x| {
                out.github = x;
                have.github = true;
            }
            if (try c.repos.fresh(a, io, cwd, repos_cache)) |x| {
                out.repos = x;
                have.repos = true;
            }
            if (try c.worktrees.fresh(a, io, cwd, repos_cache)) |x| {
                out.worktree = x;
                have.worktree = true;
            }
        }
        if (!have.github) {
            out.github = try git.githubRepoOf(a, io, cwd, &.{});
            c.lock();
            defer c.unlock();
            try c.github.put(c.gpa, io, cwd, out.github);
        }
        if (!have.repos) {
            out.repos = try git.nestedRepos(a, io, cwd);
            c.lock();
            defer c.unlock();
            try c.repos.put(c.gpa, io, cwd, out.repos);
        }
        if (!have.worktree) {
            out.worktree = try git.worktreeOf(a, io, cwd);
            c.lock();
            defer c.unlock();
            try c.worktrees.put(c.gpa, io, cwd, out.worktree);
        }
        return out;
    }

    /// The repositories inside `dir` are read again when next asked for (a worktree there was removed).
    pub fn forgetFolder(c: *Central, dir: []const u8) void {
        c.lock();
        defer c.unlock();
        c.repos.remove(c.gpa, dir);
    }

    // ---- Claude Code's temporary folders -------------------------------------------------------------------------

    fn sweepTmpHourly(c: *Central) void {
        if (c.sessions_read.load(.seq_cst)) c.d.tasks.concurrent(c.io, sweepTmp, .{c}) catch {};
    }

    /// Removes the temporary folders of the sessions that no longer run (claude_tmp.zig). One at a time.
    pub fn sweepTmp(c: *Central) Io.Cancelable!void {
        if (c.sweeping_claude_tmp.swap(true, .seq_cst)) return;
        defer c.sweeping_claude_tmp.store(false, .seq_cst);
        c.sweepTmpFailing() catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => log("could not clean up the temporary folders of Claude Code {t}", .{e}),
        };
    }

    const Keep = struct {
        c: *Central,
        a: Allocator,
        own: []const u8,
        running: std.array_hash_map.String(void),
        shown: std.array_hash_map.String(void),
        scratchpads: std.array_hash_map.String(void),
        started: []const ?i64,

        fn keep(k: *const Keep, id: []const u8) bool {
            if (k.running.contains(id) or k.scratchpads.contains(id)) return true;
            const prefix = claude_tmp.PROCESS_TMP_DIR ++ "/";
            if (std.mem.startsWith(u8, id, prefix) and claude_tmp.isProcessTmpName(id[prefix.len..])) {
                const dir = std.fs.path.join(k.a, &.{ k.own, id }) catch return true;
                if (claude_tmp.madeForRunning(k.a, k.c.io, dir, k.started) catch true) return true;
            }
            return k.c.isTracked(id) or k.shown.contains(id) or write_side.claudeTmpNeeded(k.c, id);
        }
    };

    fn sweepTmpFailing(c: *Central) !void {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        const rows = sessions.listAgents(a, c.io, c.d.cfg.claude_bin, try c.defaultClaudeEnv(a), &why) catch |e| switch (e) {
            error.Failed => return log("could not clean up the temporary folders of Claude Code {s}", .{why.text}),
            else => |other| return other,
        };
        const started = try a.alloc(?i64, rows.len);
        var running: std.array_hash_map.String(void) = .empty;
        for (rows, started) |row, *s| {
            s.* = row.started_at;
            if (row.session_id) |id| try running.put(a, id, {});
        }
        const root = c.d.cfg.claude_tmp_dir;
        const keeping: Keep = .{
            .c = c,
            .a = a,
            .own = try std.fmt.allocPrint(a, "{s}/claude-{d}", .{ root, claude_tmp.uid() }),
            .running = running,
            .shown = try reading_zig.tmpShownByOthers(c, a, null),
            .scratchpads = try reading_zig.tmpOfTrackedScratchpads(c, a),
            .started = started,
        };
        const swept = try claude_tmp.sweepClaudeTmp(a, c.io, root, &keeping, Keep.keep, util.nowMs(), claude_tmp.CLAUDE_TMP_MAX_AGE_MS, claude_tmp.uid());
        if (swept.removed.len > 0) {
            log("removed {d} temporary folder(s) of sessions that no longer run ({d} bytes)", .{ swept.removed.len, swept.removed_bytes });
        }
        for (swept.failed) |f| log("could not remove the temporary folder {s} {s}", .{ f.dir, f.why });
    }

    // ---- what runs ----------------------------------------------------------------------------------------------

    pub fn start(c: *Central) !void {
        const d = c.d;
        const io = c.io;
        try d.tasks.concurrent(io, refreshLoop, .{c});
        try d.tasks.concurrent(io, statesLoop, .{c});
        try d.tasks.concurrent(io, screensLoop, .{c});
        const watcher = c.watchStart();
        if (watcher) |file| try d.tasks.concurrent(io, watchLoop, .{ c, file });
        {
            c.lock();
            defer c.unlock();
            c.watching = watcher != null;
        }
        const poll: u64 = d.cfg.poll_interval_ms;
        const list_every = if (watcher != null) @max(poll, list_while_watched_ms) else poll;
        try task.every(io, &d.tasks, .fromMilliseconds(@intCast(list_every)), notifyRefresh, .{c});
        if (list_every > poll) try task.every(io, &d.tasks, .fromMilliseconds(@intCast(poll)), readStatesSoon, .{c});
        try task.every(io, &d.tasks, .fromSeconds(1), reading_zig.pollTails, .{c});
        try task.every(io, &d.tasks, .fromMilliseconds(claude_tmp.CLAUDE_TMP_SWEEP_MS), sweepTmpHourly, .{c});
        c.refresh_now.set(io);
    }

    fn notifyRefresh(c: *Central) void {
        c.refresh_now.set(c.io);
    }

    /// Watches Claude Code's sessions folder: a session that starts, ends or changes its state writes there. Linux only
    /// (inotify); elsewhere the states are polled.
    fn watchStart(c: *Central) ?Io.File {
        if (builtin.os.tag != .linux) return null;
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const linux = std.os.linux;
        const dir = std.fs.path.joinZ(arena.allocator(), &.{ c.d.cfg.claude_dir, "sessions" }) catch return null;
        const fd_rc = linux.inotify_init1(linux.IN.CLOEXEC);
        if (linux.errno(fd_rc) != .SUCCESS) return null;
        const fd: std.posix.fd_t = @intCast(fd_rc);
        const mask = linux.IN.ACCESS | linux.IN.MODIFY | linux.IN.ATTRIB | linux.IN.CLOSE_WRITE | linux.IN.CLOSE_NOWRITE |
            linux.IN.OPEN | linux.IN.MOVED_FROM | linux.IN.MOVED_TO | linux.IN.CREATE | linux.IN.DELETE;
        const wd = linux.inotify_add_watch(fd, dir, mask);
        if (linux.errno(wd) != .SUCCESS) {
            _ = linux.close(fd);
            log("cannot watch the sessions directory; relying on polling {s}", .{@tagName(linux.errno(wd))});
            return null;
        }
        return .{ .handle = fd, .flags = .{ .nonblocking = false } };
    }

    fn watchLoop(c: *Central, file: Io.File) Io.Cancelable!void {
        defer file.close(c.io);
        var buf: [4096]u8 align(@alignOf(std.os.linux.inotify_event)) = undefined;
        while (true) {
            const n = file.readStreaming(c.io, &.{&buf}) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            var changed = false;
            var list = false;
            var at: usize = 0;
            while (at + @sizeOf(std.os.linux.inotify_event) <= n) {
                const ev: *const std.os.linux.inotify_event = @ptrCast(@alignCast(&buf[at]));
                var found: [8]sessions.Event = undefined;
                for (sessions.fromInotify(ev.mask, &found)) |e| {
                    if (sessions.mayChangeState(e)) {
                        changed = true;
                        if (sessions.mayStartOrEnd(e)) list = true;
                    }
                }
                at += @sizeOf(std.os.linux.inotify_event) + ev.len;
            }
            if (changed) {
                c.scheduleStates(null);
                if (list) c.scheduleRefresh(.fromMilliseconds(300));
            }
        }
    }

    pub fn stop(c: *Central) void {
        c.plan_usage.stop();
        c.reading.titles.stop(c.io);
        reading_zig.saveTokenDays(c);
    }
};

/// A session as `refresh` first tracks it. Borrows from `row`.
pub fn newSession(row: sessions.AgentRow) protocol.SessionInfo {
    return .{
        .session_id = row.session_id orelse "",
        .cwd = row.cwd orelse "",
        .pr_links = &.{},
        .rc_mode = .none,
        .status = .unknown,
    };
}

/// Whether two values are the same as they are written to the Gasho server.
pub fn same(a: Allocator, x: anytype, y: @TypeOf(x)) !bool {
    if (x == null or y == null) return x == null and y == null;
    const one = protocol.stringify(a, x.?) catch return false;
    const two = protocol.stringify(a, y.?) catch return false;
    return std.mem.eql(u8, one, two);
}
