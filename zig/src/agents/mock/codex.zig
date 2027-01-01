// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The mock of Codex's CLI (`gasho-daemon mock-agent codex …`, mock_agents/codex.rs): what gasho-daemon runs of `codex`,
//! and the app-server that `codex app-server daemon start` leaves running, which speaks JSON-RPC over a WebSocket on a
//! Unix socket as Codex's does (codex/rpc.zig, codex/sessions.zig). Its threads are files of its own (scenario.Store) in
//! codex/ of the mocks' folder; it reads and writes nothing of a real Codex.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const proc = @import("../../base/proc.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const unix = @import("../../terminal_host/unix.zig");
const permissions = @import("../../session/permissions.zig");
const codex_map = @import("../../codex/map.zig");
const mcp = @import("../../visual/mcp.zig");
const mock = @import("mock.zig");
const login = @import("login.zig");
const limits = @import("limits.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const orchestration = @import("orchestration.zig");
const Value = json.Value;
const NULL: Value = .null;
const Conversation = scenario.Conversation;
const Turn = scenario.Turn;
const Usage = scenario.Usage;
const Store = scenario.Store;
const Switches = scenario.Switches;
const Account = login.Account;
const Identity = login.Identity;
const OutOfMemory = Allocator.Error;

pub const VERSION = "codex-cli 0.170.0";
const MODEL = "gpt-5.5-codex-mock";
const SOCKET_DIR = "app-server-control";
const SOCKET = "app-server-control.sock";
const PID_FILE = "mock-app-server.pid";
const QUESTION_ID = "q1";

/// The mock's CODEX_HOME: codex/ in the mocks' folder, where its threads are kept for every account, as the folder of
/// an account links to "home"'s threads. CODEX_HOME is followed only for an account's own (login.zig): its login and
/// the socket of its app-server; a real ~/.codex is never read nor written.
pub fn homeDir(a: Allocator) OutOfMemory!?[]const u8 {
    const h = mock.mockHome() orelse return null;
    return try mock.join(a, h, "codex");
}

/// The folder of the account the mock runs for: that of CODEX_HOME when it is one of the mocks' accounts, else
/// homeDir().
fn ownHome(a: Allocator, io: Io) OutOfMemory!?[]const u8 {
    const account = try Account.current(a, io, .codex) orelse return null;
    return try account.folder(a);
}

/// Who `account` is logged in as, if it is: "home" without the mocks' folder (in tests).
fn meOf(a: Allocator, io: Io, account: ?Account) OutOfMemory!?Identity {
    if (account) |x| return x.identity(a, io);
    return login.homeIdentity(.codex);
}

/// Who the account the mock runs for (CODEX_HOME) is logged in as.
fn me(a: Allocator, io: Io) OutOfMemory!?Identity {
    return meOf(a, io, try Account.current(a, io, .codex));
}

/// Where the threads of the mock under `home` are kept.
pub fn storeOf(a: Allocator, home: []const u8) OutOfMemory!Store {
    return .{ .dir = try mock.join(a, home, "mock-threads") };
}

pub fn main(gpa: Allocator, io: Io, args: []const []const u8) i32 {
    return mainFallible(gpa, io, args) catch |e| {
        mock.eprint(io, "{s}\n", .{@errorName(e)});
        return 1;
    };
}

fn mainFallible(gpa: Allocator, io: Io, words: []const []const u8) !i32 {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const is = struct {
        fn f(w: []const []const u8, i: usize, s: []const u8) bool {
            return w.len > i and std.mem.eql(u8, w[i], s);
        }
    }.f;
    if (words.len == 1 and (is(words, 0, "--version") or is(words, 0, "-V"))) {
        mock.print(io, "{s}\n", .{VERSION});
        return 0;
    }
    if (is(words, 0, "login") and is(words, 1, "status")) {
        if (try me(a, io) != null) {
            mock.eprint(io, "Logged in using ChatGPT (mock)\n", .{});
            return 0;
        }
        mock.eprint(io, "Not logged in\n", .{});
        return 1;
    }
    if (is(words, 0, "logout")) {
        if (try Account.current(a, io, .codex)) |account| {
            var why: Why = .{};
            account.logOut(a, io, &why) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => {
                    mock.eprint(io, "{s}\n", .{why.text});
                    return 1;
                },
            };
        }
        mock.eprint(io, "Successfully logged out\n", .{});
        return 0;
    }
    if (words.len == 1 and is(words, 0, "app-server")) return stdioAppServer(gpa, io);
    if (is(words, 0, "app-server") and is(words, 1, "daemon") and is(words, 2, "start")) return daemonStart(a, io);
    if (is(words, 0, "app-server") and is(words, 1, "daemon") and is(words, 2, "stop")) return daemonStop(a, io);
    if (words.len == 4 and is(words, 0, "app-server") and is(words, 1, "serve")) return serve(gpa, io, words[2], words[3]);
    mock.eprint(io, "the mock of codex does not know: {s}\n", .{try std.mem.join(a, " ", words)});
    return 2;
}

fn nowS() i64 {
    return @divTrunc(util.nowMs(), 1000);
}

fn rateLimits(a: Allocator, io: Io) OutOfMemory!Value {
    return rateLimitsOf(a, io, try me(a, io));
}

fn rateLimitsOf(a: Allocator, io: Io, who: ?Identity) OutOfMemory!Value {
    var five_hour: u64 = 0;
    var week: u64 = 0;
    if (who) |x| five_hour, week = x.used();
    const now = nowS();
    var resets = now + 3 * 3600;
    if (mock.mockHome()) |h| if (try limits.used(a, io, h, limits.CODEX, util.nowMs())) |u| {
        five_hour = u.percent;
        resets = @divTrunc(u.resets_at, 1000);
    };
    return json.from(a, .{
        .limitId = "codex",
        .limitName = @as(?[]const u8, null),
        .primary = .{ .usedPercent = five_hour, .windowDurationMins = @as(i64, 300), .resetsAt = resets },
        .secondary = .{ .usedPercent = week, .windowDurationMins = @as(i64, 10080), .resetsAt = now + 3 * 86400 },
        .credits = @as(?[]const u8, null),
        .planType = if (who) |x| x.plan else null,
    });
}

fn rateLimitsRead(a: Allocator, io: Io, who: ?Identity) OutOfMemory!Value {
    const snap = try rateLimitsOf(a, io, who);
    return json.from(a, .{ .rateLimits = snap, .rateLimitsByLimitId = .{ .codex = snap } });
}

fn accountValue(a: Allocator, who: ?Identity) OutOfMemory!Value {
    if (who) |x| return json.from(a, .{
        .account = .{ .type = "chatgpt", .email = x.email, .planType = x.plan },
        .requiresOpenaiAuth = false,
    });
    return json.from(a, .{ .account = NULL, .requiresOpenaiAuth = true });
}

/// How long a login with a device code waits before it ends by itself, as if the person had entered the code: 40 times
/// pace(), 6 seconds with the default.
pub fn loginWait() Io.Duration {
    if (builtin.is_test) return .fromMilliseconds(100);
    return .fromNanoseconds(scenario.pace().nanoseconds * 40);
}

/// The device code a login shows, from its id.
fn userCode(a: Allocator, id: []const u8) OutOfMemory![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(a, "MOCK-");
    var taken: usize = 0;
    for (id) |c| {
        if (taken == 4) break;
        if (std.ascii.isHex(c)) {
            try out.append(a, std.ascii.toUpper(c));
            taken += 1;
        }
    }
    return out.items;
}

// ---- the app-server on stdio ----

