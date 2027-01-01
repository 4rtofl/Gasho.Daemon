// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/launch/tests.rs that are not of typing (input_test.zig): a daemon whose terminal is a fake that
// draws Claude Code's screens as it starts, and whose Claude Code is a script.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const hooks = @import("../core/hooks.zig");
const protocol = @import("../proto/protocol.zig");
const screen = @import("../visual/screen.zig");
const fixtures = @import("../visual/screen_fixtures.zig");
const visual_mcp = @import("../visual/mcp.zig");
const state = @import("state.zig");
const reading = @import("reading.zig");
const launch = @import("launch.zig");
const launched = @import("launched.zig");
const managed = @import("managed.zig");
const terminal = @import("terminal.zig");
const session_args = @import("session_args.zig");
const chat = @import("chat.zig");
const asleep = @import("asleep.zig");
const history = @import("history.zig");
const repo_side = @import("repo_side.zig");
const control_session = @import("control_session.zig");
const orchestration_area = @import("../system/orchestration_area.zig");
const orchestration_call = @import("../system/orchestration_call.zig");
const wiring = @import("wiring.zig");
const claude_tmp = @import("claude_tmp.zig");
const Test = @import("daemon_test.zig").Test;
const accounts = @import("../system/accounts.zig");
const accounts_area = @import("../system/accounts_area.zig");
const model_catalog = @import("model_catalog.zig");

const io = testing.io;
const gpa = testing.allocator;

const SID = "11111111-2222-3333-4444-666666666666";
const HOST = "/x/gasho-terminal-host";
const MCP_PROGRAM = "/opt/gasho/current/gasho-daemon";
const YES_AND_HOME = "Yes, I trust this repository and my home folder";

const Shown = enum { trust, mcp, chrome, repl, exited };

fn pause(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

fn nowMs() i64 {
    return util.nowMs();
}

fn ownPid() i64 {
    return std.c.getpid();
}

/// A terminal whose Claude Code asks what a starting one asks.
const Fake = struct {
    w: *World,
    mutex: Io.Mutex = .init,
    mcp: bool = false,
    chrome: bool = false,
    warnings: []const []const u8 = &.{},
    repository: []const []const u8 = &.{},
    yes_2_1_358: ?[]const u8 = null,
    listed_as: ?[]const u8 = null,
    /// Claude Code's file, written instead of the list once the prompt is up.
    registry: ?[]const u8 = null,
    pid: i64 = 0,
    shown: Shown = .trust,
    cursor: u8 = 0,
    chrome_shown: bool = false,
    keys: std.ArrayList([]const u8) = .empty,
    started: std.ArrayList(terminal.TerminalStart) = .empty,
    killed: std.ArrayList([]const u8) = .empty,
    trusted: bool = false,
    /// Starts at the trust question, whatever is on the screen before.
    asks: bool = false,
    quiet: bool = false,
    id_first: bool = false,
    no_status: bool = false,
    blank_for_ms: ?i64 = null,
    blank_until: i64 = 0,
    /// What is in the input box of the prompt, and what was entered from it.
    box: []const u8 = "",
    entered: std.ArrayList([]const u8) = .empty,

    fn lock(f: *Fake) void {
        f.mutex.lockUncancelable(io);
    }
    fn unlock(f: *Fake) void {
        f.mutex.unlock(io);
    }
    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    fn to(f: *Fake, wanted: Shown) void {
        var s = wanted;
        if (s == .repl and f.chrome and !f.chrome_shown) {
            f.chrome_shown = true;
            s = .chrome;
        }
        f.shown = s;
        // Once its prompt is up, `claude agents` lists the session, and Claude Code's file has its id.
        if (s != .repl) return;
        const a = f.w.al();
        var line = json.parse(a, std.fmt.allocPrint(a, "{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"idle\"}}", .{ f.pid, SID }) catch unreachable) catch unreachable;
        json.put(a, &line, "cwd", .{ .string = f.w.folder }) catch unreachable;
        if (f.no_status) _ = line.object.orderedRemove("status");
        if (f.listed_as) |n| json.put(a, &line, "name", .{ .string = n }) catch unreachable;
        const one = json.stringifyAlloc(a, line) catch unreachable;
        if (f.registry) |r| {
            f.w.t.write(r, one) catch unreachable;
        } else f.w.t.write(f.w.agents, std.fmt.allocPrint(a, "[{s}]", .{one}) catch unreachable) catch unreachable;
    }

    fn startFn(ctx: *anyopaque, _: Allocator, o: terminal.TerminalStart, _: *Why) terminal.Error!i64 {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        const a = f.w.al();
        const clone = @import("../base/clone.zig").clone;
        try f.started.append(a, try clone(a, o));
        f.blank_until = if (f.blank_for_ms) |b| nowMs() + b else 0;
        if (f.id_first) if (f.registry) |r| {
            const text = try std.fmt.allocPrint(a, "{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\"}}", .{ f.pid, SID, f.w.folder });
            f.w.t.write(r, text) catch unreachable;
        };
        if (f.trusted) f.to(.repl);
        if (f.asks) f.to(.trust);
        return f.pid;
    }

    fn screenFn(ctx: *anyopaque, a: Allocator, _: []const u8, _: *Why) terminal.Error!terminal.Screen {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        const text: []const u8 = if (nowMs() < f.blank_until) "" else switch (f.shown) {
            .trust => if (f.yes_2_1_358) |yes|
                try fixtures.trustScreen2_1_358(a, f.cursor == 1, yes)
            else
                try fixtures.trustScreenIn(a, f.cursor == 1, f.warnings, f.repository),
            .mcp => try fixtures.mcpScreen(a),
            .chrome => try fixtures.chromeScreen(a),
            .repl => blk: {
                if (f.box.len > 0) {
                    const rule = "──────────────────────────────";
                    const typed = try std.fmt.allocPrint(a, "{s}\n❯ {s}\n{s}\n  ? for shortcuts\n", .{ rule, f.box, rule });
                    return .{ .plain = typed, .typed = typed };
                }
                const s = try fixtures.replScreen(a, &.{});
                break :blk if (f.quiet) try fixtures.replaced(a, s, "◐ medium · /effort", "") else s;
            },
            .exited => "",
        };
        return screen.readScreen(a, text);
    }

    fn keysFn(ctx: *anyopaque, _: Allocator, _: []const u8, list: []const []const u8, _: *Why) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        const eql = std.mem.eql;
        for (list) |k| {
            try f.keys.append(f.w.al(), try f.w.al().dupe(u8, k));
            switch (f.shown) {
                .trust => if (eql(u8, k, "Down")) {
                    f.cursor = 1;
                } else if (eql(u8, k, "Up")) {
                    f.cursor = 0;
                } else if (eql(u8, k, "Enter")) {
                    f.to(if (f.cursor != 1) .exited else if (f.mcp) .mcp else .repl);
                } else if (eql(u8, k, "Esc")) {
                    f.to(.exited);
                },
                .mcp, .chrome => if (eql(u8, k, "Esc") or eql(u8, k, "Enter")) f.to(.repl),
                .repl => if (f.box.len > 0 and eql(u8, k, "Enter")) {
                    try f.entered.append(f.w.al(), f.box);
                    f.box = "";
                },
                else => {},
            }
        }
    }

    fn pasteFn(ctx: *anyopaque, _: Allocator, _: []const u8, text: []const u8, _: *Why) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        f.box = try f.w.al().dupe(u8, text);
    }
    fn killFn(ctx: *anyopaque, _: Allocator, name: []const u8) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        try f.killed.append(f.w.al(), try f.w.al().dupe(u8, name));
        f.shown = .exited;
    }
    fn liveFn(_: *anyopaque, _: Allocator) terminal.Error![]const terminal.Named {
        return &.{};
    }
    fn helloFn(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!?terminal.HostHello {
        return null;
    }
    fn zellijFn(_: *anyopaque, _: Allocator) terminal.Error![]const []const u8 {
        return &.{};
    }
    fn useZellijFn(_: *anyopaque, _: []const u8) terminal.Error!void {}
    fn scopeFn(_: *anyopaque, _: Allocator, _: []const u8, command: []const []const u8) terminal.Error![]const []const u8 {
        return command;
    }

    const vtable: terminal.SessionTerminal.VTable = .{
        .start = startFn,
        .screen = screenFn,
        .keys = keysFn,
        .paste = pasteFn,
        .kill = killFn,
        .live = liveFn,
        .hello = helloFn,
        .zellijSessions = zellijFn,
        .useZellij = useZellijFn,
        .inOwnScope = scopeFn,
    };
};

/// A process of the test's, reaped when it ends.
const Proc = struct {
    pid: i64,
    waiter: Io.Future(void),

    fn run(c: std.process.Child) void {
        var child = c;
        _ = child.wait(io) catch {};
    }

    /// `stays`: it ignores SIGTERM.
    fn start(stays: bool) !Proc {
        const script = if (stays) "trap '' TERM; echo ready; exec sleep 30" else "echo ready; exec sleep 30";
        var child = try std.process.spawn(io, .{ .argv = &.{ "/bin/sh", "-c", script }, .stdin = .ignore, .stdout = .pipe });
        const pid: i64 = child.id.?;
        var byte: [6]u8 = undefined;
        var got: usize = 0;
        while (got < byte.len) {
            const n = std.c.read(child.stdout.?.handle, byte[got..].ptr, byte.len - got);
            if (n <= 0) break;
            got += @intCast(n);
        }
        child.stdout.?.close(io);
        child.stdout = null;
        return .{ .pid = pid, .waiter = try io.concurrent(run, .{child}) };
    }

    /// A shell that runs `script`, which prints "ready" once it does what it is meant to.
    fn run_script(script: []const u8) !Proc {
        var child = try std.process.spawn(io, .{ .argv = &.{ "/bin/sh", "-c", script }, .stdin = .ignore, .stdout = .pipe });
        const pid: i64 = child.id.?;
        var byte: [6]u8 = undefined;
        var got: usize = 0;
        while (got < byte.len) {
            const n = std.c.read(child.stdout.?.handle, byte[got..].ptr, byte.len - got);
            if (n <= 0) break;
            got += @intCast(n);
        }
        child.stdout.?.close(io);
        child.stdout = null;
        return .{ .pid = pid, .waiter = try io.concurrent(run, .{child}) };
    }

    fn end(p: *Proc) void {
        managed.signal(p.pid, .KILL);
        p.waiter.await(io);
    }

    /// Returns once it has ended and been reaped.
    fn ended(p: *Proc) void {
        p.waiter.await(io);
    }
};

const World = struct {
    t: Test,
    f: Fake,
    l: *launched.Launched,
    folder: []const u8,
    agents: []const u8,
    claude: []const u8,

    const Options = struct { mcp: bool = false };

    fn init(w: *World, o: Options) !void {
        try w.t.init(.{});
        const a = w.al();
        w.folder = try w.t.path("cloned", .{});
        w.agents = try w.t.path("agents.json", .{});
        w.claude = try w.t.path("claude-bin", .{});
        try fs.makeDirs(io, w.folder, 0o700);
        try fs.makeDirs(io, try w.t.path("claude/sessions", .{}), 0o700);
        try w.t.write(w.agents, "[]");
        try util.writeProgram(io, w.claude, try std.fmt.allocPrint(a, "#!/bin/sh\ncat '{s}'\n", .{w.agents}));
        w.t.d.cfg.claude_bin = w.claude;
        w.t.d.can_launch = true;
        w.f = .{ .w = w, .pid = ownPid() };
        w.l = try launched.Launched.create(w.t.c, .{ .context = &w.f, .vtable = &Fake.vtable }, HOST);
        w.l.enter_wait_ms = 400;
        if (o.mcp) w.l.mcp_program = MCP_PROGRAM;
        w.t.d.session.launched = w.l;
        w.t.c.launched = w.l;
        w.t.d.session.wiring = try wiring.Wiring.create(w.l);
        try w.t.d.tasks.concurrent(io, state.Central.refreshLoop, .{w.t.c});
    }

    fn deinit(w: *World) void {
        w.t.deinit();
    }

    fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    fn fmt(w: *World, comptime f: []const u8, args: anytype) []const u8 {
        return std.fmt.allocPrint(w.al(), f, args) catch unreachable;
    }

    fn registryPath(w: *World, pid: i64) []const u8 {
        return w.fmt("{s}/claude/sessions/{d}.json", .{ w.t.dir, pid });
    }

    /// Claude Code's own file of the process `pid`; `rest` is the object's other keys.
    fn registry(w: *World, pid: i64, rest: []const u8) !void {
        try w.t.write(w.registryPath(pid), w.fmt("{{{s}}}", .{rest}));
    }

    fn writeAgents(w: *World, text: []const u8) !void {
        try w.t.write(w.agents, text);
    }

    fn run(w: *World, q: launch.Launch) !launched.CommandResult {
        return launch.launch(w.l, w.al(), q);
    }

    /// A launch of the folder, trusted, under `name`.
    fn trusted(w: *World, name: ?[]const u8) !launched.CommandResult {
        return w.run(.{ .cwd = w.folder, .name = name, .trust = true });
    }

    fn record(w: *World, id: []const u8) !?managed.ManagedSession {
        return w.l.record(w.al(), id);
    }

    fn add(w: *World, m: managed.ManagedSession) !void {
        w.l.lock();
        defer w.l.unlock();
        try w.l.managed.add(m);
    }

    fn drop(w: *World, id: []const u8) void {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.remove(id);
    }

    fn readFile(w: *World, name: []const u8) ![]const u8 {
        return fs.readFile(w.al(), io, w.fmt("{s}/{s}", .{ w.t.dir, name }));
    }

    fn readJson(w: *World, name: []const u8) !json.Value {
        return json.parse(w.al(), try w.readFile(name));
    }

    fn exists(path: []const u8) bool {
        _ = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
        return true;
    }

    fn started(w: *World, i: usize) terminal.TerminalStart {
        w.f.lock();
        defer w.f.unlock();
        return w.f.started.items[i];
    }

    fn control(w: *World, req: []const u8) !json.Value {
        const v = try json.parse(w.al(), req);
        return (try control_session.onControl(w.l, w.al(), util.strOf(v.get("op")).?, v)).?;
    }

    fn listed(w: *World) ![]json.Value {
        return (try w.control("{\"op\":\"session.list\"}")).get("sessions").?.array.items;
    }

    /// The lists of sessions sent since the last look.
    fn sent(w: *World) ![]const []const json.Value {
        var out: std.ArrayList([]const json.Value) = .empty;
        for (try w.t.sentOf(&.{"sessions"})) |m| try out.append(w.al(), m.get("sessions").?.array.items);
        return out.items;
    }

    fn lastSent(w: *World) ![]const json.Value {
        const lists = try w.sent();
        return lists[lists.len - 1];
    }

    /// A session.launch of the Gasho server's; its command.result.
    fn fromScreen(w: *World, more: []const u8) !json.Value {
        const text = w.fmt("{{\"type\":\"session.launch\",\"requestId\":\"r\",\"cwd\":\"{s}\",\"trust\":true,{s}}}", .{ w.folder, more });
        try w.t.fromHub(try json.parse(w.al(), text));
        return (try w.t.next("command.result")).get("result").?;
    }

    fn tracked(w: *World) ![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        w.t.c.mutex.lockUncancelable(io);
        defer w.t.c.mutex.unlock(io);
        for (w.t.c.tracked.keys()) |k| try out.append(w.al(), try w.al().dupe(u8, k));
        return out.items;
    }
};

fn str(v: json.Value, k: []const u8) []const u8 {
    return util.strOf(v.get(k)) orelse "";
}

fn boolOf(v: json.Value, k: []const u8) ?bool {
    const x = v.get(k) orelse return null;
    return if (x == .bool) x.bool else null;
}

fn row(w: *World, id: []const u8) json.Value {
    const list = w.listed() catch unreachable;
    for (list) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
    unreachable;
}

fn find(list: []const json.Value, id: []const u8) ?json.Value {
    for (list) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
    return null;
}

fn has(text: ?[]const u8, needle: []const u8) !void {
    if (std.mem.indexOf(u8, text orelse "", needle) == null) {
        std.debug.print("\"{s}\" is not in: {?s}\n", .{ needle, text });
        return error.TextNotFound;
    }
}

fn strings(want: []const []const u8, got: []const []const u8) !void {
    errdefer for (got) |g| std.debug.print("got: {s}\n", .{g});
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn contains(args: []const []const u8, x: []const u8) bool {
    for (args) |a| if (std.mem.eql(u8, a, x)) return true;
    return false;
}

fn startsAny(args: []const []const u8, x: []const u8) bool {
    for (args) |a| if (std.mem.startsWith(u8, a, x)) return true;
    return false;
}

fn anyHas(args: []const []const u8, x: []const u8) bool {
    for (args) |a| if (std.mem.indexOf(u8, a, x) != null) return true;
    return false;
}

fn after(args: []const []const u8, flag: []const u8) ?[]const u8 {
    for (args, 0..) |a, i| if (std.mem.eql(u8, a, flag) and i + 1 < args.len) return args[i + 1];
    return null;
}

fn envOf(s: terminal.TerminalStart, k: []const u8) ?[]const u8 {
    for (s.env) |e| if (std.mem.eql(u8, e[0], k)) return e[1];
    return null;
}

fn settingsOf(w: *World, args: []const []const u8) !json.Value {
    return json.parse(w.al(), after(args, "--settings").?);
}

fn jsonEql(w: *World, a: json.Value, b: json.Value) !void {
    try testing.expectEqualStrings(try json.stringifyAlloc(w.al(), a), try json.stringifyAlloc(w.al(), b));
}

const NOT_TRUSTED = "まだ Claude Code に信頼されていません";

fn closedUnstarted(w: *World) !void {
    try testing.expectEqual(1, w.f.killed.items.len);
    try testing.expect(!w.l.has(SID));
}

test "without trust the launch stops at the question nothing is pressed and claude codes warnings come back" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.warnings = &.{" ⚠ This folder pre-approves 1 tool permission in\n .claude/settings.json:\n   Bash(ls:*)\n These will apply without asking. Only proceed if\n you trust this configuration."};
    const r = try w.run(.{ .cwd = w.folder, .name = "clone-test" });
    try testing.expect(!r.ok);
    try testing.expectEqual(true, r.needs_trust);
    try has(r.@"error", NOT_TRUSTED);
    try strings(&.{"⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(ls:*) These will apply without asking. Only proceed if you trust this configuration."}, r.trust_warnings.?);
    try testing.expectEqual(0, w.f.keys.items.len);
    try closedUnstarted(&w);
}

test "with trust a folder in a git repository is trusted with its repository and the session starts" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.repository = &.{"/home/u/.config"};
    const r = try w.trusted("clone-test");
    try testing.expect(r.ok);
    try strings(&.{ "Down", "Enter" }, w.f.keys.items);
    try testing.expectEqual(0, w.f.killed.items.len);
}

test "with trust the question of claude code 2.1.358 is answered with one yes and the session starts" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.yes_2_1_358 = "Yes, I trust this repository";
    const r = try w.trusted("clone-test");
    try testing.expectEqualStrings(SID, r.session_id.?);
    try strings(&.{ "Down", "Enter" }, w.f.keys.items);
    try testing.expectEqual(0, w.f.killed.items.len);
}

test "without trust the launch stops at the question of claude code 2.1.358 and nothing is pressed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.yes_2_1_358 = "Yes, I trust this repository";
    const r = try w.run(.{ .cwd = w.folder, .name = "clone-test" });
    try testing.expectEqual(true, r.needs_trust);
    try has(r.@"error", NOT_TRUSTED);
    try strings(&.{ "/home/u/src/Foo", "Opened from /home/u/src/Foo-worktrees/79-x", "Files here can run code without asking." }, r.trust_warnings.?);
    try testing.expectEqual(0, w.f.keys.items.len);
    try closedUnstarted(&w);
}

