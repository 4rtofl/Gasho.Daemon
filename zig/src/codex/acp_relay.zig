// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The relay of an agent over ACP (acp_relay.rs, 4rtofl/Gasho.Daemon#350): with the setting acp-relay, an agent of ACP
//! (`agy acp`, `qwen --acp`, codex-acp) runs as the child of a relay, a process apart from gasho-daemon (`gasho-daemon
//! acp-relay <config.json>`), which gasho-daemon reaches over a Unix socket in the state folder. gasho-daemon restarts,
//! and the agent and its turn go on: what the agent says meanwhile is kept by the relay, and given to the gasho-daemon
//! that attaches next. The relay knows nothing of sessions: one agent's process may run several.
//!
//! As the terminals of Claude Code, a relay is started in a session of its own (setsid) and, where the user's systemd
//! runs, in a systemd scope of its own, so that it outlives gasho-daemon's service; and from the program of the version
//! that started it (install.thisReleaseProgram), which an update keeps while it runs. A relay goes on as that version:
//! gasho-daemon and the relay tell each other their protocol and version first, and a gasho-daemon that does not speak a
//! relay's protocol stops it (`close`, which every version takes) and lets the session hibernate.
//!
//! What goes over the socket: lines of JSON. gasho-daemon's first line is `{"relay":{"op":"attach","protocol":…,
//! "version":…}}` (or `{"relay":{"op":"close"}}`, to stop the relay); the relay answers with its Hello, then gives what
//! it kept, and from then on the lines of JSON-RPC go both ways as they are. `{"relay":{"op":"detach"}}` lets the relay
//! go on without gasho-daemon (it is ending), and `{"relay":{"op":"close"}}` ends the agent and the relay. A connection
//! that ends without a word is taken as a detach (gasho-daemon was killed).
//!
//! What the relay keeps for the next gasho-daemon:
//! - the answer to initialize, given in the Hello: the next one does not initialize again;
//! - the requests gasho-daemon sent that are not answered yet (session/prompt, …), in the Hello by their numbers, which
//!   the next one takes over; it numbers its own after every number used (nextId);
//! - the agent's requests not answered yet (a permission, a question), given again to the next one;
//! - what the agent said while nobody was attached: the answers in memory, and the updates in a file of its own (0600)
//!   up to `keep` bytes. Past that, updates are left out (never the requests or the answers, or a turn would never end),
//!   and the Hello says so (lost): the next gasho-daemon reads the conversation again, or says something is missing.
//!
//! The relay ends once the agent ends, or once told to close: it ends the agent (its input closes, then it is killed),
//! and removes its socket, settings, what it kept and its log.

