// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A stand-in for Codex's app-server, a WebSocket server on a Unix socket (codex_rpc/tests.rs's FakeAppServer), for
//! the tests of rpc.zig and of the Codex sessions. It answers what gasho-daemon asks, and says what the test tells it
//! to. The JSON a test gives is written as text.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");

const Value = json.Value;

pub const THREAD = "thread-1";

/// What a request is answered with: a result, or an error's message.
pub const Reply = union(enum) { ok: Value, err: []const u8 };

/// Answers a request the test chose to answer itself. What it returns is in `arena`.
pub const Answer = struct {
    ctx: ?*anyopaque = null,
    call: *const fn (ctx: ?*anyopaque, arena: Allocator, params: Value, fake: *FakeAppServer) Reply,
};

const Call = struct { method: []const u8, params: Value };

const Client = struct {
    stream: Io.net.Stream,
    write_lock: Io.Mutex = .init,
    reader: Io.net.Stream.Reader = undefined,
    writer: Io.net.Stream.Writer = undefined,
    read_buffer: [16 * 1024]u8 = undefined,
    write_buffer: [16 * 1024]u8 = undefined,
};

pub const FakeAppServer = struct {
    gpa: Allocator,
    io: Io,
    /// The socket it listens on.
    socket: []const u8,
    server: Io.net.Server,
    group: Io.Group = .init,
    /// Guards everything below, the arena included.
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator,
    calls: std.ArrayList(Call) = .empty,
    answered: std.ArrayList(Value) = .empty,
    /// The connections that are open.
    live: std.ArrayList(*Client) = .empty,
    /// Every connection there was, freed by `stop`.
    all: std.ArrayList(*Client) = .empty,
    handlers: std.array_hash_map.String(Answer) = .empty,
    status: Value,

    pub fn start(gpa: Allocator, io: Io, socket: []const u8) !*FakeAppServer {
        const f = try gpa.create(FakeAppServer);
        errdefer gpa.destroy(f);
        const path = try gpa.dupe(u8, socket);
        errdefer gpa.free(path);
        const address = try Io.net.UnixAddress.init(path);
        var server = try address.listen(io, .{});
        errdefer server.deinit(io);
        f.* = .{ .gpa = gpa, .io = io, .socket = path, .server = server, .arena = .init(gpa), .status = .null };
        f.setStatus("{\"type\":\"idle\"}");
        try f.group.concurrent(io, acceptTask, .{f});
        return f;
    }

    /// Ends every connection and frees it.
    pub fn stop(f: *FakeAppServer) void {
        const io = f.io;
        const gpa = f.gpa;
        f.dropClients();
        f.group.cancel(io);
        f.server.deinit(io);
        for (f.all.items) |c| {
            c.stream.close(io);
            gpa.destroy(c);
        }
        f.all.deinit(gpa);
        f.live.deinit(gpa);
        f.arena.deinit();
        gpa.free(f.socket);
        gpa.destroy(f);
    }

    fn lock(f: *FakeAppServer) void {
        f.mutex.lockUncancelable(f.io);
    }

    fn unlock(f: *FakeAppServer) void {
        f.mutex.unlock(f.io);
    }

    fn parseKept(f: *FakeAppServer, text: []const u8) Value {
        const a = f.arena.allocator();
        const copy = a.dupe(u8, text) catch @panic("oom");
        return json.parse(a, copy) catch @panic("the test gave JSON that does not parse");
    }

    // ---- what the test asks ---------------------------------------------------------------------------------------

    /// The params of each call of `method`, in order. The slice is in `arena`; the values live until `stop`.
    pub fn called(f: *FakeAppServer, arena: Allocator, method: []const u8) []const Value {
        f.lock();
        defer f.unlock();
        var out: std.ArrayList(Value) = .empty;
        for (f.calls.items) |c| {
            if (std.mem.eql(u8, c.method, method)) out.append(arena, c.params) catch @panic("oom");
        }
        return out.items;
    }

    pub fn count(f: *FakeAppServer, method: []const u8) usize {
        f.lock();
        defer f.unlock();
        var n: usize = 0;
        for (f.calls.items) |c| {
            if (std.mem.eql(u8, c.method, method)) n += 1;
        }
        return n;
    }

    /// Which of `methods` were called, in the order they were. In `arena`.
    pub fn order(f: *FakeAppServer, arena: Allocator, methods: []const []const u8) []const []const u8 {
        f.lock();
        defer f.unlock();
        var out: std.ArrayList([]const u8) = .empty;
        for (f.calls.items) |c| {
            for (methods) |m| {
                if (std.mem.eql(u8, c.method, m)) {
                    out.append(arena, c.method) catch @panic("oom");
                    break;
                }
            }
        }
        return out.items;
    }

    /// What was answered to its requests. In `arena`.
    pub fn answers(f: *FakeAppServer, arena: Allocator) []const Value {
        f.lock();
        defer f.unlock();
        return arena.dupe(Value, f.answered.items) catch @panic("oom");
    }

    pub fn clients(f: *FakeAppServer) usize {
        f.lock();
        defer f.unlock();
        return f.live.items.len;
    }

    // ---- what the test tells it to ----------------------------------------------------------------------------------

    pub fn handle(f: *FakeAppServer, method: []const u8, answer: Answer) void {
        f.lock();
        defer f.unlock();
        const a = f.arena.allocator();
        f.handlers.put(a, a.dupe(u8, method) catch @panic("oom"), answer) catch @panic("oom");
    }

    pub fn setStatus(f: *FakeAppServer, status: []const u8) void {
        f.lock();
        defer f.unlock();
        f.status = f.parseKept(status);
    }

    /// A notification about the thread (another thread's when `params` says so).
    pub fn notify(f: *FakeAppServer, method: []const u8, params: []const u8) void {
        f.say(null, method, params, true);
    }

    /// A notification about the account, which names no thread.
    pub fn notifyAccount(f: *FakeAppServer, method: []const u8, params: []const u8) void {
        f.say(null, method, params, false);
    }

    /// A request about the thread.
    pub fn ask(f: *FakeAppServer, id: Value, method: []const u8, params: []const u8) void {
        f.say(id, method, params, true);
    }

    fn say(f: *FakeAppServer, id: ?Value, method: []const u8, params: []const u8, of_thread: bool) void {
        var arena_state: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena_state.deinit();
        const a = arena_state.allocator();
        const given = json.parse(a, params) catch @panic("the test gave JSON that does not parse");
        var out = json.empty_object;
        if (of_thread) {
            put(a, &out, "threadId", .{ .string = THREAD });
            for (given.object.keys(), given.object.values()) |k, v| put(a, &out, k, v);
        } else out = given;
        var m = json.empty_object;
        if (id) |x| put(a, &m, "id", x);
        put(a, &m, "method", .{ .string = method });
        put(a, &m, "params", out);
        f.broadcast(a, m);
    }

    fn broadcast(f: *FakeAppServer, arena: Allocator, m: Value) void {
        const text = json.stringifyAlloc(arena, m) catch @panic("oom");
        const list = list: {
            f.lock();
            defer f.unlock();
            break :list arena.dupe(*Client, f.live.items) catch @panic("oom");
        };
        for (list) |c| f.write(c, 0x1, text);
    }

    /// Ends every connection at once, without a closing handshake (`terminate` of ws).
    pub fn dropClients(f: *FakeAppServer) void {
        f.lock();
        defer f.unlock();
        for (f.live.items) |c| c.stream.shutdown(f.io, .both) catch {};
        f.live.clearRetainingCapacity();
    }

    // ---- the server -------------------------------------------------------------------------------------------------

    fn put(a: Allocator, o: *Value, key: []const u8, v: Value) void {
        json.put(a, o, key, v) catch @panic("oom");
    }

    fn acceptTask(f: *FakeAppServer) Io.Cancelable!void {
        while (true) {
            const stream = f.server.accept(f.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            const c = f.gpa.create(Client) catch @panic("oom");
            c.* = .{ .stream = stream };
            c.reader = stream.reader(f.io, &c.read_buffer);
            c.writer = stream.writer(f.io, &c.write_buffer);
            {
                f.lock();
                defer f.unlock();
                f.all.append(f.gpa, c) catch @panic("oom");
            }
            f.group.concurrent(f.io, serve, .{ f, c }) catch return;
        }
    }

    fn serve(f: *FakeAppServer, c: *Client) Io.Cancelable!void {
        var http: std.http.Server = .init(&c.reader.interface, &c.writer.interface);
        var request = http.receiveHead() catch return;
        const key = switch (request.upgradeRequested()) {
            .websocket => |k| k orelse return,
            else => return,
        };
        var socket = request.respondWebSocket(.{ .key = key }) catch return;
        socket.flush() catch return;
        {
            f.lock();
            defer f.unlock();
            f.live.append(f.gpa, c) catch @panic("oom");
        }
        f.readFrames(c);
        f.lock();
        defer f.unlock();
        for (f.live.items, 0..) |x, i| {
            if (x == c) {
                _ = f.live.orderedRemove(i);
                break;
            }
        }
    }

    /// Reads the client's frames until the connection ends (std's server reads only small messages).
    fn readFrames(f: *FakeAppServer, c: *Client) void {
        const r = &c.reader.interface;
        while (true) {
            var arena_state: std.heap.ArenaAllocator = .init(f.gpa);
            defer arena_state.deinit();
            const a = arena_state.allocator();
            const head = (r.takeArray(2) catch return).*;
            const opcode = head[0] & 0x0f;
            const len: u64 = switch (head[1] & 0x7f) {
                126 => r.takeInt(u16, .big) catch return,
                127 => r.takeInt(u64, .big) catch return,
                else => |n| n,
            };
            const mask = (r.takeArray(4) catch return).*;
            const payload = a.alloc(u8, @intCast(len)) catch @panic("oom");
            r.readSliceAll(payload) catch return;
            for (payload, 0..) |*b, i| b.* ^= mask[i & 3];
            switch (opcode) {
                0x1 => f.onMessage(a, c, payload),
                0x8 => {
                    f.write(c, 0x8, payload);
                    c.stream.shutdown(f.io, .both) catch {};
                    return;
                },
                0x9 => f.write(c, 0xa, payload),
                else => {},
            }
        }
    }

    /// One frame, as a server's are: not masked. What cannot be written is dropped.
    fn write(f: *FakeAppServer, c: *Client, opcode: u8, payload: []const u8) void {
        const old = f.io.swapCancelProtection(.blocked);
        defer _ = f.io.swapCancelProtection(old);
        c.write_lock.lockUncancelable(f.io);
        defer c.write_lock.unlock(f.io);
        var header: [10]u8 = undefined;
        var n: usize = 2;
        header[0] = 0x80 | opcode;
        if (payload.len < 126) {
            header[1] = @intCast(payload.len);
        } else if (payload.len <= 0xffff) {
            header[1] = 126;
            std.mem.writeInt(u16, header[2..4], @intCast(payload.len), .big);
            n = 4;
        } else {
            header[1] = 127;
            std.mem.writeInt(u64, header[2..10], payload.len, .big);
            n = 10;
        }
        const w = &c.writer.interface;
        w.writeAll(header[0..n]) catch return;
        w.writeAll(payload) catch return;
        w.flush() catch return;
    }

    fn onMessage(f: *FakeAppServer, arena: Allocator, c: *Client, text: []const u8) void {
        const parsed = json.parse(arena, text) catch @panic("the daemon sent what is not JSON");
        const method = Value.asString(parsed.get("method")) orelse {
            f.lock();
            defer f.unlock();
            f.answered.append(f.arena.allocator(), f.parseKept(text)) catch @panic("oom");
            return;
        };
        var params: Value = undefined;
        var kept_method: []const u8 = undefined;
        var handler: ?Answer = null;
        const id = parsed.get("id");
        {
            f.lock();
            defer f.unlock();
            const kept = f.parseKept(text);
            kept_method = Value.asString(kept.get("method")).?;
            params = kept.get("params") orelse json.empty_object;
            // A notification is kept with the calls, unanswered.
            f.calls.append(f.arena.allocator(), .{ .method = kept_method, .params = params }) catch @panic("oom");
            handler = f.handlers.get(method);
        }
        const request_id = id orelse return;
        const reply: Reply = if (handler) |h|
            h.call(h.ctx, arena, params, f)
        else
            .{ .ok = f.defaultAnswer(arena, method, params) };
        var m = json.empty_object;
        put(arena, &m, "id", request_id);
        switch (reply) {
            .ok => |result| put(arena, &m, "result", result),
            .err => |message| {
                var err = json.empty_object;
                put(arena, &err, "code", .{ .int = -32600 });
                put(arena, &err, "message", .{ .string = message });
                put(arena, &m, "error", err);
            },
        }
        f.write(c, 0x1, json.stringifyAlloc(arena, m) catch @panic("oom"));
    }

    /// The answer it gives on its own.
    pub fn defaultAnswer(f: *FakeAppServer, arena: Allocator, method: []const u8, params: Value) Value {
        const status = status: {
            f.lock();
            defer f.unlock();
            break :status f.status;
        };
        var thread = json.empty_object;
        put(arena, &thread, "id", params.get("threadId") orelse .{ .string = THREAD });
        put(arena, &thread, "cwd", params.get("cwd") orelse .{ .string = "/work" });
        put(arena, &thread, "status", status);
        put(arena, &thread, "name", .null);
        put(arena, &thread, "createdAt", .{ .int = 100 });
        put(arena, &thread, "updatedAt", .{ .int = 200 });
        var out = json.empty_object;
        if (eq(method, "thread/start") or eq(method, "thread/resume")) {
            put(arena, &out, "thread", thread);
            put(arena, &out, "model", .{ .string = "gpt-test" });
        } else if (eq(method, "thread/fork")) {
            // As Codex 0.162.0 answers: a new thread, with no name, that names the one it copies.
            const id = std.fmt.allocPrint(arena, "fork-{d}", .{f.count("thread/fork")}) catch @panic("oom");
            put(arena, &thread, "id", .{ .string = id });
            put(arena, &thread, "forkedFromId", params.get("threadId") orelse .null);
            put(arena, &out, "thread", thread);
            put(arena, &out, "model", .{ .string = "gpt-test" });
        } else if (eq(method, "thread/list") or eq(method, "thread/turns/list") or eq(method, "thread/items/list")) {
            put(arena, &out, "data", .{ .array = .empty });
            put(arena, &out, "nextCursor", .null);
        } else if (eq(method, "turn/start")) {
            var turn = json.empty_object;
            const id = std.fmt.allocPrint(arena, "turn-{d}", .{f.count("turn/start")}) catch @panic("oom");
            put(arena, &turn, "id", .{ .string = id });
            put(arena, &turn, "status", .{ .string = "inProgress" });
            put(arena, &out, "turn", turn);
        }
        return out;
    }

    fn eq(a: []const u8, b: []const u8) bool {
        return std.mem.eql(u8, a, b);
    }
};

/// Waits until `ok(ctx)`, failing after `ms`.
pub fn until(io: Io, what: []const u8, ms: u64, ctx: anytype, ok: fn (@TypeOf(ctx)) bool) !void {
    var waited: u64 = 0;
    while (!ok(ctx)) {
        if (waited >= ms) {
            std.debug.print("timed out waiting: {s}\n", .{what});
            return error.TestTimeout;
        }
        try io.sleep(.fromMilliseconds(5), .awake);
        waited += 5;
    }
}
