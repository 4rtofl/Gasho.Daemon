// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of hub_client.rs. The fake Gasho server and gasho-web listen on 127.0.0.1; where the Rust tests move
// tokio's clock, the times of Hub.Options are short and real time passes.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const io = testing.io;
const gpa = testing.allocator;
const json = @import("../base/json.zig");
const logs = @import("../base/log.zig");
const task = @import("../base/task.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const config = @import("config.zig");
const hubs = @import("hub.zig");
const Hub = hubs.Hub;

/// The most the Gasho server takes in a message (Gasho.Hub's go/internal/ws/ws.go).
const hub_limit: u64 = 16 << 20;

/// Texts heard, from any task.
const Log = struct {
    mutex: Io.Mutex = .init,
    list: std.ArrayList([]u8) = .empty,

    fn deinit(l: *Log) void {
        for (l.list.items) |t| gpa.free(t);
        l.list.deinit(gpa);
    }

    fn add(l: *Log, text: []const u8) void {
        const copy = gpa.dupe(u8, text) catch return;
        l.mutex.lockUncancelable(io);
        defer l.mutex.unlock(io);
        l.list.append(gpa, copy) catch gpa.free(copy);
    }

    fn len(l: *Log) usize {
        l.mutex.lockUncancelable(io);
        defer l.mutex.unlock(io);
        return l.list.items.len;
    }

    /// The text at `i`, which stays until deinit.
    fn at(l: *Log, i: usize) []const u8 {
        l.mutex.lockUncancelable(io);
        defer l.mutex.unlock(io);
        return l.list.items[i];
    }

    fn count(l: *Log, text: []const u8) usize {
        l.mutex.lockUncancelable(io);
        defer l.mutex.unlock(io);
        var n: usize = 0;
        for (l.list.items) |t| {
            if (std.mem.eql(u8, t, text)) n += 1;
        }
        return n;
    }
};

// ---- the fakes ------------------------------------------------------------------------------------------------------

/// A listener on 127.0.0.1 and the tasks that serve it.
const Listener = struct {
    server: Io.net.Server,
    group: Io.Group = .init,
    url_buf: [48]u8 = undefined,
    url_len: usize = 0,

    fn listen(l: *Listener) !void {
        const address = try Io.net.IpAddress.parse("127.0.0.1", 0);
        l.* = .{ .server = try address.listen(io, .{}) };
        l.url_len = (try std.fmt.bufPrint(&l.url_buf, "http://127.0.0.1:{d}", .{l.server.socket.address.getPort()})).len;
    }

    fn url(l: *const Listener) []const u8 {
        return l.url_buf[0..l.url_len];
    }

    fn deinit(l: *Listener) void {
        l.group.cancel(io);
        l.server.deinit(io);
    }
};

/// A fake gasho-web: `/.well-known/gasho-hub` answers `well_known` (404 when null), and every other path 404 with JSON.
const Web = struct {
    l: Listener,
    paths: Log = .{},
    status: []const u8 = "",
    body: []const u8 = "",

    const WellKnown = union(enum) { none, body: []const u8, redirect: []const u8 };

    fn start(answer: WellKnown) !*Web {
        const w = try gpa.create(Web);
        errdefer gpa.destroy(w);
        w.* = .{ .l = undefined };
        try w.l.listen();
        switch (answer) {
            .none => {},
            .body => |b| {
                w.status = "200 OK";
                w.body = try gpa.dupe(u8, b);
            },
            .redirect => |to| {
                w.status = "302 Found";
                w.body = try gpa.dupe(u8, to);
            },
        }
        try w.l.group.concurrent(io, run, .{w});
        return w;
    }

    fn deinit(w: *Web) void {
        w.l.deinit();
        w.paths.deinit();
        gpa.free(w.body);
        gpa.destroy(w);
    }

    fn url(w: *Web) []const u8 {
        return w.l.url();
    }

    fn asked(w: *Web, path: []const u8) usize {
        return w.paths.count(path);
    }

    fn run(w: *Web) Io.Cancelable!void {
        while (true) {
            const stream = w.l.server.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            defer stream.close(io);
            w.answerTo(stream) catch {};
        }
    }

    fn answerTo(w: *Web, stream: Io.net.Stream) !void {
        var in_buffer: [4096]u8 = undefined;
        var out_buffer: [2048]u8 = undefined;
        var in = stream.reader(io, &in_buffer);
        var out = stream.writer(io, &out_buffer);
        const first = try in.interface.takeDelimiterInclusive('\n');
        var parts = std.mem.splitScalar(u8, first, ' ');
        _ = parts.next();
        var path_buf: [256]u8 = undefined;
        const got = parts.next() orelse "";
        const path = path_buf[0..got.len];
        @memcpy(path, got);
        while (std.mem.trimEnd(u8, try in.interface.takeDelimiterInclusive('\n'), "\r\n").len > 0) {}
        w.paths.add(path);
        var status: []const u8 = "404 Not Found";
        var body: []const u8 = "{\"error\":\"this is gasho-web\",\"hub\":\"x\"}";
        var location: []const u8 = "";
        if (std.mem.eql(u8, path, "/.well-known/gasho-hub") and w.status.len > 0) {
            status = w.status;
            body = w.body;
            if (std.mem.startsWith(u8, status, "3")) {
                location = body;
                body = "";
            }
        }
        const o = &out.interface;
        try o.print("HTTP/1.1 {s}\r\n", .{status});
        if (location.len > 0) try o.print("location: {s}\r\n", .{location});
        try o.print("content-type: application/json\r\ncontent-length: {d}\r\nconnection: close\r\n\r\n{s}", .{ body.len, body });
        try o.flush();
    }
};

/// The server's side of a WebSocket connection, by hand (std's server passes over pongs and reads small messages only).
const Socket = struct {
    stream: Io.net.Stream,
    in: Io.net.Stream.Reader,
    out: Io.net.Stream.Writer,
    in_buffer: [8192]u8,
    out_buffer: [1024]u8,

    fn accept(s: *Socket, stream: Io.net.Stream) !void {
        s.stream = stream;
        s.in = stream.reader(io, &s.in_buffer);
        s.out = stream.writer(io, &s.out_buffer);
        var http: std.http.Server = .init(&s.in.interface, &s.out.interface);
        var request = try http.receiveHead();
        const upgrade = request.upgradeRequested();
        var socket = try request.respondWebSocket(.{ .key = upgrade.websocket.? });
        try socket.flush();
    }

    /// A frame of the client's, unmasked (gpa). One over `hub_limit` is an error, as the Gasho server closes then.
    fn read(s: *Socket) !struct { opcode: u4, data: []u8 } {
        const r = &s.in.interface;
        const head = (try r.takeArray(2)).*;
        const short = head[1] & 0x7f;
        const len: u64 = switch (short) {
            126 => try r.takeInt(u16, .big),
            127 => try r.takeInt(u64, .big),
            else => short,
        };
        if (len > hub_limit) return error.TooLarge;
        const mask = (try r.takeArray(4)).*;
        const data = try gpa.alloc(u8, @intCast(len));
        errdefer gpa.free(data);
        try r.readSliceAll(data);
        for (data, 0..) |*b, i| b.* ^= mask[i & 3];
        return .{ .opcode = @truncate(head[0]), .data = data };
    }

    fn write(s: *Socket, opcode: u4, data: []const u8) !void {
        const o = &s.out.interface;
        try o.writeAll(&.{ 0x80 | @as(u8, opcode), @intCast(data.len) });
        try o.writeAll(data);
        try o.flush();
    }

    fn close(s: *Socket, code: u16) !void {
        var payload: [2]u8 = undefined;
        std.mem.writeInt(u16, &payload, code, .big);
        try s.write(8, &payload);
    }
};

const welcome = "{\"type\":\"welcome\"}";

/// How a fake Gasho server answers hello.
const Answer = union(enum) {
    welcome,
    welcome_then_stall,
    welcome_then_close,
    close: u16,
};

/// A fake Gasho server: what each connection says is recorded, hello first; `answers` are one per connection in turn
/// (the last one again).
const FakeHub = struct {
    l: Listener,
    said: Log = .{},
    answers: []const Answer,
    close_now: Io.Event = .unset,

    fn start(answers: []const Answer) !*FakeHub {
        const f = try gpa.create(FakeHub);
        errdefer gpa.destroy(f);
        f.* = .{ .l = undefined, .answers = answers };
        try f.l.listen();
        try f.l.group.concurrent(io, run, .{f});
        return f;
    }

    fn deinit(f: *FakeHub) void {
        f.l.deinit();
        f.said.deinit();
        gpa.destroy(f);
    }

    fn url(f: *FakeHub) []const u8 {
        return f.l.url();
    }

    fn run(f: *FakeHub) Io.Cancelable!void {
        var n: usize = 0;
        while (true) {
            const stream = f.l.server.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            const answer = f.answers[@min(n, f.answers.len - 1)];
            n += 1;
            f.l.group.concurrent(io, connection, .{ f, stream, answer }) catch stream.close(io);
        }
    }

    fn connection(f: *FakeHub, stream: Io.net.Stream, answer: Answer) Io.Cancelable!void {
        defer stream.close(io);
        f.converse(stream, answer) catch {};
        try io.checkCancel();
    }

    fn record(f: *FakeHub, s: *Socket) !bool {
        const frame = try s.read();
        defer gpa.free(frame.data);
        if (frame.opcode == 1) f.said.add(frame.data);
        return frame.opcode != 8;
    }

    fn converse(f: *FakeHub, stream: Io.net.Stream, answer: Answer) !void {
        var s: Socket = undefined;
        try s.accept(stream);
        _ = try f.record(&s);
        switch (answer) {
            .close => |code| try s.close(code),
            .welcome => try s.write(1, welcome),
            .welcome_then_stall => {
                try s.write(1, welcome);
                while (true) try io.sleep(.fromSeconds(60), .awake);
            },
            .welcome_then_close => {
                try s.write(1, welcome);
                try f.close_now.wait(io);
                try s.close(1001);
            },
        }
        while (try f.record(&s)) {}
    }
};

// ---- the daemon's side ----------------------------------------------------------------------------------------------

const hello: protocol.DaemonToHub = .{ .hello = .{ .daemon_version = "1.0.12", .machine_id = "m1", .token = "secret" } };

/// Connects to a server as the daemon does with daemon.json, and keeps the URLs it was told it moved to.
const Daemon = struct {
    hub: *Hub,
    group: Io.Group = .init,
    moved: Log = .{},
    ca: std.crypto.Certificate.Bundle = .empty,
    arena: std.heap.ArenaAllocator,

    const Times = struct {
        silent_for: Io.Duration = .fromSeconds(30),
        open_within: Io.Duration = .fromSeconds(30),
    };

    fn start(server: []const u8, follow: bool, times: Times) !*Daemon {
        const d = try gpa.create(Daemon);
        errdefer gpa.destroy(d);
        d.* = .{ .hub = try Hub.init(gpa, io), .arena = .init(gpa) };
        const a = d.arena.allocator();
        const kept = try a.dupe(u8, server);
        var why: Why = .{};
        try d.group.concurrent(io, Hub.run, .{ d.hub, Hub.Options{
            .url = try config.daemonUrl(a, kept, &why),
            .hello = hello,
            .follow = if (follow) .{
                .server = kept,
                .ctx = d,
                .discover = discover,
                .daemonUrl = daemonUrlOf,
                .moved = movedTo,
            } else null,
            .ca = &d.ca,
            .silent_for = times.silent_for,
            .open_within = times.open_within,
        } });
        return d;
    }

    fn stop(d: *Daemon) void {
        d.group.cancel(io);
    }

    fn deinit(d: *Daemon) void {
        d.stop();
        d.hub.deinit();
        d.moved.deinit();
        d.arena.deinit();
        gpa.destroy(d);
    }

    fn discover(_: ?*anyopaque, arena: Allocator, lio: Io, server: []const u8) hubs.Discovery {
        return switch (config.discoverHub(arena, lio, server) catch return .no_answer) {
            .hub => |found| .{ .found = found },
            .not_followed => |n| .{ .not_followed = .{ .to = n.to, .why = n.why.why() } },
            .no_answer => .no_answer,
        };
    }

    fn daemonUrlOf(_: ?*anyopaque, arena: Allocator, server: []const u8) ?[]const u8 {
        var why: Why = .{};
        return config.daemonUrl(arena, server, &why) catch null;
    }

    fn movedTo(ctx: ?*anyopaque, server: []const u8) void {
        const d: *Daemon = @ptrCast(@alignCast(ctx.?));
        d.moved.add(server);
    }

    fn getEvent(h: *Hub) Io.Cancelable!hubs.Event {
        return h.events.getOne(h.io) catch return error.Canceled;
    }

    fn expectReady(d: *Daemon) !void {
        const event = try task.withTimeout(io, .fromSeconds(15), getEvent, .{d.hub});
        try testing.expect(event == .ready);
    }

    fn expectNoEvent(d: *Daemon) !void {
        var buffer: [1]hubs.Event = undefined;
        const n = try d.hub.events.getUncancelable(io, &buffer, 0);
        if (n == 1) switch (buffer[0]) {
            .message => |m| m.deinit(),
            .rejected => |r| gpa.free(r),
            .ready, .quit => {},
        };
        try testing.expectEqual(@as(usize, 0), n);
    }
};

fn until(what: []const u8, context: anytype, comptime f: fn (@TypeOf(context)) bool) !void {
    for (0..300) |_| {
        if (f(context)) return;
        try io.sleep(.fromMilliseconds(50), .awake);
    }
    std.debug.print("timed out waiting for {s}\n", .{what});
    return error.TimedOut;
}

fn disconnected(h: *Hub) bool {
    return !h.connected();
}

fn hook(arena: Allocator, summary: []const u8) !protocol.DaemonToHub {
    return .{ .hook = .{ .event = .{ .at = 1, .event = "Stop", .session_id = "s1", .summary = try arena.dupe(u8, summary) } } };
}

fn gained(arena: Allocator, text: []const u8) !protocol.DaemonToHub {
    const m = try std.fmt.allocPrint(arena, "{{\"type\":\"transcript.append\",\"sessionId\":\"s1\",\"entries\":[{{\"uuid\":\"e\",\"role\":\"assistant\",\"blocks\":[{{\"type\":\"text\",\"text\":\"{s}\"}}]}}]}}", .{text});
    return protocol.parse(protocol.DaemonToHub, arena, m);
}

fn expectContains(haystack: []const u8, needle: []const u8) !void {
    if (std.mem.find(u8, haystack, needle) == null) {
        std.debug.print("\"{s}\" is not in {s}\n", .{ needle, haystack[0..@min(haystack.len, 500)] });
        return error.TestExpectedContains;
    }
}

// ---- the tests ------------------------------------------------------------------------------------------------------

// 4rtofl/Gasho.Daemon#507
test "settings_of_the_orchestration_that_cannot_be_read_stand_for_none_and_any_other_message_is_left_alone" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn of(al: Allocator, settings: []const u8) !?protocol.HubToDaemon {
            return hubs.messageOf(al, try std.fmt.allocPrint(al, "{{\"type\":\"orchestration.settings\",\"settings\":{s}}}", .{settings}));
        }
    }.of;
    const written = struct {
        fn written(al: Allocator, m: ?protocol.HubToDaemon) ![]const u8 {
            return protocol.stringify(al, m.?);
        }
    }.written;
    const none = try written(a, try of(a, "{}"));
    try expectContains(none, "orchestration.settings");
    const some = try written(a, try of(a, "{\"roles\":[{\"name\":\"実装\",\"effort\":\"high\"}]}"));
    try testing.expect(!std.mem.eql(u8, some, none));
    // What a newer Gasho server added is left out, and the rest holds.
    try testing.expectEqualStrings(some, try written(a, try of(a, "{\"added\":{\"x\":1},\"roles\":[{\"name\":\"実装\",\"effort\":\"high\",\"added\":1}]}")));
    for ([_][]const u8{ "{\"roles\":[{\"effort\":\"high\"}]}", "{\"roles\":\"実装\"}", "null" }) |wrong| {
        try testing.expectEqualStrings(none, try written(a, try of(a, wrong)));
    }
    for ([_][]const u8{ "", "{", "{\"type\":\"agent.defaults\",\"defaults\":1}" }) |other| {
        try testing.expect(hubs.messageOf(a, other) == null);
    }
}

