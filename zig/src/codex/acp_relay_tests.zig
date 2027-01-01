// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The relay (acp_relay/tests.rs), run in this process (Serving) over the stand-in for `agy acp` (fake_agy.zig), and
//! reached over its real socket: never the real agy. A gasho-daemon that goes away is a connection that detaches (or
//! ends), and the one that starts again is a new connection. The last two are daemon/tests/acp_relay.rs, with the
//! relay's `main` on a task of this process and a small shell script in place of the agent.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const proc = @import("../base/proc.zig");
const task = @import("../base/task.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const acp = @import("acp_rpc.zig");
const AcpRpc = acp.AcpRpc;
const relay = @import("acp_relay.zig");
const Relays = relay.Relays;
const RelayConfig = relay.RelayConfig;
const Speaks = relay.Speaks;
const fake = @import("fake_agy.zig");
const FakeAgy = fake.FakeAgy;
const until = fake.until;
const object = fake.object;
const Heard = @import("acp_rpc_tests.zig").Heard;

const Value = json.Value;

/// A relay's launch that runs the relay in this process, over a new process of the stand-in, speaking as `speaks`.
pub const FakeLaunch = struct {
    agy: *FakeAgy,
    speaks: Speaks,
    group: Io.Group = .init,
    arena: std.heap.ArenaAllocator,
    /// The relay launched last, while it runs.
    serving: ?*relay.Serving = null,

    pub fn init(agy: *FakeAgy) FakeLaunch {
        return .{ .agy = agy, .speaks = .this(), .arena = .init(testing.allocator) };
    }

    pub fn deinit(f: *FakeLaunch) void {
        f.group.cancel(testing.io);
        f.arena.deinit();
    }

    pub fn launch(f: *FakeLaunch) relay.Launch {
        return .{ .ctx = f, .call = call };
    }

    fn call(ctx: *anyopaque, _: Allocator, cfg: RelayConfig, why: *Why) error{ Failed, OutOfMemory, Canceled }!?proc.Child {
        const f: *FakeLaunch = @ptrCast(@alignCast(ctx));
        const a = f.arena.allocator();
        const own = try cfg.dupe(a);
        const io = testing.io;
        var server = relay.listen(io, own.socket) catch |e| return why.fail(a, "{t}", .{e});
        const p = f.agy.processIn(own.cwd, own.args) catch |e| {
            server.deinit(io);
            return why.fail(a, "{t}", .{e});
        };
        const serving = relay.Serving.start(testing.allocator, io, p.out(), p.input(), server, own, f.speaks, 4242) catch |e| {
            _ = std.c.close(p.fd);
            return why.fail(a, "{t}", .{e});
        };
        f.serving = serving;
        f.group.concurrent(io, run, .{ serving, own, p }) catch @panic("a task could not start");
        return null;
    }

    fn run(serving: *relay.Serving, cfg: RelayConfig, p: fake.Process) Io.Cancelable!void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        defer relay.removeFiles(arena.allocator(), testing.io, cfg);
        defer _ = std.c.close(p.fd);
        defer serving.deinit();
        _ = try serving.wait();
    }
};

fn command(cwd: []const u8) relay.AgentCommand {
    return .{ .bin = "agy", .args = &.{"acp"}, .cwd = cwd, .env = &.{.{ .name = "HOME", .value = "/home/me" }} };
}

/// A short folder in /tmp: a Unix socket's path is at most about 100 bytes.
fn tmpDir() !fs.TempDir {
    const io = testing.io;
    const gpa = testing.allocator;
    while (true) {
        var random: [4]u8 = undefined;
        io.random(&random);
        const path = try std.fmt.allocPrint(gpa, "/tmp/gr{x}", .{&random});
        Io.Dir.cwd().createDir(io, path, @fromBackingInt(0o700)) catch |e| {
            gpa.free(path);
            if (e == error.PathAlreadyExists) continue;
            return e;
        };
        return .{ .io = io, .gpa = gpa, .path = path };
    }
}

/// The text the agent wrote in what was heard, in `a`.
fn written(heard: *Heard, a: Allocator) []const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (heard.all(a)) |m| {
        if (m != .notification) continue;
        const update = m.notification.params.get("update") orelse continue;
        if (!std.mem.eql(u8, Value.asString(update.get("sessionUpdate")) orelse "", "agent_message_chunk")) continue;
        const content = update.get("content") orelse continue;
        out.appendSlice(a, Value.asString(content.get("text")) orelse continue) catch @panic("OOM");
    }
    return out.items;
}

