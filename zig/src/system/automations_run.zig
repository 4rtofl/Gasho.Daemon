// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Runs the automations (daemon/automations.rs; 4rtofl/Gasho.Epic#251): every minute, reads GitHub for the
//! repositories they watch and looks at the times of those of a schedule, and for each event not done with yet, starts
//! a session in its folder and sends the prompt; as often, for the sessions that stopped (session/stopped.zig). A run
//! keeps the session's reply to it once its turn ends (its Stop). Also answers the Gasho server (automation.set,
//! automation.runs) and the control socket (`gasho-daemon automation`), and tells the Gasho server the list and runs.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const control = @import("../core/control.zig");
const launched_mod = @import("../session/launched.zig");
const control_session = @import("../session/control_session.zig");
const input = @import("../session/input.zig");
const managed_zig = @import("../session/managed.zig");
const stopped = @import("../session/stopped.zig");
const automations = @import("automations.zig");
const github = @import("automations_github.zig");
const schedule = automations.schedule;
const reactions = @import("reactions.zig");
const area = @import("automations_area.zig");

const Automation = automations.Automation;
const Event = automations.Event;
const Run = automations.Run;
const Store = automations.Store;
const Events = automations.Events;
const Launched = launched_mod.Launched;

/// How often GitHub and the times are looked at.
pub const AUTOMATIONS_EVERY: Io.Duration = .fromSeconds(60);
/// The runs automation.runs gives when it does not say how many.
const RUNS_DEFAULT: usize = 100;
pub const NO_SUCH = "その自動処理はありません。";
/// How long after a run its session is looked for, to tell that it ended before its reply.
const TELL_ENDED_MS: i64 = 24 * 3600 * 1000;

/// An event that starts an automation.
pub const Due = struct { automation: []const u8, event: Event };

pub const Error = error{ OutOfMemory, Canceled };

fn state(d: *Daemon) *area.State {
    return &d.system.automations;
}

pub fn launchedOf(d: *Daemon) ?*Launched {
    return d.session.launched;
}

/// The store, locked; `release` it.
pub const Locked = struct {
    d: *Daemon,
    s: *Store,

    pub fn release(x: Locked) void {
        state(x.d).mutex.unlock(x.d.io);
    }
};

/// Null before the automations are loaded (`init`).
pub fn lockStore(d: *Daemon) ?Locked {
    const st = state(d);
    st.mutex.lockUncancelable(d.io);
    if (st.store) |*s| return .{ .d = d, .s = s };
    st.mutex.unlock(d.io);
    return null;
}

/// The record ManagedSessions::find gives, copied into `a`.
pub fn record(d: *Daemon, a: Allocator, id: []const u8) Allocator.Error!?managed_zig.ManagedSession {
    const l = launchedOf(d) orelse return null;
    return l.found(a, id);
}

/// The automation that started the conversation `session_id` when it ran (SessionInfo.reactionId): that of the session
/// Gasho keeps of it, else that of a run kept that started it.
pub fn reactionThatStarted(d: *Daemon, a: Allocator, session_id: []const u8) Allocator.Error!?[]const u8 {
    if (try record(d, a, session_id)) |m| if (m.reaction_id) |r| return r;
    const x = lockStore(d) orelse return null;
    defer x.release();
    return if (x.s.startedBy(session_id)) |r| try a.dupe(u8, r) else null;
}

/// Tells the Gasho server the list, when it has changed since it was last told.
pub fn emitAutomations(d: *Daemon) void {
    reactions.followChatIds(d);
    if (!d.hub.connected()) return;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const list = list: {
        const x = lockStore(d) orelse return;
        defer x.release();
        const all = x.s.automationsIn(a) catch return;
        break :list clone(a, all) catch return;
    };
    const text = protocol.stringify(a, list) catch return;
    const st = state(d);
    {
        st.sent_mutex.lockUncancelable(d.io);
        defer st.sent_mutex.unlock(d.io);
        if (std.mem.eql(u8, st.sent.items, text)) return;
        st.sent.clearRetainingCapacity();
        st.sent.appendSlice(d.gpa, text) catch return;
        d.hub.send(.{ .automations = .{ .automations = list } });
    }
}

/// Connected again: the Gasho server is told the list again.
pub fn forgetSent(d: *Daemon) void {
    const st = state(d);
    st.sent_mutex.lockUncancelable(d.io);
    defer st.sent_mutex.unlock(d.io);
    st.sent.clearRetainingCapacity();
}

