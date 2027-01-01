// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's sessions in the daemon (daemon/codex.rs): what the sessions tell the daemon, and starting one as a thread of
//! Codex's app-server, forking one, listing a folder's threads and opening one again, and what the Gasho server asks of
//! one (its conversation, inputs, approvals, stopping it). The threads themselves are sessions.zig's; what only Claude
//! Code's sessions do is refused here as daemon.ts refuses it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Daemon = @import("../core/daemon.zig").Daemon;
const hubs = @import("../core/hub.zig");
const settings = @import("../core/settings.zig");
const machine = @import("../core/machine.zig");
const log = @import("../base/log.zig").log;
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const state_mod = @import("../session/state.zig");
const reading = @import("../session/reading.zig");
const write_side = @import("../session/write_side.zig");
const launched_mod = @import("../session/launched.zig");
const launch_zig = @import("../session/launch.zig");
const input_zig = @import("../session/input.zig");
const managed = @import("../session/managed.zig");
const terminal_env = @import("../session/terminal_env.zig");
const session_args = @import("../session/session_args.zig");
const history = @import("../session/history.zig");
const token_days = @import("../session/token_days.zig");
const permissions = @import("../session/permissions.zig");
const sessions_mod = @import("sessions.zig");
const server_mod = @import("server.zig");
const stdio_rpc = @import("stdio_rpc.zig");
const limits = @import("limits.zig");
const accounts_area = @import("../system/accounts_area.zig");
const proc = @import("../base/proc.zig");
const codex_acp = @import("codex_acp.zig");
const acp = @import("../agents/codex_acp_sessions.zig");

const CodexSessions = sessions_mod.CodexSessions;
const CommandResult = protocol.CommandResult;

/// How often the repository, branch and worktree of Codex's sessions are read again.
pub const DETAILS: Io.Duration = .fromSeconds(15);
/// How long a folder's past conversations wait for Codex's threads when the app-server is connected: without them by
/// then, Codex's are those it listed the last time (see CodexSessions.history).
const HISTORY_WAIT: Io.Duration = .fromSeconds(2);
/// How long they wait for codex-acp's listing.
const ACP_HISTORY_WAIT: Io.Duration = .fromSeconds(8);

const HOME = "home";

fn of(ctx: *anyopaque) *Daemon {
    return @ptrCast(@alignCast(ctx));
}

fn sessionsOf(d: *Daemon) ?*CodexSessions {
    return d.codex.sessions;
}

/// Whether `id` is a session of Codex's over its app-server.
pub fn has(d: *Daemon, id: []const u8) bool {
    const s = sessionsOf(d) orelse return false;
    return s.has(id);
}

pub fn cwdOf(d: *Daemon, a: Allocator, id: []const u8) ?[]const u8 {
    const s = sessionsOf(d) orelse return null;
    return s.cwdOf(a, id);
}

/// The sessions of Codex, as the sessions list them.
pub fn list(d: *Daemon, a: Allocator) []const protocol.SessionInfo {
    const s = sessionsOf(d) orelse return &.{};
    return s.sessions(a);
}

// ---- what the sessions run with --------------------------------------------------------------------------------

/// The default account of Codex now. In `a`.
pub fn defaultId(d: *Daemon, a: Allocator) Allocator.Error![]const u8 {
    const x = accounts_area.of(d) orelse return HOME;
    return x.defaultId(a, .codex);
}

/// The environment of the account `account` (accounts.rs's env). Without the accounts (some tests), "home"'s.
fn envOf(d: *Daemon, a: Allocator, account: []const u8) Allocator.Error![]const util.EnvVar {
    if (accounts_area.of(d)) |x| return x.env(a, .codex, account);
    const home = d.cfg.codex_home orelse return &.{};
    return a.dupe(util.EnvVar, &.{.{ "CODEX_HOME", home }});
}

/// The default account's environment.
pub fn accountEnv(d: *Daemon, a: Allocator) Allocator.Error![]const util.EnvVar {
    return envOf(d, a, try defaultId(d, a));
}

/// What `codex app-server daemon start` and `stop` run with: gasho-daemon's own environment, cleaned, and the
/// account's (`account`: its variables).
fn codexEnv(a: Allocator, account: []const util.EnvVar) Allocator.Error![]const util.EnvVar {
    var env: std.ArrayList(util.EnvVar) = .empty;
    try env.appendSlice(a, try terminal_env.ownCleanEnv(a));
    try env.appendSlice(a, account);
    return env.items;
}

// ---- what the sessions tell the daemon ---------------------------------------------------------------------------

pub const vtable: sessions_mod.VTable = .{
    .instructions = instructions,
    .mcpTools = mcpTools,
    .startServer = startServer,
    .stopServer = stopServer,
    .defaultAccount = defaultAccount,
    .describe = describe,
    .changed = changed,
    .event = event,
    .append = append,
    .turn = turn,
    .turnEnded = turnEnded,
    .command = command,
    .modelsChanged = modelsChanged,
    .tokens = tokens,
    .countedDays = countedDays,
};

