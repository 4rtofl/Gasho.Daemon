// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Finds Claude Code sessions on this machine (sessions.rs). `claude agents --json` is the supported interface;
//! ~/.claude/sessions/<pid>.json is internal and only read for the Remote Control session id, for the state Claude Code
//! recorded there last (the list takes seconds on a busy machine, 20 s and more) and for the conversation it names
//! (/clear changes it).
//!
//! What is returned is in `arena`.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const proc = @import("../base/proc.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const terminal_env = @import("terminal_env.zig");
const accounts = @import("../system/accounts.zig");

const Value = json.Value;
const Int = p.Int;

/// A row of `claude agents --json`. The numbers the protocol has as integers are rounded, and left out when they are
/// no numbers (4rtofl/Gasho.Hub#1).
pub const AgentRow = struct {
    pid: ?Int = null,
    cwd: ?[]const u8 = null,
    kind: ?[]const u8 = null,
    started_at: ?Int = null,
    session_id: ?[]const u8 = null,
    name: ?[]const u8 = null,
    status: ?[]const u8 = null,
    waiting_for: ?[]const u8 = null,
    state: ?[]const u8 = null,

    /// Its texts are those of `v`.
    pub fn of(v: Value) AgentRow {
        return .{
            .pid = if (v.get("pid")) |x| p.int.fromJson(x) else null,
            .cwd = util.strOf(v.get("cwd")),
            .kind = util.strOf(v.get("kind")),
            .started_at = if (v.get("startedAt")) |x| p.int.fromJson(x) else null,
            .session_id = util.strOf(v.get("sessionId")),
            .name = util.strOf(v.get("name")),
            .status = util.strOf(v.get("status")),
            .waiting_for = util.strOf(v.get("waitingFor")),
            .state = util.strOf(v.get("state")),
        };
    }
};

pub const Error = error{ Failed, OutOfMemory };

/// The rows of `claude agents --json`. Output in another form fails as unreadable output does: taken as no rows, it
/// would end every session (4rtofl/Gasho.Epic#34).
pub fn agentsOf(arena: Allocator, stdout: []const u8, why: *Why) Error![]const AgentRow {
    var diag: json.Diagnostic = .{};
    const text = try arena.dupe(u8, stdout);
    const data = json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(arena, "claude agents --json: {f}", .{diag}),
    };
    if (data != .array) return why.fail(arena, "claude agents --json printed no array", .{});
    const rows = try arena.alloc(AgentRow, data.array.items.len);
    for (data.array.items, rows) |v, *row| row.* = AgentRow.of(v);
    return rows;
}

/// The rows of `claude agents --json`, run with gasho-daemon's environment and `env` (an account's, accounts.rs).
pub fn listAgents(arena: Allocator, io: Io, claude_bin: []const u8, env: []const util.EnvVar, why: *Why) error{ Failed, OutOfMemory, Canceled }![]const AgentRow {
    // An API connection's: with the sessions' environment only, not gasho-daemon's own login.
    const api = accounts.isApiEnv(env);
    const full = if (api) try std.mem.concat(arena, util.EnvVar, &.{ try terminal_env.ownCleanEnv(arena), env }) else env;
    var failure: util.RunError = .{};
    const stdout = util.run(arena, io, claude_bin, &.{ "agents", "--json" }, .{
        .cwd = util.tmpDir(),
        .env = full,
        .clear_env = api,
        // It took 21 to 27 s on a Mac with a load average of 170 (2026-11-18); stopped earlier, it printed nothing.
        .timeout_ms = 60_000,
        .max_buffer = 10 * 1024 * 1024,
    }, &failure) catch |e| switch (e) {
        error.Failed => return why.fail(arena, "{s}", .{failure.message}),
        else => |other| return other,
    };
    return agentsOf(arena, stdout, why);
}

fn is(a: ?[]const u8, b: []const u8) bool {
    return std.mem.eql(u8, a orelse return false, b);
}