/// Tells the Gasho server a run, recorded or ended (automationRun).
fn emitRun(d: *Daemon, run: Run) void {
    if (d.hub.connected()) d.hub.send(.{ .automationRun = .{ .run = run } });
}

/// A turn of a session ended (its Stop hook, with Claude's reply): the run that started the session, if it waits for
/// that, keeps the reply and the time, and is told again.
pub fn turnEnded(d: *Daemon, session_id: []const u8, payload: json.Value) void {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const reply = util.strOf(payload.get("last_assistant_message")) orelse "";
    const summary = automations.summaryOf(a, reply) catch return;
    const run = run: {
        const x = lockStore(d) orelse return;
        defer x.release();
        const r = (x.s.finishRun(a, session_id, summary, util.nowMs()) catch return) orelse return;
        x.s.saveRuns();
        break :run r;
    };
    log("automation {s}: its session {s} replied", .{ run.name, session_id });
    emitRun(d, run);
}

/// The runs whose session ended or was removed before it replied: noted ended then, without a summary.
fn finishGoneRuns(d: *Daemon, a: Allocator) Allocator.Error!void {
    var waiting: std.ArrayList([]const u8) = .empty;
    {
        const x = lockStore(d) orelse return;
        defer x.release();
        for (x.s.runs.items) |h| {
            if (h.v.finished_at != null or h.v.skipped != null) continue;
            if (h.v.session_id) |id| try waiting.append(a, try a.dupe(u8, id));
        }
    }
    if (waiting.items.len == 0) return;
    var gone: std.ArrayList([]const u8) = .empty;
    for (waiting.items) |id| if (try record(d, a, id) == null) try gone.append(a, id);
    if (gone.items.len == 0) return;
    const now = util.nowMs();
    var ended: std.ArrayList(Run) = .empty;
    {
        const x = lockStore(d) orelse return;
        defer x.release();
        for (gone.items) |id| if (try x.s.finishRun(a, id, null, now)) |r| try ended.append(a, r);
        x.s.saveRuns();
    }
    for (ended.items) |run| {
        if (run.at < now - TELL_ENDED_MS) continue;
        log("automation {s}: its session ended before it replied", .{run.name});
        emitRun(d, run);
    }
}

// ---- reading GitHub and the times, and starting sessions ----------------------------------------------------------

/// Looks at the events once: does nothing while the last look goes on.
pub fn lookAtAutomations(d: *Daemon) Io.Cancelable!void {
    const st = state(d);
    if (st.looking.swap(true, .seq_cst)) return;
    defer st.looking.store(false, .seq_cst);
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    finishGoneRuns(d, a) catch {};
    const due = dueEvents(d, a, util.nowMs()) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("a task failed: {t}", .{e}),
    };
    for (due) |x| try runAutomation(d, x);
}

/// Looks at the sessions that stopped once: does nothing while the last look goes on.
pub fn lookAtStops(d: *Daemon) Io.Cancelable!void {
    const st = state(d);
    if (st.looking_at_stops.swap(true, .seq_cst)) return;
    defer st.looking_at_stops.store(false, .seq_cst);
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    for (stoppedSessions(d, a, util.nowMs()) catch return) |x| try runAutomation(d, x);
}

/// daemon/stopped.rs `stopped_sessions`, as events of this area's.
pub fn stoppedSessions(d: *Daemon, a: Allocator, now: i64) Allocator.Error![]const Due {
    const l = launchedOf(d) orelse return &.{};
    const list = try stopped.stoppedSessions(l, a, now);
    const out = try a.alloc(Due, list.len);
    for (list, out) |x, *o| o.* = .{ .automation = x.automation, .event = .{
        .key = x.event.key,
        .kind = .session,
        .at = x.event.at,
        .title = x.event.title,
        .state = x.event.state,
        .body = x.event.body,
        .session_id = x.event.session_id,
        .cwd = x.event.cwd,
    } };
    return out;
}

const Found = struct { a: Automation, e: Event };

fn triggerOf(x: Automation) automations.Trigger {
    return x.trigger orelse .unrecognized;
}

