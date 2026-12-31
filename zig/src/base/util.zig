// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What util.rs has that others need everywhere: time, text clipped as TypeScript counts it, paths, and running a
//! command (util.ts, exec.ts and the execFile calls of 4rtofl/Gasho.Legacy's apps/daemon/src). The log is in log.zig.
//!
//! The environment is read from libc (getenv, environ), as Rust's std does: what env_file.load sets is seen here and
//! is handed to the commands that `run` starts.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("json.zig");
const js = @import("js.zig");
const Value = json.Value;

/// Milliseconds since the epoch (`Date.now()`).
pub fn nowMs() i64 {
    var ts: std.c.timespec = undefined;
    if (std.c.clock_gettime(.REALTIME, &ts) != 0) return 0;
    return @as(i64, ts.sec) * 1000 + @divFloor(@as(i64, ts.nsec), std.time.ns_per_ms);
}

/// `new Date(ms).toISOString()`: 2026-12-01T09:30:00.000Z. `buf` holds at least 32 bytes.
pub fn isoTime(buf: []u8, ms: i64) []const u8 {
    const secs = @divFloor(ms, 1000);
    const days = @divFloor(secs, 86_400);
    const rest = @mod(secs, 86_400);
    // Howard Hinnant's days_from_civil, backwards.
    const z = days + 719_468;
    const era = @divFloor(z, 146_097);
    const doe = @mod(z, 146_097);
    const yoe = @divTrunc(doe - @divTrunc(doe, 1460) + @divTrunc(doe, 36_524) - @divTrunc(doe, 146_096), 365);
    const doy = doe - (365 * yoe + @divTrunc(yoe, 4) - @divTrunc(yoe, 100));
    const mp = @divTrunc(5 * doy + 2, 153);
    const day = doy - @divTrunc(153 * mp + 2, 5) + 1;
    const month = if (mp < 10) mp + 3 else mp - 9;
    const year = yoe + era * 400 + @intFromBool(month <= 2);
    var w: std.Io.Writer = .fixed(buf);
    // {d:0>4} of a signed number would write its sign; Rust pads after it.
    if (year < 0) w.print("-{d:0>3}", .{@abs(year)}) catch {} else w.print("{d:0>4}", .{@abs(year)}) catch {};
    w.print("-{d:0>2}-{d:0>2}T{d:0>2}:{d:0>2}:{d:0>2}.{d:0>3}Z", .{
        @as(u64, @intCast(month)),
        @as(u64, @intCast(day)),
        @as(u64, @intCast(@divTrunc(rest, 3600))),
        @as(u64, @intCast(@divTrunc(@rem(rest, 3600), 60))),
        @as(u64, @intCast(@rem(rest, 60))),
        @as(u64, @intCast(@mod(ms, 1000))),
    }) catch {};
    return w.buffered();
}

/// `std::env::var_os`: a variable of this process's environment. The text stays valid until the environment is changed
/// (only env_file.load does, at the start).
pub fn getenv(name: [:0]const u8) ?[]const u8 {
    return std.mem.span(std.c.getenv(name.ptr) orelse return null);
}

/// `String::from_utf8_lossy`: `bytes` itself when it is UTF-8, else a copy with U+FFFD for what is not.
pub fn utf8Lossy(arena: Allocator, bytes: []const u8) Allocator.Error![]const u8 {
    if (std.unicode.utf8ValidateSlice(bytes)) return bytes;
    return std.fmt.allocPrint(arena, "{f}", .{std.unicode.fmtUtf8(bytes)});
}

/// For sh: a line for each descriptor it has besides its stdin, stdout and stderr, with its number and what it is (p: a
/// pipe, t: a terminal, o: another). For the tests.
pub const say_held = "i=3; while [ $i -lt 100 ]; do if [ -e /dev/fd/$i ]; then " ++
    "if [ -p /dev/fd/$i ]; then echo $i p; elif [ -t $i ]; then echo $i t; else echo $i o; fi; " ++
    "fi; i=$((i+1)); done";

/// Writes `text` to `file`, as a program that a test runs at once. Another process writes it: what this one has open to
/// write, a child that another test starts has open too, until its exec, and Linux runs no program that is open to
/// write ("Text file busy", 4rtofl/Gasho.Epic#1590). For the tests.
pub fn writeProgram(io: Io, file: []const u8, text: []const u8) !void {
    var child = try std.process.spawn(io, .{
        .argv = &.{ "/bin/sh", "-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh", file },
        .stdin = .pipe,
    });
    defer child.kill(io);
    try child.stdin.?.writeStreamingAll(io, text);
    child.stdin.?.close(io);
    child.stdin = null;
    const term = try child.wait(io);
    if (!term.success()) return error.Failed;
}

