// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Receives Claude Code's hooks and the status line relay's reports (hooks.rs), as HTTP on a Unix socket in the state
//! folder that only its owner can use (4rtofl/Gasho.Epic#1425), and writes the hooks into Claude Code's settings.
//! Every hook is answered with an empty 200 at once, except the ones the daemon holds (a PermissionRequest until it is
//! answered, a PreToolUse while a message is typed). On 127.0.0.1, the daemon takes only what the sessions started by
//! a version before the socket send there: Claude's questions and the status line.
//!
//!     var why: Why = .{};
//!     const server = try hooks.startHookSocket(arena, gpa, io, socket, secret, .{ .ctx = d, .call = onHook }, &why);
//!     defer server.stop();
//!
//! `onHook` is called on the connection's task, so it locks what it touches; `Received`'s value lives only for the call.
//! To hold a hook, it returns `.{ .reply = reply }` with `reply = try Reply.create(gpa)`, and later calls
//! `reply.send(io, body)` exactly once (a null body: an empty 200).

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const Dir = std.Io.Dir;

const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const proc = @import("../base/proc.zig");
const task = @import("../base/task.zig");
const log = @import("../base/log.zig");
const why_zig = @import("../base/why.zig");
const config = @import("config.zig");
const protocol = @import("../proto/protocol.zig");

const Value = json.Value;
const Why = why_zig.Why;
const osError = why_zig.osError;
const HookEvent = protocol.HookEvent;

pub const secret_header = "x-gasho-secret";
pub const secret_env = "GASHO_HOOK_SECRET";
/// The hook socket's path, in the environment of the sessions gasho-daemon starts.
pub const socket_env = "GASHO_HOOK_SOCKET";
/// A body larger than this closes the connection unanswered.
const max_body = 2 * 1024 * 1024;
/// A Unix socket's path is at most 103 bytes on macOS (107 on Linux).
const max_socket_path = 103;
/// session_args.rs's PERMISSION_TIMEOUT_S.
const permission_timeout_s: i64 = 3600;
/// install.rs's PROGRAM.
const program_name = "gasho-daemon";

/// Events Gasho registers. SessionStart is left out: new sessions are found through `claude agents --json`.
/// PermissionRequest is held until it is answered, with a timeout of its own.
pub const hook_events = [_][]const u8{
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "PermissionRequest",
};

/// Where the warnings of the functions that may not fail go.
pub const Logger = struct {
    ctx: ?*anyopaque = null,
    call: *const fn (?*anyopaque, []const u8) void = daemonLog,

    fn daemonLog(_: ?*anyopaque, text: []const u8) void {
        log.line(text);
    }

    fn print(l: Logger, arena: Allocator, comptime fmt: []const u8, args: anytype) void {
        l.call(l.ctx, std.fmt.allocPrint(arena, fmt, args) catch return);
    }
};

// ---- the socket's name and the commands of the hooks ----------------------------------------------------------------

/// The socket the hooks arrive on, in the state folder. The port of the hooks' URL is in its name, so that the hooks
/// for another port do not reach the gasho-daemon of this one.
pub fn hookSocketOf(arena: Allocator, state_dir: []const u8, port: u16) Allocator.Error![]const u8 {
    const dir = try util.resolve(arena, state_dir);
    return std.fmt.allocPrint(arena, "{s}/hooks-{d}.sock", .{ std.mem.trimEnd(u8, dir, "/"), port });
}

/// The socket that the hooks' command with `url` relays to: `session`, the one in the environment of a session that
/// gasho-daemon started, when it is of the URL's port, else the one of the state folder. Null: not a hooks' URL.
pub fn relaySocket(arena: Allocator, url: []const u8, session: ?[]const u8, state_dir: []const u8) Allocator.Error!?[]const u8 {
    const prefix = "http://127.0.0.1:";
    if (!std.mem.startsWith(u8, url, prefix)) return null;
    const rest = url[prefix.len..];
    if (!std.mem.endsWith(u8, rest, "/hooks")) return null;
    const digits = rest[0 .. rest.len - "/hooks".len];
    // parseInt skips "_".
    if (std.mem.findScalar(u8, digits, '_') != null) return null;
    const port = std.fmt.parseInt(u16, digits, 10) catch return null;
    const own = try hookSocketOf(arena, state_dir, port);
    if (session) |s| {
        if (std.fs.path.isAbsolute(s) and std.mem.eql(u8, std.fs.path.basename(s), std.fs.path.basename(own))) return s;
    }
    return own;
}

pub fn hookUrl(arena: Allocator, port: u16) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "http://127.0.0.1:{d}/hooks", .{port});
}

/// session_args.rs's command_of: the words quoted for sh.
fn commandOf(arena: Allocator, words: []const []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (words, 0..) |w, i| {
        if (i > 0) try out.append(arena, ' ');
        try out.append(arena, '\'');
        try out.appendSlice(arena, try std.mem.replaceOwned(u8, arena, w, "'", "'\\''"));
        try out.append(arena, '\'');
    }
    return out.items;
}

/// The words that end the hooks' command, after the program, quoted: `'hooks' 'relay' '<url>'`.
fn relayTail(arena: Allocator, url: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, " {s}", .{try commandOf(arena, &.{ "hooks", "relay", url })});
}

/// The command of the hooks: `program` (a path an update keeps) relaying to the hook server.
pub fn relayCommand(arena: Allocator, program: []const u8, port: u16) Allocator.Error![]const u8 {
    const p = try util.utf8Lossy(arena, program);
    return commandOf(arena, &.{ p, "hooks", "relay", try hookUrl(arena, port) });
}

/// The `hooks` object to merge into ~/.claude/settings.json. It holds no secret: the command sends the one it finds
/// when it runs.
pub fn hooksConfig(arena: Allocator, program: []const u8, port: u16) Allocator.Error!Value {
    return hooksOf(arena, try json.from(arena, .{
        .type = "command",
        .command = try relayCommand(arena, program, port),
        .timeout = 5,
    }));
}

/// The `hooks` object of the form "hooks install" wrote before `hooks relay` (HTTP hooks, the secret in a header).
pub fn httpHooksConfig(arena: Allocator, port: u16, secret: ?[]const u8) Allocator.Error!Value {
    var handler = try json.from(arena, .{ .type = "http", .url = try hookUrl(arena, port), .timeout = 5 });
    if (secret) |s| {
        var headers = json.empty_object;
        try json.put(arena, &headers, secret_header, .{ .string = s });
        try json.put(arena, &handler, "headers", headers);
    }
    return hooksOf(arena, handler);
}

