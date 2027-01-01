// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The host's own test of main.rs, and terminal-host/tests/: real host processes and hook commands.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const sync = @import("sync.zig");
const unix = @import("unix.zig");
const host = @import("host.zig");
const screen = @import("screen.zig");
const term_mod = @import("term.zig");
const h = @import("testing.zig");

comptime {
    _ = @import("screen.zig");
    _ = @import("hooks.zig");
    _ = @import("host.zig");
}

const testing = std.testing;
const expect = testing.expect;
const expectEqual = testing.expectEqual;
const expectString = testing.expectEqualStrings;

fn parse(a: Allocator, text: []const u8) !Value {
    return json.parse(a, text);
}

fn str(v: ?Value) []const u8 {
    return Value.asString(v) orelse "";
}

fn readLine(a: Allocator, fd: unix.Fd, buf: *std.ArrayList(u8)) !?[]const u8 {
    while (true) {
        if (std.mem.findScalar(u8, buf.items, '\n')) |at| {
            const line = try a.dupe(u8, buf.items[0..at]);
            try buf.replaceRange(a, 0, at + 1, &.{});
            return line;
        }
        var chunk: [4096]u8 = undefined;
        const n = unix.read(fd, &chunk) orelse return error.Timeout;
        if (n == 0) return null;
        try buf.appendSlice(a, chunk[0..n]);
    }
}

test "hello is answered while the screen is held for much output" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const null_fd = std.c.open("/dev/null", .{ .ACCMODE = .RDWR });
    defer unix.close(null_fd);
    // Neither a program nor a terminal: nothing here writes to them.
    const h_ = try host.Host.create(testing.allocator, .{
        .name = "gasho-busy",
        .socket = "/nonexistent/gasho-busy.sock",
        .file = "/bin/sh",
        .args = &.{},
        .cwd = "/",
        .env = &.{},
        .cols = 80,
        .rows = 24,
    }, "/nonexistent/gasho-busy.json", 0, .{ .master = null_fd, .pid = 4242 });
    defer h_.destroy();
    // As readProgram holds it while it draws what the program wrote.
    h_.mutex.lock();
    var pair: [2]std.c.fd_t = undefined;
    try expectEqual(@as(c_int, 0), std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM, 0, &pair));
    const serving = try std.Thread.spawn(.{}, host.Host.serve, .{ h_, pair[0] });
    defer {
        unix.close(pair[1]);
        serving.join();
        h_.mutex.unlock();
    }
    unix.setTimeout(pair[1], .read, h.deadline_ns);
    try expect(unix.writeAll(pair[1], "{\"op\":\"hello\"}\n"));
    var buf: std.ArrayList(u8) = .empty;
    const said = try parse(a, (try readLine(a, pair[1], &buf)).?);
    try expectEqual(true, Value.asBool(said.get("ok")).?);
    try expectEqual(@as(i64, 4242), Value.asInt(said.get("pid")).?);
    try expectEqual(@as(i64, 0), Value.asInt(said.get("viewers")).?);
    try expect(said.get("exited") == null);
}

test "bytes cut inside a character wait for the rest, what is not UTF-8 is replaced" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var carry: std.ArrayList(u8) = .empty;
    defer carry.deinit(testing.allocator);
    try expectString("a", try host.decode(a, testing.allocator, &carry, "a\xe6\x97"));
    try expectString("日", try host.decode(a, testing.allocator, &carry, "\xa5"));
    try expectString("\u{fffd}\u{fffd}x\u{fffd}y", try host.decode(a, testing.allocator, &carry, "\xe0\x80x\xffy\xf0"));
    try expectString("\u{fffd}z", try host.decode(a, testing.allocator, &carry, "z"));
}

// ---- viewer.rs -------------------------------------------------------------------------------------------------

const cols = 50;
const rows = 50;

