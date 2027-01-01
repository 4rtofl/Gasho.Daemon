// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A stand-in for codex-acp (@agentclientprotocol/codex-acp 2.16.1), in this process (codex_acp/fake.rs), for the
//! tests: what it says has the shapes of the real one's source. Never the real codex-acp: it is not to be run by tests.
//! One connection is one process of codex-acp, which runs every session of one account; what it keeps of the
//! conversations (World) outlives the connection, as Codex's rollouts do. The device-code login (authenticate) is not
//! here: only gasho-daemon's tests of the accounts ask for it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const proc = @import("../base/proc.zig");
const acp = @import("../codex/acp_rpc.zig");
const fake = @import("../codex/fake_agy.zig");

const AcpRpc = acp.AcpRpc;
const Outbox = acp.Outbox;
const Value = json.Value;
const object = fake.object;

pub const Model = struct { id: []const u8, name: []const u8, efforts: []const []const u8, effort: []const u8 };

/// The models of the stand-in's catalog: (id, display name as codex-acp makes it, efforts, default effort).
pub const MODELS = [_]Model{
    .{ .id = "gpt-5.2-codex", .name = "5.2 Codex", .efforts = &.{ "low", "medium", "high", "xhigh" }, .effort = "medium" },
    .{ .id = "gpt-5.1-mini", .name = "5.1 Mini", .efforts = &.{ "medium", "high" }, .effort = "medium" },
};

/// The version `codex-acp --version` prints.
pub const VERSION_LINE = "@agentclientprotocol/codex-acp 2.16.1";

pub const Said = struct { role: []const u8, text: []const u8 };

/// A conversation (a thread of Codex) the stand-in keeps.
pub const Thread = struct {
    cwd: []const u8 = "",
    /// What was said: (user or agent, text), and other updates ("update", its JSON).
    said: std.ArrayList(Said) = .empty,
    model: []const u8 = "",
    effort: []const u8 = "",
    /// The mode it was put in (configOptions' "mode"); codex-acp opens a session in "agent".
    mode: ?[]const u8 = null,
    /// The text of session/new's (or session/load's) systemPrompt.
    system_prompt: ?[]const u8 = null,
    /// session/new's (or session/load's) mcpServers.
    mcp_servers: Value = .null,
    title: ?[]const u8 = null,
    updated_at: []const u8 = "",
};

pub const EnvPair = [2][]const u8;
pub const Forked = struct { source: []const u8, copy: []const u8 };

pub const World = struct {
    logged_in: bool = true,
    email: []const u8 = "codex@example.com",
    plan: []const u8 = "plus",
    slow_status: bool = false,
    never_status: bool = false,
    /// What quota/status answers, or an error without one.
    quota: ?Value = null,
    /// initialize leaves sessionCapabilities.close out (the stand-in then refuses session/close).
    without_close: bool = false,
    /// initialize leaves sessionCapabilities.options out.
    without_options: bool = false,
    started: usize = 0,
    running: usize = 0,
    received: std.ArrayList(Value) = .empty,
    /// The environment of the process each of them came over, as `received` is ordered.
    received_env: std.ArrayList([]const EnvPair) = .empty,
    threads: std.array_hash_map.String(*Thread) = .empty,
    closed: std.ArrayList([]const u8) = .empty,
    /// What the client answered to the stand-in's requests, in order.
    answers: std.ArrayList(Value) = .empty,
    forked: std.ArrayList(Forked) = .empty,
    /// What the turns of "区切り" wait for, after their first words (release).
    gate: fake.Notify = .{},
    next: u64 = 0,
    /// Approved before the login came to wait for it.
    approved: bool = false,
    /// The device-code login that waits for the person.
    login: ?*Login = null,
    /// The logins that can still be cancelled, by their request id.
    logins: std.array_hash_map.String(*Login) = .empty,
};

/// A device-code login that waits: for the person (`approved`), or for the client to cancel the request.
const Login = struct { done: Io.Event = .unset, approved: bool = false };

pub const DEVICE_URL = "https://auth.openai.com/codex/device";
pub const DEVICE_CODE = "ABCD-1234";

const Ask = struct { done: Io.Event = .unset, answer: Value = .null };

