// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of the Codex sessions (codex_sessions/tests.rs) share: the sessions on a stand-in for Codex's
//! app-server, what they tell the daemon, and the helpers of the tests.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const fake = @import("fake_server.zig");
const sessions_mod = @import("sessions.zig");
const DayTokens = @import("../session/token_days.zig").DayTokens;

pub const Value = json.Value;
pub const FakeAppServer = fake.FakeAppServer;
pub const Reply = fake.Reply;
pub const THREAD = fake.THREAD;
pub const CodexSessions = sessions_mod.CodexSessions;
pub const Input = sessions_mod.Input;
pub const Tools = sessions_mod.Tools;
pub const Folder = sessions_mod.Folder;
pub const Entry = p.TranscriptEntry;

/// The account a thread runs with when none is asked for.
pub const HOME = "home";
const io = testing.io;

/// An input of text only.
pub fn said(text: []const u8) Input {
    return .{ .text = text };
}

/// An input typed in Gasho's screen: a text that starts with "!" runs in the shell.
pub fn typed(text: []const u8) Input {
    return .{ .text = text, .shell = true };
}

/// An input of text which switches the thread to `model` and `effort`.
pub fn switching(text: []const u8, model: ?[]const u8, effort: ?[]const u8) Input {
    return .{ .text = text, .model = model, .effort = effort };
}

