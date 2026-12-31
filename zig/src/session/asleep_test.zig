// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Tests of asleep.rs, asleep/switch.rs and asleep/orchestrate.rs (asleep/tests.rs), with a fake terminal and a fake
// host for what starts and ends Claude Code.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const Screen = @import("../visual/screen.zig").Screen;
const asleep = @import("asleep.zig");
const hibernate = @import("hibernate.zig");
const launched = @import("launched.zig");
const managed = @import("managed.zig");
const sessions = @import("sessions.zig");
const terminal = @import("terminal.zig");
const switching = @import("switching.zig");
const Test = @import("daemon_test.zig").Test;

const io = testing.io;
const gpa = testing.allocator;

const SID = "11111111-2222-3333-4444-555555555555";
const RULE = "──────────────────────────────────────────────────";
/// A Claude Code that shows its prompt box and the auto mode.
const PROMPT = RULE ++ "\n❯ \n" ++ RULE ++ "\n  ⏵⏵ auto mode on (shift+tab to cycle)\n";

const Fake = struct {
    arena: std.heap.ArenaAllocator,
    screen: []const u8 = PROMPT,
    killed: std.ArrayList([]const u8) = .empty,
    ended: std.ArrayList([]const u8) = .empty,
    started_args: std.ArrayList([]const []const u8) = .empty,
    start_fails: ?[]const u8 = null,
    start_pid: i64 = 0,
    flushed: u32 = 0,
    status: protocol.SessionStatus = .idle,
    viewers: u32 = 0,
    api: []const u8 = "api",
    logged_in: bool = true,

    fn a(f: *Fake) Allocator {
        return f.arena.allocator();
    }

    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    fn start(_: *anyopaque, _: Allocator, _: terminal.TerminalStart, _: *Why) terminal.Error!i64 {
        return 1;
    }
    fn screenOf(ctx: *anyopaque, al: Allocator, _: []const u8, _: *Why) terminal.Error!Screen {
        const text = try al.dupe(u8, of(ctx).screen);
        return .{ .plain = text, .typed = text };
    }
    fn keys(_: *anyopaque, _: Allocator, _: []const u8, _: []const []const u8, _: *Why) terminal.Error!void {}
    fn paste(_: *anyopaque, _: Allocator, _: []const u8, _: []const u8, _: *Why) terminal.Error!void {}
    fn kill(ctx: *anyopaque, _: Allocator, name: []const u8) terminal.Error!void {
        const f = of(ctx);
        try f.killed.append(f.a(), try f.a().dupe(u8, name));
    }
    fn live(_: *anyopaque, _: Allocator) terminal.Error![]const terminal.Named {
        return &.{};
    }
    fn hello(ctx: *anyopaque, _: Allocator, name: []const u8) terminal.Error!?terminal.HostHello {
        return .{ .name = name, .pid = of(ctx).start_pid, .cwd = "/", .started_at = 0, .viewers = of(ctx).viewers };
    }
    fn zellij(_: *anyopaque, _: Allocator) terminal.Error![]const []const u8 {
        return &.{};
    }
    fn useZellij(_: *anyopaque, _: []const u8) terminal.Error!void {}
    fn inOwnScope(_: *anyopaque, _: Allocator, _: []const u8, command: []const []const u8) terminal.Error![]const []const u8 {
        return command;
    }

    const terminals_vtable: terminal.SessionTerminal.VTable = .{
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

    fn startClaude(ctx: *anyopaque, al: Allocator, _: []const u8, _: []const u8, o: asleep.ClaudeStart, name: ?[]const u8) anyerror!asleep.StartResult {
        const f = of(ctx);
        const args = try f.a().alloc([]const u8, o.claude_args.len);
        for (o.claude_args, args) |x, *y| y.* = try f.a().dupe(u8, x);
        try f.started_args.append(f.a(), args);
        if (f.start_fails) |why| return .{ .failed = .{ .@"error" = why } };
        const id = switch (o.accept) {
            .only => |x| x,
            else => "99999999-2222-3333-4444-555555555555",
        };
        return .{ .ok = .{
            .session_id = try al.dupe(u8, id),
            .terminal = try al.dupe(u8, name orelse "gasho-new-0001"),
            .pid = f.start_pid,
        } };
    }
    fn claudeListed(ctx: *anyopaque, al: Allocator, t: []const u8, _: i64, cwd: []const u8, n: []const u8, o: asleep.ClaudeStart) anyerror!asleep.StartResult {
        return startClaude(ctx, al, cwd, n, o, t);
    }
    fn endClaude(ctx: *anyopaque, _: Allocator, _: *const managed.ManagedSession, id: []const u8) anyerror!void {
        const f = of(ctx);
        try f.ended.append(f.a(), try f.a().dupe(u8, id));
    }
    fn answerResume(_: *anyopaque, _: Allocator, _: []const u8, _: *Why) anyerror!bool {
        return false;
    }
    fn typeInput(_: *anyopaque, _: Allocator, _: []const u8, _: []const u8, _: *Why) anyerror!switching.TypeResult {
        return .not_typed;
    }
    fn flush(ctx: *anyopaque) void {
        of(ctx).flushed += 1;
    }
    fn currentStatus(ctx: *anyopaque, _: Allocator, _: i64) anyerror!?protocol.SessionStatus {
        return of(ctx).status;
    }
    fn switches(_: *anyopaque) *const switching.Host {
        unreachable;
    }
    fn accountToStart(_: *anyopaque, al: Allocator, _: protocol.AgentKind, asked: ?[]const u8, otherwise: ?[]const u8, why: *Why) anyerror![]const u8 {
        const got = asked orelse return otherwise orelse "home";
        if (!std.mem.eql(u8, got, "home") and !std.mem.eql(u8, got, "other") and !std.mem.eql(u8, got, "api"))
            return why.fail(al, "そのアカウントは、この working server に保存されていません。", .{});
        return got;
    }
    fn hasAccount(_: *anyopaque, account: []const u8) bool {
        return !std.mem.eql(u8, account, "gone");
    }
    fn isApi(ctx: *anyopaque, account: []const u8) bool {
        return std.mem.eql(u8, account, of(ctx).api);
    }
    fn loggedIn(ctx: *anyopaque, _: []const u8) anyerror!bool {
        return of(ctx).logged_in;
    }
    fn reaction(_: *anyopaque, _: Allocator, _: []const u8) anyerror!?[]const u8 {
        return null;
    }
    fn resumeCodex(_: *anyopaque, _: Allocator, _: []const u8, _: ?[]const u8) anyerror!protocol.CommandResult {
        return .{ .ok = false };
    }

    const host_vtable: asleep.Host.VTable = .{
        .startClaude = startClaude,
        .claudeListed = claudeListed,
        .endClaude = endClaude,
        .answerResumeQuestion = answerResume,
        .typeInput = typeInput,
        .flushWaitingInputs = flush,
        .currentStatus = currentStatus,
        .switching = switches,
        .accountToStart = accountToStart,
        .hasAccount = hasAccount,
        .isApi = isApi,
        .loggedIn = loggedIn,
        .reactionThatStarted = reaction,
        .resumeCodex = resumeCodex,
    };
};

/// A daemon with what the write side keeps, a fake terminal and a fake host, and a `claude` that lists `[]`.
const World = struct {
    t: Test,
    f: Fake,
    l: *launched.Launched,
    refreshing: bool = false,

    fn init(w: *World) !void {
        try w.t.init(.{});
        w.f = .{ .arena = .init(gpa), .start_pid = std.c.getpid() };
        w.refreshing = false;
        const script = try w.t.path("claude-bin", .{});
        try util.writeProgram(io, script, "#!/bin/sh\necho '[]'\n");
        w.t.d.cfg.claude_bin = script;
        w.t.d.can_launch = true;
        w.l = try launched.Launched.create(w.t.c, .{ .context = &w.f, .vtable = &Fake.terminals_vtable }, "native");
        w.l.asleep.host = .{ .ctx = &w.f, .vtable = &Fake.host_vtable };
        w.l.end_wait_ms = 100;
    }

    fn deinit(w: *World) void {
        w.t.d.tasks.cancel(io);
        w.l.destroy();
        w.t.deinit();
        w.f.arena.deinit();
    }

    fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    /// A session of Gasho's, running or (with `hibernated`) asleep, whose folder is the test's.
    fn add(w: *World, id: []const u8, hibernated: ?managed.Hibernated) !void {
        var m = managed.ManagedSession.init(id, "gasho-x-0001", w.f.start_pid, w.t.dir, "x");
        m.launched_at = 1;
        m.hibernated = hibernated;
        w.l.lock();
        defer w.l.unlock();
        try w.l.managed.add(m);
    }

    /// Its transcript, followed, with the session tracked as idle.
    fn conversation(w: *World, id: []const u8) !void {
        _ = try w.t.projects();
        const file = try w.t.transcriptOf(id);
        try w.t.write(file, "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n");
        var info = @import("state.zig").newSession(.{ .session_id = id, .cwd = w.t.dir });
        info.status = .idle;
        info.started_at = 1;
        try w.t.trackInfo(info);
        try w.t.follow(id);
    }
};

test "a pid that another process has taken counts as ended" {
    const me: i64 = std.c.getpid();
    const rows = [_]sessions.AgentRow{.{ .pid = me, .session_id = "other" }};
    try testing.expect(!asleep.stillRuns(me, SID, &rows));
    try testing.expect(asleep.stillRuns(me, "other", &rows));
    try testing.expect(!asleep.stillRuns(999_999_999, "other", &.{.{ .pid = 999_999_999, .session_id = "other" }}));
}

test "the effort level and the work claude scheduled are kept for after clear" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, null);
    asleep.remember(w.l, SID, .xhigh, 100);
    const a = w.al();
    var m = (try w.l.record(a, SID)).?;
    try testing.expectEqualStrings("xhigh", m.effort().?);
    try testing.expectEqual(100, m.scheduledAt().?);
    // From before this Claude Code started: that work ended with the process.
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.launched_at = 500;
    }
    asleep.remember(w.l, SID, null, 200);
    m = (try w.l.record(a, SID)).?;
    try testing.expectEqual(100, m.scheduledAt().?);
    asleep.remember(w.l, SID, null, 600);
    try testing.expectEqual(600, (try w.l.record(a, SID)).?.scheduledAt().?);
}