// 4rtofl/Gasho.Daemon#423, 1 and 4
test "a_gasho_server_that_falls_silent_is_connected_to_again_and_gets_the_hook_events_kept_meanwhile" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const f = try FakeHub.start(&.{.welcome});
    defer f.deinit();
    const d = try Daemon.start(f.url(), true, .{ .silent_for = .fromSeconds(2) });
    defer d.deinit();
    try d.expectReady();
    try testing.expect(d.hub.connectedFor().?.toSeconds() < 60);

    try until("the silent connection to be left", d.hub, disconnected);
    try testing.expect(d.hub.connectedFor() == null);
    d.hub.send(try hook(arena.allocator(), "kept"));

    try d.expectReady();
    try testing.expect(d.hub.connected() and d.hub.connectedFor().?.toSeconds() < 60);
    d.hub.flushQueued();
    try until("the hook event kept", &f.said, struct {
        fn three(said: *Log) bool {
            return said.len() >= 3;
        }
    }.three);
    try expectContains(f.said.at(1), "\"type\":\"hello\"");
    try expectContains(f.said.at(2), "\"summary\":\"kept\"");
}

/// What goes out once connected for the first time, of the messages `before` it and of one `said` as it is.
fn sentOnceConnected(h: *Hub, arena: Allocator, before: []const protocol.DaemonToHub, said: protocol.DaemonToHub) ![]const []u8 {
    h.send(try hook(arena, "the end"));
    for (before) |m| h.sendGained(m);
    h.ready.store(true, .seq_cst);
    // Before the daemon has heard of the connection.
    h.sendGained(said);
    h.flushQueued();
    h.sendGained(try gained(arena, "later"));
    return h.out.items;
}