/// Runs `f(ctx)` in a forked process that writes at most `blocks` blocks of 512 bytes of a file (ulimit -f; with 0 it
/// makes files, but writes not one byte): the write past them fails, as on a full disk, or ends the process with
/// `cut_short` (SIGXFSZ). The process ends with 0 when `f` returns, with 1 when it fails. For the tests (the Rust
/// test_again_with_little_room runs the test binary again instead). `f` must not need the other threads of this one.
pub fn inChildWithLittleRoom(
    blocks: u64,
    cut_short: bool,
    ctx: anytype,
    comptime f: fn (@TypeOf(ctx)) anyerror!void,
) error{ForkFailed}!std.process.Child.Term {
    const pid = fork();
    if (pid < 0) return error.ForkFailed;
    if (pid == 0) {
        if (!cut_short) {
            var ignore: std.posix.Sigaction = .{ .handler = .{ .handler = std.posix.SIG.IGN }, .mask = std.posix.sigemptyset(), .flags = 0 };
            std.posix.sigaction(.XFSZ, &ignore, null);
        }
        var l: std.c.rlimit = undefined;
        if (std.c.getrlimit(.FSIZE, &l) != 0) std.c._exit(2);
        l.cur = @intCast(blocks * 512);
        if (std.c.setrlimit(.FSIZE, &l) != 0) std.c._exit(2);
        f(ctx) catch std.c._exit(1);
        std.c._exit(0);
    }
    var status: c_int = 0;
    while (std.c.waitpid(pid, &status, 0) < 0) {
        if (std.c._errno().* != @backingInt(std.c.E.INTR)) return error.ForkFailed;
    }
    return std.Io.Threaded.statusToTerm(@bitCast(status));
}

extern "c" fn fork() std.c.pid_t;

/// The soft limit of open files that the daemon runs with. launchd starts a service with 256, and the pipes of the
/// agents' commands started at once go past it now and then; setting it here raises it under a plist written before.
const open_files: u64 = 4096;

/// The soft limit of open files to set, from the soft and hard ones now: open_files, within the hard one, and never
/// lower than it is.
fn raisedOpenFiles(soft: u64, hard: u64) ?u64 {
    const to = @min(open_files, hard);
    return if (to > soft) to else null;
}

pub const Raised = struct { from: u64, to: u64 };

/// Raises this process's soft limit of open files (what it starts inherits it): the limit before and after, or null
/// when it is already that high.
pub fn raiseOpenFiles(arena: Allocator, why: *@import("why.zig").Why) error{ Failed, OutOfMemory }!?Raised {
    var l: std.c.rlimit = .{ .cur = 0, .max = 0 };
    if (std.c.getrlimit(.NOFILE, &l) != 0) return lastOsError(arena, why);
    const from: u64 = @intCast(l.cur);
    const to = raisedOpenFiles(from, @intCast(l.max)) orelse return null;
    l.cur = @intCast(to);
    if (std.c.setrlimit(.NOFILE, &l) != 0) return lastOsError(arena, why);
    return .{ .from = from, .to = to };
}

extern "c" fn strerror(errnum: c_int) [*:0]u8;

fn lastOsError(arena: Allocator, why: *@import("why.zig").Why) error{ Failed, OutOfMemory } {
    const e = std.c._errno().*;
    return why.fail(arena, "{s} (os error {d})", .{ std.mem.span(strerror(e)), e });
}

/// The length of a text as JavaScript counts it (UTF-16 code units).
pub fn jsLen(s: []const u8) usize {
    return js.utf16Index(s, s.len);
}

/// `clip` of util.ts: the first `max` UTF-16 code units and how many more there were. A character cut in half (an
/// emoji at the end) becomes U+FFFD, where TypeScript would keep half of it. The result is `s` itself when it fits.
pub fn clip(arena: Allocator, s: []const u8, max: usize) Allocator.Error![]const u8 {
    const len = jsLen(s);
    if (len <= max) return s;
    var units: usize = 0;
    var i: usize = 0;
    var half = false;
    while (i < s.len and units < max) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const u: usize = if (n == 4) 2 else 1;
        if (units + u > max) {
            half = true;
            break;
        }
        units += u;
        i += n;
    }
    return std.fmt.allocPrint(arena, "{s}{s}… (+{d} chars)", .{
        s[0..@min(i, s.len)],
        if (half) "\u{fffd}" else "",
        len - max,
    });
}

