// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/tests/hook_socket.rs, hub_url.rs and registration_code.rs: the gasho-daemon `zig build` made,
// run as a process of its own in a home of its own, with servers of the test's own and no agent.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const Dir = @import("../terminal_host/testing.zig").Dir;

const io = testing.io;
const gpa = testing.allocator;

const SID = "11111111-2222-3333-4444-555555555555";

// ---- waiting ---------------------------------------------------------------------------------------------------------

const Until = struct {
    end: Io.Timestamp,
    what: []const u8,

    fn begin(what: []const u8) Until {
        return .{ .end = Io.Clock.awake.now(io).addDuration(.fromSeconds(60)), .what = what };
    }

    fn tick(u: Until) !void {
        if (Io.Clock.awake.now(io).nanoseconds > u.end.nanoseconds) {
            std.debug.print("timed out waiting for {s}\n", .{u.what});
            return error.TimedOut;
        }
        try io.sleep(.fromMilliseconds(50), .awake);
    }
};

fn has(text: []const u8, needle: []const u8) bool {
    return std.mem.find(u8, text, needle) != null;
}

fn expectHas(text: []const u8, needle: []const u8) !void {
    if (!has(text, needle)) {
        std.debug.print("no \"{s}\" in:\n{s}\n", .{ needle, text });
        return error.TestExpectedContains;
    }
}

fn expectHasNot(text: []const u8, needle: []const u8) !void {
    if (has(text, needle)) {
        std.debug.print("\"{s}\" in:\n{s}\n", .{ needle, text });
        return error.TestExpectedNotContains;
    }
}

/// The gasho-daemon built beside the tests, by its real path.
fn daemonProgram(a: Allocator) ![]const u8 {
    const built = try a.dupeSentinel(u8, @import("test_paths").daemon, 0);
    var buf: [std.c.PATH_MAX]u8 = undefined;
    const real = std.c.realpath(built, &buf) orelse return error.NoDaemon;
    return a.dupe(u8, std.mem.sliceTo(real, 0));
}

// ---- processes -------------------------------------------------------------------------------------------------------

fn fileOf(fd: std.c.fd_t) Io.File {
    return .{ .handle = fd, .flags = .{ .nonblocking = false } };
}