fn instructions(ctx: *anyopaque, a: Allocator, tools: sessions_mod.Tools) []const u8 {
    const d = of(ctx);
    const plugin_dir = if (d.session.launched) |l| l.plugin_dir else null;
    return session_args.codexInstructions(a, plugin_dir, tools) catch "";
}

fn mcpTools(ctx: *anyopaque) sessions_mod.Tools {
    const l = of(ctx).session.launched orelse return .{};
    return launch_zig.mcpTools(l);
}

/// Started outside gasho-daemon's service, if it does not run: a restart here must not stop its turns.
fn startServer(ctx: *anyopaque, a: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer {
    const d = of(ctx);
    const uuid = try permissions.randomUuid(a, d.io);
    const name = try std.fmt.allocPrint(a, "gasho-codex-app-server-{s}", .{uuid[0..8]});
    const plain: []const []const u8 = &.{ d.cfg.codex_bin, "app-server", "daemon", "start" };
    const cmd = if (d.session.launched) |l| l.terminals.inOwnScope(a, name, plain) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => plain,
    } else plain;
    const in_scope = cmd.len > 0 and std.mem.eql(u8, cmd[0], "systemd-run");
    // Its folder made ready, as the sessions of the account need it.
    const vars = if (accounts_area.of(d)) |x| x.prepare(a, .codex, account) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(a, "could not prepare the folder of the account: {t}", .{e}),
    } else try envOf(d, a, account);
    const server = try server_mod.startCodexServer(a, d.io, cmd, try codexEnv(a, vars), why);
    if (server.started) if (d.codex.started) |*started| {
        try started.add(account, server.socket, if (in_scope) name else null);
    };
    return server;
}

/// `codex app-server daemon stop` leaves a process in the scope it was started in: the scope is stopped too.
fn stopServer(ctx: *anyopaque, account: []const u8) Io.Cancelable!void {
    const d = of(ctx);
    const started = if (d.codex.started) |*s| s else return;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const server = (started.take(account) catch return) orelse return;
    defer server.deinit(started.gpa);
    const runs = server.runs(a, d.io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return,
    };
    if (!runs) {
        log("Codex's app-server that gasho-daemon started runs no more; one started since is left", .{});
        return;
    }
    var why: Why = .{};
    const cmd: []const []const u8 = &.{ d.cfg.codex_bin, "app-server", "daemon", "stop" };
    const env = codexEnv(a, envOf(d, a, account) catch return) catch return;
    server_mod.stopCodexServer(a, d.io, cmd, env, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return,
        error.Failed => log("could not stop Codex's app-server {s}", .{why.text}),
    };
    if (server.scope()) |scope| {
        const unit = std.fmt.allocPrint(a, "{s}.scope", .{scope}) catch return;
        var failure: util.RunError = .{};
        _ = util.run(a, d.io, "systemctl", &.{ "--user", "stop", unit }, .{}, &failure) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return,
            error.Failed => log("could not stop {s} {s}", .{ unit, failure.message }),
        };
    }
}

fn defaultAccount(ctx: *anyopaque, a: Allocator) []const u8 {
    return defaultId(of(ctx), a) catch HOME;
}

fn describe(ctx: *anyopaque, a: Allocator, cwd: []const u8) Io.Cancelable!?sessions_mod.Folder {
    const c = of(ctx).session.central orelse return null;
    const details = c.folderDetails(a, cwd) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return null,
    };
    return .{
        .github = details.github,
        .repos = details.repos,
        .worktree = details.worktree,
        .git_branch = if (details.worktree) |w| w.branch else null,
    };
}

fn changed(ctx: *anyopaque) void {
    if (of(ctx).session.central) |c| c.emitSessions();
}

fn event(ctx: *anyopaque, ev: protocol.HookEvent) void {
    const d = of(ctx);
    if (d.session.central) |c| {
        if (std.mem.eql(u8, ev.event, "UserPromptSubmit")) {
            c.turnStarted(ev.session_id);
        } else if (std.mem.eql(u8, ev.event, "Stop")) {
            write_side.commanderEnded(c, ev.session_id, false);
        } else if (std.mem.eql(u8, ev.event, "StopFailure")) {
            write_side.subtaskStopped(c, ev.session_id);
            write_side.commanderEnded(c, ev.session_id, true);
        }
    }
    d.hub.send(.{ .hook = .{ .event = ev } });
}

fn command(ctx: *anyopaque, id: []const u8, text: []const u8) void {
    const c = of(ctx).session.central orelse return;
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    c.commandStarted(arena.allocator(), id, text) catch |e| log("a task failed: {t}", .{e});
}

fn append(ctx: *anyopaque, id: []const u8, entries: []const protocol.TranscriptEntry) void {
    of(ctx).hub.sendGained(.{ .@"transcript.append" = .{ .session_id = id, .entries = entries } });
}

fn turn(ctx: *anyopaque, id: []const u8, t: protocol.TranscriptTurn) void {
    if (of(ctx).session.central) |c| reading.tellTurn(c, id, t);
}

