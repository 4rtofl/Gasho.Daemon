// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A subtask whose session stops at a usage limit goes on in a new session, on the next model of its role
//! (daemon/orchestration/reroute.rs; 4rtofl/Gasho.Epic#1737): in the same worktree, with what the first one changed. The
//! session that stopped stays, and orchestration_collect tells of the new one. What each session was given is kept in a
//! file, so that it can be given again after gasho-daemon started again; what is being done about a session that stopped
//! is not.
//!
//! Also what the screens are told of the sessions of subtasks (daemon/orchestration/mark.rs; SessionInfo.subtask,
//! 4rtofl/Gasho.Epic#1941): whose subtask each has, by what it was given, and how its last turn ended. That is what
//! orchestration_collect would tell (orchestration_collect.zig), which reads the conversation for it: so it is looked for
//! once a turn, when the sessions are sent with the turn over, and kept with what the session was given. A hook does not
//! do for when: Claude Code runs none as the person stops it.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const agents_daemon = @import("../agents/daemon.zig");
const p = @import("../proto/protocol.zig");
const codec = @import("../proto/codec.zig");
const said = @import("../session/said.zig");
const limits = @import("orchestration_limits.zig");
const tools = @import("orchestration_tools.zig");
const state = @import("orchestration_state.zig");
const call = @import("orchestration_call.zig");
const collect = @import("orchestration_collect.zig");
const delegate = @import("orchestration_delegate.zig");
const known = @import("orchestration_known.zig");
const handoff = @import("orchestration_handoff.zig");

const State = collect.State;
const Outcome = p.SessionSubtaskOutcome;

const FILE = "subtasks.json";
/// How often, and how many times, the transcript of a Claude Code whose turn failed is read for why: it is written at
/// about the time the hook is run.
const LOOK_STEP_MS: i64 = 300;
const LOOKS: usize = 10;
/// A subtask that stopped longer ago than this is not given to another model: gasho-daemon was not running then, and the
/// person or the session that gave it may have gone on without it.
const LATE_MS: i64 = 10 * 60_000;
/// How long after a turn is over it is looked at: how it ended is written at about that time.
const WRITTEN_AFTER_MS: i64 = 300;

/// What the session of a subtask was given.
pub const Given = struct {
    task: tools.Task,
    /// The session's name.
    name: []const u8,
    /// The folder it works in, and of a worktree of its own the branch and the commit it was made at.
    cwd: []const u8,
    branch: ?[]const u8 = null,
    base: ?[]const u8 = null,
    on: p.OrchestrationModel,
    /// The models it was given to, or tried on, until now: each once.
    tried: []const p.OrchestrationModel = &.{},
    rerouted: []const p.OrchestrationRerouted = &.{},
    /// The sessions that had it before, and stopped.
    before: []const []const u8 = &.{},
    /// When the person last refused what the session asked for in its turn now (ms).
    refused_at: ?i64 = null,
    /// How the session's last turn ended, once that was looked for.
    outcome: ?Outcome = null,

    /// As it is saved.
    const Saved = struct {
        task: json.Value,
        name: []const u8,
        cwd: []const u8,
        branch: ?[]const u8 = null,
        base: ?[]const u8 = null,
        on: p.OrchestrationModel,
        tried: []const p.OrchestrationModel,
        rerouted: []const p.OrchestrationRerouted,
        before: []const []const u8,
        refused_at: ?i64 = null,
        outcome: ?Outcome = null,

        pub const json_keys = [_][]const u8{ "task", "name", "cwd", "branch", "base", "on", "tried", "rerouted", "before", "refusedAt", "outcome" };
        pub const null_written = [_][]const u8{ "branch", "base", "refused_at", "outcome" };
    };

    pub fn toJson(g: Given, a: Allocator) Allocator.Error!json.Value {
        return codec.mustToJson(a, Saved{
            .task = try g.task.toJson(a),
            .name = g.name,
            .cwd = g.cwd,
            .branch = g.branch,
            .base = g.base,
            .on = g.on,
            .tried = g.tried,
            .rerouted = g.rerouted,
            .before = g.before,
            .refused_at = g.refused_at,
            .outcome = g.outcome,
        });
    }

    /// The strings of the result point into `v`.
    pub fn fromJson(a: Allocator, v: json.Value) error{ Invalid, OutOfMemory }!Given {
        const s = codec.fromJson(Saved, a, v) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return error.Invalid,
        };
        // One with a value this version does not know is not read: it could not be written again either, as
        // `toJson` writes it.
        _ = codec.toJson(a, s) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Unrecognized => return error.Invalid,
        };
        var why: Why = .{};
        const task = tools.Task.read(a, s.task, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return error.Invalid,
        };
        return .{
            .task = task,
            .name = s.name,
            .cwd = s.cwd,
            .branch = s.branch,
            .base = s.base,
            .on = s.on,
            .tried = s.tried,
            .rerouted = s.rerouted,
            .before = s.before,
            .refused_at = s.refused_at,
            .outcome = s.outcome,
        };
    }

    /// A copy in `a`.
    pub fn dupe(g: Given, a: Allocator) Allocator.Error!Given {
        const v = try state.copy(a, try g.toJson(a));
        var out = Given.fromJson(a, v) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Invalid => unreachable,
        };
        // Not written with what was given.
        out.task.include_uncommitted = g.task.include_uncommitted;
        return out;
    }
};