// 4rtofl/Gasho.Daemon#529
test "what_conversations_gained_before_the_first_connection_goes_out_in_order_ahead_of_the_hook_events" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const h = try Hub.init(gpa, io);
    defer h.deinit();
    const before = [_]protocol.DaemonToHub{ try gained(a, "one"), try gained(a, "two") };
    const sent = try sentOnceConnected(h, a, &before, try gained(a, "three"));
    const words = [_][]const u8{ "one", "two", "three", "the end", "later" };
    try testing.expectEqual(words.len, sent.len);
    for (sent, words) |m, word| try expectContains(m, word);
}

test "of_what_conversations_gained_before_the_first_connection_the_oldest_goes_past_a_number_and_a_size" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    {
        const h = try Hub.init(gpa, io);
        defer h.deinit();
        const many = try a.alloc(protocol.DaemonToHub, hubs.max_queued);
        for (many, 0..) |*m, i| m.* = try gained(a, try std.fmt.allocPrint(a, "row {d}.", .{i}));
        const sent = try sentOnceConnected(h, a, many, try gained(a, "last"));
        // With the hook event, which none of them pushed out, and the one said later.
        try testing.expectEqual(@as(usize, hubs.max_queued + 2), sent.len);
        try expectContains(sent[0], "row 1.");
        try expectContains(sent[hubs.max_queued], "the end");
    }
    const h = try Hub.init(gpa, io);
    defer h.deinit();
    const half = try a.alloc(u8, hubs.max_message / 2);
    @memset(half, 'x');
    const big = try gained(a, half);
    const sent = try sentOnceConnected(h, a, &.{ big, big }, try gained(a, "last"));
    try testing.expectEqual(@as(usize, 4), sent.len);
    try expectContains(sent[1], "last");
    try expectContains(sent[2], "the end");
}