fn turnEnded(ctx: *anyopaque, id: []const u8, text: []const u8) void {
    if (of(ctx).session.central) |c| reading.titleAgentTurn(c, id, text);
}

fn modelsChanged(ctx: *anyopaque) void {
    of(ctx).emitCapabilities();
}

fn tokens(ctx: *anyopaque, id: []const u8, days: []const token_days.DayTokens) void {
    if (of(ctx).session.central) |c| reading.recordTokenDays(c, id, days);
}

fn countedDays(ctx: *anyopaque, a: Allocator, id: []const u8) []const token_days.DayTokens {
    const c = of(ctx).session.central orelse return &.{};
    c.reading.days_mutex.lockUncancelable(c.io);
    defer c.reading.days_mutex.unlock(c.io);
    return c.reading.token_days.of(a, id) catch &.{};
}

// ---- Codex itself ------------------------------------------------------------------------------------------------

fn codexStatus(d: *Daemon) ?protocol.AgentStatus {
    d.mutex.lockUncancelable(d.io);
    defer d.mutex.unlock(d.io);
    return if (d.codex_info) |x| x.status else null;
}

/// Whether Codex was last found installed and logged in. Not looked for again here: a listing or an opening that is
/// not Codex's would start it otherwise.
pub fn available(d: *Daemon) bool {
    return codexStatus(d) == .available;
}

fn acpSetting(d: *Daemon, a: Allocator) Allocator.Error!bool {
    return (try settings.read(a, d.io, d.cfg.state_dir)).codex_acp;
}

/// Whether Codex's sessions start over codex-acp now: the setting codex-acp is on, and codex-acp is found. Its past
/// conversations are then listed and opened again over it too (4rtofl/Gasho.Daemon#347).
fn acpUsed(d: *Daemon, a: Allocator) error{ OutOfMemory, Canceled }!bool {
    if (!try acpSetting(d, a)) return false;
    return try machine.detectCodexAcp(a, d.io, d.cfg.codex_acp_bin) != null;
}

/// The models Codex offers. While its sessions start over codex-acp, they are codex-acp's, named as the app-server
/// names them.
pub fn models(d: *Daemon, a: Allocator) Allocator.Error!?[]const protocol.AgentModel {
    const server = if (sessionsOf(d)) |s| s.models(a) else null;
    if (try acpSetting(d, a)) return codex_acp.mergeModels(a, acp.models(d, a), server);
    return server;
}

/// Reads the models Codex offers when they are not known yet: codex-acp's, or without them the app-server's.
pub fn readModels(d: *Daemon, a: Allocator, why: *Why) error{ Failed, OutOfMemory, Canceled }!void {
    if (try models(d, a) == null) try readAcpModels(d);
    if (try models(d, a) == null) if (sessionsOf(d)) |s| try s.readModelsNow(a, why);
}

/// Reads codex-acp's models while the setting codex-acp is on, codex-acp is found, and they are not known yet (no
/// session of it has run): in the home folder, with the default account.
pub fn readAcpModels(d: *Daemon) error{ OutOfMemory, Canceled }!void {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    if (acp.models(d, a) != null or !try acpSetting(d, a) or !available(d)) return;
    if (try machine.detectCodexAcp(a, d.io, d.cfg.codex_acp_bin) == null) return;
    var why: Why = .{};
    acp.readModels(d, a, util.homeDir(), try defaultId(d, a), &why) catch |e| switch (e) {
        error.Failed => log("could not read codex-acp's models {s}", .{why.text}),
        else => |other| return other,
    };
}

// ---- usage.get ---------------------------------------------------------------------------------------------------

const NO_LIMITS = "このアカウントの Codex は、使用量の上限を伝えませんでした（API キーでのログインなど）。";
const NOT_READ = "Codex の使用量の上限を読めませんでした。";

