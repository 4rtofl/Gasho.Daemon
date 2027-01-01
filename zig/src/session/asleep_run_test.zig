// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of asleep/tests.rs that go through the real bodies of launching and typing (wiring.zig), with its fake
// terminal: a prompt box, what was entered into it, and a process for each Claude Code it starts.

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
const accounts = @import("../system/accounts.zig");
const accounts_area = @import("../system/accounts_area.zig");
const answering = @import("answering.zig");
const asleep = @import("asleep.zig");
const history = @import("history.zig");
const input = @import("input.zig");
const launch = @import("launch.zig");
const launched = @import("launched.zig");
const managed = @import("managed.zig");
const reading = @import("reading.zig");
const repo_side = @import("repo_side.zig");
const state = @import("state.zig");
const stopping = @import("stopping.zig");
const terminal = @import("terminal.zig");
const wiring = @import("wiring.zig");
const write_side = @import("write_side.zig");
const Test = @import("daemon_test.zig").Test;

const io = testing.io;
const gpa = testing.allocator;

const SID = "11111111-2222-3333-4444-777777777777";
const FORK = "33333333-2222-3333-4444-777777777777";
const OLD = "55555555-2222-3333-4444-777777777777";
const NEW = "22222222-2222-3333-4444-777777777777";
const REACTION = "a1b2c3d4";
const HOUR: i64 = 3_600_000;
const AUTO = "  ⏵⏵ auto mode on (shift+tab to cycle)";
const BYPASS = "  ⏵⏵ bypass permissions on (shift+tab to cycle)";
const RULE = "──────────────────────────────────────────────────";

