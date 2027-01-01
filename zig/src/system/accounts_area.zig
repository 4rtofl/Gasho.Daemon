// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! アカウントの部の口（daemon/accounts.rs）: what the Gasho server and `gasho-daemon account` ask of the accounts, and
//! what the sessions ask of them (the account a session runs with, one to start with).
//!
//! Each session of Claude Code runs with an account of its own (4rtofl/Gasho.Epic#498), the one it was started with,
//! which what runs for it uses too; so does each session of Codex and Antigravity. An account of Claude Code may be an
//! API connection (4rtofl/Gasho.Epic#715): a session that runs with one keeps it. Which accounts of Claude Code are in
//! the Cyber Verification Program is judged by the models it offers them (4rtofl/Gasho.Epic#1442).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const control = @import("../core/control.zig");
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const busy = @import("../session/busy.zig");
const accounts = @import("accounts.zig");
const codex_acp_accounts = @import("../agents/codex_acp_accounts.zig");
const Accounts = accounts.Accounts;
const Agent = accounts.Agent;
const HOME = accounts.HOME;

const NO_AGENT = "この種類のエージェントのアカウントは扱えません。";
const NO_PICK_HERE = "このエージェントのセッションでは、アカウントを選べません。";
const UNKNOWN_ACCOUNT = "そのアカウントは、この working server に保存されていません。";
const IN_USE = "このアカウントを使っているセッションがあります。";

/// What the part of Codex (of Antigravity) does for its sessions of an account. Null while that part runs none.
pub const Sessions = struct {
    ctx: *anyopaque,
    /// The ids of its sessions of the account.
    sessionsWithAccount: *const fn (*anyopaque, Allocator, []const u8) anyerror![]const []const u8,
    /// Stops the processes of the account (while its folder is there). Gives how many turns stopped.
    stopAccount: *const fn (*anyopaque, []const u8) usize,
    /// Its sessions of the account go on with `to`. Gives how many turns stopped.
    moveAccount: *const fn (*anyopaque, []const u8, []const u8) usize,
};

pub const State = struct {
    accounts: ?*Accounts = null,
    codex: ?Sessions = null,
    antigravity: ?Sessions = null,
};

pub fn init(d: *Daemon) !void {
    const a = d.arena.allocator();
    const cfg = &d.cfg;
    d.system.accounts.accounts = try Accounts.load(d.gpa, d.io, .{
        .state_dir = cfg.accountsStateDir(),
        .claude_home = cfg.claude_dir,
        .claude_json = if (cfg.mock_home != null)
            try std.fs.path.join(a, &.{ cfg.claude_dir, ".claude.json" })
        else
            try std.fs.path.join(a, &.{ util.homeDir(), ".claude.json" }),
        .codex_home = cfg.codex_home,
        .agy_home = cfg.agy_home,
        .claude_bin = cfg.claude_bin,
        .codex_bin = cfg.codex_bin,
        .agy_bin = cfg.agy_bin,
        // codex-acp's connection is the agents' part's.
        .codex_acp = codex_acp_accounts.start(d),
        .changed = changed,
        .changed_ctx = d,
    });
}

fn changed(ctx: ?*anyopaque) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx.?));
    d.emitCapabilities();
}

pub fn start(d: *Daemon) !void {
    _ = d;
}

pub fn stop(d: *Daemon) void {
    _ = d;
}

pub fn deinit(d: *Daemon) void {
    if (d.system.accounts.accounts) |x| x.deinit();
    d.system.accounts.accounts = null;
}

pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    const x = of(d) orelse return;
    var claude = false;
    var codex = false;
    {
        d.mutex.lockUncancelable(d.io);
        defer d.mutex.unlock(d.io);
        claude = d.claude != null;
        codex = d.codex_info != null;
    }
    const antigravity = antigravity: {
        d.agents.mutex.lockUncancelable(d.io);
        defer d.agents.mutex.unlock(d.io);
        break :antigravity d.agents.antigravity_info != null;
    };
    c.accounts = try x.machine(arena, claude, codex, antigravity);
    c.model_catalog = try x.catalog(arena, try x.defaultId(arena, .claude));
    c.can_manage_accounts = true;
    c.can_manage_antigravity_accounts = true;
    c.can_add_api_account = true;
    c.can_read_account_usage = true;
    c.can_pick_account = true;
    c.can_switch_account = true;
    c.can_pick_codex_account = true;
    // canReadAntigravityUsage is the agents' part's.
    c.can_pick_antigravity_account = true;
}