/// The app-server on stdio, reading `input` and writing `out`, for an account ("home" without one): what
/// gasho-daemon reads of an account and its login with a device code (accounts/stdio_rpc.rs).
pub const Stdio = struct {
    gpa: Allocator,
    io: Io,
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    out: *Io.Writer,
    who: ?Account,
    /// The logins under way, by id, each with whether it was given up.
    logins: std.array_hash_map.String(*std.atomic.Value(bool)) = .empty,
    threads: std.ArrayList(std.Thread) = .empty,

    pub fn init(gpa: Allocator, io: Io, out: *Io.Writer, who: ?Account) Stdio {
        return .{ .gpa = gpa, .io = io, .arena = .init(gpa), .out = out, .who = who };
    }

    /// Waits for the logins under way to end.
    pub fn join(s: *Stdio) void {
        for (s.threads.items) |t| t.join();
        s.threads.clearRetainingCapacity();
    }

    pub fn deinit(s: *Stdio) void {
        s.join();
        s.threads.deinit(s.gpa);
        s.arena.deinit();
    }

    /// Writes `v` as a line; false when nobody reads.
    fn write(s: *Stdio, a: Allocator, v: Value) OutOfMemory!bool {
        const text = try json.stringifyAlloc(a, v);
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        s.out.print("{s}\n", .{text}) catch return false;
        s.out.flush() catch return false;
        return true;
    }

    pub fn run(s: *Stdio, input: *Io.Reader) OutOfMemory!void {
        var line: Io.Writer.Allocating = .init(s.gpa);
        defer line.deinit();
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        while (true) {
            _ = arena.reset(.retain_capacity);
            const a = arena.allocator();
            line.clearRetainingCapacity();
            _ = input.streamDelimiterEnding(&line.writer, '\n') catch |e| switch (e) {
                error.ReadFailed => break,
                error.WriteFailed => return error.OutOfMemory,
            };
            const ended = (input.peekByte() catch null) == null;
            if (!ended) input.toss(1);
            if (ended and line.written().len == 0) break;
            var text = line.written();
            if (std.mem.endsWith(u8, text, "\r")) text = text[0 .. text.len - 1];
            if (!std.unicode.utf8ValidateSlice(text)) break;
            if (!try s.one(a, text)) break;
        }
    }

    fn one(s: *Stdio, a: Allocator, text: []const u8) OutOfMemory!bool {
        const v = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return true,
        };
        const id = v.get("id") orelse return true;
        const method = Value.asString(v.get("method")) orelse return true;
        const params = v.get("params") orelse NULL;
        const eq = std.mem.eql;
        const answer: Value = if (eq(u8, method, "initialize"))
            try json.from(a, .{ .id = id, .result = .{ .userAgent = "codex-mock" } })
        else if (eq(u8, method, "account/read"))
            try json.from(a, .{ .id = id, .result = try accountValue(a, try meOf(a, s.io, s.who)) })
        else if (eq(u8, method, "account/rateLimits/read"))
            try json.from(a, .{ .id = id, .result = try rateLimitsRead(a, s.io, try meOf(a, s.io, s.who)) })
        else if (eq(u8, method, "account/login/start") and eq(u8, Value.asString(params.get("type")) orelse "", "chatgptDeviceCode")) {
            const kept = s.arena.allocator();
            const login_id = try permissions.randomUuid(kept, s.io);
            const cancelled = try kept.create(std.atomic.Value(bool));
            cancelled.* = .init(false);
            try s.logins.put(kept, login_id, cancelled);
            const started = try json.from(a, .{ .id = id, .result = .{
                .type = "chatgptDeviceCode",
                .loginId = login_id,
                .verificationUrl = try login.loginPage(a, .codex),
                .userCode = try userCode(a, login_id),
            } });
            if (!try s.write(a, started)) return false;
            if (std.Thread.spawn(.{}, loginEnds, .{ s, login_id, cancelled })) |t| {
                try s.threads.append(s.gpa, t);
            } else |_| {}
            return true;
        } else if (eq(u8, method, "account/login/cancel")) answer: {
            const login_id = Value.asString(params.get("loginId")) orelse "";
            if (s.logins.fetchSwapRemove(login_id)) |kv| {
                kv.value.store(true, .seq_cst);
                break :answer try json.from(a, .{ .id = id, .result = .{ .status = "canceled" } });
            }
            break :answer try json.from(a, .{ .id = id, .result = .{ .status = "notFound" } });
        } else try json.from(a, .{ .id = id, .@"error" = .{
            .code = @as(i64, -32601),
            .message = try std.fmt.allocPrint(a, "the mock does not do {s}", .{method}),
        } });
        return s.write(a, answer);
    }

    fn loginEnds(s: *Stdio, login_id: []const u8, cancelled: *std.atomic.Value(bool)) void {
        s.loginEndsFallible(login_id, cancelled) catch {};
    }

    fn loginEndsFallible(s: *Stdio, login_id: []const u8, cancelled: *std.atomic.Value(bool)) !void {
        s.io.sleep(loginWait(), .awake) catch {};
        if (cancelled.load(.seq_cst)) return;
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        var failure: ?[]const u8 = null;
        if (s.who) |account| {
            if (account.logIn(a, s.io, &why)) |_| {} else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => failure = why.text,
            }
        } else failure = "the mock has no folder";
        const done = try json.from(a, .{ .loginId = login_id, .success = failure == null, .@"error" = failure });
        _ = try s.write(a, try json.from(a, .{ .method = "account/login/completed", .params = done }));
    }
};

/// `codex app-server` on stdio, for the account of CODEX_HOME.
fn stdioAppServer(gpa: Allocator, io: Io) !i32 {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const who = try Account.current(arena.allocator(), io, .codex);
    var in_buf: [4096]u8 = undefined;
    var reader = Io.File.stdin().readerStreaming(io, &in_buf);
    var out_buf: [4096]u8 = undefined;
    var writer = Io.File.stdout().writerStreaming(io, &out_buf);
    var server: Stdio = .init(gpa, io, &writer.interface, who);
    try server.run(&reader.interface);
    // The logins under way end with the process.
    std.process.exit(0);
}

// ---- the app-server as a daemon ----

/// Where the app-server of `home` listens: in it as Codex's does, or, when that path is too long for a Unix socket
/// (108 bytes), in a folder of its own under XDG_RUNTIME_DIR (else /tmp) named after `home`.
pub fn socketOf(a: Allocator, home: []const u8) OutOfMemory![]const u8 {
    const socket = try mock.join(a, try mock.join(a, home, SOCKET_DIR), SOCKET);
    if (socket.len <= 100) return socket;
    // FNV-1a of the folder, for a short name that stays the same.
    var hash: u64 = 0xcbf29ce484222325;
    for (home) |b| hash = (hash ^ b) *% 0x100000001b3;
    const runtime = util.getenv("XDG_RUNTIME_DIR");
    const base: []const u8 = if (runtime != null and runtime.?.len > 0) runtime.? else "/tmp";
    return mock.join(a, try mock.join(a, base, try std.fmt.allocPrint(a, "gasho-mock-codex-{x:0>16}", .{hash})), SOCKET);
}

fn connects(socket: []const u8) bool {
    const fd = unix.connect(socket, null) catch return false;
    unix.close(fd);
    return true;
}

/// `codex app-server daemon start`: starts the app-server apart from this process unless it runs, and says where its
/// socket is, as a line of JSON.
fn daemonStart(a: Allocator, io: Io) !i32 {
    const home = try ownHome(a, io) orelse {
        mock.eprint(io, "the mock of codex has no CODEX_HOME\n", .{});
        return 1;
    };
    const socket = try socketOf(a, home);
    if (connects(socket)) {
        mock.print(io, "{s}\n", .{try json.stringifyAlloc(a, try json.from(a, .{ .status = "alreadyRunning", .socketPath = socket }))});
        return 0;
    }
    const exe = std.process.executablePathAlloc(io, a) catch |e| {
        mock.eprint(io, "{s}\n", .{@errorName(e)});
        return 1;
    };
    var child = proc.spawn(a, io, .{
        .argv = &.{ exe, "mock-agent", "codex", "app-server", "serve", home, socket },
        .stdin = .ignore,
        .stdout = .ignore,
        .stderr = .ignore,
        .own_group = true,
    }) catch |e| {
        mock.eprint(io, "could not start the mock app-server: {s}\n", .{@errorName(e)});
        return 1;
    };
    child.detach(io);
    for (0..100) |_| {
        if (connects(socket)) {
            mock.print(io, "{s}\n", .{try json.stringifyAlloc(a, try json.from(a, .{ .status = "started", .socketPath = socket }))});
            return 0;
        }
        io.sleep(.fromMilliseconds(50), .awake) catch {};
    }
    mock.eprint(io, "the mock app-server did not open {s}\n", .{socket});
    return 1;
}

/// Whether `path` is `dir` or inside it (Path::starts_with).
fn startsWithPath(path: []const u8, dir: []const u8) bool {
    const d = std.mem.trimEnd(u8, dir, "/");
    if (!std.mem.startsWith(u8, path, d)) return false;
    return path.len == d.len or path[d.len] == '/';
}