fn sleep(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

fn expectContains(text: []const u8, part: []const u8) !void {
    if (std.mem.indexOf(u8, text, part) == null) {
        std.debug.print("\"{s}\" is not in \"{s}\"\n", .{ part, text });
        return error.TestExpectedContains;
    }
}

fn has(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

/// Whether `a` is followed by `b` in the arguments.
fn pair(list: []const []const u8, a: []const u8, b: []const u8) bool {
    var i: usize = 0;
    while (i + 1 < list.len) : (i += 1) {
        if (std.mem.eql(u8, list[i], a) and std.mem.eql(u8, list[i + 1], b)) return true;
    }
    return false;
}

fn str(v: json.Value, key: []const u8) []const u8 {
    return util.strOf(v.get(key)) orelse "";
}

/// A Claude Code: a process that waits to be ended, reaped as it ends.
const Proc = struct {
    child: std.process.Child,
    pid: i64,
    thread: std.Thread = undefined,
    ended: std.atomic.Value(bool) = .init(false),
    term: ?std.process.Child.Term = null,

    fn reap(p: *Proc) void {
        p.term = p.child.wait(io) catch null;
        p.ended.store(true, .seq_cst);
    }

    /// Ended by SIGTERM.
    fn signalled(p: *Proc) bool {
        if (!p.ended.load(.seq_cst)) return false;
        const t = p.term orelse return false;
        return t == .signal and t.signal == .TERM;
    }

    fn kill(p: *Proc) void {
        if (!p.ended.load(.seq_cst)) managed.signal(p.pid, .KILL);
    }
};

const Fake = struct {
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    agents_file: []const u8 = "",
    folder: []const u8 = "",
    /// The id the Claude Codes it starts are listed under.
    listed_as: []const u8 = SID,

    typed: []const u8 = "",
    entered: std.ArrayList([]const u8) = .empty,
    ultracode: bool = false,
    fast: bool = false,
    /// Where /fast is recorded.
    transcript: ?[]const u8 = null,
    viewers: u32 = 0,
    footer: []const u8 = AUTO,
    killed: std.ArrayList([]const u8) = .empty,
    started: std.ArrayList(terminal.TerminalStart) = .empty,
    fail_start: bool = false,
    fail_once: bool = false,
    procs: std.ArrayList(*Proc) = .empty,
    live_terminals: std.array_hash_map.String(i64) = .empty,
    /// What the screen shows in place of the prompt box drawn from the rest.
    screen: ?[]const u8 = null,
    read_at_start: ?[]const u8 = null,
    read: []const u8 = "",

    fn a(f: *Fake) Allocator {
        return f.arena.allocator();
    }

    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    fn lock(f: *Fake) void {
        f.mutex.lockUncancelable(io);
    }

    fn unlock(f: *Fake) void {
        f.mutex.unlock(io);
    }

    fn dupe(f: *Fake, s: []const u8) []const u8 {
        return f.a().dupe(u8, s) catch unreachable;
    }

    /// A process for a Claude Code. The lock is not held.
    fn spawn(f: *Fake) !*Proc {
        const child = try std.process.spawn(io, .{ .argv = &.{ "sleep", "600" }, .stdin = .ignore, .stdout = .ignore, .stderr = .ignore });
        f.lock();
        defer f.unlock();
        const p = try f.a().create(Proc);
        p.* = .{ .child = child, .pid = child.id.? };
        p.thread = try std.Thread.spawn(.{}, Proc.reap, .{p});
        try f.procs.append(f.a(), p);
        return p;
    }

    fn deinit(f: *Fake) void {
        for (f.procs.items) |p| {
            p.kill();
            p.thread.join();
        }
        f.arena.deinit();
    }

    fn enteredNow(f: *Fake) []const []const u8 {
        f.lock();
        defer f.unlock();
        return f.a().dupe([]const u8, f.entered.items) catch unreachable;
    }

    fn startedCount(f: *Fake) usize {
        f.lock();
        defer f.unlock();
        return f.started.items.len;
    }

    fn args(f: *Fake, i: usize) []const []const u8 {
        f.lock();
        defer f.unlock();
        return f.started.items[i].args;
    }

    fn start(ctx: *anyopaque, al: Allocator, o: terminal.TerminalStart, why: *Why) terminal.Error!i64 {
        const f = of(ctx);
        {
            f.lock();
            defer f.unlock();
            if (f.fail_start) return why.fail(al, "no terminal", .{});
            if (f.fail_once) {
                f.fail_once = false;
                return why.fail(al, "端末を用意できませんでした", .{});
            }
        }
        const p = f.spawn() catch return why.fail(al, "cannot spawn", .{});
        f.lock();
        defer f.unlock();
        if (f.read_at_start) |file| f.read = fs.readFile(f.a(), io, file) catch "";
        const copy = try f.a().alloc([]const u8, o.args.len);
        for (o.args, copy) |x, *y| y.* = f.dupe(x);
        var kept = o;
        kept.name = f.dupe(o.name);
        kept.args = copy;
        const env = try f.a().alloc(util.EnvVar, o.env.len);
        for (o.env, env) |x, *y| y.* = .{ f.dupe(x[0]), f.dupe(x[1]) };
        kept.env = env;
        try f.started.append(f.a(), kept);
        f.writeAgents(&.{.{ p.pid, f.listed_as }}, "idle") catch return why.fail(al, "cannot write", .{});
        return p.pid;
    }

    fn writeAgents(f: *Fake, rows: []const struct { i64, []const u8 }, status: []const u8) !void {
        var out: std.ArrayList(u8) = .empty;
        const al = f.a();
        try out.append(al, '[');
        for (rows, 0..) |r, i| {
            if (i > 0) try out.append(al, ',');
            try out.print(al, "{{\"pid\":{d},\"sessionId\":\"{s}\",\"cwd\":\"{s}\",\"status\":\"{s}\",\"startedAt\":{d}}}", .{ r[0], r[1], f.folder, status, util.nowMs() - 5 * HOUR });
        }
        try out.append(al, ']');
        // Renamed over: a `claude agents` under way reads it whole.
        const tmp = try std.fmt.allocPrint(al, "{s}.tmp", .{f.agents_file});
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = tmp, .data = out.items });
        try fs.rename(io, tmp, f.agents_file);
    }

    fn screenOf(ctx: *anyopaque, al: Allocator, _: []const u8, _: *Why) terminal.Error!Screen {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        if (f.screen) |s| {
            const text = try al.dupe(u8, s);
            return .{ .plain = text, .typed = text };
        }
        var box: std.ArrayList(u8) = .empty;
        var lines = std.mem.splitScalar(u8, f.typed, '\n');
        var first = true;
        while (lines.next()) |line| {
            if (!first) try box.appendSlice(al, "\n  ");
            try box.appendSlice(al, line);
            first = false;
        }
        const text = try std.fmt.allocPrint(al, "{s}{s}\n❯ {s}\n{s}\n{s}\n", .{
            "──────────────────────────────",
            if (f.ultracode) " ultracode ─" else "",
            box.items,
            RULE,
            if (f.fast) "  ↯ ? for shortcuts" else f.footer,
        });
        return .{ .plain = text, .typed = text };
    }

    fn keys(ctx: *anyopaque, _: Allocator, _: []const u8, list: []const []const u8, _: *Why) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        for (list) |k| {
            if (std.mem.eql(u8, k, "Ctrl u") or std.mem.eql(u8, k, "Backspace")) {
                f.typed = "";
            } else if (std.mem.eql(u8, k, "Enter")) {
                const typed = f.typed;
                f.typed = "";
                if (std.mem.eql(u8, typed, "/effort ultracode on")) f.ultracode = true;
                if (std.mem.eql(u8, typed, "/fast on")) {
                    f.fast = true;
                    if (f.transcript) |file| f.recordFast(file);
                }
                try f.entered.append(f.a(), typed);
            }
        }
    }

    fn recordFast(f: *Fake, file: []const u8) void {
        const lines =
            "{\"type\":\"user\",\"sessionId\":\"" ++ SID ++ "\",\"message\":{\"role\":\"user\",\"content\":\"<command-name>/fast</command-name>\\n            <command-message>fast</command-message>\\n            <command-args>on</command-args>\"}}\n" ++
            "{\"type\":\"user\",\"sessionId\":\"" ++ SID ++ "\",\"message\":{\"role\":\"user\",\"content\":\"<local-command-stdout>Fast mode ON</local-command-stdout>\"}}\n";
        const before = fs.readFile(f.a(), io, file) catch return;
        const all = std.fmt.allocPrint(f.a(), "{s}{s}", .{ before, lines }) catch return;
        Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = all }) catch {};
    }

    fn paste(ctx: *anyopaque, _: Allocator, _: []const u8, text: []const u8, _: *Why) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        f.typed = f.dupe(text);
    }

    fn kill(ctx: *anyopaque, _: Allocator, name: []const u8) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        try f.killed.append(f.a(), f.dupe(name));
    }

    fn live(ctx: *anyopaque, al: Allocator) terminal.Error![]const terminal.Named {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        const out = try al.alloc(terminal.Named, f.live_terminals.count());
        for (f.live_terminals.keys(), f.live_terminals.values(), out) |name, pid, *o| {
            const n = try al.dupe(u8, name);
            o.* = .{ .name = n, .hello = .{ .name = n, .pid = pid, .cwd = f.folder, .started_at = 0, .viewers = 0 } };
        }
        return out;
    }

    fn hello(ctx: *anyopaque, al: Allocator, name: []const u8) terminal.Error!?terminal.HostHello {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        return .{ .name = try al.dupe(u8, name), .pid = 0, .cwd = "", .started_at = 0, .viewers = f.viewers };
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

/// A daemon with one session started from Gasho, left alone for hours (setup of asleep/tests.rs).
const World = struct {
    t: Test,
    f: Fake,
    l: *launched.Launched,
    claude: []const u8,
    folder: []const u8,
    first: *Proc,
    /// The list of sessions sent last, the answers to commands, and the entries appended to SID's conversation.
    last: []const json.Value = &.{},
    results: std.ArrayList(json.Value) = .empty,
    appended: std.ArrayList(u8) = .empty,
    pages: std.ArrayList(json.Value) = .empty,

    fn init(w: *World) !void {
        try w.t.init(.{});
        w.last = &.{};
        w.results = .empty;
        w.appended = .empty;
        w.pages = .empty;
        w.f = .{ .arena = .init(gpa) };
        const mem = w.al();
        w.folder = try w.t.path("work", .{});
        try fs.makeDirs(io, w.folder, 0o700);
        w.f.folder = w.folder;
        w.f.agents_file = try w.t.path("agents.json", .{});
        w.claude = try w.t.path("claude-bin", .{});
        try util.writeProgram(io, w.claude, try std.fmt.allocPrint(mem, "#!/bin/sh\ncat '{s}'\n", .{w.f.agents_file}));
        _ = try w.t.projects();
        try fs.makeDirs(io, try w.t.path("claude/sessions", .{}), 0o700);
        try w.t.write(try w.t.transcriptOf(SID), try std.fmt.allocPrint(mem, "{{\"type\":\"assistant\",\"uuid\":\"a1\",\"timestamp\":\"{s}\",\"cwd\":\"{s}\",\"effort\":\"low\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-haiku-5-5\",\"content\":[{{\"type\":\"text\",\"text\":\"はい\"}}]}}}}\n", .{ try w.iso(util.nowMs() - 5 * HOUR), w.folder }));
        w.first = try w.f.spawn();
        try w.f.writeAgents(&.{.{ w.first.pid, SID }}, "idle");
        try w.open();
        var m = managed.ManagedSession.init(SID, "t1", w.first.pid, w.folder, "眠るセッション");
        m.launched_at = util.nowMs() - 5 * HOUR;
        try w.addRecord(m);
        try w.refresh();
    }

    /// The daemon on the files of the folder, with its launches.
    fn open(w: *World) !void {
        const d = w.t.d;
        d.cfg.claude_bin = w.claude;
        d.cfg.hibernate_after_ms = HOUR;
        d.can_launch = true;
        w.l = try launched.Launched.create(w.t.c, .{ .context = &w.f, .vtable = &Fake.vtable }, "native");
        d.session.launched = w.l;
        w.t.c.launched = w.l;
        d.session.wiring = try wiring.Wiring.create(w.l);
        w.l.enter_wait_ms = 400;
        w.l.end_wait_ms = 500;
        // Known and fresh: no session's /model picker is opened to read them.
        try w.l.names.set(io, .{ .at = util.nowMs(), .options = &.{.{ .id = "haiku", .name = "Haiku 5.5" }} });
        try d.tasks.concurrent(io, state.Central.refreshLoop, .{w.t.c});
    }

    /// gasho-daemon restarted on the same files (not yet having read the saved sessions).
    fn restart(w: *World) !void {
        w.t.close();
        w.last = &.{};
        w.t.inbox.clearRetainingCapacity();
        try w.t.open(.{});
        try w.open();
    }

    fn reload(w: *World) !void {
        try w.restart();
        try w.l.loadManaged();
        try w.refresh();
    }

    fn deinit(w: *World) void {
        w.t.deinit();
        w.f.deinit();
    }

    fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    fn iso(w: *World, ms: i64) ![]const u8 {
        var buf: [32]u8 = undefined;
        return w.al().dupe(u8, util.isoTime(&buf, ms));
    }

    fn addRecord(w: *World, m: managed.ManagedSession) !void {
        w.l.lock();
        defer w.l.unlock();
        try w.l.managed.add(m);
    }

    /// The record of the session, to change it. The lock is held until `done`.
    fn edit(w: *World, id: []const u8) *managed.ManagedSession {
        w.l.lock();
        return w.l.managed.getPtr(id).?;
    }

    fn done(w: *World) void {
        w.l.unlock();
    }

    fn record(w: *World, id: []const u8) !?managed.ManagedSession {
        return w.l.record(w.al(), id);
    }

    fn hibernatedOf(w: *World, id: []const u8) !?managed.Hibernated {
        return (try w.record(id)).?.hibernated;
    }

    fn pending(w: *World, id: []const u8) usize {
        w.l.lock();
        defer w.l.unlock();
        return w.l.managed.pending(id);
    }

    fn refresh(w: *World) !void {
        try w.t.c.refreshWait();
    }

    /// The read of the states that the daemon does every poll interval, which types the waiting inputs. (In Rust a
    /// refresh types them too; state.zig's does not yet.)
    fn poll(w: *World) !void {
        try w.t.c.readStates(null);
    }

    fn hibernate(w: *World) !void {
        try asleep.hibernateIdle(w.l);
    }

    fn agents(w: *World, pid: ?i64, id: []const u8) !void {
        w.f.lock();
        defer w.f.unlock();
        if (pid) |p| try w.f.writeAgents(&.{.{ p, id }}, "idle") else try w.f.writeAgents(&.{}, "idle");
    }

    fn input_(w: *World, id: []const u8, text: []const u8) !protocol.CommandResult {
        return input.input(w.l, w.al(), "r1", id, text, .{}, &.{});
    }

    fn waking(w: *World, id: []const u8) !void {
        const end = util.nowMs() + 30_000;
        while (asleep.isWaking(w.l, id)) {
            if (util.nowMs() > end) return error.TestTimedOut;
            try sleep(20);
        }
    }

    fn wake(w: *World, id: []const u8) !protocol.CommandResult {
        return asleep.wakeAndWait(w.l, w.al(), id);
    }

    fn untilEntered(w: *World, text: []const u8) !void {
        const end = util.nowMs() + 20_000;
        while (!has(w.f.enteredNow(), text)) {
            if (util.nowMs() > end) {
                for (w.f.enteredNow()) |e| std.debug.print("entered: {s}\n", .{e});
                for (@import("../base/log.zig").captured.items) |e| std.debug.print("log: {s}\n", .{e});
                std.debug.print("pending {d} status {any}\n", .{ w.pending(SID), (try w.info(SID)).status });
                return error.TestTimedOut;
            }
            try sleep(20);
        }
    }

    /// Takes what was sent since the last look.
    fn take(w: *World) !void {
        try w.t.drain();
        for (w.t.inbox.items) |m| {
            const kind = str(m, "type");
            if (std.mem.eql(u8, kind, "sessions")) {
                w.last = m.get("sessions").?.array.items;
            } else if (std.mem.eql(u8, kind, "command.result")) {
                try w.results.append(w.al(), m);
            } else if (std.mem.eql(u8, kind, "transcript.page")) {
                try w.pages.append(w.al(), m);
            } else if (std.mem.eql(u8, kind, "transcript.append") and std.mem.eql(u8, str(m, "sessionId"), SID)) {
                try w.appended.appendSlice(w.al(), try json.stringifyAlloc(w.al(), m.get("entries").?));
            }
        }
        w.t.inbox.clearRetainingCapacity();
    }

    /// The session as the last list of sessions sent shows it.
    fn shownOf(w: *World, id: []const u8) !?json.Value {
        try w.take();
        for (w.last) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
        return null;
    }

    fn shown(w: *World) !json.Value {
        return (try w.shownOf(SID)).?;
    }

    fn appendedSince(w: *World) ![]const u8 {
        try w.take();
        const out = w.appended.items;
        w.appended = .empty;
        return out;
    }

    fn saved(w: *World) !json.Value {
        return json.parse(w.al(), try fs.readFile(w.al(), io, try w.t.path("managed.json", .{})));
    }

    /// A conversation of the folder in Claude Code's files.
    fn conversation(w: *World, id: []const u8, lines: []const u8) !void {
        const dir = try w.t.path("claude/projects/{s}", .{try history.projectDirName(w.al(), w.folder)});
        try fs.makeDirs(io, dir, 0o700);
        try w.t.write(try std.fmt.allocPrint(w.al(), "{s}/{s}.jsonl", .{ dir, id }), lines);
    }

    fn userLine(w: *World, text: []const u8) ![]const u8 {
        return std.fmt.allocPrint(w.al(), "{{\"type\":\"user\",\"cwd\":\"{s}\",\"message\":{{\"role\":\"user\",\"content\":\"{s}\"}}}}\n", .{ w.folder, text });
    }

    fn transcript(w: *World, id: []const u8) ![]const u8 {
        return w.t.transcriptOf(id);
    }

    fn append(w: *World, id: []const u8, line: []const u8) !void {
        try w.t.append(try w.transcript(id), line);
    }

    fn said(w: *World, text: []const u8, at: i64) ![]const u8 {
        return std.fmt.allocPrint(w.al(), "{{\"type\":\"user\",\"uuid\":\"u{d}\",\"timestamp\":\"{s}\",\"message\":{{\"role\":\"user\",\"content\":\"{s}\"}}}}", .{ at, try w.iso(at), text });
    }

    fn reply(w: *World, uuid: []const u8, at: i64) ![]const u8 {
        return std.fmt.allocPrint(w.al(), "{{\"type\":\"assistant\",\"uuid\":\"{s}\",\"timestamp\":\"{s}\",\"cwd\":\"{s}\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-haiku-5-5\",\"content\":[{{\"type\":\"text\",\"text\":\"はい\"}}]}}}}", .{ uuid, try w.iso(at), w.folder });
    }

    fn info(w: *World, id: []const u8) !protocol.SessionInfo {
        return w.t.infoOf(id);
    }

    fn setTracked(w: *World, fast: ?bool, ultracode: ?bool) void {
        w.t.c.mutex.lockUncancelable(io);
        defer w.t.c.mutex.unlock(io);
        const e = w.t.c.tracked.get(SID).?;
        if (fast) |x| e.info.fast = x;
        if (ultracode) |x| e.info.ultracode = x;
    }
};

fn startedAsChat(w: *World, args: []const []const u8, reads: bool) !void {
    const chat = try @import("chat.zig").claudeChatArgs(w.al(), null, reads);
    for (chat) |x| try testing.expect(has(args, x));
    try testing.expect(!has(args, "--plugin-dir"));
    try testing.expect(!has(args, "--append-system-prompt"));
}

test "a session that slept with fast mode on comes back with it on before the input" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try w.transcript(SID);
    try w.append(SID, try std.fmt.allocPrint(w.al(), "{{\"type\":\"assistant\",\"uuid\":\"a2\",\"timestamp\":\"{s}\",\"cwd\":\"{s}\",\"effort\":\"low\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-opus-5-5\",\"content\":[{{\"type\":\"text\",\"text\":\"はい\"}}]}}}}", .{ try w.iso(util.nowMs() - 5 * HOUR), w.folder }));
    try reading.pollTails(w.t.c);
    w.f.transcript = file;
    w.setTracked(true, null);
    try w.hibernate();
    try testing.expectEqual(true, (try w.hibernatedOf(SID)).?.fast.?);
    try testing.expect((try w.shown()).get("fast").?.bool);
    try w.agents(null, SID);
    try w.refresh();
    try testing.expect((try w.input_(SID, "続きをお願いします")).ok);
    try w.waking(SID);
    try w.untilEntered("続きをお願いします");
    try testing.expect(pair(w.f.args(0), "--model", "claude-opus-5-5"));
    const entered = w.f.enteredNow();
    try testing.expectEqualStrings("/fast on", entered[0]);
    try testing.expectEqualStrings("続きをお願いします", entered[1]);
    try testing.expectEqual(true, (try w.info(SID)).fast.?);
}

