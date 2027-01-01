// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! codex_acp/tests.rs's tests of Codex's sessions over ACP, against the stand-in for codex-acp (fake_codex_acp.zig):
//! never the real codex-acp. Those of the version, of the tools' names and of the models' names are in
//! codex/codex_acp.zig.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const proc = @import("../base/proc.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const agy = @import("agy.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const reads = @import("agy_reads.zig");
const events = @import("agy_events.zig");
const codex_acp = @import("../codex/codex_acp.zig");
const relay = @import("../codex/acp_relay.zig");
const chat_mod = @import("../session/chat.zig");
const mcp = @import("../visual/mcp.zig");
const simplify = @import("../visual/simplify.zig");
const g = @import("../visual/g2rusl/root.zig");
const history = @import("../session/history.zig");
const orchestration_mod = @import("../system/orchestration.zig");
const OneKey = @import("../session/session_args.zig").OneKey;
const fake = @import("fake_codex_acp.zig");
const fake_agy = @import("../codex/fake_agy.zig");
const h = @import("agy_testing.zig");

const Value = h.Value;
const at = h.at;
const strAt = h.strAt;
const expectStrings = h.expectStrings;
const contains = h.contains;
const AgySessions = agy.AgySessions;
const FakeCodexAcp = fake.FakeCodexAcp;

const Said = struct { role: p.TranscriptEntryRole, text: []const u8 };

/// A process started: its folder, the account it runs with, the rule given to it.
const Start = struct { cwd: []const u8, account: ?[]const u8, rule: []const u8 };

/// A relay's launch that runs the relay in this process, over a new process of the stand-in.
const CodexLaunch = struct {
    acp: *FakeCodexAcp,
    group: Io.Group = .init,
    arena: std.heap.ArenaAllocator,

    fn launch(f: *CodexLaunch) relay.Launch {
        return .{ .ctx = f, .call = call };
    }

    fn call(ctx: *anyopaque, _: Allocator, cfg: relay.RelayConfig, why: *Why) error{ Failed, OutOfMemory, Canceled }!?proc.Child {
        const f: *CodexLaunch = @ptrCast(@alignCast(ctx));
        const a = f.arena.allocator();
        const own = try cfg.dupe(a);
        const io = testing.io;
        var server = relay.listen(io, own.socket) catch |e| return why.fail(a, "{t}", .{e});
        const env = try a.alloc(fake.EnvPair, own.env.len);
        for (own.env, env) |x, *o| o.* = .{ x.name, x.value };
        const pr = f.acp.process(env) catch |e| {
            server.deinit(io);
            return why.fail(a, "{t}", .{e});
        };
        const serving = relay.Serving.start(testing.allocator, io, pr.out(), pr.input(), server, own, .this(), 4242) catch |e| {
            _ = std.c.close(pr.fd);
            return why.fail(a, "{t}", .{e});
        };
        f.group.concurrent(io, run, .{ serving, own, pr }) catch @panic("a task could not start");
        return null;
    }

    fn run(serving: *relay.Serving, cfg: relay.RelayConfig, pr: fake_agy.Process) Io.Cancelable!void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        defer relay.removeFiles(arena.allocator(), testing.io, cfg);
        defer _ = std.c.close(pr.fd);
        defer serving.deinit();
        _ = try serving.wait();
    }
};