test "a hibernated session opened outside gasho is no longer gashos" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, .{ .at = 1 });
    // The Claude Code that was ended is still listed: passed over.
    try testing.expect(try asleep.hibernatedRow(w.l, .{ .session_id = SID, .pid = w.f.start_pid }));
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.pid = 999_999_999;
    }
    try testing.expect(!try asleep.hibernatedRow(w.l, .{ .session_id = SID, .pid = std.c.getpid() }));
    try testing.expect(!w.l.has(SID));
}

test "inputs waiting for a session opened outside gasho are kept" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, .{ .at = 1 });
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.pid = 999_999_999;
        _ = try w.l.managed.enqueue(SID, .{ .text = "続き" });
    }
    try testing.expect(try asleep.hibernatedRow(w.l, .{ .session_id = SID, .pid = std.c.getpid() }));
    const m = (try w.l.record(w.al(), SID)).?;
    try testing.expectEqualStrings(asleep.OPEN_OUTSIDE, m.hibernated.?.resume_error.?);
    // Then it is no longer counted as one that sleeps.
    try testing.expect(!asleep.sleeping(w.l, SID));
}

test "a session left alone ends with its terminal and stays asleep, and an input brings it back" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, null);
    try w.conversation(SID);
    const a = w.al();
    const mode = (try asleep.readyToHibernate(w.l, a, SID, 1)).?;
    try testing.expectEqualStrings("auto", mode);
    try asleep.hibernate(w.l, SID, mode);
    try testing.expectEqual(1, w.f.ended.items.len);
    var m = (try w.l.record(a, SID)).?;
    try testing.expect(m.hibernated != null);
    try testing.expectEqualStrings("auto", m.hibernated.?.permission_mode.?);
    try testing.expect((try w.t.infoOf(SID)).pid == null);
    try testing.expect(asleep.sleeping(w.l, SID));
    // Brought back, with the mode it was in; the refresh it waits for has to run.
    try w.t.c.start();
    const back = try asleep.wakeAndWait(w.l, a, SID);
    try testing.expect(back.ok);
    m = (try w.l.record(a, SID)).?;
    try testing.expect(m.hibernated == null);
    const args = w.f.started_args.items[0];
    try testing.expectEqualStrings("--resume", args[0]);
    try testing.expectEqualStrings(SID, args[1]);
    try testing.expectEqualStrings("--permission-mode", args[args.len - 2]);
    try testing.expectEqualStrings("auto", args[args.len - 1]);
    try testing.expect(w.f.flushed > 0);
}

