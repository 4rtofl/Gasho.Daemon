// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The daemon's local control socket (control.rs): a Unix socket in its state folder (0600, so only the user who runs
//! it), through which `gasho-daemon session …` and `gasho-daemon worktree …` start sessions, type into them, list and
//! remove them, remove worktrees, `gasho-daemon account` adds and removes API connections, and `gasho-daemon update`
//! updates it, without the Gasho server. One line of JSON per request, one line of JSON back, then the connection
//! closes. What it does is what the same commands from the Gasho server do: nothing of its own. Naming a worktree is
//! the exception: the Gasho server keeps the names, and the daemon asks it.
//!
//!     // Server: `handle` answers in the arena it is given; each connection is a task of its own.
//!     const server = try control.startControlServer(gpa, io, arena, file, .{ .context = d, .handle = f }, &why);
//!     defer server.stop();
//!     // Client:
//!     const answer = try control.controlRequest(arena, io, file, req, control.request_wait, &why);
//!     // CLI: `cli` is a SessionCliIo (request, files, stdin, output, sleep), so tests fake the daemon.
//!     try control.sessionCommand(arena, io, args, &cli, &why);

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const task = @import("../base/task.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");

/// A failure whose message is in `why` (Failed), no memory, or a canceled task.
pub const Error = error{ Failed, OutOfMemory, Canceled };

pub const control_socket = "control.sock";

/// Unix sockets take a path of about 100 bytes at most (104 on macOS).
const max_socket_path = 100;
/// At most this much of a request is read (an input is at most MAX_INPUT characters).
const max_request = 1024 * 1024;
/// How long a request may take by default.
pub const request_wait: Io.Duration = .fromSeconds(120);
/// How long a worktree.remove may take: its sessions end (some seconds each) and git removes the folder (up to 90 s).
const worktree_remove_wait: Io.Duration = .fromSeconds(180);

/// The ops of the calls of a screen tool (senju/tools.rs and orchestration.rs, CALL_OP).
pub const screen_call_op = "screen.call";
pub const orchestration_call_op = "orchestration.call";

pub fn controlSocketOf(arena: Allocator, state_dir: []const u8) Allocator.Error![]u8 {
    return std.fs.path.join(arena, &.{ state_dir, control_socket });
}

/// daemon/screen.rs `parse_call`: checks a request of `screen_call_op` or `orchestration_call_op`, given with its
/// fields. Ported elsewhere and passed in here.
pub const ParseScreenCall = *const fn (arena: Allocator, op: []const u8, fields: json.Object, why: *Why) error{ Failed, OutOfMemory }!Value;

/// What answers the requests of the control socket.
pub const Handler = struct {
    context: *anyopaque,
    /// The answer to a request that parseRequest has checked, in `arena` (which holds the request too).
    handle: *const fn (context: *anyopaque, arena: Allocator, req: Value) error{ OutOfMemory, Canceled }!Value,
    parse_screen: ?ParseScreenCall = null,
};

/// `{ ok: false, error }`.
pub fn failure(arena: Allocator, message: []const u8) Allocator.Error!Value {
    return json.from(arena, .{ .ok = false, .@"error" = message });
}