const Entry = struct {
    given: Given,
    arena: std.heap.ArenaAllocator,
};

pub const Reroutes = struct {
    gpa: Allocator,
    io: Io,
    file: []const u8,
    /// Over `given`, and one write of the file at a time.
    mutex: Io.Mutex = .init,
    /// By the session's id (owned).
    given: std.array_hash_map.String(*Entry) = .empty,
    /// Over the three below. Taken before `mutex`.
    turns_mutex: Io.Mutex = .init,
    /// The sessions that may have stopped at a usage limit: why another model did not go on with the subtask, or none
    /// while that is being seen to.
    stopped: std.array_hash_map.String(?[]const u8) = .empty,
    /// How many turns of each session have started: a stop is that of the turn it was seen after, and is over once
    /// another one starts.
    turns: std.array_hash_map.String(u64) = .empty,
    /// The sessions of which how the last turn ended is being looked for.
    looking: std.array_hash_map.String(void) = .empty,

    pub fn init(gpa: Allocator, io: Io, state_dir: []const u8) !Reroutes {
        var r: Reroutes = .{ .gpa = gpa, .io = io, .file = try std.fs.path.join(gpa, &.{ state_dir, FILE }) };
        errdefer r.deinit();
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = fs.readFile(a, io, r.file) catch return r;
        r.take(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Invalid, error.Syntax => {
                log("could not read {s}; its subtasks stay on their models {s}", .{ r.file, try state.whyNot(a, text, e) });
                r.clear();
            },
        };
        return r;
    }

    fn take(r: *Reroutes, a: Allocator, text: []const u8) !void {
        const v = try json.parse(a, text);
        if (v != .object) return error.Invalid;
        for (v.object.keys(), v.object.values()) |id, one| try r.put(id, try Given.fromJson(a, one));
    }

    fn clear(r: *Reroutes) void {
        for (r.given.keys(), r.given.values()) |k, e| {
            r.gpa.free(k);
            e.arena.deinit();
            r.gpa.destroy(e);
        }
        r.given.clearRetainingCapacity();
    }

    pub fn deinit(r: *Reroutes) void {
        r.clear();
        r.given.deinit(r.gpa);
        for (r.stopped.keys(), r.stopped.values()) |k, why| {
            r.gpa.free(k);
            if (why) |w| r.gpa.free(w);
        }
        r.stopped.deinit(r.gpa);
        for (r.turns.keys()) |k| r.gpa.free(k);
        r.turns.deinit(r.gpa);
        for (r.looking.keys()) |k| r.gpa.free(k);
        r.looking.deinit(r.gpa);
        r.gpa.free(r.file);
    }

    fn lock(r: *Reroutes) void {
        r.mutex.lockUncancelable(r.io);
    }

    fn unlock(r: *Reroutes) void {
        r.mutex.unlock(r.io);
    }

    fn lockTurns(r: *Reroutes) void {
        r.turns_mutex.lockUncancelable(r.io);
    }

    fn unlockTurns(r: *Reroutes) void {
        r.turns_mutex.unlock(r.io);
    }

    /// Puts a copy of `given` for `id`. Under `mutex` (or before anything else reads).
    fn put(r: *Reroutes, id: []const u8, given: Given) Allocator.Error!void {
        const e = try r.gpa.create(Entry);
        errdefer r.gpa.destroy(e);
        e.arena = .init(r.gpa);
        errdefer e.arena.deinit();
        e.given = try given.dupe(e.arena.allocator());
        const slot = try r.given.getOrPut(r.gpa, id);
        if (slot.found_existing) {
            slot.value_ptr.*.arena.deinit();
            r.gpa.destroy(slot.value_ptr.*);
        } else slot.key_ptr.* = try r.gpa.dupe(u8, id);
        slot.value_ptr.* = e;
    }

    fn drop(r: *Reroutes, id: []const u8) void {
        const kv = r.given.fetchOrderedRemove(id) orelse return;
        r.gpa.free(kv.key);
        kv.value.arena.deinit();
        r.gpa.destroy(kv.value);
    }

    /// Writes the file. Under `mutex`.
    fn save(r: *Reroutes) void {
        var arena: std.heap.ArenaAllocator = .init(r.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        r.write(a) catch |e| log("could not save {s} {s}", .{ r.file, osError(a, e) catch "" });
    }

    fn write(r: *Reroutes, a: Allocator) !void {
        var all: json.Value = json.empty_object;
        for (r.given.keys(), r.given.values()) |id, e| try json.put(a, &all, id, try e.given.toJson(a));
        try fs.replacePrivate(r.io, a, r.file, try json.stringifyAlloc(a, all));
    }

    pub fn forget(r: *Reroutes, id: []const u8) void {
        r.lock();
        defer r.unlock();
        r.drop(id);
        r.save();
    }

    /// Keeps `given` for `id`, and no longer what those of `gone` were.
    pub fn keep(r: *Reroutes, gone: []const []const u8, id: []const u8, given: Given) Allocator.Error!void {
        r.lock();
        defer r.unlock();
        for (gone) |x| r.drop(x);
        try r.put(id, given);
        r.save();
    }

    pub fn givenOf(r: *Reroutes, a: Allocator, id: []const u8) Allocator.Error!?Given {
        r.lock();
        defer r.unlock();
        const e = r.given.get(id) orelse return null;
        return try e.given.dupe(a);
    }

    pub fn ids(r: *Reroutes, a: Allocator) Allocator.Error![]const []const u8 {
        r.lock();
        defer r.unlock();
        const out = try a.alloc([]const u8, r.given.count());
        for (r.given.keys(), out) |k, *to| to.* = try a.dupe(u8, k);
        return out;
    }

    /// The session that has the subtask that `id` was given: `id` itself until another went on with it. Under `mutex`.
    fn nowIn(r: *Reroutes, id: []const u8) []const u8 {
        var found = id;
        var most: usize = 0;
        for (r.given.keys(), r.given.values()) |k, e| {
            const had = for (e.given.before) |b| {
                if (std.mem.eql(u8, b, id)) break true;
            } else false;
            if (had and e.given.before.len >= most) {
                found = k;
                most = e.given.before.len;
            }
        }
        return found;
    }

    /// As nowIn, in `a`.
    pub fn now(r: *Reroutes, a: Allocator, id: []const u8) Allocator.Error![]const u8 {
        r.lock();
        defer r.unlock();
        return a.dupe(u8, r.nowIn(id));
    }

    fn movedOn(r: *Reroutes, id: []const u8) bool {
        r.lock();
        defer r.unlock();
        return !std.mem.eql(u8, r.nowIn(id), id);
    }

    /// What the session `id` is as that of a subtask; none for any other. In `a`.
    pub fn mark(r: *Reroutes, a: Allocator, id: []const u8) Allocator.Error!?p.SessionSubtask {
        r.lock();
        defer r.unlock();
        const e = r.given.get(id) orelse return null;
        const after = r.nowIn(id);
        const replaced_by: ?[]const u8 = if (std.mem.eql(u8, after, id)) null else try a.dupe(u8, after);
        return .{
            .first_session_id = try a.dupe(u8, if (e.given.before.len > 0) e.given.before[0] else id),
            .outcome = if (replaced_by == null) e.given.outcome else null,
            .replaced_by = replaced_by,
        };
    }

    /// What the subtask of `id` was passed over for, in `a`.
    pub fn reroutedOf(r: *Reroutes, a: Allocator, id: []const u8) Allocator.Error!?[]const p.OrchestrationRerouted {
        r.lock();
        defer r.unlock();
        const e = r.given.get(id) orelse return null;
        if (e.given.rerouted.len == 0) return null;
        const out = try a.alloc(p.OrchestrationRerouted, e.given.rerouted.len);
        for (e.given.rerouted, out) |x, *to| to.* = try state.clone(p.OrchestrationRerouted, a, x);
        return out;
    }

    /// The turn of the session `id` that is its last now.
    pub fn turn(r: *Reroutes, id: []const u8) u64 {
        r.lockTurns();
        defer r.unlockTurns();
        return r.turns.get(id) orelse 0;
    }

    /// Whether to see to the session `id`, which stopped after `after_turn`: it has not gone on since, and no one does
    /// yet, nor has.
    pub fn begin(r: *Reroutes, id: []const u8, after_turn: u64) Allocator.Error!bool {
        if (r.movedOn(id)) return false;
        r.lockTurns();
        defer r.unlockTurns();
        if ((r.turns.get(id) orelse 0) != after_turn or r.stopped.contains(id)) return false;
        const key = try r.gpa.dupe(u8, id);
        errdefer r.gpa.free(key);
        try r.stopped.put(r.gpa, key, null);
        return true;
    }

    /// The session `id`, which stopped after `after_turn`, was seen to: another went on with its subtask or it stopped
    /// at no usage limit, or it is left with `why`.
    pub fn seenTo(r: *Reroutes, id: []const u8, after_turn: u64, why: ?[]const u8) Allocator.Error!void {
        r.lockTurns();
        defer r.unlockTurns();
        // Not once it has gone on by itself meanwhile: what is kept is of another stop then.
        if ((r.turns.get(id) orelse 0) != after_turn) return;
        const text = why orelse return r.unstop(id);
        const own = try r.gpa.dupe(u8, text);
        errdefer r.gpa.free(own);
        const slot = try r.stopped.getOrPut(r.gpa, id);
        if (slot.found_existing) {
            if (slot.value_ptr.*) |old| r.gpa.free(old);
        } else slot.key_ptr.* = try r.gpa.dupe(u8, id);
        slot.value_ptr.* = own;
    }

    /// Under `turns_mutex`.
    fn unstop(r: *Reroutes, id: []const u8) void {
        const kv = r.stopped.fetchOrderedRemove(id) orelse return;
        r.gpa.free(kv.key);
        if (kv.value) |w| r.gpa.free(w);
    }

    fn keepRefusal(r: *Reroutes, id: []const u8, at: ?i64) void {
        r.lock();
        defer r.unlock();
        const e = r.given.get(id) orelse return;
        if (e.given.refused_at == at) return;
        e.given.refused_at = at;
        r.save();
    }

    /// The person refused, at `at` (ms), what the session `id` asked for.
    pub fn refused(r: *Reroutes, id: []const u8, at: i64) void {
        r.keepRefusal(id, at);
    }

    pub fn keepOutcome(r: *Reroutes, id: []const u8, outcome: ?Outcome) void {
        r.lock();
        defer r.unlock();
        const e = r.given.get(id) orelse return;
        if (e.given.outcome == outcome) return;
        e.given.outcome = outcome;
        r.save();
    }

    /// How `of_turn` of the session `id` ended: kept, unless another one has started since. Whether it was.
    pub fn ended(r: *Reroutes, id: []const u8, of_turn: u64, outcome: Outcome) bool {
        r.lockTurns();
        defer r.unlockTurns();
        const is_last = (r.turns.get(id) orelse 0) == of_turn;
        if (is_last) r.keepOutcome(id, outcome);
        return is_last;
    }

    /// Whether to look for how the last turn of the session `id` ended: no one does yet. Until `looked`.
    pub fn look(r: *Reroutes, id: []const u8) Allocator.Error!bool {
        r.lockTurns();
        defer r.unlockTurns();
        if (r.looking.contains(id)) return false;
        const key = try r.gpa.dupe(u8, id);
        errdefer r.gpa.free(key);
        try r.looking.put(r.gpa, key, {});
        return true;
    }

    pub fn looked(r: *Reroutes, id: []const u8) void {
        r.lockTurns();
        defer r.unlockTurns();
        const kv = r.looking.fetchOrderedRemove(id) orelse return;
        r.gpa.free(kv.key);
    }

    /// A turn of the session `id` started.
    pub fn wentOn(r: *Reroutes, id: []const u8) void {
        r.keepRefusal(id, null);
        {
            r.lockTurns();
            defer r.unlockTurns();
            count: {
                const slot = r.turns.getOrPut(r.gpa, id) catch break :count;
                if (!slot.found_existing) {
                    slot.key_ptr.* = r.gpa.dupe(u8, id) catch {
                        _ = r.turns.orderedRemove(id);
                        break :count;
                    };
                    slot.value_ptr.* = 0;
                }
                slot.value_ptr.* += 1;
            }
            r.unstop(id);
        }
        // Once the turn is counted: how the one before ended is not kept any more from then on (ended).
        r.keepOutcome(id, null);
    }

    /// How the session `id` goes that stopped at a usage limit; in `a`.
    pub fn stateOf(r: *Reroutes, a: Allocator, id: []const u8) Allocator.Error!?State {
        r.lockTurns();
        defer r.unlockTurns();
        const why = r.stopped.get(id) orelse return null;
        return if (why) |w| .{ .failed = try a.dupe(u8, w) } else .working;
    }
};

/// The models passed over until a subtask came to its own, for the session that gives it.
pub fn passed(a: Allocator, rerouted: []const p.OrchestrationRerouted) Allocator.Error!json.Value {
    var out: json.Array = .empty;
    for (rerouted) |x| {
        var one: json.Value = json.empty_object;
        try json.put(a, &one, "from", try x.from.toJson(a));
        try json.put(a, &one, "reason", .{ .string = try limits.reasonOf(a, x.limit) });
        try out.append(a, one);
    }
    return .{ .array = out };
}

// ---- the marks on the sessions sent ---------------------------------------------------------------------------------

/// Marks those of subtasks among the sessions, as they are sent, and what each was passed over for.
pub fn withRerouted(d: *Daemon, a: Allocator, sessions: []p.SessionInfo) void {
    const o = state.of(d) orelse return;
    for (sessions) |*i| i.rerouted = o.reroutes.reroutedOf(a, i.session_id) catch null;
}

pub fn withSubtasks(d: *Daemon, a: Allocator, sessions: []p.SessionInfo) void {
    const o = state.of(d) orelse return;
    for (sessions) |*i| {
        const goes_on = collect.stateOfInfo(a, i.*) catch null != null;
        i.subtask = o.reroutes.mark(a, i.session_id) catch null;
        if (goes_on) if (i.subtask) |*s| {
            s.outcome = null;
        };
    }
}

/// `sessions` are about to be sent: has how the last turn ended looked for of each subtask that does not tell it though
/// its turn is over, and forgets that of those that go on.
pub fn seeSubtasks(d: *Daemon, a: Allocator, sessions: []const p.SessionInfo) void {
    const o = state.of(d) orelse return;
    for (sessions) |i| {
        const s = i.subtask orelse continue;
        if (s.replaced_by != null) continue;
        const goes_on = collect.stateOfInfo(a, i) catch continue != null;
        if (goes_on) {
            o.reroutes.keepOutcome(i.session_id, null);
        } else if (s.outcome == null and (o.reroutes.look(i.session_id) catch false)) {
            spawn(d, i.session_id, seeOutcome) catch o.reroutes.looked(i.session_id);
        }
    }
}

/// Runs `f(d, id)` as a task of the daemon's, with its own copy of `id`.
pub fn spawn(d: *Daemon, id: []const u8, comptime f: fn (*Daemon, Allocator, []const u8) anyerror!void) !void {
    const Task = struct {
        fn run(daemon: *Daemon, own: []const u8) Io.Cancelable!void {
            defer daemon.gpa.free(own);
            var arena: std.heap.ArenaAllocator = .init(daemon.gpa);
            defer arena.deinit();
            f(daemon, arena.allocator(), own) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                log("a task failed: {t}", .{e});
            };
        }
    };
    const own = try d.gpa.dupe(u8, id);
    errdefer d.gpa.free(own);
    try d.tasks.concurrent(d.io, Task.run, .{ d, own });
}