/// A host running `script` in /bin/sh, killed when the test ends.
const Host = struct {
    arena: std.heap.ArenaAllocator,
    dir: h.Dir,
    socket: []const u8,
    child: std.process.Child,

    fn start(name: []const u8, script: []const u8) !Host {
        return startLoggingTo(name, script, .ignore);
    }

    fn startLoggingTo(name: []const u8, script: []const u8, stdout: std.process.SpawnOptions.StdIo) !Host {
        const io = testing.io;
        var dir = try h.Dir.init();
        errdefer dir.deinit();
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        errdefer arena.deinit();
        const a = arena.allocator();
        const socket = try std.fmt.allocPrint(a, "{s}/{s}.sock", .{ dir.path(), name });
        const config = try std.fmt.allocPrint(a, "{s}/{s}.json", .{ dir.path(), name });
        const text = try json.stringifyAlloc(a, try json.from(a, .{
            .name = name,
            .cwd = @as([]const u8, "/tmp"),
            .file = @as([]const u8, "/bin/sh"),
            .args = .{ @as([]const u8, "-c"), script },
            .env = .{ .PATH = @as([]const u8, "/usr/bin:/bin"), .TERM = @as([]const u8, "xterm-256color"), .LANG = @as([]const u8, "C.UTF-8") },
            .socket = socket,
            .cols = cols,
            .rows = rows,
        }));
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = config, .data = text });
        const child = try std.process.spawn(io, .{ .argv = &.{ h.hostProgram(), config }, .stdin = .ignore, .stdout = stdout });
        var it: Host = .{ .arena = arena, .dir = dir, .socket = socket, .child = child };
        errdefer it.deinit();
        const end = sync.nowNs() + h.deadline_ns;
        while (sync.nowNs() < end) {
            if (it.request("{\"op\":\"hello\"}")) |_| return it else |_| sync.sleepMs(50);
        }
        return error.TimedOut;
    }

    /// One request, and its answer.
    fn request(it: *Host, req: []const u8) !Value {
        const a = it.arena.allocator();
        const c = try unix.connect(it.socket, null);
        defer unix.close(c);
        unix.setTimeout(c, .read, h.deadline_ns);
        _ = unix.writeAll(c, req);
        _ = unix.writeAll(c, "\n");
        var buf: std.ArrayList(u8) = .empty;
        return parse(a, try readLine(a, c, &buf) orelse return error.Closed);
    }

    fn viewers(it: *Host) !i64 {
        return Value.asInt((try it.request("{\"op\":\"hello\"}")).get("viewers")).?;
    }

    /// The screen as gasho-daemon reads it: its lines, with dim and reverse video marked.
    fn screenText(it: *Host) ![]const u8 {
        return str((try it.request("{\"op\":\"screen\"}")).get("ansi"));
    }

    fn untilScreen(it: *Host, needle: []const u8) !void {
        const end = sync.nowNs() + h.deadline_ns;
        while (sync.nowNs() < end) : (sync.sleepMs(50)) {
            if (std.mem.find(u8, try it.screenText(), needle) != null) return;
        }
        return error.TimedOut;
    }

    fn untilLines(it: *Host, n: usize) !void {
        const end = sync.nowNs() + h.deadline_ns;
        while (sync.nowNs() < end) : (sync.sleepMs(50)) {
            if (linesOf(try it.screenText()) == n) return;
        }
        return error.TimedOut;
    }

    fn untilViewers(it: *Host, n: i64) !void {
        const end = sync.nowNs() + h.deadline_ns;
        while (sync.nowNs() < end) : (sync.sleepMs(50)) {
            if (try it.viewers() == n) return;
        }
        return error.TimedOut;
    }

    fn deinit(it: *Host) void {
        const io = testing.io;
        _ = it.request("{\"op\":\"kill\"}") catch {};
        it.child.kill(io);
        it.dir.deinit();
        it.arena.deinit();
    }
};

fn linesOf(text: []const u8) usize {
    return std.mem.count(u8, text, "\n") + 1;
}