/// The `hooks` object with `handler` for each event (PermissionRequest with its own timeout).
fn hooksOf(arena: Allocator, handler: Value) Allocator.Error!Value {
    var hooks = json.empty_object;
    for (hook_events) |e| {
        var h: Value = .{ .object = try handler.object.clone(arena) };
        if (std.mem.eql(u8, e, "PermissionRequest")) try json.put(arena, &h, "timeout", .{ .int = permission_timeout_s });
        const group = try json.from(arena, .{.{ .hooks = .{h} }});
        try json.put(arena, &hooks, e, group);
    }
    return hooks;
}

/// How a hook "hooks install" wrote reaches the hook server.
pub const HookForm = enum {
    /// The command `hooks relay`, as it writes now.
    command,
    /// An HTTP hook, as it wrote before: Claude Code's sandbox answers it 403.
    http,
};

/// Whether a hook of a settings file is one "hooks install" wrote for the hook server at `url`, and of which form.
/// A command of any program is one: the path changes when it is installed otherwise.
fn gashoHook(h: Value, url: []const u8, tail: []const u8) ?HookForm {
    const ty = Value.asString(h.get("type")) orelse return null;
    if (std.mem.eql(u8, ty, "http")) {
        const u = Value.asString(h.get("url")) orelse return null;
        return if (std.mem.eql(u8, u, url)) .http else null;
    }
    if (std.mem.eql(u8, ty, "command")) {
        const c = Value.asString(h.get("command")) orelse return null;
        return if (std.mem.endsWith(u8, c, tail)) .command else null;
    }
    return null;
}

fn hooksObject(settings: Value) ?json.Object {
    return Value.asObject(settings.get("hooks"));
}

/// The events a Claude Code settings file (its text) sends to Gasho's hook server, through hooks of `form`.
pub fn installedHookEvents(arena: Allocator, settings_text: []const u8, port: u16, form: HookForm) Allocator.Error![]const []const u8 {
    const settings = json.parse(arena, settings_text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return &.{},
    };
    const url = try hookUrl(arena, port);
    const tail = try relayTail(arena, url);
    const hooks = hooksObject(settings) orelse return &.{};
    var out: std.ArrayList([]const u8) = .empty;
    for (hooks.keys(), hooks.values()) |event, groups| {
        const found = found: for (Value.asArray(groups) orelse continue) |g| {
            for (Value.asArray(g.get("hooks")) orelse continue) |h| {
                if (gashoHook(h, url, tail) == form) break :found true;
            }
        } else false;
        if (found) try out.append(arena, event);
    }
    return out.items;
}

/// The programs the hooks `hooks relay` for the hook server on `port` run, as their commands name them (unquoted), each
/// once, for doctor to tell whether they are still there.
pub fn relayPrograms(arena: Allocator, settings_text: []const u8, port: u16) Allocator.Error![]const []const u8 {
    const settings = json.parse(arena, settings_text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return &.{},
    };
    const url = try hookUrl(arena, port);
    const tail = try relayTail(arena, url);
    const hooks = hooksObject(settings) orelse return &.{};
    var programs: std.ArrayList([]const u8) = .empty;
    for (hooks.values()) |groups| {
        for (Value.asArray(groups) orelse continue) |g| {
            next: for (Value.asArray(g.get("hooks")) orelse continue) |h| {
                if (gashoHook(h, url, tail) != .command) continue;
                const c = Value.asString(h.get("command")) orelse continue;
                if (!std.mem.endsWith(u8, c, tail)) continue;
                const program = try unquote(arena, js.trim(c[0 .. c.len - tail.len]));
                for (programs.items) |p| if (std.mem.eql(u8, p, program)) continue :next;
                try programs.append(arena, program);
            }
        }
    }
    return programs.items;
}

/// A word as shell_quote wrote it ('…', a ' in it as '\''), else as it is.
fn unquote(arena: Allocator, word: []const u8) Allocator.Error![]const u8 {
    if (word.len >= 2 and word[0] == '\'' and word[word.len - 1] == '\'') {
        return std.mem.replaceOwned(u8, arena, word[1 .. word.len - 1], "'\\''", "'");
    }
    return word;
}

// ---- the settings file ----------------------------------------------------------------------------------------------

pub const FileError = error{ Failed, OutOfMemory };

/// Merges Gasho's hooks into a Claude Code settings file, replacing the earlier Gasho hooks for the same hook server
/// (HTTP ones too). Writes a backup next to the file first; returns its path ("" when there was no file).
pub fn installHooks(arena: Allocator, io: Io, settings_file: []const u8, program: []const u8, port: u16, why: *Why) FileError![]const u8 {
    return mergeHooks(arena, io, settings_file, try hooksConfig(arena, program, port), port, why);
}

/// The settings file's text; null when it is not there.
fn readSettings(arena: Allocator, io: Io, file: []const u8, why: *Why) FileError!?[]const u8 {
    return fs.readText(arena, io, file) catch |e| switch (e) {
        error.FileNotFound => null,
        error.OutOfMemory => error.OutOfMemory,
        error.InvalidUtf8 => why.fail(arena, "{s}: stream did not contain valid UTF-8", .{file}),
        else => why.fail(arena, "{s}: {s}", .{ file, try osError(arena, e) }),
    };
}

fn parseSettings(arena: Allocator, file: []const u8, text: []const u8, why: *Why) FileError!Value {
    var diag: json.Diagnostic = .{};
    return json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        else => why.fail(arena, "{s}: {f}", .{ file, diag }),
    };
}