test "a restart of gasho-daemon keeps a hibernated session and its conversation can still be read" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    try w.reload();
    const shown = try w.shown();
    try testing.expectEqualStrings("hibernated", str(shown, "hibernation"));
    try testing.expectEqualStrings("眠るセッション", str(shown, "name"));
    try testing.expectEqualStrings("Haiku 5.5", str(shown, "model"));
    try testing.expectEqualStrings("low", str(shown, "effort"));
    try testing.expect((try asleep.conversationState(w.l, w.al(), SID)).?.has_transcript);
}

test "a chat comes back from hibernation and from a restart still a chat with web tools only" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.edit(SID).profile = "chat";
    w.done();
    try w.hibernate();
    try w.agents(null, SID);
    try w.refresh();
    try testing.expectEqualStrings("chat", str(try w.shown(), "profile"));
    try testing.expectEqualStrings("chat", str((try w.saved()).array.items[0], "profile"));
    try w.reload();
    try testing.expectEqualStrings("chat", str(try w.shown(), "profile"));
    const listed = try write_side.controlSessions(w.t.c, w.al());
    try testing.expectEqualStrings("chat", str(listed.array.items[0], "profile"));
    try testing.expect((try w.input_(SID, "続きを調べて")).ok);
    try w.waking(SID);
    try w.untilEntered("続きを調べて");
    const args = w.f.args(0);
    try testing.expectEqualStrings("--remote-control=眠るセッション", args[0]);
    try testing.expectEqualStrings("--resume", args[1]);
    try testing.expectEqualStrings(SID, args[2]);
    try startedAsChat(&w, args, true);
    try w.refresh();
    try testing.expectEqualStrings("chat", str(try w.shown(), "profile"));
}

test "a hibernated chat takes files where it comes back with read and so does a fork" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.edit(SID).profile = "chat";
    w.done();
    try w.hibernate();
    try w.agents(null, SID);
    try w.refresh();
    try testing.expect((try w.hibernatedOf(SID)) != null);
    const files = [_]protocol.InputFile{.{ .name = "a.pdf", .data = "YQ==" }};
    const r = try input.input(w.l, w.al(), "r2", SID, "読んで", .{}, &files);
    try testing.expect(r.ok);
    try w.waking(SID);
    const end = util.nowMs() + 20_000;
    outer: while (true) {
        for (w.f.enteredNow()) |e| {
            if (std.mem.startsWith(u8, e, "読んで") and std.mem.endsWith(u8, std.mem.trimEnd(u8, e, " \n"), "-1-a.pdf")) break :outer;
        }
        if (util.nowMs() > end) return error.TestTimedOut;
        try sleep(20);
    }
    try startedAsChat(&w, w.f.args(0), true);
    try testing.expect((try w.record(SID)).?.reads_attachments);
    w.f.listed_as = FORK;
    const f = try asleep.fork(w.l, w.al(), SID, null, null, null);
    try testing.expect(f.ok);
    try startedAsChat(&w, w.f.args(1), true);
    try testing.expect((try w.record(FORK)).?.reads_attachments);
}

test "an ordinary session comes back as it was started not as a chat" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    try w.refresh();
    try testing.expect((try w.shown()).get("profile") == null);
    const listed = try write_side.controlSessions(w.t.c, w.al());
    try testing.expect(listed.array.items[0].get("profile") == null);
    try testing.expect((try w.input_(SID, "続き")).ok);
    try w.waking(SID);
    try w.untilEntered("続き");
    for (w.f.args(0)) |x| {
        try testing.expect(!std.mem.startsWith(u8, x, "--tools") and !std.mem.eql(u8, x, "--strict-mcp-config"));
    }
    try testing.expect(has(w.f.args(0), "--append-system-prompt"));
}

test "renaming a hibernated session does not wake it claude code is told once it is back" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    try testing.expect((try launch.rename(w.l, w.al(), SID, "新しい名前", "r1")).ok);
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expectEqualStrings("新しい名前", (try w.record(SID)).?.name);
    _ = try w.wake(SID);
    try w.untilEntered("/rename 新しい名前");
    try testing.expectEqualStrings("--remote-control=新しい名前", w.f.args(0)[0]);
}

test "removing a hibernated session signals nothing and forgets it" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    w.f.lock();
    w.f.killed.clearRetainingCapacity();
    w.f.unlock();
    try testing.expect((try launch.remove(w.l, w.al(), SID)).ok);
    try testing.expectEqual(0, w.f.killed.items.len);
    try testing.expect(!w.l.has(SID));
    try testing.expect(!w.t.c.isTracked(SID));
    try testing.expect((try w.shownOf(SID)) == null);
}

test "a fork of a chat is a chat and cannot have claude in chrome" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.edit(SID).profile = "chat";
    w.done();
    const refused = try asleep.fork(w.l, w.al(), SID, null, true, null);
    try expectContains(refused.@"error".?, "Claude in Chrome");
    w.f.listed_as = FORK;
    const r = try asleep.fork(w.l, w.al(), SID, null, null, null);
    try testing.expect(r.ok);
    try startedAsChat(&w, w.f.args(0), true);
    try testing.expect((try w.record(FORK)).?.isChat());
}

test "a session a reaction started stays its, hibernated, after a restart and woken" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.edit(SID).reaction_id = REACTION;
    w.done();
    try w.hibernate();
    try w.agents(null, SID);
    try w.refresh();
    try testing.expectEqualStrings(REACTION, str(try w.shown(), "reactionId"));
    try testing.expectEqualStrings(REACTION, str((try w.saved()).array.items[0], "reactionId"));
    // A restart of gasho-daemon keeps it.
    try w.reload();
    try w.refresh();
    try testing.expectEqualStrings(REACTION, str(try w.shown(), "reactionId"));
    const listed = @import("control_session.zig").sessions;
    try testing.expectEqualStrings(REACTION, str((try listed(w.l, w.al())).array.items[0], "reactionId"));
    // Woken, it is still the Reaction's.
    try testing.expect((try w.input_(SID, "続き")).ok);
    try w.waking(SID);
    try w.untilEntered("続き");
    try w.refresh();
    try testing.expectEqualStrings(REACTION, str(try w.shown(), "reactionId"));
    try testing.expectEqualStrings(REACTION, (try w.record(SID)).?.reaction_id.?);
}

