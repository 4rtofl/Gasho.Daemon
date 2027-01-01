// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A command run in a pseudo-terminal of its own (accounts/pty.rs), for a CLI that asks the person something only on a
//! terminal (`claude auth login`, which waits for the code its page shows). What it writes is kept, at most MAX_OUTPUT.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const proc = @import("../../base/proc.zig");
const util = @import("../../base/util.zig");

const MAX_OUTPUT: usize = 256 * 1024;

extern "c" fn fork() std.c.pid_t;
extern "c" fn grantpt(fd: c_int) c_int;
extern "c" fn unlockpt(fd: c_int) c_int;
extern "c" fn ptsname(fd: c_int) ?[*:0]u8;
extern "c" fn ioctl(fd: c_int, request: c_ulong, ...) c_int;

const tiocsctty: c_ulong = if (builtin.os.tag.isDarwin()) 0x20007461 else 0x540e;
const tiocswinsz: c_ulong = if (builtin.os.tag.isDarwin()) 0x80087467 else 0x5414;

/// ptsname's answer is in a buffer that its next call writes over.
var naming: std.atomic.Mutex = .unlocked;

fn openFile(path: [*:0]const u8) !std.c.fd_t {
    // Without O_NOCTTY, a daemon with no terminal could get this one as its own. Close-on-exec from the moment it is
    // open: what another thread starts does not get it (4rtofl/Gasho.Epic#1682).
    const fd = std.c.open(path, .{ .ACCMODE = .RDWR, .NOCTTY = true, .CLOEXEC = true }, @as(std.c.mode_t, 0));
    if (fd < 0) return error.OpenTerminal;
    return fd;
}

/// A new pseudo-terminal of `rows` by `cols`: its master and its slave.
fn openTerminal(rows: u16, cols: u16) !struct { master: std.c.fd_t, slave: std.c.fd_t } {
    const master = try openFile("/dev/ptmx");
    errdefer _ = std.c.close(master);
    if (grantpt(master) != 0 or unlockpt(master) != 0) return error.OpenTerminal;
    var name_buf: [128]u8 = undefined;
    const name: [:0]const u8 = name: {
        while (!naming.tryLock()) std.atomic.spinLoopHint();
        defer naming.unlock();
        const n = ptsname(master) orelse return error.OpenTerminal;
        break :name std.fmt.bufPrintSentinel(&name_buf, "{s}", .{std.mem.span(n)}, 0) catch return error.OpenTerminal;
    };
    const slave = try openFile(name.ptr);
    errdefer _ = std.c.close(slave);
    var size: std.c.winsize = .{ .row = rows, .col = cols, .xpixel = 0, .ypixel = 0 };
    if (ioctl(slave, tiocswinsz, &size) != 0) return error.OpenTerminal;
    return .{ .master = master, .slave = slave };
}

