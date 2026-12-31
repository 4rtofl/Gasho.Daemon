// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Child processes (std::process::Command and tokio's). No shell unless argv names one. argv[0] is looked for in the
//! child's PATH, as Rust does; the child's environment is this process's, less `env_remove`, plus `env` (or only `env`
//! with `clear_env`). Our descriptors are close-on-exec, and SIGPIPE is the default in the child.
//!
//! Run to the end, its output kept (util.rs `run_both`):
//!
//!     const r = try proc.run(arena, io, .{ .argv = &.{ "git", "status" }, .cwd = dir });
//!     if (!r.ok()) return why.fail(arena, "{s}", .{r.message});   // "Command failed: git status\n<stderr>"
//!
//! `r.not_found`, `r.killed` (over `timeout` or `max_buffer`), `r.code` (null when a signal ended it). Over either, it
//! gets SIGTERM (its group with `own_group`), and SIGKILL after `kill_grace`. A canceled `run` kills it at once.
//!
//! Started and read by line:
//!
//!     var child = try proc.spawn(arena, io, .{ .argv = argv, .stdin = .pipe, .stdout = .pipe, .own_group = true });
//!     defer child.deinit(io);                        // kills and reaps one that still runs; closes the pipes
//!     try child.stdin.?.writeStreamingAll(io, input);
//!     child.closeStdin(io);
//!     var lines: proc.LineReader = undefined;
//!     lines.init(gpa, io, child.stdout.?);  defer lines.deinit();
//!     while (try lines.next()) |line| { ... }        // without "\n" or "\r\n"; valid until the next call
//!     const term = try child.wait(io);               // or: try child.waitTimeout(io, .fromSeconds(5))  (?Term)
//!
//! `child.signal(.TERM)` (the group when it has its own), `child.stop(io, grace)` (SIGTERM, wait, SIGKILL),
//! `child.detach()` (let it run, reaped when it ends), `proc.alive(pid)`, `proc.groupAlive(pgid)`,
//! `proc.killPid(pid, .TERM)`, `proc.killGroup(pgid, .KILL)`. `.new_session = true` is setsid (a detached program).
//! While one task waits, another may call `signal`; the other calls are the owner's alone.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const File = std.Io.File;
const Allocator = std.mem.Allocator;
const Environ = std.process.Environ;

pub const Term = std.process.Child.Term;
pub const Signal = std.posix.SIG;
pub const Pid = std.posix.pid_t;

pub const EnvVar = struct { name: []const u8, value: []const u8 };

pub const Stdio = union(enum) { ignore, inherit, pipe, file: File };

pub const SpawnOptions = struct {
    argv: []const []const u8,
    cwd: ?[]const u8 = null,
    env: []const EnvVar = &.{},
    env_remove: []const []const u8 = &.{},
    clear_env: bool = false,
    /// process_group(0).
    own_group: bool = false,
    /// setsid() before exec: a session (and so a group) of its own. `.pipe` is not for this.
    new_session: bool = false,
    stdin: Stdio = .ignore,
    stdout: Stdio = .inherit,
    stderr: Stdio = .inherit,
};

/// The environment a child gets. In `arena`.
pub fn environMap(arena: Allocator, env: []const EnvVar, env_remove: []const []const u8, clear_env: bool) Allocator.Error!Environ.Map {
    var map: Environ.Map = .init(arena);
    if (!clear_env) {
        var i: usize = 0;
        while (std.c.environ[i]) |entry| : (i += 1) {
            const line = std.mem.span(entry);
            const eq = std.mem.findScalarPos(u8, line, @min(1, line.len), '=') orelse continue;
            try map.put(line[0..eq], line[eq + 1 ..]);
        }
    }
    for (env_remove) |name| _ = map.swapRemove(name);
    for (env) |v| try map.put(v.name, v.value);
    return map;
}

