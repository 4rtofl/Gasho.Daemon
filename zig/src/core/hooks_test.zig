// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of hooks.rs. Everything is in temporary folders.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const Why = @import("../base/why.zig").Why;
const hooks = @import("hooks.zig");
const Value = json.Value;

const Env = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    why: Why = .{},

    fn init() !Env {
        return .{
            .arena = .init(testing.allocator),
            .tmp = try fs.TempDir.init(testing.io, testing.allocator, "gasho-hooks-"),
        };
    }

    fn deinit(e: *Env) void {
        e.tmp.deinit();
        e.arena.deinit();
    }

    fn a(e: *Env) Allocator {
        return e.arena.allocator();
    }

    fn path(e: *Env, name: []const u8) ![]const u8 {
        return e.tmp.join(e.a(), name);
    }

    fn parse(e: *Env, text: []const u8) !Value {
        return json.parse(e.a(), text);
    }

    fn read(e: *Env, file: []const u8) ![]const u8 {
        return fs.readText(e.a(), testing.io, file);
    }

    fn mode(e: *Env, p: []const u8) !u32 {
        _ = e;
        const st = try Io.Dir.cwd().statFile(testing.io, p, .{});
        return @backingInt(st.permissions) & 0o777;
    }

    fn start(e: *Env, socket: []const u8, secret: ?[]const u8, on: hooks.OnReceived) !*hooks.Server {
        return hooks.startHookSocket(e.a(), testing.allocator, testing.io, socket, secret, on, &e.why);
    }
};

/// What the hooks received, and how it answers.
const Fake = struct {
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator = .init(testing.allocator),
    got: std.ArrayList([]const u8) = .empty,
    replies: std.ArrayList(*hooks.Reply) = .empty,
    gave_up: std.atomic.Value(u32) = .init(0),
    how: enum { nothing, answer_hooks, hold_permissions, hold_pre_tool_use, told_s1 } = .nothing,
    answer: []const u8 = "",

    fn deinit(f: *Fake) void {
        for (f.replies.items) |r| _ = r.send(testing.io, null);
        f.arena.deinit();
    }

    fn on(f: *Fake) hooks.OnReceived {
        return .{ .ctx = f, .call = call };
    }

    fn done(ctx: *anyopaque, _: Io, gave_up: bool) void {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        if (gave_up) _ = f.gave_up.fetchAdd(1, .monotonic);
    }

    fn call(ctx: *anyopaque, io: Io, _: Allocator, received: hooks.Received) ?hooks.Hold {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        f.mutex.lockUncancelable(io);
        defer f.mutex.unlock(io);
        const a = f.arena.allocator();
        const p = switch (received) {
            inline else => |v| v,
        };
        f.got.append(a, js.stringify(a, p) catch unreachable) catch unreachable;
        const event = Value.asString(p.get("hook_event_name")) orelse "";
        const session = Value.asString(p.get("session_id")) orelse "";
        switch (f.how) {
            .nothing => return null,
            .answer_hooks => {
                if (received != .hook or !std.mem.eql(u8, event, "PermissionRequest")) return null;
                const body = json.parse(a, f.answer) catch unreachable;
                return hooks.Hold.answered(testing.allocator, io, body) catch unreachable;
            },
            .hold_permissions, .hold_pre_tool_use => {
                const held = if (f.how == .hold_permissions) "PermissionRequest" else "PreToolUse";
                if (!std.mem.eql(u8, event, held)) return null;
                const reply = hooks.Reply.create(testing.allocator) catch unreachable;
                f.replies.append(a, reply) catch unreachable;
                return .{ .reply = reply, .done = .{ .ctx = f, .call = done } };
            },
            .told_s1 => {
                if (received != .prompt or !std.mem.eql(u8, session, "s1")) return null;
                const body = json.parse(a, "{\"told\":true}") catch unreachable;
                return hooks.Hold.answered(testing.allocator, io, body) catch unreachable;
            },
        }
    }

    fn count(f: *Fake) usize {
        f.mutex.lockUncancelable(testing.io);
        defer f.mutex.unlock(testing.io);
        return f.got.items.len;
    }

    fn waitReply(f: *Fake) !*hooks.Reply {
        var tries: usize = 0;
        while (true) : (tries += 1) {
            f.mutex.lockUncancelable(testing.io);
            const r: ?*hooks.Reply = if (f.replies.items.len > 0) f.replies.orderedRemove(0) else null;
            f.mutex.unlock(testing.io);
            if (r) |x| return x;
            try testing.expect(tries < 500);
            try testing.io.sleep(.fromMilliseconds(10), .awake);
        }
    }
};

