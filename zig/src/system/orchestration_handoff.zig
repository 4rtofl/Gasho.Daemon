// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A session with the orchestration tools that is near a usage limit, or stopped at one (daemon/orchestration/
//! handoff.rs; 4rtofl/Gasho.Daemon#512): the person is asked whether another model is to go on with its work
//! (SessionInfo.handoff), and only their answer (session.handoff) starts a new session. What is asked, what was answered
//! and what the work was for are kept in a file.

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
const launch = @import("../session/launch.zig");
const input = @import("../session/input.zig");
const managed = @import("../session/managed.zig");
const stopping = @import("../session/stopping.zig");
const accounts = @import("accounts.zig");
const accounts_area = @import("accounts_area.zig");
const own = @import("orchestration.zig");
const profiles = @import("orchestration_profiles.zig");
const limits = @import("orchestration_limits.zig");
const story = @import("orchestration_story.zig");
const state = @import("orchestration_state.zig");
const known = @import("orchestration_known.zig");
const call = @import("orchestration_call.zig");
const collect = @import("orchestration_collect.zig");
const delegate = @import("orchestration_delegate.zig");
const reroute = @import("orchestration_reroute.zig");

const Agent = accounts.Agent;
const Offer = call.Offer;
const Plan = known.Plan;

const FILE = "handoffs.json";
/// The roles whose candidates can take the work on, after the model that the person starts such sessions with.
const ROLES = [_][]const u8{ "設計", "実装" };
/// How much of what was said last is read, in messages.
const SAID: usize = 12;

const HANDING = "このセッションは、いま引き継いでいます。";
const OVER = "この引き継ぎの確認は、もう終わっています。";

/// What the person is asked, or was.
pub const Asked = struct {
    handoff: p.SessionHandoff,
    /// Until when (ms): its limit is reset then.
    until: i64,

    fn isOf(a: Asked, limit: p.OrchestrationLimit) bool {
        const x = a.handoff.limit;
        return x.agent == limit.agent and call.sameText(x.account, limit.account) and
            x.window.minutes == limit.window.minutes and call.sameText(x.window.name, limit.window.name);
    }
};

fn Map(comptime V: type) type {
    return std.array_hash_map.String(V);
}

