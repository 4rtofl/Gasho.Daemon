// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of the sessions over ACP share (antigravity/tests.rs's Setup): the sessions over the stand-in for
//! `agy acp` (codex/fake_agy.zig), what they tell recorded. Never the real agy.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const agy = @import("agy.zig");
const fake = @import("../codex/fake_agy.zig");
const relay = @import("../codex/acp_relay.zig");
const FakeLaunch = @import("../codex/acp_relay_tests.zig").FakeLaunch;
const mcp = @import("../visual/mcp.zig");
const chat_mod = @import("../session/chat.zig");

pub const Value = json.Value;
pub const FakeAgy = fake.FakeAgy;
const AgySessions = agy.AgySessions;

pub const Said = struct { role: p.TranscriptEntryRole, text: []const u8 };

/// The sessions, and what they tell. `create` it, and `destroy` it.
pub const Setup = struct {
    gpa: Allocator = testing.allocator,
    io: Io = undefined,
    dir: fs.TempDir = undefined,
    /// The test's own (its thread only).
    own: std.heap.ArenaAllocator = .init(testing.allocator),
    group: Io.Group = .init,
    stand: *FakeAgy = undefined,
    s: *AgySessions = undefined,
    made: std.ArrayList(*AgySessions) = .empty,
    sets: std.ArrayList(*relay.Relays) = .empty,
    fake_launch: FakeLaunch = undefined,
    cwd: []const u8 = "",
    file: []const u8 = "",
    relays_dir: []const u8 = "",
    flavor: *const agy.Flavor = &agy.ANTIGRAVITY,
    keep: ?u64 = null,
    keys: ?agy.ScreenKeys = null,
    /// Whether the sessions started now are given the figures' tools, and set_steps.
    visuals: std.atomic.Value(bool) = .init(false),
    steps: std.atomic.Value(bool) = .init(false),
    /// The agent's command is gone: its process cannot start.
    missing: std.atomic.Value(bool) = .init(false),
    /// The setting acp-relay.
    relay_on: std.atomic.Value(bool) = .init(false),

    // What is told, under `mutex`, in `told`.
    mutex: Io.Mutex = .init,
    told: std.heap.ArenaAllocator = .init(testing.allocator),
    events_: std.ArrayList(p.HookEvent) = .empty,
    appended_: std.ArrayList(agy.Entry) = .empty,
    commands_: std.ArrayList([2][]const u8) = .empty,
    turns_: std.ArrayList(p.TranscriptTurn) = .empty,
    ended_: std.ArrayList([]const u8) = .empty,
    logged_out: std.atomic.Value(usize) = .init(0),

    pub fn create() !*Setup {
        return createWith(&agy.ANTIGRAVITY, false);
    }

    pub fn qwen() !*Setup {
        return createWith(&agy.QWEN, false);
    }

    /// With the setting acp-relay on.
    pub fn relayed(flavor: *const agy.Flavor) !*Setup {
        return createWith(flavor, true);
    }

    fn createWith(flavor: *const agy.Flavor, relay_on: bool) !*Setup {
        const t = try testing.allocator.create(Setup);
        t.* = .{ .io = testing.io, .flavor = flavor };
        t.relay_on.store(relay_on, .seq_cst);
        // Under /tmp: the relays' sockets are in it, and a path of a socket is at most about 100 bytes.
        t.dir = dir: while (true) {
            var random: [4]u8 = undefined;
            t.io.random(&random);
            const path = try std.fmt.allocPrint(t.gpa, "/tmp/ga{x}", .{&random});
            Io.Dir.cwd().createDir(t.io, path, @fromBackingInt(0o700)) catch |e| {
                t.gpa.free(path);
                if (e == error.PathAlreadyExists) continue;
                return e;
            };
            break :dir .{ .io = t.io, .gpa = t.gpa, .path = path };
        };
        const own = t.a();
        t.cwd = try std.fmt.allocPrint(own, "{s}/work", .{t.dir.path});
        try Io.Dir.cwd().createDir(t.io, t.cwd, @fromBackingInt(0o700));
        t.file = try std.fmt.allocPrint(own, "{s}/antigravity-sessions.json", .{t.dir.path});
        t.relays_dir = try std.fmt.allocPrint(own, "{s}/acp-relays/antigravity", .{t.dir.path});
        t.stand = try FakeAgy.create(t.gpa, t.io);
        t.fake_launch = .init(t.stand);
        t.s = t.make();
        return t;
    }

    pub fn destroy(t: *Setup) void {
        const io = t.io;
        for (t.made.items) |s| s.closeAll();
        t.group.cancel(io);
        for (t.made.items) |s| s.destroy();
        t.fake_launch.deinit();
        t.stand.destroy();
        t.made.deinit(t.gpa);
        t.sets.deinit(t.gpa);
        t.dir.deinit();
        t.own.deinit();
        t.told.deinit();
        t.gpa.destroy(t);
    }

    pub fn a(t: *Setup) Allocator {
        return t.own.allocator();
    }

    pub fn relaySet(t: *Setup) *relay.Relays {
        const r = t.a().create(relay.Relays) catch @panic("OOM");
        r.* = .{ .gpa = t.gpa, .io = t.io, .group = &t.group, .dir = t.relays_dir, .launch = t.fake_launch.launch() };
        if (t.keep) |k| r.keep = k;
        return r;
    }

    /// The sessions as gasho-daemon makes them when it starts (again).
    pub fn make(t: *Setup) *AgySessions {
        const s = AgySessions.create(t.gpa, t.io, &t.group, t.options());
        t.made.append(t.gpa, s) catch @panic("OOM");
        return s;
    }

    pub fn options(t: *Setup) agy.Options {
        return .{
            .flavor = t.flavor,
            .file = t.file,
            .version = "1.23.0",
            .mcp = .{ .program = "/opt/gasho/current/gasho-daemon", .tools = .{} },
            .screen_keys = t.keys,
            .ctx = t,
            .vtable = &VTABLE,
            .relay = .{ .relays = t.relaySet(), .on = relayOn, .command = relayCommand },
        };
    }

    pub const VTABLE: agy.VTable = .{
        .instructions = instructions,
        .mcpTools = mcpTools,
        .start = startAgent,
        .describe = describeFolder,
        .changed = nothing,
        .event = event,
        .append = append,
        .turn = turn,
        .turnEnded = turnEnded,
        .command = command,
        .loggedOut = loggedOut,
        .modelsChanged = nothing,
    };

    fn of(ctx: *anyopaque) *Setup {
        return @ptrCast(@alignCast(ctx));
    }

    fn instructions(_: *anyopaque, arena: Allocator, tools: agy.Tools) []const u8 {
        return std.mem.concat(arena, u8, &.{
            "worktree のルール",
            if (tools.visuals) "＋図" else "",
            if (tools.steps) "＋工程" else "",
            if (tools.orchestration) "＋委譲" else "",
        }) catch @panic("OOM");
    }

    fn mcpTools(ctx: *anyopaque) agy.Tools {
        const t = of(ctx);
        return .{ .visuals = t.visuals.load(.seq_cst), .steps = t.steps.load(.seq_cst) };
    }

    fn words(arena: Allocator, chat: bool, rule: []const u8) []const []const u8 {
        var args: std.ArrayList([]const u8) = .empty;
        args.append(arena, "acp") catch @panic("OOM");
        if (rule.len > 0) args.appendSlice(arena, &.{ "--append-system-prompt", rule }) catch @panic("OOM");
        if (chat) args.appendSlice(arena, &.{ "--agent", chat_mod.AGY_CHAT_AGENT }) catch @panic("OOM");
        return args.items;
    }

    fn startAgent(
        ctx: *anyopaque,
        arena: Allocator,
        cwd: []const u8,
        chat: bool,
        _: ?[]const u8,
        rule: []const u8,
        handler: agy.Handler,
        why: *Why,
    ) agy.Error!*agy.AcpRpc {
        const t = of(ctx);
        if (t.missing.load(.seq_cst)) return why.fail(arena, "command not found", .{});
        return t.stand.connectIn(&t.group, cwd, words(arena, chat, rule), handler) catch |e| why.fail(arena, "{t}", .{e});
    }

    fn describeFolder(_: *anyopaque, _: Allocator, _: []const u8) Io.Cancelable!?agy.Folder {
        return .{};
    }

    fn nothing(_: *anyopaque) void {}

    fn keepOne(t: *Setup, list: anytype, x: anytype) void {
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        const ar = t.told.allocator();
        list.append(ar, clone(ar, x) catch @panic("OOM")) catch @panic("OOM");
    }

    fn event(ctx: *anyopaque, e: p.HookEvent) void {
        of(ctx).keepOne(&of(ctx).events_, e);
    }

    fn append(ctx: *anyopaque, _: []const u8, given: []const agy.Entry) void {
        for (given) |e| of(ctx).keepOne(&of(ctx).appended_, e);
    }

    fn turn(ctx: *anyopaque, _: []const u8, x: p.TranscriptTurn) void {
        of(ctx).keepOne(&of(ctx).turns_, x);
    }

    fn turnEnded(ctx: *anyopaque, _: []const u8, reply: []const u8) void {
        of(ctx).keepOne(&of(ctx).ended_, reply);
    }

    fn command(ctx: *anyopaque, id: []const u8, line: []const u8) void {
        of(ctx).keepOne(&of(ctx).commands_, [2][]const u8{ id, line });
    }

    fn loggedOut(ctx: *anyopaque, _: ?[]const u8) void {
        _ = of(ctx).logged_out.fetchAdd(1, .seq_cst);
    }

    fn relayOn(ctx: *anyopaque) bool {
        return of(ctx).relay_on.load(.seq_cst);
    }

    fn relayCommand(
        _: *anyopaque,
        arena: Allocator,
        cwd: []const u8,
        chat: bool,
        _: ?[]const u8,
        rule: []const u8,
        _: *Why,
    ) agy.Error!agy.AgentCommand {
        return .{ .bin = "agy", .args = words(arena, chat, rule), .cwd = cwd, .env = &.{} };
    }

    // ---- gasho-daemon ------------------------------------------------------------------------------------------------

    /// gasho-daemon ends (as it does to be updated or stopped by the service).
    pub fn stop(t: *Setup) !void {
        try t.s.detachAll();
    }

    /// gasho-daemon starts again, with what it kept.
    pub fn startAgain(t: *Setup) !void {
        t.s = t.make();
        try t.s.load();
    }

    pub fn runningRelays(t: *Setup) []const []const u8 {
        return t.relaySet().names(t.a()) catch @panic("OOM");
    }

    // ---- what is done ------------------------------------------------------------------------------------------------

    pub fn tryStart(t: *Setup, o: agy.Launch) !agy.Started {
        var why: Why = .{};
        var launch_ = o;
        launch_.cwd = t.cwd;
        return t.s.start(t.a(), launch_, &why) catch |e| {
            std.debug.print("{s}\n", .{why.text});
            return e;
        };
    }

    pub fn launch(t: *Setup) ![]const u8 {
        return (try t.tryStart(.{ .cwd = t.cwd })).session_id;
    }

    /// The words of why no session started.
    pub fn failsToStart(t: *Setup, o: agy.Launch) ![]const u8 {
        var why: Why = .{};
        var launch_ = o;
        launch_.cwd = t.cwd;
        _ = t.s.start(t.a(), launch_, &why) catch |e| {
            if (e == error.Failed) return why.text;
            return e;
        };
        return error.Started;
    }

    pub fn input(t: *Setup, id: []const u8, given: agy.AgyInput, sw: agy.AgySwitch) !p.CommandResult {
        return t.s.input(t.a(), id, given, sw);
    }

    pub fn send(t: *Setup, id: []const u8, text: []const u8) !p.CommandResult {
        return t.input(id, .{ .text = text }, .{});
    }

    pub fn answer(t: *Setup, id: []const u8, permission: []const u8, decision: p.PermissionDecision, answers: ?[]const p.QuestionAnswer) ?[]const u8 {
        return t.s.answer(t.a(), id, permission, decision, answers);
    }

    // ---- what is read ------------------------------------------------------------------------------------------------

    pub fn infoOf(t: *Setup, s: *AgySessions, id: []const u8) ?p.SessionInfo {
        for (s.sessions(t.a())) |x| if (std.mem.eql(u8, x.session_id, id)) return x;
        return null;
    }

    pub fn info(t: *Setup, id: []const u8) p.SessionInfo {
        return t.infoOf(t.s, id) orelse @panic("no such session");
    }

    pub fn pageOf(t: *Setup, s: *AgySessions, id: []const u8) []const agy.Entry {
        return s.page(t.a(), id, null, 1000).entries;
    }

    pub fn entries(t: *Setup, id: []const u8) []const agy.Entry {
        return t.pageOf(t.s, id);
    }

    pub fn texts(t: *Setup, id: []const u8) []const Said {
        var out: std.ArrayList(Said) = .empty;
        for (t.entries(id)) |e| for (e.blocks) |b| {
            const text: []const u8 = switch (b) {
                .text => |x| x.text,
                .tool_use => |x| std.fmt.allocPrint(t.a(), "tool_use {s}", .{x.name}) catch @panic("OOM"),
                .tool_result => |x| std.fmt.allocPrint(t.a(), "tool_result {} {s}", .{ x.is_error, x.content }) catch @panic("OOM"),
                .image => "image",
                else => continue,
            };
            out.append(t.a(), .{ .role = e.role, .text = text }) catch @panic("OOM");
        };
        return out.items;
    }

    pub fn lastText(t: *Setup, id: []const u8) []const u8 {
        const all = t.texts(id);
        return if (all.len == 0) "" else all[all.len - 1].text;
    }

    pub fn hasText(t: *Setup, id: []const u8, role: p.TranscriptEntryRole, text: []const u8) bool {
        for (t.texts(id)) |x| if (x.role == role and std.mem.eql(u8, x.text, text)) return true;
        return false;
    }

    /// The texts of `role`, in order.
    pub fn textsOf(t: *Setup, id: []const u8, role: p.TranscriptEntryRole) []const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (t.texts(id)) |x| if (x.role == role) out.append(t.a(), x.text) catch @panic("OOM");
        return out.items;
    }

    /// What the agent wrote in the session, all of it.
    pub fn written(t: *Setup, id: []const u8) []const u8 {
        return std.mem.concat(t.a(), u8, t.textsOf(id, .assistant)) catch @panic("OOM");
    }

    pub fn events(t: *Setup) []const []const u8 {
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        const out = t.a().alloc([]const u8, t.events_.items.len) catch @panic("OOM");
        for (t.events_.items, out) |e, *o| o.* = t.a().dupe(u8, e.event) catch @panic("OOM");
        return out;
    }

    pub fn countEvents(t: *Setup, name: []const u8) usize {
        var n: usize = 0;
        for (t.events()) |e| if (std.mem.eql(u8, e, name)) {
            n += 1;
        };
        return n;
    }

    pub fn eventAt(t: *Setup, i: ?usize) p.HookEvent {
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        return clone(t.a(), t.events_.items[i orelse t.events_.items.len - 1]) catch @panic("OOM");
    }

    fn copyOf(t: *Setup, comptime T: type, list: *std.ArrayList(T)) []const T {
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        return clone(t.a(), @as([]const T, list.items)) catch @panic("OOM");
    }

    pub fn appended(t: *Setup) []const agy.Entry {
        return t.copyOf(agy.Entry, &t.appended_);
    }

    pub fn clearAppended(t: *Setup) void {
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        t.appended_.clearRetainingCapacity();
    }

    pub fn commands(t: *Setup) []const [2][]const u8 {
        return t.copyOf([2][]const u8, &t.commands_);
    }

    pub fn turnsTold(t: *Setup) []const p.TranscriptTurn {
        return t.copyOf(p.TranscriptTurn, &t.turns_);
    }

    pub fn ended(t: *Setup) []const []const u8 {
        return t.copyOf([]const u8, &t.ended_);
    }

    pub fn received(t: *Setup, method: []const u8) []const Value {
        return t.stand.received(t.a(), method);
    }

    pub fn running(t: *Setup) usize {
        t.stand.lock();
        defer t.stand.unlock();
        return t.stand.world.running;
    }

    pub fn started(t: *Setup) usize {
        t.stand.lock();
        defer t.stand.unlock();
        return t.stand.world.started;
    }

    pub fn conversation(t: *Setup, id: []const u8) fake.FakeConversation {
        return t.stand.conversation(t.a(), id) orelse @panic("no such conversation");
    }

    pub fn fileText(t: *Setup, path: []const u8) []const u8 {
        return fs.readText(t.a(), t.io, path) catch "";
    }

    pub fn fileJson(t: *Setup, path: []const u8) !Value {
        return json.parse(t.a(), t.fileText(path));
    }

    /// The words of the last process of agy started.
    pub fn lastStart(t: *Setup) []const []const u8 {
        t.stand.lock();
        defer t.stand.unlock();
        return t.stand.world.starts.items[t.stand.world.starts.items.len - 1].args;
    }

    /// What the agent was answered to its request `id` (FakeAgy.ask), once it was.
    pub fn answerTo(t: *Setup, id: []const u8) ?Value {
        t.stand.lock();
        defer t.stand.unlock();
        for (t.stand.world.received.items) |m| {
            if (m.get("method") != null) continue;
            if (Value.asString(m.get("id"))) |x| if (std.mem.eql(u8, x, id)) return m.get("result") orelse .null;
        }
        return null;
    }

    /// The last answer the agent was given.
    pub fn lastAnswer(t: *Setup) Value {
        t.stand.lock();
        defer t.stand.unlock();
        const all = t.stand.world.received.items;
        var i = all.len;
        while (i > 0) {
            i -= 1;
            if (all[i].get("result") != null) return all[i];
        }
        @panic("the agent was answered nothing");
    }

    /// Holds the agent's next answer to `method` until the Notify returned is told.
    pub fn hold(t: *Setup, method: []const u8) *fake.Notify {
        t.stand.lock();
        defer t.stand.unlock();
        const ar = t.stand.arena.allocator();
        const gate = ar.create(fake.Notify) catch @panic("OOM");
        gate.* = .{};
        t.stand.world.hold.put(ar, method, gate) catch @panic("OOM");
        return gate;
    }

    /// What the agent of the session is writing, not an entry yet.
    pub fn beingWritten(t: *Setup, id: []const u8) ?[]const u8 {
        t.s.lock();
        defer t.s.unlock();
        const one = t.s.get(id) orelse return null;
        if (one.chunk == null) return null;
        return t.a().dupe(u8, one.chunk_text.items) catch @panic("OOM");
    }

    pub fn writing(t: *Setup, id: []const u8, text: []const u8) bool {
        return if (t.beingWritten(id)) |x| std.mem.eql(u8, x, text) else false;
    }

    // ---- waiting -----------------------------------------------------------------------------------------------------

    /// Waits until the method `f` of `t` holds of `args`, 10 s at most.
    pub fn until(t: *Setup, comptime f: anytype, args: anytype) !void {
        for (0..2000) |_| {
            if (@call(.auto, f, .{t} ++ args)) return;
            try t.io.sleep(.fromMilliseconds(5), .awake);
        }
        return error.TimedOut;
    }

    pub fn isStatus(t: *Setup, id: []const u8, status: p.SessionStatus) bool {
        return t.info(id).status == status;
    }

    pub fn idle(t: *Setup, id: []const u8) !void {
        try t.until(isStatus, .{ id, p.SessionStatus.idle });
    }

    pub fn busy(t: *Setup, id: []const u8) !void {
        try t.until(isStatus, .{ id, p.SessionStatus.busy });
    }

    fn asks(t: *Setup, id: []const u8) bool {
        return t.info(id).permission_requests != null;
    }

    pub fn waiting(t: *Setup, id: []const u8) ![]const u8 {
        try t.until(asks, .{id});
        return t.info(id).permission_requests.?[0].id;
    }

    fn got(t: *Setup, method: []const u8, n: usize) bool {
        return t.received(method).len >= n;
    }

    pub fn receives(t: *Setup, method: []const u8, n: usize) !void {
        try t.until(got, .{ method, n });
    }

    fn hasEvent(t: *Setup, name: []const u8, n: usize) bool {
        return t.countEvents(name) >= n;
    }

    pub fn event_(t: *Setup, name: []const u8) !void {
        try t.until(hasEvent, .{ name, 1 });
    }

    fn ran(t: *Setup, n: usize) bool {
        return t.running() == n;
    }

    pub fn runs(t: *Setup, n: usize) !void {
        try t.until(ran, .{n});
    }

    fn hibernation(t: *Setup, id: []const u8, x: ?p.SessionInfoHibernation) bool {
        return t.info(id).hibernation == x;
    }

    pub fn awake(t: *Setup, id: []const u8) !void {
        try t.until(hibernation, .{ id, @as(?p.SessionInfoHibernation, null) });
    }

    pub fn hibernates(t: *Setup, id: []const u8) !void {
        try t.until(hibernation, .{ id, @as(?p.SessionInfoHibernation, .hibernated) });
    }

    fn textCount(t: *Setup, id: []const u8, n: usize) bool {
        return t.texts(id).len == n;
    }

    pub fn textsReach(t: *Setup, id: []const u8, n: usize) !void {
        try t.until(textCount, .{ id, n });
    }

    fn lastIs(t: *Setup, id: []const u8, text: []const u8) bool {
        return std.mem.eql(u8, t.lastText(id), text);
    }

    pub fn lastBecomes(t: *Setup, id: []const u8, text: []const u8) !void {
        try t.until(lastIs, .{ id, text });
    }

    fn wrote(t: *Setup, id: []const u8, text: []const u8) bool {
        return std.mem.find(u8, t.written(id), text) != null;
    }

    pub fn writes(t: *Setup, id: []const u8, text: []const u8) !void {
        try t.until(wrote, .{ id, text });
    }

    fn fileHolds(t: *Setup, path: []const u8, text: []const u8) bool {
        return std.mem.find(u8, t.fileText(path), text) != null;
    }

    pub fn fileGets(t: *Setup, path: []const u8, text: []const u8) !void {
        try t.until(fileHolds, .{ path, text });
    }

    fn relaysAre(t: *Setup, n: usize) bool {
        return t.runningRelays().len == n;
    }

    pub fn relaysBecome(t: *Setup, n: usize) !void {
        try t.until(relaysAre, .{n});
    }

    fn saidBy(t: *Setup, id: []const u8, role: []const u8, text: ?[]const u8, n: usize) bool {
        const c = t.stand.conversation(t.a(), id) orelse return false;
        var found: usize = 0;
        for (c.said.items) |x| {
            if (!std.mem.eql(u8, x.role, role)) continue;
            if (text) |want| if (!std.mem.eql(u8, x.text, want)) continue;
            found += 1;
        }
        return found >= n;
    }

    /// Waits until the agent has received the prompt `text` of the session.
    pub fn receivedPrompt(t: *Setup, id: []const u8, text: []const u8) !void {
        try t.until(saidBy, .{ id, "user", @as(?[]const u8, text), 1 });
    }

    /// Waits until the agent has ended its answers to `n` prompts of the session.
    pub fn answered(t: *Setup, id: []const u8, n: usize) !void {
        try t.until(saidBy, .{ id, "agent", @as(?[]const u8, null), n });
    }
};