pub fn onReady(d: *Daemon) void {
    _ = d;
}

// ---- what the sessions ask ----------------------------------------------------------------------------------------

/// The accounts, while the area is up (some tests run sessions without it).
pub fn of(d: *Daemon) ?*Accounts {
    return d.system.accounts.accounts;
}

/// What a session of Claude Code shows of the Cyber Verification Program (SessionInfo.cvp): that of the account it runs
/// with (none for a session started outside Gasho), as last judged. Absent unless it is in the program.
pub fn sessionCvp(d: *Daemon, account: ?[]const u8) ?protocol.SessionCvp {
    const x = of(d) orelse return null;
    const a = account orelse return null;
    if (!x.cvp(a)) return null;
    return .{ .enabled = true, .source = .account };
}

/// The account managed.json gives the session `session_id` (also by an id it had before /clear).
fn managedAccount(d: *Daemon, a: Allocator, session_id: []const u8) Allocator.Error!?[]const u8 {
    const l = d.session.launched orelse return null;
    const m = try l.found(a, session_id) orelse return null;
    return m.account;
}

/// The account of Claude Code the session `session_id` (also by an id it had before /clear) runs with: the one it was
/// started with while that is saved, else the default. One that runs with an API connection, or ran with it before it
/// was removed from Gasho: that one, so that what runs for it never sends its conversation elsewhere.
pub fn claudeAccountOf(d: *Daemon, a: Allocator, session_id: []const u8) Allocator.Error![]const u8 {
    const x = of(d) orelse return HOME;
    const own = try managedAccount(d, a, session_id) orelse try x.apiOfConversation(a, session_id);
    if (own) |id| {
        if (x.isApi(id) or x.has(.claude, id)) return id;
    }
    return x.defaultId(a, .claude);
}

/// Whether the session `session_id` runs with an API connection.
pub fn runsOnApi(d: *Daemon, a: Allocator, session_id: []const u8) Allocator.Error!bool {
    const x = of(d) orelse return false;
    const own = try managedAccount(d, a, session_id) orelse return false;
    return x.isApi(own);
}

/// The models Claude Code offers the account a session of it runs with, once read.
pub fn catalogOfSession(d: *Daemon, a: Allocator, session_id: []const u8) Allocator.Error!?[]const protocol.CatalogModel {
    const x = of(d) orelse return null;
    return x.catalog(a, try claudeAccountOf(d, a, session_id));
}

/// The account of Claude Code (of Codex, of Antigravity, for such an `agent`) a session starts with: `asked`, of an
/// account it has, else `otherwise` (a fork's source's, a conversation's last), else the default.
pub fn accountToStart(
    d: *Daemon,
    a: Allocator,
    agent: ?protocol.AgentKind,
    asked: ?[]const u8,
    otherwise: ?[]const u8,
    why: *Why,
) error{ Failed, OutOfMemory }![]const u8 {
    const which: Agent = switch (agent orelse .claude) {
        .codex => .codex,
        .antigravity => .antigravity,
        else => .claude,
    };
    const x = of(d) orelse {
        const id = asked orelse otherwise orelse HOME;
        if (std.mem.eql(u8, id, HOME)) return HOME;
        return why.fail(a, UNKNOWN_ACCOUNT, .{});
    };
    const id = asked orelse return otherwise orelse try x.defaultId(a, which);
    if (agent) |k| if (Agent.of(k) == null) return why.fail(a, NO_PICK_HERE, .{});
    if (!x.has(which, id)) return why.fail(a, UNKNOWN_ACCOUNT, .{});
    return id;
}

/// What `claude agents` runs with besides gasho-daemon's environment: the account `account` (while saved, else the
/// default). Every account's folder links to "home"'s sessions, so each lists them all.
pub fn claudeListEnv(d: *Daemon, a: Allocator, account: ?[]const u8) Allocator.Error![]const util.EnvVar {
    const x = of(d) orelse return &.{};
    if (account) |id| if (x.has(.claude, id)) return x.env(a, .claude, id);
    return x.defaultEnv(a, .claude);
}

