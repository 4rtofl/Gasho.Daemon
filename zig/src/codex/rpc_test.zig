// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The connection to Codex's app-server (codex_rpc/tests.rs), against a stand-in for it on a Unix socket.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const clone = @import("../base/clone.zig").clone;
const rpc_mod = @import("rpc.zig");
const Rpc = rpc_mod.Rpc;
const fake = @import("fake_server.zig");
const FakeAppServer = fake.FakeAppServer;

const Value = json.Value;

/// What the handler was told, copied.
const Heard = struct {
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator,
    list: std.ArrayList(Item) = .empty,

    const Item = struct { kind: std.meta.Tag(rpc_mod.Incoming), method: []const u8 = "", id: Value = .null };

    fn call(ctx: *anyopaque, _: *Rpc, incoming: rpc_mod.Incoming) void {
        const h: *Heard = @ptrCast(@alignCast(ctx));
        h.mutex.lockUncancelable(testing.io);
        defer h.mutex.unlock(testing.io);
        const a = h.arena.allocator();
        var item: Item = .{ .kind = incoming };
        switch (incoming) {
            .notification => |n| item.method = a.dupe(u8, n.method) catch @panic("oom"),
            .request => |r| {
                item.method = a.dupe(u8, r.method) catch @panic("oom");
                item.id = clone(a, r.id) catch @panic("oom");
            },
            .closed => {},
        }
        h.list.append(a, item) catch @panic("oom");
    }

    fn handler(h: *Heard) rpc_mod.Handler {
        return .{ .ctx = h, .call = call };
    }

    fn len(h: *Heard) usize {
        h.mutex.lockUncancelable(testing.io);
        defer h.mutex.unlock(testing.io);
        return h.list.items.len;
    }

    fn closed(h: *Heard) bool {
        h.mutex.lockUncancelable(testing.io);
        defer h.mutex.unlock(testing.io);
        return h.list.items.len > 0 and h.list.items[h.list.items.len - 1].kind == .closed;
    }
};

const Setup = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    server: *FakeAppServer,
    heard: Heard,
    group: Io.Group = .init,

    fn init(s: *Setup) !void {
        const io = testing.io;
        s.arena = .init(testing.allocator);
        s.heard = .{ .arena = .init(testing.allocator) };
        s.group = .init;
        s.dir = try fs.TempDir.init(io, testing.allocator, "codex-rpc-");
        s.server = try FakeAppServer.start(testing.allocator, io, try s.dir.join(s.arena.allocator(), "s.sock"));
    }

    fn deinit(s: *Setup) void {
        s.group.cancel(testing.io);
        s.server.stop();
        s.dir.deinit();
        s.heard.arena.deinit();
        s.arena.deinit();
    }

    fn connect(s: *Setup) !*Rpc {
        const got = try Rpc.connect(testing.allocator, testing.io, &s.group, s.arena.allocator(), s.server.socket, "0.0.0", s.heard.handler());
        return switch (got) {
            .ok => |rpc| rpc,
            .err => |e| {
                std.debug.print("{s}\n", .{e});
                return error.TestUnexpectedResult;
            },
        };
    }
};

fn release(rpc: *Rpc) void {
    rpc.close();
    rpc.unref();
}

test "it_introduces_itself_then_asks_and_gets_the_answer_or_the_error" {
    var s: Setup = undefined;
    try s.init();
    defer s.deinit();
    const a = s.arena.allocator();
    const rpc = try s.connect();
    defer release(rpc);
    const hello = s.server.called(a, "initialize");
    try testing.expectEqual(1, hello.len);
    try testing.expectEqualStrings(
        "{\"clientInfo\":{\"name\":\"gasho_daemon\",\"title\":\"Gasho\",\"version\":\"0.0.0\"},\"capabilities\":{\"experimentalApi\":true}}",
        try json.stringifyAlloc(a, hello[0]),
    );
    try fake.until(testing.io, "initialized", 2000, s.server, struct {
        fn f(server: *FakeAppServer) bool {
            return server.count("initialized") == 1;
        }
    }.f);
    const started = try rpc.request(a, "thread/start", try json.parse(a, "{\"cwd\":\"/w\"}"));
    try testing.expectEqualStrings("gpt-test", started.ok.get("model").?.string);
    s.server.handle("thread/resume", .{ .call = struct {
        fn f(_: ?*anyopaque, _: Allocator, _: Value, _: *FakeAppServer) fake.Reply {
            return .{ .err = "no rollout found for thread id x" };
        }
    }.f });
    const refused = try rpc.request(a, "thread/resume", json.empty_object);
    try testing.expectEqualStrings("no rollout found for thread id x", refused.err.failed.message);
    try testing.expectEqual(-32600, refused.err.failed.code.?);
    try testing.expectEqual(null, refused.err.failed.data);
}

