// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// shells/tests.rs: real shells in real hosts, as a browser's terminals open them through the Gasho server: what the
// daemon sends is recorded.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const h = @import("../terminal_host/testing.zig");
const sync = @import("../terminal_host/sync.zig");
const unix = @import("../terminal_host/unix.zig");
const terminal = @import("terminal.zig");
const shells_mod = @import("shells.zig");
const Shells = shells_mod.Shells;
const EnvVar = terminal.EnvVar;

const testing = std.testing;
const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectString = testing.expectEqualStrings;
const io = testing.io;

/// What the Gasho server was told.
const Sent = union(enum) {
    opened: struct { terminal: []const u8, err: ?[]const u8 },
    output: struct { terminal: []const u8, data: []const u8, reset: bool },
    exit: struct { terminal: []const u8, code: ?i64, err: ?[]const u8 },
};

const Record = struct {
    mutex: sync.Mutex = .{},
    arena: std.heap.ArenaAllocator,
    list: std.ArrayList(Sent) = .empty,
    pending: std.atomic.Value(usize) = .init(0),

    fn send(ctx: *anyopaque, m: protocol.DaemonToHub) void {
        const r: *Record = @ptrCast(@alignCast(ctx));
        r.mutex.lock();
        defer r.mutex.unlock();
        const a = r.arena.allocator();
        const d = struct {
            fn up(arena: Allocator, s: ?[]const u8) ?[]const u8 {
                return arena.dupe(u8, s orelse return null) catch unreachable;
            }
        }.up;
        const item: Sent = switch (m) {
            .@"terminal.opened" => |x| .{ .opened = .{ .terminal = d(a, x.terminal).?, .err = d(a, x.@"error") } },
            .@"terminal.output" => |x| .{ .output = .{ .terminal = d(a, x.terminal).?, .data = d(a, x.data).?, .reset = x.reset == true } },
            .@"terminal.exit" => |x| .{ .exit = .{ .terminal = d(a, x.terminal).?, .code = x.code, .err = d(a, x.@"error") } },
            else => unreachable,
        };
        r.list.append(a, item) catch unreachable;
    }

    fn pendingBytes(ctx: *anyopaque) usize {
        const r: *Record = @ptrCast(@alignCast(ctx));
        return r.pending.load(.seq_cst);
    }
};

/// What the shells run with: a plain sh, and no profile to read (HOME is an empty folder).
fn envOf(a: Allocator, home: []const u8) ![]const EnvVar {
    const list = try a.alloc(EnvVar, 6);
    list[0] = .{ "TERM", "xterm-256color" };
    list[1] = .{ "LANG", "C.UTF-8" };
    list[2] = .{ "PATH", "/usr/bin:/bin" };
    list[3] = .{ "SHELL", "/bin/sh" };
    list[4] = .{ "HOME", home };
    list[5] = .{ "PS1", "$ " };
    return list;
}

const Opened = union(enum) { none, ok, refused: []const u8 };
const Exit = struct { code: ?i64, err: ?[]const u8 };