/// The account of Antigravity an agy runs with: `account` while it is saved, else the default.
pub fn agyAccount(d: *Daemon, a: Allocator, account: ?[]const u8) Allocator.Error![]const u8 {
    const x = of(d) orelse return HOME;
    if (account) |id| if (x.has(.antigravity, id)) return id;
    return x.defaultId(a, .antigravity);
}

/// What an agy of the account runs with besides gasho-daemon's environment, its folder made ready.
pub fn agyEnv(d: *Daemon, a: Allocator, account: ?[]const u8) accounts.Error![]const util.EnvVar {
    const x = of(d) orelse return &.{};
    return x.prepare(a, .antigravity, try agyAccount(d, a, account));
}

/// The sessions started from Gasho, running or hibernated, that run with Claude Code's account `account`.
pub fn sessionsWithAccount(d: *Daemon, a: Allocator, account: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    const l = d.session.launched orelse return out.items;
    l.lock();
    defer l.unlock();
    for (try l.managed.all(a)) |m| {
        const has = m.account orelse continue;
        if (std.mem.eql(u8, has, account)) try out.append(a, try a.dupe(u8, m.session_id));
    }
    return out.toOwnedSlice(a);
}

// ---- the Gasho server ---------------------------------------------------------------------------------------------

pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"account.login.start",
        .@"account.login.code",
        .@"account.logout",
        .@"account.default.set",
        .@"account.api.add",
        => {
            d.tasks.concurrent(d.io, taken, .{ d, in }) catch |e| {
                log("could not take what the Gasho server asked of the accounts: {t}", .{e});
                in.deinit();
            };
        },
        .@"account.login.cancel" => |m| {
            defer in.deinit();
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            const x = of(d) orelse return true;
            var why: Why = .{};
            const r: protocol.CommandResult = if (x.loginCancel(arena.allocator(), m.login_id, &why)) |_| .{ .ok = true } else |e| failed(e, why);
            reply(d, m.request_id, r);
        },
        else => return false,
    }
    return true;
}

fn reply(d: *Daemon, request_id: []const u8, r: protocol.CommandResult) void {
    d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = r } });
}

fn failed(e: anyerror, why: Why) protocol.CommandResult {
    return .{ .ok = false, .@"error" = if (e == error.Failed) why.text else @errorName(e) };
}

fn taken(d: *Daemon, in: *hub.Incoming) Io.Cancelable!void {
    defer in.deinit();
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const x = of(d) orelse return;
    var why: Why = .{};
    const request_id: []const u8, const result: protocol.CommandResult = switch (in.msg) {
        .@"account.login.start" => |m| .{ m.request_id, loginStart(x, a, m.agent, &why) },
        .@"account.login.code" => |m| .{ m.request_id, code: {
            const agent = x.loginCode(a, m.login_id, m.code, &why) catch |e| break :code failed(e, why);
            afterLogin(d, agent);
            break :code .{ .ok = true };
        } },
        .@"account.logout" => |m| .{ m.request_id, logout(d, a, x, m.agent, m.account, m.force, &why) catch |e| failed(e, why) },
        .@"account.default.set" => |m| .{ m.request_id, set: {
            const agent = Agent.of(m.agent) orelse break :set .{ .ok = false, .@"error" = NO_AGENT };
            const was = x.setDefault(a, agent, m.account, &why) catch |e| break :set failed(e, why);
            const stopped = defaultChanged(d, agent, was);
            break :set .{ .ok = true, .stopped_turns = if (stopped) |n| @intCast(n) else null };
        } },
        .@"account.api.add" => |m| .{
            m.request_id,
            add: {
                // Neither the URL nor the key is logged.
                log("account.api.add from the Gasho server", .{});
                const tokens: ?u64 = if (m.context_tokens) |n| (std.math.cast(u64, n) orelse 0) else null;
                const id = addApi(x, a, m.name, m.url, m.model, tokens, m.key, &why) catch |e| break :add failed(e, why);
                break :add .{ .ok = true, .account = id };
            },
        },
        else => unreachable,
    };
    reply(d, request_id, result);
}

fn loginStart(x: *Accounts, a: Allocator, kind: protocol.AgentKind, why: *Why) protocol.CommandResult {
    const agent = Agent.of(kind) orelse return .{ .ok = false, .@"error" = NO_AGENT };
    const login = x.loginStart(a, agent, why) catch |e| return failed(e, why.*);
    return .{ .ok = true, .login = login };
}