/// A connection that attaches to a terminal as `gasho-daemon attach` does: its messages one by one, and all it got out.
const Viewer = struct {
    a: Allocator,
    c: unix.Fd,
    buf: std.ArrayList(u8) = .empty,
    out: std.ArrayList(u8) = .empty,

    fn attach(a: Allocator, socket: []const u8, c_: u16, r: u16) !Viewer {
        const c = try unix.connect(socket, null);
        unix.setTimeout(c, .read, h.deadline_ns);
        var v: Viewer = .{ .a = a, .c = c };
        try v.send(try std.fmt.allocPrint(a, "{{\"op\":\"attach\",\"cols\":{d},\"rows\":{d}}}", .{ c_, r }));
        return v;
    }

    fn send(v: *Viewer, m: []const u8) !void {
        try expect(unix.writeAll(v.c, m));
        try expect(unix.writeAll(v.c, "\n"));
    }

    /// The next message; null when the host closed the connection.
    fn next(v: *Viewer) !?Value {
        const line = try readLine(v.a, v.c, &v.buf) orelse return null;
        const m = try parse(v.a, line);
        if (Value.asString(m.get("out"))) |o| try v.out.appendSlice(v.a, o);
        return m;
    }

    fn untilOut(v: *Viewer, needle: []const u8) !void {
        while (std.mem.find(u8, v.out.items, needle) == null) _ = try v.next() orelse return error.Closed;
    }

    fn close(v: *Viewer) void {
        unix.close(v.c);
    }
};

fn noAnswer(_: ?*anyopaque, _: [*]const u8, _: usize) callconv(.c) void {}

/// The viewer's terminal: `c` by `r`, with 1000 lines above the screen, having drawn `out`.
fn replica(c: u16, r: u16, out: []const u8) term_mod.Term {
    const t = term_mod.Term.init(c, r, 1000, noAnswer, null);
    t.process(out);
    return t;
}

/// Every line of a terminal, those above the screen too, as text.
fn allLines(a: Allocator, t: term_mod.Term) ![]const u8 {
    const info = t.info();
    const cells = try a.alloc(term_mod.Cell, info.cols);
    var out: std.ArrayList(u8) = .empty;
    var y: i32 = -@as(i32, @intCast(info.history));
    while (y < info.rows) : (y += 1) {
        t.line(y, cells);
        const from = out.items.len;
        for (cells) |cell| {
            if (cell.flags & term_mod.flag.wide_char_spacer != 0) continue;
            var b: [4]u8 = undefined;
            const n = try std.unicode.utf8Encode(@intCast(cell.c), &b);
            try out.appendSlice(a, b[0..n]);
        }
        out.items.len = from + std.mem.trimEnd(u8, out.items[from..], " ").len;
        try out.append(a, '\n');
    }
    return out.items;
}

fn hasLine(text: []const u8, want: []const u8) bool {
    var all = std.mem.splitScalar(u8, text, '\n');
    while (all.next()) |l| if (std.mem.eql(u8, l, want)) return true;
    return false;
}

// terminal.test.ts:194
test "a viewer gets the screen as it is and what follows, types into it, and the terminal takes its size while it is there" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var lines: std.ArrayList(u8) = .empty;
    for (0..60) |i| try lines.print(a, "{s}line{d}", .{ if (i == 0) "" else "\\n", i });
    const script = try std.fmt.allocPrint(a, "printf '\\033[2mdim\\033[22m \\033[1;31mred\\033[0m 日本語\\n{s}\\n\\033[?2004h\\033[?1h'; exec cat", .{lines.items});
    var it = try Host.start("gasho-view-0009", script);
    defer it.deinit();
    try it.untilScreen("line59");

    var v = try Viewer.attach(a, it.socket, 60, 20);
    var v_open = true;
    defer if (v_open) v.close();
    try expectEqual(true, Value.asBool((try v.next()).?.get("ok")).?);
    const first = (try v.next()).?;
    // The viewer's terminal draws the same screen, with the lines above it and the modes the program set.
    const r = replica(60, 20, str(first.get("out")));
    defer r.deinit();
    const drawn = try screen.dumpScreen(a, r);
    try expectString(try it.screenText(), drawn);
    // A whole line of its own, not the end of another.
    try expect(hasLine(try allLines(a, r), "dim red 日本語"));
    try expect(r.info().mode & term_mod.mode.bracketed_paste != 0);
    try expect(r.info().mode & term_mod.mode.app_cursor != 0);
    try expectEqual(@as(i64, 1), try it.viewers());
    try expectEqual(@as(usize, 20), linesOf(try it.screenText()));

    try v.send("{\"in\":\"typed\\r\"}");
    try v.untilOut("typed\r\ntyped");
    try v.send("{\"resize\":[70,30]}");
    try it.untilLines(30);
    // When it leaves, the terminal goes back to its own size.
    v.close();
    v_open = false;
    try it.untilViewers(0);
    try expectEqual(@as(usize, rows), linesOf(try it.screenText()));

    var w = try Viewer.attach(a, it.socket, 40, 15);
    defer w.close();
    _ = try w.next();
    _ = try w.next();
    // Ctrl+D: cat reads the end of its input and exits.
    try w.send("{\"in\":\"\\u0004\"}");
    var m = (try w.next()).?;
    while (m.get("out") != null) m = (try w.next()).?;
    try expectString("{\"exit\":{\"code\":0}}", try json.stringifyAlloc(a, m));
    // Then the host closes the connection.
    try expect(try w.next() == null);
}