test "a conversation a reaction started is opened again as its, after its session was removed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const old = "55555555-2222-3333-4444-777777777777";
    const other = "66666666-2222-3333-4444-777777777777";
    try w.conversation(old, try w.userLine("朝のまとめ"));
    try w.conversation(other, try w.userLine("前の作業"));
    // The run that started it, as gasho-daemon keeps it (its record of Gasho's session is gone).
    const at = util.nowMs() - HOUR;
    try w.t.write(try w.t.path("automation-runs.json", .{}), try std.fmt.allocPrint(w.al(), "{{\"runs\":[{{\"id\":\"r1\",\"automationId\":\"{s}\",\"name\":\"朝のまとめ\",\"at\":{d},\"event\":{{\"kind\":\"schedule\",\"at\":{d}}},\"cwd\":\"{s}\",\"sessionId\":\"{s}\"}}]}}", .{ REACTION, at, at, w.folder, old }));
    try w.reload();
    try @import("../system/automations_area.zig").init(w.t.d);
    w.f.listed_as = old;
    var r = try asleep.@"resume"(w.l, w.al(), old, null);
    try testing.expect(r.ok);
    try testing.expectEqualStrings(REACTION, (try w.record(old)).?.reaction_id.?);
    // One that no run started is a person's.
    w.f.listed_as = other;
    r = try asleep.@"resume"(w.l, w.al(), other, null);
    try testing.expect(r.ok);
    try testing.expect((try w.record(other)).?.reaction_id == null);
}

test "a fork of a session a reaction started is not the reactions" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.edit(SID).reaction_id = REACTION;
    w.done();
    w.f.listed_as = FORK;
    try testing.expect((try asleep.fork(w.l, w.al(), SID, null, null, null)).ok);
    try testing.expect((try w.record(FORK)).?.reaction_id == null);
    try testing.expectEqualStrings(REACTION, (try w.record(SID)).?.reaction_id.?);
}

test "past conversations are listed and opened again under their title" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.conversation(OLD, try std.fmt.allocPrint(w.al(), "{s}{{\"type\":\"ai-title\",\"aiTitle\":\"前の作業の題\"}}\n", .{try w.userLine("前の作業")}));
    const listed = (try asleep.history(w.l, w.al(), w.folder, false)).history.?;
    try testing.expectEqual(1, listed.len);
    try testing.expectEqualStrings(OLD, listed[0].session_id);
    try testing.expectEqualStrings("前の作業の題", listed[0].title.?);
    // Open in a Claude Code now: not opened a second time.
    try expectContains((try asleep.@"resume"(w.l, w.al(), SID, null)).@"error".?, "別の Claude Code");
    try expectContains((try asleep.@"resume"(w.l, w.al(), "66666666-2222-3333-4444-777777777777", null)).@"error".?, "見つかりません");
    w.f.listed_as = OLD;
    const r = try asleep.@"resume"(w.l, w.al(), OLD, null);
    try testing.expect(r.ok);
    const args = w.f.args(0);
    try testing.expectEqualStrings("--remote-control=前の作業の題", args[0]);
    try testing.expectEqualStrings("--resume", args[1]);
    try testing.expectEqualStrings(OLD, args[2]);
    const m = (try w.record(OLD)).?;
    try testing.expectEqualStrings("前の作業の題", m.name);
    try testing.expect(!m.auto_name);
    try testing.expectEqual(0, (try asleep.history(w.l, w.al(), w.folder, false)).history.?.len);
    try w.refresh();
    const opened = (try w.shownOf(OLD)).?;
    try testing.expect(opened.get("managed").?.bool);
    try testing.expectEqualStrings("前の作業の題", str(opened, "name"));
}

test "a past conversation in a chats folder is opened again as a chat" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.conversation(OLD, try w.userLine("天気を調べて"));
    // Its record is gone (its Claude Code ended), but its folder is a chat's.
    try w.l.chat_folders.add(io, w.folder);
    w.f.listed_as = OLD;
    const r = try asleep.@"resume"(w.l, w.al(), OLD, null);
    try testing.expect(r.ok);
    const args = w.f.args(0);
    try testing.expectEqualStrings("--resume", args[1]);
    try testing.expectEqualStrings(OLD, args[2]);
    try startedAsChat(&w, args, true);
    try testing.expect((try w.record(OLD)).?.isChat());
    try w.refresh();
    try testing.expectEqualStrings("chat", str((try w.shownOf(OLD)).?, "profile"));
}

fn picker(w: *World, rows: []const u8) ![]const u8 {
    return std.fmt.allocPrint(w.al(), "\n   Select model\n{s}\n   Enter to set as default · s to use this session only · Esc to cancel", .{rows});
}

test "the model names read from the picker are kept in models json and a shorter list is not taken" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.l.names.models = null;
    const full = try picker(&w, " ❯ 1. Default (recommended) ✔  Sonnet 5.5 · Best for everyday tasks\n" ++
        "   2. Opus 5.5                 Most capable\n" ++
        "   3. Haiku 5.5                Fastest");
    try testing.expect(try w.l.names.remember(io, w.al(), w.t.dir, full, util.nowMs()));
    const saved = try json.parse(w.al(), try fs.readFile(w.al(), io, try w.t.path("models.json", .{})));
    try testing.expectEqualStrings(
        \\[{"id":"default","name":"Sonnet 5.5"},{"id":"opus","name":"Opus 5.5"},{"id":"haiku","name":"Haiku 5.5"}]
    , try json.stringifyAlloc(w.al(), saved.get("options").?));
    try testing.expect(saved.get("at") != null);
    // Part of the picker cut off.
    try testing.expect(!try w.l.names.remember(io, w.al(), w.t.dir, try picker(&w, "   2. Opus 5.5"), util.nowMs()));
    try testing.expect(!try w.l.names.remember(io, w.al(), w.t.dir, "no picker", util.nowMs()));
}

test "when the model names are unknown an idle sessions picker is opened and closed again" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.l.names.models = null;
    input.readManagedScreens(w.l, null);
    // The fake does not open a picker: it was typed, nothing was read, and the next look waits a day.
    try testing.expectEqual(1, w.f.enteredNow().len);
    try testing.expectEqualStrings("/model", w.f.enteredNow()[0]);
    try testing.expect(w.l.names.next_probe > util.nowMs() + HOUR);
    input.readManagedScreens(w.l, null);
    try testing.expectEqual(1, w.f.enteredNow().len);
}

/// Claude's question (AskUserQuestion), left unanswered hours ago.
fn ask(w: *World) !void {
    try w.append(SID, try std.fmt.allocPrint(w.al(), "{{\"type\":\"assistant\",\"uuid\":\"a2\",\"timestamp\":\"{s}\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-haiku-5-5\",\"content\":[{{\"type\":\"tool_use\",\"id\":\"toolu_q\",\"name\":\"AskUserQuestion\",\"input\":{{\"questions\":[{{\"question\":\"どちらの案で進めますか？\",\"header\":\"案\",\"options\":[{{\"label\":\"A 案\"}},{{\"label\":\"B 案\"}}],\"multiSelect\":false}}]}}}}]}}}}", .{try w.iso(util.nowMs() - 4 * HOUR)}));
}

/// Answers Claude's question through the Gasho server's permission.answer, and gives back the result.
fn answer(w: *World, decision: []const u8) !json.Value {
    try w.take();
    w.results = .empty;
    try w.t.fromHub(.{
        .type = "permission.answer",
        .requestId = "r1",
        .sessionId = SID,
        .permissionId = "question:toolu_q",
        .decision = decision,
        .answers = .{.{ .picked = .{1} }},
    });
    const end = util.nowMs() + 10_000;
    while (util.nowMs() < end) {
        try w.take();
        for (w.results.items) |m| if (std.mem.eql(u8, str(m, "requestId"), "r1")) return m.get("result").?;
        try sleep(20);
    }
    return error.TestTimedOut;
}

fn cards(s: json.Value) ?json.Value {
    return s.get("permissionRequests");
}

test "a session whose question has no answer in its transcript is not hibernated even when its state and screen miss it" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try ask(&w);
    try reading.pollTails(w.t.c);
    try testing.expect((try asleep.conversationState(w.l, w.al(), SID)).?.question);
    try w.hibernate();
    try testing.expect(!w.first.signalled());
    try testing.expect((try w.hibernatedOf(SID)) == null);
}

test "the question a session was hibernated with is shown and its answer brings the session back and is typed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try testing.expect((try w.hibernatedOf(SID)) != null);
    try w.agents(null, SID);
    // Hibernated with the question open, and gasho-daemon restarted since.
    try ask(&w);
    try w.reload();
    const card = cards(try w.shown()).?.array.items[0];
    try testing.expectEqualStrings("question:toolu_q", str(card, "id"));
    try testing.expect(card.get("answerAsMessage").?.bool);

    const r = try answer(&w, "allow");
    try testing.expectEqualStrings("{\"ok\":true,\"queued\":true}", try json.stringifyAlloc(w.al(), r));
    // Not answerable twice, and not forgotten over a restart before it is back.
    try testing.expect(cards(try w.shown()) == null);
    const h = (try w.saved()).array.items[0].get("hibernated").?;
    try testing.expectEqualStrings("toolu_q", str(h, "answeredQuestion"));
    try expectContains(str(h.get("inputs").?.array.items[0], "text"), "「どちらの案で進めますか？」→ B 案");
    try w.waking(SID);
    const end = util.nowMs() + 20_000;
    outer: while (true) {
        for (w.f.enteredNow()) |e| if (std.mem.indexOf(u8, e, "→ B 案") != null) break :outer;
        if (util.nowMs() > end) return error.TestTimedOut;
        try sleep(20);
    }
    const entered = w.f.enteredNow();
    try expectContains(entered[entered.len - 1], "休止したため、再開してから送っています");
    try testing.expect((try w.hibernatedOf(SID)) == null);
}

