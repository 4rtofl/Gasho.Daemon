// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What gasho-daemon knows of the usage limits of the plans that the subtasks run on (daemon/orchestration/limits.rs;
//! 4rtofl/Gasho.Epic#1737): as usage.get last read them, for the screens or for a subtask, and those that a session
//! stopped at. A model whose limits cannot be read is used: nothing is known against it.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const p = @import("../proto/protocol.zig");
const accounts = @import("accounts.zig");
const accounts_area = @import("accounts_area.zig");
const agents_daemon = @import("../agents/daemon.zig");
const codex_daemon = @import("../codex/daemon.zig");
const limits = @import("orchestration_limits.zig");
const state = @import("orchestration_state.zig");
const tools = @import("orchestration_tools.zig");
const call = @import("orchestration_call.zig");

const Agent = accounts.Agent;
const Window = limits.Window;

/// How old what was read may be to go by it; as long, a plan is not asked for again, nor after it did not answer.
pub const FRESH_MS: i64 = 5 * 60_000;
/// How long a call waits for the limits it has read. What comes later is there for the next one.
const READ_WAIT_MS: i64 = 10_000;
/// How long the models of a limit that a session stopped at are not used when nothing tells when it is reset: shorter
/// than any window of the plans, and one more try costs one session that stops again.
pub const UNTOLD_MS: i64 = 60 * 60_000;

/// A plan: an agent's, and the account (its id) it is of.
pub const Plan = struct {
    agent: Agent,
    account: []const u8,

    pub fn eql(a: Plan, b: Plan) bool {
        return a.agent == b.agent and std.mem.eql(u8, a.account, b.account);
    }
};

const Read = struct {
    plan: Plan,
    asked_at: i64 = 0,
    at: i64 = 0,
    windows: []const Window = &.{},
    /// Of the plan's account and of the windows.
    plan_arena: std.heap.ArenaAllocator,
    arena: std.heap.ArenaAllocator,
};

/// A limit that a session stopped at.
const Reached = struct {
    plan: Plan,
    window: Window,
    /// Until when its models are not used (ms).
    until: i64,
    arena: std.heap.ArenaAllocator,
};

pub const Known = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    read: std.ArrayList(*Read) = .empty,
    reached: std.ArrayList(Reached) = .empty,

    pub fn deinit(k: *Known) void {
        for (k.read.items) |r| {
            r.arena.deinit();
            r.plan_arena.deinit();
            k.gpa.destroy(r);
        }
        k.read.deinit(k.gpa);
        for (k.reached.items) |*r| r.arena.deinit();
        k.reached.deinit(k.gpa);
    }

    fn lock(k: *Known) void {
        k.mutex.lockUncancelable(k.io);
    }

    fn unlock(k: *Known) void {
        k.mutex.unlock(k.io);
    }

    fn entry(k: *Known, plan: Plan) Allocator.Error!*Read {
        for (k.read.items) |r| if (r.plan.eql(plan)) return r;
        const r = try k.gpa.create(Read);
        errdefer k.gpa.destroy(r);
        r.* = .{ .plan = plan, .plan_arena = .init(k.gpa), .arena = .init(k.gpa) };
        errdefer r.plan_arena.deinit();
        r.plan.account = try r.plan_arena.allocator().dupe(u8, plan.account);
        try k.read.append(k.gpa, r);
        return r;
    }

    /// Takes in the limits of `plan`, read at `at`.
    pub fn told(k: *Known, plan: Plan, read: []const Window, at: i64) Allocator.Error!void {
        k.lock();
        defer k.unlock();
        const r = try k.entry(plan);
        _ = r.arena.reset(.free_all);
        r.windows = &.{};
        const own = try r.arena.allocator().alloc(Window, read.len);
        for (read, own) |w, *to| to.* = try w.dupe(r.arena.allocator());
        r.windows = own;
        r.asked_at = at;
        r.at = at;
    }

    /// A session stopped at the limit `window` of `plan`, at `at`.
    pub fn stoppedAt(k: *Known, plan: Plan, window: Window, at: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(k.gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        const own: Plan = .{ .agent = plan.agent, .account = try a.dupe(u8, plan.account) };
        const w = try window.dupe(a);
        k.lock();
        defer k.unlock();
        try k.reached.append(k.gpa, .{ .plan = own, .window = w, .until = window.resets_at orelse at +| UNTOLD_MS, .arena = arena });
    }

    /// The limit of `plan` that keeps its model `id`, shown as `name`, from being used now: one that a session stopped
    /// at or that was read as used up, or one used up to `from` percent. In `a`.
    pub fn on(k: *Known, a: Allocator, plan: Plan, id: []const u8, name: []const u8, from: i64, now: i64) Allocator.Error!?p.OrchestrationLimit {
        const agent: p.AgentKind = switch (plan.agent) {
            .claude => .claude,
            .codex => .codex,
            .antigravity => .antigravity,
        };
        const account = try a.dupe(u8, plan.account);
        k.lock();
        defer k.unlock();
        var i: usize = 0;
        while (i < k.reached.items.len) {
            if (k.reached.items[i].until > now) {
                i += 1;
                continue;
            }
            var gone = k.reached.orderedRemove(i);
            gone.arena.deinit();
        }
        var of_it: ?Reached = null;
        for (k.reached.items) |r| {
            if (!r.plan.eql(plan) or !r.window.models.have(id, name)) continue;
            // The last of equals, as max_by_key takes it.
            if (of_it) |b| if (r.until < b.until) continue;
            of_it = r;
        }
        if (of_it) |r| return (try r.window.dupe(a)).told(agent, account, .reached);
        for (k.read.items) |r| {
            if (!r.plan.eql(plan)) continue;
            if (now -% r.at >= FRESH_MS) return null;
            const w = limits.near(r.windows, id, name, @floatFromInt(from), now) orelse return null;
            return (try w.dupe(a)).told(agent, account, if (w.usedUp()) .reached else .near);
        }
        return null;
    }

    /// The plans among `plans` that were not asked for lately, each once: they are taken to be asked for now.
    pub fn due(k: *Known, a: Allocator, plans: []const Plan, now: i64) Allocator.Error![]const Plan {
        k.lock();
        defer k.unlock();
        var out: std.ArrayList(Plan) = .empty;
        for (plans) |plan| {
            const r = try k.entry(plan);
            if (now -% r.asked_at < FRESH_MS) continue;
            r.asked_at = now;
            try out.append(a, plan);
        }
        return out.items;
    }

    pub fn windows(k: *Known, a: Allocator, plan: Plan) Allocator.Error![]const Window {
        k.lock();
        defer k.unlock();
        for (k.read.items) |r| {
            if (!r.plan.eql(plan)) continue;
            const out = try a.alloc(Window, r.windows.len);
            for (r.windows, out) |w, *to| to.* = try w.dupe(a);
            return out;
        }
        return &.{};
    }
};

