// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The daemon itself (daemon.rs): what is one per process, its background tasks, the routing of the Gasho server's
//! messages to the areas (`<area>/area.zig`), and the order of starting and ending.
//!
//! State: there is no one lock. Each owner of state has its own `Io.Mutex`, held only for reading or changing it, never
//! across anything that waits (a child process, a file, the Hub). Core's own is `mutex` below.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const task = @import("../base/task.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const embed = @import("embed");
const config = @import("config.zig");
const machine = @import("machine.zig");
const accounts_area = @import("../system/accounts_area.zig");
const automations_area = @import("../system/automations_area.zig");
const hubs = @import("hub.zig");
const hooks = @import("hooks.zig");
const control = @import("control.zig");
const visual = @import("../visual/area.zig");
const system = @import("../system/area.zig");
const update_area = @import("../system/update_area.zig");
const codex = @import("../codex/area.zig");
const agents = @import("../agents/area.zig");
const session = @import("../session/area.zig");
const repo = @import("../repo/area.zig");
const plugins = @import("../plugins/area.zig");

/// The areas in the order they are started; ended the other way round.
const areas = .{ system, session, repo, codex, agents, visual, plugins };

pub const version = embed.daemon_version;

const agents_refresh: Io.Duration = .fromSeconds(5 * 60);
const memory_refresh: Io.Duration = .fromSeconds(15);

/// What the Gasho server tells that stays until it connects again (launch.rs's defaults, the features it takes, …).
pub const Pushed = enum { hub_features, orchestration_settings };
const pushed_count = @typeInfo(Pushed).@"enum".field_names.len;

