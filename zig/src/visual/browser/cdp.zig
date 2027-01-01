// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The DevTools Protocol over --remote-debugging-pipe (browser/cdp.rs): JSON messages, each ended by a NUL, on two
//! pipes that only Chromium and gasho-daemon hold (file descriptors 3 and 4 of Chromium, the ends of one socket). No
//! port is opened. Only what the browser needs is spoken; the messages are read and written as JSON values.
//!
//! Chromium ends by itself once the pipes close, so none outlives a gasho-daemon that was killed.
//!
//! A Cdp is counted (`retain`, `release`): the tasks that ask it keep it. `close` ends the connection; the last
//! `release` frees it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Why = @import("../../base/why.zig").Why;
const Mailbox = @import("mailbox.zig").Mailbox;

/// How long an answer may take. A page that shows a dialog, or computes without end, answers nothing.
pub const call_wait: Io.Duration = .fromSeconds(10);

pub const ended_text = "Chromium との接続が切れました。";

/// What Chromium tells without being asked; `session` is the target it is about.
pub const Event = struct {
    arena: std.heap.ArenaAllocator,
    session: ?[]const u8,
    method: []const u8,
    params: json.Value,

    pub fn deinit(e: *Event) void {
        const gpa = e.arena.child_allocator;
        e.arena.deinit();
        gpa.destroy(e);
    }
};

/// Where the events go. `event` owns what it is given; `ended` comes after the last one, when the connection ended.
pub const Sink = struct {
    ctx: *anyopaque,
    tag: u64,
    event: *const fn (ctx: *anyopaque, tag: u64, e: *Event) void,
    ended: *const fn (ctx: *anyopaque, tag: u64) void,
};

const Waiter = struct {
    done: Io.Event = .unset,
    /// The answer as it came (gpa); null when the connection ended.
    text: ?[]u8 = null,
};

pub const Error = error{ Failed, OutOfMemory, Canceled };