/// `codex app-server`'s account/rateLimits/read with the account, on an app-server of its own (read_codex_limits).
fn readOwnLimits(d: *Daemon, a: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!json.Value {
    const env = try codexEnv(a, try envOf(d, a, account));
    const vars = try a.alloc(proc.EnvVar, env.len);
    for (env, vars) |v, *o| o.* = .{ .name = v[0], .value = v[1] };
    return stdio_rpc.ask(a, d.io, d.cfg.codex_bin, vars, "account/rateLimits/read", .null, why);
}

/// codex-acp's quota of the account: on the sessions' process of it while one runs, else on a process of its own. Null:
/// codex-acp is not used.
fn acpQuota(d: *Daemon, a: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!?struct { limits: ?protocol.CodexLimits } {
    if (try acp.readCodexQuota(d, a, account, why)) |q| return .{ .limits = q.limits };
    const x = accounts_area.of(d) orelse return null;
    const read = try x.readCodexQuota(a, account, why) orelse return null;
    return .{ .limits = limits.limitsOfQuota(read.quota, read.plan, util.nowMs()) };
}

/// The limits of the account `account` (usage.get, agent codex): read on the app-server of the account when the
/// sessions have one running, else on one of its own. error.Failed with the text for the person in `why`.
pub fn usageLimits(d: *Daemon, a: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!protocol.CodexLimits {
    const saved = if (accounts_area.of(d)) |x| x.has(.codex, account) else std.mem.eql(u8, account, HOME);
    if (!saved) return why.fail(a, "このアカウントは保存されていません。", .{});
    // Over codex-acp (the setting codex-acp): its quota, read on a process of codex-acp.
    if (try acpUsed(d, a)) {
        var failure: Why = .{};
        const quota = acpQuota(d, a, account, &failure) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("codex-acp did not tell the usage limits of the account {s} {s}", .{ account, failure.text });
                return why.fail(a, NOT_READ, .{});
            },
        };
        if (quota) |q| return q.limits orelse why.fail(a, NO_LIMITS, .{});
    }
    var failure: Why = .{};
    const answer: ?json.Value = answer: {
        if (sessionsOf(d)) |s| if (try s.readLimitsNow(a, account)) |read| switch (read) {
            .ok => |v| break :answer v,
            .err => |e| {
                failure.text = e;
                break :answer null;
            },
        };
        break :answer readOwnLimits(d, a, account, &failure) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => null,
        };
    };
    const read = answer orelse {
        log("Codex did not tell the usage limits of the account {s} {s}", .{ account, failure.text });
        return why.fail(a, NOT_READ, .{});
    };
    return limits.limitsOf(limits.snapshotOfRead(read), null, util.nowMs()) orelse why.fail(a, NO_LIMITS, .{});
}

// ---- what the Gasho server asks ----------------------------------------------------------------------------------

fn reply(d: *Daemon, request_id: []const u8, result: CommandResult) void {
    d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = result } });
}

/// Answers what the Gasho server asks of a session of Codex that only Claude Code's sessions are asked otherwise. True:
/// taken, and `in` is this area's.
pub fn onMessage(d: *Daemon, in: *hubs.Incoming) bool {
    const s = sessionsOf(d) orelse return false;
    switch (in.msg) {
        inline .@"transcript.get", .@"session.skills", .@"session.interrupt", .@"session.stopTask" => |m| {
            if (!s.has(m.session_id)) return false;
            d.tasks.concurrent(d.io, messageTask, .{ d, in }) catch {
                in.deinit();
            };
            return true;
        },
        .@"session.wake" => |m| {
            if (!s.has(m.session_id)) return false;
            s.wake(m.session_id);
            var r = launched_mod.result(true);
            r.session_id = m.session_id;
            reply(d, m.request_id, r);
        },
        .@"permission.answer" => |m| {
            if (!s.has(m.session_id)) return false;
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            const failed = s.answer(arena.allocator(), m.session_id, m.permission_id, m.decision, m.answers);
            reply(d, m.request_id, if (failed) |text| launched_mod.failed(text) else launched_mod.result(true));
        },
        else => return false,
    }
    in.deinit();
    return true;
}

fn messageTask(d: *Daemon, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    const s = d.codex.sessions.?;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    switch (in.msg) {
        .@"transcript.get" => |m| {
            const page = try s.page(a, m.session_id, m.before, m.limit);
            // The turns are told only to a screen that asks for them; a thread with nothing said has none.
            var turns: ?[]const protocol.TranscriptTurn = null;
            if (m.turns == true and page.why == null) if (d.session.central) |c| {
                turns = reading.titled(c, a, m.session_id, s.knownTurns(a, m.session_id) orelse &.{}) catch return;
            };
            d.hub.send(.{ .@"transcript.page" = .{
                .request_id = m.request_id,
                .session_id = m.session_id,
                .entries = page.entries,
                .start = page.start,
                .total = page.total,
                .@"error" = page.why,
                .turns = turns,
            } });
        },
        .@"session.skills" => |m| reply(d, m.request_id, try s.skills(a, m.session_id)),
        .@"session.interrupt" => |m| reply(d, m.request_id, try s.interrupt(a, m.session_id)),
        .@"session.stopTask" => |m| reply(d, m.request_id, try s.stopTask(a, m.session_id, m.task_id)),
        else => unreachable,
    }
}

// ---- starting, forking, opening again ---------------------------------------------------------------------------

pub const Launch = struct {
    cwd: []const u8,
    name: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    model: ?[]const u8 = null,
    defaults: ?protocol.AgentDefault = null,
    /// The id of the session that runs the command (control.rs: caller_session_id), remembered as its parent as a
    /// session of Claude Code's is.
    launched_by: ?[]const u8 = null,
    chat: bool = false,
    options: managed.StartOptions = .{},
    /// Else the default.
    account: ?[]const u8 = null,
};

fn isDir(io: Io, path: []const u8) Io.Cancelable!bool {
    const stat = Io.Dir.cwd().statFile(io, path, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return false,
    };
    return stat.kind == .directory;
}

fn spawnRefresh(d: *Daemon) void {
    d.tasks.concurrent(d.io, refreshTask, .{d}) catch {};
}

fn refreshTask(d: *Daemon) Io.Cancelable!void {
    d.refreshCodex() catch |e| if (e == error.Canceled) return error.Canceled;
}

