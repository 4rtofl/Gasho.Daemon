// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A connection to an agent of the Agent Client Protocol (ACP v1): JSON-RPC 2.0, one message per line, over the standard
//! input and output of the agent's process (acp_rpc.rs). Antigravity CLI's `agy acp` is the one Gasho runs. The agent
//! asks things of the client too (a permission, a question): such a request's id is the agent's own (a string for agy),
//! never mixed with the numbers of the requests sent here.
//!
//! The same connection goes over the socket of a relay (acp_relay.zig) when the agent runs in one: then closing it tells
//! the relay to end the agent (`close`), and gasho-daemon going away tells it to keep what the agent says (`detach`).
//! One attached again takes over the requests the gasho-daemon before sent, by their numbers, and numbers its own after
//! them.
//!
//! The connection is counted (`ref`/`unref`); the tasks that read and write hold one each. `close` it before the last
//! `unref`: the task that writes ends only then. Both tasks run in the group given at the start.

const std = @import("std");
const Io = std.Io;
const File = std.Io.File;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const proc = @import("../base/proc.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const log = @import("../base/log.zig").log;
const codex_rpc = @import("rpc.zig");

/// codex_rpc's: why a request got no result.
pub const RpcError = codex_rpc.Failure;
pub const Answer = codex_rpc.Answer;
/// What the agent says on its own. What it holds is valid during the call of the handler.
pub const Incoming = codex_rpc.Incoming;

/// Hears what the agent says, on the connection it says it on.
pub const Handler = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, rpc: *AcpRpc, incoming: Incoming) void,
};

/// How long the process may take to end once its input is closed, before it is killed: agy ends in less than a second.
const END_WAIT: Io.Duration = .fromSeconds(3);

/// What a relay's connection is told to do, as a line of its own (acp_relay.zig).
pub const RELAY_CLOSE = "{\"relay\":{\"op\":\"close\"}}\n";
pub const RELAY_DETACH = "{\"relay\":{\"op\":\"detach\"}}\n";

/// How long a relay may take to send what it has before it lets the connection go (detach).
const DETACH_WAIT: Io.Duration = .fromSeconds(3);

/// Where lines are written: a pipe's end, which is closed when done, or a socket, whose writing half is shut down
/// (its descriptor stays, for what reads it).
pub const WriteEnd = struct {
    file: File,
    socket: bool,

    pub fn finish(w: WriteEnd, io: Io) void {
        if (w.socket) {
            _ = std.c.shutdown(w.file.handle, std.c.SHUT.WR);
        } else w.file.close(io);
    }
};

/// The two ends of a connection. For a socket both have the same descriptor, closed once with `read`.
pub const Transport = struct { read: File, write: WriteEnd };

/// The lines waiting to be written: unbounded, never blocks the one that pushes.
pub const Outbox = struct {
    mutex: Io.Mutex = .init,
    cond: Io.Condition = .init,
    lines: std.Deque([]u8) = .empty,
    closed: bool = false,

    /// Takes `line` (allocated with `gpa`); it is dropped when the box is closed.
    pub fn push(o: *Outbox, gpa: Allocator, io: Io, line: []u8) void {
        o.mutex.lockUncancelable(io);
        defer o.mutex.unlock(io);
        if (o.closed) return gpa.free(line);
        o.lines.pushBack(gpa, line) catch return gpa.free(line);
        o.cond.signal(io);
    }

    /// `line` and a "\n".
    pub fn pushLine(o: *Outbox, gpa: Allocator, io: Io, line: []const u8) void {
        const text = std.mem.concat(gpa, u8, &.{ line, "\n" }) catch return;
        o.push(gpa, io, text);
    }

    /// Closes the box, with a last line. What is in it is still written.
    pub fn close(o: *Outbox, gpa: Allocator, io: Io, last: ?[]const u8) void {
        o.mutex.lockUncancelable(io);
        defer o.mutex.unlock(io);
        if (o.closed) return;
        if (last) |l| {
            if (gpa.dupe(u8, l)) |copy| {
                o.lines.pushBack(gpa, copy) catch gpa.free(copy);
            } else |_| {}
        }
        o.closed = true;
        o.cond.broadcast(io);
    }

    pub fn isOpen(o: *Outbox, io: Io) bool {
        o.mutex.lockUncancelable(io);
        defer o.mutex.unlock(io);
        return !o.closed;
    }

    /// The next line, which is the caller's to free; null once the box is closed and empty.
    pub fn next(o: *Outbox, io: Io) Io.Cancelable!?[]u8 {
        try o.mutex.lock(io);
        defer o.mutex.unlock(io);
        while (true) {
            if (o.lines.popFront()) |line| return line;
            if (o.closed) return null;
            try o.cond.wait(io, &o.mutex);
        }
    }

    pub fn deinit(o: *Outbox, gpa: Allocator) void {
        while (o.lines.popFront()) |line| gpa.free(line);
        o.lines.deinit(gpa);
    }
};