const std = @import("std");
const Io = std.Io;
const File = std.Io.File;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const proc = @import("../base/proc.zig");
const task = @import("../base/task.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const log = @import("../base/log.zig").log;
const acp = @import("acp_rpc.zig");
const AcpRpc = acp.AcpRpc;
const Outbox = acp.Outbox;
const WriteEnd = acp.WriteEnd;
const daemon_version = @import("embed").daemon_version;

/// The protocol a relay speaks, and the oldest one this gasho-daemon speaks to.
pub const PROTOCOL: u64 = 1;
const OLDEST: u64 = 1;
/// How many bytes of updates a relay keeps in its file while nobody is attached: more than a turn says.
pub const KEEP: u64 = 256 << 20;
/// How long a new relay may take to answer, and an attach to be answered.
const START_WAIT: Io.Duration = .fromSeconds(10);
const ATTACH_WAIT: Io.Duration = .fromSeconds(10);
/// How long the agent may take to end once its input is closed, before it is killed.
const END_WAIT: Io.Duration = .fromSeconds(3);
/// How long a relay told to close may take to end, its agent with it (END_WAIT), before both are killed.
const CLOSE_WAIT: Io.Duration = .fromSeconds(5);
/// How long what is to be sent to the gasho-daemon attached may take once the agent has ended.
const LAST_WAIT: Io.Duration = .fromSeconds(1);

fn duration(d: Io.Duration) Io.Timeout {
    return .{ .duration = .{ .raw = d, .clock = .awake } };
}

/// A relay's settings, written by gasho-daemon beside its socket (`<name>.json`, 0600).
pub const RelayConfig = struct {
    name: []const u8 = "",
    socket: []const u8 = "",
    /// Where it keeps the updates said while nobody is attached.
    kept: []const u8 = "",
    /// The agent: its program, words, folder and environment (nothing else).
    bin: []const u8 = "",
    args: []const []const u8 = &.{},
    cwd: []const u8 = "",
    env: []const proc.EnvVar = &.{},
    /// How many bytes of updates it keeps (KEEP).
    keep: u64 = 0,

    pub fn file(c: RelayConfig, arena: Allocator) Allocator.Error![]const u8 {
        return fs.tmpWithExtension(arena, c.socket, "json");
    }

    pub fn logFile(c: RelayConfig, arena: Allocator) Allocator.Error![]const u8 {
        return fs.tmpWithExtension(arena, c.socket, "log");
    }

    /// A copy in `arena`.
    pub fn dupe(c: RelayConfig, arena: Allocator) Allocator.Error!RelayConfig {
        return @import("../base/clone.zig").clone(arena, c);
    }

    /// As serde writes it: the fields in their order. `env` has each name once.
    pub fn stringify(c: RelayConfig, arena: Allocator) Allocator.Error![]const u8 {
        var env = json.empty_object;
        for (c.env) |v| try json.put(arena, &env, v.name, .{ .string = v.value });
        return json.stringifyAlloc(arena, try json.from(arena, .{
            .name = c.name,
            .socket = c.socket,
            .kept = c.kept,
            .bin = c.bin,
            .args = c.args,
            .cwd = c.cwd,
            .env = env,
            .keep = c.keep,
        }));
    }

    /// `why` words it as serde_json does (the type errors without their place).
    pub fn parse(arena: Allocator, text: []const u8, why: *Why) error{ Failed, OutOfMemory }!RelayConfig {
        var diag: json.Diagnostic = .{};
        const v = json.parseWith(arena, text, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return why.fail(arena, "{f}", .{diag}),
        };
        const o = json.Value.asObject(v) orelse return why.fail(arena, "invalid type: expected struct RelayConfig", .{});
        var cfg: RelayConfig = .{};
        inline for (.{ "name", "socket", "kept", "bin", "args", "cwd", "env", "keep" }) |field| {
            if (o.get(field)) |x| {
                if (comptime std.mem.eql(u8, field, "args")) {
                    const list = json.Value.asArray(x) orelse return why.fail(arena, "invalid type: expected a sequence", .{});
                    const args = try arena.alloc([]const u8, list.len);
                    for (list, args) |item, *a| a.* = json.Value.asString(item) orelse return why.fail(arena, "invalid type: expected a string", .{});
                    cfg.args = args;
                } else if (comptime std.mem.eql(u8, field, "env")) {
                    const map = json.Value.asObject(x) orelse return why.fail(arena, "invalid type: expected a map", .{});
                    const env = try arena.alloc(proc.EnvVar, map.count());
                    for (map.keys(), map.values(), env) |k, item, *slot| slot.* = .{ .name = k, .value = json.Value.asString(item) orelse return why.fail(arena, "invalid type: expected a string", .{}) };
                    cfg.env = env;
                } else if (comptime std.mem.eql(u8, field, "keep")) {
                    cfg.keep = json.Value.asU64(x) orelse return why.fail(arena, "invalid type: expected u64", .{});
                } else {
                    @field(cfg, field) = json.Value.asString(x) orelse return why.fail(arena, "invalid type: expected a string", .{});
                }
            } else if (comptime !(std.mem.eql(u8, field, "args") or std.mem.eql(u8, field, "env"))) {
                // serde_json points at the object's closing brace.
                const upto = std.mem.trimEnd(u8, text, " \t\r\n");
                var line: usize = 1;
                var start: usize = 0;
                for (upto, 0..) |ch, i| if (ch == '\n') {
                    line += 1;
                    start = i + 1;
                };
                return why.fail(arena, "missing field `{s}` at line {d} column {d}", .{ field, line, upto.len - start });
            }
        }
        return cfg;
    }
};

/// The agent a relay runs.
pub const AgentCommand = struct {
    bin: []const u8 = "",
    args: []const []const u8 = &.{},
    cwd: []const u8 = "",
    env: []const proc.EnvVar = &.{},
};

/// What a relay says it speaks: its protocol, and the version of gasho-daemon it runs as.
pub const Speaks = struct {
    protocol: u64,
    version: []const u8,

    pub fn this() Speaks {
        return .{ .protocol = PROTOCOL, .version = daemon_version };
    }
};

/// What a relay says first to the gasho-daemon that attaches.
pub const Hello = struct {
    protocol: u64,
    version: []const u8 = "",
    /// The agent's process.
    pid: i64 = 0,
    /// The agent's answer to initialize, once it has given one.
    initialize: ?json.Value = null,
    /// The number to give the next request: after every number used.
    next_id: u64 = 0,
    /// The requests sent before (the messages), whose answers have not reached a gasho-daemon.
    inflight: []const json.Value = &.{},
    /// Updates were left out since a gasho-daemon was last attached.
    lost: bool = false,

    /// Null for what is not one.
    pub fn parse(v: json.Value) ?Hello {
        if (v != .object) return null;
        var h: Hello = .{ .protocol = json.Value.asU64(v.get("protocol")) orelse return null };
        if (v.get("version")) |x| h.version = json.Value.asString(x) orelse return null;
        if (v.get("pid")) |x| h.pid = json.Value.asInt(x) orelse return null;
        if (v.get("initialize")) |x| h.initialize = if (x == .null) null else x;
        if (v.get("nextId")) |x| h.next_id = json.Value.asU64(x) orelse return null;
        if (v.get("inflight")) |x| h.inflight = json.Value.asArray(x) orelse return null;
        if (v.get("lost")) |x| h.lost = json.Value.asBool(x) orelse return null;
        return h;
    }
};

/// The words that start a relay: this release's gasho-daemon (install.thisReleaseProgram), as its version's folder has
/// it. In `arena`.
pub fn relayCommand(arena: Allocator, program: []const u8, config: []const u8) Allocator.Error![]const []const u8 {
    return arena.dupe([]const u8, &.{ try proc.utf8Lossy(arena, program), "acp-relay", try proc.utf8Lossy(arena, config) });
}

// ---- the relay ----

/// Listens on `socket`, which only its user may open (0600, in a folder that is 0700).
pub fn listen(io: Io, socket: []const u8) !Io.net.Server {
    if (std.fs.path.dirname(socket)) |dir| try privateDir(io, dir);
    // A socket left behind by a relay that died: the name is new to each relay, so nobody else answers on it.
    fs.removeQuietly(io, socket);
    const address = try Io.net.UnixAddress.init(socket);
    var server = try address.listen(io, .{});
    errdefer server.deinit(io);
    try fs.setMode(io, socket, 0o600);
    return server;
}

fn privateDir(io: Io, dir: []const u8) !void {
    try fs.makeDirs(io, dir, 0o700);
    try fs.setMode(io, dir, 0o700);
}

/// Removes what a relay leaves: its socket, settings, what it kept and its log.
pub fn removeFiles(arena: Allocator, io: Io, cfg: RelayConfig) void {
    const old = io.swapCancelProtection(.blocked);
    defer _ = io.swapCancelProtection(old);
    fs.removeQuietly(io, cfg.socket);
    if (cfg.file(arena)) |f| fs.removeQuietly(io, f) else |_| {}
    fs.removeQuietly(io, cfg.kept);
    if (cfg.logFile(arena)) |f| fs.removeQuietly(io, f) else |_| {}
}

/// How a relay ended.
pub const End = enum {
    /// The agent ended (its output closed).
    agent_ended,
    /// Told to close: the agent's input is closed.
    closed,

    /// As Rust's Debug writes it.
    pub fn name(e: End) []const u8 {
        return switch (e) {
            .agent_ended => "AgentEnded",
            .closed => "Closed",
        };
    }
};

/// One connection to the relay, counted: the task of the connection, the task that writes it, and `State.client` each
/// hold it.
const Conn = struct {
    refs: std.atomic.Value(u32) = .init(1),
    serial: u64 = 0,
    stream: Io.net.Stream,
    out: Outbox = .{},
    /// Set once all that is to be written is.
    written: Io.Event = .unset,

    fn file(c: *const Conn) File {
        return .{ .handle = c.stream.socket.handle, .flags = .{ .nonblocking = false } };
    }

    fn ref(c: *Conn) *Conn {
        _ = c.refs.fetchAdd(1, .seq_cst);
        return c;
    }

    fn unref(c: *Conn, gpa: Allocator, io: Io) void {
        if (c.refs.fetchSub(1, .seq_cst) != 1) return;
        c.stream.close(io);
        c.out.deinit(gpa);
        gpa.destroy(c);
    }
};

/// The updates kept in a file while nobody is attached: `<seq>\t<line>` each.
const Kept = struct {
    file: []const u8,
    limit: u64,
    bytes: u64 = 0,
    out: ?File = null,

    /// Keeps an update; false when it does not fit.
    fn put(k: *Kept, gpa: Allocator, io: Io, seq: u64, line: []const u8) bool {
        const text = std.fmt.allocPrint(gpa, "{d}\t{s}\n", .{ seq, line }) catch return false;
        defer gpa.free(text);
        if (k.bytes + text.len > k.limit) return false;
        const out = k.out orelse o: {
            var path: [std.fs.max_path_bytes]u8 = undefined;
            const z = std.fmt.bufPrintSentinel(&path, "{s}", .{k.file}, 0) catch return false;
            const fd = std.c.open(z, .{ .ACCMODE = .WRONLY, .CREAT = true, .APPEND = true, .CLOEXEC = true }, @as(std.c.mode_t, 0o600));
            if (fd < 0) {
                const code = std.c._errno().*;
                log("could not keep what the agent said in {s}: {s} (os error {d})", .{ k.file, std.mem.span(strerror(code)), code });
                return false;
            }
            k.out = .{ .handle = fd, .flags = .{ .nonblocking = false } };
            break :o k.out.?;
        };
        out.writeStreamingAll(io, text) catch return false;
        k.bytes += text.len;
        return true;
    }

    const Line = struct { seq: u64, line: []const u8 };

    /// What was kept, in order, added to `out` (in `arena`); the file is emptied.
    fn take(k: *Kept, arena: Allocator, io: Io, out: *std.ArrayList(Line)) void {
        if (k.out) |f| {
            f.close(io);
            k.out = null;
            if (fs.readFile(arena, io, k.file)) |text| {
                var rest: []const u8 = text;
                while (rest.len > 0) {
                    const nl = std.mem.findScalar(u8, rest, '\n');
                    var line = rest[0 .. nl orelse rest.len];
                    rest = rest[if (nl) |n| n + 1 else rest.len..];
                    if (nl != null and std.mem.endsWith(u8, line, "\r")) line = line[0 .. line.len - 1];
                    if (!std.unicode.utf8ValidateSlice(line)) break;
                    const tab = std.mem.findScalar(u8, line, '\t') orelse continue;
                    const seq = std.fmt.parseInt(u64, line[0..tab], 10) catch continue;
                    out.append(arena, .{ .seq = seq, .line = line[tab + 1 ..] }) catch return;
                }
            } else |_| {}
        }
        fs.removeQuietly(io, k.file);
        k.bytes = 0;
    }
};

extern "c" fn strerror(errnum: c_int) [*:0]u8;

const Ask = struct { seq: u64, line: []u8 };
const Said = struct { seq: u64, key: []u8, line: []u8 };

/// What it holds is allocated with gpa.
const State = struct {
    client: ?*Conn = null,
    serials: u64 = 0,
    /// The number of the initialize sent on (its JSON), and the agent's answer to it (its JSON).
    init_id: ?[]u8 = null,
    init: ?[]u8 = null,
    next_id: u64 = 1,
    /// The requests sent on whose answers have reached no gasho-daemon (by their ids, as JSON): the messages.
    requests: std.array_hash_map.String([]u8) = .empty,
    /// The agent's requests not answered yet.
    asks: std.array_hash_map.String(Ask) = .empty,
    /// The answers said while nobody was attached.
    answers: std.ArrayList(Said) = .empty,
    kept: Kept,
    lost: bool = false,
    seq: u64 = 0,

    fn removeRequest(st: *State, gpa: Allocator, key: []const u8) void {
        if (st.requests.fetchOrderedRemove(key)) |kv| {
            gpa.free(kv.key);
            gpa.free(kv.value);
        }
    }

    fn removeAsk(st: *State, gpa: Allocator, key: []const u8) void {
        if (st.asks.fetchOrderedRemove(key)) |kv| {
            gpa.free(kv.key);
            gpa.free(kv.value.line);
        }
    }

    fn putOwned(comptime V: type, gpa: Allocator, map: *std.array_hash_map.String(V), key: []const u8, value: V, free: fn (Allocator, V) void) void {
        const got = map.getOrPut(gpa, key) catch return free(gpa, value);
        if (got.found_existing) {
            free(gpa, got.value_ptr.*);
        } else {
            got.key_ptr.* = gpa.dupe(u8, key) catch {
                _ = map.pop();
                return free(gpa, value);
            };
        }
        got.value_ptr.* = value;
    }

    fn freeText(gpa: Allocator, v: []u8) void {
        gpa.free(v);
    }

    fn freeAsk(gpa: Allocator, v: Ask) void {
        gpa.free(v.line);
    }

    fn deinit(st: *State, gpa: Allocator, io: Io) void {
        if (st.client) |c| c.unref(gpa, io);
        if (st.init_id) |x| gpa.free(x);
        if (st.init) |x| gpa.free(x);
        for (st.requests.keys(), st.requests.values()) |k, v| {
            gpa.free(k);
            gpa.free(v);
        }
        st.requests.deinit(gpa);
        for (st.asks.keys(), st.asks.values()) |k, v| {
            gpa.free(k);
            gpa.free(v.line);
        }
        st.asks.deinit(gpa);
        for (st.answers.items) |a| {
            gpa.free(a.key);
            gpa.free(a.line);
        }
        st.answers.deinit(gpa);
        if (st.kept.out) |f| f.close(io);
    }
};

/// A relay at work: `start`, `wait` for its end, then `deinit`. What the agent says goes on being read until `deinit`,
/// so that an agent that is ending is not held up.
pub const Serving = struct {
    gpa: Allocator,
    io: Io,
    speaks: Speaks,
    pid: i64,
    mutex: Io.Mutex = .init,
    state: State,
    /// To the agent's input; closed to close it.
    to_agent: Outbox = .{},
    agent_written: Io.Event = .unset,
    end_mutex: Io.Mutex = .init,
    end: ?End = null,
    ended: Io.Event = .unset,
    server: Io.net.Server,
    /// The connections alive.
    conns: std.ArrayList(*Conn) = .empty,
    /// The tasks of the connections and of the agent.
    tasks: Io.Group = .init,
    accepting: Io.Group = .init,

    /// Relays the agent whose output and input these are to the gasho-daemons that attach on `server`, until the agent
    /// ends or the relay is told to close. Takes `server` and `agent_in` (closed with the relay); `agent_out` stays the
    /// caller's, to close after `deinit`. `cfg` and `speaks` are read here only.
    pub fn start(
        gpa: Allocator,
        io: Io,
        agent_out: File,
        agent_in: WriteEnd,
        server: Io.net.Server,
        cfg: RelayConfig,
        speaks: Speaks,
        pid: i64,
    ) !*Serving {
        var own_server = server;
        errdefer own_server.deinit(io);
        errdefer agent_in.finish(io);
        const kept = try gpa.dupe(u8, cfg.kept);
        errdefer gpa.free(kept);
        const version = try gpa.dupe(u8, speaks.version);
        errdefer gpa.free(version);
        const s = try gpa.create(Serving);
        errdefer gpa.destroy(s);
        s.* = .{
            .gpa = gpa,
            .io = io,
            .speaks = .{ .protocol = speaks.protocol, .version = version },
            .pid = pid,
            .state = .{ .kept = .{ .file = kept, .limit = cfg.keep } },
            .server = server,
        };
        // To the agent, until the relay closes.
        try s.tasks.concurrent(io, toAgentTask, .{ s, agent_in });
        errdefer comptime unreachable;
        s.tasks.concurrent(io, fromAgentTask, .{ s, agent_out }) catch {
            log("the relay could not read its agent", .{});
            s.finish(.agent_ended);
        };
        s.accepting.concurrent(io, acceptTask, .{s}) catch {
            log("the relay could not take connections", .{});
            s.finish(.closed);
        };
        return s;
    }

    /// Until the relay ends. No connection is taken after it.
    pub fn wait(s: *Serving) Io.Cancelable!End {
        try s.ended.wait(s.io);
        s.accepting.cancel(s.io);
        s.server.socket.close(s.io);
        s.server.socket.handle = -1;
        return s.end.?;
    }

    pub fn deinit(s: *Serving) void {
        const gpa = s.gpa;
        const io = s.io;
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        s.accepting.cancel(io);
        if (s.server.socket.handle != -1) s.server.deinit(io);
        // The agent's input closes, unless it does not read.
        if (!s.to_agent.isOpen(io)) s.agent_written.waitTimeout(io, duration(LAST_WAIT)) catch {};
        {
            s.mutex.lockUncancelable(io);
            defer s.mutex.unlock(io);
            for (s.conns.items) |c| {
                c.stream.shutdown(io, .both) catch {};
                c.out.close(gpa, io, null);
            }
        }
        s.tasks.cancel(io);
        s.state.deinit(gpa, io);
        s.to_agent.deinit(gpa);
        for (s.conns.items) |c| c.unref(gpa, io);
        s.conns.deinit(gpa);
        gpa.free(s.state.kept.file);
        gpa.free(s.speaks.version);
        gpa.destroy(s);
    }

    fn finish(s: *Serving, end: End) void {
        s.end_mutex.lockUncancelable(s.io);
        defer s.end_mutex.unlock(s.io);
        if (s.end == null) {
            s.end = end;
            s.ended.set(s.io);
        }
    }

    /// Lets the client go: what it has is still written to it, then its connection closes. Under `mutex`.
    fn letGo(s: *Serving) void {
        const c = s.state.client orelse return;
        s.state.client = null;
        c.out.close(s.gpa, s.io, null);
        c.unref(s.gpa, s.io);
    }

    /// Ends the agent (its input closes) and the relay.
    fn close(s: *Serving) void {
        s.to_agent.close(s.gpa, s.io, null);
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            s.letGo();
        }
        s.finish(.closed);
    }

    fn toAgentTask(s: *Serving, agent_in: WriteEnd) Io.Cancelable!void {
        defer s.agent_written.set(s.io);
        defer agent_in.finish(s.io);
        while (try s.to_agent.next(s.io)) |line| {
            defer s.gpa.free(line);
            agent_in.file.writeStreamingAll(s.io, line) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            };
        }
    }

    fn fromAgentTask(s: *Serving, agent_out: File) Io.Cancelable!void {
        var lines: proc.LineReader = undefined;
        lines.init(s.gpa, s.io, agent_out);
        defer lines.deinit();
        while (true) {
            const line = lines.next() catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            } orelse break;
            s.fromAgent(line);
        }
        // What is still to be sent to the gasho-daemon attached goes, then its connection closes.
        const client = c: {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            const c = s.state.client orelse break :c null;
            const held = c.ref();
            s.letGo();
            break :c held;
        };
        defer s.finish(.agent_ended);
        if (client) |c| {
            defer c.unref(s.gpa, s.io);
            c.written.waitTimeout(s.io, duration(LAST_WAIT)) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => {},
            };
        }
    }

    /// A line the agent wrote: to the gasho-daemon attached, else kept for the next one.
    fn fromAgent(s: *Serving, line: []const u8) void {
        const gpa = s.gpa;
        const io = s.io;
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const m = json.parse(a, line) catch return;
        if (m != .object) return;
        const id: ?json.Value = if (m.get("id")) |i| (if (i == .null) null else i) else null;
        const key: []const u8 = if (id) |i| json.stringifyAlloc(a, i) catch return else "";
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        const st = &s.state;
        st.seq += 1;
        const seq = st.seq;
        const attached = st.client;
        const has_method = m.get("method") != null;
        if (has_method and id != null) {
            // The agent asks: kept until it is answered, given again to each gasho-daemon that attaches meanwhile.
            const copy = gpa.dupe(u8, line) catch return;
            State.putOwned(Ask, gpa, &st.asks, key, .{ .seq = seq, .line = copy }, State.freeAsk);
            if (attached) |c| c.out.pushLine(gpa, io, line);
        } else if (has_method) {
            if (attached) |c| {
                c.out.pushLine(gpa, io, line);
            } else if (!st.kept.put(gpa, io, seq, line)) {
                st.lost = true;
            }
        } else if (id != null) {
            if (st.init_id) |init_id| if (std.mem.eql(u8, init_id, key)) if (m.get("result")) |result| {
                if (json.stringifyAlloc(gpa, result)) |text| {
                    if (st.init) |old| gpa.free(old);
                    st.init = text;
                } else |_| {}
            };
            if (attached) |c| {
                st.removeRequest(gpa, key);
                c.out.pushLine(gpa, io, line);
            } else {
                const own_key = gpa.dupe(u8, key) catch return;
                const own_line = gpa.dupe(u8, line) catch return gpa.free(own_key);
                st.answers.append(gpa, .{ .seq = seq, .key = own_key, .line = own_line }) catch {
                    gpa.free(own_key);
                    gpa.free(own_line);
                };
            }
        }
    }

    fn acceptTask(s: *Serving) Io.Cancelable!void {
        while (true) {
            const stream = s.server.accept(s.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => {
                    var buffer: [256]u8 = undefined;
                    var fixed: std.heap.FixedBufferAllocator = .init(&buffer);
                    log("the relay could not take a connection: {s}", .{osError(fixed.allocator(), e) catch ""});
                    try s.io.sleep(.fromMilliseconds(100), .awake);
                    continue;
                },
            };
            const conn = s.register(stream) orelse continue;
            s.tasks.concurrent(s.io, connectionTask, .{ s, conn }) catch s.drop(conn);
        }
    }

    fn register(s: *Serving, stream: Io.net.Stream) ?*Conn {
        const conn = s.gpa.create(Conn) catch {
            stream.close(s.io);
            return null;
        };
        conn.* = .{ .stream = stream };
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        s.conns.append(s.gpa, conn) catch {
            conn.unref(s.gpa, s.io);
            return null;
        };
        return conn;
    }

    /// Takes the connection out of `conns` and lets the reference of its task go.
    fn drop(s: *Serving, conn: *Conn) void {
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            for (s.conns.items, 0..) |c, i| if (c == conn) {
                _ = s.conns.swapRemove(i);
                break;
            };
        }
        conn.unref(s.gpa, s.io);
    }

    /// A connection of a gasho-daemon: it attaches (or closes the relay), then speaks JSON-RPC to the agent through it.
    fn connectionTask(s: *Serving, conn: *Conn) Io.Cancelable!void {
        defer s.drop(conn);
        var lines: proc.LineReader = undefined;
        lines.init(s.gpa, s.io, conn.file());
        defer lines.deinit();
        const first = try nextLine(&lines) orelse return;
        {
            var arena: std.heap.ArenaAllocator = .init(s.gpa);
            defer arena.deinit();
            const op = opOf(json.parse(arena.allocator(), first) catch .null) orelse return;
            if (std.mem.eql(u8, op, "close")) return s.close();
            if (!std.mem.eql(u8, op, "attach")) return;
        }
        _ = conn.ref();
        s.tasks.concurrent(s.io, writeTask, .{ s, conn }) catch {
            conn.unref(s.gpa, s.io);
            return;
        };
        s.greet(conn) catch {
            conn.out.close(s.gpa, s.io, null);
            return;
        };
        while (try nextLine(&lines)) |line| {
            switch (s.fromDaemon(conn, line)) {
                .go_on => {},
                .detach => break,
                .close => return s.close(),
            }
        }
        // Detached, or the connection ended: what the agent says from now on is kept.
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            if (s.mine(conn)) s.letGo();
        }
        try conn.written.wait(s.io);
    }

    fn writeTask(s: *Serving, conn: *Conn) Io.Cancelable!void {
        defer conn.unref(s.gpa, s.io);
        defer conn.written.set(s.io);
        defer _ = std.c.shutdown(conn.stream.socket.handle, std.c.SHUT.WR);
        while (try conn.out.next(s.io)) |line| {
            defer s.gpa.free(line);
            conn.file().writeStreamingAll(s.io, line) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            };
        }
    }

    /// The Hello, and what was kept; the connection is the one attached from here on.
    fn greet(s: *Serving, conn: *Conn) !void {
        const gpa = s.gpa;
        const io = s.io;
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        const st = &s.state;
        st.serials += 1;
        conn.serial = st.serials;
        const inflight = try a.alloc(json.Value, st.requests.count());
        for (inflight, st.requests.values()) |*v, text| v.* = try json.parse(a, text);
        const hello = try json.from(a, .{ .relay = .{
            .protocol = s.speaks.protocol,
            .version = s.speaks.version,
            .pid = s.pid,
            .initialize = if (st.init) |text| try json.parse(a, text) else json.Value.null,
            .nextId = st.next_id,
            .inflight = inflight,
            .lost = st.lost,
        } });
        st.lost = false;
        conn.out.pushLine(gpa, io, try json.stringifyAlloc(a, hello));
        // What it kept, in the order the agent said it.
        var given: std.ArrayList(Kept.Line) = .empty;
        for (st.asks.values()) |ask| try given.append(a, .{ .seq = ask.seq, .line = ask.line });
        st.kept.take(a, io, &given);
        for (st.answers.items) |answer| {
            st.removeRequest(gpa, answer.key);
            given.append(a, .{ .seq = answer.seq, .line = answer.line }) catch {};
        }
        std.mem.sort(Kept.Line, given.items, {}, struct {
            fn lessThan(_: void, x: Kept.Line, y: Kept.Line) bool {
                return x.seq < y.seq;
            }
        }.lessThan);
        for (given.items) |g| conn.out.pushLine(gpa, io, g.line);
        for (st.answers.items) |answer| {
            gpa.free(answer.key);
            gpa.free(answer.line);
        }
        st.answers.clearRetainingCapacity();
        // Another gasho-daemon attached before is let go.
        s.letGo();
        st.client = conn.ref();
    }

    /// Under `mutex`.
    fn mine(s: *const Serving, conn: *const Conn) bool {
        const c = s.state.client orelse return false;
        return c.serial == conn.serial;
    }

    /// A line of a gasho-daemon that attached.
    fn fromDaemon(s: *Serving, conn: *Conn, line: []const u8) enum { go_on, detach, close } {
        const gpa = s.gpa;
        const io = s.io;
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const m = json.parse(a, line) catch return .go_on;
        if (m != .object) return .go_on;
        if (opOf(m)) |op| {
            // Only the gasho-daemon attached closes the relay so: one let go of is not.
            if (std.mem.eql(u8, op, "close")) {
                s.mutex.lockUncancelable(io);
                defer s.mutex.unlock(io);
                return if (s.mine(conn)) .close else .go_on;
            }
            return if (std.mem.eql(u8, op, "detach")) .detach else .go_on;
        }
        const id: ?json.Value = if (m.get("id")) |i| (if (i == .null) null else i) else null;
        const method = json.Value.asString(m.get("method"));
        if (id) |i| {
            const key = json.stringifyAlloc(a, i) catch return .go_on;
            s.mutex.lockUncancelable(io);
            defer s.mutex.unlock(io);
            const st = &s.state;
            if (method) |name| {
                const initialize = std.mem.eql(u8, name, "initialize");
                // Answered by the relay once the agent has: an agent is initialized once.
                if (initialize) if (st.init) |init| {
                    if (s.mine(conn)) answer: {
                        var answer = json.empty_object;
                        json.put(a, &answer, "jsonrpc", .{ .string = "2.0" }) catch break :answer;
                        json.put(a, &answer, "id", i) catch break :answer;
                        json.put(a, &answer, "result", json.parse(a, init) catch break :answer) catch break :answer;
                        st.client.?.out.pushLine(gpa, io, json.stringifyAlloc(a, answer) catch break :answer);
                    }
                    return .go_on;
                };
                if (initialize) {
                    if (gpa.dupe(u8, key)) |copy| {
                        if (st.init_id) |old| gpa.free(old);
                        st.init_id = copy;
                    } else |_| {}
                }
                if (json.Value.asU64(i)) |n| st.next_id = @max(st.next_id, n +| 1);
                if (json.stringifyAlloc(gpa, m)) |text| {
                    State.putOwned([]u8, gpa, &st.requests, key, text, State.freeText);
                } else |_| {}
            } else {
                st.removeAsk(gpa, key);
            }
        }
        s.to_agent.pushLine(gpa, io, line);
        return .go_on;
    }
};