/// The path of the program `name` as execvp finds it in `path` (a PATH). A name with "/" is a path already.
pub fn which(arena: Allocator, io: Io, name: []const u8, path: []const u8) error{ FileNotFound, AccessDenied, OutOfMemory }![]const u8 {
    if (std.mem.findScalar(u8, name, '/') != null) return name;
    if (name.len == 0) return error.FileNotFound;
    var denied = false;
    var it = std.mem.splitScalar(u8, path, ':');
    while (it.next()) |dir| {
        const full = try std.fmt.allocPrintSentinel(arena, "{s}/{s}", .{ if (dir.len == 0) "." else dir, name }, 0);
        const st = Io.Dir.cwd().statFile(io, full, .{}) catch |e| {
            if (e == error.AccessDenied) denied = true;
            continue;
        };
        if (st.kind == .directory or std.c.access(full, 1) != 0) {
            denied = true;
            continue;
        }
        return full;
    }
    return if (denied) error.AccessDenied else error.FileNotFound;
}

/// Starts a program. Errors are those of std.process.spawn (error.FileNotFound: no such program or folder); `arena`
/// holds what is built for the start.
pub fn spawn(arena: Allocator, io: Io, o: SpawnOptions) !Child {
    var map = try environMap(arena, o.env, o.env_remove, o.clear_env);
    // Without a PATH of its own, execvp's default.
    const path = map.get("PATH") orelse "/bin:/usr/bin";
    const program = try which(arena, io, o.argv[0], path);
    if (o.new_session) return spawnSession(arena, io, o, program, &map);
    const child = try std.process.spawn(io, .{
        .argv = o.argv,
        .exe = .{ .explicit = .{ .dir = .cwd(), .path = program } },
        .cwd = if (o.cwd) |c| .{ .path = c } else .inherit,
        .environ_map = &map,
        .stdin = stdio(o.stdin),
        .stdout = stdio(o.stdout),
        .stderr = stdio(o.stderr),
        .pgid = if (o.own_group) 0 else null,
    });
    return .{
        .pid = child.id.?,
        .group = o.own_group,
        .stdin = child.stdin,
        .stdout = child.stdout,
        .stderr = child.stderr,
    };
}

fn stdio(s: Stdio) std.process.SpawnOptions.StdIo {
    return switch (s) {
        .ignore => .ignore,
        .inherit => .inherit,
        .pipe => .pipe,
        .file => |f| .{ .file = f },
    };
}