/// A pipe whose reading end is closed: what is written to it fails.
fn brokenPipe() !Io.File {
    var fds: [2]std.c.fd_t = undefined;
    if (std.c.pipe(&fds) != 0) return error.NoPipe;
    _ = std.c.fcntl(fds[1], std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    _ = std.c.close(fds[0]);
    return fileOf(fds[1]);
}

const Output = struct { ok: bool, stdout: []const u8, stderr: []const u8 };

const Run = struct {
    argv: []const []const u8,
    env: []const proc.EnvVar,
    stdin: ?[]const u8 = null,
    stdin_file: ?Io.File = null,
    stderr: ?Io.File = null,
};

/// Runs it to its end, what it writes kept in files of `dir`.
fn output(a: Allocator, dir: []const u8, r: Run) !Output {
    const out_name = try std.fmt.allocPrint(a, "{s}/out-of-a-run", .{dir});
    const err_name = try std.fmt.allocPrint(a, "{s}/err-of-a-run", .{dir});
    const out = try Io.Dir.cwd().createFile(io, out_name, .{});
    defer out.close(io);
    const err = try Io.Dir.cwd().createFile(io, err_name, .{});
    defer err.close(io);
    var child = try proc.spawn(a, io, .{
        .argv = r.argv,
        .env = r.env,
        .clear_env = true,
        .stdin = if (r.stdin_file) |f| .{ .file = f } else if (r.stdin != null) .pipe else .ignore,
        .stdout = .{ .file = out },
        .stderr = .{ .file = r.stderr orelse err },
    });
    defer child.deinit(io);
    if (r.stdin) |text| {
        try child.stdin.?.writeStreamingAll(io, text);
        child.closeStdin(io);
    }
    const term = try child.waitTimeout(io, .fromSeconds(120)) orelse return error.TimedOut;
    return .{
        .ok = term == .exited and term.exited == 0,
        .stdout = try fs.readFile(a, io, out_name),
        .stderr = try fs.readFile(a, io, err_name),
    };
}

/// A hook's command that runs, its input written, as Claude Code does.
const Hook = struct {
    child: proc.Child,
    out: []const u8,

    fn start(a: Allocator, dir: []const u8, argv: []const []const u8, env: []const proc.EnvVar, input: []const u8) !Hook {
        const name = try std.fmt.allocPrint(a, "{s}/hook-{s}", .{ dir, try @import("../session/managed.zig").randomHex(a, io, 6) });
        const out = try Io.Dir.cwd().createFile(io, name, .{});
        defer out.close(io);
        var child = try proc.spawn(a, io, .{
            .argv = argv,
            .env = env,
            .clear_env = true,
            .stdin = .pipe,
            .stdout = .{ .file = out },
        });
        errdefer child.deinit(io);
        try child.stdin.?.writeStreamingAll(io, input);
        child.closeStdin(io);
        return .{ .child = child, .out = name };
    }

    /// The end of it: it ended well and printed nothing.
    fn expectSilent(h: *Hook, a: Allocator) !void {
        defer h.child.deinit(io);
        const term = try h.child.waitTimeout(io, .fromSeconds(60)) orelse return error.HookNotEnded;
        try testing.expect(term == .exited and term.exited == 0);
        try testing.expectEqualStrings("", try fs.readFile(a, io, h.out));
    }
};

// ---- TCP -------------------------------------------------------------------------------------------------------------

/// A port of 127.0.0.1 that nothing listens on.
fn freePort() !u16 {
    const address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var server = try address.listen(io, .{});
    defer server.deinit(io);
    return server.socket.address.getPort();
}

fn readable(fd: std.c.fd_t, ms: c_int) bool {
    var p = [_]std.c.pollfd{.{ .fd = fd, .events = std.c.POLL.IN, .revents = 0 }};
    return std.c.poll(&p, 1, ms) > 0;
}

fn connected(port: u16) bool {
    const address: Io.net.IpAddress = .{ .ip4 = .loopback(port) };
    const stream = address.connect(io, .{ .mode = .stream }) catch return false;
    stream.close(io);
    return true;
}

fn unixConnect(path: []const u8) !Io.net.Stream {
    return (try Io.net.UnixAddress.init(path)).connect(io);
}

fn unixAnswers(path: []const u8) bool {
    const stream = unixConnect(path) catch return false;
    stream.close(io);
    return true;
}

/// Posts `body` to `path` of gasho-daemon's port, as the sessions an older version started do.
fn post(a: Allocator, port: u16, path: []const u8, body: []const u8) !Io.net.Stream {
    const address: Io.net.IpAddress = .{ .ip4 = .loopback(port) };
    const stream = try address.connect(io, .{ .mode = .stream });
    const text = try std.fmt.allocPrint(a, "POST {s} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {d}\r\nconnection: close\r\n\r\n{s}", .{ path, body.len, body });
    try fileOf(stream.socket.handle).writeStreamingAll(io, text);
    return stream;
}

/// All that comes until the other end closes, each part waited for 30 s.
fn answerOf(a: Allocator, stream: Io.net.Stream) ![]const u8 {
    defer stream.close(io);
    var out: std.ArrayList(u8) = .empty;
    var buf: [4096]u8 = undefined;
    while (true) {
        if (!readable(stream.socket.handle, 30_000)) return error.NoAnswer;
        const n = std.c.read(stream.socket.handle, &buf, buf.len);
        if (n < 0) return error.ReadFailed;
        if (n == 0) return out.items;
        try out.appendSlice(a, buf[0..@intCast(n)]);
    }
}

/// A listener on 127.0.0.1 (or `host`), each of its connections served by a task. What the tasks keep is in `arena`.
const Server = struct {
    listener: Io.net.Server,
    group: Io.Group = .init,
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    got: std.ArrayList([]const u8) = .empty,
    answer: Answer,
    /// For a Web: the Gasho server it names.
    hub: ?[]const u8 = null,

    const Answer = enum { another_program, web, gasho_server, pairing };

    fn start(host: []const u8, answer: Answer, hub: ?[]const u8) !*Server {
        const s = try gpa.create(Server);
        errdefer gpa.destroy(s);
        const address = try Io.net.IpAddress.parse(host, 0);
        s.* = .{ .listener = try address.listen(io, .{}), .arena = .init(gpa), .answer = answer, .hub = hub };
        errdefer s.listener.deinit(io);
        try s.group.concurrent(io, accept, .{s});
        return s;
    }

    fn stop(s: *Server) void {
        s.group.cancel(io);
        s.listener.deinit(io);
        s.arena.deinit();
        gpa.destroy(s);
    }

    fn port(s: *const Server) u16 {
        return s.listener.socket.address.getPort();
    }

    fn url(s: *const Server, a: Allocator) ![]const u8 {
        return std.fmt.allocPrint(a, "http://127.0.0.1:{d}", .{s.port()});
    }

    fn keep(s: *Server, comptime format: []const u8, args: anytype) void {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        const a = s.arena.allocator();
        const text = std.fmt.allocPrint(a, format, args) catch return;
        s.got.append(a, text) catch {};
    }

    fn count(s: *Server) usize {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        return s.got.items.len;
    }

    fn at(s: *Server, i: usize) []const u8 {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        return s.got.items[i];
    }

    fn clear(s: *Server) void {
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        s.got.clearRetainingCapacity();
    }

    fn accept(s: *Server) Io.Cancelable!void {
        while (true) {
            const stream = s.listener.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            s.group.concurrent(io, serve, .{ s, stream }) catch stream.close(io);
        }
    }

    fn serve(s: *Server, stream: Io.net.Stream) Io.Cancelable!void {
        defer stream.close(io);
        var in_buffer: [16 * 1024]u8 = undefined;
        var out_buffer: [2048]u8 = undefined;
        var in = stream.reader(io, &in_buffer);
        var out = stream.writer(io, &out_buffer);
        const r = &in.interface;
        const w = &out.interface;
        const served = switch (s.answer) {
            .another_program => s.anotherProgram(r, w),
            .web => s.web(r, w),
            .gasho_server => s.gashoServer(r, w),
            .pairing => s.pairing(r, w),
        };
        served catch {
            if (in.err) |e| if (e == error.Canceled) return error.Canceled;
        };
    }

    /// It answers every request with a 200 and a body, and keeps what it was sent.
    fn anotherProgram(s: *Server, r: *Io.Reader, w: *Io.Writer) !void {
        try r.fillMore();
        s.keep("{s}", .{r.buffered()});
        try w.writeAll("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 26\r\nconnection: close\r\n\r\n{\"from\":\"another program\"}");
        try w.flush();
    }

    const Request = struct { first: []const u8, body: []const u8 };

    /// The first line of the next request, and its body.
    fn request(a: Allocator, r: *Io.Reader) !Request {
        const first = try a.dupe(u8, std.mem.trim(u8, try r.takeDelimiterInclusive('\n'), " \r\n"));
        var length: usize = 0;
        while (true) {
            const line = std.mem.trim(u8, try r.takeDelimiterInclusive('\n'), " \r\n");
            if (line.len == 0) break;
            const colon = std.mem.findScalar(u8, line, ':') orelse continue;
            if (std.ascii.eqlIgnoreCase(line[0..colon], "content-length")) {
                length = try std.fmt.parseInt(usize, std.mem.trim(u8, line[colon + 1 ..], " "), 10);
            }
        }
        return .{ .first = first, .body = try r.readAlloc(a, length) };
    }

    fn respond(w: *Io.Writer, status: []const u8, body: []const u8) !void {
        try w.print("HTTP/1.1 {s}\r\ncontent-type: application/json\r\ncontent-length: {d}\r\nconnection: close\r\n\r\n{s}", .{ status, body.len, body });
        try w.flush();
    }

    /// It registers every machine, opens no WebSocket, and names `hub` at /.well-known/gasho-hub (404 when null). As a
    /// proxy, it is whatever host it is asked for.
    fn web(s: *Server, r: *Io.Reader, w: *Io.Writer) !void {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        while (true) {
            const q = try request(a, r);
            s.keep("{s} {s}", .{ q.first, q.body });
            if (std.mem.startsWith(u8, q.first, "CONNECT ")) {
                try w.writeAll("HTTP/1.1 200 OK\r\n\r\n");
                try w.flush();
                continue;
            }
            var parts = std.mem.splitScalar(u8, q.first, ' ');
            _ = parts.next();
            const path = parts.next() orelse "";
            if (std.mem.eql(u8, path, "/")) return respond(w, "200 OK", "");
            if (std.mem.eql(u8, path, "/api/pair")) return respond(w, "200 OK", "{\"deviceId\":\"m1\",\"name\":\"box\",\"token\":\"secret\"}");
            if (std.mem.eql(u8, path, "/.well-known/gasho-hub")) if (s.hub) |hub| {
                return respond(w, "200 OK", try std.fmt.allocPrint(a, "{{\"hub\":\"{s}\"}}", .{hub}));
            };
            return respond(w, "404 Not Found", "{}");
        }
    }

    /// It welcomes every gasho-daemon, and keeps their hellos.
    fn gashoServer(s: *Server, r: *Io.Reader, w: *Io.Writer) !void {
        var http: std.http.Server = .init(r, w);
        var req = try http.receiveHead();
        const upgrade = req.upgradeRequested();
        const key = switch (upgrade) {
            .websocket => |k| k orelse return,
            else => return,
        };
        var socket = try req.respondWebSocket(.{ .key = key });
        try socket.flush();
        const hello = try socket.readSmallMessage();
        if (hello.opcode != .text) return;
        s.keep("{s}", .{hello.data});
        try socket.writeMessage("{\"type\":\"welcome\"}", .text);
        try socket.flush();
        while (true) _ = try r.discardShort(1);
    }

    /// POST /api/pair gets a registration, and anything else (`doctor` asks whether it is there) 200.
    fn pairing(s: *Server, r: *Io.Reader, w: *Io.Writer) !void {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const q = try request(arena.allocator(), r);
        if (std.mem.startsWith(u8, q.first, "POST /api/pair ")) {
            s.keep("{s}", .{q.body});
            return respond(w, "200 OK", "{\"deviceId\":\"m-1\",\"name\":\"box\",\"token\":\"token-1\"}");
        }
        return respond(w, "200 OK", "{}");
    }
};

// ---- the home of a hooks test (hook_socket.rs) -------------------------------------------------------------------------

const Home = struct {
    arena: *std.heap.ArenaAllocator,
    tmp: Dir,
    dir: []const u8,
    port: u16,
    program: []const u8,

    fn init(port: u16) !Home {
        const arena = try gpa.create(std.heap.ArenaAllocator);
        arena.* = .init(gpa);
        const al = arena.allocator();
        var tmp = try Dir.init();
        const h: Home = .{ .arena = arena, .tmp = tmp, .dir = try al.dupe(u8, tmp.path()), .port = port, .program = try daemonProgram(al) };
        const state = try h.path("state");
        try fs.makeDirs(io, state, 0o755);
        try fs.setMode(io, state, 0o755);
        try h.write("state/daemon.json", "{\"server\":\"http://127.0.0.1:1\",\"machineId\":\"m\",\"token\":\"t\",\"name\":\"n\"}");
        return h;
    }

    fn deinit(h: *Home) void {
        h.tmp.deinit();
        h.arena.deinit();
        gpa.destroy(h.arena);
    }

    fn a(h: *const Home) Allocator {
        return h.arena.allocator();
    }

    fn path(h: *const Home, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(h.a(), "{s}/{s}", .{ h.dir, name });
    }

    fn write(h: *const Home, name: []const u8, text: []const u8) !void {
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = try h.path(name), .data = text });
    }

    fn read(h: *const Home, name: []const u8) ![]const u8 {
        return fs.readFile(h.a(), io, try h.path(name));
    }

    fn socket(h: *const Home) ![]const u8 {
        return std.fmt.allocPrint(h.a(), "{s}/state/hooks-{d}.sock", .{ h.dir, h.port });
    }

    fn writeSettings(h: *const Home, text: []const u8) !void {
        try fs.makeDirs(io, try h.path("claude"), 0o755);
        try h.write("claude/settings.json", text);
    }

    /// The names of the backups of the settings.
    fn backups(h: *const Home) ![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        var dir = Io.Dir.cwd().openDir(io, try h.path("claude"), .{ .iterate = true }) catch return out.items;
        defer dir.close(io);
        var it = dir.iterate();
        while (try it.next(io)) |entry| {
            if (has(entry.name, "gasho-backup")) try out.append(h.a(), try std.fmt.allocPrint(h.a(), "{s}/claude/{s}", .{ h.dir, entry.name }));
        }
        return out.items;
    }

    /// The environment of this home, and nothing of the machine's own; `without` is left out, `more` added.
    fn env(h: *const Home, without: []const []const u8, more: []const proc.EnvVar) ![]const proc.EnvVar {
        const al = h.a();
        var out: std.ArrayList(proc.EnvVar) = .empty;
        const all = [_]proc.EnvVar{
            .{ .name = "PATH", .value = util.getenv("PATH") orelse "" },
            .{ .name = "HOME", .value = h.dir },
            .{ .name = "GASHO_CLAUDE_DIR", .value = try h.path("claude") },
            .{ .name = "GASHO_DAEMON_CONFIG", .value = try h.path("state/daemon.json") },
            .{ .name = "GASHO_HOOK_PORT", .value = try std.fmt.allocPrint(al, "{d}", .{h.port}) },
            .{ .name = "GASHO_HUB_URL", .value = "ws://127.0.0.1:1/ws/daemon" },
            .{ .name = "GASHO_PLUGINS", .value = "none" },
            .{ .name = "GASHO_HIBERNATE", .value = "off" },
        };
        next: for (all) |v| {
            for (without) |w| if (std.mem.eql(u8, v.name, w)) continue :next;
            try out.append(al, v);
        }
        for ([_][]const u8{ "CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH" }) |bin| {
            try out.append(al, .{ .name = try std.fmt.allocPrint(al, "GASHO_{s}_BIN", .{bin}), .value = "/nonexistent/gasho-test" });
        }
        try out.appendSlice(al, more);
        return out.items;
    }

    fn command(h: *const Home, args: []const []const u8) !Run {
        const argv = try h.a().alloc([]const u8, args.len + 1);
        argv[0] = h.program;
        @memcpy(argv[1..], args);
        return .{ .argv = argv, .env = try h.env(&.{}, &.{}) };
    }

    fn output_(h: *const Home, r: Run) !Output {
        return output(h.a(), h.dir, r);
    }

    /// `gasho-daemon run`, its stderr on the file of its log, and its stdout there too unless given.
    fn spawnRun(h: *const Home, log_name: []const u8, stdout: ?Io.File) !Running {
        const log = try h.path(log_name);
        const out = try Io.Dir.cwd().createFile(io, log, .{});
        defer out.close(io);
        const child = try proc.spawn(h.a(), io, .{
            .argv = (try h.command(&.{"run"})).argv,
            .env = try h.env(&.{}, &.{}),
            .clear_env = true,
            .stdin = .ignore,
            .stdout = .{ .file = stdout orelse out },
            .stderr = .{ .file = out },
        });
        return .{ .child = child, .log_file = log, .arena = h.arena };
    }

    /// `gasho-daemon run`, once its hook socket answers.
    fn runLoggingTo(h: *const Home, stdout: ?Io.File) !Running {
        var r = try h.spawnRun("log", stdout);
        errdefer r.end();
        const socket_path = try h.socket();
        const wait: Until = .begin("gasho-daemon's hook socket");
        while (!unixAnswers(socket_path)) {
            if (r.child.tryWait()) |_| {
                std.debug.print("gasho-daemon ended:\n{s}\n", .{r.log()});
                return error.DaemonEnded;
            }
            try wait.tick();
        }
        return r;
    }

    fn run(h: *const Home) !Running {
        return h.runLoggingTo(null);
    }

    /// `run`, once it has started past its hooks: its control socket, opened after them, answers.
    fn runPastItsHooks(h: *const Home) !Running {
        var r = try h.run();
        errdefer r.end();
        const control = try h.path("state/control.sock");
        const wait: Until = .begin("gasho-daemon's control socket");
        while (!unixAnswers(control)) try wait.tick();
        return r;
    }

    fn relayArgv(h: *const Home, port: u16) ![]const []const u8 {
        return h.a().dupe([]const u8, &.{ h.program, "hooks", "relay", try std.fmt.allocPrint(h.a(), "http://127.0.0.1:{d}/hooks", .{port}) });
    }

    /// `gasho-daemon hooks relay` for the port, as Claude Code runs the hooks "hooks install" wrote.
    fn relay(h: *const Home, port: u16, input: []const u8) !Hook {
        return Hook.start(h.a(), h.dir, try h.relayArgv(port), try h.env(&.{}, &.{}), input);
    }
};

