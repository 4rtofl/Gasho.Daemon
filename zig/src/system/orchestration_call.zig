// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What gasho-daemon does with the orchestration tools of a session (daemon/orchestration.rs; 4rtofl/Gasho.Epic#1735).
//! `gasho-daemon mcp` passes each call over the control socket (op orchestration.call), naming its session by the key it
//! was started with (screen_tools.zig keeps the keys). Any program of the person's can call the socket, and a session's
//! agent can read its own key: so what a call may do is decided here, by the session the key names, and never by what
//! the call says.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const p = @import("../proto/protocol.zig");
const model_catalog = @import("../session/model_catalog.zig");
const accounts = @import("accounts.zig");
const accounts_area = @import("accounts_area.zig");
const codex_daemon = @import("../codex/daemon.zig");
const agents_daemon = @import("../agents/daemon.zig");
const profiles = @import("orchestration_profiles.zig");
const tools = @import("orchestration_tools.zig");
const limits = @import("orchestration_limits.zig");
const state = @import("orchestration_state.zig");
const known = @import("orchestration_known.zig");
const delegate = @import("orchestration_delegate.zig");
const collect = @import("orchestration_collect.zig");

const AgentKind = p.AgentKind;

/// How long a call waits for the agents to say which models they offer: a part of what the shortest call may take
/// (SHORT_WAIT_SECONDS).
const MODELS_WAIT_MS: i64 = 30_000;

/// A model a subtask can be started on now.
pub const Offer = struct {
    agent: AgentKind,
    model: []const u8,
    name: []const u8,
    /// Lowest first; none for a model without effort levels.
    efforts: []const []const u8 = &.{},
    /// What to ask for when no level is: Claude Code would take the one the person saved for their own sessions. None
    /// for one not known, and for the other agents, whose subtasks start at their models' own.
    default_effort: ?[]const u8 = null,
    /// An API connection of Claude Code's: the account that runs it, and no other model.
    account: ?[]const u8 = null,

    pub fn is(o: Offer, c: p.OrchestrationCandidate) bool {
        return o.agent == c.agent and sameText(o.account, c.account) and std.mem.eql(u8, o.model, c.model);
    }

    /// As the settings and the screens name it.
    pub fn modelOf(o: Offer) p.OrchestrationModel {
        return .{ .agent = o.agent, .account = o.account, .model = o.model };
    }

    pub fn eql(x: Offer, y: Offer) bool {
        if (x.efforts.len != y.efforts.len) return false;
        for (x.efforts, y.efforts) |i, j| if (!std.mem.eql(u8, i, j)) return false;
        return x.agent == y.agent and std.mem.eql(u8, x.model, y.model) and std.mem.eql(u8, x.name, y.name) and
            sameText(x.default_effort, y.default_effort) and sameText(x.account, y.account);
    }
};

pub fn sameText(x: ?[]const u8, y: ?[]const u8) bool {
    const a = x orelse return y == null;
    const b = y orelse return false;
    return std.mem.eql(u8, a, b);
}

pub fn sameModel(x: p.OrchestrationModel, y: p.OrchestrationModel) bool {
    return x.agent == y.agent and sameText(x.account, y.account) and std.mem.eql(u8, x.model, y.model);
}

/// The usage limit that keeps a model from being used now, if one does.
pub const LimitOn = struct {
    ctx: ?*const anyopaque = null,
    at: *const fn (ctx: ?*const anyopaque, a: Allocator, o: Offer) Allocator.Error!?p.OrchestrationLimit,

    pub fn of(l: LimitOn, a: Allocator, o: Offer) Allocator.Error!?p.OrchestrationLimit {
        return l.at(l.ctx, a, o);
    }

    pub const free: LimitOn = .{ .at = none };

    fn none(_: ?*const anyopaque, _: Allocator, _: Offer) Allocator.Error!?p.OrchestrationLimit {
        return null;
    }
};

/// The limits known by a daemon, with models spared from `from` percent on.
pub const Spared = struct {
    d: *Daemon,
    from: i64,

    pub fn limitOn(s: *const Spared) LimitOn {
        return .{ .ctx = s, .at = at };
    }

    fn at(ctx: ?*const anyopaque, a: Allocator, o: Offer) Allocator.Error!?p.OrchestrationLimit {
        const s: *const Spared = @ptrCast(@alignCast(ctx.?));
        return known.limitOn(s.d, a, o, s.from);
    }
};