pub const PtyChild = struct {
    gpa: Allocator,
    io: Io,
    refs: std.atomic.Value(u32) = .init(1),
    pid: std.c.pid_t,
    master: std.c.fd_t,
    mutex: Io.Mutex = .init,
    out: std.ArrayList(u8) = .empty,
    /// Its exit code (-1 when a signal ended it), once it ended.
    code: ?i32 = null,
    done: std.atomic.Value(bool) = .init(false),
    stop_reading: std.atomic.Value(bool) = .init(false),
    reader: std.Thread = undefined,
    waiter: std.Thread = undefined,

    /// Starts `file args…` with `env` alone, in a session of its own whose terminal is a new pseudo-terminal, wide
    /// enough for a long URL to stay on one line.
    pub fn spawn(gpa: Allocator, io: Io, file: []const u8, args: []const []const u8, env: []const util.EnvVar) !*PtyChild {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var path: []const u8 = "/bin:/usr/bin";
        const envp = try a.allocSentinel(?[*:0]const u8, env.len, null);
        for (env, envp[0..env.len]) |v, *slot| {
            if (std.mem.eql(u8, v[0], "PATH")) path = v[1];
            slot.* = (try std.fmt.allocPrintSentinel(a, "{s}={s}", .{ v[0], v[1] }, 0)).ptr;
        }
        const program = try proc.which(a, io, file, path);
        const exe = try a.dupeSentinel(u8, program, 0);
        const argv = try a.allocSentinel(?[*:0]const u8, args.len + 1, null);
        argv[0] = (try a.dupeSentinel(u8, file, 0)).ptr;
        for (args, argv[1 .. args.len + 1]) |arg, *slot| slot.* = (try a.dupeSentinel(u8, arg, 0)).ptr;

        const t = try openTerminal(50, 1000);
        errdefer _ = std.c.close(t.master);
        var err_pipe: [2]std.c.fd_t = undefined;
        {
            errdefer _ = std.c.close(t.slave);
            if (std.c.pipe(&err_pipe) != 0) return error.SystemResources;
            for (err_pipe) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        }
        const pid = fork();
        if (pid < 0) {
            _ = std.c.close(t.slave);
            _ = std.c.close(err_pipe[0]);
            _ = std.c.close(err_pipe[1]);
            return error.SystemResources;
        }
        if (pid == 0) {
            child: {
                if (std.c.setsid() < 0) break :child;
                if (ioctl(t.slave, tiocsctty, @as(c_int, 0)) < 0) break :child;
                for (0..3) |to| {
                    const n: std.c.fd_t = @intCast(to);
                    if (t.slave == n) {
                        _ = std.c.fcntl(n, std.c.F.SETFD, @as(c_int, 0));
                    } else if (std.c.dup2(t.slave, n) < 0) break :child;
                }
                _ = std.c.execve(exe, argv.ptr, envp.ptr);
            }
            var errno: c_int = std.c._errno().*;
            _ = std.c.write(err_pipe[1], std.mem.asBytes(&errno), @sizeOf(c_int));
            std.c._exit(127);
        }
        _ = std.c.close(t.slave);
        _ = std.c.close(err_pipe[1]);
        defer _ = std.c.close(err_pipe[0]);
        var errno: c_int = 0;
        while (true) {
            const n = std.c.read(err_pipe[0], std.mem.asBytes(&errno), @sizeOf(c_int));
            if (n < 0 and std.c.errno(n) == .INTR) continue;
            if (n != @sizeOf(c_int)) break;
            var status: c_int = 0;
            while (std.c.waitpid(pid, &status, 0) < 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) {}
            return if (errno == @backingInt(std.c.E.ACCES)) error.AccessDenied else error.FileNotFound;
        }

        const me = try gpa.create(PtyChild);
        me.* = .{ .gpa = gpa, .io = io, .pid = pid, .master = t.master };
        errdefer {
            _ = std.c.kill(-pid, .KILL);
            gpa.destroy(me);
        }
        me.reader = try std.Thread.spawn(.{}, read, .{me});
        me.waiter = try std.Thread.spawn(.{}, wait, .{me});
        return me;
    }

    fn read(me: *PtyChild) void {
        var buf: [4096]u8 = undefined;
        while (!me.stop_reading.load(.acquire)) {
            var fds = [_]std.posix.pollfd{.{ .fd = me.master, .events = std.posix.POLL.IN, .revents = 0 }};
            const ready = std.posix.poll(&fds, 100) catch break;
            if (ready == 0) continue;
            // It ends with EIO once no process has the terminal open.
            const n = std.c.read(me.master, &buf, buf.len);
            if (n <= 0) {
                if (n < 0 and std.c.errno(n) == .INTR) continue;
                break;
            }
            me.mutex.lockUncancelable(me.io);
            defer me.mutex.unlock(me.io);
            if (me.out.items.len < MAX_OUTPUT) me.out.appendSlice(me.gpa, buf[0..@intCast(n)]) catch {};
        }
    }

    fn wait(me: *PtyChild) void {
        var status: c_int = 0;
        var code: i32 = -1;
        while (true) {
            const r = std.c.waitpid(me.pid, &status, 0);
            if (r == me.pid) {
                const term = Io.Threaded.statusToTerm(@bitCast(status));
                if (term == .exited) code = term.exited;
                break;
            }
            if (std.c.errno(r) != .INTR) break;
        }
        me.mutex.lockUncancelable(me.io);
        me.code = code;
        me.mutex.unlock(me.io);
        me.done.store(true, .release);
    }

    /// What it wrote so far, in `a`.
    pub fn output(me: *PtyChild, a: Allocator) Allocator.Error![]const u8 {
        me.mutex.lockUncancelable(me.io);
        defer me.mutex.unlock(me.io);
        return util.utf8Lossy(a, try a.dupe(u8, me.out.items));
    }

    /// Its exit code, once it ended.
    pub fn exited(me: *PtyChild) ?i32 {
        me.mutex.lockUncancelable(me.io);
        defer me.mutex.unlock(me.io);
        return me.code;
    }

    /// Waits a little for it to write or end.
    pub fn waitOutput(me: *PtyChild) Io.Cancelable!void {
        try me.io.sleep(.fromMilliseconds(20), .awake);
    }

    /// Types `bytes` into its terminal.
    pub fn write(me: *PtyChild, bytes: []const u8) !void {
        if (me.exited() != null) return error.BrokenPipe;
        var rest = bytes;
        while (rest.len > 0) {
            const n = std.c.write(me.master, rest.ptr, rest.len);
            if (n <= 0) {
                if (n < 0 and std.c.errno(n) == .INTR) continue;
                return error.BrokenPipe;
            }
            rest = rest[@intCast(n)..];
        }
    }

    /// Stops it and what it started (its session's group).
    pub fn kill(me: *PtyChild) void {
        if (me.exited() == null) _ = std.c.kill(-me.pid, .TERM);
    }

    pub fn retain(me: *PtyChild) *PtyChild {
        _ = me.refs.fetchAdd(1, .monotonic);
        return me;
    }

    pub fn release(me: *PtyChild) void {
        if (me.refs.fetchSub(1, .acq_rel) != 1) return;
        me.kill();
        var waited: u32 = 0;
        const nap: std.c.timespec = .{ .sec = 0, .nsec = 10 * std.time.ns_per_ms };
        while (!me.done.load(.acquire)) : (waited += 1) {
            if (waited == 200) _ = std.c.kill(-me.pid, .KILL);
            _ = std.c.nanosleep(&nap, null);
        }
        me.waiter.join();
        me.stop_reading.store(true, .release);
        me.reader.join();
        _ = std.c.close(me.master);
        me.out.deinit(me.gpa);
        me.gpa.destroy(me);
    }
};

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