test "declining the question a session was hibernated with only stops showing it and does not wake the session" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    try ask(&w);
    try reading.pollTails(w.t.c);
    w.t.c.emitSessions();
    try testing.expectEqualStrings("question:toolu_q", str(cards(try w.shown()).?.array.items[0], "id"));
    const r = try answer(&w, "deny");
    try testing.expectEqualStrings("{\"ok\":true}", try json.stringifyAlloc(w.al(), r));
    try testing.expect(cards(try w.shown()) == null);
    try testing.expect(!asleep.isWaking(w.l, SID));
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expectEqual(0, w.pending(SID));
}

fn openedTimes(w: *World) !u64 {
    const conv = w.t.c.reading.get(io, SID).?;
    defer conv.release();
    return conv.opened;
}

test "a hibernated sessions transcript is read once after its end and not opened again until it comes back" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try testing.expect((try w.hibernatedOf(SID)) != null);
    try w.agents(null, SID);
    try w.refresh();
    // What its Claude Code wrote last before it ended is sent by the read after the end.
    try w.append(SID, try w.said("終わる前の行", util.nowMs() - 2 * HOUR));
    try reading.pollTails(w.t.c);
    try expectContains(try w.appendedSince(), "終わる前の行");
    // From then on, neither the read every second nor another session's hook opens it.
    const before = try openedTimes(&w);
    try w.append(SID, try w.said("眠っている間の行", util.nowMs() - HOUR));
    for (0..3) |_| try reading.pollTails(w.t.c);
    _ = try reading.pollTailsOf(w.t.c, &.{"11111111-2222-3333-4444-666666666666"});
    _ = try reading.pollTailsOf(w.t.c, &.{SID});
    try testing.expectEqual(before, try openedTimes(&w));
    try testing.expect(std.mem.indexOf(u8, try w.appendedSince(), "眠っている間の行") == null);
    // Its conversation is read a page at a time as before.
    try w.t.getPage(SID, 80, false);
    const end = util.nowMs() + 10_000;
    while (w.pages.items.len == 0) {
        if (util.nowMs() > end) return error.TestTimedOut;
        try sleep(20);
        try w.take();
    }
    const page = w.pages.items[0];
    try testing.expect(page.get("error") == null or page.get("error").? == .null);
    try expectContains(try json.stringifyAlloc(w.al(), page.get("entries").?), "終わる前の行");
    // Brought back, it is read on from where it was.
    try testing.expect((try w.input_(SID, "続きをお願いします")).ok);
    try w.waking(SID);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try w.append(SID, try w.said("起こしたあとの行", util.nowMs()));
    try reading.pollTails(w.t.c);
    const sent = try w.appendedSince();
    try expectContains(sent, "眠っている間の行");
    try expectContains(sent, "起こしたあとの行");
}

test "a hibernated session opened outside gasho and kept for its inputs has its transcript read on" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    w.f.fail_start = true;
    _ = try w.input_(SID, "預けた発言");
    try w.waking(SID);
    w.f.fail_start = false;
    try reading.pollTails(w.t.c);
    try reading.pollTails(w.t.c);
    const outside = try w.f.spawn();
    try w.agents(outside.pid, SID);
    try w.refresh();
    try expectContains(str(try w.shown(), "resumeError"), "Gasho の外");
    // That Claude Code writes the conversation: what it appends is sent.
    for ([_][]const u8{ "外で書いた行", "外で書いた次の行" }, 0..) |line, i| {
        try w.append(SID, try w.said(line, util.nowMs() + @as(i64, @intCast(i))));
        try reading.pollTails(w.t.c);
        try expectContains(try w.appendedSince(), line);
    }
}

test "a session stopped from gasho and left alone is hibernated once the stop has settled" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.lock();
    try w.f.writeAgents(&.{.{ w.first.pid, SID }}, "busy");
    w.f.unlock();
    try w.refresh();
    try testing.expect((try stopping.interrupt(w.l, w.al(), SID)).ok);
    const until = blk: {
        w.l.lock();
        defer w.l.unlock();
        break :blk w.l.settle_until.get(SID).?;
    };
    try w.agents(w.first.pid, SID);
    try w.refresh();
    try w.hibernate();
    try testing.expect(!w.first.signalled());
    try testing.expect((try w.hibernatedOf(SID)) == null);
    while (util.nowMs() <= until) try sleep(50);
    try w.hibernate();
    const end = util.nowMs() + 20_000;
    while (!w.first.signalled()) {
        if (util.nowMs() > end) return error.TestTimedOut;
        try sleep(20);
    }
    try testing.expect((try w.hibernatedOf(SID)) != null);
}

/// /clear: the same process goes on under a new id, with a transcript that records no effort level.
fn clear(w: *World) !void {
    try w.t.write(try w.transcript(NEW), try std.fmt.allocPrint(w.al(), "{s}\n", .{try w.reply("b1", util.nowMs() - 5 * HOUR)}));
    const launched_at = (try w.record(SID)).?.launched_at;
    w.edit(SID).launched_at = util.nowMs();
    w.done();
    try w.agents(w.first.pid, NEW);
    try w.refresh();
    w.edit(NEW).launched_at = launched_at;
    w.done();
}

test "the effort level known before clear is the one a session comes back with" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try testing.expectEqualStrings("low", (try w.record(SID)).?.effort().?);
    w.l.save();
    try testing.expectEqualStrings("low", str((try w.saved()).array.items[0], "effort"));
    try clear(&w);
    try testing.expect((try w.info(NEW)).effort == null);
    try w.hibernate();
    const h = (try w.hibernatedOf(NEW)).?;
    try testing.expectEqualStrings("low", h.effort.?);
    const args = try @import("hibernate.zig").resumeArgs(w.al(), NEW, .{ .model = h.model, .effort = h.effort, .permission_mode = h.permission_mode });
    try testing.expect(pair(args, "--effort", "low"));
}

test "a session brought back after clear shows the effort level it was brought back with" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try clear(&w);
    try w.hibernate();
    try testing.expectEqualStrings("low", (try w.hibernatedOf(NEW)).?.effort.?);
    w.f.listed_as = NEW;
    try w.agents(null, NEW);
    try w.refresh();
    try testing.expect((try w.input_(NEW, "続きをお願いします")).ok);
    try w.untilEntered("続きをお願いします");
    try testing.expect(pair(w.f.args(0), "--effort", "low"));
    try w.waking(NEW);
    // Neither its transcript nor its screen says it: the one it was brought back with does.
    try w.refresh();
    const info = try w.info(NEW);
    try testing.expect(info.hibernation == null);
    try testing.expectEqual(protocol.EffortLevel.low, info.effort.?);
}

test "the effort level shown above the prompt box stays once it is gone while the transcript records none before the first message" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.edit(SID).setEffort(m_alloc(w.l), "high");
    w.done();
    w.l.save();
    try w.t.write(try w.transcript(SID), try std.fmt.allocPrint(w.al(), "{s}\n", .{try w.reply("a1", util.nowMs() - 5 * HOUR)}));
    try w.f.live_terminals.put(w.f.a(), "t1", w.first.pid);
    try w.reload();
    try testing.expect((try w.info(SID)).effort == null);

    w.f.screen = "● high · /effort\n" ++ RULE ++ "\n❯ \n" ++ RULE ++ "\n" ++ AUTO ++ "\n";
    input.readManagedScreens(w.l, null);
    try testing.expectEqual(protocol.EffortLevel.high, (try w.info(SID)).effort.?);
    // A /model picker opened and closed again takes the line away; the transcript is read again.
    w.f.screen = null;
    input.readManagedScreens(w.l, null);
    try w.append(SID, try w.said("続けて", util.nowMs() - 5 * HOUR));
    try reading.pollTails(w.t.c);
    try testing.expectEqual(protocol.EffortLevel.high, (try w.info(SID)).effort.?);
}

/// Claude scheduled work four hours ago, and /clear is about to give the session the id NEW.
fn scheduledThenCleared(w: *World) !i64 {
    const at = util.nowMs() - 4 * HOUR;
    w.edit(SID).launched_at = at - @divTrunc(HOUR, 2);
    w.done();
    try w.append(SID, try std.fmt.allocPrint(w.al(), "{{\"type\":\"assistant\",\"uuid\":\"c1\",\"timestamp\":\"{s}\",\"cwd\":\"{s}\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"tool_use\",\"id\":\"c1\",\"name\":\"CronCreate\",\"input\":{{}}}}]}}}}", .{ try w.iso(at), w.folder }));
    try w.t.write(try w.transcript(NEW), try std.fmt.allocPrint(w.al(), "{s}\n", .{try w.reply("n1", at)}));
    return at;
}

test "work scheduled before clear keeps the session running for it stays in the process" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const at = try scheduledThenCleared(&w);
    try reading.pollTails(w.t.c);
    try testing.expectEqual(at, (try w.record(SID)).?.scheduledAt().?);
    w.l.save();
    try testing.expectEqual(at, (try w.saved()).array.items[0].get("scheduledAt").?.int);
    try w.agents(w.first.pid, NEW);
    try w.refresh();
    try testing.expect((try asleep.conversationState(w.l, w.al(), NEW)).?.scheduled_at == null);
    try w.hibernate();
    try testing.expect(!w.first.signalled());
    try testing.expect((try w.hibernatedOf(NEW)) == null);
}

test "work scheduled before a clear that gasho-daemon did not see keeps the session running too" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const at = try scheduledThenCleared(&w);
    w.l.save();
    try w.f.live_terminals.put(w.f.a(), "t1", w.first.pid);
    try w.agents(w.first.pid, NEW);
    try w.reload();
    try testing.expectEqual(at, (try w.record(NEW)).?.scheduledAt().?);
    try w.hibernate();
    try testing.expect(!w.first.signalled());
    try testing.expect((try w.hibernatedOf(NEW)) == null);
}

