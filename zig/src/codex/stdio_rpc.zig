// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! One request to Codex's app-server on stdio (`codex app-server`), started for it and apart from the app-server the
//! sessions of Codex are threads of (accounts/stdio_rpc.rs): JSON-RPC, a message a line. Only what usage.get reads
//! (accounts.rs's read_codex_limits) is ported; the accounts' logins are the system area's.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const proc = @import("../base/proc.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;

/// How long the app-server may take to start and answer initialize.
const START_TIMEOUT: Io.Duration = .fromSeconds(20);
const COMMAND_TIMEOUT: Io.Duration = .fromSeconds(15);

pub const Error = error{ Failed, OutOfMemory, Canceled };

const Session = struct {
    arena: Allocator,
    io: Io,
    stdin: Io.File,
    readers: *Io.File.MultiReader,
    next: u64 = 1,

    fn send(s: *Session, value: json.Value, why: *Why) Error!void {
        const text = try json.stringifyAlloc(s.arena, value);
        const line = try std.fmt.allocPrint(s.arena, "{s}\n", .{text});
        s.stdin.writeStreamingAll(s.io, line) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return why.fail(s.arena, "Codex's app-server: {s}", .{try osError(s.arena, e)}),
        };
    }

    fn request(s: *Session, method: []const u8, params: json.Value, timeout: Io.Duration, why: *Why) Error!json.Value {
        const id = s.next;
        s.next += 1;
        var m = json.empty_object;
        try json.put(s.arena, &m, "id", .{ .int = @intCast(id) });
        try json.put(s.arena, &m, "method", .{ .string = method });
        try json.put(s.arena, &m, "params", params);
        try s.send(m, why);
        const limit: Io.Timeout = (Io.Timeout{ .duration = .{ .raw = timeout, .clock = .awake } }).toDeadline(s.io);
        const out = s.readers.reader(0);
        while (true) {
            while (std.mem.findScalar(u8, out.buffered(), '\n')) |end| {
                const line = try s.arena.dupe(u8, out.buffered()[0..end]);
                out.toss(end + 1);
                const v = json.parse(s.arena, line) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Syntax => continue,
                };
                const got = v.get("id") orelse continue;
                if (json.Value.asString(v.get("method")) != null) {
                    // A request of the app-server: nothing here answers one.
                    var refused = json.empty_object;
                    try json.put(s.arena, &refused, "code", .{ .int = -32601 });
                    try json.put(s.arena, &refused, "message", .{ .string = "not supported" });
                    var answer = json.empty_object;
                    try json.put(s.arena, &answer, "id", got);
                    try json.put(s.arena, &answer, "error", refused);
                    try s.send(answer, why);
                    continue;
                }
                if (got != .int or got.int != @as(i64, @intCast(id))) continue;
                if (v.get("error")) |e| {
                    return why.fail(s.arena, "{s}", .{json.Value.asString(e.get("message")) orelse "error"});
                }
                return v.get("result") orelse .null;
            }
            s.readers.fill(1, limit) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => return why.fail(s.arena, "Codex's app-server did not answer {s}", .{method}),
                else => return why.fail(s.arena, "Codex's app-server ended before answering {s}", .{method}),
            };
        }
    }
};

/// Starts `bin app-server` with `env` alone, introduces this client, asks `method`, and stops the app-server and what it
/// started (its group). The result is in `arena`.
pub fn ask(
    arena: Allocator,
    io: Io,
    bin: []const u8,
    env: []const proc.EnvVar,
    method: []const u8,
    params: json.Value,
    why: *Why,
) Error!json.Value {
    var child = proc.spawn(arena, io, .{
        .argv = &.{ bin, "app-server" },
        .env = env,
        .clear_env = true,
        .own_group = true,
        .stdin = .pipe,
        .stdout = .pipe,
        .stderr = .ignore,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(arena, "{s} app-server: {s}", .{ bin, try osError(arena, e) }),
    };
    defer child.deinit(io);
    var buffer: Io.File.MultiReader.Buffer(1) = undefined;
    var readers: Io.File.MultiReader = undefined;
    readers.init(arena, io, buffer.toStreams(), &.{child.stdout.?});
    defer readers.deinit();
    var s: Session = .{ .arena = arena, .io = io, .stdin = child.stdin.?, .readers = &readers };

    var client = json.empty_object;
    try json.put(arena, &client, "name", .{ .string = "gasho_daemon" });
    try json.put(arena, &client, "title", .{ .string = "Gasho" });
    try json.put(arena, &client, "version", .{ .string = @import("embed").daemon_version });
    var hello = json.empty_object;
    try json.put(arena, &hello, "clientInfo", client);
    try json.put(arena, &hello, "capabilities", .null);
    _ = try s.request("initialize", hello, START_TIMEOUT, why);
    var initialized = json.empty_object;
    try json.put(arena, &initialized, "method", .{ .string = "initialized" });
    try s.send(initialized, why);
    return s.request(method, params, COMMAND_TIMEOUT, why);
}