/// The next line, null at the end or on a failure to read.
fn nextLine(lines: *proc.LineReader) Io.Cancelable!?[]const u8 {
    return lines.next() catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => null,
    };
}

/// `/relay/op`.
fn opOf(v: json.Value) ?[]const u8 {
    const relay = v.get("relay") orelse return null;
    return json.Value.asString(relay.get("op"));
}

/// `gasho-daemon acp-relay <config.json>`: runs the agent of the settings and relays it, until it ends.
pub fn main(gpa: Allocator, io: Io, args: []const []const u8) u8 {
    if (args.len == 0) {
        stderr("usage: gasho-daemon acp-relay <config.json>\n");
        return 2;
    }
    const file = args[0];
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var why: Why = .{};
    const cfg = readConfig(arena, io, file, &why) catch {
        const said = std.fmt.allocPrint(arena, "cannot read {s}: {s}\n", .{ file, why.text }) catch return 1;
        stderr(said);
        return 1;
    };
    const code = relayAgent(gpa, io, arena, cfg);
    removeFiles(arena, io, cfg);
    return code;
}

fn stderr(text: []const u8) void {
    var left = text;
    while (left.len > 0) {
        const n = std.c.write(2, left.ptr, left.len);
        if (n <= 0) return;
        left = left[@intCast(n)..];
    }
}