/// By the session's id.
pub const Kept = struct {
    asked: Map(Asked) = .empty,
    answered: Map([]const Asked) = .empty,
    /// What the work was for, of the sessions that went on with another's: their first message is Gasho's.
    goals: Map([]const u8) = .empty,
    /// The session that went on with the work of each.
    next: Map([]const u8) = .empty,

    /// Whether the person answered for the session `id` under `limit` already: they are asked once for each window until
    /// it is reset, and once more when a session that was near it stops at it.
    pub fn isAnswered(k: *const Kept, id: []const u8, limit: p.OrchestrationLimit, now: i64) bool {
        for (k.answered.get(id) orelse &.{}) |x| {
            const reached = x.handoff.limit.kind == .reached;
            if (x.until > now and x.isOf(limit) and (reached or limit.kind == .near)) return true;
        }
        return false;
    }

    /// What is asked of the session `id` is answered.
    pub fn answer(k: *Kept, a: Allocator, id: []const u8, now: i64) Allocator.Error!void {
        const kv = k.asked.fetchOrderedRemove(id) orelse return;
        var all: std.ArrayList(Asked) = .empty;
        for (k.answered.get(id) orelse &.{}) |x| if (x.until > now) try all.append(a, x);
        try all.append(a, kv.value);
        try k.answered.put(a, kv.key, all.items);
    }

    fn askedToJson(a: Allocator, x: Asked) Allocator.Error!json.Value {
        var out: json.Value = json.empty_object;
        try json.put(a, &out, "handoff", try x.handoff.toJson(a));
        try json.put(a, &out, "until", .{ .int = x.until });
        return out;
    }

    fn askedFrom(a: Allocator, v: json.Value) error{ Invalid, OutOfMemory }!Asked {
        const Wire = struct { handoff: p.SessionHandoff, until: i64 };
        const w = codec.fromJson(Wire, a, v) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return error.Invalid,
        };
        // One with a value this version does not know is not read: it could not be written again either, as
        // `toJson` writes it.
        _ = codec.toJson(a, w.handoff) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Unrecognized => return error.Invalid,
        };
        return .{ .handoff = w.handoff, .until = w.until };
    }

    pub fn toJson(k: *const Kept, a: Allocator) Allocator.Error!json.Value {
        var asked: json.Value = json.empty_object;
        for (k.asked.keys(), k.asked.values()) |id, x| try json.put(a, &asked, id, try askedToJson(a, x));
        var done_with: json.Value = json.empty_object;
        for (k.answered.keys(), k.answered.values()) |id, list| {
            var out: json.Array = .empty;
            for (list) |x| try out.append(a, try askedToJson(a, x));
            try json.put(a, &done_with, id, .{ .array = out });
        }
        var goals: json.Value = json.empty_object;
        for (k.goals.keys(), k.goals.values()) |id, x| try json.put(a, &goals, id, .{ .string = x });
        var next: json.Value = json.empty_object;
        for (k.next.keys(), k.next.values()) |id, x| try json.put(a, &next, id, .{ .string = x });
        var out: json.Value = json.empty_object;
        try json.put(a, &out, "asked", asked);
        try json.put(a, &out, "answered", done_with);
        try json.put(a, &out, "goals", goals);
        try json.put(a, &out, "next", next);
        return out;
    }

    /// The strings of the result point into `v`; a part that is not there is empty.
    pub fn fromJson(a: Allocator, v: json.Value) error{ Invalid, OutOfMemory }!Kept {
        if (v != .object) return error.Invalid;
        var k: Kept = .{};
        if (v.get("asked")) |m| {
            if (m != .object) return error.Invalid;
            for (m.object.keys(), m.object.values()) |id, x| try k.asked.put(a, id, try askedFrom(a, x));
        }
        if (v.get("answered")) |m| {
            if (m != .object) return error.Invalid;
            for (m.object.keys(), m.object.values()) |id, x| {
                if (x != .array) return error.Invalid;
                const list = try a.alloc(Asked, x.array.items.len);
                for (x.array.items, list) |item, *to| to.* = try askedFrom(a, item);
                try k.answered.put(a, id, list);
            }
        }
        inline for (.{ "goals", "next" }) |name| {
            if (v.get(name)) |m| {
                if (m != .object) return error.Invalid;
                for (m.object.keys(), m.object.values()) |id, x| {
                    if (x != .string) return error.Invalid;
                    try @field(k, name).put(a, id, x.string);
                }
            }
        }
        return k;
    }
};

/// A copy of `kept` in `a`.
fn copyKept(a: Allocator, kept: *const Kept) Allocator.Error!Kept {
    const v = try state.copy(a, try kept.toJson(a));
    return Kept.fromJson(a, v) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Invalid => unreachable,
    };
}

