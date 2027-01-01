// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The TCP ports that the person's processes listen on, for the app to offer as pages (browser/ports.rs). Read from the
//! system's own lists (/proc on Linux, lsof on macOS): no port is connected to, and of a process only its name is told,
//! since its arguments may hold secrets.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const proc = @import("../../base/proc.zig");
const why_zig = @import("../../base/why.zig");
const Why = why_zig.Why;
const protocol = @import("../../proto/protocol.zig");

const limit = 100;
const name_chars = 100;
const failed_prefix = "待ち受けているポートを読めませんでした：";

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// A port, and the process that listens on it (its ID and name) when it can be told.
pub const Found = struct { port: u16, process: ?Process };
pub const Process = struct { pid: i32, name: []const u8 };

extern "c" fn getpgid(pid: std.c.pid_t) std.c.pid_t;

/// `not` is the process groups that are left out (the browsers' Chromiums), as gasho-daemon itself is. All in `a`.
pub fn listening(a: Allocator, io: Io, not: []const i32, why: *Why) Error![]const protocol.BrowserPort {
    const me = std.c.getpid();
    const found_ = try found(a, io, why);
    var ports: std.array_hash_map.Auto(u16, ?[]const u8) = .empty;
    for (found_) |f| {
        var name: ?[]const u8 = null;
        if (f.process) |p| {
            if (p.pid == me or std.mem.findScalar(i32, not, getpgid(p.pid)) != null) continue;
            var it: std.unicode.Utf8Iterator = .{ .bytes = p.name, .i = 0 };
            var n: usize = 0;
            while (n < name_chars) : (n += 1) _ = it.nextCodepoint() orelse break;
            if (it.i > 0) name = p.name[0..it.i];
        }
        const known = try ports.getOrPut(a, f.port);
        if (!known.found_existing or known.value_ptr.* == null) known.value_ptr.* = name;
    }
    const Entry = struct { port: u16, name: ?[]const u8 };
    const sorted = try a.alloc(Entry, ports.count());
    for (ports.keys(), ports.values(), sorted) |p, n, *o| o.* = .{ .port = p, .name = n };
    std.mem.sort(Entry, sorted, {}, struct {
        fn less(_: void, x: Entry, y: Entry) bool {
            return x.port < y.port;
        }
    }.less);
    const out = try a.alloc(protocol.BrowserPort, @min(limit, sorted.len));
    for (out, sorted[0..out.len]) |*o, e| o.* = .{ .port = e.port, .process = e.name };
    return out;
}

pub const found = if (builtin.os.tag == .macos) fromSystemLsof else fromProc;

/// `char::is_whitespace` for what a process's name can end with.
const spaces = " \t\n\r\x0b\x0c";

fn fromProc(a: Allocator, io: Io, why: *Why) Error![]const Found {
    const me = try std.fmt.allocPrint(a, "{d}", .{std.c.getuid()});
    const Socket = struct { port: u16, inode: []const u8 };
    var sockets: std.ArrayList(Socket) = .empty;
    for ([_][]const u8{ "/proc/net/tcp", "/proc/net/tcp6" }) |file| {
        const f = Io.Dir.openFileAbsolute(io, file, .{}) catch |e| {
            // Without IPv6 there is no tcp6.
            if (std.mem.endsWith(u8, file, "6")) continue;
            return why.fail(a, failed_prefix ++ "{s}", .{try why_zig.osError(a, e)});
        };
        defer f.close(io);
        var buffer: [4096]u8 = undefined;
        var reader = f.readerStreaming(io, &buffer);
        const text = reader.interface.allocRemaining(a, .unlimited) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => {
                if (std.mem.endsWith(u8, file, "6")) continue;
                return why.fail(a, failed_prefix ++ "{s}", .{try why_zig.osError(a, reader.err orelse e)});
            },
        };
        var lines = std.mem.splitScalar(u8, text, '\n');
        _ = lines.next();
        while (lines.next()) |l| {
            const s = listener(l, me) orelse continue;
            try sockets.append(a, .{ .port = s.port, .inode = s.inode });
        }
    }
    var owners: std.array_hash_map.String(i32) = .empty;
    owners: {
        var proc_dir = Io.Dir.openDirAbsolute(io, "/proc", .{ .iterate = true }) catch break :owners;
        defer proc_dir.close(io);
        var entries = proc_dir.iterate();
        while (entries.next(io) catch null) |p| {
            const pid = std.fmt.parseInt(i32, p.name, 10) catch continue;
            // Those of others cannot be read.
            var path: [64]u8 = undefined;
            const fd_path = std.fmt.bufPrint(&path, "/proc/{d}/fd", .{pid}) catch continue;
            var fds = Io.Dir.openDirAbsolute(io, fd_path, .{ .iterate = true }) catch continue;
            defer fds.close(io);
            var it = fds.iterate();
            while (it.next(io) catch null) |fd| {
                var target: [Io.Dir.max_path_bytes]u8 = undefined;
                const n = fds.readLink(io, fd.name, &target) catch continue;
                const to = target[0..n];
                if (!std.mem.startsWith(u8, to, "socket:[") or !std.mem.endsWith(u8, to, "]")) continue;
                const inode = to["socket:[".len .. to.len - 1];
                if (!owners.contains(inode)) try owners.put(a, try a.dupe(u8, inode), pid);
            }
        }
    }
    const out = try a.alloc(Found, sockets.items.len);
    for (sockets.items, out) |s, *o| {
        o.* = .{ .port = s.port, .process = null };
        const pid = owners.get(s.inode) orelse continue;
        const comm = try std.fmt.allocPrint(a, "/proc/{d}/comm", .{pid});
        const name = @import("../../base/fs.zig").readFile(a, io, comm) catch "";
        // A name that was cut in the middle of a character is not read (`read_to_string`).
        o.process = .{ .pid = pid, .name = if (std.unicode.utf8ValidateSlice(name)) std.mem.trim(u8, name, spaces) else "" };
    }
    return out;
}

