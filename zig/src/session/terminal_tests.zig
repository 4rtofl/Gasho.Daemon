// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// terminal/tests.rs (terminal.test.ts of 4rtofl/Gasho.Legacy 91a86d8): real pseudo-terminals and real host processes,
// with a shell in place of Claude Code. No claude, no zellij, no systemd (a fake systemd-run at most).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const h = @import("../terminal_host/testing.zig");
const sync = @import("../terminal_host/sync.zig");
const unix = @import("../terminal_host/unix.zig");
const env_mod = @import("terminal_env.zig");
const terminal = @import("terminal.zig");
const Terminals = terminal.Terminals;
const EnvVar = terminal.EnvVar;

const testing = std.testing;
const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectString = testing.expectEqualStrings;
const io = testing.io;

/// What a test needs: an arena and a folder; every host left in the folder is ended when it goes.
const Fx = struct {
    arena: std.heap.ArenaAllocator,
    dir: h.Dir,

    fn init() !Fx {
        return .{ .arena = .init(testing.allocator), .dir = try h.Dir.init() };
    }

    fn deinit(f: *Fx) void {
        h.killHosts(f.dir.path());
        f.dir.deinit();
        f.arena.deinit();
    }

    fn a(f: *Fx) Allocator {
        return f.arena.allocator();
    }

    fn terminals(_: *Fx, dir: []const u8, env: []const EnvVar, scopes: bool) !Terminals {
        return Terminals.init(testing.allocator, io, dir, env, h.hostProgram(), scopes);
    }

    fn shell(f: *Fx, name: []const u8, script: []const u8) !terminal.TerminalStart {
        const args = try f.a().alloc([]const u8, 2);
        args[0] = "-c";
        args[1] = script;
        return .{ .name = name, .cwd = "/tmp", .file = "/bin/sh", .args = args, .env = try env_mod.ownCleanEnv(f.a()) };
    }
};

fn start(t: *Terminals, a: Allocator, o: terminal.TerminalStart) !i64 {
    var why: Why = .{};
    return t.startTerminal(a, o, &why) catch |e| {
        std.debug.print("start: {s}\n", .{why.text});
        return e;
    };
}

fn until(comptime f: anytype, args: anytype) !void {
    const end = sync.nowNs() + 5 * std.time.ns_per_s;
    while (sync.nowNs() < end) : (sync.sleepMs(50)) {
        if (try @call(.auto, f, args)) return;
    }
    return error.TimedOut;
}

fn screenStarts(t: *Terminals, a: Allocator, name: []const u8, prefix: []const u8) !bool {
    var why: Why = .{};
    const s = t.screenOf(a, name, &why) catch return false;
    return std.mem.startsWith(u8, s.plain, prefix);
}

fn screenHas(t: *Terminals, a: Allocator, name: []const u8, needle: []const u8) !bool {
    var why: Why = .{};
    const s = t.screenOf(a, name, &why) catch return false;
    return std.mem.find(u8, s.plain, needle) != null;
}

fn gone(pid: i64) !bool {
    return !h.alive(pid);
}

fn countLines(text: []const u8, line: []const u8) usize {
    var it = std.mem.splitScalar(u8, text, '\n');
    var n: usize = 0;
    while (it.next()) |l| {
        if (std.mem.eql(u8, std.mem.trimEnd(u8, l, " "), line)) n += 1;
    }
    return n;
}

fn typedAll(t: *Terminals, a: Allocator, name: []const u8, out: *[]const u8) !bool {
    var why: Why = .{};
    const s = t.screenOf(a, name, &why) catch return false;
    out.* = s.plain;
    return countLines(s.plain, "^[[200~hi^[[201~") == 2;
}