/// The events not done with yet that start an enabled automation, the oldest first; the repositories' times of reading
/// are kept, and the errors of reading told.
pub fn dueEvents(d: *Daemon, a: Allocator, now: i64) (Allocator.Error || Io.Cancelable)![]const Due {
    var list: std.ArrayList(Automation) = .empty;
    var read: std.array_hash_map.String(i64) = .empty;
    {
        const x = lockStore(d) orelse return &.{};
        defer x.release();
        for (x.s.automations.items) |h| {
            if (h.v.enabled and automations.definition(h.v) != null) try list.append(a, try clone(a, h.v));
        }
        for (x.s.events.read.map.keys(), x.s.events.read.map.values()) |k, v| try read.put(a, try a.dupe(u8, k), v);
    }
    var found: std.ArrayList(Found) = .empty;
    for (list.items) |x| {
        switch (triggerOf(x)) {
            .schedule => |s| if (schedule.latest(s.at, s.days, now)) |t| {
                try found.append(a, .{ .a = x, .e = .{ .key = try std.fmt.allocPrint(a, "schedule:{d}", .{t}), .kind = .schedule, .at = t } });
            },
            else => {},
        }
    }
    var by_repo: std.array_hash_map.String(std.ArrayList(Automation)) = .empty;
    for (list.items) |x| {
        const repo = automations.repoOf(triggerOf(x)) orelse continue;
        const g = try by_repo.getOrPut(a, try std.ascii.allocLowerString(a, repo));
        if (!g.found_existing) g.value_ptr.* = .empty;
        try g.value_ptr.append(a, x);
    }
    // BTreeMap's order.
    const repos = try a.dupe([]const u8, by_repo.keys());
    std.mem.sort([]const u8, repos, {}, struct {
        fn lt(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.lt);
    const Said = struct { id: []const u8, said: ?[]const u8 };
    var errors: std.ArrayList(Said) = .empty;
    var reads: std.ArrayList(struct { []const u8, i64 }) = .empty;
    for (repos) |repo| {
        const its = by_repo.get(repo).?.items;
        // From the last read (less what the search may list late), or from the first automation's start.
        var since = read.get(repo) orelse first: {
            var min: ?i64 = null;
            for (its) |x| {
                if (min == null or x.active_since < min.?) min = x.active_since;
            }
            break :first min orelse now;
        };
        since -= automations.OVERLAP_MS;
        var wants: github.Wants = .{};
        for (its) |x| switch (triggerOf(x)) {
            .review, .comment => wants.updates = true,
            .checks => wants.checks = true,
            .reviewRequest => wants.requests = true,
            else => {},
        };
        const name = automations.repoOf(triggerOf(its[0])) orelse repo;
        switch (try github.read(a, d.io, d.cfg.gh_bin, name, since, now, wants)) {
            .ok => |r| {
                // Reviews and comments as far back as the events done with are kept: the checks only from where the
                // read began.
                for (r.events) |e| {
                    const from = if (e.kind == .checks) since else @min(since, now - automations.KEPT_MS);
                    if (e.at < from) continue;
                    for (its) |x| {
                        if (try automations.matches(a, d.io, triggerOf(x), e)) try found.append(a, .{ .a = x, .e = e });
                    }
                }
                try reads.append(a, .{ repo, r.until });
                for (its) |x| try errors.append(a, .{ .id = x.id, .said = null });
            },
            .err => |e| {
                log("automations: cannot read {s} on GitHub: {s}", .{ name, e });
                const said = try std.fmt.allocPrint(a, "GitHub を読めません：{s}", .{clipChars(e, 300)});
                for (its) |x| try errors.append(a, .{ .id = x.id, .said = said });
            },
        }
    }
    var due: std.ArrayList(Due) = .empty;
    {
        const x = lockStore(d) orelse return &.{};
        defer x.release();
        for (reads.items) |r| try x.s.events.setRead(r[0], r[1]);
        var changed = false;
        for (errors.items) |err| {
            const i = x.s.indexById(err.id) orelse continue;
            var v = x.s.automations.items[i].v;
            if (eqlOpt(v.@"error", err.said)) continue;
            v.@"error" = err.said;
            try x.s.replace(i, v);
            changed = true;
        }
        if (changed) x.s.saveAutomations();
        x.s.events.prune(now);
        x.s.saveEvents();
        for (found.items) |f| {
            if (f.e.at < f.a.active_since) continue;
            if (x.s.events.done.map.contains(try Events.key(a, f.a.id, f.e.key))) continue;
            try due.append(a, .{ .automation = f.a.id, .event = f.e });
        }
    }
    std.sort.insertion(Due, due.items, {}, struct {
        fn lt(_: void, x: Due, y: Due) bool {
            return x.event.at < y.event.at;
        }
    }.lt);
    emitAutomations(d);
    return due.items;
}

fn eqlOpt(x: ?[]const u8, y: ?[]const u8) bool {
    if (x == null or y == null) return x == null and y == null;
    return std.mem.eql(u8, x.?, y.?);
}

/// The first `max` characters of `s`.
fn clipChars(s: []const u8, max: usize) []const u8 {
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    var n: usize = 0;
    while (n < max) : (n += 1) if (it.nextCodepointSlice() == null) break;
    return s[0..it.i];
}

/// Whether the session of `e` still stands as it stopped.
fn stillStopped(d: *Daemon, a: Allocator, e: Event) Error!bool {
    const l = launchedOf(d) orelse return false;
    return stopped.stillStopped(l, a, .{
        .key = e.key,
        .at = e.at,
        .title = e.title orelse "",
        .state = e.state orelse "",
        .body = e.body orelse "",
        .session_id = e.session_id orelse return false,
        .cwd = e.cwd orelse "",
    });
}

/// Runs an automation on an event: notes it done (before anything else), then starts the session, or records why not.
pub fn runAutomation(d: *Daemon, due: Due) Io.Cancelable!void {
    const st = state(d);
    try st.starting.lock(d.io);
    defer st.starting.unlock(d.io);
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    // The person may have answered since the look, or the session have gone on: nothing is to be done for it.
    if (due.event.kind == .session and !(stillStopped(d, a, due.event) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return,
    })) return;
    const automation = found: {
        const x = lockStore(d) orelse return;
        defer x.release();
        // Paused, changed or removed since the events were read: as it is now.
        const i = x.s.indexById(due.automation) orelse return;
        const v = x.s.automations.items[i].v;
        if (!v.enabled or due.event.at < v.active_since) return;
        const key = Events.key(a, v.id, due.event.key) catch return;
        if (x.s.events.done.map.contains(key)) return;
        x.s.events.setDone(key, due.event.at) catch return;
        x.s.saveEvents();
        break :found clone(a, v) catch return;
    };
    _ = startRun(d, a, automation, due.event) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
}

/// Starts the session of an automation (one that is defined) on an event, or records why not, and tells the run.
pub fn startRun(d: *Daemon, a: Allocator, automation: Automation, e: Event) Error!Run {
    const now = util.nowMs();
    const started_today: usize = started: {
        const x = lockStore(d) orelse break :started 0;
        defer x.release();
        break :started x.s.startedSince(schedule.midnight(now));
    };
    const def = automations.definition(automation);
    const folder: automations.Folder = if (def) |x| x.folder else .unrecognized;
    const prompt: []const u8 = if (def) |x| x.prompt else "";
    var run: Run = .{
        .id = try managed_zig.randomHex(a, d.io, 8),
        .automation_id = automation.id,
        .name = automation.name,
        .at = now,
        .event = e.toProtocol(),
    };
    if (started_today >= automations.DAILY_LIMIT) {
        run.skipped = .dailyLimit;
        run.@"error" = try std.fmt.allocPrint(a, "今日はもう {d} 個のセッションを起動したので、見送りました。", .{automations.DAILY_LIMIT});
    } else switch (try automationFolder(d, a, folder, e)) {
        .why => |why| {
            run.skipped = .noWorktree;
            run.@"error" = why;
        },
        .cwd => |cwd| {
            run.cwd = cwd;
            const full = if (e.number) |n| try std.fmt.allocPrint(a, "{s} #{d}", .{ automation.name, n }) else automation.name;
            const name = clipChars(full, 60);
            switch (try startAutomationSession(d, a, automation.id, cwd, name, try automations.fill(a, prompt, e), automation.chrome == true)) {
                .ok => |s| {
                    run.session_id = s.id;
                    run.@"error" = s.warning;
                },
                .err => |why| {
                    run.skipped = .launchFailed;
                    run.@"error" = why;
                },
            }
        },
    }
    if (run.session_id) |id|
        log("automation {s} on {s}: started session {s}", .{ automation.name, e.key, id })
    else if (run.@"error") |why|
        log("automation {s} on {s}: not started ({s})", .{ automation.name, e.key, why })
    else
        log("automation {s} on {s}: not started", .{ automation.name, e.key });
    {
        const x = lockStore(d) orelse return run;
        defer x.release();
        try x.s.addRun(run);
        x.s.saveRuns();
        x.s.saveAutomations();
    }
    emitAutomations(d);
    emitRun(d, run);
    return run;
}

const FolderOf = union(enum) { cwd: []const u8, why: []const u8 };

/// The folder to start in: the automation's own, that of the session that stopped, or the worktree that has the pull
/// request's branch checked out among those of the registered repositories (no worktree is made for it).
fn automationFolder(d: *Daemon, a: Allocator, folder: automations.Folder, e: Event) Error!FolderOf {
    switch (folder) {
        .path => |p| return .{ .cwd = try a.dupe(u8, p) },
        .worktree, .unrecognized => {},
    }
    const repo = e.repo orelse "";
    const branch = e.branch orelse "";
    if (e.kind == .session) {
        const cwd = e.cwd orelse "";
        const stat = Io.Dir.cwd().statFile(d.io, cwd, .{}) catch null;
        if (stat != null and stat.?.kind == .directory) return .{ .cwd = cwd };
        return .{ .why = try std.fmt.allocPrint(a, "止まったセッションのフォルダーがありません：{s}", .{cwd}) };
    }
    if (e.fork) return .{ .why = try std.fmt.allocPrint(a, "fork の PR なので、ブランチ {s} の worktree は探しませんでした。", .{branch}) };
    const all = try registeredRepos(d, a);
    var registered: std.ArrayList(protocol.RegisteredRepo) = .empty;
    for (all) |r| {
        const g = r.github orelse continue;
        const full = try std.fmt.allocPrint(a, "{s}/{s}", .{ g.owner, g.name });
        if (std.ascii.eqlIgnoreCase(full, repo)) try registered.append(a, r);
    }
    if (registered.items.len == 0) return .{ .why = try std.fmt.allocPrint(a, "{s} のリポジトリが Gasho に登録されていません。", .{repo}) };
    for (registered.items) |r| for (r.worktrees) |w| {
        if (w.branch != null and std.mem.eql(u8, w.branch.?, branch)) return .{ .cwd = w.path };
    };
    return .{ .why = try std.fmt.allocPrint(a, "ブランチ {s} の worktree がありません。", .{branch}) };
}

/// The registered repositories as last read (the repo area's), copied into `a`.
fn registeredRepos(d: *Daemon, a: Allocator) Allocator.Error![]const protocol.RegisteredRepo {
    if (state(d).test_registered) |r| return r;
    const s = d.repo.service orelse return &.{};
    s.mutex.lockUncancelable(d.io);
    defer s.mutex.unlock(d.io);
    return clone(a, s.registered_now);
}

/// The session.launch of the control socket that starts the session of the automation's run, marked as its.
pub fn launchRequest(a: Allocator, automation: []const u8, cwd: []const u8, name: []const u8, chrome: bool) Allocator.Error!json.Value {
    var o = try json.from(a, .{ .op = "session.launch", .cwd = cwd, .name = name, .reactionId = automation });
    if (chrome) try json.put(a, &o, "chrome", .{ .bool = true });
    return o;
}

const Started = union(enum) { ok: struct { id: []const u8, warning: ?[]const u8 }, err: []const u8 };

/// A request of the control socket's to the session area (on_control).
pub fn sessionControl(d: *Daemon, a: Allocator, op: []const u8, req: json.Value) Error!?json.Value {
    const l = launchedOf(d) orelse return null;
    return control_session.onControl(l, a, op, req) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {
            log("a task failed: {t}", .{e});
            return null;
        },
    };
}