/// One process of the stand-in. Its state is used under the stand-in's lock.
const Conn = struct {
    f: *FakeCodexAcp,
    fd: std.c.fd_t,
    env: []const EnvPair,
    out: Outbox = .{},
    asks: std.array_hash_map.String(*Ask) = .empty,
    next_ask: u64 = 0,
    forms: bool = false,
    urls: bool = false,
    subagents: bool = false,
    compaction: bool = false,
    cursors: bool = false,
    /// The sessions open in this process (new or loaded, not closed).
    open: std.array_hash_map.String(void) = .empty,
    /// How to cancel the prompt being answered in each session.
    cancel: std.array_hash_map.String(*fake.Notify) = .empty,

    fn file(c: *const Conn) Io.File {
        return .{ .handle = c.fd, .flags = .{ .nonblocking = false } };
    }

    fn send(c: *Conn, a: Allocator, m: Value) void {
        var v = m;
        json.put(a, &v, "jsonrpc", .{ .string = "2.0" }) catch @panic("OOM");
        const line = std.mem.concat(c.f.gpa, u8, &.{ json.stringifyAlloc(a, v) catch @panic("OOM"), "\n" }) catch @panic("OOM");
        c.out.push(c.f.gpa, c.f.io, line);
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

    /// Asks the client: codex-acp's ids are numbers of its own.
    fn ask(c: *Conn, a: Allocator, method: []const u8, params: Value) Io.Cancelable!Value {
        const f = c.f;
        const waiting, const n = made: {
            f.lock();
            defer f.unlock();
            const n = c.next_ask;
            c.next_ask += 1;
            const waiting = f.one(Ask);
            waiting.* = .{};
            c.asks.put(f.arena.allocator(), f.fmt("{d}", .{n}), waiting) catch @panic("OOM");
            break :made .{ waiting, n };
        };
        c.send(a, object(a, .{ .id = n, .method = method, .params = params }));
        try waiting.done.wait(f.io);
        f.lock();
        defer f.unlock();
        f.world.answers.append(f.arena.allocator(), waiting.answer) catch @panic("OOM");
        return waiting.answer;
    }

    /// What auth/status (and auth/status_update) says.
    fn status(c: *Conn, a: Allocator) Value {
        const f = c.f;
        f.lock();
        defer f.unlock();
        const w = &f.world;
        if (!w.logged_in) return object(a, .{ .state = "unauthenticated" });
        const label = std.fmt.allocPrint(a, "ChatGPT {s}", .{capital(a, w.plan)}) catch @panic("OOM");
        return object(a, .{ .state = "authenticated", .accounts = .{.{ .label = label, .active = true, .email = w.email }} });
    }

    /// Under the lock.
    fn config(c: *Conn, a: Allocator, session: []const u8) Value {
        const t = c.f.world.threads.get(session).?;
        return configOf(a, t.model, t.effort, t.mode);
    }

    /// Applies initial configOptions in order; an unknown option or a stale value is skipped. Under the lock.
    fn apply(c: *Conn, session: []const u8, entries: ?Value) void {
        const t = c.f.world.threads.get(session).?;
        for (Value.asArray(entries) orelse return) |e| {
            const config_id = Value.asString(e.get("configId")) orelse continue;
            const value = Value.asString(e.get("value")) orelse continue;
            _ = setOption(c.f, t, config_id, value);
        }
    }

    /// Gives a conversation again, as codex-acp replays one (session/load and _session/read). Under the lock.
    fn replay(c: *Conn, a: Allocator, session: []const u8, said: []const Said, title: ?[]const u8, cursors: bool) void {
        var turns: usize = 0;
        for (said, 0..) |x, i| {
            if (eq(x.role, "update")) {
                c.update(a, session, json.parse(a, x.text) catch @panic("not JSON"));
                continue;
            }
            const kind = if (eq(x.role, "user")) "user_message_chunk" else "agent_message_chunk";
            const message = std.fmt.allocPrint(a, "item-{d}", .{i}) catch @panic("OOM");
            c.update(a, session, object(a, .{ .sessionUpdate = kind, .messageId = message, .content = .{ .type = "text", .text = x.text } }));
            if (eq(x.role, "user")) {
                turns += 1;
                if (cursors and turns > 1) c.cursorUpdate(a, session, "before", turns);
            }
        }
        if (cursors and turns > 0) c.cursorUpdate(a, session, "after", turns);
        if (title) |t| c.update(a, session, object(a, .{ .sessionUpdate = "session_info_update", .title = t }));
    }

    fn cursorUpdate(c: *Conn, a: Allocator, session: []const u8, where: []const u8, n: usize) void {
        const cursor = std.fmt.allocPrint(a, "{s}:turn-{d}", .{ where, n }) catch @panic("OOM");
        c.update(a, session, object(a, .{ .sessionUpdate = "cursor_update", .cursorId = cursor, .capabilities = .{ .fork = json.empty_object } }));
    }

    /// What follows a session's setup: its commands.
    fn afterSetup(c: *Conn, a: Allocator, session: []const u8) void {
        c.update(a, session, object(a, .{ .sessionUpdate = "available_commands_update", .availableCommands = .{
            .{ .name = "compact", .description = "Summarize the conversation to free up context" },
            .{ .name = "review", .description = "Review the current changes" },
            .{ .name = "my-skill", .description = "A skill of the person's" },
        } }));
    }
};

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn has(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

fn capital(a: Allocator, s: []const u8) []const u8 {
    if (s.len == 0) return "";
    const out = a.dupe(u8, s) catch @panic("OOM");
    out[0] = std.ascii.toUpper(out[0]);
    return out;
}

fn pointer(m: Value, path: []const []const u8) ?Value {
    var v = m;
    for (path) |k| v = v.get(k) orelse return null;
    return v;
}

fn strOf(m: Value, path: []const []const u8) ?[]const u8 {
    return Value.asString(pointer(m, path));
}

fn modelOf(id: []const u8) ?Model {
    for (MODELS) |m| if (eq(m.id, id)) return m;
    return null;
}

fn offers(levels: []const []const u8, level: []const u8) bool {
    for (levels) |l| if (eq(l, level)) return true;
    return false;
}

/// configOptions as codex-acp gives them for a thread on `model` at `effort`, in `mode`.
fn configOf(a: Allocator, model: []const u8, effort: []const u8, mode: ?[]const u8) Value {
    var models: json.Array = .empty;
    for (MODELS) |m| models.append(a, object(a, .{ .value = m.id, .name = m.name, .description = null })) catch @panic("OOM");
    var efforts: json.Array = .empty;
    if (modelOf(model)) |m| for (m.efforts) |e| {
        efforts.append(a, object(a, .{ .value = e, .name = capital(a, e), .description = null })) catch @panic("OOM");
    };
    var config: json.Array = .empty;
    config.appendSlice(a, &.{
        object(a, .{ .id = "mode", .name = "Mode", .category = "mode", .type = "select", .currentValue = mode orelse "agent", .options = .{
            .{ .value = "read-only", .name = "Read Only" },
            .{ .value = "agent", .name = "Auto review" },
            .{ .value = "agent-full-access", .name = "Full Access" },
        } }),
        object(a, .{ .id = "model", .name = "Model", .description = "Model Codex uses for the session", .category = "model", .type = "select", .currentValue = model, .options = Value{ .array = models } }),
        object(a, .{ .id = "reasoning_effort", .name = "Reasoning effort", .description = "How much reasoning effort the model should use", .category = "thought_level", .type = "select", .currentValue = effort, .options = Value{ .array = efforts } }),
    }) catch @panic("OOM");
    return .{ .array = config };
}

/// Sets an option of a thread; false when it is not one (or not a value of it). Under the lock.
fn setOption(f: *FakeCodexAcp, t: *Thread, config: []const u8, value: []const u8) bool {
    if (eq(config, "model")) {
        const m = modelOf(value) orelse return false;
        if (!offers(m.efforts, t.effort)) t.effort = m.effort;
        t.model = m.id;
        return true;
    }
    if (eq(config, "reasoning_effort")) {
        const m = modelOf(t.model) orelse return false;
        if (!offers(m.efforts, value)) return false;
        t.effort = f.dupe(value);
        return true;
    }
    if (eq(config, "mode")) {
        t.mode = f.dupe(value);
        return true;
    }
    return false;
}

/// What was said through the turn `cursor` names: `before:<turn>` is every turn before it, `after:<turn>` every turn
/// through it. null for a cursor of no turn the thread has, or for the first turn's.
fn saidAt(said: []const Said, cursor: []const u8) ?[]const Said {
    var turns: usize = 0;
    for (said) |x| if (eq(x.role, "user")) {
        turns += 1;
    };
    const before = std.mem.startsWith(u8, cursor, "before:");
    const id = if (before) cursor["before:".len..] else if (std.mem.startsWith(u8, cursor, "after:")) cursor["after:".len..] else return null;
    if (!std.mem.startsWith(u8, id, "turn-")) return null;
    const n = std.fmt.parseInt(usize, id["turn-".len..], 10) catch return null;
    if (n < 1 or n > turns or (before and n == 1)) return null;
    // The index of the user message that starts the turn (turns + 1: the end).
    const wanted = if (before) n else n + 1;
    var seen: usize = 0;
    for (said, 0..) |x, i| if (eq(x.role, "user")) {
        seen += 1;
        if (seen == wanted) return said[0..i];
    };
    return said;
}

/// The text of a systemPrompt (append mode, text blocks), as codex-acp reads it.
fn systemPromptOf(a: Allocator, p: Value) ?[]const u8 {
    const sp = p.get("systemPrompt") orelse return null;
    const blocks = Value.asArray(sp.get("content")) orelse return null;
    var texts: std.ArrayList([]const u8) = .empty;
    for (blocks) |b| if (Value.asString(b.get("text"))) |t| texts.append(a, t) catch @panic("OOM");
    return std.mem.join(a, "\n\n", texts.items) catch @panic("OOM");
}

pub const FakeCodexAcp = struct {
    gpa: Allocator,
    io: Io,
    /// All that lives as long as the stand-in. Used under the lock.
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    world: World = .{},
    /// The tasks of its processes.
    group: Io.Group = .init,
    conns: std.ArrayList(*Conn) = .empty,

    pub fn create(gpa: Allocator, io: Io) !*FakeCodexAcp {
        const f = try gpa.create(FakeCodexAcp);
        f.* = .{ .gpa = gpa, .io = io, .arena = .init(gpa) };
        return f;
    }

    pub fn destroy(f: *FakeCodexAcp) void {
        f.group.cancel(f.io);
        for (f.conns.items) |c| {
            _ = std.c.close(c.fd);
            c.out.deinit(f.gpa);
        }
        f.arena.deinit();
        f.gpa.destroy(f);
    }

    pub fn lock(f: *FakeCodexAcp) void {
        f.mutex.lockUncancelable(f.io);
    }

    pub fn unlock(f: *FakeCodexAcp) void {
        f.mutex.unlock(f.io);
    }

    fn dupe(f: *FakeCodexAcp, s: []const u8) []const u8 {
        return f.arena.allocator().dupe(u8, s) catch @panic("OOM");
    }

    fn fmt(f: *FakeCodexAcp, comptime format: []const u8, args: anytype) []const u8 {
        return std.fmt.allocPrint(f.arena.allocator(), format, args) catch @panic("OOM");
    }

    fn one(f: *FakeCodexAcp, comptime T: type) *T {
        return f.arena.allocator().create(T) catch @panic("OOM");
    }

    /// Starts a process of the stand-in with the environment `env`, and connects to it.
    pub fn connect(f: *FakeCodexAcp, group: *Io.Group, handler: acp.Handler) !*AcpRpc {
        const p = try f.process(&.{});
        return AcpRpc.over(f.gpa, f.io, group, "Codex", p.transport(), handler);
    }

    /// Starts a process of the stand-in. The descriptor of the client's end is the caller's to close.
    pub fn process(f: *FakeCodexAcp, env: []const EnvPair) !fake.Process {
        var fds: [2]std.c.fd_t = undefined;
        if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM | std.c.SOCK.CLOEXEC, 0, &fds) != 0) return error.SystemResources;
        const conn = conn: {
            f.lock();
            defer f.unlock();
            const a = f.arena.allocator();
            const own = a.alloc(EnvPair, env.len) catch @panic("OOM");
            for (env, own) |x, *o| o.* = .{ f.dupe(x[0]), f.dupe(x[1]) };
            const conn = f.one(Conn);
            conn.* = .{ .f = f, .fd = fds[1], .env = own };
            f.conns.append(a, conn) catch @panic("OOM");
            f.world.started += 1;
            f.world.running += 1;
            break :conn conn;
        };
        try f.group.concurrent(f.io, writeTask, .{conn});
        try f.group.concurrent(f.io, readTask, .{conn});
        return .{ .fd = fds[0] };
    }

    fn writeTask(c: *Conn) Io.Cancelable!void {
        const io = c.f.io;
        defer _ = std.c.shutdown(c.fd, std.c.SHUT.WR);
        while (try c.out.next(io)) |line| {
            defer c.f.gpa.free(line);
            c.file().writeStreamingAll(io, line) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            };
        }
    }

    fn readTask(c: *Conn) Io.Cancelable!void {
        const f = c.f;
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
                f.world.received_env.append(f.arena.allocator(), c.env) catch @panic("OOM");
                break :m m;
            };
            try onMessage(c, m);
        }
        // Its input closed: codex-acp stops its app-server and ends.
        {
            f.lock();
            defer f.unlock();
            f.world.running -= 1;
        }
        c.out.close(f.gpa, f.io, null);
    }

    /// The person finished the login on the page the elicitation named.
    pub fn approveLogin(f: *FakeCodexAcp) void {
        f.lock();
        defer f.unlock();
        if (f.world.login) |l| {
            l.approved = true;
            l.done.set(f.io);
            f.world.login = null;
        } else f.world.approved = true;
    }

    /// Tells every open connection `method` (quota/status_update), as codex-acp tells its clients.
    pub fn notify(f: *FakeCodexAcp, method: []const u8, params_: Value) void {
        var arena: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        f.lock();
        defer f.unlock();
        for (f.conns.items) |c| c.send(a, object(a, .{ .method = method, .params = params_ }));
    }

    /// The quota of a plan with a five-hour and a weekly window, `used` of the first used, as codex-acp's AccountQuota
    /// makes it of Codex's rate limits. In `a`.
    pub fn quotaOf(a: Allocator, used: f64) Value {
        const text = std.fmt.allocPrint(a,
            \\{{"pools":[{{"poolId":"codex","meters":[{{"meterId":"primary","usedPercent":{d},"window":"PT5H","label":"5h limit","resetsAt":"2026-12-20T18:00:00.000Z"}},{{"meterId":"secondary","usedPercent":3,"window":"P7D","label":"Weekly limit"}}]}},{{"poolId":"codex_other","label":"Other","meters":[{{"meterId":"primary","usedPercent":90,"window":"PT5H"}}]}},{{"poolId":"credits","label":"Credits","state":"available","meters":[{{"meterId":"balance","unit":"credits","remaining":10}}]}}]}}
        , .{used}) catch @panic("OOM");
        return json.parse(a, text) catch @panic("bad JSON of a test");
    }

    /// The requests of `method`, in order. In `a`.
    pub fn received(f: *FakeCodexAcp, a: Allocator, method: []const u8) []const Value {
        f.lock();
        defer f.unlock();
        var out: std.ArrayList(Value) = .empty;
        for (f.world.received.items) |m| {
            if (Value.asString(m.get("method"))) |name| if (eq(name, method)) out.append(a, m) catch @panic("OOM");
        }
        return out.items;
    }

    /// Lets the turns of "区切り" go on past what they wrote first.
    pub fn release(f: *FakeCodexAcp) void {
        f.world.gate.notifyOne(f.io);
    }

    /// The params of the requests of `method`, in order. In `a`.
    pub fn params(f: *FakeCodexAcp, a: Allocator, method: []const u8) []const Value {
        f.lock();
        defer f.unlock();
        var out: std.ArrayList(Value) = .empty;
        for (f.world.received.items) |m| {
            if (Value.asString(m.get("method"))) |name| if (eq(name, method)) out.append(a, m.get("params") orelse .null) catch @panic("OOM");
        }
        return out.items;
    }

    /// The environments of the processes the messages of `method` came over, in order. In `a`.
    pub fn envsOf(f: *FakeCodexAcp, a: Allocator, method: []const u8) []const []const EnvPair {
        f.lock();
        defer f.unlock();
        var out: std.ArrayList([]const EnvPair) = .empty;
        for (f.world.received.items, f.world.received_env.items) |m, env| {
            if (Value.asString(m.get("method"))) |name| if (eq(name, method)) out.append(a, env) catch @panic("OOM");
        }
        return out.items;
    }

    /// A copy of the thread, in `a`.
    pub fn thread(f: *FakeCodexAcp, a: Allocator, id: []const u8) ?Thread {
        f.lock();
        defer f.unlock();
        const t = f.world.threads.get(id) orelse return null;
        var copy = t.*;
        copy.said = .empty;
        copy.said.appendSlice(a, t.said.items) catch @panic("OOM");
        return copy;
    }

    /// A thread of Codex in its CODEX_HOME that no session of Gasho has.
    pub fn addThread(f: *FakeCodexAcp, id: []const u8, cwd: []const u8, title: ?[]const u8, updated_at: []const u8, said: []const Said) void {
        f.lock();
        defer f.unlock();
        const a = f.arena.allocator();
        const t = f.one(Thread);
        t.* = .{
            .cwd = f.dupe(cwd),
            .model = MODELS[0].id,
            .effort = MODELS[0].effort,
            .title = if (title) |x| f.dupe(x) else null,
            .updated_at = f.dupe(updated_at),
        };
        for (said) |s| t.said.append(a, .{ .role = f.dupe(s.role), .text = f.dupe(s.text) }) catch @panic("OOM");
        f.world.threads.put(a, f.dupe(id), t) catch @panic("OOM");
    }

    /// A turn of the thread `id` that went on elsewhere.
    pub fn saidElsewhere(f: *FakeCodexAcp, id: []const u8, user: []const u8, agent: []const u8) void {
        f.lock();
        defer f.unlock();
        const a = f.arena.allocator();
        const t = f.world.threads.get(id).?;
        t.said.append(a, .{ .role = "user", .text = f.dupe(user) }) catch @panic("OOM");
        t.said.append(a, .{ .role = "agent", .text = f.dupe(agent) }) catch @panic("OOM");
    }
};

