// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Antigravity's sessions in the daemon (daemon/antigravity.rs, 4rtofl/Gasho.Daemon#97): finding agy, starting a
//! session, opening a past conversation again, and what the Gasho server asks of a session (its conversation, inputs,
//! answers, stopping it). The sessions themselves are agy.zig's; what agy cannot do is refused here. Qwen Code's
//! sessions (4rtofl/Gasho.Daemon#235) and Codex's over codex-acp go the same way, as another AgySessions of their own
//! flavor. State of this area is `d.agents` (area.zig).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Daemon = @import("../core/daemon.zig").Daemon;
const hubs = @import("../core/hub.zig");
const settings = @import("../core/settings.zig");
const machine = @import("../core/machine.zig");
const log = @import("../base/log.zig").log;
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const launched_mod = @import("../session/launched.zig");
const launch_zig = @import("../session/launch.zig");
const input_zig = @import("../session/input.zig");
const reading = @import("../session/reading.zig");
const write_side = @import("../session/write_side.zig");
const managed = @import("../session/managed.zig");
const terminal_env = @import("../session/terminal_env.zig");
const session_args = @import("../session/session_args.zig");
const chat_mod = @import("../session/chat.zig");
const history_mod = @import("../session/history.zig");
const install = @import("../system/install.zig");
const codex_daemon = @import("../codex/daemon.zig");
const accounts_area = @import("../system/accounts_area.zig");
const orchestration_state = @import("../system/orchestration_state.zig");
const acp_rpc = @import("../codex/acp_rpc.zig");
const acp_relay = @import("../codex/acp_relay.zig");
const agy = @import("agy.zig");
const pure = @import("agy_pure.zig");
const agy_hooks = @import("agy_hooks.zig");
const agy_usage = @import("agy_usage.zig");

const AgySessions = agy.AgySessions;
const CommandResult = protocol.CommandResult;

/// How often the repository, branch and worktree of the sessions are read again.
pub const DETAILS: Io.Duration = .fromSeconds(15);
/// How often agy and Qwen Code are looked for again.
pub const REFRESH: Io.Duration = .fromSeconds(5 * 60);
/// How long a folder's past conversations wait for an agent's listing.
const HISTORY_WAIT: Io.Duration = .fromSeconds(8);


const NOT_INSTALLED = "この working server には Antigravity CLI（agy）が入っていません。https://antigravity.google/ の手順で入れてください。";
const UNKNOWN = "Antigravity の状態を確かめられませんでした。working server の端末で agy models を実行して確かめてください。";
const QWEN_NOT_INSTALLED = "この working server には Qwen Code（qwen）が入っていません。working server の端末で npm install -g @qwen-code/qwen-code を実行して入れてください。";
const QWEN_UNKNOWN = "Qwen Code の状態を確かめられませんでした。working server の端末で qwen --version を実行して確かめてください。";
pub const QWEN_NO_CHAT = "Qwen Code のセッションは、チャットとしては起動できません。";
const NOT_FOUND = "このセッションは見つかりません。";

/// What a session of Antigravity can do from Gasho: switch its thinking level, carry files, offer agy's commands after
/// "/", be told to simplify its replies, be put in Plan, and be given a goal. It has no "!" (agy asks before every
/// command), no work in the background, and is not forked: ACP's session/fork has not been tried with the real agy.
const AGY_OPERATIONS = [_]protocol.AgentOperation{ .effort, .files, .skills, .simplify, .plan, .goal };

fn anyModel(models: ?[]const protocol.AgentModel) bool {
    return if (models) |m| m.len > 0 else false;
}

/// What a session of Antigravity can do: AGY_OPERATIONS, switch the model once agy's models are known, be given the
/// orchestration tools, and be started as a chat.
pub fn agyOperations(a: Allocator, models: ?[]const protocol.AgentModel) Allocator.Error![]const protocol.AgentOperation {
    var ops: std.ArrayList(protocol.AgentOperation) = .empty;
    if (anyModel(models)) try ops.append(a, .model);
    try ops.appendSlice(a, &AGY_OPERATIONS);
    try ops.appendSlice(a, &.{ .orchestration, .chat });
    return ops.items;
}

/// What a session of Qwen Code can do: AGY_OPERATIONS, and switch the model once its models are known. It is not
/// started as a chat, as Qwen Code has no agent of its own with the web only, as agy has, nor given the orchestration
/// tools.
pub fn qwenOperations(a: Allocator, models: ?[]const protocol.AgentModel) Allocator.Error![]const protocol.AgentOperation {
    var ops: std.ArrayList(protocol.AgentOperation) = .empty;
    if (anyModel(models)) try ops.append(a, .model);
    try ops.appendSlice(a, &AGY_OPERATIONS);
    return ops.items;
}

/// The gasho-daemon the hook in agy's hooks file runs: one an update keeps (as `hooks install` writes).
pub fn agyHookProgram(a: Allocator, io: Io) Allocator.Error![]const u8 {
    return install.lastingProgram(a, io);
}

/// The tests' stand-in for the agents' CLIs: the real ones are never run by a test.
pub const Stand = struct {
    ctx: *anyopaque,
    /// Connects to the stand-in of `bin`; null: `bin` is not one of its.
    start: *const fn (
        ctx: *anyopaque,
        bin: []const u8,
        cwd: []const u8,
        args: []const []const u8,
        env: []const proc.EnvVar,
        handler: acp_rpc.Handler,
    ) anyerror!?*acp_rpc.AcpRpc,
    /// The relays' processes (null: the real ones).
    launch: ?acp_relay.Launch = null,
};