test "what was scheduled is forgotten when the session comes back for its process has ended" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const at = util.nowMs() - 4 * HOUR;
    {
        const m = w.edit(SID);
        defer w.done();
        try m.setScheduledAt(m_alloc(w.l), at);
        m.hibernated = .{ .at = util.nowMs() };
    }
    try w.agents(null, SID);
    _ = try w.wake(SID);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expect((try w.record(SID)).?.scheduledAt() == null);
    // The old transcript still says so, about a process that is gone.
    asleep.remember(w.l, SID, null, at);
    try testing.expect((try w.record(SID)).?.scheduledAt() == null);
}

test "a session whose permission mode cannot be told or gone back to keeps running" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    for ([_][]const u8{ BYPASS, "  ? for shortcuts" }) |footer| {
        w.f.footer = footer;
        try w.hibernate();
        try testing.expect(!w.first.signalled());
        try testing.expect((try w.hibernatedOf(SID)) == null);
    }
    // Shown again, it is.
    w.f.footer = "  ⏸ manual mode on · ? for shortcuts";
    try w.hibernate();
    try testing.expectEqualStrings("manual", (try w.hibernatedOf(SID)).?.permission_mode.?);
}

/// A session has come back with the inputs kept for it, and gasho-daemon stops before typing them.
fn backButNotTyped(w: *World, texts: []const []const u8) !*Proc {
    try w.hibernate();
    try w.agents(null, SID);
    for (texts, 0..) |text, i| {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .id = try std.fmt.allocPrint(w.al(), "r{d}", .{i}), .text = text });
    }
    w.l.save();
    // This gasho-daemon types nothing from here on.
    {
        w.l.lock();
        defer w.l.unlock();
        try w.l.settle_until.put(w.l.gpa, SID, util.nowMs() + HOUR);
    }
    _ = try w.wake(SID);
    try testing.expectEqual(texts.len, w.pending(SID));
    const p = w.f.procs.items[w.f.procs.items.len - 1];
    try w.f.live_terminals.put(w.f.a(), w.f.started.items[0].name, p.pid);
    return p;
}

/// Typing the next kept input begins now: it is marked so (typingAt).
fn typingBegins(w: *World) !void {
    w.l.lock();
    defer w.l.unlock();
    var item = (try w.l.managed.next(w.al(), SID, false)).?;
    item.typing_at = util.nowMs();
    try w.l.managed.unshift(SID, item);
}

test "an input being typed at a restart is compared from when typing began" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try backButNotTyped(&w, &.{ "続けて", "続けて" });
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.next(w.al(), SID, false);
        _ = w.l.managed.typed(SID);
    }
    try w.append(SID, try w.said("続けて", util.nowMs()));
    try sleep(5);
    try typingBegins(&w);
    w.l.save();
    try w.reload();
    try w.poll();
    try w.untilEntered("続けて");
}

test "an input being typed at a restart is compared whole" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try backButNotTyped(&w, &.{"はい"});
    try typingBegins(&w);
    w.l.save();
    try sleep(5);
    try w.append(SID, try w.said("はい、この方針で進めてください", util.nowMs()));
    try w.reload();
    try w.poll();
    try w.untilEntered("はい");
}

test "a terminal slow to answer at a restart does not start a second claude code" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const p = try backButNotTyped(&w, &.{"預けた発言"});
    w.f.live_terminals.clearRetainingCapacity();
    try w.restart();
    try w.l.loadManaged();
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expectEqual(1, w.pending(SID));
    try asleep.wakeInterrupted(w.l);
    try w.refresh();
    try w.poll();
    try w.untilEntered("預けた発言");
    try testing.expectEqual(1, w.f.startedCount());
    try testing.expect(!p.signalled());
    try testing.expect(managed.isAlive(p.pid));
}

test "a pid that another process has taken at a restart counts as ended" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try backButNotTyped(&w, &.{"預けた発言"});
    w.f.live_terminals.clearRetainingCapacity();
    try w.agents(null, SID);
    try w.restart();
    try w.l.loadManaged();
    try testing.expect((try w.hibernatedOf(SID)) != null);
    try testing.expectEqual(1, w.pending(SID));
}

test "the terminal a session comes back in is saved before it starts" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.hibernate();
    try w.agents(null, SID);
    w.f.read_at_start = try w.t.path("managed.json", .{});
    _ = try w.wake(SID);
    const saved = try json.parse(w.al(), w.f.read);
    try testing.expectEqualStrings(w.f.started.items[0].name, str(saved.array.items[0].get("hibernated").?, "resumingIn"));
    try testing.expect((try w.hibernatedOf(SID)) == null);
}

/// Saved as being ended, with `text` waiting for it.
fn beingEnded(w: *World, text: ?[]const u8) !void {
    w.edit(SID).hibernated = .{ .at = util.nowMs() };
    w.done();
    if (text) |t| {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .id = "r1", .text = t });
    }
    w.l.save();
}

test "a restart while a session is being ended one that goes on running is not hibernated and nothing starts a second" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try beingEnded(&w, "止まらなかった発言");
    try w.f.live_terminals.put(w.f.a(), "t1", w.first.pid);
    try w.restart();
    try w.l.loadManaged();
    try asleep.wakeInterrupted(w.l);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try w.refresh();
    try w.poll();
    try w.untilEntered("止まらなかった発言");
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expect(!w.first.signalled());
}

test "a restart while a session is being ended with its terminal slow to answer it goes on and nothing starts a second" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try beingEnded(&w, "遅い端末への発言");
    try w.restart();
    try w.l.loadManaged();
    try asleep.wakeInterrupted(w.l);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try w.refresh();
    try w.poll();
    try w.untilEntered("遅い端末への発言");
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expect(!w.first.signalled());
    try testing.expect((try w.shown()).get("hibernation") == null);
}

/// Ends the Claude Code after a moment, once it has been looked at.
fn endLater(pid: i64) void {
    io.sleep(.fromMilliseconds(500), .awake) catch {};
    managed.signal(pid, .TERM);
}

test "a restart while a session is being ended with its terminal slow to answer one that ends in time stays hibernated" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try beingEnded(&w, null);
    try w.restart();
    w.l.end_wait_ms = 5000;
    const ends = try std.Thread.spawn(.{}, endLater, .{w.first.pid});
    defer ends.join();
    try w.l.loadManaged();
    try testing.expect(w.first.ended.load(.seq_cst) or !managed.isAlive(w.first.pid));
    try testing.expect((try w.hibernatedOf(SID)) != null);
    try testing.expectEqual(1, w.f.killed.items.len);
    try testing.expectEqualStrings("t1", w.f.killed.items[0]);
    try testing.expectEqual(0, w.f.startedCount());
}

test "a claude code not listed at the restart is still found before a second is started" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try beingEnded(&w, null);
    try w.agents(null, SID);
    try w.restart();
    try w.l.loadManaged();
    try testing.expect((try w.hibernatedOf(SID)) != null);
    try w.agents(w.first.pid, SID);
    try testing.expect((try w.input_(SID, "あとから届いた発言")).ok);
    try w.waking(SID);
    try w.untilEntered("あとから届いた発言");
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expect(!w.first.signalled());
}

test "a restart keeps the tokens counted per day and when each fork was made" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const today = @import("token_days.zig").tokenDayOf(util.nowMs());
    try w.t.write(try w.t.path("token-days.json", .{}), try std.fmt.allocPrint(w.al(), "{{\"removed-session\":{{\"{s}\":1234}}}}", .{today}));
    try w.t.write(try w.t.path("token-forks.json", .{}), try std.fmt.allocPrint(w.al(), "{{\"removed-fork\":{d}}}", .{util.nowMs() - HOUR}));
    const forked_at = util.nowMs() - 2 * HOUR;
    {
        const m = w.edit(SID);
        defer w.done();
        try m.rest.put(m_alloc(w.l), "forkedAt", .{ .int = forked_at });
    }
    w.l.save();
    try w.restart();
    const days = &w.t.c.reading.token_days;
    try days.load(io);
    try w.l.loadManaged();
    const all = try days.all(w.al(), util.nowMs());
    try testing.expectEqual(1, all.len);
    try testing.expectEqualStrings(&today, all[0][0]);
    try testing.expectEqual(1234, all[0][1]);
    try testing.expect(days.forkedAt("removed-fork") != null);
    try testing.expectEqual(forked_at, days.forkedAt(SID).?);
}

test "a restart while a session is being ended one that has ended stays hibernated and its terminal is closed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try beingEnded(&w, null);
    try w.f.live_terminals.put(w.f.a(), "t1", w.first.pid);
    managed.signal(w.first.pid, .TERM);
    while (!w.first.ended.load(.seq_cst)) try sleep(20);
    try w.agents(null, SID);
    try w.restart();
    try w.l.loadManaged();
    try testing.expectEqual(1, w.f.killed.items.len);
    try testing.expectEqualStrings("t1", w.f.killed.items[0]);
    try testing.expect((try w.hibernatedOf(SID)) != null);
    try testing.expectEqual(0, w.f.startedCount());
}

test "a restart while a session is coming back takes its terminal over and keeps what waits for it" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.first.kill();
    while (!w.first.ended.load(.seq_cst)) try sleep(20);
    const resumed = try w.f.spawn();
    try w.agents(resumed.pid, SID);
    try w.f.live_terminals.put(w.f.a(), "t2", resumed.pid);
    w.edit(SID).hibernated = .{ .at = util.nowMs(), .resuming_in = "t2" };
    w.done();
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .id = "r1", .text = "再開を待つ発言" });
    }
    w.l.save();
    try w.restart();
    try w.l.loadManaged();
    // Listed before it is gone on with: it is Gasho's own, not a conversation opened outside.
    try w.refresh();
    try testing.expect(w.l.has(SID));
    try testing.expectEqual(1, w.pending(SID));
    try asleep.wakeInterrupted(w.l);
    try w.waking(SID);
    try w.untilEntered("再開を待つ発言");
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expectEqual(0, w.f.killed.items.len);
    const m = (try w.record(SID)).?;
    try testing.expectEqualStrings("t2", m.terminal);
    try testing.expectEqual(resumed.pid, m.pid);
    try testing.expect(m.hibernated == null);
}

