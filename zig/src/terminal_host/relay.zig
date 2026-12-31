// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The status line command of the sessions gasho-daemon starts (terminal-host/src/statusline_relay.rs), and what the
//! other hooks share with it: a JSON POST to gasho-daemon's hook server on a Unix socket.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const Value = json.Value;
const sync = @import("sync.zig");
const unix = @import("unix.zig");

/// The variables meant for the relay alone, not for the user's command (OWN in statusline-relay.ts). An older
/// gasho-daemon gave its sessions the URL.
const own = [_][]const u8{
    "GASHO_HOOK_SOCKET",
    "GASHO_STATUSLINE_URL",
    "GASHO_STATUSLINE_SECRET",
    "GASHO_STATUSLINE_COMMAND",
    "GASHO_STATUSLINE_SEND_MS",
};
/// How long the update may take to reach gasho-daemon; the tests set a longer one in GASHO_STATUSLINE_SEND_MS.
const send_ms: f64 = 2000;

/// All of standard input (what cannot be read is left out).
pub fn readStdin(arena: Allocator) []const u8 {
    var out: std.ArrayList(u8) = .empty;
    var buf: [4096]u8 = undefined;
    while (true) {
        const n = unix.read(0, &buf) orelse break;
        if (n == 0) break;
        out.appendSlice(arena, buf[0..n]) catch break;
    }
    return out.items;
}

/// GASHO_STATUSLINE_SECRET, when it is set and not empty.
pub fn secretEnv() ?[]const u8 {
    const s = util.getenv("GASHO_STATUSLINE_SECRET") orelse return null;
    return if (s.len == 0 or !std.unicode.utf8ValidateSlice(s)) null else s;
}

/// Runs the relay; returns the exit code of the user's command (0 without one).
pub fn run(arena: Allocator, io: Io) u8 {
    const input = readStdin(arena);
    const user = util.getenv("GASHO_STATUSLINE_COMMAND") orelse "";
    var sending: ?std.Thread = std.Thread.spawn(.{}, send, .{input}) catch null;
    if (sending == null) send(input);
    const code: u8 = if (user.len == 0) 0 else runUserCommand(arena, io, user, input);
    if (sending) |t| t.join();
    sending = null;
    return code;
}

fn send(input: []const u8) void {
    const socket = util.getenv("GASHO_HOOK_SOCKET") orelse return;
    var arena: std.heap.ArenaAllocator = .init(std.heap.c_allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const p = json.parse(a, input) catch return;
    if (p != .object) return;
    var body = json.empty_object;
    for ([_][]const u8{ "session_id", "context_window", "rate_limits" }) |k| {
        if (p.object.get(k)) |v| json.put(a, &body, k, v) catch return;
    }
    var ms = send_ms;
    if (util.getenv("GASHO_STATUSLINE_SEND_MS")) |s| {
        if (std.fmt.parseFloat(f64, js.trim(s))) |x| {
            if (std.math.isFinite(x) and x > 0) ms = x;
        } else |_| {}
    }
    const text = json.stringifyAlloc(a, body) catch return;
    // gasho-daemon is not running, or is restarting.
    const deadline = sync.nowNs() + @as(i64, @intFromFloat(@min(ms * std.time.ns_per_ms, 1e18)));
    post(a, socket, text, secretEnv(), deadline);
}

/// POSTs `body` as JSON to the hook server on `socket`, with its secret, and waits for the answer: the hook server
/// answers once it has read the whole update.
fn post(arena: Allocator, socket: []const u8, body: []const u8, secret: ?[]const u8, deadline: i64) void {
    const stream = sendRequest(arena, socket, "/statusline", body, secret, deadline) orelse return;
    defer unix.close(stream);
    var buf: [256]u8 = undefined;
    _ = unix.read(stream, &buf);
}

fn isControl(secret: []const u8) bool {
    var it = std.unicode.Utf8View.initUnchecked(secret).iterator();
    while (it.nextCodepoint()) |c| {
        if (c <= 0x1f or (c >= 0x7f and c <= 0x9f)) return true;
    }
    return false;
}

/// Connects to the hook server on `socket` and sends `body` as a JSON POST to `path` with its secret; returns the
/// connection to read the answer from. With a `deadline` (sync.nowNs), connecting, writing and reading time out then;
/// without one, the answer is waited for as long as it takes (the question hook's). Null when it cannot.
pub fn sendRequest(arena: Allocator, socket: []const u8, path: []const u8, body: []const u8, secret: ?[]const u8, deadline: ?i64) ?unix.Fd {
    // A relative one would be looked for in the session's folder.
    if (socket.len == 0 or socket[0] != '/') return null;
    if (secret) |s| if (isControl(s)) return null;
    const left = struct {
        fn f(d: ?i64) error{TimedOut}!?i64 {
            const at = d orelse return null;
            const rest = at - sync.nowNs();
            return if (rest <= 0) error.TimedOut else rest;
        }
    }.f;
    const stream = unix.connect(socket, left(deadline) catch return null) catch return null;
    const header = if (secret) |s| std.fmt.allocPrint(arena, "X-Gasho-Secret: {s}\r\n", .{s}) catch null else "";
    const request = std.fmt.allocPrint(
        arena,
        "POST {s} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {d}\r\n{s}Connection: close\r\n\r\n{s}",
        .{ path, body.len, header orelse "", body },
    ) catch {
        unix.close(stream);
        return null;
    };
    const write_left = left(deadline) catch {
        unix.close(stream);
        return null;
    };
    unix.setTimeout(stream, .write, write_left);
    if (header == null or !unix.writeAll(stream, request)) {
        unix.close(stream);
        return null;
    }
    // On macOS, this fails once the server has answered and closed the connection: the answer is there to read then, and
    // no read waits.
    unix.setTimeout(stream, .read, left(deadline) catch {
        unix.close(stream);
        return null;
    });
    return stream;
}

/// Runs the user's status line command as Claude Code would (bash, else sh), with the JSON on its stdin and the
/// relay's stdout and stderr. Returns its exit code (1 when a signal ended it), or 0 when it could not be started.
fn runUserCommand(arena: Allocator, io: Io, command: []const u8, input: []const u8) u8 {
    for ([_][]const u8{ "bash", "/bin/sh" }) |shell| {
        var child = proc.spawn(arena, io, .{
            .argv = &.{ shell, "-c", command },
            .env_remove = &own,
            .stdin = .pipe,
        }) catch |e| {
            if (e == error.FileNotFound and std.mem.eql(u8, shell, "bash")) continue;
            return 0;
        };
        defer child.deinit(io);
        // A command that reads none of it ends the pipe; that is no failure.
        if (child.stdin) |in| in.writeStreamingAll(io, input) catch {};
        child.closeStdin(io);
        const term = child.wait(io) catch return 0;
        return switch (term) {
            .exited => |c| c,
            else => 1,
        };
    }
    return 0;
}