/// Posts `body` to `path` on a connection, to read the response from or to close.
fn postOn(stream: Io.net.Stream, path: []const u8, body: []const u8) !Io.net.Stream {
    var buf: [2048]u8 = undefined;
    var w = stream.writer(testing.io, &buf);
    try w.interface.print(
        "POST {s} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {d}\r\nconnection: close\r\n\r\n{s}",
        .{ path, body.len, body },
    );
    try w.interface.flush();
    return stream;
}

fn connect(socket: []const u8) !Io.net.Stream {
    return (try Io.net.UnixAddress.init(socket)).connect(testing.io);
}

fn post(socket: []const u8, body: []const u8) !Io.net.Stream {
    return postOn(try connect(socket), "/hooks", body);
}

fn answerOf(a: Allocator, stream: Io.net.Stream) ![]const u8 {
    defer stream.close(testing.io);
    var buf: [2048]u8 = undefined;
    var r = stream.reader(testing.io, &buf);
    return r.interface.allocRemaining(a, .unlimited);
}

fn bodyOf(a: Allocator, stream: Io.net.Stream) ![]const u8 {
    const all = try answerOf(a, stream);
    const at = std.mem.find(u8, all, "\r\n\r\n") orelse return "";
    return all[at + 4 ..];
}

fn startsWith(text: []const u8, prefix: []const u8) !void {
    try testing.expectStringStartsWith(text, prefix);
}

const stop_hook = "{\"hook_event_name\":\"Stop\",\"session_id\":\"s1\"}";
const permission_hook = "{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"s1\"}";
const allow = "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}";

// 4rtofl/Gasho.Epic#1425
test "the hook socket is its owner's alone, in a folder that is too" {
    var e: Env = try .init();
    defer e.deinit();
    const io = testing.io;
    var fake: Fake = .{};
    defer fake.deinit();
    try fs.setMode(io, e.tmp.path, 0o755);
    const socket = try hooks.hookSocketOf(e.a(), e.tmp.path, 7741);
    try testing.expectEqualStrings(try e.path("hooks-7741.sock"), socket);
    // Left by a gasho-daemon that ended: replaced.
    {
        var left = try (try Io.net.UnixAddress.init(socket)).listen(io, .{});
        left.deinit(io);
    }
    const server = try e.start(socket, null, fake.on());
    defer server.stop();
    try testing.expectEqual(@as(u32, 0o700), try e.mode(e.tmp.path));
    try testing.expectEqual(@as(u32, 0o600), try e.mode(socket));
    try startsWith(try answerOf(e.a(), try post(socket, stop_hook)), "HTTP/1.1 200 OK\r\n");

    // One that answers is another gasho-daemon's, and is left alone.
    try testing.expectError(error.Taken, e.start(socket, null, fake.on()));
    (try connect(socket)).close(io);

    // A path too long for a socket, and a folder that is not this user's: no socket.
    const xs: [100]u8 = @splat('x');
    const long = try e.path(&xs);
    try fs.makeDirs(io, long, 0o700);
    const too_long = try hooks.hookSocketOf(e.a(), long, 7741);
    try testing.expectError(error.Failed, e.start(too_long, null, fake.on()));
    try testing.expect(!fs.exists(io, too_long));
    if (std.c.getuid() != 0) {
        const other = try hooks.hookSocketOf(e.a(), "/usr", 7741);
        try testing.expectError(error.Failed, e.start(other, null, fake.on()));
        try testing.expectEqualStrings("/usr belongs to another user", e.why.text);
        try testing.expect(!fs.exists(io, other));
    }
}

// 4rtofl/Gasho.Epic#1425: what the sessions an older version started post to the port.
test "the port takes the questions and the status line of older sessions and refuses the other hooks" {
    var e: Env = try .init();
    defer e.deinit();
    const io = testing.io;
    var fake: Fake = .{ .how = .answer_hooks, .answer = allow };
    defer fake.deinit();
    const server = try hooks.startHookPort(e.a(), testing.allocator, io, 0, null, fake.on(), &e.why);
    defer server.stop();
    const send = struct {
        fn send(a: Allocator, port: u16, path: []const u8, body: []const u8) ![]const u8 {
            const address: Io.net.IpAddress = .{ .ip4 = .loopback(port) };
            const stream = try address.connect(testing.io, .{ .mode = .stream });
            return answerOf(a, try postOn(stream, path, body));
        }
    }.send;

    const question = "{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"s1\",\"tool_name\":\"AskUserQuestion\"}";
    const said = try send(e.a(), server.port, "/hooks", question);
    try startsWith(said, "HTTP/1.1 200 OK\r\n");
    try testing.expectEqualStrings(allow, said[std.mem.find(u8, said, "\r\n\r\n").? + 4 ..]);
    const line = "{\"session_id\":\"s1\",\"context_window\":{}}";
    try startsWith(try send(e.a(), server.port, "/statusline", line), "HTTP/1.1 200 OK\r\n");
    try testing.expectEqual(@as(usize, 2), fake.count());
    try testing.expectEqualStrings(question, fake.got.items[0]);
    try testing.expectEqualStrings(line, fake.got.items[1]);

    for (hooks.hook_events) |event| {
        for ([_][]const u8{ "Bash", "AskUserQuestion" }) |tool| {
            if (std.mem.eql(u8, event, "PermissionRequest") and std.mem.eql(u8, tool, "AskUserQuestion")) continue;
            const hook = try std.fmt.allocPrint(
                e.a(),
                "{{\"hook_event_name\":\"{s}\",\"session_id\":\"s1\",\"tool_name\":\"{s}\"}}",
                .{ event, tool },
            );
            try startsWith(try send(e.a(), server.port, "/hooks", hook), "HTTP/1.1 403 Forbidden\r\n");
        }
    }
    try testing.expectEqual(@as(usize, 2), fake.count());
}