test "a viewer that asks to redraw gets the screen again marked reset and keeps its place among the viewers" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var it = try Host.start("gasho-view-redraw", "printf 'first\\nsecond\\n'; exec cat");
    defer it.deinit();
    try it.untilScreen("second");

    // The one that opened last sets the size; the one that redraws is the one before it, and does not take its place.
    var slow = try Viewer.attach(a, it.socket, 60, 20);
    defer slow.close();
    _ = try slow.next();
    _ = try slow.next();
    var fast = try Viewer.attach(a, it.socket, 3, 1);
    var fast_open = true;
    defer if (fast_open) fast.close();
    _ = try fast.next();
    _ = try fast.next();
    try it.untilLines(1);

    try slow.send("{\"redraw\":true}");
    var m = (try slow.next()).?;
    while (m.get("reset") == null) m = (try slow.next()).?;
    const r = replica(3, 1, str(m.get("out")));
    defer r.deinit();
    try expectString(try it.screenText(), try screen.dumpScreen(a, r));
    // Only the one that asked gets it, and the size stays the last one's.
    try expectEqual(@as(usize, 1), linesOf(try it.screenText()));
    unix.setTimeout(fast.c, .read, 300 * std.time.ns_per_ms);
    // What the resize made the program redraw may come; a reset does not.
    while (fast.next() catch null) |other| try expect(other.get("reset") == null);
    fast.close();
    fast_open = false;
    try it.untilLines(20);
}

// 4rtofl/Gasho.Epic#1626
test "the program goes on to its end when the log of its host cannot be written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var fds: [2]std.c.fd_t = undefined;
    try expectEqual(@as(c_int, 0), std.c.pipe(&fds));
    unix.close(fds[0]);
    var it = try Host.startLoggingTo("gasho-view-unread", "echo ready; exec cat", .{ .file = .{ .handle = fds[1], .flags = .{ .nonblocking = false } } });
    defer it.deinit();
    unix.close(fds[1]);
    try it.untilScreen("ready");
    var v = try Viewer.attach(a, it.socket, cols, rows);
    defer v.close();
    try v.send("{\"in\":\"typed\\r\"}");
    try v.untilOut("typed\r\ntyped");
    // Ctrl+D ends cat; the host logs its end before it tells the viewers, and goes on to keep the last screen.
    try v.send("{\"in\":\"\\u0004\"}");
    var m = (try v.next()).?;
    while (m.get("exit") == null) m = (try v.next()).?;
    try expectString("{\"exit\":{\"code\":0}}", try json.stringifyAlloc(a, m));
    const hello = try it.request("{\"op\":\"hello\"}");
    try expectString("{\"code\":0}", try json.stringifyAlloc(a, hello.get("exited").?));
}