const Setup = struct {
    gpa: Allocator = testing.allocator,
    io: Io,
    dir: fs.TempDir = undefined,
    own: std.heap.ArenaAllocator = .init(testing.allocator),
    group: Io.Group = .init,
    acp: *FakeCodexAcp = undefined,
    s: *AgySessions = undefined,
    made: std.ArrayList(*AgySessions) = .empty,
    launcher: CodexLaunch = undefined,
    cwd: []const u8 = "",
    file: []const u8 = "",
    relays_dir: []const u8 = "",
    relayed: bool = false,
    keep: ?u64 = null,
    keys: ?*OneKey = null,

    mutex: Io.Mutex = .init,
    told: std.heap.ArenaAllocator = .init(testing.allocator),
    events_: std.ArrayList(p.HookEvent) = .empty,
    starts: std.ArrayList(Start) = .empty,

    fn create() !*Setup {
        return createWith(false, null);
    }

    fn createWith(relayed_on: bool, keep: ?u64) !*Setup {
        const t = try testing.allocator.create(Setup);
        t.* = .{ .io = testing.io, .relayed = relayed_on, .keep = keep };
        // Under /tmp: the relays' sockets are in it, and a path of a socket is at most about 100 bytes.
        t.dir = dir: while (true) {
            var random: [4]u8 = undefined;
            t.io.random(&random);
            const path = try std.fmt.allocPrint(t.gpa, "/tmp/gc{x}", .{&random});
            Io.Dir.cwd().createDir(t.io, path, @fromBackingInt(0o700)) catch |e| {
                t.gpa.free(path);
                if (e == error.PathAlreadyExists) continue;
                return e;
            };
            break :dir .{ .io = t.io, .gpa = t.gpa, .path = path };
        };
        const own = t.a();
        const work = try std.fmt.allocPrint(own, "{s}/work", .{t.dir.path});
        try Io.Dir.cwd().createDir(t.io, work, @fromBackingInt(0o700));
        t.cwd = try fs.canonicalize(own, t.io, work);
        t.file = try std.fmt.allocPrint(own, "{s}/codex-acp-sessions.json", .{t.dir.path});
        t.relays_dir = try std.fmt.allocPrint(own, "{s}/acp-relays/codex", .{t.dir.path});
        t.acp = try FakeCodexAcp.create(t.gpa, t.io);
        t.launcher = .{ .acp = t.acp, .arena = .init(t.gpa) };
        t.s = t.make();
        return t;
    }

    fn destroy(t: *Setup) void {
        for (t.made.items) |s| s.closeAll();
        t.group.cancel(t.io);
        for (t.made.items) |s| s.destroy();
        t.launcher.group.cancel(t.io);
        t.launcher.arena.deinit();
        t.acp.destroy();
        t.made.deinit(t.gpa);
        t.dir.deinit();
        t.own.deinit();
        t.told.deinit();
        t.gpa.destroy(t);
    }

    fn a(t: *Setup) Allocator {
        return t.own.allocator();
    }

    fn relaySet(t: *Setup) *relay.Relays {
        const r = t.a().create(relay.Relays) catch @panic("OOM");
        r.* = .{ .gpa = t.gpa, .io = t.io, .group = &t.group, .dir = t.relays_dir, .launch = t.launcher.launch() };
        if (t.keep) |k| r.keep = k;
        return r;
    }

    fn running_relays(t: *Setup) []const []const u8 {
        return t.relaySet().names(t.a()) catch @panic("OOM");
    }

    /// gasho-daemon ends (as it does to be updated or stopped by the service), and starts again with what it kept.
    fn restart(t: *Setup) !void {
        try t.s.detachAll();
        t.s = t.make();
        try t.s.load();
    }

    /// The sessions as gasho-daemon makes them when it starts (again).
    fn make(t: *Setup) *AgySessions {
        const s = AgySessions.create(t.gpa, t.io, &t.group, .{
            .flavor = &agy.CODEX,
            .file = t.file,
            .version = "1.23.0",
            .mcp = .{ .program = "/opt/gasho/current/gasho-daemon", .tools = .{} },
            .screen_keys = if (t.keys) |k| k.keys() else null,
            .ctx = t,
            .vtable = &VTABLE,
            .relay = if (t.relayed) .{ .relays = t.relaySet(), .on = relayOn, .command = relayCommand } else null,
        });
        t.made.append(t.gpa, s) catch @panic("OOM");
        return s;
    }

    const VTABLE: agy.VTable = .{
        .instructions = instructions,
        .mcpTools = mcpTools,
        .start = startAgent,
        .describe = describeFolder,
        .changed = nothing,
        .event = event,
        .append = append,
        .turn = turnBegun,
        .turnEnded = text2,
        .command = command,
        .loggedOut = loggedOut,
        .modelsChanged = nothing,
    };

    fn of(ctx: *anyopaque) *Setup {
        return @ptrCast(@alignCast(ctx));
    }

    fn instructions(_: *anyopaque, _: Allocator, _: agy.Tools) []const u8 {
        return "Gasho のルール";
    }

    /// Gasho's MCP server is given when it has tools to give.
    fn mcpTools(_: *anyopaque) agy.Tools {
        return .{ .visuals = true, .steps = true };
    }

    fn startAgent(ctx: *anyopaque, arena: Allocator, cwd: []const u8, _: bool, account: ?[]const u8, rule: []const u8, handler: agy.Handler, why: *Why) agy.Error!*agy.AcpRpc {
        const t = of(ctx);
        {
            t.mutex.lockUncancelable(t.io);
            defer t.mutex.unlock(t.io);
            const ar = t.told.allocator();
            t.starts.append(ar, clone(ar, Start{ .cwd = cwd, .account = account, .rule = rule }) catch @panic("OOM")) catch @panic("OOM");
        }
        return t.acp.connect(&t.group, handler) catch |e| why.fail(arena, "{t}", .{e});
    }

    fn describeFolder(_: *anyopaque, _: Allocator, _: []const u8) Io.Cancelable!?agy.Folder {
        return .{};
    }

    fn nothing(_: *anyopaque) void {}

    fn event(ctx: *anyopaque, e: p.HookEvent) void {
        const t = of(ctx);
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        const ar = t.told.allocator();
        t.events_.append(ar, clone(ar, e) catch @panic("OOM")) catch @panic("OOM");
    }

    fn append(_: *anyopaque, _: []const u8, _: []const agy.Entry) void {}
    fn turnBegun(_: *anyopaque, _: []const u8, _: p.TranscriptTurn) void {}
    fn text2(_: *anyopaque, _: []const u8, _: []const u8) void {}
    fn command(_: *anyopaque, _: []const u8, _: []const u8) void {}
    fn loggedOut(_: *anyopaque, _: ?[]const u8) void {}

    fn relayOn(_: *anyopaque) bool {
        return true;
    }

    /// As gasho-daemon starts codex-acp: with the account's CODEX_HOME, and a chat's config in a chat's.
    fn relayCommand(_: *anyopaque, arena: Allocator, cwd: []const u8, chat: bool, account: ?[]const u8, _: []const u8, _: *Why) agy.Error!agy.AgentCommand {
        var env: std.ArrayList(proc.EnvVar) = .empty;
        try env.append(arena, .{ .name = "CODEX_HOME", .value = try std.fmt.allocPrint(arena, "/state/accounts/codex/{s}", .{account orelse "home"}) });
        if (chat) {
            const c = chat_mod.codexAcpChatEnv();
            try env.append(arena, .{ .name = c[0], .value = c[1] });
        }
        return .{ .bin = "codex-acp", .args = &.{}, .cwd = cwd, .env = env.items };
    }

    // ---- what is done and read ---------------------------------------------------------------------------------------

    fn tryStart(t: *Setup, o: agy.Launch) !agy.Started {
        var why: Why = .{};
        var launch_ = o;
        launch_.cwd = t.cwd;
        return t.s.start(t.a(), launch_, &why) catch |e| {
            std.debug.print("{s}\n", .{why.text});
            return e;
        };
    }

    fn launch(t: *Setup) ![]const u8 {
        return (try t.tryStart(.{ .cwd = "" })).session_id;
    }

    fn launchAs(t: *Setup, account: []const u8) ![]const u8 {
        return (try t.tryStart(.{ .cwd = "", .account = account })).session_id;
    }

    fn infoOf(t: *Setup, s: *AgySessions, id: []const u8) p.SessionInfo {
        for (s.sessions(t.a())) |x| if (std.mem.eql(u8, x.session_id, id)) return x;
        @panic("no such session");
    }

    fn info(t: *Setup, id: []const u8) p.SessionInfo {
        return t.infoOf(t.s, id);
    }

    fn entries(t: *Setup, id: []const u8) []const agy.Entry {
        return t.s.page(t.a(), id, null, 1000).entries;
    }

    fn texts(t: *Setup, id: []const u8) []const Said {
        var out: std.ArrayList(Said) = .empty;
        for (t.entries(id)) |e| for (e.blocks) |b| {
            const text: []const u8 = switch (b) {
                .text => |x| x.text,
                .tool_use => |x| std.fmt.allocPrint(t.a(), "tool_use {s} {s}", .{ x.name, x.input }) catch @panic("OOM"),
                .tool_result => |x| std.fmt.allocPrint(t.a(), "tool_result {} {s}", .{ x.is_error, x.content }) catch @panic("OOM"),
                .image => "image",
                else => continue,
            };
            out.append(t.a(), .{ .role = e.role, .text = text }) catch @panic("OOM");
        };
        return out.items;
    }

    fn saidBy(t: *Setup, id: []const u8, role: p.TranscriptEntryRole) []const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (t.texts(id)) |x| if (x.role == role) out.append(t.a(), x.text) catch @panic("OOM");
        return out.items;
    }

    fn written(t: *Setup, id: []const u8) []const u8 {
        return std.mem.concat(t.a(), u8, t.saidBy(id, .assistant)) catch @panic("OOM");
    }

    fn send(t: *Setup, id: []const u8, text: []const u8) !void {
        const r = try t.input(id, .{ .text = text }, .{});
        try testing.expect(r.ok);
    }

    fn input(t: *Setup, id: []const u8, given: agy.AgyInput, sw: agy.AgySwitch) !p.CommandResult {
        return t.s.input(t.a(), id, given, sw);
    }

    fn answer(t: *Setup, id: []const u8, permission: []const u8, decision: p.PermissionDecision, answers: ?[]const p.QuestionAnswer) ?[]const u8 {
        return t.s.answer(t.a(), id, permission, decision, answers);
    }

    const Event = struct { name: []const u8, tool: ?[]const u8 };

    fn eventList(t: *Setup) []const Event {
        t.mutex.lockUncancelable(t.io);
        defer t.mutex.unlock(t.io);
        const out = t.a().alloc(Event, t.events_.items.len) catch @panic("OOM");
        for (t.events_.items, out) |e, *o| o.* = .{
            .name = t.a().dupe(u8, e.event) catch @panic("OOM"),
            .tool = if (e.tool_name) |x| t.a().dupe(u8, x) catch @panic("OOM") else null,
        };
        return out;
    }

    fn countEvents(t: *Setup, name: []const u8) usize {
        var n: usize = 0;
        for (t.eventList()) |e| if (std.mem.eql(u8, e.name, name)) {
            n += 1;
        };
        return n;
    }

    fn hasToolEvent(t: *Setup, name: []const u8, tool: []const u8) bool {
        for (t.eventList()) |e| {
            if (std.mem.eql(u8, e.name, name) and e.tool != null and std.mem.eql(u8, e.tool.?, tool)) return true;
        }
        return false;
    }

    fn params(t: *Setup, method: []const u8) []const Value {
        return t.acp.params(t.a(), method);
    }

    fn thread(t: *Setup, id: []const u8) fake.Thread {
        return t.acp.thread(t.a(), id) orelse @panic("no such thread");
    }

    fn lastPrompt(t: *Setup) []const Value {
        const all = t.params("session/prompt");
        return all[all.len - 1].get("prompt").?.array.items;
    }

    // ---- waiting -----------------------------------------------------------------------------------------------------

    fn until(t: *Setup, comptime f: anytype, args: anytype) !void {
        for (0..2000) |_| {
            if (@call(.auto, f, .{t} ++ args)) return;
            try t.io.sleep(.fromMilliseconds(5), .awake);
        }
        return error.TimedOut;
    }

    fn isStatus(t: *Setup, id: []const u8, status: p.SessionStatus) bool {
        return t.info(id).status == status;
    }

    fn idle(t: *Setup, id: []const u8) !void {
        try t.until(isStatus, .{ id, p.SessionStatus.idle });
    }

    fn asks(t: *Setup, id: []const u8) bool {
        return t.info(id).permission_requests != null;
    }

    fn waiting(t: *Setup, id: []const u8) ![]const u8 {
        try t.until(asks, .{id});
        return t.info(id).permission_requests.?[0].id;
    }

    fn startsWith(t: *Setup, id: []const u8, prefix: []const u8) bool {
        for (t.texts(id)) |x| if (std.mem.startsWith(u8, x.text, prefix)) return true;
        return false;
    }

    fn says(t: *Setup, id: []const u8, prefix: []const u8) !void {
        try t.until(startsWith, .{ id, prefix });
    }

    fn wrote(t: *Setup, id: []const u8, text: []const u8) bool {
        return contains(t.written(id), text);
    }

    fn got(t: *Setup, method: []const u8, n: usize) bool {
        return t.params(method).len >= n;
    }

    fn receives(t: *Setup, method: []const u8, n: usize) !void {
        try t.until(got, .{ method, n });
    }

    fn running(t: *Setup) usize {
        t.acp.lock();
        defer t.acp.unlock();
        return t.acp.world.running;
    }

    fn started(t: *Setup) usize {
        t.acp.lock();
        defer t.acp.unlock();
        return t.acp.world.started;
    }

    fn ran(t: *Setup, n: usize) bool {
        return t.running() == n;
    }

    fn runs(t: *Setup, n: usize) !void {
        try t.until(ran, .{n});
    }

    /// Sends `text`, and waits for its answer and the end of its turn.
    fn answered(t: *Setup, id: []const u8, text: []const u8) !void {
        try t.send(id, text);
        try t.says(id, try std.fmt.allocPrint(t.a(), "応答：{s}", .{text}));
        try t.idle(id);
    }

    fn answersCount(t: *Setup) usize {
        t.acp.lock();
        defer t.acp.unlock();
        return t.acp.world.answers.items.len;
    }

    fn lastAnswerIs(t: *Setup, want: []const u8) !void {
        t.acp.lock();
        const all = t.acp.world.answers.items;
        const last = all[all.len - 1];
        t.acp.unlock();
        try h.expectJson(t.a(), want, last);
    }
};

// ---- 2: starting, a turn, stopping -----------------------------------------------------------------------------------

test "a session of codex runs over codex acp an input starts a turn and stopping cancels it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const info = s.info(id);
    try testing.expectEqual(p.AgentKind.codex, info.agent.?);
    try testing.expectEqual(p.SessionStatus.idle, info.status);
    try testing.expectEqualStrings(s.cwd, strAt(s.params("session/new")[0], &.{"cwd"}));
    // The client says what it takes: forms, Codex's subagents as sessions, compactions.
    const init = s.params("initialize")[0];
    try h.expectJson(s.a(), "{\"form\":{}}", at(init, &.{ "clientCapabilities", "elicitation" }));
    try h.expectJson(s.a(), "{}", at(init, &.{ "clientCapabilities", "subagents" }));
    try h.expectJson(s.a(), "{}", at(init, &.{ "clientCapabilities", "session", "compaction" }));

    try s.send(id, "こんにちは");
    try s.says(id, "応答：こんにちは");
    try s.idle(id);
    try s.until(twoEvents, .{});

    try s.send(id, "長く書いて");
    try s.until(Setup.isStatus, .{ id, p.SessionStatus.busy });
    try s.receives("session/prompt", 2);
    // What it writes first has come, as it has in the Rust test by the time it looks again.
    try s.until(writingNow, .{id});
    try testing.expect(s.s.interrupt(s.a(), id).ok);
    try s.idle(id);
    const cancels = s.params("session/cancel");
    try testing.expectEqual(@as(usize, 1), cancels.len);
    try h.expectJson(s.a(), try std.fmt.allocPrint(s.a(), "{{\"sessionId\":\"{s}\"}}", .{id}), cancels[0]);
    try testing.expect(s.startsWith(id, "割り込まれました"));
    // What it had written is kept.
    try testing.expect(s.startsWith(id, "書きはじめ。"));
}