/// `str` of util.ts: the value when it is a string.
pub fn strOf(v: ?Value) ?[]const u8 {
    return Value.asString(v);
}

/// A field of an object that is a non-empty string (where TypeScript tests it with `if (s)`).
pub fn nonEmpty(o: Value, key: []const u8) ?[]const u8 {
    const s = strOf(o.get(key)) orelse return null;
    return if (s.len == 0) null else s;
}

/// `inputSummary` of util.ts: the most telling field of a tool input, else the input as JSON, clipped.
pub fn inputSummary(arena: Allocator, input: ?Value, max: usize) Allocator.Error![]const u8 {
    const i = input orelse return "";
    if (i != .object) return "";
    for ([_][]const u8{ "command", "file_path", "path", "pattern", "url", "query", "description", "prompt" }) |k| {
        const v = i.object.get(k) orelse continue;
        if (v.isNull()) continue;
        if (v == .string) return clip(arena, v.string, max);
        break;
    }
    return clip(arena, try js.stringify(arena, i), max);
}

/// `os.tmpdir()`: TMPDIR without its trailing slash, else /tmp.
pub fn tmpDir() []const u8 {
    const t = getenv("TMPDIR") orelse return "/tmp";
    if (t.len == 0) return "/tmp";
    const trimmed = std.mem.trimEnd(u8, t, "/");
    return if (trimmed.len == 0) "/" else trimmed;
}

/// `os.homedir()`.
pub fn homeDir() []const u8 {
    return getenv("HOME") orelse "/";
}

/// `path.resolve(p)`: absolute, without `.` and `..`, as text (no symbolic link is followed).
pub fn resolve(arena: Allocator, p: []const u8) Allocator.Error![]const u8 {
    var parts: std.ArrayList([]const u8) = .empty;
    var cwd_buf: [std.c.PATH_MAX]u8 = undefined;
    if (p.len == 0 or p[0] != '/') {
        if (std.c.getcwd(&cwd_buf, cwd_buf.len) != null) {
            try addParts(arena, &parts, std.mem.sliceTo(&cwd_buf, 0));
        }
    }
    try addParts(arena, &parts, p);
    const joined = try std.mem.join(arena, "/", parts.items);
    return std.mem.concat(arena, u8, &.{ "/", joined });
}

fn addParts(arena: Allocator, parts: *std.ArrayList([]const u8), path: []const u8) Allocator.Error!void {
    var it = std.mem.tokenizeScalar(u8, path, '/');
    while (it.next()) |c| {
        if (std.mem.eql(u8, c, ".")) continue;
        if (std.mem.eql(u8, c, "..")) {
            _ = parts.pop();
        } else try parts.append(arena, c);
    }
}

/// `path.relative(from, to)`, both made absolute first. Empty when they are the same.
pub fn relative(arena: Allocator, from: []const u8, to: []const u8) Allocator.Error![]const u8 {
    var f = std.mem.tokenizeScalar(u8, try resolve(arena, from), '/');
    var t = std.mem.tokenizeScalar(u8, try resolve(arena, to), '/');
    while (true) {
        const a = f.peek() orelse break;
        const b = t.peek() orelse break;
        if (!std.mem.eql(u8, a, b)) break;
        _ = f.next();
        _ = t.next();
    }
    var out: std.ArrayList([]const u8) = .empty;
    while (f.next()) |_| try out.append(arena, "..");
    while (t.next()) |c| try out.append(arena, c);
    return std.mem.join(arena, "/", out.items);
}

/// `isInside` of statusline.ts: whether `dir` is `root` or inside it.
pub fn isInside(arena: Allocator, dir: []const u8, root: []const u8) Allocator.Error!bool {
    const rel = try relative(arena, root, dir);
    return !(std.mem.eql(u8, rel, "..") or std.mem.startsWith(u8, rel, "../"));
}

/// How a command that was run failed: as Node.js's child_process tells it.
pub const RunError = struct {
    /// The command could not be started because it is not there (ENOENT).
    not_found: bool = false,
    /// It was stopped: it took too long, or wrote too much.
    killed: bool = false,
    code: ?i32 = null,
    stdout: []const u8 = "",
    stderr: []const u8 = "",
    message: []const u8 = "",
};