/// Starts a session of Codex in `q.cwd`: a new thread of its app-server, at `effort` and on `model` if given (refused
/// when Codex does not offer it), with the `defaults` of agent.defaults that Codex offers (else Codex's own).
pub fn launch(d: *Daemon, a: Allocator, q: Launch) error{ OutOfMemory, Canceled }!CommandResult {
    const io = d.io;
    const dir = try util.resolve(a, q.cwd);
    if (!try isDir(io, dir)) return launched_mod.failed(try std.fmt.allocPrint(a, "フォルダーがありません：{s}", .{dir}));
    var why: Why = .{};
    const checked: ?[]const u8 = checked: {
        const n = q.name orelse break :checked null;
        if (js.trim(n).len == 0) break :checked null;
        break :checked managed.sessionName(a, n, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return launched_mod.failed(why.text),
        };
    };
    // It may have been installed or logged in to since it was last looked for.
    if (codexStatus(d) != .available) d.refreshCodex() catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
    switch (codexStatus(d) orelse return launched_mod.failed("この working server には Codex が入っていません。")) {
        .loginRequired => return launched_mod.failed("Codex にログインしていません。working server で codex login を実行してください。"),
        .available => {},
        else => return launched_mod.failed("Codex の状態を確かめられませんでした。working server で codex login status を実行して確かめてください。"),
    }
    const l = d.session.launched orelse return launched_mod.failed("この working server には Codex が入っていません。");
    const parent: ?protocol.SessionParent = if (q.launched_by) |id| try launch_zig.parentAt(l, a, id) else null;
    // Over codex-acp while the setting codex-acp is on and codex-acp is found; else over the app-server.
    if (try acpSetting(d, a)) {
        if (try machine.detectCodexAcp(a, io, d.cfg.codex_acp_bin)) |version| {
            log("Codex's session starts over codex-acp {s}", .{version});
            return launchAcp(d, a, l, dir, checked, parent, q);
        }
        log("codex-acp is not found ({s}): Codex's session starts over its app-server", .{d.cfg.codex_acp_bin});
    }
    const s = sessionsOf(d).?;
    const started = s.launch(a, .{
        .cwd = dir,
        .name = checked,
        .effort = q.effort,
        .model = q.model,
        .defaults = q.defaults,
        .launched_by = parent,
        .chat = q.chat,
        .options = q.options,
        .account = q.account,
    }, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.Failed => {
            log("could not start a session of Codex {s}", .{why.text});
            spawnRefresh(d);
            return launched_mod.failed(try std.fmt.allocPrint(a, "Codex のセッションを起動できませんでした：{s}", .{why.text}));
        },
    };
    log("started Codex's thread {s} in {s}{s}", .{ started.thread_id, dir, if (q.chat) " as a chat" else "" });
    if (q.chat) try l.chat_folders.add(io, dir);
    launch_zig.refreshFolders(l);
    var r = launched_mod.result(true);
    r.session_id = started.thread_id;
    r.warning = started.warning;
    return r;
}

/// Starts a session of Codex over codex-acp (codex_acp.rs), with the account `q.account` (else the default).
fn launchAcp(
    d: *Daemon,
    a: Allocator,
    l: *launched_mod.Launched,
    dir: []const u8,
    name: ?[]const u8,
    parent: ?protocol.SessionParent,
    q: Launch,
) error{ OutOfMemory, Canceled }!CommandResult {
    var why: Why = .{};
    const started = acp.start(d, a, dir, name, q.effort, q.model, q.defaults, parent, q.chat, q.options, q.account orelse try defaultId(d, a), &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => {
            log("could not start a session of Codex over codex-acp {s}", .{why.text});
            if (std.mem.eql(u8, why.text, codex_acp.LOGIN)) {
                spawnRefresh(d);
                return launched_mod.failed(why.text);
            }
            return launched_mod.failed(try std.fmt.allocPrint(a, "Codex のセッションを起動できませんでした：{s}", .{why.text}));
        },
    };
    log("started Codex's session {s} over codex-acp in {s}{s}", .{ started.session_id, dir, if (q.chat) " as a chat" else "" });
    if (q.chat) try l.chat_folders.add(d.io, dir);
    launch_zig.refreshFolders(l);
    var r = launched_mod.result(true);
    r.session_id = started.session_id;
    r.warning = started.warning;
    return r;
}

/// The name of a fork of `source`: the one asked for, else the session's name (or its folder's) with "のフォーク".
fn forkNamed(a: Allocator, name: ?[]const u8, source: protocol.SessionInfo, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
    const asked = asked: {
        if (name) |n| if (js.trim(n).len > 0) break :asked n;
        var of_name: []const u8 = "";
        if (source.name) |n| of_name = n;
        if (of_name.len == 0) of_name = std.fs.path.basename(source.cwd);
        break :asked try managed.forkName(a, of_name);
    };
    return managed.sessionName(a, asked, why);
}

const FORK_CHROME = "Codex のセッションは、Claude in Chrome つきではフォークできません。";