// `log` writes the whole line, however long the arguments of the program are.
test "the start of a program with long arguments is logged whole" {
    const io = testing.io;
    var dir = try h.Dir.init();
    defer dir.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const log = try std.fmt.allocPrint(a, "{s}/log", .{dir.path()});
    const file = try Io.Dir.cwd().createFile(io, log, .{});
    defer file.close(io);
    const long: [6000]u8 = @splat('x');
    var it = try Host.startLoggingTo("gasho-long", try std.fmt.allocPrint(a, "exec cat # {s}", .{&long}), .{ .file = file });
    defer it.deinit();
    const text = try Io.Dir.cwd().readFileAlloc(io, log, a, .unlimited);
    try expect(std.mem.find(u8, text, try std.fmt.allocPrint(a, "{s} (pid ", .{&long})) != null);
    try expect(std.mem.find(u8, text, ") in /tmp\n") != null);
}

// ---- the hooks -------------------------------------------------------------------------------------------------

const Ran = struct { code: u8, out: []const u8 };

/// Runs the host's program with `args` as Claude Code runs a hook: `input` on stdin, `env` alone.
fn run(a: Allocator, args: []const []const u8, env: []const [2][]const u8, input: []const u8) !Ran {
    const io = testing.io;
    var map: std.process.Environ.Map = .init(a);
    for (env) |e| try map.put(e[0], e[1]);
    var argv: std.ArrayList([]const u8) = .empty;
    try argv.append(a, h.hostProgram());
    try argv.appendSlice(a, args);
    var child = try std.process.spawn(io, .{ .argv = argv.items, .environ_map = &map, .stdin = .pipe, .stdout = .pipe });
    defer child.kill(io);
    try child.stdin.?.writeStreamingAll(io, input);
    child.stdin.?.close(io);
    child.stdin = null;
    const out = unix.readToEnd(a, child.stdout.?.handle) orelse return error.ReadFailed;
    const term = try child.wait(io);
    return .{ .code = switch (term) {
        .exited => |c| c,
        else => 255,
    }, .out = out };
}

/// What Claude Code 2.1.325 passed to the status line after a first reply.
const after_reply =
    \\{"session_id":"00ac671e-4a2a-4519-a349-923e94127b77","cwd":"/home/u/repo","model":{"id":"claude-haiku-5-5","display_name":"Haiku 5.5"},"context_window":{"total_input_tokens":45615,"total_output_tokens":50,"context_window_size":1000000,"current_usage":{"input_tokens":2,"output_tokens":50,"cache_creation_input_tokens":17761,"cache_read_input_tokens":27852},"used_percentage":5,"remaining_percentage":95},"rate_limits":{"seven_day":{"used_percentage":35,"resets_at":1794988800}},"cost":{"total_cost_usd":0.004}}
;

fn relay(a: Allocator, env: []const [2][]const u8) !Ran {
    return relayWith(a, env, after_reply);
}

fn relayWith(a: Allocator, env: []const [2][]const u8, input: []const u8) !Ran {
    var all: std.ArrayList([2][]const u8) = .empty;
    try all.append(a, .{ "PATH", std.mem.span(std.c.getenv("PATH") orelse "/usr/bin:/bin") });
    try all.append(a, .{ "HOME", "/tmp" });
    try all.append(a, .{ "GASHO_STATUSLINE_SEND_MS", "10000" });
    try all.appendSlice(a, env);
    return run(a, &.{"statusline-relay"}, all.items, input);
}

fn headerOf(request: []const u8, name: []const u8) ?[]const u8 {
    var lines = std.mem.splitSequence(u8, request[0..std.mem.find(u8, request, "\r\n\r\n").?], "\r\n");
    while (lines.next()) |l| {
        const colon = std.mem.findScalar(u8, l, ':') orelse continue;
        if (std.ascii.eqlIgnoreCase(l[0..colon], name)) return std.mem.trim(u8, l[colon + 1 ..], " ");
    }
    return null;
}

fn bodyOf(request: []const u8) []const u8 {
    return request[std.mem.find(u8, request, "\r\n\r\n").? + 4 ..];
}

fn same(a: Allocator, expected: []const u8, got: []const u8) !void {
    const x = try parse(a, expected);
    const y = try parse(a, got);
    if (!x.eql(y)) {
        std.debug.print("expected {s}\ngot      {s}\n", .{ expected, got });
        return error.TestExpectedEqual;
    }
}