// The hooks' URL says which gasho-daemon they are for, by its port: this session's, else the one of the state folder.
test "the relay's url names the socket it goes to" {
    var e: Env = try .init();
    defer e.deinit();
    const of = struct {
        fn of(a: Allocator, url: []const u8, session: ?[]const u8) ?[]const u8 {
            return hooks.relaySocket(a, url, session, "/state") catch unreachable;
        }
    }.of;
    const default = "/state/hooks-7741.sock";
    try testing.expectEqualStrings(default, of(e.a(), "http://127.0.0.1:7741/hooks", null).?);
    try testing.expectEqualStrings("/other/hooks-7741.sock", of(e.a(), "http://127.0.0.1:7741/hooks", "/other/hooks-7741.sock").?);
    try testing.expectEqualStrings(default, of(e.a(), "http://127.0.0.1:7741/hooks", "/other/hooks-7811.sock").?);
    try testing.expect(of(e.a(), "http://127.0.0.1:x/hooks", null) == null);
    try testing.expect(of(e.a(), "https://example.com/hooks", null) == null);
}

test "the hook server holds a hook until it is answered, and answers others at once" {
    var e: Env = try .init();
    defer e.deinit();
    const io = testing.io;
    var fake: Fake = .{ .how = .hold_permissions };
    defer fake.deinit();
    const socket = try hooks.hookSocketOf(e.a(), e.tmp.path, 7741);
    const server = try e.start(socket, null, fake.on());
    defer server.stop();
    try testing.expectEqualStrings("", try bodyOf(e.a(), try post(socket, stop_hook)));
    const held = try post(socket, permission_hook);
    const reply = try fake.waitReply();
    try testing.expect(reply.send(io, try e.parse(allow)));
    try testing.expectEqualStrings(allow, try bodyOf(e.a(), held));
    try testing.expectEqual(@as(usize, 2), fake.count());
    try testing.expectEqual(@as(u32, 0), fake.gave_up.load(.monotonic));

    // Claude Code gives up (closes the connection): the request is dropped.
    const gone = try post(socket, permission_hook);
    const second = try fake.waitReply();
    gone.close(io);
    var tries: usize = 0;
    while (fake.gave_up.load(.monotonic) != 1 and tries < 500) : (tries += 1) try io.sleep(.fromMilliseconds(10), .awake);
    try testing.expectEqual(@as(u32, 1), fake.gave_up.load(.monotonic));
    try testing.expect(second.isClosed());
    try testing.expect(!second.send(io, null));
}

// 4rtofl/Gasho.Daemon#410: what is told to Claude with a message, asked at /prompt.
test "the prompt hook is answered at once with what is told with the message" {
    var e: Env = try .init();
    defer e.deinit();
    var fake: Fake = .{ .how = .told_s1 };
    defer fake.deinit();
    const socket = try hooks.hookSocketOf(e.a(), e.tmp.path, 7741);
    const server = try e.start(socket, null, fake.on());
    defer server.stop();
    const cases = [_][3][]const u8{
        .{ "/prompt", "s1", "{\"told\":true}" },
        .{ "/prompt", "s2", "" },
        .{ "/hooks", "s1", "" },
    };
    for (cases) |c| {
        const hook = try std.fmt.allocPrint(e.a(), "{{\"hook_event_name\":\"UserPromptSubmit\",\"session_id\":\"{s}\"}}", .{c[1]});
        try testing.expectEqualStrings(c[2], try bodyOf(e.a(), try postOn(try connect(socket), c[0], hook)));
    }
}

