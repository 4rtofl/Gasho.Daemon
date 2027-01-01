// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's accounts over codex-acp (accounts/codex_acp.rs, 4rtofl/Gasho.Daemon#349): while the setting codex-acp is on
//! and codex-acp is found, an account's login, logout, state and usage limits are read with a process of codex-acp of its
//! own, started for the account's CODEX_HOME and ended once done. codex-acp runs Codex's own login
//! (chat-gpt-device-code): it gives the page and the one-time code in a URL elicitation. Gasho never reads Codex's
//! credentials: what it tells of an account is what auth/status says.
//!
//! The ACP connection is the agents' (acp_rpc.rs): it gives `Start`, and `Rpc` is what is used of it here.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;
const log = @import("../../base/log.zig").log;
const version = @import("embed").daemon_version;
const accounts = @import("../accounts.zig");

/// How long codex-acp may take to start and answer initialize.
const START_TIMEOUT: i64 = 20_000;
/// How long auth/status_update is waited for once auth/status said "unknown" (its check took more than 100 ms).
const STATUS_WAIT: i64 = if (@import("builtin").is_test) 500 else 10_000;
/// What precedes the code in codex-acp's message of a device-code login ("Sign in to ChatGPT and enter this code:
/// ABCD-1234").
const CODE_AFTER = "code:";

pub const Error = accounts.Error;

/// The answer to a request that was waited for: its result, or the error's text.
pub const Answer = union(enum) { ok: json.Value, failed: []const u8 };

/// What codex-acp says on its own.
pub const Heard = union(enum) {
    request: struct { id: json.Value, method: []const u8, params: json.Value },
    notification: struct { method: []const u8, params: json.Value },
    closed,
};

/// A connection to a process of codex-acp.
pub const Rpc = struct {
    ptr: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// Sends a request and waits for its answer, `timeout_ms` at most. Failed with why.
        request: *const fn (*anyopaque, Allocator, []const u8, json.Value, i64, *Why) Error!json.Value,
        /// Sends a request without waiting; gives its id.
        begin: *const fn (*anyopaque, Allocator, []const u8, json.Value, *Why) Error!u64,
        /// The answer to the request `id`, if it came within `wait_ms`.
        poll: *const fn (*anyopaque, Allocator, u64, i64) Error!?Answer,
        /// $/cancel_request of the request `id`.
        cancelRequest: *const fn (*anyopaque, u64) void,
        /// What it says next, within `wait_ms`.
        next: *const fn (*anyopaque, Allocator, i64) Error!?Heard,
        respond: *const fn (*anyopaque, json.Value, json.Value) void,
        respondError: *const fn (*anyopaque, json.Value, i64, []const u8) void,
        /// Ends the process and frees the connection.
        close: *const fn (*anyopaque) void,
    };
};

/// Starts a process of codex-acp with an account's environment: null while the setting codex-acp is off or codex-acp is
/// not found (Codex's app-server is used then).
pub const Start = struct {
    ctx: ?*anyopaque,
    start: *const fn (?*anyopaque, Allocator, []const util.EnvVar, *Why) Error!?Rpc,
};

/// What codex-acp's auth/status (or auth/status_update) says of the login of its account: logged in with a ChatGPT
/// account (its email address, and its plan, which the label names: "ChatGPT Plus" is "plus"), with an API key or a
/// gateway (neither), not logged in, or null when it cannot tell yet ("unknown").
pub fn codexAcpStateOf(a: Allocator, status: json.Value) Allocator.Error!?accounts.AccountState {
    const state_ = json.Value.asString(status.get("state")) orelse return null;
    if (std.mem.eql(u8, state_, "authenticated")) {
        var account: ?json.Value = null;
        if (status.get("accounts")) |list| if (list == .array) {
            for (list.array.items) |x| if (json.Value.asBool(x.get("active")) == true) {
                account = x;
                break;
            };
            if (account == null and list.array.items.len > 0) account = list.array.items[0];
        };
        var plan: ?[]const u8 = null;
        var email: ?[]const u8 = null;
        if (account) |x| {
            if (json.Value.asString(x.get("label"))) |label| if (std.mem.startsWith(u8, label, "ChatGPT ")) {
                plan = try std.ascii.allocLowerString(a, label["ChatGPT ".len..]);
            };
            email = json.Value.asString(x.get("email"));
        }
        return .{ .status = .available, .email = accounts.emailOf(email), .plan = accounts.planOf(plan) };
    }
    if (std.mem.eql(u8, state_, "not_required")) return .{ .status = .available };
    if (std.mem.eql(u8, state_, "unauthenticated")) return .{ .status = .loginRequired };
    return null;
}