const Fixture = struct {
    record: *Record,
    shells: *Shells,
    dir: []const u8,

    fn init(a: Allocator, host: []const u8, dir: []const u8, home: []const u8) !Fixture {
        return with(host, dir, try envOf(a, home), false);
    }

    fn with(host: []const u8, dir: []const u8, env: []const EnvVar, scopes: bool) !Fixture {
        const record = try testing.allocator.create(Record);
        record.* = .{ .arena = .init(testing.allocator) };
        errdefer {
            record.arena.deinit();
            testing.allocator.destroy(record);
        }
        const shells = try Shells.create(testing.allocator, io, dir, env, host, scopes, .{ .context = record, .call = Record.send }, .{ .context = record, .call = Record.pendingBytes });
        return .{ .record = record, .shells = shells, .dir = dir };
    }

    /// Every host left is ended (the fixture goes before its folder does).
    fn deinit(f: *Fixture) void {
        h.killHosts(f.dir);
        f.shells.destroy();
        f.record.arena.deinit();
        testing.allocator.destroy(f.record);
    }

    fn open(f: *Fixture, id: []const u8, cwd: ?[]const u8, cols: i64, rows: i64) !void {
        const o = try f.shells.begin(id);
        try f.shells.openBegun(o, cwd, cols, rows);
    }

    fn count(f: *Fixture) usize {
        f.record.mutex.lock();
        defer f.record.mutex.unlock();
        return f.record.list.items.len;
    }

    /// What `id` got out, from its last `reset` on.
    fn screenOf(f: *Fixture, a: Allocator, id: []const u8) ![]const u8 {
        f.record.mutex.lock();
        defer f.record.mutex.unlock();
        var out: std.ArrayList(u8) = .empty;
        for (f.record.list.items) |m| switch (m) {
            .output => |x| if (std.mem.eql(u8, x.terminal, id)) {
                if (x.reset) out.clearRetainingCapacity();
                try out.appendSlice(a, x.data);
            },
            else => {},
        };
        return out.items;
    }

    fn resetsOf(f: *Fixture, id: []const u8) usize {
        f.record.mutex.lock();
        defer f.record.mutex.unlock();
        var n: usize = 0;
        for (f.record.list.items) |m| switch (m) {
            .output => |x| if (x.reset and std.mem.eql(u8, x.terminal, id)) {
                n += 1;
            },
            else => {},
        };
        return n;
    }

    fn opened(f: *Fixture, id: []const u8) Opened {
        f.record.mutex.lock();
        defer f.record.mutex.unlock();
        for (f.record.list.items) |m| switch (m) {
            .opened => |x| if (std.mem.eql(u8, x.terminal, id)) return if (x.err) |e| .{ .refused = e } else .ok,
            else => {},
        };
        return .none;
    }

    fn exitOf(f: *Fixture, id: []const u8) ?Exit {
        f.record.mutex.lock();
        defer f.record.mutex.unlock();
        for (f.record.list.items) |m| switch (m) {
            .exit => |x| if (std.mem.eql(u8, x.terminal, id)) return .{ .code = x.code, .err = x.err },
            else => {},
        };
        return null;
    }

    fn sockets(f: *Fixture) usize {
        var d = Io.Dir.cwd().openDir(io, f.dir, .{ .iterate = true }) catch return 0;
        defer d.close(io);
        var it = d.iterate();
        var n: usize = 0;
        while (it.next(io) catch null) |e| {
            if (std.mem.endsWith(u8, e.name, ".sock")) n += 1;
        }
        return n;
    }

    fn endAll(f: *Fixture) !void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        for (try f.shells.terminals.live(a)) |x| try f.shells.terminals.killTerminal(a, x.name);
    }

    /// Opens `id` on the shell of `work`, and tells the shell's PID.
    fn openShell(f: *Fixture, a: Allocator, id: []const u8, work: []const u8) !i64 {
        try f.open(id, work, 80, 24);
        try expectEqual(Opened.ok, f.opened(id));
        try until(struct {
            fn reset(x: *Fixture, t: []const u8) !bool {
                return x.resetsOf(t) == 1;
            }
        }.reset, .{ f, id });
        var fail: terminal.Fail = .{};
        return (try f.shells.terminals.hello(a, try shells_mod.shellName(a, work), &fail)).pid;
    }
};

fn until(comptime f: anytype, args: anytype) !void {
    const end = sync.nowNs() + 10 * std.time.ns_per_s;
    while (sync.nowNs() < end) : (sync.sleepMs(30)) {
        if (try @call(.auto, f, args)) return;
    }
    return error.TimedOut;
}