const Running = struct {
    child: proc.Child,
    log_file: []const u8,
    arena: *std.heap.ArenaAllocator,

    fn log(r: *const Running) []const u8 {
        return fs.readFile(r.arena.allocator(), io, r.log_file) catch "";
    }

    fn logged(r: *const Running, what: []const u8) !void {
        const wait: Until = .begin(what);
        while (!has(r.log(), what)) {
            wait.tick() catch |e| {
                std.debug.print("{s}\n", .{r.log()});
                return e;
            };
        }
    }

    fn end(r: *Running) void {
        r.child.deinit(io);
    }
};

fn hookInput(a: Allocator, event: []const u8, more: anytype) ![]const u8 {
    var v = try json.from(a, more);
    if (v != .object) v = json.empty_object;
    try json.put(a, &v, "hook_event_name", .{ .string = event });
    try json.put(a, &v, "session_id", .{ .string = SID });
    return json.stringifyAlloc(a, v);
}

fn bashAsked(a: Allocator) ![]const u8 {
    return hookInput(a, "PermissionRequest", .{ .tool_name = "Bash", .tool_input = .{ .command = "ls" } });
}

fn goOn(a: Allocator) ![]const u8 {
    return hookInput(a, "UserPromptSubmit", .{ .prompt = "go on" });
}

fn mode(path: []const u8) !u32 {
    const st = try Io.Dir.cwd().statFile(io, path, .{});
    return @backingInt(st.permissions) & 0o777;
}

// ---- hook_socket.rs --------------------------------------------------------------------------------------------------

test "with its port taken gasho daemon starts says so and the hooks of the settings reach it through its socket" {
    const other = try Server.start("127.0.0.1", .another_program, null);
    defer other.stop();
    var home = try Home.init(other.port());
    defer home.deinit();
    const a = home.a();
    var daemon = try home.run();
    defer daemon.end();

    // The socket and its folder are their owner's alone, although others could enter the folder before.
    const socket = try home.socket();
    try testing.expectEqual(.unix_domain_socket, (try Io.Dir.cwd().statFile(io, socket, .{ .follow_symlinks = false })).kind);
    try testing.expectEqual(0o600, try mode(socket));
    try testing.expectEqual(0o700, try mode(try home.path("state")));

    // It says that the port is taken, in its log and in doctor.
    try daemon.logged(try std.fmt.allocPrint(a, "cannot listen on 127.0.0.1:{d}", .{other.port()}));
    const taken = try std.fmt.allocPrint(a, "127.0.0.1:{d} が使えません", .{other.port()});
    const doctor = doctor: {
        const wait: Until = .begin("gasho-daemon's control socket");
        while (true) {
            const out = try home.output_(try home.command(&.{"doctor"}));
            if (has(out.stdout, taken)) break :doctor out.stdout;
            try wait.tick();
        }
    };
    try expectHas(doctor, try std.fmt.allocPrint(a, "動いています（{s}）", .{socket}));

    // A hook as an older version wrote it into the settings, with the URL: gasho-daemon holds it until something else
    // of the session says that it was answered.
    const asked = try bashAsked(a);
    var held = try home.relay(other.port(), asked);
    defer held.child.deinit(io);
    try daemon.logged("holds the hook of a permission request (Bash)");
    try testing.expect(held.child.tryWait() == null);
    // In a session gasho-daemon started, the hooks have the socket in their environment, and none of its settings.
    var in_session = try Hook.start(a, home.dir, try home.relayArgv(other.port()), try home.env(
        &.{ "GASHO_DAEMON_CONFIG", "GASHO_HOOK_PORT" },
        &.{.{ .name = "GASHO_HOOK_SOCKET", .value = socket }},
    ), try goOn(a));
    try in_session.expectSilent(a);
    try held.expectSilent(a);

    // gasho-daemon is gone, its socket left behind, then not even that: nothing is printed, and nothing is sent to the
    // port.
    daemon.end();
    try testing.expect(fs.exists(io, socket));
    var gone = try home.relay(other.port(), asked);
    try gone.expectSilent(a);
    try Io.Dir.cwd().deleteFile(io, socket);
    var nothing = try home.relay(other.port(), asked);
    try nothing.expectSilent(a);
    try testing.expectEqual(0, other.count());
}