test "a question that would also trust the home folder is not answered even with trust and the error says why" {
    // The second as a pane too narrow for the choice wraps it.
    for ([_][]const u8{ YES_AND_HOME, "Yes, I trust this repository\n   and my home folder" }) |yes| {
        for ([_]bool{ true, false }) |trust| {
            var w: World = undefined;
            try w.init(.{});
            defer w.deinit();
            w.f.yes_2_1_358 = yes;
            const r = try w.run(.{ .cwd = w.folder, .name = "clone-test", .trust = trust });
            try testing.expect(!r.ok);
            if (trust) {
                try testing.expectEqual(null, r.needs_trust);
                try has(r.@"error", "ホームのフォルダー");
            } else {
                try testing.expectEqual(true, r.needs_trust);
                try has(r.@"error", NOT_TRUSTED);
                try testing.expectEqual(3, r.trust_warnings.?.len);
            }
            try testing.expectEqual(0, w.f.keys.items.len);
            try closedUnstarted(&w);
        }
    }
}

test "with trust the cursor is moved to yes before the one enter and the session starts" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const a = w.al();
    const r = try w.trusted("clone-test");
    try testing.expectEqualStrings(SID, r.session_id.?);
    try testing.expectEqual(null, r.warning);
    try strings(&.{ "Down", "Enter" }, w.f.keys.items);
    try testing.expectEqual(0, w.f.killed.items.len);
    try testing.expectEqualStrings(w.folder, (try w.record(SID)).?.cwd);
    try testing.expectEqual(1, w.f.started.items.len);
    const s = w.started(0);
    try strings(&.{ "--remote-control=clone-test", "--settings" }, s.args[0..2]);
    const socket = w.fmt("{s}/hooks-0.sock", .{w.t.dir});
    var hook_map = try session_args.guardHooks(a, &.{ HOST, "worktree-guard-hook" });
    for ([_]json.Value{
        try session_args.questionHooks(a, &.{ HOST, "question-hook" }, socket),
        try session_args.promptHooks(a, &.{ HOST, "prompt-hook" }, socket),
    }) |part| {
        for (part.object.keys(), part.object.values()) |k, v| try json.put(a, &hook_map, k, v);
    }
    var want = json.empty_object;
    try json.put(a, &want, "hooks", hook_map);
    try json.put(a, &want, "fastModePerSessionOptIn", .{ .bool = true });
    try json.put(a, &want, "statusLine", try json.parse(a, w.fmt("{{\"type\":\"command\",\"command\":\"'{s}' 'statusline-relay'\"}}", .{HOST})));
    const settings = try settingsOf(&w, s.args);
    try testing.expectEqual(want.object.count(), settings.object.count());
    for (want.object.keys(), want.object.values()) |k, v| try jsonEql(&w, v, settings.get(k).?);
    try testing.expectEqualStrings(w.claude, s.file);
    try testing.expectEqualStrings(socket, envOf(s, "GASHO_HOOK_SOCKET").?);
    try testing.expectEqual(null, envOf(s, "GASHO_STATUSLINE_COMMAND"));
    // Its temporary files go to the daemon's own folder.
    try testing.expectEqualStrings(w.fmt("{s}/claude-tmp", .{w.t.dir}), envOf(s, "CLAUDE_CODE_TMPDIR").?);
    try testing.expectEqualStrings("xterm-256color", envOf(s, "TERM").?);
    // The account "home": Claude Code's own folder, not named (it would move .claude.json).
    try testing.expectEqual(null, envOf(s, "CLAUDE_CONFIG_DIR"));
    // The rule about worktrees, without the plugin when it is not beside gasho-daemon.
    try testing.expectEqualStrings("--append-system-prompt", s.args[s.args.len - 2]);
    try testing.expect(!contains(s.args, "--plugin-dir"));
    try testing.expectEqualStrings(w.folder, s.cwd);
    try testing.expect(std.mem.startsWith(u8, s.name, "gasho-clone-test-"));
    const tail = s.name["gasho-clone-test-".len..];
    try testing.expectEqual(4, tail.len);
    for (tail) |c| try testing.expect(std.ascii.isHex(c) and !std.ascii.isUpper(c));
    try testing.expectEqualStrings(s.name, (try w.record(SID)).?.terminal);
    // Saved as the TypeScript gasho-daemon saves it.
    const saved = (try w.readJson("managed.json")).array.items[0];
    try testing.expectEqualStrings(SID, str(saved, "sessionId"));
    try testing.expectEqualStrings(s.name, str(saved, "terminal"));
    try testing.expectEqual(ownPid(), json.Value.asInt(saved.get("pid")).?);
    try testing.expect(saved.get("autoName") == null);
}

fn useRegistry(w: *World) void {
    w.f.registry = w.registryPath(ownPid());
}

/// `claude agents` prints nothing.
fn silentClaude(w: *World) !void {
    try util.writeProgram(io, w.claude, "#!/bin/sh\n");
}

test "with claude agents printing nothing the session starts with the id in claude codes file" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try silentClaude(&w);
    useRegistry(&w);
    const r = try w.trusted("clone-test");
    try testing.expectEqualStrings(SID, r.session_id.?);
    try testing.expectEqual(0, w.f.killed.items.len);
    try testing.expectEqualStrings(w.folder, (try w.record(SID)).?.cwd);
}

test "a claude code whose file has its id and state at once is launched within 200 ms" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try silentClaude(&w);
    w.f.trusted = true;
    useRegistry(&w);
    const at = Io.Clock.awake.now(io);
    const r = try w.run(.{ .cwd = w.folder, .name = "clone-test" });
    const took = at.durationTo(Io.Clock.awake.now(io)).toMilliseconds();
    try testing.expectEqualStrings(SID, r.session_id.?);
    try testing.expect(took <= 200);
    try testing.expectEqual(0, w.f.keys.items.len);
}

/// Claude Code's file has the session id, but not yet its state, before the question whether to trust the folder is
/// drawn.
fn idBeforeTheTrustQuestion(w: *World) !void {
    try silentClaude(w);
    useRegistry(w);
    w.f.id_first = true;
    w.f.blank_for_ms = 300;
}

test "while claude codes file has the id without a state the launch goes on and answers the trust question with one yes" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try idBeforeTheTrustQuestion(&w);
    const r = try w.trusted("clone-test");
    try testing.expectEqualStrings(SID, r.session_id.?);
    try strings(&.{ "Down", "Enter" }, w.f.keys.items);
    try testing.expectEqual(0, w.f.killed.items.len);
}

test "while claude codes file has the id without a state a launch without trust still stops at the trust question" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try idBeforeTheTrustQuestion(&w);
    const r = try w.run(.{ .cwd = w.folder, .name = "clone-test" });
    try testing.expectEqual(true, r.needs_trust);
    try has(r.@"error", NOT_TRUSTED);
    try testing.expectEqual(0, w.f.keys.items.len);
    try closedUnstarted(&w);
}

test "a claude code whose file never has a state is still launched with the id in it" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try silentClaude(&w);
    w.f.trusted = true;
    w.f.no_status = true;
    useRegistry(&w);
    const r = try w.run(.{ .cwd = w.folder, .name = "clone-test" });
    try testing.expectEqualStrings(SID, r.session_id.?);
    try testing.expectEqual(0, w.f.killed.items.len);
}

fn writeLater(path: []const u8, text: []const u8, ms: i64) void {
    pause(ms) catch return;
    Io.Dir.cwd().writeFile(io, .{ .sub_path = path, .data = text }) catch {};
}

fn nanos() i96 {
    return Io.Clock.real.now(io).nanoseconds;
}

test "while claude codes file has no id claude agents is started after a second and then once in half a second at most" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const calls = try w.t.path("calls", .{});
    try util.writeProgram(io, w.claude, w.fmt("#!/bin/sh\ndate +%s%N >> '{s}'\ncat '{s}'\n", .{ calls, w.agents }));
    w.f.trusted = true;
    // Claude Code's file is never written: only the list has the session, from 2.6 s on.
    w.f.registry = w.fmt("{s}/claude/sessions/none.json", .{w.t.dir});
    const text = w.fmt("[{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"status\":\"idle\"}}]", .{ ownPid(), SID, w.folder });
    var later = try io.concurrent(writeLater, .{ w.agents, text, 2600 });
    defer later.cancel(io);
    w.f.to(.repl);
    const begun = nanos();
    const started = try launch.claudeListed(w.l, w.al(), "t", ownPid(), w.folder, "clone-test", &.{});
    try testing.expectEqualStrings(SID, started.ok.session_id);
    var at: std.ArrayList(i96) = .empty;
    var lines = std.mem.tokenizeScalar(u8, try w.readFile("calls"), '\n');
    while (lines.next()) |l| try at.append(w.al(), try std.fmt.parseInt(i96, l, 10));
    try testing.expect(at.items.len >= 2);
    try testing.expect(at.items[0] >= begun + 1_000_000_000);
    for (at.items[0 .. at.items.len - 1], at.items[1..]) |x, y| try testing.expect(y - x >= 400_000_000);
}

fn killLater(pid: i64, ms: i64) void {
    pause(ms) catch return;
    managed.signal(pid, .KILL);
}

test "a claude code that ends before it has a session id fails the launch and its terminal is closed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try silentClaude(&w);
    w.f.registry = w.fmt("{s}/claude/sessions/none.json", .{w.t.dir});
    var c = try Proc.start(false);
    defer c.end();
    w.f.pid = c.pid;
    var later = try io.concurrent(killLater, .{ c.pid, 1500 });
    defer later.cancel(io);
    const r = try w.trusted("clone-test");
    try testing.expect(!r.ok);
    try has(r.@"error", "時間内にセッションを確認できませんでした");
    try closedUnstarted(&w);
}

test "the status line the user set up for the folder keeps running through the relay" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try fs.makeDirs(io, w.fmt("{s}/.claude", .{w.folder}), 0o700);
    try w.t.write(w.fmt("{s}/.claude/settings.json", .{w.folder}), "{\"statusLine\":{\"type\":\"command\",\"command\":\"./line.sh\",\"padding\":0}}");
    try testing.expect((try w.trusted("clone-test")).ok);
    const s = w.started(0);
    try testing.expectEqual(0, json.Value.asInt((try settingsOf(&w, s.args)).get("statusLine").?.get("padding")).?);
    try testing.expectEqualStrings("./line.sh", envOf(s, "GASHO_STATUSLINE_COMMAND").?);
}

test "the question about the folders mcp servers that follows is answered with esc and the launch says so" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.mcp = true;
    const r = try w.trusted(null);
    try testing.expectEqualStrings(SID, r.session_id.?);
    try has(r.warning, "MCP サーバーは、使わない設定にして起動しました");
    try strings(&.{ "Down", "Enter", "Esc" }, w.f.keys.items);
    // Without a name: "<folder>-gasho" until the first message names it.
    const m = (try w.record(SID)).?;
    try testing.expectEqualStrings("cloned-gasho", m.name);
    try testing.expect(m.auto_name);
}

test "an automation whose text starts with an exclamation mark starts a session that gets it as a message" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.trusted = true;
    const automations_area = @import("../system/automations_area.zig");
    try automations_area.init(w.t.d);
    const a = w.al();
    const added = @import("../system/automations_run.zig").onControl(w.t.d, a, "automation.add", try json.parse(a, w.fmt("{{\"automation\":{{\"name\":\"朝のまとめ\",\"trigger\":{{\"type\":\"schedule\",\"at\":\"09:00\"}},\"folder\":{{\"type\":\"path\",\"path\":\"{s}\"}},\"prompt\":\"!git status を見て\"}}}}", .{w.folder})));
    try testing.expectEqual(true, json.Value.asBool(added.get("ok")).?);
    // Run from a screen: its session starts, and the text is typed into it.
    try w.t.fromHub(.{ .type = "automation.run", .requestId = "r", .id = added.get("automation").?.get("id").?.string });
    const end = nowMs() + 20_000;
    while (true) {
        const n = blk: {
            w.f.lock();
            defer w.f.unlock();
            break :blk w.f.entered.items.len;
        };
        if (n > 0) break;
        if (nowMs() > end) return error.TestTimedOut;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    w.f.lock();
    defer w.f.unlock();
    try testing.expectEqual(1, w.f.entered.items.len);
    try testing.expectEqualStrings(" !git status を見て", w.f.entered.items[0]);
}

test "with chrome claude code starts with chrome its explanation is closed with enter and the session keeps it" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.chrome = true;
    const r = try w.run(.{ .cwd = w.folder, .name = "browse", .trust = true, .agent = .claude, .chrome = true });
    try testing.expectEqualStrings(SID, r.session_id.?);
    try strings(&.{ "Down", "Enter", "Enter" }, w.f.keys.items);
    try strings(&.{ "--remote-control=browse", "--chrome" }, w.started(0).args[0..2]);
    try testing.expect((try w.record(SID)).?.chrome);
    try testing.expectEqual(true, boolOf(row(&w, SID), "chrome"));
}

test "without chrome claude code starts as before and an explanation of claude in chrome is not answered" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try testing.expect((try w.trusted("plain")).ok);
    const args = w.started(0).args;
    try testing.expect(!contains(args, "--chrome") and !contains(args, "--effort"));
    try testing.expect(!(try w.record(SID)).?.chrome);
    try testing.expect(row(&w, SID).get("chrome") == null);
    try strings(&.{ "Down", "Enter" }, w.f.keys.items);
}

test "a chat of claude code starts with web tools only and is marked saved and its folder remembered" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const r = try w.run(.{ .cwd = w.folder, .name = "天気", .trust = true, .agent = .claude, .profile = .chat });
    try testing.expectEqualStrings(SID, r.session_id.?);
    const args = w.started(0).args;
    try testing.expectEqualStrings("--remote-control=天気", args[0]);
    for (try chat.claudeChatArgs(w.al(), null, true)) |x| try testing.expect(contains(args, x));
    // No plugin with the skill to start sessions, no rule about worktrees.
    try testing.expect(!contains(args, "--plugin-dir") and !contains(args, "--append-system-prompt"));
    try testing.expect((try w.record(SID)).?.isChat());
    try testing.expectEqualStrings("chat", str(row(&w, SID), "profile"));
    try testing.expectEqualStrings("chat", str((try w.readJson("managed.json")).array.items[0], "profile"));
    const folders = (try w.readJson("chat-folders.json")).array.items;
    try testing.expectEqual(1, folders.len);
    try testing.expectEqualStrings(w.folder, folders[0].string);
}

test "a chat of claude code has read held to its attachments and other sessions do not" {
    for ([_]?protocol.SessionProfile{ .chat, null }) |profile| {
        var w: World = undefined;
        try w.init(.{});
        defer w.deinit();
        const a = w.al();
        const reads = profile != null;
        const r = try w.run(.{ .cwd = w.folder, .name = "添付", .trust = true, .agent = .claude, .profile = profile });
        try testing.expectEqualStrings(SID, r.session_id.?);
        const args = w.started(0).args;
        const settings = try settingsOf(&w, args);
        try testing.expectEqual(reads, (try w.record(SID)).?.reads_attachments);
        try testing.expectEqual(reads, contains(args, "--tools=WebSearch,WebFetch,Read"));
        // Nothing allows Read but the hook.
        for (args) |x| try testing.expect(!(std.mem.startsWith(u8, x, "--allowedTools") and std.mem.indexOf(u8, x, "Read") != null));
        const before_tools = if (reads)
            try session_args.chatReadHooks(a, &.{ HOST, "chat-read-hook" }, w.fmt("{s}/attachments", .{w.t.dir}))
        else
            try session_args.guardHooks(a, &.{ HOST, "worktree-guard-hook" });
        try jsonEql(&w, before_tools.get("PreToolUse").?, settings.get("hooks").?.get("PreToolUse").?);
        // The person's own setting to run no hook does not take the chat's away.
        try testing.expectEqual(if (reads) false else null, boolOf(settings, "disableAllHooks"));
        try testing.expect(settings.get("hooks").?.get("PermissionRequest").? == .array);
    }
}

test "an ordinary session starts as before" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try testing.expect((try w.trusted("plain")).ok);
    const args = w.started(0).args;
    try testing.expect(!startsAny(args, "--tools") and !startsAny(args, "--allowedTools") and !contains(args, "--strict-mcp-config"));
    try testing.expect(contains(args, "--append-system-prompt"));
    try testing.expect(!(try w.record(SID)).?.isChat());
    try testing.expect(row(&w, SID).get("profile") == null);
    try testing.expect(!World.exists(w.fmt("{s}/chat-folders.json", .{w.t.dir})));
}

test "a session started in a folder a chat was started in before a restart is a chat too" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // As the daemon loads it at its start.
    try w.l.chat_folders.add(io, w.folder);
    w.l.chat_folders.deinit();
    w.l.chat_folders = try chat.ChatFolders.load(w.l.gpa, io, w.fmt("{s}/chat-folders.json", .{w.t.dir}));
    try testing.expect((try w.trusted("plain")).ok);
    try testing.expect(contains(w.started(0).args, "--strict-mcp-config"));
    try testing.expect((try w.record(SID)).?.isChat());
}

test "a chat is never started with claude in chrome or with a profile this version does not know" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var r = try w.run(.{ .cwd = w.folder, .trust = true, .chrome = true, .profile = .chat });
    try has(r.@"error", "Claude in Chrome");
    r = try w.run(.{ .cwd = w.folder, .trust = true, .profile = .unrecognized });
    try has(r.@"error", "gasho-daemon を更新してください");
    try testing.expectEqual(0, w.f.started.items.len);
    try testing.expect(!World.exists(w.fmt("{s}/chat-folders.json", .{w.t.dir})));
}

test "with a model and an effort level claude code starts with model before effort" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try testing.expect((try w.run(.{ .cwd = w.folder, .name = "deep", .trust = true, .effort = "high" })).ok);
    try strings(&.{ "--remote-control=deep", "--effort", "high" }, w.started(0).args[0..3]);
    w.drop(SID);
    w.f.shown = .trust;
    w.f.cursor = 0;
    try testing.expect((try w.run(.{ .cwd = w.folder, .name = "tuned", .trust = true, .effort = "high", .model = "opus" })).ok);
    try strings(&.{ "--remote-control=tuned", "--model", "opus", "--effort", "high" }, w.started(1).args[0..5]);
}

fn effortOf(w: *World) !?protocol.EffortLevel {
    return (try w.t.infoOf(SID)).effort;
}

test "a session started with an effort level has it before the first reply until the transcript records another" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.quiet = true;
    try testing.expect((try w.run(.{ .cwd = w.folder, .name = "deep", .trust = true, .effort = "high" })).ok);
    // Neither the transcript (not written before the first message) nor the screen says it: the launch's does.
    try testing.expectEqual(.high, try effortOf(&w));
    try testing.expectEqualStrings("high", str((try w.lastSent())[0], "effort"));
    // Kept for after /clear, as one the transcript records is.
    try testing.expectEqualStrings("high", (try w.record(SID)).?.effort().?);
    try w.t.c.refreshWait();
    try testing.expectEqual(.high, try effortOf(&w));
    // The first reply was made with another one (a change before it): the transcript's goes first.
    const project = w.fmt("{s}/claude/projects/{s}", .{ w.t.dir, try history.projectDirName(w.al(), w.folder) });
    try fs.makeDirs(io, project, 0o700);
    try w.t.write(w.fmt("{s}/{s}.jsonl", .{ project, SID }), "{\"type\":\"assistant\",\"uuid\":\"a1\",\"effort\":\"medium\",\"message\":{\"model\":\"claude-opus-5-5\",\"content\":[{\"type\":\"text\",\"text\":\"はい\"}]}}\n");
    // Written after it was first seen: streamed from its start.
    try w.t.c.refreshWait();
    try reading.pollTails(w.t.c);
    try testing.expectEqual(.medium, try effortOf(&w));
}