fn addApi(
    x: *Accounts,
    a: Allocator,
    name: []const u8,
    url: []const u8,
    model: []const u8,
    tokens: ?u64,
    key: []const u8,
    why: *Why,
) accounts.Error![]const u8 {
    const conn = try accounts.ApiConn.checked(a, name, url, model, tokens, why);
    return x.addApi(a, conn, try accounts.keyOf(a, key, why), why);
}

fn logout(
    d: *Daemon,
    a: Allocator,
    x: *Accounts,
    kind: protocol.AgentKind,
    account: []const u8,
    force: ?bool,
    why: *Why,
) !protocol.CommandResult {
    const agent = Agent.of(kind) orelse return .{ .ok = false, .@"error" = NO_AGENT };
    const state = &d.system.accounts;
    if (force != true) {
        const in_use: []const []const u8 = switch (agent) {
            // An API connection refuses to be logged out (accounts.zig) before it is looked at.
            .claude => if (x.isApi(account)) &.{} else try sessionsWithAccount(d, a, account),
            .codex => if (state.codex) |s| try s.sessionsWithAccount(s.ctx, a, account) else &.{},
            .antigravity => if (state.antigravity) |s| try s.sessionsWithAccount(s.ctx, a, account) else &.{},
        };
        if (in_use.len > 0) return .{ .ok = false, .@"error" = IN_USE, .in_use = in_use };
    }
    var stopped: usize = 0;
    switch (agent) {
        .claude => {
            const default_changed = try x.logout(a, agent, account, why);
            // Its sessions no longer show the Cyber Verification Program.
            if (d.session.central) |c| c.emitSessions();
            const n = defaultChanged(d, agent, default_changed);
            if (!default_changed) afterLogin(d, agent);
            stopped = n orelse 0;
        },
        .codex => {
            // Its app-server is stopped first, while its folder is there, and its sessions (with `force`) go on with
            // the default; kept when it could not be logged out.
            if (state.codex) |s| stopped = s.stopAccount(s.ctx, account);
            const r = x.logout(a, agent, account, why);
            const to = if (r) |_| try x.defaultId(a, agent) else |_| account;
            if (state.codex) |s| _ = s.moveAccount(s.ctx, account, to);
            _ = try r;
            afterLogin(d, agent);
        },
        .antigravity => {
            _ = try x.logout(a, agent, account, why);
            if (!std.mem.eql(u8, account, HOME)) {
                if (state.antigravity) |s| stopped = s.moveAccount(s.ctx, account, try x.defaultId(a, agent));
            }
            afterLogin(d, agent);
        },
    }
    return .{ .ok = true, .stopped_turns = if (stopped > 0) @intCast(stopped) else null };
}

/// Follows a change of `agent`'s default (`was`): its state is read again. Gives how many turns of Codex stopped.
fn defaultChanged(d: *Daemon, agent: Agent, was: bool) ?usize {
    // Each session goes on with its own account: the new ones start with the new default.
    if (was) afterLogin(d, agent);
    return if (agent == .codex) 0 else null;
}

/// A login saved an account, or one was logged out: the states are read again and told.
fn afterLogin(d: *Daemon, agent: Agent) void {
    d.tasks.concurrent(d.io, reread, .{ d, agent }) catch |e| log("could not read the accounts again: {t}", .{e});
}

fn reread(d: *Daemon, agent: Agent) Io.Cancelable!void {
    switch (agent) {
        .claude => d.refreshClaude() catch |e| if (e == error.Canceled) return error.Canceled,
        .codex => d.refreshCodex() catch |e| if (e == error.Canceled) return error.Canceled,
        .antigravity => {
            const x = of(d) orelse return;
            const moved = x.refresh(.antigravity) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => false,
            };
            if (moved) d.emitCapabilities();
        },
    }
}

// ---- the control socket -------------------------------------------------------------------------------------------

pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    if (!std.mem.startsWith(u8, op, "account.")) return null;
    return answer(d, arena, op, req) catch |e| control.failure(arena, @errorName(e)) catch .null;
}

fn text(req: json.Value, key: []const u8) []const u8 {
    return json.Value.asString(req.get(key)) orelse "";
}