/// Puts `ours` (a `hooks` object) in place of the Gasho hooks of a Claude Code settings file for the hook server on
/// `port`, of either form; returns the backup's path ("" when there was no file). Another's hook in one group with
/// Gasho's stays there.
fn mergeHooks(arena: Allocator, io: Io, settings_file: []const u8, ours: Value, port: u16, why: *Why) FileError![]const u8 {
    const original = try readSettings(arena, io, settings_file, why);
    var settings = if (original) |t| try parseSettings(arena, settings_file, t, why) else json.empty_object;
    if (settings != .object) return why.fail(arena, "{s}: not a JSON object", .{settings_file});
    const url = try hookUrl(arena, port);
    const tail = try relayTail(arena, url);
    var hooks: Value = if (hooksObject(settings)) |h| .{ .object = try h.clone(arena) } else json.empty_object;
    for (hook_events) |event| {
        var kept: json.Array = .empty;
        for (Value.asArray(hooks.get(event)) orelse &.{}) |group| {
            var g = group;
            if (Value.asArray(g.get("hooks"))) |hs| {
                var rest: json.Array = .empty;
                for (hs) |h| if (gashoHook(h, url, tail) == null) try rest.append(arena, h);
                if (rest.items.len == 0 and hs.len > 0) continue;
                g = .{ .object = try group.object.clone(arena) };
                try json.put(arena, &g, "hooks", .{ .array = rest });
            }
            try kept.append(arena, g);
        }
        try kept.appendSlice(arena, Value.asArray(ours.get(event)) orelse &.{});
        try json.put(arena, &hooks, event, .{ .array = kept });
    }
    try json.put(arena, &settings, "hooks", hooks);
    var backup: []const u8 = "";
    if (original) |o| {
        backup = try std.fmt.allocPrint(arena, "{s}.gasho-backup-{d}", .{ settings_file, util.nowMs() });
        fs.write(io, backup, o, .{ .mode = 0o666 }) catch |e| return why.fail(arena, "{s}: {s}", .{ backup, try osError(arena, e) });
    }
    const text = try std.fmt.allocPrint(arena, "{s}\n", .{try js.stringifyPretty(arena, settings)});
    writeWhole(arena, io, settings_file, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{s}: {s}", .{ settings_file, try osError(arena, e) }),
    };
    return backup;
}

/// Replaces the HTTP hooks an older "hooks install" wrote into a Claude Code settings file for the hook server on
/// `port` by the ones it writes now, with `program` (4rtofl/Gasho.Epic#1555). Returns the backup's path, or null when
/// the file has no such hook and is left as it is.
fn httpHooksToRelay(arena: Allocator, io: Io, settings_file: []const u8, program: []const u8, port: u16, why: *Why) FileError!?[]const u8 {
    const text = try readSettings(arena, io, settings_file, why) orelse return null;
    // installedHookEvents takes what is not JSON for a file without hooks.
    _ = try parseSettings(arena, settings_file, text, why);
    // Only in the events installHooks replaces: one elsewhere would stay, and be found again at each start.
    const found = found: for (try installedHookEvents(arena, text, port, .http)) |e| {
        for (hook_events) |known| if (std.mem.eql(u8, e, known)) break :found true;
    } else false;
    if (!found) return null;
    // A command of no program would fail at every hook.
    if (program.len == 0) return why.fail(arena, "could not tell where this gasho-daemon is, to write it into the hooks", .{});
    return try installHooks(arena, io, settings_file, program, port, why);
}

/// httpHooksToRelay when gasho-daemon has started, so that an update needs no `hooks install` again. What it did, and
/// what goes wrong, is logged: nothing here may fail the start.
pub fn replaceHttpHooks(arena: Allocator, io: Io, settings_file: []const u8, program: []const u8, port: u16, logger: Logger) void {
    var why: Why = .{};
    const backup = httpHooksToRelay(arena, io, settings_file, program, port, &why) catch |e| {
        const text = if (e == error.Failed) why.text else "out of memory";
        return logger.print(arena, "could not replace the HTTP hooks: {s}", .{text});
    };
    if (backup) |b| logger.print(
        arena,
        "the hooks in {s} were HTTP ones, which no longer reach gasho-daemon; they run `hooks relay` now (backup: {s})",
        .{ settings_file, b },
    );
}

/// Writes a settings file at once (written aside and renamed over it), so that a Claude Code that reads it again as it
/// changes never reads half of it. Through a link (settings kept with dotfiles), the file it links to is written, with
/// the mode it had.
pub fn writeWhole(arena: Allocator, io: Io, file: []const u8, text: []const u8) !void {
    const real: []const u8 = fs.canonicalize(arena, io, file) catch real: {
        // A link to a file not there yet is written through too.
        var buf: [Dir.max_path_bytes]u8 = undefined;
        const n = Dir.cwd().readLink(io, file, &buf) catch break :real file;
        const to = try arena.dupe(u8, buf[0..n]);
        if (std.fs.path.isAbsolute(to)) break :real to;
        const dir = std.fs.path.dirname(file) orelse break :real to;
        break :real try std.fmt.allocPrint(arena, "{s}/{s}", .{ dir, to });
    };
    const tmp = try std.fmt.allocPrint(arena, "{s}.gasho-{d}", .{ real, std.c.getpid() });
    // ~/.claude is there once Claude Code has run.
    if (std.fs.path.dirname(real)) |dir| try fs.makeDirs(io, dir, 0o777);
    try fs.write(io, tmp, text, .{ .mode = 0o666 });
    if (Dir.cwd().statFile(io, real, .{})) |st| {
        Dir.cwd().setFilePermissions(io, tmp, st.permissions, .{}) catch {};
    } else |_| {}
    fs.rename(io, tmp, real) catch |e| {
        fs.removeQuietly(io, tmp);
        return e;
    };
}

/// Turns the hooks `hooks relay` of a Claude Code settings file for the hook server on `port` back into the HTTP ones
/// "hooks install" wrote before (with `secret`), for a version that has no `hooks relay`. Returns the backup's path, or
/// null when the file has none of them.
pub fn hooksBackToHttp(arena: Allocator, io: Io, settings_file: []const u8, port: u16, secret: ?[]const u8, why: *Why) FileError!?[]const u8 {
    const text = try readSettings(arena, io, settings_file, why) orelse return null;
    if ((try installedHookEvents(arena, text, port, .command)).len == 0) return null;
    return try mergeHooks(arena, io, settings_file, try httpHooksConfig(arena, port, secret), port, why);
}

// ---- going back to a version without `hooks relay` ------------------------------------------------------------------