pub const Handoffs = struct {
    gpa: Allocator,
    io: Io,
    file: []const u8,
    mutex: Io.Mutex = .init,
    /// In `arena` (under `mutex`).
    kept: Kept = .{},
    arena: std.heap.ArenaAllocator,
    /// The sessions whose answer is being seen to (owned).
    going: Map(void) = .empty,
    /// The session whose work each new one is being sent, by the new one's id (owned).
    sending: Map([]const u8) = .empty,

    pub fn init(gpa: Allocator, io: Io, state_dir: []const u8) !Handoffs {
        var h: Handoffs = .{ .gpa = gpa, .io = io, .file = try std.fs.path.join(gpa, &.{ state_dir, FILE }), .arena = .init(gpa) };
        errdefer h.deinit();
        const a = h.arena.allocator();
        const text = fs.readFile(a, io, h.file) catch return h;
        h.kept = read(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Invalid, error.Syntax => kept: {
                log("could not read {s}; it is asked again {s}", .{ h.file, try state.whyNot(a, text, e) });
                break :kept .{};
            },
        };
        return h;
    }

    fn read(a: Allocator, text: []const u8) !Kept {
        return Kept.fromJson(a, try json.parse(a, text));
    }

    pub fn deinit(h: *Handoffs) void {
        for (h.going.keys()) |k| h.gpa.free(k);
        h.going.deinit(h.gpa);
        for (h.sending.keys(), h.sending.values()) |k, v| {
            h.gpa.free(k);
            h.gpa.free(v);
        }
        h.sending.deinit(h.gpa);
        h.arena.deinit();
        h.gpa.free(h.file);
    }

    fn lock(h: *Handoffs) void {
        h.mutex.lockUncancelable(h.io);
    }

    fn unlock(h: *Handoffs) void {
        h.mutex.unlock(h.io);
    }

    /// `how.run(a, kept)` changes a copy of what is kept, which takes its place, and tells whether to save it.
    fn change(h: *Handoffs, how: anytype) Allocator.Error!bool {
        h.lock();
        defer h.unlock();
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        var kept = try copyKept(a, &h.kept);
        const changed = try how.run(a, &kept);
        // What `how` put in may point outside.
        kept = try copyKept(a, &kept);
        h.arena.deinit();
        h.arena = arena;
        h.kept = kept;
        // `a` is of the local `arena`, which has been moved: not to be used from here on.
        if (changed) h.save() catch |e| {
            var said_in: std.heap.ArenaAllocator = .init(h.gpa);
            defer said_in.deinit();
            log("could not save {s} {s}", .{ h.file, osError(said_in.allocator(), e) catch "" });
        };
        return changed;
    }

    fn save(h: *Handoffs) !void {
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        try fs.replacePrivate(h.io, a, h.file, try json.stringifyAlloc(a, try h.kept.toJson(a)));
    }

    /// The session that went on with the work of `id`, if one did. In `a`.
    pub fn next(h: *Handoffs, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        h.lock();
        defer h.unlock();
        return if (h.kept.next.get(id)) |x| try a.dupe(u8, x) else null;
    }

    pub fn goal(h: *Handoffs, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        h.lock();
        defer h.unlock();
        return if (h.kept.goals.get(id)) |x| try a.dupe(u8, x) else null;
    }

    /// The session whose work the session `id` is being sent, if it is: its subtasks are both's until that is done.
    pub fn sendingOf(h: *Handoffs, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        h.lock();
        defer h.unlock();
        return if (h.sending.get(id)) |x| try a.dupe(u8, x) else null;
    }

    fn send(h: *Handoffs, to: []const u8, from: []const u8) Allocator.Error!void {
        h.lock();
        defer h.unlock();
        const key = try h.gpa.dupe(u8, to);
        errdefer h.gpa.free(key);
        const value = try h.gpa.dupe(u8, from);
        errdefer h.gpa.free(value);
        try h.sending.put(h.gpa, key, value);
    }

    fn sent(h: *Handoffs, to: []const u8) void {
        h.lock();
        defer h.unlock();
        const kv = h.sending.fetchOrderedRemove(to) orelse return;
        h.gpa.free(kv.key);
        h.gpa.free(kv.value);
    }

    /// Whether the answer for `id` is to be seen to now: no other is. Until `done`.
    fn begin(h: *Handoffs, id: []const u8) Allocator.Error!bool {
        h.lock();
        defer h.unlock();
        if (h.going.contains(id)) return false;
        const key = try h.gpa.dupe(u8, id);
        errdefer h.gpa.free(key);
        try h.going.put(h.gpa, key, {});
        return true;
    }

    fn done(h: *Handoffs, id: []const u8) void {
        h.lock();
        defer h.unlock();
        const kv = h.going.fetchOrderedRemove(id) orelse return;
        h.gpa.free(kv.key);
    }

    /// What is asked of the session `id` now. In `a`.
    pub fn asked(h: *Handoffs, a: Allocator, id: []const u8, now: i64) Allocator.Error!?p.SessionHandoff {
        h.lock();
        defer h.unlock();
        const x = h.kept.asked.get(id) orelse return null;
        if (x.until <= now) return null;
        return try state.clone(p.SessionHandoff, a, x.handoff);
    }

    pub fn isAnswered(h: *Handoffs, id: []const u8, limit: p.OrchestrationLimit, now: i64) bool {
        h.lock();
        defer h.unlock();
        return h.kept.isAnswered(id, limit, now);
    }

    pub const About = struct { limit: p.OrchestrationLimit, candidates: []const p.OrchestrationModel };

    /// Asks the person about the session `id` under a limit, with the models that can go on, unless they answered that;
    /// none: it is under none. Whether that is another thing than before.
    pub fn ask(h: *Handoffs, id: []const u8, about: ?About, now: i64) Allocator.Error!bool {
        const Ask = struct {
            io: Io,
            id: []const u8,
            about: ?About,
            now: i64,

            fn run(x: @This(), a: Allocator, k: *Kept) Allocator.Error!bool {
                const before: ?Asked = if (k.asked.fetchOrderedRemove(x.id)) |kv| kv.value else null;
                var after: ?Asked = null;
                if (x.about) |n| if (!k.isAnswered(x.id, n.limit, x.now)) {
                    const same = if (before) |b| b.until > x.now and b.isOf(n.limit) and b.handoff.limit.kind == n.limit.kind else false;
                    after = .{
                        .until = n.limit.resets_at orelse x.now +| known.UNTOLD_MS,
                        .handoff = .{
                            .id = if (same) before.?.handoff.id else try std.fmt.allocPrint(a, "handoff-{s}", .{try managed.randomHex(a, x.io, 8)}),
                            .limit = n.limit,
                            .candidates = n.candidates,
                        },
                    };
                };
                const old: []const u8 = if (before) |b| try json.stringifyAlloc(a, try b.handoff.toJson(a)) else "";
                const new: []const u8 = if (after) |b| try json.stringifyAlloc(a, try b.handoff.toJson(a)) else "";
                if (after) |b| try k.asked.put(a, x.id, b);
                return !std.mem.eql(u8, old, new);
            }
        };
        return h.change(Ask{ .io = h.io, .id = id, .about = about, .now = now });
    }

    pub fn answer(h: *Handoffs, id: []const u8, now: i64) Allocator.Error!void {
        const Answer = struct {
            id: []const u8,
            now: i64,

            fn run(x: @This(), a: Allocator, k: *Kept) Allocator.Error!bool {
                try k.answer(a, x.id, x.now);
                return true;
            }
        };
        _ = try h.change(Answer{ .id = id, .now = now });
    }

    /// The work of `from` went on in `to`, whose work is for `what`.
    pub fn handed(h: *Handoffs, from: []const u8, to: []const u8, what: ?[]const u8, now: i64) Allocator.Error!void {
        const Handed = struct {
            from: []const u8,
            to: []const u8,
            what: ?[]const u8,
            now: i64,

            fn run(x: @This(), a: Allocator, k: *Kept) Allocator.Error!bool {
                try k.answer(a, x.from, x.now);
                if (x.what) |g| try k.goals.put(a, x.to, g);
                try k.next.put(a, x.from, x.to);
                return true;
            }
        };
        _ = try h.change(Handed{ .from = from, .to = to, .what = what, .now = now });
    }

    /// The ids of the sessions that something is kept of. In `a`.
    pub fn ids(h: *Handoffs, a: Allocator) Allocator.Error![]const []const u8 {
        h.lock();
        defer h.unlock();
        var out: std.ArrayList([]const u8) = .empty;
        inline for (.{ "asked", "answered", "goals", "next" }) |name| {
            for (@field(h.kept, name).keys()) |k| try out.append(a, try a.dupe(u8, k));
        }
        return out.items;
    }

    pub fn forget(h: *Handoffs, gone: []const []const u8) Allocator.Error!void {
        if (gone.len == 0) return;
        const Forget = struct {
            gone: []const []const u8,

            fn run(x: @This(), _: Allocator, k: *Kept) Allocator.Error!bool {
                for (x.gone) |id| {
                    _ = k.asked.orderedRemove(id);
                    _ = k.answered.orderedRemove(id);
                    _ = k.goals.orderedRemove(id);
                    _ = k.next.orderedRemove(id);
                }
                return true;
            }
        };
        _ = try h.change(Forget{ .gone = gone });
    }
};

