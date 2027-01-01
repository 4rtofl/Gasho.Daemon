// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the daemon keeps of the sessions Gasho starts (launch.rs's `Launched`), with the parts of launch.rs that
//! keep it: managed.json (load and save), the attachment folders, and the small helpers the other files share. The
//! other files of the write side are launch.zig (starting a Claude Code), input.zig (typing), asleep.zig (hibernation,
//! forks, resume), answering.zig and stopping.zig.
//!
//! `mutex` guards `managed` and every set and map below it, and is held only for short moments: nothing that waits is
//! done with it, and Central.mutex may be taken while it is held, never the other way round.

const std = @import("std");
const accounts_area = @import("../system/accounts_area.zig");
const Accounts = @import("../system/accounts.zig").Accounts;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const osError = @import("../base/why.zig").osError;
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const Central = @import("state.zig").Central;
const reading = @import("reading.zig");
const sessions = @import("sessions.zig");
const terminal = @import("terminal.zig");
const terminal_env = @import("terminal_env.zig");
const managed_zig = @import("managed.zig");
const models = @import("models.zig");
const chat = @import("chat.zig");
const scheduled = @import("scheduled.zig");
const starting = @import("starting.zig");
const session_args = @import("session_args.zig");
const asleep = @import("asleep.zig");
const claude_tmp = @import("claude_tmp.zig");

pub const ManagedSessions = managed_zig.ManagedSessions;
pub const ManagedSession = managed_zig.ManagedSession;
pub const CommandResult = protocol.CommandResult;

/// A CommandResult with nothing in it but `ok`.
pub fn result(ok: bool) CommandResult {
    return .{ .ok = ok };
}

pub fn failed(text: []const u8) CommandResult {
    return .{ .ok = false, .@"error" = text };
}

/// What an input asked to switch that was not, each with why.
pub const Left = struct { field: protocol.SwitchField, why: []const u8 };

/// `r`, of an input that went without the switches `left`.
pub fn without(a: Allocator, r: CommandResult, left: []const Left) Allocator.Error!CommandResult {
    var out = r;
    var fields: std.ArrayList(protocol.SwitchField) = .empty;
    if (r.unapplied) |u| try fields.appendSlice(a, u);
    for (left) |x| {
        try fields.append(a, x.field);
        out.warning = if (out.warning) |w| try std.fmt.allocPrint(a, "{s} {s}", .{ w, x.why }) else x.why;
    }
    if (fields.items.len > 0) out.unapplied = fields.items;
    return out;
}

/// How long the prompt box may take to let go of a text after Enter.
pub const ENTER_WAIT_MS: i64 = 8000;
/// How long a Claude Code started outside Gasho may take to end after SIGTERM.
pub const REMOVE_WAIT_MS: i64 = 8000;

pub const LaunchDefaults = struct {
    effort: ?protocol.EffortLevel = null,
    /// Owned by gpa.
    model: ?[]const u8 = null,
};

/// A set of strings owned by gpa.
pub const Set = struct {
    map: std.array_hash_map.String(void) = .empty,

    pub fn add(s: *Set, gpa: Allocator, k: []const u8) Allocator.Error!bool {
        const found = try s.map.getOrPut(gpa, k);
        if (found.found_existing) return false;
        found.key_ptr.* = gpa.dupe(u8, k) catch |e| {
            _ = s.map.swapRemove(k);
            return e;
        };
        return true;
    }

    pub fn has(s: *const Set, k: []const u8) bool {
        return s.map.contains(k);
    }

    pub fn remove(s: *Set, gpa: Allocator, k: []const u8) bool {
        const e = s.map.fetchSwapRemove(k) orelse return false;
        gpa.free(e.key);
        return true;
    }

    pub fn deinit(s: *Set, gpa: Allocator) void {
        for (s.map.keys()) |k| gpa.free(k);
        s.map.deinit(gpa);
    }
};