test "text in the prompt box, an open terminal or a waiting input keep a session running" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, null);
    try w.conversation(SID);
    const a = w.al();
    w.f.screen = RULE ++ "\n❯ 打ちかけ\n" ++ RULE ++ "\n  ⏵⏵ auto mode on\n";
    try testing.expect(try asleep.readyToHibernate(w.l, a, SID, 1) == null);
    w.f.screen = PROMPT;
    w.f.viewers = 1;
    try testing.expect(try asleep.readyToHibernate(w.l, a, SID, 1) == null);
    w.f.viewers = 0;
    w.f.status = .busy;
    try testing.expect(try asleep.readyToHibernate(w.l, a, SID, 1) == null);
    w.f.status = .idle;
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .text = "x" });
    }
    try testing.expect(try asleep.readyToHibernate(w.l, a, SID, 1) == null);
}

test "a session that cannot come back says why, keeps the input and comes back when asked again" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, .{ .at = 1, .permission_mode = "plan" });
    try w.conversation(SID);
    try w.t.c.start();
    const a = w.al();
    w.f.start_fails = "Claude Code を起動できませんでした。";
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.pid = 999_999_999;
        _ = try w.l.managed.enqueue(SID, .{ .text = "続き" });
    }
    const failed = try asleep.wakeAndWait(w.l, a, SID);
    try testing.expectEqualStrings("Claude Code を起動できませんでした。", failed.@"error".?);
    var m = (try w.l.record(a, SID)).?;
    try testing.expectEqualStrings("Claude Code を起動できませんでした。", m.hibernated.?.resume_error.?);
    try testing.expect(m.hibernated.?.resuming_in == null);
    try testing.expectEqual(1, w.f.killed.items.len);
    w.f.start_fails = null;
    try testing.expect((try asleep.wakeAndWait(w.l, a, SID)).ok);
    m = (try w.l.record(a, SID)).?;
    try testing.expect(m.hibernated == null);
}

