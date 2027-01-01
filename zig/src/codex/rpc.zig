// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A connection to Codex's app-server (codex_rpc.rs): JSON-RPC over a WebSocket on its Unix socket.
//!
//! The connection is counted: `ref`/`unref`. The tasks that read and write hold one of their own until they end, so
//! the group they run in must be awaited or canceled before `gpa` is gone. Nothing that sends waits for the socket:
//! what is sent is queued for the writing task, as the Rust version's channel does.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const ws = @import("../base/ws.zig");
const clone = @import("../base/clone.zig").clone;
const why = @import("../base/why.zig");

/// How long a request may take; starting a thread loads its settings and plugins.
const REQUEST_TIMEOUT: Io.Duration = .fromSeconds(60);

const CLOSED_ASKED = "Codex との接続が切れています。";
const CLOSED_WAITING = "Codex との接続が切れました。";

/// The longest path of a Unix socket that can be connected to (sun_path, less its terminating NUL).
const SOCKET_PATH_MAX = 107;

/// Why a request got no result.
pub const Failure = union(enum) {
    /// The connection ended before the answer came: nothing says whether the request was carried out.
    closed: []const u8,
    /// What the app-server answered the request with, as an error.
    failed: struct { message: []const u8, code: ?i64, data: ?json.Value },
    /// It could not be asked, or no answer came in time.
    other: []const u8,

    pub fn message(f: Failure) []const u8 {
        return switch (f) {
            .closed, .other => |m| m,
            .failed => |x| x.message,
        };
    }
};

pub const Answer = union(enum) {
    ok: json.Value,
    err: Failure,
};

/// What the app-server says on its own. What it holds is valid during the call of the handler.
pub const Incoming = union(enum) {
    notification: struct { method: []const u8, params: json.Value },
    /// A request, to answer with `respond` or `respondError`.
    request: struct { id: json.Value, method: []const u8, params: json.Value },
    /// The connection ended.
    closed,
};

/// Hears what the app-server says, on the connection it says it on.
pub const Handler = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, rpc: *Rpc, incoming: Incoming) void,
};

/// The path to connect to the socket `socket` on. Under a long CODEX_HOME (a Gasho account's), Codex's app-server
/// puts its socket in /tmp and leaves a link to it where it says its socket is: that path is too long to connect to,
/// so the link's target is.
pub fn reachable(arena: Allocator, io: Io, socket: []const u8) Allocator.Error![]const u8 {
    if (socket.len <= SOCKET_PATH_MAX) return socket;
    var buf: [std.fs.max_path_bytes]u8 = undefined;
    const n = Io.Dir.cwd().readLink(io, socket, &buf) catch return socket;
    const target = buf[0..n];
    if (std.fs.path.isAbsolute(target)) return arena.dupe(u8, target);
    const dir = std.fs.path.dirname(socket) orelse return arena.dupe(u8, target);
    return std.fs.path.join(arena, &.{ dir, target });
}

const Waiter = struct {
    done: Io.Event = .unset,
    /// The message that answers it, in `arena` (null: the connection ended).
    answer: ?Answer = null,
    arena: std.heap.ArenaAllocator,
};

const Out = struct { opcode: ws.Opcode, data: []u8 };

/// A request prepared to follow the caller's next ones, to be waited for by another task (Rpc.follow, Rpc.take).
pub const Pending = struct {
    id: u64,
    waiter: *Waiter,
    method: []const u8,
    /// The message, until it is queued.
    text: []u8,
    /// Queued when this many requests were queued on the connection.
    after: u32,
    asked_closed: bool,
};