test "a question and the status line of an older session arrive through the port and its other hooks do not" {
    const port = try freePort();
    var home = try Home.init(port);
    defer home.deinit();
    const a = home.a();
    var daemon = try home.run();
    defer daemon.end();
    {
        const wait: Until = .begin("gasho-daemon's port");
        while (!connected(port)) try wait.tick();
    }
    const questions = .{ .questions = .{.{ .question = "どちら？", .header = "形", .options = .{ .{ .label = "A" }, .{ .label = "B" } }, .multiSelect = false }} };
    const question = try hookInput(a, "PermissionRequest", .{ .tool_name = "AskUserQuestion", .tool_input = questions });
    const held = try post(a, port, "/hooks", question);
    var held_open = true;
    defer if (held_open) held.close(io);
    try daemon.logged("holds the hook of Claude's question (AskUserQuestion)");
    const line = try std.fmt.allocPrint(a, "{{\"session_id\":\"{s}\",\"context_window\":{{}}}}", .{SID});
    const taken = try answerOf(a, try post(a, port, "/statusline", line));
    try testing.expect(std.mem.startsWith(u8, taken, "HTTP/1.1 200 OK\r\n"));

    // A prompt says that the question was answered in the terminal: not through the port, but through the socket.
    const prompt = try goOn(a);
    const bash = .{ .tool_name = "Bash", .tool_input = .{ .command = "ls" } };
    for ([_][]const u8{
        prompt,
        try hookInput(a, "PermissionRequest", bash),
        try hookInput(a, "PreToolUse", bash),
        try hookInput(a, "PreToolUse", .{ .tool_name = "AskUserQuestion", .tool_input = questions }),
        try hookInput(a, "Stop", .{}),
    }) |other| {
        const said = try answerOf(a, try post(a, port, "/hooks", other));
        if (!std.mem.startsWith(u8, said, "HTTP/1.1 403 Forbidden\r\n")) {
            std.debug.print("{s}: {s}\n", .{ other, said });
            return error.NotRefused;
        }
    }
    // Not answered by a hook through the port.
    try testing.expect(!readable(held.socket.handle, 300));
    var relayed = try home.relay(port, prompt);
    try relayed.expectSilent(a);
    held_open = false;
    try testing.expect(std.mem.startsWith(u8, try answerOf(a, held), "HTTP/1.1 200 OK\r\n"));
}

test "a second gasho daemon with the same state folder does not start and the first keeps its socket" {
    const other = try Server.start("127.0.0.1", .another_program, null);
    defer other.stop();
    var home = try Home.init(other.port());
    defer home.deinit();
    var first = try home.run();
    defer first.end();
    var second = try home.spawnRun("log-of-the-second", null);
    defer second.end();
    const term = try second.child.waitTimeout(io, .fromSeconds(60)) orelse return error.SecondStarted;
    try testing.expect(!(term == .exited and term.exited == 0));
    try expectHas(second.log(), "another gasho-daemon answers on");
    try testing.expect(unixAnswers(try home.socket()));
}

/// What gasho-daemon answers on its control socket to what `gasho-daemon update` asks.
fn expectStatusOk(home: *const Home) !void {
    const a = home.a();
    const path = try home.path("state/control.sock");
    const wait: Until = .begin("gasho-daemon's control socket");
    const stream = while (true) {
        break unixConnect(path) catch {
            try wait.tick();
            continue;
        };
    };
    defer stream.close(io);
    try fileOf(stream.socket.handle).writeStreamingAll(io, "{\"op\":\"daemon.status\"}\n");
    var line: std.ArrayList(u8) = .empty;
    var buf: [4096]u8 = undefined;
    while (std.mem.findScalar(u8, line.items, '\n') == null) {
        if (!readable(stream.socket.handle, 10_000)) return error.NoAnswer;
        const n = std.c.read(stream.socket.handle, &buf, buf.len);
        if (n <= 0) break;
        try line.appendSlice(a, buf[0..@intCast(n)]);
    }
    const v = try json.parse(a, std.mem.trimEnd(u8, line.items, "\n"));
    try testing.expectEqual(true, v.get("ok").?.bool);
}

// A line of the log that could not be written (a full disk) ended gasho-daemon, and again at each start.
test "gasho daemon goes on when its log cannot be written" {
    var home = try Home.init(try freePort());
    defer home.deinit();
    const a = home.a();
    const broken = try brokenPipe();
    var daemon = daemon: {
        defer broken.close(io);
        break :daemon try home.runLoggingTo(broken);
    };
    defer daemon.end();
    try expectStatusOk(&home);
    // It logs again as it goes on: a permission request that it holds, then the prompt that ends it.
    var held = try home.relay(home.port, try bashAsked(a));
    defer held.child.deinit(io);
    const prompt = try goOn(a);
    // Again until it ends: the first prompt may come before the request, and no log tells when that is held.
    const wait: Until = .begin("the end of the permission request");
    while (true) {
        var ended = try home.relay(home.port, prompt);
        try ended.expectSilent(a);
        if (held.child.tryWait() != null) break;
        try wait.tick();
    }
    try held.expectSilent(a);
    try expectStatusOk(&home);
    try testing.expect(daemon.child.tryWait() == null);
}

// Every command reads daemon.env first, `run` as the service does too, whose stderr goes to the file of its log.
test "a daemon env that cannot be read ends nothing when that cannot be written either" {
    var home = try Home.init(try freePort());
    defer home.deinit();
    try home.write("state/daemon.env", "A=\xff\n");
    const broken = try brokenPipe();
    defer broken.close(io);
    var r = try home.command(&.{"version"});
    r.stderr = broken;
    const out = try home.output_(r);
    try testing.expect(out.ok);
}

/// Whether `line` is `YYYY-MM-DDThh:mm:ss.sssZ rest`.
fn timed(line: []const u8, rest: []const u8) bool {
    const shape = "0000-00-00T00:00:00.000Z ";
    if (line.len != shape.len + rest.len) return false;
    for (shape, line[0..shape.len]) |s, c| {
        if (s == '0') {
            if (!std.ascii.isDigit(c)) return false;
        } else if (s != c) return false;
    }
    return std.mem.eql(u8, line[shape.len..], rest);
}

test "a line of the log has its time and gasho daemon before what it says" {
    var home = try Home.init(try freePort());
    defer home.deinit();
    var daemon = try home.runPastItsHooks();
    defer daemon.end();
    var lines = std.mem.splitScalar(u8, daemon.log(), '\n');
    while (lines.next()) |line| {
        if (timed(line, "[gasho-daemon] machine m, Gasho server ws://127.0.0.1:1/ws/daemon")) return;
    }
    std.debug.print("{s}\n", .{daemon.log()});
    return error.NoSuchLine;
}

const events = [_][]const u8{
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "PermissionRequest",
};

fn timeoutOf(event: []const u8) u32 {
    return if (std.mem.eql(u8, event, "PermissionRequest")) 3600 else 5;
}

/// A hook as "hooks install" wrote it before `hooks relay`.
fn httpHook(a: Allocator, port: u16, event: []const u8) !json.Value {
    return json.from(a, .{
        .type = "http",
        .url = try std.fmt.allocPrint(a, "http://127.0.0.1:{d}/hooks", .{port}),
        .timeout = timeoutOf(event),
        .headers = .{ .@"x-gasho-secret" = "s3" },
    });
}

/// `[{"hooks": [hook]}]`.
fn groups(a: Allocator, list: []const json.Value) !json.Value {
    var out: json.Array = .empty;
    for (list) |g| try out.append(a, g);
    return .{ .array = out };
}

fn groupOf(a: Allocator, hook: json.Value) !json.Value {
    var list: json.Array = .empty;
    try list.append(a, hook);
    var g = try json.from(a, .{ .hooks = .{} });
    try json.put(a, &g, "hooks", .{ .array = list });
    return g;
}

/// The hooks "hooks install" wrote before `hooks relay`.
fn httpHooks(a: Allocator, port: u16) !json.Value {
    var hooks = try json.from(a, .{ .SessionEnd = .{} });
    for (events) |e| try json.put(a, &hooks, e, try groups(a, &.{try groupOf(a, try httpHook(a, port, e))}));
    return hooks;
}

/// The hooks' command, as "hooks install" writes it now.
fn relayGroup(home: *const Home, port: u16, event: []const u8) !json.Value {
    const a = home.a();
    const command = try std.fmt.allocPrint(a, "'{s}' 'hooks' 'relay' 'http://127.0.0.1:{d}/hooks'", .{ home.program, port });
    return groupOf(a, try json.from(a, .{ .type = "command", .command = command, .timeout = timeoutOf(event) }));
}

fn sameJson(x: json.Value, y: json.Value) bool {
    return switch (x) {
        .null => y == .null,
        .bool => |b| y == .bool and y.bool == b,
        .int => |i| y == .int and y.int == i,
        .uint => |i| y == .uint and y.uint == i,
        .float => |f| y == .float and y.float == f,
        .string => |s| y == .string and std.mem.eql(u8, s, y.string),
        .array => |l| y == .array and l.items.len == y.array.items.len and for (l.items, y.array.items) |p, q| {
            if (!sameJson(p, q)) break false;
        } else true,
        .object => |o| y == .object and o.count() == y.object.count() and for (o.keys(), o.values()) |k, v| {
            const other = y.object.get(k) orelse break false;
            if (!sameJson(v, other)) break false;
        } else true,
    };
}