pub fn mapStatus(row: AgentRow) p.SessionStatus {
    if (is(row.status, "busy")) return .busy;
    if (is(row.status, "waiting")) return .waiting;
    if (is(row.status, "idle")) return .idle;
    // Background sessions report `state` instead.
    if (is(row.state, "working")) return .busy;
    if (is(row.state, "blocked")) return .waiting;
    if (is(row.state, "done") or is(row.state, "failed") or is(row.state, "stopped")) return .idle;
    return .unknown;
}

// ---- changes in Claude Code's sessions folder -----------------------------------------------------------------------

/// A change the watcher of a folder reports, as the notify crate names it (`fromInotify` for Linux).
pub const AccessMode = enum { any, read, write, execute, other };

pub const Access = union(enum) { any, read, open: AccessMode, close: AccessMode, other };

pub const EventKind = union(enum) { any, access: Access, create, modify, remove, other };

pub const Event = struct {
    kind: EventKind,
    /// Changes may have been missed.
    rescan: bool = false,
};

/// The events of an inotify mask, as notify 8 reads them (IN_MOVED_* is a change of name, which is a modification).
/// `buf` holds them.
pub fn fromInotify(mask: u32, buf: *[8]Event) []const Event {
    const IN = struct {
        const modify: u32 = 0x2;
        const attrib: u32 = 0x4;
        const close_write: u32 = 0x8;
        const close_nowrite: u32 = 0x10;
        const open: u32 = 0x20;
        const moved_from: u32 = 0x40;
        const moved_to: u32 = 0x80;
        const create: u32 = 0x100;
        const delete: u32 = 0x200;
        const delete_self: u32 = 0x400;
        const move_self: u32 = 0x800;
        const q_overflow: u32 = 0x4000;
    };
    var n: usize = 0;
    const add = struct {
        fn f(b: *[8]Event, len: *usize, e: Event) void {
            if (len.* < b.len) {
                b[len.*] = e;
                len.* += 1;
            }
        }
    }.f;
    if (mask & IN.q_overflow != 0) add(buf, &n, .{ .kind = .other, .rescan = true });
    if (mask & (IN.moved_from | IN.moved_to | IN.move_self) != 0) add(buf, &n, .{ .kind = .modify });
    if (mask & IN.create != 0) add(buf, &n, .{ .kind = .create });
    if (mask & (IN.delete | IN.delete_self) != 0) add(buf, &n, .{ .kind = .remove });
    if (mask & IN.modify != 0) add(buf, &n, .{ .kind = .modify });
    if (mask & IN.close_write != 0) add(buf, &n, .{ .kind = .{ .access = .{ .close = .write } } });
    if (mask & IN.close_nowrite != 0) add(buf, &n, .{ .kind = .{ .access = .{ .close = .read } } });
    if (mask & IN.attrib != 0) add(buf, &n, .{ .kind = .modify });
    if (mask & IN.open != 0) add(buf, &n, .{ .kind = .{ .access = .{ .open = .any } } });
    return buf[0..n];
}

/// Whether a change in Claude Code's sessions folder may be a session that started or ended: a file made or removed, or
/// changes that may have been missed. A session writes its file again whenever its state changes, which is a
/// modification (on macOS, the writes in the first seconds after a file was made are also marked as its making).
/// `e` is null for an error of the watcher.
pub fn mayStartOrEnd(e: ?Event) bool {
    const ev = e orelse return true;
    return ev.rescan or ev.kind == .create or ev.kind == .remove;
}

/// Whether a change in Claude Code's sessions folder may be a session's state written: anything but a file opened or
/// read. On Linux the folder is told of every opening of its files, the daemon's own reads of the states among them:
/// those would have the states read again, and again, every STATUS_READ_DELAY (4rtofl/Gasho.Epic#639).
pub fn mayChangeState(e: ?Event) bool {
    const ev = e orelse return true;
    if (ev.rescan) return true;
    return switch (ev.kind) {
        .access => |a| a == .close and a.close == .write,
        else => true,
    };
}

// ---- the sessions' files --------------------------------------------------------------------------------------------