pub const Cdp = struct {
    gpa: Allocator,
    io: Io,
    fd: std.c.fd_t,
    refs: std.atomic.Value(usize) = .init(1),
    mutex: Io.Mutex = .init,
    out: Mailbox([]u8) = .{},
    waiting: std.array_hash_map.Auto(u64, *Waiter) = .empty,
    next_id: u64 = 1,
    closed: bool = false,
    /// Guards `sink`, `held` and `over`; held while the sink is called, so that the events keep their order.
    events_mutex: Io.Mutex = .init,
    sink: ?Sink = null,
    /// The events that came before there was a sink.
    held: std.ArrayList(*Event) = .empty,
    over: bool = false,

    /// Speaks over the socket `fd`, which it takes; its tasks run in `group`.
    pub fn open(gpa: Allocator, io: Io, group: *Io.Group, fd: std.c.fd_t) error{ OutOfMemory, ConcurrencyUnavailable }!*Cdp {
        const c = gpa.create(Cdp) catch |e| {
            _ = std.c.close(fd);
            return e;
        };
        c.* = .{ .gpa = gpa, .io = io, .fd = fd };
        errdefer {
            c.close();
            c.release();
        }
        c.retain();
        group.concurrent(io, writeLoop, .{c}) catch |e| {
            c.release();
            return e;
        };
        c.retain();
        group.concurrent(io, readLoop, .{c}) catch |e| {
            c.release();
            return e;
        };
        return c;
    }

    pub fn retain(c: *Cdp) void {
        _ = c.refs.fetchAdd(1, .seq_cst);
    }

    pub fn release(c: *Cdp) void {
        if (c.refs.fetchSub(1, .seq_cst) != 1) return;
        const gpa = c.gpa;
        _ = std.c.close(c.fd);
        while (c.out.tryGet(c.io)) |m| gpa.free(m);
        c.out.deinit(gpa);
        for (c.held.items) |e| e.deinit();
        c.held.deinit(gpa);
        c.waiting.deinit(gpa);
        gpa.destroy(c);
    }

    /// Has the events go to `sink`, those held first.
    pub fn attach(c: *Cdp, sink: Sink) void {
        c.events_mutex.lockUncancelable(c.io);
        defer c.events_mutex.unlock(c.io);
        for (c.held.items) |e| sink.event(sink.ctx, sink.tag, e);
        c.held.clearRetainingCapacity();
        if (c.over) sink.ended(sink.ctx, sink.tag);
        c.sink = sink;
    }

    /// No event is told any more.
    pub fn detach(c: *Cdp) void {
        c.events_mutex.lockUncancelable(c.io);
        defer c.events_mutex.unlock(c.io);
        c.sink = null;
    }

    fn writeLoop(c: *Cdp) Io.Cancelable!void {
        defer c.release();
        while (try c.out.get(c.io, null)) |m| {
            defer c.gpa.free(m);
            var rest: []const u8 = m;
            while (rest.len > 0) {
                const n = std.c.send(c.fd, rest.ptr, rest.len, std.c.MSG.NOSIGNAL);
                if (n < 0 and std.c.errno(n) == .INTR) continue;
                if (n <= 0) return;
                rest = rest[@intCast(n)..];
            }
        }
    }

    fn readLoop(c: *Cdp) Io.Cancelable!void {
        defer c.release();
        var buf: std.ArrayList(u8) = .empty;
        defer buf.deinit(c.gpa);
        var chunk: [64 * 1024]u8 = undefined;
        while (true) {
            const n = std.c.read(c.fd, &chunk, chunk.len);
            if (n < 0 and std.c.errno(n) == .INTR) continue;
            if (n <= 0) break;
            var rest: []const u8 = chunk[0..@intCast(n)];
            while (std.mem.findScalar(u8, rest, 0)) |end| {
                buf.appendSlice(c.gpa, rest[0..end]) catch break;
                rest = rest[end + 1 ..];
                c.onMessage(buf.items) catch {};
                buf.clearRetainingCapacity();
            }
            buf.appendSlice(c.gpa, rest) catch break;
        }
        c.close();
        c.events_mutex.lockUncancelable(c.io);
        defer c.events_mutex.unlock(c.io);
        c.over = true;
        if (c.sink) |s| s.ended(s.ctx, s.tag);
    }

    /// An answer goes to who asked; an event goes to the sink. A message that is no JSON is passed over.
    fn onMessage(c: *Cdp, text: []const u8) !void {
        const e = try c.gpa.create(Event);
        e.arena = .init(c.gpa);
        var taken = false;
        defer if (!taken) e.deinit();
        const a = e.arena.allocator();
        const m = try json.parse(a, try a.dupe(u8, text));
        if (json.Value.asU64(m.get("id"))) |id| {
            c.mutex.lockUncancelable(c.io);
            defer c.mutex.unlock(c.io);
            const w = c.waiting.fetchSwapRemove(id) orelse return;
            w.value.text = c.gpa.dupe(u8, text) catch null;
            w.value.done.set(c.io);
            return;
        }
        e.method = json.Value.asString(m.get("method")) orelse return;
        e.session = json.Value.asString(m.get("sessionId"));
        e.params = m.get("params") orelse .null;
        c.events_mutex.lockUncancelable(c.io);
        defer c.events_mutex.unlock(c.io);
        if (c.sink) |s| {
            taken = true;
            s.event(s.ctx, s.tag, e);
        } else if (!c.over) {
            try c.held.append(c.gpa, e);
            taken = true;
        }
    }

    /// Queues one message; its id, or null when the connection has ended. `waiter` is registered under it first.
    fn send(c: *Cdp, session: ?[]const u8, method: []const u8, params: json.Value, waiter: ?*Waiter) error{OutOfMemory}!?u64 {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        if (c.closed) return null;
        const id = c.next_id;
        c.next_id += 1;
        var m: json.Value = .{ .object = .empty };
        try json.put(a, &m, "id", .{ .int = @intCast(id) });
        try json.put(a, &m, "method", .{ .string = method });
        try json.put(a, &m, "params", params);
        if (session) |s| try json.put(a, &m, "sessionId", .{ .string = s });
        const text = try json.stringifyAlloc(a, m);
        const bytes = try c.gpa.alloc(u8, text.len + 1);
        @memcpy(bytes[0..text.len], text);
        bytes[text.len] = 0;
        if (waiter) |w| c.waiting.put(c.gpa, id, w) catch |e| {
            c.gpa.free(bytes);
            return e;
        };
        if (!c.out.put(c.io, c.gpa, bytes)) {
            c.gpa.free(bytes);
            if (waiter != null) _ = c.waiting.swapRemove(id);
            return null;
        }
        return id;
    }

    /// Asks, and waits `call_wait` at most for the answer (in `arena`). An error names the method, never what was sent
    /// (it may be what a person typed).
    pub fn call(c: *Cdp, arena: Allocator, session: ?[]const u8, method: []const u8, params: json.Value, why: *Why) Error!json.Value {
        return c.callWithin(arena, call_wait, session, method, params, why);
    }

    pub fn callWithin(c: *Cdp, arena: Allocator, wait: Io.Duration, session: ?[]const u8, method: []const u8, params: json.Value, why: *Why) Error!json.Value {
        var w: Waiter = .{};
        const id = try c.send(session, method, params, &w) orelse {
            why.text = ended_text;
            return error.Failed;
        };
        // The waiter is on this stack: it must be out of `waiting` before this returns.
        defer {
            c.mutex.lockUncancelable(c.io);
            _ = c.waiting.swapRemove(id);
            c.mutex.unlock(c.io);
            if (w.text) |t| c.gpa.free(t);
        }
        w.done.waitTimeout(c.io, .{ .duration = .{ .raw = wait, .clock = .awake } }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => {
                // It may have been answered meanwhile.
                c.mutex.lockUncancelable(c.io);
                _ = c.waiting.swapRemove(id);
                c.mutex.unlock(c.io);
                if (!w.done.isSet()) return why.fail(arena, "{s}: ページが応答していません。", .{method});
            },
        };
        const text = w.text orelse {
            why.text = ended_text;
            return error.Failed;
        };
        const m = json.parse(arena, try arena.dupe(u8, text)) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return why.fail(arena, "{s}: DevTools Protocol error", .{method}),
        };
        if (m.get("error")) |err| {
            return why.fail(arena, "{s}: {s}", .{ method, json.Value.asString(err.get("message")) orelse "DevTools Protocol error" });
        }
        return m.get("result") orelse .null;
    }

    /// Asks without waiting for the answer, in the order it is called.
    pub fn tell(c: *Cdp, session: ?[]const u8, method: []const u8, params: json.Value) void {
        _ = c.send(session, method, params, null) catch {};
    }

    /// Ends the connection: Chromium's input closes, and those who wait are told.
    pub fn close(c: *Cdp) void {
        {
            c.mutex.lockUncancelable(c.io);
            defer c.mutex.unlock(c.io);
            if (c.closed) return;
            c.closed = true;
            for (c.waiting.values()) |w| w.done.set(c.io);
            c.waiting.clearRetainingCapacity();
        }
        c.out.close(c.io);
        _ = std.c.shutdown(c.fd, std.c.SHUT.RDWR);
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const task = @import("../../base/task.zig");

const Seen = struct {
    events: Mailbox(?*Event) = .{},

    fn event(ctx: *anyopaque, _: u64, e: *Event) void {
        const s: *Seen = @ptrCast(@alignCast(ctx));
        _ = s.events.put(testing.io, testing.allocator, e);
    }
    fn ended(ctx: *anyopaque, _: u64) void {
        const s: *Seen = @ptrCast(@alignCast(ctx));
        _ = s.events.put(testing.io, testing.allocator, null);
    }
};

fn pair() ![2]std.c.fd_t {
    var fds: [2]std.c.fd_t = undefined;
    if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM | std.c.SOCK.CLOEXEC, 0, &fds) != 0) return error.SystemResources;
    return fds;
}

