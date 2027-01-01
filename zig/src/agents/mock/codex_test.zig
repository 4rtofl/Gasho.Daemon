// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of codex.zig (those of mock_agents/codex.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const testing = std.testing;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const p = @import("../../proto/protocol.zig");
const Why = @import("../../base/why.zig").Why;
const codex_rpc = @import("../../codex/rpc.zig");
const codex_map = @import("../../codex/map.zig");
const sessions_thread = @import("../../codex/sessions_thread.zig");
const sessions_kept = @import("../../codex/sessions_kept.zig");
const awaiting = @import("../../session/awaiting.zig");
const session_args = @import("../../session/session_args.zig");
const steps = @import("../../session/steps.zig");
const mcp = @import("../../visual/mcp.zig");
const codex = @import("codex.zig");
const login = @import("login.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const orchestration = @import("orchestration.zig");
const Value = json.Value;
const Server = codex.Server;
const io = testing.io;
const t_ = scenario.testing_;

fn str(v: Value, key: []const u8) []const u8 {
    return Value.asString(v.get(key)) orelse "";
}

fn at(v: Value, path: []const []const u8) Value {
    var x = v;
    for (path) |k| x = x.get(k) orelse return .null;
    return x;
}

fn contains(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

fn items(v: Value) []const Value {
    return Value.asArray(v) orelse &.{};
}

/// What the app-server on stdio answered to `lines`, after its logins ended: a message a line.
fn stdio(a: Allocator, lines: []const u8, who: ?login.Account) ![]const Value {
    var out: Io.Writer.Allocating = .init(a);
    var server: codex.Stdio = .init(testing.allocator, io, &out.writer, who);
    defer server.deinit();
    var input: Io.Reader = .fixed(lines);
    try server.run(&input);
    server.join();
    var got: std.ArrayList(Value) = .empty;
    var it = std.mem.tokenizeScalar(u8, out.written(), '\n');
    while (it.next()) |l| try got.append(a, try json.parse(a, l));
    return got.items;
}

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,

    fn init() !Fixture {
        return .{ .arena = .init(testing.allocator), .dir = try .init(io, testing.allocator, "gc") };
    }

    fn deinit(f: *Fixture) void {
        f.arena.deinit();
        f.dir.deinit();
    }

    fn account(f: *Fixture) !struct { mocks: []const u8, dir: []const u8, who: login.Account } {
        const a = f.arena.allocator();
        const mocks = try f.dir.join(a, "mock-agents");
        const dir = try f.dir.join(a, "mock-agents/accounts/codex/0f8fad5b-d9cb-469f-a165-70867728950e");
        try fs.makeDirs(io, dir, 0o777);
        return .{ .mocks = mocks, .dir = dir, .who = try .of(a, io, .codex, mocks, dir) };
    }
};

test "a_login_with_a_device_code_ends_by_itself_and_logs_the_account_of_codex_home_in" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const acc = try f.account();
    const read = "{\"id\":1,\"method\":\"account/read\",\"params\":{}}";
    const before = try stdio(a, read, acc.who);
    // Read by gasho-daemon as "login required" (accounts.rs, codex_state_of).
    try testing.expect(before[0].get("result").?.eql(try json.parse(a, "{\"account\":null,\"requiresOpenaiAuth\":true}")));
    const start = "{\"id\":2,\"method\":\"account/login/start\",\"params\":{\"type\":\"chatgptDeviceCode\"}}";
    const said = try stdio(a, start, acc.who);
    const got = said[0].get("result").?;
    try testing.expectEqualStrings("https://example.com/gasho-mock-login?agent=codex", str(got, "verificationUrl"));
    try testing.expect(std.mem.startsWith(u8, str(got, "userCode"), "MOCK-"));
    try testing.expectEqualStrings("account/login/completed", str(said[1], "method"));
    try testing.expectEqualStrings(str(got, "loginId"), str(said[1].get("params").?, "loginId"));
    try testing.expect(said[1].get("params").?.get("success").?.bool);
    var d = try Io.Dir.cwd().openDir(io, acc.dir, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    try testing.expectEqualStrings("auth.json", (try it.next(io)).?.name);
    try testing.expect(try it.next(io) == null);
    const after = try stdio(a, read ++ "\n{\"id\":3,\"method\":\"account/rateLimits/read\",\"params\":null}", acc.who);
    const me = at(after[0], &.{ "result", "account" });
    try testing.expectEqualStrings("codex-1@example.com", str(me, "email"));
    try testing.expectEqualStrings("pro", str(me, "planType"));
    // Its usage is its own, not "home"'s.
    const home = try stdio(a, "{\"id\":1,\"method\":\"account/rateLimits/read\"}", null);
    try testing.expect(!at(after[1], &.{ "result", "rateLimits", "primary" }).eql(at(home[0], &.{ "result", "rateLimits", "primary" })));
}

/// Lines sent one by one, as a reader.
const Lines = struct {
    mutex: Io.Mutex = .init,
    ready: Io.Condition = .init,
    queued: std.ArrayList([]const u8) = .empty,
    ended: bool = false,
    rest: []const u8 = "",
    reader: Io.Reader,
    buffer: [1024]u8 = undefined,

    fn init(l: *Lines) void {
        l.* = .{ .reader = undefined };
        l.reader = .{ .vtable = &.{ .stream = stream }, .buffer = &l.buffer, .seek = 0, .end = 0 };
    }

    fn send(l: *Lines, a: Allocator, line: ?[]const u8) !void {
        l.mutex.lockUncancelable(io);
        defer l.mutex.unlock(io);
        if (line) |x| try l.queued.append(a, x) else l.ended = true;
        l.ready.signal(io);
    }

    fn stream(r: *Io.Reader, w: *Io.Writer, limit: Io.Limit) Io.Reader.StreamError!usize {
        const l: *Lines = @alignCast(@fieldParentPtr("reader", r));
        if (l.rest.len == 0) {
            l.mutex.lockUncancelable(io);
            defer l.mutex.unlock(io);
            while (l.queued.items.len == 0 and !l.ended) l.ready.waitUncancelable(io, &l.mutex);
            if (l.queued.items.len == 0) return error.EndOfStream;
            l.rest = l.queued.orderedRemove(0);
        }
        const n = try w.write(limit.sliceConst(l.rest));
        l.rest = l.rest[n..];
        return n;
    }
};

/// A writer another thread may look at.
const Seen = struct {
    mutex: Io.Mutex = .init,
    text: std.ArrayList(u8) = .empty,
    arena: Allocator,
    writer: Io.Writer,

    fn init(s: *Seen, a: Allocator) void {
        s.* = .{ .arena = a, .writer = .{ .vtable = &.{ .drain = drain }, .buffer = &.{} } };
    }

    fn drain(w: *Io.Writer, data: []const []const u8, splat: usize) Io.Writer.Error!usize {
        const s: *Seen = @alignCast(@fieldParentPtr("writer", w));
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        var n: usize = 0;
        for (data, 0..) |d, i| {
            const times: usize = if (i == data.len - 1) splat else 1;
            for (0..times) |_| {
                s.text.appendSlice(s.arena, d) catch return error.WriteFailed;
                n += d.len;
            }
        }
        return n;
    }

    fn get(s: *Seen, a: Allocator) ![]const u8 {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        return a.dupe(u8, s.text.items);
    }
};

fn runStdio(server: *codex.Stdio, input: *Io.Reader) void {
    server.run(input) catch {};
}

test "a_login_given_up_does_not_log_in" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const acc = try f.account();
    var shared: std.heap.ArenaAllocator = .init(testing.allocator);
    defer shared.deinit();
    var out: Seen = undefined;
    out.init(shared.allocator());
    var input: Lines = undefined;
    input.init();
    var server: codex.Stdio = .init(testing.allocator, io, &out.writer, acc.who);
    defer server.deinit();
    const thread = try std.Thread.spawn(.{}, runStdio, .{ &server, &input.reader });
    // The id of the login is made in it: the one given up is that of a pipe that answers first.
    try input.send(a, "{\"id\":1,\"method\":\"account/login/start\",\"params\":{\"type\":\"chatgptDeviceCode\"}}\n");
    const id = while (true) {
        const text = try out.get(a);
        if (std.mem.findScalar(u8, text, '\n')) |end| break str((try json.parse(a, text[0..end])).get("result").?, "loginId");
        try io.sleep(.fromMilliseconds(5), .awake);
    };
    try input.send(a, try std.fmt.allocPrint(a, "{{\"id\":2,\"method\":\"account/login/cancel\",\"params\":{{\"loginId\":\"{s}\"}}}}\n", .{id}));
    try input.send(a, null);
    thread.join();
    server.join();
    const text = try out.get(a);
    try testing.expect(contains(text, "\"status\":\"canceled\""));
    try testing.expect(!contains(text, "account/login/completed"));
    try testing.expect(try acc.who.identity(a, io) == null);
}

