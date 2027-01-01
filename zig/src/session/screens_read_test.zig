// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/busy/tests.rs of when the states and the screens of the sessions started from Gasho are read.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const terminal = @import("terminal.zig");
const readScreen = @import("../visual/screen.zig").readScreen;
const launched = @import("launched.zig");
const managed = @import("managed.zig");
const state = @import("state.zig");
const input = @import("input.zig");
const answering = @import("answering.zig");
const transcript = @import("transcript.zig");
const df = @import("dialog_fixtures.zig");
const Test = @import("daemon_test.zig").Test;

const io = testing.io;
const gpa = testing.allocator;

const SID = "0f8fad5b-d9cb-469f-a165-70867728950e";
const OTHER = "11111111-2222-3333-4444-666666666666";

/// Terminals by name, each showing what it is told to; one that is stopped answers nothing.
const Screens = struct {
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    shown: std.array_hash_map.String([]const u8) = .empty,
    stopped: std.array_hash_map.String(void) = .empty,
    /// How often each terminal was asked for its screen.
    asked: std.array_hash_map.String(usize) = .empty,

    fn a(s: *Screens) Allocator {
        return s.arena.allocator();
    }

    fn show(s: *Screens, name: []const u8, screen: []const u8) !void {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        try s.shown.put(s.a(), name, try s.a().dupe(u8, screen));
    }

    fn stop(s: *Screens, name: []const u8) !void {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        try s.stopped.put(s.a(), name, {});
    }

    fn countOf(s: *Screens, name: []const u8) usize {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        return s.asked.get(name) orelse 0;
    }

    fn of(ctx: *anyopaque) *Screens {
        return @ptrCast(@alignCast(ctx));
    }

    fn screenOf(ctx: *anyopaque, al: Allocator, name: []const u8, _: *Why) terminal.Error!terminal.Screen {
        const s = of(ctx);
        const text = text: {
            s.mutex.lockUncancelable(io);
            defer s.mutex.unlock(io);
            const n = s.asked.getOrPutValue(s.a(), if (std.mem.eql(u8, name, "z")) "z" else "y", 0) catch unreachable;
            n.value_ptr.* += 1;
            if (s.stopped.contains(name)) break :text null;
            break :text try al.dupe(u8, s.shown.get(name).?);
        };
        if (text) |t| return readScreen(al, t);
        try io.sleep(.fromSeconds(60), .awake);
        unreachable;
    }
    fn start(_: *anyopaque, _: Allocator, _: terminal.TerminalStart, why: *Why) terminal.Error!i64 {
        return why.fail(gpa, "no", .{});
    }
    fn keys(_: *anyopaque, _: Allocator, _: []const u8, _: []const []const u8, _: *Why) terminal.Error!void {}
    fn paste(_: *anyopaque, _: Allocator, _: []const u8, _: []const u8, _: *Why) terminal.Error!void {}
    fn kill(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!void {}
    fn live(_: *anyopaque, _: Allocator) terminal.Error![]const terminal.Named {
        return &.{};
    }
    fn hello(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!?terminal.HostHello {
        return null;
    }
    fn zellij(_: *anyopaque, _: Allocator) terminal.Error![]const []const u8 {
        return &.{};
    }
    fn useZellij(_: *anyopaque, _: []const u8) terminal.Error!void {}
    fn inOwnScope(_: *anyopaque, _: Allocator, _: []const u8, command: []const []const u8) terminal.Error![]const []const u8 {
        return command;
    }

    const vtable: terminal.SessionTerminal.VTable = .{
        .start = start,
        .screen = screenOf,
        .keys = keys,
        .paste = paste,
        .kill = kill,
        .live = live,
        .hello = hello,
        .zellijSessions = zellij,
        .useZellij = useZellij,
        .inOwnScope = inOwnScope,
    };
};

const IDLE = df.rule ++ "\n❯ \n" ++ df.rule ++ "\n";

const World = struct {
    t: Test,
    screens: Screens,
    l: *launched.Launched,

    fn init(w: *World) !void {
        try w.t.init(.{});
        w.screens = .{ .arena = .init(gpa) };
        const script = try w.t.path("claude-bin", .{});
        try util.writeProgram(io, script, try std.fmt.allocPrint(w.al(), "#!/bin/sh\necho \"$*\" >> '{s}/claude-runs'\nexit 1\n", .{w.t.dir}));
        w.t.d.cfg.claude_bin = script;
        w.l = try launched.Launched.create(w.t.c, .{ .context = &w.screens, .vtable = &Screens.vtable }, "native");
        w.t.c.launched = w.l;
        try fs.makeDirs(io, try w.t.path("claude/sessions", .{}), 0o700);
    }

    fn deinit(w: *World) void {
        w.t.d.tasks.cancel(io);
        w.l.destroy();
        w.t.deinit();
        w.screens.arena.deinit();
    }

    fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    /// A session Gasho started in `name`, tracked with this status.
    fn add(w: *World, id: []const u8, name: []const u8, status: protocol.SessionStatus, pid: bool) !void {
        {
            w.l.lock();
            defer w.l.unlock();
            var m = managed.ManagedSession.init(id, name, std.c.getpid(), w.t.dir, name);
            m.launched_at = 1;
            try w.l.managed.add(m);
        }
        var info = state.newSession(.{ .session_id = id, .cwd = w.t.dir });
        info.status = status;
        if (status == .waiting) info.waiting_for = "permission prompt";
        if (pid) info.pid = std.c.getpid();
        try w.t.trackInfo(info);
    }

    fn openCalls(w: *World, id: []const u8) !void {
        const b = &w.t.c.busy;
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        const x = try b.askedOfTest(id);
        const arena = x.transcript_arena.allocator();
        const calls = try arena.alloc(transcript.OpenCall, 2);
        for (calls, [_][]const u8{ df.FIRST, df.SECOND }, [_][]const u8{ "toolu_3", "toolu_4" }) |*o, command, call| {
            var in = json.empty_object;
            try json.put(arena, &in, "command", .{ .string = command });
            o.* = .{ .tool_use_id = call, .name = "Bash", .input = in, .at = 5, .cwd = "/w" };
        }
        x.open_calls = calls;
    }

    /// The calls open, as the transcript that the states read again follow has them.
    fn writeCalls(w: *World) !void {
        _ = try w.t.projects();
        var all: std.ArrayList(u8) = .empty;
        for ([_][]const u8{ df.FIRST, df.SECOND }, [_][]const u8{ "toolu_3", "toolu_4" }) |command, call| {
            var in = json.empty_object;
            try json.put(w.al(), &in, "command", .{ .string = command });
            const line = try json.stringifyAlloc(w.al(), try json.from(w.al(), .{ .type = "assistant", .message = .{ .content = .{.{ .type = "tool_use", .id = call, .name = "Bash", .input = in }} } }));
            try all.appendSlice(w.al(), line);
            try all.append(w.al(), '\n');
        }
        try w.t.write(try w.t.transcriptOf(SID), all.items);
    }

    fn registry(w: *World, id: []const u8, status: []const u8, waiting_for: ?[]const u8) !void {
        const extra = if (waiting_for) |x| try std.fmt.allocPrint(w.al(), ",\"waitingFor\":\"{s}\"", .{x}) else "";
        try w.t.write(try w.t.path("claude/sessions/{d}.json", .{std.c.getpid()}), try std.fmt.allocPrint(w.al(), "{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"{s}\"{s}}}", .{ std.c.getpid(), id, status, extra }));
    }

    /// The states and the whole list are read by their tasks, as the daemon's.
    fn startReading(w: *World) !void {
        try w.t.d.tasks.concurrent(io, state.Central.refreshLoop, .{w.t.c});
        try w.t.d.tasks.concurrent(io, state.Central.statesLoop, .{w.t.c});
        try w.t.d.tasks.concurrent(io, state.Central.screensLoop, .{w.t.c});
    }

    fn hook(w: *World, event: []const u8, call: ?[]const u8) !void {
        try w.t.onHook(.{ .hook_event_name = event, .session_id = SID, .cwd = "/w", .tool_name = "Bash", .tool_use_id = call });
    }

    fn agentsRuns(w: *World) !usize {
        const file = try w.t.path("claude-runs", .{});
        const text = fs.readFile(w.al(), io, file) catch return 0;
        var n: usize = 0;
        var lines = std.mem.splitScalar(u8, text, '\n');
        while (lines.next()) |line| n += @intFromBool(std.mem.eql(u8, line, "agents --json"));
        return n;
    }

    fn cardOf(w: *World, id: []const u8) !?[]const u8 {
        const list = try w.al().alloc(protocol.SessionInfo, 1);
        list[0] = try w.t.infoOf(id);
        answering.withPermissionRequests(w.l, w.al(), list);
        const r = list[0].permission_requests orelse return null;
        return r[0].id;
    }

    /// The dialog on the session's screen as it was read last, as JSON.
    fn dialogOf(w: *World, id: []const u8) !?[]const u8 {
        const b = &w.t.c.busy;
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        const x = b.asked.get(id) orelse return null;
        const d = x.dialog orelse return null;
        return try std.fmt.allocPrint(w.al(), "{f}", .{std.json.fmt(d, .{})});
    }

    fn until(w: *World, what: []const u8, done: *const fn (w: *World) anyerror!bool) !void {
        const end = util.nowMs() + 15_000;
        while (!try done(w)) {
            if (util.nowMs() > end) {
                std.debug.print("waited for {s}\n", .{what});
                return error.TestUnexpectedResult;
            }
            try io.sleep(.fromMilliseconds(20), .awake);
        }
    }
};

fn sleep(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

fn isCard(card: ?[]const u8) bool {
    return card != null and std.mem.eql(u8, card.?, "dialog:toolu_4");
}

test "hooks have the states and the screens read again and claude agents only when a session starts or ends" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.screens.show("z", try df.dialog(w.al(), 0, df.SECOND));
    try w.add(SID, "z", .waiting, true);
    try w.openCalls(SID);
    try w.writeCalls();
    try w.startReading();
    // A working session sends hooks for every tool call.
    try w.registry(SID, "busy", null);
    var buf: [32]u8 = undefined;
    for (0..20) |i| {
        const call = try std.fmt.bufPrint(&buf, "toolu_{d}", .{i});
        try w.hook("PreToolUse", call);
        try w.hook("PostToolUse", call);
        try sleep(20);
    }
    try w.until("the state in the file", struct {
        fn f(x: *World) !bool {
            return (try x.t.infoOf(SID)).status == .busy;
        }
    }.f);
    // The permission dialog it opens is read from the screen.
    try w.registry(SID, "waiting", "permission prompt");
    try w.hook("Notification", null);
    try w.until("the dialog on the screen", struct {
        fn f(x: *World) !bool {
            return isCard(try x.cardOf(SID));
        }
    }.f);
    try testing.expectEqual(0, try w.agentsRuns());

    try w.hook("SessionEnd", null);
    try w.until("the list after SessionEnd", struct {
        fn f(x: *World) !bool {
            return try x.agentsRuns() == 1;
        }
    }.f);
    // /clear: the session's file names another conversation. The list is read once for it.
    try w.registry("after-clear", "idle", null);
    try w.hook("UserPromptSubmit", null);
    try w.until("the list after /clear", struct {
        fn f(x: *World) !bool {
            return try x.agentsRuns() == 2;
        }
    }.f);
    for (0..5) |_| {
        try w.hook("PreToolUse", null);
        try sleep(150);
    }
    try testing.expectEqual(2, try w.agentsRuns());
}

test "a terminal that does not answer keeps the dialog it showed last and holds up no other sessions screen" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.screens.show("z", try df.dialog(w.al(), 0, df.FIRST));
    try w.screens.show("y", IDLE);
    try w.add(SID, "z", .waiting, false);
    try w.add(OTHER, "y", .idle, false);
    input.readManagedScreens(w.l, null);
    const shown = (try w.dialogOf(SID)).?;
    try testing.expectEqual(null, try w.dialogOf(OTHER));

    // The first session's terminal stops; meanwhile its dialog closes, and the other session opens one.
    try w.screens.stop("z");
    try w.screens.show("z", IDLE);
    try w.screens.show("y", try df.dialog(w.al(), 0, df.SECOND));
    const at = util.nowMs();
    input.readManagedScreens(w.l, null);
    try testing.expect(util.nowMs() - at < 5000);
    try testing.expectEqualStrings(shown, (try w.dialogOf(SID)).?);
    try testing.expect(try w.dialogOf(OTHER) != null);

    // Once it answers again, its screen is read.
    {
        w.screens.mutex.lockUncancelable(io);
        defer w.screens.mutex.unlock(io);
        w.screens.stopped.clearRetainingCapacity();
    }
    input.readManagedScreens(w.l, null);
    try testing.expectEqual(null, try w.dialogOf(SID));
}

test "a hook has only its sessions screen read again and another sessions dialog shows at the next read of all" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.screens.show("z", IDLE);
    try w.screens.show("y", IDLE);
    try w.add(SID, "z", .busy, true);
    try w.registry(SID, "busy", null);
    // B waits on a permission prompt; no hook of its comes.
    try w.add(OTHER, "y", .waiting, false);
    try w.openCalls(SID);
    try w.openCalls(OTHER);
    try w.writeCalls();
    try w.startReading();
    // A works: a hook for every tool call, several a second.
    const work = struct {
        fn f(x: *World) !void {
            var buf: [32]u8 = undefined;
            for (0..8) |i| {
                const call = try std.fmt.bufPrint(&buf, "toolu_{d}", .{i});
                try x.hook("PreToolUse", call);
                try x.hook("PostToolUse", call);
                try sleep(150);
            }
        }
    }.f;
    try work(&w);
    try w.until("A's screen read after its hooks", struct {
        fn f(x: *World) !bool {
            return x.screens.countOf("z") >= 4;
        }
    }.f);
    // B's dialog shows on its screen only: its screen is not read for A's hooks.
    try w.screens.show("y", try df.dialog(w.al(), 0, df.SECOND));
    try work(&w);
    try sleep(300);
    try testing.expectEqual(0, w.screens.countOf("y"));
    try testing.expect(!isCard(try w.cardOf(OTHER)));
    // The read of all of them (every 3 s) shows it.
    w.t.c.scheduleStates(null);
    try w.until("B's dialog", struct {
        fn f(x: *World) !bool {
            return isCard(try x.cardOf(OTHER));
        }
    }.f);
    try testing.expectEqual(1, w.screens.countOf("y"));

    // A's permission dialog is read from its screen after its hook, as before (4rtofl/Gasho.Epic#36).
    try w.registry(SID, "waiting", "permission prompt");
    try w.screens.show("z", try df.dialog(w.al(), 0, df.SECOND));
    try w.hook("Notification", null);
    try w.until("A's dialog", struct {
        fn f(x: *World) !bool {
            return isCard(try x.cardOf(SID));
        }
    }.f);
    try sleep(300);
    try testing.expectEqual(1, w.screens.countOf("y"));
    try testing.expectEqual(0, try w.agentsRuns());
}