// 4rtofl/Gasho.Daemon#423, 1: while a message is being sent, too
test "a_gasho_server_that_falls_silent_while_a_message_is_sent_to_it_is_connected_to_again" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const f = try FakeHub.start(&.{ .welcome_then_stall, .welcome });
    defer f.deinit();
    const d = try Daemon.start(f.url(), true, .{ .silent_for = .fromSeconds(3) });
    defer d.deinit();
    try d.expectReady();

    // More than the sockets hold: the rest waits for the Gasho server to read.
    const large = try a.alloc(u8, 12 << 20);
    @memset(large, 'x');
    const m = try hook(a, large);
    for (0..6) |_| d.hub.send(m);
    try io.sleep(.fromMilliseconds(100), .awake);
    try testing.expect(d.hub.pending.load(.seq_cst) > 0);

    try d.expectReady();
}

/// What the Gasho server answers with `requestId` r1, and a large value in it, by the type of the answer.
const large_answers = [_]struct { type: []const u8, before: []const u8, after: []const u8 }{
    .{ .type = "plugin.response", .before = "\"result\":\"", .after = "\"" },
    .{
        .type = "plugin.view.tree",
        .before = "\"revision\":1,\"tree\":{\"nodes\":[{\"part\":{\"tag\":\"markdown\",\"val\":\"",
        .after = "\"}}]}",
    },
    .{ .type = "plugin.view.result", .before = "\"screen\":[{\"type\":\"toast\",\"message\":\"", .after = "\"}]" },
    .{ .type = "command.result", .before = "\"result\":{\"ok\":true,\"path\":\"", .after = "\"}" },
    .{
        .type = "transcript.page",
        .before = "\"sessionId\":\"s1\",\"start\":3,\"total\":9,\"entries\":[{\"uuid\":\"u1\",\"role\":\"user\",\"blocks\":[{\"type\":\"text\",\"text\":\"",
        .after = "\"}]}]",
    },
    .{
        .type = "file",
        .before = "\"sessionId\":\"s1\",\"path\":\"a.txt\",\"file\":{\"path\":\"a.txt\",\"size\":1,\"mtime\":1,\"writable\":true,\"text\":\"",
        .after = "\"}",
    },
};