fn readConfig(arena: Allocator, io: Io, file: []const u8, why: *Why) error{ Failed, OutOfMemory }!RelayConfig {
    const text = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.InvalidUtf8 => return why.fail(arena, "stream did not contain valid UTF-8", .{}),
        else => return why.fail(arena, "{s}", .{try osError(arena, e)}),
    };
    return RelayConfig.parse(arena, text, why);
}

fn relayAgent(gpa: Allocator, io: Io, arena: Allocator, cfg: RelayConfig) u8 {
    var server = listen(io, cfg.socket) catch |e| {
        log("the relay cannot listen on {s}: {s}", .{ cfg.socket, osError(arena, e) catch "" });
        return 1;
    };
    var child = spawnAgent(arena, io, cfg) catch |e| {
        server.deinit(io);
        log("the relay cannot start {s}: {s}", .{ cfg.bin, osError(arena, e) catch "" });
        return 1;
    };
    // One still running when this fails is killed.
    defer child.deinit(io);
    const stdin = child.stdin.?;
    // The relay closes it.
    child.stdin = null;
    const pid: i64 = child.pid;
    log("the relay {s} runs {s} {s} (pid {d})", .{ cfg.name, cfg.bin, std.mem.join(arena, " ", cfg.args) catch "", pid });
    const serving = Serving.start(gpa, io, child.stdout.?, .{ .file = stdin, .socket = false }, server, cfg, .this(), pid) catch |e| {
        log("the relay cannot serve: {t}", .{e});
        return 1;
    };
    defer serving.deinit();
    const end = serving.wait() catch return 1;
    if (end == .closed) {
        if ((child.waitTimeout(io, END_WAIT) catch return 1) == null) {
            log("the agent did not end once its input was closed; killing it", .{});
            child.signal(.KILL);
        }
    }
    _ = child.wait(io) catch {};
    log("the relay {s} ends ({s})", .{ cfg.name, end.name() });
    return 0;
}