/// Looks for how the last turn of the session `id` ended until that is known or it goes on, and tells the screens.
fn seeOutcome(d: *Daemon, _: Allocator, id: []const u8) anyerror!void {
    const o = state.of(d).?;
    {
        defer o.reroutes.looked(id);
        try d.io.sleep(.fromMilliseconds(WRITTEN_AFTER_MS), .awake);
        while (true) {
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            const a = arena.allocator();
            const turn = o.reroutes.turn(id);
            const info = try state.infoOf(d, a, id) orelse break;
            if (try collect.stateOfInfo(a, info) != null or !std.mem.eql(u8, try o.reroutes.now(a, id), id)) break;
            const outcome: Outcome = switch (try collect.stateAtEnd(d, a, info)) {
                .working, .waiting => {
                    try d.io.sleep(.fromMilliseconds(collect.LOOK_EVERY_MS), .awake);
                    continue;
                },
                .done => .done,
                .cut, .failed => .failed,
            };
            if (o.reroutes.ended(id, turn, outcome)) break;
        }
    }
    // Also when it goes on: a turn that was over again before this let go of it has not been looked at.
    o.central().emitSessions();
}

// ---- going on in another session ------------------------------------------------------------------------------------

/// Whether Gasho has the session `id`, started by it.
pub fn isKnown(d: *Daemon, id: []const u8) bool {
    if (d.codex.sessions) |s| if (s.has(id)) return true;
    if (agents_daemon.has(d, id)) return true;
    const l = d.session.launched orelse return false;
    l.lock();
    defer l.unlock();
    return l.managed.has(id);
}