pub const EnvVar = struct { []const u8, []const u8 };

/// How to run a command (execFile's options, and exec.ts's).
pub const Run = struct {
    cwd: ?[]const u8 = null,
    timeout_ms: i64 = 30_000,
    max_buffer: usize = 1024 * 1024,
    env: []const EnvVar = &.{},
    /// In a process group of its own, stopped as a whole (exec.ts); else only the command is stopped (execFile).
    own_group: bool = false,
    /// With `env` only, not this process's environment (execFile's `env`).
    clear_env: bool = false,
    /// Written to its stdin, which is then closed; without it, its stdin is empty.
    stdin: ?[]const u8 = null,
};

pub const Output = struct { stdout: []const u8, stderr: []const u8 };

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// Runs `cmd args…` without a shell: its stdout when it ends with 0, else why not (in `failure`, with error.Failed).
/// Over `timeout_ms` or `max_buffer` of output, it gets SIGTERM (its group, with `own_group`), and SIGKILL 5 s later.
/// What is returned and what is in `failure` is in `arena`.
pub fn run(arena: Allocator, io: Io, cmd: []const u8, args: []const []const u8, o: Run, failure: *RunError) Error![]const u8 {
    return (try runBoth(arena, io, cmd, args, o, failure)).stdout;
}

/// `run`, with what the command wrote to stderr too when it ends with 0.
pub fn runBoth(arena: Allocator, io: Io, cmd: []const u8, args: []const []const u8, o: Run, failure: *RunError) Error!Output {
    failure.* = .{};
    var child = spawn(arena, io, cmd, args, o) catch |err| switch (err) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => {
            failure.not_found = err == error.FileNotFound;
            failure.message = try std.fmt.allocPrint(arena, "{s}: {s}", .{ cmd, try @import("why.zig").osError(arena, err) });
            return error.Failed;
        },
    };
    const pid = child.id.?;
    // Left when something fails or the task is canceled: as tokio's kill_on_drop.
    defer if (child.id != null) {
        _ = std.c.kill(pid, .KILL);
        _ = waitFor(io, &child, null) catch {};
    };

    // Written while its output is read, so that a command that answers before reading all of it does not stop both.
    var writer: ?Io.Future(void) = null;
    defer if (writer) |*w| w.cancel(io);
    if (o.stdin) |input| {
        const file = child.stdin.?;
        writer = io.concurrent(writeAndClose, .{ io, file, input }) catch {
            failure.message = try std.fmt.allocPrint(arena, "{s}: its input cannot be written", .{cmd});
            return error.Failed;
        };
        child.stdin = null;
    }

    var buffer: Io.File.MultiReader.Buffer(2) = undefined;
    var readers: Io.File.MultiReader = undefined;
    readers.init(arena, io, buffer.toStreams(), &.{ child.stdout.?, child.stderr.? });
    var reading = true;
    defer if (reading) readers.deinit();
    const out = readers.reader(0);
    const err_out = readers.reader(1);

    const limit: Io.Timeout = (Io.Timeout{ .duration = .{ .raw = .fromMilliseconds(o.timeout_ms), .clock = .awake } }).toDeadline(io);
    var too_much = false;
    var timed_out = false;
    while (true) {
        readers.fill(1, limit) catch |err| switch (err) {
            error.EndOfStream => break,
            error.Timeout => {
                timed_out = true;
                break;
            },
            error.Canceled => return error.Canceled,
            error.ConcurrencyUnavailable => {
                failure.message = try std.fmt.allocPrint(arena, "{s}: its output cannot be read", .{cmd});
                return error.Failed;
            },
        };
        if (out.buffered().len + err_out.buffered().len > o.max_buffer) {
            too_much = true;
            break;
        }
    }
    // A stream that failed is at its end, as in the Rust version.
    readers.checkAnyError() catch |err| switch (err) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {},
    };
    const stdout = if (timed_out) "" else try utf8Lossy(arena, try arena.dupe(u8, out.buffered()));
    const stderr = if (timed_out) "" else try utf8Lossy(arena, try arena.dupe(u8, err_out.buffered()));
    const killed = too_much or timed_out;
    if (killed) signal(pid, o.own_group, .TERM);
    // The pipes stay open until the command ended, as there.
    const code = try waitOrKill(io, &child, pid, o.own_group, &readers, &reading);

    if (!killed and code == @as(?i32, 0)) return .{ .stdout = stdout, .stderr = stderr };
    failure.* = .{
        .killed = killed,
        .code = code,
        .stdout = stdout,
        .stderr = stderr,
        .message = try std.fmt.allocPrint(arena, "Command failed: {s} {s}\n{s}", .{ cmd, try std.mem.join(arena, " ", args), stderr }),
    };
    return error.Failed;
}