test "a session started without an effort level has none until the transcript or the screen says one" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.f.quiet = true;
    try testing.expect((try w.trusted("plain")).ok);
    try w.t.c.refreshWait();
    try testing.expectEqual(null, try effortOf(&w));
    try testing.expectEqual(null, (try w.record(SID)).?.effort());
}

test "a launch from another session remembers it as the parent by the id it has now" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const a = w.al();
    var parent = managed.ManagedSession.init("parent-now", "t-p", ownPid(), w.t.dir, "parent");
    parent.previous_ids = &.{"parent-before"};
    try w.add(parent);
    try testing.expect((try w.run(.{ .cwd = w.folder, .name = "child", .trust = true, .launched_by = "parent-before" })).ok);
    const by = (try w.record(SID)).?.launched_by.?;
    try testing.expectEqualStrings("parent-now", by.session_id);
    try testing.expectEqualStrings(w.t.dir, by.cwd);
    // The parent goes on under a new id (/clear): the child names it by that one.
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.rekey("parent-now", "parent-later");
    }
    try testing.expectEqualStrings("parent-later", str(row(&w, SID), "launchedBy"));
    var one = [_]protocol.SessionInfo{state.newSession(.{ .session_id = SID, .cwd = "/x" })};
    try testing.expectEqualStrings("parent-later", launch.view(w.l, a, &one)[0].launched_by.?.session_id);
    // Once Gasho no longer keeps the parent, it stays as it was remembered.
    w.drop("parent-later");
    try testing.expectEqualStrings("parent-now", str(row(&w, SID), "launchedBy"));
    // A session gasho-daemon does not know of is no parent.
    try testing.expectEqual(null, try launch.parentAt(w.l, a, "stranger"));
}

fn ok(v: json.Value) !void {
    if (boolOf(v, "ok") != true) {
        std.debug.print("{s}\n", .{str(v, "error")});
        return error.NotOk;
    }
}

fn viewed(w: *World) protocol.SessionInfo {
    const one = w.al().alloc(protocol.SessionInfo, 1) catch unreachable;
    one[0] = state.newSession(.{ .session_id = SID, .cwd = "/x" });
    return launch.view(w.l, w.al(), one)[0];
}

test "a session a reaction starts is marked and saved and one it starts is not" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try ok(try w.control(w.fmt("{{\"op\":\"session.launch\",\"cwd\":\"{s}\",\"name\":\"朝のまとめ\",\"trust\":true,\"reactionId\":\"a1\"}}", .{w.folder})));
    try testing.expectEqualStrings("a1", (try w.record(SID)).?.reaction_id.?);
    try testing.expectEqualStrings("a1", str((try w.readJson("managed.json")).array.items[0], "reactionId"));
    try testing.expectEqualStrings("a1", str(row(&w, SID), "reactionId"));
    try testing.expectEqualStrings("a1", viewed(&w).reaction_id.?);
    // A session it starts with `gasho-daemon session launch` is a person's, as one started from a screen is.
    w.drop(SID);
    var parent = managed.ManagedSession.init("parent", "t-p", ownPid(), w.t.dir, "朝のまとめ");
    parent.reaction_id = "a1";
    try w.add(parent);
    w.f.shown = .trust;
    w.f.cursor = 0;
    try ok(try w.control(w.fmt("{{\"op\":\"session.launch\",\"cwd\":\"{s}\",\"name\":\"child\",\"trust\":true,\"launchedBy\":\"parent\"}}", .{w.folder})));
    const child = (try w.record(SID)).?;
    try testing.expectEqualStrings("parent", child.launched_by.?.session_id);
    try testing.expectEqual(null, child.reaction_id);
    try testing.expectEqual(null, viewed(&w).reaction_id);
    try testing.expect(row(&w, SID).get("reactionId") == null);
}

fn launchedArgs(w: *World, asked: []const u8) ![]const []const u8 {
    w.drop(SID);
    w.f.shown = .trust;
    w.f.cursor = 0;
    try ok(try w.control(w.fmt("{{\"op\":\"session.launch\",\"cwd\":\"{s}\",\"name\":\"defaults\",\"trust\":true{s}}}", .{ w.folder, asked })));
    return w.started(w.f.started.items.len - 1).args;
}

fn defaults(w: *World, effort: ?[]const u8, model: ?[]const u8) !void {
    var v = try json.parse(w.al(), "{\"type\":\"launch.defaults\"}");
    if (effort) |e| try json.put(w.al(), &v, "effort", .{ .string = e });
    if (model) |m| try json.put(w.al(), &v, "model", .{ .string = m });
    try w.t.fromHub(v);
}

test "a launch from the control socket starts with the gasho servers default model and effort level" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // The Gasho server has told nothing (an older one never does): the arguments are those of before.
    const plain = try launchedArgs(&w, "");
    try testing.expect(!contains(plain, "--model") and !contains(plain, "--effort"));
    try strings(&.{ "--model", "claude-sonnet-5-5" }, (try launchedArgs(&w, ",\"model\":\"claude-sonnet-5-5\""))[1..3]);
    try defaults(&w, "high", "opus");
    try strings(&.{ "--model", "opus", "--effort", "high" }, (try launchedArgs(&w, ""))[1..5]);
    // session launch --effort goes before the default effort level, and --model before the default model.
    try strings(&.{ "--model", "opus", "--effort", "low" }, (try launchedArgs(&w, ",\"effort\":\"low\""))[1..5]);
    try strings(&.{ "--model", "claude-sonnet-5-5", "--effort", "high" }, (try launchedArgs(&w, ",\"model\":\"claude-sonnet-5-5\""))[1..5]);
    // Set back to Claude Code's own defaults.
    try defaults(&w, null, null);
    try strings(plain[0..2], (try launchedArgs(&w, ""))[0..2]);
    // Forgotten at the next welcome, after which a Gasho server that has them says them again.
    try defaults(&w, "high", "opus");
    @import("area.zig").onReady(w.t.d);
    try testing.expect(!contains(try launchedArgs(&w, ""), "--model"));
    // 4rtofl/Gasho.Epic#1159: another of Claude Code's models as the default, and asked for.
    try defaults(&w, null, "claude-mythos-5-2");
    try strings(&.{ "--model", "claude-mythos-5-2" }, (try launchedArgs(&w, ""))[1..3]);
    try strings(&.{ "--model", "claude-opus-4-8" }, (try launchedArgs(&w, ",\"model\":\"claude-opus-4-8\""))[1..3]);
    // A value `--model` cannot take, and "default" (Claude Code's own), start without it.
    for ([_][]const u8{ "-x", "a b", "", "default" }) |no| {
        try defaults(&w, null, no);
        try testing.expect(!contains(try launchedArgs(&w, ""), "--model"));
    }
}

test "a session launched from a screen starts with the model asked for an alias or another of claude codes" {
    const cases = [_]struct { []const u8, ?[]const u8 }{
        .{ ",\"model\":\"claude-mythos-5-2\"", "claude-mythos-5-2" },
        .{ ",\"model\":\"opus\"", "opus" },
        .{ ",\"model\":\"default\"", null },
        .{ ",\"model\":\"--settings\"", null },
        .{ "", null },
    };
    for (cases) |case| {
        var w: World = undefined;
        try w.init(.{});
        defer w.deinit();
        try ok(try w.fromScreen(w.fmt("\"name\":\"m\"{s}", .{case[0]})));
        const got = after(w.started(0).args, "--model");
        if (case[1]) |m| try testing.expectEqualStrings(m, got.?) else try testing.expectEqual(null, got);
    }
}

test "ending sessions opened outside gasho signals the process claude agents lists for each and kills none that stays" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const a = w.al();
    var ends = try Proc.start(false);
    defer ends.end();
    var stays = try Proc.start(true);
    defer stays.end();
    w.l.end_wait_ms = 500;
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"out-1\"}},{{\"pid\":{d},\"sessionId\":\"out-2\"}}]", .{ ends.pid, stays.pid }));
    // "gone": `claude agents` no longer lists it, so it has ended already.
    const r = try launch.end(w.l, a, &.{ "out-1", "out-2", "gone" });
    try testing.expect(r.ok);
    const ended = try a.dupe([]const u8, r.ended.?);
    std.mem.sort([]const u8, ended, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    try strings(&.{ "gone", "out-1" }, ended);
    try has(r.warning, "終了しませんでした");
    ends.ended();
    try testing.expect(!managed.isAlive(ends.pid));
    try testing.expect(managed.isAlive(stays.pid));
    // One that Gasho started is not ended here.
    try w.add(managed.ManagedSession.init("mine", "t", stays.pid, "/x", "mine"));
    try has((try launch.end(w.l, a, &.{"mine"})).@"error", "セッションを削除してください");
}

test "after a restart no sessions are sent before the first refresh has ended also one that failed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    w.t.c.emitSessions();
    try testing.expectEqual(0, (try w.sent()).len);
    try w.writeAgents("not json");
    try w.t.c.refreshWait();
    var lists = try w.sent();
    try testing.expectEqual(1, lists.len);
    try testing.expectEqual(0, lists[0].len);
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"s1\",\"cwd\":\"{s}\",\"status\":\"idle\"}}]", .{ ownPid(), w.folder }));
    try w.t.c.refreshWait();
    lists = try w.sent();
    try testing.expectEqual(1, lists.len);
    try testing.expectEqualStrings("s1", str(lists[0][0], "sessionId"));
}

test "in the plugins data folder a session gasho started is listed and heard and a plugins own claude code never is" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const folder = try w.t.path("plugin-data/kanban/plugins", .{});
    try fs.makeDirs(io, folder, 0o700);
    // "gasho": started by Gasho there (the kanban's panel); "own": a Claude Code the plugin's daemon part runs itself.
    try w.add(managed.ManagedSession.init("gasho", "t", ownPid(), folder, "gasho"));
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"gasho\",\"cwd\":\"{s}\",\"status\":\"idle\"}},{{\"pid\":{d},\"sessionId\":\"own\",\"cwd\":\"{s}\",\"status\":\"idle\"}}]", .{ ownPid(), folder, ownPid(), folder }));
    try w.t.c.refreshWait();
    const list = try w.lastSent();
    try testing.expectEqual(1, list.len);
    try testing.expectEqualStrings("gasho", str(list[0], "sessionId"));
    var theirs = try Held.ask(&w, "PreToolUse", "gasho", folder);
    try testing.expect(theirs != null);
    theirs.?.end();
    try testing.expect(try Held.ask(&w, "PreToolUse", "own", folder) == null);
}

/// A hook the daemon holds: the test is the connection that waits for its answer.
const Held = struct {
    hold: hooks.Hold,

    fn ask(w: *World, event: []const u8, id: []const u8, cwd: []const u8) !?Held {
        const text = w.fmt("{{\"hook_event_name\":\"{s}\",\"session_id\":\"{s}\",\"cwd\":\"{s}\",\"tool_name\":\"Bash\",\"tool_input\":{{\"command\":\"ls\"}}}}", .{ event, id, cwd });
        const h = w.t.c.onReceived(w.al(), .{ .hook = try json.parse(w.al(), text) }) orelse return null;
        return .{ .hold = h };
    }

    fn answered(h: *const Held) bool {
        return h.hold.reply.event.isSet();
    }

    fn end(h: *Held) void {
        const r = h.hold.reply;
        r.abandoned.store(true, .release);
        if (r.refs.fetchSub(1, .acq_rel) == 1) {
            if (r.body) |b| r.gpa.free(b);
            r.gpa.destroy(r);
        }
        if (h.hold.done) |d| d.call(d.ctx, io, true);
    }
};

fn tmpId(w: *World, n: u32) []const u8 {
    return w.fmt("11111111-2222-3333-4444-{d:0>12}", .{n});
}

fn setAge(path: []const u8, age_s: i64) !void {
    const at: Io.Timestamp = .{ .nanoseconds = nanos() - @as(i96, age_s) * 1_000_000_000 };
    var buf: [std.fs.max_path_bytes]u8 = undefined;
    const z = try std.fmt.bufPrintSentinel(&buf, "{s}", .{path}, 0);
    const t: std.c.timespec = .{ .sec = @intCast(@divTrunc(at.nanoseconds, 1_000_000_000)), .nsec = 0 };
    const times = [2]std.c.timespec{ t, t };
    if (std.c.utimensat(std.c.AT.FDCWD, z, &times, 0) != 0) return error.NotSet;
}

const LONG_AGO: i64 = 30 * 24 * 3600;

/// A session's temporary folder as Claude Code leaves it, last changed long ago.
fn oldTmpFolder(w: *World, id: []const u8) ![]const u8 {
    const dir = w.fmt("{s}/claude-tmp/claude-{d}/-home-rg-repo/{s}", .{ w.t.dir, claude_tmp.uid(), id });
    const pad = w.fmt("{s}/scratchpad", .{dir});
    try fs.makeDirs(io, pad, 0o700);
    try setAge(pad, LONG_AGO);
    try setAge(dir, LONG_AGO);
    return dir;
}

/// A process's folder (`s/<name>`, Claude Code 2.1.34x) made now, with what is in it last changed long ago.
fn oldProcessFolder(w: *World, name: []const u8) ![]const u8 {
    const dir = w.fmt("{s}/claude-tmp/claude-{d}/s/{s}", .{ w.t.dir, claude_tmp.uid(), name });
    const pad = w.fmt("{s}/scratchpad", .{dir});
    try fs.makeDirs(io, pad, 0o700);
    const note = w.fmt("{s}/a.png", .{pad});
    try w.t.write(note, "png");
    for ([_][]const u8{ note, pad, dir }) |p| try setAge(p, LONG_AGO);
    return dir;
}

/// No clean-up of its own after a refresh: the test runs them.
fn noSweeps(w: *World) void {
    w.t.c.sessions_read.store(true, .seq_cst);
}

fn kept(w: *World, id: []const u8) bool {
    for (w.tracked() catch unreachable) |x| if (std.mem.eql(u8, x, id)) return true;
    return false;
}

fn agentRow(w: *World, pid: i64, id: []const u8) []const u8 {
    return w.fmt("{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"status\":\"idle\"}}", .{ pid, id, w.folder });
}

test "a session claude agents leaves out is kept with its permission requests while its claude code runs it for three refreshes and ten seconds" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    noSweeps(&w);
    var runs = try Proc.start(false);
    defer runs.end();
    var ends = try Proc.start(false);
    defer ends.end();
    const kept_id = tmpId(&w, 1);
    const ended_id = tmpId(&w, 2);
    const reused_id = tmpId(&w, 3);
    try w.registry(runs.pid, w.fmt("\"sessionId\":\"{s}\"", .{kept_id}));
    try w.registry(ends.pid, w.fmt("\"sessionId\":\"{s}\"", .{ended_id}));
    // This test's process stands for a PID that another Claude Code has taken since: its file names another session.
    try w.registry(ownPid(), w.fmt("\"sessionId\":\"{s}\"", .{tmpId(&w, 4)}));
    const listed = w.fmt("[{s},{s},{s}]", .{ agentRow(&w, runs.pid, kept_id), agentRow(&w, ends.pid, ended_id), agentRow(&w, ownPid(), reused_id) });
    try w.writeAgents(listed);
    try w.t.c.refreshWait();
    var asked = (try Held.ask(&w, "PermissionRequest", kept_id, w.folder)).?;
    defer asked.end();
    var asked_ended = (try Held.ask(&w, "PermissionRequest", ended_id, w.folder)).?;
    defer asked_ended.end();
    const tmp = try oldTmpFolder(&w, kept_id);
    const tmp_reused = try oldTmpFolder(&w, reused_id);

    managed.signal(ends.pid, .KILL);
    ends.ended();
    try w.writeAgents("[]");
    try w.t.c.refreshWait();
    try strings(&.{kept_id}, try w.tracked());
    try testing.expect(!asked.answered());
    try testing.expect(asked_ended.answered() and asked_ended.hold.reply.body == null);
    try w.t.c.sweepTmp();
    try testing.expect(World.exists(tmp));
    try testing.expect(!World.exists(tmp_reused));

    // Output in another form fails, and changes nothing.
    try w.writeAgents("{\"agents\":[]}");
    try w.t.c.refreshWait();
    try strings(&.{kept_id}, try w.tracked());

    // Left out three times in a row, it stays until ten seconds have passed since the first.
    try w.writeAgents("[]");
    try w.t.c.refreshWait();
    try w.t.c.refreshWait();
    try strings(&.{kept_id}, try w.tracked());
    // Listed again, it starts over: ten seconds on, the second time it is left out is not yet the third.
    try w.writeAgents(listed);
    try w.t.c.refreshWait();
    try w.writeAgents("[]");
    try w.t.c.refreshWait();
    {
        w.t.c.mutex.lockUncancelable(io);
        defer w.t.c.mutex.unlock(io);
        const u = w.t.c.unlisted.getPtr(kept_id).?;
        u.since = u.since.addDuration(.fromSeconds(-11));
    }
    try w.t.c.refreshWait();
    try strings(&.{kept_id}, try w.tracked());
    try testing.expect(!asked.answered());
    try w.t.c.refreshWait();
    try testing.expectEqual(0, (try w.tracked()).len);
    try testing.expect(asked.answered() and asked.hold.reply.body == null);
}

fn until(comptime pred: anytype, args: anytype) !void {
    const end = nowMs() + 10_000;
    while (!@call(.auto, pred, args)) {
        if (nowMs() > end) return error.TimedOut;
        try pause(10);
    }
}

fn ownsPid(w: *World, pid: i64) bool {
    w.l.lock();
    defer w.l.unlock();
    return w.l.own_pids.contains(pid);
}

fn launchTask(w: *World, q: launch.Launch) anyerror!launched.CommandResult {
    return launch.launch(w.l, w.al(), q);
}

test "a claude code that gasho is starting or removing is neither sent nor ended as one opened outside gasho" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var mine = try Proc.start(false);
    defer mine.end();
    w.f.pid = mine.pid;
    // Its trust question stays up a moment, so that the launch is still going while it is looked at.
    w.f.blank_for_ms = 1500;
    // Listed before its prompt is up (Claude Code lists it at once): not sent, and not ended from outside.
    try w.writeAgents(w.fmt("[{s}]", .{agentRow(&w, mine.pid, SID)}));
    var launching = try io.concurrent(launchTask, .{ &w, launch.Launch{ .cwd = w.folder, .name = "mine", .trust = true } });
    try until(ownsPid, .{ &w, mine.pid });
    try w.t.c.refreshWait();
    for (try w.sent()) |list| try testing.expect(find(list, SID) == null);
    const r = try launch.end(w.l, w.al(), &.{SID});
    try testing.expect(!r.ok);
    try testing.expect(managed.isAlive(mine.pid));
    try testing.expect((try launching.await(io)).ok);
    try testing.expectEqual(true, boolOf(find(try w.lastSent(), SID).?, "managed"));
    // Taken off Gasho's sessions at once, it runs on until SIGTERM ends it. The refresh after it is still given a
    // listing that has it, as one read just before it ended is.
    try testing.expect((try launch.remove(w.l, w.al(), SID)).ok);
    mine.ended();
    try testing.expect(!managed.isAlive(mine.pid));
    try w.t.c.refreshWait();
    for (try w.sent()) |list| {
        if (find(list, SID)) |s| try testing.expectEqual(true, boolOf(s, "managed"));
    }
    try testing.expectEqual(1, w.f.killed.items.len);
}