// statusline.test.ts:146
test "the relay sends the context window and the limits and prints the user's status line" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const socket = try dir.join(a, "hooks.sock");
    const server = try h.Server.start(socket, "200 OK", "");
    defer server.stop();
    // Reads the JSON as a status line command does; must not see the relay's own variables.
    const user =
        \\printf '%s|%s|%s|%s' "$(cat | head -c 13)" "${GASHO_STATUSLINE_SECRET:-none}" "${GASHO_STATUSLINE_SEND_MS:-none}" "${GASHO_HOOK_SOCKET:-none}"; exit 3
    ;
    const got = try relay(a, &.{
        .{ "GASHO_HOOK_SOCKET", socket },
        .{ "GASHO_STATUSLINE_SECRET", "s3cret" },
        .{ "GASHO_STATUSLINE_COMMAND", user },
    });
    try expectEqual(@as(u8, 3), got.code);
    try expectString("{\"session_id\"|none|none|none", got.out);
    try expectEqual(@as(usize, 1), server.count());
    const req = server.request(0);
    try expect(std.mem.startsWith(u8, req, "POST /statusline HTTP/1.1\r\n"));
    try expectString("s3cret", headerOf(req, "x-gasho-secret").?);
    // What the hook server takes (#99).
    try expectString("application/json", headerOf(req, "content-type").?);
    try expect(headerOf(req, "origin") == null);
    const reply = try parse(a, after_reply);
    var want = json.empty_object;
    for ([_][]const u8{ "session_id", "context_window", "rate_limits" }) |k| try json.put(a, &want, k, reply.get(k).?);
    try same(a, try json.stringifyAlloc(a, want), bodyOf(req));

    // No status line of the user's: nothing is printed, and the update is still sent.
    const alone = try relay(a, &.{.{ "GASHO_HOOK_SOCKET", socket }});
    try expectEqual(@as(u8, 0), alone.code);
    try expectString("", alone.out);
    try expectEqual(@as(usize, 2), server.count());
}

// statusline.test.ts:184
test "the relay prints the user's status line when gasho-daemon is away and takes input that is not JSON" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    // A socket that is not there.
    const env: []const [2][]const u8 = &.{
        .{ "GASHO_HOOK_SOCKET", try dir.join(a, "hooks.sock") },
        .{ "GASHO_STATUSLINE_COMMAND", "printf away" },
    };
    for ([_][]const u8{ after_reply, "not json" }) |input| {
        const got = try relayWith(a, env, input);
        try expectEqual(@as(u8, 0), got.code);
        try expectString("away", got.out);
    }
}

/// A TCP listener on 127.0.0.1 that must not be asked anything.
const Port = struct {
    fd: std.c.fd_t,
    port: u16,

    fn init() !Port {
        const fd = std.c.socket(std.c.AF.INET, std.c.SOCK.STREAM | std.c.SOCK.NONBLOCK, 0);
        var at: std.c.sockaddr.in = .{ .port = 0, .addr = std.mem.nativeToBig(u32, 0x7f000001) };
        var len: std.c.socklen_t = @sizeOf(std.c.sockaddr.in);
        if (std.c.bind(fd, @ptrCast(&at), len) != 0) return error.Failed;
        if (std.c.listen(fd, 8) != 0) return error.Failed;
        if (std.c.getsockname(fd, @ptrCast(&at), &len) != 0) return error.Failed;
        return .{ .fd = fd, .port = std.mem.bigToNative(u16, at.port) };
    }

    fn deinit(p: Port) void {
        unix.close(p.fd);
    }

    fn untouched(p: Port) !void {
        sync.sleepMs(100);
        try expect(std.c.accept(p.fd, null, null) < 0);
    }
};

// 4rtofl/Gasho.Epic#1425
test "without the socket the relay sends nothing to a port" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const port = try Port.init();
    defer port.deinit();
    // What an older gasho-daemon gave its sessions, beside a socket that is not there and without one.
    const url: [2][]const u8 = .{ "GASHO_STATUSLINE_URL", try std.fmt.allocPrint(a, "http://127.0.0.1:{d}/statusline", .{port.port}) };
    for ([_][]const [2][]const u8{ &.{ url, .{ "GASHO_HOOK_SOCKET", try dir.join(a, "hooks.sock") } }, &.{url} }) |env| {
        const got = try relay(a, env);
        try expectEqual(@as(u8, 0), got.code);
        try expectString("", got.out);
    }
    try port.untouched();
}