fn screenHas(f: *Fixture, a: Allocator, id: []const u8, needle: []const u8) !bool {
    return std.mem.find(u8, try f.screenOf(a, id), needle) != null;
}
fn resetsAre(f: *Fixture, id: []const u8, n: usize) !bool {
    return f.resetsOf(id) == n;
}
fn exited(f: *Fixture, id: []const u8) !bool {
    return f.exitOf(id) != null;
}
fn noSockets(f: *Fixture) !bool {
    return f.sockets() == 0;
}
fn hostEnded(pid: i64) !bool {
    return h.ended(pid);
}

/// A folder, and another for the state.
const Env = struct {
    arena: std.heap.ArenaAllocator,
    state: h.Dir,
    work: h.Dir,
    shells_dir: []const u8,

    fn init() !*Env {
        const e = try testing.allocator.create(Env);
        e.arena = .init(testing.allocator);
        e.state = try h.Dir.init();
        e.work = try h.Dir.init();
        e.shells_dir = try e.state.join(e.arena.allocator(), "shells");
        return e;
    }

    fn deinit(e: *Env) void {
        e.state.deinit();
        e.work.deinit();
        e.arena.deinit();
        testing.allocator.destroy(e);
    }
};

test "a terminal opens a login shell in the folder with only the terminal's environment and takes keys" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    try f.open("t1", e.work.path(), 80, 24);
    try expectEqual(Opened.ok, f.opened("t1"));
    // The first output is the screen as it is.
    try until(resetsAre, .{ &f, "t1", 1 });

    try f.shells.input("t1", "pwd; env | sort; echo done-$((40+2))\r");
    try until(screenHas, .{ &f, a, "t1", "done-42" });
    const screen = try f.screenOf(a, "t1");
    try expect(std.mem.find(u8, screen, e.work.path()) != null);
    // Nothing of gasho-daemon's own environment: this test's process has CARGO_TARGET_DIR (and HOME), as the daemon's
    // has its settings; the shell gets only what it is given, and what its profile adds.
    try expect(std.mem.find(u8, screen, "GASHO_") == null);
    try expect(std.mem.find(u8, screen, "CARGO_") == null);
    try expect(std.mem.find(u8, screen, "SHELL=/bin/sh") != null);

    // Ctrl+C stops what runs (within the wait of 10 s, not after the 30 s of sleep).
    try f.shells.input("t1", "sleep 30\r");
    sync.sleepMs(300);
    try f.shells.input("t1", "\x03");
    sync.sleepMs(300);
    try f.shells.input("t1", "echo after-$((1+1))\r");
    try until(screenHas, .{ &f, a, "t1", "after-2" });

    // `exit` ends it, with its code.
    try f.shells.input("t1", "exit 3\r");
    try until(exited, .{ &f, "t1" });
    try expectEqual(@as(?i64, 3), f.exitOf("t1").?.code);
    try expect(f.exitOf("t1").?.err == null);
    try f.endAll();
}

test "two terminals of one folder share its shell, end ends both, and a daemon started again finds it" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    try f.open("a", e.work.path(), 80, 24);
    try f.open("b", e.work.path(), 80, 24);
    try expectEqual(Opened.ok, f.opened("a"));
    try expectEqual(Opened.ok, f.opened("b"));
    try expectEqual(@as(usize, 1), f.sockets());
    try f.shells.input("a", "PS1='$ '\r");
    sync.sleepMs(300);
    try f.shells.input("a", "echo from-$((2*21))\r");
    try until(screenHas, .{ &f, a, "a", "from-42" });
    try until(screenHas, .{ &f, a, "b", "from-42" });

    // Closing one leaves the shell to the other.
    f.shells.close("b");
    sync.sleepMs(200);
    try expect(f.exitOf("b") == null);

    // Another daemon (started again) on the same folder finds the same shell, with what it showed.
    var g = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer g.deinit();
    try g.open("c", e.work.path(), 80, 24);
    try until(screenHas, .{ &g, a, "c", "from-42" });
    try expectEqual(@as(usize, 1), g.sockets());

    // Ending it ends every terminal on it, without a code.
    try f.shells.end("a");
    try until(exited, .{ &f, "a" });
    try until(exited, .{ &g, "c" });
    try expect(f.exitOf("a").?.code == null and f.exitOf("a").?.err == null);
    try expect(g.exitOf("c").?.code == null and g.exitOf("c").?.err == null);
    try until(noSockets, .{&f});
}