/// What the vtable of one flavor's sessions is given.
pub const Parts = struct {
    d: *Daemon,
    flavor: *const agy.Flavor,
    relays: acp_relay.Relays,
    process: acp_relay.ProcessLaunch,

    fn of(ctx: *anyopaque) *Parts {
        return @ptrCast(@alignCast(ctx));
    }

    fn bin(p: *const Parts) []const u8 {
        return switch (p.flavor.kind) {
            .qwen => p.d.cfg.qwen_bin,
            .codex => p.d.cfg.codex_acp_bin,
            else => p.d.cfg.agy_bin,
        };
    }
};

const VTABLE: agy.VTable = .{
    .instructions = instructions,
    .mcpTools = mcpTools,
    .start = startAgent,
    .describe = describe,
    .changed = changed,
    .event = event,
    .append = append,
    .turn = turn,
    .turnEnded = turnEnded,
    .command = commandStarted,
    .loggedOut = loggedOut,
    .modelsChanged = modelsChanged,
};

fn instructions(ctx: *anyopaque, a: Allocator, tools: agy.Tools) []const u8 {
    const p = Parts.of(ctx);
    const plugin_dir = if (p.d.session.launched) |l| l.plugin_dir else null;
    const text = switch (p.flavor.kind) {
        .qwen => session_args.qwenInstructions(a, plugin_dir, tools),
        .codex => session_args.codexInstructions(a, plugin_dir, tools),
        else => session_args.antigravityInstructions(a, plugin_dir, tools),
    };
    return text catch "";
}

fn mcpTools(ctx: *anyopaque) agy.Tools {
    const l = Parts.of(ctx).d.session.launched orelse return .{};
    return launch_zig.mcpTools(l);
}

/// The environment an agent of `kind` runs with, as gasho-daemon starts it or a relay does (acp_relay.rs):
/// gasho-daemon's own (`own`), with its account's (`account_env`, the account's HOME or CODEX_HOME). agy's hooks are
/// told they run in a session of Gasho's (Gasho's hook asks about writes outside the session's folder only in its
/// sessions); a process of codex-acp's chats runs its threads as a chat of Codex runs over the app-server (chat.rs).
pub fn agentEnv(
    a: Allocator,
    kind: protocol.AgentKind,
    own: []const util.EnvVar,
    account_env: []const util.EnvVar,
    chat: bool,
) Allocator.Error![]const util.EnvVar {
    var env: std.ArrayList(util.EnvVar) = .empty;
    try env.appendSlice(a, own);
    try env.appendSlice(a, account_env);
    switch (kind) {
        .codex => if (chat) try env.append(a, chat_mod.codexAcpChatEnv()),
        .qwen => {},
        else => try env.append(a, .{ agy_hooks.SESSION_ENV, "1" }),
    }
    return env.items;
}

/// The agent a session runs: its command and environment (the account's too).
fn agentCommand(
    p: *Parts,
    a: Allocator,
    cwd: []const u8,
    chat: bool,
    account: ?[]const u8,
    rule: []const u8,
    why: *Why,
) agy.Error!agy.AgentCommand {
    const d = p.d;
    var args: []const []const u8 = &.{};
    switch (p.flavor.kind) {
        .codex => {},
        .qwen => {
            var flags: std.ArrayList([]const u8) = .empty;
            try flags.append(a, "--acp");
            if (rule.len > 0) try flags.appendSlice(a, &.{ "--append-system-prompt", rule });
            args = flags.items;
        },
        else => if (chat) {
            chat_mod.prepareAgyChat(a, d.io, cwd, try agyHookProgram(a, d.io)) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Canceled => return error.Canceled,
                else => return why.fail(a, "チャットの設定をフォルダーに書けませんでした：{s}", .{try osError(a, e)}),
            };
            args = chat_mod.agyChatArgs();
        } else {
            args = &.{"acp"};
        },
    }
    // The account's HOME (agy's) or CODEX_HOME (Codex's), its folder made ready. Qwen Code has no accounts.
    const account_env: []const util.EnvVar = switch (p.flavor.kind) {
        .qwen => &.{},
        .codex => if (accounts_area.of(d)) |x| x.prepare(a, .codex, account orelse try x.defaultId(a, .codex)) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => return why.fail(a, "Codex のアカウントのフォルダーを使えませんでした。", .{}),
        } else try codex_daemon.accountEnv(d, a),
        else => accounts_area.agyEnv(d, a, account) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => return why.fail(a, "Antigravity のアカウントのフォルダーを使えませんでした。", .{}),
        },
    };
    const env = try agentEnv(a, p.flavor.kind, try terminal_env.ownCleanEnv(a), account_env, chat);
    const vars = try a.alloc(proc.EnvVar, env.len);
    for (env, vars) |v, *o| o.* = .{ .name = v[0], .value = v[1] };
    return .{ .bin = p.bin(), .args = args, .cwd = cwd, .env = vars };
}

fn startAgent(
    ctx: *anyopaque,
    a: Allocator,
    cwd: []const u8,
    chat: bool,
    account: ?[]const u8,
    rule: []const u8,
    handler: agy.Handler,
    why: *Why,
) agy.Error!*agy.AcpRpc {
    const p = Parts.of(ctx);
    const d = p.d;
    const c = try agentCommand(p, a, cwd, chat, account, rule, why);
    if (d.agents.stand) |stand| {
        const got = stand.start(stand.ctx, c.bin, cwd, c.args, c.env, handler) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return why.fail(a, "{t}", .{e}),
        };
        if (got) |rpc| return rpc;
    }
    return acp_rpc.AcpRpc.spawn(d.gpa, d.io, &d.tasks, a, p.flavor.name, c.bin, c.args, cwd, c.env, handler, why);
}

fn relayOn(ctx: *anyopaque) bool {
    const d = Parts.of(ctx).d;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const s = settings.read(arena.allocator(), d.io, d.cfg.state_dir) catch return false;
    return s.acp_relay;
}

fn relayCommand(
    ctx: *anyopaque,
    a: Allocator,
    cwd: []const u8,
    chat: bool,
    account: ?[]const u8,
    rule: []const u8,
    why: *Why,
) agy.Error!agy.AgentCommand {
    return agentCommand(Parts.of(ctx), a, cwd, chat, account, rule, why);
}