/// Whether the gasho-daemon in a folder of `versions` has `hooks relay`: its usage lists it (one that cannot be run, or
/// the TypeScript one, has not).
pub fn versionRelays(arena: Allocator, io: Io, dir: []const u8) Allocator.Error!bool {
    const program = try std.fmt.allocPrintSentinel(arena, "{s}/{s}", .{ dir, program_name }, 0);
    // X_OK
    if (std.c.access(program, 1) != 0) return false;
    const r = proc.run(arena, io, .{
        .argv = &.{ program, "help" },
        .timeout = .fromSeconds(5),
        .max_buffer = 16 * 1024 * 1024,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return false,
    };
    if (r.spawn_error != null or r.killed) return false;
    const said = try std.mem.concat(arena, u8, &.{ r.stdout, r.stderr });
    return std.mem.find(u8, said, "hooks relay") != null;
}

/// Where the versions are installed (install::Layout).
pub const Versions = struct {
    /// The folder of the versions.
    versions: []const u8,
    /// The link to the version in use (versions/<version>).
    current: []const u8,
};

/// install.rs's is_version: three numbers of 1 to 9 digits.
fn isVersion(s: []const u8) bool {
    var parts: usize = 0;
    var it = std.mem.splitScalar(u8, s, '.');
    while (it.next()) |p| : (parts += 1) {
        if (p.len < 1 or p.len > 9) return false;
        for (p) |b| if (!std.ascii.isDigit(b)) return false;
    }
    return parts == 3;
}

/// self_update::current_version.
fn currentVersion(arena: Allocator, io: Io, current: []const u8) Allocator.Error!?[]const u8 {
    var buf: [Dir.max_path_bytes]u8 = undefined;
    const n = Dir.cwd().readLink(io, current, &buf) catch return null;
    const name = std.fs.path.basename(buf[0..n]);
    return if (isVersion(name)) try arena.dupe(u8, name) else null;
}

/// After `current` changed to another version: when that version has no `hooks relay`, the hooks in
/// ~/.claude/settings.json go back to the HTTP form it writes and reads. Only ~/.claude/settings.json: a file
/// `hooks install --settings` named is not known here. Nothing here may fail what called it; what goes wrong is logged.
pub fn fitHooksToCurrent(arena: Allocator, io: Io, versions: Versions, logger: Logger) void {
    var why: Why = .{};
    const port = config.hookPort(arena, &why) catch {
        return logger.print(arena, "could not fit the hooks to the version switched to: {s}", .{why.text});
    };
    var secret = util.getenv(secret_env);
    if (secret) |s| if (s.len == 0) {
        secret = null;
    };
    // As doctor reads it.
    const claude_dir = util.getenv("GASHO_CLAUDE_DIR");
    const file = (if (claude_dir) |d|
        (if (d.len == 0) arena.dupe(u8, "settings.json") else std.fmt.allocPrint(arena, "{s}/settings.json", .{d}))
    else
        std.fmt.allocPrint(arena, "{s}/.claude/settings.json", .{util.homeDir()})) catch return;
    fitHooks(arena, io, versions, file, port, secret, logger);
}

/// fitHooksToCurrent with the settings file, the hook server's port and the secret given.
pub fn fitHooks(arena: Allocator, io: Io, versions: Versions, file: []const u8, port: u16, secret: ?[]const u8, logger: Logger) void {
    const version = (currentVersion(arena, io, versions.current) catch return) orelse return;
    const dir = std.fmt.allocPrint(arena, "{s}/{s}", .{ versions.versions, version }) catch return;
    if (versionRelays(arena, io, dir) catch return) return;
    var why: Why = .{};
    const backup = hooksBackToHttp(arena, io, file, port, secret, &why) catch |e| {
        const text = if (e == error.Failed) why.text else "out of memory";
        return logger.print(arena, "could not fit the hooks to {s}: {s}", .{ version, text });
    };
    if (backup) |b| logger.print(
        arena,
        "{s} has no `hooks relay`: the hooks in {s} are HTTP ones again (backup: {s})",
        .{ version, file, b },
    );
}

// ---- `hooks relay` and the client -----------------------------------------------------------------------------------

/// `hooks relay <url>`, the hooks' command: passes a hook (its JSON, read from stdin) to the hook server on `socket`
/// (relaySocket) with `secret`, and returns the body of the answer, for Claude Code to read on stdout. Null when the
/// server is away or refuses it. No time limit: Claude Code ends the command at the hook's timeout.
pub fn relay(arena: Allocator, io: Io, socket: []const u8, input: []const u8, secret: ?[]const u8) ?[]const u8 {
    var why: Why = .{};
    const a = request(arena, io, socket, "POST /hooks", input, secret, null, &why) catch return null;
    return if (a.status == 200) a.body else null;
}

pub const Answer = struct { status: u16, body: []const u8 };

pub const RequestError = error{ Failed, OutOfMemory, Canceled };

fn hasControl(s: []const u8) bool {
    for (s, 0..) |b, i| {
        if (b < 0x20 or b == 0x7f) return true;
        // U+0080..U+009F
        if (b == 0xc2 and i + 1 < s.len and s[i + 1] >= 0x80 and s[i + 1] <= 0x9f) return true;
    }
    return false;
}

fn writeAll(io: Io, stream: Io.net.Stream, head: []const u8, body: []const u8) !void {
    var buf: [1024]u8 = undefined;
    var w = stream.writer(io, &buf);
    w.interface.writeAll(head) catch return w.err.?;
    w.interface.writeAll(body) catch return w.err.?;
    w.interface.flush() catch return w.err.?;
}

fn readSome(io: Io, stream: Io.net.Stream, buf: []u8) !usize {
    var data: [1][]u8 = .{buf};
    return stream.read(io, &data);
}

/// Sends the hook server on `socket` one request (`what`: its method and its path; `body`: JSON), and reads the answer:
/// its status and its body. `limit`: how long the writes and each read may take.
pub fn request(
    arena: Allocator,
    io: Io,
    socket: []const u8,
    what: []const u8,
    body: []const u8,
    secret: ?[]const u8,
    limit: ?Io.Duration,
    why: *Why,
) RequestError!Answer {
    if (secret) |s| if (hasControl(s)) return why.fail(arena, "the secret cannot be sent in a header", .{});
    const secret_line = if (secret) |s| try std.fmt.allocPrint(arena, "{s}: {s}\r\n", .{ secret_header, s }) else "";
    const head = try std.fmt.allocPrint(
        arena,
        "{s} HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\ncontent-length: {d}\r\n{s}connection: close\r\n\r\n",
        .{ what, body.len, secret_line },
    );
    const address = Io.net.UnixAddress.init(socket) catch return why.fail(arena, "path must be shorter than SUN_LEN", .{});
    const stream = address.connect(io) catch |e| return ioFailed(arena, e, why);
    defer stream.close(io);
    if (limit) |l| {
        task.withTimeout(io, l, writeAll, .{ io, stream, head, body }) catch |e| return ioFailed(arena, e, why);
    } else writeAll(io, stream, head, body) catch |e| return ioFailed(arena, e, why);
    var answer: std.ArrayList(u8) = .empty;
    while (answer.items.len < 2 * max_body) {
        try answer.ensureUnusedCapacity(arena, 4096);
        const free = answer.unusedCapacitySlice();
        const chunk = free[0..@min(free.len, 2 * max_body - answer.items.len)];
        const n = if (limit) |l|
            task.withTimeout(io, l, readSome, .{ io, stream, chunk }) catch |e| return ioFailed(arena, e, why)
        else
            readSome(io, stream, chunk) catch |e| return ioFailed(arena, e, why);
        if (n == 0) break;
        answer.items.len += n;
    }
    const all = answer.items;
    const end = std.mem.find(u8, all, "\r\n\r\n") orelse return why.fail(arena, "no answer", .{});
    const answered = all[0..end];
    var words = std.mem.splitScalar(u8, answered, ' ');
    _ = words.next();
    const status = std.fmt.parseInt(u16, words.next() orelse "", 10) catch return why.fail(arena, "not an answer in HTTP", .{});
    var lines = std.mem.splitSequence(u8, answered, "\r\n");
    const length: ?usize = while (lines.next()) |line| {
        const colon = std.mem.findScalar(u8, line, ':') orelse continue;
        if (!std.ascii.eqlIgnoreCase(line[0..colon], "content-length")) continue;
        break std.fmt.parseInt(usize, js.trim(line[colon + 1 ..]), 10) catch continue;
    } else null;
    const rest = all[end + 4 ..];
    if (length) |n| if (n != rest.len) return why.fail(arena, "the answer was cut off", .{});
    return .{ .status = status, .body = rest };
}

fn ioFailed(arena: Allocator, e: anyerror, why: *Why) RequestError {
    if (e == error.Canceled) return error.Canceled;
    if (e == error.OutOfMemory) return error.OutOfMemory;
    // What Rust says of a read or a write that took too long.
    if (e == error.Timeout) return why.fail(arena, "Resource temporarily unavailable (os error {d})", .{@backingInt(std.c.E.AGAIN)});
    return why.fail(arena, "{s}", .{osError(arena, e) catch return error.OutOfMemory});
}

// ---- what a hook says -----------------------------------------------------------------------------------------------

/// Whether a prompt is one Claude Code submitted by itself: a background task or subagent ended, or another agent or
/// session sent a message (`^\s*<(task-notification|agent-message|cross-session-message)[\s>]`).
fn automaticPrompt(prompt: []const u8) bool {
    var i: usize = 0;
    while (charAt(prompt, i)) |c| : (i += c.len) if (!isSpace(c.c)) break;
    const rest = prompt[i..];
    for ([_][]const u8{ "<task-notification", "<agent-message", "<cross-session-message" }) |tag| {
        if (!std.mem.startsWith(u8, rest, tag)) continue;
        const c = charAt(rest, tag.len) orelse continue;
        if (c.c == '>' or isSpace(c.c)) return true;
    }
    return false;
}

fn isSpace(c: u21) bool {
    return js.isSpace(c) or c == 0x85;
}

fn charAt(s: []const u8, i: usize) ?struct { c: u21, len: usize } {
    if (i >= s.len) return null;
    const n = std.unicode.utf8ByteSequenceLength(s[i]) catch return .{ .c = 0xfffd, .len = 1 };
    if (i + n > s.len) return .{ .c = 0xfffd, .len = 1 };
    return .{ .c = std.unicode.utf8Decode(s[i..][0..n]) catch 0xfffd, .len = n };
}

/// Reduces a hook payload to what the dashboard needs (summarizeHook). Tool inputs and outputs are not forwarded in
/// full. The strings are in `arena` or point into `p`.
pub fn summarizeHook(arena: Allocator, p: Value, now: i64) Allocator.Error!?HookEvent {
    const event = util.nonEmpty(p, "hook_event_name") orelse return null;
    const session_id = util.nonEmpty(p, "session_id") orelse return null;
    var ev: HookEvent = .{
        .at = now,
        .cwd = util.nonEmpty(p, "cwd"),
        .event = event,
        .session_id = session_id,
        .tool_name = util.nonEmpty(p, "tool_name"),
    };
    const is = struct {
        fn any(e: []const u8, names: []const []const u8) bool {
            for (names) |n| if (std.mem.eql(u8, e, n)) return true;
            return false;
        }
    }.any;
    if (is(event, &.{"UserPromptSubmit"})) {
        const prompt = util.strOf(p.get("prompt")) orelse "";
        ev.summary = try util.clip(arena, prompt, 300);
        if (automaticPrompt(prompt)) ev.automatic = true;
    } else if (is(event, &.{ "PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionRequest" })) {
        ev.summary = try util.inputSummary(arena, p.get("tool_input"), 200);
    } else if (is(event, &.{"Notification"})) {
        ev.notification_type = util.strOf(p.get("notification_type"));
        ev.summary = try util.clip(arena, util.strOf(p.get("message")) orelse "", 300);
    } else if (is(event, &.{ "Stop", "SubagentStop" })) {
        ev.summary = try util.clip(arena, util.strOf(p.get("last_assistant_message")) orelse "", 300);
    } else if (is(event, &.{"StopFailure"})) {
        ev.summary = try util.clip(arena, util.strOf(p.get("error")) orelse util.strOf(p.get("message")) orelse "", 300);
    } else if (is(event, &.{"SessionEnd"})) {
        ev.summary = util.strOf(p.get("reason"));
    }
    return ev;
}

// ---- the hook server ------------------------------------------------------------------------------------------------

/// What the hook server passes on.
pub const Received = union(enum) {
    /// A hook (POST /hooks).
    hook: Value,
    /// What a session's status line relay sent (POST /statusline).
    status_line: Value,
    /// A message about to reach Claude in a session Gasho started (POST /prompt): answered with what is told with it.
    prompt: Value,
};

/// The answer a held hook waits for, sent once. It has two owners: who sends, and the connection that waits.
/// The replies given up while a hook is being handled: they are woken once that hook is answered, as the Rust daemon's
/// are (the task that sends on a oneshot goes on to write its own response first). Without this the thread that is woken
/// can write the held request's response before the response of the hook that settled it.
pub const Deferred = struct {
    replies: std.ArrayList(*Reply) = .empty,

    /// Set by a thread while it handles a hook.
    pub threadlocal var current: ?*Deferred = null;

    pub fn flush(d: *Deferred, io: Io, gpa: Allocator) void {
        for (d.replies.items) |r| r.wake(io);
        d.replies.clearAndFree(gpa);
    }
};

pub const Reply = struct {
    gpa: Allocator,
    refs: std.atomic.Value(u8) = .init(2),
    event: Io.Event = .unset,
    /// The JSON to answer with, in `gpa`.
    body: ?[]u8 = null,
    abandoned: std.atomic.Value(bool) = .init(false),

    pub fn create(gpa: Allocator) Allocator.Error!*Reply {
        const r = try gpa.create(Reply);
        r.* = .{ .gpa = gpa };
        return r;
    }

    /// Answers (null: with an empty body) and gives the Reply up: it is not to be used after. False when the connection
    /// had closed already. A sender with nothing to say calls it with null.
    pub fn send(r: *Reply, io: Io, body: ?Value) bool {
        if (body) |b| {
            var arena: std.heap.ArenaAllocator = .init(r.gpa);
            defer arena.deinit();
            if (js.stringify(arena.allocator(), b)) |text| {
                r.body = r.gpa.dupe(u8, text) catch null;
            } else |_| {}
        }
        const delivered = !r.abandoned.load(.acquire);
        if (Deferred.current) |d| {
            if (d.replies.append(r.gpa, r)) |_| return delivered else |_| {}
        }
        r.wake(io);
        return delivered;
    }

    fn wake(r: *Reply, io: Io) void {
        r.event.set(io);
        r.unref();
    }

    /// Whether the connection gave up waiting (for the sender, before it sends).
    pub fn isClosed(r: *const Reply) bool {
        return r.abandoned.load(.acquire);
    }

    fn abandon(r: *Reply) void {
        r.abandoned.store(true, .release);
        r.unref();
    }

    fn unref(r: *Reply) void {
        if (r.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = r.gpa;
        if (r.body) |b| gpa.free(b);
        gpa.destroy(r);
    }
};

/// A hook whose response waits.
pub const Hold = struct {
    reply: *Reply,
    /// Called exactly once when the wait is over: `gave_up` when the connection closed before the answer (Claude Code
    /// gave up on it). `reply` counts as closed by then.
    done: ?Done = null,

    pub const Done = struct {
        ctx: *anyopaque,
        call: *const fn (ctx: *anyopaque, io: Io, gave_up: bool) void,
    };

    /// One answered at once.
    pub fn answered(gpa: Allocator, io: Io, body: Value) Allocator.Error!Hold {
        const reply = try Reply.create(gpa);
        _ = reply.send(io, body);
        return .{ .reply = reply };
    }
};

/// What the hook server calls with each request: a hook it holds returns how.
pub const OnReceived = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, io: Io, arena: Allocator, received: Received) ?Hold,
};