/// The session that went on with the subtask of `id`, or with its work, if one did. In `a`.
pub fn handedTo(d: *Daemon, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    const o = state.of(d) orelse return null;
    const rerouted = try o.reroutes.now(a, id);
    const now = if (!std.mem.eql(u8, rerouted, id)) rerouted else try o.handoffs.next(a, id) orelse return null;
    return if (isKnown(d, now)) now else null;
}

/// Keeps what the session `id` was given, and no longer what sessions that are gone were.
pub fn keepGiven(d: *Daemon, a: Allocator, id: []const u8, given: Given) Allocator.Error!void {
    const o = state.of(d).?;
    var gone: std.ArrayList([]const u8) = .empty;
    for (try o.reroutes.ids(a)) |x| if (!isKnown(d, x)) try gone.append(a, x);
    try o.reroutes.keep(gone.items, id, given);
}

/// The usage limit that the last turn of the session `id` stopped at, as far as its agent told it. `ended`: it ended
/// just now, and what tells it may not be written yet. In `a`.
pub fn limitHit(d: *Daemon, a: Allocator, id: []const u8, ended: bool) !?limits.Hit {
    // Codex's sessions tell it themselves.
    if (d.codex.sessions) |s| if (s.has(id)) return if (s.stoppedAtLimit(id)) .{} else null;
    if (agents_daemon.of(d, id)) |x| return x.stoppedAtLimit(id);
    const c = d.session.central.?;
    const looks: usize = if (ended) LOOKS else 1;
    for (0..looks) |_| {
        if (try said.claudeError(c, a, id)) |err| return limits.claudeHit(err);
        if (ended) try d.io.sleep(.fromMilliseconds(LOOK_STEP_MS), .awake);
    }
    return null;
}