/// What the person is asked about the sessions, as they are sent.
pub fn withHandoff(d: *Daemon, a: Allocator, sessions: []p.SessionInfo) void {
    const o = state.of(d) orelse return;
    const now = util.nowMs();
    for (sessions) |*i| i.handoff = o.handoffs.asked(a, i.session_id, now) catch null;
}

/// A turn of the session `id` ended: `failed`, maybe at a usage limit. The person is asked about one with the
/// orchestration tools once it is under a limit, and no longer once it is not.
pub fn commanderEnded(d: *Daemon, id: []const u8, failed: bool) void {
    if (state.of(d) == null) return;
    if (call.orchestration(d, id) != true) return;
    const spawned = if (failed) reroute.spawn(d, id, afterFailed) else reroute.spawn(d, id, afterDone);
    spawned catch |e| log("a task failed: {t}", .{e});
}

fn afterFailed(d: *Daemon, a: Allocator, id: []const u8) anyerror!void {
    try askAbout(d, a, id, true);
}

fn afterDone(d: *Daemon, a: Allocator, id: []const u8) anyerror!void {
    try askAbout(d, a, id, false);
}

fn askAbout(d: *Daemon, a: Allocator, id: []const u8, failed: bool) !void {
    const o = state.of(d).?;
    const about = try handoffNow(d, a, id, failed);
    try forgetGone(d, a);
    if (try o.handoffs.ask(id, about, util.nowMs())) o.central().emitSessions();
}