/// Where a request came in.
const Via = enum {
    socket,
    /// 127.0.0.1: the sessions started by a version before the socket.
    port,
};

pub const Server = struct {
    gpa: Allocator,
    io: Io,
    via: Via,
    listener: Io.net.Server,
    secret: ?[]const u8,
    on: OnReceived,
    /// When a rejected request was last logged (at most once a minute).
    rejected: ?Io.Timestamp = null,
    rejected_lock: Io.Mutex = .init,
    accepting: Io.Group = .init,
    connections: Io.Group = .init,
    /// The port listened on (0 for the socket).
    port: u16 = 0,

    fn create(gpa: Allocator, io: Io, via: Via, listener: Io.net.Server, secret: ?[]const u8, on: OnReceived) !*Server {
        const s = try gpa.create(Server);
        errdefer gpa.destroy(s);
        const own = if (secret) |x| try gpa.dupe(u8, x) else null;
        errdefer if (own) |x| gpa.free(x);
        s.* = .{ .gpa = gpa, .io = io, .via = via, .listener = listener, .secret = own, .on = on };
        try s.accepting.concurrent(io, acceptLoop, .{s});
        return s;
    }

    /// Stops listening, ends the connections and frees the server. The socket's file stays.
    pub fn stop(s: *Server) void {
        const io = s.io;
        s.accepting.cancel(io);
        s.connections.cancel(io);
        s.listener.deinit(io);
        const gpa = s.gpa;
        if (s.secret) |x| gpa.free(x);
        gpa.destroy(s);
    }

    fn acceptLoop(s: *Server) Io.Cancelable!void {
        const io = s.io;
        while (true) {
            const stream = s.listener.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => {
                    // Such as too many open files: not to spin on it.
                    try io.sleep(.fromMilliseconds(100), .awake);
                    continue;
                },
            };
            s.connections.concurrent(io, serve, .{ s, stream }) catch stream.close(io);
        }
    }

    fn serve(s: *Server, stream: Io.net.Stream) Io.Cancelable!void {
        const io = s.io;
        defer stream.close(io);
        const read_buffer = s.gpa.alloc(u8, 64 * 1024) catch return;
        defer s.gpa.free(read_buffer);
        var write_buffer: [4096]u8 = undefined;
        var reader = stream.reader(io, read_buffer);
        var writer = stream.writer(io, &write_buffer);
        var http: std.http.Server = .init(&reader.interface, &writer.interface);
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        while (true) {
            _ = arena.reset(.retain_capacity);
            var req = http.receiveHead() catch return;
            const keep = s.handle(arena.allocator(), &req) catch return;
            if (!keep) return;
        }
    }

    fn reject(s: *Server, arena: Allocator, req: *std.http.Server.Request, status: std.http.Status, comptime fmt: []const u8, args: anytype) !bool {
        {
            s.rejected_lock.lockUncancelable(s.io);
            defer s.rejected_lock.unlock(s.io);
            const now = Io.Clock.awake.now(s.io);
            if (s.rejected == null or s.rejected.?.durationTo(now).nanoseconds > 60 * std.time.ns_per_s) {
                s.rejected = now;
                log.log("rejected a hook " ++ fmt, args);
            }
        }
        return drainAndAnswer(arena, s.io, req, status);
    }

    /// Answers one request: whether the connection stays. An error closes it unanswered.
    fn handle(s: *Server, arena: Allocator, req: *std.http.Server.Request) !bool {
        const io = s.io;
        var target = req.head.target;
        if (std.mem.startsWith(u8, target, "http://")) {
            const slash = std.mem.findScalarPos(u8, target, "http://".len, '/');
            target = if (slash) |i| target[i..] else "/";
        }
        const Kind = enum { hooks, statusline, prompt };
        const kind: Kind = if (std.mem.eql(u8, target, "/hooks"))
            .hooks
        else if (std.mem.eql(u8, target, "/statusline"))
            .statusline
        else if (std.mem.eql(u8, target, "/prompt"))
            .prompt
        else
            return drainAndAnswer(arena, io, req, .not_found);
        if (req.head.method != .POST) return drainAndAnswer(arena, io, req, .not_found);

        // Copied: reading the body overwrites the head.
        var origin: ?[]const u8 = null;
        var ty: ?[]const u8 = null;
        var secret: ?[]const u8 = null;
        var headers = req.iterateHeaders();
        while (headers.next()) |h| {
            const slot = if (std.ascii.eqlIgnoreCase(h.name, "origin"))
                &origin
            else if (std.ascii.eqlIgnoreCase(h.name, "content-type"))
                &ty
            else if (std.ascii.eqlIgnoreCase(h.name, secret_header))
                &secret
            else
                continue;
            if (slot.* == null) slot.* = try arena.dupe(u8, h.value);
        }

        // A web page open in a browser on this machine can post here too. The browser sends Origin with it, and sends
        // it without asking first (CORS) only as text/plain or a form. Claude Code's hooks and the relay send JSON, no
        // Origin.
        if (origin) |o| {
            return s.reject(arena, req, .forbidden, "with an Origin header ({s}), sent by a web page", .{
                try util.clip(arena, try util.utf8Lossy(arena, o), 100),
            });
        }
        const content_type = try util.utf8Lossy(arena, ty orelse "");
        var parts = std.mem.splitScalar(u8, content_type, ';');
        if (!std.ascii.eqlIgnoreCase(js.trim(parts.first()), "application/json")) {
            return s.reject(arena, req, .unsupported_media_type, "that is not application/json ({s})", .{
                try util.clip(arena, content_type, 100),
            });
        }
        if (s.secret) |want| {
            if (secret == null or !std.mem.eql(u8, secret.?, want)) {
                return s.reject(arena, req, .unauthorized, "without a valid " ++ secret_header ++ " header (the hooks send the " ++
                    secret_env ++ " of daemon.env; run \"hooks install\" again if they are HTTP hooks)", .{});
            }
        }
        const keep = req.head.keep_alive;
        // Too large or cut off: the error closes the connection without an answer.
        const body = try readBody(arena, req);
        var diag: json.Diagnostic = .{};
        const payload: ?Value = if (json.parseWith(arena, body, &diag)) |v| switch (v) {
            .object, .array => v,
            else => null,
        } else |e| payload: {
            if (e == error.OutOfMemory) return error.OutOfMemory;
            log.log("ignored a hook body that is not JSON {f}", .{diag});
            break :payload null;
        };
        const older = kind == .statusline or (kind == .hooks and payload != null and isQuestion(payload.?));
        if (s.via == .port and !older) {
            return s.reject(arena, req, .forbidden, "on 127.0.0.1, where only the questions and the status line of the sessions " ++
                "an older gasho-daemon started are taken (run \"hooks install\" again if the hooks are HTTP ones)", .{});
        }
        var deferred: Deferred = .{};
        // Also when the answer cannot be written.
        defer deferred.flush(io, s.gpa);
        const hold: ?Hold = hold: {
            const p = payload orelse break :hold null;
            Deferred.current = &deferred;
            defer Deferred.current = null;
            break :hold s.on.call(s.on.ctx, io, arena, switch (kind) {
                .hooks => .{ .hook = p },
                .statusline => .{ .status_line = p },
                .prompt => .{ .prompt = p },
            });
        };
        // A hook that is held itself has no answer of its own to go first (and may wait for one of these).
        if (hold != null) deferred.flush(io, s.gpa);
        const h = hold orelse {
            try writeAnswer(req.server.out, io, .ok, true, "", !keep);
            return keep;
        };
        const replied = wait(io, h.reply, req.server.reader.in);
        const said: ?[]const u8 = if (replied) if (h.reply.body) |b| try arena.dupe(u8, b) else null else null;
        // The reply is given up before `done`, so that it can tell whether another hook still waits for the same request.
        h.reply.abandon();
        if (h.done) |d| d.call(d.ctx, io, !replied);
        if (!replied) return false;
        try writeAnswer(req.server.out, io, .ok, true, said orelse "", !keep);
        return keep;
    }
};

