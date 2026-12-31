// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon attach [name]` (attach.rs): opens a session's terminal in this one. What the program writes is shown
//! here, and what is typed here reaches it, until Ctrl+] detaches (the program runs on) or the program exits. Without
//! a name, the sessions there are.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const unix = @import("../terminal_host/unix.zig");
const sync = @import("../terminal_host/sync.zig");
const env_mod = @import("terminal_env.zig");
const terminal = @import("terminal.zig");

/// Puts the outer terminal back as it was, whatever the program turned on (colors, cursor, paste, mouse, focus, keys).
pub const leave = "\x1b[0m\x1b[?25h\x1b[?2004l\x1b[?1004l\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[>4m";

/// Ctrl+]: detaches.
const detach_key = 0x1d;

fn terminalsOf(gpa: Allocator, io: Io, arena: Allocator, state_dir: []const u8) !terminal.Terminals {
    const self = std.process.executablePathAlloc(io, arena) catch "gasho-daemon";
    return terminal.Terminals.init(gpa, io, try terminal.terminalsDir(arena, state_dir), try env_mod.ownCleanEnv(arena), try terminal.nativeHost(arena, self), true);
}

/// The sessions whose terminals run on this machine, oldest first.
pub fn listTerminals(t: *const terminal.Terminals, arena: Allocator) Allocator.Error![]const terminal.HostHello {
    const live = try t.live(arena);
    const list = try arena.alloc(terminal.HostHello, live.len);
    for (list, live) |*h, n| h.* = n.hello;
    std.mem.sort(terminal.HostHello, list, {}, struct {
        fn less(_: void, a: terminal.HostHello, b: terminal.HostHello) bool {
            return a.started_at < b.started_at;
        }
    }.less);
    return list;
}

fn writeFd(fd: std.c.fd_t, bytes: []const u8) bool {
    return unix.writeAll(fd, bytes);
}

/// `gasho-daemon attach [name]`. A failure is told in `why`.
pub fn command(arena: Allocator, gpa: Allocator, io: Io, state_dir: []const u8, name: ?[]const u8, why: *Why) !u8 {
    var t = try terminalsOf(gpa, io, arena, state_dir);
    defer t.deinit();
    if (name) |n| {
        try attach(arena, try t.socketOf(arena, n), n, why);
        return 0;
    }
    const list = try listTerminals(&t, arena);
    if (list.len == 0) {
        _ = writeFd(1, "no session terminals are running\n");
        return 0;
    }
    for (list) |h| {
        _ = writeFd(1, try std.fmt.allocPrint(arena, "{s}\t{s}{s}\n", .{ h.name, h.cwd, if (h.exited != null) "\t(ended)" else "" }));
    }
    return 0;
}

fn windowSize() struct { u16, u16 } {
    var ws: std.posix.winsize = .{ .col = 0, .row = 0, .xpixel = 0, .ypixel = 0 };
    const request: c_int = @intCast(if (builtin.os.tag == .linux) std.os.linux.T.IOCGWINSZ else @as(u32, 0x40087468));
    if (std.c.ioctl(1, request, &ws) == 0 and ws.col > 0 and ws.row > 0) return .{ ws.col, ws.row };
    return .{ 80, 24 };
}

/// The terminal's settings in raw mode, and how to put them back.
const Raw = struct {
    was: std.c.termios,

    fn enable() ?Raw {
        var was: std.c.termios = undefined;
        if (std.c.tcgetattr(0, &was) != 0) return null;
        var t = was;
        cfmakeraw(&t);
        if (std.c.tcsetattr(0, .NOW, &t) != 0) return null;
        return .{ .was = was };
    }

    fn restore(r: Raw) void {
        _ = std.c.tcsetattr(0, .NOW, &r.was);
    }
};

extern "c" fn cfmakeraw(t: *std.c.termios) void;

