// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's app-server (codex.rs), which the sessions of Codex that Gasho starts are threads of (the part of codex.ts
//! that machine.rs does not: whether Codex is installed and logged in is told there). The app-server runs apart from
//! gasho-daemon, started by `codex app-server daemon start`, which says where its socket is. It runs on when
//! gasho-daemon ends, with its turns, and the gasho-daemon that starts next stops it once it is not used
//! (StartedServers).

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const log = @import("../base/log.zig").log;
const reachable = @import("rpc.zig").reachable;

/// How long `codex app-server daemon start` may take: it may have to start the app-server.
const SERVER_START_TIMEOUT_MS: i64 = 60_000;

/// How long `codex app-server daemon stop` may take.
const SERVER_STOP_TIMEOUT_MS: i64 = 20_000;

/// The app-server that `codex app-server daemon start` gave.
pub const CodexServer = struct {
    socket: []const u8,
    /// It was started then; it did not run already.
    started: bool,
};

/// What `codex app-server daemon start` prints: a line of JSON with the socket, whether it started the app-server
/// ("status": "started") or it already ran ("alreadyRunning"). In `arena`.
pub fn codexServerOf(arena: Allocator, output: []const u8) Allocator.Error!?CodexServer {
    var lines = std.mem.splitBackwardsScalar(u8, output, '\n');
    while (lines.next()) |line| {
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const socket = json.Value.asString(v.get("socketPath")) orelse continue;
        if (socket.len == 0) continue;
        const status = json.Value.asString(v.get("status"));
        return .{ .socket = socket, .started = status != null and std.mem.eql(u8, status.?, "started") };
    }
    return null;
}

pub const Error = error{ Failed, OutOfMemory, Canceled };

fn runAlone(
    arena: Allocator,
    io: Io,
    command: []const []const u8,
    env: []const util.EnvVar,
    timeout_ms: i64,
    why: *Why,
) Error![]const u8 {
    var failure: util.RunError = .{};
    return util.run(arena, io, command[0], command[1..], .{
        .timeout_ms = timeout_ms,
        .env = env,
        .clear_env = true,
    }, &failure) catch |e| {
        if (e == error.Failed) why.text = failure.message;
        return e;
    };
}

/// Runs `command` (`codex app-server daemon stop`) with `env` alone.
pub fn stopCodexServer(arena: Allocator, io: Io, command: []const []const u8, env: []const util.EnvVar, why: *Why) Error!void {
    if (command.len == 0) return why.fail(arena, "no command to stop Codex's app-server", .{});
    _ = try runAlone(arena, io, command, env, SERVER_STOP_TIMEOUT_MS, why);
}

/// Runs `command` (`codex app-server daemon start`, as the caller wraps it) with `env` alone, and gives the
/// app-server's socket. In `arena`.
pub fn startCodexServer(arena: Allocator, io: Io, command: []const []const u8, env: []const util.EnvVar, why: *Why) Error!CodexServer {
    if (command.len == 0) return why.fail(arena, "no command to start Codex's app-server", .{});
    const stdout = try runAlone(arena, io, command, env, SERVER_START_TIMEOUT_MS, why);
    return try codexServerOf(arena, stdout) orelse
        why.fail(arena, "codex app-server daemon start did not say where its socket is", .{});
}

/// What tells an app-server that gasho-daemon started from one started there since.
const Mark = union(enum) {
    /// The systemd scope it was started in, by its name without ".scope". Codex's own updater runs in it too, and so
    /// does the app-server it puts in place of this one.
    scope: []const u8,
    /// Where there are no scopes: its socket's file (socketFile), which each app-server makes anew.
    socket_file: []const u8,
};