/// fork, setsid, exec: std.process.spawn has no setsid. Only async-signal-safe calls in the child.
fn spawnSession(arena: Allocator, io: Io, o: SpawnOptions, program: []const u8, map: *const Environ.Map) !Child {
    const argv = try arena.allocSentinel(?[*:0]const u8, o.argv.len, null);
    for (o.argv, argv[0..o.argv.len]) |arg, *slot| slot.* = try arena.dupeSentinel(u8, arg, 0);
    const env = try map.createPosixBlock(arena, .{});
    const exe = try arena.dupeSentinel(u8, program, 0);
    const cwd: ?[:0]const u8 = if (o.cwd) |c| try arena.dupeSentinel(u8, c, 0) else null;

    const dev_null = try Io.Dir.cwd().openFile(io, "/dev/null", .{ .mode = .read_write });
    defer dev_null.close(io);
    var fds: [3]std.c.fd_t = undefined;
    for ([_]Stdio{ o.stdin, o.stdout, o.stderr }, &fds, 0..) |s, *fd, n| fd.* = switch (s) {
        .ignore => dev_null.handle,
        .inherit => @intCast(n),
        .file => |f| f.handle,
        .pipe => return error.OperationUnsupported,
    };

    // The child writes its errno here; close-on-exec closes it when the exec works.
    var err_pipe: [2]std.c.fd_t = undefined;
    if (std.c.pipe(&err_pipe) != 0) return error.SystemResources;
    for (err_pipe) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    defer _ = std.c.close(err_pipe[0]);

    const pid = std.c.fork();
    if (pid < 0) {
        _ = std.c.close(err_pipe[1]);
        return error.SystemResources;
    }
    if (pid == 0) {
        child: {
            _ = std.c.setsid();
            if (cwd) |c| if (std.c.chdir(c) != 0) break :child;
            for (fds, 0..) |fd, n| {
                const to: std.c.fd_t = @intCast(n);
                if (fd == to) {
                    _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, 0));
                } else if (std.c.dup2(fd, to) < 0) break :child;
            }
            _ = std.c.execve(exe, argv.ptr, env.slice.ptr);
        }
        var errno: c_int = std.c._errno().*;
        _ = std.c.write(err_pipe[1], std.mem.asBytes(&errno), @sizeOf(c_int));
        std.c._exit(127);
    }
    _ = std.c.close(err_pipe[1]);
    var errno: c_int = 0;
    while (true) {
        const n = std.c.read(err_pipe[0], std.mem.asBytes(&errno), @sizeOf(c_int));
        if (n < 0 and std.c.errno(n) == .INTR) continue;
        if (n != @sizeOf(c_int)) break;
        var status: c_int = 0;
        while (std.c.waitpid(pid, &status, 0) < 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) {}
        return switch (@as(std.c.E, @fromBackingInt(@intCast(errno)))) {
            .NOENT => error.FileNotFound,
            .ACCES => error.AccessDenied,
            .PERM => error.PermissionDenied,
            .NOTDIR => error.NotDir,
            else => error.Unexpected,
        };
    }
    return .{ .pid = pid, .group = true, .stdin = null, .stdout = null, .stderr = null };
}