test "a terminal runs its program, shows its screen with dim text told apart and takes keys and pastes" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var t = try f.terminals(f.dir.path(), try env_mod.ownCleanEnv(a), false);
    defer t.deinit();
    // Bracketed paste and the application cursor keys on, a dim word and a wide one, then everything typed comes back
    // through cat -v (the terminal echoes it too) with escape characters shown as ^[.
    const script = "printf '\\033[?2004h\\033[?1h\\033[2mdim\\033[22m ok 日本語\\n'; exec cat -v";
    const pid = try start(&t, a, try f.shell("gasho-sh-0001", script));
    try expect(h.alive(pid));
    try until(screenStarts, .{ &t, a, "gasho-sh-0001", "dim ok 日本語" });
    var why: Why = .{};
    const first = try t.screenOf(a, "gasho-sh-0001", &why);
    var lines = std.mem.splitScalar(u8, first.typed, '\n');
    try expectString(" ok 日本語", std.mem.trimEnd(u8, lines.next().?, " "));
    try expectEqual(@as(usize, 49), std.mem.count(u8, first.plain, "\n"));

    try t.keysTo(a, "gasho-sh-0001", &.{ "a", "b", "Enter", "Up", "Enter" }, &why);
    try t.pasteTo(a, "gasho-sh-0001", "hi\x1b", &why);
    try t.keysTo(a, "gasho-sh-0001", &.{"Enter"}, &why);
    var shown: []const u8 = "";
    try until(typedAll, .{ &t, a, "gasho-sh-0001", &shown });
    try expectEqual(@as(usize, 2), countLines(shown, "ab"));
    try expectEqual(@as(usize, 2), countLines(shown, "^[OA"));
    try testing.expectError(error.Failed, t.keysTo(a, "gasho-sh-0001", &.{ "a", "F13" }, &why));
    try expect(std.mem.find(u8, why.text, "unknown key") != null);

    try t.killTerminal(a, "gasho-sh-0001");
    try until(gone, .{pid});
}

test "a test that fails part-way leaves neither the host nor its program running" {
    var program: i64 = 0;
    var host_pid: i64 = 0;
    const failing = struct {
        fn run(p: *i64, hp: *i64) !void {
            var f = try Fx.init();
            defer f.deinit();
            const a = f.a();
            var t = try f.terminals(f.dir.path(), try env_mod.ownCleanEnv(a), false);
            defer t.deinit();
            p.* = try start(&t, a, try f.shell("gasho-fail-0010", "exec cat"));
            hp.* = try h.parentOf(p.*);
            return error.TheTestFails;
        }
    }.run;
    try testing.expectError(error.TheTestFails, failing(&program, &host_pid));
    try expect(host_pid > 1);
    const end = sync.nowNs() + 5 * std.time.ns_per_s;
    while (!(h.ended(program) and h.ended(host_pid))) {
        try expect(sync.nowNs() < end);
        sync.sleepMs(50);
    }
}

test "a terminal outlives the daemon that started it, a new one finds it, and closing it ends its program" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    const pid = blk: {
        // One daemon starts the terminal and goes, as gasho-daemon does when it is restarted.
        var t = try f.terminals(f.dir.path(), try env_mod.ownCleanEnv(a), false);
        defer t.deinit();
        var o = try f.shell("gasho-left-0002", "echo still here; exec cat");
        o.cwd = "/";
        break :blk try start(&t, a, o);
    };
    try expect(h.alive(pid));
    var t = try f.terminals(f.dir.path(), try env_mod.ownCleanEnv(a), false);
    defer t.deinit();
    const live = try t.live(a);
    try expectEqual(@as(usize, 1), live.len);
    try expectString("gasho-left-0002", live[0].name);
    try expectEqual(pid, live[0].hello.pid);
    try expectString("/", live[0].hello.cwd);
    try expect(live[0].hello.exited == null);
    try until(screenStarts, .{ &t, a, "gasho-left-0002", "still here" });
    try t.killTerminal(a, "gasho-left-0002");
    try until(gone, .{pid});
    const end = sync.nowNs() + 5 * std.time.ns_per_s;
    while ((try t.live(a)).len != 0) {
        try expect(sync.nowNs() < end);
        sync.sleepMs(50);
    }
    var d = try Io.Dir.cwd().openDir(io, f.dir.path(), .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    while (try it.next(io)) |e| try expect(std.mem.endsWith(u8, e.name, ".log"));
}