/// What was heard from the server: a method and its params.
const Said = struct { method: []const u8, params: Value };

/// Answers a request of the server's (its id, method and params).
const Respond = *const fn (ctx: *anyopaque, a: Allocator, id: Value, method: []const u8, params: Value) Value;

/// A server of the mock on a socket in a new folder, and a connection to it as gasho-daemon's, which allows every
/// command (or none) and keeps what it heard.
const Connected = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    server: *Server,
    listener: Io.net.Server,
    socket: []const u8,
    group: Io.Group = .init,
    rpc_group: Io.Group = .init,
    rpc: *codex_rpc.Rpc,
    mutex: Io.Mutex = .init,
    /// Holds what was heard.
    heard_arena: std.heap.ArenaAllocator,
    log: std.ArrayList(Said) = .empty,
    allow: bool,
    respond: ?Respond = null,
    respond_ctx: *anyopaque = undefined,

    fn start(allow: bool) !*Connected {
        const c = try testing.allocator.create(Connected);
        c.* = .{
            .arena = .init(testing.allocator),
            .heard_arena = .init(testing.allocator),
            .dir = try .init(io, testing.allocator, "gc"),
            .server = undefined,
            .listener = undefined,
            .socket = undefined,
            .rpc = undefined,
            .allow = allow,
        };
        const a = c.arena.allocator();
        c.socket = try c.dir.join(a, "s.sock");
        const address = try Io.net.UnixAddress.init(c.socket);
        c.listener = try address.listen(io, .{});
        c.server = try Server.create(testing.allocator, io, try codex.storeOf(a, c.dir.path));
        try c.group.concurrent(io, Server.accept, .{ c.server, &c.listener });
        const got = try codex_rpc.Rpc.connect(testing.allocator, io, &c.rpc_group, a, c.socket, "1", .{ .ctx = c, .call = handle });
        c.rpc = got.ok;
        return c;
    }

    fn deinit(c: *Connected) void {
        c.rpc.close();
        c.rpc_group.cancel(io);
        c.rpc.unref();
        c.group.cancel(io);
        c.server.destroy();
        c.listener.deinit(io);
        c.dir.deinit();
        c.heard_arena.deinit();
        c.arena.deinit();
        testing.allocator.destroy(c);
    }

    fn handle(ctx: *anyopaque, rpc: *codex_rpc.Rpc, incoming: codex_rpc.Incoming) void {
        const c: *Connected = @ptrCast(@alignCast(ctx));
        switch (incoming) {
            .notification => |n| c.keep(n.method, n.params),
            .request => |r| {
                var arena: std.heap.ArenaAllocator = .init(testing.allocator);
                defer arena.deinit();
                const a = arena.allocator();
                const answer = if (c.respond) |respond|
                    respond(c.respond_ctx, a, r.id, r.method, r.params)
                else
                    json.parse(a, if (c.allow) "{\"decision\":\"accept\"}" else "{\"decision\":\"decline\"}") catch return;
                c.keep(r.method, r.params);
                rpc.respond(a, r.id, answer);
            },
            .closed => {},
        }
    }

    fn keep(c: *Connected, method: []const u8, params: Value) void {
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        const a = c.heard_arena.allocator();
        const text = a.dupe(u8, json.stringifyAlloc(a, params) catch return) catch return;
        c.log.append(a, .{
            .method = a.dupe(u8, method) catch return,
            .params = json.parse(a, text) catch return,
        }) catch return;
    }

    fn heard(c: *Connected) ![]const Said {
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        return c.arena.allocator().dupe(Said, c.log.items);
    }

    /// A request, with the params as JSON text; its result.
    fn request(c: *Connected, method: []const u8, params: []const u8) !Value {
        const a = c.arena.allocator();
        return switch (try c.rpc.request(a, method, try json.parse(a, params))) {
            .ok => |v| try json.parse(a, try json.stringifyAlloc(a, v)),
            .err => error.Refused,
        };
    }

    fn requestValue(c: *Connected, method: []const u8, params: anytype) !Value {
        const a = c.arena.allocator();
        return c.request(method, try json.stringifyAlloc(a, try json.from(a, params)));
    }

    /// A new thread in `cwd`: its id.
    fn newThread(c: *Connected, cwd: []const u8) ![]const u8 {
        const t = try c.requestValue("thread/start", .{ .cwd = cwd });
        return str(t.get("thread").?, "id");
    }

    fn startTurn(c: *Connected, id: []const u8, text: []const u8) !Value {
        return c.requestValue("turn/start", .{ .threadId = id, .input = .{.{ .type = "text", .text = text }} });
    }

    fn idleAfter(c: *Connected, n: usize) !void {
        for (0..500) |_| {
            var idles: usize = 0;
            for (try c.heard()) |s| {
                if (std.mem.eql(u8, s.method, "thread/status/changed") and std.mem.eql(u8, str(at(s.params, &.{"status"}), "type"), "idle")) idles += 1;
            }
            if (idles >= n) return;
            try io.sleep(.fromMilliseconds(20), .awake);
        }
        return error.TheTurnDidNotEnd;
    }

    /// A thread of the mock, and a turn of `text` in it, to its end; the thread's id.
    fn turnOf(c: *Connected, text: []const u8) ![]const u8 {
        const id = try c.newThread("/w");
        _ = try c.startTurn(id, text);
        try c.idleAfter(1);
        return id;
    }

    /// The messages of the items that have ended.
    fn texts(c: *Connected) ![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (try c.heard()) |s| {
            if (!std.mem.eql(u8, s.method, "item/completed")) continue;
            const item = at(s.params, &.{"item"});
            if (std.mem.eql(u8, str(item, "type"), "agentMessage")) try out.append(c.arena.allocator(), str(item, "text"));
        }
        return out.items;
    }

    fn lastText(c: *Connected) ![]const u8 {
        const all = try c.texts();
        return all[all.len - 1];
    }

    /// The first thing heard of `method`.
    fn first(c: *Connected, method: []const u8) !?Value {
        for (try c.heard()) |s| if (std.mem.eql(u8, s.method, method)) return s.params;
        return null;
    }

    fn statuses(c: *Connected, id: []const u8) ![]const u8 {
        const turns = try c.requestValue("thread/turns/list", .{ .threadId = id, .sortDirection = "asc", .limit = @as(i64, 100) });
        var out: std.ArrayList([]const u8) = .empty;
        for (items(turns.get("data").?)) |t| try out.append(c.arena.allocator(), str(t, "status"));
        return std.mem.join(c.arena.allocator(), " ", out.items);
    }
};