/// `codex app-server daemon stop`.
fn daemonStop(a: Allocator, io: Io) !i32 {
    const home = try ownHome(a, io) orelse return 0;
    const dir = try mock.join(a, home, SOCKET_DIR);
    const socket = try socketOf(a, home);
    const pid_file = try mock.join(a, dir, PID_FILE);
    if (fs.readText(a, io, pid_file)) |text| {
        if (std.fmt.parseInt(i32, mock.trim(text), 10)) |pid| {
            _ = std.c.kill(pid, .TERM);
        } else |_| {}
    } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
    fs.removeQuietly(io, pid_file);
    fs.removeQuietly(io, socket);
    // The folder of its own a socket of a long path got (socketOf).
    if (std.fs.path.dirname(socket)) |own| {
        if (!startsWithPath(own, home)) Io.Dir.cwd().deleteDir(io, own) catch {};
    }
    mock.print(io, "{s}\n", .{try json.stringifyAlloc(a, try json.from(a, .{ .status = "stopped" }))});
    return 0;
}

fn serve(gpa: Allocator, io: Io, home: []const u8, socket: []const u8) !i32 {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const dir = std.fs.path.dirname(socket) orelse {
        mock.eprint(io, "no folder for the socket\n", .{});
        return 1;
    };
    for ([_][]const u8{ dir, try mock.join(a, home, SOCKET_DIR) }) |d| {
        fs.makeDirs(io, d, 0o777) catch |e| {
            mock.eprint(io, "{s}: {s}\n", .{ d, try why_mod.osError(a, e) });
            return 1;
        };
    }
    fs.removeQuietly(io, socket);
    const address = Io.net.UnixAddress.init(socket) catch |e| {
        mock.eprint(io, "{s}: {s}\n", .{ socket, @errorName(e) });
        return 1;
    };
    var listener = address.listen(io, .{}) catch |e| {
        mock.eprint(io, "{s}: {s}\n", .{ socket, try why_mod.osError(a, e) });
        return 1;
    };
    defer listener.deinit(io);
    const pid_text = try std.fmt.allocPrint(a, "{d}", .{std.c.getpid()});
    fs.write(io, try mock.join(a, try mock.join(a, home, SOCKET_DIR), PID_FILE), pid_text, .{ .mode = 0o666 }) catch {};
    // The threads are "home"'s for every account (homeDir()).
    const server = try Server.create(gpa, io, try storeOf(a, try homeDir(a) orelse home));
    defer server.destroy();
    server.accept(&listener) catch {};
    return 0;
}

/// A question asked of the client, waiting for its answer.
const Slot = struct {
    done: Io.Event = .unset,
    /// The answer as JSON text, in the server's gpa; null when the connection ended first.
    text: ?[]u8 = null,
};

const Conn = struct {
    server: *Server,
    stream: Io.net.Stream,
    refs: std.atomic.Value(u32) = .init(1),
    write_mutex: Io.Mutex = .init,
    writer: Io.net.Stream.Writer = undefined,
    reader: Io.net.Stream.Reader = undefined,
    write_buffer: [16 * 1024]u8 = undefined,
    read_buffer: [16 * 1024]u8 = undefined,
    dead: std.atomic.Value(bool) = .init(false),
    waiting_mutex: Io.Mutex = .init,
    waiting: std.AutoHashMapUnmanaged(u64, *Slot) = .empty,
    next: u64 = 1,

    fn ref(c: *Conn) *Conn {
        _ = c.refs.fetchAdd(1, .seq_cst);
        return c;
    }

    fn unref(c: *Conn) void {
        if (c.refs.fetchSub(1, .seq_cst) != 1) return;
        const s = c.server;
        c.stream.close(s.io);
        c.waiting.deinit(s.gpa);
        s.gpa.destroy(c);
    }

    fn frame(c: *Conn, opcode: u4, payload: []const u8) void {
        const io = c.server.io;
        c.write_mutex.lockUncancelable(io);
        defer c.write_mutex.unlock(io);
        if (c.dead.load(.seq_cst)) return;
        var header: [10]u8 = undefined;
        header[0] = 0x80 | @as(u8, opcode);
        var n: usize = 2;
        if (payload.len < 126) {
            header[1] = @intCast(payload.len);
        } else if (payload.len <= 0xffff) {
            header[1] = 126;
            std.mem.writeInt(u16, header[2..4], @intCast(payload.len), .big);
            n = 4;
        } else {
            header[1] = 127;
            std.mem.writeInt(u64, header[2..10], payload.len, .big);
            n = 10;
        }
        const w = &c.writer.interface;
        write: {
            w.writeAll(header[0..n]) catch break :write;
            w.writeAll(payload) catch break :write;
            w.flush() catch break :write;
            return;
        }
        c.dead.store(true, .seq_cst);
    }

    fn send(c: *Conn, a: Allocator, v: Value) OutOfMemory!void {
        c.frame(0x1, try json.stringifyAlloc(a, v));
    }

    /// Asks the client, and gives its answer (its result, or its error as `{"error": …}`) in `a`; null when the
    /// connection ended first, or `cancel` is set before it answers.
    fn ask(c: *Conn, a: Allocator, method: []const u8, params: Value, cancel: *const std.atomic.Value(bool)) !?Value {
        const s = c.server;
        const io = s.io;
        var slot: Slot = .{};
        var id: u64 = 0;
        {
            c.waiting_mutex.lockUncancelable(io);
            defer c.waiting_mutex.unlock(io);
            if (c.dead.load(.seq_cst)) return null;
            id = c.next;
            c.next += 1;
            try c.waiting.put(s.gpa, id, &slot);
        }
        defer {
            c.waiting_mutex.lockUncancelable(io);
            _ = c.waiting.remove(id);
            c.waiting_mutex.unlock(io);
            if (slot.text) |t| s.gpa.free(t);
        }
        try c.send(a, try json.from(a, .{ .id = id, .method = method, .params = params }));
        while (true) {
            slot.done.waitTimeout(io, .{ .duration = .{ .raw = .fromMilliseconds(20), .clock = .awake } }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => {
                    if (cancel.load(.seq_cst)) return null;
                    continue;
                },
            };
            break;
        }
        const text = slot.text orelse return null;
        return json.parse(a, try a.dupe(u8, text)) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => null,
        };
    }

    fn answered(c: *Conn, a: Allocator, id: u64, v: Value) OutOfMemory!void {
        const s = c.server;
        const r: Value = r: {
            if (v.get("error")) |e| if (e != .null) break :r try json.from(a, .{ .@"error" = e });
            break :r v.get("result") orelse NULL;
        };
        const text = try s.gpa.dupe(u8, try json.stringifyAlloc(a, r));
        c.waiting_mutex.lockUncancelable(s.io);
        defer c.waiting_mutex.unlock(s.io);
        if (c.waiting.fetchRemove(id)) |kv| {
            kv.value.text = text;
            kv.value.done.set(s.io);
        } else s.gpa.free(text);
    }

    /// The connection ended: what waits for an answer gets none.
    fn end(c: *Conn) void {
        const io = c.server.io;
        c.dead.store(true, .seq_cst);
        c.waiting_mutex.lockUncancelable(io);
        defer c.waiting_mutex.unlock(io);
        var it = c.waiting.valueIterator();
        while (it.next()) |slot| slot.*.done.set(io);
        c.waiting.clearRetainingCapacity();
    }
};

const Running = struct {
    turn: []const u8,
    cancel: *std.atomic.Value(bool),
};

/// A turn to start once its turn/start is answered.
const Start = struct {
    thread: []const u8,
    turn: []const u8,
    prompt: []const u8,
    /// The skill "/" named with the message.
    skill: ?[]const u8,
    n: usize,
    cancel: *std.atomic.Value(bool),
};

const Refusal = struct { code: i64, message: []const u8 };

const Answer = union(enum) {
    ok: Value,
    err: Refusal,
    start: struct { result: Value, turn: Start },
};

fn failed(message: []const u8) Answer {
    return .{ .err = .{ .code = -32600, .message = message } };
}

const Loaded = union(enum) { ok: Conversation, err: Refusal };

/// A command left running in the background, by its item's id.
const Left = struct { id: []const u8, background: scenario.Background };