/// usage.get read the limits of Claude Code's account `account`.
pub fn claudeUsageRead(d: *Daemon, account: []const u8, usage: p.PlanUsage) !void {
    const o = state.of(d) orelse return;
    var arena: std.heap.ArenaAllocator = .init(o.gpa);
    defer arena.deinit();
    try o.limits.told(.{ .agent = .claude, .account = account }, try limits.windowsOfClaude(arena.allocator(), usage), util.nowMs());
}

/// usage.get read the limits of Codex's account `account`.
pub fn codexUsageRead(d: *Daemon, account: []const u8, read_limits: p.CodexLimits) !void {
    const o = state.of(d) orelse return;
    var arena: std.heap.ArenaAllocator = .init(o.gpa);
    defer arena.deinit();
    try o.limits.told(.{ .agent = .codex, .account = account }, try limits.windowsOfCodex(arena.allocator(), read_limits), util.nowMs());
}

/// usage.get read the limits of Antigravity's account `account`.
pub fn antigravityUsageRead(d: *Daemon, account: []const u8, usage: p.AntigravityUsage) !void {
    const o = state.of(d) orelse return;
    var arena: std.heap.ArenaAllocator = .init(o.gpa);
    defer arena.deinit();
    try o.limits.told(.{ .agent = .antigravity, .account = account }, try limits.windowsOfAntigravity(arena.allocator(), usage), util.nowMs());
}

/// The id of the account that `agent` runs with unless another is asked for.
pub fn defaultAccount(d: *Daemon, a: Allocator, agent: Agent) Allocator.Error![]const u8 {
    if (accounts_area.of(d)) |x| return x.defaultId(a, agent);
    return accounts.HOME;
}

/// The plan that `offer` runs on; none for an API connection and for Qwen Code, which have none to read.
pub fn planOf(d: *Daemon, a: Allocator, offer: call.Offer) Allocator.Error!?Plan {
    if (offer.account != null) return null;
    const agent = Agent.of(offer.agent) orelse return null;
    return .{ .agent = agent, .account = try defaultAccount(d, a, agent) };
}

/// The usage limit that keeps `offer` from being used now, with models spared from `from` percent on.
pub fn limitOn(d: *Daemon, a: Allocator, offer: call.Offer, from: i64) Allocator.Error!?p.OrchestrationLimit {
    const o = state.of(d) orelse return null;
    const plan = try planOf(d, a, offer) orelse return null;
    return o.limits.on(a, plan, offer.model, offer.name, from, util.nowMs());
}