pub const Child = struct {
    pid: Pid,
    /// Whether it leads a group of its own.
    group: bool,
    stdin: ?File,
    stdout: ?File,
    stderr: ?File,
    /// Set once it is reaped.
    term: ?Term = null,

    pub fn closeStdin(c: *Child, io: Io) void {
        if (c.stdin) |f| f.close(io);
        c.stdin = null;
    }

    /// Sends `sig` to the child, or to its group when it has its own. After it is reaped, only the group is signaled
    /// (what it started may still run).
    pub fn signal(c: *const Child, sig: Signal) void {
        if (c.group) return killGroup(c.pid, sig);
        if (c.term == null) killPid(c.pid, sig);
    }

    /// Null while it runs. Does not block.
    pub fn tryWait(c: *Child) ?Term {
        if (c.term) |t| return t;
        var status: c_int = 0;
        while (true) {
            const r = std.c.waitpid(c.pid, &status, std.c.W.NOHANG);
            if (r == c.pid) break;
            if (r == 0) return null;
            if (std.c.errno(r) == .INTR) continue;
            // Reaped by someone else: nothing is known of its end.
            c.term = .{ .unknown = 0 };
            return c.term;
        }
        c.term = Io.Threaded.statusToTerm(@bitCast(status));
        return c.term;
    }

    /// Waits for it to end. Cancelable; a canceled wait leaves it running.
    pub fn wait(c: *Child, io: Io) !Term {
        if (c.term) |t| return t;
        var std_child: std.process.Child = .{
            .id = c.pid,
            .thread_handle = {},
            .stdin = null,
            .stdout = null,
            .stderr = null,
            .request_resource_usage_statistics = false,
        };
        c.term = try std_child.wait(io);
        return c.term.?;
    }

    /// Null when it still runs after `duration`.
    pub fn waitTimeout(c: *Child, io: Io, duration: Io.Duration) Io.Cancelable!?Term {
        const start = Io.Clock.awake.now(io);
        var nap: i64 = 1;
        while (true) {
            if (c.tryWait()) |t| return t;
            const left = duration.nanoseconds - start.untilNow(io, .awake).nanoseconds;
            if (left <= 0) return null;
            const step: i96 = @min(left, @as(i96, nap) * std.time.ns_per_ms);
            try io.sleep(.fromNanoseconds(step), .awake);
            nap = @min(nap * 2, 10);
        }
    }

    /// SIGTERM (to its group when it has one), SIGKILL when it has not ended in `grace`; then reaped. A canceled call
    /// kills it at once, and returns error.Canceled.
    pub fn stop(c: *Child, io: Io, grace: Io.Duration) Io.Cancelable!Term {
        if (c.term) |t| return t;
        c.signal(.TERM);
        return c.waitOrKill(io, grace);
    }

    /// Waits for one that was asked to end, killing it (or its group) when it has not ended in `grace`.
    pub fn waitOrKill(c: *Child, io: Io, grace: Io.Duration) Io.Cancelable!Term {
        errdefer c.killNow();
        if (try c.waitTimeout(io, grace)) |t| return t;
        c.signal(.KILL);
        return c.wait(io) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => .{ .unknown = 0 },
        };
    }

    /// SIGKILL and reap, unless it is reaped.
    fn killNow(c: *Child) void {
        if (c.term != null) return;
        c.signal(.KILL);
        var status: c_int = 0;
        while (true) {
            const r = std.c.waitpid(c.pid, &status, 0);
            if (r == c.pid) {
                c.term = Io.Threaded.statusToTerm(@bitCast(status));
                return;
            }
            if (std.c.errno(r) != .INTR) {
                c.term = .{ .unknown = 0 };
                return;
            }
        }
    }

    fn closePipes(c: *Child, io: Io) void {
        c.closeStdin(io);
        if (c.stdout) |f| f.close(io);
        if (c.stderr) |f| f.close(io);
        c.stdout = null;
        c.stderr = null;
    }

    /// Kills one that still runs (kill_on_drop), reaps it, and closes the pipes.
    pub fn deinit(c: *Child, io: Io) void {
        c.killNow();
        c.closePipes(io);
    }

    /// Lets it run on: the pipes are closed, and it is reaped when it ends. In place of `deinit`.
    pub fn detach(c: *Child, io: Io) void {
        c.closePipes(io);
        if (c.tryWait() == null) reapLater(c.pid);
    }
};

/// The exit code, null when a signal ended it (`ExitStatus::code`).
pub fn exitCode(t: Term) ?u8 {
    return switch (t) {
        .exited => |code| code,
        else => null,
    };
}

/// Reaps a child that nobody waits for, so that it does not stay a zombie.
pub fn reapLater(pid: Pid) void {
    const Reaper = struct {
        fn run(p: Pid) void {
            var status: c_int = 0;
            while (std.c.waitpid(p, &status, 0) < 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) {}
        }
    };
    const t = std.Thread.spawn(.{}, Reaper.run, .{pid}) catch return;
    t.detach();
}

/// kill(2). Nothing for a pid of 0 or less (0 is this process's own group).
pub fn killPid(pid: Pid, sig: Signal) void {
    if (pid > 0) _ = std.c.kill(pid, sig);
}

/// To the group `pgid`: gone already is fine.
pub fn killGroup(pgid: Pid, sig: Signal) void {
    if (pgid > 0) _ = std.c.kill(-pgid, sig);
}

/// `kill(pid, 0) == 0`.
pub fn alive(pid: Pid) bool {
    return pid > 0 and std.c.kill(pid, @fromBackingInt(0)) == 0;
}

pub fn groupAlive(pgid: Pid) bool {
    return pgid > 0 and std.c.kill(-pgid, @fromBackingInt(0)) == 0;
}