fn writtenHas(heard: *Heard, text: []const u8) bool {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    return std.mem.find(u8, written(heard, arena.allocator()), text) != null;
}

const When = struct {
    fn began(h: *Heard) bool {
        return writtenHas(h, "書きはじめ。");
    }
    fn answeredInWriting(h: *Heard) bool {
        return writtenHas(h, "応答");
    }
    fn asked(h: *Heard) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        return h.requests(arena.allocator()).len > 0;
    }
    fn closed(h: *Heard) bool {
        return h.closed();
    }
    /// The relay has read the agent's request, and so all the agent wrote before it. tokio's tests run the relay on
    /// their one thread, which has read all that by the time they see the agent asked; here it is a thread of its own.
    fn relayHasTheRequest(s: *relay.Serving) bool {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        return s.state.asks.count() == 1;
    }
    fn agentAsked(agy: *FakeAgy) bool {
        agy.lock();
        defer agy.unlock();
        return agy.world.asked == 1;
    }
    fn noneRunning(agy: *FakeAgy) bool {
        agy.lock();
        defer agy.unlock();
        return agy.world.running == 0;
    }
    fn gone(path: []const u8) bool {
        return !fs.exists(testing.io, path);
    }
    fn there(path: []const u8) bool {
        return fs.exists(testing.io, path);
    }
};

/// The relays of a folder, run in this process over a stand-in.
const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    agy: *FakeAgy,
    fake: FakeLaunch,
    group: Io.Group = .init,
    relays: Relays = undefined,
    heards: std.ArrayList(*Heard) = .empty,
    rpcs: std.ArrayList(*AcpRpc) = .empty,

    fn create() !*Fixture {
        const f = try testing.allocator.create(Fixture);
        const agy = try FakeAgy.create(testing.allocator, testing.io);
        f.* = .{ .arena = .init(testing.allocator), .dir = try tmpDir(), .agy = agy, .fake = .init(agy) };
        f.relays = .{
            .gpa = testing.allocator,
            .io = testing.io,
            .group = &f.group,
            .dir = try f.dir.join(f.arena.allocator(), "relays"),
            .launch = f.fake.launch(),
        };
        return f;
    }

    fn hearing(f: *Fixture) *Heard {
        const h = f.arena.allocator().create(Heard) catch @panic("OOM");
        h.* = .init();
        f.heards.append(f.arena.allocator(), h) catch @panic("OOM");
        return h;
    }

    fn own(f: *Fixture, rpc: *AcpRpc) *AcpRpc {
        f.rpcs.append(f.arena.allocator(), rpc) catch @panic("OOM");
        return rpc;
    }

    fn start(f: *Fixture, heard: *Heard) !relay.Started {
        var why: Why = .{};
        const s = f.relays.start(f.arena.allocator(), "Antigravity", command(f.dir.path), heard.handler(), &why) catch |e| {
            std.debug.print("start: {s}\n", .{why.text});
            return e;
        };
        _ = f.own(s.rpc);
        return s;
    }

    fn attachResult(f: *Fixture, name: []const u8, heard: *Heard) !relay.AttachResult {
        return f.relays.attach(f.arena.allocator(), "Antigravity", name, heard.handler());
    }

    /// An attach that must work; the connection is the fixture's to let go of, the adopted answers the caller's.
    fn attach(f: *Fixture, name: []const u8, heard: *Heard) !relay.Attached {
        switch (try f.attachResult(name, heard)) {
            .ok => |a| {
                _ = f.own(a.rpc);
                return a;
            },
            else => return error.NotAttached,
        }
    }

    fn path(f: *Fixture, name: []const u8, ext: []const u8) []const u8 {
        return std.fmt.allocPrint(f.arena.allocator(), "{s}/{s}.{s}", .{ f.relays.dir, name, ext }) catch @panic("OOM");
    }

    fn destroy(f: *Fixture) void {
        for (f.rpcs.items) |rpc| {
            rpc.close();
            rpc.unref();
        }
        f.group.cancel(testing.io);
        f.fake.deinit();
        f.agy.destroy();
        for (f.heards.items) |h| h.deinit();
        f.dir.deinit();
        f.arena.deinit();
        testing.allocator.destroy(f);
    }
};

fn requestTask(rpc: *AcpRpc, method: []const u8, params: Value) Io.Cancelable!void {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    _ = rpc.request(arena.allocator(), method, params, null) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => @panic("OOM"),
    };
}

