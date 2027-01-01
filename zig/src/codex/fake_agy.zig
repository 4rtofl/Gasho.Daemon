// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A stand-in for `agy acp` (Antigravity CLI 1.5.25), in this process (acp_rpc/tests.rs's FakeAgy), for the tests: what
//! it says has the shapes seen of the real one (4rtofl/Gasho.Daemon#97's comments). Never the real agy. A connection to
//! it is one process of agy; what it keeps of its conversations (World) outlives the connection, as agy's files do.
//!
//!     const agy = try FakeAgy.create(testing.allocator, testing.io);
//!     defer agy.destroy();                 // after the connections to it have ended (their group canceled)
//!     const rpc = try agy.connect(&group, handler);
//!
//! What `world` points to is read and changed between `lock` and `unlock`.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const proc = @import("../base/proc.zig");
const acp = @import("acp_rpc.zig");
const AcpRpc = acp.AcpRpc;
const Outbox = acp.Outbox;
const mock_agy = @import("../agents/mock/agy.zig");

const Value = json.Value;

/// Waits until `f(ctx)` holds, 5 s at most.
pub fn until(io: Io, ctx: anytype, comptime f: fn (@TypeOf(ctx)) bool) !void {
    for (0..500) |_| {
        if (f(ctx)) return;
        try io.sleep(.fromMilliseconds(10), .awake);
    }
    return error.TimedOut;
}

const Model = struct { id: []const u8, name: []const u8 };

/// The models agy 1.5.25 offers (configOptions' model), its default first.
pub const MODELS = [_]Model{
    .{ .id = "gemini-4-neon", .name = "Gemini 4 Neon" },
    .{ .id = "gemini-4-carbon", .name = "Gemini 4 Carbon" },
    .{ .id = "gemini-4-hydrogen", .name = "Gemini 4 Hydrogen" },
    .{ .id = "gemini-pro-orchestrator-neon", .name = "Gemini Pro Orchestrator Neon" },
    .{ .id = "gemini-pro-orchestrator", .name = "Gemini Pro Orchestrator" },
    .{ .id = "gemini-pro-orchestrator-argon", .name = "Gemini Pro Orchestrator Argon" },
    .{ .id = "claude-opus-5-5", .name = "Claude Opus 5.5" },
    .{ .id = "claude-sonnet-5-5", .name = "Claude Sonnet 5.5" },
};

const ORDER = [_][]const u8{ "low", "medium", "high", "xhigh" };

/// The thinking levels of a model, as agy 1.5.26 had them: Carbon and the Claude models have no "xhigh", and the
/// Orchestrator models have no thought_level at all.
pub fn levelsOf(model: []const u8) []const []const u8 {
    if (std.mem.startsWith(u8, model, "gemini-pro-orchestrator")) return &.{};
    if (std.mem.eql(u8, model, "gemini-4-carbon") or std.mem.startsWith(u8, model, "claude-")) return ORDER[0..3];
    return &ORDER;
}

/// The level a model takes switched to from one without levels (its default): Neon's "high", the others' "medium".
fn defaultLevelOf(model: []const u8) []const u8 {
    return if (std.mem.eql(u8, model, "gemini-4-neon")) "high" else "medium";
}

fn indexOf(list: []const []const u8, x: []const u8) ?usize {
    for (list, 0..) |y, i| if (std.mem.eql(u8, x, y)) return i;
    return null;
}

/// The level agy 1.5.26 keeps switching a conversation from a model at `level` to `model`: the same when the model has
/// it, else the nearest below, else the lowest it has; its default when the model it leaves has none.
fn levelAfter(level: []const u8, model: []const u8) []const u8 {
    const levels = levelsOf(model);
    if (levels.len == 0 or level.len == 0) return if (levels.len == 0) "" else defaultLevelOf(model);
    var i: usize = (indexOf(&ORDER, level) orelse 0) + 1;
    while (i > 0) {
        i -= 1;
        if (indexOf(levels, ORDER[i]) != null) return ORDER[i];
    }
    return levels[0];
}

pub const Said = struct { role: []const u8, text: []const u8 };

/// A conversation agy keeps.
pub const FakeConversation = struct {
    cwd: []const u8,
    title: ?[]const u8 = null,
    /// What was said: (user or agent, text), and other updates ("update", its JSON).
    said: std.ArrayList(Said) = .empty,
    model: []const u8 = "gemini-4-neon",
    /// Empty on a model without thinking levels.
    level: []const u8 = "high",
    /// What `_meta.antigravity.systemPrompt.append` gave it.
    append: ?[]const u8 = null,
    /// Its mode (configOptions' "mode"): "default" when it opens, also again on session/resume and session/load.
    mode: []const u8 = "default",
};

/// tokio's Notify: a permit is kept when nobody waits.
pub const Notify = struct {
    mutex: Io.Mutex = .init,
    cond: Io.Condition = .init,
    permit: bool = false,

    pub fn notifyOne(n: *Notify, io: Io) void {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        n.permit = true;
        n.cond.signal(io);
    }

    pub fn wait(n: *Notify, io: Io) Io.Cancelable!void {
        try n.mutex.lock(io);
        defer n.mutex.unlock(io);
        while (!n.permit) try n.cond.wait(io, &n.mutex);
        n.permit = false;
    }
};

pub const Start = struct { cwd: []const u8, args: []const []const u8 };
pub const Tool = struct { name: []const u8, answer: []const u8 };

