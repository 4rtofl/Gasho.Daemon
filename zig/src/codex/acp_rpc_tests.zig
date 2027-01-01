// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The connection itself (acp_rpc/tests.rs), over the stand-in for `agy acp` (fake_agy.zig).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const acp = @import("acp_rpc.zig");
const AcpRpc = acp.AcpRpc;
const fake = @import("fake_agy.zig");
const FakeAgy = fake.FakeAgy;
const until = fake.until;
const object = fake.object;

const Value = json.Value;

/// Keeps what a connection hears.
pub const Heard = struct {
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    list: std.ArrayList(acp.Incoming) = .empty,

    pub fn init() Heard {
        return .{ .arena = .init(testing.allocator) };
    }

    pub fn deinit(h: *Heard) void {
        h.arena.deinit();
    }

    pub fn handler(h: *Heard) acp.Handler {
        return .{ .ctx = h, .call = hear };
    }

    fn hear(ctx: *anyopaque, rpc: *AcpRpc, incoming: acp.Incoming) void {
        const h: *Heard = @ptrCast(@alignCast(ctx));
        h.mutex.lockUncancelable(rpc.io);
        defer h.mutex.unlock(rpc.io);
        const a = h.arena.allocator();
        h.list.append(a, clone(a, incoming) catch @panic("OOM")) catch @panic("OOM");
    }

    /// What was heard so far, in `a`.
    pub fn all(h: *Heard, a: Allocator) []const acp.Incoming {
        h.mutex.lockUncancelable(testing.io);
        defer h.mutex.unlock(testing.io);
        return a.dupe(acp.Incoming, h.list.items) catch @panic("OOM");
    }

    pub fn count(h: *Heard) usize {
        h.mutex.lockUncancelable(testing.io);
        defer h.mutex.unlock(testing.io);
        return h.list.items.len;
    }

    /// Whether a notification or a request holds `text` (as the Rust tests search Debug's output).
    pub fn contains(h: *Heard, text: []const u8) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        for (h.all(a)) |m| {
            const params = switch (m) {
                .notification => |n| n.params,
                .request => |r| r.params,
                .closed => continue,
            };
            const s = json.stringifyAlloc(a, params) catch @panic("OOM");
            if (std.mem.find(u8, s, text) != null) return true;
        }
        return false;
    }

    pub fn closed(h: *Heard) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        for (h.all(arena.allocator())) |m| if (m == .closed) return true;
        return false;
    }

    const Asked = struct { id: Value, method: []const u8 };

    pub fn requests(h: *Heard, a: Allocator) []const Asked {
        var out: std.ArrayList(Asked) = .empty;
        for (h.all(a)) |m| if (m == .request) out.append(a, .{ .id = m.request.id, .method = m.request.method }) catch @panic("OOM");
        return out.items;
    }
};

fn ok(answer: acp.Answer) !Value {
    return switch (answer) {
        .ok => |v| v,
        .err => |e| {
            std.debug.print("error: {s}\n", .{e.message()});
            return error.RequestFailed;
        },
    };
}

fn str(v: Value, key: []const u8) []const u8 {
    return Value.asString(v.get(key)) orelse "";
}

fn newParams(a: Allocator) Value {
    return object(a, .{ .cwd = "/w", .mcpServers = @as([]const Value, &.{}) });
}

fn promptParams(a: Allocator, sid: []const u8, text: []const u8) Value {
    return object(a, .{ .sessionId = sid, .prompt = .{.{ .type = "text", .text = text }} });
}