test "a redraw sends the screen again, and output waits while the Gasho server has too much to write" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    try f.open("t", e.work.path(), 80, 24);
    try until(resetsAre, .{ &f, "t", 1 });
    try f.shells.input("t", "echo one-$((0+1))\r");
    try until(screenHas, .{ &f, a, "t", "one-1" });

    f.shells.redraw("t");
    try until(resetsAre, .{ &f, "t", 2 });
    try expect(try screenHas(&f, a, "t", "one-1"));

    // Too much waits: nothing is sent, until it has gone; then the screen comes again.
    f.record.pending.store(shells_mod.pending_limit + 1, .seq_cst);
    try f.shells.input("t", "echo two-$((1+1))\r");
    sync.sleepMs(300);
    try expect(!try screenHas(&f, a, "t", "two-2"));
    f.record.pending.store(0, .seq_cst);
    try until(resetsAre, .{ &f, "t", 3 });
    try expect(try screenHas(&f, a, "t", "two-2"));
    try f.endAll();
}

test "a terminal of no session, and one shell too many, are refused" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    try f.open("none", null, 80, 24);
    try expectString(shells_mod.no_session, f.opened("none").refused);

    var folders: [shells_mod.max_shells + 1]h.Dir = undefined;
    for (&folders) |*d| d.* = try h.Dir.init();
    defer for (&folders) |*d| d.deinit();
    for (folders[0..shells_mod.max_shells], 0..) |*d, i| {
        const id = try std.fmt.allocPrint(a, "t{d}", .{i});
        try f.open(id, d.path(), 80, 24);
        try expectEqual(Opened.ok, f.opened(id));
    }
    try f.open("over", folders[shells_mod.max_shells].path(), 80, 24);
    try expectString(shells_mod.too_many, f.opened("over").refused);
    // One that is open already is not one more.
    try f.open("again", folders[0].path(), 80, 24);
    try expectEqual(Opened.ok, f.opened("again"));
    try expectEqual(@as(usize, shells_mod.max_shells), f.sockets());
    try f.endAll();
}

/// How long the Gasho server waits for the answer to terminal.open.
const server_wait_ns = 15 * std.time.ns_per_s;

fn openInThread(f: *Fixture, id: []const u8, cwd: []const u8, cols: i64, rows: i64) void {
    f.open(id, cwd, cols, rows) catch unreachable;
}

// 4rtofl/Gasho.Epic#1366: the host of a shell that runs is stopped, so that connections to it are taken (the system
// does) and not answered, as those to one that is too busy.
fn slowShellIsKept(f: *Fixture, a: Allocator, work: []const u8) !void {
    const shell = try f.openShell(a, "before", work);
    try f.shells.input("before", "echo kept-$((40+2))\r");
    try until(screenHas, .{ f, a, "before", "kept-42" });
    f.shells.close("before");

    const host: std.c.pid_t = @intCast(try h.parentOf(shell));
    _ = std.c.kill(host, .STOP);
    sync.sleepMs(100);
    const asked = sync.nowNs();
    // The panels of three browsers at once: none waits for the others.
    var threads: [3]std.Thread = undefined;
    for (&threads, [_][]const u8{ "slow1", "slow2", "slow3" }) |*t, id| t.* = try std.Thread.spawn(.{}, openInThread, .{ f, id, work, 80, 24 });
    for (threads) |t| t.join();
    const took = sync.nowNs() - asked;
    // Before anything that may fail: a stopped host could not be ended.
    _ = std.c.kill(host, .CONT);
    for ([_][]const u8{ "slow1", "slow2", "slow3" }) |id| try expectString(shells_mod.no_answer, f.opened(id).refused);
    try expect(took < server_wait_ns);
    try expectEqual(@as(usize, 1), f.sockets());

    // It answers again: the same shell, with what it showed.
    try expectEqual(shell, try f.openShell(a, "after", work));
    try until(screenHas, .{ f, a, "after", "kept-42" });
    try f.endAll();
}