/// A listening control socket. `stop` ends it (the file stays, as when the daemon ends).
pub const Server = struct {
    gpa: Allocator,
    io: Io,
    listener: Io.net.Server,
    handler: Handler,
    accepting: Io.Group = .init,
    connections: Io.Group = .init,

    pub fn stop(s: *Server) void {
        s.accepting.cancel(s.io);
        s.connections.cancel(s.io);
        s.listener.deinit(s.io);
        s.gpa.destroy(s);
    }

    fn acceptLoop(s: *Server) Io.Cancelable!void {
        while (true) {
            const stream = s.listener.accept(s.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            s.connections.concurrent(s.io, serve, .{ s, stream }) catch stream.close(s.io);
        }
    }

    fn serve(s: *Server, stream: Io.net.Stream) Io.Cancelable!void {
        const io = s.io;
        defer stream.close(io);
        var arena_state: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena_state.deinit();
        const arena = arena_state.allocator();

        var buffer: [4096]u8 = undefined;
        var reader = stream.reader(io, &buffer);
        var line: Io.Writer.Allocating = .init(arena);
        var too_long = false;
        if (reader.interface.streamDelimiterLimit(&line.writer, '\n', .limited(max_request + 1))) |n| {
            if (reader.interface.peekByte()) |_| {
                // With its newline.
                too_long = n + 1 > max_request;
            } else |e| switch (e) {
                error.EndOfStream => {
                    // Closed before a whole line.
                    if (n <= max_request) return;
                    too_long = true;
                },
                error.ReadFailed => return canceledOr(reader.err),
            }
        } else |e| switch (e) {
            error.StreamTooLong => too_long = true,
            error.ReadFailed => return canceledOr(reader.err),
            error.WriteFailed => return,
        }

        const reply = (if (too_long)
            failure(arena, "the request is too long")
        else
            s.answer(arena, line.written())) catch |e| switch (e) {
            error.OutOfMemory => return,
            error.Canceled => return error.Canceled,
        };
        var out_buffer: [4096]u8 = undefined;
        var writer = stream.writer(io, &out_buffer);
        json.write(&writer.interface, reply) catch return canceledOr(writer.err);
        writer.interface.writeByte('\n') catch return canceledOr(writer.err);
        writer.interface.flush() catch return canceledOr(writer.err);
        stream.shutdown(io, .send) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }

    fn answer(s: *Server, arena: Allocator, line: []const u8) error{ OutOfMemory, Canceled }!Value {
        var diag: json.Diagnostic = .{};
        const parsed = json.parseWith(arena, line, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return failure(arena, try std.fmt.allocPrint(arena, "{f}", .{diag})),
        };
        var why: Why = .{};
        const req = parseRequest(arena, parsed, s.handler.parse_screen, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return failure(arena, why.text),
        };
        return s.handler.handle(s.handler.context, arena, req);
    }
};

fn canceledOr(err: anytype) Io.Cancelable!void {
    if (err) |e| if (@as(anyerror, e) == error.Canceled) return error.Canceled;
}

/// Listens on `file` and answers each request with `handler`. A socket left there by a daemon that ended is replaced;
/// one that still answers belongs to another gasho-daemon with the same state folder, and is left alone (then this
/// one has no control socket). The message of a failure is in `arena`.
pub fn startControlServer(gpa: Allocator, io: Io, arena: Allocator, file: []const u8, handler: Handler, why: *Why) Error!*Server {
    if (file.len > max_socket_path) return why.fail(arena, "the path of the control socket is too long: {s}", .{file});
    const address = Io.net.UnixAddress.init(file) catch unreachable;
    if (address.connect(io)) |stream| {
        stream.close(io);
        return why.fail(arena, "another gasho-daemon answers on {s}", .{file});
    } else |e| if (e == error.Canceled) return error.Canceled;
    Io.Dir.cwd().deleteFile(io, file) catch |e| if (e == error.Canceled) return error.Canceled;

    const server = try gpa.create(Server);
    errdefer gpa.destroy(server);
    var listener = address.listen(io, .{ .kernel_backlog = 1024 }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.AddressInUse => return why.fail(arena, "Address already in use (os error {d})", .{@backingInt(std.c.E.ADDRINUSE)}),
        else => return why.fail(arena, "{s}", .{try osError(arena, e)}),
    };
    errdefer listener.deinit(io);
    fs.setMode(io, file, 0o600) catch |e| {
        if (e == error.Canceled) return error.Canceled;
        return why.fail(arena, "{s}", .{try osError(arena, e)});
    };
    server.* = .{ .gpa = gpa, .io = io, .listener = listener, .handler = handler };
    server.accepting.concurrent(io, Server.acceptLoop, .{server}) catch |e| return why.fail(arena, "{t}", .{e});
    return server;
}

/// What session.launch takes that a daemon before it would leave out, starting the session without it. daemon.status
/// names them, and `session launch` asks for it before it sends one.
pub const launch_options = [_][]const u8{
    "effort",
    "antigravity",
    "account",
    "qwen",
    "model",
    "noScreen",
    "tables",
    "g2rusl",
    // `model` for Codex, Antigravity and Qwen Code too ("model" alone: Claude Code only).
    "agentModel",
};

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn isOneOf(a: []const u8, list: []const []const u8) bool {
    for (list) |b| if (eq(a, b)) return true;
    return false;
}

/// The agent an option names.
fn agentOf(arena: Allocator, value: ?[]const u8, why: *Why) error{ Failed, OutOfMemory }!?[]const u8 {
    const v = value orelse return null;
    if (isOneOf(v, &.{ "claude", "codex", "antigravity", "qwen" })) return v;
    return why.fail(arena, "unknown agent: {s} (claude, codex, antigravity or qwen)", .{v});
}

fn isEffortLevel(s: []const u8) bool {
    const level = std.meta.stringToEnum(protocol.EffortLevel, s) orelse return false;
    return level != .unrecognized;
}

/// An effort level for `agent`: Claude Code's (Antigravity takes the same, Qwen Code also "none") are known here;
/// Codex's depend on its model, which it checks against.
fn effortFor(arena: Allocator, agent: ?[]const u8, effort: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
    if (effort.len == 0) return why.fail(arena, "effort must not be empty", .{});
    const a = agent orelse "";
    if (eq(a, "qwen")) {
        if (!eq(effort, "none") and !isEffortLevel(effort)) {
            return why.fail(arena, "unknown effort level for Qwen Code: {s} (none, low, medium, high, xhigh or max)", .{effort});
        }
        return;
    }
    if (!eq(a, "codex") and !isEffortLevel(effort)) {
        const name: []const u8 = if (eq(a, "antigravity")) "Antigravity" else "Claude Code";
        return why.fail(arena, "unknown effort level for {s}: {s} (low, medium, high, xhigh or max)", .{ name, effort });
    }
}

/// An object being built, in the order of its keys.
const Out = struct {
    arena: Allocator,
    value: Value = json.empty_object,

    fn put(o: *Out, key: []const u8, x: anytype) Allocator.Error!void {
        try json.put(o.arena, &o.value, key, try json.from(o.arena, x));
    }
};

/// The fields of a request from another process.
const Fields = struct {
    arena: Allocator,
    r: json.Object,
    why: *Why,

    const Failure = error{ Failed, OutOfMemory };

    fn optional(f: Fields, k: []const u8) Failure!?[]const u8 {
        const v = f.r.get(k) orelse return null;
        if (v == .string) return v.string;
        return f.why.fail(f.arena, "{s} must be a string", .{k});
    }

    fn string(f: Fields, k: []const u8) Failure![]const u8 {
        if (f.r.get(k)) |v| if (v == .string) return v.string;
        return f.why.fail(f.arena, "{s} must be a string", .{k});
    }

    fn flag(f: Fields, k: []const u8) bool {
        return Value.asBool(f.r.get(k)) orelse false;
    }

    /// A field that is a whole number of zero or more, when given.
    fn count(f: Fields, k: []const u8) Failure!?Value {
        const v = f.r.get(k) orelse return null;
        if (Value.asU64(v) != null) return v;
        return f.why.fail(f.arena, "{s} must be a whole number", .{k});
    }
};

/// Checks a request's fields (it comes from another process), and keeps only those of its op. A call of a screen tool
/// goes to `parse_screen`.
pub fn parseRequest(arena: Allocator, v: Value, parse_screen: ?ParseScreenCall, why: *Why) error{ Failed, OutOfMemory }!Value {
    const f: Fields = .{ .arena = arena, .r = if (v == .object) v.object else .empty, .why = why };
    const op = Value.asString(f.r.get("op")) orelse "";
    var out: Out = .{ .arena = arena };

    // A call of a screen tool (`gasho-daemon mcp`): it only calls; no op here makes a grant or sets a policy.
    if (eq(op, screen_call_op) or eq(op, orchestration_call_op)) {
        // The daemon's control server is always given it (Daemon.startControl).
        const parse = parse_screen orelse @panic("the control server has no parser of screen calls");
        return parse(arena, op, f.r, why);
    }

    if (eq(op, "session.launch")) {
        const cwd = try f.string("cwd");
        const name = try f.optional("name");
        const agent = try f.optional("agent");
        _ = try agentOf(arena, agent, why);
        const effort = try f.optional("effort");
        if (effort) |e| try effortFor(arena, agent, e, why);
        const model = try f.optional("model");
        // Claude Code checks its model itself; the launch checks one of the others against what the agent offers.
        if (model) |m| if (m.len == 0) return why.fail(arena, "model must not be empty", .{});
        const launched_by = try f.optional("launchedBy");
        const account = try f.optional("account");
        if (account) |a| if (a.len == 0) return why.fail(arena, "account must not be empty", .{});
        try out.put("op", op);
        try out.put("cwd", cwd);
        if (name) |n| try out.put("name", n);
        if (f.flag("trust")) try out.put("trust", true);
        if (agent) |a| try out.put("agent", a);
        if (effort) |e| try out.put("effort", e);
        if (model) |m| try out.put("model", m);
        if (f.flag("chrome")) try out.put("chrome", true);
        if (f.flag("noScreen")) try out.put("noScreen", true);
        if (f.flag("tables")) try out.put("tables", true);
        if (f.flag("g2rusl")) try out.put("g2rusl", true);
        if (launched_by) |l| if (l.len > 0) try out.put("launchedBy", l);
        if (account) |a| try out.put("account", a);
    } else if (eq(op, "session.fork")) {
        const session_id = try f.string("sessionId");
        const name = try f.optional("name");
        try out.put("op", op);
        try out.put("sessionId", session_id);
        if (name) |n| try out.put("name", n);
        if (f.flag("chrome")) try out.put("chrome", true);
    } else if (eq(op, "session.input")) {
        const session_id = try f.string("sessionId");
        const text = try f.string("text");
        try out.put("op", op);
        try out.put("sessionId", session_id);
        try out.put("text", text);
    } else if (eq(op, "session.rename")) {
        const session_id = try f.string("sessionId");
        const name = try f.string("name");
        try out.put("op", op);
        try out.put("sessionId", session_id);
        try out.put("name", name);
    } else if (eq(op, "session.wait")) {
        const session_id = try f.string("sessionId");
        const waits_for = try f.string("for");
        const then = try f.string("then");
        try out.put("op", op);
        try out.put("sessionId", session_id);
        try out.put("for", waits_for);
        try out.put("then", then);
    } else if (eq(op, "session.answer")) {
        const session_id = try f.string("sessionId");
        const id = try f.optional("id");
        const answers = f.r.get("answers");
        if (answers) |a| {
            const all_strings = a == .array and a.array.items.len > 0 and for (a.array.items) |x| {
                if (x != .string) break false;
            } else true;
            if (!all_strings) return why.fail(arena, "answers must be a list of strings, one for each question", .{});
        }
        try out.put("op", op);
        try out.put("sessionId", session_id);
        if (id) |i| try out.put("id", i);
        if (answers) |a| try out.put("answers", a);
    } else if (eq(op, "session.list")) {
        try out.put("op", op);
        // After a refresh that has what the caller has just changed; an older daemon drops it and always waits.
        if (f.flag("fresh")) try out.put("fresh", true);
    } else if (eq(op, "session.remove")) {
        const session_id = try f.string("sessionId");
        try out.put("op", op);
        try out.put("sessionId", session_id);
    } else if (eq(op, "schedule.create")) {
        const session_id = try f.string("sessionId");
        const text = try f.string("text");
        const send_at = Value.asInt(f.r.get("sendAt")) orelse
            return why.fail(arena, "sendAt must be a whole number (ms since the epoch)", .{});
        try out.put("op", op);
        try out.put("sessionId", session_id);
        try out.put("text", text);
        try out.put("sendAt", send_at);
    } else if (isOneOf(op, &.{ "schedule.list", "daemon.status", "account.list", "automation.list" })) {
        try out.put("op", op);
    } else if (isOneOf(op, &.{ "schedule.cancel", "account.remove", "automation.remove" })) {
        const id = try f.string("id");
        try out.put("op", op);
        try out.put("id", id);
    } else if (eq(op, "worktree.remove")) {
        const path = try f.string("path");
        try out.put("op", op);
        try out.put("path", path);
        if (f.flag("force")) try out.put("force", true);
    } else if (eq(op, "daemon.update")) {
        const version = try f.string("version");
        try out.put("op", op);
        try out.put("version", version);
    } else if (eq(op, "worktree.name")) {
        const path = try f.string("path");
        const name = try f.optional("name");
        try out.put("op", op);
        try out.put("path", path);
        if (name) |n| try out.put("name", n);
    } else if (eq(op, "account.add-api")) {
        try out.put("op", op);
        for ([_][]const u8{ "name", "url", "model", "key" }) |k| try out.put(k, try f.string(k));
        if (try f.count("contextTokens")) |n| try out.put("contextTokens", n);
    } else if (eq(op, "automation.add") or eq(op, "automation.update")) {
        const id = if (eq(op, "automation.add")) try f.optional("id") else try f.string("id");
        const automation = f.r.get("automation");
        if (automation == null or automation.? != .object) return why.fail(arena, "automation must be an object", .{});
        try out.put("op", op);
        if (id) |i| try out.put("id", i);
        try out.put("automation", automation.?);
    } else if (eq(op, "automation.set")) {
        const id = try f.string("id");
        const enabled = Value.asBool(f.r.get("enabled")) orelse return why.fail(arena, "enabled must be true or false", .{});
        try out.put("op", op);
        try out.put("id", id);
        try out.put("enabled", enabled);
    } else if (eq(op, "automation.runs")) {
        const id = try f.optional("id");
        try out.put("op", op);
        if (id) |i| try out.put("id", i);
        if (try f.count("limit")) |l| try out.put("limit", l);
    } else {
        const shown: []const u8 = if (f.r.get("op")) |o|
            (if (o == .string) o.string else try json.stringifyAlloc(arena, o))
        else
            "undefined";
        return why.fail(arena, "unknown op: {s}", .{shown});
    }
    return out.value;
}

/// The daemon is not running (or is a version without the control socket).
fn notRunning(arena: Allocator, file: []const u8, why: *Why) error{ Failed, OutOfMemory } {
    return why.fail(arena, "gasho-daemon is not running: nothing answers on {s}.\nStart it (gasho-daemon run, or gasho-daemon service install to keep it running). If it runs, it may be a version without the control socket: update it from Gasho, or use the state folder it runs with (GASHO_DAEMON_CONFIG).", .{file});
}

fn streamFailure(arena: Allocator, err: anytype, why: *Why) Error {
    const e: anyerror = if (err) |x| x else error.Unexpected;
    if (e == error.Canceled) return error.Canceled;
    return why.fail(arena, "{s}", .{try osError(arena, e)});
}

fn exchange(arena: Allocator, io: Io, file: []const u8, req: Value, why: *Why) Error!Value {
    const address = Io.net.UnixAddress.init(file) catch return why.fail(arena, "path must be shorter than SUN_LEN", .{});
    const stream = address.connect(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.FileNotFound, error.ConnectionRefused => return notRunning(arena, file, why),
        else => return why.fail(arena, "{s}", .{try osError(arena, e)}),
    };
    defer stream.close(io);

    var out_buffer: [4096]u8 = undefined;
    var writer = stream.writer(io, &out_buffer);
    json.write(&writer.interface, req) catch return streamFailure(arena, writer.err, why);
    writer.interface.writeByte('\n') catch return streamFailure(arena, writer.err, why);
    writer.interface.flush() catch return streamFailure(arena, writer.err, why);

    var in_buffer: [4096]u8 = undefined;
    var reader = stream.reader(io, &in_buffer);
    var line: Io.Writer.Allocating = .init(arena);
    _ = reader.interface.streamDelimiterEnding(&line.writer, '\n') catch |e| switch (e) {
        error.ReadFailed => return streamFailure(arena, reader.err, why),
        error.WriteFailed => return error.OutOfMemory,
    };
    const whole = if (reader.interface.peekByte()) |_| true else |e| switch (e) {
        error.EndOfStream => false,
        error.ReadFailed => return streamFailure(arena, reader.err, why),
    };
    if (!std.unicode.utf8ValidateSlice(line.written())) return why.fail(arena, "stream did not contain valid UTF-8", .{});
    if (!whole) return why.fail(arena, "gasho-daemon closed the connection on {s} without an answer", .{file});
    return json.parse(arena, line.written()) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Syntax => why.fail(arena, "a bad answer from {s}", .{file}),
    };
}