pub const Server = struct {
    gpa: Allocator,
    io: Io,
    /// What lives as long as the server.
    arena: std.heap.ArenaAllocator,
    store: Store,
    /// One writer at a time to the store.
    writing: Io.Mutex = .init,
    conns_mutex: Io.Mutex = .init,
    conns: std.ArrayList(*Conn) = .empty,
    running_mutex: Io.Mutex = .init,
    running: std.array_hash_map.String(Running) = .empty,
    /// Guards screens and switched.
    state_mutex: Io.Mutex = .init,
    /// What gasho-daemon gave each thread for the screen tools (mcp_servers.gasho of thread/start and thread/resume),
    /// while the app-server runs.
    screens: std.array_hash_map.String(screen.ScreenEnv) = .empty,
    /// What thread/settings/update and thread/goal/set switched each thread to, while the app-server runs.
    switched: std.array_hash_map.String(Switches) = .empty,
    group: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, store: Store) OutOfMemory!*Server {
        const s = try gpa.create(Server);
        errdefer gpa.destroy(s);
        s.* = .{ .gpa = gpa, .io = io, .arena = .init(gpa), .store = undefined };
        errdefer s.arena.deinit();
        s.store = .{ .dir = try s.arena.allocator().dupe(u8, store.dir) };
        return s;
    }

    /// Ends the connections and the turns.
    pub fn destroy(s: *Server) void {
        s.group.cancel(s.io);
        s.conns.deinit(s.gpa);
        const gpa = s.gpa;
        s.arena.deinit();
        gpa.destroy(s);
    }

    /// Answers every connection on `listener`.
    pub fn accept(s: *Server, listener: *Io.net.Server) Io.Cancelable!void {
        while (true) {
            const stream = listener.accept(s.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            const c = s.gpa.create(Conn) catch {
                stream.close(s.io);
                continue;
            };
            c.* = .{ .server = s, .stream = stream };
            c.reader = stream.reader(s.io, &c.read_buffer);
            c.writer = stream.writer(s.io, &c.write_buffer);
            s.group.concurrent(s.io, connection, .{ s, c }) catch c.unref();
        }
    }

    fn connection(s: *Server, c: *Conn) Io.Cancelable!void {
        defer c.unref();
        var http: std.http.Server = .init(&c.reader.interface, &c.writer.interface);
        var request = http.receiveHead() catch return;
        const key = switch (request.upgradeRequested()) {
            .websocket => |k| k orelse return,
            else => return,
        };
        var socket = request.respondWebSocket(.{ .key = key }) catch return;
        socket.flush() catch return;
        {
            s.conns_mutex.lockUncancelable(s.io);
            defer s.conns_mutex.unlock(s.io);
            s.conns.append(s.gpa, c) catch return;
        }
        s.readFrames(c) catch {};
        {
            s.conns_mutex.lockUncancelable(s.io);
            defer s.conns_mutex.unlock(s.io);
            if (std.mem.findScalar(*Conn, s.conns.items, c)) |i| _ = s.conns.orderedRemove(i);
        }
        c.end();
        try s.io.checkCancel();
    }

    /// Reads the client's frames until the connection ends (std's server reads only small messages).
    fn readFrames(s: *Server, c: *Conn) !void {
        const r = &c.reader.interface;
        var message: std.ArrayList(u8) = .empty;
        defer message.deinit(s.gpa);
        var kind: u4 = 0;
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        while (true) {
            const head = (try r.takeArray(2)).*;
            const fin = head[0] & 0x80 != 0;
            const opcode: u4 = @truncate(head[0]);
            const len: u64 = switch (head[1] & 0x7f) {
                126 => try r.takeInt(u16, .big),
                127 => try r.takeInt(u64, .big),
                else => |n| n,
            };
            if (len > 64 << 20 or message.items.len + len > 64 << 20) return;
            const mask = (try r.takeArray(4)).*;
            if (opcode >= 8) {
                var control: [125]u8 = undefined;
                if (len > control.len) return;
                const payload = control[0..@intCast(len)];
                try r.readSliceAll(payload);
                for (payload, 0..) |*b, i| b.* ^= mask[i & 3];
                if (opcode == 8) {
                    c.frame(0x8, payload);
                    return;
                }
                if (opcode == 9) c.frame(0xa, payload);
                continue;
            }
            const start = message.items.len;
            try message.resize(s.gpa, start + @as(usize, @intCast(len)));
            const payload = message.items[start..];
            try r.readSliceAll(payload);
            for (payload, 0..) |*b, i| b.* ^= mask[i & 3];
            if (opcode != 0) kind = opcode;
            if (!fin) continue;
            if (kind == 1) {
                _ = arena.reset(.retain_capacity);
                try s.onMessage(arena.allocator(), c, message.items);
            }
            message.clearRetainingCapacity();
        }
    }

    fn onMessage(s: *Server, a: Allocator, c: *Conn, text: []const u8) !void {
        const v = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return,
        };
        const id = v.get("id") orelse return;
        const method = Value.asString(v.get("method")) orelse {
            const n = Value.asU64(id) orelse return;
            return c.answered(a, n, v);
        };
        const params = v.get("params") orelse NULL;
        switch (try s.answer(a, method, params)) {
            .ok => |result| try c.send(a, try json.from(a, .{ .id = id, .result = result })),
            .err => |e| try c.send(a, try json.from(a, .{ .id = id, .@"error" = .{ .code = e.code, .message = e.message } })),
            .start => |x| {
                // The answer goes before what the turn says.
                try c.send(a, try json.from(a, .{ .id = id, .result = x.result }));
                _ = c.ref();
                s.group.concurrent(s.io, runTurn, .{ s, c, x.turn }) catch c.unref();
            },
        }
    }

    fn notify(s: *Server, a: Allocator, method: []const u8, params: anytype) OutOfMemory!void {
        const text = try json.stringifyAlloc(a, try json.from(a, .{ .method = method, .params = try json.from(a, params) }));
        s.conns_mutex.lockUncancelable(s.io);
        defer s.conns_mutex.unlock(s.io);
        for (s.conns.items) |c| c.frame(0x1, text);
    }

    /// The thread `id` was given these for the screen tools (or none) when it was opened.
    fn screenFor(s: *Server, id: []const u8, params: Value) OutOfMemory!void {
        s.state_mutex.lockUncancelable(s.io);
        defer s.state_mutex.unlock(s.io);
        const kept = s.arena.allocator();
        if (screen.ofCodex(params)) |env| {
            try s.screens.put(kept, try kept.dupe(u8, id), .{
                .key = try kept.dupe(u8, env.key),
                .socket = try kept.dupe(u8, env.socket),
                .screen = env.screen,
                .orchestration = env.orchestration,
            });
        } else _ = s.screens.swapRemove(id);
    }

    fn screenOf(s: *Server, id: []const u8) ?screen.ScreenEnv {
        s.state_mutex.lockUncancelable(s.io);
        defer s.state_mutex.unlock(s.io);
        return s.screens.get(id);
    }

    /// What is switched on in the thread.
    fn switches(s: *Server, id: []const u8) Switches {
        s.state_mutex.lockUncancelable(s.io);
        defer s.state_mutex.unlock(s.io);
        const orchestrating = if (s.screens.get(id)) |e| e.orchestration else false;
        var out = s.switched.get(id) orelse Switches{};
        out.fast = out.fast == true;
        out.orchestration = orchestrating;
        return out;
    }

    /// The thread's service tier and mode, as thread/start and the like and thread/settings/updated tell them.
    fn tierAndMode(s: *Server, a: Allocator, id: []const u8) OutOfMemory!struct { []const u8, Value } {
        const on = s.switches(id);
        return .{
            if (on.fast == true) codex_map.FAST_TIER else "default",
            try json.from(a, .{ .mode = @as([]const u8, if (on.plan) "plan" else "default") }),
        };
    }

    const Change = union(enum) {
        plan: bool,
        goal: ?[]const u8,
        settings: struct { tier: ?Value, mode: ?Value },
    };

    fn change(s: *Server, id: []const u8, what: Change) OutOfMemory!void {
        s.state_mutex.lockUncancelable(s.io);
        defer s.state_mutex.unlock(s.io);
        const kept = s.arena.allocator();
        var switched = s.switched.get(id) orelse Switches{};
        switch (what) {
            .plan => |on| switched.plan = on,
            .goal => |g| switched.goal = if (g) |x| try kept.dupe(u8, x) else null,
            .settings => |x| {
                if (x.tier) |t| switched.fast = std.mem.eql(u8, Value.asString(t) orelse "", codex_map.FAST_TIER);
                if (x.mode) |m| switched.plan = std.mem.eql(u8, Value.asString(m) orelse "", "plan");
            },
        }
        const got = try s.switched.getOrPut(kept, id);
        if (!got.found_existing) got.key_ptr.* = try kept.dupe(u8, id);
        got.value_ptr.* = switched;
    }

    /// Switches the thread as `what` says, and tells of its settings.
    fn switchThread(s: *Server, a: Allocator, id: []const u8, what: Change) OutOfMemory!void {
        try s.change(id, what);
        const tier, const mode = try s.tierAndMode(a, id);
        try s.notify(a, "thread/settings/updated", .{ .threadId = id, .threadSettings = .{
            .serviceTier = tier,
            .collaborationMode = mode,
            .approvalPolicy = "on-request",
            .sandboxPolicy = .{ .type = "workspaceWrite" },
        } });
    }

    /// The conversation `id`. As Codex reads one, a turn that has no end and that no app-server works in was
    /// interrupted: its app-server ended before it did.
    pub fn load(s: *Server, a: Allocator, id: []const u8) OutOfMemory!Loaded {
        // Held while the store is read: a turn is in it before it leaves `running`.
        s.running_mutex.lockUncancelable(s.io);
        defer s.running_mutex.unlock(s.io);
        const c = try s.store.load(a, s.io, id) orelse return .{ .err = .{
            .code = -32600,
            .message = try std.fmt.allocPrint(a, "no rollout found for thread id {s}", .{id}),
        } };
        const going_on: ?[]const u8 = if (s.running.get(id)) |r| r.turn else null;
        for (c.turns.items) |*t| {
            if (t.outcome == .inProgress and !(going_on != null and std.mem.eql(u8, going_on.?, t.id))) t.outcome = .interrupted;
        }
        return .{ .ok = c };
    }

    const Update = union(enum) {
        name: ?[]const u8,
        turn: Turn,
        ended: struct { turn: []const u8, item: []const u8, output: []const u8 },
    };

    /// Changes the conversation `id` in the store; false when there is none.
    fn update(s: *Server, a: Allocator, id: []const u8, what: Update) OutOfMemory!bool {
        s.writing.lockUncancelable(s.io);
        defer s.writing.unlock(s.io);
        var c = try s.store.load(a, s.io, id) orelse return false;
        switch (what) {
            .name => |n| c.name = n,
            .turn => |turn| {
                for (c.turns.items) |*t| {
                    if (std.mem.eql(u8, t.id, turn.id)) {
                        t.* = turn;
                        break;
                    }
                } else try c.turns.append(a, turn);
            },
            .ended => |x| for (c.turns.items) |*t| {
                if (!std.mem.eql(u8, t.id, x.turn)) continue;
                for (t.events.items) |*e| switch (e.*) {
                    .command => |*cmd| if (std.mem.eql(u8, cmd.id, x.item)) {
                        cmd.output = x.output;
                        cmd.status = "completed";
                    },
                    else => {},
                };
            },
        }
        c.updated_ms = util.nowMs();
        var why: Why = .{};
        s.store.save(a, s.io, c, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => {},
        };
        return true;
    }

    fn busy(s: *Server, id: []const u8) bool {
        s.running_mutex.lockUncancelable(s.io);
        defer s.running_mutex.unlock(s.io);
        return s.running.contains(id);
    }

    fn threadValue(s: *Server, a: Allocator, c: *const Conversation) OutOfMemory!Value {
        const status_value = if (s.busy(c.id))
            try json.from(a, .{ .type = "active", .activeFlags = .{} })
        else
            try json.from(a, .{ .type = "idle" });
        return json.from(a, .{
            .id = c.id,
            .cwd = c.cwd,
            .name = c.name,
            .preview = try c.preview(a),
            .createdAt = @divTrunc(c.created_ms, 1000),
            .updatedAt = @divTrunc(c.updated_ms, 1000),
            .status = status_value,
            .modelProvider = "openai",
            .source = "appServer",
            .ephemeral = false,
            .path = NULL,
            .turns = .{},
        });
    }

    fn opened(s: *Server, a: Allocator, c: *const Conversation) OutOfMemory!Value {
        const tier, const mode = try s.tierAndMode(a, c.id);
        return json.from(a, .{
            .thread = try s.threadValue(a, c),
            .model = c.model orelse MODEL,
            .reasoningEffort = c.effort orelse "medium",
            // Codex's own in a folder it trusts: how far a session's subtasks may go (orchestration/access.rs).
            .approvalPolicy = "on-request",
            .sandbox = .{ .type = "workspaceWrite" },
            .serviceTier = tier,
            .collaborationMode = mode,
            .cwd = c.cwd,
        });
    }

    fn save(s: *Server, a: Allocator, c: Conversation) OutOfMemory!?Answer {
        var why: Why = .{};
        s.store.save(a, s.io, c, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return failed(why.text),
        };
        return null;
    }

    fn answer(s: *Server, a: Allocator, method: []const u8, params: Value) !Answer {
        const str = struct {
            fn f(v: Value, k: []const u8) ?[]const u8 {
                return Value.asString(v.get(k));
            }
        }.f;
        const eq = struct {
            fn f(x: []const u8, y: []const u8) bool {
                return std.mem.eql(u8, x, y);
            }
        }.f;
        const count = struct {
            fn f(v: Value, k: []const u8, default: usize) usize {
                return @intCast(@min(Value.asU64(v.get(k)) orelse default, std.math.maxInt(u32)));
            }
            fn cursor(v: Value) usize {
                return std.fmt.parseInt(usize, Value.asString(v.get("cursor")) orelse return 0, 10) catch 0;
            }
        };
        const no_thread = failed("no threadId");
        if (eq(method, "initialize")) return .{ .ok = try json.from(a, .{ .userAgent = "codex-mock" }) };
        if (eq(method, "config/read")) return .{ .ok = try json.from(a, .{ .config = .{ .model = MODEL } }) };
        if (eq(method, "model/list")) return .{ .ok = try json.from(a, .{
            .data = .{.{
                .id = MODEL,
                .model = MODEL,
                .displayName = "GPT-5.5 Codex (mock)",
                .description = "The mock's only model",
                .supportedReasoningEfforts = .{
                    .{ .reasoningEffort = "low" },
                    .{ .reasoningEffort = "medium" },
                    .{ .reasoningEffort = "high" },
                },
                .defaultReasoningEffort = "medium",
                .isDefault = true,
                .hidden = false,
                .serviceTiers = .{.{ .id = codex_map.FAST_TIER, .name = "Fast", .description = "The mock's: nothing is faster" }},
            }},
            .nextCursor = NULL,
        }) };
        if (eq(method, "account/read")) return .{ .ok = try accountValue(a, try me(a, s.io)) };
        if (eq(method, "account/rateLimits/read")) return .{ .ok = try rateLimitsRead(a, s.io, try me(a, s.io)) };
        if (eq(method, "skills/list")) return .{ .ok = try skillsList(a, scenario.all(), params) };
        if (eq(method, "thread/start")) {
            const cwd = str(params, "cwd") orelse "/";
            var c: Conversation = .new(try permissions.randomUuid(a, s.io), cwd, util.nowMs());
            c.model = str(params, "model");
            c.effort = if (params.get("config")) |config| str(config, "model_reasoning_effort") else null;
            if (try s.save(a, c)) |refused| return refused;
            try s.screenFor(c.id, params);
            return .{ .ok = try s.opened(a, &c) };
        }
        if (eq(method, "thread/resume") or eq(method, "thread/read") or eq(method, "thread/fork")) {
            const id = str(params, "threadId") orelse return no_thread;
            var c = switch (try s.load(a, id)) {
                .ok => |c| c,
                .err => |e| return .{ .err = e },
            };
            if (eq(method, "thread/fork")) {
                c.id = try permissions.randomUuid(a, s.io);
                c.name = null;
                c.created_ms = util.nowMs();
                c.updated_ms = c.created_ms;
                // The turns go with the fork, as Codex copies the rollout.
                if (try s.save(a, c)) |refused| return refused;
            }
            if (!eq(method, "thread/read")) try s.screenFor(c.id, params);
            return .{ .ok = try s.opened(a, &c) };
        }
        if (eq(method, "thread/name/set")) {
            const id = str(params, "threadId") orelse return no_thread;
            const name = str(params, "name");
            if (!try s.update(a, id, .{ .name = name })) return failed("no such thread");
            try s.notify(a, "thread/name/updated", .{ .threadId = id, .threadName = name });
            return .{ .ok = json.empty_object };
        }
        if (eq(method, "thread/settings/update")) {
            const id = str(params, "threadId") orelse return no_thread;
            try s.switchThread(a, id, .{ .settings = .{
                .tier = params.get("serviceTier"),
                .mode = if (params.get("collaborationMode")) |m| m.get("mode") else null,
            } });
            return .{ .ok = json.empty_object };
        }
        if (eq(method, "thread/goal/set")) {
            const id = str(params, "threadId") orelse return no_thread;
            try s.change(id, .{ .goal = str(params, "objective") });
            return .{ .ok = json.empty_object };
        }
        if (eq(method, "thread/unsubscribe") or eq(method, "thread/inject_items") or
            eq(method, "thread/shellCommand") or eq(method, "thread/compact/start"))
            return .{ .ok = json.empty_object };
        if (eq(method, "thread/list")) {
            const cwd = str(params, "cwd");
            const limit = count.f(params, "limit", 50);
            const from = count.cursor(params);
            var all: std.ArrayList(Conversation) = .empty;
            for (try s.store.all(a, s.io)) |c| {
                if (cwd == null or eq(c.cwd, cwd.?)) try all.append(a, c);
            }
            var page: json.Array = .empty;
            var i = from;
            while (i < all.items.len and i - from < limit) : (i += 1) try page.append(a, try s.threadValue(a, &all.items[i]));
            return .{ .ok = try pageValue(a, page, from, limit, all.items.len) };
        }
        if (eq(method, "thread/turns/list")) {
            const id = str(params, "threadId") orelse return no_thread;
            const c = switch (try s.load(a, id)) {
                .ok => |c| c,
                .err => |e| return .{ .err = e },
            };
            const desc = eq(str(params, "sortDirection") orelse "", "desc");
            const view = str(params, "itemsView") orelse "";
            const with_items = eq(view, "summary") or eq(view, "full");
            const limit = count.f(params, "limit", 100);
            const from = count.cursor(params);
            const len = c.turns.items.len;
            var page: json.Array = .empty;
            var i = from;
            while (i < len and i - from < limit) : (i += 1) {
                const t = &c.turns.items[if (desc) len - 1 - i else i];
                try page.append(a, try turnJson(a, t, c.cwd, with_items));
            }
            return .{ .ok = try pageValue(a, page, from, limit, len) };
        }
        if (eq(method, "thread/items/list")) {
            const id = str(params, "threadId") orelse return no_thread;
            const c = switch (try s.load(a, id)) {
                .ok => |c| c,
                .err => |e| return .{ .err = e },
            };
            const limit = count.f(params, "limit", 200);
            const from = count.cursor(params);
            var all: std.ArrayList(Value) = .empty;
            for (c.turns.items) |*t| {
                for (try itemsOf(a, t, c.cwd)) |item| try all.append(a, try json.from(a, .{ .turnId = t.id, .item = item }));
            }
            var page: json.Array = .empty;
            var i = from;
            while (i < all.items.len and i - from < limit) : (i += 1) try page.append(a, all.items[i]);
            return .{ .ok = try pageValue(a, page, from, limit, all.items.len) };
        }
        if (eq(method, "turn/start")) {
            const id = str(params, "threadId") orelse return no_thread;
            const c = switch (try s.load(a, id)) {
                .ok => |c| c,
                .err => |e| return .{ .err = e },
            };
            if (s.busy(id)) return failed("a turn is running");
            const input = Value.asArray(params.get("input")) orelse &.{};
            var texts: std.ArrayList([]const u8) = .empty;
            for (input) |i| if (str(i, "text")) |t| try texts.append(a, t);
            // The skill "/" named, as gasho-daemon gives it with the text (codex_map.rs, skill_input).
            const skill: ?[]const u8 = for (input) |i| {
                if (eq(str(i, "type") orelse "", "skill")) break str(i, "name");
            } else null;
            const kept = s.arena.allocator();
            const uuid = try permissions.randomUuid(a, s.io);
            const start: Start = .{
                .thread = try kept.dupe(u8, id),
                .turn = try std.fmt.allocPrint(kept, "turn-{s}", .{uuid[0..8]}),
                .prompt = try kept.dupe(u8, try std.mem.join(a, "\n", texts.items)),
                .skill = if (skill) |x| try kept.dupe(u8, x) else null,
                .n = c.turns.items.len,
                .cancel = try kept.create(std.atomic.Value(bool)),
            };
            start.cancel.* = .init(false);
            {
                s.running_mutex.lockUncancelable(s.io);
                defer s.running_mutex.unlock(s.io);
                try s.running.put(kept, start.thread, .{ .turn = start.turn, .cancel = start.cancel });
            }
            return .{ .start = .{
                .result = try json.from(a, .{ .turn = .{ .id = start.turn, .status = "inProgress", .items = .{}, .@"error" = NULL } }),
                .turn = start,
            } };
        }
        if (eq(method, "turn/interrupt")) {
            const id = str(params, "threadId") orelse return no_thread;
            s.running_mutex.lockUncancelable(s.io);
            defer s.running_mutex.unlock(s.io);
            if (s.running.get(id)) |r| {
                const wanted = str(params, "turnId");
                if (wanted == null or eq(wanted.?, r.turn)) r.cancel.store(true, .seq_cst);
            }
            return .{ .ok = json.empty_object };
        }
        return .{ .err = .{ .code = -32601, .message = try std.fmt.allocPrint(a, "the mock does not do {s}", .{method}) } };
    }

    fn status(s: *Server, a: Allocator, thread: []const u8, kind: []const u8, flags: ?[]const []const u8) OutOfMemory!void {
        const value = if (flags) |f|
            try json.from(a, .{ .type = kind, .activeFlags = f })
        else
            try json.from(a, .{ .type = kind });
        try s.notify(a, "thread/status/changed", .{ .threadId = thread, .status = value });
    }

    fn runTurn(s: *Server, c: *Conn, start: Start) Io.Cancelable!void {
        defer c.unref();
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        var work: Work = .{ .s = s, .c = c, .a = arena.allocator(), .start = start, .turn = undefined, .cwd = "" };
        work.run() catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }

    /// Ends the commands that a turn left running in the background, one after another, each after backgroundTime():
    /// their items end, as Codex ends them once their turn has ended.
    fn endBackground(s: *Server, a: Allocator, thread: []const u8, turn_id: []const u8, cwd: []const u8, left: []const Left) !void {
        for (left) |x| {
            try scenario.timerSleep(s.io, scenario.backgroundTime());
            _ = try s.update(a, thread, .{ .ended = .{ .turn = turn_id, .item = x.id, .output = x.background.output } });
            const done = try commandItem(a, x.id, x.background.command, cwd, x.background.output, "completed");
            try s.notify(a, "item/completed", .{ .threadId = thread, .turnId = turn_id, .item = done });
        }
    }
};