test "a shell slow to answer is not started again and is found as it was once it answers" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    try slowShellIsKept(&f, a, e.work.path());
}

/// A systemd-run that runs its command (after "--") as `--scope` does, and refuses a second scope of one name. The
/// names it gave are in `units`, beside it.
const fake_script =
    \\#!/bin/sh
    \\units="$(dirname "$0")/units"
    \\for a; do
    \\  case "$a" in
    \\    --) break;;
    \\    --unit=*)
    \\      if grep -qx "${a#--unit=}" "$units" 2>/dev/null; then
    \\        echo "Failed to start transient scope unit: Unit ${a#--unit=}.scope already exists." >&2
    \\        exit 1
    \\      fi
    \\      echo "${a#--unit=}" >> "$units";;
    \\  esac
    \\done
    \\while [ "$1" != "--" ]; do shift; done
    \\shift
    \\exec "$@"
    \\
;

test "a shell in a scope of its own that is slow to answer is kept too" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    const bin = try e.state.join(a, "bin");
    try Io.Dir.cwd().createDirPath(io, bin);
    try util.writeProgram(io, try std.fmt.allocPrint(a, "{s}/systemd-run", .{bin}), fake_script);
    const env = try a.dupe(EnvVar, try envOf(a, e.work.path()));
    env[2] = .{ "PATH", try std.fmt.allocPrint(a, "{s}:/usr/bin:/bin", .{bin}) };
    var f = try Fixture.with(h.hostProgram(), e.shells_dir, env, true);
    defer f.deinit();
    try slowShellIsKept(&f, a, e.work.path());
    // It did run in a scope.
    const units = try Io.Dir.cwd().readFileAlloc(io, try std.fmt.allocPrint(a, "{s}/units", .{bin}), a, .unlimited);
    try expectString(try std.fmt.allocPrint(a, "{s}\n", .{try shells_mod.shellName(a, e.work.path())}), units);
}

test "a shell whose host died and left its socket is started again" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    const first = try f.openShell(a, "t1", e.work.path());
    const host_pid = try h.parentOf(first);
    _ = std.c.kill(@intCast(host_pid), .KILL);
    try until(hostEnded, .{host_pid});
    try expectEqual(@as(usize, 1), f.sockets());
    try expect(first != try f.openShell(a, "t2", e.work.path()));
    try expectEqual(@as(usize, 1), f.sockets());
    try f.endAll();
}

test "a shell that exited is started again" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    const first = try f.openShell(a, "t1", e.work.path());
    try f.shells.input("t1", "exit\r");
    try until(exited, .{ &f, "t1" });
    try expect(first != try f.openShell(a, "t2", e.work.path()));
    try expectEqual(@as(usize, 1), f.sockets());
    try f.endAll();
}

/// The two ways the Gasho server's side closes the terminal "closing" (terminal.close, and a new connection).
fn closing(f: *Fixture, i: usize) void {
    if (i == 0) f.shells.close("closing") else f.shells.closeAll();
}

fn connsHave(f: *Fixture, id: []const u8) bool {
    f.shells.mutex.lock();
    defer f.shells.mutex.unlock();
    return f.shells.conns.contains(id);
}