/// Sends one request to the daemon's control socket and returns its answer.
pub fn controlRequest(arena: Allocator, io: Io, file: []const u8, req: Value, timeout: Io.Duration, why: *Why) Error!Value {
    return task.withTimeout(io, timeout, exchange, .{ arena, io, file, req, why }) catch |e| switch (e) {
        error.Timeout => why.fail(arena, "gasho-daemon did not answer on {s} in time", .{file}),
        error.ConcurrencyUnavailable => why.fail(arena, "{t}", .{e}),
        error.Failed, error.OutOfMemory, error.Canceled => |x| x,
    };
}

pub const session_usage =
    \\  session launch --cwd DIR [--name NAME] [--agent claude|codex|antigravity|qwen] [--effort LEVEL] [--model MODEL] [--account ID] [--trust] [--chrome] [--no-screen] [--tables] [--g2rusl] [--prompt TEXT | --prompt-file FILE | --prompt -]
    \\                                                   start a session in DIR (as Gasho does) and wait for it; with a
    \\                                                   prompt, type it in. Prints {sessionId, name, cwd, terminal} as JSON:
    \\                                                   "name" is the name Claude Code lists it under (ListAgents). With
    \\                                                   --name, the session is renamed to NAME first; without it, Gasho names
    \\                                                   it after its first message later, so its name changes then.
    \\                                                   --trust answers Claude Code's "trust this folder?" with yes.
    \\                                                   --agent codex starts Codex instead of Claude Code (it has no terminal),
    \\                                                   --agent antigravity Antigravity CLI (agy acp; no terminal either),
    \\                                                   --agent qwen Qwen Code (qwen --acp).
    \\                                                   --effort starts it with that effort level, in place of the default
    \\                                                   chosen in Gasho: Claude Code takes low, medium, high, xhigh or max,
    \\                                                   Codex those its model offers, Antigravity the same as Claude Code (the
    \\                                                   nearest thinking level its model has), Qwen Code the same or none
    \\                                                   (thinking off). Any other level is an error, and
    \\                                                   nothing starts (nor with a gasho-daemon too old to know --effort).
    \\                                                   --model starts it with that model, in place of the default chosen in
    \\                                                   Gasho: for Claude Code an alias such as sonnet, or a model's name such
    \\                                                   as claude-sonnet-5-5 (claude --model); for Codex, Antigravity and Qwen
    \\                                                   Code the id of a model the agent offers here (with the account it
    \\                                                   starts with). With a model the agent does not offer, or a gasho-daemon
    \\                                                   too old to know it, nothing starts.
    \\                                                   --chrome starts it with Claude in Chrome (claude --chrome): it can
    \\                                                   drive the person's Chrome (on this machine, or on another computer
    \\                                                   whose Claude extension is signed in to the same account)
    \\                                                   --account starts Claude Code with that saved account (its id, as
    \\                                                   Gasho's account list has it: "home" or a UUID) in place of the
    \\                                                   default
    \\                                                   --no-screen starts it without the screen tools, which a session
    \\                                                   is otherwise given while Gasho has a Senju (also when it is woken,
    \\                                                   opened again or forked)
    \\                                                   --tables gives it the tables of a reply (data-table, and the rule
    \\                                                   to write a table with it), as a session started from Gasho Canary
    \\                                                   is given them; a session started from one that has them has them
    \\                                                   too (also when it is woken, opened again or forked)
    \\                                                   --g2rusl gives it the interactive cards of a reply (g2_guide and
    \\                                                   g2_check, and the rule to place a card with them), and is kept and
    \\                                                   passed on as --tables is
    \\  session fork <NAME|ID> [--name NAME] [--chrome] [--prompt TEXT | --prompt-file FILE | --prompt -]
    \\                                                   copy a session Gasho started, with its conversation so far, into a
    \\                                                   new one in the same folder (as Gasho's fork does), and wait for it;
    \\                                                   with a prompt, type it in. --chrome gives the copy Claude in Chrome
    \\                                                   (a fork of a session that has it has it anyway). Prints {sessionId,
    \\                                                   name, cwd, terminal, forkOf} as JSON
    \\  session send <NAME|ID> (--text TEXT | --file FILE | -) [--at TIME]
    \\                                                   type a message into a session Gasho started (while it works, a
    \\                                                   command such as /compact or !ls waits until it has ended).
    \\                                                   --at keeps it and types it at TIME instead (2026-12-18T09:00+09:00;
    \\                                                   without the offset, in this machine's time zone), also with no
    \\                                                   screen open.
    \\                                                   Prints {sessionId, name, scheduledId, sendAt} as JSON then
    \\  session scheduled [--json]                       list the messages kept to send at a time, and those that could not
    \\                                                   be sent (failed, with why)
    \\  session unschedule <ID>                          take back a message kept to send at a time (its id, as session
    \\                                                   scheduled lists it), or a failed one from the list
    \\  session answer <NAME|ID> [--id ID] [--answer TEXT]...
    \\                                                   print the question Claude asks in a session Gasho started, as JSON:
    \\                                                   {sessionId, name, id, questions: [{question, header, options:
    \\                                                   [{label, description}], multiSelect}]}. With --answer, answer it:
    \\                                                   once for each of its questions, in their order, by an option's label
    \\                                                   or in words of one's own (for a multiSelect question, its labels
    \\                                                   joined with ", "). --id: only while it is still that question.
    \\                                                   Neither a permission nor a plan to approve is answered (an error),
    \\                                                   nor a session of another agent (session list --json has what it
    \\                                                   asks)
    \\  session wait --for TEXT --then TEXT              said by a session's agent as it ends a turn to go on later by itself:
    \\                                                   what it waits for, and what it does then. Gasho's screen shows the
    \\                                                   turn as still at work until the session's next turn starts. Not for a
    \\                                                   turn that ends the work. Run from the session (its
    \\                                                   CLAUDE_CODE_SESSION_ID or CODEX_THREAD_ID names it)
    \\  session list [--json]                            list the sessions Gasho started, with their agents; "(folder
    \\                                                   missing)" (cwdMissing in JSON) marks one whose folder is gone, and
    \\                                                   "(question)", "(permission)" or "(plan)" one that waits for
    \\                                                   the person's answer, of any agent. In JSON, asks has what it asks:
    \\                                                   [{kind, summary, questions, toolName}] (questions as session answer
    \\                                                   prints them, when kind is question; toolName when it is not)
    \\  session remove <NAME|ID>                         end a session Gasho started and take it away from Gasho (its
    \\                                                   conversation is kept); also one whose folder is gone. Prints
    \\                                                   {sessionId, name, cwd} as JSON
;

pub const worktree_usage =
    \\  worktree remove <DIR> [--force]                  remove a worktree with the sessions in it, as Gasho's screen does:
    \\                                                   its sessions end first; with uncommitted changes or commits no remote
    \\                                                   has, nothing is removed (unless --force). The branch is kept. Prints
    \\                                                   {path, branch, ended: [{sessionId, name}]} as JSON
    \\  worktree name <DIR> (<NAME> | --clear)           give the worktree DIR is in a name, which Gasho's sidebar shows in
    \\                                                   place of its branch (quote a name with spaces or "#"), or take it away
    \\                                                   (--clear). The Gasho server keeps the names, so the daemon must be
    \\                                                   connected to it. Prints {path, name} as JSON
;

/// What `gasho-daemon session` needs: a way to send a request to the daemon, to read the text, and to print.
pub const SessionCliIo = struct {
    context: *anyopaque,
    /// Sends a request to the daemon and gives its answer.
    request: *const fn (context: *anyopaque, arena: Allocator, req: Value, why: *Why) Error!Value,
    /// Reads a file's text.
    read_file: *const fn (context: *anyopaque, arena: Allocator, path: []const u8, why: *Why) Error![]const u8,
    /// Reads standard input's text.
    read_stdin: *const fn (context: *anyopaque, arena: Allocator, why: *Why) Error![]const u8,
    /// Prints a line (stdout).
    out: *const fn (context: *anyopaque, text: []const u8) void,
    /// Says what happens meanwhile (stderr).
    note: *const fn (context: *anyopaque, text: []const u8) void,
    sleep: *const fn (context: *anyopaque, duration: Io.Duration) Io.Cancelable!void,
    /// The session that runs the command (callerSessionId): a launch remembers it as the parent.
    caller_session_id: ?[]const u8,
    /// How long a launch with a name waits for Claude Code to list the session under it.
    rename_wait: Io.Duration,
    poll: Io.Duration,
};

/// What `gasho-daemon session wait` asks of the daemon for the session `session_id` (also the mock of Claude Code's,
/// which runs it as Claude Code would; mock_agents/claude.rs).
pub fn waitRequest(arena: Allocator, session_id: []const u8, waits_for: []const u8, then: []const u8) Allocator.Error!Value {
    return json.from(arena, .{ .op = "session.wait", .sessionId = session_id, .@"for" = waits_for, .then = then });
}

/// The session that runs a command, from its environment (`lookup`): Claude Code's (CLAUDE_CODE_SESSION_ID), or the
/// thread of Codex's (CODEX_THREAD_ID, which Codex gives the commands it runs). For this process:
/// `callerSessionId({}, processEnv)`.
pub fn callerSessionId(context: anytype, comptime lookup: fn (@TypeOf(context), [:0]const u8) ?[]const u8) ?[]const u8 {
    for ([_][:0]const u8{ "CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID" }) |k| {
        if (lookup(context, k)) |v| if (v.len > 0) return v;
    }
    return null;
}

pub fn processEnv(_: void, name: [:0]const u8) ?[]const u8 {
    return util.getenv(name);
}

fn textField(v: Value, k: []const u8) ?[]const u8 {
    return Value.asString(v.get(k));
}

fn isTrue(v: Value, k: []const u8) bool {
    return Value.asBool(v.get(k)) orelse false;
}

fn field(v: Value, k: []const u8) Value {
    return v.get(k) orelse .null;
}

fn items(v: ?Value) []const Value {
    return Value.asArray(v) orelse &.{};
}

/// Rust's `str::trim`: JavaScript's blanks, with U+0085 and without U+FEFF.
fn isBlank(c: u21) bool {
    return c == 0x85 or (c != 0xfeff and js.isSpace(c));
}

fn trimEnd(s: []const u8) []const u8 {
    var end = s.len;
    while (end > 0) {
        var start = end - 1;
        while (start > 0 and end - start < 4 and s[start] & 0xc0 == 0x80) start -= 1;
        const c = std.unicode.utf8Decode(s[start..end]) catch break;
        if (!isBlank(c)) break;
        end = start;
    }
    return s[0..end];
}

fn trim(s: []const u8) []const u8 {
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch break;
        if (i + n > s.len) break;
        const c = std.unicode.utf8Decode(s[i..][0..n]) catch break;
        if (!isBlank(c)) break;
        i += n;
    }
    return trimEnd(s[i..]);
}