fn inOwnScope(ctx: *anyopaque, a: Allocator, name: []const u8, command: []const []const u8) error{ Failed, OutOfMemory, Canceled }![]const []const u8 {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    const l = d.session.launched orelse return command;
    return l.terminals.inOwnScope(a, name, command) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => error.Canceled,
        else => error.Failed,
    };
}

fn describe(ctx: *anyopaque, a: Allocator, cwd: []const u8) Io.Cancelable!?agy.Folder {
    const c = Parts.of(ctx).d.session.central orelse return null;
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
    if (Parts.of(ctx).d.session.central) |c| c.emitSessions();
}

fn event(ctx: *anyopaque, ev: protocol.HookEvent) void {
    const d = Parts.of(ctx).d;
    if (d.session.central) |c| {
        if (std.mem.eql(u8, ev.event, "UserPromptSubmit")) {
            c.turnStarted(ev.session_id);
        } else if (std.mem.eql(u8, ev.event, "Stop") or std.mem.eql(u8, ev.event, "StopFailure")) {
            // agy ends a turn that stops at a usage limit as one that is done.
            write_side.subtaskStopped(c, ev.session_id);
            write_side.commanderEnded(c, ev.session_id, true);
        }
    }
    d.hub.send(.{ .hook = .{ .event = ev } });
}

fn append(ctx: *anyopaque, id: []const u8, entries: []const protocol.TranscriptEntry) void {
    Parts.of(ctx).d.hub.sendGained(.{ .@"transcript.append" = .{ .session_id = id, .entries = entries } });
}

fn turn(ctx: *anyopaque, id: []const u8, t: protocol.TranscriptTurn) void {
    if (Parts.of(ctx).d.session.central) |c| reading.tellTurn(c, id, t);
}

fn turnEnded(ctx: *anyopaque, id: []const u8, reply_: []const u8) void {
    if (Parts.of(ctx).d.session.central) |c| reading.titleAgentTurn(c, id, reply_);
}

fn commandStarted(ctx: *anyopaque, id: []const u8, text: []const u8) void {
    const c = Parts.of(ctx).d.session.central orelse return;
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    c.commandStarted(arena.allocator(), id, text) catch |e| log("a task failed: {t}", .{e});
}

fn loggedOut(ctx: *anyopaque, account: ?[]const u8) void {
    const p = Parts.of(ctx);
    const d = p.d;
    switch (p.flavor.kind) {
        .antigravity => antigravityLoggedOut(d, account),
        // Codex's login is read again, as for its app-server.
        .codex => {
            log("Codex said it is not logged in ({s})", .{account orelse "the default account"});
            d.tasks.concurrent(d.io, refreshCodexTask, .{d}) catch {};
        },
        else => acpLoggedOut(d, p.flavor),
    }
}

/// agy said it is not logged in (-32000): told at once, without asking agy again. That of an account other than the
/// default is read again.
fn antigravityLoggedOut(d: *Daemon, account: ?[]const u8) void {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const id = accounts_area.agyAccount(d, a, account) catch return;
    const default = accounts_area.agyAccount(d, a, null) catch return;
    if (!std.mem.eql(u8, id, default)) {
        log("Antigravity's account {s} is not logged in", .{id});
        d.tasks.concurrent(d.io, refreshAgyAccountsTask, .{d}) catch {};
        return;
    }
    acpLoggedOut(d, &agy.ANTIGRAVITY);
}

fn refreshAgyAccountsTask(d: *Daemon) Io.Cancelable!void {
    const x = accounts_area.of(d) orelse return;
    const changed_ = x.refresh(.antigravity) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return,
    };
    if (changed_) d.emitCapabilities();
}

fn refreshCodexTask(d: *Daemon) Io.Cancelable!void {
    d.refreshCodex() catch |e| if (e == error.Canceled) return error.Canceled;
}

fn modelsChanged(ctx: *anyopaque) void {
    Parts.of(ctx).d.emitCapabilities();
}

// ---- making the sessions ------------------------------------------------------------------------------------------

fn partsOf(d: *Daemon, a: Allocator, flavor: *const agy.Flavor, folder: []const u8, env: []const proc.EnvVar, program: []const u8) !*AgySessions {
    const p = try a.create(Parts);
    p.* = .{
        .d = d,
        .flavor = flavor,
        .relays = undefined,
        .process = .{ .io = d.io, .program = program, .env = env, .scope = .{ .ctx = d, .call = inOwnScope } },
    };
    p.relays = .{
        .gpa = d.gpa,
        .io = d.io,
        .group = &d.tasks,
        .dir = try std.fs.path.join(a, &.{ d.cfg.state_dir, "acp-relays", folder }),
        .launch = if (d.agents.stand) |s| s.launch orelse p.process.launch() else p.process.launch(),
    };
    const file = switch (flavor.kind) {
        .qwen => "qwen-sessions.json",
        .codex => "codex-acp-sessions.json",
        else => "antigravity-sessions.json",
    };
    const launched = d.session.launched;
    return AgySessions.create(d.gpa, d.io, &d.tasks, .{
        .flavor = flavor,
        .file = try std.fs.path.join(a, &.{ d.cfg.state_dir, file }),
        .version = @import("embed").daemon_version,
        .mcp = if (launched) |l| if (l.mcp_program) |m| .{ .program = m, .tools = .{}, .screen = null } else null else null,
        // The screen tools are Claude Code's, Codex's and Antigravity's (4rtofl/Gasho.Epic#782): Qwen Code asks for
        // the calls of MCP servers in its own way, not tried with them.
        .screen_keys = if (flavor.kind == .qwen) null else if (launched) |l| l.screen_keys else null,
        .ctx = p,
        .vtable = &VTABLE,
        // With the setting acp-relay (on unless it is turned off), in a relay of its own (acp_relay.rs).
        .relay = .{ .relays = &p.relays, .on = relayOn, .command = relayCommand },
    });
}

