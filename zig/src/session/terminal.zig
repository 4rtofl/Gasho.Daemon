// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The terminals of the sessions that gasho-daemon starts (terminal.rs). Each session gets a small process of its own
//! that runs Claude Code in a pseudo-terminal and keeps its screen: gasho-terminal-host or, for sessions that the
//! TypeScript gasho-daemon started, its Node.js terminal-host.ts. Both answer the same protocol on a Unix socket in the
//! state folder's terminals/. The terminal is a process apart from the daemon, so it outlives restarts of the daemon;
//! where systemd runs for the user, it also gets a systemd scope of its own. The sessions that gasho-daemon 0.10 and
//! before started run in zellij until they end (Zellij).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const fs = @import("../base/fs.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const log = @import("../base/log.zig").log;
const unix = @import("../terminal_host/unix.zig");
const sync = @import("../terminal_host/sync.zig");
const env_mod = @import("terminal_env.zig");
const screen_read = @import("../visual/screen_read.zig");
pub const Screen = screen_read.Screen;
pub const EnvVar = env_mod.EnvVar;

/// The size of a terminal while nobody is attached: that of zellij's background sessions, which the screen readers know.
pub const terminal_cols: u16 = 50;
pub const terminal_rows: u16 = 50;
/// Between two keys (the host waits this long after each).
const key_gap_ns = 25 * std.time.ns_per_ms;
/// How long a new terminal may take to answer.
const host_start_ns = 10 * std.time.ns_per_s;
/// How long a host that did not answer in host_start_ns may take to end (it gives its program 3 s).
const host_end: Io.Duration = .fromSeconds(5);
/// How long a request may take (the keys of one request take key_gap_ns each on top).
const request_ns = 15 * std.time.ns_per_s;
const short_ns = 5 * std.time.ns_per_s;
/// The pane that `zellij attach --create-background … -- <command>` creates.
const pane = "terminal_0";

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// What starts a session's terminal.
pub const TerminalStart = struct {
    name: []const u8,
    cwd: []const u8,
    file: []const u8,
    args: []const []const u8 = &.{},
    env: []const EnvVar = &.{},
};

/// What a terminal host says about itself.
pub const HostHello = struct {
    name: []const u8,
    /// The program's PID (Claude Code's).
    pid: i64,
    cwd: []const u8,
    started_at: f64,
    /// Set once the program has exited; the host keeps its last screen for a while.
    exited: ?Value = null,
    /// How many have the terminal open (`gasho-daemon attach`). Absent from a host started by an older gasho-daemon.
    viewers: ?i64 = null,
};

/// Why a request to a terminal host failed: `gone` tells a socket nobody listens on (its host died) from a slow host.
pub const Fail = struct {
    /// The socket is not there, or nobody listens on it.
    gone: bool = false,
    message: []const u8 = "",

    fn set(f: *Fail, arena: Allocator, gone: bool, comptime format: []const u8, args: anytype) error{ Failed, OutOfMemory } {
        f.* = .{ .gone = gone, .message = try std.fmt.allocPrint(arena, format, args) };
        return error.Failed;
    }
};

fn errnoIs(e: std.c.E) bool {
    return std.c._errno().* == @backingInt(e);
}

/// Whether the last connect failed because no host has the socket.
fn nobodyListens() bool {
    return errnoIs(.CONNREFUSED) or errnoIs(.NOENT);
}