// ---- prompt_hook.rs ---------------------------------------------------------------------------------------------

const secret: []const [2][]const u8 = &.{.{ "GASHO_STATUSLINE_SECRET", "s3cret" }};

/// What the hook prints of `payload`, run with `to`; it always ends well.
fn hook(a: Allocator, which: []const u8, to: []const u8, payload: []const u8) ![]const u8 {
    const got = try run(a, &.{ which, to }, secret, payload);
    try expectEqual(@as(u8, 0), got.code);
    return got.out;
}

const message_payload = "{\"session_id\":\"s1\",\"hook_event_name\":\"UserPromptSubmit\",\"prompt\":\"直して\"}";

fn told(a: Allocator, what: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "{{\"hookSpecificOutput\":{{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":{s}}}}}", .{what});
}

/// What the hook prints of `payload` when the server answers `status` with `body`.
fn answered(a: Allocator, dir: *h.Dir, which: []const u8, payload: []const u8, status: []const u8, body: []const u8) ![]const u8 {
    const socket = try dir.join(a, "hooks.sock");
    const server = try h.Server.start(socket, status, body);
    defer server.stop();
    return hook(a, which, socket, payload);
}

test "a message goes to /prompt with the secret and what is told with it is printed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const socket = try dir.join(a, "hooks.sock");
    const server = try h.Server.start(socket, "200 OK", try told(a, "\"短く\""));
    defer server.stop();
    try same(a, try told(a, "\"短く\""), try hook(a, "prompt-hook", socket, message_payload));
    try expectEqual(@as(usize, 1), server.count());
    const req = server.request(0);
    try expect(std.mem.startsWith(u8, req, "POST /prompt HTTP/1.1\r\n"));
    try expect(std.mem.find(u8, req, "X-Gasho-Secret: s3cret\r\n") != null);
    try same(a, message_payload, bodyOf(req));
}

test "nothing but what is told with a message is printed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const more = "{\"decision\":\"block\",\"hookSpecificOutput\":{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":\"短く\",\"sessionTitle\":\"x\"}}";
    try same(a, try told(a, "\"短く\""), try answered(a, &dir, "prompt-hook", message_payload, "200 OK", more));
    for ([_][]const u8{
        try told(a, "1"),
        "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"additionalContext\":\"x\"}}",
        "{\"decision\":\"block\",\"reason\":\"x\"}",
        "\"text\"",
        "",
        "not json",
    }) |other| try expectString("", try answered(a, &dir, "prompt-hook", message_payload, "200 OK", other));
    try expectString("", try answered(a, &dir, "prompt-hook", message_payload, "403 Forbidden", try told(a, "\"短く\"")));
}

test "without an answer nothing is printed before Claude Code's own limit" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const to = try dir.join(a, "hooks.sock");
    try expectString("", try hook(a, "prompt-hook", to, message_payload));
    // It takes connections (the system does) and answers none.
    const silent = try unix.listen(to);
    defer unix.close(silent);
    const start = sync.nowNs();
    try expectString("", try hook(a, "prompt-hook", to, message_payload));
    try expect(sync.nowNs() - start < 10 * std.time.ns_per_s);
}

// ---- question_hook.rs -------------------------------------------------------------------------------------------

const questions =
    \\[{"question":"どちらにしますか？","header":"形","options":[{"label":"A"},{"label":"B"}],"multiSelect":false},{"question":"いつ？","header":"時","options":[{"label":"今日"},{"label":"明日"}],"multiSelect":false}]
;

const question_payload = "{\"session_id\":\"s1\",\"hook_event_name\":\"PermissionRequest\",\"tool_name\":\"AskUserQuestion\",\"tool_input\":{\"questions\":" ++ questions ++ "}}";

fn decided(a: Allocator, decision: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "{{\"hookSpecificOutput\":{{\"hookEventName\":\"PermissionRequest\",\"decision\":{s}}}}}", .{decision});
}