fn spawn(arena: Allocator, io: Io, cmd: []const u8, args: []const []const u8, o: Run) !std.process.Child {
    // From libc's environ: what was set after the start (env_file.load) is handed on.
    var env: std.process.Environ.Map = if (o.clear_env) .init(arena) else blk: {
        const environ: std.process.Environ = .{ .block = .{ .slice = std.mem.span(std.c.environ) } };
        break :blk try environ.createMap(arena);
    };
    for (o.env) |v| try env.put(v[0], v[1]);

    const argv = try arena.alloc([]const u8, args.len + 1);
    argv[0] = cmd;
    @memcpy(argv[1..], args);

    // std.process.spawn looks a name up in the PATH this process started with; Rust in the PATH of the child.
    var exe: std.process.ReplaceOptions.Exe = .detect;
    if (std.mem.findScalar(u8, cmd, '/') == null) {
        const found = try findInPath(arena, env.get("PATH") orelse "/bin:/usr/bin", cmd);
        exe = .{ .explicit = .{ .dir = .cwd(), .path = found } };
    }

    return std.process.spawn(io, .{
        .exe = exe,
        .argv = argv,
        .cwd = if (o.cwd) |c| .{ .path = c } else .inherit,
        .environ_map = &env,
        .stdin = if (o.stdin != null) .pipe else .ignore,
        .stdout = .pipe,
        .stderr = .pipe,
        .pgid = if (o.own_group) 0 else null,
    });
}

fn findInPath(arena: Allocator, path: []const u8, name: []const u8) ![]const u8 {
    var denied = false;
    var it = std.mem.splitScalar(u8, path, ':');
    while (it.next()) |dir| {
        const full = try std.fmt.allocPrintSentinel(arena, "{s}/{s}", .{ if (dir.len == 0) "." else dir, name }, 0);
        if (std.c.access(full.ptr, std.c.X_OK) == 0) return full;
        if (std.c._errno().* == @backingInt(std.c.E.ACCES)) denied = true;
    }
    return if (denied) error.AccessDenied else error.FileNotFound;
}

fn writeAndClose(io: Io, file: Io.File, input: []const u8) void {
    defer file.close(io);
    file.writeStreamingAll(io, input) catch {};
}

fn signal(pid: std.c.pid_t, group: bool, sig: std.c.SIG) void {
    // kill(2) with a pid of our child (or its group); it only sends a signal.
    _ = std.c.kill(if (group) -pid else pid, sig);
}