test "what_the_app_server_says_and_asks_is_heard_and_an_ended_connection_fails_what_waits" {
    var s: Setup = undefined;
    try s.init();
    defer s.deinit();
    const a = s.arena.allocator();
    const rpc = try s.connect();
    defer release(rpc);
    s.server.notify("thread/status/changed", "{\"status\":{\"type\":\"idle\"}}");
    s.server.ask(.{ .string = "r1" }, "item/tool/requestUserInput", "{}");
    try fake.until(testing.io, "both", 2000, &s.heard, struct {
        fn f(h: *Heard) bool {
            return h.len() == 2;
        }
    }.f);
    try testing.expectEqual(.notification, s.heard.list.items[0].kind);
    try testing.expectEqualStrings("thread/status/changed", s.heard.list.items[0].method);
    try testing.expectEqual(.request, s.heard.list.items[1].kind);
    try testing.expectEqualStrings("r1", s.heard.list.items[1].id.string);
    rpc.respond(a, .{ .string = "r1" }, try json.parse(a, "{\"answers\":{}}"));
    try fake.until(testing.io, "the answer", 2000, &s, struct {
        fn f(setup: *Setup) bool {
            for (setup.server.answers(setup.arena.allocator())) |x| {
                if (std.mem.eql(u8, x.get("id").?.string, "r1")) return true;
            }
            return false;
        }
    }.f);

    // An answer that never comes: the connection ends meanwhile.
    s.server.handle("turn/start", .{ .call = struct {
        fn f(_: ?*anyopaque, _: Allocator, _: Value, server: *FakeAppServer) fake.Reply {
            server.dropClients();
            return .{ .ok = json.empty_object };
        }
    }.f });
    const r = try rpc.request(a, "turn/start", json.empty_object);
    try testing.expectEqualStrings("Codex との接続が切れました。", r.err.closed);
    try fake.until(testing.io, "closed", 2000, &s.heard, Heard.closed);
    try testing.expect(!rpc.open());
    try testing.expectEqualStrings("Codex との接続が切れています。", (try rpc.request(a, "x", json.empty_object)).err.closed);
}

// Under a long CODEX_HOME, the app-server's socket is a link to one in /tmp (Codex puts it there): the link's target is
// connected to. A short path, or a long one that is no link, is taken as it is.
test "a_socket_path_too_long_to_connect_to_is_followed_to_the_link_codex_left" {
    const io = testing.io;
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "codex-rpc-");
    defer dir.deinit();
    const as: [60]u8 = @splat('a');
    const bs: [60]u8 = @splat('b');
    const deep = try std.fs.path.join(a, &.{ dir.path, &as, &bs });
    try fs.makeDirs(io, deep, 0o700);
    const link = try std.fs.path.join(a, &.{ deep, "app-server-control.sock" });
    try Io.Dir.cwd().symLink(io, "/tmp/codex-daemon-1000/abc", link, .{});
    try testing.expect(link.len > 107);
    try testing.expectEqualStrings("/tmp/codex-daemon-1000/abc", try rpc_mod.reachable(a, io, link));
    const missing = try std.fs.path.join(a, &.{ deep, "none.sock" });
    try testing.expectEqualStrings(missing, try rpc_mod.reachable(a, io, missing));
    try testing.expectEqualStrings("/h/.codex/s.sock", try rpc_mod.reachable(a, io, "/h/.codex/s.sock"));
}

test "a socket that is not there fails with the system's words, and closing tells the end" {
    var s: Setup = undefined;
    try s.init();
    defer s.deinit();
    const a = s.arena.allocator();
    const none = try s.dir.join(a, "none.sock");
    const got = try Rpc.connect(testing.allocator, testing.io, &s.group, a, none, "0.0.0", s.heard.handler());
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "connect {s}: No such file or directory (os error 2)", .{none}), got.err);
    const rpc = try s.connect();
    defer rpc.unref();
    // A message longer than a 16-bit length goes both ways.
    const long = try a.alloc(u8, 200_000);
    @memset(long, 'x');
    var params = json.empty_object;
    try json.put(a, &params, "threadId", .{ .string = long });
    const answer = try rpc.request(a, "thread/start", params);
    try testing.expectEqualStrings(long, answer.ok.get("thread").?.get("id").?.string);
    rpc.close();
    try testing.expect(!rpc.open());
    try fake.until(testing.io, "closed", 2000, &s.heard, Heard.closed);
    try fake.until(testing.io, "no client", 2000, s.server, struct {
        fn f(server: *FakeAppServer) bool {
            return server.clients() == 0;
        }
    }.f);
}