/// The lines of a pipe or a file, as tokio's `lines()`: without "\n" or "\r\n", the last one also without a newline.
pub const LineReader = struct {
    reader: File.Reader,
    line: Io.Writer.Allocating,
    buffer: [4096]u8,

    /// In place: the reader points into itself.
    pub fn init(l: *LineReader, gpa: Allocator, io: Io, file: File) void {
        l.line = .init(gpa);
        l.reader = file.readerStreaming(io, &l.buffer);
    }

    pub fn deinit(l: *LineReader) void {
        l.line.deinit();
    }

    /// Null at the end. error.InvalidUtf8 for a line that is not UTF-8 (tokio fails so).
    pub fn next(l: *LineReader) error{ ReadFailed, OutOfMemory, InvalidUtf8, Canceled }!?[]const u8 {
        l.line.clearRetainingCapacity();
        const r = &l.reader.interface;
        _ = r.streamDelimiterEnding(&l.line.writer, '\n') catch |e| switch (e) {
            error.ReadFailed => return if (l.reader.err.? == error.Canceled) error.Canceled else error.ReadFailed,
            error.WriteFailed => return error.OutOfMemory,
        };
        var ended = false;
        if (r.bufferedLen() > 0) {
            r.toss(1);
            ended = true;
        }
        var text = l.line.written();
        if (!ended and text.len == 0) return null;
        if (ended and std.mem.endsWith(u8, text, "\r")) text = text[0 .. text.len - 1];
        if (!std.unicode.utf8ValidateSlice(text)) return error.InvalidUtf8;
        return text;
    }
};

/// `String::from_utf8_lossy`: `bytes` itself when it is UTF-8.
pub fn utf8Lossy(arena: Allocator, bytes: []const u8) Allocator.Error![]const u8 {
    if (std.unicode.utf8ValidateSlice(bytes)) return bytes;
    return std.fmt.allocPrint(arena, "{f}", .{std.unicode.fmtUtf8(bytes)});
}

pub const RunOptions = struct {
    argv: []const []const u8,
    cwd: ?[]const u8 = null,
    env: []const EnvVar = &.{},
    env_remove: []const []const u8 = &.{},
    clear_env: bool = false,
    own_group: bool = false,
    /// Written to its stdin while its output is read; without it, stdin is /dev/null.
    stdin: ?[]const u8 = null,
    timeout: ?Io.Duration = .fromSeconds(30),
    /// Of stdout and stderr together.
    max_buffer: usize = 1024 * 1024,
    kill_grace: Io.Duration = .fromSeconds(5),
    /// util.rs drops the output of a command that took too long; folders.rs keeps its stderr.
    keep_output_on_timeout: bool = false,
};

pub const RunResult = struct {
    /// Why it did not start.
    spawn_error: ?anyerror = null,
    not_found: bool = false,
    /// Null when it did not start.
    term: ?Term = null,
    code: ?u8 = null,
    /// It was stopped for its time or the size of its output.
    killed: bool = false,
    timed_out: bool = false,
    stdout: []const u8 = "",
    stderr: []const u8 = "",
    /// util.rs's RunError message; "" when `ok()`.
    message: []const u8 = "",

    pub fn ok(r: RunResult) bool {
        return r.code == 0 and !r.killed;
    }
};

pub const RunError = error{ Canceled, OutOfMemory, ConcurrencyUnavailable };