test "a session that something is typing into is not hibernated" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.flushing.add(w.l.gpa, "t1");
    }
    try w.hibernate();
    try testing.expect(!w.first.signalled());
    try testing.expect((try w.hibernatedOf(SID)) == null);
    w.l.lock();
    defer w.l.unlock();
    _ = w.l.flushing.remove(w.l.gpa, "t1");
}

const STARTING = "起動している途中";

fn inUse(w: *World) !?[]const u8 {
    const s = repo_side.of(w.t.c);
    return s.in_use(s.ctx, w.al(), w.folder, 0);
}

/// Whether the folder was told to have a session starting in it while `running` said so: told so once, it is told so
/// all the while.
fn toldAsStarting(w: *World, running: anytype) !bool {
    var told = false;
    while (running.check()) {
        const why = try inUse(w);
        if (!running.check()) break;
        const starting = why != null and std.mem.indexOf(u8, why.?, STARTING) != null;
        try testing.expect(starting or !told);
        told = told or starting;
        try sleep(1);
    }
    return told;
}

fn forkTask(w: *World) void {
    _ = asleep.fork(w.l, std.heap.page_allocator, SID, null, null, null) catch {};
}

test "the folder of a fork is told to have a session starting until it is listed or given up" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try testing.expect((try inUse(&w)) == null);
    // Listed under the source's id only: the copy waits for its own.
    var forking = try io.concurrent(forkTask, .{&w});
    while (w.f.startedCount() != 1) try sleep(20);
    const why = (try inUse(&w)).?;
    try expectContains(why, STARTING);
    forking.cancel(io);
    const after = try inUse(&w);
    try testing.expect(after == null or std.mem.indexOf(u8, after.?, STARTING) == null);
    w.f.fail_start = true;
    try testing.expect(!(try asleep.fork(w.l, w.al(), SID, null, null, null)).ok);
    const last = try inUse(&w);
    try testing.expect(last == null or std.mem.indexOf(u8, last.?, STARTING) == null);
}

const Opening = struct {
    w: *World,
    done: std.atomic.Value(bool) = .init(false),
    ok: bool = false,

    fn run(o: *Opening) void {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const r = asleep.@"resume"(o.w.l, arena.allocator(), OLD, null) catch null;
        o.ok = if (r) |x| x.ok else false;
        o.done.store(true, .seq_cst);
    }

    pub fn check(o: *Opening) bool {
        return !o.done.load(.seq_cst);
    }
};

test "the folder of a conversation opened again is told to have a session starting" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.conversation(OLD, try w.userLine("前の作業"));
    w.f.listed_as = OLD;
    var o: Opening = .{ .w = &w };
    var opening = try io.concurrent(Opening.run, .{&o});
    defer opening.cancel(io);
    try testing.expect(try toldAsStarting(&w, &o));
    opening.await(io);
    try testing.expect(o.ok);
    const after = try inUse(&w);
    try testing.expect(after == null or std.mem.indexOf(u8, after.?, STARTING) == null);
}

/// The arena of the record of SID.
fn m_alloc(l: *launched.Launched) Allocator {
    return l.managed.sessions.get(SID).?.arena.allocator();
}

fn hibernateTask(w: *World) void {
    asleep.hibernateIdle(w.l) catch {};
}

fn sendTask(w: *World, ok: *bool) void {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const r = input.input(w.l, arena.allocator(), "r1", SID, "保存できなかったときの発言", .{}, &.{}) catch return;
    ok.* = r.ok;
}

test "a session whose hibernation cannot be saved goes on running and takes what is sent to it" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // The save waits until it is let go, and fails then: managed.json cannot be replaced.
    const file = try w.t.path("managed.json", .{});
    w.l.save_lock.lockUncancelable(io);
    var held = true;
    defer if (held) w.l.save_lock.unlock(io);
    Io.Dir.cwd().deleteFile(io, file) catch {};
    try Io.Dir.cwd().createDirPath(io, file);
    var going = try io.concurrent(hibernateTask, .{&w});
    defer going.cancel(io);
    while (true) {
        w.l.lock();
        const begun = w.l.asleep.hibernating.contains(SID);
        w.l.unlock();
        if (begun) break;
        try sleep(20);
    }
    // Sent while the save is under way: it must not start a second Claude Code.
    var ok = false;
    var sending = try io.concurrent(sendTask, .{ &w, &ok });
    defer sending.cancel(io);
    while (w.pending(SID) != 1) try sleep(20);
    held = false;
    w.l.save_lock.unlock(io);
    sending.await(io);
    try testing.expect(ok);
    going.await(io);
    try w.waking(SID);
    try Io.Dir.cwd().deleteDir(io, file);

    try testing.expect(!w.first.signalled());
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expectEqual(0, w.f.startedCount());
    try w.refresh();
    try testing.expect((try w.shown()).get("hibernation") == null);
    try w.poll();
    try w.untilEntered("保存できなかったときの発言");
}

// ---- the accounts (system/accounts.zig) ------------------------------------------------------------------------------

const ACCOUNT = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// The accounts of the daemon of `w`, in its folder: "home" and ACCOUNT, which is saved.
fn withAccounts(w: *World) !*accounts.Accounts {
    try fs.makeDirs(io, try w.t.path("accounts/claude/" ++ ACCOUNT, .{}), 0o700);
    try w.t.write(try w.t.path("accounts.json", .{}), "{\"claude\":{\"default\":\"home\",\"accounts\":[\"" ++ ACCOUNT ++ "\"]}}");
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

/// The fake `claude` answering `auth status` too: logged in, unless the account's folder holds a file `logged-out`.
fn switching(w: *World) !void {
    try util.writeProgram(io, w.claude, try std.fmt.allocPrint(w.al(),
        \\#!/bin/sh
        \\if [ "$1" = auth ]; then
        \\  if [ -e "$CLAUDE_CONFIG_DIR/logged-out" ]; then echo '{{"loggedIn":false}}'; exit 1; fi
        \\  echo '{{"loggedIn":true}}'; exit 0
        \\fi
        \\cat '{s}'
        \\
    , .{w.f.agents_file}));
}

fn startEnv(w: *World, n: usize, key: []const u8) ?[]const u8 {
    w.f.lock();
    defer w.f.unlock();
    for (w.f.started.items[n].env) |e| if (std.mem.eql(u8, e[0], key)) return e[1];
    return null;
}

fn configDir(w: *World, n: usize) ?[]const u8 {
    return startEnv(w, n, "CLAUDE_CONFIG_DIR");
}

fn accountDir(w: *World) ![]const u8 {
    return w.t.path("accounts/claude/" ++ ACCOUNT, .{});
}

fn accountOf(w: *World, id: []const u8) !?[]const u8 {
    return (try w.record(id)).?.account;
}

fn setAccount(w: *World, account: []const u8) void {
    const m = w.edit(SID);
    defer w.done();
    m.account = account;
}

/// An API connection saved on the daemon (with a key made up for the tests): its id.
fn apiAccount(w: *World, x: *accounts.Accounts) ![]const u8 {
    var why: Why = .{};
    const conn = try accounts.ApiConn.checked(w.al(), "Local", "https://api.example.com", "qwen", null, &why);
    return x.addApi(w.al(), conn, "sk-gasho-test-not-real", &why);
}

/// Hibernated, its Claude Code gone from the list.
fn asleepNow(w: *World) !void {
    try w.hibernate();
    try w.agents(null, SID);
    try w.refresh();
}

fn wakeUp(w: *World) !void {
    const r = try asleep.wakeAsked(w.l, w.al(), SID);
    try testing.expect(r.ok);
    try w.waking(SID);
}

fn forkOf(w: *World, listed_as: []const u8, name: ?[]const u8, account: ?[]const u8) !void {
    w.f.listed_as = listed_as;
    const r = try asleep.fork(w.l, w.al(), SID, name, null, account);
    if (!r.ok) {
        std.debug.print("fork: {s}\n", .{r.@"error" orelse ""});
        return error.TestForkFailed;
    }
}

const OTHER_FORK = "44444444-2222-3333-4444-777777777777";

test "a hibernated session wakes with the account it was started with though the default changed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const x = try withAccounts(&w);
    setAccount(&w, "home");
    try asleepNow(&w);
    var why: Why = .{};
    _ = try x.setDefault(w.al(), .claude, ACCOUNT, &why);
    try wakeUp(&w);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expect(configDir(&w, 0) == null);
    try testing.expectEqualStrings("home", (try accountOf(&w, SID)).?);
}

test "a fork runs with its sources account unless another is picked" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    setAccount(&w, ACCOUNT);
    try forkOf(&w, FORK, null, null);
    try testing.expectEqualStrings(try accountDir(&w), configDir(&w, 0).?);
    try testing.expectEqualStrings(ACCOUNT, (try accountOf(&w, FORK)).?);

    try forkOf(&w, OTHER_FORK, "ほかで", "home");
    try testing.expect(configDir(&w, 1) == null);
    try testing.expectEqualStrings("home", (try accountOf(&w, OTHER_FORK)).?);
}