/// Claude's question, which the sessions gasho-daemon starts send by themselves.
fn isQuestion(p: Value) bool {
    const event = Value.asString(p.get("hook_event_name")) orelse return false;
    const tool = Value.asString(p.get("tool_name")) orelse return false;
    return std.mem.eql(u8, event, "PermissionRequest") and std.mem.eql(u8, tool, "AskUserQuestion");
}

fn readBody(arena: Allocator, req: *std.http.Server.Request) ![]const u8 {
    var buffer: [4096]u8 = undefined;
    const r = try req.readerExpectContinue(&buffer);
    const body = try r.allocRemaining(arena, .limited(max_body));
    if (req.server.reader.state != .ready) return error.EndOfStream;
    return body;
}

/// An answer without a body, once the request's one is read: closing with unread bytes would reset the connection
/// before the client reads the answer.
fn drainAndAnswer(arena: Allocator, io: Io, req: *std.http.Server.Request, status: std.http.Status) !bool {
    var keep = req.head.keep_alive;
    if (req.server.reader.state == .received_head) {
        _ = readBody(arena, req) catch {
            keep = false;
        };
    }
    try writeAnswer(req.server.out, io, status, false, "", !keep);
    return keep;
}

/// The answer as hyper writes it.
fn writeAnswer(out: *Io.Writer, io: Io, status: std.http.Status, is_json: bool, body: []const u8, close: bool) Io.Writer.Error!void {
    try out.print("HTTP/1.1 {d} {s}\r\n", .{ @backingInt(status), status.phrase() orelse "" });
    if (is_json) try out.writeAll("content-type: application/json\r\n");
    try out.print("content-length: {d}\r\n", .{body.len});
    if (close) try out.writeAll("connection: close\r\n");
    var date: [40]u8 = undefined;
    try out.print("date: {s}\r\n\r\n", .{httpDate(&date, Io.Clock.real.now(io).toSeconds())});
    try out.writeAll(body);
    try out.flush();
}

