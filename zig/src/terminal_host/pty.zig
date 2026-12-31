// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The program in a pseudo-terminal, started as node-pty starts it (terminal-host/src/pty.rs): the same terminal
//! settings, TERM and PWD added to its environment, and a program that cannot be run ends with code 1.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;

pub const Spawned = struct { master: std.c.fd_t, pid: std.c.pid_t };

pub const EnvVar = struct { key: []const u8, value: []const u8 };

pub const Program = struct {
    file: []const u8,
    args: []const []const u8,
    cwd: []const u8,
    env: []const EnvVar,
    cols: u16,
    rows: u16,
};

extern "c" fn openpty(master: *c_int, slave: *c_int, name: ?[*]u8, termp: ?*std.c.termios, winp: ?*std.c.winsize) c_int;
extern "c" fn fork() std.c.pid_t;
extern "c" fn ioctl(fd: c_int, request: c_ulong, ...) c_int;
extern "c" fn cfsetispeed(t: *std.c.termios, speed: std.c.speed_t) c_int;
extern "c" fn cfsetospeed(t: *std.c.termios, speed: std.c.speed_t) c_int;
extern "c" fn sigprocmask(how: c_int, set: *const std.c.sigset_t, old: ?*std.c.sigset_t) c_int;
extern "c" fn signal(sig: c_int, handler: ?*const fn (c_int) callconv(.c) void) ?*const fn (c_int) callconv(.c) void;

const tiocsctty: c_ulong = if (builtin.os.tag.isDarwin()) 0x20007461 else 0x540e;
const tiocswinsz: c_ulong = if (builtin.os.tag.isDarwin()) 0x80087467 else 0x5414;

fn winsize(cols: u16, rows: u16) std.c.winsize {
    return .{ .row = rows, .col = cols, .xpixel = 0, .ypixel = 0 };
}

/// node-pty's terminal settings (pty.cc), UTF-8 input included.
fn settings() std.c.termios {
    var t: std.c.termios = std.mem.zeroes(std.c.termios);
    t.iflag.ICRNL = true;
    t.iflag.IXON = true;
    t.iflag.IXANY = true;
    t.iflag.IMAXBEL = true;
    t.iflag.BRKINT = true;
    t.iflag.IUTF8 = true;
    t.oflag.OPOST = true;
    t.oflag.ONLCR = true;
    t.cflag.CREAD = true;
    t.cflag.CSIZE = .CS8;
    t.cflag.HUPCL = true;
    t.lflag.ICANON = true;
    t.lflag.ISIG = true;
    t.lflag.IEXTEN = true;
    t.lflag.ECHO = true;
    t.lflag.ECHOE = true;
    t.lflag.ECHOK = true;
    t.lflag.ECHOKE = true;
    t.lflag.ECHOCTL = true;
    const cc = &t.cc;
    const set = struct {
        fn f(c: *@TypeOf(t.cc), v: std.c.V, x: u8) void {
            c[@intFromEnum(v)] = x;
        }
    }.f;
    set(cc, .EOF, 4);
    set(cc, .EOL, 0xff);
    set(cc, .EOL2, 0xff);
    set(cc, .ERASE, 0x7f);
    set(cc, .WERASE, 23);
    set(cc, .KILL, 21);
    set(cc, .REPRINT, 18);
    set(cc, .INTR, 3);
    set(cc, .QUIT, 0x1c);
    set(cc, .SUSP, 26);
    set(cc, .START, 17);
    set(cc, .STOP, 19);
    set(cc, .LNEXT, 22);
    set(cc, .DISCARD, 15);
    set(cc, .MIN, 1);
    set(cc, .TIME, 0);
    if (builtin.os.tag.isDarwin()) {
        set(cc, .DSUSP, 25);
        set(cc, .STATUS, 20);
    }
    _ = cfsetispeed(&t, .B38400);
    _ = cfsetospeed(&t, .B38400);
    return t;
}

fn cstring(arena: Allocator, s: []const u8, why: *[]const u8) error{ Invalid, OutOfMemory }![:0]const u8 {
    if (std.mem.findScalar(u8, s, 0) != null) {
        why.* = try std.fmt.allocPrint(arena, "a NUL byte in {f}", .{@import("../base/json.zig").Value{ .string = s }});
        return error.Invalid;
    }
    return arena.dupeSentinel(u8, s, 0);
}