pub const Candidate = struct { offer: Offer, limit: ?p.OrchestrationLimit };

/// The models to give work of `role` to among those `offered`, the best first, each with the usage limit that keeps it
/// from being used now, if one does (`limit_on`).
pub fn candidates(a: Allocator, role: *const profiles.Role, list_offered: []const Offer, limit_on: LimitOn) Allocator.Error![]const Candidate {
    var out: std.ArrayList(Candidate) = .empty;
    for (role.candidates) |c| {
        for (list_offered) |o| {
            if (!o.is(c)) continue;
            try out.append(a, .{ .offer = o, .limit = try limit_on.of(a, o) });
            break;
        }
    }
    return out.items;
}

/// The effort level that `role` has for `offer` alone, if any: it goes before the role's.
pub fn ownEffort(role: *const profiles.Role, offer: Offer) ?p.OrchestrationEffort {
    for (role.candidates) |c| if (offer.is(c)) return c.effort;
    return null;
}

fn named(a: Allocator, o: Offer) Allocator.Error!json.Value {
    var m: json.Value = json.empty_object;
    try json.put(a, &m, "agent", .{ .string = @tagName(o.agent) });
    try json.put(a, &m, "model", .{ .string = o.model });
    if (o.account) |x| try json.put(a, &m, "account", .{ .string = x });
    return m;
}

fn strings(a: Allocator, list: []const []const u8) Allocator.Error!json.Value {
    var out: json.Array = .empty;
    for (list) |x| try out.append(a, .{ .string = x });
    return .{ .array = out };
}

/// orchestration_roster's answer.
pub fn roster(a: Allocator, guide: *const profiles.Guide, list_offered: []const Offer, limit_on: LimitOn) Allocator.Error!json.Value {
    const of_roles = try a.alloc([]const Candidate, guide.roles.len);
    for (guide.roles, of_roles) |*r, *to| to.* = try candidates(a, r, list_offered, limit_on);
    var models: json.Array = .empty;
    for (list_offered) |o| {
        var m = try named(a, o);
        try json.put(a, &m, "name", .{ .string = o.name });
        try json.put(a, &m, "efforts", try strings(a, o.efforts));
        if (guide.profile(o.agent, o.account, o.model)) |x| {
            try json.put(a, &m, "tags", try strings(a, x.tags));
            try json.put(a, &m, "note", .{ .string = x.note });
        }
        var good_at: std.ArrayList([]const u8) = .empty;
        for (guide.roles, of_roles) |r, list| {
            for (list) |c| {
                if (c.offer.eql(o)) {
                    try good_at.append(a, r.name);
                    break;
                }
            }
        }
        try json.put(a, &m, "roles", try strings(a, good_at.items));
        try models.append(a, m);
    }
    var roles: json.Array = .empty;
    for (guide.roles, of_roles) |*r, list| {
        var out: json.Array = .empty;
        for (list) |c| {
            var one = try named(a, c.offer);
            if (ownEffort(r, c.offer)) |e| try json.put(a, &one, "effort", .{ .string = @tagName(e) });
            if (c.limit) |x| try json.put(a, &one, "limit", .{ .string = try limits.reasonOf(a, x) });
            try out.append(a, one);
        }
        var role: json.Value = json.empty_object;
        try json.put(a, &role, "role", .{ .string = r.name });
        try json.put(a, &role, "effort", .{ .string = @tagName(r.effort) });
        try json.put(a, &role, "candidates", .{ .array = out });
        if (r.recommended) |x| try json.put(a, &role, "recommended", try x.toJson(a));
        try roles.append(a, role);
    }
    var answer: json.Value = json.empty_object;
    try json.put(a, &answer, "roles", .{ .array = roles });
    try json.put(a, &answer, "models", .{ .array = models });
    try json.put(a, &answer, "maxTasks", .{ .int = tools.MAX_TASKS });
    return answer;
}

/// `answer` with the agents whose models could not be read (readUnknownModels), if any.
pub fn withUnread(a: Allocator, answer: json.Value, unread: []const json.Value) Allocator.Error!json.Value {
    var out = answer;
    if (unread.len > 0) {
        var list: json.Array = .empty;
        try list.appendSlice(a, unread);
        try json.put(a, &out, "unread", .{ .array = list });
    }
    return out;
}