test "a session whose account was logged out says so when it would wake" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.add(SID, .{ .at = 1 });
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.account = "gone";
    }
    const r = try asleep.wakeAndWait(w.l, w.al(), SID);
    try testing.expect(std.mem.indexOf(u8, r.@"error".?, "ログアウトされて") != null);
    try testing.expectEqual(0, w.f.started_args.items.len);
}

test "a fork never takes the session it was forked from and needs a conversation and gashos session" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = w.al();
    const none = try asleep.fork(w.l, a, SID, null, null, null);
    try testing.expectEqualStrings("このセッションはフォークできません。フォークできるのは、Gasho が起動したセッションだけです。", none.@"error".?);
    try w.add(SID, null);
    const nothing = try asleep.fork(w.l, a, SID, null, null, null);
    try testing.expect(std.mem.indexOf(u8, nothing.@"error".?, "まだ会話がありません") != null);
    try w.conversation(SID);
    const unknown = try asleep.fork(w.l, a, SID, null, null, "nobody");
    try testing.expectEqualStrings("そのアカウントは、この working server に保存されていません。", unknown.@"error".?);
    try w.t.c.start();
    const r = try asleep.fork(w.l, a, SID, "写し", null, null);
    try testing.expect(r.ok);
    const copy = (try w.l.record(a, r.session_id.?)).?;
    try testing.expectEqualStrings(SID, copy.fork_of.?);
    try testing.expectEqualStrings("写し", copy.name);
    try testing.expect(copy.forkedAt() != null);
    const args = w.f.started_args.items[0];
    try testing.expectEqualStrings("--fork-session", args[2]);
    // /rename could not be typed: it waits, and the screen says why the copy shows nothing yet.
    try testing.expect(std.mem.indexOf(u8, r.warning.?, "/rename を待たせてあり") != null);
}