fn pageValue(a: Allocator, page: json.Array, from: usize, limit: usize, len: usize) OutOfMemory!Value {
    const next: ?[]const u8 = if (from +| limit < len) try std.fmt.allocPrint(a, "{d}", .{from + limit}) else null;
    return json.from(a, .{ .data = Value{ .array = page }, .nextCursor = next });
}

/// A turn as the app-server runs it.
const Work = struct {
    s: *Server,
    c: *Conn,
    a: Allocator,
    start: Start,
    turn: Turn,
    cwd: []const u8,

    /// The id of the item the next event is.
    fn itemId(w: *Work) OutOfMemory![]const u8 {
        return std.fmt.allocPrint(w.a, "{s}-{d}", .{ w.turn.id, w.turn.events.items.len });
    }

    fn item(w: *Work, method: []const u8, v: Value) OutOfMemory!void {
        try w.s.notify(w.a, method, .{ .threadId = w.start.thread, .turnId = w.start.turn, .item = v });
    }

    /// Tells that the last item has ended.
    fn completed(w: *Work) OutOfMemory!void {
        const items = try itemsOf(w.a, &w.turn, w.cwd);
        try w.item("item/completed", items[items.len - 1]);
    }

    /// A text that ends the turn's work.
    fn say(w: *Work, text: []const u8) OutOfMemory!void {
        try w.turn.events.append(w.a, .{ .text = .{ .id = try w.itemId(), .text = text } });
        try w.completed();
    }

    fn save(w: *Work) OutOfMemory!void {
        _ = try w.s.update(w.a, w.start.thread, .{ .turn = w.turn });
    }

    fn run(w: *Work) !void {
        const s = w.s;
        const a = w.a;
        const io = s.io;
        const thread = w.start.thread;
        const turn_id = w.start.turn;
        const cancel = w.start.cancel;
        w.cwd = if (try s.store.load(a, io, thread)) |c| c.cwd else "";
        const cwd = w.cwd;
        const reply = try scenario.replyTo(a, w.start.prompt, w.start.skill, w.start.n, .codex);
        w.turn = .{
            .id = turn_id,
            .prompt = w.start.prompt,
            .outcome = .inProgress,
            .usage = reply.usage,
            .started_ms = util.nowMs(),
        };
        try w.save();
        try s.status(a, thread, "active", &.{});
        try s.notify(a, "turn/started", .{ .threadId = thread, .turn = .{ .id = turn_id, .status = "inProgress", .items = .{}, .@"error" = NULL } });
        const user = try userItem(a, &w.turn);
        try w.item("item/started", user);
        try w.item("item/completed", user);
        const pace = scenario.pace();
        var outcome: scenario.Outcome = .completed;
        var answer: ?[]const u8 = null;
        var giving: orchestration.Giving = .init(a);
        // The commands left running in the background.
        var left: std.ArrayList(Left) = .empty;
        steps: for (reply.steps) |step| {
            try scenario.timerSleep(io, pace);
            if (cancel.load(.seq_cst)) {
                outcome = .interrupted;
                break;
            }
            switch (step) {
                .text => |raw| {
                    const told = try giving.told(a, try scenario.answered(a, raw, answer));
                    const text = try s.switches(thread).told(a, told);
                    const id = try w.itemId();
                    try w.item("item/started", try json.from(a, .{ .type = "agentMessage", .id = id, .text = "" }));
                    for (try scenario.pieces(a, text)) |piece| {
                        try s.notify(a, "item/agentMessage/delta", .{ .threadId = thread, .turnId = turn_id, .itemId = id, .delta = piece });
                        try scenario.timerSleep(io, .fromNanoseconds(@divTrunc(pace.nanoseconds, 3)));
                    }
                    try w.turn.events.append(a, .{ .text = .{ .id = id, .text = text } });
                    try w.completed();
                },
                .command => |x| {
                    const id = try w.itemId();
                    try w.item("item/started", try commandItem(a, id, x.command, cwd, "", "inProgress"));
                    var state: []const u8 = "completed";
                    if (x.ask) {
                        try s.status(a, thread, "active", &.{"waitingOnApproval"});
                        const asked = try json.from(a, .{
                            .threadId = thread,
                            .turnId = turn_id,
                            .itemId = id,
                            .command = x.command,
                            .cwd = cwd,
                            .reason = "見本のファイルを作ります（モック）",
                            .availableDecisions = [_][]const u8{ "accept", "acceptForSession", "decline", "cancel" },
                        });
                        const given = try w.c.ask(a, "item/commandExecution/requestApproval", asked, cancel);
                        try s.status(a, thread, "active", &.{});
                        const allowed = allowed: {
                            const d = (given orelse break :allowed false).get("decision") orelse break :allowed false;
                            break :allowed switch (d) {
                                .string => |t| std.mem.eql(u8, t, "accept") or std.mem.eql(u8, t, "acceptForSession"),
                                .object => true,
                                else => false,
                            };
                        };
                        if (!allowed) state = "declined";
                    }
                    const ran = std.mem.eql(u8, state, "completed");
                    try w.turn.events.append(a, .{ .command = .{ .id = id, .command = x.command, .output = if (ran) x.output else "", .status = state } });
                    try w.completed();
                    if (cancel.load(.seq_cst)) {
                        outcome = .interrupted;
                        break;
                    }
                    if (!ran) {
                        try w.say(scenario.DECLINED_TEXT);
                        break;
                    }
                },
                .wait => |x| {
                    // Run as any command: gasho-daemon reads what the session waits for from the command itself
                    // (daemon/awaiting.rs), as Codex's sandbox keeps the control socket from it.
                    const id = try w.itemId();
                    const command = try scenario.waitCommand(a, x.waits_for, x.then);
                    try w.item("item/started", try commandItem(a, id, command, cwd, "", "inProgress"));
                    try w.turn.events.append(a, .{ .command = .{
                        .id = id,
                        .command = command,
                        .output = try scenario.waitOutput(a, thread, x.waits_for, x.then),
                        .status = "completed",
                    } });
                    try w.completed();
                },
                .question => |q| {
                    const id = try w.itemId();
                    try s.status(a, thread, "active", &.{"waitingOnUserInput"});
                    const asked = try json.from(a, .{ .threadId = thread, .turnId = turn_id, .itemId = id, .questions = .{try questionJson(a, q)} });
                    const replied = try w.c.ask(a, "item/tool/requestUserInput", asked, cancel);
                    try s.status(a, thread, "active", &.{});
                    const given: ?[]const u8 = if (replied) |r| try answerOf(a, r) else null;
                    try w.turn.events.append(a, .{ .question = .{ .id = id, .question = q, .answer = given } });
                    if (cancel.load(.seq_cst)) {
                        outcome = .interrupted;
                        break;
                    }
                    answer = given orelse {
                        try w.say(scenario.UNANSWERED_TEXT);
                        break;
                    };
                },
                .background => |b| {
                    // A command the turn does not wait for: its item has no end in the turn, and gasho-daemon lists it
                    // in the background once the turn has ended (codex_sessions.rs, on_turn_end), until its end.
                    const id = try w.itemId();
                    try w.item("item/started", try commandItem(a, id, b.command, cwd, "", "inProgress"));
                    try w.turn.events.append(a, .{ .command = .{ .id = id, .command = b.command, .output = "", .status = "inProgress" } });
                    try left.append(a, .{ .id = id, .background = b });
                },
                // Only Claude Code's scenarios (scenario.zig).
                .plan, .send_file, .subagent, .automation, .older_page_error => {},
                .image => |rel| {
                    var why: Why = .{};
                    scenario.writeImage(a, io, cwd, rel, &why) catch |e| if (e == error.OutOfMemory) return error.OutOfMemory;
                },
                .tool => |x| {
                    const id = try w.itemId();
                    try w.item("item/started", try mcpItem(a, id, x.name, x.input, null));
                    try w.turn.events.append(a, .{ .tool = .{ .id = id, .name = x.name, .input = x.input, .output = x.output } });
                    try w.completed();
                },
                .call => |x| {
                    const input = try giving.input(x.tool, x.input);
                    const refused = screen.refusedText(x.tool);
                    const env = s.screenOf(thread);
                    if (env == null or !env.?.has(x.tool)) {
                        // Codex has no such tool: the thread was not given it.
                        try w.say(try screen.noToolsText(a, io, x.tool, mock.mockHome()));
                        break;
                    }
                    const id = try w.itemId();
                    try w.item("item/started", try mcpItem(a, id, x.tool, input, null));
                    // As Codex calls it: approved (default_tools_approval_mode), and waited for.
                    const called = try screen.call(a, io, env, x.tool, input) orelse break :steps;
                    try giving.heard(x.tool, called);
                    const done = try screenItem(a, id, x.tool, input, called);
                    try w.turn.events.append(a, .{ .tool = .{
                        .id = id,
                        .name = x.tool,
                        .input = input,
                        .output = try called.text(a),
                        .failed = called.isError(),
                    } });
                    try w.item("item/completed", done);
                    if (called.isError() and !x.may_refuse) {
                        try w.say(refused);
                        break;
                    }
                },
                .plan_mode => |on| try s.switchThread(a, thread, .{ .plan = on }),
                .limit => |l| {
                    const home = mock.mockHome() orelse continue;
                    if (try limits.step(a, io, home, limits.CODEX, l, util.nowMs()) != null) {
                        w.turn.@"error" = limits.CODEX_TEXT;
                        outcome = .failed;
                        break;
                    }
                },
                .fail => |message| {
                    try s.notify(a, "error", .{ .threadId = thread, .turnId = turn_id, .willRetry = false, .@"error" = .{ .message = message } });
                    w.turn.@"error" = message;
                    outcome = .failed;
                    break;
                },
            }
            try w.save();
        }
        w.turn.outcome = outcome;
        w.turn.completed_ms = util.nowMs();
        try w.save();
        const total = if (try s.store.load(a, io, thread)) |c| c.tokens() else w.turn.usage;
        try s.notify(a, "thread/tokenUsage/updated", .{ .threadId = thread, .turnId = turn_id, .tokenUsage = .{
            .total = try tokenJson(a, total),
            .last = try tokenJson(a, w.turn.usage),
            .modelContextWindow = scenario.CONTEXT_WINDOW,
        } });
        try s.notify(a, "account/rateLimits/updated", .{ .rateLimits = try rateLimits(a, io) });
        {
            s.running_mutex.lockUncancelable(io);
            defer s.running_mutex.unlock(io);
            _ = s.running.swapRemove(thread);
        }
        try s.notify(a, "turn/completed", .{ .threadId = thread, .turn = try turnJson(a, &w.turn, cwd, false) });
        try s.status(a, thread, "idle", null);
        if (left.items.len > 0) try s.endBackground(a, thread, turn_id, cwd, left.items);
    }
};