pub const World = struct {
    logged_in: bool = true,
    /// The message of session/new's -32000 when not logged in, if not "Authentication required".
    login_message: ?[]const u8 = null,
    /// agy offers no "auto" mode (one older than it, or one that left it out).
    without_auto: bool = false,
    /// agy offers "auto" but refuses to switch to it, as it does without the sandbox of its terminal (the error's shape
    /// is a guess: not seen of the real agy).
    refuse_auto: bool = false,
    /// agy answers the switch to "auto" without an error, but stays in the mode it was in (not seen of the real agy).
    ignore_auto: bool = false,
    /// The mode agy offers but refuses to switch to, other than "auto" (as `refuse_auto`: its shape is a guess).
    refuse: ?[]const u8 = null,
    /// How many of the next session/load and session/resume fail.
    refuse_open: usize = 0,
    /// configOptions names no model (not seen of the real agy).
    without_models: bool = false,
    /// The models whose turns end at once with this text, as agy ends one at a usage limit: without an error.
    spent: std.array_hash_map.String([]const u8) = .empty,
    /// The models whose turns end with this error of session/prompt.
    fails: std.array_hash_map.String(Value) = .empty,
    /// The processes started, and those still running.
    started: usize = 0,
    running: usize = 0,
    /// The folder and the words of each process started with `connectIn`, in order.
    starts: std.ArrayList(Start) = .empty,
    /// Every message received, in the order received.
    received: std.ArrayList(Value) = .empty,
    conversations: std.array_hash_map.String(*FakeConversation) = .empty,
    closed: std.array_hash_map.String(void) = .empty,
    /// Methods whose next request is held, unanswered, until its Notify is told (once).
    hold: std.array_hash_map.String(*Notify) = .empty,
    /// How many times a process asked the client something (a permission, a question).
    asked: usize = 0,
    /// The tool that a turn whose prompt says "道具を使って" calls, and what that answers.
    tool: ?Tool = null,
    /// Where a turn whose prompt says "区切り" waits, once it has begun to write (release).
    gate: Notify = .{},
    /// The processes are the mock of agy's (mock/agy.zig), which keeps its conversations in this folder.
    mock: ?[]const u8 = null,
    /// The output of each process started, the latest last (say, end).
    outs: std.ArrayList(*Conn) = .empty,
    next: u64 = 0,
};

/// What the stand-in's output is told to end with (FakeAgy.end).
const END = "\x00end";

/// The client's end of a process of the stand-in: its output and its input.
pub const Process = struct {
    fd: std.c.fd_t,

    pub fn out(p: Process) Io.File {
        return .{ .handle = p.fd, .flags = .{ .nonblocking = false } };
    }

    pub fn input(p: Process) acp.WriteEnd {
        return .{ .file = p.out(), .socket = true };
    }

    pub fn transport(p: Process) acp.Transport {
        return .{ .read = p.out(), .write = p.input() };
    }
};

const Ask = struct { done: Io.Event = .unset, answer: Value = .null };
const Steered = struct { id: Value, text: []const u8 };

/// One process of the stand-in.
const Conn = struct {
    agy: *FakeAgy,
    fd: std.c.fd_t,
    out: Outbox = .{},
    /// What this process asked of the client, by its id ("1", "2", … as agy numbers them).
    asks: std.array_hash_map.String(*Ask) = .empty,
    next_ask: u64 = 1,
    /// The client offered to answer questions as forms (clientCapabilities.elicitation.form).
    forms: bool = false,
    /// The prompt being answered (its request id), and a prompt sent while it is (steering).
    active: ?Value = null,
    steered: ?Steered = null,
    steer: Notify = .{},
    cancel: Notify = .{},

    fn file(c: *const Conn) Io.File {
        return .{ .handle = c.fd, .flags = .{ .nonblocking = false } };
    }

    /// `m` with "jsonrpc".
    fn send(c: *Conn, a: Allocator, m: Value) void {
        var msg = m;
        json.put(a, &msg, "jsonrpc", .{ .string = "2.0" }) catch return;
        const io = c.agy.io;
        c.out.pushLine(c.agy.gpa, io, json.stringifyAlloc(a, msg) catch return);
    }

    fn result(c: *Conn, a: Allocator, id: Value, r: Value) void {
        c.send(a, object(a, .{ .id = id, .result = r }));
    }

    fn fail(c: *Conn, a: Allocator, id: Value, code: i64, message: []const u8) void {
        c.send(a, object(a, .{ .id = id, .@"error" = .{ .code = code, .message = message } }));
    }

    fn update(c: *Conn, a: Allocator, session: []const u8, u: Value) void {
        c.send(a, object(a, .{ .method = "session/update", .params = .{ .sessionId = session, .update = u } }));
    }

    fn chunk(c: *Conn, a: Allocator, session: []const u8, kind: []const u8, text: []const u8) void {
        c.update(a, session, object(a, .{ .sessionUpdate = kind, .content = .{ .type = "text", .text = text } }));
    }

    /// Asks the client: the id is a string, as agy's are.
    fn ask(c: *Conn, a: Allocator, method: []const u8, params: Value) Io.Cancelable!Value {
        const agy = c.agy;
        const io = agy.io;
        agy.lock();
        const id = agy.fmt("{d}", .{c.next_ask});
        c.next_ask += 1;
        agy.world.asked += 1;
        const waiting = agy.one(Ask);
        waiting.* = .{};
        c.asks.put(agy.arena.allocator(), id, waiting) catch @panic("OOM");
        agy.unlock();
        c.send(a, object(a, .{ .id = id, .method = method, .params = params }));
        try waiting.done.wait(io);
        return waiting.answer;
    }

    /// What follows a conversation's start: its commands, and the size of its context.
    fn afterStart(c: *Conn, a: Allocator, session: []const u8) void {
        c.update(a, session, object(a, .{ .sessionUpdate = "available_commands_update", .availableCommands = .{
            .{ .name = "goal", .description = "Run until the specified goal is completely finished." },
            .{ .name = "compact", .description = "Compact the conversation now." },
        } }));
        c.update(a, session, object(a, .{ .sessionUpdate = "usage_update", .used = 0, .size = 1048576 }));
    }

    /// Under the lock.
    fn opened(c: *Conn, a: Allocator, session: []const u8) Value {
        const w = &c.agy.world;
        var available: json.Array = .empty;
        for (modes(w, a)) |m| available.append(a, object(a, .{ .id = m.id, .name = m.name, .description = m.description })) catch @panic("OOM");
        return object(a, .{
            .sessionId = session,
            .models = .{ .availableModels = @as([]const Value, &.{}), .currentModelId = "gemini-4-neon-high" },
            .modes = .{ .availableModes = Value{ .array = available }, .currentModeId = w.conversations.get(session).?.mode },
            .configOptions = configOf(w, a, session),
            ._meta = .{ .antigravity = .{ .tier = json.empty_object } },
        });
    }
};