/// An app-server that gasho-daemon started: where it listens, and its mark.
pub const StartedServer = struct {
    socket: []const u8,
    mark: Mark,

    pub fn deinit(s: StartedServer, gpa: Allocator) void {
        gpa.free(s.socket);
        switch (s.mark) {
            inline else => |m| gpa.free(m),
        }
    }

    pub fn scope(s: StartedServer) ?[]const u8 {
        return switch (s.mark) {
            .scope => |x| x,
            .socket_file => null,
        };
    }

    /// Whether what listens on its socket now is this app-server: not after a restart of the machine, nor when the
    /// person started another in its place.
    pub fn runs(s: StartedServer, arena: Allocator, io: Io) error{ OutOfMemory, Canceled }!bool {
        switch (s.mark) {
            .scope => |name| {
                const address = Io.net.UnixAddress.init(try reachable(arena, io, s.socket)) catch return false;
                const stream = address.connect(io) catch |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    else => return false,
                };
                defer stream.close(io);
                const pid = peerPid(stream) orelse return false;
                const path = try std.fmt.allocPrint(arena, "/proc/{d}/cgroup", .{pid});
                const cgroup = fs.readFile(arena, io, path) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                    else => return false,
                };
                return std.unicode.utf8ValidateSlice(cgroup) and try inScope(arena, cgroup, name);
            },
            .socket_file => |file| {
                const now = try socketFile(arena, io, s.socket) orelse return false;
                return std.mem.eql(u8, now, file);
            },
        }
    }
};

/// The process at the other end of a Unix socket (SO_PEERCRED; LOCAL_PEERPID on macOS).
fn peerPid(stream: Io.net.Stream) ?std.c.pid_t {
    const fd = stream.socket.handle;
    if (builtin.os.tag.isDarwin()) {
        var pid: std.c.pid_t = 0;
        var len: std.c.socklen_t = @sizeOf(std.c.pid_t);
        // SOL_LOCAL and LOCAL_PEERPID of <sys/un.h>.
        if (std.c.getsockopt(fd, 0, 2, &pid, &len) != 0) return null;
        return pid;
    }
    const Cred = extern struct { pid: std.c.pid_t, uid: std.c.uid_t, gid: std.c.gid_t };
    var cred: Cred = undefined;
    var len: std.c.socklen_t = @sizeOf(Cred);
    if (std.c.getsockopt(fd, std.c.SOL.SOCKET, std.c.SO.PEERCRED, &cred, &len) != 0) return null;
    return cred.pid;
}

/// Whether a process whose /proc/<pid>/cgroup reads `cgroup` runs in the systemd scope `scope`.
fn inScope(arena: Allocator, cgroup: []const u8, scope: []const u8) Allocator.Error!bool {
    const end = try std.fmt.allocPrint(arena, "/{s}.scope", .{scope});
    var lines = std.mem.splitScalar(u8, cgroup, '\n');
    while (lines.next()) |l| {
        if (std.mem.endsWith(u8, std.mem.cutSuffix(u8, l, "\r") orelse l, end)) return true;
    }
    return false;
}

/// What tells the file of the socket `socket` from one made there later: its inode, which may be used again, and when
/// it was made. In `arena`.
fn socketFile(arena: Allocator, io: Io, socket: []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    const st = Io.Dir.cwd().statFile(io, socket, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return null,
    };
    const ns: i96 = st.mtime.nanoseconds;
    const secs: i64 = @intCast(@divFloor(ns, std.time.ns_per_s));
    const nsec: u32 = @intCast(@mod(ns, std.time.ns_per_s));
    return try std.fmt.allocPrint(arena, "{d}-{d}.{d:0>9}", .{ st.inode, secs, nsec });
}

fn lessThan(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.lessThan(u8, a, b);
}