const OLD = "aaaaaaaa-0000-4000-8000-000000000001";
const NEW = "aaaaaaaa-0000-4000-8000-000000000002";
const OTHER = "aaaaaaaa-0000-4000-8000-000000000003";

fn wip(w: *World, id: []const u8, pid: i64, launched_at: i64) !void {
    var m = managed.ManagedSession.init(id, "t-old", pid, w.folder, "-wip");
    m.launched_at = launched_at;
    try w.add(m);
}

fn startedRow(w: *World, pid: i64, id: []const u8, status: []const u8, started_at: i64) ![]const u8 {
    return w.fmt("[{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"status\":\"{s}\",\"startedAt\":{d}}}]", .{ pid, id, w.folder, status, started_at });
}

fn dirEntries(w: *World, path: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var d = try Io.Dir.cwd().openDir(io, path, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    while (try it.next(io)) |e| try out.append(w.al(), try w.al().dupe(u8, e.name));
    std.mem.sort([]const u8, out.items, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    return out.items;
}

test "after clear a session started from gasho goes on under its new id with its waiting inputs attachments and pin" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var claude = try Proc.start(false);
    defer claude.end();
    // Busy: nothing is typed meanwhile.
    try w.registry(claude.pid, w.fmt("\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"busy\"", .{ claude.pid, OLD }));
    const launched_at = nowMs();
    try wip(&w, OLD, claude.pid, launched_at);
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(OLD, .{ .text = "次の指示" });
    }
    const attachments = try w.t.path("attachments", .{});
    for ([_][]const u8{ OLD, NEW, OTHER }) |id| try fs.makeDirs(io, w.fmt("{s}/{s}", .{ attachments, id }), 0o700);
    w.t.c.pins.set(OLD, true);
    // A Claude Code that got the same PID after the session was recorded is another one.
    try w.writeAgents(try startedRow(&w, claude.pid, NEW, "busy", launched_at + 1000));
    try w.t.c.refreshWait();
    try testing.expect(w.l.has(OLD));
    // /clear: the same Claude Code, listed under a new id.
    try w.writeAgents(try startedRow(&w, claude.pid, NEW, "busy", launched_at - 1000));
    try w.t.c.refreshWait();
    try testing.expect(!w.l.has(OLD));
    try testing.expect(w.t.c.pins.has(NEW) and !w.t.c.pins.has(OLD));
    {
        w.l.lock();
        defer w.l.unlock();
        try testing.expectEqualStrings("次の指示", (try w.l.managed.waiting(w.al(), NEW))[0].text);
    }
    const s = find(try w.lastSent(), NEW).?;
    try testing.expectEqual(true, boolOf(s, "managed"));
    try testing.expectEqualStrings("-wip", str(s, "name"));
    try testing.expectEqualStrings(OLD, s.get("previousSessionIds").?.array.items[0].string);
    const saved = (try w.readJson("managed.json")).array.items[0];
    const at = json.Value.asInt(saved.get("inputs").?.array.items[0].get("savedAt")).?;
    try testing.expectEqualStrings(
        w.fmt("{{\"sessionId\":\"{s}\",\"pid\":{d},\"cwd\":\"{s}\",\"name\":\"-wip\",\"launchedAt\":{d},\"promptHook\":true,\"previousIds\":[\"{s}\"],\"inputs\":[{{\"text\":\"次の指示\",\"savedAt\":{d}}}],\"terminal\":\"t-old\"}}", .{ NEW, claude.pid, w.folder, launched_at, OLD, at }),
        try json.stringifyAlloc(w.al(), saved),
    );
    // gasho-daemon session send|remove <the id from before> finds it.
    const listed = (try w.listed())[0];
    try testing.expectEqualStrings(NEW, str(listed, "sessionId"));
    try testing.expectEqualStrings(OLD, listed.get("previousSessionIds").?.array.items[0].string);
    // An input to the id from before waits under the new one.
    const r = try @import("input.zig").input(w.l, w.al(), "r3", OLD, "前の ID で", .{}, &.{});
    try testing.expectEqual(true, r.queued);
    {
        w.l.lock();
        defer w.l.unlock();
        try testing.expectEqual(2, w.l.managed.pending(NEW));
    }
    // The files attached before /clear stay while the session runs, and go with it, as its pin does.
    try w.l.pruneAttachments();
    try strings(&.{ OLD, NEW }, try dirEntries(&w, attachments));
    try testing.expect((try launch.remove(w.l, w.al(), NEW)).ok);
    try testing.expectEqual(0, (try dirEntries(&w, attachments)).len);
    try testing.expectEqualStrings("[]\n", try w.readFile("pinned-sessions.json"));
    claude.ended();
    try testing.expect(!managed.isAlive(claude.pid));
}

test "a new session is answered with only after a list of sessions that has it is sent also while a refresh runs" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // `claude agents` takes a while, as on a busy machine.
    try util.writeProgram(io, w.claude, w.fmt("#!/bin/sh\nsleep 0.6\ncat '{s}'\n", .{w.agents}));
    w.f.trusted = true;
    // A refresh reads `claude agents` before the session starts.
    w.t.c.scheduleRefresh(.zero);
    try pause(100);
    const r = try w.run(.{ .cwd = w.folder, .name = "x" });
    try testing.expectEqualStrings(SID, r.session_id.?);
    try testing.expectEqual(true, boolOf(find(try w.lastSent(), SID).?, "managed"));
}

fn sweeping(w: *World) bool {
    return !w.t.c.sweeping_claude_tmp.load(.seq_cst);
}

test "temporary folders are given removed with the session once it has ended and kept while needed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const tmp_root = try w.t.path("claude-tmp", .{});
    // One that cannot be used: Claude Code starts with its default one.
    try w.t.write(tmp_root, "a file");
    try testing.expect((try w.trusted("x")).ok);
    try testing.expectEqual(null, envOf(w.started(0), "CLAUDE_CODE_TMPDIR"));
    try Io.Dir.cwd().deleteFile(io, tmp_root);
    // The first refresh started the first clean-up; one at a time.
    try pause(200);
    try until(sweeping, .{&w});

    const GONE = "aaaaaaaa-0000-4000-8000-0000000000a1";
    const EARLIER = "aaaaaaaa-0000-4000-8000-0000000000a2";
    const OPENING = "aaaaaaaa-0000-4000-8000-0000000000a3";
    const RUNNING = "aaaaaaaa-0000-4000-8000-0000000000a4";
    const gone = try oldTmpFolder(&w, GONE);
    const earlier = try oldTmpFolder(&w, EARLIER);
    const opening = try oldTmpFolder(&w, OPENING);
    const running = try oldTmpFolder(&w, RUNNING);
    const own = try oldTmpFolder(&w, SID);
    var m = (try w.record(SID)).?;
    m.previous_ids = &.{EARLIER};
    try w.add(m);
    {
        w.l.lock();
        defer w.l.unlock();
        const until_ = Io.Clock.awake.now(io).addDuration(.fromSeconds(30));
        try w.l.claude_tmp_opening.put(w.l.gpa, OPENING, @intCast(@divTrunc(until_.nanoseconds, std.time.ns_per_ms)));
    }
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"{s}\"}}]", .{ ownPid(), RUNNING }));
    // Nothing is removed without the list of what runs.
    try util.writeProgram(io, w.claude, "#!/bin/sh\nexit 1\n");
    try w.t.c.sweepTmp();
    try testing.expect(World.exists(gone));
    try util.writeProgram(io, w.claude, w.fmt("#!/bin/sh\ncat '{s}'\n", .{w.agents}));
    try w.t.c.sweepTmp();
    try testing.expect(!World.exists(gone));
    try testing.expect(World.exists(earlier) and World.exists(opening) and World.exists(running) and World.exists(own));
    // Removing the session removes its folder once its Claude Code has ended (this test's process does not: its
    // folder is left for the clean-up).
    try launch.removeClaudeTmp(w.l, try w.l.gpa.dupe(u8, SID), ownPid());
    try testing.expect(World.exists(own));
    var c = try Proc.start(false);
    c.end();
    w.drop(SID);
    try launch.removeClaudeTmp(w.l, try w.l.gpa.dupe(u8, SID), c.pid);
    try testing.expect(!World.exists(own));
}

fn idsAre(list: []const json.Value, id: []const u8, previous: ?[]const u8) !void {
    try testing.expectEqual(1, list.len);
    try testing.expectEqualStrings(id, str(list[0], "sessionId"));
    try testing.expectEqual(true, boolOf(list[0], "managed"));
    if (previous) |p| {
        try testing.expectEqualStrings(p, list[0].get("previousSessionIds").?.array.items[0].string);
    } else try testing.expect(list[0].get("previousSessionIds") == null);
}

fn hasRecord(w: *World, id: []const u8) bool {
    return w.l.has(id);
}

fn refreshTask(w: *World) void {
    w.t.c.refreshWait() catch {};
}

test "while clear gives a session started from gasho its new id every list of sessions sent has it" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var claude = try Proc.start(false);
    defer claude.end();
    const launched_at = nowMs();
    try wip(&w, OLD, claude.pid, launched_at);
    try w.writeAgents(try startedRow(&w, claude.pid, OLD, "idle", launched_at - 1000));
    try w.t.c.refreshWait();
    // The sessions are sent for something else (a hook, a permission request) while the new id is saved.
    w.l.save_lock.lockUncancelable(io);
    try w.writeAgents(try startedRow(&w, claude.pid, NEW, "idle", launched_at - 1000));
    var refresh = try io.concurrent(refreshTask, .{&w});
    until(hasRecord, .{ &w, NEW }) catch |e| {
        w.l.save_lock.unlock(io);
        return e;
    };
    w.t.c.emitSessions();
    w.l.save_lock.unlock(io);
    refresh.await(io);
    const lists = try w.sent();
    try testing.expectEqual(2, lists.len);
    try idsAre(lists[0], OLD, null);
    try idsAre(lists[1], NEW, OLD);
}

test "the conversation from before clear opened again while a refresh runs is no longer sent among the sessions earlier ids" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // The conversation opened again is the one the fake terminal's Claude Code says it has (in its file).
    w.f.trusted = true;
    useRegistry(&w);
    var claude = try Proc.start(false);
    defer claude.end();
    const launched_at = nowMs();
    try w.writeAgents(try startedRow(&w, claude.pid, NEW, "idle", launched_at - 1000));
    try wip(&w, SID, claude.pid, launched_at);
    try w.t.c.refreshWait();
    try idsAre(try w.lastSent(), NEW, SID);
    const project = try w.t.projects();
    try w.t.write(w.fmt("{s}/{s}.jsonl", .{ project, SID }), w.fmt("{{\"type\":\"user\",\"cwd\":\"{s}\",\"message\":{{\"role\":\"user\",\"content\":\"前の会話\"}}}}\n", .{w.folder}));
    // `claude agents` takes a while, as on a busy machine: a refresh reads it before the conversation is opened.
    try util.writeProgram(io, w.claude, w.fmt("#!/bin/sh\nsleep 0.6\ncat '{s}'\n", .{w.agents}));
    w.t.c.scheduleRefresh(.zero);
    try pause(100);
    const r = try asleep.@"resume"(w.l, w.al(), SID, null);
    try testing.expect(r.ok);
    const list = try w.lastSent();
    const s = find(list, NEW).?;
    try testing.expectEqual(true, boolOf(s, "managed"));
    try testing.expect(s.get("previousSessionIds") == null);
}

test "the clean up keeps the folders of the ids a running session had before clear until that session is gone" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const first = try oldTmpFolder(&w, tmpId(&w, 1));
    const cleared = try oldTmpFolder(&w, tmpId(&w, 2));
    const another = try oldTmpFolder(&w, tmpId(&w, 4));
    try w.add(managed.ManagedSession.init(tmpId(&w, 1), "t", ownPid(), w.folder, "s"));
    noSweeps(&w);
    // Started as 1, then /clear made it 2 and 3. Another Claude Code's id is not this session's.
    try w.writeAgents(w.fmt("[{s},{s}]", .{ agentRow(&w, ownPid(), tmpId(&w, 2)), agentRow(&w, 0x7ffffff0, tmpId(&w, 4)) }));
    try w.t.c.refreshWait();
    try w.writeAgents(w.fmt("[{s}]", .{agentRow(&w, ownPid(), tmpId(&w, 3))}));
    try w.t.c.refreshWait();
    try strings(&.{ tmpId(&w, 1), tmpId(&w, 2) }, (try w.record(tmpId(&w, 3))).?.previous_ids.?);
    try w.t.c.sweepTmp();
    try testing.expect(World.exists(first));
    try testing.expect(World.exists(cleared));
    try testing.expect(!World.exists(another));
    w.drop(tmpId(&w, 3));
    w.t.untrack(tmpId(&w, 3));
    try w.writeAgents("[]");
    try w.t.c.sweepTmp();
    try testing.expect(!World.exists(first));
    try testing.expect(!World.exists(cleared));
}

test "a session that opens an earlier id of a running one again does not take that ids folder with it when removed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    noSweeps(&w);
    const ended: i64 = 0x7ffffff0;
    const dir = try oldTmpFolder(&w, tmpId(&w, 1));
    var a = managed.ManagedSession.init(tmpId(&w, 2), "a", ended, w.folder, "a");
    a.previous_ids = &.{tmpId(&w, 1)};
    try w.add(a);
    try w.add(managed.ManagedSession.init(tmpId(&w, 1), "b", ended - 1, w.folder, "b"));
    try testing.expectEqual(null, (try w.record(tmpId(&w, 2))).?.previous_ids);
    w.drop(tmpId(&w, 1));
    w.l.save();
    const saved = (try w.readJson("managed.json")).array.items[0];
    try testing.expectEqualStrings(tmpId(&w, 1), saved.get("releasedIds").?.array.items[0].string);
    try launch.removeClaudeTmp(w.l, try w.l.gpa.dupe(u8, tmpId(&w, 1)), ended);
    try w.t.c.sweepTmp();
    try testing.expect(World.exists(dir));
    w.drop(tmpId(&w, 2));
    try w.t.c.sweepTmp();
    try testing.expect(!World.exists(dir));
}

test "the clean up keeps the processes folders that the conversations it follows name however old" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    noSweeps(&w);
    try w.t.c.refreshWait();
    const names = [_][]const u8{ "100000000001", "100000000002", "100000000003", "100000000004", "100000000005" };
    var dirs: [5][]const u8 = undefined;
    for (names, &dirs) |n, *d| d.* = try oldProcessFolder(&w, n);
    const first = dirs[0];
    const woken = dirs[1];
    const shown = dirs[2];
    const read = dirs[3];
    const gone = dirs[4];
    const env = struct {
        fn of(world: *World, dir: []const u8) []const u8 {
            return world.fmt("{{\"type\":\"attachment\",\"attachment\":{{\"type\":\"environment\",\"snapshot\":{{\"workingDirectory\":\"/w\",\"scratchpadDirectory\":\"{s}/scratchpad\"}}}}}}", .{dir});
        }
    }.of;
    const projects = try w.t.path("claude/projects/-w", .{});
    try fs.makeDirs(io, projects, 0o700);
    // A hibernated session's, not being read: started, then woken in another process.
    const sleeping = tmpId(&w, 1);
    try w.t.write(w.fmt("{s}/{s}.jsonl", .{ projects, sleeping }), w.fmt("{s}\n{s}\n", .{ env(&w, first), env(&w, woken) }));
    // One being read, that shows a file from another process's folder.
    const open = tmpId(&w, 2);
    const send = w.fmt("{{\"type\":\"assistant\",\"uuid\":\"a1\",\"timestamp\":\"2026-12-16T09:00:00.000Z\",\"message\":{{\"model\":\"claude-opus-5-5\",\"content\":[{{\"type\":\"tool_use\",\"id\":\"f1\",\"name\":\"SendUserFile\",\"input\":{{\"files\":[\"{s}/scratchpad/a.png\"]}}}}]}}}}", .{shown});
    try w.t.write(w.fmt("{s}/{s}.jsonl", .{ projects, open }), w.fmt("{s}\n{s}\n", .{ env(&w, read), send }));
    try w.t.track(sleeping, w.folder);
    try w.t.track(open, w.folder);
    try w.t.follow(open);
    try w.t.c.sweepTmp();
    for ([_][]const u8{ first, woken, shown, read }) |d| try testing.expect(World.exists(w.fmt("{s}/scratchpad/a.png", .{d})));
    try testing.expect(!World.exists(gone));
    // Once they are no longer followed, they go.
    w.t.untrack(sleeping);
    w.t.untrack(open);
    try w.t.c.sweepTmp();
    for ([_][]const u8{ first, woken, shown, read }) |d| try testing.expect(!World.exists(d));
}

fn madeMs(path: []const u8) !?i64 {
    var buf: [std.fs.max_path_bytes]u8 = undefined;
    const z = try std.fmt.bufPrintSentinel(&buf, "{s}", .{path}, 0);
    const linux = std.os.linux;
    var sx: linux.Statx = undefined;
    if (linux.errno(linux.statx(linux.AT.FDCWD, z, linux.AT.SYMLINK_NOFOLLOW, .{ .BTIME = true }, &sx)) != .SUCCESS) return null;
    if (!sx.mask.BTIME) return null;
    return @as(i64, sx.btime.sec) * 1000 + @divTrunc(sx.btime.nsec, 1_000_000);
}

fn oneStarted(w: *World, started: ?i64) !void {
    const more = if (started) |s| w.fmt(",\"startedAt\":{d}", .{s}) else "";
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"idle\"{s}}}]", .{ ownPid(), tmpId(w, 7), more }));
}

test "the clean up keeps the folder of a process that runs however old" {
    if (@import("builtin").os.tag != .linux) return error.SkipZigTest;
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    noSweeps(&w);
    const running = try oldProcessFolder(&w, "200000000001");
    const days = 24 * 3600 * 1000;
    // One whose start `claude agents` does not tell may have made any of them.
    try oneStarted(&w, null);
    try w.t.c.sweepTmp();
    try testing.expect(World.exists(running));
    const note = w.fmt("{s}/scratchpad/a.png", .{running});
    if (try madeMs(running)) |made| {
        // Made 2 s before the one listed started, however long ago.
        try oneStarted(&w, made + 2000);
        try w.t.c.sweepTmp();
        try testing.expect(World.exists(note));
        // Made long after the one listed started.
        try oneStarted(&w, made - 5 * days);
        try w.t.c.sweepTmp();
        try testing.expect(!World.exists(running));
        // Made long before the one listed started.
        const before = try oldProcessFolder(&w, "200000000003");
        try oneStarted(&w, (try madeMs(before)).? + 5 * days);
        try w.t.c.sweepTmp();
        try testing.expect(!World.exists(before));
    } else {
        // This file system does not record when a folder was made: what changed is looked at.
        const gone = try oldProcessFolder(&w, "200000000002");
        try setAge(note, 4 * 24 * 3600);
        try oneStarted(&w, nowMs() - 5 * days);
        try w.t.c.sweepTmp();
        try testing.expect(World.exists(note));
        try testing.expect(!World.exists(gone));
        try w.writeAgents("[]");
        try w.t.c.sweepTmp();
        try testing.expect(!World.exists(running));
    }
}