/// A turn of the session `id` ended, maybe at a usage limit. Only what another session gave is given on.
pub fn subtaskStopped(d: *Daemon, id: []const u8) void {
    const o = state.of(d) orelse return;
    const Task = struct {
        fn run(daemon: *Daemon, own: []const u8, turn: u64) Io.Cancelable!void {
            defer daemon.gpa.free(own);
            stopped(daemon, own, turn) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                log("a task failed: {t}", .{e});
            };
        }
    };
    const turn = o.reroutes.turn(id);
    const own = d.gpa.dupe(u8, id) catch return;
    d.tasks.concurrent(d.io, Task.run, .{ d, own, turn }) catch |e| {
        log("a task failed: {t}", .{e});
        d.gpa.free(own);
    };
}

fn stopped(d: *Daemon, id: []const u8, turn: u64) !void {
    const o = state.of(d).?;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    if (try collect.subtaskOf(d, a, id) == null or !try o.reroutes.begin(id, turn)) return;
    const hit = try limitHit(d, a, id, true);
    try seeTo(d, a, id, turn, hit);
}

/// How the subtask of the session `id`, whose turn ended, goes: as far as a usage limit has to do with it.
pub fn afterLimit(d: *Daemon, a: Allocator, id: []const u8) !?State {
    const o = state.of(d).?;
    if (try o.reroutes.stateOf(a, id)) |s| return s;
    const turn = o.reroutes.turn(id);
    const hit = try limitHit(d, a, id, false) orelse return null;
    if (try o.reroutes.begin(id, turn)) {
        const Task = struct {
            fn run(daemon: *Daemon, own: []const u8, after_turn: u64, found: *Found) Io.Cancelable!void {
                defer daemon.gpa.free(own);
                defer found.destroy(daemon.gpa);
                var work: std.heap.ArenaAllocator = .init(daemon.gpa);
                defer work.deinit();
                seeTo(daemon, work.allocator(), own, after_turn, found.hit) catch |e| {
                    if (e == error.Canceled) return error.Canceled;
                    log("a task failed: {t}", .{e});
                };
            }
        };
        const found = try Found.create(d.gpa, hit);
        errdefer found.destroy(d.gpa);
        const own = try d.gpa.dupe(u8, id);
        errdefer d.gpa.free(own);
        try d.tasks.concurrent(d.io, Task.run, .{ d, own, turn, found });
    }
    return .working;
}