/// A request to a terminal host (or the daemon's control socket), answered with one line of JSON. What is returned is in
/// `arena`.
pub fn request(arena: Allocator, socket: []const u8, req: Value, timeout_ns: i64, fail: *Fail) error{ Failed, OutOfMemory }!Value {
    const deadline = sync.nowNs() + timeout_ns;
    var buf: [256]u8 = undefined;
    const c = unix.connect(socket, timeout_ns) catch |e| {
        if (e == error.TimedOut) return fail.set(arena, false, "no answer from {s}", .{socket});
        const gone = nobodyListens();
        return fail.set(arena, gone, "{s}: {s}", .{ socket, unix.lastError(&buf) });
    };
    defer unix.close(c);
    const line = try std.fmt.allocPrint(arena, "{s}\n", .{try json.stringifyAlloc(arena, req)});
    unix.setTimeout(c, .write, @max(deadline - sync.nowNs(), 1));
    if (!unix.writeAll(c, line)) {
        if (errnoIs(.AGAIN)) return fail.set(arena, false, "no answer from {s}", .{socket});
        return fail.set(arena, false, "{s}", .{unix.lastError(&buf)});
    }
    var got: std.ArrayList(u8) = .empty;
    var chunk: [4096]u8 = undefined;
    while (std.mem.findScalar(u8, got.items, '\n') == null) {
        const left = deadline - sync.nowNs();
        if (left <= 0) return fail.set(arena, false, "no answer from {s}", .{socket});
        unix.setTimeout(c, .read, left);
        const n = unix.read(c, &chunk) orelse {
            if (errnoIs(.AGAIN)) return fail.set(arena, false, "no answer from {s}", .{socket});
            return fail.set(arena, false, "{s}", .{unix.lastError(&buf)});
        };
        if (n == 0) return fail.set(arena, false, "{s} closed the connection", .{socket});
        try got.appendSlice(arena, chunk[0..n]);
    }
    const first = got.items[0 .. std.mem.findScalar(u8, got.items, '\n').? + 1];
    const res = json.parse(arena, first) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return fail.set(arena, false, "a bad answer from {s}", .{socket}),
    };
    if (Value.asBool(res.get("ok")) == true) return res;
    if (Value.asString(res.get("error"))) |e| return fail.set(arena, false, "{s}", .{e});
    return fail.set(arena, false, "{s} refused the request", .{socket});
}

fn requestOf(arena: Allocator, op: []const u8) Allocator.Error!Value {
    return json.from(arena, .{ .op = op });
}

/// Where the terminals keep their sockets, settings and logs: beside the daemon's registration.
pub fn terminalsDir(arena: Allocator, state_dir: []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, &.{ state_dir, "terminals" });
}

/// The terminal host beside `program` (the real path of this program: through the service's `current`, a terminal would
/// run from the version `current` links to later). It is also the status line's and the hooks' command of the sessions.
pub fn nativeHost(arena: Allocator, program: []const u8) Allocator.Error![]const u8 {
    const dir = std.fs.path.dirname(program) orelse return "gasho-terminal-host";
    return std.fs.path.join(arena, &.{ dir, "gasho-terminal-host" });
}

/// Writes a file only its owner can read (0600), replacing what was there.
pub fn writePrivate(io: Io, file: []const u8, text: []const u8) !void {
    return fs.writePrivate(io, file, text);
}

pub const Named = struct { name: []const u8, hello: HostHello };