// 4rtofl/Gasho.Daemon#445: the page is read again, or the connection lost, before the terminal has opened.
test "a terminal closed while it opens gets nothing, and its shell runs on" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
    defer f.deinit();
    const shell = try f.openShell(a, "before", e.work.path());
    const host: std.c.pid_t = @intCast(try h.parentOf(shell));
    for (0..2) |i| {
        // The shell's host is slow to answer: the terminal is still being opened when it is closed.
        _ = std.c.kill(host, .STOP);
        const opening = try std.Thread.spawn(.{}, openInThread, .{ &f, "closing", e.work.path(), 100, 30 });
        sync.sleepMs(300);
        closing(&f, i);
        _ = std.c.kill(host, .CONT);
        opening.join();
        try expect(!connsHave(&f, "closing"));

        // The same shell runs on, and what it says goes to the terminal that is open only.
        const after = try std.fmt.allocPrint(a, "after{d}", .{i});
        try expectEqual(shell, try f.openShell(a, after, e.work.path()));
        try f.shells.input(after, try std.fmt.allocPrint(a, "echo said-$((40+{d}))\r", .{i}));
        try until(screenHas, .{ &f, a, after, try std.fmt.allocPrint(a, "said-4{d}", .{i}) });
        try expectEqual(Opened.none, f.opened("closing"));
        try expectString("", try f.screenOf(a, "closing"));
    }
    try f.endAll();
}

/// A stand-in for the host of a shell that runs: it says so, and takes a terminal (`attach`) once `answer` is told for
/// it. How many of the terminals it took have gone is in `gone`.
const SlowHost = struct {
    listener: unix.Fd,
    mutex: sync.Mutex = .{},
    changed: sync.Cond = .{},
    /// The terminals that asked, and whether each may be answered.
    asked: [8]bool = @splat(false),
    count: usize = 0,
    gone: usize = 0,
    live: usize = 0,
    acceptor: std.Thread = undefined,

    fn accept(s: *SlowHost) void {
        while (unix.accept(s.listener)) |c| {
            s.mutex.lock();
            s.live += 1;
            s.mutex.unlock();
            sync.spawn(serve, .{ s, c }) catch unreachable;
        }
    }

    fn serve(s: *SlowHost, c: unix.Fd) void {
        defer {
            unix.close(c);
            s.mutex.lock();
            s.live -= 1;
            s.changed.broadcast();
            s.mutex.unlock();
        }
        var buf: [1024]u8 = undefined;
        const n = unix.read(c, &buf) orelse return;
        if (n == 0) return;
        if (std.mem.find(u8, buf[0..n], "\"hello\"") != null) {
            _ = unix.writeAll(c, "{\"ok\":true,\"name\":\"shell\",\"pid\":1,\"cwd\":\"/\",\"startedAt\":0}\n");
            return;
        }
        s.mutex.lock();
        const i = s.count;
        s.count += 1;
        s.changed.broadcast();
        while (!s.asked[i]) s.changed.wait(&s.mutex);
        s.mutex.unlock();
        _ = unix.writeAll(c, "{\"ok\":true}\n{\"out\":\"the screen\"}\n");
        while ((unix.read(c, &buf) orelse 0) != 0) {}
        s.mutex.lock();
        s.gone += 1;
        s.mutex.unlock();
    }

    /// Waits for the `n`th terminal to ask.
    fn untilAsked(s: *SlowHost, n: usize) void {
        s.mutex.lock();
        defer s.mutex.unlock();
        while (s.count < n) s.changed.wait(&s.mutex);
    }

    fn answer(s: *SlowHost, i: usize) void {
        s.mutex.lock();
        defer s.mutex.unlock();
        s.asked[i] = true;
        s.changed.broadcast();
    }

    fn goneNow(s: *SlowHost) usize {
        s.mutex.lock();
        defer s.mutex.unlock();
        return s.gone;
    }

    fn stop(s: *SlowHost) void {
        _ = std.c.shutdown(s.listener, std.c.SHUT.RDWR);
        s.acceptor.join();
        s.mutex.lock();
        for (&s.asked) |*a| a.* = true;
        s.changed.broadcast();
        while (s.live > 0) s.changed.wait(&s.mutex);
        s.mutex.unlock();
        unix.close(s.listener);
    }
};