/// Runs a program to its end. A failure of the program is in the result, not an error.
pub fn run(arena: Allocator, io: Io, o: RunOptions) RunError!RunResult {
    var child = spawn(arena, io, .{
        .argv = o.argv,
        .cwd = o.cwd,
        .env = o.env,
        .env_remove = o.env_remove,
        .clear_env = o.clear_env,
        .own_group = o.own_group,
        .stdin = if (o.stdin != null) .pipe else .ignore,
        .stdout = .pipe,
        .stderr = .pipe,
    }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{
            .spawn_error = e,
            .not_found = e == error.FileNotFound,
            .message = try std.fmt.allocPrint(arena, "{s}: {s}", .{ o.argv[0], try @import("why.zig").osError(arena, e) }),
        },
    };
    defer child.deinit(io);

    const Writing = struct {
        fn write(wio: Io, file: File, input: []const u8) void {
            // It may end before it has read all of it.
            file.writeStreamingAll(wio, input) catch {};
            file.close(wio);
        }
    };
    var writer: ?Io.Future(void) = null;
    // Canceled before the pipes are closed.
    defer if (writer) |*w| w.cancel(io);
    if (o.stdin) |input| {
        writer = try io.concurrent(Writing.write, .{ io, child.stdin.?, input });
        // The writer closes it.
        child.stdin = null;
    }

    var buffer: File.MultiReader.Buffer(2) = undefined;
    var multi: File.MultiReader = undefined;
    multi.init(arena, io, buffer.toStreams(), &.{ child.stdout.?, child.stderr.? });
    defer multi.batch.cancel(io);
    const out = multi.reader(0);
    const err = multi.reader(1);

    const deadline: Io.Timeout = if (o.timeout) |d|
        (Io.Timeout{ .duration = .{ .raw = d, .clock = .awake } }).toDeadline(io)
    else
        .none;
    var result: RunResult = .{};
    while (true) {
        multi.fill(4096, deadline) catch |e| switch (e) {
            error.EndOfStream => break,
            error.Timeout => {
                result.killed = true;
                result.timed_out = true;
                break;
            },
            error.Canceled => return error.Canceled,
            error.ConcurrencyUnavailable => return error.ConcurrencyUnavailable,
        };
        if (out.bufferedLen() + err.bufferedLen() > o.max_buffer) {
            result.killed = true;
            break;
        }
    }
    multi.checkAnyError() catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        // A pipe that cannot be read has ended.
        else => {},
    };
    if (result.killed) child.signal(.TERM);
    const term = try child.waitOrKill(io, o.kill_grace);
    result.term = term;
    result.code = exitCode(term);
    if (!result.timed_out or o.keep_output_on_timeout) {
        result.stdout = try utf8Lossy(arena, out.buffered());
        result.stderr = try utf8Lossy(arena, err.buffered());
    }
    if (!result.ok()) {
        const args = try std.mem.join(arena, " ", o.argv[1..]);
        result.message = try std.fmt.allocPrint(arena, "Command failed: {s} {s}\n{s}", .{ o.argv[0], args, result.stderr });
    }
    return result;
}

const testing = std.testing;
const fs = @import("fs.zig");

fn sh(arena: Allocator, script: []const u8) !RunResult {
    return run(arena, testing.io, .{ .argv = &.{ "sh", "-c", script } });
}

test "output, status and messages" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var r = try sh(a, "echo out; echo err >&2");
    try testing.expect(r.ok());
    try testing.expectEqualStrings("out\n", r.stdout);
    try testing.expectEqualStrings("err\n", r.stderr);
    r = try sh(a, "echo bad >&2; exit 3");
    try testing.expectEqual(@as(?u8, 3), r.code);
    try testing.expect(!r.killed);
    try testing.expectEqualStrings("Command failed: sh -c echo bad >&2; exit 3\nbad\n", r.message);
    r = try run(a, testing.io, .{ .argv = &.{"gasho-no-such-program"} });
    try testing.expect(r.not_found);
    try testing.expectEqualStrings("gasho-no-such-program: No such file or directory (os error 2)", r.message);
    // The name the program sees is the one given, not the path found.
    r = try sh(a, "tr '\\0' ' ' < /proc/$$/cmdline");
    if (builtin.os.tag == .linux) try testing.expect(std.mem.startsWith(u8, r.stdout, "sh -c "));
}