/// Times (ms) by a string owned by gpa.
pub const Times = struct {
    map: std.array_hash_map.String(i64) = .empty,

    pub fn put(t: *Times, gpa: Allocator, k: []const u8, v: i64) Allocator.Error!void {
        const found = try t.map.getOrPut(gpa, k);
        if (!found.found_existing) {
            found.key_ptr.* = gpa.dupe(u8, k) catch |e| {
                _ = t.map.swapRemove(k);
                return e;
            };
        }
        found.value_ptr.* = v;
    }

    pub fn get(t: *const Times, k: []const u8) ?i64 {
        return t.map.get(k);
    }

    pub fn remove(t: *Times, gpa: Allocator, k: []const u8) ?i64 {
        const e = t.map.fetchSwapRemove(k) orelse return null;
        gpa.free(e.key);
        return e.value;
    }

    pub fn deinit(t: *Times, gpa: Allocator) void {
        for (t.map.keys()) |k| gpa.free(k);
        t.map.deinit(gpa);
    }
};

pub const Launched = struct {
    gpa: Allocator,
    io: Io,
    d: *Daemon,
    c: *Central,
    /// The terminals of this machine when the daemon made them itself (tests give their own `terminals`).
    own_terminals: ?*terminal.SessionTerminals = null,
    terminals: terminal.SessionTerminal,
    mutex: Io.Mutex = .init,
    managed: ManagedSessions,
    /// One write of managed.json at a time.
    save_lock: Io.Mutex = .init,
    /// The PIDs of the Claude Codes Gasho is starting or has started in this run, and of one it is removing, until
    /// they end and `claude agents` no longer lists them.
    own_pids: std.array_hash_map.Auto(i64, void) = .empty,
    /// The terminals that something types into now.
    flushing: Set = .{},
    /// When each session was last asked to stop, by session id (ms; stopping.zig).
    last_stop: Times = .{},
    /// Until when input must wait (ms).
    settle_until: Times = .{},
    /// The terminals whose last input typed from Gasho was a slash command, and when (ms).
    command_typed: Times = .{},
    /// When Claude was last seen working in each session, by session id (ms).
    worked_at: Times = .{},
    /// The terminals whose waiting input is held back by Claude Code's question about resuming.
    resume_blocked: Set = .{},
    launch_defaults: LaunchDefaults = .{},
    /// The screen tools: their keys, grants and questions. Null until the hub exists.
    screens: ?*@import("screen_tools.zig").ScreenTools = null,
    /// The calls of worktree.name waiting for worktree.nameResult, by request id (control_session.zig).
    namings: std.array_hash_map.String(*@import("control_session.zig").Naming) = .empty,
    /// What every launch of Codex starts with (agent.defaults), in `agent_defaults_arena`.
    agent_defaults: protocol.AgentDefaults = .{},
    agent_defaults_arena: std.heap.ArenaAllocator,
    /// The sessions a /rename from the first message has been sent to, or is being typed into (daemon/busy.rs's
    /// title_sent).
    title_sent: Set = .{},
    /// The conversations being opened again, and until when that may take (ms).
    claude_tmp_opening: Times = .{},
    /// Set from when follow_new_ids gives a session its new id until the refresh has it.
    following_new_ids: std.atomic.Value(bool) = .init(false),
    /// The status line's and the hooks' commands of the sessions, chosen at the first launch (`commands_arena`).
    commands: ?session_args.SessionCommands = null,
    commands_mutex: Io.Mutex = .init,
    commands_arena: std.heap.ArenaAllocator,
    /// The terminal host, whose relay and hook the sessions run.
    native_host: []const u8,
    /// The plugin the sessions are started with.
    plugin_dir: ?[]const u8 = null,
    /// The gasho-daemon that runs Gasho's MCP server for the sessions; null in the tests.
    mcp_program: ?[]const u8 = null,
    /// The keys of the screen tools (screen_tools.zig), and whether there is a Senju to use them on.
    screen_keys: ?session_args.ScreenKeys = null,
    screen_ready: std.atomic.Value(bool) = .init(false),
    enter_wait_ms: i64 = ENTER_WAIT_MS,
    end_wait_ms: i64 = REMOVE_WAIT_MS,
    chat_folders: chat.ChatFolders,
    scheduled: scheduled.Scheduled,
    starting: starting.Starting,
    /// What the automations need of the sessions that stopped (the system area's).
    automations: @import("stopped.zig").Automations = @import("stopped.zig").none,
    /// The model names, and the /model pickers that may still open (models.rs).
    names: models.Names,
    /// The sessions that sleep and come back, and the forks.
    asleep: asleep.Asleep,
    /// Holds the paths above.
    arena: std.heap.ArenaAllocator,

    /// `terminals` null: this machine's, made here.
    pub fn create(c: *Central, terminals: ?terminal.SessionTerminal, native_host: []const u8) !*Launched {
        const gpa = c.gpa;
        const io = c.io;
        const d = c.d;
        const l = try gpa.create(Launched);
        errdefer gpa.destroy(l);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        const dir = d.cfg.state_dir;
        var own: ?*terminal.SessionTerminals = null;
        const term = terminals orelse term: {
            const env = try terminal_env.ownCleanEnv(a);
            const st = try gpa.create(terminal.SessionTerminals);
            errdefer gpa.destroy(st);
            st.* = .{
                .gpa = gpa,
                .built_in = try terminal.Terminals.init(gpa, io, try terminal.terminalsDir(a, dir), env, native_host, true),
                .zellij = .{ .io = io, .env = env },
            };
            own = st;
            break :term st.terminal();
        };
        const file = try std.fs.path.join(a, &.{ dir, "managed.json" });
        l.* = .{
            .gpa = gpa,
            .io = io,
            .d = d,
            .c = c,
            .own_terminals = own,
            .terminals = term,
            .managed = try ManagedSessions.init(gpa, file),
            .agent_defaults_arena = .init(gpa),
            .commands_arena = .init(gpa),
            .native_host = try a.dupe(u8, native_host),
            .chat_folders = try chat.ChatFolders.load(gpa, io, try std.fs.path.join(a, &.{ dir, "chat-folders.json" })),
            .scheduled = try scheduled.Scheduled.load(gpa, io, try std.fs.path.join(a, &.{ dir, "scheduled-messages.json" }), util.nowMs()),
            .starting = .init(gpa),
            .names = .init(gpa),
            .asleep = .init(gpa),
            .arena = undefined,
        };
        l.arena = arena;
        return l;
    }

    pub fn destroy(l: *Launched) void {
        const gpa = l.gpa;
        l.managed.deinit();
        l.namings.deinit(gpa);
        l.own_pids.deinit(gpa);
        l.flushing.deinit(gpa);
        l.last_stop.deinit(gpa);
        l.settle_until.deinit(gpa);
        l.command_typed.deinit(gpa);
        l.worked_at.deinit(gpa);
        l.resume_blocked.deinit(gpa);
        l.title_sent.deinit(gpa);
        if (l.launch_defaults.model) |m| gpa.free(m);
        l.agent_defaults_arena.deinit();
        l.claude_tmp_opening.deinit(gpa);
        l.commands_arena.deinit();
        l.chat_folders.deinit();
        l.scheduled.deinit();
        l.starting.deinit();
        l.names.deinit();
        l.asleep.deinit();
        if (l.own_terminals) |st| {
            st.deinit();
            gpa.destroy(st);
        }
        l.arena.deinit();
        gpa.destroy(l);
    }

    pub fn lock(l: *Launched) void {
        l.mutex.lockUncancelable(l.io);
    }

    pub fn unlock(l: *Launched) void {
        l.mutex.unlock(l.io);
    }

    /// The status line's and the hooks' commands (chosen once).
    pub fn sessionCommands(l: *Launched) !session_args.SessionCommands {
        l.commands_mutex.lockUncancelable(l.io);
        defer l.commands_mutex.unlock(l.io);
        if (l.commands) |x| return x;
        const made = try session_args.sessionCommands(l.commands_arena.allocator(), l.io, l.native_host);
        log("status lines and hooks run on {s}", .{made.status_line[0]});
        l.commands = made;
        return made;
    }

    /// A copy in `a` of the record of the session `id` (by the id it has now).
    pub fn record(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!?ManagedSession {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(id) orelse return null;
        return try clone(a, m.*);
    }

    /// The record `ManagedSessions::find` gives (also by an earlier id), copied into `a`.
    pub fn found(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!?ManagedSession {
        l.lock();
        defer l.unlock();
        const m = l.managed.find(id) orelse return null;
        return try clone(a, m.*);
    }

    pub fn has(l: *Launched, id: []const u8) bool {
        l.lock();
        defer l.unlock();
        return l.managed.has(id);
    }

    /// Saves managed.json: one write at a time, each of the sessions as they are when it runs.
    pub fn save(l: *Launched) void {
        l.trySave() catch |e| {
            var arena: std.heap.ArenaAllocator = .init(l.gpa);
            defer arena.deinit();
            log("could not save {s} {s}", .{ l.managed.file, osError(arena.allocator(), e) catch "" });
        };
    }

    /// Saves managed.json as `save` does, and tells whether that worked.
    pub fn trySave(l: *Launched) !void {
        l.save_lock.lockUncancelable(l.io);
        defer l.save_lock.unlock(l.io);
        var arena: std.heap.ArenaAllocator = .init(l.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var ran: std.ArrayList(Accounts.Ran) = .empty;
        const text = text: {
            l.lock();
            defer l.unlock();
            // A session's earlier conversations (before /clear) first: one may be a session of its own by now.
            const all = try l.managed.all(a);
            for (all) |m| if (m.previous_ids) |ids| for (ids) |id| {
                try ran.append(a, .{ .session_id = try a.dupe(u8, id), .account = if (m.account) |x| try a.dupe(u8, x) else null });
            };
            for (all) |m| try ran.append(a, .{ .session_id = try a.dupe(u8, m.session_id), .account = if (m.account) |x| try a.dupe(u8, x) else null });
            break :text try l.managed.savedText(a);
        };
        if (accounts_area.of(l.d)) |x| try x.noteConversations(ran.items);
        const file = l.managed.file;
        if (std.fs.path.dirname(file)) |dir| try fs.makeDirs(l.io, dir, 0o700);
        const tmp = try fs.tmpWithPid(a, file);
        try fs.writePrivate(l.io, tmp, text);
        try fs.rename(l.io, tmp, file);
    }

    /// The sessions started before this daemon: those whose Claude Code and terminal still run are kept, and those
    /// hibernated, which stay until they are used (#5).
    pub fn loadManaged(l: *Launched) !void {
        var arena: std.heap.ArenaAllocator = .init(l.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const saved = try managed_zig.readSaved(a, l.io, l.managed.file) orelse return;
        const live = l.terminals.live(a) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => &.{},
        };
        var listed: ?asleep.Listed = null;
        var in_zellij: ?[]const []const u8 = null;
        for (saved) |record_| {
            var m = record_;
            // Also for a fork that ended meanwhile: it can be opened again. Under /clear, the id it was forked under
            // is its first.
            if (m.forkedAt()) |at| {
                const id = if (m.previous_ids) |p| (if (p.len > 0) p[0] else m.session_id) else m.session_id;
                reading.rememberFork(l.c, id, at);
            }
            const pid = m.pid;
            var running = false;
            for (live) |x| {
                if (std.mem.eql(u8, x.name, m.terminal) and x.hello.pid == pid) running = true;
            }
            const keep = keep: {
                if (m.hibernated != null) break :keep true;
                if (m.woken_from != null and !(managed_zig.isAlive(pid) and running)) {
                    // A terminal slow to answer is missing from `live`: its Claude Code still runs, and must not get a
                    // second one.
                    if (listed == null) listed = try asleep.listClaude(l, a, m.account);
                    var there = false;
                    if (managed_zig.isAlive(pid)) {
                        if (listed.?.rows) |rows| {
                            for (rows) |r| there = there or r.pid == pid;
                        } else there = true;
                    }
                    if (!there) {
                        // It ended before the inputs kept for it were typed: they wait for it to come back once more.
                        m.hibernated = m.woken_from;
                        m.woken_from = null;
                    }
                    break :keep true;
                }
                if (!managed_zig.isAlive(pid)) break :keep false;
                if (!m.zellij) break :keep running;
                if (in_zellij == null) {
                    in_zellij = l.terminals.zellijSessions(a) catch &.{};
                }
                for (in_zellij.?) |z| if (std.mem.eql(u8, z, m.terminal)) {
                    l.terminals.useZellij(m.terminal) catch {};
                    break :keep true;
                };
                break :keep false;
            };
            if (keep) {
                l.lock();
                defer l.unlock();
                try l.managed.addLoaded(m);
            } else if (m.inputsRead() > 0) {
                log("{s} ({s}) no longer runs; dropping the {d} input(s) that waited for it", .{ m.name, m.session_id, m.inputsRead() });
            }
        }
        for (try l.hibernatedIds(a)) |id| try asleep.settleHibernated(l, id, live, &listed, a);
        l.save();
        var old: usize = 0;
        var kept: std.array_hash_map.String(void) = .empty;
        {
            l.lock();
            defer l.unlock();
            for (try l.managed.all(a)) |m| {
                if (m.zellij) old += 1;
                const name: ?[]const u8 = if (m.hibernated) |h| h.resuming_in else m.terminal;
                if (name) |n| try kept.put(a, n, {});
            }
        }
        if (old > 0) log("{d} session(s) started by gasho-daemon 0.10 or before still run in zellij; they are used through zellij until they end", .{old});
        // Not closed: a terminal that no record names may still be someone's work (`gasho-daemon attach` shows it).
        for (live) |x| {
            if (!kept.contains(x.name)) log("terminal {s} (pid {d}, {s}) is not one of the sessions Gasho keeps; it is left as it is", .{ x.name, x.hello.pid, x.hello.cwd });
        }
        // One at a time: long conversations take memory to read.
        for (try l.hibernatedIds(a)) |id| try asleep.trackHibernated(l, id);
    }

    /// The sessions started from Gasho that are hibernated, in `a`.
    pub fn hibernatedIds(l: *Launched, a: Allocator) Allocator.Error![]const []const u8 {
        l.lock();
        defer l.unlock();
        var out: std.ArrayList([]const u8) = .empty;
        for (try l.managed.all(a)) |m| {
            if (m.hibernated != null) try out.append(a, m.session_id);
        }
        return out.items;
    }

    pub fn attachmentsOf(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error![]const u8 {
        return std.fs.path.join(a, &.{ l.d.cfg.attachments_dir, session_id });
    }

    /// The attachment folders of a session started from Gasho: of its id, and of the ids it had before /clear.
    pub fn attachmentsOfSession(l: *Launched, a: Allocator, m: *const ManagedSession) Allocator.Error![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        try out.append(a, try l.attachmentsOf(a, m.session_id));
        if (m.previous_ids) |ids| for (ids) |id| try out.append(a, try l.attachmentsOf(a, id));
        return out.items;
    }

    /// The attachment folders whose files a session's conversation may show (media.get): those of a session started
    /// from Gasho, by any id it has had, and those of a session of Codex's, Antigravity's or Qwen Code's. None for any
    /// other session.
    pub fn attachmentDirs(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error![]const []const u8 {
        const other = @import("../agents/daemon.zig").has(l.d, session_id) or
            (if (l.d.codex.sessions) |s| s.cwdOf(a, session_id) != null else false);
        if (other) return a.dupe([]const u8, &.{try l.attachmentsOf(a, session_id)});
        const m = try l.found(a, session_id) orelse return &.{};
        return l.attachmentsOfSession(a, &m);
    }

    /// Removes attachment folders of sessions that are no longer running from Gasho. Codex's sessions keep theirs:
    /// called once they are loaded.
    pub fn pruneAttachments(l: *Launched) !void {
        var arena: std.heap.ArenaAllocator = .init(l.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var dir = Io.Dir.cwd().openDir(l.io, l.d.cfg.attachments_dir, .{ .iterate = true }) catch return;
        defer dir.close(l.io);
        var kept: std.array_hash_map.String(void) = .empty;
        {
            l.lock();
            defer l.unlock();
            for (try l.managed.all(a)) |m| {
                try kept.put(a, m.session_id, {});
                if (m.previous_ids) |ids| for (ids) |id| try kept.put(a, id, {});
            }
        }
        if (l.d.codex.sessions) |s| for (s.sessions(a)) |x| try kept.put(a, x.session_id, {});
        for (@import("../agents/daemon.zig").list(l.d, a)) |x| try kept.put(a, x.session_id, {});
        var it = dir.iterate();
        var gone: std.ArrayList([]const u8) = .empty;
        while (it.next(l.io) catch null) |e| {
            // A file is left as it is (remove_dir_all removes folders, and a link itself).
            if (e.kind != .file and claude_tmp.isSessionId(e.name) and !kept.contains(e.name)) try gone.append(a, try a.dupe(u8, e.name));
        }
        for (gone.items) |name| dir.deleteTree(l.io, name) catch {};
    }
};