/// json! for the tests: they may panic when memory runs out.
pub fn object(a: Allocator, x: anytype) Value {
    return json.from(a, x) catch @panic("OOM");
}

const Mode = struct { id: []const u8, name: []const u8, description: []const u8 };

const ALL_MODES = [_]Mode{
    .{ .id = "default", .name = "Default", .description = "Ask before edits and commands, per your permission settings." },
    .{ .id = "accept-edits", .name = "Accept Edits", .description = "Approve file edits in the workspace without asking." },
    .{ .id = "auto", .name = "Auto", .description = "Approve edits and safe commands; ask before irreversible actions." },
    .{ .id = "plan", .name = "Plan", .description = "Plan carefully before executing a task." },
};

/// The modes agy 1.5.32 offers.
fn modes(w: *const World, a: Allocator) []const Mode {
    var out: std.ArrayList(Mode) = .empty;
    for (ALL_MODES) |m| {
        if (std.mem.eql(u8, m.id, "auto") and w.without_auto) continue;
        out.append(a, m) catch @panic("OOM");
    }
    return out.items;
}

/// The options of a conversation, as agy tells them. Under the lock.
fn configOf(w: *const World, a: Allocator, session: []const u8) Value {
    const c = w.conversations.get(session).?;
    var models: json.Array = .empty;
    for (MODELS) |m| models.append(a, object(a, .{ .value = m.id, .name = m.name })) catch @panic("OOM");
    var levels: json.Array = .empty;
    for (levelsOf(c.model)) |l| {
        const name: []const u8 = if (std.mem.eql(u8, l, "xhigh")) "Extra" else capital(a, l);
        levels.append(a, object(a, .{ .value = l, .name = name })) catch @panic("OOM");
    }
    var config: json.Array = .empty;
    if (!w.without_models) {
        config.append(a, object(a, .{ .id = "model", .name = "Model", .category = "model", .type = "select", .currentValue = c.model, .options = Value{ .array = models } })) catch @panic("OOM");
    }
    // A model without thinking levels has no thought_level.
    if (levels.items.len > 0) {
        config.append(a, object(a, .{ .id = "thought_level", .name = "Thinking Level", .category = "thought_level", .type = "select", .currentValue = c.level, .options = Value{ .array = levels } })) catch @panic("OOM");
    }
    var offered: json.Array = .empty;
    for (modes(w, a)) |m| offered.append(a, object(a, .{ .value = m.id, .name = m.name })) catch @panic("OOM");
    config.append(a, object(a, .{ .id = "mode", .name = "Mode", .category = "mode", .type = "select", .currentValue = c.mode, .options = Value{ .array = offered } })) catch @panic("OOM");
    return .{ .array = config };
}

fn capital(a: Allocator, s: []const u8) []const u8 {
    if (s.len == 0) return "";
    const out = a.dupe(u8, s) catch @panic("OOM");
    out[0] = std.ascii.toUpper(out[0]);
    return out;
}

fn strOf(m: Value, path: []const []const u8) ?[]const u8 {
    var v = m;
    for (path) |k| v = v.get(k) orelse return null;
    return Value.asString(v);
}

