// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Unix sockets by libc: what the host and its hooks need of std's UnixStream and UnixListener. SIGPIPE is ignored by
//! main, so a write to a closed connection only fails.

const std = @import("std");
const builtin = @import("builtin");

pub const Fd = std.c.fd_t;
pub const Error = error{ Failed, TimedOut };

/// The errno of the last failure, as std::io::Error words it: "No such file or directory (os error 2)".
pub fn lastError(buf: []u8) []const u8 {
    const e = std.c._errno().*;
    return std.fmt.bufPrint(buf, "{s} (os error {d})", .{ std.mem.span(strerror(e)), e }) catch "error";
}

extern "c" fn strerror(errnum: c_int) [*:0]u8;

/// A socket's path is shorter than this.
pub const path_max = @typeInfo(@FieldType(std.c.sockaddr.un, "path")).array.len;

fn address(path: []const u8) ?std.c.sockaddr.un {
    var a: std.c.sockaddr.un = .{ .path = @splat(0) };
    if (path.len >= a.path.len) return null;
    @memcpy(a.path[0..path.len], path);
    return a;
}

fn socket() ?Fd {
    const fd = std.c.socket(std.c.AF.UNIX, std.c.SOCK.STREAM, 0);
    if (fd < 0) return null;
    _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    return fd;
}

/// `set_write_timeout` / `set_read_timeout`; `ns` null takes the limit away.
pub fn setTimeout(fd: Fd, which: enum { read, write }, ns: ?i64) void {
    var tv: std.c.timeval = .{ .sec = 0, .usec = 0 };
    if (ns) |n| {
        const us = @max(@divFloor(n, 1000), 1);
        tv.sec = @intCast(@divFloor(us, 1_000_000));
        tv.usec = @intCast(@mod(us, 1_000_000));
    }
    const opt: u32 = if (which == .read) std.c.SO.RCVTIMEO else std.c.SO.SNDTIMEO;
    _ = std.c.setsockopt(fd, std.c.SOL.SOCKET, opt, &tv, @sizeOf(std.c.timeval));
}

/// Connects to the socket at `path`; with `limit`, waits no longer than that while the server takes no connection.
pub fn connect(path: []const u8, limit: ?i64) Error!Fd {
    var a = address(path) orelse return error.Failed;
    const fd = socket() orelse return error.Failed;
    errdefer close(fd);
    if (limit) |n| setTimeout(fd, .write, n);
    while (std.c.connect(fd, @ptrCast(&a), @sizeOf(std.c.sockaddr.un)) != 0) {
        const e = std.c._errno().*;
        if (e == @backingInt(std.c.E.INTR)) continue;
        if (e == @backingInt(std.c.E.AGAIN)) return error.TimedOut;
        return error.Failed;
    }
    return fd;
}

/// A socket that listens at `path`. On failure errno says why.
pub fn listen(path: []const u8) Error!Fd {
    var a = address(path) orelse {
        std.c._errno().* = @backingInt(std.c.E.NAMETOOLONG);
        return error.Failed;
    };
    const fd = socket() orelse return error.Failed;
    if (std.c.bind(fd, @ptrCast(&a), @sizeOf(std.c.sockaddr.un)) != 0 or std.c.listen(fd, 128) != 0) {
        const e = std.c._errno().*;
        close(fd);
        std.c._errno().* = e;
        return error.Failed;
    }
    return fd;
}

/// Null once the listener cannot take any more.
pub fn accept(fd: Fd) ?Fd {
    while (true) {
        const c = std.c.accept(fd, null, null);
        if (c >= 0) {
            _ = std.c.fcntl(c, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
            return c;
        }
        const e = std.c._errno().*;
        if (e == @backingInt(std.c.E.INTR) or e == @backingInt(std.c.E.CONNABORTED)) continue;
        // Out of descriptors: a moment, and again.
        if (e == @backingInt(std.c.E.MFILE) or e == @backingInt(std.c.E.NFILE)) {
            @import("sync.zig").sleepMs(50);
            continue;
        }
        return null;
    }
}

pub fn close(fd: Fd) void {
    _ = std.c.close(fd);
}

pub fn shutdownWrite(fd: Fd) void {
    _ = std.c.shutdown(fd, std.c.SHUT.WR);
}

/// Writes all of `bytes`; false when it cannot.
pub fn writeAll(fd: Fd, bytes: []const u8) bool {
    var left = bytes;
    while (left.len > 0) {
        const n = std.c.write(fd, left.ptr, left.len);
        if (n < 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
        if (n <= 0) return false;
        left = left[@intCast(n)..];
    }
    return true;
}

/// One read, EINTR tried again: 0 at the end, null on a failure.
pub fn read(fd: Fd, buf: []u8) ?usize {
    while (true) {
        const n = std.c.read(fd, buf.ptr, buf.len);
        if (n >= 0) return @intCast(n);
        if (std.c._errno().* != @backingInt(std.c.E.INTR)) return null;
    }
}

/// All that is read until the end; null on a failure.
pub fn readToEnd(gpa: std.mem.Allocator, fd: Fd) ?[]u8 {
    var out: std.ArrayList(u8) = .empty;
    var buf: [4096]u8 = undefined;
    while (true) {
        const n = read(fd, &buf) orelse break;
        if (n == 0) return out.toOwnedSlice(gpa) catch null;
        out.appendSlice(gpa, buf[0..n]) catch break;
    }
    out.deinit(gpa);
    return null;
}