// hooks.test.ts:105
test "a PreToolUse is answered only when told to" {
    var e: Env = try .init();
    defer e.deinit();
    const io = testing.io;
    var fake: Fake = .{ .how = .hold_pre_tool_use };
    defer fake.deinit();
    const socket = try hooks.hookSocketOf(e.a(), e.tmp.path, 7741);
    const server = try e.start(socket, null, fake.on());
    defer server.stop();
    const c = try post(socket, "{\"hook_event_name\":\"PreToolUse\",\"session_id\":\"s1\",\"tool_use_id\":\"t1\"}");
    const reply = try fake.waitReply();
    var poll = [_]std.c.pollfd{.{ .fd = c.socket.handle, .events = std.c.POLL.IN, .revents = 0 }};
    try testing.expectEqual(@as(c_int, 0), std.c.poll(&poll, 1, 50));
    try testing.expect(reply.send(io, null));
    const out = try answerOf(e.a(), c);
    try startsWith(out, "HTTP/1.1 200 OK\r\n");
    try testing.expectStringEndsWith(out, "\r\n\r\n");
}

// Not in hooks.rs: the refusals, and a body too large.
test "what is refused is refused, and a body too large closes the connection" {
    var e: Env = try .init();
    defer e.deinit();
    var fake: Fake = .{};
    defer fake.deinit();
    const socket = try hooks.hookSocketOf(e.a(), e.tmp.path, 7741);
    const server = try e.start(socket, "s3", fake.on());
    defer server.stop();
    const raw = struct {
        fn raw(a: Allocator, path: []const u8, request: []const u8) ![]const u8 {
            const stream = try connect(path);
            var buf: [256]u8 = undefined;
            var w = stream.writer(testing.io, &buf);
            w.interface.writeAll(request) catch {};
            w.interface.flush() catch {};
            return answerOf(a, stream) catch "";
        }
    }.raw;
    const tail = "content-length: 2\r\nconnection: close\r\n\r\n{}";
    const cases = [_][2][]const u8{
        .{ "GET / HTTP/1.1\r\nconnection: close\r\n\r\n", "HTTP/1.1 404 Not Found\r\n" },
        .{ "POST /hooks HTTP/1.1\r\norigin: http://x\r\n" ++ tail, "HTTP/1.1 403 Forbidden\r\n" },
        .{ "POST /hooks HTTP/1.1\r\ncontent-type: text/plain\r\n" ++ tail, "HTTP/1.1 415 Unsupported Media Type\r\n" },
        .{ "POST /hooks HTTP/1.1\r\ncontent-type: application/json\r\n" ++ tail, "HTTP/1.1 401 Unauthorized\r\n" },
        .{ "POST /hooks HTTP/1.1\r\nContent-Type: Application/JSON; charset=utf-8\r\nX-Gasho-Secret: s3\r\n" ++ tail, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 0\r\nconnection: close\r\ndate: " },
    };
    for (cases) |c| try startsWith(try raw(e.a(), socket, c[0]), c[1]);
    try testing.expectEqual(@as(usize, 1), fake.count());

    const big = try e.a().alloc(u8, 2 * 1024 * 1024 + 1);
    @memset(big, ' ');
    const request = try std.fmt.allocPrint(
        e.a(),
        "POST /hooks HTTP/1.1\r\ncontent-type: application/json\r\nx-gasho-secret: s3\r\ncontent-length: {d}\r\n\r\n{s}",
        .{ big.len, big },
    );
    try testing.expectEqualStrings("", try raw(e.a(), socket, request));
}

// hooks.test.ts:152
test "installed_hook_events lists the events sent to Gasho" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const program = "/h/d/current/gasho-daemon";
    const http = try json.from(a, .{ .type = "http", .url = "http://127.0.0.1:7741/hooks" });
    const relay = try json.from(a, .{ .type = "command", .command = try hooks.relayCommand(a, program, 7741) });
    const other = try json.from(a, .{ .type = "command", .command = try hooks.relayCommand(a, program, 7811) });
    const text = try js.stringify(a, try json.from(a, .{
        .hooks = .{
            .Stop = .{.{ .hooks = .{relay} }},
            .PreToolUse = .{.{ .hooks = .{.{ .type = "command", .command = "x" }} }},
            .Notification = .{.{ .hooks = .{relay} }},
            .PostToolUse = .{.{ .hooks = .{http} }},
            // Another port's: another daemon.
            .SessionEnd = .{.{ .hooks = .{other} }},
        },
    }));
    const command = try hooks.installedHookEvents(a, text, 7741, .command);
    try testing.expectEqual(@as(usize, 2), command.len);
    try testing.expectEqualStrings("Stop", command[0]);
    try testing.expectEqualStrings("Notification", command[1]);
    const old = try hooks.installedHookEvents(a, text, 7741, .http);
    try testing.expectEqual(@as(usize, 1), old.len);
    try testing.expectEqualStrings("PostToolUse", old[0]);
    const all = try js.stringify(a, try json.from(a, .{ .hooks = try hooks.hooksConfig(a, program, 7741) }));
    try testing.expectEqual(@as(usize, 9), (try hooks.installedHookEvents(a, all, 7741, .command)).len);
    try testing.expectEqual(@as(usize, 0), (try hooks.installedHookEvents(a, "not json", 7741, .command)).len);
}