const good_input = "{\"questions\":" ++ questions ++ ",\"answers\":{\"どちらにしますか？\":\"B\",\"いつ？\":\"来週\"}}";

fn allowed(a: Allocator, input: []const u8) ![]const u8 {
    return decided(a, try std.fmt.allocPrint(a, "{{\"behavior\":\"allow\",\"updatedInput\":{s}}}", .{input}));
}

test "the question goes to the socket with the secret and its answer or the refusal is printed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const good = try allowed(a, good_input);
    {
        const socket = try dir.join(a, "hooks.sock");
        const server = try h.Server.start(socket, "200 OK", good);
        defer server.stop();
        try same(a, good, try hook(a, "question-hook", socket, question_payload));
        try expectEqual(@as(usize, 1), server.count());
        const req = server.request(0);
        try expect(std.mem.startsWith(u8, req, "POST /hooks HTTP/1.1\r\n"));
        try expect(std.mem.find(u8, req, "X-Gasho-Secret: s3cret\r\n") != null);
        try same(a, question_payload, bodyOf(req));
    }
    const refused = try decided(a, "{\"behavior\":\"deny\",\"message\":\"The user denied this in Gasho.\",\"interrupt\":true}");
    try same(a, refused, try answered(a, &dir, "question-hook", question_payload, "200 OK", refused));
    // Answered elsewhere, and refused by the hook server: nothing.
    try expectString("", try answered(a, &dir, "question-hook", question_payload, "200 OK", ""));
    try expectString("", try answered(a, &dir, "question-hook", question_payload, "401 Unauthorized", good));
}

test "only the answer to the question sent is printed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const good = try allowed(a, good_input);

    // What comes besides the answer is left out.
    const more = try std.fmt.allocPrint(a, "{{\"systemMessage\":\"x\",\"hookSpecificOutput\":{{\"hookEventName\":\"PermissionRequest\",\"additionalContext\":\"x\",\"decision\":{{\"behavior\":\"allow\",\"updatedInput\":{s},\"updatedPermissions\":[{{\"type\":\"setMode\",\"mode\":\"default\",\"destination\":\"session\"}}],\"message\":\"x\"}}}}}}", .{good_input});
    try same(a, good, try answered(a, &dir, "question-hook", question_payload, "200 OK", more));

    // An input other than the question's with its answers: nothing.
    const answers = ",\"answers\":{\"どちらにしますか？\":\"B\",\"いつ？\":\"来週\"}}";
    for ([_][]const u8{
        "{\"questions\":[{\"question\":\"別の質問\"}]" ++ answers,
        "{\"questions\":" ++ questions ++ ",\"more\":1" ++ answers,
        "{\"questions\":" ++ questions ++ ",\"answers\":{\"別の質問\":\"A\"}}",
        "{\"questions\":" ++ questions ++ ",\"answers\":{}}",
        "{\"questions\":" ++ questions ++ ",\"answers\":{\"いつ？\":[\"今日\"]}}",
        "{\"questions\":" ++ questions ++ "}",
    }) |input| try expectString("", try answered(a, &dir, "question-hook", question_payload, "200 OK", try allowed(a, input)));

    // No answer to a question: nothing.
    for ([_][]const u8{
        try decided(a, "{\"behavior\":\"allow\"}"),
        try decided(a, "{\"behavior\":\"other\"}"),
        "{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"allow\"}}",
        "{\"decision\":\"approve\"}",
        "\"text\"",
        "not json",
    }) |other| try expectString("", try answered(a, &dir, "question-hook", question_payload, "200 OK", other));
}

test "without the socket nothing is printed and nothing is sent to a port" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try h.Dir.init();
    defer dir.deinit();
    const port = try Port.init();
    defer port.deinit();
    const url = try std.fmt.allocPrint(a, "http://127.0.0.1:{d}/hooks", .{port.port});
    try expectString("", try hook(a, "question-hook", try dir.join(a, "hooks.sock"), question_payload));
    // The URL that the hook of an older version was given.
    try expectString("", try hook(a, "question-hook", url, question_payload));
    try port.untouched();
}