/// A hit with its texts, for a task of its own.
const Found = struct {
    hit: limits.Hit,
    arena: std.heap.ArenaAllocator,

    fn create(gpa: Allocator, hit: limits.Hit) Allocator.Error!*Found {
        const f = try gpa.create(Found);
        errdefer gpa.destroy(f);
        f.* = .{ .hit = hit, .arena = .init(gpa) };
        errdefer f.arena.deinit();
        if (hit.window) |w| f.hit.window = try w.dupe(f.arena.allocator());
        return f;
    }

    fn destroy(f: *Found, gpa: Allocator) void {
        f.arena.deinit();
        gpa.destroy(f);
    }
};

/// What a session that stopped after `turn` is looked at again by, before another one works in its place.
pub const Still = struct {
    id: []const u8,
    turn: u64,

    /// Whether the session still is as it stopped: no other turn started, nor will one with an input that waits for it.
    pub fn asItStopped(s: Still, d: *Daemon, a: Allocator) !bool {
        const o = state.of(d).?;
        const info = try state.infoOf(d, a, s.id) orelse return false;
        return o.reroutes.turn(s.id) == s.turn and (info.pending_inputs orelse 0) == 0;
    }

    /// Why it is not to be worked in its place.
    pub const WENT_ON = "元のセッションが作業を続けています。";
};