/// Whether the orchestration tools that the session `id` has answer, or the person has switched them off; none for one
/// without them.
pub fn orchestration(d: *Daemon, id: []const u8) ?bool {
    if (d.session.launched) |l| {
        l.lock();
        defer l.unlock();
        if (l.managed.find(id)) |m| return if (m.orchestration) !m.switched.off else null;
    }
    // The other agents' sessions are their areas'.
    if (d.codex.sessions) |s| if (s.orchestration(id)) |on| return on;
    if (agents_daemon.of(d, id)) |x| return x.orchestration(id);
    return null;
}

/// A call of an orchestration tool from `gasho-daemon mcp`: the answer to tools/call, as `{ok: true, result}`.
pub fn orchestrationCall(d: *Daemon, a: Allocator, req: json.Value) !json.Value {
    const key = util.strOf(req.get("key")) orelse "";
    var me: ?[]const u8 = null;
    if (d.session.launched) |l| if (l.screens) |s| {
        me = try s.sessionOfKey(a, key);
    };
    const on: ?bool = if (me) |id| orchestration(d, id) else null;
    var why: Why = .{};
    var text: []const u8 = undefined;
    var is_error = false;
    if (answered(d, a, req, if (on != null) me else null, on, &why)) |v| {
        text = try json.stringifyAlloc(a, v);
    } else |e| switch (e) {
        error.Failed => {
            text = why.text;
            is_error = true;
        },
        else => return e,
    }
    const result = try json.from(a, .{ .content = .{.{ .type = @as([]const u8, "text"), .text = text }}, .isError = is_error });
    return json.from(a, .{ .ok = true, .result = result });
}

fn answered(d: *Daemon, a: Allocator, req: json.Value, me_found: ?[]const u8, on: ?bool, why: *Why) !json.Value {
    if (on == false) return why.fail(a, "{s}", .{tools.OFF});
    const me = me_found orelse return why.fail(a, "Gasho が、このセッションを見分けられないか、このセッションはオーケストレーションを使う設定で始まっていません。", .{});
    const tool = util.strOf(req.get("tool")) orelse "";
    const given = req.get("arguments") orelse json.empty_object;
    if (std.mem.eql(u8, tool, tools.ROSTER)) {
        const unread = try readUnknownModels(d, a);
        const guide = try state.guide(d, a);
        const spared: Spared = .{ .d = d, .from = guide.limits.worker };
        return withUnread(a, try roster(a, &guide, try offered(d, a), spared.limitOn()), unread);
    }
    var bad: Why = .{};
    if (std.mem.eql(u8, tool, tools.DELEGATE)) {
        const q = tools.Delegate.read(a, given, &bad) catch |e| switch (e) {
            error.Failed => return why.fail(a, "引数を読めませんでした：{s}", .{bad.text}),
            else => return e,
        };
        return delegate.delegate(d, a, me, q, why);
    }
    if (std.mem.eql(u8, tool, tools.COLLECT)) {
        const q = tools.Collect.read(a, given, &bad) catch |e| switch (e) {
            error.Failed => return why.fail(a, "引数を読めませんでした：{s}", .{bad.text}),
            else => return e,
        };
        return collect.collect(d, a, me, q, why);
    }
    return why.fail(a, "この版の gasho-daemon には、{s} がありません。", .{tool});
}

const Agents = struct { claude: bool, subscription: ?[]const u8, codex: bool, antigravity: bool, qwen: bool };

/// Which agents are found and logged in here.
fn agentsAvailable(d: *Daemon, a: Allocator) Allocator.Error!Agents {
    var out: Agents = .{ .claude = false, .subscription = null, .codex = false, .antigravity = false, .qwen = false };
    {
        d.mutex.lockUncancelable(d.io);
        defer d.mutex.unlock(d.io);
        if (d.claude) |c| if (d.can_launch) {
            out.claude = c.status == .available;
            out.subscription = if (c.subscription_type) |x| try a.dupe(u8, x) else null;
        };
        if (d.codex_info) |c| out.codex = c.status == .available;
    }
    d.agents.mutex.lockUncancelable(d.io);
    defer d.agents.mutex.unlock(d.io);
    if (d.agents.antigravity_info) |x| out.antigravity = x.status == .available;
    if (d.agents.qwen_info) |x| out.qwen = x.status == .available;
    return out;
}