test "environment, folder, input and lossy text" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var r = try run(a, io, .{ .argv = &.{ "/bin/sh", "-c", "echo $A-$HOME; pwd" }, .env = &.{.{ .name = "A", .value = "1" }}, .env_remove = &.{"HOME"}, .cwd = "/" });
    try testing.expectEqualStrings("1-\n/\n", r.stdout);
    r = try run(a, io, .{ .argv = &.{"/usr/bin/env"}, .clear_env = true, .env = &.{.{ .name = "ONLY", .value = "x" }} });
    try testing.expectEqualStrings("ONLY=x\n", r.stdout);
    // More than a pipe holds, both ways at once.
    const big = try a.alloc(u8, 300_000);
    @memset(big, 'x');
    r = try run(a, io, .{ .argv = &.{"cat"}, .stdin = big });
    try testing.expectEqualStrings(big, r.stdout);
    // It ends without reading its input.
    r = try run(a, io, .{ .argv = &.{"true"}, .stdin = big });
    try testing.expect(r.ok());
    r = try sh(a, "printf 'a\\377b'");
    try testing.expectEqualStrings("a\u{fffd}b", r.stdout);
}

test "too long and too much stop the group" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-proc-");
    defer t.deinit();
    const pid_file = try t.join(a, "pid");
    // A grandchild holds the pipes.
    var r = try run(a, io, .{
        .argv = &.{ "sh", "-c", "sleep 30 & echo $! > \"$1\"; echo early; wait", "sh", pid_file },
        .own_group = true,
        .timeout = .fromMilliseconds(300),
    });
    try testing.expect(r.killed and r.timed_out and !r.ok());
    try testing.expectEqualStrings("", r.stdout);
    const pid = try std.fmt.parseInt(Pid, std.mem.trim(u8, try fs.readFile(a, io, pid_file), "\n"), 10);
    var tries: usize = 0;
    while (alive(pid) and tries < 200) : (tries += 1) try io.sleep(.fromMilliseconds(10), .awake);
    try testing.expect(!alive(pid));

    // One that ignores SIGTERM is killed after the grace.
    r = try run(a, io, .{ .argv = &.{ "sh", "-c", "trap '' TERM; sleep 30" }, .own_group = true, .timeout = .fromMilliseconds(100), .kill_grace = .fromMilliseconds(100) });
    try testing.expect(r.killed and r.code == null);

    r = try run(a, io, .{ .argv = &.{"yes"}, .max_buffer = 10_000 });
    try testing.expect(r.killed and !r.timed_out);
    try testing.expect(r.stdout.len > 10_000);
}

fn runSleep(arena: Allocator, io: Io, pid_file: []const u8) void {
    _ = run(arena, io, .{ .argv = &.{ "sh", "-c", "echo $$ > \"$1\"; exec sleep 30", "sh", pid_file } }) catch {};
}

test "a canceled run kills its child" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-proc-");
    defer t.deinit();
    const pid_file = try t.join(a, "pid");
    var child_arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer child_arena.deinit();
    var future = try io.concurrent(runSleep, .{ child_arena.allocator(), io, pid_file });
    var pid: Pid = 0;
    while (pid == 0) {
        try io.sleep(.fromMilliseconds(10), .awake);
        const text = try fs.readFileIfExists(a, io, pid_file) orelse continue;
        pid = std.fmt.parseInt(Pid, std.mem.trim(u8, text, "\n"), 10) catch 0;
    }
    const start = Io.Clock.awake.now(io);
    future.cancel(io);
    try testing.expect(start.untilNow(io, .awake).toSeconds() < 5);
    try testing.expect(!alive(pid));
}