/// A stand-in, what is heard of it, and a connection to it.
const Harness = struct {
    arena: std.heap.ArenaAllocator,
    group: Io.Group = .init,
    agy: *FakeAgy,
    heard: Heard,
    rpc: ?*AcpRpc = null,

    fn create() !*Harness {
        const h = try testing.allocator.create(Harness);
        h.* = .{ .arena = .init(testing.allocator), .agy = try FakeAgy.create(testing.allocator, testing.io), .heard = .init() };
        return h;
    }

    fn connect(h: *Harness) !*AcpRpc {
        h.rpc = try h.agy.connect(&h.group, h.heard.handler());
        return h.rpc.?;
    }

    fn destroy(h: *Harness) void {
        if (h.rpc) |rpc| {
            rpc.close();
            rpc.unref();
        }
        h.group.cancel(testing.io);
        h.agy.destroy();
        h.heard.deinit();
        h.arena.deinit();
        testing.allocator.destroy(h);
    }
};

const Asking = struct {
    fn permissionAsked(h: *Heard) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        for (h.requests(arena.allocator())) |r| if (std.mem.eql(u8, r.method, "session/request_permission")) return true;
        return false;
    }

    fn two(h: *Heard) bool {
        return h.count() >= 2;
    }

    fn started(h: *Heard) bool {
        return h.contains("書きはじめ。");
    }

    fn isClosed(h: *Heard) bool {
        return h.closed();
    }

    fn noneRunning(agy: *FakeAgy) bool {
        agy.lock();
        defer agy.unlock();
        return agy.world.running == 0;
    }
};

fn requestTask(rpc: *AcpRpc, a: Allocator, method: []const u8, params: Value, timeout: ?Io.Duration) error{ OutOfMemory, Canceled }!acp.Answer {
    return rpc.request(a, method, params, timeout);
}

test "a request is answered by its number and the agent's own requests keep their string ids" {
    const io = testing.io;
    const h = try Harness.create();
    defer h.destroy();
    const a = h.arena.allocator();
    const rpc = try h.connect();
    const init = try ok(try rpc.request(a, "initialize", object(a, .{ .protocolVersion = 1, .clientCapabilities = json.empty_object }), null));
    try testing.expectEqual(@as(?i64, 1), Value.asInt(init.get("protocolVersion")));
    const made = try ok(try rpc.request(a, "session/new", newParams(a), null));
    const sid = str(made, "sessionId");
    try until(io, &h.heard, Asking.two);
    const first = h.heard.all(a)[0];
    try testing.expect(first == .notification and std.mem.eql(u8, first.notification.method, "session/update"));

    // A permission: the request's id is a string, answered as it came.
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    var asking = try io.concurrent(requestTask, .{ rpc, arena.allocator(), "session/prompt", promptParams(a, sid, "権限"), null });
    defer _ = asking.cancel(io) catch {};
    try until(io, &h.heard, Asking.permissionAsked);
    const ask_id = h.heard.requests(a)[0].id;
    try testing.expectEqualStrings("1", Value.asString(ask_id).?);
    rpc.respond(ask_id, object(a, .{ .outcome = .{ .outcome = "selected", .optionId = "allow" } }));
    const done = try ok(try asking.await(io));
    try testing.expectEqualStrings("end_turn", str(done, "stopReason"));
    try testing.expectEqual(@as(?i64, 19461), Value.asInt(done.get("usage").?.get("totalTokens")));
}

// As the inputs that waited for agy to run are sent (AgySessions::send_waiting), one right after the other: the second
// comes before the turn of the first has begun.
test "a prompt sent right after another is answered too" {
    const io = testing.io;
    const h = try Harness.create();
    defer h.destroy();
    const a = h.arena.allocator();
    const rpc = try h.connect();
    const made = try ok(try rpc.request(a, "session/new", newParams(a), null));
    const sid = str(made, "sessionId");
    const five: Io.Duration = .fromSeconds(5);
    {
        // Sent one after the other, as tokio::join! polls them.
        var one = (try rpc.begin(a, "session/prompt", promptParams(a, sid, "起きて"))).ok;
        defer one.deinit();
        var two = (try rpc.begin(a, "session/prompt", promptParams(a, sid, "続けて"))).ok;
        defer two.deinit();
        const first = (try one.wait(a, five)).?;
        const second = (try two.wait(a, five)).?;
        try testing.expectEqualStrings("end_turn", str(try ok(first), "stopReason"));
        try testing.expectEqualStrings("end_turn", str(try ok(second), "stopReason"));
    }
    try testing.expect(h.heard.contains("応答：起きて") and h.heard.contains("続けて"));

    // A later turn that goes on until a prompt comes still waits for one of its own.
    var long = (try rpc.begin(a, "session/prompt", promptParams(a, sid, "長く"))).ok;
    defer long.deinit();
    try until(io, &h.heard, Asking.started);
    const joined = try rpc.request(a, "session/prompt", promptParams(a, sid, "足して"), five);
    const ended = (try long.wait(a, five)).?;
    try testing.expect(joined == .ok and ended == .ok);
    try testing.expect(h.heard.contains("足された発言：足して"));
}