/// Lets go of what is kept of the sessions that are gone.
fn forgetGone(d: *Daemon, a: Allocator) !void {
    const o = state.of(d).?;
    var gone: std.ArrayList([]const u8) = .empty;
    for (try o.handoffs.ids(a)) |id| if (!reroute.isKnown(d, id)) try gone.append(a, id);
    try o.handoffs.forget(gone.items);
}

const On = struct { offer: Offer, plan: Plan };

/// The model that the session of `info` runs on, and the plan it is of; none for an API connection, which has none.
fn onPlan(d: *Daemon, a: Allocator, info: p.SessionInfo) !?On {
    const kind = info.agent orelse .claude;
    const agent = Agent.of(kind) orelse return null;
    const account = info.account orelse try known.defaultAccount(d, a, agent);
    if (agent == .claude) if (accounts_area.of(d)) |x| if (x.isApi(account)) return null;
    const on = try call.offerFor(d, a, .{ .agent = kind, .model = info.model orelse "" });
    return .{ .offer = on, .plan = .{ .agent = agent, .account = account } };
}

/// The limit that the session `id` is under now that its turn ended, and the models that can go on with its work.
fn handoffNow(d: *Daemon, a: Allocator, id: []const u8, failed: bool) !?Handoffs.About {
    const o = state.of(d).?;
    const hit = if (failed) try reroute.limitHit(d, a, id, true) else null;
    const info = try state.infoOf(d, a, id) orelse return null;
    const on = try onPlan(d, a, info) orelse return null;
    const limit = if (hit) |h|
        try known.limitReached(d, a, on.offer, on.plan.account, h, util.nowMs())
    else limit: {
        try known.readPlans(d, try o.limits.due(a, &.{on.plan}, util.nowMs()));
        const guide = try state.guide(d, a);
        break :limit try o.limits.on(a, on.plan, on.offer.model, on.offer.name, guide.limits.commander, util.nowMs()) orelse return null;
    };
    if (o.handoffs.isAnswered(id, limit, util.nowMs())) return null;
    var why: Why = .{};
    const giver = delegate.giverOf(d, a, id, &why) catch |e| switch (e) {
        error.Failed => return null,
        else => return e,
    };
    const next = try successors(d, a, giver, on.offer, on.plan);
    return .{ .limit = limit, .candidates = try modelsOf(a, next) };
}

fn modelsOf(a: Allocator, offers: []const Offer) Allocator.Error![]const p.OrchestrationModel {
    const out = try a.alloc(p.OrchestrationModel, offers.len);
    for (offers, out) |x, *to| to.* = x.modelOf();
    return out;
}

/// The model that the person starts the sessions with the orchestration tools with, among those `offered`. None when
/// they chose an account that is not on this machine: the settings are the same for every working server, and the usual
/// account is not the one they chose.
fn startedWith(d: *Daemon, a: Allocator, guide: *const profiles.Guide, offered: []const Offer) !?Offer {
    const c = guide.commander orelse return null;
    const x = accounts_area.of(d);
    const is_api = if (c.account) |account| (if (x) |y| y.isApi(account) else false) else false;
    if (c.account) |account| if (Agent.of(c.agent)) |agent| {
        const here = if (x) |y| y.has(agent, account) else std.mem.eql(u8, account, accounts.HOME);
        if (!here and !(agent == .claude and is_api)) return null;
    };
    const api: ?[]const u8 = if (is_api) c.account else null;
    const default: ?[]const u8 = if (c.model) |m| m else try defaultModel(d, a, c.agent);
    var first: ?Offer = null;
    for (offered) |o| {
        if (o.agent != c.agent or !call.sameText(o.account, api)) continue;
        if (default) |m| if (std.mem.eql(u8, m, o.model)) return o;
        if (first == null) first = o;
    }
    return if (c.model != null) null else first;
}