fn writingNow(s: *Setup, id: []const u8) bool {
    s.s.lock();
    defer s.s.unlock();
    const one = s.s.get(id) orelse return false;
    return one.chunk != null;
}

fn twoEvents(s: *Setup) bool {
    return s.countEvents("UserPromptSubmit") > 0 and s.countEvents("Stop") > 0;
}

// ---- 4: the model and effort -----------------------------------------------------------------------------------------

test "the model and effort picked for an input go to codex acp as its config options" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const r = try s.input(id, .{ .text = "切り替えて" }, .{ .model = "gpt-5.1-mini", .agent_effort = "high" });
    try testing.expect(r.ok and r.warning == null);
    try s.says(id, "応答：切り替えて");
    const set = s.params("session/set_config_option");
    try testing.expectEqual(@as(usize, 2), set.len);
    try testing.expectEqualStrings("model", strAt(set[0], &.{"configId"}));
    try testing.expectEqualStrings("gpt-5.1-mini", strAt(set[0], &.{"value"}));
    try testing.expectEqualStrings("reasoning_effort", strAt(set[1], &.{"configId"}));
    try testing.expectEqualStrings("high", strAt(set[1], &.{"value"}));
    const t = s.thread(id);
    try testing.expectEqualStrings("gpt-5.1-mini", t.model);
    try testing.expectEqualStrings("high", t.effort);
    try testing.expectEqualStrings("gpt-5.1-mini", s.info(id).model.?);
    try testing.expectEqualStrings("high", s.info(id).agent_effort.?);
    // An effort the model does not have is refused, and nothing is sent.
    try testing.expect(!(try s.input(id, .{ .text = "無理" }, .{ .agent_effort = "xhigh" })).ok);
}

test "a session started with the default model and effort has them in session new" {
    const s = try Setup.create();
    defer s.destroy();
    const first = try s.tryStart(.{ .cwd = "", .defaults = .{ .model = "gpt-5.1-mini", .effort = "high" } });
    try testing.expect(first.warning == null);
    // The models are read first (session/options), then given to session/new.
    try testing.expectEqualStrings(s.cwd, strAt(s.params("session/options")[0], &.{"cwd"}));
    try h.expectJson(s.a(), "[{\"configId\":\"model\",\"value\":\"gpt-5.1-mini\"},{\"configId\":\"reasoning_effort\",\"value\":\"high\"}]", s.params("session/new")[0].get("configOptions"));
    const t = s.thread(first.session_id);
    try testing.expectEqualStrings("gpt-5.1-mini", t.model);
    try testing.expectEqualStrings("high", t.effort);
    try testing.expectEqual(@as(usize, 0), s.params("session/set_config_option").len);

    // A default model codex-acp does not offer is left out, and said to be.
    const other = try s.tryStart(.{ .cwd = "", .defaults = .{ .model = "gpt-0" } });
    try testing.expect(contains(other.warning.?, "gpt-0"));
    try testing.expect(s.params("session/new")[1].get("configOptions") == null);
}

test "without session options the defaults are set once the session has opened" {
    const s = try Setup.create();
    defer s.destroy();
    s.acp.world.without_options = true;
    const started = try s.tryStart(.{ .cwd = "", .defaults = .{ .model = "gpt-5.1-mini", .effort = "high" } });
    try testing.expectEqual(@as(usize, 0), s.params("session/options").len);
    const t = s.thread(started.session_id);
    try testing.expectEqualStrings("gpt-5.1-mini", t.model);
    try testing.expectEqualStrings("high", t.effort);
}

test "codex acps models are read before any session and named as the app servers list names them" {
    const s = try Setup.create();
    defer s.destroy();
    try testing.expect(s.s.models(s.a()) == null);
    var why: Why = .{};
    try s.s.readModels(s.cwd, null, s.a(), &why);
    const models = s.s.models(s.a()).?;
    try testing.expectEqual(fake.MODELS.len, models.len);
    for (models, fake.MODELS) |m, want| try testing.expectEqualStrings(want.id, m.id);
    // The default model's efforts are its own, as codex-acp gave them.
    try expectStrings(&.{ "low", "medium", "high", "xhigh" }, models[0].efforts);
    // No session was opened: the process that read them is not left running.
    try s.runs(0);

    // The app-server's list names the same models: Gasho shows them by the same ids and names on either path.
    const server = [_]p.AgentModel{
        .{ .id = "gpt-5.2-codex", .name = "gpt-5.2-codex", .efforts = &.{ "low", "medium", "high", "xhigh" }, .default_effort = "medium" },
        .{ .id = "gpt-5.1-mini", .name = "GPT-5.1-Mini", .efforts = &.{ "medium", "high" }, .default_effort = "medium" },
    };
    const expectServer = struct {
        fn of(want: []const p.AgentModel, got: []const p.AgentModel) !void {
            try testing.expectEqual(want.len, got.len);
            for (want, got) |w, x| {
                try testing.expectEqualStrings(w.id, x.id);
                try testing.expectEqualStrings(w.name, x.name);
                try expectStrings(w.efforts, x.efforts);
            }
        }
    }.of;
    try expectServer(&server, (try codex_acp.mergeModels(s.a(), models, &server)).?);
    // Without the app-server's list, codex-acp's stands, a display name made from an id named by the id.
    const alone = (try codex_acp.mergeModels(s.a(), models, null)).?;
    try testing.expectEqualStrings("gpt-5.2-codex", alone[0].id);
    try testing.expectEqualStrings("gpt-5.2-codex", alone[0].name);
    try testing.expectEqualStrings("gpt-5.1-mini", alone[1].name);
    // Without codex-acp's, the app-server's stands.
    try expectServer(&server, (try codex_acp.mergeModels(s.a(), null, &server)).?);
}

// ---- 5: the context used ---------------------------------------------------------------------------------------------

fn hasContext(s: *Setup, id: []const u8) bool {
    return s.info(id).context != null;
}

test "the context used is shown as a session of codex shows it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "数えて");
    try s.until(hasContext, .{id});
    const c = s.info(id).context.?;
    try testing.expectEqual(@as(i64, 25840), c.used);
    try testing.expectEqual(@as(i64, 258400), c.size);
    try testing.expectEqual(@as(f64, 10.0), c.percent);
}

// ---- 6: permissions --------------------------------------------------------------------------------------------------

fn answersWith(s: *Setup, id: []const u8, option: []const u8) !void {
    try s.says(id, try std.fmt.allocPrint(s.a(), "答え：{s}", .{option}));
    try s.idle(id);
}

fn picked(s: *Setup, option: []const u8) []const u8 {
    return std.fmt.allocPrint(s.a(), "{{\"outcome\":{{\"outcome\":\"selected\",\"optionId\":\"{s}\"}}}}", .{option}) catch @panic("OOM");
}

const Choice = struct { text: []const u8, decision: p.PermissionDecision, option: []const u8 };

test "allow allow from now on and deny answer codex acp with its own options" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    for ([_]Choice{
        .{ .text = "権限が要ること", .decision = .allow, .option = "allow_once" },
        .{ .text = "権限が要ること", .decision = .always, .option = "allow_for_session" },
        .{ .text = "権限が要ること", .decision = .deny, .option = "decline" },
    }) |c| {
        try s.send(id, c.text);
        const permission = try s.waiting(id);
        const asked = s.info(id).permission_requests.?[0];
        // As a card of Codex's: its command, and what "from now on" allows.
        try testing.expectEqualStrings("Bash", asked.tool_name);
        try testing.expectEqualStrings("touch x.txt", asked.summary.?);
        try testing.expectEqualStrings("このセッションの間、同じコマンド", asked.always.?);
        try testing.expectEqual(p.SessionStatus.waiting, s.info(id).status);
        try testing.expect(s.answer(id, permission, c.decision, null) == null);
        try answersWith(s, id, c.option);
        try s.lastAnswerIs(picked(s, c.option));
    }
}

fn orchestrated(s: *Setup) ![]const u8 {
    return (try s.tryStart(.{ .cwd = "", .options = .{ .orchestration = true } })).session_id;
}

fn keyed(s: *Setup, keys: *OneKey) void {
    s.keys = keys;
    s.s = s.make();
}

// 4rtofl/Gasho.Daemon#500: as over the app-server, where Gasho's MCP server is given as approved.
test "with the orchestration tools a call of gashos mcp server is allowed once and another servers is asked for" {
    var keys: OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const s = try Setup.create();
    defer s.destroy();
    keyed(s, &keys);
    const id = try orchestrated(s);
    try s.send(id, "権限が要る gasho の道具");
    try answersWith(s, id, "allow_once");
    try testing.expect(s.info(id).permission_requests == null);
    try testing.expectEqual(@as(usize, 0), s.countEvents("Notification"));

    // The arguments of a call name no server.
    try s.send(id, "権限が要るほかの道具");
    const permission = try s.waiting(id);
    const asked = s.info(id).permission_requests.?[0];
    try testing.expectEqualStrings("mcp__other__orchestration_delegate", asked.tool_name);
    try testing.expect(s.answer(id, permission, .deny, null) == null);
    try s.idle(id);
}