/// Forks a session of Codex (see CodexSessions.fork), under `name` or the session's name with "のフォーク", with
/// `account` (else the session's). Claude in Chrome is Claude Code's: a copy cannot be asked to have it.
pub fn fork(
    d: *Daemon,
    a: Allocator,
    session_id: []const u8,
    name: ?[]const u8,
    chrome: ?bool,
    account: ?[]const u8,
) error{ OutOfMemory, Canceled }!CommandResult {
    if (chrome == true) return launched_mod.failed(FORK_CHROME);
    const s = sessionsOf(d) orelse return launched_mod.failed("このセッションは見つかりません。");
    const source = for (s.sessions(a)) |x| {
        if (std.mem.eql(u8, x.session_id, session_id)) break x;
    } else return launched_mod.failed("このセッションは見つかりません。");
    const starting = if (d.session.launched) |l| l.starting.begin(d.io, source.cwd) else null;
    defer if (starting) |h| h.end();
    var why: Why = .{};
    const checked = forkNamed(a, name, source, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return launched_mod.failed(why.text),
    };
    const fork_id = s.fork(a, session_id, checked, account, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.Failed => {
            if (std.mem.eql(u8, why.text, sessions_mod.NOTHING_SAID)) return launched_mod.failed(why.text);
            log("could not fork Codex's thread {s} {s}", .{ session_id, why.text });
            return launched_mod.failed(try std.fmt.allocPrint(a, "Codex のセッションをフォークできませんでした：{s}", .{why.text}));
        },
    };
    log("forked Codex's thread {s} as \"{s}\" ({s})", .{ session_id, checked, fork_id });
    var r = launched_mod.result(true);
    r.session_id = fork_id;
    return r;
}

/// Forks a session of Codex over codex-acp (see AgySessions::fork), as `fork` forks one over the app-server.
pub fn forkAcp(
    d: *Daemon,
    a: Allocator,
    session_id: []const u8,
    name: ?[]const u8,
    chrome: ?bool,
    account: ?[]const u8,
) error{ OutOfMemory, Canceled }!CommandResult {
    if (chrome == true) return launched_mod.failed(FORK_CHROME);
    const source = for (acp.sessions(d, a)) |x| {
        if (std.mem.eql(u8, x.session_id, session_id)) break x;
    } else return launched_mod.failed("このセッションは見つかりません。");
    const starting = if (d.session.launched) |l| l.starting.begin(d.io, source.cwd) else null;
    defer if (starting) |h| h.end();
    var why: Why = .{};
    const checked = forkNamed(a, name, source, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return launched_mod.failed(why.text),
    };
    const fork_id = acp.fork(d, a, session_id, checked, account, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => {
            log("could not fork Codex's session {s} over codex-acp {s}", .{ session_id, why.text });
            return launched_mod.failed(try std.fmt.allocPrint(a, "Codex のセッションをフォークできませんでした：{s}", .{why.text}));
        },
    };
    log("forked Codex's session {s} over codex-acp as \"{s}\" ({s})", .{ session_id, checked, fork_id });
    if (d.session.launched) |l| launch_zig.refreshFolders(l);
    var r = launched_mod.result(true);
    r.session_id = fork_id;
    return r;
}

const AcpListing = union(enum) {
    listed: acp.Error![]const protocol.PastConversation,
    late: Io.Cancelable!void,
};

fn sleep(io: Io, duration: Io.Duration) Io.Cancelable!void {
    return io.sleep(duration, .awake);
}

/// codex-acp's listing of a folder's threads; none when it takes more than ACP_HISTORY_WAIT.
fn acpHistory(d: *Daemon, a: Allocator, folder: []const u8, subfolders: bool) error{ OutOfMemory, Canceled }![]const protocol.PastConversation {
    var buffer: [2]AcpListing = undefined;
    var select: Io.Select(AcpListing) = .init(d.io, &buffer);
    defer select.cancelDiscard();
    select.concurrent(.listed, acp.historyAs, .{ d, a, folder, subfolders, try defaultId(d, a) }) catch return &.{};
    select.concurrent(.late, sleep, .{ d.io, ACP_HISTORY_WAIT }) catch return &.{};
    return switch (try select.await()) {
        .listed => |x| x catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => &.{},
        },
        .late => &.{},
    };
}

/// Codex's threads among a folder's past conversations; none where Codex cannot be used. They keep Claude Code's
/// waiting only while the app-server is connected, and HISTORY_WAIT at most (see CodexSessions.history). While Codex's
/// sessions start over codex-acp (acpUsed), codex-acp lists them (session/list), in the process of the default account,
/// as Antigravity's are listed: a listing that takes long leaves them out.
pub fn pastConversations(d: *Daemon, a: Allocator, folder: []const u8, subfolders: bool) error{ OutOfMemory, Canceled }![]const protocol.PastConversation {
    if (!available(d)) return &.{};
    const s = sessionsOf(d) orelse return &.{};
    var out: std.ArrayList(protocol.PastConversation) = .empty;
    if (try acpUsed(d, a)) {
        // A thread open over the app-server is listed among the sessions.
        for (try acpHistory(d, a, folder, subfolders)) |c| {
            if (!s.has(c.session_id)) try out.append(a, c);
        }
        return out.items;
    }
    for (try s.history(a, folder, subfolders, history.HISTORY_LIMIT, HISTORY_WAIT)) |thread| {
        const c = try history.codexConversation(a, thread) orelse continue;
        // A thread that runs over codex-acp is listed among the sessions, not again among the past conversations.
        if (!acp.has(d, c.session_id)) try out.append(a, c);
    }
    return out.items;
}