/// The text of `bytes`, with what of `rest` came before: an incomplete character at the end waits in `rest` for the
/// rest of it.
pub fn takeText(arena: Allocator, gpa: Allocator, rest: *std.ArrayList(u8), bytes: []const u8) Allocator.Error![]const u8 {
    try rest.appendSlice(gpa, bytes);
    const all = rest.items;
    var i: usize = 0;
    var cut = all.len;
    var bad = false;
    while (i < all.len) {
        const n = std.unicode.utf8ByteSequenceLength(all[i]) catch {
            bad = true;
            break;
        };
        if (i + n > all.len) {
            // Whether what there is of it can still become a character.
            if (couldBegin(all[i..])) cut = i else bad = true;
            break;
        }
        _ = std.unicode.utf8Decode(all[i..][0..n]) catch {
            bad = true;
            break;
        };
        i += n;
    }
    var text: []const u8 = undefined;
    if (bad) {
        text = try lossy(arena, all);
        rest.clearRetainingCapacity();
    } else {
        text = try arena.dupe(u8, all[0..cut]);
        rest.replaceRange(gpa, 0, cut, &.{}) catch unreachable;
    }
    return text;
}

fn couldBegin(s: []const u8) bool {
    var whole: [4]u8 = .{ 0x80, 0x80, 0x80, 0x80 };
    @memcpy(whole[0..s.len], s);
    const n = std.unicode.utf8ByteSequenceLength(s[0]) catch return false;
    for ([_]u8{ 0x80, 0x90, 0xa0, 0xbf }) |fill| {
        @memset(whole[s.len..], fill);
        if (std.unicode.utf8Decode(whole[0..n])) |_| return true else |_| {}
    }
    return false;
}

fn lossy(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var none: std.ArrayList(u8) = .empty;
    defer none.deinit(arena);
    const host = @import("../terminal_host/host.zig");
    // Ends the text: a character cut at the end is replaced too.
    const whole = try std.mem.concat(arena, u8, &.{ s, "\x00" });
    const out = try host.decode(arena, arena, &none, whole);
    return out[0 .. out.len - 1];
}

const Input = struct {
    socket: unix.Fd,
    mutex: sync.Mutex = .{},
    /// The keys are read no more (after Ctrl+]).
    done: std.atomic.Value(bool) = .init(false),
};

var winch_pipe: std.c.fd_t = -1;

fn onWinch(_: std.posix.SIG) callconv(.c) void {
    _ = std.c.write(winch_pipe, "w", 1);
}

fn sendLine(arena: Allocator, socket: unix.Fd, x: anytype) !bool {
    const text = try json.stringifyAlloc(arena, try json.from(arena, x));
    return unix.writeAll(socket, try std.fmt.allocPrint(arena, "{s}\n", .{text}));
}