/// The terminals of this machine, by name (Terminals of terminal.ts). Every call names the terminal.
pub const Terminals = struct {
    io: Io,
    /// Holds `dir`, `env` and `host`.
    arena: std.heap.ArenaAllocator,
    dir: []const u8,
    env: []const EnvVar,
    host: []const u8,
    /// Held while the two below are found out (once).
    mutex: Io.Mutex = .init,
    /// What systemd-run needs to start user scopes here, or null when it cannot. `scopes_known` once checked.
    scopes: ?[]const []const u8 = null,
    scopes_known: bool = false,
    /// Whether the terminal host runs here.
    host_runs: ?bool = null,

    /// `env` is what the hosts run with; `scopes: false` never puts them in a systemd scope (for tests). The terminals'
    /// sockets are in `dir` (the shells of the folders are kept apart from the sessions').
    pub fn init(gpa: Allocator, io: Io, dir: []const u8, env: []const EnvVar, host: []const u8, scopes: bool) Allocator.Error!Terminals {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        const own_env = try a.alloc(EnvVar, env.len);
        for (own_env, env) |*e, v| e.* = .{ try a.dupe(u8, v[0]), try a.dupe(u8, v[1]) };
        const own_dir = try a.dupe(u8, dir);
        const own_host = try a.dupe(u8, host);
        return .{ .io = io, .arena = arena, .dir = own_dir, .env = own_env, .host = own_host, .scopes_known = !scopes };
    }

    pub fn deinit(t: *Terminals) void {
        t.arena.deinit();
    }

    pub fn socketOf(t: *const Terminals, arena: Allocator, name: []const u8) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, "{s}/{s}.sock", .{ t.dir, name });
    }

    fn fileOf(t: *const Terminals, arena: Allocator, name: []const u8, ext: []const u8) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, "{s}/{s}.{s}", .{ t.dir, name, ext });
    }

    /// Starts `file args…` in `cwd` in a new terminal named `name`, in a systemd scope of its own where the user's
    /// systemd runs. Returns the program's PID once the terminal answers; fails (with the end of its log) if it does
    /// not. A terminal of that name that runs is left as it is, and the start refused.
    pub fn startTerminal(t: *Terminals, arena: Allocator, o: TerminalStart, why: *Why) Error!i64 {
        return t.startSized(arena, o, terminal_cols, terminal_rows, why);
    }

    /// `startTerminal` with the size the terminal has while nobody is attached.
    pub fn startSized(t: *Terminals, arena: Allocator, o: TerminalStart, cols: u16, rows: u16, why: *Why) Error!i64 {
        const io = t.io;
        fs.makeDirs(io, t.dir, 0o700) catch |e| return why.fail(arena, "{s}", .{try osError(arena, e)});
        const socket = try t.socketOf(arena, o.name);
        // Unix sockets take a path of about 100 bytes at most (104 on macOS).
        if (socket.len > 100) return why.fail(arena, "the path of the terminal's socket is too long: {s}", .{socket});
        // Before any of the files is written: they are that terminal's.
        if (unix.connect(socket, short_ns)) |c| {
            unix.close(c);
            return why.fail(arena, "the terminal {s} runs already", .{o.name});
        } else |e| if (e == error.TimedOut or !nobodyListens()) {
            return why.fail(arena, "the terminal {s} runs already", .{o.name});
        }
        var env_object = json.empty_object;
        for (o.env) |v| try json.put(arena, &env_object, v[0], .{ .string = v[1] });
        const config = try json.from(arena, .{
            .name = o.name,
            .cwd = o.cwd,
            .file = o.file,
            .args = o.args,
            .env = env_object,
            .socket = socket,
            .cols = cols,
            .rows = rows,
        });
        const config_file = try t.fileOf(arena, o.name, "json");
        const config_text = try std.fmt.allocPrint(arena, "{s}\n", .{try json.stringifyAlloc(arena, config)});
        writePrivate(io, config_file, config_text) catch |e| return why.fail(arena, "{s}", .{try osError(arena, e)});
        const log_file = try t.fileOf(arena, o.name, "log");
        const log_fd = std.c.open(try arena.dupeSentinel(u8, log_file, 0), .{ .ACCMODE = .WRONLY, .CREAT = true, .APPEND = true, .CLOEXEC = true }, @as(std.c.mode_t, 0o600));
        if (log_fd < 0) {
            var buf: [256]u8 = undefined;
            return why.fail(arena, "{s}", .{unix.lastError(&buf)});
        }
        const out: Io.File = .{ .handle = log_fd, .flags = .{ .nonblocking = false } };
        defer unix.close(log_fd);
        if (!try t.hostRuns(arena)) return why.fail(arena, "the terminal host {s} does not run here", .{t.host});

        var command: std.ArrayList([]const u8) = .empty;
        if (try t.scopeFlags(arena)) |extra| {
            try command.append(arena, "systemd-run");
            try command.appendSlice(arena, try env_mod.scopeArgs(arena, o.name, extra));
        }
        try command.appendSlice(arena, &.{ t.host, config_file });

        var failed: ?[]const u8 = null;
        var child: ?proc.Child = null;
        const env = try arena.alloc(proc.EnvVar, t.env.len);
        for (env, t.env) |*e, v| e.* = .{ .name = v[0], .value = v[1] };
        // A session of its own (`detached` in Node.js), so that it outlives the daemon.
        if (proc.spawn(arena, io, .{
            .argv = command.items,
            .env = env,
            .clear_env = true,
            .new_session = true,
            .stdin = .ignore,
            .stdout = .{ .file = out },
            .stderr = .{ .file = out },
        })) |c| {
            child = c;
        } else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => failed = try osError(arena, e),
        }

        const deadline = sync.nowNs() + host_start_ns;
        while (failed == null and sync.nowNs() < deadline) {
            var fail: Fail = .{};
            if (t.hello(arena, o.name, &fail)) |h| {
                // Not waited for: the host runs on, and is reaped when it ends.
                if (child) |*c| c.detach(io);
                return h.pid;
            } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
            if (child) |*c| if (c.tryWait()) |status| {
                failed = switch (status) {
                    .exited => |code| try std.fmt.allocPrint(arena, "it exited (code {d})", .{code}),
                    .signal => |sig| try std.fmt.allocPrint(arena, "it exited (signal {d})", .{@intFromEnum(sig)}),
                    else => "it exited",
                };
                break;
            };
            try io.sleep(.fromMilliseconds(50), .awake);
        }
        // The end of its log tells why (read before closing it: a host that closes removes its log).
        const text = fs.readText(arena, io, log_file) catch "";
        const tail = lastLines(std.mem.trim(u8, text, " \t\r\n"), 5);
        // The host started here, by its process: what answers under its name may be another.
        if (child) |*c| {
            if (failed == null) {
                c.signal(.TERM);
                if (try c.waitTimeout(io, host_end) == null) {
                    c.signal(.KILL);
                    _ = c.wait(io) catch {};
                }
            }
        }
        for ([_][]const u8{ socket, config_file, log_file }) |f| fs.removeQuietly(io, f);
        return why.fail(arena, "the terminal {s} did not start{s}{s}{s}{s}{s}", .{
            o.name,
            if (failed != null) " (" else "",
            failed orelse "",
            if (failed != null) ")" else "",
            if (tail.len > 0) ":\n" else "",
            tail,
        });
    }

    pub fn hello(t: *const Terminals, arena: Allocator, name: []const u8, fail: *Fail) error{ Failed, OutOfMemory }!HostHello {
        const v = try request(arena, try t.socketOf(arena, name), try requestOf(arena, "hello"), short_ns, fail);
        return .{
            .name = Value.asString(v.get("name")) orelse return fail.set(arena, false, "missing field `name`", .{}),
            .pid = Value.asInt(v.get("pid")) orelse return fail.set(arena, false, "missing field `pid`", .{}),
            .cwd = Value.asString(v.get("cwd")) orelse return fail.set(arena, false, "missing field `cwd`", .{}),
            .started_at = Value.asFloat(v.get("startedAt")) orelse return fail.set(arena, false, "missing field `startedAt`", .{}),
            .exited = if (v.get("exited")) |e| (if (e == .null) null else e) else null,
            .viewers = Value.asInt(v.get("viewers")),
        };
    }

    /// The names of the sockets there are, in order.
    fn names(t: *const Terminals, arena: Allocator) Allocator.Error![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        var dir = Io.Dir.cwd().openDir(t.io, t.dir, .{ .iterate = true }) catch return &.{};
        defer dir.close(t.io);
        var it = dir.iterate();
        while (it.next(t.io) catch null) |e| {
            if (!std.mem.endsWith(u8, e.name, ".sock") or !std.unicode.utf8ValidateSlice(e.name)) continue;
            try out.append(arena, try arena.dupe(u8, e.name[0 .. e.name.len - 5]));
        }
        std.mem.sort([]const u8, out.items, {}, struct {
            fn less(_: void, a: []const u8, b: []const u8) bool {
                return std.mem.lessThan(u8, a, b);
            }
        }.less);
        return out.items;
    }

    /// The terminals that answer, with what each says about itself. A socket that nobody listens on any more (its host
    /// died) is removed; one whose host is only slow to answer is kept.
    pub fn live(t: *const Terminals, arena: Allocator) Allocator.Error![]const Named {
        var out: std.ArrayList(Named) = .empty;
        for (try t.names(arena)) |name| {
            var fail: Fail = .{};
            if (t.hello(arena, name, &fail)) |h| {
                try out.append(arena, .{ .name = name, .hello = h });
            } else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => if (fail.gone) try t.removeLeft(arena, name),
            }
        }
        return out.items;
    }

    /// How many terminals run their program: one whose host is slow to answer is counted, one whose program has exited
    /// is not. All are asked at once, so that several slow ones take no longer than one. The files of the hosts that
    /// died are removed, as `live` does.
    pub fn running(t: *const Terminals, arena: Allocator) Error!usize {
        const list = try t.names(arena);
        const Said = enum { running, exited, gone };
        const said = try arena.alloc(Said, list.len);
        const ask = struct {
            fn f(terminals: *const Terminals, name: []const u8, out: *Said) Io.Cancelable!void {
                var own: std.heap.ArenaAllocator = .init(std.heap.c_allocator);
                defer own.deinit();
                var fail: Fail = .{};
                out.* = .running;
                if (terminals.hello(own.allocator(), name, &fail)) |h| {
                    if (h.exited != null) out.* = .exited;
                } else |_| if (fail.gone) {
                    out.* = .gone;
                }
            }
        }.f;
        var group: Io.Group = .init;
        errdefer group.cancel(t.io);
        for (list, said) |name, *s| group.concurrent(t.io, ask, .{ t, name, s }) catch try ask(t, name, s);
        try group.await(t.io);
        var n: usize = 0;
        for (list, said) |name, s| switch (s) {
            .running => n += 1,
            .exited => {},
            .gone => try t.removeLeft(arena, name),
        };
        return n;
    }

    /// Removes what the host `name`, which died, left behind (its log tells why).
    fn removeLeft(t: *const Terminals, arena: Allocator, name: []const u8) Allocator.Error!void {
        for ([_][]const u8{ "sock", "json" }) |ext| fs.removeQuietly(t.io, try t.fileOf(arena, name, ext));
    }

    pub fn screenOf(t: *const Terminals, arena: Allocator, name: []const u8, why: *Why) Error!Screen {
        var fail: Fail = .{};
        const res = request(arena, try t.socketOf(arena, name), try requestOf(arena, "screen"), request_ns, &fail) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return why.fail(arena, "{s}", .{fail.message}),
        };
        return screen_read.readScreen(arena, Value.asString(res.get("ansi")) orelse "");
    }

    fn send(t: *const Terminals, arena: Allocator, name: []const u8, req: Value, timeout_ns: i64, why: *Why) Error!void {
        var fail: Fail = .{};
        _ = request(arena, try t.socketOf(arena, name), req, timeout_ns, &fail) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return why.fail(arena, "{s}", .{fail.message}),
        };
    }

    pub fn keysTo(t: *const Terminals, arena: Allocator, name: []const u8, keys: []const []const u8, why: *Why) Error!void {
        const req = try json.from(arena, .{ .op = @as([]const u8, "keys"), .keys = keys });
        return t.send(arena, name, req, request_ns + key_gap_ns * @as(i64, @intCast(keys.len)), why);
    }

    pub fn pasteTo(t: *const Terminals, arena: Allocator, name: []const u8, text: []const u8, why: *Why) Error!void {
        const req = try json.from(arena, .{ .op = @as([]const u8, "paste"), .text = text });
        return t.send(arena, name, req, request_ns, why);
    }

    pub fn killTerminal(t: *const Terminals, arena: Allocator, name: []const u8) Allocator.Error!void {
        var fail: Fail = .{};
        _ = request(arena, try t.socketOf(arena, name), try requestOf(arena, "kill"), short_ns, &fail) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => {},
        };
    }

    /// `command` in a systemd user scope of its own (`<name>.scope`) where the terminals get one (inOwnScope of
    /// terminal.ts).
    pub fn inOwnScope(t: *Terminals, arena: Allocator, name: []const u8, command: []const []const u8) Error![]const []const u8 {
        const extra = try t.scopeFlags(arena) orelse return command;
        var out: std.ArrayList([]const u8) = .empty;
        try out.append(arena, "systemd-run");
        try out.appendSlice(arena, try env_mod.scopeArgs(arena, name, extra));
        try out.appendSlice(arena, command);
        return out.items;
    }

    /// How systemd-run starts a user scope here that runs its command as it is given, "$" included: each way is tried on
    /// a command that prints "$$", with --expand-environment=no first, then without it (systemd older than 254). Null
    /// when neither prints it unchanged, or when there is no user manager (macOS): terminals then start without a scope.
    fn scopeFlags(t: *Terminals, arena: Allocator) Error!?[]const []const u8 {
        try t.mutex.lock(t.io);
        defer t.mutex.unlock(t.io);
        if (t.scopes_known) return t.scopes;
        const ways = [_][]const []const u8{ &.{env_mod.no_expansion}, &.{} };
        for (ways) |extra| {
            var args: std.ArrayList([]const u8) = .empty;
            try args.appendSlice(arena, &.{ "--user", "--scope", "--quiet", "--collect" });
            try args.appendSlice(arena, extra);
            try args.appendSlice(arena, &.{ "--", "echo", "$$" });
            var failure: util.RunError = .{};
            const out = util.run(arena, t.io, "systemd-run", args.items, .{ .timeout_ms = 15_000, .env = t.env, .clear_env = true }, &failure) catch |e| switch (e) {
                error.Failed => continue,
                else => |other| return other,
            };
            if (std.mem.eql(u8, std.mem.trim(u8, out, " \t\r\n"), "$$")) {
                t.scopes = if (extra.len == 0) &.{} else &.{env_mod.no_expansion};
                break;
            }
        }
        t.scopes_known = true;
        return t.scopes;
    }

    /// Whether the terminal host runs here: it prints its version (checked once).
    fn hostRuns(t: *Terminals, arena: Allocator) Error!bool {
        try t.mutex.lock(t.io);
        defer t.mutex.unlock(t.io);
        if (t.host_runs) |runs| return runs;
        var failure: util.RunError = .{};
        const runs = if (util.run(arena, t.io, t.host, &.{"--version"}, .{ .timeout_ms = 10_000 }, &failure)) |_| true else |e| switch (e) {
            error.Failed => no: {
                log("the terminal host {s} does not run here ({s})", .{ t.host, failure.message });
                break :no false;
            },
            else => |other| return other,
        };
        t.host_runs = runs;
        return runs;
    }
};