/// Waits for the child and cleans it up: its exit code, or null when a signal ended it. With `ms`, gives up after that
/// long (error.Timeout, the child stays).
fn waitFor(io: Io, child: *std.process.Child, ms: ?i64) error{ Timeout, Canceled }!?i32 {
    const pid = child.id.?;
    const start = Io.Clock.awake.now(io);
    var pause: i64 = 50;
    var status: c_int = 0;
    while (true) {
        const got = std.c.waitpid(pid, &status, if (ms == null) 0 else std.c.W.NOHANG);
        if (got == pid) break;
        if (got < 0) {
            if (std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
            // Someone else reaped it.
            closePipes(io, child);
            return null;
        }
        if (start.durationTo(Io.Clock.awake.now(io)).toMilliseconds() >= ms.?) return error.Timeout;
        try io.sleep(.fromMicroseconds(pause), .awake);
        pause = @min(pause * 2, 10_000);
    }
    closePipes(io, child);
    return switch (std.Io.Threaded.statusToTerm(@bitCast(status))) {
        .exited => |c| c,
        else => null,
    };
}

fn closePipes(io: Io, child: *std.process.Child) void {
    if (child.stdin) |f| f.close(io);
    if (child.stdout) |f| f.close(io);
    if (child.stderr) |f| f.close(io);
    child.stdin = null;
    child.stdout = null;
    child.stderr = null;
    child.id = null;
}

/// Waits for a child that was asked to end, killing it (or its group) when it has not ended in 5 s.
fn waitOrKill(
    io: Io,
    child: *std.process.Child,
    pid: std.c.pid_t,
    group: bool,
    readers: *Io.File.MultiReader,
    reading: *bool,
) error{Canceled}!?i32 {
    // The reads still pending are canceled before their files are closed.
    const exited = waitExited(io, pid, 5_000) catch |err| return err;
    if (!exited) signal(pid, group, .KILL);
    readers.deinit();
    reading.* = false;
    return waitFor(io, child, null) catch |err| switch (err) {
        error.Canceled => error.Canceled,
        error.Timeout => unreachable,
    };
}

/// Whether the child ended within `ms`; it is not reaped.
fn waitExited(io: Io, pid: std.c.pid_t, ms: i64) error{Canceled}!bool {
    const start = Io.Clock.awake.now(io);
    var pause: i64 = 50;
    while (true) {
        if (hasExited(pid)) return true;
        if (start.durationTo(Io.Clock.awake.now(io)).toMilliseconds() >= ms) return false;
        try io.sleep(.fromMicroseconds(pause), .awake);
        pause = @min(pause * 2, 10_000);
    }
}

/// waitid(2) with WNOWAIT: looks without reaping.
fn hasExited(pid: std.c.pid_t) bool {
    // A siginfo_t is 128 bytes on Linux and 104 on macOS. With WNOHANG and nothing to report, it stays zeroed.
    var info: [16]u64 = @splat(0);
    const p_pid: c_uint = 1;
    const wexited: c_int = 0x4;
    const wnowait: c_int = if (builtin.os.tag.isDarwin()) 0x20 else 0x01000000;
    const wnohang: c_int = 1;
    if (waitid(p_pid, @intCast(pid), &info, wexited | wnowait | wnohang) != 0) {
        return std.c._errno().* != @backingInt(std.c.E.INTR);
    }
    // si_signo is the first field: SIGCHLD when there is something.
    return @as(*const c_int, @ptrCast(&info)).* != 0;
}

extern "c" fn waitid(idtype: c_uint, id: c_uint, infop: *[16]u64, options: c_int) c_int;

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn sleepBeforeExec(stop: *std.atomic.Value(bool)) void {
    const argv = [_:null]?[*:0]const u8{ "sh", "-c", ":" };
    while (!stop.load(.monotonic)) {
        const pid = fork();
        if (pid == 0) {
            // Later to its exec than most, so that what happens now and then happens in each run.
            var ts: std.c.timespec = .{ .sec = 0, .nsec = 5 * std.time.ns_per_ms };
            _ = std.c.nanosleep(&ts, &ts);
            _ = std.c.execve("/bin/sh", &argv, std.c.environ);
            std.c._exit(127);
        }
        std.debug.assert(pid > 0);
        var status: c_int = 0;
        while (std.c.waitpid(pid, &status, 0) < 0) {}
        std.debug.assert(status == 0);
    }
}

// 4rtofl/Gasho.Epic#1590: what this process has open to write, a child that another thread starts has open too, until
// its exec; and Linux runs no program that is open to write (ETXTBSY, "Text file busy").
test "a program that a test writes runs at once while other threads start processes" {
    if (builtin.os.tag != .linux) return error.SkipZigTest;
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var stop: std.atomic.Value(bool) = .init(false);
    var others: [4]std.Thread = undefined;
    for (&others) |*t| t.* = try std.Thread.spawn(.{}, sleepBeforeExec, .{&stop});
    defer for (others) |t| t.join();
    defer stop.store(true, .monotonic);

    var dir = testing.tmpDir(.{});
    defer dir.cleanup();
    // Long, so that it takes a while to write; sh reads no further than the exit.
    const head = "#!/bin/sh\necho ran\nexit\n";
    const text = try a.alloc(u8, head.len + (1 << 20));
    @memcpy(text[0..head.len], head);
    @memset(text[head.len..], '#');
    var failed: usize = 0;
    for (0..300) |i| {
        const program = try std.fmt.allocPrint(a, ".zig-cache/tmp/{s}/{d}", .{ dir.sub_path, i });
        try writeProgram(io, program, text);
        var why: RunError = .{};
        if (run(a, io, program, &.{}, .{}, &why)) |said| {
            try testing.expectEqualStrings("ran\n", said);
        } else |_| failed += 1;
        try Io.Dir.cwd().deleteFile(io, program);
    }
    try testing.expectEqual(@as(usize, 0), failed);
}

const Held = struct {
    arena: std.heap.ArenaAllocator,
    out: ?[]const u8 = null,

    fn ask(h: *Held, io: Io) void {
        var why: RunError = .{};
        h.out = run(h.arena.allocator(), io, "/bin/sh", &.{ "-c", say_held }, .{ .timeout_ms = 20_000 }, &why) catch null;
    }
};

fn startLong(io: Io) ?std.process.Child {
    return std.process.spawn(io, .{ .argv = &.{ "/bin/sleep", "60" }, .stdin = .ignore, .stdout = .ignore }) catch null;
}

// 4rtofl/Gasho.Epic#1682: on macOS, a pipe is opened and only then marked close-on-exec. What another thread starts in
// between has the pipe too, and while it runs, the command's output does not end. (The Rust version starts all it runs
// on one thread; here this holds by pipe2 on Linux.)
test "commands and long processes started at once have no pipe of one another and each command returns as it ends" {
    const io = testing.io;
    var before: Held = .{ .arena = .init(testing.allocator) };
    defer before.arena.deinit();
    // What the one that started the tests left open to them.
    before.ask(io);
    for (0..10) |_| {
        var commands: [8]Held = undefined;
        var asked: [8]Io.Future(void) = undefined;
        var long: [2]Io.Future(?std.process.Child) = undefined;
        var n_commands: usize = 0;
        var n_long: usize = 0;
        for (0..10) |i| {
            if (i % 5 == 2) {
                // As the terminals and the relays: it runs on while the commands do.
                long[n_long] = try io.concurrent(startLong, .{io});
                n_long += 1;
            } else {
                commands[n_commands] = .{ .arena = .init(testing.allocator) };
                asked[n_commands] = try io.concurrent(Held.ask, .{ &commands[n_commands], io });
                n_commands += 1;
            }
        }
        for (&asked) |*f| f.await(io);
        // One whose output did not end would be killed at the timeout.
        for (&commands) |*c| {
            defer c.arena.deinit();
            try testing.expectEqualStrings(before.out.?, c.out.?);
        }
        for (&long) |*f| {
            var l = f.await(io).?;
            try testing.expect(!hasExited(l.id.?));
            l.kill(io);
        }
    }
}

test "iso time is as javascript writes it" {
    var buf: [32]u8 = undefined;
    try testing.expectEqualStrings("1970-01-01T00:00:00.000Z", isoTime(&buf, 0));
    try testing.expectEqualStrings("2025-12-01T09:30:00.123Z", isoTime(&buf, 1_764_581_400_123));
    try testing.expectEqualStrings("2000-02-29T00:00:00.000Z", isoTime(&buf, 951_782_400_000));
    try testing.expectEqualStrings("2026-12-01T09:30:00.000Z", isoTime(&buf, 1796117400000));
    try testing.expectEqualStrings("1969-12-31T23:59:59.999Z", isoTime(&buf, -1));
}

test "raised open files stays within the hard limit and never lowers" {
    const infinity = std.math.maxInt(u64);
    try testing.expectEqual(@as(?u64, open_files), raisedOpenFiles(256, infinity));
    try testing.expectEqual(@as(?u64, 1024), raisedOpenFiles(256, 1024));
    try testing.expectEqual(@as(?u64, null), raisedOpenFiles(open_files, infinity));
    try testing.expectEqual(@as(?u64, null), raisedOpenFiles(65_536, infinity));
}

test "clip counts as javascript" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("abc", try clip(a, "abc", 3));
    try testing.expectEqualStrings("abc… (+3 chars)", try clip(a, "abcdef", 3));
    try testing.expectEqualStrings("日本… (+3 chars)", try clip(a, "日本語です", 2));
    // An emoji is two code units.
    try testing.expectEqualStrings("😀\u{fffd}… (+1 chars)", try clip(a, "😀😀", 3));
}