fn has(args: []const []const u8, name: []const u8) bool {
    return isOneOf(name, args);
}

fn startsWithDashes(s: []const u8) bool {
    return std.mem.startsWith(u8, s, "--");
}

/// An option's value: the word after it. One that starts with "--" (other than "-") is the next option, not a value.
fn opt(arena: Allocator, args: []const []const u8, name: []const u8, why: *Why) error{ Failed, OutOfMemory }!?[]const u8 {
    for (args, 0..) |a, i| {
        if (!eq(a, name)) continue;
        if (i + 1 < args.len and (!startsWithDashes(args[i + 1]) or eq(args[i + 1], "-"))) return args[i + 1];
        return why.fail(arena, "{s} needs a value", .{name});
    }
    return null;
}

const AnswerOptions = struct { id: ?[]const u8 = null, answers: []const []const u8 };

/// The options of `session answer`: the question's id (--id), and the answers (--answer, once for each question). Any
/// other word is refused: left out, the answer meant would be lost without a word.
fn answerOptions(arena: Allocator, args: []const []const u8, why: *Why) error{ Failed, OutOfMemory }!AnswerOptions {
    var id: ?[]const u8 = null;
    var answers: std.ArrayList([]const u8) = .empty;
    var i: usize = 0;
    while (i < args.len) : (i += 2) {
        const a = args[i];
        if (!eq(a, "--id") and !eq(a, "--answer")) {
            return why.fail(arena, "session answer does not take {s} (--id ID, and --answer TEXT once for each question)", .{a});
        }
        if (i + 1 >= args.len or startsWithDashes(args[i + 1])) return why.fail(arena, "{s} needs a value", .{a});
        if (eq(a, "--answer")) try answers.append(arena, args[i + 1]) else id = args[i + 1];
    }
    return .{ .id = id, .answers = answers.items };
}