test "lines, wait, signal and detach" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var child = try spawn(a, io, .{ .argv = &.{"cat"}, .stdin = .pipe, .stdout = .pipe });
    defer child.deinit(io);
    try child.stdin.?.writeStreamingAll(io, "a\r\n\nb\r");
    child.closeStdin(io);
    var lines: LineReader = undefined;
    lines.init(testing.allocator, io, child.stdout.?);
    defer lines.deinit();
    try testing.expectEqualStrings("a", (try lines.next()).?);
    try testing.expectEqualStrings("", (try lines.next()).?);
    try testing.expectEqualStrings("b\r", (try lines.next()).?);
    try testing.expectEqual(@as(?[]const u8, null), try lines.next());
    try testing.expectEqual(Term{ .exited = 0 }, try child.wait(io));

    var sleeper = try spawn(a, io, .{ .argv = &.{ "sleep", "30" }, .own_group = true });
    defer sleeper.deinit(io);
    try testing.expectEqual(@as(?Term, null), try sleeper.waitTimeout(io, .fromMilliseconds(50)));
    try testing.expect(alive(sleeper.pid) and groupAlive(sleeper.pid));
    try testing.expectEqual(Term{ .signal = .TERM }, try sleeper.stop(io, .fromSeconds(5)));
    try testing.expect(!alive(sleeper.pid));

    var detached = try spawn(a, io, .{ .argv = &.{ "sleep", "0.05" } });
    detached.detach(io);
    var tries: usize = 0;
    while (alive(detached.pid) and tries < 300) : (tries += 1) try io.sleep(.fromMilliseconds(10), .awake);
    try testing.expect(!alive(detached.pid));
}

test "a session of its own" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-proc-");
    defer t.deinit();
    const out_path = try t.join(a, "out");
    const out = try Io.Dir.cwd().createFile(io, out_path, .{});
    defer out.close(io);
    var child = try spawn(a, io, .{
        .argv = &.{ "sh", "-c", "echo $A; pwd; ps -o sid= -p $$ | tr -d ' '" },
        .env = &.{.{ .name = "A", .value = "v" }},
        .cwd = "/",
        .new_session = true,
        .stdout = .{ .file = out },
    });
    defer child.deinit(io);
    try testing.expectEqual(Term{ .exited = 0 }, try child.wait(io));
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "v\n/\n{d}\n", .{child.pid}), try fs.readFile(a, io, out_path));
    try testing.expectError(error.FileNotFound, spawn(a, io, .{ .argv = &.{"true"}, .cwd = "/gasho-no-such", .new_session = true }));
}

test "a child has no descriptor of ours, and default signals" {
    if (builtin.os.tag != .linux) return;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    const file = try Io.Dir.cwd().openFile(io, "/etc/hostname", .{});
    defer file.close(io);
    var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var server = try address.listen(io, .{});
    defer server.deinit(io);
    var other = try spawn(a, io, .{ .argv = &.{ "sleep", "5" }, .stdin = .pipe, .stdout = .pipe });
    defer other.deinit(io);
    var r = try run(a, io, .{ .argv = &.{ "sh", "-c", "for f in /proc/$$/fd/*; do t=$(readlink $f); case $t in *hostname|socket:*) echo $t;; esac; done" } });
    // Sockets the test runner itself was given without close-on-exec would show here.
    try testing.expect(std.mem.find(u8, r.stdout, "hostname") == null);
    var socket_link: [64]u8 = undefined;
    const link_path = try std.fmt.allocPrint(a, "/proc/self/fd/{d}", .{server.socket.handle});
    const n = try Io.Dir.cwd().readLink(io, link_path, &socket_link);
    try testing.expect(std.mem.find(u8, r.stdout, socket_link[0..n]) == null);
    r = try run(a, io, .{ .argv = &.{ "grep", "-E", "^Sig(Ign|Blk):", "/proc/self/status" } });
    var it = std.mem.tokenizeScalar(u8, r.stdout, '\n');
    var seen: usize = 0;
    while (it.next()) |line| : (seen += 1) {
        const mask = try std.fmt.parseInt(u64, std.mem.trim(u8, line[std.mem.findScalar(u8, line, ':').? + 1 ..], " \t"), 16);
        // SIGPIPE (13) is neither ignored nor blocked.
        try testing.expect(mask & (1 << 12) == 0);
    }
    try testing.expectEqual(@as(usize, 2), seen);
}