// 4rtofl/Gasho.Daemon#500: the orchestration tools change nothing in a session started without them, also beside one
// that has them (one codex-acp runs both).
test "without the orchestration tools the person is asked about a call of gashos mcp server" {
    var keys: OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const s = try Setup.create();
    defer s.destroy();
    keyed(s, &keys);
    _ = try orchestrated(s);
    const id = try s.launch();
    try s.send(id, "権限が要る gasho の道具");
    const permission = try s.waiting(id);
    const asked = s.info(id).permission_requests.?[0];
    try testing.expectEqualStrings("mcp__gasho__orchestration_delegate", asked.tool_name);
    try testing.expect(s.answer(id, permission, .allow, null) == null);
    try answersWith(s, id, "allow_once");
}

fn failures(s: *Setup, n: usize) bool {
    return s.countEvents("StopFailure") == n;
}

// 4rtofl/Gasho.Daemon#511
test "a turn that codex acp ends at a usage limit is known from other failures until the next one" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    for ([_]struct { n: usize, text: []const u8, spent: bool }{
        .{ .n = 1, .text = "混雑", .spent = false },
        .{ .n = 2, .text = "上限", .spent = true },
    }) |c| {
        try s.send(id, c.text);
        try s.until(failures, .{c.n});
        try testing.expectEqual(c.spent, s.s.stoppedAtLimit(id) != null);
    }
    try s.answered(id, "続けて");
    try testing.expect(s.s.stoppedAtLimit(id) == null);
}

test "deny goes on without running the command also when codex acp offers cancel first" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "権限が要ること（止めるが先）");
    const permission = try s.waiting(id);
    try testing.expect(s.answer(id, permission, .deny, null) == null);
    try answersWith(s, id, "decline");
    // As the app-server's session answers "decline": the turn goes on, and is not cut off.
    try testing.expect(!s.startsWith(id, "割り込まれました"));
}

test "allowing from now on by codexs rule is named as lasting in every codex and preferred as the app server does" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    for ([_]Choice{
        .{ .text = "権限が要ること（ルール）", .decision = .always, .option = "accept_execpolicy_amendment" },
        // No decline offered: deny is the one choice to reject there is, which ends the turn in Codex.
        .{ .text = "権限が要ること（ルール）", .decision = .deny, .option = "cancel" },
        // Both offered: the rule, as the app-server's session offers it (codex_map's command_always).
        .{ .text = "権限が要ること（ルールとセッション）", .decision = .always, .option = "accept_execpolicy_amendment" },
    }) |c| {
        const before = s.answersCount();
        try s.send(id, c.text);
        const permission = try s.waiting(id);
        const asked = s.info(id).permission_requests.?[0];
        // A rule stays in Codex's rules and allows such commands in every session of Codex: the card says so.
        try testing.expectEqualStrings("ずっと・すべての Codex で、「touch x.txt」で始まるコマンド", asked.always.?);
        try testing.expect(s.answer(id, permission, c.decision, null) == null);
        try s.until(answersReach, .{before + 1});
        try s.idle(id);
        try s.lastAnswerIs(picked(s, c.option));
    }
}

fn answersReach(s: *Setup, n: usize) bool {
    return s.answersCount() >= n;
}

test "allowing an mcp tool from now on is named for the session or for good as codex acp offers it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    for ([_]struct { text: []const u8, option: []const u8, said: []const u8 }{
        // Both: for the session, as the app-server's session offers it.
        .{ .text = "権限が要ること（MCP）", .option = "allow_session", .said = "このセッションの間、同じコマンド" },
        // Only always: it stays for the tool's calls to come, and the card says so.
        .{ .text = "権限が要ること（MCP（ずっと））", .option = "allow_always", .said = "ずっと・すべての Codex で、このツール" },
    }) |c| {
        try s.send(id, c.text);
        const permission = try s.waiting(id);
        try testing.expectEqualStrings(c.said, s.info(id).permission_requests.?[0].always.?);
        try testing.expect(s.answer(id, permission, .always, null) == null);
        try answersWith(s, id, c.option);
    }
}

test "allowing from now on that gasho cannot name is not offered" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "権限が要ること（ホスト）");
    const permission = try s.waiting(id);
    try testing.expect(s.info(id).permission_requests.?[0].always == null);
    try testing.expect(s.answer(id, permission, .always, null) != null);
    try testing.expect(s.answer(id, permission, .allow, null) == null);
    try answersWith(s, id, "allow_once");
}

// ---- 7: questions ----------------------------------------------------------------------------------------------------

test "a question codex acp asks as a form is shown and its answer goes back" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "質問して");
    const permission = try s.waiting(id);
    const asked = s.info(id).permission_requests.?[0];
    try testing.expectEqualStrings("AskUserQuestion", asked.tool_name);
    const q = asked.questions.?[0];
    try testing.expectEqualStrings("A と B のどちらで進めますか？", q.question);
    try testing.expectEqual(@as(usize, 2), q.options.len);
    try testing.expectEqualStrings("A", q.options[0].label);
    try testing.expectEqualStrings("B", q.options[1].label);
    const answers = [_]p.QuestionAnswer{.{ .picked = &.{1} }};
    try testing.expect(s.answer(id, permission, .allow, &answers) == null);
    try s.says(id, "答え：");
    try s.lastAnswerIs("{\"action\":\"accept\",\"content\":{\"q0\":\"B\"}}");
}

// ---- 8: images and files ---------------------------------------------------------------------------------------------

test "an image goes as an image and a file as a resource link" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const file = try std.fmt.allocPrint(s.a(), "{s}/メモ 1.txt", .{s.cwd});
    try fs.write(s.io, file, "x", .{});
    const r = try s.input(id, .{
        .text = "見て",
        .images = &.{.{ .mime_type = "image/png", .path = try std.fmt.allocPrint(s.a(), "{s}/a.png", .{s.cwd}), .data = "iVBORw0KGgo=" }},
        .files = &.{file},
    }, .{});
    try testing.expect(r.ok);
    try s.receives("session/prompt", 1);
    const prompt = s.lastPrompt();
    try h.expectJson(s.a(), "{\"type\":\"image\",\"mimeType\":\"image/png\",\"data\":\"iVBORw0KGgo=\"}", prompt[0]);
    try testing.expectEqualStrings("resource_link", strAt(prompt[1], &.{"type"}));
    try testing.expectEqualStrings(try std.fmt.allocPrint(s.a(), "file://{s}/%E3%83%A1%E3%83%A2%201.txt", .{s.cwd}), strAt(prompt[1], &.{"uri"}));
    try testing.expectEqualStrings("メモ 1.txt", strAt(prompt[1], &.{"name"}));
    try h.expectJson(s.a(), "{\"type\":\"text\",\"text\":\"見て\"}", prompt[2]);
}

// ---- 9: commands and /compact ----------------------------------------------------------------------------------------

fn hasSkills(s: *Setup, id: []const u8) bool {
    return if (s.s.skills(s.a(), id).skills) |k| k.len > 0 else false;
}

fn compacted(s: *Setup, id: []const u8) bool {
    for (s.entries(id)) |e| if (e.compaction == .mark) return true;
    return false;
}

test "the commands codex acp lists are offered after a slash and compact goes to it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.until(hasSkills, .{id});
    const skills = s.s.skills(s.a(), id).skills.?;
    try testing.expectEqual(@as(usize, 3), skills.len);
    for (skills, [_][]const u8{ "compact", "review", "my-skill" }) |k, want| try testing.expectEqualStrings(want, k.name);

    try s.send(id, "/compact");
    try s.receives("session/prompt", 1);
    const prompt = s.lastPrompt();
    try testing.expectEqual(@as(usize, 1), prompt.len);
    try h.expectJson(s.a(), "{\"type\":\"text\",\"text\":\"/compact\"}", prompt[0]);
    // The compaction shows as Codex's does.
    try s.until(compacted, .{id});
}

// ---- 10: Gasho's rule and MCP server ---------------------------------------------------------------------------------

test "the rule goes as the system prompt and gashos mcp server in mcp servers" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const new = s.params("session/new")[0];
    try h.expectJson(s.a(), "{\"mode\":\"append\",\"content\":[{\"type\":\"text\",\"text\":\"Gasho のルール\"}]}", new.get("systemPrompt"));
    const servers = new.get("mcpServers").?.array.items;
    try testing.expectEqual(@as(usize, 1), servers.len);
    try testing.expectEqualStrings(mcp.SERVER_NAME, strAt(servers[0], &.{"name"}));
    try testing.expectEqualStrings("/opt/gasho/current/gasho-daemon", strAt(servers[0], &.{"command"}));
    // Not given to the process: one codex-acp runs every session of the account.
    try testing.expectEqualStrings("", s.starts.items[0].rule);
    const t = s.thread(id);
    try testing.expectEqualStrings("Gasho のルール", t.system_prompt.?);
    try testing.expectEqualStrings(s.cwd, t.cwd);
    try testing.expectEqual(@as(usize, 1), t.mcp_servers.array.items.len);
}

// ---- 11: subagents ---------------------------------------------------------------------------------------------------

test "a subagent shows as an agent call and as work in the background as codexs do" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "サブエージェントに任せて");
    try s.says(id, "子の答えを受けました");
    try s.idle(id);
    const texts = s.texts(id);
    // The call that started it, with what it was asked, and its end with what it said.
    var called = false;
    var said = false;
    for (texts) |x| {
        if (x.role == .assistant and std.mem.startsWith(u8, x.text, "tool_use Agent") and contains(x.text, "README を読んで")) called = true;
        if (x.role == .user and contains(x.text, "README は短い。")) said = true;
        // What the subagent itself said is not the session's.
        try testing.expect(!std.mem.eql(u8, x.text, "README は短い。"));
    }
    try testing.expect(called and said);
    // Its tools are told as the session's, as Codex's subagents' are.
    try testing.expect(s.hasToolEvent("PreToolUse", "Bash"));
    try testing.expect(s.hasToolEvent("PostToolUse", "Bash"));
    // It worked in the background, and is no longer listed once it has ended.
    try testing.expectEqual(@as(usize, 0), if (s.info(id).background) |b| b.len else 0);
}