fn exitedHello(t: *Terminals, a: Allocator, name: []const u8, out: *?Value) !bool {
    var fail: terminal.Fail = .{};
    const hello = t.hello(a, name, &fail) catch return false;
    out.* = hello.exited;
    return hello.exited != null;
}

test "the last screen of a program that exited stays readable and nothing more is typed into it" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var t = try f.terminals(f.dir.path(), try env_mod.ownCleanEnv(a), false);
    defer t.deinit();
    _ = try start(&t, a, try f.shell("gasho-done-0003", "echo did not start"));
    var exited: ?Value = null;
    try until(exitedHello, .{ &t, a, "gasho-done-0003", &exited });
    try expectString("{\"code\":0}", try json.stringifyAlloc(a, exited.?));
    try expect(try screenStarts(&t, a, "gasho-done-0003", "did not start"));
    var why: Why = .{};
    try testing.expectError(error.Failed, t.keysTo(a, "gasho-done-0003", &.{"Enter"}, &why));
    try expect(std.mem.find(u8, why.text, "the program has exited") != null);
    why = .{};
    try testing.expectError(error.Failed, t.pasteTo(a, "gasho-done-0003", "x", &why));
    try expect(std.mem.find(u8, why.text, "the program has exited") != null);
    try t.killTerminal(a, "gasho-done-0003");
}

/// A systemd-run like systemd 254 and later: it writes its arguments to $LOG, then runs its command (after "--") as
/// `--scope` does, with each "$$" made a "$" unless it is given --expand-environment=no. With $OLD set, it is like an
/// older one: it knows no --expand-environment, and expands nothing. With $FAIL set, it fails like one that finds no
/// user manager. With $REFUSE set, it runs the check but refuses to make a terminal's scope.
const fake_script =
    \\#!/bin/sh
    \\echo "systemd-run $*" >> "$LOG"
    \\[ -n "$FAIL" ] && exit 1
    \\given=
    \\for a; do
    \\  [ "$a" = --expand-environment=no ] && given=1
    \\  case "$a" in --unit=*) [ -n "$REFUSE" ] && { echo "Failed to start transient scope unit: Unit ${a#--unit=}.scope already exists." >&2; exit 1; };; esac
    \\done
    \\[ -n "$given" ] && [ -n "$OLD" ] && exit 1
    \\while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
    \\shift
    \\if [ -z "$given" ] && [ -z "$OLD" ]; then
    \\  i=0
    \\  for a; do
    \\    [ $i = 0 ] && set --
    \\    i=$((i + 1))
    \\    set -- "$@" "$(printf '%s' "$a" | sed 's/\$\$/$/g')"
    \\  done
    \\fi
    \\exec "$@"
    \\
;

const Fake = struct { bin: []const u8, log: []const u8 };

fn fakeSystemdRun(f: *Fx) !Fake {
    const a = f.a();
    const bin = try f.dir.join(a, "bin");
    try Io.Dir.cwd().createDirPath(io, bin);
    try util.writeProgram(io, try std.fmt.allocPrint(a, "{s}/systemd-run", .{bin}), fake_script);
    return .{ .bin = bin, .log = try f.dir.join(a, "systemd-run.log") };
}

fn envWith(a: Allocator, fake: Fake, more: []const EnvVar) ![]const EnvVar {
    var list: std.ArrayList(EnvVar) = .empty;
    for (try env_mod.ownCleanEnv(a)) |v| if (!std.mem.eql(u8, v[0], "PATH")) try list.append(a, v);
    try list.append(a, .{ "PATH", try std.fmt.allocPrint(a, "{s}:{s}", .{ fake.bin, util.getenv("PATH") orelse "" }) });
    try list.append(a, .{ "LOG", fake.log });
    try list.appendSlice(a, more);
    return list.items;
}

fn calls(a: Allocator, log: []const u8) ![]const []const u8 {
    const text = Io.Dir.cwd().readFileAlloc(io, log, a, .unlimited) catch "";
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, std.mem.trim(u8, text, " \n"), '\n');
    while (it.next()) |l| try out.append(a, l);
    return out.items;
}