/// acp_parts for the three flavors (`init` of the area).
pub fn create(d: *Daemon) !void {
    const a = d.arena.allocator();
    const own = try terminal_env.ownCleanEnv(a);
    const env = try a.alloc(proc.EnvVar, own.len);
    for (own, env) |v, *o| o.* = .{ .name = v[0], .value = v[1] };
    const program = try install.thisReleaseProgram(a, d.io);
    d.agents.antigravity = try partsOf(d, a, &agy.ANTIGRAVITY, "antigravity", env, program);
    d.agents.qwen = try partsOf(d, a, &agy.QWEN, "qwen", env, program);
    d.agents.codex_acp = try partsOf(d, a, &agy.CODEX, "codex", env, program);
    d.agents.agy_usage = .init(d.gpa, d.io);
}

// ---- the sessions of the three ------------------------------------------------------------------------------------

/// The sessions of Antigravity, of Qwen Code, and of Codex over codex-acp (those made).
pub fn all(d: *Daemon) [3]?*AgySessions {
    return .{ d.agents.antigravity, d.agents.qwen, d.agents.codex_acp };
}

/// The sessions (Antigravity's, Qwen Code's or codex-acp's) that have this session.
pub fn of(d: *Daemon, id: []const u8) ?*AgySessions {
    for (all(d)) |s| if (s) |x| if (x.has(id)) return x;
    return null;
}

pub fn has(d: *Daemon, id: []const u8) bool {
    return of(d, id) != null;
}

/// Every session of the three, in that order (in `a`).
pub fn list(d: *Daemon, a: Allocator) []const protocol.SessionInfo {
    var out: std.ArrayList(protocol.SessionInfo) = .empty;
    for (all(d)) |s| if (s) |x| out.appendSlice(a, x.sessions(a)) catch pure.oom();
    return out.items;
}

pub fn cwdOf(d: *Daemon, a: Allocator, id: []const u8) ?[]const u8 {
    for (all(d)) |s| if (s) |x| if (x.cwdOf(a, id)) |cwd| return cwd;
    return null;
}

pub fn hasTables(d: *Daemon, id: []const u8) bool {
    for (all(d)) |s| if (s) |x| if (x.hasTables(id)) return true;
    return false;
}

pub fn hasG2rusl(d: *Daemon, id: []const u8) bool {
    for (all(d)) |s| if (s) |x| if (x.hasG2rusl(id)) return true;
    return false;
}

pub fn hasNoScreen(d: *Daemon, id: []const u8) bool {
    for (all(d)) |s| if (s) |x| if (x.hasNoScreen(id)) return true;
    return false;
}

/// The sessions as the Gasho server is told them (antigravity_view): a parent by the id it has now.
pub fn view(d: *Daemon, a: Allocator, out: *std.ArrayList(protocol.SessionInfo)) Allocator.Error!void {
    for (list(d, a)) |given| {
        var i = given;
        if (d.session.launched) |l| if (i.launched_by) |lb| {
            if (try l.found(a, lb.session_id)) |m| i.launched_by = .{ .session_id = m.session_id, .cwd = lb.cwd };
        };
        try out.append(a, i);
    }
}

/// Gives the sessions the keys of the screen tools, which are made once every area has been (`start`).
pub fn takeScreenKeys(d: *Daemon) void {
    const l = d.session.launched orelse return;
    for ([_]?*AgySessions{ d.agents.antigravity, d.agents.codex_acp }) |s| if (s) |x| {
        x.o.screen_keys = l.screen_keys;
    };
}

/// Loads the sessions kept from before.
pub fn load(d: *Daemon) !void {
    for (all(d)) |s| if (s) |x| try x.load();
}

pub fn refreshDetails(d: *Daemon) void {
    for (all(d)) |s| if (s) |x| x.refreshDetails() catch return;
}

pub fn hibernateIdle(d: *Daemon, after_ms: i64) Io.Cancelable!void {
    for (all(d)) |s| if (s) |x| try x.hibernateIdle(after_ms);
}

/// Ends what it runs: the agents in relays go on for the gasho-daemon that starts next.
pub fn detachAll(d: *Daemon) void {
    for (all(d)) |s| if (s) |x| x.detachAll() catch {};
}

// ---- finding agy and Qwen Code ------------------------------------------------------------------------------------

fn infoOf(d: *Daemon, flavor: *const agy.Flavor) *?protocol.AgentInfo {
    return if (flavor.kind == .qwen) &d.agents.qwen_info else &d.agents.antigravity_info;
}

/// The state of a flavor's agent, as last found.
pub fn status(d: *Daemon, flavor: *const agy.Flavor) ?protocol.AgentStatus {
    d.agents.mutex.lockUncancelable(d.io);
    defer d.agents.mutex.unlock(d.io);
    return if (infoOf(d, flavor).*) |x| x.status else null;
}

fn available(d: *Daemon, flavor: *const agy.Flavor) bool {
    return status(d, flavor) == .available;
}

fn sameText(a: ?[]const u8, b: ?[]const u8) bool {
    if (a == null or b == null) return a == null and b == null;
    return std.mem.eql(u8, a.?, b.?);
}

/// Keeps what was found (under the mutex), unless a later look overtook this one or it is the same. True when kept.
fn keepFound(d: *Daemon, flavor: *const agy.Flavor, read: u64, found: ?protocol.AgentInfo) bool {
    const qwen = flavor.kind == .qwen;
    const counter = if (qwen) &d.agents.qwen_read else &d.agents.agy_read;
    d.agents.mutex.lockUncancelable(d.io);
    defer d.agents.mutex.unlock(d.io);
    if (read != counter.load(.seq_cst)) return false;
    const slot = infoOf(d, flavor);
    const old = slot.*;
    if ((old == null and found == null) or (old != null and found != null and old.?.status == found.?.status and
        sameText(old.?.version, found.?.version))) return false;
    slot.* = if (found) |f| .{
        .status = f.status,
        .version = if (f.version) |v| d.arena.allocator().dupe(u8, v) catch null else null,
    } else null;
    return true;
}