const Reading = state.Detached(?[]const u8);

/// Asks the agents available here for the models they offer when those are not known yet: most say them only once a
/// session of theirs runs, and none may have. Gives those that did not say them, each with why (`unread` of the
/// answers): none of their models is among `offered`.
pub fn readUnknownModels(d: *Daemon, a: Allocator) ![]const json.Value {
    const available = try agentsAvailable(d, a);
    const agents = [_]struct { kind: p.AgentKind, ask: bool }{
        .{ .kind = .claude, .ask = available.claude },
        .{ .kind = .codex, .ask = available.codex },
        .{ .kind = .antigravity, .ask = available.antigravity },
        .{ .kind = .qwen, .ask = available.qwen },
    };
    // Each of its own: what is read after the call is answered is there for the next one.
    var readings: [agents.len]?*Reading = @splat(null);
    defer for (readings) |x| if (x) |r| r.release();
    for (agents, &readings) |agent, *reading| {
        if (!agent.ask) continue;
        const r = try Reading.create(d.gpa, d.io);
        reading.* = r;
        d.tasks.concurrent(d.io, readModelsOf, .{ d, agent.kind, r }) catch |e| {
            r.finish(null);
            return e;
        };
    }
    const until = state.deadline(d.io, MODELS_WAIT_MS);
    var unread: std.ArrayList(json.Value) = .empty;
    for (agents, readings) |agent, reading| {
        const r = reading orelse continue;
        const why: []const u8 = if (try r.wait(until)) |done|
            try a.dupe(u8, done orelse continue)
        else
            try std.fmt.allocPrint(a, "{d} 秒待っても、モデルの一覧を答えませんでした。", .{@divTrunc(MODELS_WAIT_MS, 1000)});
        log("could not read the models of {s} {s}", .{ @tagName(agent.kind), why });
        var one: json.Value = json.empty_object;
        try json.put(a, &one, "agent", .{ .string = @tagName(agent.kind) });
        try json.put(a, &one, "reason", .{ .string = why });
        try unread.append(a, one);
    }
    return unread.items;
}

const NO_MODELS = "モデルの一覧を答えませんでした。";

fn readModelsOf(d: *Daemon, agent: p.AgentKind, reading: *Reading) Io.Cancelable!void {
    const a = reading.arena.allocator();
    const why: ?[]const u8 = whyNoModels(d, a, agent) catch |e| {
        reading.finish(@errorName(e));
        return if (e == error.Canceled) error.Canceled;
    };
    reading.finish(why);
}

/// Why the models of `agent`, which is available here, are not known; none when they are. In `a`.
fn whyNoModels(d: *Daemon, a: Allocator, agent: p.AgentKind) !?[]const u8 {
    var why: Why = .{};
    switch (agent) {
        .claude => {
            if (accounts_area.of(d)) |x| {
                const id = try x.defaultId(a, .claude);
                if (try x.catalog(a, id) == null and try x.refreshCatalogs(util.nowMs())) {
                    d.emitCapabilities();
                    if (d.session.central) |c| c.emitSessions();
                }
            }
            // Those of the /model picker do too.
            for (try offered(d, a)) |o| if (o.agent == .claude) return null;
            return NO_MODELS;
        },
        .codex => {
            codex_daemon.readModels(d, a, &why) catch |e| switch (e) {
                error.Failed => return why.text,
                else => |other| return other,
            };
            return if (try codex_daemon.models(d, a) == null) NO_MODELS else null;
        },
        else => {
            const sessions = (if (agent == .qwen) d.agents.qwen else d.agents.antigravity) orelse return null;
            if (sessions.models(a) == null) {
                // In a folder of gasho-daemon's own, so that the conversation opened for it is not one of a folder the
                // person works in.
                const folder = try std.fs.path.join(a, &.{ d.cfg.state_dir, accounts.CATALOG_DIR });
                model_catalog.makeFolder(a, d.io, folder, &why) catch |e| switch (e) {
                    error.Failed => return why.text,
                    else => |other| return other,
                };
                sessions.readModels(folder, null, a, &why) catch |e| switch (e) {
                    error.Failed => return why.text,
                    else => |other| return other,
                };
            }
            return if (sessions.models(a) == null) NO_MODELS else null;
        },
    }
}