/// The last `n` lines of `text`.
fn lastLines(text: []const u8, n: usize) []const u8 {
    var at = text.len;
    var seen: usize = 0;
    while (at > 0) : (at -= 1) {
        if (text[at - 1] == '\n') {
            seen += 1;
            if (seen == n) break;
        }
    }
    return text[at..];
}

/// Thin wrapper over the zellij CLI, for the sessions that gasho-daemon 0.10 and before started in zellij, until they
/// end. Every call names the session explicitly.
pub const Zellij = struct {
    io: Io,
    env: []const EnvVar,

    fn run(z: *const Zellij, arena: Allocator, args: []const []const u8, why: *Why) Error![]const u8 {
        var failure: util.RunError = .{};
        return util.run(arena, z.io, "zellij", args, .{
            .timeout_ms = 15_000,
            .max_buffer = 4 * 1024 * 1024,
            .env = z.env,
            .clear_env = true,
        }, &failure) catch |e| switch (e) {
            error.Failed => return why.fail(arena, "{s}", .{failure.message}),
            else => |other| return other,
        };
    }

    pub fn available(z: *const Zellij, arena: Allocator) Error!bool {
        var why: Why = .{};
        _ = z.run(arena, &.{"--version"}, &why) catch |e| switch (e) {
            error.Failed => return false,
            else => |other| return other,
        };
        return true;
    }

    /// Names of sessions that are running (not the resurrectable, exited ones).
    pub fn liveSessions(z: *const Zellij, arena: Allocator) Error![]const []const u8 {
        var why: Why = .{};
        const out = z.run(arena, &.{ "list-sessions", "--no-formatting" }, &why) catch |e| switch (e) {
            error.Failed => "",
            else => |other| return other,
        };
        var names: std.ArrayList([]const u8) = .empty;
        var lines = std.mem.splitScalar(u8, out, '\n');
        while (lines.next()) |l| {
            if (std.mem.find(u8, l, "EXITED") != null) continue;
            var words = std.mem.tokenizeAny(u8, l, " \t\r");
            if (words.next()) |w| try names.append(arena, w);
        }
        return names.items;
    }

    pub fn screen(z: *const Zellij, arena: Allocator, session: []const u8, why: *Why) Error!Screen {
        const ansi = try z.run(arena, &.{ "--session", session, "action", "dump-screen", "-p", pane, "--ansi" }, why);
        return screen_read.readScreen(arena, ansi);
    }

    pub fn paste(z: *const Zellij, arena: Allocator, session: []const u8, text: []const u8, why: *Why) Error!void {
        _ = try z.run(arena, &.{ "--session", session, "action", "paste", "-p", pane, text }, why);
    }

    pub fn keys(z: *const Zellij, arena: Allocator, session: []const u8, list: []const []const u8, why: *Why) Error!void {
        var args: std.ArrayList([]const u8) = .empty;
        try args.appendSlice(arena, &.{ "--session", session, "action", "send-keys", "-p", pane });
        try args.appendSlice(arena, list);
        _ = try z.run(arena, args.items, why);
    }

    pub fn kill(z: *const Zellij, arena: Allocator, session: []const u8) Error!void {
        for ([_][]const u8{ "kill-session", "delete-session" }) |cmd| {
            var why: Why = .{};
            _ = z.run(arena, &.{ cmd, session }, &why) catch |e| switch (e) {
                error.Failed => {},
                else => |other| return other,
            };
        }
    }
};