/// A relay started as gasho-daemon starts one, with a conversation of agy's opened in it.
const Opened = struct {
    f: *Fixture,
    name: []const u8,
    rpc: *AcpRpc,
    heard: *Heard,
    session: []const u8,

    fn new(keep: ?u64) !Opened {
        const f = try Fixture.create();
        errdefer f.destroy();
        const a = f.arena.allocator();
        if (keep) |k| f.relays.keep = k;
        const heard = f.hearing();
        const s = try f.start(heard);
        const init = try s.rpc.request(a, "initialize", object(a, .{ .protocolVersion = 1, .clientCapabilities = .{ .elicitation = .{ .form = json.empty_object } } }), null);
        try testing.expect(init == .ok);
        const made = try s.rpc.request(a, "session/new", object(a, .{ .cwd = f.dir.path, .mcpServers = @as([]const Value, &.{}) }), null);
        return .{ .f = f, .name = s.name, .rpc = s.rpc, .heard = heard, .session = Value.asString(made.ok.get("sessionId")).? };
    }

    /// Sends a prompt, not waiting for its answer.
    fn prompt(o: *Opened, text: []const u8) !void {
        const a = o.f.arena.allocator();
        const params = object(a, .{ .sessionId = o.session, .prompt = .{.{ .type = "text", .text = text }} });
        try o.f.group.concurrent(testing.io, requestTask, .{ o.rpc, "session/prompt", params });
    }

    const Wanted = struct { o: *const Opened, text: []const u8, n: usize };

    fn hasPrompt(w: Wanted) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const c = w.o.f.agy.conversation(arena.allocator(), w.o.session) orelse return false;
        for (c.said.items) |s| if (std.mem.eql(u8, s.role, "user") and std.mem.eql(u8, s.text, w.text)) return true;
        return false;
    }

    fn hasAnswers(w: Wanted) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const c = w.o.f.agy.conversation(arena.allocator(), w.o.session) orelse return false;
        var n: usize = 0;
        for (c.said.items) |s| {
            if (std.mem.eql(u8, s.role, "agent")) n += 1;
        }
        return n >= w.n;
    }

    /// Waits until the agent has received the prompt `text`.
    fn receivedPrompt(o: *const Opened, text: []const u8) !void {
        try until(testing.io, Wanted{ .o = o, .text = text, .n = 0 }, hasPrompt);
    }

    /// Waits until the agent has ended its answer to the prompts so far.
    fn answered(o: *const Opened, n: usize) !void {
        try until(testing.io, Wanted{ .o = o, .text = "", .n = n }, hasAnswers);
    }
};

fn modeOf(path: []const u8) !u32 {
    const st = try Io.Dir.cwd().statFile(testing.io, path, .{});
    return @as(u32, @intCast(@backingInt(st.permissions))) & 0o777;
}

test "the relays socket and what it keeps are its users only" {
    const io = testing.io;
    var r = try Opened.new(null);
    defer r.f.destroy();
    const f = r.f;
    const names = try f.relays.names(f.arena.allocator());
    try testing.expectEqual(@as(usize, 1), names.len);
    try testing.expectEqualStrings(r.name, names[0]);
    try testing.expectEqual(@as(u32, 0o700), try modeOf(f.relays.dir));
    try testing.expectEqual(@as(u32, 0o600), try modeOf(f.path(r.name, "sock")));
    try testing.expectEqual(@as(u32, 0o600), try modeOf(f.path(r.name, "json")));
    // What it keeps while nobody is attached goes to a file of its own.
    try r.prompt("区切り");
    try r.receivedPrompt("区切り");
    try r.rpc.detach();
    f.agy.say(r.session, "離れていたあいだ");
    const kept = f.path(r.name, "kept");
    try until(io, kept, When.there);
    try testing.expectEqual(@as(u32, 0o600), try modeOf(kept));
}

fn answerOf(p: *acp.Pending, a: Allocator) !Value {
    const got = try p.wait(a, .fromSeconds(5)) orelse return error.NoAnswer;
    return got.ok;
}

fn takePrompt(attached: *const relay.Attached) !struct { number: u64, pending: *acp.Pending } {
    var number: ?u64 = null;
    var prompts: usize = 0;
    for (attached.hello.inflight) |m| {
        if (std.mem.eql(u8, Value.asString(m.get("method")) orelse "", "session/prompt")) {
            prompts += 1;
            number = Value.asU64(m.get("id"));
        }
    }
    try testing.expectEqual(@as(usize, 1), prompts);
    for (attached.adopted) |*p| if (p.id == number.?) return .{ .number = number.?, .pending = p };
    return error.NotAdopted;
}