test "a_turn_streams_its_answer_runs_a_command_counts_its_tokens_and_ends_idle" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    const t = try c.requestValue("thread/start", .{ .cwd = "/w" });
    const id = str(t.get("thread").?, "id");
    try testing.expectEqualStrings("idle", str(at(t, &.{ "thread", "status" }), "type"));
    const started = try c.startTurn(id, "こんにちは");
    try testing.expect(at(started, &.{ "turn", "id" }) == .string);
    try c.idleAfter(1);
    const heard = try c.heard();
    for ([_][]const u8{ "turn/started", "item/agentMessage/delta", "item/completed", "thread/tokenUsage/updated", "turn/completed" }) |want| {
        for (heard) |s| {
            if (std.mem.eql(u8, s.method, want)) break;
        } else return error.TestUnexpectedResult;
    }
    const listed = try c.requestValue("thread/items/list", .{ .threadId = id });
    var types: std.ArrayList([]const u8) = .empty;
    for (items(listed.get("data").?)) |i| try types.append(a, str(i.get("item").?, "type"));
    try testing.expectEqualStrings("userMessage agentMessage commandExecution agentMessage", try std.mem.join(a, " ", types.items));
    try testing.expectEqualStrings("completed", try c.statuses(id));
}

test "a_command_that_asks_waits_for_the_answer_and_a_refusal_ends_the_turn_without_it" {
    const c = try Connected.start(false);
    defer c.deinit();
    _ = try c.turnOf("許可を求めて");
    const asked = (try c.first("item/commandExecution/requestApproval")).?;
    try testing.expectEqualStrings(t_.askedCommand(), str(asked, "command"));
    var waiting = false;
    var declined = false;
    for (try c.heard()) |s| {
        if (std.mem.eql(u8, s.method, "thread/status/changed")) {
            const flags = items(at(s.params, &.{ "status", "activeFlags" }));
            if (flags.len == 1 and std.mem.eql(u8, Value.asString(flags[0]) orelse "", "waitingOnApproval")) waiting = true;
        }
        if (std.mem.eql(u8, s.method, "item/completed") and std.mem.eql(u8, str(at(s.params, &.{"item"}), "status"), "declined")) declined = true;
    }
    try testing.expect(waiting and declined);
    try testing.expectEqualStrings(scenario.DECLINED_TEXT, try c.lastText());
}