fn readOne(a: Allocator, fd: std.c.fd_t) !json.Value {
    var buf: std.ArrayList(u8) = .empty;
    while (true) {
        var b: [1]u8 = undefined;
        if (std.c.read(fd, &b, 1) != 1) return error.EndOfStream;
        if (b[0] == 0) return json.parse(a, buf.items);
        try buf.append(a, b[0]);
    }
}

fn asked(c: *Cdp, a: Allocator, session: ?[]const u8, method: []const u8, params: json.Value, out: *[]const u8) void {
    var why: Why = .{};
    const r = c.call(a, session, method, params, &why) catch {
        out.* = a.dupe(u8, why.text) catch "";
        return;
    };
    out.* = json.stringifyAlloc(a, r) catch "";
}

fn chromium(fd: std.c.fd_t) !void {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const al = arena.allocator();
    var x = try readOne(al, fd);
    var y = try readOne(al, fd);
    if (!std.mem.eql(u8, json.Value.asString(x.get("method")).?, "A.a")) std.mem.swap(json.Value, &x, &y);
    try testing.expectEqualStrings("A.a", json.Value.asString(x.get("method")).?);
    try testing.expectEqualStrings("s", json.Value.asString(x.get("sessionId")).?);
    try testing.expect(y.get("sessionId") == null);
    const all = try std.fmt.allocPrint(al, "{{\"id\":{d},\"error\":{{\"message\":\"no\"}}}}\x00{{\"method\":\"Page.x\",\"sessionId\":\"s\",\"params\":{{\"n\":1}}}}\x00{{\"id\":{d},\"result\":{{\"ok\":true}}}}\x00", .{
        json.Value.asInt(y.get("id")).?, json.Value.asInt(x.get("id")).?,
    });
    // Cut in the middle of a message.
    try testing.expectEqual(@as(isize, 30), std.c.send(fd, all.ptr, 30, 0));
    try testing.io.sleep(.fromMilliseconds(10), .awake);
    try testing.expectEqual(@as(isize, @intCast(all.len - 30)), std.c.send(fd, all.ptr + 30, all.len - 30, 0));
}

