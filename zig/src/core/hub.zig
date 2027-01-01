// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The WebSocket connection to the Gasho server, reconnecting with backoff (hub_client.rs, hub-client.ts).
//!
//! Sending, from any task: `d.hub.send(.{ .@"git.graph" = .{ ... } })`. The message is written at once into a queue,
//! so what it points to may go afterwards. While there is no connection, only hook events are kept (`sendGained` also
//! keeps what a conversation gained before the first connection). A `command.result` whose requestId was taken with
//! `ask` goes to the asker, not to the Gasho server.
//!
//! What the connection tells the daemon comes out of `events` (core/daemon.zig takes them one by one).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const ws = @import("../base/ws.zig");
const task = @import("../base/task.zig");
const protocol = @import("../proto/protocol.zig");

/// Close code the Gasho server uses for unknown or revoked registrations.
pub const close_invalid_credentials: u16 = 4001;
const close_abnormal: u16 = 1006;
/// Hook events kept while disconnected, at most; and messages of what conversations gained before the first
/// connection, which are together no larger than one message may be.
pub const max_queued = 500;
/// The most a message may be, as JSON, in bytes: the Gasho server closes the connection for one of more than 16 MB.
pub const max_message = (16 << 20) - (64 << 10);
pub const answer_too_large = "答えが大きすぎます（JSON にして 15MB まで）。";
const open_within: Io.Duration = .fromSeconds(30);
const silent_for: Io.Duration = .fromSeconds(90);

pub const Event = union(enum) {
    /// `welcome` came: what is sent from now on goes out.
    ready,
    /// A message; `deinit` it.
    message: *Incoming,
    /// The Gasho server rejected the registration: no reconnecting. Owned by the gpa.
    rejected: []const u8,
    /// Not the connection's: the daemon is to end with this code (a signal, an update).
    quit: u8,
};

pub const Incoming = struct {
    arena: std.heap.ArenaAllocator,
    msg: protocol.HubToDaemon,

    pub fn deinit(m: *Incoming) void {
        const gpa = m.arena.child_allocator;
        m.arena.deinit();
        gpa.destroy(m);
    }
};

/// Where to look when the Gasho server's URL opens no WebSocket (`/.well-known/gasho-hub`).
pub const Discovery = union(enum) {
    /// The new server URL.
    found: []const u8,
    not_followed: struct { to: []const u8, why: []const u8 },
    no_answer,
};

pub const Follow = struct {
    /// The Gasho server's URL in daemon.json (http(s)://host:port).
    server: []const u8,
    ctx: ?*anyopaque,
    discover: *const fn (ctx: ?*anyopaque, arena: Allocator, io: Io, server: []const u8) Discovery,
    /// The WebSocket URL of a server URL; null when it is none.
    daemonUrl: *const fn (ctx: ?*anyopaque, arena: Allocator, server: []const u8) ?[]const u8,
    /// Told the new server URL once the Gasho server there has welcomed the daemon: daemon.json is rewritten.
    moved: *const fn (ctx: ?*anyopaque, server: []const u8) void,
};

/// A queued message: its JSON, and whether it is a hook event.
const Text = []u8;

const Asked = struct {
    done: Io.Event = .unset,
    /// The JSON of the CommandResult, owned by the hub's gpa.
    result: ?[]u8 = null,
};

/// The answer to a command gasho-daemon sends for itself (a plugin's sessions.launch, say).
pub const Ask = struct {
    hub: *Hub,
    request_id: []const u8,
    slot: *Asked,

    /// Waits for the command.result; the CommandResult is read into `arena`. Canceled with the task.
    pub fn wait(a: Ask, arena: Allocator) error{ Canceled, OutOfMemory, Lost }!protocol.CommandResult {
        try a.slot.done.wait(a.hub.io);
        const text = a.slot.result orelse return error.Lost;
        return protocol.parse(protocol.CommandResult, arena, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return error.Lost,
        };
    }

    /// Frees it (after `wait`, or to give up).
    pub fn deinit(a: Ask) void {
        const hub = a.hub;
        hub.mutex.lockUncancelable(hub.io);
        _ = hub.asks.fetchSwapRemove(a.request_id);
        hub.mutex.unlock(hub.io);
        if (a.slot.result) |r| hub.gpa.free(r);
        hub.gpa.free(a.request_id);
        hub.gpa.destroy(a.slot);
    }
};