/// IMF-fixdate: Thu, 01 Jan 1970 00:00:00 GMT.
fn httpDate(buf: []u8, secs: i64) []const u8 {
    var iso: [32]u8 = undefined;
    const t = util.isoTime(&iso, secs * 1000);
    const days = [_][]const u8{ "Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed" };
    const months = [_][]const u8{ "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec" };
    const month = std.fmt.parseInt(usize, t[5..7], 10) catch 1;
    return std.fmt.bufPrint(buf, "{s}, {s} {s} {s} {s} GMT", .{
        days[@intCast(@mod(@divFloor(secs, 86_400), 7))], t[8..10], months[month - 1], t[0..4], t[11..19],
    }) catch "";
}

fn peekOne(r: *Io.Reader) Io.Reader.Error!void {
    _ = try r.peek(1);
}

/// Waits for the reply of a held hook, watching the connection: false when it closed first (or the server stops).
fn wait(io: Io, reply: *Reply, in: *Io.Reader) bool {
    const U = union(enum) { replied: Io.Cancelable!void, input: Io.Reader.Error!void };
    var buffer: [2]U = undefined;
    var select: Io.Select(U) = .init(io, &buffer);
    defer select.cancelDiscard();
    select.concurrent(.replied, Io.Event.wait, .{ &reply.event, io }) catch {
        reply.event.wait(io) catch return false;
        return true;
    };
    select.concurrent(.input, peekOne, .{in}) catch {};
    while (true) {
        switch (select.await() catch return false) {
            .replied => |r| {
                r catch return false;
                return true;
            },
            // What a client sends before its answer is left in the buffer.
            .input => |r| r catch return false,
        }
    }
}