/// The model the person chose in Gasho for the sessions of `agent` (launch.rs default_model): Claude Code's own, and
/// of the others that of agent.defaults.
fn defaultModel(d: *Daemon, a: Allocator, agent: p.AgentKind) Allocator.Error!?[]const u8 {
    const l = d.session.launched orelse return null;
    l.lock();
    defer l.unlock();
    const model: ?[]const u8 = if (agent == .claude)
        l.launch_defaults.model
    else found: {
        const of_agent = switch (agent) {
            .codex => l.agent_defaults.codex,
            .qwen => l.agent_defaults.qwen,
            else => l.agent_defaults.antigravity,
        };
        break :found if (of_agent) |x| x.model else null;
    };
    return if (model) |m| try a.dupe(u8, m) else null;
}

/// The models that can go on with the work of `before`, which runs on `on` of `plan`, the best first: those that are
/// offered, spared by no usage limit, and would go no further than it without asking the person.
fn successors(d: *Daemon, a: Allocator, before: delegate.Giver, on: Offer, plan: Plan) ![]const Offer {
    const o = state.of(d).?;
    _ = try call.readUnknownModels(d, a);
    const guide = try state.guide(d, a);
    const offered = try call.offered(d, a);
    var all: std.ArrayList(Offer) = .empty;
    var meant: std.ArrayList(Offer) = .empty;
    if (try startedWith(d, a, &guide, offered)) |x| try meant.append(a, x);
    for (ROLES) |name| {
        const role = guide.role(name) orelse continue;
        for (try call.candidates(a, role, offered, .free)) |c| try meant.append(a, c.offer);
    }
    for (meant.items) |x| {
        const same = x.eql(on) and (if (try known.planOf(d, a, x)) |mine| mine.eql(plan) else false);
        const listed = for (all.items) |y| {
            if (y.eql(x)) break true;
        } else false;
        // Qwen Code is given no tool that gasho-daemon answers.
        if (x.agent != .qwen and !same and !listed) try all.append(a, x);
    }
    var plans: std.ArrayList(Plan) = .empty;
    for (all.items) |x| if (try known.planOf(d, a, x)) |mine| try plans.append(a, mine);
    try known.readPlans(d, try o.limits.due(a, plans.items, util.nowMs()));
    var next: std.ArrayList(Offer) = .empty;
    for (all.items) |x| {
        const further = before.keeps(.worktree, x.agent, null).confined() and
            try delegate.goesFurther(d, a, x.agent, before.at.cwd) != null;
        if (!further and try known.limitOn(d, a, x, guide.limits.commander) == null) try next.append(a, x);
    }
    return next.items;
}

/// session.handoff: the person's answer `to` to what they are asked (`asked`) about the session `id`. In `a`.
pub fn answerHandoff(d: *Daemon, a: Allocator, id: []const u8, asked: []const u8, to: ?p.OrchestrationModel) !p.CommandResult {
    const o = state.of(d).?;
    if (!try o.handoffs.begin(id)) return .{ .ok = false, .@"error" = HANDING };
    defer o.handoffs.done(id);
    var why: Why = .{};
    return answerAsked(d, a, id, asked, to, &why) catch |e| switch (e) {
        error.Canceled => error.Canceled,
        else => {
            const text = if (e == error.Failed) why.text else @errorName(e);
            log("the work of {s} was not handed on: {s}", .{ id, text });
            return .{ .ok = false, .@"error" = text };
        },
    };
}

fn answerAsked(d: *Daemon, a: Allocator, id: []const u8, asked: []const u8, to: ?p.OrchestrationModel, why: *Why) !p.CommandResult {
    const o = state.of(d).?;
    const h = try o.handoffs.asked(a, id, util.nowMs()) orelse return why.fail(a, OVER, .{});
    if (!std.mem.eql(u8, h.id, asked)) return why.fail(a, OVER, .{});
    const on = to orelse {
        try o.handoffs.answer(id, util.nowMs());
        o.central().emitSessions();
        return .{ .ok = true };
    };
    return handOn(d, a, id, h, on, why);
}