fn summarized(e: *Env, p: []const u8) !?[]const u8 {
    const ev = try hooks.summarizeHook(e.a(), try e.parse(p), 5) orelse return null;
    return try protocol.stringify(e.a(), ev);
}

test "summarizes as hooks.ts" {
    var e: Env = try .init();
    defer e.deinit();
    const cases = [_][2][]const u8{
        .{
            "{\"hook_event_name\":\"UserPromptSubmit\",\"session_id\":\"s\",\"cwd\":\"/w\",\"prompt\":\"hi\"}",
            "{\"sessionId\":\"s\",\"event\":\"UserPromptSubmit\",\"at\":5,\"cwd\":\"/w\",\"summary\":\"hi\"}",
        },
        .{
            "{\"hook_event_name\":\"PreToolUse\",\"session_id\":\"s\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"ls\"}}",
            "{\"sessionId\":\"s\",\"event\":\"PreToolUse\",\"at\":5,\"toolName\":\"Bash\",\"summary\":\"ls\"}",
        },
        .{
            "{\"hook_event_name\":\"Notification\",\"session_id\":\"s\",\"message\":\"m\"}",
            "{\"sessionId\":\"s\",\"event\":\"Notification\",\"at\":5,\"summary\":\"m\"}",
        },
        .{
            "{\"hook_event_name\":\"SessionEnd\",\"session_id\":\"s\"}",
            "{\"sessionId\":\"s\",\"event\":\"SessionEnd\",\"at\":5}",
        },
        .{
            "{\"hook_event_name\":\"Other\",\"session_id\":\"s\",\"cwd\":\"\"}",
            "{\"sessionId\":\"s\",\"event\":\"Other\",\"at\":5}",
        },
    };
    for (cases) |c| {
        // The keys' order is that of the type, not compared.
        const got = try e.parse((try summarized(&e, c[0])).?);
        const want = try e.parse(c[1]);
        try testing.expect(got.eql(want));
    }
    const auto = try summarized(&e, "{\"hook_event_name\":\"UserPromptSubmit\",\"session_id\":\"s\",\"prompt\":\"  <task-notification>\\n…\"}");
    try testing.expectEqual(true, Value.asBool((try e.parse(auto.?)).get("automatic")).?);
    const not_auto = try summarized(&e, "{\"hook_event_name\":\"UserPromptSubmit\",\"session_id\":\"s\",\"prompt\":\"<task-notifications>\"}");
    try testing.expect((try e.parse(not_auto.?)).get("automatic") == null);
    const failure = try summarized(&e, "{\"hook_event_name\":\"StopFailure\",\"session_id\":\"s\",\"message\":\"m\"}");
    try testing.expectEqualStrings("m", Value.asString((try e.parse(failure.?)).get("summary")).?);
    try testing.expect(try summarized(&e, "{\"hook_event_name\":\"Stop\"}") == null);
    try testing.expect(try summarized(&e, "{\"hook_event_name\":\"\",\"session_id\":\"s\"}") == null);
}

test "hooks_config runs the relay with no secret in it" {
    var e: Env = try .init();
    defer e.deinit();
    const c = try hooks.hooksConfig(e.a(), "/h/it's/gasho-daemon", 7741);
    try testing.expectEqualStrings(
        \\[{"hooks":[{"type":"command","command":"'/h/it'\\''s/gasho-daemon' 'hooks' 'relay' 'http://127.0.0.1:7741/hooks'","timeout":5}]}]
    , try js.stringify(e.a(), c.get("Stop").?));
    try testing.expectEqual(
        @as(i64, 3600),
        c.get("PermissionRequest").?.array.items[0].get("hooks").?.array.items[0].get("timeout").?.int,
    );
    for (c.object.keys(), hooks.hook_events) |k, want| try testing.expectEqualStrings(want, k);
}

fn groupsOf(settings: Value, event: []const u8) []const Value {
    return settings.get("hooks").?.get(event).?.array.items;
}

fn firstCommand(group: Value) []const u8 {
    return group.get("hooks").?.array.items[0].get("command").?.string;
}