/// Whether `got` is the JSON `want` (objects in any order).
pub fn jsonEql(x: Value, y: Value) bool {
    switch (x) {
        .null => return y == .null,
        .bool => |v| return y == .bool and y.bool == v,
        .int => |v| return y == .int and y.int == v,
        .float => |v| return y == .float and y.float == v,
        .string => |v| return y == .string and std.mem.eql(u8, v, y.string),
        .array => |v| {
            if (y != .array or y.array.items.len != v.items.len) return false;
            for (v.items, y.array.items) |i, j| if (!jsonEql(i, j)) return false;
            return true;
        },
        .object => |v| {
            if (y != .object or y.object.count() != v.count()) return false;
            var it = v.iterator();
            while (it.next()) |e| {
                const other = y.object.get(e.key_ptr.*) orelse return false;
                if (!jsonEql(e.value_ptr.*, other)) return false;
            }
            return true;
        },
        else => return false,
    }
}

pub fn expectJson(arena: Allocator, want: []const u8, got: ?Value) !void {
    const w = try json.parse(arena, want);
    const g = got orelse Value.null;
    if (jsonEql(w, g)) return;
    std.debug.print("want {s}\n got {s}\n", .{ want, try json.stringifyAlloc(arena, g) });
    return error.TestExpectedEqual;
}

/// The value at `path` of `v`: keys of objects, and indexes of arrays as numbers.
pub fn at(v: Value, path: []const []const u8) ?Value {
    var x = v;
    for (path) |k| {
        if (x == .array) {
            const i = std.fmt.parseInt(usize, k, 10) catch return null;
            if (i >= x.array.items.len) return null;
            x = x.array.items[i];
        } else x = x.get(k) orelse return null;
    }
    return x;
}

pub fn strAt(v: Value, path: []const []const u8) []const u8 {
    return Value.asString(at(v, path)) orelse "";
}

pub fn expectTexts(want: []const Said, got: []const Said) !void {
    errdefer for (got) |x| std.debug.print("got {t}: {s}\n", .{ x.role, x.text });
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqual(w.role, g.role);
        try testing.expectEqualStrings(w.text, g.text);
    }
}

pub fn expectStrings(want: []const []const u8, got: []const []const u8) !void {
    errdefer for (got) |x| std.debug.print("got: {s}\n", .{x});
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

pub fn contains(haystack: []const u8, needle: []const u8) bool {
    return std.mem.find(u8, haystack, needle) != null;
}