/// Why there is no hook socket.
pub const SocketError = error{
    /// Another gasho-daemon with the same state folder answers on it.
    Taken,
    /// `why` says.
    Failed,
    OutOfMemory,
};

/// Listens on `socket`, which only its owner can use: passes every hook to `on`, and answers it with an empty 200, or
/// when `on` says for a hook it holds; the relay posts to /statusline with the same secret. A socket left there by a
/// gasho-daemon that ended is replaced.
pub fn startHookSocket(
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    socket: []const u8,
    secret: ?[]const u8,
    on: OnReceived,
    why: *Why,
) SocketError!*Server {
    if (socket.len > max_socket_path) {
        return why.fail(arena, "its path is too long ({d} bytes, {d} at most)", .{ socket.len, max_socket_path });
    }
    try ownFolder(arena, io, std.fs.path.dirname(socket) orelse "/", why);
    const address = Io.net.UnixAddress.init(socket) catch unreachable;
    if (address.connect(io)) |stream| {
        stream.close(io);
        return error.Taken;
    } else |_| {}
    fs.removeQuietly(io, socket);
    var listener = address.listen(io, .{}) catch |e| return why.fail(arena, "{s}", .{try osError(arena, e)});
    errdefer {
        listener.deinit(io);
        fs.removeQuietly(io, socket);
    }
    fs.setMode(io, socket, 0o600) catch |e| return why.fail(arena, "{s}", .{try osError(arena, e)});
    log.log("hooks: listening on {s}", .{socket});
    return Server.create(gpa, io, .socket, listener, secret, on) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{t}", .{e}),
    };
}

fn ownerOf(arena: Allocator, path: []const u8) !struct { uid: u32, mode: u32 } {
    const z = try arena.dupeSentinel(u8, path, 0);
    if (builtin.os.tag == .linux) {
        const linux = std.os.linux;
        var st: linux.Statx = undefined;
        const rc = linux.statx(linux.AT.FDCWD, z, 0, .{ .UID = true, .MODE = true }, &st);
        return switch (linux.errno(rc)) {
            .SUCCESS => .{ .uid = st.uid, .mode = st.mode },
            .NOENT => error.FileNotFound,
            .ACCES => error.AccessDenied,
            .NOTDIR => error.NotDir,
            else => error.Unexpected,
        };
    } else {
        var st: std.c.Stat = undefined;
        const rc = std.c.fstatat(std.c.AT.FDCWD, z, &st, 0);
        return switch (std.c.errno(rc)) {
            .SUCCESS => .{ .uid = st.uid, .mode = st.mode },
            .NOENT => error.FileNotFound,
            .ACCES => error.AccessDenied,
            .NOTDIR => error.NotDir,
            else => error.Unexpected,
        };
    }
}

/// Makes sure that only this user can enter `dir`: narrows its mode, and refuses another user's.
fn ownFolder(arena: Allocator, io: Io, dir: []const u8, why: *Why) FileError!void {
    const m = ownerOf(arena, dir) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{s}: {s}", .{ dir, try osError(arena, e) }),
    };
    if (m.uid != std.c.getuid()) return why.fail(arena, "{s} belongs to another user", .{dir});
    const mode = m.mode & 0o777;
    if (mode & 0o077 != 0) {
        fs.setMode(io, dir, 0o700) catch |e| return why.fail(arena, "{s}: {s}", .{ dir, try osError(arena, e) });
        log.log("{s} was {o}; it is 700 now", .{ dir, mode });
    }
}

/// A TCP listener on 127.0.0.1 with SO_REUSEADDR alone, as tokio binds (std's reuse_address also sets SO_REUSEPORT,
/// with which a second gasho-daemon would get the same port).
fn listenLoopback(port: u16) !Io.net.Server {
    const c = std.c;
    const fd = c.socket(c.AF.INET, c.SOCK.STREAM, 0);
    if (fd < 0) return error.SystemResources;
    errdefer _ = c.close(fd);
    _ = c.fcntl(fd, c.F.SETFD, @as(c_int, c.FD_CLOEXEC));
    const one: c_int = 1;
    _ = c.setsockopt(fd, c.SOL.SOCKET, c.SO.REUSEADDR, &one, @sizeOf(c_int));
    var address: c.sockaddr.in = .{ .port = std.mem.nativeToBig(u16, port), .addr = std.mem.nativeToBig(u32, 0x7f00_0001) };
    var len: c.socklen_t = @sizeOf(c.sockaddr.in);
    if (c.bind(fd, @ptrCast(&address), len) != 0) return switch (c.errno(-1)) {
        .ADDRINUSE => error.AddressInUse,
        .ACCES => error.AccessDenied,
        else => error.Unexpected,
    };
    if (c.listen(fd, 128) != 0) return error.Unexpected;
    if (c.getsockname(fd, @ptrCast(&address), &len) != 0) return error.Unexpected;
    return .{
        .socket = .{ .handle = fd, .address = .{ .ip4 = .loopback(std.mem.bigToNative(u16, address.port)) } },
        .options = if (Io.net.Server.AcceptOptions != void) .{ .mode = .stream, .protocol = .tcp },
    };
}

/// Listens on 127.0.0.1:`port` for the sessions started by a version before the socket: takes Claude's questions and
/// the status line, as startHookSocket does, and refuses the other hooks. Port 0: any (Server.port says which).
pub fn startHookPort(arena: Allocator, gpa: Allocator, io: Io, port: u16, secret: ?[]const u8, on: OnReceived, why: *Why) FileError!*Server {
    var listener = listenLoopback(port) catch |e| return why.fail(arena, "{s}", .{try osError(arena, e)});
    errdefer listener.deinit(io);
    const bound = listener.socket.address.getPort();
    log.log("hooks: listening on 127.0.0.1:{d} for the sessions an older gasho-daemon started", .{bound});
    const s = Server.create(gpa, io, .port, listener, secret, on) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{t}", .{e}),
    };
    s.port = bound;
    return s;
}

test {
    _ = @import("hooks_test.zig");
}