/// The terminals of the sessions Gasho starts, as the daemon uses them (SessionTerminals of terminal.ts). An interface,
/// so that tests can stand in for Claude Code. Every result is in the `arena` given.
pub const SessionTerminal = struct {
    context: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// Starts a new session's terminal; the program's PID.
        start: *const fn (*anyopaque, Allocator, TerminalStart, *Why) Error!i64,
        screen: *const fn (*anyopaque, Allocator, []const u8, *Why) Error!Screen,
        keys: *const fn (*anyopaque, Allocator, []const u8, []const []const u8, *Why) Error!void,
        paste: *const fn (*anyopaque, Allocator, []const u8, []const u8, *Why) Error!void,
        /// Closes the terminal: its program gets SIGHUP (then SIGKILL), and the host ends. Nothing happens if it is gone.
        kill: *const fn (*anyopaque, Allocator, []const u8) Error!void,
        /// The built-in terminals that answer, with what each says about itself.
        live: *const fn (*anyopaque, Allocator) Error![]const Named,
        /// What the built-in terminal says about itself, if it answers.
        hello: *const fn (*anyopaque, Allocator, []const u8) Error!?HostHello,
        /// The zellij sessions that run (none when zellij is not there).
        zellijSessions: *const fn (*anyopaque, Allocator) Error![]const []const u8,
        /// The terminal is a zellij session of gasho-daemon 0.10 or before.
        useZellij: *const fn (*anyopaque, []const u8) Error!void,
        /// The command as it runs in a systemd user scope of its own, where the terminals get one (Codex's app-server,
        /// which must not stop with gasho-daemon's service); as it is elsewhere.
        inOwnScope: *const fn (*anyopaque, Allocator, []const u8, []const []const u8) Error![]const []const u8,
    };

    pub fn start(s: SessionTerminal, arena: Allocator, o: TerminalStart, why: *Why) Error!i64 {
        return s.vtable.start(s.context, arena, o, why);
    }
    pub fn screen(s: SessionTerminal, arena: Allocator, name: []const u8, why: *Why) Error!Screen {
        return s.vtable.screen(s.context, arena, name, why);
    }
    pub fn keys(s: SessionTerminal, arena: Allocator, name: []const u8, list: []const []const u8, why: *Why) Error!void {
        return s.vtable.keys(s.context, arena, name, list, why);
    }
    pub fn paste(s: SessionTerminal, arena: Allocator, name: []const u8, text: []const u8, why: *Why) Error!void {
        return s.vtable.paste(s.context, arena, name, text, why);
    }
    pub fn kill(s: SessionTerminal, arena: Allocator, name: []const u8) Error!void {
        return s.vtable.kill(s.context, arena, name);
    }
    pub fn live(s: SessionTerminal, arena: Allocator) Error![]const Named {
        return s.vtable.live(s.context, arena);
    }
    pub fn hello(s: SessionTerminal, arena: Allocator, name: []const u8) Error!?HostHello {
        return s.vtable.hello(s.context, arena, name);
    }
    pub fn zellijSessions(s: SessionTerminal, arena: Allocator) Error![]const []const u8 {
        return s.vtable.zellijSessions(s.context, arena);
    }
    pub fn useZellij(s: SessionTerminal, name: []const u8) Error!void {
        return s.vtable.useZellij(s.context, name);
    }
    pub fn inOwnScope(s: SessionTerminal, arena: Allocator, name: []const u8, command: []const []const u8) Error![]const []const u8 {
        return s.vtable.inOwnScope(s.context, arena, name, command);
    }
};