test "http hooks of an older install become relays when gasho daemon starts and a permission request reaches it" {
    const port = try freePort();
    var home = try Home.init(port);
    defer home.deinit();
    const a = home.a();
    var before = try json.from(a, .{ .hooks = .{} });
    try json.put(a, &before, "hooks", try httpHooks(a, port));
    try home.writeSettings(try json.stringifyAlloc(a, before));
    var daemon = try home.runPastItsHooks();
    defer daemon.end();

    // As Claude Code runs what the settings say now.
    const settings = try json.parse(a, try home.read("claude/settings.json"));
    const start = struct {
        fn of(h: *const Home, s: json.Value, event: []const u8, input: []const u8) !Hook {
            const command = util.strOf(s.get("hooks").?.get(event).?.array.items[0].get("hooks").?.array.items[0].get("command")) orelse {
                std.debug.print("no command for {s}\n", .{event});
                return error.NoCommand;
            };
            return Hook.start(h.a(), h.dir, &.{ "/bin/sh", "-c", command }, try h.env(&.{}, &.{}), input);
        }
    }.of;
    var held = try start(&home, settings, "PermissionRequest", try bashAsked(a));
    defer held.child.deinit(io);
    try daemon.logged("holds the hook of a permission request (Bash)");
    try testing.expect(held.child.tryWait() == null);
    var prompt = try start(&home, settings, "UserPromptSubmit", try goOn(a));
    try prompt.expectSilent(a);
    try held.expectSilent(a);
}

test "only gashos http hooks are replaced when gasho daemon starts and what was there is kept in a backup" {
    const port = try freePort();
    var home = try Home.init(port);
    defer home.deinit();
    const a = home.a();
    const done = try groupOf(a, try json.from(a, .{ .type = "command", .command = "say done" }));
    const elsewhere = try groupOf(a, try json.from(a, .{ .type = "http", .url = "http://127.0.0.1:1/hooks", .timeout = 5 }));
    const audit = try json.from(a, .{ .type = "command", .command = "audit" });
    var hooks = try httpHooks(a, port);
    try json.put(a, &hooks, "SessionStart", try groups(a, &.{done}));
    try json.put(a, &hooks, "Stop", try groups(a, &.{ done, try groupOf(a, try httpHook(a, port, "Stop")) }));
    try json.put(a, &hooks, "Notification", try groups(a, &.{ try groupOf(a, try httpHook(a, port, "Notification")), elsewhere }));
    // Another's hook in one group with Gasho's.
    var shared = try json.from(a, .{ .matcher = "Bash", .hooks = .{} });
    var both: json.Array = .empty;
    try both.append(a, audit);
    try both.append(a, try httpHook(a, port, "PreToolUse"));
    try json.put(a, &shared, "hooks", .{ .array = both });
    try json.put(a, &hooks, "PreToolUse", try groups(a, &.{shared}));
    var before = try json.from(a, .{ .model = "opus", .hooks = .{}, .permissions = .{ .allow = .{"Bash(ls:*)"} } });
    try json.put(a, &before, "hooks", hooks);
    const text = try json.stringifyAlloc(a, before);
    try home.writeSettings(text);
    var daemon = try home.runPastItsHooks();
    defer daemon.end();

    var expected_hooks = try json.parse(a, try json.stringifyAlloc(a, hooks));
    for (events) |event| try json.put(a, &expected_hooks, event, try groups(a, &.{try relayGroup(&home, port, event)}));
    try json.put(a, &expected_hooks, "Stop", try groups(a, &.{ done, try relayGroup(&home, port, "Stop") }));
    try json.put(a, &expected_hooks, "Notification", try groups(a, &.{ elsewhere, try relayGroup(&home, port, "Notification") }));
    var left = try json.from(a, .{ .matcher = "Bash", .hooks = .{} });
    var only: json.Array = .empty;
    try only.append(a, audit);
    try json.put(a, &left, "hooks", .{ .array = only });
    try json.put(a, &expected_hooks, "PreToolUse", try groups(a, &.{ left, try relayGroup(&home, port, "PreToolUse") }));
    var expected = try json.parse(a, text);
    try json.put(a, &expected, "hooks", expected_hooks);
    const after = try home.read("claude/settings.json");
    if (!sameJson(expected, try json.parse(a, after))) {
        std.debug.print("want {s}\ngot {s}\n{s}\n", .{ try json.stringifyAlloc(a, expected), after, daemon.log() });
        return error.TestExpectedEqual;
    }

    const backups = try home.backups();
    try testing.expectEqual(1, backups.len);
    try testing.expectEqualStrings(text, try fs.readFile(a, io, backups[0]));
    try expectHas(daemon.log(), backups[0]);
}

test "settings with no http hook for its port stay as they are when gasho daemon starts" {
    const port = try freePort();
    for ([_]enum { no_file, none, relays, other_port }{ .no_file, .none, .relays, .other_port }) |which| {
        var home = try Home.init(port);
        defer home.deinit();
        const a = home.a();
        const text: ?[]const u8 = switch (which) {
            .no_file => null,
            .none => "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"command\":\"say done\",\"type\":\"command\"}]}]},\"model\":\"opus\"}",
            .relays, .other_port => text: {
                var hooks = try httpHooks(a, 1);
                if (which == .relays) for (events) |e| try json.put(a, &hooks, e, try groups(a, &.{try relayGroup(&home, port, e)}));
                var settings = try json.from(a, .{ .hooks = .{} });
                try json.put(a, &settings, "hooks", hooks);
                break :text try json.stringifyAlloc(a, settings);
            },
        };
        if (text) |t| try home.writeSettings(t);
        var daemon = try home.runPastItsHooks();
        defer daemon.end();
        errdefer std.debug.print("{t}:\n{s}\n", .{ which, daemon.log() });
        if (text) |t| {
            try testing.expectEqualStrings(t, try home.read("claude/settings.json"));
        } else try testing.expect(!fs.exists(io, try home.path("claude/settings.json")));
        try testing.expectEqual(0, (try home.backups()).len);
    }
}

test "gasho daemon starts and says why when the settings cannot be read or written" {
    const port = try freePort();
    // Not JSON.
    {
        var home = try Home.init(port);
        defer home.deinit();
        const a = home.a();
        const text = try std.fmt.allocPrint(a, "{{ \"hooks\": {s} // mine\n", .{try json.stringifyAlloc(a, try httpHooks(a, port))});
        try home.writeSettings(text);
        var daemon = try home.runPastItsHooks();
        defer daemon.end();
        try expectHas(daemon.log(), try std.fmt.allocPrint(a, "could not replace the HTTP hooks: {s}: ", .{try home.path("claude/settings.json")}));
        try testing.expectEqualStrings(text, try home.read("claude/settings.json"));
        try testing.expectEqual(0, (try home.backups()).len);
    }
    // In a folder that cannot be written.
    var home = try Home.init(port);
    defer home.deinit();
    const a = home.a();
    var settings = try json.from(a, .{ .hooks = .{} });
    try json.put(a, &settings, "hooks", try httpHooks(a, port));
    const text = try json.stringifyAlloc(a, settings);
    try home.writeSettings(text);
    try fs.setMode(io, try home.path("claude"), 0o500);
    // For the folder to be removed at the end.
    defer fs.setMode(io, home.path("claude") catch unreachable, 0o700) catch {};
    var daemon = try home.runPastItsHooks();
    defer daemon.end();
    try fs.setMode(io, try home.path("claude"), 0o700);
    try expectHas(daemon.log(), "could not replace the HTTP hooks: ");
    try testing.expectEqualStrings(text, try home.read("claude/settings.json"));
    try testing.expectEqual(0, (try home.backups()).len);
}

// ---- hub_url.rs ------------------------------------------------------------------------------------------------------