/// Starts a session in `cwd` as `gasho-daemon session launch` does, without answering Claude Code's question whether to
/// trust the folder, and sends the prompt. The session is marked as the automation `automation`'s. The session's id,
/// and what went wrong with the prompt.
fn startAutomationSession(d: *Daemon, a: Allocator, automation: []const u8, cwd: []const u8, name: []const u8, prompt: []const u8, chrome: bool) Error!Started {
    const st = state(d);
    if (st.started) |rec| {
        try rec.add(d.gpa, cwd, name, prompt, chrome);
        return .{ .ok = .{ .id = try std.fmt.allocPrint(a, "s{d}", .{rec.list.items.len}), .warning = null } };
    }
    const r = try sessionControl(d, a, "session.launch", try launchRequest(a, automation, cwd, name, chrome)) orelse return .{ .err = "起動できませんでした。" };
    const ok = json.Value.asBool(r.get("ok")) == true;
    const id = if (util.strOf(r.get("sessionId"))) |x| (if (ok) x else null) else null;
    const session_id = id orelse {
        const said = util.strOf(r.get("error")) orelse "起動できませんでした。";
        return .{ .err = if (json.Value.asBool(r.get("needsTrust")) == true) "Claude Code がこのフォルダーをまだ信頼していないので、起動しませんでした。" else said };
    };
    const l = launchedOf(d).?;
    const request_id = try std.fmt.allocPrint(a, "automation-{s}", .{try managed_zig.randomHex(a, d.io, 8)});
    const sent = try input.inputFrom(l, a, request_id, session_id, prompt, .{}, &.{}, .automation);
    return .{ .ok = .{
        .id = try a.dupe(u8, session_id),
        .warning = if (!sent.ok) sent.@"error" orelse "文を送れませんでした。" else null,
    } };
}