/// The clientInfo and clientCapabilities codex-acp is given here: Codex's (antigravity.rs `hello`), and URL
/// elicitations, which its device-code login needs. Only these processes take them: the sessions' are not changed.
fn hello(a: Allocator) Allocator.Error!json.Value {
    const text = try std.fmt.allocPrint(a,
        \\{{"protocolVersion":1,"clientInfo":{{"name":"gasho-daemon","title":"Gasho","version":"{s}"}},"clientCapabilities":{{"fs":{{"readTextFile":false,"writeTextFile":false}},"terminal":false,"elicitation":{{"form":{{}},"url":{{}}}},"auth":{{"terminal":true}},"subagents":{{}},"session":{{"compaction":{{}},"cursors":{{}}}}}}}}
    , .{version});
    return json.parse(a, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => unreachable,
    };
}

/// A process of codex-acp of one account, initialized.
pub const Conn = struct {
    rpc: Rpc,

    /// Starts codex-acp with `env` (the account's), and initializes it: null when it is not to be used.
    pub fn open(a: Allocator, start: Start, env: []const util.EnvVar, why: *Why) Error!?Conn {
        const rpc = try start.start(start.ctx, a, env, why) orelse return null;
        errdefer rpc.vtable.close(rpc.ptr);
        _ = try rpc.vtable.request(rpc.ptr, a, "initialize", try hello(a), START_TIMEOUT, why);
        return .{ .rpc = rpc };
    }

    pub fn request(c: *Conn, a: Allocator, method: []const u8, params: json.Value, timeout_ms: i64, why: *Why) Error!json.Value {
        return c.rpc.vtable.request(c.rpc.ptr, a, method, params, timeout_ms, why);
    }

    /// The state of the account's login (auth/status): when it says "unknown", the state auth/status_update tells,
    /// STATUS_WAIT at most. Null when it tells none in time.
    pub fn state(c: *Conn, a: Allocator, timeout_ms: i64, why: *Why) Error!?accounts.AccountState {
        const status = try c.request(a, "auth/status", json.empty_object, timeout_ms, why);
        if (try codexAcpStateOf(a, status)) |st| return st;
        const end = util.nowMs() + STATUS_WAIT;
        while (true) {
            const left = end - util.nowMs();
            if (left <= 0) return null;
            const heard = try c.rpc.vtable.next(c.rpc.ptr, a, left) orelse return null;
            switch (heard) {
                .notification => |n| if (std.mem.eql(u8, n.method, "auth/status_update")) {
                    if (try codexAcpStateOf(a, n.params)) |st| return st;
                },
                .closed => return null,
                .request => |r| refuse(c.rpc, r.id, r.method),
            }
        }
    }

    pub fn close(c: *Conn) void {
        c.rpc.vtable.close(c.rpc.ptr);
    }
};

/// A request of codex-acp's that is no URL elicitation is not answered here.
fn refuse(rpc: Rpc, id: json.Value, method: []const u8) void {
    if (!std.mem.eql(u8, method, "elicitation/create")) rpc.vtable.respondError(rpc.ptr, id, -32601, "Method not found");
}