pub const Hub = struct {
    gpa: Allocator,
    io: Io,
    ready: std.atomic.Value(bool) = .init(false),
    /// The bytes sent and not yet written to the connection: the terminals' output waits while it is much.
    pending: std.atomic.Value(usize) = .init(0),
    mutex: Io.Mutex = .init,
    /// When the Gasho server last welcomed gasho-daemon.
    since: ?Io.Timestamp = null,
    /// What is to be written on the connection.
    out: std.ArrayList(Text) = .empty,
    out_more: Io.Condition = .init,
    /// Hook events kept while disconnected.
    hooks: std.ArrayList(Text) = .empty,
    /// What conversations gained before the first connection; null once it has been sent.
    gained: ?std.ArrayList(Text) = .empty,
    asks: std.array_hash_map.String(*Asked) = .empty,
    events_buffer: [1024]Event = undefined,
    events: Io.Queue(Event) = undefined,

    pub fn init(gpa: Allocator, io: Io) !*Hub {
        const h = try gpa.create(Hub);
        h.* = .{ .gpa = gpa, .io = io };
        h.events = .init(&h.events_buffer);
        return h;
    }

    /// Frees it; no task may use it any more.
    pub fn deinit(h: *Hub) void {
        freeAll(h.gpa, &h.out);
        freeAll(h.gpa, &h.hooks);
        if (h.gained) |*g| freeAll(h.gpa, g);
        h.asks.deinit(h.gpa);
        var buffer: [1]Event = undefined;
        while ((h.events.getUncancelable(h.io, &buffer, 0) catch 0) == 1) switch (buffer[0]) {
            .message => |m| m.deinit(),
            .rejected => |r| h.gpa.free(r),
            .ready, .quit => {},
        };
        h.gpa.destroy(h);
    }

    fn freeAll(gpa: Allocator, list: *std.ArrayList(Text)) void {
        for (list.items) |t| gpa.free(t);
        list.deinit(gpa);
        list.* = .empty;
    }

    pub fn connected(h: *Hub) bool {
        return h.ready.load(.seq_cst);
    }

    /// How long it has been connected; null when it is not.
    pub fn connectedFor(h: *Hub) ?Io.Duration {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        if (!h.connected()) return null;
        const since = h.since orelse return .max;
        return since.untilNow(h.io, .awake);
    }

    pub fn ask(h: *Hub, request_id: []const u8) Allocator.Error!Ask {
        const slot = try h.gpa.create(Asked);
        errdefer h.gpa.destroy(slot);
        slot.* = .{};
        const id = try h.gpa.dupe(u8, request_id);
        errdefer h.gpa.free(id);
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        try h.asks.put(h.gpa, id, slot);
        return .{ .hub = h, .request_id = id, .slot = slot };
    }

    /// Sends `m`, or keeps it (a hook event) until connected. A message that cannot be written is logged and dropped.
    pub fn send(h: *Hub, m: protocol.DaemonToHub) void {
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        if (m == .@"command.result") {
            const r = m.@"command.result";
            // Under the lock until the answer is written: `Ask.deinit` takes it before freeing the slot.
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            if (h.asks.fetchSwapRemove(r.request_id)) |entry| {
                const text = protocol.stringify(a, r.result) catch "{}";
                entry.value.result = h.gpa.dupe(u8, text) catch null;
                entry.value.done.set(h.io);
                return;
            }
        }
        if (h.connected()) {
            const text = protocol.stringify(a, m) catch |e| {
                log("could not write a message to the Gasho server: {t}", .{e});
                return;
            };
            if (text.len > max_message) return h.tooLarge(m, text.len);
            const copy = h.gpa.dupe(u8, text) catch return;
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            h.out.append(h.gpa, copy) catch return h.gpa.free(copy);
            _ = h.pending.fetchAdd(copy.len, .seq_cst);
            h.out_more.signal(h.io);
        } else if (m == .hook) {
            const text = protocol.stringify(a, m) catch return;
            const copy = h.gpa.dupe(u8, text) catch return;
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            h.hooks.append(h.gpa, copy) catch return h.gpa.free(copy);
            if (h.hooks.items.len > max_queued) h.gpa.free(h.hooks.orderedRemove(0));
        }
    }

    fn tooLarge(h: *Hub, m: protocol.DaemonToHub, len: usize) void {
        const instead = errorInPlaceOf(m);
        log("hub: a message ({s}) of {d} bytes is too large for the Gasho server: {s}", .{
            @tagName(m), len, if (instead != null) "an error goes instead" else "it is dropped",
        });
        if (instead) |e| h.send(e);
    }

    /// Sends what a conversation gained (transcript.append, transcript.turn). Kept until connected for the first time:
    /// a browser that has the conversation open does not read it again.
    pub fn sendGained(h: *Hub, m: protocol.DaemonToHub) void {
        {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            if (h.gained) |*kept| {
                var arena: std.heap.ArenaAllocator = .init(h.gpa);
                defer arena.deinit();
                const text = protocol.stringify(arena.allocator(), m) catch return;
                const copy = h.gpa.dupe(u8, text) catch return;
                kept.append(h.gpa, copy) catch return h.gpa.free(copy);
                var total: usize = 0;
                for (kept.items) |t| total += t.len;
                while (kept.items.len > max_queued or total > max_message) {
                    const old = kept.orderedRemove(0);
                    total -= old.len;
                    h.gpa.free(old);
                }
                return;
            }
        }
        h.send(m);
    }

    /// Sends what conversations gained before the first connection, then the hook events kept while disconnected (once
    /// the messages that are rebuilt have gone).
    pub fn flushQueued(h: *Hub) void {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        // Not connected any more: what was gained is dropped, and the hook events stay (the next welcome drops `out`).
        const connected_now = h.connected();
        if (h.gained) |*kept| {
            if (connected_now) h.queueOut(kept);
            freeAll(h.gpa, kept);
            h.gained = null;
        }
        if (!connected_now) return;
        h.queueOut(&h.hooks);
        h.out_more.signal(h.io);
    }

    /// Moves `from` to the end of `out` (the lock is held).
    fn queueOut(h: *Hub, from: *std.ArrayList(Text)) void {
        for (from.items) |t| {
            // A hook event kept while disconnected was not measured when it was kept.
            if (t.len > max_message) {
                log("hub: a message ({s}) of {d} bytes is too large for the Gasho server: it is dropped", .{ kindOf(t), t.len });
                h.gpa.free(t);
                continue;
            }
            h.out.append(h.gpa, t) catch {
                h.gpa.free(t);
                continue;
            };
            _ = h.pending.fetchAdd(t.len, .seq_cst);
        }
        from.clearRetainingCapacity();
    }

    // ---- the connection ---------------------------------------------------------------------------------------------

    pub const Options = struct {
        url: []const u8,
        /// The first message of each connection.
        hello: protocol.DaemonToHub,
        follow: ?Follow = null,
        ca: *std.crypto.Certificate.Bundle,
        /// For the tests: shorter times.
        silent_for: Io.Duration = silent_for,
        open_within: Io.Duration = open_within,
    };

    /// Connects and keeps connecting until canceled (run it with `group.concurrent`). The options' texts live as long.
    pub fn run(h: *Hub, options: Options) Io.Cancelable!void {
        h.runLoop(options) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => log("hub: out of memory", .{}),
        };
    }

    const Conn = struct {
        hub: *Hub,
        ws: *ws.Connection,
        target: []const u8,
        /// The time the last thing came (Io awake clock, ms).
        heard: std.atomic.Value(i64),
        silent_ms: i64,
        close: ?struct { code: u16, reason: []const u8 } = null,
        arena: std.mem.Allocator,
        state: *Loop,
    };

    const Loop = struct {
        url: []const u8,
        backoff: i64 = 1,
        /// The Gasho server that `/.well-known/gasho-hub` named, being tried: its URL and its WebSocket's.
        trying: ?struct { server: []const u8, ws: []const u8 } = null,
        follow: ?Follow,
        arena: std.mem.Allocator,
        /// Why the URL it named last is not followed: told once.
        told: ?[]const u8 = null,
    };

    fn now(h: *Hub) i64 {
        return Io.Timestamp.now(h.io, .awake).toMilliseconds();
    }

    fn runLoop(h: *Hub, o: Options) error{ Canceled, OutOfMemory }!void {
        const io = h.io;
        // What outlives a round (the URLs followed) is kept here; it grows only when the Gasho server moves.
        var keep: std.heap.ArenaAllocator = .init(h.gpa);
        defer keep.deinit();
        var state: Loop = .{ .url = o.url, .follow = o.follow, .arena = keep.allocator() };
        var hello_arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer hello_arena.deinit();
        const hello = protocol.stringify(hello_arena.allocator(), o.hello) catch return error.OutOfMemory;

        while (true) {
            var round: std.heap.ArenaAllocator = .init(h.gpa);
            defer round.deinit();
            const target = if (state.trying) |t| t.ws else state.url;
            var opened = false;
            var close_code: u16 = close_abnormal;
            var close_reason: []const u8 = "";

            if (task.withTimeout(io, o.open_within, openConnection, .{ h, target, o.ca })) |socket| {
                opened = true;
                defer socket.close();
                var c: Conn = .{
                    .hub = h,
                    .ws = socket,
                    .target = target,
                    .heard = .init(h.now()),
                    .silent_ms = o.silent_for.toMilliseconds(),
                    .arena = round.allocator(),
                    .state = &state,
                };
                if (socket.send(.text, hello)) |_| {
                    try serve(&c);
                } else |err| if (err == error.Canceled) return error.Canceled;
                if (c.close) |cl| {
                    close_code = cl.code;
                    close_reason = cl.reason;
                }
            } else |err| if (err == error.Canceled) return error.Canceled;

            const was_ready = h.ready.swap(false, .seq_cst);
            if (was_ready) log("hub: disconnected ({d} {s})", .{ close_code, close_reason });
            // The Gasho server that was named did not take the daemon: back to the URL in daemon.json.
            const named_failed = !was_ready and state.trying != null;
            if (state.trying) |t| {
                state.trying = null;
                if (named_failed) log("hub: {s} did not take this machine ({d} {s}); trying {s} again", .{ t.server, close_code, close_reason, state.url });
            } else if (!opened) if (state.follow) |f| {
                switch (f.discover(f.ctx, round.allocator(), io, f.server)) {
                    .found => |found| if (f.daemonUrl(f.ctx, round.allocator(), found)) |found_ws| {
                        if (!std.mem.eql(u8, found_ws, state.url)) {
                            log("hub: {s} says the Gasho server is at {s}", .{ f.server, found });
                            state.trying = .{ .server = try state.arena.dupe(u8, found), .ws = try state.arena.dupe(u8, found_ws) };
                            continue;
                        }
                    },
                    .not_followed => |n| {
                        const now_told = try std.fmt.allocPrint(round.allocator(), "{s}\x00{s}", .{ n.to, n.why });
                        if (state.told == null or !std.mem.eql(u8, state.told.?, now_told)) {
                            log("hub: {s} names {s} as the Gasho server, which gasho-daemon does not go to by itself ({s}); check the Gasho server's URL and register this machine again: gasho-daemon register --server <url> --code <code>", .{ f.server, n.to, n.why });
                            state.told = try state.arena.dupe(u8, now_told);
                        }
                    },
                    .no_answer => {},
                }
            };
            if (close_code == close_invalid_credentials and !named_failed) {
                const reason = try h.gpa.dupe(u8, if (close_reason.len == 0) "invalid credentials" else close_reason);
                h.events.putOne(io, .{ .rejected = reason }) catch |e| {
                    h.gpa.free(reason);
                    if (e == error.Canceled) return error.Canceled;
                };
                return;
            }
            try io.sleep(.fromSeconds(state.backoff), .awake);
            state.backoff = @min(state.backoff * 2, 30);
        }
    }

    fn openConnection(h: *Hub, url: []const u8, ca: *std.crypto.Certificate.Bundle) ws.OpenError!*ws.Connection {
        return ws.Connection.open(h.gpa, h.io, url, ca);
    }

    const Ended = union(enum) {
        read: Io.Cancelable!void,
        write: Io.Cancelable!void,
        silent: Io.Cancelable!void,
    };

    /// Reads, writes and watches the connection until one of the three ends.
    fn serve(c: *Conn) error{ Canceled, OutOfMemory }!void {
        const io = c.hub.io;
        var buffer: [3]Ended = undefined;
        var select: Io.Select(Ended) = .init(io, &buffer);
        defer select.cancelDiscard();
        select.concurrent(.read, readLoop, .{c}) catch return error.OutOfMemory;
        select.concurrent(.write, writeLoop, .{c}) catch return error.OutOfMemory;
        select.concurrent(.silent, watch, .{c}) catch return error.OutOfMemory;
        _ = select.await() catch return error.Canceled;
    }

    fn watch(c: *Conn) Io.Cancelable!void {
        while (true) {
            const left = c.heard.load(.seq_cst) + c.silent_ms - c.hub.now();
            if (left <= 0) {
                log("hub: nothing came from {s} for {d} seconds", .{ c.target, @divTrunc(c.silent_ms, 1000) });
                return;
            }
            try c.hub.io.sleep(.fromMilliseconds(left), .awake);
        }
    }

    fn readLoop(c: *Conn) Io.Cancelable!void {
        const h = c.hub;
        while (true) {
            const incoming = h.gpa.create(Incoming) catch return;
            incoming.* = .{ .arena = .init(h.gpa), .msg = undefined };
            var kept = false;
            defer if (!kept) incoming.deinit();
            const a = incoming.arena.allocator();
            const got = c.ws.read(a) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            c.heard.store(h.now(), .seq_cst);
            const message = got orelse continue;
            switch (message) {
                .close => |cl| {
                    if (cl) |x| c.close = .{ .code = x.code, .reason = c.arena.dupe(u8, x.reason) catch "" };
                    return;
                },
                .binary => {},
                .text => |text| {
                    incoming.msg = messageOf(a, text) orelse continue;
                    if (incoming.msg == .welcome) {
                        welcomed(c) catch return;
                        h.events.putOne(h.io, .ready) catch |e| if (e == error.Canceled) return error.Canceled;
                    } else {
                        h.events.putOne(h.io, .{ .message = incoming }) catch |e| switch (e) {
                            error.Canceled => return error.Canceled,
                            error.Closed => return,
                        };
                        kept = true;
                    }
                },
            }
        }
    }

    fn welcomed(c: *Conn) !void {
        const h = c.hub;
        {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            // Anything still queued belongs to the connection before.
            for (h.out.items) |t| h.gpa.free(t);
            h.out.clearRetainingCapacity();
            h.pending.store(0, .seq_cst);
            h.since = Io.Timestamp.now(h.io, .awake);
            h.ready.store(true, .seq_cst);
        }
        const state = c.state;
        state.backoff = 1;
        state.told = null;
        log("hub: connected to {s}", .{c.target});
        if (state.trying) |t| if (state.follow) |*f| {
            state.trying = null;
            log("hub: the Gasho server moved from {s} to {s}", .{ f.server, t.server });
            f.moved(f.ctx, t.server);
            f.server = t.server;
            state.url = t.ws;
        };
    }

    fn writeLoop(c: *Conn) Io.Cancelable!void {
        const h = c.hub;
        while (true) {
            const text = blk: {
                try h.mutex.lock(h.io);
                defer h.mutex.unlock(h.io);
                while (!h.connected() or h.out.items.len == 0) try h.out_more.wait(h.io, &h.mutex);
                break :blk h.out.orderedRemove(0);
            };
            defer h.gpa.free(text);
            // Not below 0: what a welcome dropped was counted out already.
            defer {
                var left = h.pending.load(.seq_cst);
                while (h.pending.cmpxchgWeak(left, left -| text.len, .seq_cst, .seq_cst)) |now_left| left = now_left;
            }
            c.ws.send(.text, text) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
        }
    }
};