/// The folder of the thread being opened again: marked as one a session is starting in, and told whether a chat's.
const Opening = struct {
    d: *Daemon,
    here: ?*@import("../session/starting.zig").Here = null,

    fn chatFolder(ctx: *anyopaque, cwd: []const u8) bool {
        const o: *Opening = @ptrCast(@alignCast(ctx));
        const l = o.d.session.launched orelse return false;
        if (o.here) |h| h.end();
        o.here = l.starting.begin(o.d.io, cwd);
        return l.chat_folders.contains(o.d.io, cwd);
    }

    fn isChatFolder(ctx: *anyopaque, cwd: []const u8) bool {
        const o: *Opening = @ptrCast(@alignCast(ctx));
        const l = o.d.session.launched orelse return false;
        return l.chat_folders.contains(o.d.io, cwd);
    }
};

/// Opens a thread of Codex among a folder's past conversations again (see CodexSessions.reopen), with `account` (else
/// the default).
pub fn resumeThread(d: *Daemon, a: Allocator, thread_id: []const u8, account: ?[]const u8) error{ OutOfMemory, Canceled }!CommandResult {
    var r = launched_mod.result(true);
    // A thread that runs over codex-acp is not opened again over the app-server too.
    if (acp.has(d, thread_id)) {
        acp.wake(d, thread_id);
        r.session_id = thread_id;
        return r;
    }
    const s = sessionsOf(d) orelse return launched_mod.failed(history.NO_RECORD);
    if (!available(d)) return launched_mod.failed(history.NO_RECORD);
    var opening: Opening = .{ .d = d };
    defer if (opening.here) |h| h.end();
    var why: Why = .{};
    // Over codex-acp (session/load) while Codex's sessions start over it: a thread started over the app-server goes on
    // there too, as it is the same thread of Codex.
    if (try acpUsed(d, a)) {
        const chat_folder: acp.ChatFolder = .{ .ctx = &opening, .call = Opening.isChatFolder };
        const id = acp.reopen(d, a, thread_id, chat_folder, account orelse try defaultId(d, a), &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("could not open Codex's thread {s} again over codex-acp {s}", .{ thread_id, why.text });
                return launched_mod.failed(why.text);
            },
        };
        log("opened Codex's thread {s} again over codex-acp", .{id});
        if (d.session.launched) |l| launch_zig.refreshFolders(l);
        r.session_id = id;
        return r;
    }
    // Its folder is known once Codex has told it, right before the thread is opened there.
    const id = s.reopen(a, thread_id, .{ .ctx = &opening, .call = Opening.chatFolder }, account, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.Failed => {
            log("could not open Codex's thread {s} again {s}", .{ thread_id, why.text });
            return launched_mod.failed(why.text);
        },
    };
    log("opened Codex's thread {s} again", .{id});
    r.session_id = id;
    return r;
}

// ---- inputs, names, plugins --------------------------------------------------------------------------------------

/// An input to a session of Codex, with its files (a message, a command for the shell after "!", or "/compact"), and
/// with one of Codex's models and effort levels, its Fast and its Plan to switch to. What only Claude Code can switch
/// stays as it is. A text that starts with "!" runs in the shell only when typed in Gasho's screen: from the control
/// socket it goes to the model as a message, as it did before Codex's sessions had the shell, so that a model in
/// Codex's sandbox cannot run commands outside it through `gasho-daemon session send`.
pub fn input(
    d: *Daemon,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    text: []const u8,
    switches: input_zig.Switches,
    files: []const protocol.InputFile,
    from: input_zig.InputFrom,
) error{ OutOfMemory, Canceled }!CommandResult {
    const body = js.trim(text);
    if (body.len == 0 and files.len == 0) return launched_mod.failed("入力が空です。");
    if (util.jsLen(body) > input_zig.MAX_INPUT) return launched_mod.failed(input_zig.TOO_LONG);
    const shell = from == .screen;
    if (shell) if (managed.shellInputProblem(body, files.len)) |refused| return launched_mod.failed(refused);
    var unapplied: std.ArrayList(protocol.SwitchField) = .empty;
    if (switches.model != null) try unapplied.append(a, .model);
    if (switches.effort != null) try unapplied.append(a, .effort);
    if (switches.ultracode != null) try unapplied.append(a, .ultracode);
    var given: sessions_mod.Input = .{
        .id = if (request_id.len > 0) request_id else null,
        .text = body,
        .model = switches.agent_model,
        .effort = switches.agent_effort,
        .shell = shell,
        .simplify = switches.simplify,
        .fast = switches.fast,
        .plan = switches.plan,
        .goal = switches.goal,
        .orchestration = switches.orchestration,
    };
    if (files.len > 0) {
        // Every file is mentioned as @path on a line of its own, as Claude Code's are (the screen shows such lines as
        // the files sent), and Codex opens it by that path. Only an image Codex can see goes as an image as well: given
        // a file it cannot read as one, Codex only answers that it cannot.
        const l = d.session.launched orelse return launched_mod.failed("このセッションは見つかりません。");
        var why: Why = .{};
        const paths = input_zig.saveAttachments(l, a, session_id, files, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return launched_mod.failed(why.text),
        };
        var images: std.ArrayList([]const u8) = .empty;
        var mentions: std.ArrayList([]const u8) = .empty;
        for (paths) |p| {
            if (viewableImage(d.io, p)) try images.append(a, p);
            try mentions.append(a, try std.fmt.allocPrint(a, "@{s}", .{p}));
        }
        given.images = images.items;
        const joined = try std.mem.join(a, "\n", mentions.items);
        given.text = if (body.len == 0) joined else if (joined.len == 0) body else try std.fmt.allocPrint(a, "{s}\n\n{s}", .{ body, joined });
    }
    const s = sessionsOf(d) orelse return launched_mod.failed("このセッションは見つかりません。");
    var r = try s.input(a, session_id, given);
    if (r.ok and unapplied.items.len > 0) {
        if (r.unapplied) |more| try unapplied.appendSlice(a, more);
        r.unapplied = unapplied.items;
    }
    return r;
}