// ---- the Gasho server ---------------------------------------------------------------------------------------------

/// Answers automation.set and automation.runs. False: not one of these.
pub fn onMessage(d: *Daemon, msg: protocol.HubToDaemon) bool {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    switch (msg) {
        .@"automation.set" => |m| {
            var result: protocol.CommandResult = .{ .ok = true };
            const r = toggle(d, a, m.id, m.enabled) catch return true;
            if (r == .err) result = .{ .ok = false, .@"error" = r.err };
            d.hub.send(.{ .@"command.result" = .{ .request_id = m.request_id, .result = result } });
        },
        .@"automation.runs" => |m| {
            const limit: usize = if (m.limit) |l| @intCast(std.math.clamp(l, 1, 500)) else RUNS_DEFAULT;
            const runs: []const Run = runs: {
                const x = lockStore(d) orelse break :runs &.{};
                defer x.release();
                break :runs x.s.runsOf(a, m.id, limit) catch return true;
            };
            d.hub.send(.{ .@"command.result" = .{ .request_id = m.request_id, .result = .{ .ok = true, .automation_runs = runs } } });
        },
        else => return false,
    }
    return true;
}

pub const Toggled = union(enum) { ok: Automation, err: []const u8 };

/// Pauses or resumes the automation `id` (or of that name); resumed, it starts on the events from now on only.
pub fn toggle(d: *Daemon, a: Allocator, id: []const u8, enabled: bool) Allocator.Error!Toggled {
    const out = out: {
        const x = lockStore(d) orelse return .{ .err = NO_SUCH };
        defer x.release();
        const i = x.s.find(id) orelse return .{ .err = NO_SUCH };
        var v = x.s.automations.items[i].v;
        if (enabled and v.draft == true) return .{ .err = reactions.DRAFT_NOT_RUN };
        if (v.enabled != enabled) {
            v.enabled = enabled;
            if (enabled) v.active_since = util.nowMs();
            try x.s.replace(i, v);
            log("automation {s} {s}", .{ x.s.automations.items[i].v.name, if (enabled) "resumed" else "paused" });
        }
        const copy = try clone(a, x.s.automations.items[i].v);
        x.s.saveAutomations();
        break :out copy;
    };
    emitAutomations(d);
    return .{ .ok = out };
}