/// The terminals of the sessions Gasho started: the built-in ones, and zellij for the sessions that gasho-daemon 0.10 and
/// before started, until they end (`useZellij` marks them when the daemon starts).
pub const SessionTerminals = struct {
    gpa: Allocator,
    built_in: Terminals,
    zellij: Zellij,
    mutex: Io.Mutex = .init,
    in_zellij: std.array_hash_map.String(void) = .empty,

    pub fn deinit(s: *SessionTerminals) void {
        for (s.in_zellij.keys()) |k| s.gpa.free(k);
        s.in_zellij.deinit(s.gpa);
        s.built_in.deinit();
    }

    fn isZellij(s: *SessionTerminals, name: []const u8) Io.Cancelable!bool {
        try s.mutex.lock(s.built_in.io);
        defer s.mutex.unlock(s.built_in.io);
        return s.in_zellij.contains(name);
    }

    pub fn terminal(s: *SessionTerminals) SessionTerminal {
        return .{ .context = s, .vtable = &vtable };
    }

    const vtable: SessionTerminal.VTable = .{
        .start = start,
        .screen = screenOf,
        .keys = keysTo,
        .paste = pasteTo,
        .kill = killOf,
        .live = liveOf,
        .hello = helloOf,
        .zellijSessions = zellijSessions,
        .useZellij = useZellij,
        .inOwnScope = inOwnScope,
    };

    fn of(ctx: *anyopaque) *SessionTerminals {
        return @ptrCast(@alignCast(ctx));
    }

    fn start(ctx: *anyopaque, arena: Allocator, o: TerminalStart, why: *Why) Error!i64 {
        return of(ctx).built_in.startTerminal(arena, o, why);
    }

    fn screenOf(ctx: *anyopaque, arena: Allocator, name: []const u8, why: *Why) Error!Screen {
        const s = of(ctx);
        if (try s.isZellij(name)) return s.zellij.screen(arena, name, why);
        return s.built_in.screenOf(arena, name, why);
    }

    fn keysTo(ctx: *anyopaque, arena: Allocator, name: []const u8, list: []const []const u8, why: *Why) Error!void {
        const s = of(ctx);
        if (try s.isZellij(name)) return s.zellij.keys(arena, name, list, why);
        return s.built_in.keysTo(arena, name, list, why);
    }

    fn pasteTo(ctx: *anyopaque, arena: Allocator, name: []const u8, text: []const u8, why: *Why) Error!void {
        const s = of(ctx);
        if (try s.isZellij(name)) return s.zellij.paste(arena, name, text, why);
        return s.built_in.pasteTo(arena, name, text, why);
    }

    fn killOf(ctx: *anyopaque, arena: Allocator, name: []const u8) Error!void {
        const s = of(ctx);
        if (try s.isZellij(name)) try s.zellij.kill(arena, name) else try s.built_in.killTerminal(arena, name);
        try s.mutex.lock(s.built_in.io);
        defer s.mutex.unlock(s.built_in.io);
        if (s.in_zellij.fetchSwapRemove(name)) |e| s.gpa.free(e.key);
    }

    fn liveOf(ctx: *anyopaque, arena: Allocator) Error![]const Named {
        return of(ctx).built_in.live(arena);
    }

    fn helloOf(ctx: *anyopaque, arena: Allocator, name: []const u8) Error!?HostHello {
        var fail: Fail = .{};
        return of(ctx).built_in.hello(arena, name, &fail) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return null,
        };
    }

    fn zellijSessions(ctx: *anyopaque, arena: Allocator) Error![]const []const u8 {
        const s = of(ctx);
        if (!try s.zellij.available(arena)) return &.{};
        return s.zellij.liveSessions(arena);
    }

    fn useZellij(ctx: *anyopaque, name: []const u8) Error!void {
        const s = of(ctx);
        try s.mutex.lock(s.built_in.io);
        defer s.mutex.unlock(s.built_in.io);
        if (s.in_zellij.contains(name)) return;
        const own = try s.gpa.dupe(u8, name);
        errdefer s.gpa.free(own);
        try s.in_zellij.put(s.gpa, own, {});
    }

    fn inOwnScope(ctx: *anyopaque, arena: Allocator, name: []const u8, command: []const []const u8) Error![]const []const u8 {
        return of(ctx).built_in.inOwnScope(arena, name, command);
    }
};