fn largeAnswer(arena: Allocator, i: usize, large: []const u8) !protocol.DaemonToHub {
    const x = large_answers[i];
    const text = try std.mem.concat(arena, u8, &.{ "{\"type\":\"", x.type, "\",\"requestId\":\"r1\",", x.before, large, x.after, "}" });
    return protocol.parse(protocol.DaemonToHub, arena, text);
}

// 4rtofl/Gasho.Daemon#456, 1 and 2: on the connection, for every kind of answer.
test "an_answer_too_large_for_the_gasho_server_goes_as_an_error_and_the_connection_stays" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const f = try FakeHub.start(&.{.welcome});
    defer f.deinit();
    const d = try Daemon.start(f.url(), true, .{ .silent_for = .fromSeconds(120) });
    defer d.deinit();
    try d.expectReady();

    // The largest a daemon.js gives (15 MB as JSON) still goes, whole.
    const whole = try a.alloc(u8, (15 << 20) - 2);
    @memset(whole, 'x');
    d.hub.send(try largeAnswer(a, 0, whole));
    try until("the largest answer", &f.said, struct {
        fn two(said: *Log) bool {
            return said.len() == 2;
        }
    }.two);
    try testing.expect(f.said.at(1).len > 15 << 20);

    const large = try a.alloc(u8, 17 << 20);
    @memset(large, 'x');
    for (0..large_answers.len) |i| d.hub.send(try largeAnswer(a, i, large));
    try until("the errors", &f.said, struct {
        fn all(said: *Log) bool {
            return said.len() == 2 + large_answers.len;
        }
    }.all);
    for (large_answers, 0..) |answer, i| {
        const text = f.said.at(2 + i);
        const m = try json.parse(a, text);
        try testing.expectEqualStrings(answer.type, json.Value.asString(m.get("type")).?);
        try testing.expectEqualStrings("r1", json.Value.asString(m.get("requestId")).?);
        var at: json.Value = m;
        if (std.mem.eql(u8, answer.type, "command.result")) {
            at = m.get("result").?;
            try expectContains(text, "\"ok\":false");
        }
        try testing.expectEqualStrings(hubs.answer_too_large, json.Value.asString(at.get("error")).?);
        try testing.expect(text.len < 1000);
    }
    try testing.expect(d.hub.connected());
    try d.expectNoEvent();
}