/// Whether `s` is the session with the id `target`, now or before a /clear.
fn hadId(s: Value, target: []const u8) bool {
    if (textField(s, "sessionId")) |id| if (eq(id, target)) return true;
    return hadPreviousId(s, target);
}

fn hadPreviousId(s: Value, target: []const u8) bool {
    for (items(s.get("previousSessionIds"))) |x| if (x == .string and eq(x.string, target)) return true;
    return false;
}

fn isNamed(s: Value, target: []const u8) bool {
    for ([_][]const u8{ "name", "gashoName" }) |k| {
        if (textField(s, k)) |n| if (eq(n, target)) return true;
    }
    return false;
}

const Match = union(enum) { session: Value, named: usize };

fn match(sessions: []const Value, target: []const u8) Match {
    for (sessions) |s| if (textField(s, "sessionId")) |id| if (eq(id, target)) return .{ .session = s };
    for (sessions) |s| if (hadPreviousId(s, target)) return .{ .session = s };
    var n: usize = 0;
    var first: Value = .null;
    for (sessions) |s| {
        if (!isNamed(s, target)) continue;
        if (n == 0) first = s;
        n += 1;
    }
    return if (n == 1) .{ .session = first } else .{ .named = n };
}

/// The session `target` names: its id, the name Claude Code lists, or its name in Gasho.
pub fn pick(arena: Allocator, sessions: []const Value, target: []const u8, why: *Why) error{ Failed, OutOfMemory }!Value {
    switch (match(sessions, target)) {
        .session => |s| return s,
        .named => |n| if (n == 0) {
            return why.fail(arena, "no session started by Gasho is named \"{s}\" (gasho-daemon session list shows them)", .{target});
        } else {
            return why.fail(arena, "{d} sessions are named \"{s}\"; give its id (gasho-daemon session list)", .{ n, target });
        },
    }
}

/// The session `target` names, when a list that may be out of date (a session.list without `fresh`) tells it for sure:
/// by its id, or by a name that only one session has and that is the one Claude Code lists (one with a gashoName is
/// still to show the name it was given). A list that has a name another session had just before could otherwise have
/// a message sent to, or a session removed, that was not meant.
pub fn pickedForSure(sessions: []const Value, target: []const u8) ?Value {
    const s = switch (match(sessions, target)) {
        .session => |s| s,
        .named => return null,
    };
    return if (hadId(s, target) or s.get("gashoName") == null) s else null;
}

fn findById(sessions: []const Value, id: []const u8) ?Value {
    for (sessions) |s| if (textField(s, "sessionId")) |x| if (eq(x, id)) return s;
    return null;
}

