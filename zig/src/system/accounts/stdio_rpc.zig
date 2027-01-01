// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's app-server on stdio (`codex app-server`), started for one account's CODEX_HOME to read its account and to
//! log it in (accounts/stdio_rpc.rs): JSON-RPC, a message a line. One task uses an instance at a time; lines are read as
//! they are waited for.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const proc = @import("../../base/proc.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;
const version = @import("embed").daemon_version;

/// How long the app-server may take to start and answer initialize.
const START_TIMEOUT: i64 = 20_000;

pub const Error = error{ Failed, OutOfMemory, Canceled };

pub const Notification = struct { method: []const u8, params: json.Value };

pub const StdioRpc = struct {
    gpa: Allocator,
    io: Io,
    child: proc.Child,
    /// What was read and not yet taken as lines.
    buf: std.ArrayList(u8) = .empty,
    eof: bool = false,
    next_id: u64 = 1,
    /// Notifications that came while a response was waited for, oldest first.
    queued: std.ArrayList(struct { arena: std.heap.ArenaAllocator, n: Notification }) = .empty,

    /// Starts `bin app-server` with `env` alone, and introduces this client.
    pub fn spawn(gpa: Allocator, io: Io, arena: Allocator, bin: []const u8, env: []const util.EnvVar, why: *Why) Error!*StdioRpc {
        return spawnWith(gpa, io, arena, bin, env, .null, why);
    }

    /// `spawn`, telling the app-server the `capabilities` of this client.
    pub fn spawnWith(
        gpa: Allocator,
        io: Io,
        arena: Allocator,
        bin: []const u8,
        env: []const util.EnvVar,
        capabilities: json.Value,
        why: *Why,
    ) Error!*StdioRpc {
        var vars: std.ArrayList(proc.EnvVar) = .empty;
        for (env) |v| try vars.append(arena, .{ .name = v[0], .value = v[1] });
        const child = proc.spawn(arena, io, .{
            .argv = &.{ bin, "app-server" },
            .env = vars.items,
            .clear_env = true,
            .own_group = true,
            .stdin = .pipe,
            .stdout = .pipe,
            .stderr = .ignore,
        }) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return why.fail(arena, "{s} app-server: {s}", .{ bin, try @import("../../base/why.zig").osError(arena, e) }),
        };
        const me = try gpa.create(StdioRpc);
        me.* = .{ .gpa = gpa, .io = io, .child = child };
        errdefer me.close();
        var info = json.empty_object;
        try json.put(arena, &info, "name", .{ .string = "gasho_daemon" });
        try json.put(arena, &info, "title", .{ .string = "Gasho" });
        try json.put(arena, &info, "version", .{ .string = version });
        var hello = json.empty_object;
        try json.put(arena, &hello, "clientInfo", info);
        try json.put(arena, &hello, "capabilities", capabilities);
        _ = try me.request(arena, "initialize", hello, START_TIMEOUT, why);
        var done = json.empty_object;
        try json.put(arena, &done, "method", .{ .string = "initialized" });
        try me.send(arena, done, why);
        return me;
    }

    fn send(me: *StdioRpc, arena: Allocator, v: json.Value, why: *Why) Error!void {
        const text = try json.stringifyAlloc(arena, v);
        const line = try std.mem.concat(arena, u8, &.{ text, "\n" });
        const f = me.child.stdin orelse return why.fail(arena, "Codex's app-server: closed", .{});
        f.writeStreamingAll(me.io, line) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return why.fail(arena, "Codex's app-server: {s}", .{try @import("../../base/why.zig").osError(arena, e)}),
        };
    }

    /// The next line, or null when nothing came in `wait_ms` (or the app-server ended: `eof`).
    fn readLine(me: *StdioRpc, arena: Allocator, wait_ms: i64) Error!?[]const u8 {
        const start = Io.Clock.awake.now(me.io);
        while (true) {
            if (std.mem.findScalar(u8, me.buf.items, '\n')) |i| {
                const end = if (i > 0 and me.buf.items[i - 1] == '\r') i - 1 else i;
                const line = try arena.dupe(u8, me.buf.items[0..end]);
                me.buf.replaceRangeAssumeCapacity(0, i + 1, "");
                return line;
            }
            if (me.eof) return null;
            const left = wait_ms - @divTrunc(start.untilNow(me.io, .awake).nanoseconds, std.time.ns_per_ms);
            if (left <= 0) return null;
            try me.io.checkCancel();
            const f = me.child.stdout orelse return null;
            var fds = [_]std.posix.pollfd{.{ .fd = f.handle, .events = std.posix.POLL.IN, .revents = 0 }};
            const ready = std.posix.poll(&fds, @intCast(@min(left, 100))) catch 0;
            if (ready == 0) continue;
            var chunk: [4096]u8 = undefined;
            const n = std.c.read(f.handle, &chunk, chunk.len);
            if (n == 0) {
                me.eof = true;
            } else if (n > 0) {
                try me.buf.appendSlice(me.gpa, chunk[0..@intCast(n)]);
            } else if (std.c.errno(n) != .INTR and std.c.errno(n) != .AGAIN) me.eof = true;
        }
    }

    const Incoming = union(enum) { response: struct { id: u64, result: Error!json.Value, message: []const u8 }, notification: Notification, other };

    /// Takes one line: a request of the app-server's is refused here (nothing answers one).
    fn take(me: *StdioRpc, arena: Allocator, line: []const u8, why: *Why) Error!Incoming {
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return .other,
        };
        const method = json.Value.asString(v.get("method"));
        if (v.get("id")) |id| {
            if (method != null) {
                var err = json.empty_object;
                try json.put(arena, &err, "code", .{ .int = -32601 });
                try json.put(arena, &err, "message", .{ .string = "not supported" });
                var answer = json.empty_object;
                try json.put(arena, &answer, "id", id);
                try json.put(arena, &answer, "error", err);
                me.send(arena, answer, why) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                    error.Failed => {},
                };
                return .other;
            }
            const n = json.Value.asU64(id) orelse return .other;
            if (v.get("error")) |err| {
                return .{ .response = .{ .id = n, .result = error.Failed, .message = json.Value.asString(err.get("message")) orelse "error" } };
            }
            return .{ .response = .{ .id = n, .result = v.get("result") orelse .null, .message = "" } };
        }
        if (method) |m| return .{ .notification = .{ .method = m, .params = v.get("params") orelse .null } };
        return .other;
    }

    /// Sends a request and waits for its response; the result is in `arena`.
    pub fn request(
        me: *StdioRpc,
        arena: Allocator,
        method: []const u8,
        params: json.Value,
        timeout_ms: i64,
        why: *Why,
    ) Error!json.Value {
        const id = me.next_id;
        me.next_id += 1;
        var m = json.empty_object;
        try json.put(arena, &m, "id", .{ .int = @intCast(id) });
        try json.put(arena, &m, "method", .{ .string = method });
        try json.put(arena, &m, "params", params);
        try me.send(arena, m, why);
        const start = Io.Clock.awake.now(me.io);
        while (true) {
            const left = timeout_ms - @divTrunc(start.untilNow(me.io, .awake).nanoseconds, std.time.ns_per_ms);
            const line = try me.readLine(arena, @intCast(left)) orelse {
                if (me.eof) return why.fail(arena, "Codex's app-server ended before answering {s}", .{method});
                return why.fail(arena, "Codex's app-server did not answer {s}", .{method});
            };
            switch (try me.take(arena, line, why)) {
                .response => |r| if (r.id == id) {
                    return r.result catch |e| switch (e) {
                        error.Failed => why.fail(arena, "{s}", .{r.message}),
                        else => e,
                    };
                },
                .notification => |n| {
                    var keep: std.heap.ArenaAllocator = .init(me.gpa);
                    errdefer keep.deinit();
                    const copied: Notification = .{
                        .method = try keep.allocator().dupe(u8, n.method),
                        .params = try @import("../../base/clone.zig").clone(keep.allocator(), n.params),
                    };
                    try me.queued.append(me.gpa, .{ .arena = keep, .n = copied });
                },
                .other => {},
            }
        }
    }

    /// The next thing the app-server says on its own within `wait_ms`: null when nothing did, or it ended (`ended`).
    pub fn notification(me: *StdioRpc, arena: Allocator, wait_ms: i64, why: *Why) Error!?Notification {
        if (me.queued.items.len > 0) {
            var first = me.queued.orderedRemove(0);
            defer first.arena.deinit();
            return .{
                .method = try arena.dupe(u8, first.n.method),
                .params = try @import("../../base/clone.zig").clone(arena, first.n.params),
            };
        }
        const start = Io.Clock.awake.now(me.io);
        while (true) {
            const left = wait_ms - @divTrunc(start.untilNow(me.io, .awake).nanoseconds, std.time.ns_per_ms);
            if (left <= 0) return null;
            const line = try me.readLine(arena, @intCast(left)) orelse return null;
            switch (try me.take(arena, line, why)) {
                .notification => |n| return n,
                else => {},
            }
        }
    }

    pub fn ended(me: *StdioRpc) bool {
        return me.eof and me.queued.items.len == 0 and std.mem.findScalar(u8, me.buf.items, '\n') == null;
    }

    /// Stops the app-server, and what it started (its group), and frees this.
    pub fn close(me: *StdioRpc) void {
        if (me.child.group) proc.killGroup(me.child.pid, .KILL);
        me.child.deinit(me.io);
        for (me.queued.items) |*q| q.arena.deinit();
        me.queued.deinit(me.gpa);
        me.buf.deinit(me.gpa);
        me.gpa.destroy(me);
    }
};