test "answers reach who asked whatever their order and events come apart" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var group: Io.Group = .init;
    defer group.cancel(io);
    const fds = try pair();
    defer _ = std.c.close(fds[1]);
    const c = try Cdp.open(testing.allocator, io, &group, fds[0]);
    defer c.release();
    defer c.close();
    var seen: Seen = .{};
    defer seen.events.deinit(testing.allocator);
    c.attach(.{ .ctx = &seen, .tag = 0, .event = Seen.event, .ended = Seen.ended });
    var first: []const u8 = "";
    var second: []const u8 = "";
    var one: std.heap.ArenaAllocator = .init(testing.allocator);
    defer one.deinit();
    var two: std.heap.ArenaAllocator = .init(testing.allocator);
    defer two.deinit();
    var x = try io.concurrent(asked, .{ c, one.allocator(), "s", "A.a", json.empty_object, &first });
    var y = try io.concurrent(asked, .{ c, two.allocator(), null, "B.b", try json.from(a, .{ .text = "ひみつ" }), &second });
    try chromium(fds[1]);
    x.await(io);
    y.await(io);
    try testing.expectEqualStrings("{\"ok\":true}", first);
    try testing.expectEqualStrings("B.b: no", second);
    const e = (try seen.events.get(io, null)).?.?;
    defer e.deinit();
    try testing.expectEqualStrings("Page.x", e.method);
    try testing.expectEqualStrings("s", e.session.?);
    try testing.expectEqual(@as(?i64, 1), json.Value.asInt(e.params.get("n")));
    c.detach();
}

test "who waits is told when chromium ends" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    var group: Io.Group = .init;
    defer group.cancel(io);
    const fds = try pair();
    const c = try Cdp.open(testing.allocator, io, &group, fds[0]);
    defer c.release();
    defer c.close();
    var seen: Seen = .{};
    defer seen.events.deinit(testing.allocator);
    c.attach(.{ .ctx = &seen, .tag = 0, .event = Seen.event, .ended = Seen.ended });
    var got: []const u8 = "";
    var x = try io.concurrent(asked, .{ c, arena.allocator(), null, "A.a", json.empty_object, &got });
    try io.sleep(.fromMilliseconds(20), .awake);
    _ = std.c.close(fds[1]);
    x.await(io);
    try testing.expectEqualStrings(ended_text, got);
    try testing.expectEqual(@as(??*Event, @as(?*Event, null)), try seen.events.get(io, null));
    var why: Why = .{};
    try testing.expectError(error.Failed, c.call(arena.allocator(), null, "A.a", json.empty_object, &why));
    try testing.expectEqualStrings(ended_text, why.text);
    c.detach();
}