fn tokenJson(a: Allocator, u: Usage) OutOfMemory!Value {
    return json.from(a, .{
        .totalTokens = u.total(),
        .inputTokens = u.input + u.cache_read,
        .cachedInputTokens = u.cache_read,
        .outputTokens = u.output,
        .reasoningOutputTokens = @as(i64, 0),
    });
}

fn turnJson(a: Allocator, t: *const Turn, cwd: []const u8, with_items: bool) OutOfMemory!Value {
    var err: Value = .null;
    if (t.@"error") |m| {
        const info: ?[]const u8 = if (std.mem.eql(u8, m, limits.CODEX_TEXT)) "usageLimitExceeded" else null;
        err = try json.from(a, .{ .message = m, .codexErrorInfo = info });
    }
    var items: json.Array = .empty;
    if (with_items) try items.appendSlice(a, try itemsOf(a, t, cwd));
    return json.from(a, .{
        .id = t.id,
        .status = @tagName(t.outcome),
        .@"error" = err,
        .startedAt = @divTrunc(t.started_ms, 1000),
        .completedAt = if (t.completed_ms) |m| @divTrunc(m, 1000) else @as(?i64, null),
        .items = Value{ .array = items },
    });
}

fn userItem(a: Allocator, t: *const Turn) OutOfMemory!Value {
    return json.from(a, .{
        .type = "userMessage",
        .id = try std.fmt.allocPrint(a, "{s}-user", .{t.id}),
        .startedAtMs = t.started_ms,
        .content = .{.{ .type = "text", .text = t.prompt, .text_elements = .{} }},
    });
}