/// Sets what was found (the tests).
pub fn setFound(d: *Daemon, flavor: *const agy.Flavor, found: ?protocol.AgentInfo) void {
    d.agents.mutex.lockUncancelable(d.io);
    defer d.agents.mutex.unlock(d.io);
    infoOf(d, flavor).* = found;
}

/// Looks for Qwen Code, and tells the Gasho server when what it found changed.
pub fn refreshQwen(d: *Daemon) error{ OutOfMemory, Canceled }!void {
    const read = d.agents.qwen_read.fetchAdd(1, .seq_cst) + 1;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const found = try machine.detectQwen(arena.allocator(), d.io, d.cfg.qwen_bin);
    if (!keepFound(d, &agy.QWEN, read, found)) return;
    if (found) |q| log("Qwen Code {s}: {t}", .{ q.version orelse "(version unknown)", q.status }) else log("Qwen Code is not installed", .{});
    d.emitCapabilities();
}

/// Looks for agy, and tells the Gasho server when what it found changed. `check_login`: asks agy whether it is logged
/// in even when it was before (see detectAntigravity). Its login is the default account's; while the accounts of
/// Antigravity are managed, each is read again too.
pub fn refreshAntigravity(d: *Daemon, check_login: bool) error{ OutOfMemory, Canceled }!void {
    const read = d.agents.agy_read.fetchAdd(1, .seq_cst) + 1;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const before: ?protocol.AgentInfo = before: {
        d.agents.mutex.lockUncancelable(d.io);
        defer d.agents.mutex.unlock(d.io);
        break :before if (d.agents.antigravity_info) |x| try clone(a, x) else null;
    };
    const env: []const util.EnvVar = accounts_area.agyEnv(d, a, null) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => &.{},
    };
    const found = try machine.detectAntigravity(a, d.io, d.cfg.agy_bin, env, before, check_login);
    var accounts_changed = false;
    if (accounts_area.of(d)) |x| {
        if (found != null) {
            accounts_changed = x.refresh(.antigravity) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Canceled => return error.Canceled,
                error.Failed => false,
            };
        } else x.forgetStates(.antigravity);
    }
    if (!keepFound(d, &agy.ANTIGRAVITY, read, found)) {
        if (accounts_changed and read == d.agents.agy_read.load(.seq_cst)) d.emitCapabilities();
        return;
    }
    if (found) |x| log("Antigravity CLI {s}: {t}", .{ x.version orelse "(version unknown)", x.status }) else log("Antigravity CLI is not installed", .{});
    d.emitCapabilities();
}

/// The agent said it is not logged in, or has no model (-32000): told at once, without asking it again.
pub fn acpLoggedOut(d: *Daemon, flavor: *const agy.Flavor) void {
    {
        d.agents.mutex.lockUncancelable(d.io);
        defer d.agents.mutex.unlock(d.io);
        const slot = infoOf(d, flavor);
        if (slot.*) |*a| {
            if (a.status == .loginRequired) return;
            a.status = .loginRequired;
        } else return;
    }
    log("{s} is not logged in, or has no model", .{flavor.name});
    d.emitCapabilities();
}

// ---- what the Gasho server asks -----------------------------------------------------------------------------------

fn reply(d: *Daemon, request_id: []const u8, result: CommandResult) void {
    d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = result } });
}

fn sendPage(d: *Daemon, a: Allocator, acp: *AgySessions, request_id: []const u8, session_id: []const u8, turns: bool, page: anytype) void {
    // The turns are told only to a screen that asks for them.
    var titled: ?[]const protocol.TranscriptTurn = null;
    if (turns and page.why == null) if (d.session.central) |c| {
        titled = reading.titled(c, a, session_id, acp.turns(a, session_id) orelse &.{}) catch return;
    };
    d.hub.send(.{ .@"transcript.page" = .{
        .request_id = request_id,
        .session_id = session_id,
        .entries = page.entries,
        .start = page.start,
        .total = page.total,
        .@"error" = page.why,
        .turns = titled,
    } });
}

/// Answers what the Gasho server asks of a session over ACP. True: taken, and `in` is this area's.
pub fn onMessage(d: *Daemon, in: *hubs.Incoming) bool {
    switch (in.msg) {
        .@"transcript.get" => |m| {
            const acp = of(d, m.session_id) orelse return false;
            // What Gasho let go of is read from the agent first (codex-acp's _session/read); else answered at once.
            if (acp.readsOlder(m.session_id)) {
                d.tasks.concurrent(d.io, pageTask, .{ d, in }) catch in.deinit();
                return true;
            }
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            const a = arena.allocator();
            sendPage(d, a, acp, m.request_id, m.session_id, m.turns == true, acp.page(a, m.session_id, m.before, m.limit));
        },
        .@"session.skills" => |m| {
            const acp = of(d, m.session_id) orelse return false;
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            reply(d, m.request_id, acp.skills(arena.allocator(), m.session_id));
        },
        .@"session.interrupt" => |m| {
            if (!has(d, m.session_id)) return false;
            d.tasks.concurrent(d.io, interruptTask, .{ d, in }) catch in.deinit();
            return true;
        },
        .@"session.stopTask" => |m| {
            const acp = of(d, m.session_id) orelse return false;
            var buf: [128]u8 = undefined;
            const text = std.fmt.bufPrint(&buf, "{s} のセッションには、バックグラウンドの作業の一覧がありません。", .{acp.flavor().name}) catch unreachable;
            reply(d, m.request_id, launched_mod.failed(text));
        },
        .@"session.wake" => |m| {
            const acp = of(d, m.session_id) orelse return false;
            acp.wake(m.session_id);
            var r = launched_mod.result(true);
            r.session_id = m.session_id;
            reply(d, m.request_id, r);
        },
        .@"permission.answer" => |m| {
            const acp = of(d, m.session_id) orelse return false;
            var arena: std.heap.ArenaAllocator = .init(d.gpa);
            defer arena.deinit();
            const at = util.nowMs();
            const failed = acp.answer(arena.allocator(), m.session_id, m.permission_id, m.decision, m.answers);
            // A subtask that a person refused a thing to is not given to a model again: it may be what was refused.
            if (failed == null and m.decision == .deny) if (orchestration_state.of(d)) |o| o.reroutes.refused(m.session_id, at);
            reply(d, m.request_id, if (failed) |text| launched_mod.failed(text) else launched_mod.result(true));
        },
        else => return false,
    }
    in.deinit();
    return true;
}