/// Puts `group` before the others of `event`.
fn insertFirst(a: Allocator, settings: *Value, event: []const u8, group: []const u8) !void {
    const list = settings.object.getPtr("hooks").?.object.getPtr(event).?;
    try list.array.insert(a, 0, try json.parse(a, group));
}

/// Every event's groups are `ours`, but for the first of Stop, which is someone else's.
fn expectOurs(e: *Env, settings: Value, ours: Value) !void {
    for (hooks.hook_events) |event| {
        var groups = groupsOf(settings, event);
        if (std.mem.eql(u8, event, "Stop")) groups = groups[1..];
        try testing.expectEqualStrings(
            try js.stringify(e.a(), ours.get(event).?),
            try js.stringify(e.a(), try json.from(e.a(), groups)),
        );
    }
}

test "install_hooks replaces Gasho's own, HTTP ones too, and keeps the rest" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const io = testing.io;
    const built = "/src/Gasho.Daemon/target/release/gasho-daemon";
    const installed = "/h/d/current/gasho-daemon";
    // No file yet, nor its folder: written without a backup.
    const file = try e.path(".claude/settings.json");
    try testing.expectEqualStrings("", try hooks.installHooks(a, io, file, built, 7741, &e.why));
    const first = try e.read(file);
    try testing.expectStringStartsWith(first, "{\n  \"hooks\": {\n    \"SessionEnd\": [");
    try testing.expectStringEndsWith(first, "}\n");
    try testing.expectEqual(@as(usize, 9), (try hooks.installedHookEvents(a, first, 7741, .command)).len);
    try testing.expectEqual(@as(usize, 0), (try hooks.installedHookEvents(a, first, 7742, .command)).len);
    // Someone else's hooks and setting stay; Gasho's earlier ones are replaced, not added to.
    var v = try e.parse(first);
    try json.put(a, &v, "model", .{ .string = "opus" });
    try insertFirst(a, &v, "Stop", "{\"hooks\":[{\"type\":\"command\",\"command\":\"say done\"}]}");
    var events = v.object.getPtr("hooks").?;
    try json.put(a, events, "PermissionRequest", try e.parse(
        "[{\"hooks\":[{\"type\":\"http\",\"url\":\"http://127.0.0.1:7741/hooks\",\"timeout\":3600,\"headers\":{\"x-gasho-secret\":\"s3\"}}]}]",
    ));
    try events.object.getPtr("PreToolUse").?.array.append(a, try e.parse(
        "{\"hooks\":[{\"type\":\"http\",\"url\":\"http://127.0.0.1:7741/hooks\"}]}",
    ));
    const written = try js.stringifyPretty(a, v);
    try fs.write(io, file, written, .{});
    const backup = try hooks.installHooks(a, io, file, installed, 7741, &e.why);
    try testing.expect(std.mem.find(u8, backup, "settings.json.gasho-backup-") != null);
    try testing.expectEqualStrings(written, try e.read(backup));
    const text = try e.read(file);
    const after = try e.parse(text);
    try testing.expectEqualStrings("opus", after.get("model").?.string);
    const stop = groupsOf(after, "Stop");
    try testing.expectEqual(@as(usize, 2), stop.len);
    try testing.expectEqualStrings("say done", firstCommand(stop[0]));
    try testing.expectEqualStrings(try hooks.relayCommand(a, installed, 7741), firstCommand(stop[1]));
    try expectOurs(&e, after, try hooks.hooksConfig(a, installed, 7741));
    try testing.expectEqual(@as(usize, 0), (try hooks.installedHookEvents(a, text, 7741, .http)).len);
    try testing.expect(std.mem.find(u8, text, "s3") == null);
}

test "relay_programs gives the program of each relay's hook, unquoted" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    var h = try hooks.hooksConfig(a, "/h/it's/gasho-daemon", 7741);
    try json.put(a, &h, "Stop", (try hooks.hooksConfig(a, "/other/gasho-daemon", 7741)).get("Stop").?);
    try json.put(a, &h, "Notification", (try hooks.hooksConfig(a, "/third", 7742)).get("Notification").?);
    const text = try js.stringify(a, try json.from(a, .{ .hooks = h }));
    const got = try hooks.relayPrograms(a, text, 7741);
    try testing.expectEqual(@as(usize, 2), got.len);
    try testing.expectEqualStrings("/h/it's/gasho-daemon", got[0]);
    try testing.expectEqualStrings("/other/gasho-daemon", got[1]);
    const http = try js.stringify(a, try json.from(a, .{ .hooks = try hooks.httpHooksConfig(a, 7741, null) }));
    try testing.expectEqual(@as(usize, 0), (try hooks.relayPrograms(a, http, 7741)).len);
    try testing.expectEqual(@as(usize, 0), (try hooks.relayPrograms(a, "not json", 7741)).len);
}