/// A working server with nothing on it: its home folder, and its registration.
const Machine = struct {
    arena: std.heap.ArenaAllocator,
    tmp: Dir,
    home: []const u8,
    program: []const u8,

    fn init(m: *Machine) !void {
        m.arena = .init(gpa);
        m.tmp = try Dir.init();
        const a = m.arena.allocator();
        m.home = try a.dupe(u8, m.tmp.path());
        m.program = try daemonProgram(a);
        try fs.makeDirs(io, try m.path("gasho"), 0o755);
    }

    fn deinit(m: *Machine) void {
        m.tmp.deinit();
        m.arena.deinit();
    }

    fn a_(m: *Machine) Allocator {
        return m.arena.allocator();
    }

    fn path(m: *Machine, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(m.a_(), "{s}/{s}", .{ m.home, name });
    }

    /// A registration made before, with `server`.
    fn registered(m: *Machine, url: []const u8) !void {
        const text = try std.fmt.allocPrint(m.a_(), "{{\"server\":\"{s}\",\"machineId\":\"m1\",\"token\":\"secret\",\"name\":\"box\"}}", .{url});
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = try m.path("gasho/daemon.json"), .data = text });
    }

    fn registration(m: *Machine) !?[]const u8 {
        return fs.readFileIfExists(m.a_(), io, try m.path("gasho/daemon.json"));
    }

    /// The Gasho server's URL in the registration.
    fn server(m: *Machine) !?[]const u8 {
        const text = try m.registration() orelse return null;
        const v = json.parse(m.a_(), text) catch return null;
        return util.strOf(v.get("server"));
    }

    fn env(m: *Machine, more: []const proc.EnvVar) ![]const proc.EnvVar {
        const a = m.a_();
        var out: std.ArrayList(proc.EnvVar) = .empty;
        try out.appendSlice(a, &.{
            .{ .name = "HOME", .value = m.home },
            .{ .name = "PATH", .value = "/usr/bin:/bin" },
            .{ .name = "GASHO_DAEMON_CONFIG", .value = try m.path("gasho/daemon.json") },
            .{ .name = "GASHO_DAEMON_HOME", .value = try m.path("installed") },
            .{ .name = "GASHO_HOOK_PORT", .value = try std.fmt.allocPrint(a, "{d}", .{try freePort()}) },
            .{ .name = "GASHO_PLUGINS", .value = "none" },
        });
        for ([_][]const u8{ "CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH" }) |bin| {
            try out.append(a, .{ .name = try std.fmt.allocPrint(a, "GASHO_{s}_BIN", .{bin}), .value = "/nonexistent" });
        }
        // Later ones win (PATH, ALL_PROXY).
        try out.appendSlice(a, more);
        return out.items;
    }

    fn command(m: *Machine, args: []const []const u8, more: []const proc.EnvVar) !Output {
        const a = m.a_();
        const argv = try a.alloc([]const u8, args.len + 1);
        argv[0] = m.program;
        @memcpy(argv[1..], args);
        return output(a, m.home, .{ .argv = argv, .env = try m.env(more) });
    }

    /// `gasho-daemon run`, and what it logs.
    fn run(m: *Machine) !Daemon {
        const log = try m.path("log");
        const out = try Io.Dir.cwd().createFile(io, log, .{});
        defer out.close(io);
        const child = try proc.spawn(m.a_(), io, .{
            .argv = &.{ m.program, "run" },
            .env = try m.env(&.{}),
            .clear_env = true,
            .stdin = .ignore,
            .stdout = .{ .file = out },
        });
        return .{ .child = child, .log_file = log, .arena = &m.arena };
    }
};

const Daemon = Running;

/// What `doctor` says of the Gasho server: its mark (✓, ✗), and the rest of the line.
fn doctorOfServer(out: []const u8) !struct { []const u8, []const u8 } {
    var lines = std.mem.splitScalar(u8, out, '\n');
    while (lines.next()) |line| {
        const space = std.mem.findScalar(u8, line, ' ') orelse continue;
        const rest = line[space + 1 ..];
        if (!std.mem.startsWith(u8, rest, "Gasho サーバー")) continue;
        return .{ line[0..space], std.mem.trim(u8, rest["Gasho サーバー".len..], " \r") };
    }
    std.debug.print("nothing of the Gasho server: {s}\n", .{out});
    return error.NothingOfTheServer;
}

fn expectOk(o: Output) !void {
    if (!o.ok) {
        std.debug.print("{s}{s}\n", .{ o.stdout, o.stderr });
        return error.CommandFailed;
    }
}

test "register takes http to a public ip address only with allow http" {
    const proxy = try Server.start("127.0.0.1", .web, null);
    defer proxy.stop();
    var m: Machine = undefined;
    try m.init();
    defer m.deinit();
    const all_proxy = [_]proc.EnvVar{.{ .name = "ALL_PROXY", .value = try proxy.url(m.a_()) }};
    const args = [_][]const u8{ "register", "--server", "http://203.0.113.5:7742", "--code", "123456" };
    var o = try m.command(&args, &all_proxy);
    try testing.expect(!o.ok);
    try expectHas(o.stderr, "--allow-http");
    try testing.expect(try m.registration() == null);
    // The code was sent nowhere.
    try testing.expectEqual(0, proxy.count());

    o = try m.command(&(args ++ [_][]const u8{"--allow-http"}), &all_proxy);
    try expectOk(o);
    try testing.expectEqualStrings("http://203.0.113.5:7742", (try m.server()).?);
    try expectHas(o.stdout, "not encrypted");
    try testing.expectEqual(2, proxy.count());
}

test "a code in gasho code goes over http to a public ip address only with allow http" {
    const proxy = try Server.start("127.0.0.1", .web, null);
    defer proxy.stop();
    var m: Machine = undefined;
    try m.init();
    defer m.deinit();
    const a = m.a_();
    const env = [_]proc.EnvVar{
        .{ .name = "GASHO_CODE", .value = "K7QX-2M9D" },
        .{ .name = "ALL_PROXY", .value = try proxy.url(a) },
        // `install` is not to get as far as the service manager.
        .{ .name = "PATH", .value = "/nonexistent" },
    };
    const server = [_][]const u8{ "--server", "http://203.0.113.5:7742" };
    for ([_][]const u8{ "register", "install" }) |command| {
        const o = try m.command(&([_][]const u8{command} ++ server), &env);
        errdefer std.debug.print("{s}: {s}{s}\n", .{ command, o.stdout, o.stderr });
        try testing.expect(!o.ok);
        try testing.expect(has(o.stderr, "not registered") and has(o.stderr, "--allow-http"));
        try testing.expect(!has(o.stdout, "K7QX-2M9D") and !has(o.stderr, "K7QX-2M9D"));
        try testing.expect(try m.registration() == null);
        try testing.expectEqual(0, proxy.count());
    }
    try testing.expect(!fs.exists(io, try m.path("installed")));

    const o = try m.command(&([_][]const u8{ "register", "--allow-http" } ++ server), &env);
    try expectOk(o);
    try testing.expectEqualStrings("http://203.0.113.5:7742", (try m.server()).?);
    try expectHas(o.stdout, "not encrypted");
    try expectHas(proxy.at(proxy.count() - 1), "K7QX-2M9D");
}

test "register and doctor tell of http but for this machine" {
    const web = try Server.start("127.0.0.1", .web, null);
    defer web.stop();
    {
        var m: Machine = undefined;
        try m.init();
        defer m.deinit();
        const all_proxy = [_]proc.EnvVar{.{ .name = "ALL_PROXY", .value = try web.url(m.a_()) }};
        var o = try m.command(&.{ "register", "--server", "http://gasho.test:7742", "--code", "123456" }, &all_proxy);
        try expectOk(o);
        try testing.expectEqualStrings("http://gasho.test:7742", (try m.server()).?);
        try expectHas(o.stdout, "not encrypted");
        o = try m.command(&.{"doctor"}, &all_proxy);
        try expectHas(o.stdout, "暗号化されません");
        const mark, const said = try doctorOfServer(o.stdout);
        try testing.expectEqualStrings("✓", mark);
        try testing.expectEqualStrings("つながります", said);
    }
    var m: Machine = undefined;
    try m.init();
    defer m.deinit();
    const url = try web.url(m.a_());
    var o = try m.command(&.{ "register", "--server", url, "--code", "123456" }, &.{});
    try expectOk(o);
    try testing.expectEqualStrings(url, (try m.server()).?);
    try expectHasNot(o.stdout, "not encrypted");
    o = try m.command(&.{"doctor"}, &.{});
    try expectHasNot(o.stdout, "暗号化されません");
    const mark, const said = try doctorOfServer(o.stdout);
    try testing.expectEqualStrings("✓", mark);
    try testing.expectEqualStrings("つながります", said);
}

/// This machine's address on its network. Null when it is on none.
fn ownAddress(a: Allocator) !?[]const u8 {
    const fd = std.c.socket(std.c.AF.INET, std.c.SOCK.DGRAM, 0);
    if (fd < 0) return null;
    defer _ = std.c.close(fd);
    // Nothing is sent: it only chooses the address to send from.
    var to: std.c.sockaddr.in = .{ .port = std.mem.nativeToBig(u16, 9), .addr = @bitCast([4]u8{ 203, 0, 113, 1 }) };
    if (std.c.connect(fd, @ptrCast(&to), @sizeOf(std.c.sockaddr.in)) != 0) return null;
    var local: std.c.sockaddr.in = undefined;
    var len: std.c.socklen_t = @sizeOf(std.c.sockaddr.in);
    if (std.c.getsockname(fd, @ptrCast(&local), &len) != 0) return null;
    const ip: [4]u8 = @bitCast(local.addr);
    if (ip[0] == 127 or std.mem.eql(u8, &ip, &.{ 0, 0, 0, 0 })) return null;
    return try std.fmt.allocPrint(a, "{d}.{d}.{d}.{d}", .{ ip[0], ip[1], ip[2], ip[3] });
}