/// `gasho-daemon account` from the control socket: adds, lists and removes the API connections. Neither the URL nor the
/// key is logged or answered.
fn answer(d: *Daemon, a: Allocator, op: []const u8, req: json.Value) !json.Value {
    const x = of(d) orelse return control.failure(a, "unknown op");
    var why: Why = .{};
    var out = json.empty_object;
    try json.put(a, &out, "ok", .{ .bool = true });
    if (std.mem.eql(u8, op, "account.list")) {
        try json.put(a, &out, "accounts", try listedAccounts(x, a));
    } else if (std.mem.eql(u8, op, "account.add-api")) {
        log("account.add-api from the control socket", .{});
        const tokens = json.Value.asU64(req.get("contextTokens"));
        const id = addApi(x, a, text(req, "name"), text(req, "url"), text(req, "model"), tokens, text(req, "key"), &why) catch |e| switch (e) {
            error.Failed => return control.failure(a, why.text),
            else => return e,
        };
        var account: json.Value = .null;
        for ((try listedAccounts(x, a)).array.items) |v| {
            if (std.mem.eql(u8, json.Value.asString(v.get("id")) orelse "", id)) account = v;
        }
        try json.put(a, &out, "id", .{ .string = id });
        try json.put(a, &out, "active", .{ .bool = true });
        try json.put(a, &out, "account", account);
    } else if (std.mem.eql(u8, op, "account.remove")) {
        const id = text(req, "id");
        if (!x.isApi(id)) {
            return control.failure(a, "その id の API 接続は保存されていません（Claude Code と Codex のアカウントは、Gasho の画面からログアウトします）。");
        }
        log("account.remove of {s} from the control socket", .{id});
        const in_use = try sessionsWithAccount(d, a, id);
        if (in_use.len > 0) return inUse(d, a, in_use);
        x.removeApi(a, id, &why) catch |e| switch (e) {
            error.Failed => return control.failure(a, why.text),
            else => return e,
        };
        try json.put(a, &out, "id", .{ .string = id });
    } else {
        return control.failure(a, try std.fmt.allocPrint(a, "unknown op: {s}", .{op}));
    }
    return out;
}

fn inUse(d: *Daemon, a: Allocator, in_use: []const []const u8) !json.Value {
    var named: std.ArrayList([]const u8) = .empty;
    var sessions: json.Array = .empty;
    for (in_use) |i| {
        const label = if (d.session.central) |c| busy.label(c, a, i) else i;
        try named.append(a, try std.fmt.allocPrint(a, "  {s}", .{label}));
        const m = if (d.session.launched) |l| try l.record(a, i) else null;
        var v = json.empty_object;
        try json.put(a, &v, "sessionId", .{ .string = i });
        try json.put(a, &v, "name", .{ .string = if (m) |r| r.name else "" });
        try sessions.append(a, v);
    }
    var out = try control.failure(a, try std.fmt.allocPrint(
        a,
        "この API 接続を使っているセッション（休止中も含む）があるため、消せません。\n{s}\n先にこれらのセッションを終えてください（gasho-daemon session remove <セッションの id>）。休止中のセッションは、Gasho の画面から別のアカウントを選んで再開すれば、この API 接続から外れます。そのあと、もう一度消してください。",
        .{try std.mem.join(a, "\n", named.items)},
    ));
    try json.put(a, &out, "inUse", .{ .array = sessions });
    return out;
}

/// Claude Code's accounts as `gasho-daemon account list` prints them: the API connections with their models (and
/// `active`, always true now, for the callers that read it), without their URLs and keys.
fn listedAccounts(x: *Accounts, a: Allocator) !json.Value {
    var out: json.Array = .empty;
    const told = try x.machine(a, true, false, false);
    for (told.claude.?.accounts) |account| {
        var v = try account.toJson(a);
        if (try x.apiOf(a, account.id)) |conn| {
            if (conn.context_tokens) |n| {
                var of_api = v.get("api") orelse json.empty_object;
                try json.put(a, &of_api, "contextTokens", .{ .int = @intCast(n) });
                try json.put(a, &v, "api", of_api);
            }
            try json.put(a, &v, "active", .{ .bool = true });
        }
        try out.append(a, v);
    }
    return .{ .array = out };
}