/// The port and the inode of a line of /proc/net/tcp that is a socket of the user `uid` that listens.
pub fn listener(line: []const u8, uid: []const u8) ?struct { port: u16, inode: []const u8 } {
    var f: [10]?[]const u8 = @splat(null);
    var it = std.mem.tokenizeAny(u8, line, spaces);
    for (&f) |*o| o.* = it.next();
    // 0A: LISTEN.
    if (!std.mem.eql(u8, f[3] orelse return null, "0A") or !std.mem.eql(u8, f[7] orelse return null, uid)) return null;
    const local = f[1] orelse return null;
    const hex = local[if (std.mem.findScalarLast(u8, local, ':')) |i| i + 1 else 0..];
    const port = std.fmt.parseInt(u16, hex, 16) catch return null;
    return .{ .port = port, .inode = f[9] orelse return null };
}

fn fromSystemLsof(a: Allocator, io: Io, why: *Why) Error![]const Found {
    const me = try std.fmt.allocPrint(a, "{d}", .{std.c.getuid()});
    const args = [_][]const u8{ "-nP", "-a", "-u", me, "-iTCP", "-sTCP:LISTEN", "+c", "0", "-F", "pcn" };
    var argv: [args.len + 1][]const u8 = undefined;
    argv[0] = "/usr/sbin/lsof";
    @memcpy(argv[1..], &args);
    const r = proc.run(a, io, .{ .argv = &argv }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        error.ConcurrencyUnavailable => return why.fail(a, failed_prefix ++ "{t}", .{e}),
    };
    // It ends with 1 when there are none, too.
    if (!r.ok() and (r.code == null or r.killed)) return why.fail(a, failed_prefix ++ "{s}", .{r.message});
    return fromLsof(a, r.stdout);
}

/// `lsof -F pcn`: a process's ID (p) and name (c), then the address (n) of each of its sockets.
pub fn fromLsof(a: Allocator, text: []const u8) Allocator.Error![]const Found {
    var pid: i32 = 0;
    var name: []const u8 = "";
    var out: std.ArrayList(Found) = .empty;
    var lines = std.mem.splitScalar(u8, text, '\n');
    while (lines.next()) |raw| {
        const line = std.mem.trimEnd(u8, raw, "\r");
        if (line.len == 0) continue;
        const value = line[1..];
        switch (line[0]) {
            'p' => {
                pid = std.fmt.parseInt(i32, value, 10) catch 0;
                name = "";
            },
            // It writes a space as \x20.
            'c' => name = try std.mem.replaceOwned(u8, a, value, "\\x20", " "),
            'n' => {
                const last = value[if (std.mem.findScalarLast(u8, value, ':')) |i| i + 1 else 0..];
                if (std.fmt.parseInt(u16, last, 10) catch null) |port| {
                    try out.append(a, .{ .port = port, .process = .{ .pid = pid, .name = name } });
                }
            },
            else => {},
        }
    }
    return out.items;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "the lists of the systems are read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const read = try fromLsof(a, "p10\ncnode\nf20\nn*:5173\nf21\nn[::1]:5173\np11\ncMy\\x20App\nf3\nn127.0.0.1:80\n");
    try testing.expectEqual(@as(usize, 3), read.len);
    for (read, [_]struct { u16, i32, []const u8 }{ .{ 5173, 10, "node" }, .{ 5173, 10, "node" }, .{ 80, 11, "My App" } }) |got, want| {
        try testing.expectEqual(want[0], got.port);
        try testing.expectEqual(want[1], got.process.?.pid);
        try testing.expectEqualStrings(want[2], got.process.?.name);
    }
    if (builtin.os.tag != .macos) {
        const line = struct {
            fn f(al: Allocator, state: []const u8, uid: []const u8) ![]const u8 {
                return std.fmt.allocPrint(al, "   0: 0100007F:1435 00000000:0000 {s} 00000000:00000000 00:00000000 00000000  {s}        0 777 1 0 100 0", .{ state, uid });
            }
        }.f;
        const one = listener(try line(a, "0A", "1000"), "1000").?;
        try testing.expectEqual(@as(u16, 5173), one.port);
        try testing.expectEqualStrings("777", one.inode);
        try testing.expect(listener(try line(a, "01", "1000"), "1000") == null);
        try testing.expect(listener(try line(a, "0A", "0"), "1000") == null);
    }
}