test "an_error_fails_the_turn_with_its_message" {
    const c = try Connected.start(true);
    defer c.deinit();
    _ = try c.turnOf("エラーを");
    const done = (try c.first("turn/completed")).?;
    try testing.expectEqualStrings("failed", str(at(done, &.{"turn"}), "status"));
    try testing.expectEqualStrings(t_.failMessage(), str(at(done, &.{ "turn", "error" }), "message"));
}

test "the_sample_conversation_is_listed_for_its_folder_and_read_back_whole" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    var why: Why = .{};
    try (try codex.storeOf(a, c.dir.path)).save(a, io, try scenario.sampleConversation(a, "sample-codex", "/w", util.nowMs(), .codex), &why);
    const list = try c.requestValue("thread/list", .{ .cwd = "/w", .limit = @as(i64, 50) });
    const one = items(list.get("data").?)[0];
    try testing.expectEqualStrings("sample-codex", str(one, "id"));
    try testing.expectEqualStrings(scenario.SAMPLE_TITLE, str(one, "name"));
    const other = try c.requestValue("thread/list", .{ .cwd = "/x", .limit = @as(i64, 50) });
    try testing.expectEqual(0, items(other.get("data").?).len);
    const resumed = try c.requestValue("thread/resume", .{ .threadId = "sample-codex", .excludeTurns = true });
    try testing.expectEqualStrings("/w", str(resumed.get("thread").?, "cwd"));
    try testing.expectEqualStrings("completed completed completed completed failed", try c.statuses("sample-codex"));
    const missing = try c.rpc.request(a, "thread/resume", try json.parse(a, "{\"threadId\":\"nope\"}"));
    try testing.expect(contains(missing.err.message(), "no rollout found"));
}