pub const Daemon = struct {
    gpa: Allocator,
    io: Io,
    cfg: config.DaemonConfig,
    hub: *hubs.Hub,
    /// The background tasks: canceled when the daemon ends.
    tasks: Io.Group = .init,
    mutex: Io.Mutex = .init,
    /// The last message of each kind (under `mutex`).
    pushed: [pushed_count]?*hubs.Incoming = @splat(null),
    can_launch: bool = false,
    /// What `claude` and `codex` said, and the arena their texts are in (under `mutex`).
    claude: ?machine.ClaudeInfo = null,
    /// Which read of Claude Code is the latest.
    claude_read: std.atomic.Value(u64) = .init(0),
    claude_arena: std.heap.ArenaAllocator,
    codex_info: ?protocol.AgentInfo = null,
    codex_arena: std.heap.ArenaAllocator,
    /// How many times Codex has been looked for: a read that a later one overtook is left.
    codex_read: std.atomic.Value(u64) = .init(0),
    models: ?machine.Models = null,
    /// What `models` points to once it is read again (setModels): kept until the end, as it is read without the lock.
    models_arena: std.heap.ArenaAllocator,
    hook_socket_error: ?[]const u8 = null,
    hook_port_error: ?[]const u8 = null,
    /// Why startHooks returned false.
    start_failure: []const u8 = "",
    /// Lives as long as the daemon: what is read once at the start.
    arena: std.heap.ArenaAllocator,
    hook_server: ?*hooks.Server = null,
    hook_port_server: ?*hooks.Server = null,
    control_server: ?*control.Server = null,

    visual: visual.State = .{},
    system: system.State = .{},
    codex: codex.State = .{},
    agents: agents.State = .{},
    session: session.State = .{},
    repo: repo.State = .{},
    plugins: plugins.State = .{},

    pub fn create(gpa: Allocator, io: Io, cfg: config.DaemonConfig) !*Daemon {
        const d = try gpa.create(Daemon);
        errdefer gpa.destroy(d);
        d.* = .{
            .gpa = gpa,
            .io = io,
            .cfg = cfg,
            .hub = try hubs.Hub.init(gpa, io),
            .claude_arena = .init(gpa),
            .codex_arena = .init(gpa),
            .arena = .init(gpa),
            .models_arena = .init(gpa),
        };
        return d;
    }

    pub fn destroy(d: *Daemon) void {
        inline for (areas) |a| a.deinit(d);
        for (&d.pushed) |*p| if (p.*) |m| m.deinit();
        d.hub.deinit();
        d.claude_arena.deinit();
        d.codex_arena.deinit();
        d.arena.deinit();
        d.models_arena.deinit();
        d.gpa.destroy(d);
    }

    /// Ends the daemon with `code` (from any task).
    pub fn quit(d: *Daemon, code: u8) void {
        d.hub.events.putOneUncancelable(d.io, .{ .quit = code }) catch {};
    }

    /// The last message of a kind that the Gasho server sent on this connection; its `msg` stays valid while `mutex`
    /// is held.
    pub fn pushedLocked(d: *Daemon, kind: Pushed) ?*const protocol.HubToDaemon {
        const m = d.pushed[@backingInt(kind)] orelse return null;
        return &m.msg;
    }

    fn keep(d: *Daemon, kind: Pushed, in: *hubs.Incoming) void {
        d.mutex.lockUncancelable(d.io);
        defer d.mutex.unlock(d.io);
        const slot = &d.pushed[@backingInt(kind)];
        if (slot.*) |old| old.deinit();
        slot.* = in;
    }

    /// Runs until it is told to end; the exit code. Signals are taken from `signals` (see `watchSignals`).
    pub fn run(d: *Daemon, ca: *std.crypto.Certificate.Bundle, signals: ?Io.File) !u8 {
        const io = d.io;
        const gpa = d.gpa;
        const a = d.arena.allocator();
        const cfg = &d.cfg;
        var why: Why = .{};

        log("machine {s}, Gasho server {s}", .{ cfg.machine_id, cfg.hub_url });
        if (config.serverUrl(a, cfg.hub_url, &why)) |server| {
            if (try config.httpNotice(a, server)) |notice| log("{s}", .{notice});
        } else |_| {}
        if (cfg.hook_secret == null) log("GASHO_HOOK_SECRET is not set; hook requests are accepted without a secret", .{});
        d.can_launch = machine.terminalWorks();
        if (!d.can_launch) log("no pseudo-terminal on this machine; sessions cannot be started from Gasho", .{});
        d.models = try machine.readModels(a, io, cfg.state_dir);

        defer d.stop();
        if (signals) |file| try d.tasks.concurrent(io, signalTask, .{ d, file });
        inline for (areas) |area| try area.init(d);
        inline for (areas) |area| try area.start(d);
        try d.tasks.concurrent(io, refreshAgents, .{d});
        try task.every(io, &d.tasks, agents_refresh, refreshAgentsOnce, .{d});

        try d.tasks.concurrent(io, hubs.Hub.run, .{ d.hub, hubs.Hub.Options{
            .url = cfg.hub_url,
            .hello = .{ .hello = .{ .daemon_version = version, .machine_id = cfg.machine_id, .token = cfg.token } },
            .follow = if (cfg.server) |server| .{
                .server = server,
                .ctx = d,
                .discover = discover,
                .daemonUrl = daemonUrlOf,
                .moved = moved,
            } else null,
            .ca = ca,
        } });
        try task.every(io, &d.tasks, memory_refresh, emitMemory, .{d});

        // On trial, a start that fails is recorded for the version before (system/update_area.zig).
        if (!try d.startHooks()) return update_area.failedToStart(d, d.start_failure);
        try d.startControl();
        try update_area.trialStarted(d);

        while (true) {
            const event = d.hub.events.getOne(io) catch return 0;
            switch (event) {
                .ready => d.onReady(),
                .message => |in| d.onHubMessage(in),
                .rejected => |reason| {
                    defer gpa.free(reason);
                    log("the Gasho server rejected this machine ({s}). Its registration was revoked or is unknown;", .{reason});
                    log("register again: gasho-daemon register --server <url> --code <code>", .{});
                    update_area.rejected(d);
                    return 1;
                },
                .quit => |code| return code,
            }
        }
    }

    pub fn stop(d: *Daemon) void {
        if (d.control_server) |s| s.stop();
        d.control_server = null;
        if (d.hook_server) |s| s.stop();
        d.hook_server = null;
        if (d.hook_port_server) |s| s.stop();
        d.hook_port_server = null;
        var i: usize = areas.len;
        inline for (0..areas.len) |_| {
            i -= 1;
            inline for (areas, 0..) |area, n| if (n == i) area.stop(d);
        }
        d.tasks.cancel(d.io);
    }

    // ---- the Gasho server -------------------------------------------------------------------------------------------

    /// The Gasho server connected again: everything it is told of is told again.
    pub fn onReady(d: *Daemon) void {
        {
            // The Gasho server tells its settings again, if it has them.
            d.mutex.lockUncancelable(d.io);
            defer d.mutex.unlock(d.io);
            for (&d.pushed) |*p| if (p.*) |m| {
                m.deinit();
                p.* = null;
            };
        }
        // The order of daemon.rs's on_ready: what the connection before had is given up first, then the lists are told
        // one after another.
        system.onReady(d);
        session.onReady(d);
        codex.onReady(d);
        agents.onReady(d);
        visual.onReady(d);
        if (d.session.central) |c| c.emitSessions();
        d.emitCapabilities();
        automations_area.afterCapabilities(d);
        session.emitScheduledOnReady(d);
        repo.onReady(d);
        if (d.session.central) |c| c.emitTokenDaysOnReady();
        // Hook events kept while disconnected go after the sessions they are of.
        d.hub.flushQueued();
        d.emitMemory();
        // Also tells the Gasho server that this gasho-daemon runs plugins.
        plugins.onReady(d);
    }

    /// Routes a message to the area it is of. The switch names every type: a new one does not compile until it has an
    /// owner.
    pub fn onHubMessage(d: *Daemon, in: *hubs.Incoming) void {
        // A session of Codex's or of the other agents' is theirs, whatever the type.
        if (codex.onHubMessage(d, in)) return;
        if (agents.onHubMessage(d, in)) return;
        const taken = switch (in.msg) {
            .welcome, .unrecognized => false,
            .@"hub.features" => |m| {
                plugins.onHubFeatures(d, m.features);
                return d.keep(.hub_features, in);
            },
            .@"launch.defaults", .@"agent.defaults", .@"worktree.name.result" => session.onHubMessage(d, in),
            .@"orchestration.settings" => return d.keep(.orchestration_settings, in),
            .@"sessions.get" => session.onHubMessage(d, in),
            .@"screen.result", .senju, .@"screen.grant", .@"screen.revoke" => session.onHubMessage(d, in),
            .@"browser.open",
            .@"browser.close",
            .@"browser.show",
            .@"browser.resize",
            .@"browser.tab.add",
            .@"browser.tab.close",
            .@"browser.tab.select",
            .@"browser.navigate",
            .@"browser.history",
            .@"browser.input",
            .@"browser.frame.ack",
            .@"browser.element.get",
            .@"browser.element.reveal",
            .@"browser.marks.set",
            .@"browser.console.get",
            .@"browser.selection.get",
            .@"browser.select.choose",
            .@"browser.ports.get",
            .@"browser.data.clear",
            .@"browser.control",
            .@"browser.install",
            .@"browser.refused",
            => visual.onHubMessage(d, in),
            .@"account.login.start",
            .@"account.login.code",
            .@"account.login.cancel",
            .@"account.logout",
            .@"account.default.set",
            .@"account.api.add",
            .@"automation.set",
            .@"automation.runs",
            .@"automation.create",
            .@"automation.edit",
            .@"automation.remove",
            .@"automation.run",
            .@"automation.chat",
            .@"daemon.update",
            .@"session.handoff",
            => system.onHubMessage(d, in),
            .@"transcript.get",
            .@"usage.get",
            .@"session.skills",
            .@"session.launch",
            .@"session.input",
            .@"session.cancelInput",
            .@"session.rename",
            .@"session.pin",
            .@"session.end",
            .@"session.remove",
            .@"session.interrupt",
            .@"session.stopTask",
            .@"permission.answer",
            .@"session.fork",
            .@"session.history",
            .@"session.resume",
            .@"session.switchAccount",
            .@"session.wake",
            .@"schedule.create",
            .@"schedule.edit",
            .@"schedule.cancel",
            .@"terminal.open",
            .@"terminal.input",
            .@"terminal.resize",
            .@"terminal.close",
            .@"terminal.end",
            .@"terminal.redraw",
            => session.onHubMessage(d, in),
            .@"git.graph.get",
            .@"dir.get",
            .@"file.get",
            .@"media.get",
            .@"github.refs",
            .@"file.write",
            .@"folder.create",
            .@"repo.clone",
            .@"repo.register",
            .@"repo.unregister",
            .@"repo.cloneable",
            .@"worktree.remove",
            => repo.onHubMessage(d, in),
            .plugins,
            .@"plugin.code",
            .@"plugin.request",
            .@"plugin.view.render",
            .@"plugin.view.contributions",
            .@"plugin.view.event",
            .@"plugin.view.close",
            .@"plugin.shared.result",
            .@"plugin.hub.result",
            .@"plugin.asset.get",
            .@"machine.name",
            => plugins.onHubMessage(d, in),
        };
        if (!taken) in.deinit();
    }

    pub fn emitMemory(d: *Daemon) void {
        if (!d.hub.connected()) return;
        var arena: std.heap.ArenaAllocator = .init(d.gpa);
        defer arena.deinit();
        const memory = machine.readMemory(arena.allocator(), d.io) catch return;
        d.hub.send(.{ .memory = .{ .memory = memory orelse return } });
    }

    /// The model names read from a /model picker: the capabilities say them from now on.
    pub fn setModels(d: *Daemon, models: machine.Models) Allocator.Error!void {
        d.mutex.lockUncancelable(d.io);
        defer d.mutex.unlock(d.io);
        d.models = try @import("../base/clone.zig").clone(d.models_arena.allocator(), models);
    }

    pub fn emitCapabilities(d: *Daemon) void {
        if (!d.hub.connected()) return;
        var arena: std.heap.ArenaAllocator = .init(d.gpa);
        defer arena.deinit();
        d.buildCapabilities(arena.allocator()) catch |e| log("could not tell the Gasho server the capabilities: {t}", .{e});
    }

    fn buildCapabilities(d: *Daemon, a: Allocator) !void {
        var m: protocol.DaemonToHub = .{ .capabilities = .{ .can_launch = false, .folders = &.{} } };
        const c = &m.capabilities;
        c.can_follow_hub = d.cfg.server != null;
        {
            d.mutex.lockUncancelable(d.io);
            defer d.mutex.unlock(d.io);
            var found: protocol.MachineAgents = .{};
            if (d.claude) |claude| {
                found.claude = .{
                    .status = claude.status,
                    .version = if (claude.version) |v| try a.dupe(u8, v) else null,
                };
                if (claude.subscription_type) |t| c.claude_subscription_type = try a.dupe(u8, t);
            }
            if (d.codex_info) |x| {
                found.codex = .{ .status = x.status, .version = if (x.version) |v| try a.dupe(u8, v) else null };
            }
            c.agents = found;
            if (d.models) |models| {
                const pro = if (c.claude_subscription_type) |t| std.mem.eql(u8, t, "pro") else false;
                var list: std.ArrayList(protocol.ModelOption) = .empty;
                for (models.options) |o| if (!(pro and std.mem.eql(u8, o.id, "fable"))) try list.append(a, o);
                c.models = list.items;
                c.models_at = models.at;
            }
        }
        inline for (areas) |area| try area.contribute(d, a, c);
        d.hub.send(m);
    }

    // ---- the agents' CLIs -------------------------------------------------------------------------------------------

    fn refreshAgents(d: *Daemon) Io.Cancelable!void {
        d.refreshClaude() catch |e| if (e == error.Canceled) return error.Canceled;
        d.refreshCodex() catch |e| if (e == error.Canceled) return error.Canceled;
    }

    fn refreshAgentsOnce(d: *Daemon) void {
        d.refreshAgents() catch {};
    }

    pub fn refreshClaude(d: *Daemon) !void {
        try d.refreshClaudeCli();
        // The models Claude Code offers each account; told when they, or the accounts taken to be in the Cyber
        // Verification Program by them, changed: also its sessions, which show it.
        const x = accounts_area.of(d) orelse return;
        if (try x.refreshCatalogs(util.nowMs())) {
            d.emitCapabilities();
            if (d.session.central) |c| c.emitSessions();
        }
    }

    fn refreshClaudeCli(d: *Daemon) !void {
        var arena: std.heap.ArenaAllocator = .init(d.gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        const read = d.claude_read.fetchAdd(1, .seq_cst) + 1;
        const accounts = accounts_area.of(d);
        var env: []const util.EnvVar = &.{};
        var claude_json: []const u8 = undefined;
        if (accounts) |x| {
            const default = try x.defaultId(a, .claude);
            env = try x.env(a, .claude, default);
            claude_json = try x.claudeJson(a, default);
        } else claude_json = try std.fs.path.join(a, &.{ util.homeDir(), ".claude.json" });
        const found = try machine.detectClaude(a, d.io, d.cfg.claude_bin, env, claude_json);
        const accounts_changed = if (accounts) |x| try x.refresh(.claude) else false;
        const Took = enum { stale, same, new };
        const took: Took = took: {
            d.mutex.lockUncancelable(d.io);
            defer d.mutex.unlock(d.io);
            // A later read was started meanwhile (another default): it tells.
            if (read != d.claude_read.load(.seq_cst)) break :took .stale;
            if (d.claude) |old| if (old.status == found.status and sameText(old.version, found.version) and
                sameText(old.subscription_type, found.subscription_type)) break :took .same;
            d.claude_arena.deinit();
            d.claude_arena = arena;
            d.claude = found;
            break :took .new;
        };
        if (took != .new) {
            arena.deinit();
            if (took == .same and accounts_changed) d.emitCapabilities();
            return;
        }
        log("Claude Code {s}: {t}", .{ found.version orelse "(version unknown)", found.status });
        d.emitCapabilities();
    }

    /// Looks for Codex again (refresh_codex).
    pub fn refreshCodex(d: *Daemon) !void {
        codex.beforeRefresh(d);
        const read = d.codex_read.fetchAdd(1, .seq_cst) + 1;
        var arena: std.heap.ArenaAllocator = .init(d.gpa);
        errdefer arena.deinit();
        const env = try codex.daemon.accountEnv(d, arena.allocator());
        const found = try machine.detectCodex(arena.allocator(), d.io, d.cfg.codex_bin, env);
        var accounts_changed = false;
        if (accounts_area.of(d)) |x| {
            if (found != null) accounts_changed = try x.refresh(.codex) else x.forgetStates(.codex);
        }
        const Took = enum { stale, same, new };
        const took: Took = took: {
            d.mutex.lockUncancelable(d.io);
            defer d.mutex.unlock(d.io);
            // A later read was started meanwhile (another default): it tells.
            if (read != d.codex_read.load(.seq_cst)) break :took .stale;
            const same = if (d.codex_info) |old|
                (if (found) |new| old.status == new.status and sameText(old.version, new.version) else false)
            else
                found == null;
            if (same) break :took .same;
            d.codex_arena.deinit();
            d.codex_arena = arena;
            d.codex_info = found;
            break :took .new;
        };
        if (took != .new) {
            arena.deinit();
            if (took == .same and accounts_changed) d.emitCapabilities();
            return;
        }
        if (found) |c| {
            log("Codex {s}: {t}", .{ c.version orelse "(version unknown)", c.status });
        } else log("Codex is not installed", .{});
        d.emitCapabilities();
        codex.afterRefresh(d);
    }

    // ---- hooks ------------------------------------------------------------------------------------------------------

    /// Listens on the hook socket and on the port. False: another gasho-daemon runs with this state folder.
    /// False: another gasho-daemon runs with this state folder (`start_failure` says on what).
    pub fn startHooks(d: *Daemon) !bool {
        const a = d.arena.allocator();
        const io = d.io;
        const on: hooks.OnReceived = .{ .ctx = d, .call = onReceived };
        const socket = try hooks.hookSocketOf(a, d.cfg.state_dir, d.cfg.hook_port);
        var why: Why = .{};
        d.hook_server = hooks.startHookSocket(a, d.gpa, io, socket, d.cfg.hook_secret, on, &why) catch |e| switch (e) {
            error.Taken => return d.another(socket),
            error.OutOfMemory => return error.OutOfMemory,
            else => failed: {
                log("no hook will arrive: cannot listen on {s}: {s}", .{ socket, why.text });
                d.hook_socket_error = why.text;
                break :failed null;
            },
        };
        why = .{};
        d.hook_port_server = hooks.startHookPort(a, d.gpa, io, d.cfg.hook_port, d.cfg.hook_secret, on, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => failed: {
                // One from before the hook socket has the port, and this state folder's control socket.
                const file = try control.controlSocketOf(a, d.cfg.state_dir);
                if (answers(io, file)) return d.another(file);
                log("cannot listen on 127.0.0.1:{d}: {s}; the questions and the status lines of the sessions an older gasho-daemon started do not arrive, the other hooks do", .{ d.cfg.hook_port, why.text });
                d.hook_port_error = why.text;
                break :failed null;
            },
        };
        // The relays go to the socket. Not before it is sure that no other gasho-daemon runs with this state folder:
        // one from before the socket takes only the HTTP hooks.
        if (d.hook_socket_error == null) try d.replaceHttpHooks();
        return true;
    }

    /// Makes the HTTP hooks an older "hooks install" wrote into Claude Code's settings the ones that reach the hook
    /// socket. A version on trial does too: when it goes back to one without `hooks relay`, they are HTTP ones again
    /// (hooks.fitHooksToCurrent).
    fn replaceHttpHooks(d: *Daemon) !void {
        const a = d.arena.allocator();
        // The gasho-daemon that stays across updates, as "hooks install" writes it (lastingProgram).
        const program = if (d.system.update.setup) |s|
            try @import("../system/install.zig").lastingProgramOf(a, s.install, s.layout)
        else if (d.session.launched) |l|
            l.mcp_program orelse ""
        else
            "";
        const file = try std.fs.path.join(a, &.{ d.cfg.claude_dir, "settings.json" });
        hooks.replaceHttpHooks(a, d.io, file, program, d.cfg.hook_port, .{});
    }

    fn another(d: *Daemon, file: []const u8) bool {
        d.start_failure = std.fmt.allocPrint(d.arena.allocator(), "another gasho-daemon answers on {s}", .{file}) catch
            "another gasho-daemon answers";
        log("cannot start: {s}", .{d.start_failure});
        return false;
    }

    fn answers(io: Io, file: []const u8) bool {
        const address = Io.net.UnixAddress.init(file) catch return false;
        const stream = address.connect(io) catch return false;
        stream.close(io);
        return true;
    }

    fn onReceived(ctx: *anyopaque, io: Io, arena: Allocator, received: hooks.Received) ?hooks.Hold {
        _ = io;
        const d: *Daemon = @ptrCast(@alignCast(ctx));
        return session.onHook(d, arena, received);
    }

    // ---- the control socket -----------------------------------------------------------------------------------------

    fn startControl(d: *Daemon) !void {
        const a = d.arena.allocator();
        const file = try control.controlSocketOf(a, d.cfg.state_dir);
        var why: Why = .{};
        if (control.startControlServer(d.gpa, d.io, a, file, .{ .context = d, .handle = onControl, .parse_screen = session.parseScreen }, &why)) |s| {
            d.control_server = s;
            log("gasho-daemon session … is answered on {s}", .{file});
        } else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => log("no control socket, so gasho-daemon session … cannot reach this daemon {s}", .{why.text}),
        }
    }

    fn onControl(ctx: *anyopaque, arena: Allocator, req: json.Value) error{ OutOfMemory, Canceled }!json.Value {
        const d: *Daemon = @ptrCast(@alignCast(ctx));
        const op = json.Value.asString(req.get("op")) orelse "";
        if (std.mem.eql(u8, op, "daemon.status")) return update_area.controlStatus(d, arena);
        for ([_]*const fn (*Daemon, Allocator, []const u8, json.Value) ?json.Value{
            visual.onControl, session.onControl, repo.onControl, system.onControl,
        }) |handle| if (handle(d, arena, op, req)) |answer| return answer;
        return control.failure(arena, try std.fmt.allocPrint(arena, "unknown op: {s}", .{op}));
    }

    // ---- where the Gasho server is ----------------------------------------------------------------------------------

    fn discover(ctx: ?*anyopaque, arena: Allocator, io: Io, server: []const u8) hubs.Discovery {
        _ = ctx;
        return switch (config.discoverHub(arena, io, server) catch return .no_answer) {
            .hub => |url| .{ .found = url },
            .not_followed => |n| .{ .not_followed = .{ .to = n.to, .why = n.why.why() } },
            .no_answer => .no_answer,
        };
    }

    fn daemonUrlOf(ctx: ?*anyopaque, arena: Allocator, server: []const u8) ?[]const u8 {
        _ = ctx;
        var why: Why = .{};
        return config.daemonUrl(arena, server, &why) catch null;
    }

    fn moved(ctx: ?*anyopaque, server: []const u8) void {
        const d: *Daemon = @ptrCast(@alignCast(ctx.?));
        var arena: std.heap.ArenaAllocator = .init(d.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        const file = config.credentialsPath(a) catch return;
        if (config.moveServer(a, d.io, file, d.cfg.machine_id, server, &why)) {
            log("{s}: the Gasho server is now {s}", .{ file, server });
        } else |_| log("could not write the Gasho server's new URL: {s}", .{why.text});
    }

    fn signalTask(d: *Daemon, file: Io.File) Io.Cancelable!void {
        var byte: [1]u8 = undefined;
        const n = file.readStreaming(d.io, &.{&byte}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return,
        };
        if (n != 1) return;
        update_area.stoppedBySignal(d);
        d.quit(0);
    }
};

fn sameText(a: ?[]const u8, b: ?[]const u8) bool {
    if (a == null or b == null) return a == null and b == null;
    return std.mem.eql(u8, a.?, b.?);
}

/// The write end of the pipe the signals are told on.
var signal_pipe: std.c.fd_t = -1;

fn onSignal(_: std.posix.SIG) callconv(.c) void {
    _ = std.c.write(signal_pipe, "s", 1);
}

/// SIGTERM and SIGINT write a byte to the pipe whose read end is returned (for `Daemon.run`); null when there is none.
pub fn watchSignals() ?Io.File {
    var fds: [2]std.c.fd_t = undefined;
    if (std.c.pipe(&fds) != 0) return null;
    for (fds) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    signal_pipe = fds[1];
    const action: std.posix.Sigaction = .{
        .handler = .{ .handler = onSignal },
        .mask = std.posix.sigemptyset(),
        .flags = std.posix.SA.RESTART,
    };
    std.posix.sigaction(.TERM, &action, null);
    std.posix.sigaction(.INT, &action, null);
    return .{ .handle = fds[0], .flags = .{ .nonblocking = false } };
}