test "what_is_no_answer_and_too_large_is_dropped_and_the_log_says_its_type_and_size_only" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const h = try Hub.init(gpa, io);
    defer h.deinit();
    h.ready.store(true, .seq_cst);
    const before = logs.captured.items.len;
    const large = try a.alloc(u8, 17 << 20);
    @memset(large, 'x');
    @memcpy(large[0..10], "secret-456");
    h.send(try hook(a, large));
    h.send(try hook(a, "small"));
    // Nothing waits for what was not sent.
    try testing.expectEqual(@as(usize, 1), h.out.items.len);
    try expectContains(h.out.items[0], "\"summary\":\"small\"");
    try testing.expectEqual(h.out.items[0].len, h.pending.load(.seq_cst));
    var told = false;
    for (logs.captured.items[before..]) |l| {
        if (std.mem.find(u8, l, "(hook)") != null and std.mem.find(u8, l, "bytes") != null and
            std.mem.find(u8, l, "too large") != null) told = true;
        try testing.expect(std.mem.find(u8, l, "secret-456") == null);
    }
    try testing.expect(told);
}

// 4rtofl/Gasho.Daemon#423, 2
test "a_gasho_server_that_only_pings_is_kept" {
    var l: Listener = undefined;
    try l.listen();
    defer l.deinit();
    const d = try Daemon.start(l.url(), true, .{ .silent_for = .fromMilliseconds(1500) });
    defer d.deinit();
    const stream = try l.server.accept(io);
    defer stream.close(io);
    var s: Socket = undefined;
    try s.accept(stream);
    const first = try s.read();
    gpa.free(first.data);
    try testing.expectEqual(@as(u4, 1), first.opcode);
    try s.write(1, welcome);
    try d.expectReady();

    // The last ping comes after most of the time allowed has passed.
    for ([_]i64{ 500, 500, 500, 500, 1200 }) |wait| {
        try io.sleep(.fromMilliseconds(wait), .awake);
        try s.write(9, "");
        // The pong: the ping was read before more time passes.
        const answer = try s.read();
        gpa.free(answer.data);
        try testing.expectEqual(@as(u4, 10), answer.opcode);
    }
    try testing.expect(d.hub.connectedFor().?.toMilliseconds() >= 3200);
}

