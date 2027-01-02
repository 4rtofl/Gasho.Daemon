// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The terminal's settings as the C library has them. std.c.termios of Zig 0.17.1 on Linux is the kernel's struct (44
//! bytes, 19 control characters, the speeds at 36 and 40); glibc and musl read and write theirs (60 bytes, 32 control
//! characters, the speeds at 52 and 56). Passing std.c.termios to them writes past its end: only this type goes to
//! the C library.

const std = @import("std");
const builtin = @import("builtin");

pub const Termios = if (builtin.os.tag == .linux) extern struct {
    iflag: std.c.tc_iflag_t,
    oflag: std.c.tc_oflag_t,
    cflag: std.c.tc_cflag_t,
    lflag: std.c.tc_lflag_t,
    line: std.c.cc_t,
    cc: [32]std.c.cc_t,
    ispeed: std.c.speed_t,
    ospeed: std.c.speed_t,
} else std.c.termios;

comptime {
    // <bits/termios-struct.h> of glibc, <bits/termios.h> of musl.
    if (builtin.os.tag == .linux) std.debug.assert(@sizeOf(Termios) == 60 and @offsetOf(Termios, "ispeed") == 52);
}

pub extern "c" fn tcgetattr(fd: c_int, t: *Termios) c_int;
pub extern "c" fn tcsetattr(fd: c_int, actions: c_int, t: *const Termios) c_int;
pub extern "c" fn cfmakeraw(t: *Termios) void;
pub extern "c" fn cfsetispeed(t: *Termios, speed: std.c.speed_t) c_int;
pub extern "c" fn cfsetospeed(t: *Termios, speed: std.c.speed_t) c_int;

/// TCSANOW.
pub const now: c_int = 0;

extern "c" fn openpty(master: *c_int, slave: *c_int, name: ?[*]u8, termp: ?*const Termios, winp: ?*const std.c.winsize) c_int;

test "the C library keeps within the terminal's settings" {
    var master: c_int = -1;
    var slave: c_int = -1;
    try std.testing.expectEqual(0, openpty(&master, &slave, null, null, null));
    defer _ = std.c.close(master);
    defer _ = std.c.close(slave);
    var buf: [256]u8 align(@alignOf(Termios)) = @splat(0xaa);
    const t: *Termios = @ptrCast(&buf);
    try std.testing.expectEqual(0, tcgetattr(slave, t));
    cfmakeraw(t);
    try std.testing.expectEqual(0, cfsetispeed(t, .B38400));
    try std.testing.expectEqual(0, cfsetospeed(t, .B38400));
    try std.testing.expectEqual(0, tcsetattr(slave, now, t));
    for (buf[@sizeOf(Termios)..]) |b| try std.testing.expectEqual(0xaa, b);
}