fn goneIs(s: *SlowHost, n: usize) !bool {
    return s.goneNow() == n;
}

test "a terminal closed or opened again while its shell takes it is let go of" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    try Io.Dir.cwd().createDirPath(io, e.shells_dir);
    const socket = try std.fmt.allocPrint(a, "{s}/{s}.sock", .{ e.shells_dir, try shells_mod.shellName(a, e.work.path()) });
    var slow: SlowHost = .{ .listener = try unix.listen(socket) };
    slow.acceptor = try std.Thread.spawn(.{}, SlowHost.accept, .{&slow});
    var f = try Fixture.init(a, "/nonexistent", e.shells_dir, e.work.path());
    // The fixture goes first (its threads end with their connections), then the stand-in.
    defer slow.stop();
    defer {
        // Nothing for the fixture to end: this host is of this test.
        h.unlink(socket);
        f.deinit();
    }

    for (0..2) |i| {
        const opening = try std.Thread.spawn(.{}, openInThread, .{ &f, "closing", e.work.path(), 80, 24 });
        slow.untilAsked(i + 1);
        closing(&f, i);
        slow.answer(i);
        opening.join();
        try expect(!connsHave(&f, "closing"));
        try until(goneIs, .{ &slow, i + 1 });
        try expectEqual(@as(usize, 0), f.count());
    }

    // The same id again: only the terminal opened last is answered, and gets the screen.
    const first = try std.Thread.spawn(.{}, openInThread, .{ &f, "again", e.work.path(), 80, 24 });
    slow.untilAsked(3);
    const second = try std.Thread.spawn(.{}, openInThread, .{ &f, "again", e.work.path(), 80, 24 });
    slow.untilAsked(4);
    slow.answer(2);
    first.join();
    try until(goneIs, .{ &slow, 3 });
    try expectEqual(@as(usize, 0), f.count());
    slow.answer(3);
    second.join();
    try until(struct {
        fn shown(x: *Fixture, arena: Allocator) !bool {
            return std.mem.eql(u8, try x.screenOf(arena, "again"), "the screen");
        }
    }.shown, .{ &f, a });
    try expectEqual(Opened.ok, f.opened("again"));
    try expectEqual(@as(usize, 2), f.count());
    try expect(connsHave(&f, "again"));
}

test "hosts that do not answer count among the shells that run" {
    const e = try Env.init();
    defer e.deinit();
    const a = e.arena.allocator();
    try Io.Dir.cwd().createDirPath(io, e.shells_dir);
    // No host to start one more with: it is refused before.
    var f = try Fixture.init(a, "/nonexistent", e.shells_dir, e.work.path());
    // They take connections (the system does), and answer none.
    var slow: [shells_mod.max_shells]unix.Fd = undefined;
    for (&slow, 0..) |*l, i| l.* = try unix.listen(try std.fmt.allocPrint(a, "{s}/gasho-shell-{d}.sock", .{ e.shells_dir, i }));
    defer {
        for (slow) |l| unix.close(l);
        // Closed: nothing answers any more, and killing them is not tried.
        f.shells.destroy();
        f.record.arena.deinit();
        testing.allocator.destroy(f.record);
    }
    const asked = sync.nowNs();
    try f.open("over", e.work.path(), 80, 24);
    try expectString(shells_mod.too_many, f.opened("over").refused);
    try expect(sync.nowNs() - asked < server_wait_ns);
    try expectEqual(@as(usize, shells_mod.max_shells), f.sockets());
}