/// Reads the limits of the plans that `tasks` may run on, but for those read lately.
pub fn readLimitsFor(d: *Daemon, a: Allocator, tasks: []const tools.Task) !void {
    const o = state.of(d).?;
    const guide = try state.guide(d, a);
    const offered = try call.offered(d, a);
    var plans: std.ArrayList(Plan) = .empty;
    for (offered) |offer| {
        const meant = for (tasks) |t| {
            if (t.agent) |x| if (x != offer.agent) continue;
            if (t.byRole()) |name| {
                const role = guide.role(name) orelse continue;
                for (role.candidates) |c| {
                    if (offer.is(c)) break;
                } else continue;
                break true;
            }
            if (t.model) |m| if (std.mem.eql(u8, m, offer.model)) break true;
        } else false;
        if (!meant) continue;
        if (try planOf(d, a, offer)) |plan| try plans.append(a, plan);
    }
    try readPlans(d, try o.limits.due(a, plans.items, util.nowMs()));
}

/// Of one call of readPlans: those that wait and the reads hold it.
const Reading = struct {
    gpa: Allocator,
    left: std.atomic.Value(usize),
    refs: std.atomic.Value(usize),
    done: Io.Event = .unset,

    fn release(r: *Reading) void {
        if (r.refs.fetchSub(1, .acq_rel) == 1) r.gpa.destroy(r);
    }
};

pub fn readPlans(d: *Daemon, plans: []const Plan) !void {
    if (plans.len == 0) return;
    const o = state.of(d).?;
    const r = try o.gpa.create(Reading);
    r.* = .{ .gpa = o.gpa, .left = .init(plans.len), .refs = .init(plans.len + 1) };
    defer r.release();
    for (plans) |plan| {
        const account = try o.gpa.dupe(u8, plan.account);
        // Of its own: it goes on when it is no longer waited for.
        d.tasks.concurrent(d.io, readPlan, .{ d, plan.agent, account, r }) catch |e| {
            log("a task failed: {t}", .{e});
            o.gpa.free(account);
            if (r.left.fetchSub(1, .acq_rel) == 1) r.done.set(o.io);
            r.release();
        };
    }
    r.done.waitTimeout(o.io, .{ .duration = .{ .raw = .fromMilliseconds(READ_WAIT_MS), .clock = .awake } }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.Timeout => {},
    };
}

fn readPlan(d: *Daemon, agent: Agent, account: []const u8, r: *Reading) Io.Cancelable!void {
    const gpa = r.gpa;
    defer {
        gpa.free(account);
        if (r.left.fetchSub(1, .acq_rel) == 1) r.done.set(d.io);
        r.release();
    }
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    var why: Why = .{};
    readUsage(d, arena.allocator(), agent, account, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => {
            const text = if (e == error.Failed) why.text else @errorName(e);
            log("could not read the usage limits of {s}'s account {s}; its models are used: {s}", .{ agent.name(), account, text });
        },
    };
}

/// usage_of, and what it read taken in.
fn readUsage(d: *Daemon, a: Allocator, agent: Agent, account: []const u8, why: *Why) !void {
    if (agent == .codex) {
        const read_limits = try codex_daemon.usageLimits(d, a, account, why);
        return codexUsageRead(d, account, read_limits);
    }
    if (agent == .antigravity) {
        const saved = if (accounts_area.of(d)) |y| y.has(.antigravity, account) else std.mem.eql(u8, account, accounts.HOME);
        if (!saved) return why.fail(a, "このアカウントは保存されていません。", .{});
        return antigravityUsageRead(d, account, try agents_daemon.usageLimits(d, a, account));
    }
    const c = d.session.central.?;
    const x = accounts_area.of(d);
    const saved = if (x) |y| y.has(.claude, account) else std.mem.eql(u8, account, accounts.HOME);
    if (!saved) return why.fail(a, "このアカウントは保存されていません。", .{});
    if (x) |y| if (y.isApi(account)) return why.fail(a, "API 接続には、プランの使用量がありません。", .{});
    const env = if (x) |y| try y.env(a, .claude, account) else try c.defaultClaudeEnv(a);
    const usage = try c.plan_usage.read(a, account, env, why);
    try claudeUsageRead(d, account, usage);
}

/// A session on `offer` stopped at a usage limit at `at`, of which its agent said `hit`: its models are not used until
/// it is reset. `account`: the one the session ran with. In `a`.
pub fn limitReached(d: *Daemon, a: Allocator, offer: call.Offer, account: ?[]const u8, hit: limits.Hit, at: i64) !p.OrchestrationLimit {
    const o = state.of(d).?;
    const plan: ?Plan = if (Agent.of(offer.agent)) |agent|
        .{ .agent = agent, .account = if (account) |x| try a.dupe(u8, x) else try defaultAccount(d, a, agent) }
    else
        null;
    var read: []const Window = &.{};
    if (plan) |x| {
        // What was read before it stopped may not have it as used up.
        try readPlans(d, &.{x});
        read = try o.limits.windows(a, x);
    }
    const window = try hit.windowIn(a, read, offer.agent, offer.model, offer.name);
    const limit = window.told(offer.agent, if (plan) |x| x.account else "", .reached);
    if (plan) |x| try o.limits.stoppedAt(x, window, at);
    return limit;
}