fn acceptOne(l: *Listener) !Io.net.Stream {
    return l.server.accept(io);
}

// 4rtofl/Gasho.Daemon#423, 3
test "a_server_that_takes_the_connection_and_answers_nothing_is_connected_to_again" {
    var l: Listener = undefined;
    try l.listen();
    defer l.deinit();
    const d = try Daemon.start(l.url(), false, .{ .open_within = .fromSeconds(1) });
    defer d.deinit();

    // Kept open, and never answered.
    const first = try l.server.accept(io);
    defer first.close(io);
    const again = try task.withTimeout(io, .fromSeconds(15), acceptOne, .{&l});
    again.close(io);
}

fn hubJson(arena: Allocator, url: []const u8) ![]const u8 {
    return std.fmt.allocPrint(arena, "{{\"hub\":\"{s}\"}}", .{url});
}

test "where_gasho_web_answers_it_finds_the_gasho_server_at_well_known_keeps_its_url_and_stays_with_it" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const f = try FakeHub.start(&.{ .welcome_then_close, .welcome });
    defer f.deinit();
    const web = try Web.start(.{ .body = try hubJson(a, f.url()) });
    defer web.deinit();
    const d = try Daemon.start(web.url(), true, .{});
    defer d.deinit();

    try d.expectReady();
    try testing.expect(d.hub.connected());
    try testing.expectEqual(@as(usize, 1), d.moved.len());
    try testing.expectEqualStrings(f.url(), d.moved.at(0));
    // The token and the machine are the same on the new port: no registration again.
    const h = try json.parse(a, f.said.at(0));
    try testing.expectEqualStrings("secret", json.Value.asString(h.get("token")).?);
    try testing.expectEqualStrings("m1", json.Value.asString(h.get("machineId")).?);
    f.close_now.set(io);

    // Disconnected, it connects to the Gasho server's new URL, without asking gasho-web again.
    try d.expectReady();
    try testing.expectEqual(@as(usize, 2), f.said.len());
    try testing.expectEqual(@as(usize, 2), web.paths.len());
    try testing.expectEqualStrings("/ws/daemon", web.paths.at(0));
    try testing.expectEqualStrings("/.well-known/gasho-hub", web.paths.at(1));
    try testing.expectEqual(@as(usize, 1), d.moved.len());
}

fn twoAttempts(web: *Web) bool {
    return web.asked("/ws/daemon") >= 2;
}

fn threeAttempts(web: *Web) bool {
    return web.asked("/ws/daemon") >= 3;
}

test "without_an_answer_at_well_known_it_keeps_connecting_to_the_same_url" {
    const web = try Web.start(.none);
    defer web.deinit();
    const d = try Daemon.start(web.url(), true, .{});
    defer d.deinit();
    try until("two attempts", web, twoAttempts);
    try testing.expect(web.asked("/.well-known/gasho-hub") >= 1);
    try testing.expect(!d.hub.connected());
    try d.expectNoEvent();
    try testing.expectEqual(@as(usize, 0), d.moved.len());
}

test "a_gasho_server_that_was_named_and_refuses_the_machine_is_not_kept_nor_does_it_stop_the_connecting" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const f = try FakeHub.start(&.{.{ .close = hubs.close_invalid_credentials }});
    defer f.deinit();
    const web = try Web.start(.{ .body = try hubJson(arena.allocator(), f.url()) });
    defer web.deinit();
    const d = try Daemon.start(web.url(), true, .{});
    defer d.deinit();
    try until("the URL in daemon.json again", web, twoAttempts);
    try testing.expect(f.said.len() > 0);
    // No rejected: the registration is not the named server's to refuse.
    try d.expectNoEvent();
    try testing.expectEqual(@as(usize, 0), d.moved.len());
}

fn otherName(arena: Allocator, url: []const u8, name: []const u8) ![]const u8 {
    return std.mem.replaceOwned(u8, arena, url, "127.0.0.1", name);
}