/// Hands the work of the session `id` on to a new one on `to`. Nothing of `id` changes before the new one has started,
/// which has its first message only once `id` has stopped: both would work in the same folder.
fn handOn(d: *Daemon, a: Allocator, id: []const u8, asked: p.SessionHandoff, to: p.OrchestrationModel, why: *Why) !p.CommandResult {
    const GONE = "引き継ぐセッションが見つかりません。";
    const o = state.of(d).?;
    const l = o.launched();
    const c = o.central();
    const info = try state.infoOf(d, a, id) orelse return why.fail(a, GONE, .{});
    const on = try onPlan(d, a, info) orelse return why.fail(a, GONE, .{});
    const before = try delegate.giverOf(d, a, id, why);
    const next = try successors(d, a, before, on.offer, on.plan);
    const offer = for (next) |x| {
        if (call.sameModel(x.modelOf(), to)) break x;
    } else {
        // What is shown was so when it was asked.
        if (try o.handoffs.ask(id, .{ .limit = asked.limit, .candidates = try modelsOf(a, next) }, util.nowMs())) c.emitSessions();
        return why.fail(a, "{s} には、いまは引き継げません。利用枠が残りわずかになったか、使えなくなっています。ほかの候補を選んでください。", .{try limits.called(a, to)});
    };
    const name: []const u8 = name: {
        if (info.name) |n| if (n.len > 0) break :name n;
        const base = std.fs.path.basename(info.cwd);
        break :name if (std.mem.eql(u8, base, "..") or std.mem.eql(u8, base, ".")) "" else base;
    };
    const goal = try o.handoffs.goal(a, id) orelse try said.saidFirst(c, a, id);
    const said_last: []const @import("../plugins/messages.zig").Message = said_last: {
        var read_why: Why = .{};
        break :said_last said.saidIn(c, a, id, SAID, &read_why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => {
                log("the work of {s} is handed on without what was said last: {s}", .{ id, read_why.text });
                break :said_last &.{};
            },
        };
    };
    const work: story.Story = .{
        .name = name,
        .limit = asked.limit,
        .goal = goal,
        .steps = try said.stepsIn(c, a, id),
        .subtasks = try toldSubtasks(d, a, before.at.session_id),
        .said = said_last,
    };
    const kept = try l.record(a, id);
    var options = startOptionsOf(d, id, kept);
    options.orchestration = true;
    var sub = before.keeps(.worktree, offer.agent, null);
    sub.commander = true;
    options.subtask = sub;
    const started = try launch.launch(l, a, .{
        .cwd = before.at.cwd,
        .name = try managed.handoffName(a, name),
        // Claude Code trusts the folder of a session of its own already.
        .trust = before.agent == .claude,
        .agent = offer.agent,
        // An API connection runs its own.
        .model = if (offer.account == null) offer.model else null,
        .account = offer.account,
        .options = options,
    });
    const new = (if (started.ok) started.session_id else null) orelse
        return why.fail(a, "{s}", .{started.@"error" orelse "起動できませんでした。"});
    const left: ?[]const u8 = switch (try stopping.stopHandedOn(l, a, id)) {
        .stopped => |x| x,
        .still => |text| {
            _ = try launch.remove(l, a, new);
            return why.fail(a, "前のセッションを止められなかったので、引き継いでいません。{s}", .{text});
        },
    };
    // It may ask for the subtasks before it is known that it was sent this. Their records change only once it was, as
    // some start, end and go on in other sessions meanwhile: changed before, not all would be found to change back.
    const from = before.at.session_id;
    try o.handoffs.send(new, from);
    const sent = sent: {
        defer o.handoffs.sent(new);
        const request = try std.fmt.allocPrint(a, "handoff-{s}", .{try managed.randomHex(a, d.io, 8)});
        const sent = try input.inputFrom(l, a, request, new, try work.told(a), .{}, &.{}, .automation);
        if (sent.ok) try giveAllTo(d, a, from, new);
        break :sent sent;
    };
    if (!sent.ok) {
        _ = try launch.remove(l, a, new);
        return why.fail(a, "引き継ぎの文を送れなかったので、引き継いでいません。前のセッションの作業は止めてあります：{s}", .{sent.@"error" orelse ""});
    }
    try o.handoffs.handed(id, new, goal, util.nowMs());
    log("{s} goes on with the work of {s} ({s})", .{ new, id, try limits.called(a, to) });
    c.emitSessions();
    var warnings: std.ArrayList([]const u8) = .empty;
    if (started.warning) |w| try warnings.append(a, w);
    if (left) |w| try warnings.append(a, w);
    return .{
        .ok = true,
        .session_id = new,
        .warning = if (warnings.items.len > 0) try std.mem.join(a, " ", warnings.items) else null,
    };
}