/// What ~/.claude/sessions/<pid>.json says.
pub const RegistryInfo = struct {
    session_id: ?[]const u8 = null,
    cwd: ?[]const u8 = null,
    bridge_session_id: ?[]const u8 = null,
    entrypoint: ?[]const u8 = null,
    /// "busy", "waiting", "idle", or "shell" (Claude's turn has ended and only shells and monitors run on).
    status: ?[]const u8 = null,
    waiting_for: ?[]const u8 = null,
    /// When Claude Code wrote that state (ms).
    status_at: ?f64 = null,
    /// The session's name, as `claude agents --json` lists it (/rename changes it).
    name: ?[]const u8 = null,
    /// When its Claude Code started (ms), as `claude agents --json` lists it: another process given the PID of one
    /// that ended has another.
    started_at: ?Int = null,
};

pub fn registryOf(arena: Allocator, text: []const u8) Allocator.Error!?RegistryInfo {
    const d = json.parse(arena, try arena.dupe(u8, text)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const status_at = Value.asFloat(d.get("statusUpdatedAt"));
    return .{
        .session_id = util.strOf(d.get("sessionId")),
        .cwd = util.strOf(d.get("cwd")),
        .bridge_session_id = util.strOf(d.get("bridgeSessionId")),
        .entrypoint = util.strOf(d.get("entrypoint")),
        .status = util.strOf(d.get("status")),
        .waiting_for = util.strOf(d.get("waitingFor")),
        .status_at = if (status_at) |n| (if (n != 0) n else null) else null,
        .name = util.strOf(d.get("name")),
        .started_at = if (d.get("startedAt")) |x| p.int.fromJson(x) else null,
    };
}

pub fn readRegistry(arena: Allocator, io: Io, claude_dir: []const u8, pid: Int) error{ OutOfMemory, Canceled }!?RegistryInfo {
    const file = try std.fmt.allocPrint(arena, "{s}/sessions/{d}.json", .{ std.mem.trimEnd(u8, claude_dir, "/"), pid });
    const text = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return null,
    };
    return registryOf(arena, text);
}

pub const Running = struct { pid: i64, info: RegistryInfo };

/// Whether the process exists and may be signalled (managed.rs's is_alive).
fn isAlive(pid: i64) bool {
    const small = std.math.cast(proc.Pid, pid) orelse return false;
    return proc.alive(small);
}

/// `str::parse::<i64>` of a file name's stem: digits, after a sign or not.
fn pidOf(name: []const u8) ?i64 {
    const stem = if (std.mem.endsWith(u8, name, ".json")) name[0 .. name.len - ".json".len] else return null;
    if (std.mem.findScalar(u8, stem, '_') != null) return null;
    return std.fmt.parseInt(i64, stem, 10) catch null;
}

/// What the files of ~/.claude/sessions say of the processes that run, each by its PID: also of a session that
/// `claude agents` leaves out. A process that was given the PID of one that ended counts as it. A folder that is not
/// there has none; any other failure to read it is returned.
pub fn readRunning(arena: Allocator, io: Io, claude_dir: []const u8) ![]const Running {
    const path = try std.fs.path.join(arena, &.{ claude_dir, "sessions" });
    var dir = Io.Dir.cwd().openDir(io, path, .{ .iterate = true }) catch |e| switch (e) {
        error.FileNotFound => return &.{},
        else => return e,
    };
    defer dir.close(io);
    var running: std.ArrayList(Running) = .empty;
    var files = dir.iterate();
    while (try files.next(io)) |f| {
        const pid = pidOf(f.name) orelse continue;
        if (pid <= 0 or !isAlive(pid)) continue;
        const info = try readRegistry(arena, io, claude_dir, pid) orelse continue;
        try running.append(arena, .{ .pid = pid, .info = info });
    }
    return running.items;
}

/// Gasho's state of a session: the one Claude Code wrote last in its file, else the list's. "shell" is idle: Claude
/// waits for the person then, while only shells and monitors run on.
pub fn sessionStatus(row: ?AgentRow, registry: ?RegistryInfo) p.SessionStatus {
    const status = if (registry) |r| r.status else null;
    if (is(status, "busy")) return .busy;
    if (is(status, "waiting")) return .waiting;
    if (is(status, "idle") or is(status, "shell")) return .idle;
    return if (row) |r| mapStatus(r) else .unknown;
}