fn update(s: *Setup, id: []const u8, text: []const u8) !void {
    events.onTestUpdate(s.s, id, try json.parse(s.a(), text));
}

test "a subagent at work is listed among the sessions work in the background" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    // The subagent's announcement and its running state, as codex-acp sends them on the parent.
    try update(s, id, "{\"sessionUpdate\":\"subagent_update\",\"sessionId\":\"child-1\",\"capabilities\":{},\"title\":\"explorer\"}");
    try update(s, id, "{\"sessionUpdate\":\"subagent_update\",\"sessionId\":\"child-1\",\"state\":{\"state\":\"running\"}}");
    const background = s.info(id).background.?;
    try testing.expectEqual(@as(usize, 1), background.len);
    try testing.expectEqualStrings("child-1", background[0].id);
    try testing.expectEqual(p.BackgroundTaskKind.agent, background[0].kind);
    try testing.expectEqualStrings("explorer", background[0].title);
    try update(s, id, "{\"sessionUpdate\":\"subagent_update\",\"sessionId\":\"child-1\",\"state\":{\"state\":\"idle\",\"stopReason\":\"end_turn\"}}");
    try testing.expectEqual(@as(usize, 0), if (s.info(id).background) |b| b.len else 0);
}

// ---- 12: hibernating, and opening again with session/load ------------------------------------------------------------

fn closedIs(s: *Setup, id: []const u8) bool {
    s.acp.lock();
    defer s.acp.unlock();
    const closed = s.acp.world.closed.items;
    return closed.len == 1 and std.mem.eql(u8, closed[0], id);
}

test "a session left alone hibernates and its next input opens it again with session load" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.answered(id, "一つめ");

    try s.s.hibernateIdle(0);
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(id).hibernation.?);
    try s.until(closedIs, .{id});
    // Its process ran no other session: it ends.
    try s.runs(0);

    try s.send(id, "二つめ");
    try s.says(id, "応答：二つめ");
    const load = s.params("session/load");
    try testing.expectEqual(@as(usize, 1), load.len);
    try testing.expectEqualStrings(id, strAt(load[0], &.{"sessionId"}));
    try testing.expectEqualStrings(s.cwd, strAt(load[0], &.{"cwd"}));
    // The rule goes again: a process started anew has not kept it.
    try testing.expectEqualStrings("Gasho のルール", strAt(load[0], &.{ "systemPrompt", "content", "0", "text" }));
    try testing.expectEqual(@as(usize, 0), s.params("session/resume").len);
    // What codex-acp replays stands for what Gasho kept: nothing twice.
    try expectStrings(&.{ "一つめ", "二つめ" }, s.saidBy(id, .user));
}

test "without session close a session hibernates by its process ending once no other session runs in it" {
    const s = try Setup.create();
    defer s.destroy();
    s.acp.world.without_close = true;
    const one = try s.launch();
    const two = try s.launch();
    try testing.expectEqual(@as(usize, 1), s.started());
    try s.s.hibernateIdle(0);
    try testing.expectEqual(@as(usize, 0), s.params("session/close").len);
    try s.runs(0);
    for ([_][]const u8{ one, two }) |id| try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(id).hibernation.?);
    try s.send(one, "起きて");
    try s.says(one, "応答：起きて");
    try testing.expectEqual(@as(usize, 2), s.started());
}

test "the sessions kept come back hibernated after a restart and open again with session load" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.answered(id, "前の発言");
    try s.until(keptHas, .{"応答：前の発言"});
    const again = s.make();
    try again.load();
    const info = s.infoOf(again, id);
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, info.hibernation.?);
    try testing.expectEqual(p.AgentKind.codex, info.agent.?);
    const r = try again.input(s.a(), id, .{ .text = "続き" }, .{});
    try testing.expect(r.ok);
    try s.receives("session/load", 1);
}

fn keptHas(s: *Setup, text: []const u8) bool {
    return contains(fs.readText(s.a(), s.io, s.file) catch "", text);
}

// ---- 13, 14: "!" -----------------------------------------------------------------------------------------------------

test "a command after an exclamation mark runs in the folder and goes with the next message" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try testing.expect((try s.input(id, .{ .text = "!pwd; echo おわり", .shell = true }, .{})).ok);
    try s.says(id, "<bash-stdout>");
    try s.idle(id);
    const out = try std.fmt.allocPrint(s.a(), "<bash-stdout>{s}\nおわり\n</bash-stdout><bash-stderr></bash-stderr>", .{s.cwd});
    var ran_ = false;
    var showed = false;
    for (s.saidBy(id, .user)) |t| {
        if (std.mem.eql(u8, t, "<bash-input>pwd; echo おわり</bash-input>")) ran_ = true;
        if (std.mem.eql(u8, t, out)) showed = true;
    }
    try testing.expect(ran_ and showed);
    // Codex was told nothing yet.
    try testing.expectEqual(@as(usize, 0), s.params("session/prompt").len);

    try s.send(id, "今のを見て");
    try s.receives("session/prompt", 1);
    const text = strAt(s.lastPrompt()[0], &.{"text"});
    try testing.expect(std.mem.startsWith(u8, text, "<bash-input>pwd; echo おわり</bash-input>\n"));
    try testing.expect(contains(text, out));
    try testing.expect(std.mem.endsWith(u8, text, "今のを見て"));
    // Shown as typed.
    const shown = s.saidBy(id, .user);
    try testing.expectEqualStrings("今のを見て", shown[shown.len - 1]);
    // Sent once.
    try s.idle(id);
    try s.send(id, "次");
    try s.receives("session/prompt", 2);
    const prompt = s.lastPrompt();
    try testing.expectEqual(@as(usize, 1), prompt.len);
    try h.expectJson(s.a(), "{\"type\":\"text\",\"text\":\"次\"}", prompt[0]);
}

test "stopping stops a command after an exclamation mark" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try testing.expect((try s.input(id, .{ .text = "!sleep 30; echo のこり", .shell = true }, .{})).ok);
    try s.until(Setup.isStatus, .{ id, p.SessionStatus.busy });
    const began = Io.Timestamp.now(s.io, .awake);
    try testing.expect(s.s.interrupt(s.a(), id).ok);
    try s.idle(id);
    try testing.expect(began.durationTo(Io.Timestamp.now(s.io, .awake)).toMilliseconds() < 10_000);
    // Its output has nothing after the sleep (the command itself names it).
    for (s.texts(id)) |x| try testing.expect(!(std.mem.startsWith(u8, x.text, "<bash-stdout>") and contains(x.text, "のこり")));
    try testing.expect(s.startsWith(id, "<bash-input>sleep 30"));
    // Codex is not asked to cancel: nothing of its ran.
    try testing.expectEqual(@as(usize, 0), s.params("session/cancel").len);
}

test "an exclamation mark from elsewhere than the screen goes to codex as it is" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "!ls");
    try s.receives("session/prompt", 1);
    const prompt = s.lastPrompt();
    try testing.expectEqual(@as(usize, 1), prompt.len);
    try h.expectJson(s.a(), "{\"type\":\"text\",\"text\":\"!ls\"}", prompt[0]);
}

// ---- 15: accounts ----------------------------------------------------------------------------------------------------

test "the sessions of two accounts run in two processes and those of one in one" {
    const s = try Setup.create();
    defer s.destroy();
    const home = try s.launchAs("home");
    const work = try s.launchAs("work");
    const home2 = try s.launchAs("home");
    try testing.expectEqual(@as(usize, 2), s.starts.items.len);
    try testing.expectEqualStrings("home", s.starts.items[0].account.?);
    try testing.expectEqualStrings("work", s.starts.items[1].account.?);
    try testing.expectEqual(@as(usize, 2), s.running());
    for ([_][2][]const u8{ .{ home, "home" }, .{ work, "work" }, .{ home2, "home" } }) |x| {
        try testing.expectEqualStrings(x[1], s.info(x[0]).account.?);
    }
    // Both run side by side.
    try s.send(home, "Aから");
    try s.send(work, "Bから");
    try s.says(home, "応答：Aから");
    try s.says(work, "応答：Bから");
    // Removing one leaves the process its account's other session runs in.
    try testing.expect((try s.s.remove(s.a(), home)).ok);
    try testing.expectEqual(@as(usize, 2), s.running());
    try testing.expect((try s.s.remove(s.a(), home2)).ok);
    try s.runs(1);
}

// ---- a web search ----------------------------------------------------------------------------------------------------

fn toolUses(s: *Setup, id: []const u8) []const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (s.texts(id)) |x| if (std.mem.startsWith(u8, x.text, "tool_use")) out.append(s.a(), x.text) catch @panic("OOM");
    return out.items;
}

fn searchCall(s: *Setup, input: []const u8) ![]const u8 {
    return std.fmt.allocPrint(s.a(), "tool_use WebSearch {s}", .{try @import("../codex/map.zig").stringifyPretty(s.a(), try json.parse(s.a(), input))});
}

test "a web search shows as websearch with what it searched for once it has as codexs does" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "検索して");
    try s.says(id, "調べました");
    try s.idle(id);
    // One call, as the app-server's session shows one: WebSearch, with the query and its action's fields.
    try expectStrings(&.{try searchCall(s, "{\"query\":\"acp の仕様\",\"queries\":[\"acp の仕様\"]}")}, toolUses(s, id));
    var resulted = false;
    for (s.saidBy(id, .user)) |t| if (std.mem.startsWith(u8, t, "tool_result false")) {
        resulted = true;
    };
    try testing.expect(resulted);
    try testing.expect(s.hasToolEvent("PreToolUse", "WebSearch"));
    try testing.expect(s.hasToolEvent("PostToolUse", "WebSearch"));
    for (s.eventList()) |e| try testing.expect(e.tool == null or !std.mem.eql(u8, e.tool.?, "Bash"));
}

