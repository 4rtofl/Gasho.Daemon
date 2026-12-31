// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Passes Claude Code's hooks on to the Gasho server (hook_relay.rs). A Stop first asks the plugins' daemon parts what
//! to say of it (onSessionStop, plugin API 1.15); the hooks of that session that come meanwhile wait behind it, so that
//! the Gasho server hears them in the order they happened.
//!
//!     var relay: HookRelay = .init(gpa, io, .{ .ctx = d, .send = send, .asks = asks, .ask = ask });
//!     defer relay.deinit();
//!     relay.pass(ev);   // ev is copied when it has to wait

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const protocol = @import("../proto/protocol.zig");
const HookEvent = protocol.HookEvent;
const PluginStopNotification = protocol.PluginStopNotification;

pub const Calls = struct {
    ctx: *anyopaque,
    /// Sends the event to the Gasho server; it serializes or copies it before it returns.
    send: *const fn (ctx: *anyopaque, io: Io, ev: HookEvent) void,
    /// Whether any daemon part may have something to say.
    asks: *const fn (ctx: *anyopaque) bool,
    /// What the daemon parts say of the session that stopped, in `arena`; they are given a limited time. A part that
    /// fails says nothing. One that is canceled gives the cancel back (io.recancel).
    ask: *const fn (ctx: *anyopaque, io: Io, arena: Allocator, session_id: []const u8) ?PluginStopNotification,
};

/// A hook held back, all of it in its arena.
const Item = struct {
    arena: std.heap.ArenaAllocator,
    ev: HookEvent,
    asking: bool,
};

const Chain = struct { items: std.ArrayList(*Item) = .empty };

pub const HookRelay = struct {
    gpa: Allocator,
    io: Io,
    calls: Calls,
    mutex: Io.Mutex = .init,
    /// By session: the hooks being held back, until the last of them is sent.
    held: std.array_hash_map.String(*Chain) = .empty,
    workers: Io.Group = .init,

    pub fn init(gpa: Allocator, io: Io, calls: Calls) HookRelay {
        return .{ .gpa = gpa, .io = io, .calls = calls };
    }

    /// Drops what is still held.
    pub fn deinit(r: *HookRelay) void {
        r.workers.cancel(r.io);
        for (r.held.keys(), r.held.values()) |key, chain| r.free(key, chain);
        r.held.deinit(r.gpa);
    }

    /// Whether no hook is being held back.
    pub fn idle(r: *HookRelay) bool {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        return r.held.count() == 0;
    }

    pub fn pass(r: *HookRelay, ev: HookEvent) void {
        const io = r.io;
        r.mutex.lockUncancelable(io);
        const before = r.held.get(ev.session_id);
        const asking = std.mem.eql(u8, ev.event, "Stop") and r.calls.asks(r.calls.ctx);
        if (before == null and !asking) {
            r.mutex.unlock(io);
            return r.calls.send(r.calls.ctx, io, ev);
        }
        const started = r.hold(ev, asking, before) catch {
            // Out of memory: in the wrong order rather than lost.
            r.mutex.unlock(io);
            return r.calls.send(r.calls.ctx, io, ev);
        };
        r.mutex.unlock(io);
        if (started) |key| {
            r.workers.concurrent(io, work, .{ r, key }) catch work(r, key) catch {};
        }
    }

    /// Puts `ev` behind the held ones of its session (under the mutex): the session's id when its chain is new.
    fn hold(r: *HookRelay, ev: HookEvent, asking: bool, before: ?*Chain) Allocator.Error!?[]const u8 {
        const gpa = r.gpa;
        const item = try gpa.create(Item);
        errdefer gpa.destroy(item);
        item.* = .{ .arena = .init(gpa), .ev = undefined, .asking = asking };
        errdefer item.arena.deinit();
        item.ev = try copy(item.arena.allocator(), ev);
        if (before) |chain| {
            try chain.items.append(gpa, item);
            return null;
        }
        const chain = try gpa.create(Chain);
        errdefer gpa.destroy(chain);
        chain.* = .{};
        errdefer chain.items.deinit(gpa);
        try chain.items.append(gpa, item);
        const key = try gpa.dupe(u8, ev.session_id);
        errdefer gpa.free(key);
        try r.held.put(gpa, key, chain);
        return key;
    }

    fn work(r: *HookRelay, session: []const u8) Io.Cancelable!void {
        const io = r.io;
        while (true) {
            r.mutex.lockUncancelable(io);
            const chain = r.held.get(session).?;
            if (chain.items.items.len == 0) {
                const entry = r.held.fetchSwapRemove(session).?;
                r.mutex.unlock(io);
                return r.free(entry.key, entry.value);
            }
            const item = chain.items.orderedRemove(0);
            r.mutex.unlock(io);
            defer r.freeItem(item);
            var ev = item.ev;
            // A plugin that says nothing leaves the Stop as it is: Gasho's own notification goes out.
            if (item.asking) {
                if (r.calls.ask(r.calls.ctx, io, item.arena.allocator(), ev.session_id)) |n| ev.notification = n;
                try io.checkCancel();
            }
            r.calls.send(r.calls.ctx, io, ev);
        }
    }

    fn freeItem(r: *HookRelay, item: *Item) void {
        item.arena.deinit();
        r.gpa.destroy(item);
    }

    fn free(r: *HookRelay, key: []const u8, chain: *Chain) void {
        for (chain.items.items) |item| r.freeItem(item);
        chain.items.deinit(r.gpa);
        r.gpa.destroy(chain);
        r.gpa.free(key);
    }
};