test "the screen of a session started from gasho gives its model and effort until the transcript has them" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const plugin = try w.t.path("claude-plugin", .{});
    const skill = w.fmt("{s}/skills/launch-gasho-session", .{plugin});
    try fs.makeDirs(io, skill, 0o700);
    try w.t.write(w.fmt("{s}/SKILL.md", .{skill}), "---\nname: launch-gasho-session\ndescription: Starts a session in a worktree.\n---\n");
    w.l.plugin_dir = plugin;
    try testing.expect((try w.trusted("shown")).ok);
    var dirs: usize = 0;
    for (w.started(0).args) |x| {
        if (std.mem.eql(u8, x, "--plugin-dir")) dirs += 1;
    }
    try testing.expectEqual(1, dirs);
    // The banner says "Opus 5.5 · Claude Ultra" and the line above the prompt box "◐ medium · /effort".
    try w.t.c.refreshWait();
    const info = try w.t.infoOf(SID);
    try testing.expectEqualStrings("Opus 5.5", info.model.?);
    try testing.expectEqual(.medium, info.effort.?);
    try testing.expectEqual(false, info.ultracode);
    // Its skills have those of the plugin.
    try w.t.fromHub(try json.parse(w.al(), w.fmt("{{\"type\":\"session.skills\",\"requestId\":\"s\",\"sessionId\":\"{s}\"}}", .{SID})));
    const skills = (try resultOf(&w, "s")).object.get("skills").?.array.items;
    for (skills) |x| {
        if (std.mem.endsWith(u8, str(x, "name"), "launch-gasho-session")) return;
    }
    return error.TestUnexpectedResult;
}

test "the forks kept in managed json are remembered for the tokens also one that has ended" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try w.t.write(try w.t.path("managed.json", .{}),
        \\[{"sessionId":"fork-now","previousIds":["fork-first"],"pid":999999999,"cwd":"/x","name":"x","launchedAt":1,"forkOf":"s0","forkedAt":1795000000000,"terminal":"t"},
        \\ {"sessionId":"plain","pid":999999999,"cwd":"/x","name":"y","launchedAt":1,"terminal":"u"}]
    );
    try w.l.loadManaged();
    // Its Claude Code has ended: it is no longer kept, and its fork stays known under the id it was forked under.
    try testing.expect(!w.l.has("fork-now"));
    try reading.countRemoved(w.t.c, "fork-now");
    try testing.expectEqualStrings("{\"fork-first\":1795000000000}", std.mem.trim(u8, try w.readFile("token-forks.json"), " \n"));
    // A session kept is counted, with when it was forked.
    var m = managed.ManagedSession.init("counted", "t", ownPid(), "/x", "z");
    m.rest = (try json.parse(w.al(), "{\"forkedAt\":5}")).object;
    try w.add(m);
    const counted = launch.countedSessions(w.l, w.al());
    try testing.expectEqual(1, counted.len);
    try testing.expectEqualStrings("counted", counted[0].id);
    try testing.expectEqual(5, counted[0].forked_at);
}

fn saveTask(l: *launched.Launched) void {
    l.save();
}

test "saves close together are written one at a time and the last state is kept" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // A rename and a refresh that save at the same time.
    try w.add(managed.ManagedSession.init("s1", "z1", 1, "/x", "x"));
    var first = try io.concurrent(saveTask, .{w.l});
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.setName("s1", "renamed");
    }
    try w.add(managed.ManagedSession.init("s2", "z2", 2, "/y", "y"));
    w.l.save();
    first.await(io);
    const saved = (try w.readJson("managed.json")).array.items;
    try testing.expectEqual(2, saved.len);
    try testing.expectEqualStrings("renamed", str(saved[0], "name"));
    try testing.expectEqualStrings("y", str(saved[1], "name"));
    for (try dirEntries(&w, w.t.dir)) |name| {
        if (std.mem.startsWith(u8, name, "managed")) try testing.expectEqualStrings("managed.json", name);
    }
}

const MCP_CONFIG = "--mcp-config={{\"mcpServers\":{{\"gasho\":{{\"command\":\"" ++ MCP_PROGRAM ++ "\",\"args\":[\"mcp\",\"--tools\",\"{s}\"]}}}}}}";

fn mcpConfig(w: *World, words: []const u8) []const u8 {
    return w.fmt(MCP_CONFIG, .{words});
}

fn promptOf(args: []const []const u8) []const u8 {
    return after(args, "--append-system-prompt").?;
}

test "claude code gets gashos mcp server with every tool and their paragraphs" {
    const tools = "--allowedTools=mcp__gasho__visual_guide,mcp__gasho__visual_check,mcp__gasho__set_steps";
    var plain: []const u8 = "";
    defer gpa.free(plain);
    for ([_]bool{ false, true }) |with| {
        var w: World = undefined;
        try w.init(.{ .mcp = with });
        defer w.deinit();
        try testing.expect((try w.trusted("plain")).ok);
        const s = w.started(0);
        try testing.expectEqual(with, contains(s.args, mcpConfig(&w, "visuals,steps")));
        try testing.expectEqual(with, contains(s.args, tools));
        try testing.expect(!contains(s.args, "--strict-mcp-config"));
        try testing.expectEqual(null, envOf(s, "CLAUDE_CODE_ENABLE_TODO_TOOLS"));
        const prompt = promptOf(s.args);
        if (!with) {
            plain = try gpa.dupe(u8, prompt);
            try testing.expect(std.mem.indexOf(u8, prompt, "gasho-ui") == null and std.mem.indexOf(u8, prompt, "set_steps") == null);
        } else try testing.expectEqualStrings(w.fmt("{s}{s}{s}", .{ plain, visual_mcp.VISUALS_RULE_TEXT, @import("steps.zig").RULE_TEXT }), prompt);
    }
    // A chat: Gasho's server alone, with its tools and the paragraphs.
    var w: World = undefined;
    try w.init(.{ .mcp = true });
    defer w.deinit();
    const r = try w.run(.{ .cwd = w.folder, .name = "天気", .trust = true, .agent = .claude, .profile = .chat });
    try testing.expectEqualStrings(SID, r.session_id.?);
    const args = w.started(0).args;
    const mcp: ?session_args.GashoMcp = .{ .program = MCP_PROGRAM, .tools = session_args.Tools.ALL, .screen = null };
    for (try chat.claudeChatArgs(w.al(), mcp, true)) |x| try testing.expect(contains(args, x));
    try testing.expectEqualStrings(w.fmt("{s}{s}", .{ visual_mcp.VISUALS_RULE_TEXT, @import("steps.zig").RULE_TEXT }), promptOf(args));
    try testing.expect(!contains(args, "--plugin-dir"));
}

test "a session is given the tables of a reply only when its launch asks and the sessions it starts have them too" {
    const cases = [_]struct { []const u8, bool }{ .{ ",\"tables\":true", true }, .{ "", false }, .{ ",\"tables\":false", false } };
    for (cases) |case| {
        const tables = case[1];
        var w: World = undefined;
        try w.init(.{ .mcp = true });
        defer w.deinit();
        try ok(try w.fromScreen(w.fmt("\"name\":\"表\"{s}", .{case[0]})));
        const args = w.started(0).args;
        try testing.expect(contains(args, mcpConfig(&w, if (tables) "visuals,steps,table" else "visuals,steps")));
        try testing.expectEqual(tables, std.mem.indexOf(u8, promptOf(args), visual_mcp.TABLE_RULE_TEXT) != null);
        try testing.expectEqual(tables, (try w.record(SID)).?.tables);
        try testing.expectEqual(tables, boolOf((try w.readJson("managed.json")).array.items[0], "tables") == true);
    }
    // Launched from a session that has them (`gasho-daemon session launch` in it): the new one has them too.
    var w: World = undefined;
    try w.init(.{ .mcp = true });
    defer w.deinit();
    var parent = managed.ManagedSession.init("parent", "t-p", ownPid(), w.folder, "親");
    parent.tables = true;
    try w.add(parent);
    try ok(try w.control(w.fmt("{{\"op\":\"session.launch\",\"cwd\":\"{s}\",\"trust\":true,\"launchedBy\":\"parent\"}}", .{w.folder})));
    try testing.expect(contains(w.started(0).args, mcpConfig(&w, "visuals,steps,table")));
    try testing.expect((try w.record(SID)).?.tables);
}

test "a session is given the cards of a reply only when its launch asks and the sessions it starts have them too" {
    const cases = [_]struct { []const u8, []const u8, bool }{
        .{ ",\"g2rusl\":true", "visuals,steps,g2rusl", true },
        .{ ",\"g2rusl\":true,\"tables\":true", "visuals,steps,table,g2rusl", true },
        .{ "", "visuals,steps", false },
    };
    for (cases) |case| {
        var w: World = undefined;
        try w.init(.{ .mcp = true });
        defer w.deinit();
        try ok(try w.fromScreen(w.fmt("\"name\":\"札\"{s}", .{case[0]})));
        const args = w.started(0).args;
        try testing.expect(contains(args, mcpConfig(&w, case[1])));
        try testing.expectEqual(case[2], std.mem.indexOf(u8, promptOf(args), visual_mcp.G2_RULE_TEXT) != null);
        try testing.expectEqual(case[2], (try w.record(SID)).?.g2rusl);
    }
    var w: World = undefined;
    try w.init(.{ .mcp = true });
    defer w.deinit();
    var parent = managed.ManagedSession.init("parent", "t-p", ownPid(), w.folder, "親");
    parent.g2rusl = true;
    try w.add(parent);
    try ok(try w.control(w.fmt("{{\"op\":\"session.launch\",\"cwd\":\"{s}\",\"trust\":true,\"launchedBy\":\"parent\"}}", .{w.folder})));
    try testing.expect(contains(w.started(0).args, mcpConfig(&w, "visuals,steps,g2rusl")));
    try testing.expect((try w.record(SID)).?.g2rusl);
}

test "a session uses its worktree while it works waits or was used a short while ago" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const NOW: i64 = 1_000_000;
    const idle = struct {
        fn info() protocol.SessionInfo {
            var i = state.newSession(.{ .session_id = "s1", .cwd = "/w" });
            i.name = "直す";
            i.status = .idle;
            i.started_at = 1000;
            i.last_activity_at = 1_000_000 - 60_000;
            return i;
        }
    }.info;
    try testing.expectEqual(null, try repo_side.usedBy(a, idle(), false, 60_000, NOW));
    var changes: [9]protocol.SessionInfo = @splat(idle());
    changes[0].status = .busy;
    changes[1].hibernation = .resuming;
    changes[2].status = .waiting;
    changes[3].pending_inputs = 1;
    changes[4].background = &.{.{ .id = "b", .kind = .shell, .title = "build" }};
    changes[5].awaiting = .{ .at = 1, .for_ = "CI の結果", .then = "直す" };
    changes[6].last_activity_at = NOW - 59_999;
    // Just started, with nothing said in it yet.
    changes[7].last_activity_at = null;
    changes[7].started_at = NOW - 10;
    changes[8].permission_requests = &.{.{ .id = "p", .tool_name = "Bash", .input = "{}", .at = 1 }};
    const said = [_][]const u8{ "作業中", "作業中", "答えを待って", "入力が待って", "裏で作業中", "CI の結果", "使ったばかり", "使ったばかり", "答えを待って" };
    for (changes, said) |i, s| {
        const why = try repo_side.usedBy(a, i, false, 60_000, NOW);
        try has(why, s);
        try has(why, "直す");
    }
    try has(try repo_side.usedBy(a, idle(), true, 60_000, NOW), "予約");
}

/// A `claude` that notes each of its runs in `runs`, and while `gate` is there, waits before it prints.
fn countingClaude(w: *World) !void {
    try util.writeProgram(io, w.claude, w.fmt("#!/bin/sh\necho \"$1\" >> '{s}/runs'\nwhile [ -e '{s}/gate' ]; do sleep 0.02; done\ncat '{s}'\n", .{ w.t.dir, w.t.dir, w.agents }));
}

/// How many times `claude agents` has run.
fn agentsRuns(w: *World) usize {
    const text = w.readFile("runs") catch return 0;
    var n: usize = 0;
    var lines = std.mem.tokenizeScalar(u8, text, '\n');
    while (lines.next()) |l| {
        if (std.mem.eql(u8, l, "agents")) n += 1;
    }
    return n;
}

fn watch(w: *World) void {
    w.t.c.mutex.lockUncancelable(io);
    defer w.t.c.mutex.unlock(io);
    w.t.c.watching = true;
}

fn namedRow(w: *World, pid: i64, id: []const u8, name: []const u8) []const u8 {
    return w.fmt("{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"name\":\"{s}\",\"startedAt\":1000,\"status\":\"idle\"}}", .{ pid, id, w.folder, name });
}

fn sessionFile(w: *World, pid: i64, id: []const u8, name: []const u8, started: i64, status: []const u8) !void {
    try w.registry(pid, w.fmt("\"sessionId\":\"{s}\",\"name\":\"{s}\",\"startedAt\":{d},\"status\":\"{s}\"", .{ id, name, started, status }));
}

fn firstListed(w: *World) !json.Value {
    return (try w.listed())[0];
}

test "session list reads the names and states from the sessions files without claude agents while nothing has changed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try countingClaude(&w);
    noSweeps(&w);
    var c = try Proc.start(false);
    defer c.end();
    const id = tmpId(&w, 1);
    try w.add(managed.ManagedSession.init(id, "t", c.pid, w.folder, "impl-79"));
    try w.writeAgents(w.fmt("[{s}]", .{namedRow(&w, c.pid, id, "wt-ab")}));
    try sessionFile(&w, c.pid, id, "wt-ab", 1000, "idle");
    watch(&w);
    try w.t.c.refreshWait();
    const before = agentsRuns(&w);
    for (0..10) |_| {
        const s = try firstListed(&w);
        try testing.expectEqualStrings("wt-ab", str(s, "name"));
        try testing.expectEqualStrings("impl-79", str(s, "gashoName"));
        try testing.expectEqualStrings("idle", str(s, "status"));
    }
    try testing.expectEqual(before, agentsRuns(&w));
    // /rename: Claude Code writes the name in its file, which the list gives at once, with the state written there.
    try sessionFile(&w, c.pid, id, "impl-79", 1000, "busy");
    const s = try firstListed(&w);
    try testing.expectEqualStrings("impl-79", str(s, "name"));
    try testing.expect(s.get("gashoName") == null);
    try testing.expectEqualStrings("busy", str(s, "status"));
    try testing.expectEqual(before, agentsRuns(&w));
    // Another process with the PID, which started at another time: its file is not the session's.
    try sessionFile(&w, c.pid, id, "other", 2000, "busy");
    try testing.expectEqualStrings("wt-ab", str(try firstListed(&w), "name"));
    try testing.expectEqual(before, agentsRuns(&w));
    // One that names another session: the list is read again once, and the name is the one it lists.
    try sessionFile(&w, c.pid, tmpId(&w, 9), "other", 2000, "busy");
    try testing.expectEqualStrings("wt-ab", str(try firstListed(&w), "name"));
    try testing.expectEqual(before + 1, agentsRuns(&w));
    // The refresh asked for may still come on its own, after the one the list waited for.
    try pause(200);
    const settled = agentsRuns(&w);
    try testing.expect(settled <= before + 2);
    try testing.expectEqualStrings("wt-ab", str(try firstListed(&w), "name"));
    try testing.expectEqual(settled, agentsRuns(&w));
}

fn readAgain(w: *World, seen: *usize, times: usize) !void {
    const n = agentsRuns(w);
    try testing.expectEqual(seen.* + times, n);
    seen.* = n;
}

test "session list reads the sessions again after a launch a session end and a clear and with fresh" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try countingClaude(&w);
    noSweeps(&w);
    var c = try Proc.start(false);
    defer c.end();
    var c2 = try Proc.start(false);
    defer c2.end();
    const id = tmpId(&w, 1);
    const id2 = tmpId(&w, 2);
    const cleared = tmpId(&w, 3);
    const one = namedRow(&w, c.pid, id, id);
    const two = namedRow(&w, c2.pid, id2, id2);
    try w.add(managed.ManagedSession.init(id, "t", c.pid, w.folder, "a"));
    try w.writeAgents(w.fmt("[{s}]", .{one}));
    try sessionFile(&w, c.pid, id, id, 1000, "idle");
    watch(&w);
    try w.t.c.refreshWait();
    var runs = agentsRuns(&w);
    _ = try w.listed();
    try readAgain(&w, &runs, 0);

    // Just started: its Claude Code runs, and no refresh has tracked it yet.
    try w.add(managed.ManagedSession.init(id2, "t2", c2.pid, w.folder, "b"));
    try sessionFile(&w, c2.pid, id2, id2, 1000, "idle");
    try w.writeAgents(w.fmt("[{s},{s}]", .{ one, two }));
    const l = try w.listed();
    try readAgain(&w, &runs, 1);
    try testing.expect(kept(&w, id2));
    try testing.expectEqualStrings(id2, str(l[1], "name"));
    _ = try w.listed();
    try readAgain(&w, &runs, 0);

    // A refresh asked for (as on SessionEnd) is waited for.
    w.t.c.scheduleRefresh(.fromSeconds(60));
    _ = try w.listed();
    try readAgain(&w, &runs, 1);
    try testing.expect(!w.t.c.refresh_pending);

    // /clear: the file names the conversation the session goes on with, which no refresh has followed yet.
    try sessionFile(&w, c.pid, cleared, cleared, 1000, "idle");
    try w.writeAgents(w.fmt("[{s},{s}]", .{ namedRow(&w, c.pid, cleared, cleared), two }));
    _ = try w.listed();
    try readAgain(&w, &runs, 1);
    _ = try w.listed();
    try readAgain(&w, &runs, 0);

    // `fresh` waits for a refresh, as every list did before.
    try ok(try w.control("{\"op\":\"session.list\",\"fresh\":true}"));
    try readAgain(&w, &runs, 1);
}

fn ranOnce(w: *World, before: usize) bool {
    return agentsRuns(w) == before + 1;
}

fn openGate(path: []const u8) void {
    pause(200) catch return;
    Io.Dir.cwd().deleteFile(io, path) catch {};
}

fn refreshRunning(w: *World) bool {
    w.t.c.mutex.lockUncancelable(io);
    defer w.t.c.mutex.unlock(io);
    return w.t.c.refresh_running;
}

test "session list while a refresh runs waits for its end and not for another" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    try countingClaude(&w);
    noSweeps(&w);
    watch(&w);
    try w.t.c.refreshWait();
    const before = agentsRuns(&w);
    const gate = try w.t.path("gate", .{});
    try w.t.write(gate, "");
    w.t.c.scheduleRefresh(.zero);
    try until(ranOnce, .{ &w, before });
    try testing.expect(refreshRunning(&w));
    var open = try io.concurrent(openGate, .{gate});
    defer open.await(io);
    try ok(try w.control("{\"op\":\"session.list\"}"));
    try testing.expect(!refreshRunning(&w));
    try testing.expectEqual(before + 1, agentsRuns(&w));
}

// ---- the accounts (system/accounts.zig) ------------------------------------------------------------------------------

const ACCOUNT = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// The accounts of the daemon of `w`, read from its folder.
fn loadAccounts(w: *World) !*accounts.Accounts {
    const x = try accounts.Accounts.load(w.t.d.gpa, io, .{
        .state_dir = w.t.dir,
        .claude_home = try w.t.path("claude", .{}),
        .claude_json = try w.t.path(".claude.json", .{}),
        .codex_home = try w.t.path("codex-home", .{}),
        .agy_home = try w.t.path("agy-home", .{}),
        .claude_bin = w.claude,
        .codex_bin = "/nonexistent/gasho-test-codex",
        .agy_bin = "/nonexistent/gasho-test-agy",
        .codex_acp = null,
    });
    // Freed with the daemon.
    w.t.d.system.accounts.accounts = x;
    return x;
}