test "a web search is not shown before it has ended and then shows what its end told" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try update(s, id, "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"ws_1\",\"kind\":\"search\",\"title\":\"Web search\",\"status\":\"in_progress\",\"rawInput\":{\"type\":\"webSearch\",\"id\":\"ws_1\",\"action\":null}}");
    // Started: told as a hook, not shown yet.
    try testing.expectEqual(@as(usize, 0), toolUses(s, id).len);
    try testing.expect(s.hasToolEvent("PreToolUse", "WebSearch"));
    // Its end, with a page it opened.
    try update(s, id, "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"ws_1\",\"title\":\"Open page: https://example.com/\",\"status\":\"completed\",\"rawInput\":{\"type\":\"webSearch\",\"id\":\"ws_1\",\"query\":\"\",\"action\":{\"type\":\"openPage\",\"url\":\"https://example.com/\"}}}");
    try expectStrings(&.{try searchCall(s, "{\"url\":\"https://example.com/\"}")}, toolUses(s, id));
    try testing.expect(s.hasToolEvent("PostToolUse", "WebSearch"));
}

// ---- 4rtofl/Gasho.Daemon#347: past conversations, opening again, forks, names, pages ---------------------------------

/// Threads of Codex no session of Gasho has: started outside Gasho, or over the app-server (the same CODEX_HOME).
const OLD = "019a0000-0000-7000-8000-000000000001";
const NAMED = "019a0000-0000-7000-8000-000000000002";
const INSIDE = "019a0000-0000-7000-8000-000000000003";
const GONE = "019a0000-0000-7000-8000-000000000099";

/// A folder inside the session's.
fn inside(s: *Setup) ![]const u8 {
    const sub = try std.fmt.allocPrint(s.a(), "{s}/sub", .{s.cwd});
    try fs.makeDirs(s.io, sub, 0o700);
    return sub;
}

fn historyAs(s: *Setup, subfolders: bool) ![]const p.PastConversation {
    return s.s.historyAs(s.a(), s.cwd, subfolders, null);
}

fn notChat(_: *anyopaque, _: []const u8) bool {
    return false;
}

const NO_CHAT: reads.ChatFolder = .{ .ctx = undefined, .call = notChat };

fn reopen(s: *Setup, id: []const u8) ![]const u8 {
    var why: Why = .{};
    return s.s.reopen(s.a(), id, NO_CHAT, null, &why);
}

fn fork(s: *Setup, id: []const u8, name: []const u8) ![]const u8 {
    var why: Why = .{};
    return s.s.fork(s.a(), id, name, null, &why) catch |e| {
        std.debug.print("{s}\n", .{why.text});
        return e;
    };
}

// 1
test "a folders past conversations are read from session list by its folder as codexs threads are listed" {
    const s = try Setup.create();
    defer s.destroy();
    const open = try s.launch();
    const sub = try inside(s);
    s.acp.addThread(OLD, s.cwd, null, "2026-12-19T10:00:00Z", &.{ .{ .role = "user", .text = "前の\n会話" }, .{ .role = "agent", .text = "はい" } });
    s.acp.addThread(NAMED, s.cwd, "名前のある会話", "2026-12-19T11:00:00Z", &.{ .{ .role = "user", .text = "x" }, .{ .role = "agent", .text = "y" } });
    s.acp.addThread(INSIDE, sub, "中の会話", "2026-12-19T12:00:00Z", &.{.{ .role = "user", .text = "z" }});
    const past = try historyAs(s, false);
    // As Codex's threads are listed: the name, else the first message as one line; the time in ms.
    try testing.expectEqual(@as(usize, 2), past.len);
    try testing.expectEqualStrings(NAMED, past[0].session_id);
    try testing.expectEqualStrings("名前のある会話", past[0].title.?);
    try testing.expectEqual(@as(i64, 1_797_678_000_000), past[0].last_activity_at);
    try testing.expectEqualStrings(OLD, past[1].session_id);
    try testing.expectEqualStrings("前の 会話", past[1].title.?);
    try testing.expectEqual(@as(i64, 1_797_674_400_000), past[1].last_activity_at);
    for (past) |c| {
        try testing.expectEqual(p.AgentKind.codex, c.agent.?);
        try testing.expectEqualStrings(s.cwd, c.cwd);
        // The session open in Gasho is listed among the sessions, not again here.
        try testing.expect(!std.mem.eql(u8, c.session_id, open));
    }
    // session/list is asked for the folder (its cwd), in the process the account's sessions run in.
    try testing.expectEqualStrings(s.cwd, strAt(s.params("session/list")[0], &.{"cwd"}));
    try testing.expectEqual(@as(usize, 1), s.started());

    // With the folders inside it: all of Codex's, those of the folder and inside it.
    const all = try historyAs(s, true);
    var ids: std.ArrayList([]const u8) = .empty;
    for (all) |c| try ids.append(s.a(), c.session_id);
    std.mem.sort([]const u8, ids.items, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    try expectStrings(&.{ OLD, NAMED, INSIDE }, ids.items);
    const lists = s.params("session/list");
    try testing.expect(lists[lists.len - 1].get("cwd") == null);
}

// 2
test "a past conversation opened again is loaded with session load shows what was said and goes on" {
    const s = try Setup.create();
    defer s.destroy();
    s.acp.addThread(OLD, s.cwd, "前の会話", "2026-12-19T10:00:00Z", &.{
        .{ .role = "user", .text = "一つめ" },
        .{ .role = "agent", .text = "答え一" },
        .{ .role = "user", .text = "二つめ" },
        .{ .role = "agent", .text = "答え二" },
    });
    _ = try historyAs(s, false);
    var id = try reopen(s, OLD);
    try testing.expectEqualStrings(OLD, id);
    const load = s.params("session/load");
    try testing.expectEqual(@as(usize, 1), load.len);
    try testing.expectEqualStrings(OLD, strAt(load[0], &.{"sessionId"}));
    try testing.expectEqualStrings(s.cwd, strAt(load[0], &.{"cwd"}));
    const info = s.info(OLD);
    try testing.expectEqualStrings("前の会話", info.name.?);
    try testing.expectEqual(p.AgentKind.codex, info.agent.?);
    const texts = s.texts(OLD);
    try testing.expectEqual(@as(usize, 4), texts.len);
    for (texts, [_]Said{
        .{ .role = .user, .text = "一つめ" },
        .{ .role = .assistant, .text = "答え一" },
        .{ .role = .user, .text = "二つめ" },
        .{ .role = .assistant, .text = "答え二" },
    }) |x, want| {
        try testing.expectEqual(want.role, x.role);
        try testing.expectEqualStrings(want.text, x.text);
    }
    // It goes on from there.
    try s.answered(OLD, "三つめ");
    try expectStrings(&.{ "一つめ", "二つめ", "三つめ" }, s.saidBy(OLD, .user));
    try testing.expectEqual(@as(usize, 6), s.thread(OLD).said.items.len);

    // One the last listing of the folder does not have is looked for among all of Codex's threads.
    const sub = try inside(s);
    s.acp.addThread(INSIDE, sub, null, "2026-12-19T12:00:00Z", &.{ .{ .role = "user", .text = "中で" }, .{ .role = "agent", .text = "はい" } });
    id = try reopen(s, INSIDE);
    try testing.expectEqualStrings(sub, s.info(id).cwd);
    try expectStrings(&.{"中で"}, s.saidBy(id, .user));
    // One Codex does not have is not found.
    var why: Why = .{};
    try testing.expectError(error.Failed, s.s.reopen(s.a(), GONE, NO_CHAT, null, &why));
    try testing.expectEqualStrings(history.NO_RECORD, why.text);
}

fn forkOf(s: *Setup, i: usize) Value {
    return s.params("session/fork")[i];
}

// 3
test "a fork is made with session fork at the end of the last turn and goes on from there" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.answered(id, "一つめ");
    try s.answered(id, "二つめ");
    const copy = try fork(s, id, "調べのフォーク");
    try testing.expect(!std.mem.eql(u8, copy, id));
    const params = forkOf(s, 0);
    try testing.expectEqualStrings(id, strAt(params, &.{"sessionId"}));
    // At the session cursor after its last turn: Codex cuts whole turns.
    try testing.expectEqualStrings("after:turn-2", strAt(params, &.{"cursorId"}));
    try testing.expectEqualStrings(s.cwd, strAt(params, &.{"cwd"}));
    try testing.expectEqualStrings("Gasho のルール", strAt(params, &.{ "systemPrompt", "content", "0", "text" }));
    // The copy has the conversation so far and its name, and runs in the same process.
    try testing.expectEqualStrings("調べのフォーク", s.info(copy).name.?);
    try testing.expectEqualStrings(s.cwd, s.info(copy).cwd);
    const theirs = s.texts(copy);
    const mine = s.texts(id);
    try testing.expectEqual(mine.len, theirs.len);
    for (mine, theirs) |x, y| try testing.expectEqualStrings(x.text, y.text);
    try testing.expectEqual(@as(usize, 1), s.started());
    // It goes on from there; the source goes on as it was.
    try s.answered(copy, "フォークで続き");
    const prompts = s.params("session/prompt");
    try testing.expectEqualStrings(copy, strAt(prompts[prompts.len - 1], &.{"sessionId"}));
    try testing.expectEqual(@as(usize, 6), s.thread(copy).said.items.len);
    try testing.expectEqual(@as(usize, 4), s.thread(id).said.items.len);

    // While a turn runs, the fork is made at the end of the last turn that ended, without the turn going on.
    try s.send(id, "長く書いて");
    try s.receives("session/prompt", 4);
    const during = try fork(s, id, "途中のフォーク");
    try testing.expectEqualStrings("after:turn-2", strAt(forkOf(s, 1), &.{"cursorId"}));
    try expectStrings(&.{ "一つめ", "二つめ" }, s.saidBy(during, .user));
    try testing.expect(s.s.interrupt(s.a(), id).ok);
    try s.idle(id);

    // A hibernated session is forked too.
    try s.s.hibernateIdle(0);
    const asleep = try fork(s, id, "眠りのフォーク");
    s.acp.lock();
    defer s.acp.unlock();
    const last = s.acp.world.forked.items[s.acp.world.forked.items.len - 1];
    try testing.expectEqualStrings(id, last.source);
    try testing.expectEqualStrings(asleep, last.copy);
}