// 4rtofl/Gasho.Daemon#537: a turn stopped with its app-server was read as one still going on, which no thread did.
test "a_turn_left_by_an_app_server_that_ended_is_read_as_interrupted_and_the_others_as_they_ended" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    var left = try scenario.sampleConversation(a, "left", "/w", util.nowMs(), .codex);
    const last = &left.turns.items[left.turns.items.len - 1];
    last.outcome = .inProgress;
    last.@"error" = null;
    last.completed_ms = null;
    const turn = last.id;
    var why: Why = .{};
    const store = try codex.storeOf(a, c.dir.path);
    try store.save(a, io, left, &why);
    const resumed = try c.requestValue("thread/resume", .{ .threadId = "left", .excludeTurns = true });
    try testing.expectEqualStrings("idle", str(at(resumed, &.{ "thread", "status" }), "type"));
    try testing.expectEqualStrings("completed completed completed completed interrupted", try c.statuses("left"));

    // The one an app-server works in goes on.
    const server = try Server.create(testing.allocator, io, store);
    defer server.destroy();
    var cancel: std.atomic.Value(bool) = .init(false);
    try server.running.put(server.arena.allocator(), "left", .{ .turn = turn, .cancel = &cancel });
    const read = (try server.load(a, "left")).ok;
    try testing.expectEqual(scenario.Outcome.inProgress, read.turns.items[read.turns.items.len - 1].outcome);
}

// The script of the steps: set_steps is an mcpToolCall of the server gasho, which gasho-daemon names
// mcp__gasho__set_steps, with the list as its input.
test "set_steps_is_a_call_of_gashos_mcp_server_that_gasho_daemon_names_as_claude_code_does" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const turn = try scenario.sampleTurn(a, "工程に分けて", 0, "t1", 0, .codex);
    var calls: std.ArrayList(Value) = .empty;
    for (try codex.itemsOf(a, &turn, "/w")) |i| if (std.mem.eql(u8, str(i, "type"), "mcpToolCall")) try calls.append(a, i);
    try testing.expectEqual(4, calls.items.len);
    const call = (try codex_map.toolOf(a, calls.items[0])).?;
    try testing.expectEqualStrings("mcp__gasho__set_steps", call.name);
    try testing.expect(call.input.eql(t_.setStepsInput(0)));
    try testing.expectEqualStrings("completed", str(calls.items[0], "status"));
    const first = items(at(calls.items[0], &.{ "result", "content" }))[0];
    try testing.expectEqualStrings((try steps.answer(a, t_.setStepsInput(0))).text, str(first, "text"));
}

// "/" lists the scenarios that Codex offers, as gasho-daemon reads skills/list, with their names and descriptions; a
// file added to the scenarios is listed too.
test "skills_list_gives_the_scenarios_of_codex_as_gasho_daemon_lists_them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const scenarios = try t_.with(a, &.{t_.ADDED});
    const listed = try codex.skillsList(a, scenarios, try json.parse(a, "{\"cwds\":[\"/w\"]}"));
    try testing.expectEqualStrings("/w", str(items(listed.get("data").?)[0], "cwd"));
    const got = try codex_map.skillsOf(a, listed);
    // compact comes first, as Codex's own.
    try testing.expectEqualStrings("compact", got[0].name);
    const offered = try scenarios.offered(a, .codex);
    try testing.expectEqual(offered.len, got.len - 1);
    var hello = false;
    for (got[1..], 0..) |skill, i| {
        if (i > 0) try testing.expect(std.mem.lessThan(u8, got[i].name, skill.name));
        for (offered) |s| {
            if (std.mem.eql(u8, try s.command(a), skill.name)) {
                try testing.expectEqualStrings(try s.listed(a), skill.description.?);
                break;
            }
        } else return error.TestUnexpectedResult;
        if (std.mem.eql(u8, skill.name, "mock:hello")) hello = true;
    }
    try testing.expect(hello);
}