fn pageTask(d: *Daemon, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    const m = in.msg.@"transcript.get";
    const acp = of(d, m.session_id) orelse return;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const page = try acp.readPage(a, m.session_id, m.before, m.limit);
    sendPage(d, a, acp, m.request_id, m.session_id, m.turns == true, page);
}

fn interruptTask(d: *Daemon, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    const m = in.msg.@"session.interrupt";
    const acp = of(d, m.session_id) orelse return;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    reply(d, m.request_id, acp.interrupt(arena.allocator(), m.session_id));
}

// ---- starting, forking, opening again ---------------------------------------------------------------------------

/// Puts Gasho's hook into agy's hooks file unless the person took it out (agy_hooks::ensure); what to tell them.
fn ensureAgyHook(d: *Daemon, a: Allocator) Allocator.Error!?[]const u8 {
    return agy_hooks.ensure(a, d.io, d.cfg.agy_hooks_file, d.cfg.state_dir, try agyHookProgram(a, d.io));
}

pub const Launch = codex_daemon.Launch;

fn isDir(io: Io, path: []const u8) Io.Cancelable!bool {
    const stat = Io.Dir.cwd().statFile(io, path, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return false,
    };
    return stat.kind == .directory;
}

/// Starts a session of Antigravity (`flavor` Qwen Code's: of it) in `q.cwd`, on `q.model` if given (refused when the
/// agent does not offer it), else on the default one (agent.defaults) that it offers, at the thinking level nearest to
/// `q.effort` if given, else to the default one (else the agent's own). Says why it cannot when the agent is not
/// installed or not logged in, and how to mend it. `q.account`: the account of Antigravity, kept with the session
/// (never as a chat, and with no account, for Qwen Code).
pub fn launch(d: *Daemon, a: Allocator, flavor: *const agy.Flavor, q: Launch) error{ OutOfMemory, Canceled }!CommandResult {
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
    const qwen = flavor.kind == .qwen;
    if (qwen and q.chat) return launched_mod.failed(QWEN_NO_CHAT);
    const account: ?[]const u8 = if (qwen) null else q.account;
    const picked = try accounts_area.agyAccount(d, a, account);
    if (qwen) {
        // Qwen Code says whether it has a model only when a session starts: it is tried then.
        const s = status(d, flavor);
        if (s == null or s.? == .unknown) try refreshQwen(d);
        switch (status(d, flavor) orelse return launched_mod.failed(QWEN_NOT_INSTALLED)) {
            .available, .loginRequired => {},
            else => return launched_mod.failed(QWEN_UNKNOWN),
        }
    } else if (std.mem.eql(u8, picked, try accounts_area.agyAccount(d, a, null))) {
        // It may have been installed or logged in to since it was last looked for.
        if (!available(d, flavor)) try refreshAntigravity(d, true);
        switch (status(d, flavor) orelse return launched_mod.failed(NOT_INSTALLED)) {
            .loginRequired => return launched_mod.failed(pure.LOGIN),
            .available => {},
            else => return launched_mod.failed(UNKNOWN),
        }
    } else if (status(d, flavor) == null) {
        // Another account's login is told by agy itself, when the session starts.
        return launched_mod.failed(NOT_INSTALLED);
    }
    const l = d.session.launched orelse return launched_mod.failed(NOT_INSTALLED);
    const parent: ?protocol.SessionParent = if (q.launched_by) |id| try launch_zig.parentAt(l, a, id) else null;
    // Gasho's hook in agy's hooks file, before agy reads it for the new conversation.
    const hooked = if (qwen) null else try ensureAgyHook(d, a);
    const sessions = (if (qwen) d.agents.qwen else d.agents.antigravity) orelse return launched_mod.failed(NOT_INSTALLED);
    const started = sessions.start(a, .{
        .cwd = dir,
        .name = checked,
        .effort = q.effort,
        .model = q.model,
        .defaults = q.defaults,
        .parent = parent,
        .chat = q.chat,
        .options = q.options,
        .account = if (account != null) picked else null,
    }, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => {
            const text = why.text;
            log("could not start a session of {s} {s}", .{ flavor.name, text });
            if (std.mem.eql(u8, text, pure.LOGIN) or std.mem.eql(u8, text, pure.QWEN_LOGIN) or std.mem.eql(u8, text, pure.QWEN_NO_KEY)) {
                return launched_mod.failed(text);
            }
            return launched_mod.failed(try std.fmt.allocPrint(a, "{s} のセッションを起動できませんでした：{s}", .{ flavor.name, text }));
        },
    };
    log("started {s}'s session {s} in {s}{s}", .{ flavor.name, started.session_id, dir, if (q.chat) " as a chat" else "" });
    if (q.chat) try l.chat_folders.add(io, dir);
    const warning: ?[]const u8 = if (hooked) |h|
        (if (started.warning) |w| try std.fmt.allocPrint(a, "{s}\n{s}", .{ w, h }) else h)
    else
        started.warning;
    launch_zig.refreshFolders(l);
    var r = launched_mod.result(true);
    r.session_id = started.session_id;
    r.warning = warning;
    return r;
}