/// What the start of the session `id` asked for besides the orchestration tools and what a subtask is kept to (launch.rs
/// start_options_of): one that goes on with its work starts with the same.
fn startOptionsOf(d: *Daemon, id: []const u8, kept: ?managed.ManagedSession) managed.StartOptions {
    var out: managed.StartOptions = .{};
    if (kept) |m| out = .{ .no_screen = m.no_screen, .tables = m.tables, .g2rusl = m.g2rusl };
    if (d.codex.sessions) |s| {
        out.no_screen = out.no_screen or s.hasNoScreen(id);
        out.tables = out.tables or s.hasTables(id);
        out.g2rusl = out.g2rusl or s.hasG2rusl(id);
    }
    out.no_screen = out.no_screen or agents_daemon.hasNoScreen(d, id);
    out.tables = out.tables or agents_daemon.hasTables(d, id);
    out.g2rusl = out.g2rusl or agents_daemon.hasG2rusl(d, id);
    return out;
}

/// The subtasks that the session `me` gave, as the one that goes on with its work is told of them.
fn toldSubtasks(d: *Daemon, a: Allocator, me: []const u8) ![]const story.Given {
    const CUT = "途中で中断している（作業は終わっていない）。利用者が止めた場合もあるので、やり直す前に、利用者に確かめてください";
    const REFUSED = "利用者が許可（または質問への答え）を断り、そのあとの返答がないまま止まっている（作業は終わっていない）。やり直す前に、利用者に確かめてください";
    const o = state.of(d).?;
    var all: std.ArrayList(story.Given) = .empty;
    for (try collect.subtasksOf(d, a, me)) |f| {
        const i = f.info;
        const given = try o.reroutes.givenOf(a, i.session_id);
        const now = try collect.stateOfInfo(a, i) orelse try o.reroutes.stateOf(a, i.session_id);
        const how: []const u8 = how: {
            if (now) |s| switch (s) {
                .working => break :how "作業中",
                .waiting => |x| break :how try std.fmt.allocPrint(a, "利用者の答えを待っている（{s}）", .{x}),
                .failed => |x| break :how try std.fmt.allocPrint(a, "止まっている（{s}）", .{x}),
                .done, .cut => {},
            } else if (try collect.wasRefused(d, a, i.session_id)) break :how REFUSED;
            if (try said.wasTurnCut(o.central(), a, i.session_id)) break :how CUT;
            if (try said.turnError(o.central(), a, i.session_id)) |err| {
                break :how try std.fmt.allocPrint(a, "エラーで止まっている（作業は終わっていない。エラー：{s}）", .{try util.clip(a, err, collect.MAX_ERROR)});
            }
            break :how "返答を終えている";
        };
        const on: p.OrchestrationModel = if (given) |g| g.on else .{ .agent = i.agent orelse .claude, .model = i.model orelse "" };
        try all.append(a, .{
            .id = i.session_id,
            .name = i.name orelse "",
            .on = try limits.called(a, on),
            .state = how,
            .branch = if (given) |g| g.branch else null,
        });
    }
    return all.items;
}

/// Makes `to` the session that gave all the subtasks of `from`, those still being started too.
fn giveAllTo(d: *Daemon, a: Allocator, from: []const u8, to: []const u8) !void {
    const o = state.of(d).?;
    try o.subtasks.handOn(from, to);
    // Again for one that started meanwhile. One that starts later is given to it by what starts it.
    for (0..2) |_| {
        var ids: std.ArrayList([]const u8) = .empty;
        for (try collect.givenBy(d, a, from)) |f| try ids.append(a, f.info.session_id);
        if (ids.items.len > 0) try giveTo(d, a, ids.items, to);
    }
}

/// Makes `to` the session that gave the subtasks `ids` (SessionInfo.launchedBy), and keeps that.
pub fn giveTo(d: *Daemon, a: Allocator, ids: []const []const u8, to: []const u8) !void {
    const l = d.session.launched orelse return;
    const parent = try launch.parentAt(l, a, to) orelse return;
    const any = any: {
        l.lock();
        defer l.unlock();
        var any = false;
        for (ids) |id| {
            const m = l.managed.getPtr(id) orelse continue;
            const into = l.managed.allocatorOf(id).?;
            m.launched_by = .{
                .session_id = try into.dupe(u8, parent.session_id),
                .cwd = try into.dupe(u8, parent.cwd),
            };
            any = true;
        }
        break :any any;
    };
    if (any) l.save();
    if (d.codex.sessions) |s| try s.setParent(ids, parent);
    for (agents_daemon.all(d)) |s| if (s) |x| try x.setParent(ids, parent);
}