fn seeTo(d: *Daemon, a: Allocator, id: []const u8, turn: u64, hit: ?limits.Hit) !void {
    const o = state.of(d).?;
    var why: ?[]const u8 = null;
    if (hit) |h| {
        var text: Why = .{};
        giveOn(d, a, id, turn, h, &text) catch |e| switch (e) {
            error.Failed => {
                const still: Still = .{ .id = id, .turn = turn };
                if (try still.asItStopped(d, a)) {
                    why = text.text;
                } else log("the subtask {s} went on by itself after a usage limit: no other session goes on with it", .{id});
            },
            else => return e,
        };
    }
    if (why) |w| log("the subtask {s} stopped at a usage limit, and stays: {s}", .{ id, w });
    try o.reroutes.seenTo(id, turn, why);
}

/// Gives the subtask of the session `id`, which stopped at a usage limit after `turn`, to the next model of its role.
/// Else why not, in words for the session that gave it. Not once it has gone on by itself: both would change the same
/// worktree.
fn giveOn(d: *Daemon, a: Allocator, id: []const u8, turn: u64, hit: limits.Hit, why_not: *Why) !void {
    const GONE = "このサブタスクのセッションがなくなりました。";
    const o = state.of(d).?;
    const still: Still = .{ .id = id, .turn = turn };
    const info = try state.infoOf(d, a, id) orelse return why_not.fail(a, GONE, .{});
    const kept = try collect.subtaskOf(d, a, id) orelse return why_not.fail(a, GONE, .{});
    const at = info.last_activity_at orelse util.nowMs();
    const given_now = try o.reroutes.givenOf(a, id);
    const on: p.OrchestrationModel = if (given_now) |g| g.on else .{
        .agent = info.agent orelse .claude,
        .model = info.model orelse "",
    };
    const offer = try call.offerFor(d, a, on);
    const limit = try known.limitReached(d, a, offer, info.account, hit, at);
    const why = try limits.reasonOf(a, limit);
    const given = (if (given_now) |g| (if (g.task.byRole() != null) g else null) else null) orelse
        return why_not.fail(a, "{s}。モデルを指定して任せた作業なので、ほかのモデルには替えていません。", .{why});
    if (util.nowMs() -% at > LATE_MS) {
        return why_not.fail(a, "{s}。止まってから時間がたっているので、ほかのモデルには替えていません。", .{why});
    }
    const by = if (info.launched_by) |x| x.session_id else "";
    var said_why: Why = .{};
    var giver = delegate.giverOf(d, a, by, &said_why) catch |e| switch (e) {
        error.Failed => return why_not.fail(a, "{s}。{s}", .{ why, said_why.text }),
        else => return e,
    };
    // The session that gave it may have been let go further since.
    if (@backingInt(kept.access) < @backingInt(giver.access)) giver.access = kept.access;
    if (given.task.isolation == .worktree and giver.access == .read) {
        return why_not.fail(a, "{s}。任せたセッションが、ファイルを変えない設定になっているので、ほかのモデルには替えていません。", .{why});
    }
    giver.elsewhere = given.task.folder != null;
    if (giver.elsewhere and !giver.leavesItsFolder()) {
        return why_not.fail(a, "{s}。任せたセッションが、フォルダーの外を利用者の確認なしには触れない設定になっているので、ほかのモデルには替えていません。", .{why});
    }
    var tried: std.ArrayList(p.OrchestrationModel) = .empty;
    try tried.appendSlice(a, given.tried);
    var unstarted: []const u8 = "";
    while (true) {
        var none: Why = .{};
        const pick = delegate.pickNow(d, a, giver, given.task, given.cwd, &tried, &none) catch |e| switch (e) {
            error.Failed => return why_not.fail(a, "{s}。ほかのモデルにも替えられませんでした。{s}{s}", .{ why, none.text, unstarted }),
            else => return e,
        };
        if (!try still.asItStopped(d, a)) return why_not.fail(a, Still.WENT_ON, .{});
        const next_on = pick.offer.modelOf();
        try tried.append(a, next_on);
        var rerouted: std.ArrayList(p.OrchestrationRerouted) = .empty;
        try rerouted.appendSlice(a, given.rerouted);
        try rerouted.append(a, .{ .from = given.on, .limit = limit });
        for (pick.rerouted) |x| {
            const had = for (rerouted.items) |y| {
                if (call.sameModel(y.from, x.from)) break true;
            } else false;
            if (!had) try rerouted.append(a, x);
        }
        var before: std.ArrayList([]const u8) = .empty;
        try before.appendSlice(a, given.before);
        try before.append(a, id);
        var next = given;
        next.on = next_on;
        next.tried = tried.items;
        next.rerouted = rerouted.items;
        next.before = before.items;
        next.outcome = null;
        var failed: Why = .{};
        const new = delegate.startSubtaskIn(d, a, giver, next, pick, still, &failed) catch |e| switch (e) {
            error.Failed => {
                const called = try limits.called(a, next_on);
                log("the subtask {s} could not go on with {s}: {s}", .{ id, called, failed.text });
                unstarted = try std.fmt.allocPrint(a, "{s} {s} は起動できませんでした：{s}", .{ unstarted, called, failed.text });
                continue;
            },
            else => return e,
        };
        // The work of the session that gave it was handed on meanwhile.
        const now = try state.infoOf(d, a, id);
        if (now) |x| if (x.launched_by) |parent| if (!std.mem.eql(u8, parent.session_id, giver.at.session_id)) {
            try handoff.giveTo(d, a, &.{new.id}, parent.session_id);
        };
        log("the subtask {s} stopped at a usage limit; {s} goes on with it ({s})", .{ id, new.id, try limits.called(a, next_on) });
        o.central().emitSessions();
        return;
    }
}