test "input summary picks as util ts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_][2][]const u8{
        .{ "{\"description\":\"d\",\"command\":\"ls -la\"}", "ls -la" },
        .{ "{\"command\":5,\"b\":1}", "{\"command\":5,\"b\":1}" },
        .{ "{\"command\":null,\"path\":\"p\"}", "p" },
        .{ "\"x\"", "" },
    };
    for (cases) |c| {
        try testing.expectEqualStrings(c[1], try inputSummary(a, try json.parse(a, c[0]), 200));
    }
    try testing.expectEqualStrings("", try inputSummary(a, null, 200));
}

test "paths as node" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("c/d", try relative(a, "/a/b", "/a/b/c/d"));
    try testing.expectEqualStrings("../x", try relative(a, "/a/b", "/a/x"));
    try testing.expect(try isInside(a, "/a/b/c", "/a/b"));
    try testing.expect(try isInside(a, "/a/b", "/a/b/"));
    try testing.expect(!try isInside(a, "/a/bc", "/a/b"));
    try testing.expect(try isInside(a, "/a/b/..c", "/a/b"));
    try testing.expectEqualStrings("/a/c", try resolve(a, "/a/./b/../c"));
}

// statusline.test.ts:110
test "is inside tells a plugin's own folder from the rest" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const root = "/home/u/.local/share/gasho/plugin-data";
    try testing.expect(try isInside(a, root, root));
    try testing.expect(try isInside(a, root ++ "/usage", root));
    try testing.expect(try isInside(a, root ++ "/usage/", root ++ "/"));
    try testing.expect(!try isInside(a, "/home/u/.local/share/gasho", root));
    try testing.expect(!try isInside(a, "/home/u/.local/share/gasho/plugin-data-old", root));
    try testing.expect(!try isInside(a, "/home/u/repo", root));
    try testing.expect(try isInside(a, root ++ "/..data", root));
}