/// Where the program is looked for: as it is when it has a "/", else in the PATH of its own environment (execvp's).
fn candidates(arena: Allocator, file: []const u8, env: []const EnvVar, why: *[]const u8) error{ Invalid, OutOfMemory }![]const [:0]const u8 {
    var out: std.ArrayList([:0]const u8) = .empty;
    if (std.mem.findScalar(u8, file, '/') != null) {
        try out.append(arena, try cstring(arena, file, why));
        return out.items;
    }
    var path: []const u8 = "/usr/bin:/bin";
    for (env) |v| if (std.mem.eql(u8, v.key, "PATH")) {
        path = v.value;
    };
    var it = std.mem.splitScalar(u8, path, ':');
    while (it.next()) |dir| {
        try out.append(arena, try cstring(arena, try std.fmt.allocPrint(arena, "{s}/{s}", .{ if (dir.len == 0) "." else dir, file }), why));
    }
    return out.items;
}

/// Starts the program in a new pseudo-terminal. Called before any other thread starts: the child between fork and exec
/// may then use what the parent had set up. On failure `why` says why (in `arena`).
pub fn spawn(arena: Allocator, p: Program, why: *[]const u8) error{ Failed, OutOfMemory }!Spawned {
    return spawnOr(arena, p, why) catch |e| switch (e) {
        error.Invalid, error.Failed => error.Failed,
        error.OutOfMemory => error.OutOfMemory,
    };
}

fn spawnOr(arena: Allocator, p: Program, why: *[]const u8) error{ Invalid, Failed, OutOfMemory }!Spawned {
    var env: std.ArrayList(EnvVar) = .empty;
    for (p.env) |v| {
        if (!std.mem.eql(u8, v.key, "PWD") and !std.mem.eql(u8, v.key, "TERM")) try env.append(arena, v);
    }
    try env.append(arena, .{ .key = "PWD", .value = p.cwd });
    try env.append(arena, .{ .key = "TERM", .value = "xterm-256color" });

    var argv = try arena.allocSentinel(?[*:0]const u8, p.args.len + 1, null);
    argv[0] = (try cstring(arena, p.file, why)).ptr;
    for (p.args, 1..) |a, i| argv[i] = (try cstring(arena, a, why)).ptr;
    var envp = try arena.allocSentinel(?[*:0]const u8, env.items.len, null);
    for (env.items, 0..) |v, i| {
        envp[i] = (try cstring(arena, try std.fmt.allocPrint(arena, "{s}={s}", .{ v.key, v.value }), why)).ptr;
    }
    const paths = try candidates(arena, p.file, env.items, why);
    const cwd = try cstring(arena, p.cwd, why);
    const failed = try std.fmt.allocPrint(arena, "gasho-terminal-host: cannot run {s}\r\n", .{p.file});

    var master: c_int = -1;
    var slave: c_int = -1;
    var t = settings();
    var ws = winsize(p.cols, p.rows);
    if (openpty(&master, &slave, null, &t, &ws) != 0) return osFailure(arena, why);
    for ([_]c_int{ master, slave }) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));

    // No other thread runs yet; the child only makes system calls before exec or _exit.
    const pid = fork();
    if (pid < 0) return osFailure(arena, why);
    if (pid == 0) {
        _ = std.c.setsid();
        _ = ioctl(slave, tiocsctty, @as(c_int, 0));
        for (0..3) |to| _ = std.c.dup2(slave, @intCast(to));
        // The signals this process ignores or blocks (SIGPIPE, SIGTERM, SIGHUP) are the program's to handle.
        var none: std.c.sigset_t = undefined;
        _ = std.c.sigemptyset(&none);
        _ = sigprocmask(if (builtin.os.tag.isDarwin()) 3 else 2, &none, null); // SIG_SETMASK
        var sig: c_int = 1;
        while (sig < 32) : (sig += 1) _ = signal(sig, null); // SIG_DFL
        if (std.c.chdir(cwd.ptr) == 0) {
            for (paths) |path| _ = std.c.execve(path.ptr, argv.ptr, envp.ptr);
        }
        _ = std.c.write(2, failed.ptr, failed.len);
        std.c._exit(1);
    }
    _ = std.c.close(slave);
    return .{ .master = master, .pid = pid };
}

extern "c" fn strerror(errnum: c_int) [*:0]u8;

/// As std::io::Error words the last error of the system.
fn osFailure(arena: Allocator, why: *[]const u8) error{ Failed, OutOfMemory } {
    const e = std.c._errno().*;
    why.* = try std.fmt.allocPrint(arena, "{s} (os error {d})", .{ std.mem.span(strerror(e)), e });
    return error.Failed;
}

pub fn resize(master: std.c.fd_t, cols: u16, rows: u16) void {
    var ws = winsize(cols, rows);
    // A closed terminal only makes the call fail.
    _ = ioctl(master, tiocswinsz, &ws);
}