/// The app-servers that gasho-daemon started, by account, kept in `file` for the gasho-daemon that starts next.
pub const StartedServers = struct {
    gpa: Allocator,
    io: Io,
    file: []const u8,
    mutex: Io.Mutex = .init,
    /// Keys and values are `gpa`'s.
    servers: std.array_hash_map.String(StartedServer) = .empty,

    /// Reads `file`; none when there is none yet, or when it cannot be read (logged).
    pub fn load(gpa: Allocator, io: Io, file: []const u8) Allocator.Error!StartedServers {
        var s: StartedServers = .{ .gpa = gpa, .io = io, .file = try gpa.dupe(u8, file) };
        errdefer s.deinit();
        var arena_state: std.heap.ArenaAllocator = .init(gpa);
        defer arena_state.deinit();
        const arena = arena_state.allocator();
        const text = fs.readFile(arena, io, file) catch |e| {
            switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.FileNotFound => {},
                else => s.cannotRead(try why_mod.osError(arena, e)),
            }
            return s;
        };
        if (!std.unicode.utf8ValidateSlice(text)) {
            s.cannotRead("stream did not contain valid UTF-8");
            return s;
        }
        var diag: json.Diagnostic = .{};
        const v = json.parseWith(arena, text, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => {
                s.cannotRead(try std.fmt.allocPrint(arena, "{f}", .{diag}));
                return s;
            },
        };
        if (v != .object) {
            s.cannotRead("invalid type: expected a map");
            return s;
        }
        // All of it or none, as serde reads the map.
        for (v.object.keys(), v.object.values()) |account, entry| {
            const got = kept(entry) orelse {
                s.cannotRead("no variant of enum Mark found in flattened data");
                s.clear();
                return s;
            };
            try s.insert(account, got.socket, got.mark);
        }
        return s;
    }

    fn kept(entry: json.Value) ?StartedServer {
        const o = json.Value.asObject(entry) orelse return null;
        const socket = json.Value.asString(entry.get("socket")) orelse return null;
        for (o.keys(), o.values()) |k, x| {
            const is_scope = std.mem.eql(u8, k, "scope");
            if (!is_scope and !std.mem.eql(u8, k, "socketFile")) continue;
            const mark = json.Value.asString(x) orelse return null;
            return .{ .socket = socket, .mark = if (is_scope) .{ .scope = mark } else .{ .socket_file = mark } };
        }
        return null;
    }

    fn cannotRead(s: *StartedServers, e: []const u8) void {
        log("cannot read {s}; Codex's app-servers are left running {s}", .{ s.file, e });
    }

    fn insert(s: *StartedServers, account: []const u8, socket: []const u8, mark: Mark) Allocator.Error!void {
        const gpa = s.gpa;
        const own_socket = try gpa.dupe(u8, socket);
        errdefer gpa.free(own_socket);
        const own_mark: Mark = switch (mark) {
            .scope => |x| .{ .scope = try gpa.dupe(u8, x) },
            .socket_file => |x| .{ .socket_file = try gpa.dupe(u8, x) },
        };
        const server: StartedServer = .{ .socket = own_socket, .mark = own_mark };
        errdefer switch (own_mark) {
            inline else => |m| gpa.free(m),
        };
        try s.servers.ensureUnusedCapacity(gpa, 1);
        if (s.servers.getPtr(account)) |old| {
            old.deinit(gpa);
            old.* = server;
        } else {
            s.servers.putAssumeCapacity(try gpa.dupe(u8, account), server);
        }
    }

    fn clear(s: *StartedServers) void {
        for (s.servers.keys(), s.servers.values()) |k, v| {
            s.gpa.free(k);
            v.deinit(s.gpa);
        }
        s.servers.clearRetainingCapacity();
    }

    pub fn deinit(s: *StartedServers) void {
        s.clear();
        s.servers.deinit(s.gpa);
        s.gpa.free(s.file);
        s.* = undefined;
    }

    /// The accounts' names, in order (a BTreeMap's). In `arena`.
    pub fn accounts(s: *StartedServers, arena: Allocator) Allocator.Error![]const []const u8 {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        const out = try arena.alloc([]const u8, s.servers.count());
        for (s.servers.keys(), out) |k, *o| o.* = try arena.dupe(u8, k);
        std.mem.sort([]const u8, out, {}, lessThan);
        return out;
    }

    /// The app-server of `account` was just started at `socket`, in the systemd scope `scope` if it got one.
    pub fn add(s: *StartedServers, account: []const u8, socket: []const u8, scope: ?[]const u8) (Allocator.Error || Io.Cancelable)!void {
        var arena_state: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena_state.deinit();
        const mark: Mark = if (scope) |x|
            .{ .scope = x }
        else if (try socketFile(arena_state.allocator(), s.io, socket)) |x|
            .{ .socket_file = x }
        else {
            log("cannot read {s}; this app-server of Codex will be left running", .{socket});
            return;
        };
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        try s.insert(account, socket, mark);
        try s.save(arena_state.allocator());
    }

    /// The app-server started for `account`, which is not kept any more: it is about to be stopped. The caller's, to
    /// `deinit` with the `gpa` of this.
    pub fn take(s: *StartedServers, account: []const u8) Allocator.Error!?StartedServer {
        var arena_state: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena_state.deinit();
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        const got = s.servers.fetchOrderedRemove(account) orelse return null;
        s.gpa.free(got.key);
        errdefer got.value.deinit(s.gpa);
        try s.save(arena_state.allocator());
        return got.value;
    }

    /// With the list locked: one write of the file at a time (replacePrivate).
    fn save(s: *StartedServers, arena: Allocator) Allocator.Error!void {
        const names = try arena.dupe([]const u8, s.servers.keys());
        std.mem.sort([]const u8, names, {}, lessThan);
        var all = json.empty_object;
        for (names) |name| {
            const server = s.servers.get(name).?;
            var one = json.empty_object;
            try json.put(arena, &one, "socket", .{ .string = server.socket });
            switch (server.mark) {
                .scope => |x| try json.put(arena, &one, "scope", .{ .string = x }),
                .socket_file => |x| try json.put(arena, &one, "socketFile", .{ .string = x }),
            }
            try json.put(arena, &all, name, one);
        }
        const text = try std.fmt.allocPrint(arena, "{s}\n", .{try json.stringifyAlloc(arena, all)});
        const old = s.io.swapCancelProtection(.blocked);
        defer _ = s.io.swapCancelProtection(old);
        fs.replacePrivate(s.io, arena, s.file, text) catch |e| {
            log("could not save {s} {s}", .{ s.file, try why_mod.osError(arena, e) });
        };
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "the_socket_is_read_from_the_line_of_json_that_codex_app_server_daemon_start_prints" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const socket = "/home/u/.codex/app-server-control/app-server-control.sock";
    const line = "{\"status\":\"alreadyRunning\",\"socketPath\":\"" ++ socket ++ "\"}";
    for ([_][]const u8{ line ++ "\n", "note\n" ++ line ++ "\n\n" }) |out| {
        const got = (try codexServerOf(a, out)).?;
        try testing.expectEqualStrings(socket, got.socket);
        try testing.expect(!got.started);
    }
    const started = (try codexServerOf(a, "{\"status\":\"started\",\"socketPath\":\"/s.sock\"}\n")).?;
    try testing.expectEqualStrings("/s.sock", started.socket);
    try testing.expect(started.started);
    try testing.expectEqual(null, try codexServerOf(a, "{\"status\":\"started\"}\n"));
    try testing.expectEqual(null, try codexServerOf(a, "not json"));
}