test "a new connection goes on with the turn without initialize and takes over the prompt with its number" {
    const io = testing.io;
    var r = try Opened.new(null);
    defer r.f.destroy();
    const f = r.f;
    const a = f.arena.allocator();
    try r.prompt("区切り");
    try r.receivedPrompt("区切り");
    try until(io, r.heard, When.began);
    // gasho-daemon goes away mid-turn: the agent goes on, and ends its turn meanwhile.
    try r.rpc.detach();
    try testing.expect(!r.rpc.open());
    f.agy.release();
    try r.answered(1);

    const heard = f.hearing();
    var attached = try f.attach(r.name, heard);
    defer for (attached.adopted) |*p| p.deinit();
    // The answer to initialize is the relay's: not asked again.
    const name = attached.hello.initialize.?.get("agentInfo").?.get("name");
    try testing.expectEqualStrings("Antigravity ACP Server", Value.asString(name).?);
    try testing.expectEqual(@as(usize, 1), f.agy.received(a, "initialize").len);
    try testing.expectEqual(@as(i64, 4242), attached.hello.pid);
    // The prompt the gasho-daemon before sent is taken over by its number, and its answer reaches the new one.
    const taken = try takePrompt(&attached);
    attached.reading.go();
    const answer = try answerOf(taken.pending, a);
    try testing.expectEqualStrings("end_turn", Value.asString(answer.get("stopReason")).?);
    // What it said while nobody was attached, in order.
    try until(io, heard, When.answeredInWriting);
    try testing.expectEqualStrings("書きおわり。応答：区切り（text）", written(heard, a));
    // Its own requests are numbered after every number the one before used: the agent answers them.
    try testing.expect(attached.hello.next_id > taken.number);
    const set = try attached.rpc.request(a, "session/set_config_option", object(a, .{ .sessionId = r.session, .configId = "thought_level", .value = "low" }), .fromSeconds(5));
    try testing.expect(Value.asArray(set.ok.get("configOptions")) != null);
    var ids: std.AutoHashMapUnmanaged(u64, void) = .empty;
    f.agy.lock();
    defer f.agy.unlock();
    for (f.agy.world.received.items) |m| {
        if (m.get("method") == null) continue;
        const id = Value.asU64(m.get("id")) orelse continue;
        try testing.expect(!(try ids.getOrPut(a, id)).found_existing);
    }
}

test "a permission asked while nobody was attached is asked of the new connection and its answer reaches the agent" {
    const io = testing.io;
    var r = try Opened.new(null);
    defer r.f.destroy();
    const f = r.f;
    const a = f.arena.allocator();
    try r.prompt("区切り権限");
    try r.receivedPrompt("区切り権限");
    try r.rpc.detach();
    f.agy.release();
    try until(io, f.agy, When.agentAsked);

    const heard = f.hearing();
    var attached = try f.attach(r.name, heard);
    for (attached.adopted) |*p| p.deinit();
    attached.reading.go();
    try until(io, heard, When.asked);
    const asked = heard.requests(a)[0];
    try testing.expectEqualStrings("session/request_permission", asked.method);
    attached.rpc.respond(asked.id, object(a, .{ .outcome = .{ .outcome = "selected", .optionId = "allow" } }));
    try r.answered(1);
    const said = f.agy.conversation(a, r.session).?.said;
    try testing.expectEqualStrings("許可を受けました", said.items[said.items.len - 1].text);
    // Asked once: a connection after this one is not asked again.
    const again = f.hearing();
    try attached.rpc.detach();
    var second = try f.attach(r.name, again);
    for (second.adopted) |*p| p.deinit();
    second.reading.go();
    try io.sleep(.fromMilliseconds(100), .awake);
    try testing.expectEqual(@as(usize, 0), again.requests(a).len);
}