/// What the script printed, up to its end.
fn saidBy(a: Allocator, child: *PtyChild) ![]const u8 {
    var waited: usize = 0;
    while (std.mem.find(u8, try child.output(a), "end\r\n") == null) : (waited += 1) {
        try testing.expect(waited < 1000);
        try child.waitOutput();
    }
    const said = try std.mem.replaceOwned(u8, a, try child.output(a), "\r\n", "\n");
    try testing.expect(std.mem.endsWith(u8, said, "end\n"));
    return said[0 .. said.len - 4];
}

fn login(script: []const u8) !*PtyChild {
    var buf: [1024]u8 = undefined;
    const full = try std.fmt.bufPrint(&buf, "{s}; echo end; exec /bin/sleep 60", .{script});
    return PtyChild.spawn(testing.allocator, testing.io, "/bin/sh", &.{ "-c", full }, &.{});
}

test "no process has a logins terminal besides the login as its stdin stdout and stderr" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var failure: util.RunError = .{};
    const before = try util.run(a, testing.io, "/bin/sh", &.{ "-c", util.say_held }, .{}, &failure);
    const child = try login(util.say_held);
    defer child.release();
    try testing.expectEqualStrings(before, try saidBy(a, child));
    try testing.expectEqualStrings(before, try util.run(a, testing.io, "/bin/sh", &.{ "-c", util.say_held }, .{}, &failure));
}

test "a login has its terminal as the controlling one wide enough for a long url" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const child = try login("/bin/stty size </dev/tty; [ -t 0 ] && [ -t 1 ] && [ -t 2 ] && echo all");
    defer child.release();
    try testing.expectEqualStrings("50 1000\nall\n", try saidBy(arena.allocator(), child));
}