/// A command as Codex runs it, with a shell: in single quotes, or in double quotes when it has one (codex_map.rs,
/// unwrapped).
pub fn wrapped(a: Allocator, command: []const u8) OutOfMemory![]const u8 {
    if (std.mem.findScalar(u8, command, '\'') == null) return std.fmt.allocPrint(a, "/bin/bash -lc '{s}'", .{command});
    var quoted: std.ArrayList(u8) = .empty;
    for (command) |c| {
        if (c == '"' or c == '\\' or c == '$' or c == '`') try quoted.append(a, '\\');
        try quoted.append(a, c);
    }
    return std.fmt.allocPrint(a, "/bin/bash -lc \"{s}\"", .{quoted.items});
}

pub fn commandItem(a: Allocator, id: []const u8, command: []const u8, cwd: []const u8, output: []const u8, status: []const u8) OutOfMemory!Value {
    const done = !std.mem.eql(u8, status, "inProgress");
    return json.from(a, .{
        .type = "commandExecution",
        .id = id,
        .command = try wrapped(a, command),
        .cwd = cwd,
        .processId = NULL,
        .source = "agent",
        .status = status,
        .commandActions = .{.{ .type = "unknown", .command = command }},
        .aggregatedOutput = if (done) Value{ .string = output } else NULL,
        .exitCode = if (std.mem.eql(u8, status, "completed")) Value{ .int = 0 } else NULL,
        .durationMs = if (done) Value{ .int = 40 } else NULL,
    });
}