// A scenario chosen from "/" goes to turn/start as gasho-daemon sends it: its text as typed, and the skill.
test "a_scenario_chosen_from_the_slash_runs_with_the_skill_that_gasho_daemon_gives_turn_start" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    const id = try c.newThread("/w");
    const listed = try c.requestValue("skills/list", .{ .cwds = .{"/w"} });
    const text = "/mock:error";
    const name = codex_map.slashName(text).?;
    const path = codex_map.skillPath(listed, name).?;
    const input = try codex_map.skillInput(a, text, &.{}, name, path);
    _ = try c.requestValue("turn/start", .{ .threadId = id, .input = input });
    try c.idleAfter(1);
    const done = (try c.first("turn/completed")).?;
    try testing.expectEqualStrings(t_.failMessage(), str(at(done, &.{ "turn", "error" }), "message"));
    // The skill chooses, whatever the text says.
    const other = try codex_map.skillInput(a, "長い返事を", &.{}, "mock:error", path);
    _ = try c.requestValue("turn/start", .{ .threadId = id, .input = other });
    try c.idleAfter(2);
    var failed: usize = 0;
    for (try c.heard()) |s| {
        if (std.mem.eql(u8, s.method, "turn/completed") and std.mem.eql(u8, str(at(s.params, &.{"turn"}), "status"), "failed")) failed += 1;
    }
    try testing.expectEqual(2, failed);
}

const Cards = struct {
    arena: std.heap.ArenaAllocator,
    decision: p.PermissionDecision,
    first: ?p.PermissionRequestInfo = null,

    fn respond(ctx: *anyopaque, a: Allocator, id: Value, method: []const u8, params: Value) Value {
        const cards: *Cards = @ptrCast(@alignCast(ctx));
        const kept = cards.arena.allocator();
        const r = (codex_map.requestOf(kept, id, method, params, null, 0) catch @panic("oom")) orelse
            @panic("not a request Gasho shows");
        if (cards.first == null) cards.first = r.info;
        const picked = [_]p.Int{2};
        const answers = [_]p.QuestionAnswer{.{ .picked = &picked, .text = null }};
        var why: Why = .{};
        return codex_map.replyOf(a, r, cards.decision, &answers, &why) catch @panic("no reply");
    }
};

// The question is item/tool/requestUserInput: gasho-daemon shows it as Gasho's card of a question, and its answer (as
// gasho-daemon gives it) is what the turn goes on with; refused, the turn ends there.
test "the_question_is_requested_as_user_input_shown_as_gashos_card_and_its_answer_is_quoted_after_it" {
    for ([_]p.PermissionDecision{ .allow, .deny }) |decision| {
        const c = try Connected.start(true);
        defer c.deinit();
        var cards: Cards = .{ .arena = .init(testing.allocator), .decision = decision };
        defer cards.arena.deinit();
        c.respond_ctx = &cards;
        c.respond = Cards.respond;
        _ = try c.turnOf("/mock:question");
        const card = cards.first.?;
        try testing.expectEqualStrings("AskUserQuestion", card.tool_name);
        const q = card.questions.?[0];
        try testing.expectEqualStrings("調べたことを、どの形でまとめますか？", q.question);
        try testing.expectEqualStrings("まとめ方", q.header.?);
        try testing.expectEqual(3, q.options.len);
        var waiting = false;
        for (try c.heard()) |s| {
            if (!std.mem.eql(u8, s.method, "thread/status/changed")) continue;
            const flags = items(at(s.params, &.{ "status", "activeFlags" }));
            if (flags.len == 1 and std.mem.eql(u8, Value.asString(flags[0]) orelse "", "waitingOnUserInput")) waiting = true;
        }
        try testing.expect(waiting);
        const t = try c.texts();
        if (decision == .allow) {
            try testing.expect(std.mem.startsWith(u8, t[1], "「文章」でまとめます。"));
            try testing.expect(contains(t[t.len - 1], "答え：文章"));
        } else {
            try testing.expectEqualStrings(scenario.UNANSWERED_TEXT, t[t.len - 1]);
            try testing.expectEqual(2, t.len);
        }
    }
}

// The images: the PNG written in the thread's folder before the text that shows it, and nothing shown of it.
test "the_images_write_the_png_in_the_folder_of_the_thread_before_the_text" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    const work = try c.dir.join(a, "work");
    try fs.makeDirs(io, work, 0o777);
    const id = try c.newThread(work);
    _ = try c.startTurn(id, "画像を見せて");
    try c.idleAfter(1);
    try testing.expectEqualStrings(scenario.IMAGE, try fs.readFile(a, io, try c.dir.join(a, "work/gasho-mock/mock-image.png")));
    const t = try c.texts();
    try testing.expectEqual(1, t.len);
    try testing.expect(contains(t[0], "![モックが書いた 4 色の帯の画像](gasho-mock/mock-image.png)"));
}