test "past what it keeps only updates are left out and the next connection is told" {
    const io = testing.io;
    var r = try Opened.new(300);
    defer r.f.destroy();
    const f = r.f;
    const a = f.arena.allocator();
    try r.prompt("区切り権限");
    try r.receivedPrompt("区切り権限");
    try until(io, r.heard, When.began);
    try r.rpc.detach();
    for (0..50) |i| f.agy.say(r.session, try std.fmt.allocPrint(a, "出力{d:0>2}。", .{i}));
    f.agy.release();
    try until(io, f.agy, When.agentAsked);
    // Only then is all of it past what the relay keeps, not said to the next connection.
    try until(io, f.fake.serving.?, When.relayHasTheRequest);

    const heard = f.hearing();
    var attached = try f.attach(r.name, heard);
    defer for (attached.adopted) |*p| p.deinit();
    try testing.expect(attached.hello.lost);
    const taken = try takePrompt(&attached);
    attached.reading.go();
    // The permission is kept, and so is the answer to the prompt: the turn ends.
    try until(io, heard, When.asked);
    const asked = heard.requests(a)[0];
    attached.rpc.respond(asked.id, object(a, .{ .outcome = .{ .outcome = "selected", .optionId = "allow" } }));
    const answer = try answerOf(taken.pending, a);
    try testing.expectEqualStrings("end_turn", Value.asString(answer.get("stopReason")).?);
    const said = written(heard, a);
    try testing.expect(std.mem.find(u8, said, "出力00。") != null);
    try testing.expect(std.mem.find(u8, said, "出力49。") == null);
    // Told once.
    try attached.rpc.detach();
    const second = try f.attach(r.name, f.hearing());
    for (second.adopted) |*p| p.deinit();
    try testing.expect(!second.hello.lost);
}

test "a close ends the agent and the relay and an agent that ends ends its relay" {
    const io = testing.io;
    {
        var r = try Opened.new(null);
        defer r.f.destroy();
        const socket = r.f.path(r.name, "sock");
        r.rpc.close();
        try until(io, r.f.agy, When.noneRunning);
        try until(io, socket, When.gone);
        try testing.expectEqual(@as(usize, 0), (try r.f.relays.names(r.f.arena.allocator())).len);
    }
    var r = try Opened.new(null);
    defer r.f.destroy();
    const socket = r.f.path(r.name, "sock");
    r.f.agy.end();
    try until(io, r.heard, When.closed);
    try until(io, socket, When.gone);
    try testing.expectEqual(@as(usize, 0), (try r.f.relays.names(r.f.arena.allocator())).len);
    try testing.expect(try r.f.attachResult(r.name, r.f.hearing()) == .gone);
}

/// The number of files in a folder.
fn files(dir: []const u8) !usize {
    var d = try Io.Dir.cwd().openDir(testing.io, dir, .{ .iterate = true });
    defer d.close(testing.io);
    var it = d.iterate();
    var n: usize = 0;
    while (try it.next(testing.io)) |_| n += 1;
    return n;
}

/// In place of a relay: listens, and reads until it is told to close; then the agent's input closes, which ends it.
const Mute = struct {
    agy: *FakeAgy,
    group: Io.Group = .init,

    fn call(ctx: *anyopaque, arena: Allocator, cfg: RelayConfig, why: *Why) error{ Failed, OutOfMemory, Canceled }!?proc.Child {
        const m: *Mute = @ptrCast(@alignCast(ctx));
        const p = m.agy.process() catch |e| return why.fail(arena, "{t}", .{e});
        const server = relay.listen(testing.io, cfg.socket) catch |e| return why.fail(arena, "{t}", .{e});
        m.group.concurrent(testing.io, run, .{ server, p }) catch @panic("a task could not start");
        return null;
    }

    fn run(server_given: Io.net.Server, p: fake.Process) Io.Cancelable!void {
        const io = testing.io;
        var server = server_given;
        defer server.deinit(io);
        defer _ = std.c.close(p.fd);
        while (true) {
            const c = server.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            defer c.close(io);
            var lines: proc.LineReader = undefined;
            lines.init(testing.allocator, io, .{ .handle = c.socket.handle, .flags = .{ .nonblocking = false } });
            defer lines.deinit();
            while (lines.next() catch return) |line| {
                if (std.mem.eql(u8, line, std.mem.trimEnd(u8, acp.RELAY_CLOSE, "\n"))) return;
            }
        }
    }
};

// 4rtofl/Gasho.Daemon#445: gasho-daemon runs the agent as its own child then, and must not leave another running.
test "a relay that does not answer is told to close which ends its agent and its files are removed" {
    const io = testing.io;
    const f = try Fixture.create();
    defer f.destroy();
    var mute: Mute = .{ .agy = f.agy };
    defer mute.group.cancel(io);
    f.relays.launch = .{ .ctx = &mute, .call = Mute.call };
    // The Rust test's clock is paused; here the wait is short.
    f.relays.attach_wait = .fromMilliseconds(300);
    var why: Why = .{};
    try testing.expectError(error.Failed, f.relays.start(f.arena.allocator(), "Antigravity", command(f.dir.path), f.hearing().handler(), &why));
    try testing.expectEqualStrings("中継が答えませんでした。", why.text);
    try until(io, f.agy, When.noneRunning);
    try testing.expectEqual(@as(usize, 0), try files(f.relays.dir));
}