/// A saved account of Claude Code besides "home": listed in accounts.json, with a folder of its own. Gives its folder.
fn savedAccount(w: *World, default: []const u8) ![]const u8 {
    const dir = try w.t.path("accounts/claude/" ++ ACCOUNT, .{});
    try fs.makeDirs(io, dir, 0o700);
    try w.t.write(try w.t.path("accounts.json", .{}), w.fmt("{{\"claude\":{{\"default\":\"{s}\",\"accounts\":[\"" ++ ACCOUNT ++ "\"]}}}}", .{default}));
    return dir;
}

test "a session starts with the default account its claude config dir linking to the rest of home" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const dir = try savedAccount(&w, ACCOUNT);
    try w.t.write(try w.t.path("accounts/claude/" ++ ACCOUNT ++ "/.credentials.json", .{}), "{}");
    const x = try loadAccounts(&w);
    const r = try w.trusted("account-test");
    try testing.expect(r.ok);
    try testing.expectEqualStrings(dir, envOf(w.started(0), "CLAUDE_CONFIG_DIR").?);
    // Its conversations go where gasho-daemon reads them.
    var buf: [std.c.PATH_MAX]u8 = undefined;
    const n = try Io.Dir.cwd().readLink(io, w.fmt("{s}/sessions", .{dir}), &buf);
    try testing.expectEqualStrings(try w.t.path("claude/sessions", .{}), buf[0..n]);
    // The capabilities tell the accounts, the default among them.
    const listed = (try x.machine(w.al(), true, false, false)).claude.?.accounts;
    try testing.expectEqual(2, listed.len);
    try testing.expectEqualStrings("home", listed[0].id);
    try testing.expect(!listed[0].default);
    try testing.expectEqualStrings(ACCOUNT, listed[1].id);
    try testing.expect(listed[1].default);
}

test "a session starts with the account asked for keeps it and says it" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const dir = try savedAccount(&w, "home");
    const x = try loadAccounts(&w);
    // Also before the Gasho server tells any Beta feature (Stable).
    w.t.d.emitCapabilities();
    const caps = try w.t.sentOf(&.{"capabilities"});
    try testing.expectEqual(true, caps[caps.len - 1].get("canPickAccount").?.bool);
    try has((try w.run(.{ .cwd = w.folder, .name = "acc", .trust = true, .account = "nope" })).@"error", "保存されていません");
    // Launching Codex is not ported: what would refuse Claude Code's account to it is asked itself.
    var why: Why = .{};
    try testing.expectError(error.Failed, accounts_area.accountToStart(w.t.d, w.al(), .codex, ACCOUNT, null, &why));
    const r = try w.run(.{ .cwd = w.folder, .name = "acc", .trust = true, .account = ACCOUNT });
    try testing.expectEqualStrings(SID, r.session_id.?);
    try testing.expectEqualStrings(dir, envOf(w.started(0), "CLAUDE_CONFIG_DIR").?);
    try testing.expectEqualStrings(ACCOUNT, (try w.record(SID)).?.account.?);
    try testing.expectEqualStrings(ACCOUNT, str((try w.readJson("managed.json")).array.items[0], "account"));
    var info = [_]protocol.SessionInfo{state.newSession(.{ .session_id = SID, .cwd = w.folder })};
    try testing.expectEqualStrings(ACCOUNT, launch.view(w.l, w.al(), &info)[0].account.?);
    try testing.expectEqualStrings(ACCOUNT, str((try w.listed())[0], "account"));
    // What runs for it runs with its account: its turns' titles, `claude agents`, its skills' claude.ai account.
    try testing.expectEqualStrings(ACCOUNT, try accounts_area.claudeAccountOf(w.t.d, w.al(), SID));
    const env = try accounts_area.claudeListEnv(w.t.d, w.al(), ACCOUNT);
    try testing.expectEqual(1, env.len);
    try testing.expectEqualStrings("CLAUDE_CONFIG_DIR", env[0][0]);
    try testing.expectEqualStrings(dir, env[0][1]);
    try testing.expectEqualStrings(w.fmt("{s}/.claude.json", .{dir}), try x.claudeJson(w.al(), ACCOUNT));

    // An account in use is logged out only once that is confirmed: the sessions are named.
    try w.t.fromHub(.{ .type = "account.logout", .requestId = "out", .agent = "claude", .account = ACCOUNT });
    const answer = (try w.t.next("command.result")).get("result").?;
    try testing.expect(!answer.get("ok").?.bool);
    try testing.expectEqualStrings("[\"" ++ SID ++ "\"]", try json.stringifyAlloc(w.al(), answer.get("inUse").?));
    try testing.expect(World.exists(dir));
}

test "without an account asked for a session starts with the default as before and records it" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    _ = try savedAccount(&w, "home");
    _ = try loadAccounts(&w);
    try testing.expect((try w.trusted("plain")).ok);
    try testing.expect(envOf(w.started(0), "CLAUDE_CONFIG_DIR") == null);
    try testing.expectEqualStrings("home", (try w.record(SID)).?.account.?);
}

fn controlAccounts(w: *World, req: []const u8) !json.Value {
    const v = try json.parse(w.al(), req);
    return accounts_area.onControl(w.t.d, w.al(), str(v, "op"), v).?;
}

fn resultOf(w: *World, request_id: []const u8) !json.Value {
    while (true) {
        const m = try w.t.next("command.result");
        if (std.mem.eql(u8, str(m, "requestId"), request_id)) return m.get("result").?;
    }
}

// 4rtofl/Gasho.Epic#715
test "an api connection added from the control socket starts sessions with its api and stays while used" {
    const KEY = "sk-gasho-test-key-not-real";
    const URL = "https://api.example.com/anthropic";
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    const x = try loadAccounts(&w);
    // Added, also before the Gasho server tells any Beta feature (Stable): listed, never with its URL nor its key.
    const add = "{{\"op\":\"account.add-api\",\"name\":\"Local\",\"url\":\"{s}\",\"model\":\"qwen\",\"key\":\"" ++ KEY ++ "\"}}";
    const refused = try controlAccounts(&w, w.fmt(add, .{"http://api.example.com"}));
    try testing.expect(!refused.get("ok").?.bool);
    const added = try controlAccounts(&w, w.fmt(add, .{URL}));
    try testing.expect(added.get("ok").?.bool);
    try testing.expect(added.get("active").?.bool);
    const id = str(added, "id");
    const listed = try controlAccounts(&w, "{\"op\":\"account.list\"}");
    var api: ?json.Value = null;
    for (listed.get("accounts").?.array.items) |v| if (std.mem.eql(u8, str(v, "id"), id)) {
        api = v;
    };
    try testing.expectEqualStrings("{\"model\":\"qwen\",\"name\":\"Local\"}", try json.stringifyAlloc(w.al(), api.?.get("api").?));
    try testing.expect(api.?.get("active").?.bool);
    for ([_]json.Value{ refused, added, listed }) |v| {
        const text = try json.stringifyAlloc(w.al(), v);
        try testing.expect(std.mem.find(u8, text, KEY) == null and std.mem.find(u8, text, "api.example.com") == null);
    }

    // Started with it: its API in its environment, neither the URL nor the key in its arguments.
    const r = try w.run(.{ .cwd = w.folder, .name = "api", .trust = true, .account = id });
    try testing.expectEqualStrings(SID, r.session_id.?);
    const started = w.started(0);
    try testing.expectEqualStrings(URL, envOf(started, "ANTHROPIC_BASE_URL").?);
    try testing.expectEqualStrings(KEY, envOf(started, "ANTHROPIC_AUTH_TOKEN").?);
    try testing.expectEqualStrings("qwen", envOf(started, "ANTHROPIC_MODEL").?);
    try testing.expect(envOf(started, "ANTHROPIC_API_KEY") == null);
    for (started.args) |arg| try testing.expect(std.mem.find(u8, arg, KEY) == null and std.mem.find(u8, arg, "api.example.com") == null);
    try testing.expect(try accounts_area.runsOnApi(w.t.d, w.al(), SID));
    try testing.expectEqualStrings(id, try accounts_area.claudeAccountOf(w.t.d, w.al(), SID));

    // In use, it is neither removed nor logged out (forced or not), and never made the default.
    const remove = w.fmt("{{\"op\":\"account.remove\",\"id\":\"{s}\"}}", .{id});
    var answer = try controlAccounts(&w, remove);
    try testing.expect(!answer.get("ok").?.bool);
    try testing.expectEqualStrings("[{\"sessionId\":\"" ++ SID ++ "\",\"name\":\"api\"}]", try json.stringifyAlloc(w.al(), answer.get("inUse").?));
    try has(str(answer, "error"), "session remove");
    for ([_]?bool{ null, true }) |force| {
        try w.t.fromHub(.{ .type = "account.logout", .requestId = "out", .agent = "claude", .account = id, .force = force });
        const out = try resultOf(&w, "out");
        try testing.expect(!out.get("ok").?.bool);
        try has(str(out, "error"), "account remove");
    }
    try w.t.fromHub(.{ .type = "account.default.set", .requestId = "default", .agent = "claude", .account = id });
    try testing.expect(!(try resultOf(&w, "default")).get("ok").?.bool);
    try testing.expectEqualStrings("home", try x.defaultId(w.al(), .claude));
    // Its API has no plan to read the usage of.
    try w.t.fromHub(.{ .type = "usage.get", .account = id });
    try has(str(try w.t.next("usage"), "error"), "API 接続");
    try testing.expect(x.isApi(id));

    // A session started without an account gets nothing of it.
    w.drop(SID);
    const plain_result = try w.trusted("api");
    try testing.expect(plain_result.ok);
    for (w.started(1).env) |e| try testing.expect(!std.mem.startsWith(u8, e[0], "ANTHROPIC_"));

    // Once no session runs with it, it goes with its key.
    try testing.expectEqual(0, (try accounts_area.sessionsWithAccount(w.t.d, w.al(), id)).len);
    answer = try controlAccounts(&w, remove);
    try testing.expect(answer.get("ok").?.bool);
    try testing.expect(!x.has(.claude, id));
    try testing.expect(!World.exists(w.fmt("{s}/accounts/api-keys/{s}", .{ w.t.dir, id })));
}

/// The last capabilities and the last list of sessions sent since the last look, if any.
fn told(w: *World) !struct { caps: ?json.Value, sessions: ?json.Value } {
    var caps: ?json.Value = null;
    var sessions: ?json.Value = null;
    for (try w.t.sentOf(&.{ "capabilities", "sessions" })) |m| {
        if (std.mem.eql(u8, str(m, "type"), "capabilities")) caps = m else sessions = m.get("sessions").?;
    }
    return .{ .caps = caps, .sessions = sessions };
}

fn cvpOf(sessions: json.Value, id: []const u8) ?json.Value {
    for (sessions.array.items) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s.get("cvp");
    return null;
}

// 4rtofl/Gasho.Epic#1069, 4rtofl/Gasho.Epic#1442
test "the capabilities and the sessions are sent again when an account is judged in or out of the cvp" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // A Claude Code logged in to "home" while the file `plan` is there, on the plan it holds, that offers the models
    // in the file `models`.
    const plan = try w.t.path("plan", .{});
    const models = try w.t.path("models", .{});
    try util.writeProgram(io, w.claude, w.fmt(
        \\#!/bin/sh
        \\case "$1 $2" in
        \\"--version ") echo '2.1.355 (Claude Code)';;
        \\"auth status") if [ -f '{s}' ]; then
        \\  printf '{{"loggedIn":true,"email":"home@example.com","subscriptionType":"%s"}}\n' "$(cat '{s}')"
        \\  else echo '{{"loggedIn":false}}'; exit 1; fi;;
        \\"auth logout") rm '{s}';;
        \\"-p --input-format") IFS= read -r line; cat '{s}';;
        \\*) cat '{s}';;
        \\esac
        \\
    , .{ plan, plan, plan, models, w.agents }));
    try w.t.write(plan, "max");
    try w.t.write(models, w.fmt("{s}\n", .{try model_catalog.reply(w.al(), "[{\"value\": \"opus\", \"resolvedModel\": \"claude-opus-5-5\", \"displayName\": \"Opus 5.5\"}]")}));
    try w.t.write(try w.t.path("accounts.json", .{}), "{\"claude\":{\"default\":\"home\",\"cvp\":[\"home\"]}}");
    const x = try loadAccounts(&w);
    var m = managed.ManagedSession.init(SID, "t-cvp", ownPid(), w.folder, "cvp");
    m.account = "home";
    try w.add(m);
    const outside = ACCOUNT;
    const line = "{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"status\":\"idle\"}}";
    try w.writeAgents(w.fmt("[{s},{s}]", .{ w.fmt(line, .{ ownPid(), SID, w.folder }), w.fmt(line, .{ ownPid(), outside, w.folder }) }));
    // Without a tier (4rtofl/Gasho.Epic#1080 brings it, with the status read from a refusal).
    const ON = "{\"enabled\":true,\"source\":\"account\"}";

    // Started, before any model is read: as it was last judged. A session started outside Gasho has no account known.
    try w.t.c.refreshWait();
    var t = try told(&w);
    try testing.expectEqualStrings(ON, try json.stringifyAlloc(w.al(), cvpOf(t.sessions.?, SID).?));
    try testing.expect(cvpOf(t.sessions.?, outside) == null);

    // Offered no Mythos: out.
    try w.t.d.refreshClaude();
    t = try told(&w);
    const first = t.caps.?.get("accounts").?.get("claude").?.get("accounts").?.array.items[0];
    try testing.expect(!first.get("cvp").?.bool);
    try testing.expect(t.caps.?.get("canSetAccountCvp") == null);
    try testing.expect(cvpOf(t.sessions.?, SID) == null);

    // Offered Mythos (read again at once, as the plan changed): in.
    try w.t.write(models, w.fmt("{s}\n", .{try model_catalog.reply(w.al(), model_catalog.MODELS_2_1_353)}));
    try w.t.write(plan, "team");
    try w.t.d.refreshClaude();
    t = try told(&w);
    try testing.expect(t.caps.?.get("accounts").?.get("claude").?.get("accounts").?.array.items[0].get("cvp").?.bool);
    try testing.expectEqualStrings(ON, try json.stringifyAlloc(w.al(), cvpOf(t.sessions.?, SID).?));

    // Logged out from Gasho: out at once.
    try w.t.fromHub(.{ .type = "account.logout", .requestId = "out", .agent = "claude", .account = "home", .force = true });
    const end = nowMs() + 30_000;
    while (x.cvp("home")) {
        try testing.expect(nowMs() < end);
        try pause(20);
    }
    while (true) {
        if ((try told(&w)).sessions) |s| if (cvpOf(s, SID) == null) break;
        try testing.expect(nowMs() < end);
        try pause(20);
    }
}

// ---- where the sessions of an account besides "home" keep their memory (accounts/memory.rs, 4rtofl/Gasho.Epic#1744) ----

fn git(w: *World, dir: []const u8, args: []const []const u8) !void {
    var all: std.ArrayList([]const u8) = .empty;
    try all.appendSlice(w.al(), &.{ "-C", dir, "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "protocol.file.allow=always" });
    try all.appendSlice(w.al(), args);
    const env = [_]util.EnvVar{ .{ "PATH", util.getenv("PATH") orelse "/bin:/usr/bin" }, .{ "GIT_CONFIG_GLOBAL", "/dev/null" }, .{ "GIT_CONFIG_NOSYSTEM", "1" } };
    var failure: util.RunError = .{};
    _ = util.run(w.al(), io, "git", all.items, .{ .env = &env, .clear_env = true }, &failure) catch |e| {
        std.debug.print("git: {s}\n", .{failure.stderr});
        return e;
    };
}

/// A repository with one commit at `name` in the test's folder.
fn repository(w: *World, name: []const u8) ![]const u8 {
    const repo = w.fmt("{s}/{s}", .{ w.t.dir, name });
    try fs.makeDirs(io, repo, 0o700);
    try git(w, repo, &.{ "init", "-q" });
    try git(w, repo, &.{ "commit", "-q", "--allow-empty", "-m", "a" });
    return repo;
}

/// A repository with a submodule in libs/Sub.x: the submodule's folder.
fn submodule(w: *World) ![]const u8 {
    const source = try repository(w, "source");
    const repo = try repository(w, "Foo.Bar");
    try git(w, repo, &.{ "submodule", "--quiet", "add", source, "libs/Sub.x" });
    return w.fmt("{s}/libs/Sub.x", .{repo});
}

/// The memory folder of "home" that Claude Code names after `of`.
fn memoryOf(w: *World, of: []const u8) []const u8 {
    const name = w.al().dupe(u8, of) catch unreachable;
    // One '-' for a character, however many bytes it has.
    var out: std.ArrayList(u8) = .empty;
    var it = (std.unicode.Utf8View.init(name) catch unreachable).iterator();
    while (it.nextCodepoint()) |c| {
        out.append(w.al(), if (c < 128 and std.ascii.isAlphanumeric(@intCast(c))) @intCast(c) else '-') catch unreachable;
    }
    return w.fmt("{s}/claude/projects/{s}/memory", .{ w.t.dir, out.items });
}

/// The autoMemoryDirectory a session of `account` is started with in `folder`, if any.
fn memoryGiven(w: *World, folder: []const u8, account: []const u8, options: managed.StartOptions) !?[]const u8 {
    _ = try savedAccount(w, "home");
    if (w.t.d.system.accounts.accounts == null) _ = try loadAccounts(w);
    w.folder = folder;
    const r = try w.run(.{ .cwd = folder, .name = "memory", .trust = true, .account = account, .options = options });
    if (!r.ok) {
        std.debug.print("launch: {s}\n", .{r.@"error" orelse ""});
        return error.TestLaunchFailed;
    }
    const args = w.started(w.f.started.items.len - 1).args;
    const given = (try settingsOf(w, args)).get("autoMemoryDirectory") orelse return null;
    return given.string;
}

/// A world of its own for a memory test.
fn memoryWorld(w: *World) !void {
    try w.init(.{});
}

test "a session of another account in a repository keeps its memory in homes folder named after the repository" {
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "Foo.Bar");
        const given = (try memoryGiven(&w, repo, ACCOUNT, .{})).?;
        try testing.expectEqualStrings(memoryOf(&w, repo), given);
        try testing.expect(std.mem.endsWith(u8, given, "-Foo-Bar/memory"));
        // Not through the account's own folder, whose projects/ is a link.
        try testing.expect(std.mem.find(u8, given, ACCOUNT) == null);
    }
    // A folder in it, and a link to it, are the same project.
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "Foo.Bar");
        const inner = w.fmt("{s}/a/b", .{repo});
        try fs.makeDirs(io, inner, 0o700);
        try testing.expectEqualStrings(memoryOf(&w, repo), (try memoryGiven(&w, inner, ACCOUNT, .{})).?);
    }
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "Foo.Bar");
        const link = try w.t.path("link", .{});
        try Io.Dir.cwd().symLink(io, repo, link, .{});
        try testing.expectEqualStrings(memoryOf(&w, repo), (try memoryGiven(&w, link, ACCOUNT, .{})).?);
    }
}

test "a session of home is not told where its memory is" {
    var w: World = undefined;
    try memoryWorld(&w);
    defer w.deinit();
    const repo = try repository(&w, "Foo.Bar");
    try testing.expect((try memoryGiven(&w, repo, "home", .{})) == null);
}