/// One run of `gasho-daemon session`.
const Session = struct {
    arena: Allocator,
    io: Io,
    args: []const []const u8,
    cli: *const SessionCliIo,
    why: *Why,

    /// The daemon's answer to `req`; one that is not ok is a failure with its error.
    fn call(s: Session, req: Value) Error!Value {
        const op = textField(req, "op") orelse "";
        const r = try s.cli.request(s.cli.context, s.arena, req, s.why);
        if (!isTrue(r, "ok")) {
            if (textField(r, "error")) |e| return s.why.fail(s.arena, "{s}", .{e});
            return s.why.fail(s.arena, "{s} failed", .{op});
        }
        return r;
    }

    /// `fresh`: after a refresh that has what was just changed; else as the daemon has the sessions now.
    fn listOf(s: Session, fresh: bool) Error![]const Value {
        var req: Out = .{ .arena = s.arena };
        try req.put("op", "session.list");
        if (fresh) try req.put("fresh", true);
        const r = try s.call(req.value);
        return items(r.get("sessions"));
    }

    fn find(s: Session, id: []const u8) Error!?Value {
        return findById(try s.listOf(false), id);
    }

    /// The session `target` names (pick): in the list as it is, and when that does not tell it for sure
    /// (pickedForSure), in one read again after a refresh (`fresh`).
    fn targetSession(s: Session, target: []const u8) Error!Value {
        if (pickedForSure(try s.listOf(false), target)) |found| return found;
        return pick(s.arena, try s.listOf(true), target, s.why);
    }

    fn targetOf(s: Session, what: []const u8) error{ Failed, OutOfMemory }![]const u8 {
        if (s.args.len > 1 and !startsWithDashes(s.args[1]) and !eq(s.args[1], "-")) return s.args[1];
        return s.why.fail(s.arena, "session {s} needs the session's name or id", .{what});
    }

    fn option(s: Session, name: []const u8) error{ Failed, OutOfMemory }!?[]const u8 {
        return opt(s.arena, s.args, name, s.why);
    }

    /// The text given as TEXT, as a file, or as "-" (standard input); null when none is given.
    fn textOf(s: Session, value: ?[]const u8, file: ?[]const u8, flag: []const u8, dash: bool) Error!?[]const u8 {
        const given = @as(u8, @intFromBool(value != null)) + @intFromBool(file != null) + @intFromBool(dash);
        if (given > 1) return s.why.fail(s.arena, "give the text only once ({s}, a file, or -)", .{flag});
        if (dash or (value != null and eq(value.?, "-"))) return try s.cli.read_stdin(s.cli.context, s.arena, s.why);
        if (file) |f| return try s.cli.read_file(s.cli.context, s.arena, f, s.why);
        return value;
    }

    fn print(s: Session, v: Value) Allocator.Error!void {
        s.cli.out(s.cli.context, try json.prettyAlloc(s.arena, v));
    }

    fn until(s: Session) i96 {
        return Io.Clock.awake.now(s.io).toNanoseconds() + s.cli.rename_wait.toNanoseconds();
    }

    fn before(s: Session, deadline: i96) bool {
        return Io.Clock.awake.now(s.io).toNanoseconds() < deadline;
    }

    fn warn(s: Session, warnings: *std.ArrayList([]const u8), reply: Value) Allocator.Error!void {
        if (textField(reply, "warning")) |w| try warnings.append(s.arena, w);
    }

    /// Types `prompt` into the session, keeping the warning of the answer.
    fn typeIn(s: Session, session_id: []const u8, prompt: []const u8, warnings: *std.ArrayList([]const u8)) Error!void {
        const req = try json.from(s.arena, .{ .op = "session.input", .sessionId = session_id, .text = prompt });
        try s.warn(warnings, try s.call(req));
    }

    fn joined(s: Session, warnings: []const []const u8, output: *Out) Allocator.Error!void {
        if (warnings.len > 0) try output.put("warning", try std.mem.join(s.arena, " ", warnings));
    }

    fn launch(s: Session, output: *Out) Error!void {
        const arena = s.arena;
        const cwd = try s.option("--cwd") orelse return s.why.fail(arena, "session launch needs --cwd DIR", .{});
        var name: ?[]const u8 = null;
        if (try s.option("--name")) |n| if (trim(n).len > 0) {
            name = trim(n);
        };
        const agent = try agentOf(arena, try s.option("--agent"), s.why);
        const effort = try s.option("--effort");
        const model = try s.option("--model");
        const account = try s.option("--account");
        const no_screen = has(s.args, "--no-screen");
        const tables = has(s.args, "--tables");
        const g2rusl = has(s.args, "--g2rusl");
        const prompt_value = try s.option("--prompt");
        const prompt_file = try s.option("--prompt-file");
        const prompt = try s.textOf(prompt_value, prompt_file, "--prompt", false);

        // A daemon that does not know an option leaves it out of the request and starts the session anyway: one that
        // does not know Antigravity would start Claude Code.
        const a = agent orelse "";
        const other: ?[]const u8 = if (agent != null and !eq(a, "claude")) a else null;
        const agent_model = try std.fmt.allocPrint(arena, "--model with --agent {s}", .{other orelse ""});
        const Needed = struct { asked: bool, option: []const u8, flag: []const u8 };
        const needed = [_]Needed{
            .{ .asked = effort != null, .option = "effort", .flag = "--effort" },
            .{ .asked = model != null, .option = "model", .flag = "--model" },
            .{ .asked = model != null and other != null, .option = "agentModel", .flag = agent_model },
            .{ .asked = eq(a, "antigravity"), .option = "antigravity", .flag = "--agent antigravity" },
            .{ .asked = eq(a, "qwen"), .option = "qwen", .flag = "--agent qwen" },
            .{ .asked = account != null, .option = "account", .flag = "--account" },
            .{ .asked = no_screen, .option = "noScreen", .flag = "--no-screen" },
            .{ .asked = tables, .option = "tables", .flag = "--tables" },
            .{ .asked = g2rusl, .option = "g2rusl", .flag = "--g2rusl" },
        };
        const first: ?[]const u8 = for (needed) |n| {
            if (n.asked) break n.flag;
        } else null;
        if (first) |first_flag| {
            const status = s.call(try json.from(arena, .{ .op = "daemon.status" })) catch |e| switch (e) {
                error.Failed => return s.why.fail(arena, "cannot tell whether gasho-daemon knows {s}, so nothing was started: {s}", .{ first_flag, s.why.text }),
                else => |x| return x,
            };
            const known = items(status.get("launchOptions"));
            for (needed) |n| {
                if (!n.asked) continue;
                const found = for (known) |x| {
                    if (x == .string and eq(x.string, n.option)) break true;
                } else false;
                if (!found) return s.why.fail(arena, "gasho-daemon {s} does not know {s} and would start the session without it, so nothing was started. Update it (gasho-daemon update), then launch again.", .{ textField(status, "version") orelse "(an older version)", n.flag });
            }
        }

        var req: Out = .{ .arena = arena };
        try req.put("op", "session.launch");
        try req.put("cwd", try util.resolve(arena, cwd));
        if (name) |n| try req.put("name", n);
        if (has(s.args, "--trust")) try req.put("trust", true);
        if (agent) |x| try req.put("agent", x);
        if (effort) |x| try req.put("effort", x);
        if (model) |x| try req.put("model", x);
        if (has(s.args, "--chrome")) try req.put("chrome", true);
        if (no_screen) try req.put("noScreen", true);
        if (tables) try req.put("tables", true);
        if (g2rusl) try req.put("g2rusl", true);
        if (account) |x| try req.put("account", x);
        if (s.cli.caller_session_id) |c| try req.put("launchedBy", c);
        const launched = try s.call(req.value);
        const session_id = textField(launched, "sessionId") orelse return s.why.fail(arena, "gasho-daemon started no session", .{});
        var warnings: std.ArrayList([]const u8) = .empty;
        try s.warn(&warnings, launched);
        var session = try s.find(session_id);
        if (name) |n| if (!isListedAs(session, n)) {
            // Claude Code lists a new session under a name of its own (the folder's), not the one given: /rename gives
            // it that name, in Claude Code and its Remote Control session, as a rename from Gasho does.
            _ = try s.call(try json.from(arena, .{ .op = "session.rename", .sessionId = session_id, .name = n }));
            s.cli.note(s.cli.context, try std.fmt.allocPrint(arena, "renaming the session to \"{s}\"", .{n}));
            const deadline = s.until();
            while (s.before(deadline)) {
                session = try s.find(session_id);
                if (isListedAs(session, n)) break;
                try s.cli.sleep(s.cli.context, s.cli.poll);
            }
            if (!isListedAs(session, n)) {
                const shown = if (session) |x| textField(x, "name") else null;
                try warnings.append(arena, try std.fmt.allocPrint(arena, "Claude Code does not list the session as \"{s}\" yet; it still shows \"{s}\"", .{ n, shown orelse "?" }));
            }
        };
        const listed = session orelse return s.why.fail(arena, "the session {s} started, but gasho-daemon no longer lists it", .{session_id});
        if (prompt) |p| try s.typeIn(session_id, p, &warnings);
        try output.put("sessionId", session_id);
        try output.put("name", field(listed, "name"));
        try output.put("cwd", field(listed, "cwd"));
        if (textField(listed, "agent")) |x| if (!eq(x, "claude")) try output.put("agent", x);
        // In control.ts's order: terminal, chrome, launchedBy.
        if (textField(listed, "terminal")) |x| if (x.len > 0) try output.put("terminal", x);
        if (isTrue(listed, "chrome")) try output.put("chrome", true);
        if (textField(listed, "launchedBy")) |x| if (x.len > 0) try output.put("launchedBy", x);
        try s.joined(warnings.items, output);
    }

    fn fork(s: Session, output: *Out) Error!void {
        const arena = s.arena;
        const target = try s.targetOf("fork");
        var name: ?[]const u8 = null;
        if (try s.option("--name")) |n| if (trim(n).len > 0) {
            name = trim(n);
        };
        const prompt_value = try s.option("--prompt");
        const prompt_file = try s.option("--prompt-file");
        const prompt = try s.textOf(prompt_value, prompt_file, "--prompt", false);
        const source = try s.targetSession(target);
        const source_id = textField(source, "sessionId") orelse "";
        var req: Out = .{ .arena = arena };
        try req.put("op", "session.fork");
        try req.put("sessionId", source_id);
        if (name) |n| try req.put("name", n);
        if (has(s.args, "--chrome")) try req.put("chrome", true);
        const forked = try s.call(req.value);
        const session_id = textField(forked, "sessionId") orelse return s.why.fail(arena, "gasho-daemon forked no session", .{});
        var warnings: std.ArrayList([]const u8) = .empty;
        try s.warn(&warnings, forked);
        // The daemon renames the copy with /rename; until Claude Code shows that, it lists the copy under the
        // source's name.
        var session = try s.find(session_id);
        const deadline = s.until();
        while (session != null and session.?.get("gashoName") != null and s.before(deadline)) {
            try s.cli.sleep(s.cli.context, s.cli.poll);
            session = try s.find(session_id);
        }
        const copy = session orelse return s.why.fail(arena, "the copy {s} started, but gasho-daemon no longer lists it", .{session_id});
        if (textField(copy, "gashoName")) |g| {
            try warnings.append(arena, try std.fmt.allocPrint(arena, "Claude Code does not list the copy as \"{s}\" yet; it still shows \"{s}\"", .{ g, textField(copy, "name") orelse "" }));
        }
        if (prompt) |p| try s.typeIn(session_id, p, &warnings);
        try output.put("sessionId", session_id);
        try output.put("name", field(copy, "name"));
        try output.put("cwd", field(copy, "cwd"));
        if (textField(copy, "terminal")) |t| if (t.len > 0) try output.put("terminal", t);
        if (isTrue(copy, "chrome")) try output.put("chrome", true);
        try output.put("forkOf", source_id);
        try s.joined(warnings.items, output);
    }

    fn send(s: Session, output: *Out) Error!void {
        const arena = s.arena;
        const target = try s.targetOf("send");
        const dash = has(s.args[2..], "-");
        const value = try s.option("--text");
        const file = try s.option("--file");
        const text = try s.textOf(value, file, "--text", dash) orelse
            return s.why.fail(arena, "session send needs --text TEXT, --file FILE or - (standard input)", .{});
        var at: ?i64 = null;
        if (try s.option("--at")) |a| {
            at = js.dateParse(a) orelse return s.why.fail(arena, "--at {s} is not a time: write it as 2026-12-18T09:00+09:00, or without the offset in this machine's time zone", .{a});
        }
        const session = try s.targetSession(target);
        const id = textField(session, "sessionId") orelse "";
        if (at) |t| {
            const kept = try s.call(try json.from(arena, .{ .op = "schedule.create", .sessionId = id, .text = text, .sendAt = t }));
            var buf: [32]u8 = undefined;
            try output.put("sessionId", id);
            try output.put("name", field(session, "name"));
            try output.put("scheduledId", field(kept, "scheduledId"));
            try output.put("sendAt", try arena.dupe(u8, util.isoTime(&buf, t)));
            return;
        }
        const sent = try s.call(try json.from(arena, .{ .op = "session.input", .sessionId = id, .text = text }));
        try output.put("sessionId", id);
        try output.put("name", field(session, "name"));
        try output.put("queued", isTrue(sent, "queued"));
        if (textField(sent, "warning")) |w| try output.put("warning", w);
    }

    fn answer(s: Session, output: *Out) Error!void {
        const target = try s.targetOf("answer");
        const options = try answerOptions(s.arena, s.args[2..], s.why);
        const session = try s.targetSession(target);
        const session_id = textField(session, "sessionId") orelse "";
        var req: Out = .{ .arena = s.arena };
        try req.put("op", "session.answer");
        try req.put("sessionId", session_id);
        if (options.id) |id| try req.put("id", id);
        if (options.answers.len > 0) try req.put("answers", options.answers);
        const r = try s.call(req.value);
        try output.put("sessionId", session_id);
        try output.put("name", field(session, "name"));
        try output.put("id", field(r, "id"));
        if (options.answers.len == 0) {
            try output.put("questions", field(r, "questions"));
        } else {
            try output.put("answered", true);
        }
    }

    fn wait(s: Session, output: *Out) Error!void {
        const session_id = s.cli.caller_session_id orelse
            return s.why.fail(s.arena, "session wait is run by a session's agent: neither CLAUDE_CODE_SESSION_ID nor CODEX_THREAD_ID names one", .{});
        const waits_for = try s.option("--for") orelse return s.why.fail(s.arena, "session wait needs --for TEXT", .{});
        const then = try s.option("--then") orelse return s.why.fail(s.arena, "session wait needs --then TEXT", .{});
        _ = try s.call(try waitRequest(s.arena, session_id, waits_for, then));
        try output.put("sessionId", session_id);
        try output.put("for", waits_for);
        try output.put("then", then);
    }

    fn list(s: Session) Error!void {
        const sessions = try s.listOf(false);
        if (has(s.args, "--json")) {
            return s.print(try json.from(s.arena, sessions));
        }
        if (sessions.len == 0) s.cli.out(s.cli.context, "no sessions started by Gasho are running");
        for (sessions) |x| {
            var cols: std.ArrayList([]const u8) = .empty;
            for ([_][]const u8{ "name", "status", "cwd", "sessionId", "agent" }) |k| {
                try cols.append(s.arena, textField(x, k) orelse "");
            }
            if (isTrue(x, "cwdMissing")) try cols.append(s.arena, "(folder missing)");
            var kinds: std.ArrayList([]const u8) = .empty;
            for (items(x.get("asks"))) |a| if (textField(a, "kind")) |kind| try kinds.append(s.arena, kind);
            if (kinds.items.len > 0) {
                std.mem.sort([]const u8, kinds.items, {}, lessThan);
                var n: usize = 1;
                for (kinds.items[1..]) |kind| {
                    if (eq(kind, kinds.items[n - 1])) continue;
                    kinds.items[n] = kind;
                    n += 1;
                }
                const all = try std.mem.join(s.arena, ", ", kinds.items[0..n]);
                try cols.append(s.arena, try std.fmt.allocPrint(s.arena, "({s})", .{all}));
            }
            s.cli.out(s.cli.context, try std.mem.join(s.arena, "\t", cols.items));
        }
    }

    fn scheduled(s: Session) Error!void {
        const r = try s.call(try json.from(s.arena, .{ .op = "schedule.list" }));
        const messages = r.get("messages") orelse Value{ .array = .empty };
        if (has(s.args, "--json")) return s.print(messages);
        const all = items(messages);
        if (all.len == 0) s.cli.out(s.cli.context, "no messages are kept to send at a time");
        for (all) |m| {
            var buf: [32]u8 = undefined;
            const at: []const u8 = if (Value.asInt(m.get("sendAt"))) |t| util.isoTime(&buf, t) else "";
            const full = textField(m, "text") orelse "";
            // The first 40 characters.
            var end: usize = 0;
            var chars: usize = 0;
            while (end < full.len and chars < 40) : (chars += 1) {
                end += 1;
                while (end < full.len and full[end] & 0xc0 == 0x80) end += 1;
            }
            const text = try s.arena.dupe(u8, full[0..end]);
            std.mem.replaceScalar(u8, text, '\n', ' ');
            const cols = [_][]const u8{
                textField(m, "id") orelse "",
                textField(m, "state") orelse "",
                at,
                textField(m, "sessionId") orelse "",
                text,
                textField(m, "error") orelse "",
            };
            s.cli.out(s.cli.context, trimEnd(try std.mem.join(s.arena, "\t", &cols)));
        }
    }

    fn unschedule(s: Session, output: *Out) Error!void {
        if (s.args.len < 2 or startsWithDashes(s.args[1])) {
            return s.why.fail(s.arena, "session unschedule needs the id of the message (session scheduled lists them)", .{});
        }
        const id = s.args[1];
        _ = try s.call(try json.from(s.arena, .{ .op = "schedule.cancel", .id = id }));
        try output.put("id", id);
    }

    fn remove(s: Session, output: *Out) Error!void {
        if (s.args.len < 2 or startsWithDashes(s.args[1])) {
            return s.why.fail(s.arena, "session remove needs the session's name or id", .{});
        }
        const session = try s.targetSession(s.args[1]);
        const id = textField(session, "sessionId") orelse "";
        _ = try s.call(try json.from(s.arena, .{ .op = "session.remove", .sessionId = id }));
        try output.put("sessionId", id);
        try output.put("name", field(session, "name"));
        try output.put("cwd", field(session, "cwd"));
    }
};