fn spawnAgent(arena: Allocator, io: Io, cfg: RelayConfig) !proc.Child {
    return proc.spawn(arena, io, .{
        .argv = try std.mem.concat(arena, []const u8, &.{ &.{cfg.bin}, cfg.args }),
        .cwd = cfg.cwd,
        .env = cfg.env,
        .clear_env = true,
        .stdin = .pipe,
        .stdout = .pipe,
        .stderr = .ignore,
    });
}

// ---- gasho-daemon's side ----

/// Starts a relay of these settings (written beside its socket): a process of its own, in tests the relay in this
/// process (null). Returns once it is started; the relay is waited for after. What `cfg` holds is valid during the call.
pub const Launch = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, arena: Allocator, cfg: RelayConfig, why: *Why) error{ Failed, OutOfMemory, Canceled }!?proc.Child,
};

/// `command` as it runs in a systemd user scope of its own named so (Terminals.inOwnScope).
pub const Scope = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, arena: Allocator, name: []const u8, command: []const []const u8) error{ Failed, OutOfMemory, Canceled }![]const []const u8,
};

/// Starts relays as processes of their own: `program acp-relay <config.json>` with `env`, in a session of its own (setsid)
/// and in a scope of its own, writing its log beside its socket.
pub const ProcessLaunch = struct {
    io: Io,
    program: []const u8,
    env: []const proc.EnvVar,
    scope: Scope,

    /// `p` must stay where it is while the Launch is used.
    pub fn launch(p: *ProcessLaunch) Launch {
        return .{ .ctx = p, .call = call };
    }

    fn call(ctx: *anyopaque, arena: Allocator, cfg: RelayConfig, why: *Why) error{ Failed, OutOfMemory, Canceled }!?proc.Child {
        const p: *ProcessLaunch = @ptrCast(@alignCast(ctx));
        const io = p.io;
        const command = try p.scope.call(
            p.scope.ctx,
            arena,
            try std.fmt.allocPrint(arena, "gasho-acp-relay-{s}", .{cfg.name}),
            try relayCommand(arena, p.program, try cfg.file(arena)),
        );
        const path = try arena.dupeSentinel(u8, try cfg.logFile(arena), 0);
        const fd = std.c.open(path, .{ .ACCMODE = .WRONLY, .CREAT = true, .APPEND = true, .CLOEXEC = true }, @as(std.c.mode_t, 0o600));
        if (fd < 0) {
            const code = std.c._errno().*;
            return why.fail(arena, "{s} (os error {d})", .{ std.mem.span(strerror(code)), code });
        }
        const out: File = .{ .handle = fd, .flags = .{ .nonblocking = false } };
        defer out.close(io);
        return proc.spawn(arena, io, .{
            .argv = command,
            .env = p.env,
            .clear_env = true,
            // A session of its own, so that it outlives gasho-daemon.
            .new_session = true,
            .stdin = .ignore,
            .stdout = .{ .file = out },
            .stderr = .{ .file = out },
        }) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return why.fail(arena, "{s}", .{try osError(arena, e)}),
        };
    }
};

