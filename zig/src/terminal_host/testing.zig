// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of the host and of the daemon's terminals share: the host to run, a folder in /tmp (the paths of Unix
//! sockets must stay short), and a stand-in for gasho-daemon's hook server.

const std = @import("std");
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const sync = @import("sync.zig");
const unix = @import("unix.zig");

/// The terminal host to run: the one built beside the tests, or GASHO_TEST_HOST.
pub fn hostProgram() []const u8 {
    return util.getenv("GASHO_TEST_HOST") orelse @import("test_paths").terminal_host;
}

extern "c" fn mkdtemp(template: [*:0]u8) ?[*:0]u8;

/// A folder of the test's own in /tmp, removed with all in it.
pub const Dir = struct {
    buf: [32]u8,
    len: usize,

    pub fn init() !Dir {
        var d: Dir = .{ .buf = @splat(0), .len = 0 };
        const template = "/tmp/gsh-XXXXXX";
        @memcpy(d.buf[0..template.len], template);
        if (mkdtemp(@ptrCast(&d.buf)) == null) return error.Failed;
        d.len = template.len;
        return d;
    }

    pub fn path(d: *const Dir) []const u8 {
        return d.buf[0..d.len];
    }

    /// `<folder>/<name>`, in `arena`.
    pub fn join(d: *const Dir, arena: Allocator, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(arena, "{s}/{s}", .{ d.path(), name });
    }

    pub fn deinit(d: *Dir) void {
        std.Io.Dir.cwd().deleteTree(std.testing.io, d.path()) catch {};
    }
};

pub const deadline_ns = 5 * std.time.ns_per_s;

/// A request the hook server got: all of it, head and body.
pub const Server = struct {
    listener: unix.Fd,
    thread: std.Thread,
    mutex: sync.Mutex = .{},
    got: std.ArrayList([]u8) = .empty,
    /// What it answers each request with.
    answer: []const u8,

    pub fn start(path: []const u8, status: []const u8, body: []const u8) !*Server {
        const gpa = std.heap.page_allocator;
        unlink(path);
        const s = try gpa.create(Server);
        s.* = .{
            .listener = try unix.listen(path),
            .thread = undefined,
            .answer = try std.fmt.allocPrint(gpa, "HTTP/1.1 {s}\r\ncontent-type: application/json\r\ncontent-length: {d}\r\n\r\n{s}", .{ status, body.len, body }),
        };
        s.thread = try std.Thread.spawn(.{}, run, .{s});
        return s;
    }

    fn run(s: *Server) void {
        const gpa = std.heap.page_allocator;
        while (unix.accept(s.listener)) |c| {
            defer unix.close(c);
            var got: std.ArrayList(u8) = .empty;
            var buf: [4096]u8 = undefined;
            while (true) {
                const n = unix.read(c, &buf) orelse break;
                got.appendSlice(gpa, buf[0..n]) catch break;
                if (n == 0 or whole(got.items)) break;
            }
            s.mutex.lock();
            s.got.append(gpa, got.toOwnedSlice(gpa) catch continue) catch {};
            s.mutex.unlock();
            _ = unix.writeAll(c, s.answer);
        }
    }

    fn whole(text: []const u8) bool {
        const at = std.mem.find(u8, text, "\r\n\r\n") orelse return false;
        var lines = std.mem.splitSequence(u8, text[0..at], "\r\n");
        var length: usize = 0;
        while (lines.next()) |l| {
            if (std.ascii.startsWithIgnoreCase(l, "content-length: ")) length = std.fmt.parseInt(usize, l[16..], 10) catch 0;
        }
        return text.len >= at + 4 + length;
    }

    pub fn count(s: *Server) usize {
        s.mutex.lock();
        defer s.mutex.unlock();
        return s.got.items.len;
    }

    pub fn request(s: *Server, i: usize) []const u8 {
        s.mutex.lock();
        defer s.mutex.unlock();
        return s.got.items[i];
    }

    pub fn stop(s: *Server) void {
        const gpa = std.heap.page_allocator;
        _ = std.c.shutdown(s.listener, std.c.SHUT.RDWR);
        s.thread.join();
        unix.close(s.listener);
        for (s.got.items) |g| gpa.free(g);
        s.got.deinit(gpa);
        gpa.free(s.answer);
        gpa.destroy(s);
    }
};

pub fn unlink(path: []const u8) void {
    var buf: [256]u8 = @splat(0);
    @memcpy(buf[0..path.len], path);
    _ = std.c.unlink(@ptrCast(&buf));
}

/// Ends every terminal host whose socket is in `dir` or below (4rtofl/Gasho.Epic#925): a test that fails part-way
/// leaves no host running, nor its program. A host is a session of its own (setsid), to outlive the daemon, and nothing
/// ends it once the test's folder is gone.
pub fn killHosts(dir: []const u8) void {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = std.testing.io;
    var d = std.Io.Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch return;
    defer d.close(io);
    var walker = d.walk(a) catch return;
    defer walker.deinit();
    while (walker.next(io) catch null) |e| {
        if (!std.mem.endsWith(u8, e.path, ".sock")) continue;
        const socket = std.fmt.allocPrint(a, "{s}/{s}", .{ dir, e.path }) catch return;
        const c = unix.connect(socket, 2 * std.time.ns_per_s) catch continue;
        defer unix.close(c);
        unix.setTimeout(c, .read, 2 * std.time.ns_per_s);
        if (unix.writeAll(c, "{\"op\":\"kill\"}\n")) _ = unix.readToEnd(a, c);
    }
}

/// The parent of a process (by ps: macOS has no /proc).
pub fn parentOf(pid: i64) !i64 {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var failure: util.RunError = .{};
    const out = try util.run(a, std.testing.io, "ps", &.{ "-o", "ppid=", "-p", try std.fmt.allocPrint(a, "{d}", .{pid}) }, .{}, &failure);
    return std.fmt.parseInt(i64, std.mem.trim(u8, out, " \n"), 10);
}

pub fn alive(pid: i64) bool {
    return @import("../base/proc.zig").alive(@intCast(pid));
}

/// Whether a process has ended. A host a test started is its child, which kill(2) finds until it is reaped.
pub fn ended(pid: i64) bool {
    var status: c_int = 0;
    _ = std.c.waitpid(@intCast(pid), &status, std.c.W.NOHANG);
    return !alive(pid);
}