/// What a session waits for, from where its state came (see sessionStatus).
pub fn waitingForOf(row: ?AgentRow, registry: ?RegistryInfo) ?[]const u8 {
    if (registry) |r| if (r.status) |s| if (s.len > 0) return r.waiting_for;
    return if (row) |r| r.waiting_for else null;
}

pub fn rcModeOf(reg: ?RegistryInfo) p.RcMode {
    const r = reg orelse return .none;
    const bridge = r.bridge_session_id orelse return .none;
    if (bridge.len == 0) return .none;
    // Children of `claude remote-control` run as SDK processes; interactive sessions run as `cli`.
    return if (is(r.entrypoint, "sdk-cli")) .server else .interactive;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn expectStr(expected: ?[]const u8, actual: ?[]const u8) !void {
    if (expected) |e| try testing.expectEqualStrings(e, actual orelse return error.TestExpectedEqual) else try testing.expect(actual == null);
}

test "reads the list leniently" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const rows = try agentsOf(a,
        \\[{"pid":12.6,"cwd":"/w","startedAt":"soon","sessionId":"s","status":"busy","extra":1},{"pid":-3},7]
    , &why);
    try testing.expectEqual(@as(?Int, 13), rows[0].pid);
    try testing.expectEqual(@as(?Int, null), rows[0].started_at);
    try expectStr("/w", rows[0].cwd);
    try testing.expectEqual(@as(?Int, -3), rows[1].pid);
    try testing.expectEqualDeep(AgentRow{}, rows[2]);
    try testing.expectError(error.Failed, agentsOf(a, "{\"agents\":[]}", &why));
    try testing.expectEqualStrings("claude agents --json printed no array", why.text);
    try testing.expectError(error.Failed, agentsOf(a, "", &why));
    try testing.expect(std.mem.startsWith(u8, why.text, "claude agents --json: "));
}

test "states as sessions.ts" {
    const row = struct {
        fn f(status: ?[]const u8, state: ?[]const u8) AgentRow {
            return .{ .status = status, .state = state };
        }
    }.f;
    try testing.expectEqual(p.SessionStatus.waiting, mapStatus(row("waiting", null)));
    try testing.expectEqual(p.SessionStatus.idle, mapStatus(row("other", "failed")));
    try testing.expectEqual(p.SessionStatus.busy, mapStatus(row(null, "working")));
    try testing.expectEqual(p.SessionStatus.unknown, mapStatus(row(null, null)));
    const busy = row("busy", null);
    try testing.expectEqual(p.SessionStatus.idle, sessionStatus(busy, .{ .status = "shell" }));
    try testing.expectEqual(p.SessionStatus.busy, sessionStatus(busy, .{ .status = "odd" }));
    try testing.expectEqual(p.SessionStatus.unknown, sessionStatus(null, null));
    var waiting = busy;
    waiting.waiting_for = "input needed";
    try expectStr(null, waitingForOf(waiting, .{ .status = "busy" }));
    try expectStr("input needed", waitingForOf(waiting, null));
}

test "only a file made or removed, or changes missed, may be a session that started or ended" {
    try testing.expect(!mayStartOrEnd(.{ .kind = .modify }));
    try testing.expect(mayStartOrEnd(.{ .kind = .create }));
    try testing.expect(mayStartOrEnd(.{ .kind = .remove }));
    try testing.expect(mayStartOrEnd(.{ .kind = .other, .rescan = true }));
    try testing.expect(mayStartOrEnd(null));
}

test "a file only opened or read is no state written" {
    for ([_]Access{ .{ .open = .any }, .{ .open = .read }, .read, .{ .close = .read }, .any }) |access|
        try testing.expect(!mayChangeState(.{ .kind = .{ .access = access } }));
    for ([_]EventKind{ .{ .access = .{ .close = .write } }, .modify, .create, .remove, .any }) |kind|
        try testing.expect(mayChangeState(.{ .kind = kind }));
    try testing.expect(mayChangeState(.{ .kind = .{ .access = .read }, .rescan = true }));
    try testing.expect(mayChangeState(null));
}