// ---- the control socket (`gasho-daemon automation`) ---------------------------------------------------------------

const Answer = union(enum) { ok: json.Value, err: []const u8 };

fn str(v: json.Value, k: []const u8) []const u8 {
    return util.strOf(v.get(k)) orelse "";
}

/// An automation.* request of the control socket (control.zig has checked its fields).
pub fn onControl(d: *Daemon, a: Allocator, op: []const u8, req: json.Value) json.Value {
    const answer = onControlFailing(d, a, op, req) catch |e| Answer{ .err = @errorName(e) };
    switch (answer) {
        .ok => |v| {
            var o = if (v == .object) v else json.empty_object;
            json.put(a, &o, "ok", .{ .bool = true }) catch {};
            return o;
        },
        .err => |e| return control.failure(a, e) catch .null,
    }
}

fn wrap(a: Allocator, key: []const u8, v: json.Value) Allocator.Error!Answer {
    var o = json.empty_object;
    try json.put(a, &o, key, v);
    return .{ .ok = o };
}

fn onControlFailing(d: *Daemon, a: Allocator, op: []const u8, req: json.Value) !Answer {
    const eq = std.mem.eql;
    const null_value: json.Value = .null;
    if (eq(u8, op, "automation.list")) {
        const now = util.nowMs();
        const x = lockStore(d) orelse return .{ .err = NO_SUCH };
        defer x.release();
        var o = json.empty_object;
        try json.put(a, &o, "automations", try protocol.toJson(a, try clone(a, try x.s.automationsIn(a))));
        // Always so now; said for the callers that read them (an older skill).
        try json.put(a, &o, "active", .{ .bool = true });
        try json.put(a, &o, "reviewRequestActive", .{ .bool = true });
        try json.put(a, &o, "dailyLimit", .{ .int = automations.DAILY_LIMIT });
        try json.put(a, &o, "startedToday", .{ .int = @intCast(x.s.startedSince(schedule.midnight(now))) });
        return .{ .ok = o };
    }
    if (eq(u8, op, "automation.add")) return add(d, a, req.get("automation") orelse null_value);
    if (eq(u8, op, "automation.update")) return update(d, a, str(req, "id"), req.get("automation") orelse null_value);
    if (eq(u8, op, "automation.set")) {
        return switch (try toggle(d, a, str(req, "id"), json.Value.asBool(req.get("enabled")) == true)) {
            .ok => |x| wrap(a, "automation", try protocol.toJson(a, x)),
            .err => |e| .{ .err = e },
        };
    }
    if (eq(u8, op, "automation.remove")) {
        return switch (try reactions.removeAutomation(d, a, str(req, "id"))) {
            .ok => |x| wrap(a, "removed", try protocol.toJson(a, x)),
            .err => |e| .{ .err = e },
        };
    }
    if (eq(u8, op, "automation.runs")) {
        const x = lockStore(d) orelse return .{ .err = NO_SUCH };
        defer x.release();
        var id: ?[]const u8 = null;
        if (util.strOf(req.get("id"))) |asked| {
            const i = x.s.find(asked) orelse return .{ .err = NO_SUCH };
            id = x.s.automations.items[i].v.id;
        }
        const limit: usize = if (json.Value.asU64(req.get("limit"))) |l| @intCast(std.math.clamp(l, 1, 500)) else RUNS_DEFAULT;
        return wrap(a, "runs", try protocol.toJson(a, try x.s.runsOf(a, id, limit)));
    }
    return .{ .err = try std.fmt.allocPrint(a, "unknown op: {s}", .{op}) };
}