// 4rtofl/Gasho.Daemon#500: told the folder, Claude Code writes there without asking, which the session that gave it could
// not have done.
test "a subtask that another agents session gave is told the memory only when that session could write there" {
    const Case = struct { access: @FieldType(managed.Subtask, "access"), foreign: bool, told: bool };
    for ([_]Case{
        .{ .access = .ask, .foreign = true, .told = false },
        .{ .access = .edit, .foreign = true, .told = false },
        .{ .access = .auto, .foreign = true, .told = true },
        // Claude Code's own session is told the folder too.
        .{ .access = .edit, .foreign = false, .told = true },
    }) |case| {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "Foo.Bar");
        const given = try memoryGiven(&w, repo, ACCOUNT, .{ .subtask = .{ .access = case.access, .isolation = .worktree, .foreign = case.foreign } });
        if (case.told) try testing.expectEqualStrings(memoryOf(&w, repo), given.?) else try testing.expect(given == null);
    }
}

test "in a worktree the memory is named after the repository it was made from" {
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "Foo.Bar");
        try git(&w, repo, &.{ "worktree", "add", "-q", "../trees/w1" });
        try testing.expectEqualStrings(memoryOf(&w, repo), (try memoryGiven(&w, try w.t.path("trees/w1", .{}), ACCOUNT, .{})).?);
    }
    // One of a bare repository: after the bare repository's folder.
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        _ = try repository(&w, "source");
        try git(&w, w.t.dir, &.{ "clone", "-q", "--bare", "source", "bare.git" });
        try git(&w, try w.t.path("bare.git", .{}), &.{ "worktree", "add", "-q", "../w1" });
        try testing.expectEqualStrings(memoryOf(&w, try w.t.path("bare.git", .{})), (try memoryGiven(&w, try w.t.path("w1", .{}), ACCOUNT, .{})).?);
    }
}

test "in a submodule the memory is named after its folder and in a worktree of one after its git folder" {
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const sub = try submodule(&w);
        try testing.expectEqualStrings(memoryOf(&w, sub), (try memoryGiven(&w, sub, ACCOUNT, .{})).?);
    }
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const sub = try submodule(&w);
        const tree = try w.t.path("trees/s1", .{});
        try git(&w, sub, &.{ "worktree", "add", "-q", tree });
        try testing.expectEqualStrings(memoryOf(&w, try w.t.path("Foo.Bar/.git/modules/libs/Sub.x", .{})), (try memoryGiven(&w, tree, ACCOUNT, .{})).?);
    }
}

test "in a folder outside git the memory is named after the folder" {
    var w: World = undefined;
    try memoryWorld(&w);
    defer w.deinit();
    const plain = try w.t.path("日本語 plain/é_x", .{});
    try fs.makeDirs(io, plain, 0o700);
    try testing.expectEqualStrings(memoryOf(&w, plain), (try memoryGiven(&w, plain, ACCOUNT, .{})).?);
}

test "a memory folder the person set is left as it is" {
    const set = "{\"autoMemoryDirectory\":\"~/notes\"}";
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "repo");
        try w.t.write(try w.t.path("claude/settings.json", .{}), set);
        try testing.expect((try memoryGiven(&w, repo, ACCOUNT, .{})) == null);
    }
    for ([_][]const u8{ "settings.json", "settings.local.json" }) |file| {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "repo");
        try fs.makeDirs(io, w.fmt("{s}/.claude", .{repo}), 0o700);
        try w.t.write(w.fmt("{s}/.claude/{s}", .{ repo, file }), set);
        try testing.expect((try memoryGiven(&w, repo, ACCOUNT, .{})) == null);
    }
    // Settings that say nothing of it change nothing.
    var w: World = undefined;
    try memoryWorld(&w);
    defer w.deinit();
    const repo = try repository(&w, "repo");
    try w.t.write(try w.t.path("claude/settings.json", .{}), "{\"model\":\"opus\"}");
    try testing.expectEqualStrings(memoryOf(&w, repo), (try memoryGiven(&w, repo, ACCOUNT, .{})).?);
}

test "where claude codes name for the folder is not sure no memory folder is given" {
    // A name of 200 characters is whole; a longer one is cut, with a hash after it.
    for ([_]struct { usize, bool }{ .{ 200, true }, .{ 201, false } }) |case| {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        var long: []const u8 = w.t.dir;
        const xs = &@as([99]u8, @splat('x'));
        while (case[0] - long.len > 101) long = w.fmt("{s}/{s}", .{ long, xs });
        const ys = try w.al().alloc(u8, case[0] - long.len - 1);
        @memset(ys, 'y');
        long = w.fmt("{s}/{s}", .{ long, ys });
        try testing.expectEqual(case[0], long.len);
        try fs.makeDirs(io, long, 0o700);
        const given = try memoryGiven(&w, long, ACCOUNT, .{});
        if (case[1]) try testing.expectEqualStrings(memoryOf(&w, long), given.?) else try testing.expect(given == null);
    }
    // A worktree moved by hand: its repository does not know it there.
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        const repo = try repository(&w, "repo");
        try git(&w, repo, &.{ "worktree", "add", "-q", "../w1" });
        try fs.rename(io, try w.t.path("w1", .{}), try w.t.path("moved", .{}));
        try testing.expect((try memoryGiven(&w, try w.t.path("moved", .{}), ACCOUNT, .{})) == null);
    }
    // A `.git` that git did not write.
    {
        var w: World = undefined;
        try memoryWorld(&w);
        defer w.deinit();
        try fs.makeDirs(io, try w.t.path("odd", .{}), 0o700);
        try w.t.write(try w.t.path("odd/.git", .{}), "odd\n");
        try testing.expect((try memoryGiven(&w, try w.t.path("odd", .{}), ACCOUNT, .{})) == null);
    }
    // A `.git` that is a link.
    var w: World = undefined;
    try memoryWorld(&w);
    defer w.deinit();
    const repo = try repository(&w, "repo");
    try fs.makeDirs(io, try w.t.path("linked", .{}), 0o700);
    try Io.Dir.cwd().symLink(io, w.fmt("{s}/.git", .{repo}), try w.t.path("linked/.git", .{}), .{});
    try testing.expect((try memoryGiven(&w, try w.t.path("linked", .{}), ACCOUNT, .{})) == null);
}

// The orchestration tools of a launch and the subtasks of it (launch/tests.rs).

const HAIKU_45 = "claude-haiku-4-5-20251001";

/// What Daemon.start sets up for the accounts and the orchestration, and the screens of the keys.
fn orchestrated(w: *World) !void {
    try accounts_area.init(w.t.d);
    try orchestration_area.init(w.t.d);
    try w.t.d.session.wiring.?.startScreens();
}

fn callWith(w: *World, key: []const u8, tool: []const u8, arguments: []const u8) !json.Value {
    const text = w.fmt("{{\"op\":\"orchestration.call\",\"key\":\"{s}\",\"tool\":\"{s}\",\"arguments\":{s}}}", .{ key, tool, arguments });
    return orchestration_call.orchestrationCall(w.t.d, w.al(), try json.parse(w.al(), text));
}

/// A session that gives work, at its prompt, with the key "k".
fn giver(w: *World) !void {
    var m = managed.ManagedSession.init("giver", "t-g", ownPid(), w.folder, "作業");
    m.orchestration = true;
    try w.add(m);
    try w.l.screens.?.bindKey("k", "giver");
    w.f.shown = .repl;
}

fn delegateOne(w: *World, task: []const u8) !json.Value {
    return callWith(w, "k", "orchestration_delegate", w.fmt("{{\"tasks\":[{s}]}}", .{task}));
}

fn firstTask(w: *World, r: json.Value) !json.Value {
    const text = r.get("result").?.get("content").?.array.items[0].get("text").?.string;
    return (try json.parse(w.al(), text)).get("tasks").?.array.items[0];
}

// 4rtofl/Gasho.Daemon#500: the orchestration tools and the paragraph on them are given only when session.launch asks for
// them; without it the session is started with the same arguments as before. Its server's key names it to gasho-daemon.
test "a session of claude code has the orchestration tools only when its launch asks and its key names it" {
    for ([_]bool{ false, true }) |on| {
        {
            var w: World = undefined;
            try w.init(.{ .mcp = true });
            defer w.deinit();
            try orchestrated(&w);
            const r = try w.fromScreen(if (on) "\"orchestration\":true" else "\"name\":\"x\"");
            try testing.expect(r.get("ok").?.bool);
            const args = w.started(0).args;
            const saved = (try w.readJson("managed.json")).array.items[0];
            var config: ?[]const u8 = null;
            for (args) |a| if (std.mem.startsWith(u8, a, "--mcp-config=")) {
                config = a["--mcp-config=".len..];
            };
            const server = (try json.parse(w.al(), config.?)).get("mcpServers").?.get("gasho").?;
            const prompt = promptOf(args);
            if (!on) {
                try jsonEql(&w, try json.parse(w.al(), "{\"command\":\"" ++ MCP_PROGRAM ++ "\",\"args\":[\"mcp\",\"--tools\",\"visuals,steps\"]}"), server);
                try testing.expect(!anyHas(args, "orchestration"));
                try testing.expect(saved.get("orchestration") == null);
                continue;
            }
            try testing.expectEqualStrings("[\"mcp\",\"--tools\",\"visuals,steps,orchestration\"]", try json.stringifyAlloc(w.al(), server.get("args").?));
            try testing.expect(std.mem.endsWith(u8, prompt, visual_mcp.ORCHESTRATION_RULE_TEXT));
            var allowed: []const u8 = "";
            for (args) |a| if (std.mem.startsWith(u8, a, "--allowedTools=")) {
                allowed = a["--allowedTools=".len..];
            };
            for (@import("../system/orchestration_tools.zig").NAMES) |t| {
                var it = std.mem.splitScalar(u8, allowed, ',');
                const want = w.fmt("mcp__gasho__{s}", .{t});
                while (it.next()) |x| {
                    if (std.mem.eql(u8, x, want)) break;
                } else return error.ToolNotAllowed;
            }
            try testing.expect(saved.get("orchestration").?.bool);
            const key = server.get("env").?.get("GASHO_SCREEN_KEY").?.string;
            try testing.expect(!(try callWith(&w, key, "orchestration_roster", "{}")).get("result").?.get("isError").?.bool);
            try testing.expect((try callWith(&w, "another", "orchestration_roster", "{}")).get("result").?.get("isError").?.bool);
        }

        // One it starts with `gasho-daemon session launch` has them not, also when the request says so.
        var w: World = undefined;
        try w.init(.{ .mcp = true });
        defer w.deinit();
        try orchestrated(&w);
        w.f.trusted = true;
        var parent = managed.ManagedSession.init("parent", "t-p", ownPid(), w.folder, "親");
        parent.orchestration = true;
        try w.add(parent);
        const r = try w.control(w.fmt("{{\"op\":\"session.launch\",\"cwd\":\"{s}\",\"trust\":true,\"launchedBy\":\"parent\",\"orchestration\":true}}", .{w.folder}));
        try testing.expect(r.get("ok").?.bool);
        try testing.expect(!anyHas(w.started(0).args, "orchestration"));
    }
}

test "a chat and a session of qwen code are not started with the orchestration tools" {
    for ([_][2][]const u8{
        .{ "\"profile\":\"chat\",\"orchestration\":true", "チャットのセッションでは" },
        .{ "\"agent\":\"qwen\",\"orchestration\":true", "Qwen Code のセッションでは" },
    }) |case| {
        var w: World = undefined;
        try w.init(.{ .mcp = true });
        defer w.deinit();
        const r = try w.fromScreen(case[0]);
        try testing.expect(!r.get("ok").?.bool);
        try has(str(r, "error"), case[1]);
        try testing.expectEqual(0, w.f.started.items.len);
    }
}

// 4rtofl/Gasho.Daemon#507: without `--effort`, Claude Code would take the level the person saved for their own sessions.
test "a subtask on claude code without an effort level starts at its models own" {
    var w: World = undefined;
    try w.init(.{ .mcp = true });
    defer w.deinit();
    try orchestrated(&w);
    w.f.trusted = true;
    const catalog = (try model_catalog.catalogOf(w.al(), try model_catalog.reply(w.al(), "[{\"value\":\"opus\",\"resolvedModel\":\"claude-opus-5-6\",\"displayName\":\"Opus 5.6\",\"supportsEffort\":true,\"supportedEffortLevels\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\"]}]"))).?;
    try accounts_area.of(w.t.d).?.setCatalogForTests(accounts.HOME, catalog);
    w.t.d.claude = .{ .status = .available };
    try giver(&w);
    const r = try delegateOne(&w, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"agent\":\"claude\",\"model\":\"opus\"}");
    errdefer std.debug.print("{s}\n", .{json.stringifyAlloc(w.al(), r) catch ""});
    const args = w.started(0).args;
    try testing.expectEqualStrings("medium", after(args, "--effort").?);
    // 4rtofl/Gasho.Daemon#550: it is neither given the tools nor told to give work on.
    try testing.expect(!anyHas(args, "orchestration"));
    // 4rtofl/Gasho.Daemon#511: stopped at a usage limit, it does not go on by itself beside the one that took over.
    try testing.expect(!(try settingsOf(&w, args)).get("autoContinueAtUsageLimit").?.bool);
}

// 4rtofl/Gasho.Daemon#551: the person trusted the folder of the session that gives the work, and not this one.
test "a subtask of claude code does not start in another folder that the person has not trusted" {
    for ([_][]const u8{ "read", "worktree" }) |isolation| {
        var w: World = undefined;
        try w.init(.{ .mcp = true });
        defer w.deinit();
        try orchestrated(&w);
        w.f.asks = true;
        try accounts_area.of(w.t.d).?.setCatalogForTests(accounts.HOME, try model_catalog.catalog_2_1_353(w.al()));
        w.t.d.claude = .{ .status = .available };
        try giver(&w);

        const repo = try w.t.path("other/repo", .{});
        try fs.makeDirs(io, repo, 0o700);
        _ = try gitOut(&w, repo, &.{ "init", "--quiet", "--initial-branch=main" });
        _ = try gitOut(&w, repo, &.{ "commit", "--quiet", "--allow-empty", "-m", "first" });
        const branches = try gitOut(&w, repo, &.{ "branch", "--list" });
        const trees = try gitOut(&w, repo, &.{ "worktree", "list" });
        const r = try delegateOne(&w, w.fmt("{{\"prompt\":\"進める\",\"isolation\":\"{s}\",\"folder\":\"{s}\",\"agent\":\"claude\",\"model\":\"" ++ HAIKU_45 ++ "\"}}", .{ isolation, repo }));
        const t = try firstTask(&w, r);
        errdefer std.debug.print("{s}\n", .{json.stringifyAlloc(w.al(), t) catch ""});
        try testing.expectEqualStrings("failed", str(t, "status"));
        try has(str(t, "error"), "まだ Claude Code に信頼されていません");
        try has(str(t, "error"), "利用者");

        const first = w.started(0);
        try testing.expect(std.mem.startsWith(u8, first.cwd, try w.t.path("other/", .{})));
        // Nor would it go by the settings of that folder.
        try testing.expect(contains(first.args, "--restricted"));
        try testing.expectEqual(0, w.f.keys.items.len);
        try testing.expectEqual(1, w.f.killed.items.len);
        // The worktree made for it is gone, with its branch.
        try testing.expectEqualStrings(branches, try gitOut(&w, repo, &.{ "branch", "--list" }));
        try testing.expectEqualStrings(trees, try gitOut(&w, repo, &.{ "worktree", "list" }));
    }
}

fn gitOut(w: *World, dir: []const u8, args: []const []const u8) ![]const u8 {
    var argv: std.ArrayList([]const u8) = .empty;
    try argv.appendSlice(w.al(), &.{ "git", "-C", dir, "-c", "user.name=t", "-c", "user.email=t@example.com" });
    try argv.appendSlice(w.al(), args);
    const out = try std.process.run(w.al(), io, .{ .argv = argv.items });
    if (out.term != .exited or out.term.exited != 0) {
        std.debug.print("{s}\n", .{out.stderr});
        return error.TestGitFailed;
    }
    return out.stdout;
}

// 4rtofl/Gasho.Daemon#507
test "a subtask of a role whose first model here is an api connection runs with its account" {
    const URL = "https://api.example.com/anthropic";
    var w: World = undefined;
    try w.init(.{ .mcp = true });
    defer w.deinit();
    try orchestrated(&w);
    w.f.trusted = true;
    // Logged out of its own account: an API connection needs none.
    w.t.d.claude = .{ .status = .loginRequired };
    var why: Why = .{};
    const conn = try accounts.ApiConn.checked(w.al(), "Local", URL, "qwen", null, &why);
    const account = try accounts_area.of(w.t.d).?.addApi(w.al(), conn, "sk-gasho-test-key-not-real", &why);
    try giver(&w);
    try w.t.fromHub(.{ .type = "orchestration.settings", .settings = .{ .roles = &[_]struct { name: []const u8, candidates: []const struct { agent: []const u8, account: ?[]const u8 = null, model: []const u8 } }{
        .{ .name = "翻訳", .candidates = &.{ .{ .agent = "claude", .model = "opus" }, .{ .agent = "claude", .account = account, .model = "qwen" } } },
    } } });
    const r = try delegateOne(&w, "{\"prompt\":\"訳す\",\"isolation\":\"read\",\"role\":\"翻訳\",\"effort\":\"high\"}");
    const t = try firstTask(&w, r);
    errdefer std.debug.print("{s}\n", .{json.stringifyAlloc(w.al(), t) catch ""});
    try testing.expectEqualStrings("started", str(t, "status"));
    try testing.expectEqualStrings(SID, str(t, "session"));
    try testing.expectEqualStrings("qwen", str(t, "model"));
    try testing.expectEqualStrings(account, str(t, "account"));
    try testing.expectEqualStrings(URL, envOf(w.started(0), "ANTHROPIC_BASE_URL").?);
    try testing.expectEqualStrings(account, try accounts_area.claudeAccountOf(w.t.d, w.al(), SID));
}

test "codex is never started with Claude in Chrome nor where it is not installed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var r = try w.run(.{ .cwd = w.folder, .name = "x", .trust = true, .agent = .codex, .chrome = true });
    try testing.expect(std.mem.indexOf(u8, r.@"error".?, "Claude Code のセッションでだけ") != null);
    r = try w.run(.{ .cwd = w.folder, .name = "x", .trust = true, .agent = .codex });
    try testing.expectEqualStrings("この working server には Codex が入っていません。", r.@"error".?);
    try testing.expectEqual(0, w.f.started.items.len);
    r = try w.run(.{ .cwd = "/nonexistent/folder", .name = "x", .trust = true });
    try testing.expect(std.mem.indexOf(u8, r.@"error".?, "フォルダーがありません") != null);
}

// ---- what a plugin's component does with sessions and worktrees (daemon/plugin_work.rs) ------------------------------

const parts_host = @import("../plugins/daemon/parts_host.zig");
const imports = @import("../plugins/daemon/imports.zig");
const repo_area = @import("../repo/area.zig");
const repo_remove = @import("../repo/remove.zig");
const repo_testing = @import("../repo/testing.zig");

const NOT_CONNECTED_PART = "Gasho サーバーとつながっていない";
const UNLISTED = "一覧に出ていない";
const STARTING = "起動している途中";