test "remote control" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const reg = struct {
        fn f(bridge: ?[]const u8, entry: []const u8) RegistryInfo {
            return .{ .bridge_session_id = bridge, .entrypoint = entry };
        }
    }.f;
    try testing.expectEqual(p.RcMode.server, rcModeOf(reg("session_1", "sdk-cli")));
    try testing.expectEqual(p.RcMode.interactive, rcModeOf(reg("session_1", "cli")));
    try testing.expectEqual(p.RcMode.none, rcModeOf(reg(null, "cli")));
    try testing.expectEqual(p.RcMode.none, rcModeOf(null));
    var r = (try registryOf(a, "{\"sessionId\":\"s\",\"status\":\"idle\",\"statusUpdatedAt\":5}")).?;
    try expectStr("idle", r.status);
    try testing.expectEqual(@as(?f64, 5.0), r.status_at);
    try expectStr(null, r.name);
    try testing.expectEqual(@as(?Int, null), r.started_at);
    // The name and the start as `claude agents --json` lists them.
    r = (try registryOf(a, "{\"sessionId\":\"s\",\"name\":\"impl-79\",\"startedAt\":1765000000123}")).?;
    try expectStr("impl-79", r.name);
    try testing.expectEqual(@as(?Int, 1_765_000_000_123), r.started_at);
}

test "the files of the sessions that run are read by their PIDs" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-sessions-");
    defer t.deinit();
    try testing.expectEqual(@as(usize, 0), (try readRunning(a, io, t.path)).len);
    try fs.makeDirs(io, try t.join(a, "sessions"), 0o700);
    const own = std.c.getpid();
    try fs.writePrivate(io, try std.fmt.allocPrint(a, "{s}/sessions/{d}.json", .{ t.path, own }), "{\"sessionId\":\"s\"}");
    try fs.writePrivate(io, try t.join(a, "sessions/notes.json"), "{}");
    const running = try readRunning(a, io, t.path);
    try testing.expectEqual(@as(usize, 1), running.len);
    try testing.expectEqual(@as(i64, own), running[0].pid);
    try expectStr("s", running[0].info.session_id);
}

test "the list is run with the account's environment, and why it fails is told" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-sessions-");
    defer t.deinit();
    const claude = try t.join(a, "claude");
    try util.writeProgram(io, claude, "#!/bin/sh\nprintf '[{\"sessionId\":\"%s %s\"}]' \"$*\" \"$CLAUDE_CONFIG_DIR\"\n");
    var why: Why = .{};
    const rows = try listAgents(a, io, claude, &.{.{ "CLAUDE_CONFIG_DIR", "/c" }}, &why);
    try expectStr("agents --json /c", rows[0].session_id);
    // An API connection's: with the sessions' environment only.
    const api = try listAgents(a, io, claude, &.{.{ "ANTHROPIC_BASE_URL", "http://127.0.0.1:1" }}, &why);
    try expectStr("agents --json ", api[0].session_id);
    try testing.expectError(error.Failed, listAgents(a, io, try t.join(a, "none"), &.{}, &why));
    try testing.expect(std.mem.endsWith(u8, why.text, "No such file or directory (os error 2)"));
}

test "the events of inotify are read as notify reads them" {
    var buf: [8]Event = undefined;
    // IN_MODIFY, IN_MOVED_TO: modifications; IN_CREATE: a file made; IN_CLOSE_WRITE: written and closed.
    try testing.expect(!mayStartOrEnd(fromInotify(0x2, &buf)[0]));
    try testing.expect(!mayStartOrEnd(fromInotify(0x80, &buf)[0]));
    try testing.expect(mayStartOrEnd(fromInotify(0x100, &buf)[0]));
    try testing.expect(mayStartOrEnd(fromInotify(0x4000, &buf)[0]));
    try testing.expect(mayChangeState(fromInotify(0x8, &buf)[0]));
    try testing.expect(!mayChangeState(fromInotify(0x20, &buf)[0]));
}