test "a hibernated session of an api connection wakes and forks with it" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const x = try withAccounts(&w);
    const api = try apiAccount(&w, x);
    setAccount(&w, api);
    try asleepNow(&w);
    // What runs for it keeps to its API.
    try testing.expectEqualStrings(api, try accounts_area.claudeAccountOf(w.t.d, w.al(), SID));
    try testing.expect(try accounts_area.runsOnApi(w.t.d, w.al(), SID));

    try wakeUp(&w);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expectEqualStrings("https://api.example.com", startEnv(&w, 0, "ANTHROPIC_BASE_URL").?);
    try testing.expectEqualStrings(api, (try accountOf(&w, SID)).?);

    // A fork runs with it too.
    try forkOf(&w, FORK, null, null);
    try testing.expectEqualStrings("https://api.example.com", startEnv(&w, 1, "ANTHROPIC_BASE_URL").?);
    try testing.expectEqualStrings(api, (try accountOf(&w, FORK)).?);
}

test "a conversation of an api connection is opened again with it after its session was removed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const x = try withAccounts(&w);
    const api = try apiAccount(&w, x);
    try w.conversation(OLD, try w.userLine("前の作業"));
    w.f.listed_as = OLD;
    var r = try asleep.@"resume"(w.l, w.al(), OLD, api);
    try testing.expect(r.ok);
    try w.agents(null, SID);
    try testing.expect((try launch.remove(w.l, w.al(), OLD)).ok);
    try w.refresh();
    try testing.expect((try w.record(OLD)) == null);

    // Opened again without an account asked for: with it, never with the default in its place.
    r = try asleep.@"resume"(w.l, w.al(), OLD, null);
    try testing.expect(r.ok);
    try testing.expectEqualStrings("https://api.example.com", startEnv(&w, 1, "ANTHROPIC_BASE_URL").?);

    // Once it ran with another account, that is its last; and one no longer saved is none.
    try x.noteConversations(&.{.{ .session_id = OLD, .account = "home" }});
    try testing.expect((try x.apiOfConversation(w.al(), OLD)) == null);
    try x.noteConversations(&.{.{ .session_id = OLD, .account = api }});
    try testing.expectEqualStrings(api, (try x.apiOfConversation(w.al(), OLD)).?);
    var why: Why = .{};
    try x.removeApi(w.al(), api, &why);
    try testing.expect((try x.apiOfConversation(w.al(), OLD)) == null);
}

// ---- going on with another account (session.switchAccount, 4rtofl/Gasho.Daemon#301) ----

test "an idle session goes on with another account as the same conversation and keeps it once hibernated and forked" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    try switching(&w);
    const r = try asleep.switchAccount(w.l, w.al(), SID, ACCOUNT);
    try testing.expect(r.ok);
    try testing.expectEqualStrings(SID, r.session_id.?);
    // Its Claude Code ended, and the same conversation came back with the account, as the same session.
    try testing.expect(w.first.signalled());
    try testing.expectEqualStrings("--resume", w.f.args(0)[1]);
    try testing.expectEqualStrings(SID, w.f.args(0)[2]);
    try testing.expect(pair(w.f.args(0), "--permission-mode", "auto"));
    try testing.expectEqualStrings(try accountDir(&w), configDir(&w, 0).?);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expectEqualStrings(ACCOUNT, (try accountOf(&w, SID)).?);
    try testing.expectEqualStrings(ACCOUNT, str((try w.saved()).array.items[0], "account"));

    // Hibernated and woken again, it goes on with it; so does a fork.
    try asleep.hibernate(w.l, SID, "auto");
    try wakeUp(&w);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expectEqualStrings(try accountDir(&w), configDir(&w, 1).?);
    try forkOf(&w, FORK, null, null);
    try testing.expectEqualStrings(try accountDir(&w), configDir(&w, 2).?);
    try testing.expectEqualStrings(ACCOUNT, (try accountOf(&w, FORK)).?);
}

// The staging stage's sessions are the mock's (4rtofl/Gasho.Epic#995): what it draws under the box lets them switch.
test "a mock claude codes session is switched and comes back in the mode it started in" {
    // mock_agents/claude.rs's footers.
    for ([_][2][]const u8{
        .{ "⏸ manual mode on · ? for shortcuts", "manual" },
        .{ "⏵⏵ auto mode on (shift+tab to cycle)", "auto" },
        .{ "⏵⏵ accept edits on (shift+tab to cycle)", "acceptEdits" },
        .{ "⏸ plan mode on (shift+tab to cycle)", "plan" },
    }) |case| {
        var w: World = undefined;
        try w.init();
        defer w.deinit();
        _ = try withAccounts(&w);
        try switching(&w);
        w.f.footer = try std.fmt.allocPrint(w.al(), "  {s}", .{case[0]});
        const r = try asleep.switchAccount(w.l, w.al(), SID, ACCOUNT);
        try testing.expect(r.ok);
        try testing.expect(pair(w.f.args(0), "--permission-mode", case[1]));
        try testing.expectEqualStrings(ACCOUNT, (try accountOf(&w, SID)).?);
    }
}

test "a switch is refused while a turn runs or an input waits and the session runs on as it was" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    try switching(&w);
    const status = struct {
        fn set(world: *World, s: protocol.SessionStatus) void {
            world.t.c.mutex.lockUncancelable(io);
            defer world.t.c.mutex.unlock(io);
            world.t.c.tracked.get(SID).?.info.status = s;
        }
    };
    status.set(&w, .busy);
    var r = try asleep.switchAccount(w.l, w.al(), SID, ACCOUNT);
    try testing.expectEqualStrings(@import("hibernate.zig").SWITCH_IN_TURN, r.@"error".?);
    status.set(&w, .idle);
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .text = "待っている" });
    }
    r = try asleep.switchAccount(w.l, w.al(), SID, ACCOUNT);
    try testing.expectEqualStrings(@import("hibernate.zig").SWITCH_INPUT_WAITS, r.@"error".?);
    try testing.expect(!w.first.signalled());
    try testing.expectEqual(0, w.f.startedCount());
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expect((try accountOf(&w, SID)) == null);
}

test "a session that cannot come back with the account comes back with its own and says why" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    try switching(&w);
    w.f.fail_once = true;
    const r = try asleep.switchAccount(w.l, w.al(), SID, ACCOUNT);
    const said = r.@"error" orelse "";
    try testing.expect(std.mem.startsWith(u8, said, asleep.NOT_SWITCHED));
    try expectContains(said, "端末を用意できませんでした");
    // Back with "home", which it ran with.
    try testing.expect(configDir(&w, 0) == null);
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expect((try accountOf(&w, SID)) == null);
    try testing.expect((try w.saved()).array.items[0].get("account") == null);
}

test "a switch is told always and answered only for gashos sessions" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    // With no Beta feature to enable (4rtofl/Gasho.Daemon#343).
    try switching(&w);
    w.t.d.emitCapabilities();
    const sent = try w.t.sentOf(&.{"capabilities"});
    try testing.expectEqual(true, sent[sent.len - 1].get("canSwitchAccount").?.bool);
    const r = try asleep.switchAccount(w.l, w.al(), OLD, ACCOUNT);
    try testing.expectEqualStrings(asleep.NOT_GASHOS, r.@"error".?);
    try testing.expect(!w.first.signalled());
}

/// The autoMemoryDirectory the `n`th Claude Code started was given, if any.
fn memoryDirOf(w: *World, n: usize) !?[]const u8 {
    const args = w.f.args(n);
    for (args, 0..) |x, i| if (std.mem.eql(u8, x, "--settings")) {
        const settings = try json.parse(w.al(), args[i + 1]);
        return util.strOf(settings.get("autoMemoryDirectory"));
    };
    return error.TestNoSettings;
}

// 4rtofl/Gasho.Epic#1744
test "a session of another account is told the same memory folder when it wakes and when it is forked" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    const name = try w.al().dupe(u8, w.folder);
    for (name) |*c| if (!std.ascii.isAlphanumeric(c.*)) {
        c.* = '-';
    };
    const want = try w.t.path("claude/projects/{s}/memory", .{name});
    setAccount(&w, ACCOUNT);
    try asleepNow(&w);
    try wakeUp(&w);
    try testing.expect(has(w.f.args(0), "--resume"));
    try testing.expectEqualStrings(want, (try memoryDirOf(&w, 0)).?);

    try forkOf(&w, FORK, null, null);
    try testing.expectEqualStrings(want, (try memoryDirOf(&w, 1)).?);
    // One of "home" is told none.
    try forkOf(&w, OTHER_FORK, "ほかで", "home");
    try testing.expect((try memoryDirOf(&w, 2)) == null);
}

const Going = struct {
    w: *World,
    done: std.atomic.Value(bool) = .init(false),
    ok: bool = false,

    fn run(o: *Going) void {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const r = asleep.switchAccount(o.w.l, arena.allocator(), SID, ACCOUNT) catch null;
        o.ok = if (r) |x| x.ok else false;
        o.done.store(true, .seq_cst);
    }

    pub fn check(o: *Going) bool {
        return !o.done.load(.seq_cst);
    }
};

test "the folder of a session is told to have one starting while it goes to another account or wakes" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    _ = try withAccounts(&w);
    try switching(&w);
    var o: Going = .{ .w = &w };
    var going = try io.concurrent(Going.run, .{&o});
    defer going.cancel(io);
    try testing.expect(try toldAsStarting(&w, &o));
    going.await(io);
    try testing.expect(o.ok);
    try testing.expect((try inUse(&w)) == null);

    try asleep.hibernate(w.l, SID, "auto");
    try w.agents(null, SID);
    try w.refresh();
    // Hibernated, it does not use its folder.
    try testing.expect((try inUse(&w)) == null);
    try testing.expect((try asleep.wakeAsked(w.l, w.al(), SID)).ok);
    const Waiting = struct {
        w: *World,
        pub fn check(s: @This()) bool {
            return asleep.isWaking(s.w.l, SID);
        }
    };
    try testing.expect(try toldAsStarting(&w, Waiting{ .w = &w }));
    try testing.expect((try w.hibernatedOf(SID)) == null);
    try testing.expect((try inUse(&w)) == null);
}