fn copyText(arena: Allocator, s: ?[]const u8) Allocator.Error!?[]const u8 {
    return if (s) |x| try arena.dupe(u8, x) else null;
}

fn copy(arena: Allocator, ev: HookEvent) Allocator.Error!HookEvent {
    return .{
        .at = ev.at,
        .automatic = ev.automatic,
        .cwd = try copyText(arena, ev.cwd),
        .event = try arena.dupe(u8, ev.event),
        .notification = if (ev.notification) |n| .{
            .body = try copyText(arena, n.body),
            .plugin = try arena.dupe(u8, n.plugin),
            .title = try arena.dupe(u8, n.title),
        } else null,
        .notification_type = try copyText(arena, ev.notification_type),
        .session_id = try arena.dupe(u8, ev.session_id),
        .summary = try copyText(arena, ev.summary),
        .tool_name = try copyText(arena, ev.tool_name),
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

const Sent = struct { session: []const u8, event: []const u8, title: ?[]const u8 };

const Fake = struct {
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator = .init(testing.allocator),
    sent: std.ArrayList(Sent) = .empty,
    /// Whether session "a" has something said of it.
    says: bool,

    fn send(ctx: *anyopaque, io: Io, ev: HookEvent) void {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        f.mutex.lockUncancelable(io);
        defer f.mutex.unlock(io);
        const a = f.arena.allocator();
        f.sent.append(a, .{
            .session = a.dupe(u8, ev.session_id) catch unreachable,
            .event = a.dupe(u8, ev.event) catch unreachable,
            .title = if (ev.notification) |n| a.dupe(u8, n.title) catch unreachable else null,
        }) catch unreachable;
    }

    fn asks(_: *anyopaque) bool {
        return true;
    }

    fn ask(ctx: *anyopaque, io: Io, _: Allocator, id: []const u8) ?PluginStopNotification {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        io.sleep(.fromMilliseconds(100), .awake) catch {
            io.recancel();
            return null;
        };
        if (!f.says or !std.mem.eql(u8, id, "a")) return null;
        return .{ .plugin = "p", .title = "done" };
    }

    fn calls(f: *Fake) Calls {
        return .{ .ctx = f, .send = send, .asks = asks, .ask = ask };
    }

    fn count(f: *Fake, io: Io) usize {
        f.mutex.lockUncancelable(io);
        defer f.mutex.unlock(io);
        return f.sent.items.len;
    }

    fn deinit(f: *Fake) void {
        f.arena.deinit();
    }
};

fn hookOf(event: []const u8, session: []const u8) HookEvent {
    return .{ .at = 0, .event = event, .session_id = session };
}

fn waitFor(io: Io, fake: *Fake, relay: *HookRelay, n: usize) !void {
    var tries: usize = 0;
    while (fake.count(io) < n or !relay.idle()) : (tries += 1) {
        try testing.expect(tries < 500);
        try io.sleep(.fromMilliseconds(10), .awake);
    }
}

fn expectSent(s: Sent, session: []const u8, event: []const u8, title: ?[]const u8) !void {
    try testing.expectEqualStrings(session, s.session);
    try testing.expectEqualStrings(event, s.event);
    if (title) |t| try testing.expectEqualStrings(t, s.title.?) else try testing.expect(s.title == null);
}

test "the hooks after a Stop wait for what the plugins say" {
    const io = testing.io;
    var fake: Fake = .{ .says = true };
    defer fake.deinit();
    var relay: HookRelay = .init(testing.allocator, io, fake.calls());
    defer relay.deinit();
    relay.pass(hookOf("Stop", "a"));
    relay.pass(hookOf("UserPromptSubmit", "a"));
    // Another session's hooks do not wait.
    relay.pass(hookOf("UserPromptSubmit", "b"));
    relay.pass(hookOf("Stop", "b"));
    try waitFor(io, &fake, &relay, 4);
    const got = fake.sent.items;
    // Another session's prompt went first; the Stops waited for the plugins, each session's hooks in their order.
    try expectSent(got[0], "b", "UserPromptSubmit", null);
    var a: [2]Sent = undefined;
    var b: [2]Sent = undefined;
    var na: usize = 0;
    var nb: usize = 0;
    for (got) |s| {
        if (std.mem.eql(u8, s.session, "a")) {
            a[na] = s;
            na += 1;
        } else {
            b[nb] = s;
            nb += 1;
        }
    }
    try expectSent(a[0], "a", "Stop", "done");
    try expectSent(a[1], "a", "UserPromptSubmit", null);
    try expectSent(b[0], "b", "UserPromptSubmit", null);
    try expectSent(b[1], "b", "Stop", null);
}

// hook-relay.test.ts:43.
test "a Stop goes without a notification when the plugins say nothing or fail" {
    const io = testing.io;
    var fake: Fake = .{ .says = false };
    defer fake.deinit();
    var relay: HookRelay = .init(testing.allocator, io, fake.calls());
    defer relay.deinit();
    relay.pass(hookOf("Stop", "s1"));
    try waitFor(io, &fake, &relay, 1);
    try expectSent(fake.sent.items[0], "s1", "Stop", null);
}