fn isListedAs(session: ?Value, name: []const u8) bool {
    const s = session orelse return false;
    const n = textField(s, "name") orelse return false;
    return eq(n, name);
}

fn lessThan(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.lessThan(u8, a, b);
}

/// Runs `gasho-daemon session <args>`. Fails (with a message to show, in `why`) on failure.
pub fn sessionCommand(arena: Allocator, io: Io, args: []const []const u8, cli: *const SessionCliIo, why: *Why) Error!void {
    const s: Session = .{ .arena = arena, .io = io, .args = args, .cli = cli, .why = why };
    var output: Out = .{ .arena = arena };
    const command = if (args.len > 0) args[0] else "";
    if (eq(command, "launch")) {
        try s.launch(&output);
    } else if (eq(command, "fork")) {
        try s.fork(&output);
    } else if (eq(command, "send")) {
        try s.send(&output);
    } else if (eq(command, "answer")) {
        try s.answer(&output);
    } else if (eq(command, "wait")) {
        try s.wait(&output);
    } else if (eq(command, "list")) {
        return s.list();
    } else if (eq(command, "scheduled")) {
        return s.scheduled();
    } else if (eq(command, "unschedule")) {
        try s.unschedule(&output);
    } else if (eq(command, "remove")) {
        try s.remove(&output);
    } else {
        return why.fail(arena, "usage: gasho-daemon\n{s}", .{session_usage});
    }
    try s.print(output.value);
}