fn waitHello(server: *Server) ![]const u8 {
    const wait: Until = .begin("its hello");
    while (server.count() == 0) try wait.tick();
    return server.at(0);
}

test "a registration over http stays connected and the log tells of it at the start" {
    var m: Machine = undefined;
    try m.init();
    defer m.deinit();
    const a = m.a_();
    const ip = try ownAddress(a) orelse {
        // The CI's machine has a network.
        try testing.expect(util.getenv("CI") == null);
        return error.SkipZigTest;
    };
    const hub = try Server.start("0.0.0.0", .gasho_server, null);
    defer hub.stop();
    try m.registered(try std.fmt.allocPrint(a, "http://{s}:{d}", .{ ip, hub.port() }));
    const before = (try m.registration()).?;
    var d = try m.run();
    defer d.end();
    try expectHas(try waitHello(hub), "secret");
    try d.logged("hub: connected to");
    try d.logged("not encrypted");
    try testing.expectEqualStrings(before, (try m.registration()).?);
}

test "a url that is not followed leaves the registration and the log and doctor say to register again" {
    const hub = try Server.start("0.0.0.0", .gasho_server, null);
    defer hub.stop();
    var m: Machine = undefined;
    try m.init();
    defer m.deinit();
    const a = m.a_();
    const elsewhere = try std.fmt.allocPrint(a, "http://localhost:{d}", .{hub.port()});
    const web = try Server.start("127.0.0.1", .web, elsewhere);
    defer web.stop();
    try m.registered(try web.url(a));
    const before = (try m.registration()).?;
    var d = try m.run();
    defer d.end();
    try d.logged("register this machine again");
    try d.logged(elsewhere);
    const o = try m.command(&.{"doctor"}, &.{});
    try expectHas(o.stdout, "登録し直してください");
    const mark, const said = try doctorOfServer(o.stdout);
    try testing.expectEqualStrings("✗", mark);
    try expectHas(said, elsewhere);
    try testing.expectEqualStrings(before, (try m.registration()).?);
    try testing.expectEqual(0, hub.count());
}

test "another port of the same host is followed and kept in the registration" {
    const hub = try Server.start("0.0.0.0", .gasho_server, null);
    defer hub.stop();
    var m: Machine = undefined;
    try m.init();
    defer m.deinit();
    const a = m.a_();
    const moved = try std.fmt.allocPrint(a, "http://127.0.0.1:{d}", .{hub.port()});
    const web = try Server.start("127.0.0.1", .web, moved);
    defer web.stop();
    try m.registered(try web.url(a));
    var d = try m.run();
    defer d.end();
    _ = try waitHello(hub);
    const wait: Until = .begin("the new URL in the registration");
    while (true) {
        if (try m.server()) |s| if (std.mem.eql(u8, s, moved)) break;
        try wait.tick();
    }
    try expectHasNot(d.log(), "register this machine again");
}

// ---- registration_code.rs --------------------------------------------------------------------------------------------

/// What gasho-daemon starts, in `install` (its `doctor` too) and `register`.
const started_programs = [_][]const u8{ "systemctl", "launchctl", "loginctl", "node", "git", "gh", "claude" };

const macos = @import("builtin").os.tag == .macos;

/// A working server without gasho-daemon, and a Gasho server for it.
const Fresh = struct {
    arena: std.heap.ArenaAllocator,
    tmp: Dir,
    dir: []const u8,
    program: []const u8,
    /// Keeps the bodies of POST /api/pair, as they came.
    pair: *Server,
    server: []const u8,
    /// In place of the hook server of the gasho-daemon that the service would run: `install` waits for it to answer.
    hooks: Io.net.Server,

    fn init(m: *Fresh) !void {
        m.arena = .init(gpa);
        m.tmp = try Dir.init();
        const a = m.arena.allocator();
        m.dir = try a.dupe(u8, m.tmp.path());
        m.program = try daemonProgram(a);
        for ([_][]const u8{ "home", "tmp", "bin" }) |d| try fs.makeDirs(io, try m.at(d), 0o755);
        const log = try m.at("started");
        for (started_programs) |name| {
            // `launchctl print` finds no agent, so that the wait for the one before ends at once.
            const text = try std.fmt.allocPrint(a, "#!/bin/sh\nprintf '%s GASHO_CODE=%s %s\\n' {s} \"${{GASHO_CODE-unset}}\" \"$*\" >>'{s}'\n[ '{s}' != launchctl ] || [ \"$1\" != print ]\n", .{ name, log, name });
            try util.writeProgram(io, try m.at(try std.fmt.allocPrint(a, "bin/{s}", .{name})), text);
        }
        m.pair = try Server.start("127.0.0.1", .pairing, null);
        m.server = try m.pair.url(a);
        const address = try Io.net.IpAddress.parse("127.0.0.1", 0);
        m.hooks = try address.listen(io, .{});
    }

    fn deinit(m: *Fresh) void {
        m.hooks.deinit(io);
        m.pair.stop();
        m.tmp.deinit();
        m.arena.deinit();
    }

    fn a_(m: *Fresh) Allocator {
        return m.arena.allocator();
    }

    fn at(m: *Fresh, path: []const u8) ![]const u8 {
        return std.fmt.allocPrint(m.a_(), "{s}/{s}", .{ m.dir, path });
    }

    fn read(m: *Fresh, path: []const u8) ![]const u8 {
        return try fs.readFileIfExists(m.a_(), io, try m.at(path)) orelse "";
    }

    /// The environment of this machine's home, with GASHO_CODE at `code`.
    fn env(m: *Fresh, code: ?[]const u8, more: []const proc.EnvVar) ![]const proc.EnvVar {
        const a = m.a_();
        var out: std.ArrayList(proc.EnvVar) = .empty;
        try out.appendSlice(a, &.{
            .{ .name = "HOME", .value = try m.at("home") },
            .{ .name = "PATH", .value = try std.fmt.allocPrint(a, "{s}:/usr/bin:/bin:/usr/sbin:/sbin", .{try m.at("bin")}) },
            .{ .name = "SHELL", .value = "/bin/sh" },
            .{ .name = "TMPDIR", .value = try m.at("tmp") },
            .{ .name = "GASHO_HOOK_PORT", .value = try std.fmt.allocPrint(a, "{d}", .{m.hooks.socket.address.getPort()}) },
        });
        if (code) |c| try out.append(a, .{ .name = "GASHO_CODE", .value = c });
        try out.appendSlice(a, more);
        return out.items;
    }

    fn run(m: *Fresh, program: []const u8, args: []const []const u8, code: ?[]const u8) !Output {
        const a = m.a_();
        const argv = try a.alloc([]const u8, args.len + 1);
        argv[0] = program;
        @memcpy(argv[1..], args);
        return output(a, m.dir, .{ .argv = argv, .env = try m.env(code, &.{}) });
    }

    fn daemon(m: *Fresh, args: []const []const u8, code: ?[]const u8) !Output {
        return m.run(m.program, args, code);
    }

    /// `curl … | sh -s -- args…`, with a release of this build's gasho-daemon to download. The gasho-daemon in its
    /// tarball writes its arguments to `args` and goes on as this build's, which has what a release has beside it.
    fn installSh(m: *Fresh, args: []const []const u8, code: ?[]const u8) !Output {
        const a = m.a_();
        try fs.makeDirs(io, try m.at("release/claude-plugin"), 0o755);
        try util.writeProgram(io, try m.at("release/gasho-terminal-host"), "#!/bin/sh\n");
        const program = try m.at("release/gasho-daemon");
        try Io.Dir.cwd().copyFile(m.program, .cwd(), program, io, .{});
        try fs.setMode(io, program, 0o755);
        try fs.makeDirs(io, try m.at("packed"), 0o755);
        try util.writeProgram(io, try m.at("packed/gasho-daemon"), try std.fmt.allocPrint(a, "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{s}'\nexec '{s}' \"$@\"\n", .{ try m.at("args"), program }));
        const tarball = try m.at("gasho-daemon.tar.gz");
        const packed_ = try m.run("/usr/bin/tar", &.{ "-czf", tarball, "-C", try m.at("packed"), "gasho-daemon" }, null);
        try expectOk(packed_);
        const bytes = try fs.readFile(a, io, tarball);
        var sum: [32]u8 = undefined;
        std.crypto.hash.sha2.Sha256.hash(bytes, &sum, .{});
        const sha = std.fmt.bytesToHex(sum, .lower);
        try fs.makeDirs(io, try m.at("releases/1.0.0"), 0o755);
        var script = try std.mem.replaceOwned(u8, a, try fs.readFile(a, io, "../scripts/install.sh"), "@VERSION@", "1.0.0");
        for ([_][2][]const u8{ .{ "darwin-arm64", "@SHA256_DARWIN_ARM64@" }, .{ "linux-x64", "@SHA256_LINUX_X64@" } }) |x| {
            const file = try m.at(try std.fmt.allocPrint(a, "releases/1.0.0/gasho-daemon-{s}.tar.gz", .{x[0]}));
            try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = bytes });
            script = try std.mem.replaceOwned(u8, a, script, x[1], &sha);
        }
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = try m.at("install.sh"), .data = script });
        var argv: std.ArrayList([]const u8) = .empty;
        try argv.appendSlice(a, &.{ "/bin/sh", "-s", "--" });
        try argv.appendSlice(a, args);
        const stdin = try Io.Dir.cwd().openFile(io, try m.at("install.sh"), .{});
        defer stdin.close(io);
        return output(a, m.dir, .{
            .argv = argv.items,
            .env = try m.env(code, &.{.{ .name = "GASHO_DAEMON_RELEASES", .value = try std.fmt.allocPrint(a, "file://{s}", .{try m.at("releases")}) }}),
            .stdin_file = stdin,
        });
    }

    /// The service's file and `current`, as `gasho-daemon install` without a registration leaves them.
    fn installedWithoutRegistration(m: *Fresh) !void {
        const root = "home/.local/share/gasho/daemon";
        try fs.makeDirs(io, try m.at(root ++ "/versions/1.0.0"), 0o755);
        try Io.Dir.cwd().symLink(io, "versions/1.0.0", try m.at(root ++ "/current"), .{});
        const service = try m.at(if (macos) "home/Library/LaunchAgents/local.gasho.daemon.plist" else "home/.config/systemd/user/gasho-daemon.service");
        try fs.makeDirs(io, std.fs.path.dirname(service).?, 0o755);
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = service, .data = "" });
    }

    /// The command went well: the Gasho server was asked once, with `code`, and the registration is kept.
    fn registeredWith(m: *Fresh, out: Output, code: []const u8) !void {
        const a = m.a_();
        errdefer std.debug.print("{s}{s}\n", .{ out.stdout, out.stderr });
        try testing.expect(out.ok);
        try testing.expectEqual(1, m.pair.count());
        const asked = try json.parse(a, m.pair.at(0));
        m.pair.clear();
        try testing.expectEqualStrings(code, util.strOf(asked.get("code")) orelse "");
        try testing.expectEqualStrings("machine", util.strOf(asked.get("kind")) orelse "");
        const kept = try json.parse(a, try m.read("home/.config/gasho/daemon.json"));
        try testing.expectEqualStrings("m-1", util.strOf(kept.get("machineId")) orelse "");
        try testing.expectEqualStrings("token-1", util.strOf(kept.get("token")) orelse "");
    }

    /// gasho-daemon started the service manager, and nothing it started had `code`, in its environment or arguments.
    fn nothingStartedHad(m: *Fresh, code: []const u8) !void {
        const started = try m.read("started");
        errdefer std.debug.print("{s}\n", .{started});
        const manager = if (macos) "launchctl GASHO_CODE=unset bootstrap " else "systemctl GASHO_CODE=unset --user restart ";
        var lines = std.mem.tokenizeScalar(u8, started, '\n');
        var managed = false;
        while (lines.next()) |line| {
            if (std.mem.startsWith(u8, line, manager)) managed = true;
            try testing.expect(has(line, " GASHO_CODE=unset ") and !has(line, code));
        }
        try testing.expect(managed);
    }
};