/// Makes the folder `dir` with a gasho-daemon that prints `usage` as its usage, as `help` makes it.
fn versionWith(e: *Env, dir: []const u8, usage: []const u8) !void {
    try fs.makeDirs(testing.io, dir, 0o700);
    const script = try std.fmt.allocPrint(e.a(), "#!/bin/sh\ncat >&2 <<'EOF'\n{s}\nEOF\nexit 1\n", .{usage});
    try util.writeProgram(testing.io, try std.fmt.allocPrint(e.a(), "{s}/gasho-daemon", .{dir}), script);
}

test "a version relays when its usage lists hooks relay" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const io = testing.io;
    const new = try e.path("new");
    try versionWith(&e, new, "  hooks install [--settings FILE]\n  hooks relay URL   pass a hook");
    try testing.expect(try hooks.versionRelays(a, io, new));
    // 1.11 and before.
    const old = try e.path("old");
    try versionWith(&e, old, "  hooks install [--settings FILE]");
    try testing.expect(!try hooks.versionRelays(a, io, old));
    // The TypeScript one (no gasho-daemon in the folder), or none.
    try testing.expect(!try hooks.versionRelays(a, io, e.tmp.path));
}

test "hooks_back_to_http puts the HTTP ones with the secret in place of the relays and keeps the rest" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const io = testing.io;
    // Kept with dotfiles: the link stays, the file it links to is written.
    const real = try e.path("dotfiles-settings.json");
    const file = try e.path("settings.json");
    try Io.Dir.cwd().symLink(io, real, file, .{});
    try testing.expect(try hooks.hooksBackToHttp(a, io, file, 7741, "s3", &e.why) == null);
    _ = try hooks.installHooks(a, io, file, "/h/d/current/gasho-daemon", 7741, &e.why);
    var v = try e.parse(try e.read(file));
    try json.put(a, &v, "model", .{ .string = "opus" });
    try insertFirst(a, &v, "Stop", "{\"hooks\":[{\"type\":\"command\",\"command\":\"say done\"}]}");
    const written = try js.stringifyPretty(a, v);
    try fs.write(io, real, written, .{});
    const backup = (try hooks.hooksBackToHttp(a, io, file, 7741, "s3", &e.why)).?;
    try testing.expectEqualStrings(written, try e.read(backup));
    var buf: [4096]u8 = undefined;
    _ = try Io.Dir.cwd().readLink(io, file, &buf);
    const text = try e.read(real);
    const after = try e.parse(text);
    try testing.expectEqualStrings("opus", after.get("model").?.string);
    try testing.expectEqualStrings("say done", firstCommand(groupsOf(after, "Stop")[0]));
    const http = try hooks.httpHooksConfig(a, 7741, "s3");
    const handler = http.get("Stop").?.array.items[0].get("hooks").?.array.items[0];
    try testing.expectEqualStrings("s3", handler.get("headers").?.get("x-gasho-secret").?.string);
    try expectOurs(&e, after, http);
    try testing.expectEqual(@as(usize, 0), (try hooks.installedHookEvents(a, text, 7741, .command)).len);
    // HTTP ones already: nothing to do, and no backup.
    try testing.expect(try hooks.hooksBackToHttp(a, io, file, 7741, "s3", &e.why) == null);
}

const Logged = struct {
    a: Allocator,
    lines: std.ArrayList([]const u8) = .empty,

    fn call(ctx: ?*anyopaque, text: []const u8) void {
        const l: *Logged = @ptrCast(@alignCast(ctx.?));
        l.lines.append(l.a, l.a.dupe(u8, text) catch unreachable) catch unreachable;
    }

    fn logger(l: *Logged) hooks.Logger {
        return .{ .ctx = l, .call = call };
    }
};

fn switchTo(e: *Env, versions: hooks.Versions, version: []const u8) !void {
    Io.Dir.cwd().deleteFile(testing.io, versions.current) catch {};
    const target = try std.fmt.allocPrint(e.a(), "{s}/{s}", .{ versions.versions, version });
    try Io.Dir.cwd().symLink(testing.io, target, versions.current, .{});
}