/// Whether the file is an image Codex can see (PNG, JPEG, GIF or WebP), by its first bytes: its name may say
/// otherwise.
pub fn viewableImage(io: Io, file: []const u8) bool {
    var buf: [12]u8 = undefined;
    const f = Io.Dir.cwd().openFile(io, file, .{}) catch return false;
    defer f.close(io);
    const n = f.readPositionalAll(io, &buf, 0) catch return false;
    const head = buf[0..n];
    return std.mem.startsWith(u8, head, "\x89PNG\r\n\x1a\n") or std.mem.startsWith(u8, head, "\xff\xd8\xff") or
        std.mem.startsWith(u8, head, "GIF87a") or std.mem.startsWith(u8, head, "GIF89a") or
        (std.mem.startsWith(u8, head, "RIFF") and head.len >= 12 and std.mem.eql(u8, head[8..12], "WEBP"));
}

pub fn rename(d: *Daemon, a: Allocator, session_id: []const u8, name: []const u8) error{ OutOfMemory, Canceled }!CommandResult {
    var why: Why = .{};
    const checked = managed.sessionName(a, name, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return launched_mod.failed(why.text),
    };
    const s = sessionsOf(d) orelse return launched_mod.failed("このセッションは見つかりません。");
    return s.rename(a, session_id, checked);
}

/// A session of Codex as a plugin's call gets it (see plugin_session); `run` is where it runs.
pub fn pluginSession(
    d: *Daemon,
    a: Allocator,
    session_id: []const u8,
    run: ?protocol.SessionRunWire,
) error{ OutOfMemory, Canceled }!?protocol.SessionWire {
    const s = sessionsOf(d) orelse return null;
    const info = for (s.sessions(a)) |x| {
        if (std.mem.eql(u8, x.session_id, session_id)) break x;
    } else return null;
    const c = d.session.central orelse return null;
    const details = c.folderDetails(a, info.cwd) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return error.OutOfMemory,
    };
    const found: []const protocol.SessionRepo = details.repos orelse &.{};
    const repos = try a.alloc(protocol.SessionWireReposItem, found.len);
    for (found, repos) |r, *o| o.* = .{ .branch = r.branch, .github = r.github, .path = r.path };
    return .{
        .agent = .codex,
        .cwd = info.cwd,
        .git_branch = info.git_branch,
        .github = info.github,
        .managed = true,
        .name = if (info.name) |n| (if (n.len > 0) n else null) else null,
        .repos = repos,
        .run = run,
        .session_id = session_id,
    };
}

/// The sessions of Codex as the Gasho server is told them (codex_view): a parent by the id it has now, and the inputs
/// waiting, each sent once the thread's turn has ended.
pub fn view(d: *Daemon, a: Allocator, out: *std.ArrayList(protocol.SessionInfo)) Allocator.Error!void {
    const s = sessionsOf(d) orelse return;
    for (s.sessions(a)) |given| {
        var i = given;
        if (d.session.launched) |l| {
            if (i.launched_by) |lb| {
                if (try l.found(a, lb.session_id)) |m| i.launched_by = .{ .session_id = m.session_id, .cwd = lb.cwd };
            }
            const attachments = try l.attachmentsOf(a, i.session_id);
            var queued: std.ArrayList(protocol.WaitingInput) = .empty;
            for (s.waiting(a, i.session_id)) |q| {
                const id = q.id orelse continue;
                try queued.append(a, try input_zig.waitingOf(a, id, q.text, attachments, true));
            }
            i.queued_inputs = queued.items;
        }
        try out.append(a, i);
    }
}