test "run tells why it failed" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var e: RunError = .{};
    try testing.expectEqualStrings("hi", try run(a, io, "sh", &.{ "-c", "printf hi" }, .{}, &e));
    try testing.expectError(error.Failed, run(a, io, "sh", &.{ "-c", "echo no >&2; exit 3" }, .{}, &e));
    try testing.expectEqual(@as(?i32, 3), e.code);
    try testing.expectEqualStrings("no\n", e.stderr);
    try testing.expect(!e.killed);
    try testing.expectEqualStrings("Command failed: sh -c echo no >&2; exit 3\nno\n", e.message);
    try testing.expectError(error.Failed, run(a, io, "gasho-no-such-command", &.{}, .{}, &e));
    try testing.expect(e.not_found);
    try testing.expectEqualStrings("gasho-no-such-command: No such file or directory (os error 2)", e.message);
    try testing.expectError(error.Failed, run(a, io, "sleep", &.{"5"}, .{ .timeout_ms = 100 }, &e));
    try testing.expect(e.killed);
    try testing.expectError(error.Failed, run(a, io, "sh", &.{ "-c", "yes | head -c 100000" }, .{ .max_buffer = 10 }, &e));
    try testing.expect(e.killed);
}

// Not in the Rust tests: stdin and the environment, which the port does by hand.
test "run writes stdin and hands on the environment" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var e: RunError = .{};
    const input = try a.alloc(u8, 1 << 20);
    @memset(input, 'x');
    const out = try run(a, io, "cat", &.{}, .{ .stdin = input, .max_buffer = 1 << 21 }, &e);
    try testing.expectEqual(input.len, out.len);
    // A command that does not read its input.
    try testing.expectEqualStrings("", try run(a, io, "true", &.{}, .{ .stdin = input }, &e));
    const set = try run(a, io, "/bin/sh", &.{ "-c", "echo $A ${HOME-none}" }, .{ .env = &.{.{ "A", "1" }}, .clear_env = true }, &e);
    try testing.expectEqualStrings("1 none\n", set);
}

fn writeTen(path: [*:0]const u8) anyerror!void {
    const fd = std.c.open(path, .{ .ACCMODE = .WRONLY, .CREAT = true }, @as(c_uint, 0o600));
    if (fd < 0) return error.Open;
    if (std.c.write(fd, "0123456789", 10) != 10) return error.Write;
}

test "in a child with little room a write fails or ends it" {
    var dir = testing.tmpDir(.{});
    defer dir.cleanup();
    var buf: [256]u8 = undefined;
    const path = try std.fmt.bufPrintSentinel(&buf, ".zig-cache/tmp/{s}/f", .{dir.sub_path}, 0);
    const failed = try inChildWithLittleRoom(0, false, path.ptr, writeTen);
    try testing.expectEqual(@as(u8, 1), failed.exited);
    const cut = try inChildWithLittleRoom(0, true, path.ptr, writeTen);
    try testing.expectEqual(std.posix.SIG.XFSZ, cut.signal);
}