/// Opens the relay's socket, which is never read, and starts `script` in place of the relay (ProcessLaunch).
const Deaf = struct {
    process: relay.ProcessLaunch,
    pids: []const u8,
    servers: std.ArrayList(Io.net.Server) = .empty,
    arena: Allocator,

    fn call(ctx: *anyopaque, arena: Allocator, cfg: RelayConfig, why: *Why) error{ Failed, OutOfMemory, Canceled }!?proc.Child {
        const d: *Deaf = @ptrCast(@alignCast(ctx));
        const server = relay.listen(testing.io, cfg.socket) catch |e| return why.fail(arena, "{t}", .{e});
        try d.servers.append(d.arena, server);
        const run = d.process.launch();
        const launched = try run.call(run.ctx, arena, cfg, why);
        until(testing.io, d.pids, written_) catch return why.fail(arena, "the script did not start", .{});
        return launched;
    }

    fn written_(path: []const u8) bool {
        const text = fs.readFile(testing.allocator, testing.io, path) catch return false;
        defer testing.allocator.free(text);
        return std.mem.endsWith(u8, std.mem.trimEnd(u8, text, "\n "), ".");
    }
};

const Script = struct {
    script: []const u8,

    fn scope(ctx: *anyopaque, arena: Allocator, _: []const u8, _: []const []const u8) error{ Failed, OutOfMemory, Canceled }![]const []const u8 {
        const s: *Script = @ptrCast(@alignCast(ctx));
        return arena.dupe([]const u8, &.{ "/bin/sh", "-c", s.script });
    }
};

/// A process that has ended is not alive, also before it is reaped. Read with libc: one that goes while it is read
/// gives ESRCH.
fn ended(pid: proc.Pid) bool {
    var path: [64]u8 = undefined;
    var buffer: [1024]u8 = undefined;
    const name = std.fmt.bufPrintSentinel(&path, "/proc/{d}/stat", .{pid}, 0) catch return false;
    const fd = std.c.open(name, .{ .ACCMODE = .RDONLY, .CLOEXEC = true });
    if (fd < 0) return !proc.alive(pid);
    defer _ = std.c.close(fd);
    const n = std.c.read(fd, &buffer, buffer.len);
    if (n <= 0) return !proc.alive(pid);
    const stat = buffer[0..@intCast(n)];
    const at = std.mem.findScalarLast(u8, stat, ')') orelse return false;
    return at + 2 < stat.len and stat[at + 2] == 'Z';
}

test "a relay that does not even read that it is to close is killed with its agent" {
    const io = testing.io;
    const f = try Fixture.create();
    defer f.destroy();
    const a = f.arena.allocator();
    const pids = try f.dir.join(a, "pids");
    // In place of the relay, a process that runs another (the agent) and never reads the socket, which this test opens.
    var script: Script = .{ .script = try std.fmt.allocPrint(a, "sleep 600 & echo $$ $! . > '{s}'; wait", .{pids}) };
    var deaf: Deaf = .{
        .process = .{
            .io = io,
            .program = "gasho-daemon",
            .env = &.{.{ .name = "PATH", .value = "/usr/bin:/bin" }},
            .scope = .{ .ctx = &script, .call = Script.scope },
        },
        .pids = pids,
        .arena = a,
    };
    defer for (deaf.servers.items) |*s| s.deinit(io);
    f.relays.launch = .{ .ctx = &deaf, .call = Deaf.call };
    f.relays.attach_wait = .fromMilliseconds(300);
    f.relays.close_wait = .fromMilliseconds(300);
    var why: Why = .{};
    try testing.expectError(error.Failed, f.relays.start(a, "Antigravity", command(f.dir.path), f.hearing().handler(), &why));
    try testing.expectEqualStrings("中継が答えませんでした。", why.text);
    var words = std.mem.tokenizeAny(u8, try fs.readFile(a, io, pids), " \n");
    var left: usize = 0;
    var seen: usize = 0;
    while (words.next()) |w| {
        const pid = std.fmt.parseInt(proc.Pid, w, 10) catch continue;
        seen += 1;
        until(io, pid, ended) catch {
            left += 1;
            // Before anything that may fail: none is left by this test.
            proc.killPid(pid, .KILL);
        };
    }
    try testing.expectEqual(@as(usize, 2), seen);
    try testing.expectEqual(@as(usize, 0), left);
    try testing.expectEqual(@as(usize, 0), try files(f.relays.dir));
}