test "the_socket_comes_from_what_the_command_prints_with_the_environment_it_is_given" {
    const io = testing.io;
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "codex-server-");
    defer dir.deinit();
    const script = try dir.join(a, "codex");
    try util.writeProgram(io, script, "#!/bin/sh\necho \"{\\\"status\\\":\\\"started\\\",\\\"socketPath\\\":\\\"$CODEX_HOME/s.sock\\\"}\"\n");
    const env = [_]util.EnvVar{.{ "CODEX_HOME", "/c" }};
    var why: Why = .{};
    const got = try startCodexServer(a, io, &.{script}, &env, &why);
    try testing.expectEqualStrings("/c/s.sock", got.socket);
    const silent = try dir.join(a, "silent");
    try util.writeProgram(io, silent, "#!/bin/sh\necho started\n");
    try testing.expectError(error.Failed, startCodexServer(a, io, &.{silent}, &env, &why));
    try testing.expectEqualStrings("codex app-server daemon start did not say where its socket is", why.text);
    try testing.expectError(error.Failed, startCodexServer(a, io, &.{}, &env, &why));
    try testing.expectEqualStrings("no command to start Codex's app-server", why.text);
    try testing.expectError(error.Failed, stopCodexServer(a, io, &.{}, &env, &why));
    try testing.expectEqualStrings("no command to stop Codex's app-server", why.text);
    try stopCodexServer(a, io, &.{silent}, &env, &why);
}