/// sessions.launch of a plugin's component, in the folder of `w`.
fn pluginLaunch(w: *World, o: imports.LaunchOptions) !launched.CommandResult {
    var h: parts_host.Host = undefined;
    h.d = w.t.d;
    var q = o;
    q.cwd = w.folder;
    q.name = "p";
    q.trust = true;
    return parts_host.launchForPlugin(&h, w.al(), q);
}

test "a session a plugin starts has the models picked in gasho unless it says another" {
    const Case = struct { model: ?[]const u8 = null, effort: ?[]const u8 = null, args: [2][]const u8, says: []const []const u8 = &.{} };
    const cases = [_]Case{
        .{ .args = .{ "opus", "high" } },
        .{ .model = "claude-mythos-5-2", .args = .{ "claude-mythos-5-2", "high" } },
        .{ .effort = "low", .args = .{ "opus", "low" } },
        // One that is not in the account's list is tried, and the person told.
        .{ .model = "claude-gone-1", .args = .{ "claude-gone-1", "high" }, .says = &.{"claude-gone-1"} },
        // What Claude Code could not be given is left, for what the person picked.
        .{ .model = "a b", .effort = "huge", .args = .{ "opus", "high" }, .says = &.{ "a b", "huge" } },
    };
    for (cases) |case| {
        var w: World = undefined;
        try w.init(.{});
        defer w.deinit();
        const x = try loadAccounts(&w);
        try x.setCatalogForTests("home", &.{.{ .value = "claude-mythos-5-2", .display_name = "Mythos 5.2" }});
        try w.t.fromHub(try json.parse(w.al(), "{\"type\":\"launch.defaults\",\"effort\":\"high\",\"model\":\"opus\"}"));
        const r = try pluginLaunch(&w, .{ .cwd = "", .model = case.model, .effort = case.effort });
        try testing.expectEqualStrings(SID, r.session_id.?);
        const args = w.started(0).args;
        try testing.expectEqualStrings(case.args[0], after(args, "--model").?);
        try testing.expectEqualStrings(case.args[1], after(args, "--effort").?);
        if (case.says.len == 0) try testing.expectEqual(null, r.warning);
        for (case.says) |s| try has(r.warning, s);
    }
}

test "a plugin starts no agent nor profile that is not known" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    for ([_]imports.LaunchOptions{ .{ .cwd = "", .agent = "newer" }, .{ .cwd = "", .profile = "poem" } }) |o| {
        const r = try pluginLaunch(&w, o);
        try has(r.@"error", "更新してください");
    }
    try testing.expectEqual(0, w.f.started.items.len);
}

test "a session a plugin starts with tables has the guide to them" {
    for ([_]bool{ true, false }) |tables| {
        var w: World = undefined;
        try w.init(.{ .mcp = true });
        defer w.deinit();
        const r = try pluginLaunch(&w, .{ .cwd = "", .tables = tables });
        try testing.expectEqualStrings(SID, r.session_id.?);
        try testing.expectEqual(tables, std.mem.indexOf(u8, promptOf(w.started(0).args), visual_mcp.TABLE_RULE_TEXT) != null);
        try testing.expectEqual(tables, (try w.record(SID)).?.tables);
    }
}

test "a session a plugin starts has no orchestration tools" {
    var w: World = undefined;
    try w.init(.{ .mcp = true });
    defer w.deinit();
    const r = try pluginLaunch(&w, .{ .cwd = "" });
    try testing.expectEqualStrings(SID, r.session_id.?);
    for (w.started(0).args) |a| try testing.expect(std.mem.indexOf(u8, a, "orchestration") == null);
    const m = (try w.record(SID)).?;
    try testing.expect(!m.orchestration and m.subtask == null);
}

/// Worktrees to remove as unused: the repo area of `w`'s daemon, and a repository with the worktrees "done" and "wip".
const Unused = struct {
    w: *World,
    t: repo_testing.Repo,

    fn init(u: *Unused, w: *World) !void {
        u.w = w;
        u.t = try .init();
        errdefer u.t.deinit();
        try repo_area.init(w.t.d);
        w.t.d.repo.sessions = repo_side.of(w.t.c);
    }

    /// As sessions.remove-unused of a plugin (parts_host.zig): the sessions read again first.
    fn remove(u: *Unused) !repo_remove.Outcome {
        try u.w.t.c.refreshWait();
        return repo_remove.removeWorktreeIf(u.w.t.d.repo.service.?, u.w.al(), u.t.done, null, false, &.{}, 0);
    }

    fn usedBy(u: *Unused) ![]const u8 {
        return switch (try u.remove()) {
            .used => |why| why,
            .result => |r| {
                std.debug.print("removed or refused: {?s}\n", .{r.@"error"});
                return error.NotUsed;
            },
        };
    }

    fn result(u: *Unused) !launched.CommandResult {
        return switch (try u.remove()) {
            .result => |r| r,
            .used => |why| {
                std.debug.print("used: {s}\n", .{why});
                return error.Used;
            },
        };
    }

    fn removed(u: *Unused) !launched.CommandResult {
        const r = try u.result();
        try testing.expect(r.ok and !World.exists(u.t.done));
        return r;
    }

    fn row(u: *Unused, pid: i64, id: []const u8, cwd: []const u8) []const u8 {
        return u.w.fmt("\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"name\":\"外の作業\",\"status\":\"idle\"", .{ pid, id, cwd });
    }

    fn listAs(u: *Unused, pid: i64, id: []const u8, cwd: []const u8) !void {
        try u.w.writeAgents(u.w.fmt("[{{{s}}}]", .{u.row(pid, id, cwd)}));
    }

    /// Has git wait as it counts the changes of "done", from when the first file is there until the second is: to count
    /// them, it reads a file whose time has changed through a filter, which waits.
    fn counting(u: *Unused) ![2][]const u8 {
        const counts = u.w.fmt("{s}/counts", .{u.t.dir});
        const go = u.w.fmt("{s}/go", .{u.t.dir});
        const filter = u.w.fmt("{s}/filter", .{u.t.dir});
        try util.writeProgram(io, filter, u.w.fmt("#!/bin/sh\n: >'{s}'\nwhile [ ! -e '{s}' ]; do sleep 0.05; done\nexec cat\n", .{ counts, go }));
        _ = try u.t.env.git(u.t.repo, &.{ "config", "filter.wait.clean", filter });
        try fs.makeDirs(io, u.w.fmt("{s}/.git/info", .{u.t.repo}), 0o755);
        try u.w.t.write(u.w.fmt("{s}/.git/info/attributes", .{u.t.repo}), "*.txt filter=wait\n");
        const f = try Io.Dir.cwd().openFile(io, u.w.fmt("{s}/done-work.txt", .{u.t.done}), .{ .mode = .read_write });
        defer f.close(io);
        const old = Io.Timestamp.now(io, .real).addDuration(.fromSeconds(-3600));
        try f.setTimestamps(io, .{ .modify_timestamp = .{ .new = old } });
        return .{ counts, go };
    }

    fn deinit(u: *Unused) void {
        u.t.deinit();
    }
};

fn removeTask(u: *Unused) anyerror!repo_remove.Outcome {
    return u.remove();
}

test "a worktree that is used is not removed and one that is not goes with its sessions" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    var mine = try Proc.start(false);
    defer mine.end();
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"mine\",\"cwd\":\"{s}\",\"name\":\"done-impl\",\"status\":\"idle\"}}]", .{ mine.pid, u.t.done }));
    try w.registry(mine.pid, w.fmt("\"pid\":{d},\"sessionId\":\"mine\",\"status\":\"busy\"", .{mine.pid}));
    try w.add(managed.ManagedSession.init("mine", "t-mine", mine.pid, u.t.done, "done-impl"));
    try has(try u.usedBy(), "作業中");
    try w.registry(mine.pid, w.fmt("\"pid\":{d},\"sessionId\":\"mine\",\"status\":\"idle\"", .{mine.pid}));
    try w.l.scheduled.add(.{ .id = "m", .session_id = "mine", .text = "続けて", .send_at = nowMs() + 600_000, .created_at = 1, .state = .waiting });
    try has(try u.usedBy(), "予約");
    try testing.expect(World.exists(u.t.done) and managed.isAlive(mine.pid));
    try testing.expect(w.l.scheduled.cancel("m"));
    // As remove: refused for its changes, then removed with its session.
    const new = w.fmt("{s}/new.txt", .{u.t.done});
    try w.t.write(new, "x");
    try testing.expectEqual(1, (try u.result()).changes.?.uncommitted);
    try Io.Dir.cwd().deleteFile(io, new);
    const r = try u.removed();
    try strings(&.{"mine"}, r.ended.?);
    try testing.expect(!managed.isAlive(mine.pid));
}

test "a worktree is not removed as unused without the gasho server" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    const hub = w.t.d.hub;
    hub.ready.store(false, .seq_cst);
    try has(try u.usedBy(), NOT_CONNECTED_PART);
    try testing.expect(World.exists(u.t.done));

    const files = try u.counting();
    hub.ready.store(true, .seq_cst);
    hub.since = Io.Timestamp.now(io, .awake).addDuration(.fromSeconds(-31));
    var removing = try io.concurrent(removeTask, .{&u});
    try until(World.exists, .{files[0]});
    hub.ready.store(false, .seq_cst);
    try w.t.write(files[1], "");
    try has((try removing.await(io)).used, NOT_CONNECTED_PART);
    try testing.expect(World.exists(u.t.done));

    // Counting takes less than what is left of the 30 seconds.
    hub.ready.store(true, .seq_cst);
    hub.since = Io.Timestamp.now(io, .awake).addDuration(.fromSeconds(-5));
    try has(try u.usedBy(), "つながり直したばかり");
    try testing.expect(World.exists(u.t.done));

    hub.since = Io.Timestamp.now(io, .awake).addDuration(.fromSeconds(-31));
    _ = try u.removed();
}

test "a worktree is not removed as unused when the sessions could not be read" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    // Never read since gasho-daemon started.
    try w.writeAgents("not json");
    try has(try u.usedBy(), "セッションの一覧を読めなかった");
    // Read: what keeps it is its changes.
    try w.writeAgents("[]");
    const new = w.fmt("{s}/new.txt", .{u.t.done});
    try w.t.write(new, "x");
    try testing.expectEqual(1, (try u.result()).changes.?.uncommitted);
    try Io.Dir.cwd().deleteFile(io, new);
    // Read before, and not this time.
    try w.writeAgents("not json");
    try has(try u.usedBy(), "セッションの一覧を読めなかった");
    try testing.expect(World.exists(u.t.done));
    w.t.d.hub.ready.store(false, .seq_cst);
    const r = try repo_remove.removeWorktree(w.t.d.repo.service.?, w.al(), u.t.done, null, false, &.{});
    try testing.expect(r.ok and !World.exists(u.t.done));
}

test "a worktree that is not used is removed where there is no claude code" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    try Io.Dir.cwd().deleteFile(io, w.claude);
    _ = try u.removed();
}

test "a session that runs but is not listed keeps its worktree" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    var theirs = try Proc.start(false);
    defer theirs.end();
    // One elsewhere, and one that has ended, keep nothing.
    var other = try Proc.start(false);
    defer other.end();
    try w.registry(other.pid, u.row(other.pid, "other", u.t.wip));
    var gone = try Proc.start(false);
    try w.registry(gone.pid, u.row(gone.pid, "gone", u.t.done));
    gone.end();

    try w.registry(theirs.pid, u.row(theirs.pid, "theirs", w.fmt("{s}/sub", .{u.t.done})));
    var why = try u.usedBy();
    try has(why, UNLISTED);
    try has(why, "外の作業");
    // Listed a moment ago, and left out since: it is still tracked, as one that may be listed again.
    try u.listAs(theirs.pid, "theirs", u.t.done);
    try w.t.c.refreshWait();
    try w.writeAgents("[]");
    why = try u.usedBy();
    try has(why, UNLISTED);
    try testing.expect(World.exists(u.t.done) and managed.isAlive(theirs.pid));

    // Listed, it goes with the worktree, as before.
    try u.listAs(theirs.pid, "theirs", u.t.done);
    const r = try u.removed();
    try strings(&.{"theirs"}, r.ended.?);
    try testing.expect(!managed.isAlive(theirs.pid) and managed.isAlive(other.pid));
}

test "a session gasho started that runs but is not listed keeps its worktree" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    var mine = try Proc.start(false);
    try w.add(managed.ManagedSession.init("mine", "t-mine", mine.pid, u.t.done, "done-impl"));
    const why = try u.usedBy();
    try has(why, UNLISTED);
    try has(why, "done-impl");
    try testing.expect(World.exists(u.t.done) and managed.isAlive(mine.pid) and (try w.record("mine")) != null);
    // Once it has ended, nothing uses the worktree.
    mine.end();
    _ = try u.removed();
}

test "a session left out of the list while the changes are counted keeps its worktree" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    var theirs = try Proc.start(false);
    defer theirs.end();
    try w.registry(theirs.pid, u.row(theirs.pid, "theirs", u.t.done));
    try u.listAs(theirs.pid, "theirs", u.t.done);
    const files = try u.counting();
    var removing = try io.concurrent(removeTask, .{&u});
    try until(World.exists, .{files[0]});
    try w.writeAgents("[]");
    try w.t.write(files[1], "");
    try has((try removing.await(io)).used, UNLISTED);
    try testing.expect(World.exists(u.t.done) and managed.isAlive(theirs.pid));
    const r = try repo_remove.removeWorktree(w.t.d.repo.service.?, w.al(), u.t.done, null, false, &.{});
    try testing.expect(r.ok and !World.exists(u.t.done));
}

/// A start of a Claude Code in "done" that shows nothing until `shows`, with the process it runs as. Returns once it
/// runs.
const Slow = struct {
    p: Proc,
    starting: Io.Future(anyerror!launched.CommandResult),

    fn init(s: *Slow, u: *Unused, trust: bool) !void {
        const w = u.w;
        s.p = try Proc.start(false);
        w.folder = u.t.done;
        w.f.lock();
        w.f.pid = s.p.pid;
        w.f.blank_for_ms = 600_000;
        const before = w.f.started.items.len;
        w.f.unlock();
        s.starting = try io.concurrent(launchTask, .{ w, launch.Launch{ .cwd = u.t.done, .name = "新しい作業", .trust = trust } });
        try until(startedMore, .{ w, before });
    }

    fn startedMore(w: *World, before: usize) bool {
        w.f.lock();
        defer w.f.unlock();
        return w.f.started.items.len > before;
    }

    fn shows(w: *World) void {
        w.f.lock();
        defer w.f.unlock();
        w.f.blank_until = 0;
    }
};

test "a worktree a session is starting in is not removed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    var s: Slow = undefined;
    try s.init(&u, true);
    defer s.p.end();
    try has(try u.usedBy(), STARTING);
    try testing.expect(World.exists(u.t.done) and managed.isAlive(s.p.pid));
    Slow.shows(&w);
    const started = try s.starting.await(io);
    try testing.expect(started.ok);
    const r = try u.removed();
    try strings(&.{SID}, r.ended.?);
    try testing.expect(!managed.isAlive(s.p.pid));
}

test "a worktree a session did not start in is removed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    var given_up: Slow = undefined;
    try given_up.init(&u, false);
    defer given_up.p.end();
    _ = try u.usedBy();
    try testing.expectError(error.Canceled, given_up.starting.cancel(io));
    try testing.expectEqual(null, try repo_side.of(w.t.c).in_use(w.t.c, w.al(), u.t.done, 0));

    var s: Slow = undefined;
    try s.init(&u, false);
    defer s.p.end();
    _ = try u.usedBy();
    Slow.shows(&w);
    try testing.expectEqual(true, (try s.starting.await(io)).needs_trust.?);
    _ = try u.removed();
}

test "a worktree a session begins to start in while its changes are counted is not removed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    const files = try u.counting();
    var removing = try io.concurrent(removeTask, .{&u});
    try until(World.exists, .{files[0]});
    var s: Slow = undefined;
    try s.init(&u, true);
    defer s.p.end();
    try w.t.write(files[1], "");
    try has((try removing.await(io)).used, STARTING);
    Slow.shows(&w);
    const r = try s.starting.await(io);
    try testing.expect(r.ok and World.exists(u.t.done) and managed.isAlive(s.p.pid));
}

test "a worktree a session begins to start in while the others are ended is not removed" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    var u: Unused = undefined;
    try u.init(&w);
    defer u.deinit();
    const asked = w.fmt("{s}/asked", .{u.t.dir});
    const go = w.fmt("{s}/go", .{u.t.dir});
    // A Claude Code that takes its time to end: asked to (SIGTERM), it makes `asked`, and ends once `go` is there.
    const script = w.fmt("ends() {{ : >'{s}'; while [ ! -e '{s}' ]; do sleep 0.05; done; exit 0; }}\ntrap ends TERM; echo ready; while :; do sleep 0.05; done", .{ asked, go });
    var theirs = try Proc.run_script(script);
    defer theirs.end();
    try w.registry(theirs.pid, u.row(theirs.pid, "theirs", u.t.done));
    try u.listAs(theirs.pid, "theirs", u.t.done);
    var removing = try io.concurrent(removeTask, .{&u});
    try until(World.exists, .{asked});
    var s: Slow = undefined;
    try s.init(&u, true);
    defer s.p.end();
    try testing.expect(managed.isAlive(theirs.pid));
    try w.t.write(go, "");
    const r = (try removing.await(io)).result;
    try testing.expect(!r.ok);
    try has(r.@"error", STARTING);
    try has(r.@"error", "worktree は削除していません。");
    try strings(&.{"theirs"}, r.ended.?);
    try testing.expect(World.exists(u.t.done) and managed.isAlive(s.p.pid) and !managed.isAlive(theirs.pid));
    Slow.shows(&w);
    const started = try s.starting.await(io);
    try testing.expect(started.ok and World.exists(u.t.done) and managed.isAlive(s.p.pid));
}

test "a plugin is told a session gasho started is managed with the name it was given" {
    var w: World = undefined;
    try w.init(.{});
    defer w.deinit();
    // The branch of a session is what its transcript says.
    const project = w.fmt("{s}/claude/projects/{s}", .{ w.t.dir, try history.projectDirName(w.al(), w.folder) });
    try fs.makeDirs(io, project, 0o700);
    try w.t.write(w.fmt("{s}/mine.jsonl", .{project}), w.fmt("{{\"type\":\"user\",\"cwd\":\"{s}\",\"gitBranch\":\"main\",\"message\":{{\"role\":\"user\",\"content\":\"前の会話\"}}}}\n", .{w.folder}));
    try w.add(managed.ManagedSession.init("mine", "t", ownPid(), w.folder, "given"));
    try w.writeAgents(w.fmt("[{{\"pid\":{d},\"sessionId\":\"mine\",\"cwd\":\"{s}\",\"name\":\"claude-name\",\"status\":\"idle\"}},{{\"pid\":1,\"sessionId\":\"outside\",\"cwd\":\"{s}\",\"name\":\"outside-name\",\"status\":\"idle\"}}]", .{ ownPid(), w.folder, w.folder }));
    try w.t.c.refreshWait();
    var h: parts_host.Host = undefined;
    h.d = w.t.d;
    const mine = (try parts_host.pluginSessionOf(&h, w.al(), "mine")).?;
    try testing.expect(mine.managed);
    try testing.expectEqualStrings("given", mine.name.?);
    try testing.expectEqualStrings("main", mine.git_branch.?);
    const outside = (try parts_host.pluginSessionOf(&h, w.al(), "outside")).?;
    try testing.expect(!outside.managed);
    try testing.expectEqualStrings("outside-name", outside.name.?);
    try testing.expectEqual(null, try parts_host.pluginSessionOf(&h, w.al(), "unknown"));
}