fn entries(dir: []const u8) !usize {
    var d = Io.Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch return 0;
    defer d.close(io);
    var it = d.iterate();
    var n: usize = 0;
    while (try it.next(io)) |_| n += 1;
    return n;
}

test "a terminal that cannot start says why and leaves nothing behind" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    const fake = try fakeSystemdRun(&f);
    const state = try f.dir.join(a, "state");
    var t = try f.terminals(state, try envWith(a, fake, &.{.{ "REFUSE", "1" }}), true);
    defer t.deinit();
    const started = sync.nowNs();
    var why: Why = .{};
    try testing.expectError(error.Failed, t.startTerminal(a, try f.shell("gasho-bad-0004", "exec cat"), &why));
    try expect(std.mem.find(u8, why.text, "did not start (it exited (code 1)):\nFailed to start transient scope unit") != null);
    // It gives up as soon as the host is gone, not after the whole wait.
    try expect(sync.nowNs() - started < 5 * std.time.ns_per_s);
    try expectEqual(@as(usize, 0), try entries(state));
}

// 4rtofl/Gasho.Epic#1366: the clean-up after such a start ended the terminal that ran, once its host answered again.
test "a start refused for the scope of a terminal that runs leaves that terminal its socket, its settings and its log" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    const fake = try fakeSystemdRun(&f);
    const state = try f.dir.join(a, "state");
    var t = try f.terminals(state, try envWith(a, fake, &.{}), true);
    defer t.deinit();
    const pid = try start(&t, a, try f.shell("gasho-two-0011", "exec cat"));
    const files = struct {
        fn read(arena: Allocator, dir: []const u8) ![2][]const u8 {
            var out: [2][]const u8 = undefined;
            for ([_][]const u8{ "json", "log" }, 0..) |ext, i| {
                const file = try std.fmt.allocPrint(arena, "{s}/gasho-two-0011.{s}", .{ dir, ext });
                out[i] = try Io.Dir.cwd().readFileAlloc(io, file, arena, .unlimited);
            }
            return out;
        }
    }.read;
    const before = try files(a, state);

    // Its host does not answer meanwhile (stopped, it reads what it was sent once it goes on).
    const host_pid: std.c.pid_t = @intCast(try h.parentOf(pid));
    _ = std.c.kill(host_pid, .STOP);
    var cont = true;
    defer if (cont) {
        _ = std.c.kill(host_pid, .CONT);
    };
    sync.sleepMs(100);
    var again = try f.terminals(state, try envWith(a, fake, &.{.{ "REFUSE", "1" }}), true);
    defer again.deinit();
    var why: Why = .{};
    try testing.expectError(error.Failed, again.startTerminal(a, try f.shell("gasho-two-0011", "echo another"), &why));
    _ = std.c.kill(host_pid, .CONT);
    cont = false;
    sync.sleepMs(500);
    var fail: terminal.Fail = .{};
    try expectEqual(pid, (try t.hello(a, "gasho-two-0011", &fail)).pid);
    try expect(h.alive(pid));
    const after = try files(a, state);
    try expectString(before[0], after[0]);
    try expectString(before[1], after[1]);
    try t.killTerminal(a, "gasho-two-0011");
}

test "a host that does not answer in time is ended with the start that gave it up" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    const host = try f.dir.join(a, "host");
    const pid_file = try f.dir.join(a, "pid");
    try util.writeProgram(io, host, try std.fmt.allocPrint(a, "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\necho $$ > '{s}'\nexec sleep 60\n", .{pid_file}));
    const dir = try f.dir.join(a, "t");
    var t = try Terminals.init(testing.allocator, io, dir, try env_mod.ownCleanEnv(a), host, false);
    defer t.deinit();
    var why: Why = .{};
    try testing.expectError(error.Failed, t.startTerminal(a, try f.shell("gasho-mute-0012", "exec cat"), &why));
    try expect(std.mem.find(u8, why.text, "did not start") != null);
    const pid = try std.fmt.parseInt(i64, std.mem.trim(u8, try Io.Dir.cwd().readFileAlloc(io, pid_file, a, .unlimited), " \n"), 10);
    try expect(h.ended(pid));
    try expectEqual(@as(usize, 0), try entries(dir));
}