/// A session of Antigravity or Qwen Code is not forked.
pub fn fork(d: *Daemon, a: Allocator, session_id: []const u8) Allocator.Error!CommandResult {
    const name = if (of(d, session_id)) |x| x.flavor().name else "Antigravity";
    return launched_mod.failed(try std.fmt.allocPrint(a, "{s} のセッションは、フォークできません。", .{name}));
}

const Listing = union(enum) {
    listed: Io.Cancelable![]const protocol.PastConversation,
    late: Io.Cancelable!void,
};

fn sleep(io: Io, duration: Io.Duration) Io.Cancelable!void {
    return io.sleep(duration, .awake);
}

fn historyTask(s: *AgySessions, a: Allocator, folder: []const u8, subfolders: bool) Io.Cancelable![]const protocol.PastConversation {
    return s.history(a, folder, subfolders);
}

/// Antigravity's and Qwen Code's conversations among a folder's past conversations; none of an agent that cannot be
/// used. (Codex's are listed by codex/daemon.zig, over its app-server or codex-acp, once.)
pub fn pastConversations(d: *Daemon, a: Allocator, folder: []const u8, subfolders: bool) error{ OutOfMemory, Canceled }![]const protocol.PastConversation {
    var out: std.ArrayList(protocol.PastConversation) = .empty;
    for ([_]?*AgySessions{ d.agents.antigravity, d.agents.qwen }) |maybe| {
        const s = maybe orelse continue;
        if (!available(d, s.flavor())) continue;
        // The agent is started to list them: a listing that takes long leaves them out.
        var buffer: [2]Listing = undefined;
        var select: Io.Select(Listing) = .init(d.io, &buffer);
        defer select.cancelDiscard();
        select.concurrent(.listed, historyTask, .{ s, a, folder, subfolders }) catch continue;
        select.concurrent(.late, sleep, .{ d.io, HISTORY_WAIT }) catch continue;
        switch (try select.await()) {
            .listed => |x| try out.appendSlice(a, try x),
            .late => {},
        }
    }
    return out.items;
}

const Folders = struct {
    d: *Daemon,

    fn isChatFolder(ctx: *anyopaque, cwd: []const u8) bool {
        const f: *Folders = @ptrCast(@alignCast(ctx));
        const l = f.d.session.launched orelse return false;
        return l.chat_folders.contains(f.d.io, cwd);
    }
};

/// Opens a past conversation of Antigravity or Qwen Code again; null when it is not one of their last listings.
/// `asked`: the account of Antigravity to run it with.
pub fn resumeConversation(d: *Daemon, a: Allocator, session_id: []const u8, asked: ?[]const u8) error{ OutOfMemory, Canceled }!?CommandResult {
    var folders: Folders = .{ .d = d };
    for ([_]?*AgySessions{ d.agents.antigravity, d.agents.qwen }) |maybe| {
        const s = maybe orelse continue;
        if (!available(d, s.flavor())) continue;
        const name = s.flavor().name;
        const account: ?[]const u8 = if (s.flavor().kind == .antigravity) try accounts_area.agyAccount(d, a, asked) else null;
        var why: Why = .{};
        const id = s.reopen(a, session_id, .{ .ctx = &folders, .call = Folders.isChatFolder }, account, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => {
                if (std.mem.eql(u8, why.text, history_mod.NO_RECORD)) continue;
                log("could not open {s}'s conversation {s} again {s}", .{ name, session_id, why.text });
                return launched_mod.failed(why.text);
            },
        };
        log("opened {s}'s conversation {s} again", .{ name, id });
        var r = launched_mod.result(true);
        r.session_id = id;
        return r;
    }
    return null;
}

// ---- inputs, names, plugins --------------------------------------------------------------------------------------

/// The type of an image agy can see (PNG, JPEG, GIF or WebP), by its first bytes: its name may say otherwise.
fn imageType(io: Io, file: []const u8) ?[]const u8 {
    var buf: [12]u8 = undefined;
    const f = Io.Dir.cwd().openFile(io, file, .{}) catch return null;
    defer f.close(io);
    const n = f.readPositionalAll(io, &buf, 0) catch return null;
    const head = buf[0..n];
    if (std.mem.startsWith(u8, head, "\x89PNG\r\n\x1a\n")) return "image/png";
    if (std.mem.startsWith(u8, head, "\xff\xd8\xff")) return "image/jpeg";
    if (std.mem.startsWith(u8, head, "GIF87a") or std.mem.startsWith(u8, head, "GIF89a")) return "image/gif";
    if (std.mem.startsWith(u8, head, "RIFF") and head.len >= 12 and std.mem.eql(u8, head[8..12], "WEBP")) return "image/webp";
    return null;
}

/// Whether the session, of an agent over ACP, is a chat (chat.rs).
pub fn isChat(d: *Daemon, a: Allocator, session_id: []const u8) bool {
    const acp = of(d, session_id) orelse return false;
    for (acp.sessions(a)) |s| {
        if (std.mem.eql(u8, s.session_id, session_id) and s.profile != null) return true;
    }
    return false;
}