// The wait is a commandExecution of `gasho-daemon session wait`, which gasho-daemon reads as the command the agent
// wrote (codex_sessions.rs) and takes as what the session waits for (daemon/awaiting.rs); then the long text.
test "the_wait_is_a_command_that_gasho_daemon_reads_as_session_wait" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    const thread = try c.turnOf("/mock:wait");
    var waits: std.ArrayList(awaiting.Wait) = .empty;
    var done: ?Value = null;
    for (try c.heard()) |s| {
        const item = at(s.params, &.{"item"});
        if (std.mem.eql(u8, s.method, "item/started") and std.mem.eql(u8, str(item, "type"), "commandExecution")) {
            if (sessions_thread.commandOf(a, item)) |command| if (try awaiting.waitOfCommand(a, command)) |w| try waits.append(a, w);
        }
        if (done == null and std.mem.eql(u8, s.method, "item/completed") and contains(str(item, "command"), "session wait")) done = item;
    }
    try testing.expectEqual(1, waits.items.len);
    try testing.expectEqualStrings("CI（ci.yml）の結果", waits.items[0].waits_for);
    try testing.expectEqualStrings("落ちたら直して push し直す", waits.items[0].then);
    try testing.expectEqualStrings("completed", str(done.?, "status"));
    try testing.expect(contains(str(done.?, "aggregatedOutput"), thread));
    var listed: usize = 0;
    var lines = std.mem.splitScalar(u8, try c.lastText(), '\n');
    while (lines.next()) |l| {
        if (std.mem.startsWith(u8, l, "- ")) listed += 1;
    }
    try testing.expect(listed >= 3);
}

// A command with a quote is wrapped as Codex wraps it, and read back whole.
test "a_command_is_wrapped_as_codex_wraps_it_and_unwrapped_whole" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "ls", "gasho-daemon session wait --for 'a b' --then \"c\"", "echo '$HOME' `x` \\" }) |command| {
        try testing.expectEqualStrings(command, (try codex_map.unwrapped(a, try codex.wrapped(a, command))).?);
    }
}

/// Gasho's MCP server as gasho-daemon gives it to a thread.
fn gashoMcp(screen_tools: bool, orchestration_tools: bool) session_args.GashoMcp {
    var tools = mcp.Tools.ALL;
    if (screen_tools) tools.screen = true;
    if (orchestration_tools) tools.orchestration = true;
    return .{ .program = "/g/gasho-daemon", .tools = tools };
}

/// The result of thread/start with the tools of `server`.
fn startWith(c: *Connected, server: session_args.GashoMcp) !Value {
    const a = c.arena.allocator();
    var params = try json.parse(a, "{\"cwd\":\"/w\"}");
    try server.addToCodex(a, &params);
    return c.request("thread/start", try json.stringifyAlloc(a, params));
}

// The screens: a thread given the screen tools in mcp_servers.gasho (thread/start) calls them over gasho-daemon's
// control socket with its key, as mcpToolCall items with the answer's content; a refusal fails the item and ends the
// turn. A thread given none says so.
test "the_screen_tools_go_to_the_control_socket_as_mcp_tool_calls_and_a_refusal_ends_the_turn" {
    var answers: std.heap.ArenaAllocator = .init(testing.allocator);
    defer answers.deinit();
    const ans = answers.allocator();
    const d = try screen.FakeDaemon.start(testing.allocator, io, &.{ try screen.FakeDaemon.shotAnswer(ans), try screen.FakeDaemon.refusedAnswer(ans, "利用者が断りました。") });
    defer d.deinit(testing.allocator, io);
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    const t = try startWith(c, gashoMcp(true, false).withScreen(d.env.key, d.env.socket));
    const id = str(t.get("thread").?, "id");
    _ = try c.startTurn(id, "/mock:screen-operate");
    try c.idleAfter(1);
    try testing.expectEqual(2, d.asked.items.len);
    try testing.expectEqualStrings("screen_screenshot", str(d.asked.items[0], "tool"));
    try testing.expectEqualStrings("screen_click", str(d.asked.items[1], "tool"));
    var calls: std.ArrayList(Value) = .empty;
    for (try c.heard()) |s| {
        const item = at(s.params, &.{"item"});
        if (std.mem.eql(u8, s.method, "item/completed") and std.mem.eql(u8, str(item, "type"), "mcpToolCall")) try calls.append(a, item);
    }
    try testing.expectEqualStrings("screen_screenshot", str(calls.items[0], "tool"));
    try testing.expectEqualStrings("completed", str(calls.items[0], "status"));
    try testing.expectEqualStrings("image", str(items(at(calls.items[0], &.{ "result", "content" }))[0], "type"));
    try testing.expect(try codex_map.toolFailed(a, calls.items[1]));
    try testing.expectEqualStrings(screen.REFUSED_TEXT, try c.lastText());

    // A thread given no screen tools.
    const other = try c.newThread("/w");
    _ = try c.startTurn(other, "/mock:screen");
    try c.idleAfter(2);
    try testing.expectEqual(2, d.asked.items.len);
    var last: []const u8 = "";
    for (try c.heard()) |s| {
        const item = at(s.params, &.{"item"});
        if (std.mem.eql(u8, s.method, "item/completed") and std.mem.eql(u8, str(s.params, "threadId"), other) and std.mem.eql(u8, str(item, "type"), "agentMessage")) last = str(item, "text");
    }
    try testing.expect(contains(last, "Gasho の画面の道具がありません"));
}

