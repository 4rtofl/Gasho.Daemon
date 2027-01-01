// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What gasho-daemon gives the components of plugins of plugin API 2 (daemon/wasm_parts.rs, and the starting and
//! removing of daemon/plugin_work.rs): its sessions and worktrees as the screens see them, the folders it offers, and
//! the screens' commands (sessions.launch, …), run as the screens run them: a command.result of one goes back to the
//! component (Hub.ask).

const std = @import("std");
const accounts_area = @import("../../system/accounts_area.zig");
const accounts = @import("../../system/accounts.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;
const log = @import("../../base/log.zig").log;
const clone = @import("../../base/clone.zig").clone;
const protocol = @import("../../proto/protocol.zig");
const hubs = @import("../../core/hub.zig");
const Daemon = @import("../../core/daemon.zig").Daemon;
const said = @import("../../session/said.zig");
const codex_daemon = @import("../../codex/daemon.zig");
const agents = @import("../../agents/daemon.zig");
const session_run = @import("../../session/session_run.zig");
const ask_copy = @import("../../session/ask_copy.zig");
const launch = @import("../../session/launch.zig");
const model_catalog = @import("../../session/model_catalog.zig");
const repo_remove = @import("../../repo/remove.zig");
const values = @import("../wasm/values.zig");
const wp = @import("wasm_plugins.zig");
const imports = @import("imports.zig");
const ask_mod = @import("ask.zig");
const glue = @import("glue.zig");
const plugin_runs = @import("plugin_runs.zig");
const plugins_mod = @import("plugins.zig");

/// How long a command run for a component may take.
const COMMAND_WAIT: Io.Duration = .fromSeconds(10 * 60);
const NO_ANSWER = "gasho-daemon が答えませんでした。";
pub const NOT_ON = "この working server では、wasm のプラグインを動かせません（GASHO_PLUGINS=none）。";

/// The requestIds of the commands run for the components.
var asked_commands: std.atomic.Value(u64) = .init(0);

pub const Host = struct {
    d: *Daemon,
    /// The copies of sessions that are asked (sessions.ask-copy). Null until `init`.
    copies: ?*ask_copy.AskCopies = null,
    /// The launches and removals that go on when a component stops waiting for them.
    jobs: Io.Group = .init,

    pub fn init(d: *Daemon) !Host {
        return .{ .d = d, .copies = try ask_copy.AskCopies.create(d.gpa, d.io, d.cfg.plugin_data_dir) };
    }

    pub fn deinit(h: *Host) void {
        h.jobs.cancel(h.d.io);
        if (h.copies) |c| c.destroy();
        h.copies = null;
    }

    pub fn partHost(h: *Host) wp.PartHost {
        return .{ .ctx = h, .vtable = &part_vtable };
    }

    /// The way to run the agent of a session, for daemon.js (plugin_runs.rs).
    pub fn runOf(h: *Host) plugin_runs.RunOf {
        return .{ .ctx = h, .get = runSpec };
    }

    /// What the daemon part of plugin API 1 asks about a session.
    pub fn sessionsOf(h: *Host) plugins_mod.Sessions {
        return .{ .ctx = h, .get = pluginSession };
    }

    /// Removes what a gasho-daemon that ended in the middle of asking a copy left.
    pub fn sweep(h: *Host) Io.Cancelable!void {
        var arena: std.heap.ArenaAllocator = .init(h.d.gpa);
        defer arena.deinit();
        const c = h.copies orelse return;
        c.sweep(h.askHost(arena.allocator()) catch return) catch |e| log("could not remove what the copies of sessions left: {t}", .{e});
    }

    fn runHost(h: *Host) session_run.Host {
        const cfg = &h.d.cfg;
        return .{ .ctx = h, .claude_bin = cfg.claude_bin, .codex_bin = cfg.codex_bin, .agy_bin = cfg.agy_bin, .vtable = &run_vtable };
    }

    fn askHost(h: *Host, _: Allocator) !ask_copy.Host {
        return .{ .run = h.runHost(), .ctx = h, .vtable = &ask_vtable, .claude_dir = h.d.cfg.claude_dir, .agy_home = h.d.cfg.agy_home };
    }

    /// The sessions Gasho shows, as it shows them now (plugin_sessions).
    fn infos(h: *Host, arena: Allocator) ![]const protocol.SessionInfo {
        const c = h.d.session.central orelse return &.{};
        var list: std.ArrayList(protocol.SessionInfo) = .empty;
        {
            c.mutex.lockUncancelable(c.io);
            defer c.mutex.unlock(c.io);
            for (c.tracked.values()) |t| try list.append(arena, try clone(arena, t.info));
        }
        return c.viewOf(arena, list.items);
    }
};

fn of(ctx: *anyopaque) *Host {
    return @ptrCast(@alignCast(ctx));
}

const part_vtable: wp.PartHost.VTable = .{
    .sessions = sessionsNow,
    .activity = activity,
    .worktrees = worktrees,
    .folders = folders,
    .program = program,
    .command = command,
    .launch = launchSession,
    .remove_unused = removeUnused,
    .messages = messagesOf,
    .can_ask_copy = canAskCopy,
    .ask_copy = askCopy,
};

fn sessionsNow(ctx: *anyopaque, arena: Allocator) anyerror![]const values.Session {
    const h = of(ctx);
    const all = try h.infos(arena);
    const out = try arena.alloc(values.Session, all.len);
    for (all, out) |i, *o| o.* = try glue.sessionOf(arena, h.d.cfg.machine_id, try protocol.toJson(arena, i));
    return out;
}

fn activity(ctx: *anyopaque, arena: Allocator, id: []const u8) anyerror!wp.Activity {
    for (try of(ctx).infos(arena)) |i| {
        if (!std.mem.eql(u8, i.session_id, id)) continue;
        if (i.status != .busy and i.status != .waiting) break;
        const at: ?u64 = if (i.work) |w| std.math.cast(u64, w.started_at) else null;
        return .{ .turn_started_at = at };
    }
    return .{};
}

fn repoOf(g: ?protocol.GitHubRepo) ?values.Repo {
    const x = g orelse return null;
    return .{ .owner = x.owner, .name = x.name };
}

fn registeredNow(d: *Daemon, arena: Allocator) ![]const protocol.RegisteredRepo {
    const s = d.repo.service orelse return &.{};
    s.mutex.lockUncancelable(s.io);
    defer s.mutex.unlock(s.io);
    return clone(arena, s.registered_now);
}

fn worktrees(ctx: *anyopaque, arena: Allocator) anyerror![]const values.Worktree {
    const h = of(ctx);
    const machine = h.d.cfg.machine_id;
    const Listed = struct { w: values.Worktree, sessions: std.ArrayList([]const u8) = .empty };
    var all: std.array_hash_map.String(Listed) = .empty;
    for (try registeredNow(h.d, arena)) |r| {
        for (r.worktrees) |w| try all.put(arena, w.path, .{ .w = .{
            .machine = machine,
            .path = w.path,
            .branch = w.branch,
            .repo = r.path,
            .github = repoOf(r.github),
        } });
    }
    for (try h.infos(arena)) |i| {
        const tree = i.worktree orelse continue;
        const e = try all.getOrPut(arena, tree.path);
        if (!e.found_existing) e.value_ptr.* = .{ .w = .{
            .machine = machine,
            .path = tree.path,
            .branch = tree.branch,
            .repo = tree.repo,
            .github = repoOf(i.github),
        } };
        try e.value_ptr.sessions.append(arena, i.session_id);
    }
    const out = try arena.alloc(values.Worktree, all.count());
    for (all.values(), out) |v, *o| {
        o.* = v.w;
        o.sessions = v.sessions.items;
    }
    return out;
}

fn folders(ctx: *anyopaque, arena: Allocator) anyerror![]const []const u8 {
    const s = of(ctx).d.repo.service orelse return &.{};
    s.mutex.lockUncancelable(s.io);
    defer s.mutex.unlock(s.io);
    return clone(arena, s.folder_list);
}

fn program(ctx: *anyopaque, arena: Allocator, name: []const u8) anyerror![]const u8 {
    const cfg = &of(ctx).d.cfg;
    const names = [_]struct { []const u8, []const u8 }{
        .{ "claude", cfg.claude_bin },
        .{ "codex", cfg.codex_bin },
        .{ "agy", cfg.agy_bin },
        .{ "qwen", cfg.qwen_bin },
        .{ "gh", cfg.gh_bin },
    };
    for (names) |n| if (std.mem.eql(u8, name, n[0])) return n[1];
    return arena.dupe(u8, name);
}

fn failedResult(arena: Allocator, why: []const u8) !json.Value {
    return protocol.toJson(arena, protocol.CommandResult{ .ok = false, .@"error" = why });
}

fn command(ctx: *anyopaque, arena: Allocator, m: json.Value) anyerror!json.Value {
    const d = of(ctx).d;
    const id = try std.fmt.allocPrint(arena, "wasm-plugin-{d}", .{asked_commands.fetchAdd(1, .seq_cst) + 1});
    var message = m;
    try json.put(arena, &message, "requestId", .{ .string = id });

    const in = try d.gpa.create(hubs.Incoming);
    in.* = .{ .arena = .init(d.gpa), .msg = undefined };
    var sent = false;
    defer if (!sent) in.deinit();
    const text = try json.stringifyAlloc(arena, message);
    in.msg = protocol.parse(protocol.HubToDaemon, in.arena.allocator(), try in.arena.allocator().dupe(u8, text)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return failedResult(arena, @errorName(e)),
    };

    const answer = try d.hub.ask(id);
    defer answer.deinit();
    // Into the queue of the Gasho server's messages: run as one of those is.
    try d.hub.events.putOne(d.io, .{ .message = in });
    sent = true;
    answer.slot.done.waitTimeout(d.io, .{ .duration = .{ .raw = COMMAND_WAIT, .clock = .awake } }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return failedResult(arena, NO_ANSWER),
    };
    const result = answer.wait(arena) catch |e| switch (e) {
        error.Lost => return failedResult(arena, NO_ANSWER),
        else => |x| return x,
    };
    return protocol.toJson(arena, result);
}

/// Work that goes on in a task of its own when the component stops waiting for it, as a command does.
fn Job(comptime Args: type, comptime Result: type) type {
    return struct {
        const Self = @This();

        arena: std.heap.ArenaAllocator,
        refs: std.atomic.Value(u32) = .init(2),
        done: Io.Event = .unset,
        host: *Host,
        args: Args,
        result: anyerror!Result = error.Canceled,

        fn release(j: *Self) void {
            if (j.refs.fetchSub(1, .acq_rel) != 1) return;
            const gpa = j.arena.child_allocator;
            j.arena.deinit();
            gpa.destroy(j);
        }

        fn task(j: *Self, work: *const fn (*Host, Allocator, Args) anyerror!Result) Io.Cancelable!void {
            defer j.release();
            defer j.done.set(j.host.d.io);
            j.result = work(j.host, j.arena.allocator(), j.args);
        }

        /// The result of `work`, in `arena`.
        fn run(h: *Host, arena: Allocator, args: Args, work: *const fn (*Host, Allocator, Args) anyerror!Result) anyerror!Result {
            const gpa = h.d.gpa;
            const j = try gpa.create(Self);
            j.* = .{ .arena = .init(gpa), .host = h, .args = undefined };
            {
                errdefer {
                    j.arena.deinit();
                    gpa.destroy(j);
                }
                j.args = try clone(j.arena.allocator(), args);
                try h.jobs.concurrent(h.d.io, task, .{ j, work });
            }
            defer j.release();
            try j.done.wait(h.d.io);
            return clone(arena, try j.result);
        }
    };
}

fn launchSession(ctx: *anyopaque, arena: Allocator, options: imports.LaunchOptions) anyerror!json.Value {
    const h = of(ctx);
    const r = Job(imports.LaunchOptions, protocol.CommandResult).run(h, arena, options, launchForPlugin) catch |e| switch (e) {
        error.Canceled, error.OutOfMemory => return e,
        else => return failedResult(arena, NO_ANSWER),
    };
    return protocol.toJson(arena, r);
}

/// Whether the default account's list of Claude Code's models has `model`, or may have it: an alias, or no list read.
fn claudeLists(d: *Daemon, arena: Allocator, model: []const u8) Allocator.Error!bool {
    if (model_catalog.alias(model) != null) return true;
    const x = accounts_area.of(d) orelse return true;
    const all = try x.catalog(arena, try x.defaultId(arena, .claude)) orelse return true;
    for (all) |m| if (std.mem.eql(u8, m.value, model)) return true;
    return false;
}

fn launchModel(model: ?[]const u8) ?[]const u8 {
    const m = model orelse return null;
    if (std.mem.eql(u8, m, "default") or !model_catalog.isValue(m)) return null;
    return m;
}

/// Starts a session for a plugin's component. A model and an effort level it does not set are those picked in Gasho's
/// settings, as for the sessions a person starts; one of its own that does not work is told in the warning.
pub fn launchForPlugin(h: *Host, arena: Allocator, o: imports.LaunchOptions) anyerror!protocol.CommandResult {
    const l = h.d.session.launched orelse return .{ .ok = false, .@"error" = NO_ANSWER };
    const agent: ?protocol.AgentKind = if (o.agent) |a| std.meta.stringToEnum(protocol.AgentKind, a) orelse .unrecognized else null;
    const profile: ?protocol.SessionProfile = if (o.profile) |p| std.meta.stringToEnum(protocol.SessionProfile, p) orelse .unrecognized else null;
    var q: launch.Launch = .{
        .cwd = o.cwd,
        .name = o.name,
        .trust = o.trust,
        .agent = agent,
        .profile = profile,
        // A plugin asks for the tables alone: it does not say whether what shows the session shows the cards.
        .options = .{ .tables = o.tables },
    };
    const other = if (agent) |a| a == .codex or a == .antigravity or a == .qwen else false;
    if (other) {
        const defaults: ?protocol.AgentDefault = defaults: {
            l.lock();
            defer l.unlock();
            const all = l.agent_defaults;
            break :defaults try clone(arena, switch (agent.?) {
                .codex => all.codex,
                .qwen => all.qwen,
                else => all.antigravity,
            });
        };
        // The plugin's go before them, as defaults: one the agent does not offer is left out, and the session starts.
        q.defaults = defaults;
        if (o.model != null or o.effort != null) q.defaults = .{
            .model = o.model orelse if (defaults) |d| d.model else null,
            .effort = o.effort orelse if (defaults) |d| d.effort else null,
        };
        var r = try launch.launch(l, arena, q);
        // The agents say "既定の" of what they were given to start with: these are the plugin's.
        if (r.warning) |w| {
            var text = w;
            if (o.model) |m| text = try std.mem.replaceOwned(u8, arena, text, try std.fmt.allocPrint(arena, "既定のモデル「{s}」", .{m}), try std.fmt.allocPrint(arena, "モデル「{s}」", .{m}));
            if (o.effort) |e| text = try std.mem.replaceOwned(u8, arena, text, try std.fmt.allocPrint(arena, "既定の Effort「{s}」", .{e}), try std.fmt.allocPrint(arena, "Effort「{s}」", .{e}));
            r.warning = text;
        }
        return r;
    }

    const default_effort: ?protocol.EffortLevel, const default_model: ?[]const u8 = defaults: {
        l.lock();
        defer l.unlock();
        break :defaults .{ l.launch_defaults.effort, try clone(arena, l.launch_defaults.model) };
    };
    var warnings: std.ArrayList([]const u8) = .empty;
    q.model = model: {
        const m = o.model orelse break :model launchModel(default_model);
        if (std.mem.eql(u8, m, "default")) break :model null;
        const passed = launchModel(m);
        if (passed == null) {
            try warnings.append(arena, try std.fmt.allocPrint(arena, "モデル「{s}」は、Claude Code に渡せない名前のため、使わずに起動しました。", .{m}));
        }
        if (passed != null and !try claudeLists(h.d, arena, m)) {
            try warnings.append(arena, try std.fmt.allocPrint(arena, "モデル「{s}」は、この working server の Claude Code のモデルの一覧にありません。", .{m}));
        }
        break :model passed orelse launchModel(default_model);
    };
    var effort = default_effort;
    if (o.effort) |e| {
        const level = std.meta.stringToEnum(protocol.EffortLevel, e);
        if (level != null and level.? != .unrecognized) {
            effort = level;
        } else {
            try warnings.append(arena, try std.fmt.allocPrint(arena, "Effort「{s}」は、Claude Code では選べないため、使わずに起動しました。", .{e}));
        }
    }
    q.effort = if (effort) |e| (if (e == .unrecognized) null else @tagName(e)) else null;
    var r = try launch.launch(l, arena, q);
    if (r.ok and warnings.items.len > 0) {
        if (r.warning) |w| try warnings.insert(arena, 0, w);
        r.warning = try std.mem.join(arena, "\n", warnings.items);
    }
    return r;
}

const Removed = union(enum) { result: protocol.CommandResult, used: []const u8 };

fn removeUnused(ctx: *anyopaque, arena: Allocator, options: imports.RemoveUnused) anyerror!imports.RemoveOutcome {
    const r = Job(imports.RemoveUnused, Removed).run(of(ctx), arena, options, removeWorktree) catch |e| switch (e) {
        error.Canceled, error.OutOfMemory => return e,
        else => return .{ .result = try failedResult(arena, NO_ANSWER) },
    };
    return switch (r) {
        .result => |x| .{ .result = try protocol.toJson(arena, x) },
        .used => |why| .{ .in_use = why },
    };
}

/// Removes a worktree as worktree.remove does, when it is not used: by what, otherwise.
fn removeWorktree(h: *Host, arena: Allocator, o: imports.RemoveUnused) anyerror!Removed {
    const s = h.d.repo.service orelse return .{ .result = .{ .ok = false, .@"error" = NO_ANSWER } };
    // One started a moment ago, also outside Gasho, may not be tracked yet.
    if (h.d.session.central) |c| try c.refreshWait();
    const unused: i64 = std.math.cast(i64, o.unused_for_ms) orelse std.math.maxInt(i64);
    return switch (try repo_remove.removeWorktreeIf(s, arena, o.path, o.branch, o.force, o.pushed, unused)) {
        .result => |x| .{ .result = x },
        .used => |why| .{ .used = why },
    };
}

fn messagesOf(ctx: *anyopaque, arena: Allocator, id: []const u8, max: usize) anyerror!imports.MessagesOutcome {
    const c = of(ctx).d.session.central orelse return .{ .fail = NO_ANSWER };
    var why: Why = .{};
    const all = said.saidIn(c, arena, id, max, &why) catch |e| switch (e) {
        error.Failed => return .{ .fail = why.text },
        else => return e,
    };
    return .{ .ok = all };
}

fn canAskCopy(ctx: *anyopaque, arena: Allocator, id: []const u8) anyerror!?[]const u8 {
    var why: Why = .{};
    _ = session_run.sessionRunnable(of(ctx).runHost(), arena, id, &why) catch |e| switch (e) {
        error.Failed => return why.text,
        else => return e,
    };
    return null;
}

fn askCopy(ctx: *anyopaque, arena: Allocator, id: []const u8, prompt: []const u8, options: imports.AskOptions, stop: *const ask_mod.Stop) anyerror!imports.AskOutcome {
    const h = of(ctx);
    const c = h.copies orelse return .{ .user = NO_ANSWER };
    return switch (try c.ask(try h.askHost(arena), arena, id, prompt, options, stop)) {
        .answer => |a| .{ .ok = a },
        .say => |why| .{ .user = why },
        .log => |why| .{ .internal = why },
    };
}

const run_vtable: session_run.Host.VTable = .{
    .codexSession = codexSession,
    .acpSession = acpSession,
    .agyAccount = agyAccount,
    .isTracked = isTracked,
    .claudeAccountOf = claudeAccountOf,
    .defaultAccount = defaultAccount,
    .usable = usable,
    .prepare = prepare,
};

fn codexSession(ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?session_run.CodexSession {
    const s = of(ctx).d.codex.sessions orelse return null;
    if (!s.has(id)) return null;
    return .{ .account = s.accountOf(arena, id) };
}

fn acpSession(ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?session_run.AcpSession {
    const s = agents.of(of(ctx).d, id) orelse return null;
    return .{ .antigravity = s.flavor().kind == .antigravity, .saved = s.accountOf(arena, id) };
}

fn agyAccount(ctx: *anyopaque, arena: Allocator, saved: ?[]const u8) Allocator.Error![]const u8 {
    return accounts_area.agyAccount(of(ctx).d, arena, saved);
}

fn isTracked(ctx: *anyopaque, id: []const u8) bool {
    const c = of(ctx).d.session.central orelse return false;
    return c.isTracked(id);
}

fn claudeAccountOf(ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    if (!isTracked(ctx, id)) return null;
    return try accounts_area.claudeAccountOf(of(ctx).d, arena, id);
}

fn defaultAccount(ctx: *anyopaque, arena: Allocator, agent: session_run.Agent) Allocator.Error![]const u8 {
    const x = accounts_area.of(of(ctx).d) orelse return "home";
    return x.defaultId(arena, accountsAgent(agent));
}

fn accountsAgent(agent: session_run.Agent) accounts.Agent {
    return switch (agent) {
        .claude => .claude,
        .codex => .codex,
        else => .antigravity,
    };
}

fn usable(ctx: *anyopaque, arena: Allocator, agent: session_run.Agent, account: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
    const x = accounts_area.of(of(ctx).d) orelse return;
    return x.usable(arena, accountsAgent(agent), account, why);
}

fn prepare(ctx: *anyopaque, arena: Allocator, agent: session_run.Agent, account: []const u8) Allocator.Error![]const util.EnvVar {
    const x = accounts_area.of(of(ctx).d) orelse return &.{};
    return x.prepare(arena, accountsAgent(agent), account) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        else => x.env(arena, accountsAgent(agent), account),
    };
}

const ask_vtable: ask_copy.Host.VTable = .{
    .copyModel = copyModel,
    .sessionCwd = sessionCwd,
    .acpHas = acpHas,
};

fn copyModel(ctx: *anyopaque, arena: Allocator, agent: session_run.Agent, id: []const u8) Allocator.Error!?[]const u8 {
    const sessions = if (agent == .codex) codex_daemon.list(of(ctx).d, arena) else agents.list(of(ctx).d, arena);
    for (sessions) |s| {
        if (std.mem.eql(u8, s.session_id, id)) return if (s.model) |m| (if (m.len > 0) m else null) else null;
    }
    return null;
}

fn sessionCwd(ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    if (codex_daemon.cwdOf(of(ctx).d, arena, id) orelse agents.cwdOf(of(ctx).d, arena, id)) |cwd| return cwd;
    const c = of(ctx).d.session.central orelse return null;
    const info = try c.info(arena, id) orelse return null;
    return info.cwd;
}

fn acpHas(ctx: *anyopaque, id: []const u8) bool {
    return agents.has(of(ctx).d, id);
}

fn runSpec(ctx: *anyopaque, arena: Allocator, _: Io, session_id: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!plugin_runs.RunSpec {
    return session_run.pluginRun(of(ctx).runHost(), arena, session_id, why);
}

fn pluginSession(ctx: *anyopaque, arena: Allocator, id: []const u8) error{ OutOfMemory, Canceled }!?protocol.SessionWire {
    return pluginSessionOf(of(ctx), arena, id);
}

/// daemon.rs's plugin_session.
pub fn pluginSessionOf(h: *Host, arena: Allocator, id: []const u8) error{ OutOfMemory, Canceled }!?protocol.SessionWire {
    if (codex_daemon.has(h.d, id)) {
        return codex_daemon.pluginSession(h.d, arena, id, try session_run.pluginRunWire(h.runHost(), arena, id));
    }
    if (agents.has(h.d, id)) {
        return agents.pluginSession(h.d, arena, id, try session_run.pluginRunWire(h.runHost(), arena, id));
    }
    const c = h.d.session.central orelse return null;
    const info = try c.info(arena, id) orelse return null;
    const managed = if (h.d.session.launched) |l| try l.record(arena, id) else null;
    const found: []const protocol.SessionRepo = if (h.d.repo.service) |s| try s.reposOf(arena, info.cwd) orelse &.{} else &.{};
    const repos = try arena.alloc(protocol.SessionWireReposItem, found.len);
    for (found, repos) |r, *o| o.* = .{ .branch = r.branch, .github = r.github, .path = r.path };
    var name = if (managed) |m| m.name else info.name;
    if (name) |n| if (n.len == 0) {
        name = null;
    };
    return .{
        .agent = .claude,
        .cwd = info.cwd,
        .git_branch = info.git_branch,
        .github = info.github,
        .managed = managed != null,
        .name = name,
        .repos = repos,
        .run = try session_run.pluginRunWire(h.runHost(), arena, id),
        .session_id = id,
    };
}