const Waiter = struct {
    done: Io.Event = .unset,
    /// The message that answers it, in `arena` (null: the connection ended).
    answer: ?Answer = null,
    arena: std.heap.ArenaAllocator,
};

/// A request sent (or one taken over) whose answer is waited for.
pub const Pending = struct {
    rpc: *AcpRpc,
    waiter: *Waiter,
    id: u64,

    /// The answer, waited for `timeout` at most (forever without one). Null: none came in time. What it holds is in
    /// `arena`.
    pub fn wait(p: *Pending, arena: Allocator, timeout: ?Io.Duration) error{ OutOfMemory, Canceled }!?Answer {
        const io = p.rpc.io;
        if (timeout) |t| {
            p.waiter.done.waitTimeout(io, .{ .duration = .{ .raw = t, .clock = .awake } }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => {
                    // It may have been answered in the meantime.
                    p.rpc.forget(p.id, p.waiter);
                    if (!p.waiter.done.isSet()) return null;
                },
            };
        } else try p.waiter.done.wait(io);
        return try p.answer(arena);
    }

    /// Once `waiter.done` is set.
    fn answer(p: *Pending, arena: Allocator) Allocator.Error!Answer {
        const a = p.waiter.answer orelse return .{ .err = .{ .closed = try p.rpc.closedText(arena) } };
        return clone(arena, a);
    }

    pub fn deinit(p: *Pending) void {
        const rpc = p.rpc;
        rpc.forget(p.id, p.waiter);
        p.waiter.arena.deinit();
        rpc.gpa.destroy(p.waiter);
        rpc.unref();
    }
};

/// Reading a connection, not begun yet: what is heard is not handled before `go`.
pub const Reading = struct {
    rpc: *AcpRpc,

    /// Once only.
    pub fn go(r: Reading) void {
        const rpc = r.rpc;
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        rpc.group.concurrent(rpc.io, AcpRpc.readTask, .{rpc}) catch {
            log("could not read the agent's connection", .{});
            rpc.onClose();
            rpc.unref();
        };
    }
};