/// A new thread's id. Under the lock.
fn nextThread(f: *FakeCodexAcp) []const u8 {
    f.world.next += 1;
    return f.fmt("019b0000-0000-7000-8000-{d:0>12}", .{f.world.next});
}

fn notFound(c: *Conn, a: Allocator, id: Value, session: []const u8) void {
    c.fail(a, id, -32002, std.fmt.allocPrint(a, "Session not found: {s}", .{session}) catch @panic("OOM"));
}

fn onMessage(c: *Conn, m: Value) Io.Cancelable!void {
    const f = c.f;
    var arena: std.heap.ArenaAllocator = .init(f.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const id = m.get("id") orelse Value.null;
    const method = Value.asString(m.get("method")) orelse {
        const key: []const u8 = switch (id) {
            .int => |n| std.fmt.allocPrint(a, "{d}", .{n}) catch @panic("OOM"),
            .string => |s| s,
            else => return,
        };
        f.lock();
        defer f.unlock();
        if (c.asks.fetchOrderedRemove(key)) |kv| {
            kv.value.answer = m.get("result") orelse .null;
            kv.value.done.set(f.io);
        }
        return;
    };
    const p = m.get("params") orelse json.empty_object;
    const session = strOf(p, &.{"sessionId"}) orelse "";

    if (eq(method, "initialize")) {
        const urls = pointer(p, &.{ "clientCapabilities", "elicitation", "url" }) != null;
        f.lock();
        c.forms = pointer(p, &.{ "clientCapabilities", "elicitation", "form" }) != null;
        c.urls = urls;
        c.subagents = isObject(pointer(p, &.{ "clientCapabilities", "subagents" }));
        c.compaction = isObject(pointer(p, &.{ "clientCapabilities", "session", "compaction" }));
        c.cursors = isObject(pointer(p, &.{ "clientCapabilities", "session", "cursors" }));
        const without_close = f.world.without_close;
        const without_options = f.world.without_options;
        f.unlock();
        const e = json.empty_object;
        var caps = object(a, .{ .@"resume" = e, .list = e, .delete = e, .fork = e, .title = e, .additionalDirectories = e, .systemPrompt = e });
        if (!without_close) json.put(a, &caps, "close", e) catch @panic("OOM");
        if (!without_options) json.put(a, &caps, "options", e) catch @panic("OOM");
        var methods: json.Array = .empty;
        methods.append(a, object(a, .{ .id = "chat-gpt", .name = "Login with ChatGPT" })) catch @panic("OOM");
        if (urls) methods.append(a, object(a, .{ .id = "chat-gpt-device-code", .name = "Login with a device code" })) catch @panic("OOM");
        c.result(a, id, object(a, .{
            .protocolVersion = 1,
            .agentInfo = .{ .name = "@agentclientprotocol/codex-acp", .title = "Codex", .version = "2.16.1" },
            .agentCapabilities = .{
                .auth = .{ .logout = e, .status = e },
                .quota = e,
                .loadSession = true,
                .promptCapabilities = .{ .embeddedContext = true, .image = true },
                .sessionCapabilities = caps,
                .mcpCapabilities = .{ .http = true, .sse = false },
            },
            .authMethods = Value{ .array = methods },
        }));
    } else if (eq(method, "auth/status")) {
        f.lock();
        const slow = f.world.slow_status;
        const never = f.world.never_status;
        f.unlock();
        if (slow or never) {
            c.result(a, id, object(a, .{ .state = "unknown" }));
            if (!never) c.send(a, object(a, .{ .method = "auth/status_update", .params = c.status(a) }));
            return;
        }
        c.result(a, id, c.status(a));
    } else if (eq(method, "authenticate")) {
        if (!eq(strOf(p, &.{"methodId"}) orelse "", "chat-gpt-device-code")) return c.fail(a, id, -32602, "Unknown authentication method");
        f.lock();
        const urls = c.urls;
        const logged_in = f.world.logged_in;
        f.unlock();
        if (!urls) return c.fail(a, id, -32600, "Device code authentication requires URL elicitation support");
        if (logged_in) return c.result(a, id, json.empty_object);
        f.group.concurrent(f.io, deviceLogin, .{ c, m }) catch @panic("a task could not start");
    } else if (eq(method, "$/cancel_request")) {
        const key: []const u8 = switch (p.get("requestId") orelse Value.null) {
            .int => |n| std.fmt.allocPrint(a, "{d}", .{n}) catch @panic("OOM"),
            .string => |x| x,
            else => return,
        };
        f.lock();
        defer f.unlock();
        if (f.world.logins.get(key)) |l| l.done.set(f.io);
    } else if (eq(method, "logout")) {
        f.lock();
        f.world.logged_in = false;
        f.unlock();
        c.result(a, id, json.empty_object);
        c.send(a, object(a, .{ .method = "auth/status_update", .params = c.status(a) }));
    } else if (eq(method, "quota/status")) {
        f.lock();
        const quota = f.world.quota;
        f.unlock();
        if (quota) |q| c.result(a, id, q) else c.fail(a, id, -32603, "Codex returned an incomplete rate-limit response");
    } else if (eq(method, "session/options")) {
        c.result(a, id, object(a, .{ .configOptions = configOf(a, MODELS[0].id, MODELS[0].effort, null) }));
    } else if (eq(method, "session/new")) {
        f.lock();
        if (!f.world.logged_in) {
            f.unlock();
            return c.fail(a, id, -32000, "Authentication required");
        }
        const ar = f.arena.allocator();
        const sid = nextThread(f);
        const t = f.one(Thread);
        t.* = .{
            .cwd = f.dupe(strOf(p, &.{"cwd"}) orelse ""),
            .model = MODELS[0].id,
            .effort = MODELS[0].effort,
            .system_prompt = if (systemPromptOf(a, p)) |x| f.dupe(x) else null,
            .mcp_servers = p.get("mcpServers") orelse .{ .array = .empty },
        };
        f.world.threads.put(ar, sid, t) catch @panic("OOM");
        c.open.put(ar, sid, {}) catch @panic("OOM");
        c.apply(sid, p.get("configOptions"));
        const opened = object(a, .{ .sessionId = sid, .configOptions = c.config(a, sid) });
        f.unlock();
        c.result(a, id, opened);
        c.afterSetup(a, sid);
    } else if (eq(method, "session/load")) {
        f.lock();
        const t = f.world.threads.get(session) orelse {
            f.unlock();
            return notFound(c, a, id, session);
        };
        if (systemPromptOf(a, p)) |x| t.system_prompt = f.dupe(x);
        t.mcp_servers = p.get("mcpServers") orelse .{ .array = .empty };
        // The conversation is replayed before the answer.
        c.replay(a, session, t.said.items, t.title, c.cursors);
        c.open.put(f.arena.allocator(), f.dupe(session), {}) catch @panic("OOM");
        c.apply(session, p.get("configOptions"));
        const opened = object(a, .{ .configOptions = c.config(a, session) });
        f.unlock();
        c.result(a, id, opened);
        c.afterSetup(a, session);
    } else if (eq(method, "session/list")) {
        const cwd = strOf(p, &.{"cwd"});
        var sessions: json.Array = .empty;
        f.lock();
        const ids = f.world.threads.keys();
        var i = ids.len;
        while (i > 0) {
            i -= 1;
            const t = f.world.threads.values()[i];
            if (cwd) |want| if (!eq(want, t.cwd)) continue;
            // Codex's preview when the thread has no name: its first message.
            var title = t.title;
            if (title == null) for (t.said.items) |s| if (eq(s.role, "user")) {
                title = s.text;
                break;
            };
            sessions.append(a, object(a, .{ .sessionId = ids[i], .cwd = t.cwd, .title = title, .updatedAt = t.updated_at })) catch @panic("OOM");
        }
        f.unlock();
        c.result(a, id, object(a, .{ .sessions = Value{ .array = sessions }, .nextCursor = null }));
    } else if (eq(method, "_session/read")) {
        f.lock();
        defer f.unlock();
        if (c.open.contains(session)) {
            return c.send(a, object(a, .{ .id = id, .@"error" = .{ .code = -32600, .message = "Invalid request", .data = .{ .reason = "session_already_open" } } }));
        }
        const t = f.world.threads.get(session) orelse return notFound(c, a, id, session);
        // As session/load replays it, without opening it (and without cursors).
        c.replay(a, session, t.said.items, t.title, false);
        c.result(a, id, json.empty_object);
    } else if (eq(method, "session/fork")) {
        f.lock();
        const source = f.world.threads.get(session) orelse {
            f.unlock();
            return notFound(c, a, id, session);
        };
        const said: []const Said = if (strOf(p, &.{"cursorId"})) |cursor| saidAt(source.said.items, cursor) orelse {
            f.unlock();
            return c.fail(a, id, -32602, "Invalid params");
        } else source.said.items;
        const ar = f.arena.allocator();
        const sid = nextThread(f);
        const t = f.one(Thread);
        t.* = source.*;
        t.cwd = if (strOf(p, &.{"cwd"})) |x| f.dupe(x) else source.cwd;
        t.said = .empty;
        t.said.appendSlice(ar, said) catch @panic("OOM");
        t.system_prompt = if (systemPromptOf(a, p)) |x| f.dupe(x) else null;
        t.mcp_servers = p.get("mcpServers") orelse .{ .array = .empty };
        t.title = null;
        t.mode = null;
        f.world.threads.put(ar, sid, t) catch @panic("OOM");
        f.world.forked.append(ar, .{ .source = f.dupe(session), .copy = sid }) catch @panic("OOM");
        c.open.put(ar, sid, {}) catch @panic("OOM");
        const opened = object(a, .{ .sessionId = sid, .configOptions = c.config(a, sid) });
        f.unlock();
        c.result(a, id, opened);
        c.afterSetup(a, sid);
    } else if (eq(method, "session/set_title")) {
        var words: std.ArrayList([]const u8) = .empty;
        var it = std.mem.tokenizeAny(u8, strOf(p, &.{"title"}) orelse "", " \t\r\n");
        while (it.next()) |w| words.append(a, w) catch @panic("OOM");
        const title = std.mem.join(a, " ", words.items) catch @panic("OOM");
        if (title.len == 0) return c.fail(a, id, -32602, "Invalid params");
        f.lock();
        const t = f.world.threads.get(session) orelse {
            f.unlock();
            return notFound(c, a, id, session);
        };
        t.title = f.dupe(title);
        const open = c.open.contains(session);
        f.unlock();
        if (open) c.update(a, session, object(a, .{ .sessionUpdate = "session_info_update", .title = title }));
        c.result(a, id, object(a, .{ .title = title }));
    } else if (eq(method, "session/close")) {
        f.lock();
        if (f.world.without_close) {
            f.unlock();
            return c.fail(a, id, -32601, "Method not found: session/close");
        }
        _ = c.open.orderedRemove(session);
        f.world.closed.append(f.arena.allocator(), f.dupe(session)) catch @panic("OOM");
        f.unlock();
        c.result(a, id, json.empty_object);
    } else if (eq(method, "session/set_config_option")) {
        f.lock();
        const ok = if (f.world.threads.get(session)) |t| setOption(f, t, strOf(p, &.{"configId"}) orelse "", strOf(p, &.{"value"}) orelse "") else false;
        const now: Value = if (ok) object(a, .{ .configOptions = c.config(a, session) }) else .null;
        f.unlock();
        if (!ok) return c.fail(a, id, -32602, "Invalid params");
        c.result(a, id, now);
    } else if (eq(method, "session/cancel")) {
        f.lock();
        defer f.unlock();
        if (c.cancel.get(session)) |n| n.notifyOne(f.io);
    } else if (eq(method, "session/prompt")) {
        f.lock();
        if (!c.open.contains(session)) {
            f.unlock();
            return notFound(c, a, id, session);
        }
        const cancel = f.one(fake.Notify);
        cancel.* = .{};
        c.cancel.put(f.arena.allocator(), f.dupe(session), cancel) catch @panic("OOM");
        f.unlock();
        f.group.concurrent(f.io, turn, .{ c, m, cancel }) catch @panic("a task could not start");
    } else {
        c.fail(a, id, -32601, std.fmt.allocPrint(a, "Method not found: {s}", .{method}) catch @panic("OOM"));
    }
}

/// A device-code login: the page and the code go to the client as a URL elicitation scoped to the request; once the
/// client accepted it, the login waits for the person (approveLogin), or for the client to cancel the request.
fn deviceLogin(c: *Conn, m: Value) Io.Cancelable!void {
    const f = c.f;
    var arena: std.heap.ArenaAllocator = .init(f.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const id = m.get("id") orelse Value.null;
    const key: []const u8 = switch (id) {
        .int => |n| std.fmt.allocPrint(a, "{d}", .{n}) catch @panic("OOM"),
        .string => |x| x,
        else => return,
    };
    // The client may cancel from here on.
    const login = made: {
        f.lock();
        defer f.unlock();
        const login = f.one(Login);
        login.* = .{};
        f.world.logins.put(f.arena.allocator(), f.dupe(key), login) catch @panic("OOM");
        break :made login;
    };
    const answer = try c.ask(a, "elicitation/create", object(a, .{
        .mode = "url",
        .requestId = id,
        .elicitationId = "L1",
        .url = DEVICE_URL,
        .message = "Sign in to ChatGPT and enter this code: " ++ DEVICE_CODE,
    }));
    const complete = object(a, .{ .method = "elicitation/complete", .params = .{ .elicitationId = "L1" } });
    if (!eq(Value.asString(answer.get("action")) orelse "", "accept")) {
        c.send(a, complete);
        return c.fail(a, id, -32000, "Sign-in did not complete");
    }
    {
        f.lock();
        defer f.unlock();
        if (f.world.approved) {
            f.world.approved = false;
            login.approved = true;
            login.done.set(f.io);
        } else if (!login.done.isSet()) f.world.login = login;
    }
    try login.done.wait(f.io);
    f.lock();
    const approved = login.approved;
    if (approved) f.world.logged_in = true;
    if (f.world.login == login) f.world.login = null;
    f.unlock();
    c.send(a, complete);
    if (!approved) return c.fail(a, id, -32800, "Request cancelled");
    c.result(a, id, json.empty_object);
    c.send(a, object(a, .{ .method = "auth/status_update", .params = c.status(a) }));
}

fn isObject(v: ?Value) bool {
    return v != null and v.? == .object;
}

/// Adds what was said to the thread.
fn keepSaid(f: *FakeCodexAcp, session: []const u8, role: []const u8, text: []const u8) void {
    f.lock();
    defer f.unlock();
    f.world.threads.get(session).?.said.append(f.arena.allocator(), .{ .role = role, .text = f.dupe(text) }) catch @panic("OOM");
}

fn userTurns(f: *FakeCodexAcp, session: []const u8) usize {
    f.lock();
    defer f.unlock();
    var n: usize = 0;
    for (f.world.threads.get(session).?.said.items) |x| if (eq(x.role, "user")) {
        n += 1;
    };
    return n;
}

fn finish(c: *Conn, a: Allocator, id: Value, session: []const u8, reply: []const u8, stop: []const u8) void {
    if (reply.len > 0) {
        c.chunk(a, session, "agent_message_chunk", reply);
        keepSaid(c.f, session, "agent", reply);
    }
    c.update(a, session, object(a, .{ .sessionUpdate = "usage_update", .used = 25840, .size = 258400 }));
    // The end of the session, before the answer (v1).
    if (c.cursors) c.cursorUpdate(a, session, "after", userTurns(c.f, session));
    c.result(a, id, object(a, .{ .stopReason = stop }));
}

const Option = struct { optionId: []const u8, name: []const u8, kind: []const u8 };

/// Answers a prompt. What it does depends on its text: "権限" runs a command it asks for, "質問" asks a question as a
/// form, "長く" writes until it is cancelled, "サブエージェント" starts a subagent, "検索" searches the Web, "/compact"
/// compacts.
fn turn(c: *Conn, m: Value, cancel: *fake.Notify) Io.Cancelable!void {
    const f = c.f;
    var arena: std.heap.ArenaAllocator = .init(f.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const id = m.get("id") orelse Value.null;
    const params = m.get("params") orelse json.empty_object;
    const session = strOf(params, &.{"sessionId"}) orelse "";
    const blocks = Value.asArray(params.get("prompt")) orelse &.{};
    var texts: std.ArrayList([]const u8) = .empty;
    var kinds: std.ArrayList([]const u8) = .empty;
    for (blocks) |b| {
        if (Value.asString(b.get("text"))) |t| texts.append(a, t) catch @panic("OOM");
        if (Value.asString(b.get("type"))) |t| kinds.append(a, t) catch @panic("OOM");
    }
    const text = std.mem.concat(a, u8, texts.items) catch @panic("OOM");
    keepSaid(f, session, "user", text);
    const call_id = call: {
        f.lock();
        defer f.unlock();
        f.world.next += 1;
        break :call std.fmt.allocPrint(a, "call_{d}", .{f.world.next}) catch @panic("OOM");
    };
    // "上限", "混雑": codex-acp 2.18.0's answers at a usage limit of Codex's, and to any other failure.
    if (has(text, "上限")) return c.fail(a, id, -32003, "上限");
    if (has(text, "混雑")) return c.fail(a, id, -32603, "混雑");
    var reply: []const u8 = "";
    if (has(text, "権限")) {
        const command = "/bin/bash -lc 'touch x.txt'";
        c.update(a, session, object(a, .{ .sessionUpdate = "tool_call", .toolCallId = call_id, .kind = "execute", .title = "touch x.txt", .status = "in_progress", .rawInput = .{ .command = command, .cwd = "/w" } }));
        const decline: Option = .{ .optionId = "decline", .name = "No, continue without running it", .kind = "reject_once" };
        const stop: Option = .{ .optionId = "cancel", .name = "No, and tell Codex what to do differently", .kind = "reject_once" };
        const once: Option = .{ .optionId = "allow_once", .name = "Yes, proceed", .kind = "allow_once" };
        const for_session: Option = .{ .optionId = "allow_for_session", .name = "Yes, and don't ask again for this command in this session", .kind = "allow_always" };
        const rule: Option = .{ .optionId = "accept_execpolicy_amendment", .name = "Yes, and don't ask again for commands that start with `touch x.txt`", .kind = "allow_always" };
        const mcp_session: Option = .{ .optionId = "allow_session", .name = "Allow for this session", .kind = "allow_always" };
        const mcp_always: Option = .{ .optionId = "allow_always", .name = "Always allow", .kind = "allow_always" };
        const host: Option = .{ .optionId = "apply_network_policy_amendment:0", .name = "Yes, and allow this host in the future", .kind = "allow_always" };
        // Codex's availableDecisions give the options and their order.
        const options: []const Option = if (has(text, "MCP（ずっと）"))
            &.{ once, mcp_always, stop }
        else if (has(text, "MCP"))
            &.{ once, mcp_session, mcp_always, stop }
        else if (has(text, "ホスト"))
            &.{ once, host, decline, stop }
        else if (has(text, "ルールとセッション"))
            &.{ once, for_session, rule, decline, stop }
        else if (has(text, "ルール"))
            &.{ once, rule, stop }
        else if (has(text, "止めるが先"))
            &.{ once, for_session, stop, decline }
        else
            &.{ once, for_session, decline, stop };
        // "gasho の道具", "ほかの道具": a tool of an MCP server, named as its call is.
        const raw = if (has(text, "道具"))
            object(a, .{ .server = @as([]const u8, if (has(text, "gasho")) "gasho" else "other"), .tool = "orchestration_delegate", .arguments = .{ .server = "gasho" } })
        else
            object(a, .{ .command = command, .cwd = "/w" });
        const answer = try c.ask(a, "session/request_permission", object(a, .{ .sessionId = session, .toolCall = .{ .toolCallId = call_id, .title = "touch x.txt", .kind = "execute", .rawInput = raw }, .options = options }));
        const picked = strOf(answer, &.{ "outcome", "optionId" }) orelse "";
        const ran = !(eq(picked, "decline") or eq(picked, "cancel") or picked.len == 0);
        c.update(a, session, object(a, .{
            .sessionUpdate = "tool_call_update",
            .toolCallId = call_id,
            .status = @as([]const u8, if (ran) "completed" else "failed"),
            .rawOutput = .{ .formatted_output = @as([]const u8, if (ran) "" else "declined"), .exit_code = @as(i64, if (ran) 0 else 1) },
        }));
        reply = std.fmt.allocPrint(a, "答え：{s}", .{picked}) catch @panic("OOM");
    } else if (has(text, "質問")) {
        if (!c.forms) return finish(c, a, id, session, "質問：A と B のどちらで進めますか？", "end_turn");
        const answer = try c.ask(a, "elicitation/create", json.parse(a, std.fmt.allocPrint(a,
            \\{{"sessionId":"{s}","mode":"form","message":"A と B のどちらで進めますか？","requestedSchema":{{"type":"object","properties":{{
            \\"q0":{{"type":"string","title":"A と B のどちらで進めますか？","oneOf":[{{"const":"A","title":"A"}},{{"const":"B","title":"B"}}]}},
            \\"q0_other":{{"type":"string","title":"Other","description":"Optional free-form answer"}}}}}}}}
        , .{session}) catch @panic("OOM")) catch @panic("not JSON"));
        const content = answer.get("content") orelse Value.null;
        reply = std.fmt.allocPrint(a, "答え：{s}", .{json.stringifyAlloc(a, content) catch @panic("OOM")}) catch @panic("OOM");
    } else if (has(text, "区切り")) {
        // Writes, waits (gasho-daemon may go away meanwhile), and writes on: much of it when asked "たくさん".
        c.chunk(a, session, "agent_message_chunk", "書きはじめ。");
        try f.world.gate.wait(f.io);
        var said: std.ArrayList(u8) = .empty;
        said.appendSlice(a, "書きはじめ。") catch @panic("OOM");
        if (has(text, "たくさん")) for (0..50) |i| {
            const line = std.fmt.allocPrint(a, "出力{d:0>2}。", .{i}) catch @panic("OOM");
            c.chunk(a, session, "agent_message_chunk", line);
            said.appendSlice(a, line) catch @panic("OOM");
        };
        c.chunk(a, session, "agent_message_chunk", "書きおわり。");
        said.appendSlice(a, "書きおわり。") catch @panic("OOM");
        keepSaid(f, session, "agent", said.items);
        return finish(c, a, id, session, "", "end_turn");
    } else if (has(text, "長く")) {
        c.chunk(a, session, "agent_message_chunk", "書きはじめ。");
        try cancel.wait(f.io);
        return finish(c, a, id, session, "", "cancelled");
    } else if (has(text, "サブエージェント") and c.subagents) {
        const child = std.fmt.allocPrint(a, "{s}-child", .{session}) catch @panic("OOM");
        c.update(a, session, object(a, .{ .sessionUpdate = "subagent_update", .sessionId = child, .capabilities = json.empty_object, .title = "explorer" }));
        c.update(a, session, object(a, .{ .sessionUpdate = "session_message", .messageId = "item_1:to:child", .senderSessionId = session, .recipientSessionId = child, .content = .{.{ .type = "text", .text = "README を読んで" }} }));
        c.update(a, session, object(a, .{ .sessionUpdate = "subagent_update", .sessionId = child, .state = .{ .state = "running" } }));
        c.update(a, child, object(a, .{ .sessionUpdate = "tool_call", .toolCallId = "child_call", .kind = "read", .title = "Read file 'README.md'", .status = "in_progress", .locations = .{.{ .path = "README.md" }} }));
        c.update(a, child, object(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = "child_call", .status = "completed" }));
        c.chunk(a, child, "agent_message_chunk", "README は短い。");
        c.update(a, session, object(a, .{ .sessionUpdate = "subagent_update", .sessionId = child, .state = .{ .state = "idle", .stopReason = "end_turn" } }));
        reply = "子の答えを受けました";
    } else if (has(text, "検索")) {
        c.update(a, session, object(a, .{ .sessionUpdate = "tool_call", .toolCallId = call_id, .kind = "search", .title = "Web search", .status = "in_progress", .rawInput = .{ .type = "webSearch", .id = call_id, .query = "", .action = null } }));
        c.update(a, session, object(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call_id, .title = "Web search: acp の仕様", .status = "completed", .rawInput = .{ .type = "webSearch", .id = call_id, .query = "acp の仕様", .action = .{ .type = "search", .query = "acp の仕様", .queries = .{"acp の仕様"} } } }));
        reply = "調べました";
    } else if (eq(std.mem.trim(u8, text, " \t\r\n"), "/compact")) {
        if (c.compaction) {
            c.update(a, session, object(a, .{ .sessionUpdate = "compaction_update", .compactionId = "item_c", .status = "in_progress" }));
            c.update(a, session, object(a, .{ .sessionUpdate = "compaction_update", .compactionId = "item_c", .status = "completed" }));
        }
    } else {
        reply = std.fmt.allocPrint(a, "応答：{s}（{s}）", .{ text, std.mem.join(a, ",", kinds.items) catch @panic("OOM") }) catch @panic("OOM");
    }
    finish(c, a, id, session, reply, "end_turn");
}