test "install sh registers with the code in gasho code which is in no argument" {
    var m: Fresh = undefined;
    try m.init();
    defer m.deinit();
    const out = try m.installSh(&.{ "--server", m.server }, "K7QX-2M9D");
    try m.registeredWith(out, "K7QX-2M9D");
    try testing.expectEqualStrings(try std.fmt.allocPrint(m.a_(), "install\n--server\n{s}\n", .{m.server}), try m.read("args"));
    try m.nothingStartedHad("K7QX-2M9D");
}

test "register takes the code in gasho code and starts nothing with it" {
    var m: Fresh = undefined;
    try m.init();
    defer m.deinit();
    try m.installedWithoutRegistration();
    const out = try m.daemon(&.{ "register", "--server", m.server }, "K7QX-2M9D");
    try m.registeredWith(out, "K7QX-2M9D");
    try m.nothingStartedHad("K7QX-2M9D");
}

test "a code in an argument registers as before also with another in gasho code" {
    {
        var m: Fresh = undefined;
        try m.init();
        defer m.deinit();
        const args = [_][]const u8{ "--server", m.server, "--code", "K7QX-2M9D", "--name", "box" };
        const out = try m.installSh(&args, null);
        try m.registeredWith(out, "K7QX-2M9D");
        const a = m.a_();
        try testing.expectEqualStrings(try std.fmt.allocPrint(a, "install\n{s}\n", .{try std.mem.join(a, "\n", &args)}), try m.read("args"));
    }
    var m: Fresh = undefined;
    try m.init();
    defer m.deinit();
    try m.installedWithoutRegistration();
    const register = [_][]const u8{ "register", "--server", m.server, "--code", "K7QX-2M9D" };
    try m.registeredWith(try m.daemon(&register, null), "K7QX-2M9D");
    // The argument is the one used, and the other is not handed on.
    try m.registeredWith(try m.daemon(&register, "AAAA-BBBB"), "K7QX-2M9D");
    try m.nothingStartedHad("AAAA-BBBB");
}

test "a code without a server and an empty one register nothing" {
    var m: Fresh = undefined;
    try m.init();
    defer m.deinit();
    const Case = struct { args: []const []const u8, code: ?[]const u8 };
    for ([_]Case{
        .{ .args = &.{"install"}, .code = "K7QX-2M9D" },
        .{ .args = &.{ "install", "--server", m.server }, .code = "" },
        .{ .args = &.{"register"}, .code = "K7QX-2M9D" },
        .{ .args = &.{ "register", "--server", m.server }, .code = "" },
        .{ .args = &.{ "register", "--server", m.server }, .code = null },
    }) |c| {
        const out = try m.daemon(c.args, c.code);
        try testing.expect(!out.ok);
    }
    try testing.expectEqual(0, m.pair.count());
    try testing.expect(!fs.exists(io, try m.at("home/.config")) and !fs.exists(io, try m.at("home/.local")));
}

// gasho-hub, on 7742, answers POST /api/pair. gasho-web, on 7740, answers it with 404.
test "install without a code and doctor tell to register with gasho hub" {
    var m: Fresh = undefined;
    try m.init();
    defer m.deinit();
    var out = try m.installSh(&.{}, null);
    try expectOk(out);
    try expectHas(out.stdout, "gasho-daemon register --server http://<Gasho server>:7742 --code <code>\n");

    out = try m.run(try m.at("home/.local/bin/gasho-daemon"), &.{"doctor"}, null);
    try expectHas(out.stdout, "gasho-daemon register --server http://<Gasho サーバー>:7742 --code <コード>\n");
}

// The environment changes at the start (GASHO_CODE is taken out, daemon.env is put in): what is started after that gets
// it as it then is, as the Rust's children do. `install` starts the service manager so.
test "install starts the service manager with the environment as it is after the code and daemon env" {
    var m: Fresh = undefined;
    try m.init();
    defer m.deinit();
    const a = m.a_();
    const seen = try m.at("seen");
    try util.writeProgram(io, try m.at("bin/systemctl"), try std.fmt.allocPrint(a, "#!/bin/sh\nprintf 'GASHO_CODE=%s FROM_FILE=%s\\n' \"${{GASHO_CODE-unset}}\" \"${{FROM_FILE-unset}}\" >>'{s}'\n", .{seen}));
    try fs.makeDirs(io, try m.at("home/.config/gasho"), 0o755);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try m.at("home/.config/gasho/daemon.env"), .data = "FROM_FILE=yes\n" });
    // An empty code is none: `install` goes on to its end.
    try expectOk(try m.installSh(&.{}, ""));
    // With the service there and no registration, `register` restarts it.
    try fs.makeDirs(io, try m.at("home/.config/systemd/user"), 0o755);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try m.at("home/.config/systemd/user/gasho-daemon.service"), .data = "" });
    try expectOk(try m.daemon(&.{ "register", "--server", m.server }, "K7QX-2M9D"));
    const lines = try m.read("seen");
    if (!macos) {
        try testing.expect(lines.len > 0);
        var each = std.mem.tokenizeScalar(u8, lines, '\n');
        while (each.next()) |line| try testing.expectEqualStrings("GASHO_CODE=unset FROM_FILE=yes", line);
    }
}