/// The type of a message, from its JSON (which starts with it).
fn kindOf(text: []const u8) []const u8 {
    const head = "{\"type\":\"";
    if (!std.mem.startsWith(u8, text, head)) return "?";
    const rest = text[head.len..];
    return rest[0 .. std.mem.findScalar(u8, rest, '"') orelse return "?"];
}

/// A message of the Gasho server's. One that is no JSON, or not one of the protocol's, is left alone (null); but
/// orchestration.settings that cannot be read stand for none, not to go on by those sent before. All of it is in
/// `arena`.
pub fn messageOf(arena: Allocator, text: []const u8) ?protocol.HubToDaemon {
    var why: @import("../base/why.zig").Why = .{};
    if (protocol.parseWhy(protocol.HubToDaemon, arena, text, &why)) |m| return m else |_| {}
    const v = json.parse(arena, text) catch return null;
    const kind = json.Value.asString(v.get("type")) orelse return null;
    if (!std.mem.eql(u8, kind, "orchestration.settings")) return null;
    log("could not read the settings of the orchestration, so it goes by Gasho's own {s}", .{why.text});
    return .{ .@"orchestration.settings" = .{ .settings = .{} } };
}

/// The same answer as an error (answer_too_large), as the Gasho server and the screens take it; null for what answers
/// nothing.
pub fn errorInPlaceOf(m: protocol.DaemonToHub) ?protocol.DaemonToHub {
    const e: ?[]const u8 = answer_too_large;
    return switch (m) {
        .@"plugin.response" => |x| .{ .@"plugin.response" = .{ .@"error" = e, .request_id = x.request_id } },
        .@"plugin.view.tree" => |x| .{ .@"plugin.view.tree" = .{ .@"error" = e, .request_id = x.request_id } },
        .@"plugin.view.result" => |x| .{ .@"plugin.view.result" = .{ .@"error" = e, .request_id = x.request_id } },
        .@"command.result" => |x| .{ .@"command.result" = .{ .request_id = x.request_id, .result = .{ .ok = false, .@"error" = e } } },
        .@"transcript.page" => |x| .{ .@"transcript.page" = .{
            .entries = &.{},
            .@"error" = e,
            .request_id = x.request_id,
            .session_id = x.session_id,
            .start = 0,
            .total = 0,
        } },
        .@"git.graph" => |x| .{ .@"git.graph" = .{ .@"error" = e, .repo = x.repo, .request_id = x.request_id, .session_id = x.session_id } },
        .dir => |x| .{ .dir = .{ .@"error" = e, .path = x.path, .request_id = x.request_id, .session_id = x.session_id } },
        .file => |x| .{ .file = .{ .@"error" = e, .path = x.path, .request_id = x.request_id, .session_id = x.session_id } },
        .media => |x| .{ .media = .{ .@"error" = e, .request_id = x.request_id } },
        .usage => |x| .{ .usage = .{ .account = x.account, .agent = x.agent, .@"error" = e } },
        else => null,
    };
}