pub const AcpRpc = struct {
    gpa: Allocator,
    io: Io,
    group: *Io.Group,
    refs: std.atomic.Value(u32) = .init(1),
    /// To the task that writes; closed when the connection is, which closes the agent's input.
    out: Outbox = .{},
    mutex: Io.Mutex = .init,
    waiting: std.AutoHashMapUnmanaged(u64, *Waiter) = .empty,
    next_id: std.atomic.Value(u64),
    ended: std.atomic.Value(bool) = .init(false),
    /// The agent's name, as the errors say it ("Antigravity"). Lives as long as the connection.
    name: []const u8,
    /// Over the socket of a relay (acp_relay.zig), not the agent's own input and output.
    relayed_: bool,
    /// Set once the connection has ended (detach waits for it).
    finished: Io.Event = .unset,
    handler: Handler,
    read_file: File,
    lines: *proc.LineReader,

    /// Starts `bin args…` in `cwd` with `env` only, and speaks ACP over its standard input and output. What it writes on
    /// its standard error is not read: agy logs there, also what does not matter. The process ends when the connection
    /// is closed (its input closes), or is killed after END_WAIT. `why` is in `arena`.
    pub fn spawn(
        gpa: Allocator,
        io: Io,
        group: *Io.Group,
        arena: Allocator,
        name: []const u8,
        bin: []const u8,
        args: []const []const u8,
        cwd: []const u8,
        env: []const proc.EnvVar,
        handler: Handler,
        why: *Why,
    ) error{ Failed, OutOfMemory, Canceled }!*AcpRpc {
        const argv = try std.mem.concat(arena, []const u8, &.{ &.{bin}, args });
        var child = proc.spawn(arena, io, .{
            .argv = argv,
            .cwd = cwd,
            .env = env,
            .clear_env = true,
            .stdin = .pipe,
            .stdout = .pipe,
            .stderr = .ignore,
        }) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.FileNotFound => return why.fail(arena, "{s} が見つかりません。", .{bin}),
            else => return why.fail(arena, "{s} を起動できませんでした：{s}", .{ bin, try osError(arena, e) }),
        };
        const stdin = child.stdin orelse {
            child.deinit(io);
            return why.fail(arena, "{s} の入出力を開けませんでした。", .{bin});
        };
        const stdout = child.stdout orelse {
            child.deinit(io);
            return why.fail(arena, "{s} の入出力を開けませんでした。", .{bin});
        };
        // The connection closes both from here on.
        child.stdin = null;
        child.stdout = null;
        const transport: Transport = .{ .read = stdout, .write = .{ .file = stdin, .socket = false } };
        const rpc = create(gpa, io, group, name, transport.read, null, transport.write, handler, false, 1, child) catch |e| {
            stdin.close(io);
            stdout.close(io);
            child.deinit(io);
            return switch (e) {
                error.OutOfMemory => error.OutOfMemory,
                else => why.fail(arena, "{s} を起動できませんでした：{t}", .{ bin, e }),
            };
        };
        (Reading{ .rpc = rpc }).go();
        return rpc;
    }

    /// Speaks ACP over `transport` (the tests' stand-in, in this process). The connection closes its descriptors.
    pub fn over(gpa: Allocator, io: Io, group: *Io.Group, name: []const u8, transport: Transport, handler: Handler) !*AcpRpc {
        const rpc = try create(gpa, io, group, name, transport.read, null, transport.write, handler, false, 1, null);
        (Reading{ .rpc = rpc }).go();
        return rpc;
    }

    pub const Adopted = struct { rpc: *AcpRpc, adopted: []Pending, reading: Reading };

    /// Speaks ACP over a relay's socket (acp_relay.zig), once the relay has said what it keeps: the requests numbered
    /// from `next_id` on, and `inflight` (the numbers of those the gasho-daemon before sent, not answered yet) taken
    /// over. Nothing is read before `Reading.go`. `lines` reads the socket already (and may hold what came after the
    /// relay's first answer): it is the connection's from a success on, as the socket is. `adopted` is in `arena`; each
    /// is the caller's to `deinit`.
    pub fn overRelay(
        gpa: Allocator,
        io: Io,
        group: *Io.Group,
        arena: Allocator,
        name: []const u8,
        lines: *proc.LineReader,
        socket: File,
        handler: Handler,
        next_id: u64,
        inflight: []const u64,
    ) !Adopted {
        const adopted = try arena.alloc(Pending, inflight.len);
        var waiters: std.ArrayList(*Waiter) = .empty;
        defer waiters.deinit(gpa);
        errdefer for (waiters.items) |w| gpa.destroy(w);
        try waiters.ensureTotalCapacity(gpa, inflight.len);
        for (inflight) |_| {
            const w = try gpa.create(Waiter);
            w.* = .{ .arena = .init(gpa) };
            waiters.appendAssumeCapacity(w);
        }
        var map: std.AutoHashMapUnmanaged(u64, *Waiter) = .empty;
        errdefer map.deinit(gpa);
        for (inflight, waiters.items) |id, w| try map.put(gpa, id, w);
        const rpc = try create(gpa, io, group, name, socket, lines, .{ .file = socket, .socket = true }, handler, true, @max(next_id, 1), null);
        rpc.mutex.lockUncancelable(io);
        rpc.waiting = map;
        rpc.mutex.unlock(io);
        for (inflight, waiters.items, adopted) |id, w, *p| {
            _ = rpc.refs.fetchAdd(1, .seq_cst);
            p.* = .{ .rpc = rpc, .waiter = w, .id = id };
        }
        return .{ .rpc = rpc, .adopted = adopted, .reading = .{ .rpc = rpc } };
    }

    /// The connection, writing until it is closed. On a failure nothing given is taken.
    fn create(
        gpa: Allocator,
        io: Io,
        group: *Io.Group,
        name: []const u8,
        read_file: File,
        lines_given: ?*proc.LineReader,
        write_end: WriteEnd,
        handler: Handler,
        is_relayed: bool,
        next_id: u64,
        child: ?proc.Child,
    ) !*AcpRpc {
        const lines = lines_given orelse l: {
            const l = try gpa.create(proc.LineReader);
            l.init(gpa, io, read_file);
            break :l l;
        };
        errdefer if (lines_given == null) {
            lines.deinit();
            gpa.destroy(lines);
        };
        const rpc = try gpa.create(AcpRpc);
        errdefer gpa.destroy(rpc);
        rpc.* = .{
            .gpa = gpa,
            .io = io,
            .group = group,
            .next_id = .init(next_id),
            .name = name,
            .relayed_ = is_relayed,
            .handler = handler,
            .read_file = read_file,
            .lines = lines,
        };
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        try group.concurrent(io, writeTask, .{ rpc, write_end, child });
        return rpc;
    }

    /// Writes until the connection is closed; then the agent's input closes, and its process (`child`) ends by itself,
    /// or is killed.
    fn writeTask(rpc: *AcpRpc, write_end: WriteEnd, child_given: ?proc.Child) Io.Cancelable!void {
        defer rpc.unref();
        var child = child_given;
        // One still running is killed (kill_on_drop).
        defer if (child) |*c| c.deinit(rpc.io);
        {
            defer write_end.finish(rpc.io);
            while (try rpc.out.next(rpc.io)) |line| {
                defer rpc.gpa.free(line);
                write_end.file.writeStreamingAll(rpc.io, line) catch |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    else => break,
                };
            }
        }
        if (child) |*c| {
            if (try c.waitTimeout(rpc.io, END_WAIT) == null) {
                log("the agent's process did not end once its input was closed; killing it", .{});
                c.signal(.KILL);
                _ = c.wait(rpc.io) catch |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    else => {},
                };
            }
        }
    }

    /// Reads until the end.
    fn readTask(rpc: *AcpRpc) Io.Cancelable!void {
        defer rpc.unref();
        var canceled = false;
        while (true) {
            const line = rpc.lines.next() catch |e| {
                canceled = e == error.Canceled;
                break;
            } orelse break;
            rpc.onLine(line);
        }
        rpc.onClose();
        if (canceled) return error.Canceled;
    }

    pub fn ref(rpc: *AcpRpc) *AcpRpc {
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        return rpc;
    }

    pub fn unref(rpc: *AcpRpc) void {
        if (rpc.refs.fetchSub(1, .seq_cst) != 1) return;
        rpc.read_file.close(rpc.io);
        rpc.lines.deinit();
        rpc.gpa.destroy(rpc.lines);
        rpc.out.deinit(rpc.gpa);
        rpc.waiting.deinit(rpc.gpa);
        rpc.gpa.destroy(rpc);
    }

    /// Over a relay's socket (acp_relay.zig).
    pub fn relayed(rpc: *const AcpRpc) bool {
        return rpc.relayed_;
    }

    /// Lets the relay go on without this gasho-daemon (it ends, to start again): the relay sends what it has, then keeps
    /// what the agent says for the next one. Waits until the connection has ended (DETACH_WAIT at most). Nothing of a
    /// connection that is not over a relay.
    pub fn detach(rpc: *AcpRpc) Io.Cancelable!void {
        if (!rpc.relayed_) return;
        rpc.out.close(rpc.gpa, rpc.io, RELAY_DETACH);
        if (!rpc.ended.load(.seq_cst)) {
            rpc.finished.waitTimeout(rpc.io, .{ .duration = .{ .raw = DETACH_WAIT, .clock = .awake } }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => {},
            };
        }
    }

    pub fn open(rpc: *AcpRpc) bool {
        return !rpc.ended.load(.seq_cst) and rpc.out.isOpen(rpc.io);
    }

    pub const Begun = union(enum) { ok: Pending, err: RpcError };

    /// Sends a request: where its answer comes (the caller's to `deinit`).
    pub fn begin(rpc: *AcpRpc, arena: Allocator, method: []const u8, params: json.Value) error{OutOfMemory}!Begun {
        const id = rpc.next_id.fetchAdd(1, .seq_cst);
        const w = try rpc.gpa.create(Waiter);
        w.* = .{ .arena = .init(rpc.gpa) };
        {
            errdefer rpc.gpa.destroy(w);
            // Under the lock close() takes `waiting` with: closed before, it is not added; closed after, close() tells it.
            rpc.mutex.lockUncancelable(rpc.io);
            defer rpc.mutex.unlock(rpc.io);
            if (!rpc.open()) {
                rpc.gpa.destroy(w);
                return .{ .err = .{ .closed = try rpc.closedText(arena) } };
            }
            try rpc.waiting.put(rpc.gpa, id, w);
        }
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        var m = json.empty_object;
        try json.put(arena, &m, "jsonrpc", .{ .string = "2.0" });
        try json.put(arena, &m, "id", .{ .int = @intCast(id) });
        try json.put(arena, &m, "method", .{ .string = method });
        try json.put(arena, &m, "params", params);
        rpc.send(m);
        return .{ .ok = .{ .rpc = rpc, .waiter = w, .id = id } };
    }

    fn forget(rpc: *AcpRpc, id: u64, w: *Waiter) void {
        rpc.mutex.lockUncancelable(rpc.io);
        defer rpc.mutex.unlock(rpc.io);
        if (rpc.waiting.get(id) == w) _ = rpc.waiting.remove(id);
    }

    /// Sends a request that waits for the person (codex-acp's authenticate), until `cancel` is set: the agent is then
    /// told to give it up (`$/cancel_request`, ACP's), and its answer is waited for `after` at most.
    pub fn requestCancellable(
        rpc: *AcpRpc,
        arena: Allocator,
        method: []const u8,
        params: json.Value,
        cancel: *Io.Event,
        after: Io.Duration,
    ) error{ OutOfMemory, Canceled, ConcurrencyUnavailable }!Answer {
        var p = switch (try rpc.begin(arena, method, params)) {
            .err => |e| return .{ .err = e },
            .ok => |p| p,
        };
        defer p.deinit();
        const U = union(enum) { answer: Io.Cancelable!void, cancel: Io.Cancelable!void };
        const canceled = which: {
            var buffer: [2]U = undefined;
            var select: Io.Select(U) = .init(rpc.io, &buffer);
            defer select.cancelDiscard();
            try select.concurrent(.answer, Io.Event.wait, .{ &p.waiter.done, rpc.io });
            try select.concurrent(.cancel, Io.Event.wait, .{ cancel, rpc.io });
            break :which (try select.await()) == .cancel;
        };
        if (canceled and !p.waiter.done.isSet()) {
            var ps = json.empty_object;
            try json.put(arena, &ps, "requestId", .{ .int = @intCast(p.id) });
            rpc.notify("$/cancel_request", ps);
            return try p.wait(arena, after) orelse .{ .err = .{ .other = try std.fmt.allocPrint(arena, "{s} が {s} の取り消しに答えませんでした。", .{ rpc.name, method }) } };
        }
        return p.answer(arena);
    }

    /// Sends a request; waits for its answer `timeout` at most (forever without one: a turn takes as long as it takes).
    /// What the answer holds is in `arena`.
    pub fn request(
        rpc: *AcpRpc,
        arena: Allocator,
        method: []const u8,
        params: json.Value,
        timeout: ?Io.Duration,
    ) error{ OutOfMemory, Canceled }!Answer {
        var p = switch (try rpc.begin(arena, method, params)) {
            .err => |e| return .{ .err = e },
            .ok => |p| p,
        };
        defer p.deinit();
        return try p.wait(arena, timeout) orelse .{ .err = .{ .other = try std.fmt.allocPrint(arena, "{s} が {s} に答えませんでした。", .{ rpc.name, method }) } };
    }

    fn closedText(rpc: *const AcpRpc, arena: Allocator) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, "{s} との接続が切れました。", .{rpc.name});
    }

    pub fn notify(rpc: *AcpRpc, method: []const u8, params: json.Value) void {
        var arena: std.heap.ArenaAllocator = .init(rpc.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var m = json.empty_object;
        json.put(a, &m, "jsonrpc", .{ .string = "2.0" }) catch return;
        json.put(a, &m, "method", .{ .string = method }) catch return;
        json.put(a, &m, "params", params) catch return;
        rpc.send(m);
    }

    pub fn respond(rpc: *AcpRpc, id: json.Value, result: json.Value) void {
        var arena: std.heap.ArenaAllocator = .init(rpc.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var m = json.empty_object;
        json.put(a, &m, "jsonrpc", .{ .string = "2.0" }) catch return;
        json.put(a, &m, "id", id) catch return;
        json.put(a, &m, "result", result) catch return;
        rpc.send(m);
    }

    pub fn respondError(rpc: *AcpRpc, id: json.Value, code: i64, message: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(rpc.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var err = json.empty_object;
        json.put(a, &err, "code", .{ .int = code }) catch return;
        json.put(a, &err, "message", .{ .string = message }) catch return;
        var m = json.empty_object;
        json.put(a, &m, "jsonrpc", .{ .string = "2.0" }) catch return;
        json.put(a, &m, "id", id) catch return;
        json.put(a, &m, "error", err) catch return;
        rpc.send(m);
    }

    /// Closes the agent's input, which ends `agy acp` (over a relay, tells the relay to end it); what waits for an
    /// answer is told the connection ended. (The task reading its output keeps the connection: it ends once closed.)
    pub fn close(rpc: *AcpRpc) void {
        // Over a relay, the relay ends the agent and itself.
        rpc.shut(if (rpc.relayed_) RELAY_CLOSE else null);
    }

    /// Stops writing, with a last line; what waits for an answer is told the connection ended.
    fn shut(rpc: *AcpRpc, last: ?[]const u8) void {
        rpc.out.close(rpc.gpa, rpc.io, last);
        rpc.mutex.lockUncancelable(rpc.io);
        defer rpc.mutex.unlock(rpc.io);
        var it = rpc.waiting.valueIterator();
        while (it.next()) |w| w.*.done.set(rpc.io);
        rpc.waiting.clearRetainingCapacity();
    }

    fn send(rpc: *AcpRpc, message: json.Value) void {
        const text = json.stringifyAlloc(rpc.gpa, message) catch return;
        defer rpc.gpa.free(text);
        rpc.out.pushLine(rpc.gpa, rpc.io, text);
    }

    fn onLine(rpc: *AcpRpc, line: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(rpc.gpa);
        var taken = false;
        defer if (!taken) arena.deinit();
        const a = arena.allocator();
        // A line that is not a message of JSON-RPC is left out: nothing else is to be written there.
        const parsed: ?json.Value = if (a.dupe(u8, line)) |copy| json.parse(a, copy) catch null else |_| null;
        const m = if (parsed) |v| (if (v == .object) v else null) else null;
        const msg = m orelse {
            if (std.mem.trim(u8, line, " \t\r\n\x0b\x0c").len != 0) log("the agent wrote a line that is not JSON-RPC", .{});
            return;
        };
        const params: json.Value = if (msg.get("params")) |p| (if (p == .object) p else json.empty_object) else json.empty_object;
        if (json.Value.asString(msg.get("method"))) |method| {
            const id: ?json.Value = if (msg.get("id")) |i| (if (i == .null) null else i) else null;
            const incoming: Incoming = if (id) |i|
                .{ .request = .{ .id = i, .method = method, .params = params } }
            else
                .{ .notification = .{ .method = method, .params = params } };
            rpc.handler.call(rpc.handler.ctx, rpc, incoming);
            return;
        }
        const id = json.Value.asU64(msg.get("id")) orelse return;
        rpc.mutex.lockUncancelable(rpc.io);
        defer rpc.mutex.unlock(rpc.io);
        const kv = rpc.waiting.fetchRemove(id) orelse return;
        const w = kv.value;
        const failed: ?json.Value = if (msg.get("error")) |e| (if (e == .object) e else null) else null;
        const answer: Answer = if (failed) |e| .{ .err = .{ .failed = .{
            .message = json.Value.asString(e.get("message")) orelse
                (std.fmt.allocPrint(a, "{s} がエラーを返しました。", .{rpc.name}) catch ""),
            .code = json.Value.asInt(e.get("code")),
            .data = e.get("data"),
        } } } else .{ .ok = msg.get("result") orelse .null };
        w.arena.deinit();
        w.arena = arena;
        taken = true;
        w.answer = answer;
        w.done.set(rpc.io);
    }

    fn onClose(rpc: *AcpRpc) void {
        if (rpc.ended.swap(true, .seq_cst)) return;
        // Not a close: a relay that let this connection go (another gasho-daemon attached) goes on.
        rpc.shut(null);
        rpc.finished.set(rpc.io);
        rpc.handler.call(rpc.handler.ctx, rpc, .closed);
    }
};

/// Closes a connection at `deinit`, unless kept: a request given up on does not leave the agent's process running.
///
///     var guard: CloseOnDrop = .init(rpc);
///     defer guard.deinit();
///     ...
///     guard.keep();
pub const CloseOnDrop = struct {
    rpc: ?*AcpRpc,

    pub fn init(rpc: *AcpRpc) CloseOnDrop {
        return .{ .rpc = rpc.ref() };
    }

    /// Keeps the connection open.
    pub fn keep(c: *CloseOnDrop) void {
        if (c.rpc) |rpc| rpc.unref();
        c.rpc = null;
    }

    pub fn deinit(c: *CloseOnDrop) void {
        if (c.rpc) |rpc| {
            rpc.close();
            rpc.unref();
        }
        c.rpc = null;
    }
};