test "an error is told with its code and a closed connection ends what waits" {
    const io = testing.io;
    const h = try Harness.create();
    defer h.destroy();
    const a = h.arena.allocator();
    h.agy.world.logged_in = false;
    const rpc = try h.connect();
    const e = try rpc.request(a, "session/new", newParams(a), null);
    try testing.expectEqualStrings("Authentication required", e.err.failed.message);
    try testing.expectEqual(@as(?i64, -32000), e.err.failed.code);
    try testing.expectEqual(@as(?Value, null), e.err.failed.data);
    const other = try rpc.request(a, "session/delete", object(a, .{ .sessionId = "x" }), null);
    try testing.expectEqual(@as(?i64, -32601), other.err.failed.code);

    rpc.close();
    try testing.expect(!rpc.open());
    const after = try rpc.request(a, "initialize", json.empty_object, null);
    try testing.expectEqualStrings("Antigravity との接続が切れました。", after.err.closed);
    // Its input closed, the stand-in ends, and so does the connection.
    try until(io, h.agy, Asking.noneRunning);
    try until(io, &h.heard, Asking.isClosed);
}

fn exists(path: []const u8) bool {
    return fs.exists(testing.io, path);
}

test "a process is spawned with its input and output and ends once its input is closed" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gasho-acp-");
    defer dir.deinit();
    // Answers the first request with its id, then echoes nothing until its input closes; writes a line that is not
    // JSON-RPC first, which is left out.
    const script = try dir.join(a, "agy");
    try util.writeProgram(io, script, "#!/bin/sh\n[ \"$1\" = acp ] || exit 2\necho 'not json'\nread line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1,\"cwd\":\"%s\"}}\\n' \"$(pwd)\"\ncat > /dev/null\necho ended > \"$PWD/ended\"\n");
    const cwd = try fs.canonicalize(a, io, dir.path);
    var group: Io.Group = .init;
    defer group.cancel(io);
    var heard: Heard = .init();
    defer heard.deinit();
    const env = [_]@import("../base/proc.zig").EnvVar{.{ .name = "PATH", .value = util.getenv("PATH") orelse "" }};
    var why: Why = .{};
    const rpc = try AcpRpc.spawn(testing.allocator, io, &group, a, "Antigravity", script, &.{"acp"}, cwd, &env, heard.handler(), &why);
    defer rpc.unref();
    defer rpc.close();
    const init = try ok(try rpc.request(a, "initialize", json.empty_object, .fromSeconds(5)));
    try testing.expectEqualStrings(cwd, str(init, "cwd"));
    rpc.close();
    try until(io, &heard, Asking.isClosed);
    const ended = try std.fmt.allocPrint(a, "{s}/ended", .{cwd});
    try until(io, @as([]const u8, ended), exists);

    var none: Why = .{};
    try testing.expectError(error.Failed, AcpRpc.spawn(testing.allocator, io, &group, a, "Antigravity", "/nonexistent/agy", &.{"acp"}, "/", &env, heard.handler(), &none));
    try testing.expectEqualStrings("/nonexistent/agy が見つかりません。", none.text);
}