test "an account not saved or not logged in is refused and the session runs on with its own" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = w.al();
    try testing.expectEqualStrings(asleep.NOT_GASHOS, (try asleep.switchAccount(w.l, a, SID, "other")).@"error".?);
    try w.add(SID, null);
    try testing.expectEqualStrings(asleep.SAME_ACCOUNT, (try asleep.switchAccount(w.l, a, SID, "home")).@"error".?);
    try testing.expectEqualStrings("そのアカウントは、この working server に保存されていません。", (try asleep.switchAccount(w.l, a, SID, "nobody")).@"error".?);
    w.f.logged_in = false;
    try testing.expectEqualStrings(asleep.NOT_LOGGED_IN, (try asleep.switchAccount(w.l, a, SID, "other")).@"error".?);
    // Without a conversation, or with a turn running, the session stays.
    w.f.logged_in = true;
    try testing.expectEqualStrings(hibernate.SWITCH_IN_TURN, (try asleep.switchAccount(w.l, a, SID, "other")).@"error".?);
    try testing.expect((try w.l.record(a, SID)).?.account == null);
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.account = "api";
    }
    try testing.expectEqualStrings(asleep.API_STAYS, (try asleep.switchAccount(w.l, a, SID, "home")).@"error".?);
}

test "a hibernated session takes the account without waking" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = w.al();
    try w.add(SID, .{ .at = 1 });
    try testing.expect((try asleep.switchAccount(w.l, a, SID, "other")).ok);
    const m = (try w.l.record(a, SID)).?;
    try testing.expectEqualStrings("other", m.account.?);
    try testing.expect(m.hibernated != null);
    try testing.expectEqual(0, w.f.started_args.items.len);
}

test "a restart while a session is being ended one that has ended stays hibernated and its terminal is closed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = w.al();
    try w.add(SID, .{ .at = 1 });
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.pid = 999_999_999;
    }
    const live = [_]terminal.Named{.{ .name = "gasho-x-0001", .hello = .{ .name = "gasho-x-0001", .pid = 999_999_999, .cwd = "/", .started_at = 0, .viewers = 0 } }};
    var listed: ?asleep.Listed = null;
    try asleep.settleHibernated(w.l, SID, &live, &listed, a);
    try testing.expect((try w.l.record(a, SID)).?.hibernated != null);
    try testing.expectEqual(1, w.f.killed.items.len);
}

test "a restart while a session is coming back takes its terminal over" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const a = w.al();
    try w.add(SID, .{ .at = 1, .resuming_in = "gasho-back-0001" });
    const live = [_]terminal.Named{.{ .name = "gasho-back-0001", .hello = .{ .name = "gasho-back-0001", .pid = std.c.getpid(), .cwd = "/", .started_at = 0, .viewers = 0 } }};
    var listed: ?asleep.Listed = null;
    try asleep.settleHibernated(w.l, SID, &live, &listed, a);
    try testing.expectEqual(0, w.f.killed.items.len);
    try w.conversation(SID);
    try w.t.c.start();
    try testing.expect((try asleep.wakeAndWait(w.l, a, SID)).ok);
    try testing.expectEqualStrings("gasho-back-0001", (try w.l.record(a, SID)).?.terminal);
}

test "a session with the orchestration tools has the rule told or is started with it" {
    var m = managed.ManagedSession.init(SID, "t", 1, "/", "x");
    m.hibernated = .{ .at = 1 };
    asleep.giveTools(&m);
    try testing.expect(m.orchestration);
    try testing.expect(!m.switched.isDefault());
    m.hibernated = .{ .at = 1, .unused = true };
    asleep.giveTools(&m);
    try testing.expect(m.switched.isDefault());
}