/// `on` as it is offered, also by the name that Claude Code's sessions say their model as ("Opus 5.5"); when it is not
/// offered, as far as it is known. In `a`.
pub fn offerFor(d: *Daemon, a: Allocator, on: p.OrchestrationModel) Allocator.Error!Offer {
    for (try offered(d, a)) |o| {
        if (o.agent == on.agent and sameText(o.account, on.account) and (std.mem.eql(u8, o.model, on.model) or std.mem.eql(u8, o.name, on.model))) return o;
    }
    const model = try a.dupe(u8, on.model);
    return .{ .agent = on.agent, .name = model, .model = model, .account = if (on.account) |x| try a.dupe(u8, x) else null };
}

/// The models a subtask can be started on now: those that the agents found and logged in here list, with their default
/// accounts, and the API connections of Claude Code's. In `a`.
pub fn offered(d: *Daemon, a: Allocator) Allocator.Error![]const Offer {
    const available = try agentsAvailable(d, a);
    var out: std.ArrayList(Offer) = .empty;
    const claude = claude: {
        d.mutex.lockUncancelable(d.io);
        defer d.mutex.unlock(d.io);
        break :claude d.claude != null and d.can_launch;
    };
    if (!claude) {
        try offerOthers(d, a, available, &out);
        return out.items;
    }
    const x = accounts_area.of(d);
    if (available.claude) {
        const catalog: ?[]const p.CatalogModel = if (x) |y| try y.catalog(a, try y.defaultId(a, .claude)) else null;
        if (catalog) |models| {
            for (models) |m| {
                var efforts: std.ArrayList([]const u8) = .empty;
                for (m.effort_levels orelse &.{}) |e| if (e != .unrecognized) try efforts.append(a, @tagName(e));
                const own: ?p.EffortLevel = if (m.resolved_model) |id| model_catalog.defaultEffort(id) else null;
                // It stands for another of them.
                if (std.mem.eql(u8, m.value, "default")) continue;
                try out.append(a, .{
                    .agent = .claude,
                    .model = m.value,
                    .name = m.display_name,
                    .efforts = efforts.items,
                    .default_effort = if (own) |e| @tagName(e) else null,
                });
            }
        } else {
            // Not read yet: the /model picker's, which take any effort level (Claude Code sets one they have).
            d.mutex.lockUncancelable(d.io);
            defer d.mutex.unlock(d.io);
            const pro = if (available.subscription) |s| std.mem.eql(u8, s, "pro") else false;
            for (if (d.models) |m| m.options else &.{}) |m| {
                if (pro and std.mem.eql(u8, m.id, "fable")) continue;
                if (std.mem.eql(u8, m.id, "default")) continue;
                try out.append(a, .{
                    .agent = .claude,
                    .model = try a.dupe(u8, m.id),
                    .name = try a.dupe(u8, m.name),
                    .efforts = &tools.EFFORTS,
                });
            }
        }
    }
    const machine_accounts = if (x) |y| (try y.machine(a, true, false, false)).claude else null;
    if (machine_accounts) |list| for (list.accounts) |account| {
        const api = account.api orelse continue;
        try out.append(a, .{ .agent = .claude, .model = api.model, .name = api.name, .account = account.id });
    };
    try offerOthers(d, a, available, &out);
    return out.items;
}

/// The models that Codex, Antigravity and Qwen Code offer, once known.
fn offerOthers(d: *Daemon, a: Allocator, available: Agents, out: *std.ArrayList(Offer)) Allocator.Error!void {
    const each = [_]struct { kind: p.AgentKind, models: ?[]const p.AgentModel }{
        .{ .kind = .codex, .models = if (available.codex) try codex_daemon.models(d, a) else null },
        .{ .kind = .antigravity, .models = if (available.antigravity) (if (d.agents.antigravity) |s| s.models(a) else null) else null },
        .{ .kind = .qwen, .models = if (available.qwen) (if (d.agents.qwen) |s| s.models(a) else null) else null },
    };
    for (each) |agent| for (agent.models orelse continue) |m| {
        try out.append(a, .{ .agent = agent.kind, .model = m.id, .name = m.name, .efforts = m.efforts });
    };
}