/// A call of a tool of Gasho's MCP server, as Codex gives it (mcpToolCall): in progress until it has `output`.
fn mcpItem(a: Allocator, id: []const u8, tool: []const u8, input: Value, output: ?[]const u8) OutOfMemory!Value {
    const result: Value = if (output) |o|
        try json.from(a, .{ .content = .{.{ .type = "text", .text = o }}, .structuredContent = NULL })
    else
        NULL;
    return json.from(a, .{
        .type = "mcpToolCall",
        .id = id,
        .server = mcp.SERVER_NAME,
        .tool = tool,
        .status = @as([]const u8, if (output != null) "completed" else "inProgress"),
        .arguments = input,
        .result = result,
        .@"error" = NULL,
        .durationMs = if (output != null) Value{ .int = 5 } else NULL,
    });
}

/// A call of a screen tool that ended, as Codex gives it: the content the server answered (its screenshot too), and
/// failed when it answered an error.
fn screenItem(a: Allocator, id: []const u8, tool: []const u8, input: Value, called: screen.Called) OutOfMemory!Value {
    var item = try mcpItem(a, id, tool, input, "");
    try json.put(a, &item, "result", try json.from(a, .{ .content = try called.mcpContent(a), .structuredContent = NULL }));
    if (called.isError()) try json.put(a, &item, "status", .{ .string = "failed" });
    return item;
}

/// A question of requestUserInput, as Codex asks it: one, with an answer of the person's own besides the options.
fn questionJson(a: Allocator, q: scenario.Question) OutOfMemory!Value {
    var options: json.Array = .empty;
    for (q.options) |o| try options.append(a, try json.from(a, .{ .label = o.label, .description = o.description }));
    return json.from(a, .{
        .id = QUESTION_ID,
        .header = q.header,
        .question = q.question,
        .isOther = true,
        .isSecret = false,
        .options = Value{ .array = options },
    });
}

/// What the reply to requestUserInput answers (codex_map.rs, reply_of): what was picked and written, joined; null when
/// nothing was (a refusal answers nothing).
fn answerOf(a: Allocator, reply: Value) OutOfMemory!?[]const u8 {
    const answers = reply.get("answers") orelse return null;
    const one = answers.get(QUESTION_ID) orelse return null;
    const list = Value.asArray(one.get("answers")) orelse return null;
    var said: std.ArrayList([]const u8) = .empty;
    for (list) |v| {
        const t = mock.trim(Value.asString(v) orelse continue);
        if (t.len > 0) try said.append(a, t);
    }
    return if (said.items.len > 0) try std.mem.join(a, ", ", said.items) else null;
}

/// A turn's items, as Codex lists them. A question is none: Codex keeps no item of it.
pub fn itemsOf(a: Allocator, t: *const Turn, cwd: []const u8) OutOfMemory![]const Value {
    var items: std.ArrayList(Value) = .empty;
    try items.append(a, try userItem(a, t));
    for (t.events.items) |e| switch (e) {
        .question => {},
        .text => |x| try items.append(a, try json.from(a, .{ .type = "agentMessage", .id = x.id, .text = x.text })),
        .command => |x| try items.append(a, try commandItem(a, x.id, x.command, cwd, x.output, x.status)),
        .tool => |x| {
            var item = try mcpItem(a, x.id, x.name, x.input, x.output);
            if (x.failed) try json.put(a, &item, "status", .{ .string = "failed" });
            try items.append(a, item);
        },
    };
    return items.items;
}

/// What skills/list answers: the scenarios that Codex offers, as skills of the first folder asked for, named as "/"
/// lists them. Their files are not Codex's: nothing reads them.
pub fn skillsList(a: Allocator, scenarios: scenario.Scenarios, params: Value) OutOfMemory!Value {
    const cwds = Value.asArray(params.get("cwds")) orelse &.{};
    const cwd = if (cwds.len > 0) Value.asString(cwds[0]) orelse "/" else "/";
    var skills: json.Array = .empty;
    for (try scenarios.offered(a, .codex)) |sc| {
        const listed = try sc.listed(a);
        try skills.append(a, try json.from(a, .{
            .name = try sc.command(a),
            .description = listed,
            .shortDescription = listed,
            .path = try std.fmt.allocPrint(a, "mock-agents/scenarios/{s}.json", .{sc.id}),
            .scope = "user",
            .enabled = true,
        }));
    }
    return json.from(a, .{ .data = .{.{ .cwd = cwd, .skills = Value{ .array = skills }, .errors = .{} }} });
}