test "where systemd runs for the user a terminal gets a scope of its own, and its paths reach it as they are" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    // systemd 254 and later would make the "$$" in this folder a "$" (and the terminal would find no config).
    const state = try f.dir.join(a, "g$$-x");
    const fake = try fakeSystemdRun(&f);
    const check = "systemd-run --user --scope --quiet --collect --expand-environment=no -- echo $$";
    const check_old = "systemd-run --user --scope --quiet --collect -- echo $$";
    const started = struct {
        fn line(arena: Allocator, name: []const u8, extra: []const u8) ![]const u8 {
            return std.fmt.allocPrint(arena, "systemd-run --user --scope --quiet --collect {s}--unit={s} -- {s}", .{ extra, name, h.hostProgram() });
        }
    }.line;
    var t = try f.terminals(state, try envWith(a, fake, &.{}), true);
    defer t.deinit();
    _ = try start(&t, a, try f.shell("gasho-scoped-0005", "exec cat"));
    _ = try start(&t, a, try f.shell("gasho-scoped-0006", "exec cat"));
    const c = try calls(a, fake.log);
    // Checked once: scopes can be made, and run their command as it is given; each terminal is started in its own.
    try expectEqual(@as(usize, 3), c.len);
    try expectString(check, c[0]);
    for ([_][]const u8{ "gasho-scoped-0005", "gasho-scoped-0006" }, c[1..]) |name, line| {
        try expect(std.mem.startsWith(u8, line, try started(a, name, "--expand-environment=no ")));
        try expect(std.mem.endsWith(u8, line, try std.fmt.allocPrint(a, "{s}/{s}.json", .{ state, name })));
    }
    const live = try t.live(a);
    try expectEqual(@as(usize, 2), live.len);
    try expectString("gasho-scoped-0005", live[0].name);
    try expectString("gasho-scoped-0006", live[1].name);

    // An older systemd (before 254) knows no --expand-environment, and expands nothing: scopes are made without it.
    try Io.Dir.cwd().deleteFile(io, fake.log);
    var old = try f.terminals(state, try envWith(a, fake, &.{.{ "OLD", "1" }}), true);
    defer old.deinit();
    _ = try start(&old, a, try f.shell("gasho-scoped-0007", "exec cat"));
    const o = try calls(a, fake.log);
    try expectEqual(@as(usize, 3), o.len);
    try expectString(check, o[0]);
    try expectString(check_old, o[1]);
    try expect(std.mem.startsWith(u8, o[2], try started(a, "gasho-scoped-0007", "")));

    // Without systemd for the user (macOS, no user manager), a terminal starts without a scope.
    try Io.Dir.cwd().deleteFile(io, fake.log);
    var none = try f.terminals(state, try envWith(a, fake, &.{.{ "FAIL", "1" }}), true);
    defer none.deinit();
    _ = try start(&none, a, try f.shell("gasho-scoped-0008", "exec cat"));
    const n = try calls(a, fake.log);
    try expectEqual(@as(usize, 2), n.len);
    try expectString(check, n[0]);
    try expectString(check_old, n[1]);
    var fail: terminal.Fail = .{};
    _ = try none.hello(a, "gasho-scoped-0008", &fail);
    for (try t.live(a)) |x| try t.killTerminal(a, x.name);
}

/// Answers every connection to `listener` with `answer`, then closes it.
fn serve(listener: unix.Fd, answer: []const u8) void {
    while (unix.accept(listener)) |c| {
        var buf: [256]u8 = undefined;
        _ = unix.read(c, &buf);
        _ = unix.writeAll(c, answer);
        unix.close(c);
    }
}