// 4rtofl/Gasho.Daemon#389, 1
test "a_url_on_another_host_or_with_a_user_name_is_not_connected_to_and_the_log_says_once_to_register_again" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    // A Gasho server that would take the machine, by another name of this one, or with a user name in its URL.
    const f = try FakeHub.start(&.{.welcome});
    defer f.deinit();
    const other_host = try otherName(a, f.url(), "localhost");
    const user_name = try otherName(a, f.url(), "me@127.0.0.1");
    const there_web = try Web.start(.{ .body = try hubJson(a, f.url()) });
    defer there_web.deinit();
    const there = try otherName(a, there_web.url(), "localhost");

    const web1 = try Web.start(.{ .body = try hubJson(a, other_host) });
    defer web1.deinit();
    const web2 = try Web.start(.{ .body = try hubJson(a, user_name) });
    defer web2.deinit();
    const web3 = try Web.start(.{ .redirect = try std.fmt.allocPrint(a, "{s}/.well-known/gasho-hub", .{there}) });
    defer web3.deinit();
    const webs = [_]*Web{ web1, web2, web3 };
    const named = [_][]const u8{ other_host, f.url(), there };

    const before = logs.captured.items.len;
    var daemons: [3]*Daemon = undefined;
    var started: usize = 0;
    defer for (daemons[0..started]) |d| d.deinit();
    for (webs) |web| {
        daemons[started] = try Daemon.start(web.url(), true, .{});
        started += 1;
    }
    for (webs, daemons) |web, d| {
        // Asked twice: it keeps connecting to the URL in daemon.json.
        try until("three attempts", web, threeAttempts);
        try testing.expect(web.asked("/.well-known/gasho-hub") >= 2);
        try testing.expect(!d.hub.connected());
        try d.expectNoEvent();
        try testing.expectEqual(@as(usize, 0), d.moved.len());
    }
    // The log is read once nothing writes it any more.
    for (daemons) |d| d.stop();
    for (webs, named) |web, to| {
        const from = try std.fmt.allocPrint(a, "{s} ", .{web.url()});
        const told_to = try std.fmt.allocPrint(a, "{s} ", .{to});
        var told: usize = 0;
        for (logs.captured.items[before..]) |l| {
            if (std.mem.find(u8, l, from) != null and std.mem.find(u8, l, "register this machine again") != null) {
                told += 1;
                try expectContains(l, told_to);
            }
        }
        try testing.expectEqual(@as(usize, 1), told);
    }
    try testing.expectEqual(@as(usize, 0), f.said.len());
    try testing.expectEqual(@as(usize, 0), there_web.paths.len());
}

// 4rtofl/Gasho.Daemon#389, 2
test "a_redirect_to_another_port_of_the_same_host_is_followed_to_the_gasho_server" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const f = try FakeHub.start(&.{.welcome});
    defer f.deinit();
    const there = try Web.start(.{ .body = try hubJson(a, f.url()) });
    defer there.deinit();
    const web = try Web.start(.{ .redirect = try std.fmt.allocPrint(a, "{s}/.well-known/gasho-hub", .{there.url()}) });
    defer web.deinit();
    const d = try Daemon.start(web.url(), true, .{});
    defer d.deinit();
    try d.expectReady();
    try testing.expectEqual(@as(usize, 1), d.moved.len());
    try testing.expectEqualStrings(f.url(), d.moved.at(0));
}

test "the_answer_at_well_known_is_the_origin_of_an_http_url_or_nothing" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const ask = struct {
        fn ask(al: Allocator, answer: Web.WellKnown) !config.Discovery {
            const web = try Web.start(answer);
            defer web.deinit();
            return config.discoverHub(al, io, web.url());
        }
    }.ask;
    try testing.expectEqualStrings("http://127.0.0.1:7742", (try ask(a, .{ .body = "{\"hub\":\"http://127.0.0.1:7742/\"}" })).hub);
    try testing.expectEqualStrings("https://127.0.0.1", (try ask(a, .{ .body = "{\"hub\":\"https://127.0.0.1:443\"}" })).hub);
    for ([_][]const u8{
        "<!doctype html>",
        "{}",
        "{\"hub\":7742}",
        "{\"hub\":\"nonsense\"}",
        "{\"hub\":\"ftp://box:7742\"}",
    }) |bad| {
        try testing.expect(try ask(a, .{ .body = bad }) != .hub);
    }
    try testing.expect(try ask(a, .none) != .hub);
}