pub fn attach(arena: Allocator, socket_path: []const u8, name: []const u8, why: *Why) !void {
    if (std.c.isatty(0) == 0 or std.c.isatty(1) == 0) return why.fail(arena, "attach needs a terminal", .{});
    var buf: [256]u8 = undefined;
    const c = unix.connect(socket_path, null) catch return why.fail(arena, "{s}: {s}", .{ socket_path, unix.lastError(&buf) });
    defer unix.close(c);
    const cols, const rows = windowSize();
    if (!try sendLine(arena, c, .{ .op = @as([]const u8, "attach"), .cols = cols, .rows = rows })) {
        return why.fail(arena, "{s}", .{unix.lastError(&buf)});
    }
    var pipe: [2]std.c.fd_t = undefined;
    if (std.c.pipe(&pipe) != 0) return why.fail(arena, "{s}", .{unix.lastError(&buf)});
    for (pipe) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    winch_pipe = pipe[1];
    const action: std.posix.Sigaction = .{ .handler = .{ .handler = onWinch }, .mask = std.posix.sigemptyset(), .flags = std.posix.SA.RESTART };
    var old_action: std.posix.Sigaction = undefined;
    std.posix.sigaction(.WINCH, &action, &old_action);
    defer {
        std.posix.sigaction(.WINCH, &old_action, null);
        winch_pipe = -1;
        unix.close(pipe[0]);
        unix.close(pipe[1]);
    }
    const raw = Raw.enable() orelse return why.fail(arena, "{s}", .{unix.lastError(&buf)});
    var ended: ?[]const u8 = null;
    {
        defer raw.restore();
        var got: std.ArrayList(u8) = .empty;
        var keys: std.ArrayList(u8) = .empty;
        var reading_keys = true;
        const gpa = std.heap.c_allocator;
        defer got.deinit(gpa);
        defer keys.deinit(gpa);
        outer: while (true) {
            var fds = [_]std.c.pollfd{
                .{ .fd = c, .events = std.c.POLL.IN, .revents = 0 },
                .{ .fd = pipe[0], .events = std.c.POLL.IN, .revents = 0 },
                .{ .fd = if (reading_keys) 0 else -1, .events = std.c.POLL.IN, .revents = 0 },
            };
            if (std.c.poll(&fds, fds.len, -1) < 0) continue;
            var scratch: std.heap.ArenaAllocator = .init(gpa);
            defer scratch.deinit();
            const a = scratch.allocator();
            if (fds[1].revents != 0) {
                var drain: [64]u8 = undefined;
                _ = unix.read(pipe[0], &drain);
                const w, const h = windowSize();
                _ = try sendLine(a, c, .{ .resize = [2]u16{ w, h } });
            }
            if (fds[2].revents != 0) {
                var chunk: [4096]u8 = undefined;
                const n = unix.read(0, &chunk) orelse 0;
                if (n == 0) {
                    reading_keys = false;
                } else {
                    var bytes: []const u8 = chunk[0..n];
                    const at = std.mem.findScalar(u8, bytes, detach_key);
                    if (at) |i| bytes = bytes[0..i];
                    const text = try takeText(a, gpa, &keys, bytes);
                    if (text.len > 0) _ = try sendLine(a, c, .{ .in = text });
                    if (at != null) {
                        unix.shutdownWrite(c);
                        reading_keys = false;
                    }
                }
            }
            if (fds[0].revents != 0) {
                var chunk: [16 * 1024]u8 = undefined;
                const n = unix.read(c, &chunk) orelse break;
                if (n == 0) break;
                try got.appendSlice(gpa, chunk[0..n]);
                var from: usize = 0;
                while (std.mem.findScalarPos(u8, got.items, from, '\n')) |end| {
                    const line = got.items[from..end];
                    from = end + 1;
                    const msg = json.parse(a, line) catch continue;
                    if (Value.asString(msg.get("out"))) |text| _ = writeFd(1, text);
                    if (Value.asBool(msg.get("ok")) == false) {
                        ended = try arena.dupe(u8, Value.asString(msg.get("error")) orelse "refused");
                        break :outer;
                    }
                    if (msg.get("exit")) |exit| {
                        ended = if (Value.asInt(exit.get("signal"))) |sig|
                            try std.fmt.allocPrint(arena, "the session ended (signal {d})", .{sig})
                        else
                            try std.fmt.allocPrint(arena, "the session ended (code {d})", .{Value.asInt(exit.get("code")) orelse 0});
                    }
                }
                got.replaceRange(gpa, 0, from, &.{}) catch unreachable;
            }
        }
    }
    const what = ended orelse try std.fmt.allocPrint(arena, "left {s}", .{name});
    _ = writeFd(1, try std.fmt.allocPrint(arena, "{s}\r\n[gasho] {s}\r\n", .{ leave, what }));
}

test "a character cut by a read waits for the rest" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var rest: std.ArrayList(u8) = .empty;
    defer rest.deinit(std.testing.allocator);
    const bytes = "日";
    try std.testing.expectEqualStrings("a", try takeText(a, std.testing.allocator, &rest, &.{ 'a', bytes[0] }));
    try std.testing.expectEqualStrings("", try takeText(a, std.testing.allocator, &rest, &.{bytes[1]}));
    try std.testing.expectEqualStrings("日b", try takeText(a, std.testing.allocator, &rest, &.{ bytes[2], 'b' }));
    try std.testing.expectEqualStrings("\u{fffd}x", try takeText(a, std.testing.allocator, &rest, &.{ 0xff, 'x' }));
    try std.testing.expectEqual(@as(usize, 0), rest.items.len);
}