/// A connection to a relay just attached to: what it said, and the answers taken over by their numbers. What the relay
/// gives again is read once `reading` goes.
pub const Attached = struct {
    rpc: *AcpRpc,
    hello: Hello,
    /// Each is the caller's to `deinit`.
    adopted: []acp.Pending,
    reading: acp.Reading,

    /// Lets go of the adopted answers and of the connection (not closed).
    pub fn deinit(a: *Attached) void {
        for (a.adopted) |*p| p.deinit();
        a.rpc.unref();
    }
};

/// What gasho-daemon got when it attached to a relay. What it holds is in the arena given.
pub const AttachResult = union(enum) {
    ok: Attached,
    /// Nobody listens on its socket: the relay ended (what it left is removed).
    gone,
    /// It speaks a protocol this gasho-daemon does not: stop it (Relays.stop).
    unsupported: Hello,
    failed: []const u8,
};

pub const Started = struct {
    /// In the arena given.
    name: []const u8,
    /// The caller's: `close` or `detach` it, then `unref`.
    rpc: *AcpRpc,
};

/// The relays of one kind of agent, in a folder of their own of the state folder.
pub const Relays = struct {
    gpa: Allocator,
    io: Io,
    /// Where the tasks of the connections run.
    group: *Io.Group,
    /// Not copied: lives as long as this.
    dir: []const u8,
    launch: Launch,
    /// How many bytes of updates the relays keep while nobody is attached.
    keep: u64 = KEEP,
    start_wait: Io.Duration = START_WAIT,
    attach_wait: Io.Duration = ATTACH_WAIT,
    close_wait: Io.Duration = CLOSE_WAIT,

    fn socketOf(r: *const Relays, arena: Allocator, name: []const u8) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, "{s}/{s}.sock", .{ r.dir, name });
    }

    fn configOf(r: *const Relays, arena: Allocator, name: []const u8) Allocator.Error!RelayConfig {
        return .{
            .name = name,
            .socket = try r.socketOf(arena, name),
            .kept = try std.fmt.allocPrint(arena, "{s}/{s}.kept", .{ r.dir, name }),
            .keep = r.keep,
        };
    }

    /// The relays whose sockets are here, sorted. In `arena`.
    pub fn names(r: *const Relays, arena: Allocator) Allocator.Error![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        var dir = Dir.cwd().openDir(r.io, r.dir, .{ .iterate = true }) catch return &.{};
        defer dir.close(r.io);
        var it = dir.iterate();
        while (it.next(r.io) catch null) |entry| {
            if (!std.unicode.utf8ValidateSlice(entry.name) or !std.mem.endsWith(u8, entry.name, ".sock")) continue;
            try out.append(arena, try arena.dupe(u8, entry.name[0 .. entry.name.len - ".sock".len]));
        }
        std.mem.sort([]const u8, out.items, {}, struct {
            fn lessThan(_: void, a: []const u8, b: []const u8) bool {
                return std.mem.lessThan(u8, a, b);
            }
        }.lessThan);
        return out.items;
    }

    /// Starts `command` in a new relay, and attaches to it: its name, and the connection. `agent` lives as long as the
    /// connection.
    pub fn start(
        r: *const Relays,
        arena: Allocator,
        agent: []const u8,
        command: AgentCommand,
        handler: acp.Handler,
        why: *Why,
    ) error{ Failed, OutOfMemory, Canceled }!Started {
        const io = r.io;
        privateDir(io, r.dir) catch |e| return why.fail(arena, "中継のフォルダーを作れませんでした：{s}", .{try osError(arena, e)});
        // Short, for the path of its socket: few relays run at once.
        var random: [4]u8 = undefined;
        io.random(&random);
        const name = try std.fmt.allocPrint(arena, "r{x}", .{&random});
        var cfg = try r.configOf(arena, name);
        // Unix sockets take a path of about 100 bytes at most (104 on macOS).
        if (cfg.socket.len > 100) return why.fail(arena, "中継のソケットのパスが長すぎます：{s}", .{cfg.socket});
        cfg.bin = command.bin;
        cfg.args = command.args;
        cfg.cwd = command.cwd;
        cfg.env = command.env;
        for ([_][]const u8{ cfg.socket, cfg.kept }) |path| {
            if (!std.unicode.utf8ValidateSlice(path)) return why.fail(arena, "path contains invalid UTF-8 characters", .{});
        }
        const text = try std.fmt.allocPrint(arena, "{s}\n", .{try cfg.stringify(arena)});
        fs.writePrivate(io, try cfg.file(arena), text) catch |e| return why.fail(arena, "{s}", .{try osError(arena, e)});
        var launch_why: Why = .{};
        var relay = r.launch.call(r.launch.ctx, arena, cfg, &launch_why) catch |e| {
            removeFiles(arena, io, cfg);
            return switch (e) {
                error.Failed => why.fail(arena, "中継を起動できませんでした：{s}", .{launch_why.text}),
                else => |other| other,
            };
        };
        // Once let go of, it is not waited for: the relay runs on, and is reaped when it ends.
        defer if (relay) |*c| c.detach(io);
        const begun = Io.Clock.awake.now(io);
        while (true) {
            if (connect(io, cfg.socket)) |stream| {
                // A relay this gasho-daemon starts is of its own version.
                const e = switch (try r.attachOver(arena, agent, stream, handler, false)) {
                    .ok => |attached| {
                        var a = attached;
                        a.reading.go();
                        for (a.adopted) |*p| p.deinit();
                        return .{ .name = name, .rpc = a.rpc };
                    },
                    .failed => |e| e,
                    else => "中継が答えませんでした。",
                };
                r.giveUp(arena, cfg, if (relay) |*c| c else null);
                return why.fail(arena, "{s}", .{e});
            } else |e| if (e == error.Canceled) return error.Canceled;
            if (begun.untilNow(io, .awake).nanoseconds >= r.start_wait.nanoseconds) break;
            try io.sleep(.fromMilliseconds(50), .awake);
        }
        // The end of its log tells why (read before it is removed).
        const said = fs.readText(arena, io, try cfg.logFile(arena)) catch "";
        const trimmed = std.mem.trim(u8, said, " \t\r\n\x0b\x0c");
        var from = trimmed.len;
        var lines: usize = 0;
        while (from > 0) : (from -= 1) {
            if (trimmed[from - 1] != '\n') continue;
            lines += 1;
            if (lines == 5) break;
        }
        const tail = trimmed[from..];
        r.giveUp(arena, cfg, if (relay) |*c| c else null);
        if (tail.len == 0) return why.fail(arena, "中継が起動しませんでした", .{});
        return why.fail(arena, "中継が起動しませんでした：\n{s}", .{tail});
    }

    /// Ends a relay just started that is not used, and its agent, which gasho-daemon runs as its own child instead:
    /// told to close, and killed when it does not end by that.
    fn giveUp(r: *const Relays, arena: Allocator, cfg: RelayConfig, relay: ?*proc.Child) void {
        const io = r.io;
        r.stop(arena, cfg.name) catch {};
        if (relay) |c| {
            const ended = c.waitTimeout(io, r.close_wait) catch null;
            if (ended == null) {
                log("the relay {s} did not close; killing it and its agent", .{cfg.name});
                // To the relay's process group, which its agent is in: the relay leads a session of its own
                // (ProcessLaunch), and is not reaped yet, so the number is still its.
                proc.killGroup(c.pid, .KILL);
                const old = io.swapCancelProtection(.blocked);
                defer _ = io.swapCancelProtection(old);
                _ = c.wait(io) catch {};
            }
        }
        removeFiles(arena, io, cfg);
    }

    /// Attaches again to the relay `name`.
    pub fn attach(
        r: *const Relays,
        arena: Allocator,
        agent: []const u8,
        name: []const u8,
        handler: acp.Handler,
    ) error{ OutOfMemory, Canceled }!AttachResult {
        const socket = try r.socketOf(arena, name);
        const stream = connect(r.io, socket) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.FileNotFound, error.ConnectionRefused => {
                removeFiles(arena, r.io, try r.configOf(arena, name));
                return .gone;
            },
            else => return .{ .failed = try std.fmt.allocPrint(arena, "{s}: {s}", .{ socket, try osError(arena, e) }) },
        };
        return r.attachOver(arena, agent, stream, handler, true);
    }

    /// Stops the relay `name`, and its agent: every version of the relay takes `close`.
    pub fn stop(r: *const Relays, arena: Allocator, name: []const u8) error{ OutOfMemory, Canceled }!void {
        const io = r.io;
        if (connect(io, try r.socketOf(arena, name))) |stream| {
            defer stream.close(io);
            const file: File = .{ .handle = stream.socket.handle, .flags = .{ .nonblocking = false } };
            file.writeStreamingAll(io, acp.RELAY_CLOSE) catch |e| if (e == error.Canceled) return error.Canceled;
            stream.shutdown(io, .send) catch {};
        } else |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.FileNotFound, error.ConnectionRefused => removeFiles(arena, io, try r.configOf(arena, name)),
            else => {},
        }
    }

    /// Attaches over a connection to a relay: says this gasho-daemon's protocol and version, and reads the relay's Hello.
    /// `check`: refused when the relay speaks a protocol this one does not. Takes `stream`.
    fn attachOver(
        r: *const Relays,
        arena: Allocator,
        agent: []const u8,
        stream: Io.net.Stream,
        handler: acp.Handler,
        check: bool,
    ) error{ OutOfMemory, Canceled }!AttachResult {
        const io = r.io;
        const gpa = r.gpa;
        var taken = false;
        defer if (!taken) stream.close(io);
        const file: File = .{ .handle = stream.socket.handle, .flags = .{ .nonblocking = false } };
        const first = try json.from(arena, .{ .relay = .{ .op = "attach", .protocol = PROTOCOL, .version = daemon_version } });
        file.writeStreamingAll(io, try std.fmt.allocPrint(arena, "{s}\n", .{try json.stringifyAlloc(arena, first)})) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return .{ .failed = try osError(arena, e) },
        };
        const lines = try gpa.create(proc.LineReader);
        lines.init(gpa, io, file);
        defer if (!taken) {
            lines.deinit();
            gpa.destroy(lines);
        };
        const got = task.withTimeout(io, r.attach_wait, proc.LineReader.next, .{lines}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            error.Timeout => return .{ .failed = "中継が答えませんでした。" },
            error.InvalidUtf8 => return .{ .failed = "stream did not contain valid UTF-8" },
            error.ReadFailed => return .{ .failed = try osError(arena, lines.reader.err orelse error.ReadFailed) },
            error.ConcurrencyUnavailable => return .{ .failed = "ConcurrencyUnavailable" },
        };
        const line = try arena.dupe(u8, got orelse return .gone);
        const unreadable: AttachResult = .{ .failed = "中継の答えが読めませんでした。" };
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return unreadable,
        };
        const hello = Hello.parse(v.get("relay") orelse return unreadable) orelse return unreadable;
        if (check and (hello.protocol < OLDEST or hello.protocol > PROTOCOL)) return .{ .unsupported = hello };
        var inflight: std.ArrayList(u64) = .empty;
        for (hello.inflight) |m| {
            if (json.Value.asU64(m.get("id"))) |id| try inflight.append(arena, id);
        }
        const over = AcpRpc.overRelay(gpa, io, r.group, arena, agent, lines, file, handler, hello.next_id, inflight.items) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return .{ .failed = try std.fmt.allocPrint(arena, "{t}", .{e}) },
        };
        taken = true;
        return .{ .ok = .{ .rpc = over.rpc, .hello = hello, .adopted = over.adopted, .reading = over.reading } };
    }

    fn connect(io: Io, socket: []const u8) !Io.net.Stream {
        const address = try Io.net.UnixAddress.init(socket);
        return address.connect(io);
    }
};