const OneName = struct {
    f: *Fixture,
    name: []const u8,

    fn only(o: OneName) bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const names = o.f.relays.names(arena.allocator()) catch return false;
        return names.len == 1 and std.mem.eql(u8, names[0], o.name);
    }
};

test "a relay says its version and one that speaks another protocol is told apart and can still be stopped" {
    const io = testing.io;
    const f = try Fixture.create();
    defer f.destroy();
    // A relay of an older version that speaks the same protocol: attached to.
    f.fake.speaks = .{ .protocol = relay.PROTOCOL, .version = "1.0.0" };
    const s = try f.start(f.hearing());
    try s.rpc.detach();
    var older = try f.attach(s.name, f.hearing());
    for (older.adopted) |*p| p.deinit();
    try testing.expectEqualStrings("1.0.0", older.hello.version);
    older.reading.go();
    try older.rpc.detach();

    // One of a protocol this version does not speak: told apart, and stopped by the close every version takes.
    f.fake.speaks = .{ .protocol = relay.PROTOCOL + 98, .version = "9.0.0" };
    const other = try f.start(f.hearing());
    const result = try f.attachResult(other.name, f.hearing());
    try testing.expectEqualStrings("9.0.0", result.unsupported.version);
    try f.relays.stop(f.arena.allocator(), other.name);
    try until(io, OneName{ .f = f, .name = s.name }, OneName.only);
}

// self_update (versions_in) is not ported: the folder of the version is looked for in the words.
test "a relay runs from the folder of the version that started it which an update keeps" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const program = "/home/me/.local/share/gasho/daemon/versions/1.4.0/gasho-daemon";
    const config = "/home/me/.config/gasho/acp-relays/antigravity/r1.json";
    const words = try relay.relayCommand(a, program, config);
    try testing.expectEqual(@as(usize, 3), words.len);
    try testing.expectEqualStrings(program, words[0]);
    try testing.expectEqualStrings("acp-relay", words[1]);
    try testing.expectEqualStrings(config, words[2]);
    try testing.expect(std.mem.find(u8, try std.mem.join(a, " ", words), "/versions/1.4.0/") != null);
}

// ---- the relay as `gasho-daemon acp-relay <config.json>` (daemon/tests/acp_relay.rs) ----

const AGENT =
    \\while IFS= read -r line; do
    \\  case "$line" in
    \\    *'"method":"initialize"'*)
    \\      id=$(printf '%s\n' "$line" | sed 's/.*"id":\([0-9][0-9]*\).*/\1/')
    \\      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"sh"}}}\n' "$id";;
    \\  esac
    \\done
    \\
;

const Process = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    socket: []const u8,
    config: []const u8,
    running: Io.Future(u8),
    done: bool = false,

    /// A relay of `bin args…`, with the settings gasho-daemon writes (as they are over the socket: protocol 1).
    fn start(name: []const u8, args: []const []const u8) !*Process {
        const io = testing.io;
        const p = try testing.allocator.create(Process);
        p.* = .{ .arena = .init(testing.allocator), .dir = try tmpDir(), .socket = "", .config = "", .running = undefined };
        const a = p.arena.allocator();
        const agent = try p.dir.join(a, "agent.sh");
        try fs.write(io, agent, AGENT, .{ .mode = 0o644 });
        p.socket = try std.fmt.allocPrint(a, "{s}/{s}.sock", .{ p.dir.path, name });
        p.config = try std.fmt.allocPrint(a, "{s}/{s}.json", .{ p.dir.path, name });
        const words = try a.alloc([]const u8, args.len);
        for (args, words) |x, *y| y.* = if (std.mem.eql(u8, x, "{agent}")) agent else x;
        const text = try json.stringifyAlloc(a, object(a, .{
            .name = name,
            .socket = p.socket,
            .kept = try std.fmt.allocPrint(a, "{s}/{s}.kept", .{ p.dir.path, name }),
            .bin = "/bin/sh",
            .args = words,
            .cwd = p.dir.path,
            .env = .{ .PATH = util.getenv("PATH") orelse "" },
            .keep = 1_048_576,
        }));
        try fs.writePrivate(io, p.config, text);
        p.running = try io.concurrent(relay.main, .{ testing.allocator, io, @as([]const []const u8, try a.dupe([]const u8, &.{p.config})) });
        return p;
    }

    fn destroy(p: *Process) void {
        if (!p.done) _ = p.running.cancel(testing.io);
        p.dir.deinit();
        p.arena.deinit();
        testing.allocator.destroy(p);
    }

    fn connected(p: *Process) !*Client {
        const io = testing.io;
        const address = try Io.net.UnixAddress.init(p.socket);
        var tries: usize = 0;
        const stream = while (true) : (tries += 1) {
            if (address.connect(io)) |s| break s else |e| if (tries >= 200) return e;
            try io.sleep(.fromMilliseconds(50), .awake);
        };
        const c = try testing.allocator.create(Client);
        c.* = .{ .stream = stream, .lines = undefined };
        c.lines.init(testing.allocator, io, .{ .handle = stream.socket.handle, .flags = .{ .nonblocking = false } });
        return c;
    }
};