/// An input to a session over ACP, with its files: images go as images, other files as links to them (a chat takes
/// images only: it has no tool to read the others with). It switches to one of the agent's models and its thinking
/// levels (`agent_model`, `agent_effort`), or to the thinking level nearest to an effort level of Claude Code's; a
/// model of Claude Code's has no counterpart.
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
    const flavor: ?*const agy.Flavor = if (of(d, session_id)) |x| x.flavor() else null;
    // A text after "!" runs in the shell only when typed in Gasho's screen, as for Codex's app-server (codex.rs).
    const shell = from == .screen and flavor != null and flavor.?.shell;
    if (shell) if (managed.shellInputProblem(body, files.len)) |refused| return launched_mod.failed(refused);
    // Codex's effort levels are its own (agentEffort): Claude Code's is not taken, as over its app-server.
    const codex = flavor != null and flavor.?.kind == .codex;
    var unapplied: std.ArrayList(protocol.SwitchField) = .empty;
    if (codex and switches.effort != null) try unapplied.append(a, .effort);
    if (switches.model != null) try unapplied.append(a, .model);
    if (switches.ultracode != null) try unapplied.append(a, .ultracode);
    if (switches.fast != null) try unapplied.append(a, .fast);
    // codex-acp has no /goal.
    const goal = switches.goal and !codex;
    var given: agy.AgyInput = .{
        .id = if (request_id.len > 0) request_id else null,
        .text = if (goal) try std.fmt.allocPrint(a, "/goal {s}", .{body}) else body,
        .shell = shell,
        .simplify = switches.simplify,
    };
    if (files.len > 0) {
        const l = d.session.launched orelse return launched_mod.failed(NOT_FOUND);
        var why: Why = .{};
        const paths = input_zig.saveAttachments(l, a, session_id, files, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return launched_mod.failed(why.text),
        };
        if (isChat(d, a, session_id)) {
            for (paths) |p| if (imageType(d.io, p) == null) {
                for (paths) |x| Io.Dir.cwd().deleteFile(d.io, x) catch {};
                return launched_mod.failed(chat_mod.AGY_IMAGES_ONLY);
            };
        }
        var images: std.ArrayList(agy.AgyImage) = .empty;
        var named: std.ArrayList([]const u8) = .empty;
        for (paths) |p| {
            if (imageType(d.io, p)) |mime| {
                const bytes = fs.readFile(a, d.io, p) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                    else => return launched_mod.failed(try osError(a, e)),
                };
                const data = try a.alloc(u8, std.base64.standard.Encoder.calcSize(bytes.len));
                _ = std.base64.standard.Encoder.encode(data, bytes);
                try images.append(a, .{ .mime_type = mime, .path = p, .data = data });
            } else try named.append(a, p);
        }
        given.images = images.items;
        given.files = named.items;
    }
    // An effort level this version does not know is left, and said to be.
    if (!codex and switches.effort == .unrecognized) try unapplied.append(a, .effort);
    const switch_: agy.AgySwitch = .{
        .model = switches.agent_model,
        .agent_effort = switches.agent_effort,
        .effort = if (switches.effort) |e| (if (!codex and e != .unrecognized) @tagName(e) else null) else null,
        .plan = switches.plan,
        .orchestration = switches.orchestration,
    };
    const acp = of(d, session_id) orelse return launched_mod.failed(pure.NO_SESSION);
    var r = try acp.input(a, session_id, given, switch_);
    if (!r.ok) return r;
    var left: std.ArrayList(launched_mod.Left) = .empty;
    if (switches.goal and !goal) {
        try left.append(a, .{ .field = .goal, .why = "この Codex（codex-acp）はゴールを使えないため、メッセージとして送りました。" });
    }
    if (unapplied.items.len > 0) {
        if (r.unapplied) |more| try unapplied.appendSlice(a, more);
        r.unapplied = unapplied.items;
    }
    return launched_mod.without(a, r, left.items);
}

pub fn rename(d: *Daemon, a: Allocator, session_id: []const u8, name: []const u8) error{ OutOfMemory, Canceled }!CommandResult {
    var why: Why = .{};
    const checked = managed.sessionName(a, name, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return launched_mod.failed(why.text),
    };
    const acp = of(d, session_id) orelse return launched_mod.failed(pure.NO_SESSION);
    return acp.rename(a, session_id, checked);
}

/// A session over ACP as a plugin's call gets it (see plugin_session); `run` is where it runs.
pub fn pluginSession(
    d: *Daemon,
    a: Allocator,
    session_id: []const u8,
    run: ?protocol.SessionRunWire,
) error{ OutOfMemory, Canceled }!?protocol.SessionWire {
    const acp = of(d, session_id) orelse return null;
    const info = for (acp.sessions(a)) |x| {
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
        .agent = acp.flavor().kind,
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

// ---- usage.get ---------------------------------------------------------------------------------------------------

const AgyRead = struct {
    d: *Daemon,
    account: []const u8,

    fn call(ctx: *anyopaque, a: Allocator) error{ OutOfMemory, Canceled }!agy_usage.Output {
        const r: *AgyRead = @ptrCast(@alignCast(ctx));
        if (accounts_area.of(r.d)) |x| {
            var why: Why = .{};
            const out = x.readAgyUsage(a, r.account, &why) catch |e| switch (e) {
                error.Failed => return .{ .err = why.text },
                error.OutOfMemory => return error.OutOfMemory,
                error.Canceled => return error.Canceled,
            };
            return .{ .ok = out };
        }
        var failure: util.RunError = .{};
        const out = util.run(a, r.d.io, r.d.cfg.agy_bin, &.{ "usage", "--json" }, .{ .timeout_ms = 15_000 }, &failure) catch |e| switch (e) {
            error.Failed => return .{ .err = js.trim(if (failure.stderr.len == 0) failure.message else failure.stderr) },
            else => |other| return other,
        };
        return .{ .ok = out };
    }
};

/// usage.get of Antigravity's account `account` (accounts.rs's read_agy_usage): what `agy usage --json` tells, kept for
/// a while.
pub fn usageLimits(d: *Daemon, a: Allocator, account: []const u8) error{ OutOfMemory, Canceled }!protocol.AntigravityUsage {
    var read: AgyRead = .{ .d = d, .account = account };
    return d.agents.agy_usage.read(a, account, .{ .ctx = &read, .call = AgyRead.call });
}