/// What `gasho-daemon worktree` needs: a way to send a request to the daemon (and how long to wait for its answer),
/// and to print.
pub const WorktreeCliIo = struct {
    context: *anyopaque,
    request: *const fn (context: *anyopaque, arena: Allocator, req: Value, timeout: Io.Duration, why: *Why) Error!Value,
    out: *const fn (context: *anyopaque, text: []const u8) void,
    /// Resolves a relative path (against the current folder).
    resolve: *const fn (context: *anyopaque, arena: Allocator, path: []const u8) Allocator.Error![]const u8,
};

/// Runs `gasho-daemon worktree <args>`. Fails (with a message to show, in `why`) on failure.
pub fn worktreeCommand(arena: Allocator, args: []const []const u8, cli: *const WorktreeCliIo, why: *Why) Error!void {
    if (args.len > 0 and eq(args[0], "name")) return nameCommand(arena, args[1..], cli, why);
    if (args.len == 0 or !eq(args[0], "remove")) return why.fail(arena, "usage: gasho-daemon\n{s}", .{worktree_usage});
    const rest = args[1..];
    var unknown: std.ArrayList([]const u8) = .empty;
    var dirs: std.ArrayList([]const u8) = .empty;
    for (rest) |a| {
        if (!startsWithDashes(a)) try dirs.append(arena, a) else if (!eq(a, "--force")) try unknown.append(arena, a);
    }
    if (unknown.items.len > 0) {
        return why.fail(arena, "worktree remove does not take {s}", .{try std.mem.join(arena, " ", unknown.items)});
    }
    if (dirs.items.len != 1) return why.fail(arena, "worktree remove needs one folder: the worktree's", .{});
    var req: Out = .{ .arena = arena };
    try req.put("op", "worktree.remove");
    try req.put("path", try cli.resolve(cli.context, arena, dirs.items[0]));
    if (has(rest, "--force")) try req.put("force", true);
    const r = try cli.request(cli.context, arena, req.value, worktree_remove_wait, why);
    const ended = r.get("endedSessions") orelse Value{ .array = .empty };
    if (!isTrue(r, "ok")) {
        var names: std.ArrayList([]const u8) = .empty;
        for (items(ended)) |s| try names.append(arena, textField(s, "name") orelse textField(s, "sessionId") orelse "");
        const also = if (names.items.len == 0)
            ""
        else
            try std.fmt.allocPrint(arena, "\n(ended meanwhile: {s})", .{try std.mem.join(arena, ", ", names.items)});
        return why.fail(arena, "{s}{s}", .{ textField(r, "error") orelse "worktree.remove failed", also });
    }
    var out: Out = .{ .arena = arena };
    try out.put("path", field(r, "path"));
    if (textField(r, "branch")) |b| if (b.len > 0) try out.put("branch", b);
    try out.put("ended", ended);
    if (textField(r, "warning")) |w| try out.put("warning", w);
    cli.out(cli.context, try json.prettyAlloc(arena, out.value));
}

/// `gasho-daemon worktree name <DIR> (<NAME> | --clear)`.
fn nameCommand(arena: Allocator, args: []const []const u8, cli: *const WorktreeCliIo, why: *Why) Error!void {
    var unknown: std.ArrayList([]const u8) = .empty;
    var given: std.ArrayList([]const u8) = .empty;
    for (args) |a| {
        if (startsWithDashes(a) and !eq(a, "--clear")) try unknown.append(arena, a);
        if (!eq(a, "--clear")) try given.append(arena, a);
    }
    if (unknown.items.len > 0) {
        return why.fail(arena, "worktree name does not take {s}", .{try std.mem.join(arena, " ", unknown.items)});
    }
    const wanted: usize = if (has(args, "--clear")) 1 else 2;
    if (given.items.len != wanted) {
        return why.fail(arena, "worktree name needs the folder and one name (quote a name with spaces or \"#\"), or the folder and --clear", .{});
    }
    var req: Out = .{ .arena = arena };
    try req.put("op", "worktree.name");
    try req.put("path", try cli.resolve(cli.context, arena, given.items[0]));
    if (given.items.len > 1) try req.put("name", given.items[1]);
    const r = try cli.request(cli.context, arena, req.value, request_wait, why);
    if (!isTrue(r, "ok")) return why.fail(arena, "{s}", .{textField(r, "error") orelse "worktree.name failed"});
    var out: Out = .{ .arena = arena };
    try out.put("path", field(r, "path"));
    if (textField(r, "name")) |n| if (n.len > 0) try out.put("name", n);
    cli.out(cli.context, try json.prettyAlloc(arena, out.value));
}

test {
    _ = @import("control/tests.zig");
}