/// An automation's definition, as automation.add and automation.update give it.
const Def = struct { trigger: automations.Trigger, folder: automations.Folder, prompt: []const u8, chrome: ?bool };
const Defined = union(enum) { ok: Def, err: []const u8 };

/// The definition's fields, checked with the name: its folders must be there.
fn definitionOf(d: *Daemon, a: Allocator, name: []const u8, v: json.Value) !Defined {
    const prompt = str(v, "prompt");
    var why: @import("../base/why.zig").Why = .{};
    const trigger = protocol.fromJsonWhy(automations.Trigger, a, v.get("trigger") orelse .null, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{ .err = try std.fmt.allocPrint(a, "出来事の指定が正しくありません：{s}", .{why.text}) },
    };
    why = .{};
    const folder = protocol.fromJsonWhy(automations.Folder, a, v.get("folder") orelse .null, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{ .err = try std.fmt.allocPrint(a, "フォルダーの指定が正しくありません：{s}", .{why.text}) },
    };
    if (try automations.check(a, name, trigger, folder, prompt)) |w| return .{ .err = w };
    switch (folder) {
        .path => |p| if (!isDir(d.io, p)) return .{ .err = try std.fmt.allocPrint(a, "フォルダーがありません：{s}", .{p}) },
        else => {},
    }
    switch (trigger) {
        .session => |s| if (!isDir(d.io, s.in_)) return .{ .err = try std.fmt.allocPrint(a, "対象のセッションのフォルダーがありません：{s}", .{s.in_}) },
        else => {},
    }
    var chrome: ?bool = null;
    if (v.get("chrome")) |c| switch (c) {
        .null => {},
        .bool => |b| chrome = if (b) true else null,
        else => return .{ .err = "chrome は true か false です。" },
    };
    return .{ .ok = .{ .trigger = trigger, .folder = folder, .prompt = prompt, .chrome = chrome } };
}