// 4rtofl/Gasho.Daemon#500
test "a subtask and its fork are put in the mode it is kept to" {
    const s = try Setup.create();
    defer s.destroy();
    const kept: orchestration_mod.Subtask = .{ .access = .ask, .isolation = .worktree, .base = "c0ffee" };
    const started = try s.tryStart(.{ .cwd = "", .options = .{ .subtask = kept } });
    const id = started.session_id;
    try testing.expect(started.warning == null);
    try testing.expectEqualStrings("read-only", s.thread(id).mode.?);
    try s.answered(id, "一つめ");
    const copy = try fork(s, id, "写し");
    try testing.expectEqualStrings("read-only", s.thread(copy).mode.?);
    const got = s.s.subtask(s.a(), copy).?;
    try testing.expectEqual(kept.access, got.access);
    try testing.expectEqual(kept.isolation, got.isolation);
    try testing.expectEqualStrings("c0ffee", got.base.?);
}

// 4
test "renaming a session sends session set title and the past conversations have the name" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.answered(id, "一つめ");
    try testing.expect((try s.s.rename(s.a(), id, "調べもの")).ok);
    const titles = s.params("session/set_title");
    try testing.expectEqual(@as(usize, 1), titles.len);
    try h.expectJson(s.a(), try std.fmt.allocPrint(s.a(), "{{\"sessionId\":\"{s}\",\"title\":\"調べもの\"}}", .{id}), titles[0]);
    try testing.expectEqualStrings("調べもの", s.info(id).name.?);
    // Hibernated, it is renamed in Codex without being loaded.
    try s.s.hibernateIdle(0);
    try testing.expect((try s.s.rename(s.a(), id, "調べもの 2")).ok);
    try testing.expectEqual(@as(usize, 2), s.params("session/set_title").len);
    try testing.expectEqual(@as(usize, 0), s.params("session/load").len);
    try testing.expectEqualStrings("調べもの 2", s.thread(id).title.?);
    // Once Gasho lets go of it, it is among the folder's past conversations under that name.
    try testing.expect((try s.s.remove(s.a(), id)).ok);
    const past = try historyAs(s, false);
    var title: ?[]const u8 = null;
    for (past) |c| if (std.mem.eql(u8, c.session_id, id)) {
        title = c.title;
    };
    try testing.expectEqualStrings("調べもの 2", title.?);
}

// 5
test "a title codex acp tells names the session as codexs thread name updated does" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try update(s, id, "{\"sessionUpdate\":\"session_info_update\",\"title\":\"Codex の付けた題\"}");
    const info = s.info(id);
    try testing.expectEqualStrings("Codex の付けた題", info.name.?);
    try testing.expectEqualStrings("Codex の付けた題", info.title.?);
    // Named so, it is not named again after its first message.
    try s.answered(id, "最初の発言");
    try testing.expectEqualStrings("Codex の付けた題", s.info(id).name.?);
    // A blank title names nothing.
    try update(s, id, "{\"sessionUpdate\":\"session_info_update\",\"title\":\"  \"}");
    try testing.expectEqualStrings("Codex の付けた題", s.info(id).name.?);
}

fn expectTextBlock(want: []const u8, e: agy.Entry) !void {
    try testing.expectEqual(@as(usize, 1), e.blocks.len);
    try testing.expectEqualStrings(want, e.blocks[0].text.text);
}

// 6
test "an older page shows the turns before and those gasho let go of are read with session read" {
    const s = try Setup.create();
    defer s.destroy();
    // A conversation kept whole: its older pages are Gasho's own record.
    const id = try s.launch();
    try s.answered(id, "一つめ");
    try s.answered(id, "二つめ");
    var page = try s.s.readPage(s.a(), id, 2, 2);
    try testing.expectEqual(@as(i64, 0), page.start);
    try testing.expectEqual(@as(i64, 4), page.total);
    try testing.expect(page.why == null);
    try expectTextBlock("一つめ", page.entries[0]);
    try testing.expectEqual(@as(usize, 0), s.params("_session/read").len);

    // A conversation longer than Gasho keeps: what it let go of is read with _session/read, once.
    const max: usize = pure.MAX_ENTRIES;
    var said: std.ArrayList(fake.Said) = .empty;
    for (0..max) |i| {
        try said.append(s.a(), .{ .role = "user", .text = try std.fmt.allocPrint(s.a(), "質問{d}", .{i}) });
        try said.append(s.a(), .{ .role = "agent", .text = try std.fmt.allocPrint(s.a(), "答え{d}", .{i}) });
    }
    s.acp.addThread(OLD, s.cwd, null, "2026-12-19T10:00:00Z", said.items);
    _ = try historyAs(s, false);
    _ = try reopen(s, OLD);
    page = try s.s.readPage(s.a(), OLD, null, 10);
    try testing.expect(page.why == null);
    try testing.expectEqual(@as(i64, @intCast(2 * max)), page.total);
    try testing.expectEqual(page.total - 10, page.start);
    try expectTextBlock(try std.fmt.allocPrint(s.a(), "答え{d}", .{max - 1}), page.entries[page.entries.len - 1]);
    const first = try s.s.readPage(s.a(), OLD, 2, 2);
    try testing.expectEqual(@as(i64, 0), first.start);
    try testing.expectEqual(@as(usize, 2), first.entries.len);
    try expectTextBlock("質問0", first.entries[0]);
    try expectTextBlock("答え0", first.entries[1]);
    // Read without opening it (in a process of its own), and once.
    const read = s.params("_session/read");
    try testing.expectEqual(@as(usize, 1), read.len);
    try testing.expectEqualStrings(OLD, strAt(read[0], &.{"sessionId"}));
    _ = try s.s.readPage(s.a(), OLD, 4, 2);
    try testing.expectEqual(@as(usize, 1), s.params("_session/read").len);
    // The turns are those of the whole conversation, as the pages count them.
    const turns = s.s.turns(s.a(), OLD).?;
    try testing.expectEqual(max, turns.len);
    try testing.expectEqual(@as(i64, 2), turns[1].index);
}

// 6, and for 4rtofl/Gasho.Daemon#350: a conversation read again without opening it
test "a conversation is read with session read as its entries without opening it" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.answered(id, "一つめ");
    // Open in Gasho's process: read in a process of its own (codex-acp refuses a read of a session open on the
    // connection).
    var why: Why = .{};
    const read = try s.s.readConversation(s.a(), id, &why);
    try testing.expectEqual(@as(usize, 2), read.len);
    try testing.expectEqual(p.TranscriptEntryRole.user, read[0].role);
    try expectTextBlock("一つめ", read[0]);
    try testing.expectEqual(p.TranscriptEntryRole.assistant, read[1].role);
    try expectTextBlock("応答：一つめ（text）", read[1]);
    try testing.expectEqual(@as(usize, 1), s.params("_session/read").len);
    try testing.expectEqual(@as(usize, 2), s.started());
    // Its process ends with the read; the session's own conversation is as it was.
    try s.runs(1);
    try testing.expectEqual(@as(usize, 2), s.texts(id).len);
    // One Codex does not have.
    try testing.expectError(error.Failed, s.s.readConversation(s.a(), GONE, &why));
}

// 7
test "a conversation that went on elsewhere is caught up on when it is opened again with nothing twice" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.answered(id, "一つめ");
    try s.s.hibernateIdle(0);
    // Gone on over Codex's app-server (or in Codex's own client) meanwhile.
    s.acp.saidElsewhere(id, "よそで続けた", "よその答え");
    try s.answered(id, "三つめ");
    try expectStrings(&.{ "一つめ", "よそで続けた", "三つめ" }, s.saidBy(id, .user));
    const answers = s.saidBy(id, .assistant);
    try testing.expectEqual(@as(usize, 3), answers.len);
    try testing.expectEqualStrings("よその答え", answers[1]);
}

fn entry(a: Allocator, role: p.TranscriptEntryRole, text: []const u8) !agy.Entry {
    const blocks = try a.alloc(p.TranscriptBlock, 1);
    blocks[0] = .{ .text = .{ .text = text } };
    return .{ .blocks = blocks, .role = role, .uuid = text };
}

fn expectEntries(want: []const agy.Entry, got: []const agy.Entry) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, x| try testing.expectEqualStrings(w.uuid, x.uuid);
}