/// A device-code login under way in a process of codex-acp: its authenticate waits for the person.
pub const Login = struct {
    conn: Conn,
    /// The id of authenticate: answered once logged in.
    request: u64,

    /// The answer to authenticate, if it came within `wait_ms`.
    pub fn wait(l: *Login, a: Allocator, wait_ms: i64) Error!?Answer {
        // What it says meanwhile is read, not to fill its pipe.
        while (try l.conn.rpc.vtable.next(l.conn.rpc.ptr, a, 0)) |h| switch (h) {
            .request => |r| refuse(l.conn.rpc, r.id, r.method),
            .notification => {},
            .closed => break,
        };
        return l.conn.rpc.vtable.poll(l.conn.rpc.ptr, a, l.request, wait_ms);
    }

    /// Gives the login up: codex-acp is told, and its answer waited for.
    pub fn cancel(l: *Login) void {
        var arena: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
        defer arena.deinit();
        l.conn.rpc.vtable.cancelRequest(l.conn.rpc.ptr, l.request);
        _ = l.conn.rpc.vtable.poll(l.conn.rpc.ptr, arena.allocator(), l.request, accounts.COMMAND_TIMEOUT) catch {};
    }

    pub fn close(l: *Login) void {
        l.conn.close();
    }
};

pub const Got = struct { url: []const u8, code: []const u8, login: Login };

/// Starts a device-code login (authenticate with chat-gpt-device-code) on `given`, and waits `wait_ms` at most for the
/// page and the code to show. Takes `given`: closed when it fails.
pub fn startLogin(a: Allocator, given: Conn, wait_ms: i64, why: *Why) Error!Got {
    var conn = given;
    errdefer conn.close();
    var params = json.empty_object;
    try json.put(a, &params, "methodId", .{ .string = "chat-gpt-device-code" });
    const request = try conn.rpc.vtable.begin(conn.rpc.ptr, a, "authenticate", params, why);
    const end = util.nowMs() + wait_ms;
    while (true) {
        if (try conn.rpc.vtable.poll(conn.rpc.ptr, a, request, 0)) |answer| {
            const text = switch (answer) {
                .ok => "codex-acp said it was logged in already",
                .failed => |t| t,
            };
            log("codex-acp gave no device code {s}", .{try accounts.redacted(a, text)});
            return why.fail(a, "Codex がログインの URL を出しませんでした。", .{});
        }
        const left = end - util.nowMs();
        if (left <= 0) return why.fail(a, "Codex がログインの URL を出しませんでした。", .{});
        const heard = try conn.rpc.vtable.next(conn.rpc.ptr, a, @min(left, 50)) orelse continue;
        switch (heard) {
            .closed => return why.fail(a, "Codex のログインが途中で終わりました。", .{}),
            .notification => {},
            .request => |r| {
                if (!std.mem.eql(u8, r.method, "elicitation/create")) {
                    refuse(conn.rpc, r.id, r.method);
                    continue;
                }
                const url: ?[]const u8 = url: {
                    const u = json.Value.asString(r.params.get("url")) orelse break :url null;
                    break :url if (std.mem.startsWith(u8, u, "https://")) u else null;
                };
                const code: ?[]const u8 = code: {
                    const m = json.Value.asString(r.params.get("message")) orelse break :code null;
                    const at = std.mem.lastIndexOf(u8, m, CODE_AFTER) orelse break :code null;
                    const c = std.mem.trim(u8, m[at + CODE_AFTER.len ..], &std.ascii.whitespace);
                    if (c.len == 0 or c.len > 64 or std.mem.indexOfAny(u8, c, &std.ascii.whitespace) != null) break :code null;
                    break :code c;
                };
                const mode = json.Value.asString(r.params.get("mode"));
                var answer = json.empty_object;
                if (mode != null and std.mem.eql(u8, mode.?, "url") and url != null and code != null) {
                    // The page is shown to the person, as codex-acp asks.
                    try json.put(a, &answer, "action", .{ .string = "accept" });
                    conn.rpc.vtable.respond(conn.rpc.ptr, r.id, answer);
                    return .{ .url = url.?, .code = code.?, .login = .{ .conn = conn, .request = request } };
                }
                try json.put(a, &answer, "action", .{ .string = "decline" });
                conn.rpc.vtable.respond(conn.rpc.ptr, r.id, answer);
                log("codex-acp asked for an elicitation that is no device code", .{});
            },
        }
    }
}