pub const Rpc = struct {
    gpa: Allocator,
    io: Io,
    refs: std.atomic.Value(u32) = .init(1),
    conn: *ws.Connection,
    mutex: Io.Mutex = .init,
    waiting: std.AutoHashMapUnmanaged(u64, *Waiter) = .empty,
    next_id: u64 = 1,
    ended: std.atomic.Value(bool) = .init(false),
    closing: std.atomic.Value(bool) = .init(false),
    handler: Handler,
    /// The requests queued so far.
    sent: std.atomic.Value(u32) = .init(0),
    /// The count of requests at which the reads made on connecting are queued too. Inputs that waited for the
    /// connection are sent after them, as in the Rust version.
    reads_queued: std.atomic.Value(u32) = .init(0),
    /// Held while a request is queued, so that what follows it is queued right after it.
    order_mutex: Io.Mutex = .init,
    followers: std.ArrayList(*Pending) = .empty,
    out_mutex: Io.Mutex = .init,
    out_cond: Io.Condition = .init,
    out: std.ArrayList(Out) = .empty,
    /// Nothing more is queued; the writing task ends once it has written what is left.
    out_done: bool = false,

    /// Waits until `count` requests were queued on it, 20 ms at most. The Rust version's reads in the background start
    /// at the caller's next await, so their requests go out after the caller's; this keeps that order.
    pub fn awaitSent(rpc: *Rpc, count: u32) Io.Cancelable!void {
        const deadline = (Io.Timeout{ .duration = .{ .raw = .fromMilliseconds(20), .clock = .awake } }).toDeadline(rpc.io);
        while (rpc.open()) {
            const sent = rpc.sent.load(.seq_cst);
            if (sent >= count or deadline.deadline.durationFromNow(rpc.io).raw.nanoseconds <= 0) return;
            try rpc.io.futexWaitTimeout(u32, &rpc.sent.raw, sent, deadline);
        }
    }

    /// Connects to the app-server on `socket` and introduces this client. The reading and writing tasks run in
    /// `group`. On a failure the text is in `arena`. The handler may be called (from the reading task) before this
    /// returns. The result is the caller's to `close` and `unref`.
    pub fn connect(
        gpa: Allocator,
        io: Io,
        group: *Io.Group,
        arena: Allocator,
        socket: []const u8,
        version: []const u8,
        handler: Handler,
    ) error{ OutOfMemory, Canceled }!union(enum) { ok: *Rpc, err: []const u8 } {
        const path = try reachable(arena, io, socket);
        const address = Io.net.UnixAddress.init(path) catch
            return .{ .err = try std.fmt.allocPrint(arena, "connect {s}: path must be shorter than SUN_LEN", .{socket}) };
        const stream = address.connect(io) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return .{ .err = try std.fmt.allocPrint(arena, "connect {s}: {s}", .{ socket, try why.osError(arena, e) }) },
        };
        const conn = ws.Connection.openStream(gpa, io, stream) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.UpgradeRefused => return .{ .err = "HTTP error: the WebSocket upgrade was refused" },
            else => return .{ .err = "WebSocket protocol error: Handshake not finished" },
        };
        const rpc = gpa.create(Rpc) catch {
            conn.close();
            return error.OutOfMemory;
        };
        rpc.* = .{ .gpa = gpa, .io = io, .conn = conn, .handler = handler };
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        group.concurrent(io, writeTask, .{rpc}) catch {
            rpc.unref();
            rpc.unref();
            return .{ .err = "could not start the writer of the connection" };
        };
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        group.concurrent(io, readTask, .{rpc}) catch {
            rpc.finishOut();
            rpc.unref();
            rpc.unref();
            return .{ .err = "could not start the reader of the connection" };
        };
        var params = json.empty_object;
        var client = json.empty_object;
        try json.put(arena, &client, "name", .{ .string = "gasho_daemon" });
        try json.put(arena, &client, "title", .{ .string = "Gasho" });
        try json.put(arena, &client, "version", .{ .string = version });
        try json.put(arena, &params, "clientInfo", client);
        // For thread/settings/update and turn/start's collaborationMode (Plan).
        var caps = json.empty_object;
        try json.put(arena, &caps, "experimentalApi", .{ .bool = true });
        try json.put(arena, &params, "capabilities", caps);
        const answer = rpc.request(arena, "initialize", params) catch |e| {
            rpc.close();
            rpc.unref();
            return e;
        };
        if (answer == .err) {
            rpc.close();
            rpc.unref();
            return .{ .err = answer.err.message() };
        }
        var notify = json.empty_object;
        try json.put(arena, &notify, "method", .{ .string = "initialized" });
        rpc.send(arena, notify);
        return .{ .ok = rpc };
    }

    pub fn ref(rpc: *Rpc) *Rpc {
        _ = rpc.refs.fetchAdd(1, .seq_cst);
        return rpc;
    }

    pub fn unref(rpc: *Rpc) void {
        if (rpc.refs.fetchSub(1, .seq_cst) != 1) return;
        rpc.conn.close();
        for (rpc.out.items) |o| rpc.gpa.free(o.data);
        rpc.out.deinit(rpc.gpa);
        rpc.followers.deinit(rpc.gpa);
        rpc.waiting.deinit(rpc.gpa);
        rpc.gpa.destroy(rpc);
    }

    pub fn open(rpc: *Rpc) bool {
        return !rpc.ended.load(.seq_cst) and !rpc.closing.load(.seq_cst);
    }

    /// Sends a request and waits for its answer (what it holds is in `arena`).
    pub fn request(rpc: *Rpc, arena: Allocator, method: []const u8, params: json.Value) error{ OutOfMemory, Canceled }!Answer {
        if (!rpc.open()) return .{ .err = .{ .closed = CLOSED_ASKED } };
        const w = try rpc.gpa.create(Waiter);
        w.* = .{ .arena = .init(rpc.gpa) };
        defer {
            w.arena.deinit();
            rpc.gpa.destroy(w);
        }
        const id = id: {
            rpc.mutex.lockUncancelable(rpc.io);
            defer rpc.mutex.unlock(rpc.io);
            const n = rpc.next_id;
            rpc.next_id += 1;
            // Ended since `open`: nothing would wake the wait.
            if (rpc.ended.load(.seq_cst)) return .{ .err = .{ .closed = CLOSED_WAITING } };
            try rpc.waiting.put(rpc.gpa, n, w);
            break :id n;
        };
        // Taken out of `waiting` before it is freed, whoever ends the wait.
        defer rpc.forgetWaiter(id);
        var m = json.empty_object;
        try json.put(arena, &m, "id", .{ .int = @intCast(id) });
        try json.put(arena, &m, "method", .{ .string = method });
        try json.put(arena, &m, "params", params);
        rpc.dispatch(arena, m);
        return rpc.answerOf(arena, id, w, method);
    }

    /// Queues a request, and after it those which follow it.
    fn dispatch(rpc: *Rpc, arena: Allocator, message: json.Value) void {
        {
            rpc.order_mutex.lockUncancelable(rpc.io);
            defer rpc.order_mutex.unlock(rpc.io);
            rpc.send(arena, message);
            _ = rpc.sent.fetchAdd(1, .seq_cst);
            rpc.queueFollowers(false);
        }
        rpc.io.futexWake(u32, &rpc.sent.raw, std.math.maxInt(u32));
    }

    /// With order_mutex held: queues the followers whose turn came (`all`: every one).
    fn queueFollowers(rpc: *Rpc, all: bool) void {
        while (rpc.followers.items.len > 0) {
            const p = rpc.followers.items[0];
            if (!all and p.after > rpc.sent.load(.seq_cst)) return;
            _ = rpc.followers.orderedRemove(0);
            if (rpc.open()) rpc.enqueue(.text, p.text);
            rpc.gpa.free(p.text);
            p.text = &.{};
            _ = rpc.sent.fetchAdd(1, .seq_cst);
        }
    }

    pub fn sendFollowers(rpc: *Rpc) void {
        {
            rpc.order_mutex.lockUncancelable(rpc.io);
            defer rpc.order_mutex.unlock(rpc.io);
            rpc.queueFollowers(true);
        }
        rpc.io.futexWake(u32, &rpc.sent.raw, std.math.maxInt(u32));
    }

    /// Prepares a request which is queued right after the `after`th request of the connection, by whoever queues that
    /// one (the Rust version's reads in the background start at the caller's next await). To be given to `take` or
    /// `discard`. `method` is kept.
    pub fn follow(rpc: *Rpc, method: []const u8, params: json.Value, after: u32) error{OutOfMemory}!*Pending {
        var arena: std.heap.ArenaAllocator = .init(rpc.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const p = try rpc.gpa.create(Pending);
        errdefer rpc.gpa.destroy(p);
        const w = try rpc.gpa.create(Waiter);
        errdefer rpc.gpa.destroy(w);
        w.* = .{ .arena = .init(rpc.gpa) };
        p.* = .{ .id = 0, .waiter = w, .method = method, .text = &.{}, .after = after, .asked_closed = !rpc.open() };
        if (p.asked_closed) return p;
        {
            rpc.mutex.lockUncancelable(rpc.io);
            defer rpc.mutex.unlock(rpc.io);
            p.id = rpc.next_id;
            rpc.next_id += 1;
            if (rpc.ended.load(.seq_cst)) {
                w.done.set(rpc.io);
                return p;
            }
            try rpc.waiting.put(rpc.gpa, p.id, w);
        }
        errdefer rpc.forgetWaiter(p.id);
        var m = json.empty_object;
        try json.put(a, &m, "id", .{ .int = @intCast(p.id) });
        try json.put(a, &m, "method", .{ .string = method });
        try json.put(a, &m, "params", params);
        const text = try json.stringifyAlloc(a, m);
        p.text = try rpc.gpa.dupe(u8, text);
        errdefer rpc.gpa.free(p.text);
        {
            rpc.order_mutex.lockUncancelable(rpc.io);
            defer rpc.order_mutex.unlock(rpc.io);
            try rpc.followers.append(rpc.gpa, p);
            rpc.queueFollowers(false);
        }
        rpc.io.futexWake(u32, &rpc.sent.raw, std.math.maxInt(u32));
        return p;
    }

    /// The answer to a request prepared with `follow`, which it frees. If the caller queues nothing for a while, it is
    /// queued here.
    pub fn take(rpc: *Rpc, arena: Allocator, p: *Pending) error{ OutOfMemory, Canceled }!Answer {
        defer rpc.discard(p);
        if (p.asked_closed) return .{ .err = .{ .closed = CLOSED_ASKED } };
        try rpc.awaitSent(p.after);
        rpc.sendFollowers();
        return rpc.answerOf(arena, p.id, p.waiter, p.method);
    }

    pub fn discard(rpc: *Rpc, p: *Pending) void {
        {
            rpc.order_mutex.lockUncancelable(rpc.io);
            defer rpc.order_mutex.unlock(rpc.io);
            for (rpc.followers.items, 0..) |x, i| if (x == p) {
                _ = rpc.followers.orderedRemove(i);
                break;
            };
        }
        rpc.forgetWaiter(p.id);
        rpc.gpa.free(p.text);
        p.waiter.arena.deinit();
        rpc.gpa.destroy(p.waiter);
        rpc.gpa.destroy(p);
    }

    fn answerOf(rpc: *Rpc, arena: Allocator, id: u64, w: *Waiter, method: []const u8) error{ OutOfMemory, Canceled }!Answer {
        w.done.waitTimeout(rpc.io, .{ .duration = .{ .raw = REQUEST_TIMEOUT, .clock = .awake } }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => {
                // It may have been answered in the meantime.
                rpc.forgetWaiter(id);
                if (!w.done.isSet())
                    return .{ .err = .{ .other = try std.fmt.allocPrint(arena, "Codex が {s} に答えませんでした。", .{method}) } };
            },
        };
        const answer = w.answer orelse return .{ .err = .{ .closed = CLOSED_WAITING } };
        return try clone(arena, answer);
    }

    fn forgetWaiter(rpc: *Rpc, id: u64) void {
        rpc.mutex.lockUncancelable(rpc.io);
        defer rpc.mutex.unlock(rpc.io);
        _ = rpc.waiting.remove(id);
    }

    /// Answers a request of the app-server's.
    pub fn respond(rpc: *Rpc, arena: Allocator, id: json.Value, result: json.Value) void {
        var m = json.empty_object;
        json.put(arena, &m, "id", id) catch return;
        json.put(arena, &m, "result", result) catch return;
        rpc.send(arena, m);
    }

    pub fn respondError(rpc: *Rpc, arena: Allocator, id: json.Value, code: i64, message: []const u8) void {
        var err = json.empty_object;
        json.put(arena, &err, "code", .{ .int = code }) catch return;
        json.put(arena, &err, "message", .{ .string = message }) catch return;
        var m = json.empty_object;
        json.put(arena, &m, "id", id) catch return;
        json.put(arena, &m, "error", err) catch return;
        rpc.send(arena, m);
    }

    pub fn close(rpc: *Rpc) void {
        // What follows the requests made goes out before the connection is left.
        if (rpc.open()) rpc.sendFollowers();
        if (rpc.closing.swap(true, .seq_cst)) return;
        if (!rpc.ended.load(.seq_cst)) rpc.enqueue(.close, "");
    }

    fn send(rpc: *Rpc, arena: Allocator, message: json.Value) void {
        if (!rpc.open()) return;
        const text = json.stringifyAlloc(arena, message) catch return;
        rpc.enqueue(.text, text);
    }

    /// A message that cannot be queued (out of memory) is dropped.
    fn enqueue(rpc: *Rpc, opcode: ws.Opcode, data: []const u8) void {
        rpc.out_mutex.lockUncancelable(rpc.io);
        defer rpc.out_mutex.unlock(rpc.io);
        if (rpc.out_done) return;
        const copy = rpc.gpa.dupe(u8, data) catch return;
        rpc.out.append(rpc.gpa, .{ .opcode = opcode, .data = copy }) catch {
            rpc.gpa.free(copy);
            return;
        };
        rpc.out_cond.signal(rpc.io);
    }

    fn finishOut(rpc: *Rpc) void {
        rpc.out_mutex.lockUncancelable(rpc.io);
        defer rpc.out_mutex.unlock(rpc.io);
        rpc.out_done = true;
        rpc.out_cond.signal(rpc.io);
    }

    fn writeTask(rpc: *Rpc) Io.Cancelable!void {
        defer rpc.unref();
        while (true) {
            const next: Out = next: {
                try rpc.out_mutex.lock(rpc.io);
                defer rpc.out_mutex.unlock(rpc.io);
                while (rpc.out.items.len == 0) {
                    if (rpc.out_done) return;
                    try rpc.out_cond.wait(rpc.io, &rpc.out_mutex);
                }
                break :next rpc.out.orderedRemove(0);
            };
            defer rpc.gpa.free(next.data);
            rpc.conn.send(next.opcode, next.data) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return rpc.finishOut(),
            };
        }
    }

    fn readTask(rpc: *Rpc) Io.Cancelable!void {
        defer rpc.unref();
        rpc.readLoop() catch |e| {
            // Canceled: the daemon is ending, and nothing is told (the Rust tasks are just dropped).
            rpc.onClose(false);
            return e;
        };
        rpc.onClose(true);
    }

    fn readLoop(rpc: *Rpc) Io.Cancelable!void {
        while (true) {
            var arena: std.heap.ArenaAllocator = .init(rpc.gpa);
            var taken = false;
            defer if (!taken) arena.deinit();
            const m = rpc.conn.read(arena.allocator()) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            const got = m orelse continue;
            switch (got) {
                .text => |text| taken = rpc.onMessage(&arena, text),
                .binary => {},
                .close => {
                    // The answer to the app-server's closing; after our own, there is none to give.
                    if (!rpc.closing.load(.seq_cst)) rpc.enqueue(.close, "");
                    return;
                },
            }
        }
    }

    /// True: `arena` was handed to a waiter.
    fn onMessage(rpc: *Rpc, arena: *std.heap.ArenaAllocator, text: []const u8) bool {
        const a = arena.allocator();
        const parsed = json.parse(a, text) catch return false;
        if (parsed != .object) return false;
        const m = parsed.object;
        const params: json.Value = if (m.get("params")) |p| (if (p == .object) p else json.empty_object) else json.empty_object;
        if (json.Value.asString(m.get("method"))) |method| {
            const incoming: Incoming = if (m.get("id")) |id|
                .{ .request = .{ .id = id, .method = method, .params = params } }
            else
                .{ .notification = .{ .method = method, .params = params } };
            rpc.handler.call(rpc.handler.ctx, rpc, incoming);
            return false;
        }
        const id = json.Value.asU64(m.get("id")) orelse return false;
        rpc.mutex.lockUncancelable(rpc.io);
        defer rpc.mutex.unlock(rpc.io);
        const kv = rpc.waiting.fetchRemove(id) orelse return false;
        const w = kv.value;
        const answer: Answer = if (m.get("error")) |e| blk: {
            if (!truthy(e)) break :blk .{ .ok = m.get("result") orelse .null };
            break :blk .{ .err = .{ .failed = .{
                .message = json.Value.asString(e.get("message")) orelse "Codex がエラーを返しました。",
                .code = json.Value.asInt(e.get("code")),
                .data = e.get("data"),
            } } };
        } else .{ .ok = m.get("result") orelse .null };
        w.arena.deinit();
        w.arena = arena.*;
        w.answer = answer;
        w.done.set(rpc.io);
        return true;
    }

    fn onClose(rpc: *Rpc, tell: bool) void {
        if (rpc.ended.swap(true, .seq_cst)) return;
        {
            rpc.mutex.lockUncancelable(rpc.io);
            defer rpc.mutex.unlock(rpc.io);
            var it = rpc.waiting.valueIterator();
            while (it.next()) |w| w.*.done.set(rpc.io);
            rpc.waiting.clearRetainingCapacity();
        }
        rpc.finishOut();
        if (tell) rpc.handler.call(rpc.handler.ctx, rpc, .closed);
    }
};

/// Whether JavaScript takes a value as true.
fn truthy(v: json.Value) bool {
    return switch (v) {
        .null => false,
        .bool => |b| b,
        .int => |i| i != 0,
        .uint => |u| u != 0,
        .float => |f| f != 0 and !std.math.isNan(f),
        .string => |s| s.len != 0,
        .array, .object => true,
    };
}

test {
    _ = @import("rpc_test.zig");
}