/// A listening socket on a port of its own.
const Listening = struct {
    fd: std.c.fd_t,
    port: u16,

    fn init() !Listening {
        const fd = std.c.socket(std.c.AF.INET, std.c.SOCK.STREAM, 0);
        if (fd < 0) return error.SystemResources;
        _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        var at: std.c.sockaddr.in = .{ .port = 0, .addr = std.mem.nativeToBig(u32, 0x7f000001) };
        var len: std.c.socklen_t = @sizeOf(std.c.sockaddr.in);
        if (std.c.bind(fd, @ptrCast(&at), len) != 0) return error.SystemResources;
        if (std.c.listen(fd, 4) != 0) return error.SystemResources;
        if (std.c.getsockname(fd, @ptrCast(&at), &len) != 0) return error.SystemResources;
        return .{ .fd = fd, .port = std.mem.bigToNative(u16, at.port) };
    }
};

/// A process that holds `l` and, when it is told to end, exits with whether anything has connected to it.
fn holder(a: Allocator, l: Listening) !proc.Child {
    const io = testing.io;
    const script =
        \\$SIG{TERM} = sub {}; $| = 1; print "ready\n"; sleep 60;
        \\my $r = ""; vec($r, 0, 1) = 1; exit(select($r, undef, undef, 0) > 0 ? 1 : 0);
    ;
    var child = try proc.spawn(a, io, .{
        .argv = &.{ "perl", "-e", script },
        .stdin = .{ .file = .{ .handle = l.fd, .flags = .{ .nonblocking = false } } },
        .stdout = .pipe,
        .own_group = true,
    });
    errdefer child.deinit(io);
    _ = std.c.close(l.fd);
    var lines: proc.LineReader = undefined;
    lines.init(testing.allocator, io, child.stdout.?);
    defer lines.deinit();
    try testing.expectEqualStrings("ready", (try lines.next()).?);
    return child;
}

fn connected(child: *proc.Child) !bool {
    child.signal(.TERM);
    // Its group was signaled: the perl ends its sleep.
    const term = try child.wait(testing.io);
    return proc.exitCode(term) == 1;
}

fn onPort(a: Allocator, port: u16, not: []const i32) ![]const protocol.BrowserPort {
    var why: Why = .{};
    var out: std.ArrayList(protocol.BrowserPort) = .empty;
    for (try listening(a, testing.io, not, &why)) |p| if (p.port == port) try out.append(a, p);
    return out.items;
}

// 4rtofl/Gasho.Daemon#429, 13: the port of another process is told, by its name, and nothing connects to it
test "a port a process listens on is told and not connected to" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const first = try Listening.init();
    // gasho-daemon's own is left out; then a child has it alone.
    try testing.expectEqual(@as(usize, 0), (try onPort(a, first.port, &.{})).len);
    var child = try holder(a, first);
    defer child.deinit(io);
    const told = try onPort(a, first.port, &.{});
    const hidden = try onPort(a, first.port, &.{child.pid});
    try testing.expect(!try connected(&child));
    try testing.expectEqual(@as(usize, 1), told.len);
    try testing.expect(std.mem.startsWith(u8, told[0].process.?, "perl"));
    try testing.expectEqual(@as(usize, 0), hidden.len);
    var why: Why = .{};
    const all = try listening(a, io, &.{}, &why);
    for (1..all.len) |i| try testing.expect(all[i - 1].port < all[i].port);
    // The holder does tell of a connection.
    const second = try Listening.init();
    var other = try holder(a, second);
    defer other.deinit(io);
    const fd = std.c.socket(std.c.AF.INET, std.c.SOCK.STREAM, 0);
    defer _ = std.c.close(fd);
    const at: std.c.sockaddr.in = .{ .port = std.mem.nativeToBig(u16, second.port), .addr = std.mem.nativeToBig(u32, 0x7f000001) };
    try testing.expectEqual(@as(c_int, 0), std.c.connect(fd, @ptrCast(&at), @sizeOf(std.c.sockaddr.in)));
    try testing.expect(try connected(&other));
}