fn isDir(io: Io, p: []const u8) bool {
    const s = Io.Dir.cwd().statFile(io, p, .{}) catch return false;
    return s.kind == .directory;
}

/// An emoji as automation.add and automation.update give it: absent keeps the one there is, null or "" takes it away.
const EmojiOf = union(enum) { keep, set: ?[]const u8, err: []const u8 };

fn emojiOf(v: json.Value) EmojiOf {
    const e = v.get("emoji") orelse return .keep;
    switch (e) {
        .null => return .{ .set = null },
        .string => |s| {
            if (s.len == 0) return .{ .set = null };
            if (automations.checkEmoji(s)) |why| return .{ .err = why };
            return .{ .set = s };
        },
        else => return .{ .err = "絵文字は文字で指定してください。" },
    }
}

fn add(d: *Daemon, a: Allocator, v: json.Value) !Answer {
    const name = str(v, "name");
    const def = switch (try definitionOf(d, a, name, v)) {
        .ok => |x| x,
        .err => |e| return .{ .err = e },
    };
    const emoji: ?[]const u8 = switch (emojiOf(v)) {
        .keep => null,
        .set => |x| x,
        .err => |e| return .{ .err = e },
    };
    const now = util.nowMs();
    const enabled = if (v.get("enabled")) |e| !(e == .bool and !e.bool) else true;
    const x: Automation = .{
        .id = try managed_zig.randomHex(a, d.io, 4),
        .name = name,
        .emoji = emoji,
        .trigger = def.trigger,
        .folder = def.folder,
        .prompt = def.prompt,
        .chrome = def.chrome,
        .enabled = enabled,
        .created_at = now,
        .active_since = now,
    };
    {
        const l = lockStore(d) orelse return .{ .err = NO_SUCH };
        defer l.release();
        for (l.s.automations.items) |h| {
            if (std.mem.eql(u8, h.v.name, name)) return .{ .err = try std.fmt.allocPrint(a, "同じ名前の自動処理があります：{s}", .{name}) };
        }
        try l.s.append(x);
        l.s.saveAutomations();
    }
    log("automation {s} added", .{name});
    emitAutomations(d);
    return wrap(a, "automation", try protocol.toJson(a, x));
}

/// Changes an automation's definition: it starts on the events from now on only. A draft given a definition is a draft
/// no more, and is enabled. Without a `trigger`, only the name and the emoji of a draft change.
fn update(d: *Daemon, a: Allocator, id: []const u8, v: json.Value) !Answer {
    const name = str(v, "name");
    const t = v.get("trigger");
    var defined: ?Def = null;
    if (t == null or t.? == .null) {
        if (try automations.checkName(a, name)) |why| return .{ .err = why };
    } else defined = switch (try definitionOf(d, a, name, v)) {
        .ok => |x| x,
        .err => |e| return .{ .err = e },
    };
    const emoji = emojiOf(v);
    if (emoji == .err) return .{ .err = emoji.err };
    const out = out: {
        const l = lockStore(d) orelse return .{ .err = NO_SUCH };
        defer l.release();
        const i = l.s.find(id) orelse return .{ .err = NO_SUCH };
        for (l.s.automations.items, 0..) |h, j| {
            if (j != i and std.mem.eql(u8, h.v.name, name)) return .{ .err = try std.fmt.allocPrint(a, "同じ名前の自動処理があります：{s}", .{name}) };
        }
        var x = l.s.automations.items[i].v;
        if (defined) |def| {
            if (x.draft != null) x.enabled = true;
            x.draft = null;
            x.trigger = def.trigger;
            x.folder = def.folder;
            x.prompt = def.prompt;
            x.chrome = def.chrome;
            x.active_since = util.nowMs();
            x.@"error" = null;
        } else if (x.draft != true) return .{ .err = "出来事・フォルダー・送る文も指定してください。" };
        x.name = name;
        if (emoji == .set) x.emoji = emoji.set;
        try l.s.replace(i, x);
        const copy = try clone(a, l.s.automations.items[i].v);
        l.s.saveAutomations();
        break :out copy;
    };
    log("automation {s} changed", .{out.name});
    emitAutomations(d);
    return wrap(a, "automation", try protocol.toJson(a, out));
}