test "a_process_is_in_the_scope_that_its_cgroup_ends_with" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const own = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/gasho-codex-app-server-7bfe4583.scope\n";
    try testing.expect(try inScope(a, own, "gasho-codex-app-server-7bfe4583"));
    try testing.expect(!try inScope(a, own, "gasho-codex-app-server-11111111"));
    // Started again from a terminal of the person's.
    try testing.expect(!try inScope(a, "0::/user.slice/user-1000.slice/session-2.scope\n", "gasho-codex-app-server-7bfe4583"));
    // cgroup v1: a line for each hierarchy.
    const v1 = "12:pids:/user.slice\n1:name=systemd:/user.slice/user@1000.service/gasho-codex-app-server-7bfe4583.scope\n0::/user.slice\n";
    try testing.expect(try inScope(a, v1, "gasho-codex-app-server-7bfe4583"));
}

test "the_app_servers_started_are_kept_for_the_next_gasho_daemon_until_they_are_taken_to_be_stopped" {
    const io = testing.io;
    const gpa = testing.allocator;
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    var dir = try fs.TempDir.init(io, gpa, "codex-server-");
    defer dir.deinit();
    const file = try dir.join(a, "codex-app-servers.json");
    const socket = try dir.join(a, "s.sock");
    const address = try Io.net.UnixAddress.init(socket);
    var listener = try address.listen(io, .{});
    defer listener.deinit(io);
    var servers = try StartedServers.load(gpa, io, file);
    defer servers.deinit();
    try testing.expectEqual(0, (try servers.accounts(a)).len);
    try servers.add("work", socket, null);
    try servers.add("home", socket, "gasho-codex-app-server-none");
    const text = try fs.readFile(a, io, file);
    const expected = try std.fmt.allocPrint(a, "{{\"home\":{{\"socket\":\"{s}\",\"scope\":\"gasho-codex-app-server-none\"}},\"work\":{{\"socket\":\"{s}\",\"socketFile\":\"{s}\"}}}}\n", .{ socket, socket, (try socketFile(a, io, socket)).? });
    try testing.expectEqualStrings(expected, text);
    const st = try Io.Dir.cwd().statFile(io, file, .{});
    try testing.expectEqual(0o600, st.permissions.toMode() & 0o777);

    var next = try StartedServers.load(gpa, io, file);
    defer next.deinit();
    const names = try next.accounts(a);
    try testing.expectEqual(2, names.len);
    try testing.expectEqualStrings("home", names[0]);
    try testing.expectEqualStrings("work", names[1]);
    // What listens on the socket (this process) does not run in the scope.
    const home = (try next.take("home")).?;
    defer home.deinit(gpa);
    try testing.expectEqualStrings("gasho-codex-app-server-none", home.scope().?);
    try testing.expect(!try home.runs(a, io));
    const work = (try next.take("work")).?;
    defer work.deinit(gpa);
    try testing.expect(try work.runs(a, io));
    try testing.expectEqual(null, try next.take("work"));
    var last = try StartedServers.load(gpa, io, file);
    defer last.deinit();
    try testing.expectEqual(0, (try last.accounts(a)).len);
}

test "a file that cannot be read leaves no app-servers, and is logged" {
    const io = testing.io;
    const gpa = testing.allocator;
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    var dir = try fs.TempDir.init(io, gpa, "codex-server-");
    defer dir.deinit();
    const file = try dir.join(a, "bad.json");
    for ([_][]const u8{ "{", "{\"a\":{\"socket\":\"/s\",\"scope\":\"x\"},\"b\":{\"socket\":\"/t\"}}" }) |text| {
        try fs.writePrivate(io, file, text);
        var s = try StartedServers.load(gpa, io, file);
        defer s.deinit();
        try testing.expectEqual(0, (try s.accounts(a)).len);
    }
}