// Gone back (or updated) to a version without `hooks relay`: its hooks would fail at each hook, so they are the HTTP
// ones again; to one with it, they stay.
test "the hooks go back to HTTP when current goes to a version without the relay" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const io = testing.io;
    const versions: hooks.Versions = .{ .versions = try e.path("versions"), .current = try e.path("current") };
    try versionWith(&e, try e.path("versions/1.11.2"), "  hooks install [--settings FILE]");
    try versionWith(&e, try e.path("versions/1.12.0"), "  hooks relay URL");
    const file = try e.path("settings.json");
    _ = try hooks.installHooks(a, io, file, try e.path("current/gasho-daemon"), 7741, &e.why);
    var logged: Logged = .{ .a = a };
    try switchTo(&e, versions, "1.12.0");
    hooks.fitHooks(a, io, versions, file, 7741, null, logged.logger());
    try testing.expectEqual(@as(usize, 9), (try hooks.installedHookEvents(a, try e.read(file), 7741, .command)).len);
    try testing.expectEqual(@as(usize, 0), logged.lines.items.len);
    try switchTo(&e, versions, "1.11.2");
    hooks.fitHooks(a, io, versions, file, 7741, "s3", logged.logger());
    const text = try e.read(file);
    try testing.expectEqual(@as(usize, 0), (try hooks.installedHookEvents(a, text, 7741, .command)).len);
    try testing.expectEqual(@as(usize, 9), (try hooks.installedHookEvents(a, text, 7741, .http)).len);
    try testing.expect(std.mem.find(u8, text, "s3") != null);
    try testing.expectStringStartsWith(logged.lines.items[0], "1.11.2 has no `hooks relay`");
}

// Not in hooks.rs as a test of its own (replace_http_hooks is tested through the daemon).
test "replace_http_hooks makes the HTTP ones relays, once" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const io = testing.io;
    const file = try e.path("settings.json");
    var logged: Logged = .{ .a = a };
    const http = try js.stringify(a, try json.from(a, .{ .hooks = try hooks.httpHooksConfig(a, 7741, null) }));
    try fs.write(io, file, http, .{});
    hooks.replaceHttpHooks(a, io, file, "", 7741, logged.logger());
    try testing.expectEqualStrings(
        "could not replace the HTTP hooks: could not tell where this gasho-daemon is, to write it into the hooks",
        logged.lines.items[0],
    );
    hooks.replaceHttpHooks(a, io, file, "/h/gasho-daemon", 7741, logged.logger());
    hooks.replaceHttpHooks(a, io, file, "/h/gasho-daemon", 7741, logged.logger());
    try testing.expectEqual(@as(usize, 2), logged.lines.items.len);
    try testing.expectEqual(@as(usize, 9), (try hooks.installedHookEvents(a, try e.read(file), 7741, .command)).len);
}

// The hooks' command: what the hook server answers it is what Claude Code reads; it sends the secret, and gives nothing
// back when the server refuses it or is away.
test "the relay passes a hook and its answer with the secret" {
    var e: Env = try .init();
    defer e.deinit();
    const a = e.a();
    const io = testing.io;
    var fake: Fake = .{ .how = .answer_hooks, .answer = allow };
    defer fake.deinit();
    const socket = try hooks.hookSocketOf(a, e.tmp.path, 7741);
    const server = try e.start(socket, "s3", fake.on());
    defer server.stop();
    try testing.expectEqualStrings(allow, hooks.relay(a, io, socket, permission_hook, "s3").?);
    try testing.expectEqualStrings("", hooks.relay(a, io, socket, stop_hook, "s3").?);
    try testing.expectEqual(@as(usize, 2), fake.count());
    try testing.expectEqualStrings(stop_hook, fake.got.items[1]);
    // Without the secret: refused (401), and not passed on.
    try testing.expect(hooks.relay(a, io, socket, "{}", null) == null);
    try testing.expectEqual(@as(usize, 2), fake.count());
    try testing.expect(hooks.relay(a, io, try hooks.hookSocketOf(a, e.tmp.path, 7811), "{}", null) == null);
    // With a time limit, as the trial asks the socket.
    const probed = try hooks.request(a, io, socket, "GET /", "", null, .fromSeconds(5), &e.why);
    try testing.expectEqual(@as(u16, 404), probed.status);
}

test "a reply given up while a hook is handled waits for that hook's answer" {
    var deferred: hooks.Deferred = .{};
    const reply = try hooks.Reply.create(testing.allocator);
    hooks.Deferred.current = &deferred;
    try testing.expect(reply.send(testing.io, null));
    hooks.Deferred.current = null;
    try testing.expect(!reply.event.isSet());
    // The sender's share is still held: this is the connection's.
    try testing.expectEqual(@as(u8, 2), reply.refs.load(.monotonic));
    deferred.flush(testing.io, testing.allocator);
    try testing.expect(reply.event.isSet());
    try testing.expectEqual(@as(u8, 1), reply.refs.load(.monotonic));
    reply.refs.store(0, .monotonic);
    testing.allocator.destroy(reply);
}