fn pointer(m: Value, path: []const []const u8) ?Value {
    var v = m;
    for (path) |k| v = v.get(k) orelse return null;
    return v;
}

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn has(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

pub const FakeAgy = struct {
    gpa: Allocator,
    io: Io,
    /// All that lives as long as the stand-in. Used under the lock.
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    world: World = .{},
    /// The tasks of its processes.
    group: Io.Group = .init,
    conns: std.ArrayList(*Conn) = .empty,

    pub fn create(gpa: Allocator, io: Io) !*FakeAgy {
        const f = try gpa.create(FakeAgy);
        f.* = .{ .gpa = gpa, .io = io, .arena = .init(gpa) };
        return f;
    }

    pub fn destroy(f: *FakeAgy) void {
        f.group.cancel(f.io);
        for (f.conns.items) |c| {
            _ = std.c.close(c.fd);
            c.out.deinit(f.gpa);
        }
        f.arena.deinit();
        f.gpa.destroy(f);
    }

    pub fn lock(f: *FakeAgy) void {
        f.mutex.lockUncancelable(f.io);
    }

    pub fn unlock(f: *FakeAgy) void {
        f.mutex.unlock(f.io);
    }

    fn dupe(f: *FakeAgy, s: []const u8) []const u8 {
        return f.arena.allocator().dupe(u8, s) catch @panic("OOM");
    }

    fn fmt(f: *FakeAgy, comptime format: []const u8, args: anytype) []const u8 {
        return std.fmt.allocPrint(f.arena.allocator(), format, args) catch @panic("OOM");
    }

    fn one(f: *FakeAgy, comptime T: type) *T {
        return f.arena.allocator().create(T) catch @panic("OOM");
    }

    fn started(f: *FakeAgy, cwd: []const u8, args: []const []const u8) void {
        f.lock();
        defer f.unlock();
        const a = f.arena.allocator();
        const words = a.alloc([]const u8, args.len) catch @panic("OOM");
        for (args, words) |x, *y| y.* = f.dupe(x);
        f.world.starts.append(a, .{ .cwd = f.dupe(cwd), .args = words }) catch @panic("OOM");
    }

    /// Starts a process of the stand-in in `cwd` with `args` (as `agy` would be), and connects to it.
    pub fn connectIn(f: *FakeAgy, group: *Io.Group, cwd: []const u8, args: []const []const u8, handler: acp.Handler) !*AcpRpc {
        f.started(cwd, args);
        return f.connect(group, handler);
    }

    /// Starts a process of the stand-in, and connects to it.
    pub fn connect(f: *FakeAgy, group: *Io.Group, handler: acp.Handler) !*AcpRpc {
        const p = try f.process();
        return AcpRpc.over(f.gpa, f.io, group, "Antigravity", p.transport(), handler);
    }

    /// Starts a process of the stand-in in `cwd` with `args`, as a relay starts it (acp_relay.zig).
    pub fn processIn(f: *FakeAgy, cwd: []const u8, args: []const []const u8) !Process {
        f.started(cwd, args);
        return f.process();
    }

    /// Starts a process of the stand-in. The descriptor of the client's end is the caller's to close.
    pub fn process(f: *FakeAgy) !Process {
        var fds: [2]std.c.fd_t = undefined;
        if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM | std.c.SOCK.CLOEXEC, 0, &fds) != 0) return error.SystemResources;
        const conn = conn: {
            f.lock();
            defer f.unlock();
            const conn = f.one(Conn);
            conn.* = .{ .agy = f, .fd = fds[1] };
            const a = f.arena.allocator();
            f.conns.append(a, conn) catch @panic("OOM");
            if (f.world.mock) |dir| {
                const store = mock_agy.storeIn(a, dir) catch @panic("OOM");
                try f.group.concurrent(f.io, mockTask, .{ f, conn.fd, store });
                return .{ .fd = fds[0] };
            }
            f.world.started += 1;
            f.world.running += 1;
            f.world.outs.append(a, conn) catch @panic("OOM");
            break :conn conn;
        };
        try f.group.concurrent(f.io, writeTask, .{conn});
        try f.group.concurrent(f.io, readTask, .{conn});
        return .{ .fd = fds[0] };
    }

    /// A process that is the mock of agy (mock/agy.zig), until its input ends.
    fn mockTask(f: *FakeAgy, fd: std.c.fd_t, store: @import("../agents/mock/scenario.zig").Store) Io.Cancelable!void {
        defer _ = std.c.shutdown(fd, std.c.SHUT.WR);
        const file: Io.File = .{ .handle = fd, .flags = .{ .nonblocking = false } };
        mock_agy.serve(f.gpa, f.io, file, file, store, false) catch {};
    }

    /// Writes until the process ends (its input closed), with what it was doing.
    fn writeTask(c: *Conn) Io.Cancelable!void {
        const io = c.agy.io;
        defer _ = std.c.shutdown(c.fd, std.c.SHUT.WR);
        while (try c.out.next(io)) |line| {
            defer c.agy.gpa.free(line);
            if (std.mem.startsWith(u8, line, END)) break;
            c.file().writeStreamingAll(io, line) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            };
        }
    }

    fn readTask(c: *Conn) Io.Cancelable!void {
        const f = c.agy;
        var lines: proc.LineReader = undefined;
        lines.init(f.gpa, f.io, c.file());
        defer lines.deinit();
        while (true) {
            const line = lines.next() catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            } orelse break;
            const m = m: {
                f.lock();
                defer f.unlock();
                const m = json.parse(f.arena.allocator(), f.dupe(line)) catch continue;
                f.world.received.append(f.arena.allocator(), m) catch @panic("OOM");
                break :m m;
            };
            onMessage(c, m) catch |e| return e;
        }
        // The input closed: agy ends.
        {
            f.lock();
            defer f.unlock();
            f.world.running -= 1;
        }
        c.out.close(f.gpa, f.io, null);
    }

    /// Writes a piece of the agent's answer in a conversation, from its latest process (as it does while it works).
    pub fn say(f: *FakeAgy, session: []const u8, text: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena.deinit();
        f.tell(session, object(arena.allocator(), .{ .sessionUpdate = "agent_message_chunk", .content = .{ .type = "text", .text = text } }));
    }

    /// Tells an update of the session from its latest process.
    pub fn tell(f: *FakeAgy, session: []const u8, u: Value) void {
        var arena: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        f.lock();
        defer f.unlock();
        const c = f.world.outs.getLastOrNull() orelse return;
        c.send(a, object(a, .{ .method = "session/update", .params = .{ .sessionId = session, .update = u } }));
    }

    /// Puts a conversation of its latest process in `mode`, as the person does in agy's own screen.
    pub fn switchMode(f: *FakeAgy, session: []const u8, mode: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        f.lock();
        defer f.unlock();
        f.world.conversations.get(session).?.mode = f.dupe(mode);
        const u = object(a, .{ .sessionUpdate = "config_option_update", .configOptions = configOf(&f.world, a, session) });
        const c = f.world.outs.getLastOrNull() orelse return;
        c.send(a, object(a, .{ .method = "session/update", .params = .{ .sessionId = session, .update = u } }));
    }

    /// Asks the client `method` from its latest process, by the request id `id`: what the client answers is in
    /// `received`.
    pub fn ask(f: *FakeAgy, id: []const u8, method: []const u8, params: Value) void {
        var arena: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        f.lock();
        defer f.unlock();
        f.world.asked += 1;
        const c = f.world.outs.getLastOrNull() orelse return;
        c.send(a, object(a, .{ .id = id, .method = method, .params = params }));
    }

    /// Lets a turn waiting at its "区切り" go on.
    pub fn release(f: *FakeAgy) void {
        f.world.gate.notifyOne(f.io);
    }

    /// Ends the latest process by itself (as agy does when it fails): its output closes.
    pub fn end(f: *FakeAgy) void {
        f.lock();
        defer f.unlock();
        const c = f.world.outs.pop() orelse return;
        const line = f.gpa.dupe(u8, END) catch return;
        c.out.push(f.gpa, f.io, line);
    }

    /// The messages received of `method`, in order. In `a`.
    pub fn received(f: *FakeAgy, a: Allocator, method: []const u8) []const Value {
        f.lock();
        defer f.unlock();
        var out: std.ArrayList(Value) = .empty;
        for (f.world.received.items) |m| {
            if (Value.asString(m.get("method"))) |name| if (eq(name, method)) out.append(a, m) catch @panic("OOM");
        }
        return out.items;
    }

    /// A copy of the conversation, in `a`.
    pub fn conversation(f: *FakeAgy, a: Allocator, id: []const u8) ?FakeConversation {
        f.lock();
        defer f.unlock();
        const c = f.world.conversations.get(id) orelse return null;
        var copy = c.*;
        copy.said = .empty;
        copy.said.appendSlice(a, c.said.items) catch @panic("OOM");
        return copy;
    }

    /// Adds a conversation an earlier process kept.
    pub fn keep(f: *FakeAgy, id: []const u8, cwd: []const u8, title: []const u8, said: []const Said) void {
        f.lock();
        defer f.unlock();
        const a = f.arena.allocator();
        const c = f.one(FakeConversation);
        c.* = .{ .cwd = f.dupe(cwd), .title = f.dupe(title) };
        for (said) |s| c.said.append(a, .{ .role = f.dupe(s.role), .text = f.dupe(s.text) }) catch @panic("OOM");
        f.world.conversations.put(a, f.dupe(id), c) catch @panic("OOM");
    }
};

