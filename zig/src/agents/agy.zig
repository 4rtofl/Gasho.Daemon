// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sessions of the agents run over ACP (antigravity.rs): Antigravity CLI (`agy acp`), Qwen Code (`qwen --acp`) and,
//! with the setting codex-acp, Codex (`codex-acp`). One `AgySessions` per flavor.
//!
//! What they are given is the VTable (AgyOptions); what they give is in the caller's arena. On error.Failed, `why` says
//! why, as antigravity.rs's `Err(String)` does. The methods are here and in agy_start.zig, agy_events.zig and
//! agy_reads.zig.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const clone = @import("../base/clone.zig").clone;
const p = @import("../proto/protocol.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const access_zig = @import("../system/orchestration_access.zig");
const plan_limits = @import("../system/orchestration_limits.zig");
const accounts_codex_acp = @import("../system/accounts/codex_acp.zig");
const acp = @import("../codex/acp_rpc.zig");
const acp_relay = @import("../codex/acp_relay.zig");
const rpc_mod = @import("../codex/rpc.zig");
const codex_limits = @import("../codex/limits.zig");
const thread = @import("../codex/sessions_thread.zig");
const session_args = @import("../session/session_args.zig");
const mcp = @import("../visual/mcp.zig");
const chat_mod = @import("../session/chat.zig");
const js = @import("../base/js.zig");
const orchestration_mod = @import("../system/orchestration.zig");

const start_mod = @import("agy_start.zig");
const events_mod = @import("agy_events.zig");
const reads_mod = @import("agy_reads.zig");

const Value = json.Value;
const oom = pure.oom;
const eq = pure.eq;
const strAt = pure.strAt;

pub const AcpRpc = acp.AcpRpc;
pub const Handler = acp.Handler;
pub const Incoming = rpc_mod.Incoming;
pub const Flavor = pure.Flavor;
pub const ANTIGRAVITY = pure.ANTIGRAVITY;
pub const QWEN = pure.QWEN;
pub const CODEX = pure.CODEX;
pub const Session = session_mod.Session;
pub const AgyInput = session_mod.AgyInput;
pub const AgyImage = session_mod.AgyImage;
pub const AgySwitch = session_mod.AgySwitch;
pub const Tools = mcp.Tools;
pub const GashoMcp = session_args.GashoMcp;
pub const ScreenKeys = session_args.ScreenKeys;
pub const Folder = thread.Folder;
pub const Relays = acp_relay.Relays;
pub const AgentCommand = acp_relay.AgentCommand;
pub const Entry = p.TranscriptEntry;
pub const Launch = start_mod.Launch;
pub const Started = start_mod.Started;

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// The agents in relays (acp_relay.zig), with the setting acp-relay.
pub const AgyRelay = struct {
    relays: *Relays,
    /// The setting acp-relay: whether an agent started now runs in a relay. Read at each start.
    on: *const fn (ctx: *anyopaque) bool,
    /// What `start` runs, for a relay to run it, from the same arguments (but the handler). In `arena`.
    command: *const fn (
        ctx: *anyopaque,
        arena: Allocator,
        cwd: []const u8,
        chat: bool,
        account: ?[]const u8,
        instructions: []const u8,
        why: *Why,
    ) Error!AgentCommand,
};

/// What the daemon gives the sessions.
pub const VTable = struct {
    /// The rule a conversation is started with, as it is when the conversation starts: it depends on the tools of
    /// Gasho's MCP server the conversation is given. In `arena`.
    instructions: *const fn (ctx: *anyopaque, arena: Allocator, tools: Tools) []const u8,
    /// The tools of Gasho's MCP server that a conversation started now is given, with the paragraphs of the rule on them.
    mcpTools: *const fn (ctx: *anyopaque) Tools,
    /// Starts the agent (`agy acp`) in a folder, connected to `handler`; `chat`: as a chat. With the account the session
    /// runs with (the default when null). `instructions`: the rule to start it with, for a flavor that takes it so
    /// (empty for none). The connection's reference is the caller's.
    start: *const fn (
        ctx: *anyopaque,
        arena: Allocator,
        cwd: []const u8,
        chat: bool,
        account: ?[]const u8,
        instructions: []const u8,
        handler: Handler,
        why: *Why,
    ) Error!*AcpRpc,
    /// What is known of a folder (in `arena`); null: nothing is changed.
    describe: *const fn (ctx: *anyopaque, arena: Allocator, cwd: []const u8) Io.Cancelable!?Folder,
    changed: *const fn (ctx: *anyopaque) void,
    event: *const fn (ctx: *anyopaque, event: p.HookEvent) void,
    append: *const fn (ctx: *anyopaque, id: []const u8, entries: []const Entry) void,
    /// A turn that the entries just appended began (transcript.turn).
    turn: *const fn (ctx: *anyopaque, id: []const u8, turn: p.TranscriptTurn) void,
    /// A turn that ended as the agent answered its prompt, with what it said last, to title the turn.
    turnEnded: *const fn (ctx: *anyopaque, id: []const u8, reply: []const u8) void,
    /// A command that a session's agent began to run (run_command's CommandLine), as written.
    command: *const fn (ctx: *anyopaque, id: []const u8, command: []const u8) void,
    /// The agent said it is not logged in: that of the account (null: the default) a session runs with.
    loggedOut: *const fn (ctx: *anyopaque, account: ?[]const u8) void,
    /// The models the agent offers changed (see models).
    modelsChanged: *const fn (ctx: *anyopaque) void,
};

pub const Options = struct {
    /// The agent the sessions run.
    flavor: *const Flavor,
    /// Where the sessions are kept.
    file: []const u8,
    /// gasho-daemon's version, told in initialize.
    version: []const u8,
    /// Gasho's MCP server (`gasho-daemon mcp`), when the program that runs it is known.
    mcp: ?GashoMcp = null,
    /// The keys of the screen tools: without them, no session is given the screen tools.
    screen_keys: ?ScreenKeys = null,
    ctx: *anyopaque,
    vtable: *const VTable,
    /// The relays the agents run in, with the setting acp-relay; null: always gasho-daemon's children.
    relay: ?AgyRelay = null,
};

/// A shared process of the agent (Flavor.shared): its connection and what initialize said it can do.
pub const Proc = struct {
    /// Owned. Null: the default.
    account: ?[]const u8,
    /// A chat of Codex runs in a process of its own, started with the config of a chat.
    chat: bool,
    /// A reference is held.
    rpc: *AcpRpc,
    /// In `arena`.
    caps: Value,
    /// The relay it runs in, with the setting acp-relay.
    relay: ?[]const u8,
    /// Starts (and model readings) under way on it, with no session using it yet.
    starting: usize,
    arena: *std.heap.ArenaAllocator,
};

/// What is kept of a shared process's messages about sessions not known (yet): the latest.
pub const MAX_EARLY = 500;

/// A message kept, of its own.
pub const Heard = struct { arena: *std.heap.ArenaAllocator, incoming: Incoming };

/// What the agent says of a session before it is known here (session/new is answered before the session is added).
pub const Early = struct {
    /// A reference is held.
    rpc: *AcpRpc,
    heard: std.ArrayList(Heard) = .empty,
};

/// The plan's usage limits of an account and the plan its auth/status names.
pub const Account = struct {
    account: ?[]const u8,
    arena: *std.heap.ArenaAllocator,
    limits: ?p.CodexLimits = null,
    plan: ?[]const u8 = null,
};

/// The past conversations as the agent last listed them for a folder, and when.
pub const Listed = struct { at: i64, arena: *std.heap.ArenaAllocator, list: []const Value };

pub fn eqAccount(a: ?[]const u8, b: ?[]const u8) bool {
    const x = a orelse return b == null;
    return if (b) |y| eq(x, y) else false;
}

pub const AgySessions = struct {
    gpa: Allocator,
    io: Io,
    group: *Io.Group,
    o: Options,
    mutex: Io.Mutex = .init,
    saving: Io.Mutex = .init,
    spawning: Io.Mutex = .init,
    exiting: std.atomic.Value(bool) = .init(false),
    // Under `mutex`:
    sessions_: std.array_hash_map.String(*Session) = .empty,
    serial: u64 = 0,
    early: std.ArrayList(Early) = .empty,
    listed: std.array_hash_map.String(Listed) = .empty,
    /// The agent's models as its sessions told them (antigravity-models.json): none until one has run. In `models_arena`.
    known: []const pure.KnownModel = &.{},
    models_arena: std.heap.ArenaAllocator,
    /// The shared processes (Flavor.shared).
    procs: std.ArrayList(Proc) = .empty,
    accounts: std.ArrayList(Account) = .empty,
    /// The conversations being read (entriesOf), by their serials: what the agent gave of them goes there.
    reads: std.array_hash_map.Auto(u64, *Session) = .empty,

    /// `group` runs the sessions' tasks: it must be canceled or awaited before `destroy`, and the connections closed
    /// (detachAll, or closeAll) before that.
    pub fn create(gpa: Allocator, io: Io, group: *Io.Group, o: Options) *AgySessions {
        const s = gpa.create(AgySessions) catch oom();
        s.* = .{ .gpa = gpa, .io = io, .group = group, .o = o, .models_arena = .init(gpa) };
        return s;
    }

    /// Closes the connections of the sessions and of the shared processes (not over relays that detachAll let go of).
    pub fn closeAll(s: *AgySessions) void {
        s.lock();
        defer s.unlock();
        for (s.sessions_.values()) |x| if (x.rpc) |r| r.close();
        for (s.procs.items) |x| x.rpc.close();
        for (s.early.items) |x| x.rpc.close();
    }

    /// After the group is canceled or awaited.
    pub fn destroy(s: *AgySessions) void {
        for (s.sessions_.values()) |x| x.destroy();
        s.sessions_.deinit(s.gpa);
        for (s.reads.values()) |x| x.destroy();
        s.reads.deinit(s.gpa);
        for (s.early.items) |*e| s.freeEarly(e);
        s.early.deinit(s.gpa);
        for (s.procs.items) |x| s.freeProc(x);
        s.procs.deinit(s.gpa);
        for (s.accounts.items) |x| {
            if (x.account) |n| s.gpa.free(n);
            x.arena.deinit();
            s.gpa.destroy(x.arena);
        }
        s.accounts.deinit(s.gpa);
        for (s.listed.keys(), s.listed.values()) |k, v| {
            s.gpa.free(k);
            v.arena.deinit();
            s.gpa.destroy(v.arena);
        }
        s.listed.deinit(s.gpa);
        s.models_arena.deinit();
        s.gpa.destroy(s);
    }

    pub fn lock(s: *AgySessions) void {
        s.mutex.lockUncancelable(s.io);
    }

    pub fn unlock(s: *AgySessions) void {
        s.mutex.unlock(s.io);
    }

    pub fn scratch(s: *AgySessions) std.heap.ArenaAllocator {
        return .init(s.gpa);
    }

    /// Runs `function` in the group.
    pub fn spawn(s: *AgySessions, function: anytype, args: std.meta.ArgsTuple(@TypeOf(function))) bool {
        s.group.concurrent(s.io, function, args) catch |e| {
            log("cannot start work of {s}'s sessions {t}", .{ s.o.flavor.name, e });
            return false;
        };
        return true;
    }

    pub fn changed(s: *AgySessions) void {
        s.o.vtable.changed(s.o.ctx);
    }

    // ---- inner (under the lock) ----

    /// The session `id` while it is the one of `serial`.
    pub fn session(s: *AgySessions, id: []const u8, serial: u64) ?*Session {
        const x = s.sessions_.get(id) orelse return null;
        return if (x.serial == serial) x else null;
    }

    pub fn get(s: *AgySessions, id: []const u8) ?*Session {
        return s.sessions_.get(id);
    }

    /// The session that reads (entriesOf) or runs, whose updates are `id`'s.
    pub fn nextSerial(s: *AgySessions) u64 {
        s.serial += 1;
        return s.serial;
    }

    /// Takes it off the list (the caller destroys it).
    pub fn take(s: *AgySessions, id: []const u8) ?*Session {
        const x = s.sessions_.fetchOrderedRemove(id) orelse return null;
        return x.value;
    }

    pub fn insert(s: *AgySessions, x: *Session) void {
        const gop = s.sessions_.getOrPut(s.gpa, x.saved.session_id) catch oom();
        if (gop.found_existing) gop.value_ptr.*.destroy();
        gop.key_ptr.* = x.saved.session_id;
        gop.value_ptr.* = x;
    }

    fn freeHeard(s: *AgySessions, h: Heard) void {
        h.arena.deinit();
        s.gpa.destroy(h.arena);
    }

    fn freeEarly(s: *AgySessions, e: *Early) void {
        for (e.heard.items) |h| s.freeHeard(h);
        e.heard.deinit(s.gpa);
        e.rpc.unref();
    }

    fn freeProc(s: *AgySessions, x: Proc) void {
        if (x.account) |n| s.gpa.free(n);
        x.rpc.unref();
        x.arena.deinit();
        s.gpa.destroy(x.arena);
    }

    /// Keeps what a starting process says (under the lock).
    pub fn pushEarly(s: *AgySessions, rpc: *AcpRpc) void {
        s.early.append(s.gpa, .{ .rpc = rpc.ref() }) catch oom();
    }

    pub fn earlyOf(s: *AgySessions, rpc: *AcpRpc) ?*Early {
        for (s.early.items) |*e| if (e.rpc == rpc) return e;
        return null;
    }

    /// Keeps a message about a session not known (under the lock).
    pub fn hearEarly(s: *AgySessions, e: *Early, incoming: Incoming) void {
        const arena = s.gpa.create(std.heap.ArenaAllocator) catch oom();
        arena.* = .init(s.gpa);
        const copy = clone(arena.allocator(), incoming) catch oom();
        e.heard.append(s.gpa, .{ .arena = arena, .incoming = copy }) catch oom();
        if (e.heard.items.len > MAX_EARLY) s.freeHeard(e.heard.orderedRemove(0));
    }

    /// Stops keeping what a starting process says, and drops it (under the lock).
    pub fn forgetEarly(s: *AgySessions, rpc: *AcpRpc) void {
        for (s.early.items, 0..) |*e, i| if (e.rpc == rpc) {
            s.freeEarly(e);
            _ = s.early.orderedRemove(i);
            return;
        };
    }

    /// Stops keeping what a starting process says; returns what it said (under the lock). The caller frees each with
    /// `heard`.
    pub fn takeAllEarly(s: *AgySessions, rpc: *AcpRpc) std.ArrayList(Heard) {
        for (s.early.items, 0..) |*e, i| if (e.rpc == rpc) {
            const out = e.heard;
            e.rpc.unref();
            _ = s.early.orderedRemove(i);
            return out;
        };
        return .empty;
    }

    /// Takes what a shared process said of the session `id` before it was known here; what it said of others stays.
    pub fn takeEarly(s: *AgySessions, rpc: *AcpRpc, id: []const u8) std.ArrayList(Heard) {
        var mine: std.ArrayList(Heard) = .empty;
        const e = s.earlyOf(rpc) orelse return mine;
        var i: usize = 0;
        while (i < e.heard.items.len) {
            const about = sessionOf(e.heard.items[i].incoming);
            if (pure.eqOpt(about, id)) {
                mine.append(s.gpa, e.heard.orderedRemove(i)) catch oom();
            } else i += 1;
        }
        return mine;
    }

    /// Hears what was kept, and frees it.
    pub fn hearKept(s: *AgySessions, rpc: *AcpRpc, kept: *std.ArrayList(Heard)) void {
        for (kept.items) |h| {
            events_mod.onIncoming(s, rpc, h.incoming);
            s.freeHeard(h);
        }
        kept.deinit(s.gpa);
    }

    pub fn procOf(s: *AgySessions, rpc: *AcpRpc) ?*Proc {
        for (s.procs.items) |*x| if (x.rpc == rpc) return x;
        return null;
    }

    pub fn procAt(s: *AgySessions, account: ?[]const u8, chat: bool) ?*Proc {
        for (s.procs.items) |*x| if (x.chat == chat and eqAccount(x.account, account)) return x;
        return null;
    }

    /// Replaces the process of the account and `chat` (under the lock). Gives the one before (a reference is the
    /// caller's), to close.
    pub fn putProc(s: *AgySessions, account: ?[]const u8, chat: bool, rpc: *AcpRpc, caps: Value, relay: ?[]const u8, starting: usize) ?*AcpRpc {
        var before: ?*AcpRpc = null;
        for (s.procs.items, 0..) |x, i| if (x.chat == chat and eqAccount(x.account, account)) {
            before = x.rpc.ref();
            s.freeProc(x);
            _ = s.procs.orderedRemove(i);
            break;
        };
        const arena = s.gpa.create(std.heap.ArenaAllocator) catch oom();
        arena.* = .init(s.gpa);
        const a = arena.allocator();
        s.procs.append(s.gpa, .{
            .account = if (account) |n| s.gpa.dupe(u8, n) catch oom() else null,
            .chat = chat,
            .rpc = rpc.ref(),
            .caps = clone(a, caps) catch oom(),
            .relay = if (relay) |r| a.dupe(u8, r) catch oom() else null,
            .starting = starting,
            .arena = arena,
        }) catch oom();
        return before;
    }

    pub fn accountFor(s: *AgySessions, name: ?[]const u8) *Account {
        for (s.accounts.items) |*x| if (eqAccount(x.account, name)) return x;
        const arena = s.gpa.create(std.heap.ArenaAllocator) catch oom();
        arena.* = .init(s.gpa);
        s.accounts.append(s.gpa, .{
            .account = if (name) |n| s.gpa.dupe(u8, n) catch oom() else null,
            .arena = arena,
        }) catch oom();
        return &s.accounts.items[s.accounts.items.len - 1];
    }

    // ---- agents ----

    pub fn handler(s: *AgySessions) Handler {
        return .{ .ctx = s, .call = heard };
    }

    fn heard(ctx: *anyopaque, rpc: *AcpRpc, incoming: Incoming) void {
        const s: *AgySessions = @ptrCast(@alignCast(ctx));
        events_mod.onIncoming(s, rpc, incoming);
    }

    pub const Spawned = struct {
        /// The relay it runs in, if it does (in the arena given).
        relay: ?[]const u8,
        /// The caller's reference.
        rpc: *AcpRpc,
    };

    pub fn spawnAgent(
        s: *AgySessions,
        arena: Allocator,
        cwd: []const u8,
        chat: bool,
        account_name: ?[]const u8,
        instructions: []const u8,
        why: *Why,
    ) Error!Spawned {
        if (s.o.relay) |r| if (r.on(s.o.ctx)) {
            const command = try r.command(s.o.ctx, arena, cwd, chat, account_name, instructions, why);
            var failed: Why = .{};
            if (r.relays.start(arena, s.o.flavor.name, command, s.handler(), &failed)) |started| {
                return .{ .relay = started.name, .rpc = started.rpc };
            } else |e| switch (e) {
                error.OutOfMemory => oom(),
                error.Canceled => return error.Canceled,
                else => log("{s} runs as gasho-daemon's child: {s}", .{ s.o.flavor.name, failed.text }),
            }
        };
        const rpc = try s.o.vtable.start(s.o.ctx, arena, cwd, chat, account_name, instructions, s.handler(), why);
        return .{ .relay = null, .rpc = rpc };
    }

    /// A start (or reading of models) under way on a shared process: while it lasts, the process is not ended for want
    /// of a session; once it is over (`deinit`), the process ends if no session uses it.
    pub const Starting = struct {
        sessions: *AgySessions,
        /// A reference is held.
        rpc: *AcpRpc,

        pub fn deinit(st: Starting) void {
            const s = st.sessions;
            {
                s.lock();
                defer s.unlock();
                if (s.procOf(st.rpc)) |x| x.starting -|= 1;
            }
            s.release(st.rpc);
            st.rpc.unref();
        }
    };

    pub const Running = struct {
        starting: Starting,
        /// agentCapabilities (in the arena given).
        caps: Value,
    };

    /// The account's shared process, started (and initialized) unless it runs.
    pub fn process(s: *AgySessions, arena: Allocator, account_name: ?[]const u8, chat: bool, why: *Why) Error!Running {
        try s.spawning.lock(s.io);
        defer s.spawning.unlock(s.io);
        {
            s.lock();
            defer s.unlock();
            if (s.procAt(account_name, chat)) |x| if (x.rpc.open()) {
                x.starting += 1;
                return .{
                    .starting = .{ .sessions = s, .rpc = x.rpc.ref() },
                    .caps = clone(arena, x.caps) catch oom(),
                };
            };
        }
        // In no folder of a session's: each session says its own.
        const spawned = try s.spawnAgent(arena, "/", chat, account_name, "", why);
        const rpc = spawned.rpc;
        defer rpc.unref();
        var keep = false;
        defer if (!keep) rpc.close();
        // What it says of a session before the session is known here is kept for it (takeEarly).
        {
            s.lock();
            defer s.unlock();
            s.pushEarly(rpc);
        }
        const reply = rpc.request(arena, "initialize", pure.hello(arena, s.o.flavor, s.o.version), pure.OPEN_TIMEOUT) catch |e| {
            s.lock();
            defer s.unlock();
            s.forgetEarly(rpc);
            return e;
        };
        const initialized = switch (reply) {
            .ok => |v| v,
            .err => |e| {
                s.lock();
                defer s.unlock();
                s.forgetEarly(rpc);
                return why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, e)});
            },
        };
        const caps = initialized.get("agentCapabilities") orelse json.empty_object;
        keep = true;
        const before = before: {
            s.lock();
            defer s.unlock();
            break :before s.putProc(account_name, chat, rpc, caps, spawned.relay, 1);
        };
        // One that had ended.
        if (before) |b| {
            b.close();
            b.unref();
        }
        log("started a process of {s} for {s}{s}", .{
            s.o.flavor.name,
            account_name orelse "the default account",
            if (chat) "'s chats" else "",
        });
        // codex-acp tells the plan's usage limits of the account, as Codex's app-server does on each connection.
        if (s.o.flavor.as_codex) if (caps.get("quota")) |q| if (q == .object) s.readAccountLater(rpc, account_name);
        return .{ .starting = .{ .sessions = s, .rpc = rpc.ref() }, .caps = caps };
    }

    fn readAccountLater(s: *AgySessions, rpc: *AcpRpc, account_name: ?[]const u8) void {
        const name: ?[]const u8 = if (account_name) |n| s.gpa.dupe(u8, n) catch oom() else null;
        if (!s.spawn(readAccountTask, .{ s, rpc.ref(), name })) {
            rpc.unref();
            if (name) |n| s.gpa.free(n);
        }
    }

    fn readAccountTask(s: *AgySessions, rpc: *AcpRpc, name: ?[]const u8) Io.Cancelable!void {
        defer rpc.unref();
        defer if (name) |n| s.gpa.free(n);
        try s.readAccount(rpc, name);
    }

    /// The relay a shared process runs in (in `arena`).
    pub fn relayOf(s: *AgySessions, arena: Allocator, rpc: *AcpRpc) ?[]const u8 {
        s.lock();
        defer s.unlock();
        const x = s.procOf(rpc) orelse return null;
        return if (x.relay) |r| arena.dupe(u8, r) catch oom() else null;
    }

    /// Ends the shared process `rpc` when nothing uses it: no session has it, and no start is under way on it.
    pub fn release(s: *AgySessions, rpc: *AcpRpc) void {
        const unused = unused: {
            s.lock();
            defer s.unlock();
            const used = used: {
                for (s.sessions_.values()) |x| if (x.rpcIs(rpc)) break :used true;
                for (s.procs.items) |x| if (x.rpc == rpc and x.starting > 0) break :used true;
                break :used false;
            };
            if (!used) {
                var i: usize = 0;
                while (i < s.procs.items.len) {
                    if (s.procs.items[i].rpc == rpc) {
                        const x = s.procs.orderedRemove(i);
                        s.freeProc(x);
                    } else i += 1;
                }
                s.forgetEarly(rpc);
            }
            break :unused !used;
        };
        if (unused and rpc.open()) {
            log("a process of {s} is no longer used", .{s.o.flavor.name});
            rpc.close();
        }
    }

    // ---- the account's usage limits (as_codex) ----

    /// Reads what codex-acp's process `rpc` of `account` says of the account once it starts: the plan its login names
    /// (auth/status), then the plan's usage limits (quota/status).
    pub fn readAccount(s: *AgySessions, rpc: *AcpRpc, account_name: ?[]const u8) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const status = rpc.request(a, "auth/status", json.empty_object, pure.REQUEST_TIMEOUT) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
        };
        switch (status) {
            .ok => |v| _ = s.takePlan(account_name, v),
            .err => |e| log("codex-acp did not tell the login of its account {s}", .{e.message()}),
        }
        const quota = rpc.request(a, "quota/status", json.empty_object, pure.REQUEST_TIMEOUT) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
        };
        switch (quota) {
            .ok => |v| s.takeQuota(rpc, v, true),
            .err => |e| log("codex-acp did not tell the usage limits of its plan {s}", .{e.message()}),
        }
    }

    /// Keeps the plan auth/status (or auth/status_update) names for `account`; says whether it named one.
    pub fn takePlan(s: *AgySessions, account_name: ?[]const u8, status: Value) bool {
        var arena = s.scratch();
        defer arena.deinit();
        const state = (accounts_codex_acp.codexAcpStateOf(arena.allocator(), status) catch oom()) orelse return false;
        const plan = state.plan orelse return false;
        s.lock();
        defer s.unlock();
        const x = s.accountFor(account_name);
        const kept = x.arena.allocator().dupe(u8, plan) catch oom();
        x.plan = kept;
        if (x.limits) |*l| l.plan = kept;
        return true;
    }

    /// The account (in `arena`) of a shared process; `known`: false when it is of none.
    const ProcessAccount = struct { known: bool, account: ?[]const u8 };

    fn accountOfProcess(s: *AgySessions, arena: Allocator, rpc: *AcpRpc) ProcessAccount {
        s.lock();
        defer s.unlock();
        const x = s.procOf(rpc) orelse return .{ .known = false, .account = null };
        return .{ .known = true, .account = if (x.account) |n| arena.dupe(u8, n) catch oom() else null };
    }

    /// A snapshot of the account's quota (quota/status's answer, `read`, or quota/status_update): shown in its sessions.
    /// An answer leaves none when it tells none (an API key's login); an update that tells none keeps those known.
    pub fn takeQuota(s: *AgySessions, rpc: *AcpRpc, quota: Value, read: bool) void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const of = s.accountOfProcess(a, rpc);
        if (!of.known) return;
        const differs = differs: {
            s.lock();
            defer s.unlock();
            const x = s.accountFor(of.account);
            const limits = codex_limits.limitsOfQuota(quota, x.plan, util.nowMs());
            const before: ?[]const u8 = if (x.limits) |l| textOfLimits(a, l) else null;
            if (limits) |l| {
                x.limits = clone(x.arena.allocator(), l) catch oom();
            } else if (read) {
                x.limits = null;
            }
            const after: ?[]const u8 = if (x.limits) |l| textOfLimits(a, l) else null;
            if (before == null or after == null) break :differs (before == null) != (after == null);
            break :differs !eq(before.?, after.?);
        };
        if (differs) s.changed();
    }

    fn textOfLimits(a: Allocator, l: p.CodexLimits) []const u8 {
        return json.stringifyAlloc(a, p.toJson(a, l) catch oom()) catch oom();
    }

    /// auth/status_update: the account's plan, kept; a logout told as the agent not logged in.
    pub fn takeAuth(s: *AgySessions, rpc: *AcpRpc, status: Value) void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const of = s.accountOfProcess(a, rpc);
        if (!of.known) return;
        if (s.takePlan(of.account, status)) s.changed();
        if (accounts_codex_acp.codexAcpStateOf(a, status) catch oom()) |state| {
            if (state.status == .loginRequired) s.o.vtable.loggedOut(s.o.ctx, of.account);
        }
    }

    /// The plan's usage limits of `account` read now on codex-acp's process of it (quota/status), while one runs: null
    /// when none does (they are then read on one of the account's own, accounts). `.limits` null: it tells none.
    pub fn readLimitsNow(s: *AgySessions, arena: Allocator, account_name: []const u8, why: *Why) Error!?struct { limits: ?p.CodexLimits } {
        const rpc: *AcpRpc = rpc: {
            s.lock();
            defer s.unlock();
            for ([_]bool{ false, true }) |chat| {
                const x = s.procAt(account_name, chat) orelse continue;
                if (!x.rpc.open()) continue;
                const quota = x.caps.get("quota") orelse continue;
                if (quota == .object) break :rpc x.rpc.ref();
            }
            return null;
        };
        defer rpc.unref();
        const reply = try rpc.request(arena, "quota/status", json.empty_object, pure.REQUEST_TIMEOUT);
        switch (reply) {
            .ok => |v| {
                s.takeQuota(rpc, v, true);
                s.lock();
                defer s.unlock();
                const limits = s.accountFor(account_name).limits;
                return .{ .limits = if (limits) |l| clone(arena, l) catch oom() else null };
            },
            .err => |e| return why.fail(arena, "{s}", .{e.message()}),
        }
    }

    /// Lets go of the process the session `id` had (it no longer has it; the reference is still the caller's). Its own
    /// process ends, its conversation first closed (session/close) when `close`; a shared one closes the conversation
    /// when the agent offers session/close, and ends once no session uses it.
    pub fn letGo(s: *AgySessions, id: []const u8, rpc: *AcpRpc, close: bool) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const closing = if (s.o.flavor.shared) closing: {
            s.lock();
            defer s.unlock();
            const x = s.procOf(rpc) orelse break :closing false;
            break :closing pure.offers(x.caps, "close");
        } else close;
        if (closing and rpc.open()) {
            const reply = rpc.request(a, "session/close", pure.obj(a, .{ .sessionId = id }), pure.REQUEST_TIMEOUT) catch |e| switch (e) {
                error.OutOfMemory => oom(),
                error.Canceled => return error.Canceled,
            };
            if (reply == .err) log("could not close {s}'s session {s} {s}", .{ s.o.flavor.name, id, reply.err.message() });
        }
        if (s.o.flavor.shared) s.release(rpc) else rpc.close();
    }

    // ---- models ----

    /// Reads the models the agent offers in `folder` before any session runs, with the account `account`
    /// (session/options, Flavor.options; else as a conversation opens, one opened for it): they are learnt as a
    /// session's are.
    pub fn readModels(s: *AgySessions, folder: []const u8, account_name: ?[]const u8, arena: Allocator, why: *Why) Error!void {
        if (!s.o.flavor.options) return s.readOpenedModels(folder, account_name, arena, why);
        const running = try s.process(arena, account_name, false, why);
        defer running.starting.deinit();
        if (!pure.offers(running.caps, "options")) {
            return why.fail(arena, "この {s} は、開く前にモデルを知らせません。", .{s.o.flavor.name});
        }
        const reply = try running.starting.rpc.request(arena, "session/options", pure.obj(arena, .{ .cwd = folder }), pure.REQUEST_TIMEOUT);
        const v = switch (reply) {
            .ok => |v| v,
            .err => |e| return why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, e)}),
        };
        s.learnFrom(v.get("configOptions") orelse .null, true);
    }

    /// Takes the models configOptions give, and tells them when they changed.
    pub fn learnFrom(s: *AgySessions, options: Value, fresh: bool) void {
        const learnt = learnt: {
            s.lock();
            defer s.unlock();
            break :learnt s.learnLocked(options, fresh);
        };
        if (learnt) s.modelsLearnt();
    }

    /// `learn` under the lock; says whether what is known changed.
    pub fn learnLocked(s: *AgySessions, options: Value, fresh: bool) bool {
        var next: std.heap.ArenaAllocator = .init(s.gpa);
        const a = next.allocator();
        const out = pure.learn(a, s.known, options, fresh) orelse {
            next.deinit();
            return false;
        };
        const copy = clone(a, out) catch oom();
        s.models_arena.deinit();
        s.models_arena = next;
        s.known = copy;
        return true;
    }

    /// The models of an agent that says them only as a conversation opens: one in which nothing is said is opened in a
    /// process started for it, and closed.
    fn readOpenedModels(s: *AgySessions, folder: []const u8, account_name: ?[]const u8, arena: Allocator, why: *Why) Error!void {
        const rpc = try s.o.vtable.start(s.o.ctx, arena, folder, false, account_name, "", .{ .ctx = s, .call = ignore }, why);
        defer rpc.unref();
        // Closed also when the reading is given up on.
        defer rpc.close();
        var reply = try rpc.request(arena, "initialize", pure.hello(arena, s.o.flavor, s.o.version), pure.OPEN_TIMEOUT);
        if (reply == .ok) {
            var params = pure.obj(arena, .{ .cwd = folder });
            pure.put(arena, &params, "mcpServers", .{ .array = .empty });
            reply = try rpc.request(arena, "session/new", params, pure.OPEN_TIMEOUT);
        }
        const opened = switch (reply) {
            .ok => |v| v,
            .err => |e| {
                if (pure.isCode(e, -32000)) s.o.vtable.loggedOut(s.o.ctx, account_name);
                return why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, e)});
            },
        };
        s.learnFrom(opened.get("configOptions") orelse .null, true);
        if (strAt(opened, "sessionId")) |id| try s.letGo(id, rpc, true);
    }

    fn ignore(_: *anyopaque, _: *AcpRpc, _: Incoming) void {}

    /// The configOptions a session starts with (Flavor.options): `model`, else that of `defaults`, and the thinking
    /// level nearest to `effort` (else to the default one), as session/options lists them for the folder, which are
    /// learnt as the models. A `model` it does not list is refused; what else it does not list is left out (start says
    /// why).
    pub fn initialOptions(
        s: *AgySessions,
        arena: Allocator,
        rpc: *AcpRpc,
        cwd: []const u8,
        effort: ?[]const u8,
        model: ?[]const u8,
        defaults: ?p.AgentDefault,
        why: *Why,
    ) Error![]const Value {
        const reply = try rpc.request(arena, "session/options", pure.obj(arena, .{ .cwd = cwd }), pure.REQUEST_TIMEOUT);
        const listed: Value = switch (reply) {
            .ok => |v| v.get("configOptions") orelse .null,
            .err => |e| {
                // A model asked for is then looked for once the conversation opens (start).
                log("could not read the options of {s} {s}", .{ s.o.flavor.name, e.message() });
                return &.{};
            },
        };
        s.learnFrom(listed, true);
        if (model) |m| if (s.modelProblem(arena, m, listed)) |problem| return why.fail(arena, "{s}", .{problem});
        const options = Value.asArray(listed) orelse return &.{};
        const idOf = struct {
            fn idOf(all: []const Value, category: []const u8) ?[]const u8 {
                for (all) |o| if (pure.eqOpt(strAt(o, "category"), category)) return strAt(o, "id");
                return null;
            }
        }.idOf;
        var entries: std.ArrayList(Value) = .empty;
        var chosen: ?[]const u8 = null;
        const select = pure.selectOf(arena, options, "model");
        if (select) |sel| {
            const wanted: ?[]const u8 = model orelse if (defaults) |d| d.model else null;
            if (wanted) |m| if (pure.contains(pure.values(arena, sel.choices), m)) {
                chosen = m;
            };
        }
        if (chosen) |m| if (idOf(options, "model")) |config| {
            entries.append(arena, pure.obj(arena, .{ .configId = config, .value = m })) catch oom();
        };
        const level: ?[]const u8 = effort orelse if (defaults) |d| d.effort else null;
        if (level) |l| if (idOf(options, "thought_level")) |config| {
            // The levels of the model it starts on, as known; else all of the agent's.
            const on: ?[]const u8 = chosen orelse if (select) |sel| sel.current else null;
            var choices: []const []const u8 = s.o.flavor.levels;
            {
                s.lock();
                defer s.unlock();
                for (s.known) |k| if (pure.eqOpt(on, k.id)) {
                    if (k.levels) |levels| choices = clone(arena, levels) catch oom();
                    break;
                };
            }
            if (pure.levelFor(s.o.flavor.levels, l, choices)) |v| {
                entries.append(arena, pure.obj(arena, .{ .configId = config, .value = v })) catch oom();
            }
        };
        return entries.items;
    }

    /// Why a session cannot start on `model`, given the configOptions (`config`) the agent offers.
    pub fn modelProblem(s: *AgySessions, arena: Allocator, model: []const u8, config: Value) ?[]const u8 {
        var offered: []const []const u8 = &.{};
        if (Value.asArray(config)) |options| {
            if (pure.selectOf(arena, options, "model")) |sel| offered = pure.values(arena, sel.choices);
        }
        return thread.modelProblem(arena, s.o.flavor.name, model, offered);
    }

    /// Where the agent's models are kept, beside the sessions (in `arena`).
    pub fn modelsFile(s: *const AgySessions, arena: Allocator) []const u8 {
        const name = switch (s.o.flavor.kind) {
            .qwen => "qwen-models.json",
            .codex => "codex-acp-models.json",
            else => "antigravity-models.json",
        };
        const dir = std.fs.path.dirname(s.o.file) orelse return name;
        return std.fs.path.join(arena, &.{ dir, name }) catch oom();
    }

    /// The models the agent offers to switch to, as its sessions told them; null until one has run on this working
    /// server, or they were read without one (readModels). In `arena`.
    pub fn models(s: *AgySessions, arena: Allocator) ?[]const p.AgentModel {
        s.lock();
        defer s.unlock();
        if (s.known.len == 0) return null;
        const out = arena.alloc(p.AgentModel, s.known.len) catch oom();
        for (s.known, out) |m, *o| o.* = clone(arena, m.agentModel(arena, s.o.flavor.levels)) catch oom();
        return out;
    }

    /// What is known of the models changed: it is kept, and told.
    pub fn modelsLearnt(s: *AgySessions) void {
        s.o.vtable.modelsChanged(s.o.ctx);
        _ = s.spawn(saveModelsTask, .{s});
    }

    fn saveModelsTask(s: *AgySessions) Io.Cancelable!void {
        try reads_mod.saveModels(s);
    }

    // ---- queries ----

    pub fn flavor(s: *const AgySessions) *const Flavor {
        return s.o.flavor;
    }

    pub fn has(s: *AgySessions, id: []const u8) bool {
        s.lock();
        defer s.unlock();
        return s.sessions_.contains(id);
    }

    pub fn cwdOf(s: *AgySessions, arena: Allocator, id: []const u8) ?[]const u8 {
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return null;
        return arena.dupe(u8, x.info.cwd) catch oom();
    }

    /// Whether the orchestration tools of the session `id` answer, or the person has switched them off; null without
    /// them.
    pub fn orchestration(s: *AgySessions, id: []const u8) ?bool {
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return null;
        return x.orchestrationOn();
    }

    /// What the session `id` is kept to, as a subtask that another session gave.
    pub fn subtask(s: *AgySessions, arena: Allocator, id: []const u8) ?orchestration_mod.Subtask {
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return null;
        const t = x.saved.subtask orelse return null;
        return clone(arena, t) catch oom();
    }

    /// The usage limit that the last turn of the session `id` stopped at, as far as its agent told it.
    pub fn stoppedAtLimit(s: *AgySessions, id: []const u8) ?plan_limits.Hit {
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return null;
        if (s.o.flavor.kind != .antigravity) return x.spent;
        // Kept with the conversation, so also after gasho-daemon started again.
        const entries = x.saved.entries.items;
        if (entries.len == 0) return null;
        const last = entries[entries.len - 1];
        if (last.role != .assistant) return null;
        var i = last.blocks.len;
        const said = while (i > 0) {
            i -= 1;
            if (last.blocks[i] == .text) break last.blocks[i].text.text;
        } else return null;
        const at: ?i64 = if (last.ts) |ts| js.dateParse(ts) else null;
        return plan_limits.antigravityHit(said, at orelse util.nowMs());
    }

    /// Whether the session `id` is a subtask in a mode that may go further than what it is kept to, after its own could
    /// not be set.
    pub fn unkept(s: *AgySessions, id: []const u8) bool {
        var arena = s.scratch();
        defer arena.deinit();
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return false;
        const asks = if (x.mode(arena.allocator())) |m| access_zig.asksAboutEach(m) else false;
        return x.saved.subtask != null and !asks;
    }

    /// How far the session `id` goes without asking the person, by the mode it is in.
    pub fn access(s: *AgySessions, id: []const u8) orchestration_mod.Access {
        var arena = s.scratch();
        defer arena.deinit();
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return access_zig.ofAcp(null);
        return access_zig.ofAcp(x.mode(arena.allocator()));
    }

    /// Whether the session `id` was started with the tables of a reply.
    pub fn hasTables(s: *AgySessions, id: []const u8) bool {
        s.lock();
        defer s.unlock();
        return if (s.get(id)) |x| x.saved.tools.table else false;
    }

    /// Whether the session `id` was started with the interactive cards of a reply.
    pub fn hasG2rusl(s: *AgySessions, id: []const u8) bool {
        s.lock();
        defer s.unlock();
        return if (s.get(id)) |x| x.saved.tools.g2rusl else false;
    }

    /// Whether the session `id` was started without the screen tools.
    pub fn hasNoScreen(s: *AgySessions, id: []const u8) bool {
        s.lock();
        defer s.unlock();
        return if (s.get(id)) |x| x.saved.tools.no_screen else false;
    }

    /// Makes `parent` the session that started those among `ids`, for good.
    pub fn setParent(s: *AgySessions, ids: []const []const u8, parent: p.SessionParent) Io.Cancelable!void {
        const any = any: {
            s.lock();
            defer s.unlock();
            var any = false;
            for (ids) |id| if (s.get(id)) |x| {
                x.saved.launched_by = x.copy(parent);
                x.info.launched_by = x.saved.launched_by;
                any = true;
            };
            break :any any;
        };
        if (any) try s.save();
    }

    /// The sessions, running or hibernated, that run with the account `account` (in `arena`).
    pub fn sessionsWithAccount(s: *AgySessions, arena: Allocator, account_name: []const u8) []const []const u8 {
        s.lock();
        defer s.unlock();
        var out: std.ArrayList([]const u8) = .empty;
        for (s.sessions_.values()) |x| if (pure.eqOpt(x.saved.account, account_name)) {
            out.append(arena, arena.dupe(u8, x.info.session_id) catch oom()) catch oom();
        };
        return out.items;
    }

    /// Makes the session `id` run with `account` from its next start (refused while its agent runs with another).
    pub fn setAccount(s: *AgySessions, arena: Allocator, id: []const u8, account_name: ?[]const u8, why: *Why) Error!void {
        {
            s.lock();
            defer s.unlock();
            const x = s.get(id) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
            if (eqAccount(x.saved.account, account_name)) return;
            if (x.rpc != null or x.opening != null) {
                return why.fail(arena, "動いているセッションは、アカウントを替えて再開できません。", .{});
            }
            x.saved.account = x.dupeOpt(account_name);
            x.info.account = x.saved.account;
        }
        try s.save();
        s.changed();
    }

    /// Moves the sessions of the account `from` (logged out) to `to`: their agent stops (each hibernates, its turn
    /// stopped) and starts again with `to` when used. Gives how many turns stopped.
    pub fn moveAccount(s: *AgySessions, from: []const u8, to: ?[]const u8) Io.Cancelable!usize {
        var closing: std.ArrayList(*AcpRpc) = .empty;
        defer closing.deinit(s.gpa);
        var stopped: usize = 0;
        {
            s.lock();
            defer s.unlock();
            for (s.sessions_.values()) |x| {
                if (!pure.eqOpt(x.saved.account, from)) continue;
                if (x.turn != null) stopped += 1;
                if (x.rpc) |r| closing.append(s.gpa, r.ref()) catch oom();
                x.saved.account = x.dupeOpt(to);
                x.info.account = x.saved.account;
            }
        }
        for (closing.items) |r| {
            r.close();
            r.unref();
        }
        try s.save();
        s.changed();
        return stopped;
    }

    /// The inputs still to be sent: an update waits for them. A hibernated session's are saved with it, unless it is
    /// coming back and they are about to be sent.
    pub fn waitingInputs(s: *AgySessions) usize {
        s.lock();
        defer s.unlock();
        var n: usize = 0;
        for (s.sessions_.values()) |x| {
            if (!x.hibernated or x.opening != null) n += x.saved.queue.items.len;
        }
        return n;
    }

    /// The sessions as the screen lists them (in `arena`).
    pub fn sessions(s: *AgySessions, arena: Allocator) []const p.SessionInfo {
        s.lock();
        defer s.unlock();
        const out = arena.alloc(p.SessionInfo, s.sessions_.count()) catch oom();
        for (s.sessions_.values(), out) |x, *o| {
            var info = clone(arena, x.info) catch oom();
            info.orchestration = if (x.orchestrationOn() == true) true else null;
            if (s.o.flavor.as_codex) {
                info.codex_limits = null;
                for (s.accounts.items) |acc| if (eqAccount(acc.account, x.saved.account)) {
                    if (acc.limits) |l| info.codex_limits = clone(arena, l) catch oom();
                };
            }
            const waiting = x.saved.queue.items.len;
            info.pending_inputs = if (waiting == 0) null else @intCast(waiting);
            info.queued_inputs = clone(arena, x.waitingOf(arena)) catch oom();
            info.permission_requests = null;
            if (x.pending.count() > 0) {
                const requests = arena.alloc(p.PermissionRequestInfo, x.pending.count()) catch oom();
                for (x.pending.values(), requests) |q, *r| r.* = clone(arena, q.info) catch oom();
                info.permission_requests = requests;
            }
            if (x.hibernated) {
                info.status = .idle;
                info.hibernation = if (x.opening != null) .resuming else .hibernated;
                info.resume_error = if (x.resume_error) |e| arena.dupe(u8, e) catch oom() else null;
            }
            o.* = info;
        }
        return out;
    }

    /// The requests the session waits on, as `gasho-daemon session list` tells them: its permission_requests, with the
    /// questions of those that ask them as a permission (Pending.questions). In `arena`.
    pub fn asked(s: *AgySessions, arena: Allocator, id: []const u8) []const p.PermissionRequestInfo {
        s.lock();
        defer s.unlock();
        const x = s.get(id) orelse return &.{};
        const out = arena.alloc(p.PermissionRequestInfo, x.pending.count()) catch oom();
        for (x.pending.values(), out) |q, *o| {
            var info = clone(arena, q.info) catch oom();
            if (q.questions) |questions| info.questions = clone(arena, questions) catch oom();
            o.* = info;
        }
        return out;
    }

    // ---- the other files' ----

    // agy_start.zig
    pub const start = start_mod.start;
    pub const setLevel = start_mod.setLevel;
    pub const setMode = start_mod.setMode;
    pub const setPlan = start_mod.setPlan;
    pub const goToMode = start_mod.goToMode;
    pub const setModel = start_mod.setModel;
    pub const switchTo = start_mod.switchTo;
    pub const takeConfig = start_mod.takeConfig;
    pub const ensure = start_mod.ensure;
    pub const server = start_mod.server;
    pub const giveOrchestration = start_mod.giveOrchestration;
    pub const wake = start_mod.wake;
    pub const input = start_mod.input;
    pub const sendWaiting = start_mod.sendWaiting;
    pub const turnEnded = start_mod.turnEnded;
    pub const load = start_mod.load;
    pub const attached = start_mod.attached;
    pub const detachAll = start_mod.detachAll;

    // agy_events.zig
    pub const appended = events_mod.appended;
    pub const answer = events_mod.answer;
    pub const interrupt = events_mod.interrupt;
    pub const rename = events_mod.rename;
    pub const setTitle = events_mod.setTitle;
    pub const remove = events_mod.remove;
    pub const skills = events_mod.skills;

    // agy_reads.zig
    pub const turns = reads_mod.turns;
    pub const cancelInput = reads_mod.cancelInput;
    pub const page = reads_mod.page;
    pub const readPage = reads_mod.readPage;
    pub const readsOlder = reads_mod.readsOlder;
    pub const readConversation = reads_mod.readConversation;
    pub const entriesOf = reads_mod.entriesOf;
    pub const refreshDetails = reads_mod.refreshDetails;
    pub const describe = reads_mod.describe;
    pub const hibernateIdle = reads_mod.hibernateIdle;
    pub const history = reads_mod.history;
    pub const historyAs = reads_mod.historyAs;
    pub const list = reads_mod.list;
    pub const reopen = reads_mod.reopen;
    pub const accountOf = reads_mod.accountOf;
    pub const fork = reads_mod.fork;
    pub const save = reads_mod.save;
};

/// The session a message of the agent is about.
pub fn sessionOf(m: Incoming) ?[]const u8 {
    return switch (m) {
        .notification => |n| strAt(n.params, "sessionId"),
        .request => |r| strAt(r.params, "sessionId"),
        .closed => null,
    };
}