test "a test that fails part-way leaves neither the hosts nor their shells running" {
    var started: [2][2]i64 = .{ .{ 0, 0 }, .{ 0, 0 } };
    const failing = struct {
        fn run(out: *[2][2]i64) !void {
            const e = try Env.init();
            defer e.deinit();
            const a = e.arena.allocator();
            var two = try h.Dir.init();
            defer two.deinit();
            var f = try Fixture.init(a, h.hostProgram(), e.shells_dir, e.work.path());
            defer f.deinit();
            try f.open("a", e.work.path(), 80, 24);
            try f.open("b", two.path(), 80, 24);
            try expectEqual(Opened.ok, f.opened("a"));
            try expectEqual(Opened.ok, f.opened("b"));
            try expectEqual(@as(usize, 2), f.sockets());
            for (try f.shells.terminals.live(a), out) |x, *o| o.* = .{ x.hello.pid, try h.parentOf(x.hello.pid) };
            return error.TheTestFails;
        }
    }.run;
    try testing.expectError(error.TheTestFails, failing(&started));
    const end = sync.nowNs() + 5 * std.time.ns_per_s;
    for (started) |s| {
        try expect(s[1] > 1);
        while (!(h.ended(s[0]) and h.ended(s[1]))) {
            try expect(sync.nowNs() < end);
            sync.sleepMs(50);
        }
    }
}

const Parts = struct {
    mutex: sync.Mutex = .{},
    list: std.ArrayList(struct { data: []u8, reset: ?bool }) = .empty,

    fn send(ctx: *anyopaque, m: protocol.DaemonToHub) void {
        const p: *Parts = @ptrCast(@alignCast(ctx));
        const x = m.@"terminal.output";
        p.list.append(testing.allocator, .{ .data = testing.allocator.dupe(u8, x.data) catch unreachable, .reset = x.reset }) catch unreachable;
    }
};

test "output goes in parts of at most 64 KB cut between characters, the first marked reset" {
    var parts: Parts = .{};
    defer {
        for (parts.list.items) |x| testing.allocator.free(x.data);
        parts.list.deinit(testing.allocator);
    }
    var out: shells_mod.Output = .{ .gpa = testing.allocator, .terminal = "t", .send = .{ .context = &parts, .call = Parts.send } };
    defer out.buf.deinit(testing.allocator);
    for (0..shells_mod.output_chunk / 3 + 10) |_| try out.buf.appendSlice(testing.allocator, "あ");
    const whole = try testing.allocator.dupe(u8, out.buf.items);
    defer testing.allocator.free(whole);
    out.flush();
    out.flush();
    try expectEqual(@as(usize, 2), parts.list.items.len);
    var joined: std.ArrayList(u8) = .empty;
    defer joined.deinit(testing.allocator);
    for (parts.list.items, 0..) |x, i| {
        try expect(x.data.len <= shells_mod.output_chunk);
        try expectEqual(@as(?bool, if (i == 0) true else null), x.reset);
        try joined.appendSlice(testing.allocator, x.data);
    }
    try expectString(whole, joined.items);
}

test "the end tells the code or the signal as a shell does, and none when it was ended" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const code = struct {
        fn of(al: Allocator, text: []const u8) !?i64 {
            return shells_mod.exitOf(try json.parse(al, text)).exit.code;
        }
    }.of;
    try expectEqual(@as(?i64, 3), try code(a, "{\"code\":3}"));
    try expectEqual(@as(?i64, 137), try code(a, "{\"code\":0,\"signal\":9}"));
    try expectEqual(@as(?i64, null), try code(a, "{\"code\":-1}"));
    try expectEqual(@as(usize, "gasho-shell-".len + 16), (try shells_mod.shellName(a, "/a/b")).len);
    try expect(!std.mem.eql(u8, try shells_mod.shellName(a, "/a/b"), try shells_mod.shellName(a, "/a/c")));
    try expectEqual(@as(u16, 2), shells_mod.clampSize(1, 0)[0]);
    try expectEqual(@as(u16, 1), shells_mod.clampSize(1, 0)[1]);
    try expectEqual(@as(u16, 500), shells_mod.clampSize(900, 900)[0]);
    try expectEqual(@as(u16, 200), shells_mod.clampSize(900, 900)[1]);
}