// 4rtofl/Gasho.Daemon#585
test "fast_plan_a_goal_and_the_orchestration_tools_are_switched_as_codexs_and_told" {
    const c = try Connected.start(true);
    defer c.deinit();
    const a = c.arena.allocator();
    const models = try codex_map.modelsOf(a, try c.request("model/list", "{}"));
    try testing.expect(models[0].fast);
    const t = try c.requestValue("thread/start", .{ .cwd = "/w" });
    const id = str(t.get("thread").?, "id");
    try testing.expectEqualStrings("default", str(t, "serviceTier"));
    try testing.expectEqualStrings("default", str(t.get("collaborationMode").?, "mode"));
    _ = try c.startTurn(id, "/mock:switches");
    try c.idleAfter(1);
    const first = try c.lastText();
    try testing.expect(contains(first, "- Plan：オフ\n- Fast：オフ\n- ゴール：なし\n- オーケストレーションの道具：なし"));

    _ = try c.requestValue("thread/settings/update", .{ .threadId = id, .serviceTier = codex_map.FAST_TIER });
    _ = try c.requestValue("thread/settings/update", .{ .threadId = id, .collaborationMode = .{ .mode = "plan", .settings = json.empty_object } });
    _ = try c.requestValue("thread/goal/set", .{ .threadId = id, .objective = "試験をすべて通す", .status = "active" });
    _ = try c.requestValue("thread/unsubscribe", .{ .threadId = id });
    // Loaded again with the tools, as gasho-daemon gives them to a thread that has started.
    var with = try json.from(a, .{ .threadId = id });
    try gashoMcp(false, true).withScreen("key", "/s").addToCodex(a, &with);
    const again = try c.request("thread/resume", try json.stringifyAlloc(a, with));
    try testing.expectEqualStrings(codex_map.FAST_TIER, str(again, "serviceTier"));
    try testing.expectEqualStrings("plan", str(again.get("collaborationMode").?, "mode"));
    _ = try c.startTurn(id, "/mock:switches");
    try c.idleAfter(2);
    try testing.expect(contains(try c.lastText(), "- Plan：オン\n- Fast：オン\n- ゴール：試験をすべて通す\n- オーケストレーションの道具：あり"));

    // It leaves Plan by itself, and tells so.
    _ = try c.startTurn(id, "/mock:leave-plan");
    try c.idleAfter(3);
    try testing.expect(contains(try c.lastText(), "- Plan：オフ\n- Fast：オン"));
    var settings: std.ArrayList(Value) = .empty;
    for (try c.heard()) |s| {
        if (std.mem.eql(u8, s.method, "thread/settings/updated")) try settings.append(a, s.params.get("threadSettings").?);
    }
    try testing.expectEqual(3, settings.items.len);
    try testing.expectEqualStrings("default", str(settings.items[2].get("collaborationMode").?, "mode"));
    try testing.expectEqual(.edit, sessions_kept.accessOfCodex(settings.items[2]));
}

// 4rtofl/Gasho.Daemon#501
test "the_orchestration_tools_go_to_the_control_socket_and_a_thread_without_them_gives_nothing" {
    var answers: std.heap.ArenaAllocator = .init(testing.allocator);
    defer answers.deinit();
    const replies = try orchestration.helpers.answers(answers.allocator());
    const d = try screen.FakeDaemon.start(testing.allocator, io, &replies);
    defer d.deinit(testing.allocator, io);
    {
        const c = try Connected.start(true);
        defer c.deinit();
        const t = try startWith(c, gashoMcp(false, true).withScreen(d.env.key, d.env.socket));
        // It may give work that changes files.
        try testing.expectEqual(.edit, sessions_kept.accessOfCodex(t));
        _ = try c.startTurn(str(t.get("thread").?, "id"), "/mock:orchestrate-ask");
        try c.idleAfter(1);
        try orchestration.helpers.checkTurn(d, try c.lastText());
    }
    const c = try Connected.start(true);
    defer c.deinit();
    _ = try c.turnOf("/mock:orchestrate-ask");
    try testing.expectEqualStrings(orchestration.NO_TOOLS_TEXT, try c.lastText());
}