const Client = struct {
    stream: Io.net.Stream,
    lines: proc.LineReader,

    fn send(c: *Client, line: []const u8) !void {
        const file: Io.File = .{ .handle = c.stream.socket.handle, .flags = .{ .nonblocking = false } };
        try file.writeStreamingAll(testing.io, line);
        try file.writeStreamingAll(testing.io, "\n");
    }

    fn read(c: *Client, a: Allocator) !Value {
        const line = try task.withTimeout(testing.io, .fromSeconds(10), proc.LineReader.next, .{&c.lines}) orelse return error.Ended;
        return json.parse(a, try a.dupe(u8, line));
    }

    /// Attaches as gasho-daemon does: what the relay says first.
    fn attach(c: *Client, a: Allocator) !Value {
        try c.send("{\"relay\":{\"op\":\"attach\",\"protocol\":1,\"version\":\"1.99.0\"}}");
        return (try c.read(a)).get("relay").?;
    }

    fn destroy(c: *Client) void {
        c.lines.deinit();
        c.stream.close(testing.io);
        testing.allocator.destroy(c);
    }
};

test "a relay outlives the connection of its gasho daemon keeps the answer to initialize and ends when closed" {
    const io = testing.io;
    const p = try Process.start("r1", &.{"{agent}"});
    defer p.destroy();
    const a = p.arena.allocator();
    {
        const c = try p.connected();
        // gasho-daemon ends without a word (killed): the relay and its agent go on.
        defer c.destroy();
        const hello = try c.attach(a);
        try testing.expectEqual(@as(?i64, 1), Value.asInt(hello.get("protocol")));
        try testing.expect(Value.asString(hello.get("version")) != null);
        try testing.expect(Value.asInt(hello.get("pid")).? > 0);
        try testing.expect(hello.get("initialize").? == .null);
        try testing.expectEqual(@as(?i64, 1), Value.asInt(hello.get("nextId")));
        try testing.expectEqual(@as(u32, 0o600), try modeOf(p.socket));
        try c.send("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1}}");
        const answer = try c.read(a);
        try testing.expectEqual(@as(?i64, 1), Value.asInt(answer.get("id")));
        try testing.expectEqualStrings("sh", Value.asString(answer.get("result").?.get("agentInfo").?.get("name")).?);
    }
    try io.sleep(.fromMilliseconds(200), .awake);
    try testing.expect(fs.exists(io, p.socket));

    const c = try p.connected();
    defer c.destroy();
    const hello = try c.attach(a);
    try testing.expectEqualStrings("sh", Value.asString(hello.get("initialize").?.get("agentInfo").?.get("name")).?);
    try testing.expectEqual(@as(?i64, 2), Value.asInt(hello.get("nextId")));
    try c.send("{\"relay\":{\"op\":\"close\"}}");
    try testing.expectEqual(@as(u8, 0), p.running.await(io));
    p.done = true;
    try testing.expect(!fs.exists(io, p.socket));
    try testing.expect(!fs.exists(io, p.config));
}

test "a relay whose agent ends ends too and takes its files away" {
    const io = testing.io;
    const p = try Process.start("r2", &.{ "-c", "sleep 1" });
    defer p.destroy();
    const c = try p.connected();
    defer c.destroy();
    try testing.expectEqual(@as(u8, 0), p.running.await(io));
    p.done = true;
    try testing.expect(!fs.exists(io, p.socket));
    try testing.expect(!fs.exists(io, p.config));
}