/// Handles a held request once its Notify is told.
fn heldTask(c: *Conn, gate: *Notify, m: Value) Io.Cancelable!void {
    try gate.wait(c.agy.io);
    try onMessage(c, m);
}

fn onMessage(c: *Conn, m: Value) Io.Cancelable!void {
    const f = c.agy;
    const io = f.io;
    var arena: std.heap.ArenaAllocator = .init(f.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const id = m.get("id") orelse Value.null;
    const method = Value.asString(m.get("method")) orelse {
        // An answer to what the stand-in asked.
        f.lock();
        defer f.unlock();
        if (Value.asString(id)) |key| if (c.asks.fetchOrderedRemove(key)) |kv| {
            kv.value.answer = m.get("result") orelse .null;
            kv.value.done.set(io);
        };
        return;
    };
    const held = held: {
        f.lock();
        defer f.unlock();
        break :held if (f.world.hold.fetchOrderedRemove(method)) |kv| kv.value else null;
    };
    if (held) |gate| {
        f.group.concurrent(io, heldTask, .{ c, gate, m }) catch @panic("a task could not start");
        return;
    }
    const p = m.get("params") orelse json.empty_object;
    const session = strOf(p, &.{"sessionId"}) orelse "";
    const not_found = std.fmt.allocPrint(a, "Session not found: {s}", .{session}) catch @panic("OOM");

    if (eq(method, "initialize")) {
        c.forms = pointer(p, &.{ "clientCapabilities", "elicitation", "form" }) != null;
        var auth: json.Array = .empty;
        auth.append(a, object(a, .{ .id = "oauth-personal", .name = "Log in with Google" })) catch @panic("OOM");
        const terminal = pointer(p, &.{ "clientCapabilities", "auth", "terminal" });
        if (terminal != null and terminal.? == .bool and terminal.?.bool) {
            auth.append(a, object(a, .{ .id = "terminal-login", .name = "Log in from the terminal", .type = "terminal", .args = .{"--login"} })) catch @panic("OOM");
        }
        const e = json.empty_object;
        const capabilities = object(a, .{
            .loadSession = true,
            .promptCapabilities = .{ .image = true, .audio = false, .embeddedContext = true },
            .sessionCapabilities = .{ .@"resume" = e, .close = e, .load = e, .list = e, .additionalDirectories = e, .fork = e },
            .auth = .{ .logout = e },
            ._meta = .{ .antigravity = .{ .tier = true, .systemPrompt = .{ .append = true }, .autoReview = true } },
        });
        c.result(a, id, object(a, .{
            .protocolVersion = 1,
            .agentCapabilities = capabilities,
            .load_session = true,
            .agentInfo = .{ .name = "Antigravity ACP Server", .version = "1.5.25" },
            .authMethods = Value{ .array = auth },
        }));
    } else if (eq(method, "session/new")) {
        f.lock();
        if (!f.world.logged_in) {
            const message = f.world.login_message orelse "Authentication required";
            f.unlock();
            return c.fail(a, id, -32000, message);
        }
        f.world.next += 1;
        const sid = f.fmt("00000000-0000-4000-8000-{d:0>12}", .{f.world.next});
        const conversation = f.one(FakeConversation);
        conversation.* = .{
            .cwd = f.dupe(strOf(p, &.{"cwd"}) orelse ""),
            .append = if (strOf(p, &.{ "_meta", "antigravity", "systemPrompt", "append" })) |x| f.dupe(x) else null,
        };
        f.world.conversations.put(f.arena.allocator(), sid, conversation) catch @panic("OOM");
        const opened = c.opened(a, sid);
        f.unlock();
        c.result(a, id, opened);
        c.afterStart(a, sid);
    } else if (eq(method, "session/list")) {
        var sessions: json.Array = .empty;
        {
            f.lock();
            defer f.unlock();
            var i = f.world.conversations.count();
            while (i > 0) {
                i -= 1;
                const conv = f.world.conversations.values()[i];
                sessions.append(a, object(a, .{ .sessionId = f.world.conversations.keys()[i], .cwd = conv.cwd, .title = conv.title, .updatedAt = "2026-12-08T02:32:55Z" })) catch @panic("OOM");
            }
        }
        c.result(a, id, object(a, .{ .sessions = Value{ .array = sessions } }));
    } else if (eq(method, "session/load") or eq(method, "session/resume")) {
        var said: std.ArrayList(Said) = .empty;
        {
            f.lock();
            defer f.unlock();
            if (f.world.refuse_open > 0) {
                f.world.refuse_open -= 1;
                return c.fail(a, id, -32603, "cannot start the MCP server");
            }
            const conv = f.world.conversations.get(session) orelse return c.fail(a, id, -32002, not_found);
            _ = f.world.closed.orderedRemove(session);
            // The model and its level go back to the defaults, after session/resume as after session/load (as agy
            // 1.5.25 did).
            conv.model = "gemini-4-neon";
            conv.level = "high";
            conv.mode = "default";
            said.appendSlice(a, conv.said.items) catch @panic("OOM");
        }
        if (eq(method, "session/load")) {
            for (said.items) |s| {
                if (eq(s.role, "update")) {
                    c.update(a, session, json.parse(a, s.text) catch @panic("an update that is not JSON"));
                    continue;
                }
                c.chunk(a, session, if (eq(s.role, "user")) "user_message_chunk" else "agent_message_chunk", s.text);
            }
        }
        f.lock();
        const opened = c.opened(a, session);
        const title = f.world.conversations.get(session).?.title;
        f.unlock();
        c.result(a, id, opened);
        c.afterStart(a, session);
        if (title) |t| c.update(a, session, object(a, .{ .sessionUpdate = "session_info_update", .title = t }));
    } else if (eq(method, "session/close")) {
        {
            f.lock();
            defer f.unlock();
            f.world.closed.put(f.arena.allocator(), f.dupe(session), {}) catch @panic("OOM");
        }
        c.result(a, id, json.empty_object);
    } else if (eq(method, "session/set_config_option")) {
        const value = strOf(p, &.{"value"}) orelse "";
        const config = strOf(p, &.{"configId"}) orelse "";
        var told: Value = undefined;
        {
            f.lock();
            defer f.unlock();
            const w = &f.world;
            var offered = false;
            for (modes(w, a)) |mode| offered = offered or eq(mode.id, value);
            const refused = (eq(value, "auto") and w.refuse_auto) or (w.refuse != null and eq(w.refuse.?, value));
            const ignored = eq(value, "auto") and w.ignore_auto;
            const conv = w.conversations.get(session) orelse return c.fail(a, id, -32002, not_found);
            var is_model = false;
            for (MODELS) |model| is_model = is_model or eq(model.id, value);
            if (eq(config, "model") and is_model) {
                conv.level = levelAfter(conv.level, f.dupe(value));
                conv.model = f.dupe(value);
            } else if (eq(config, "thought_level") and indexOf(levelsOf(conv.model), value) != null) {
                conv.level = f.dupe(value);
            } else if (eq(config, "mode") and refused) {
                return c.fail(a, id, -32603, std.fmt.allocPrint(a, "{s} mode needs the terminal sandbox, which is not available", .{value}) catch @panic("OOM"));
            } else if (eq(config, "mode") and ignored) {
                // Stays.
            } else if (eq(config, "mode") and offered) {
                conv.mode = f.dupe(value);
            } else {
                return c.fail(a, id, -32602, "Invalid params");
            }
            told = configOf(w, a, session);
        }
        c.result(a, id, object(a, .{ .configOptions = told }));
        c.update(a, session, object(a, .{ .sessionUpdate = "config_option_update", .configOptions = told }));
    } else if (eq(method, "session/cancel")) {
        c.cancel.notifyOne(io);
    } else if (eq(method, "session/prompt")) {
        {
            f.lock();
            defer f.unlock();
            if (f.world.closed.contains(session)) return c.fail(a, id, -32002, not_found);
        }
        var text: std.ArrayList(u8) = .empty;
        if (Value.asArray(p.get("prompt"))) |blocks| for (blocks) |b| {
            if (strOf(b, &.{"text"})) |t| text.appendSlice(a, t) catch @panic("OOM");
        };
        f.lock();
        if (c.active) |first| {
            // Sent while a turn goes on: the first prompt ends at once, without its usage; the turn goes on.
            c.steered = .{ .id = id, .text = f.dupe(text.items) };
            f.unlock();
            c.result(a, first, object(a, .{ .stopReason = "end_turn" }));
            c.steer.notifyOne(io);
            return;
        }
        c.active = id;
        const own_text = f.dupe(text.items);
        f.unlock();
        f.group.concurrent(io, turn, .{ c, id, session, own_text, p }) catch @panic("a task could not start");
    } else {
        c.fail(a, id, -32601, std.fmt.allocPrint(a, "Method not found: {s}", .{method}) catch @panic("OOM"));
    }
}

fn usage(a: Allocator, total: i64) Value {
    return object(a, .{ .inputTokens = total - 20, .outputTokens = 20, .cachedReadTokens = 0, .cachedWriteTokens = 0, .thoughtTokens = 5, .totalTokens = total });
}

fn idle(c: *Conn) void {
    c.agy.lock();
    defer c.agy.unlock();
    c.active = null;
}

fn finish(c: *Conn, a: Allocator, id: Value, session: []const u8, reply: []const u8, stop: []const u8) void {
    const f = c.agy;
    if (reply.len > 0) {
        c.chunk(a, session, "agent_message_chunk", reply);
        f.lock();
        defer f.unlock();
        f.world.conversations.get(session).?.said.append(f.arena.allocator(), .{ .role = "agent", .text = f.dupe(reply) }) catch @panic("OOM");
    }
    c.update(a, session, object(a, .{ .sessionUpdate = "usage_update", .used = 9769, .size = 1048576 }));
    c.result(a, id, object(a, .{ .stopReason = stop, .usage = usage(a, 19461) }));
}

fn waitSteered(c: *Conn) Io.Cancelable!void {
    const f = c.agy;
    while (true) {
        f.lock();
        const got = c.steered != null;
        f.unlock();
        if (got) return;
        try c.steer.wait(f.io);
    }
}

fn withField(a: Allocator, v: Value, key: []const u8, value: []const u8) Value {
    var copy = @import("../base/clone.zig").clone(a, v) catch @panic("OOM");
    json.put(a, &copy, key, .{ .string = value }) catch @panic("OOM");
    return copy;
}

/// Answers a prompt. What it does depends on its text: "権限" asks to run a command (refused, it ends the turn with
/// nothing said, but for "断られたら答える"), "質問" asks a question, "長く" writes until it is cancelled or another
/// prompt comes. "工程を書いて" writes its steps with Gasho's set_steps first.
fn turn(c: *Conn, id: Value, session: []const u8, text: []const u8, params: Value) Io.Cancelable!void {
    const f = c.agy;
    const io = f.io;
    var arena: std.heap.ArenaAllocator = .init(f.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const first: ?[]const u8 = first: {
        f.lock();
        defer f.unlock();
        const conv = f.world.conversations.get(session).?;
        conv.said.append(f.arena.allocator(), .{ .role = "user", .text = text }) catch @panic("OOM");
        if (conv.title != null) break :first null;
        // The first ten characters.
        var view = std.unicode.Utf8View.initUnchecked(text).iterator();
        var taken: usize = 0;
        while (taken < 10) : (taken += 1) _ = view.nextCodepointSlice() orelse break;
        conv.title = f.fmt("題：{s}", .{text[0..view.i]});
        break :first conv.title;
    };
    if (first) |t| c.update(a, session, object(a, .{ .sessionUpdate = "session_info_update", .title = t }));
    c.chunk(a, session, "agent_thought_chunk", "Thinking about it.");
    // "区切り": it begins to write, and waits to be let go on (FakeAgy.release) before it does the rest.
    if (has(text, "区切り")) {
        c.chunk(a, session, "agent_message_chunk", "書きはじめ。");
        try f.world.gate.wait(io);
        c.chunk(a, session, "agent_message_chunk", "書きおわり。");
    }
    if (has(text, "工程を書いて")) {
        const call = object(a, .{
            .sessionUpdate = "tool_call",
            .toolCallId = std.fmt.allocPrint(a, "call_steps{d}", .{text.len}) catch @panic("OOM"),
            .name = "mcp_gasho_set_steps",
            .title = "set_steps",
            .kind = "other",
            .status = "pending",
            .rawInput = .{ .steps = .{
                .{ .title = "入口を調べる", .status = "completed" },
                .{ .title = "入口を直す", .status = "in_progress" },
            } },
        });
        c.update(a, session, call);
        var done = withField(a, withField(a, call, "sessionUpdate", "tool_call_update"), "status", "completed");
        json.put(a, &done, "content", object(a, .{.{ .type = "content", .content = .{ .type = "text", .text = "工程を受けました（2 件中 1 件完了）。" } }})) catch @panic("OOM");
        c.update(a, session, done);
    }
    if (has(text, "道具を使って")) {
        f.lock();
        const tool = f.world.tool.?;
        f.unlock();
        const call_id = std.fmt.allocPrint(a, "call_{s}", .{tool.name}) catch @panic("OOM");
        c.update(a, session, object(a, .{ .sessionUpdate = "tool_call", .toolCallId = call_id, .name = tool.name, .title = tool.name, .kind = "other", .status = "pending", .rawInput = json.empty_object }));
        c.update(a, session, object(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call_id, .status = "completed", .content = .{.{ .type = "content", .content = .{ .type = "text", .text = tool.answer } }} }));
    }
    var spent: ?[]const u8 = null;
    var fails: ?Value = null;
    var call_number: u64 = 0;
    {
        f.lock();
        defer f.unlock();
        const model = f.world.conversations.get(session).?.model;
        spent = f.world.spent.get(model);
        fails = f.world.fails.get(model);
        call_number = c.next_ask;
    }
    if (fails) |err| {
        idle(c);
        return c.send(a, object(a, .{ .id = id, .@"error" = err }));
    }
    if (spent) |last| {
        idle(c);
        return finish(c, a, id, session, last, "end_turn");
    }
    const call_id = std.fmt.allocPrint(a, "call_{d}", .{call_number * 1000 + text.len}) catch @panic("OOM");
    var reply: []const u8 = "";
    if (has(text, "権限") or has(text, "/tmp")) {
        // A command, or (Gasho's hook answering force_ask, agy 1.5.26) a file written into /tmp: asked about alike.
        const call = if (has(text, "/tmp")) object(a, .{
            .sessionUpdate = "tool_call",
            .toolCallId = call_id,
            .name = "write_file",
            .args = .{ .Path = "/tmp/agy-check.txt", .Content = "x" },
            .status = "in_progress",
            .kind = "edit",
            .title = "File ../../../tmp/agy-check.txt",
            .locations = .{.{ .path = "/tmp/agy-check.txt" }},
        }) else object(a, .{
            .sessionUpdate = "tool_call",
            .toolCallId = call_id,
            .name = "run_command",
            .args = .{ .CommandLine = "touch x.txt" },
            .status = "in_progress",
            .kind = "execute",
            .title = "touch x.txt",
            .rawInput = .{ .CommandLine = "touch x.txt", .WaitMsBeforeAsync = 5000 },
        });
        c.update(a, session, call);
        var pending = withField(a, withField(a, call, "sessionUpdate", "tool_call_update"), "status", "pending");
        c.update(a, session, pending);
        pending = withField(a, pending, "sessionUpdate", "tool_call");
        const answer = try c.ask(a, "session/request_permission", object(a, .{ .sessionId = session, .toolCall = pending, .options = .{
            .{ .optionId = "allow", .name = "Allow", .kind = "allow_once" },
            .{ .optionId = "deny", .name = "Deny", .kind = "reject_once" },
        } }));
        var done = withField(a, call, "sessionUpdate", "tool_call_update");
        if (eq(strOf(answer, &.{ "outcome", "optionId" }) orelse "", "allow")) {
            done = withField(a, done, "status", "completed");
            json.put(a, &done, "content", object(a, .{.{ .type = "content", .content = .{ .type = "text", .text = "Command exited with code 0." } }})) catch @panic("OOM");
            json.put(a, &done, "rawOutput", object(a, .{ .exit_code = 0 })) catch @panic("OOM");
            c.update(a, session, done);
            reply = "許可を受けました";
        } else {
            done = withField(a, done, "status", "failed");
            json.put(a, &done, "content", object(a, .{.{ .type = "content", .content = .{ .type = "text", .text = "permission check failed for unsandboxed \"touch x.txt\": user denied permission to run command" } }})) catch @panic("OOM");
            c.update(a, session, done);
            if (eq(strOf(answer, &.{ "outcome", "outcome" }) orelse "", "cancelled")) {
                idle(c);
                return finish(c, a, id, session, "", "cancelled");
            }
            reply = if (has(text, "断られたら答える")) "やめておきます。" else "";
        }
    } else if (has(text, "質問")) {
        const asked = object(a, .{ .questions = .{.{ .is_multi_select = false, .options = .{ "A", "B" }, .question = "A と B のどちらで進めますか？" }} });
        const q_id = std.fmt.allocPrint(a, "call_q{d}", .{text.len}) catch @panic("OOM");
        const call = object(a, .{ .sessionUpdate = "tool_call", .toolCallId = q_id, .name = "ask_question", .status = "in_progress", .kind = "other", .title = "Run ask_question", .rawInput = asked, .args = asked });
        c.update(a, session, call);
        f.lock();
        const forms = c.forms;
        f.unlock();
        if (!forms) {
            idle(c);
            return finish(c, a, id, session, "質問\n- [1] A\n- [2] B", "end_turn");
        }
        var form = object(a, .{ .sessionId = session, .toolCallId = q_id, .mode = "form", .message = "The agent has a question.", .requestedSchema = .{ .type = "object", .properties = .{
            .q1 = .{ .type = "string", .title = "A と B のどちらで進めますか？", .oneOf = .{ .{ .@"const" = "1", .title = "A" }, .{ .@"const" = "2", .title = "B" } } },
            .q1_other = .{ .type = "string", .title = "Other", .description = "Optional free-form answer to: A と B のどちらで進めますか？" },
        } } });
        // agy 1.5.25 names the tool call; one that does not is asked for as well.
        if (has(text, "番号なし")) _ = form.object.orderedRemove("toolCallId");
        const answer = try c.ask(a, "elicitation/create", form);
        // agy ends ask_question with nothing in its result.
        c.update(a, session, withField(a, withField(a, call, "sessionUpdate", "tool_call_update"), "status", "completed"));
        const content = json.stringifyAlloc(a, answer.get("content") orelse .null) catch @panic("OOM");
        reply = std.fmt.allocPrint(a, "答え：{s}", .{content}) catch @panic("OOM");
    } else if (has(text, "長く")) {
        c.chunk(a, session, "agent_message_chunk", "書きはじめ。");
        const U = union(enum) { cancelled: Io.Cancelable!void, steered: Io.Cancelable!void };
        var buffer: [2]U = undefined;
        var select: Io.Select(U) = .init(io, &buffer);
        defer select.cancelDiscard();
        select.concurrent(.cancelled, Notify.wait, .{ &c.cancel, io }) catch @panic("a task could not start");
        // Not one that came to an earlier turn: it was answered there, but may still be told here.
        select.concurrent(.steered, waitSteered, .{c}) catch @panic("a task could not start");
        if ((try select.await()) == .cancelled) {
            idle(c);
            return finish(c, a, id, session, "", "cancelled");
        }
        reply = "書きおわり。";
    } else {
        var kinds: std.ArrayList([]const u8) = .empty;
        if (Value.asArray(params.get("prompt"))) |blocks| for (blocks) |b| {
            if (strOf(b, &.{"type"})) |t| kinds.append(a, t) catch @panic("OOM");
        };
        reply = std.fmt.allocPrint(a, "応答：{s}（{s}）", .{ text, std.mem.join(a, ",", kinds.items) catch @panic("OOM") }) catch @panic("OOM");
    }
    f.lock();
    const steered = c.steered;
    c.steered = null;
    c.active = null;
    f.unlock();
    const more = steered orelse return finish(c, a, id, session, reply, "end_turn");
    // The text being written is written to its end; then the prompt sent meanwhile is answered.
    c.chunk(a, session, "agent_message_chunk", std.fmt.allocPrint(a, "{s}足された発言：{s}", .{ reply, more.text }) catch @panic("OOM"));
    c.update(a, session, object(a, .{ .sessionUpdate = "usage_update", .used = 9900, .size = 1048576 }));
    c.result(a, more.id, object(a, .{ .stopReason = "end_turn", .usage = usage(a, 30000) }));
}