pub fn pause(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

pub const StartServer = *const fn (t: *Setup, arena: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer;

pub const Command = struct { id: []const u8, command: []const u8 };

pub const Setup = struct {
    arena_state: std.heap.ArenaAllocator,
    /// What the tests keep (thread safe over `arena_state`).
    arena: Allocator,
    dir: fs.TempDir,
    server: *FakeAppServer,
    group: Io.Group = .init,
    sessions: *CodexSessions = undefined,
    made: std.ArrayList(*CodexSessions) = .empty,
    file: []const u8,

    mutex: Io.Mutex = .init,
    events: std.ArrayList(p.HookEvent) = .empty,
    appended_entries: std.ArrayList(Entry) = .empty,
    /// What each thread used per day, as last told.
    days: std.array_hash_map.String([]const DayTokens) = .empty,
    /// The commands the agent began to run.
    commands: std.ArrayList(Command) = .empty,
    /// The turns told as they began, and what the agent said last in the turns that ended.
    turns: std.ArrayList(p.TranscriptTurn) = .empty,
    ended: std.ArrayList([]const u8) = .empty,
    changes: std.atomic.Value(usize) = .init(0),
    model_changes: std.atomic.Value(usize) = .init(0),
    /// The accounts whose app-server was started and stopped.
    starts: std.ArrayList([]const u8) = .empty,
    stops: std.ArrayList([]const u8) = .empty,
    /// Whether the threads started now are given the figures' tools, and set_steps.
    visuals: std.atomic.Value(bool) = .init(false),
    steps: std.atomic.Value(bool) = .init(false),
    /// The other tools they are given.
    more_tools: Tools = .{},
    /// What the folder reads as; held while `hold` is set.
    hold: ?*Io.Event = null,
    reading: std.atomic.Value(bool) = .init(false),

    // What the options are, which a test may change before `make`.
    default_account: []const u8 = HOME,
    start_server: ?StartServer = null,
    stop_server: ?*const fn (t: *Setup, account: []const u8) Io.Cancelable!void = null,
    instructions: ?*const fn (arena: Allocator, tools: Tools) []const u8 = null,
    mcp: ?sessions_mod.GashoMcp = .{ .program = "/opt/gasho/current/gasho-daemon", .tools = .{} },
    screen_keys: ?sessions_mod.ScreenKeys = null,
    started_before: []const []const u8 = &.{},
    /// Sockets of the app-servers by account, other than the fake server's.
    sockets: std.array_hash_map.String([]const u8) = .empty,
    /// Other app-servers, stopped with this one.
    others: std.ArrayList(*FakeAppServer) = .empty,

    pub fn init() !*Setup {
        const gpa = testing.allocator;
        const t = try gpa.create(Setup);
        t.* = .{
            .arena_state = .init(gpa),
            .arena = undefined,
            .dir = try fs.TempDir.init(io, gpa, "codex-ses-"),
            .server = undefined,
            .file = undefined,
        };
        t.arena = t.arena_state.allocator();
        t.server = try FakeAppServer.start(gpa, io, try t.dir.join(t.arena, "s.sock"));
        t.file = try t.dir.join(t.arena, "codex-threads.json");
        t.sessions = t.make();
        return t;
    }

    pub fn deinit(t: *Setup) void {
        const gpa = testing.allocator;
        t.group.cancel(io);
        for (t.made.items) |s| s.destroy();
        t.made.deinit(gpa);
        t.server.stop();
        for (t.others.items) |o| o.stop();
        t.others.deinit(gpa);
        t.dir.deinit();
        t.arena_state.deinit();
        gpa.destroy(t);
    }

    pub fn options(t: *Setup) sessions_mod.Options {
        return .{
            .file = t.file,
            .version = "0.0.0",
            .mcp = t.mcp,
            .screen_keys = t.screen_keys,
            .started_before = t.started_before,
            .ctx = t,
            .vtable = &vtable,
        };
    }

    pub fn make(t: *Setup) *CodexSessions {
        const s = CodexSessions.create(testing.allocator, io, &t.group, t.options());
        t.made.append(testing.allocator, s) catch @panic("oom");
        return s;
    }

    /// `make`, in place of the sessions (as a gasho-daemon that starts next).
    pub fn remake(t: *Setup) *CodexSessions {
        t.sessions = t.make();
        return t.sessions;
    }

    fn lock(t: *Setup) void {
        t.mutex.lockUncancelable(io);
    }

    fn unlock(t: *Setup) void {
        t.mutex.unlock(io);
    }

    // ---- what the daemon is told ------------------------------------------------------------------------------------

    const vtable: sessions_mod.VTable = .{
        .instructions = vInstructions,
        .mcpTools = vMcpTools,
        .startServer = vStartServer,
        .stopServer = vStopServer,
        .defaultAccount = vDefaultAccount,
        .describe = vDescribe,
        .changed = vChanged,
        .event = vEvent,
        .append = vAppend,
        .turn = vTurn,
        .turnEnded = vTurnEnded,
        .command = vCommand,
        .modelsChanged = vModelsChanged,
        .tokens = vTokens,
        .countedDays = vCountedDays,
    };

    fn of(ctx: *anyopaque) *Setup {
        return @ptrCast(@alignCast(ctx));
    }

    pub fn ruleOf(a: Allocator, tools: Tools) []const u8 {
        var rule: std.ArrayList(u8) = .empty;
        rule.appendSlice(a, "RULE") catch @panic("oom");
        if (tools.visuals) rule.appendSlice(a, "+VISUALS") catch @panic("oom");
        if (tools.steps) rule.appendSlice(a, "+STEPS") catch @panic("oom");
        if (tools.orchestration) rule.appendSlice(a, "+ORCHESTRATION") catch @panic("oom");
        return rule.items;
    }

    fn vInstructions(ctx: *anyopaque, a: Allocator, tools: Tools) []const u8 {
        const t = of(ctx);
        return if (t.instructions) |f| f(a, tools) else ruleOf(a, tools);
    }

    fn vMcpTools(ctx: *anyopaque) Tools {
        const t = of(ctx);
        var tools = t.more_tools;
        tools.visuals = t.visuals.load(.seq_cst);
        tools.steps = t.steps.load(.seq_cst);
        return tools;
    }

    fn vStartServer(ctx: *anyopaque, a: Allocator, account: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!sessions_mod.CodexServer {
        const t = of(ctx);
        {
            t.lock();
            defer t.unlock();
            t.starts.append(t.arena, try t.arena.dupe(u8, account)) catch @panic("oom");
        }
        if (t.start_server) |f| return f(t, a, account, why);
        return .{ .socket = t.sockets.get(account) orelse t.server.socket, .started = false };
    }

    fn vStopServer(ctx: *anyopaque, account: []const u8) Io.Cancelable!void {
        const t = of(ctx);
        if (t.stop_server) |f| try f(t, account);
        t.lock();
        defer t.unlock();
        t.stops.append(t.arena, t.arena.dupe(u8, account) catch @panic("oom")) catch @panic("oom");
    }

    fn vDefaultAccount(ctx: *anyopaque, a: Allocator) []const u8 {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        return a.dupe(u8, t.default_account) catch @panic("oom");
    }

    fn vDescribe(ctx: *anyopaque, _: Allocator, _: []const u8) Io.Cancelable!?Folder {
        const t = of(ctx);
        const hold = blk: {
            t.lock();
            defer t.unlock();
            break :blk t.hold;
        };
        if (hold) |h| {
            t.reading.store(true, .seq_cst);
            try h.wait(io);
            return .{};
        }
        return .{ .git_branch = "main" };
    }

    fn vChanged(ctx: *anyopaque) void {
        _ = of(ctx).changes.fetchAdd(1, .seq_cst);
    }

    fn keep(t: *Setup, x: anytype) @TypeOf(x) {
        return clone(t.arena, x) catch @panic("oom");
    }

    fn vEvent(ctx: *anyopaque, e: p.HookEvent) void {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        t.events.append(t.arena, t.keep(e)) catch @panic("oom");
    }

    fn vAppend(ctx: *anyopaque, _: []const u8, entries: []const Entry) void {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        for (entries) |e| t.appended_entries.append(t.arena, t.keep(e)) catch @panic("oom");
    }

    fn vTurn(ctx: *anyopaque, _: []const u8, turn: p.TranscriptTurn) void {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        t.turns.append(t.arena, t.keep(turn)) catch @panic("oom");
    }

    fn vTurnEnded(ctx: *anyopaque, _: []const u8, said_last: []const u8) void {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        t.ended.append(t.arena, t.keep(said_last)) catch @panic("oom");
    }

    fn vCommand(ctx: *anyopaque, id: []const u8, command: []const u8) void {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        t.commands.append(t.arena, .{ .id = t.keep(id), .command = t.keep(command) }) catch @panic("oom");
    }

    fn vModelsChanged(ctx: *anyopaque) void {
        _ = of(ctx).model_changes.fetchAdd(1, .seq_cst);
    }

    fn vTokens(ctx: *anyopaque, id: []const u8, days: []const DayTokens) void {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        t.days.put(t.arena, t.keep(id), t.keep(days)) catch @panic("oom");
    }

    fn vCountedDays(ctx: *anyopaque, a: Allocator, id: []const u8) []const DayTokens {
        const t = of(ctx);
        t.lock();
        defer t.unlock();
        return clone(a, t.days.get(id) orelse &.{}) catch @panic("oom");
    }

    // ---- what the tests ask -----------------------------------------------------------------------------------------

    pub fn infoOf(t: *Setup, s: *CodexSessions) p.SessionInfo {
        const all = s.sessions(t.arena);
        if (all.len == 0) @panic("a session");
        return all[0];
    }

    pub fn info(t: *Setup) p.SessionInfo {
        return t.infoOf(t.sessions);
    }

    /// The events of this name.
    pub fn named(t: *Setup, event: []const u8) []const p.HookEvent {
        t.lock();
        defer t.unlock();
        var out: std.ArrayList(p.HookEvent) = .empty;
        for (t.events.items) |e| {
            if (std.mem.eql(u8, e.event, event)) out.append(t.arena, e) catch @panic("oom");
        }
        return out.items;
    }

    /// The tokens told for the thread, all days together.
    pub fn counted(t: *Setup) ?i64 {
        t.lock();
        defer t.unlock();
        const days = t.days.get(THREAD) orelse return null;
        var sum: i64 = 0;
        for (days) |d| sum += d.tokens;
        return sum;
    }

    /// The uuids of the entries appended.
    pub fn appended(t: *Setup) []const []const u8 {
        t.lock();
        defer t.unlock();
        const out = t.arena.alloc([]const u8, t.appended_entries.items.len) catch @panic("oom");
        for (t.appended_entries.items, out) |e, *o| o.* = e.uuid;
        return out;
    }

    pub fn wasAppended(t: *Setup, uuid: []const u8) bool {
        for (t.appended()) |u| if (std.mem.eql(u8, u, uuid)) return true;
        return false;
    }

    pub fn lenOf(t: *Setup, list: anytype) usize {
        t.lock();
        defer t.unlock();
        return list.items.len;
    }

    // ---- launching and sending --------------------------------------------------------------------------------------

    pub fn launchWith(t: *Setup, l: sessions_mod.Launch) ![]const u8 {
        var why: Why = .{};
        const started = t.sessions.launch(t.arena, l, &why) catch |e| {
            std.debug.print("launch failed: {s}\n", .{why.text});
            return e;
        };
        return started.thread_id;
    }

    pub fn launch(t: *Setup) !void {
        try testing.expectEqualStrings(THREAD, try t.launchWith(.{ .cwd = "/work" }));
    }

    /// The error a launch fails with.
    pub fn launchFails(t: *Setup, l: sessions_mod.Launch) ![]const u8 {
        var why: Why = .{};
        if (t.sessions.launch(t.arena, l, &why)) |_| return error.TestExpectedError else |e| {
            try testing.expectEqual(error.Failed, e);
            return why.text;
        }
    }

    pub fn input(t: *Setup, in: Input) !p.CommandResult {
        return t.sessions.input(t.arena, THREAD, in);
    }

    // ---- the fake app-server ----------------------------------------------------------------------------------------

    pub fn called(t: *Setup, method: []const u8) []const Value {
        return t.server.called(t.arena, method);
    }

    pub fn count(t: *Setup, method: []const u8) usize {
        return t.server.count(method);
    }

    pub fn answers(t: *Setup) []const Value {
        return t.server.answers(t.arena);
    }

    /// The answer to the request `id` of the app-server's.
    pub fn answerTo(t: *Setup, id: i64) ?Value {
        for (t.answers()) |x| {
            if (Value.asInt(x.get("id")) == id) return x;
        }
        return null;
    }

    pub fn parse(t: *Setup, source: []const u8) Value {
        return json.parse(t.arena, t.arena.dupe(u8, source) catch @panic("oom")) catch
            @panic("the test gave JSON that does not parse");
    }

    const Fixed = struct { text: []const u8, err: bool };

    fn fixed(ctx: ?*anyopaque, arena: Allocator, _: Value, _: *FakeAppServer) Reply {
        const f: *const Fixed = @ptrCast(@alignCast(ctx.?));
        if (f.err) return .{ .err = f.text };
        return .{ .ok = json.parse(arena, f.text) catch @panic("the test gave JSON that does not parse") };
    }

    /// `method` is answered with `result` from now on.
    pub fn reply(t: *Setup, method: []const u8, result: []const u8) void {
        t.replyOn(t.server, method, result);
    }

    pub fn replyOn(t: *Setup, server: *FakeAppServer, method: []const u8, result: []const u8) void {
        const f = t.arena.create(Fixed) catch @panic("oom");
        f.* = .{ .text = t.arena.dupe(u8, result) catch @panic("oom"), .err = false };
        server.handle(method, .{ .ctx = f, .call = fixed });
    }

    /// Another app-server, on the socket `name` in the test's folder.
    pub fn another(t: *Setup, name: []const u8) !*FakeAppServer {
        const server = try FakeAppServer.start(testing.allocator, io, try t.dir.join(t.arena, name));
        try t.others.append(testing.allocator, server);
        return server;
    }

    /// `method` is answered with an error.
    pub fn refuse(t: *Setup, method: []const u8, message: []const u8) void {
        const f = t.arena.create(Fixed) catch @panic("oom");
        f.* = .{ .text = t.arena.dupe(u8, message) catch @panic("oom"), .err = true };
        t.server.handle(method, .{ .ctx = f, .call = fixed });
    }

    /// `method` is answered by `function(t, arena, params, server)`.
    pub fn on(
        t: *Setup,
        method: []const u8,
        comptime function: fn (t: *Setup, arena: Allocator, params: Value, server: *FakeAppServer) Reply,
    ) void {
        t.server.handle(method, .{ .ctx = t, .call = struct {
            fn call(ctx: ?*anyopaque, arena: Allocator, params: Value, server: *FakeAppServer) Reply {
                return function(@ptrCast(@alignCast(ctx.?)), arena, params, server);
            }
        }.call });
    }

    pub fn notify(t: *Setup, method: []const u8, params: []const u8) void {
        t.server.notify(method, params);
    }

    pub fn idle(t: *Setup) void {
        t.notify("thread/status/changed", "{\"status\":{\"type\":\"idle\"}}");
    }

    pub fn busy(t: *Setup) void {
        t.notify("thread/status/changed", "{\"status\":{\"type\":\"active\",\"activeFlags\":[]}}");
    }

    // ---- waiting and checking ---------------------------------------------------------------------------------------

    /// Waits until `ok(t)`, failing after `ms`.
    pub fn until(t: *Setup, what: []const u8, ms: u64, comptime ok: fn (t: *Setup) bool) !void {
        try fake.until(io, what, ms, t, ok);
    }

    pub fn untilCalled(t: *Setup, method: []const u8, n: usize) !void {
        var waited: u64 = 0;
        while (t.count(method) < n) {
            if (waited >= 8000) {
                std.debug.print("timed out waiting for {d} calls of {s}\n", .{ n, method });
                return error.TestTimeout;
            }
            try pause(5);
            waited += 5;
        }
    }

    pub fn untilEvents(t: *Setup, event: []const u8, n: usize) !void {
        var waited: u64 = 0;
        while (t.named(event).len < n) {
            if (waited >= 8000) {
                std.debug.print("timed out waiting for {d} events {s}\n", .{ n, event });
                return error.TestTimeout;
            }
            try pause(5);
            waited += 5;
        }
    }

    pub fn untilStatus(t: *Setup, status: p.SessionStatus) !void {
        var waited: u64 = 0;
        while (t.info().status != status) {
            if (waited >= 8000) return error.TestTimeout;
            try pause(5);
            waited += 5;
        }
    }

    pub fn untilNothingWaits(t: *Setup) !void {
        var waited: u64 = 0;
        while (t.info().pending_inputs != null) {
            if (waited >= 8000) return error.TestTimeout;
            try pause(5);
            waited += 5;
        }
    }

    /// `actual` is the JSON `expected` (the order of keys aside, as serde_json's Values compare).
    pub fn expectJson(t: *Setup, expected: []const u8, actual: anytype) !void {
        const want = t.parse(expected);
        const T = @TypeOf(actual);
        const got: Value = if (T == Value) actual else if (T == ?Value) actual orelse .null else blk: {
            var list: json.Array = .empty;
            for (actual) |x| try list.append(t.arena, x);
            break :blk .{ .array = list };
        };
        if (!want.eql(got)) {
            std.debug.print("expected {s}\n     got {s}\n", .{ expected, try json.stringifyAlloc(t.arena, got) });
            return error.TestExpectedEqual;
        }
    }

    pub fn text(t: *Setup, v: Value) []const u8 {
        return json.stringifyAlloc(t.arena, v) catch @panic("oom");
    }

    /// The text of the first block of input of a call of turn/start.
    pub fn textOfInput(_: *Setup, call: Value) []const u8 {
        return Value.asString(Value.asArray(call.get("input")).?[0].get("text")).?;
    }

    /// The value at the keys `path` of `v`.
    pub fn at(_: *Setup, v: Value, path: []const []const u8) ?Value {
        var x = v;
        for (path) |k| x = x.get(k) orelse return null;
        return x;
    }

    pub fn str(t: *Setup, v: Value, path: []const []const u8) ?[]const u8 {
        return Value.asString(t.at(v, path));
    }

    pub fn fileText(t: *Setup) []const u8 {
        return fs.readFile(t.arena, io, t.file) catch @panic("the file cannot be read");
    }

    pub fn writeFile(t: *Setup, content: []const u8) !void {
        try fs.write(io, t.file, content, .{});
    }

    /// The first thread saved.
    pub fn saved(t: *Setup) Value {
        return Value.asArray(t.parse(t.fileText())).?[0];
    }

    /// Waits for the saved thread to be as `ok` says.
    pub fn untilSaved(t: *Setup, comptime ok: fn (thread: Value) bool) !void {
        var waited: u64 = 0;
        while (true) {
            if (fs.readFile(t.arena, io, t.file)) |content| {
                const list = json.parse(t.arena, content) catch Value.null;
                if (Value.asArray(list)) |l| if (l.len > 0 and ok(l[0])) return;
            } else |_| {}
            if (waited >= 8000) {
                std.debug.print("timed out waiting for the file: {s}\n", .{t.fileText()});
                return error.TestTimeout;
            }
            try pause(5);
            waited += 5;
        }
    }
};

/// A result that has `ok` and `queued`.
pub fn expectSent(r: p.CommandResult, queued: bool) !void {
    try testing.expect(r.ok);
    try testing.expectEqual(@as(?bool, queued), r.queued);
}

pub fn expectError(text: []const u8, r: p.CommandResult) !void {
    try testing.expect(!r.ok);
    try testing.expectEqualStrings(text, r.@"error" orelse "");
}

/// orchestration/tests.rs's went: it went, with nothing left out.
pub fn went(r: p.CommandResult) !void {
    try testing.expect(r.ok and r.unapplied == null and r.warning == null);
}

/// An input went without the switch `field`, and why is told with `why` in it.
pub fn wentWithout(r: p.CommandResult, field: p.SwitchField, why: []const u8) !void {
    try testing.expect(r.ok);
    const unapplied = r.unapplied orelse return error.TestExpectedEqual;
    try testing.expectEqual(@as(usize, 1), unapplied.len);
    try testing.expectEqual(field, unapplied[0]);
    try testing.expect(std.mem.find(u8, r.warning orelse "", why) != null);
}

pub fn contains(haystack: []const u8, needle: []const u8) bool {
    return std.mem.find(u8, haystack, needle) != null;
}