// 7
test "what session load replays after gashos record is added and nothing twice" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const U = p.TranscriptEntryRole.user;
    const A = p.TranscriptEntryRole.assistant;
    // Gasho's record: the commands after "!" are its own entries, sent with the next message.
    const kept = [_]agy.Entry{
        try entry(a, U, "一つめ"),
        try entry(a, A, "答え一"),
        try entry(a, U, "<bash-input>ls</bash-input>"),
        try entry(a, U, "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>"),
        try entry(a, U, "二つめ"),
        try entry(a, A, "答え二"),
    };
    const replayed = [_]agy.Entry{
        try entry(a, U, "一つめ"),
        try entry(a, A, "答え一"),
        try entry(a, U, "<bash-input>ls</bash-input>\n<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>\n\n二つめ"),
        try entry(a, A, "答え二"),
        try entry(a, U, "三つめ"),
        try entry(a, A, "答え三"),
    };
    // The turns after Gasho's record.
    try expectEntries(replayed[4..], pure.mergeReplayed(&kept, 0, &replayed));
    // Nothing kept (a past conversation opened again): all of it.
    try expectEntries(&replayed, pure.mergeReplayed(&.{}, 0, &replayed));
    // The messages Gasho let go of count: what it kept starts at its second.
    try expectEntries(replayed[4..], pure.mergeReplayed(kept[4..], 1, &replayed));
    // Nothing after Gasho's record: nothing.
    try testing.expectEqual(@as(usize, 0), pure.mergeReplayed(&kept, 0, replayed[0..4]).len);
    // A tool's result is no message of the person's.
    var result = try entry(a, U, "result");
    result.blocks = &.{.{ .tool_result = .{ .content = "ok", .is_error = false, .tool_use_id = "call_1" } }};
    const with_result = [_]agy.Entry{ replayed[0], replayed[1], result };
    try testing.expectEqual(@as(usize, 0), pure.mergeReplayed(kept[0..2], 0, &with_result).len);
}

// ---- 4rtofl/Gasho.Daemon#350: in relays ------------------------------------------------------------------------------

fn relaysAre(s: *Setup, n: usize) bool {
    return s.running_relays().len == n;
}

test "in a relay a session of codex goes on with its turn over a restart of gasho daemon" {
    const s = try Setup.createWith(true, null);
    defer s.destroy();
    const id = try s.launch();
    // codex-acp runs as the relay's child, and gasho-daemon is connected to the relay.
    try testing.expectEqual(@as(usize, 1), s.running_relays().len);
    try s.send(id, "区切り");
    // What is being written is not in the record until it is flushed: the turn has begun once codex-acp has the prompt.
    try s.receives("session/prompt", 1);
    try s.restart();
    try testing.expect(s.info(id).hibernation == null);
    // The turn goes on in the same process: what it wrote meanwhile and its end are in the conversation.
    s.acp.release();
    try s.until(Setup.wrote, .{ id, "書きおわり。" });
    try s.idle(id);
    try s.until(stoppedTimes, .{@as(usize, 1)});
    try testing.expectEqual(@as(usize, 1), s.started());
    try testing.expectEqual(@as(usize, 1), s.params("initialize").len);
    // The sessions started now run in the account's process, in the same relay.
    const other = try s.launch();
    try s.send(other, "こんにちは");
    try s.until(Setup.wrote, .{ other, "応答：こんにちは" });
    try testing.expectEqual(@as(usize, 1), s.started());
    try testing.expectEqual(@as(usize, 1), s.running_relays().len);
}

fn stoppedTimes(s: *Setup, n: usize) bool {
    return s.countEvents("Stop") >= n;
}

fn hasEnv(env: []const fake.EnvPair, name: []const u8, value: []const u8) bool {
    for (env) |x| if (std.mem.eql(u8, x[0], name) and std.mem.eql(u8, x[1], value)) return true;
    return false;
}

test "in a relay a chat of codex runs in a relay of its own with the config of a chat and goes on over a restart" {
    const s = try Setup.createWith(true, null);
    defer s.destroy();
    const session = try s.launch();
    const chat = (try s.tryStart(.{ .cwd = "", .chat = true })).session_id;
    // The chats' process is another, in a relay of its own, given the config of a chat and the account's CODEX_HOME.
    try testing.expectEqual(@as(usize, 2), s.running_relays().len);
    const envs = s.acp.envsOf(s.a(), "initialize");
    const config = chat_mod.codexAcpChatEnv();
    var chats: usize = 0;
    for (envs) |env| {
        if (hasEnv(env, config[0], config[1])) chats += 1;
        try testing.expect(hasEnv(env, "CODEX_HOME", "/state/accounts/codex/home"));
    }
    try testing.expectEqual(@as(usize, 1), chats);
    try s.send(chat, "区切り");
    try s.receives("session/prompt", 1);
    try s.restart();
    s.acp.release();
    try s.until(Setup.wrote, .{ chat, "書きおわり。" });
    try testing.expect(s.info(session).hibernation == null);
    try testing.expectEqual(@as(usize, 2), s.started());
}

fn threadEnded(s: *Setup, id: []const u8) bool {
    for (s.thread(id).said.items) |x| if (contains(x.text, "書きおわり。")) return true;
    return false;
}

test "in a relay past what it keeps the last turn of codex is read again" {
    const s = try Setup.createWith(true, 300);
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "区切りたくさん");
    try s.receives("session/prompt", 1);
    try s.s.detachAll();
    // codex-acp writes much while gasho-daemon is away, more than the relay keeps, and ends its turn.
    s.acp.release();
    try s.until(threadEnded, .{id});
    s.s = s.make();
    try s.s.load();
    // The turn is read again (codex-acp's _session/read), after a word of why: nothing is missing.
    try s.until(Setup.startsWith, .{ id, pure.RELAY_READ_AGAIN });
    try s.until(Setup.wrote, .{ id, "出力49。" });
    try testing.expect(!s.startsWith(id, pure.RELAY_GAP));
    try testing.expectEqual(@as(usize, 1), s.params("_session/read").len);
    // What is read again goes after the person's last message, which is not added again (merge_replayed counts them).
    try expectStrings(&.{"区切りたくさん"}, s.saidBy(id, .user));
    // It is shown only: the hooks heard the turn as it went, and its end once, from session/prompt's answer.
    try s.idle(id);
    try s.until(stoppedTimes, .{@as(usize, 1)});
    try testing.expectEqual(@as(usize, 1), s.countEvents("Stop"));
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ------------------------------------------------------------------

fn fixture(s: *Setup, name: []const u8) ![]const u8 {
    const path = try std.fmt.allocPrint(s.a(), "../g2rusl/fixtures/good/{s}", .{name});
    return Io.Dir.cwd().readFileAlloc(testing.io, path, s.a(), .unlimited);
}

fn reply(s: *Setup, source: []const u8) ![]const u8 {
    const t = g.ticket(source);
    return std.fmt.allocPrint(s.a(), "結論です。\n\n[g2:{s}]\n\n以上です。", .{&t});
}

fn checked(s: *Setup, call: []const u8, server: []const u8, source: []const u8) ![]const u8 {
    return json.stringifyAlloc(s.a(), try json.from(s.a(), .{
        .sessionUpdate = "tool_call",
        .toolCallId = call,
        .title = "g2_check",
        .kind = "other",
        .status = "completed",
        .rawInput = .{ .server = server, .tool = "g2_check", .arguments = .{ .source = source } },
    }));
}

fn sources(s: *Setup, id: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (s.entries(id)) |e| for (e.blocks) |b| if (b == .text) {
        for (b.text.cards orelse &.{}) |c| try out.append(s.a(), c.source);
        break;
    };
    return out.items;
}

test "the cards of a conversation are read from what codex acp plays back and its fork has them" {
    const s = try Setup.create();
    defer s.destroy();
    const bike = try fixture(s, "bike.g2");
    const choose = try fixture(s, "choose.g2");
    const first = try std.fmt.allocPrint(s.a(), "一つめ\n\n{s}", .{try simplify.note(s.a())});
    s.acp.addThread(OLD, s.cwd, "前の会話", "2026-12-19T10:00:00Z", &.{
        .{ .role = "user", .text = first },
        .{ .role = "update", .text = try checked(s, "k1", "gasho", bike) },
        .{ .role = "update", .text = try checked(s, "k2", "other", choose) },
        .{ .role = "agent", .text = try reply(s, bike) },
        .{ .role = "user", .text = "二つめ" },
        .{ .role = "agent", .text = try reply(s, choose) },
    });
    _ = try historyAs(s, false);
    const id = try reopen(s, OLD);
    try expectStrings(&.{bike}, try sources(s, id));
    // What was told with a message is not shown as the person's.
    var by_person: std.ArrayList([]const u8) = .empty;
    for (s.saidBy(id, .user)) |t| if (!std.mem.startsWith(u8, t, "tool_result")) try by_person.append(s.a(), t);
    try expectStrings(&.{ "一つめ", "二つめ" }, by_person.items);
    const copy = try fork(s, id, "写し");
    try expectStrings(&.{bike}, try sources(s, copy));
}

test "while replies are to be simple a note goes to codex acp after the message" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try testing.expect((try s.input(id, .{ .text = "一つめ", .simplify = true }, .{})).ok);
    try s.says(id, "応答：一つめ");
    try s.idle(id);
    const sent = s.lastPrompt();
    try testing.expectEqual(@as(usize, 2), sent.len);
    try testing.expectEqualStrings(try simplify.note(s.a()), strAt(sent[1], &.{"text"}));
    try expectStrings(&.{"一つめ"}, s.saidBy(id, .user));
    try testing.expect((try s.input(id, .{ .text = "二つめ", .simplify = false }, .{})).ok);
    try s.says(id, "応答：二つめ");
    try testing.expectEqual(@as(usize, 1), s.lastPrompt().len);
}

// 4rtofl/Gasho.Daemon#530.
test "a turn of codex cut with gasho daemon is told once however often it starts again" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try s.send(id, "区切り");
    try s.receives("session/prompt", 1);
    for (0..3) |_| {
        try s.restart();
        const cut = pure.turnCut(s.a(), &agy.CODEX);
        var n: usize = 0;
        for (s.saidBy(id, .system)) |t| if (std.mem.eql(u8, t, cut)) {
            n += 1;
        };
        try testing.expectEqual(@as(usize, 1), n);
        try testing.expectEqual(@as(usize, 1), s.countEvents("StopFailure"));
    }
    try testing.expectEqual(@as(usize, 1), s.params("session/prompt").len);
}