test "a terminal that refuses a request, answers what is not JSON or hangs up says so" {
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var t = try Terminals.init(testing.allocator, io, f.dir.path(), &.{}, "/nonexistent", false);
    defer t.deinit();
    const answers = [_][2][]const u8{
        .{ "refuses", "{\"ok\":false,\"error\":\"no such key\"}\n" },
        .{ "vague", "{\"ok\":false}\n" },
        .{ "garbage", "nope\n" },
        .{ "hangs", "" },
    };
    var listeners: [answers.len]unix.Fd = undefined;
    var threads: [answers.len]std.Thread = undefined;
    for (answers, &listeners, &threads) |x, *l, *th| {
        l.* = try unix.listen(try t.socketOf(a, x[0]));
        th.* = try std.Thread.spawn(.{}, serve, .{ l.*, x[1] });
    }
    defer for (listeners, threads) |l, th| {
        _ = std.c.shutdown(l, std.c.SHUT.RDWR);
        th.join();
        unix.close(l);
    };
    var why: Why = .{};
    try testing.expectError(error.Failed, t.screenOf(a, "refuses", &why));
    try expectString("no such key", why.text);
    try testing.expectError(error.Failed, t.screenOf(a, "vague", &why));
    try expectString(try std.fmt.allocPrint(a, "{s} refused the request", .{try t.socketOf(a, "vague")}), why.text);
    try testing.expectError(error.Failed, t.screenOf(a, "garbage", &why));
    try expectString(try std.fmt.allocPrint(a, "a bad answer from {s}", .{try t.socketOf(a, "garbage")}), why.text);
    try testing.expectError(error.Failed, t.keysTo(a, "hangs", &.{"Enter"}, &why));
    try expectString(try std.fmt.allocPrint(a, "{s} closed the connection", .{try t.socketOf(a, "hangs")}), why.text);
    // A socket nobody listens on is that of a host that died: it is cleared away.
    unix.close(try unix.listen(try f.dir.join(a, "dead.sock")));
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try f.dir.join(a, "dead.json"), .data = "{}" });
    for (try t.live(a)) |x| try expect(!std.mem.eql(u8, x.name, "dead"));
    try testing.expectError(error.FileNotFound, Io.Dir.cwd().access(io, try f.dir.join(a, "dead.json"), .{}));
}

// 4rtofl/Gasho.Epic#715: a session of an API connection has its key in its environment.
test "a terminal's environment reaches its program through a file only its owner reads, never through the arguments" {
    const key = "sk-gasho-test-key-not-real";
    var f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    const fake = try fakeSystemdRun(&f);
    const state = try f.dir.join(a, "state");
    var t = try f.terminals(state, try envWith(a, fake, &.{}), true);
    defer t.deinit();
    var o = try f.shell("gasho-api-0009", "[ \"${#ANTHROPIC_AUTH_TOKEN}\" = 26 ] && echo key-given; exec cat");
    var env: std.ArrayList(EnvVar) = .empty;
    try env.appendSlice(a, o.env);
    try env.append(a, .{ "ANTHROPIC_AUTH_TOKEN", key });
    o.env = env.items;
    _ = try start(&t, a, o);
    try until(screenHas, .{ &t, a, "gasho-api-0009", "key-given" });
    // Not in systemd-run's arguments (nor the host's, which follow them), nor in the terminal's log.
    for (try calls(a, fake.log)) |c| try expect(std.mem.find(u8, c, key) == null);
    const logged = Io.Dir.cwd().readFileAlloc(io, try std.fmt.allocPrint(a, "{s}/gasho-api-0009.log", .{state}), a, .unlimited) catch "";
    try expect(std.mem.find(u8, logged, key) == null);
    // In the file the host reads, which only its owner can read, in a folder only its owner can enter.
    const config = try std.fmt.allocPrint(a, "{s}/gasho-api-0009.json", .{state});
    try expect(std.mem.find(u8, try Io.Dir.cwd().readFileAlloc(io, config, a, .unlimited), key) != null);
    const mode = struct {
        fn of(path: []const u8) !u32 {
            const st = try Io.Dir.cwd().statFile(io, path, .{});
            return st.permissions.toMode() & 0o777;
        }
    }.of;
    try expectEqual(@as(u32, 0o600), try mode(config));
    try expectEqual(@as(u32, 0o700), try mode(state));
    try t.killTerminal(a, "gasho-api-0009");
}
