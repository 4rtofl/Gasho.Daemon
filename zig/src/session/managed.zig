// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Sessions that Gasho starts itself (managed.rs): `claude --remote-control` running in a terminal of its own, with the
//! inputs waiting for it, kept in managed.json in the state folder in the form the TypeScript gasho-daemon writes.
//! What this version does not use of a record yet is kept as it was read. (clean_env and scope_args are
//! terminal_env.zig's.)
//!
//! Ownership: each record of ManagedSessions has an arena of its own. What is handed out is a copy in the caller's
//! arena; to change a record in place, take `getPtr` and put new strings in `allocatorOf` (or `replace` it whole).
//! Guarded by the caller (Launched's mutex).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Arena = std.heap.ArenaAllocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const clone = @import("../base/clone.zig").clone;
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const int = @import("../proto/int.zig");
const p = @import("../proto/protocol.zig");
const chat = @import("chat.zig");
const regex = @import("../visual/regex.zig");
const screen = @import("../visual/screen.zig");
const orchestration = @import("../system/orchestration.zig");

pub const Switched = orchestration.Switched;
pub const Subtask = orchestration.Subtask;

extern fn gs_nfc(ptr: [*]const u8, len: usize, out_len: *usize) ?[*]u8;
extern fn gs_free(ptr: [*]u8, len: usize) void;
extern fn gs_char_lower(c: u32) u32;

/// At most this many earlier ids are kept for a session (see `ManagedSession.previous_ids`).
pub const MAX_PREVIOUS_IDS: usize = 20;

/// Names of sessions started from Gasho: at most this many characters (as JavaScript counts them).
pub const MAX_SESSION_NAME: usize = 60;

/// An input waiting to be typed, and what to switch first (for this session only); QueuedInput of managed.ts.
pub const QueuedInput = struct {
    /// The request that asked for it, so its outcome goes back to that request only.
    id: ?[]const u8 = null,
    text: []const u8 = "",
    /// The model, effort level, ultracode and fast mode to switch to first.
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    ultracode: ?bool = null,
    fast: ?bool = null,
    /// 「回答を簡略化」 from this input on (session.input's `simplify`).
    simplify: ?bool = null,
    /// Plan mode to switch to first, or to leave.
    plan: ?bool = null,
    /// The session, started without them, is given the orchestration tools first.
    orchestration: bool = false,
    /// Typed while Claude works, too: a text, with files or not, but no switch and no command.
    while_busy: bool = false,
    /// Enter was pressed while Claude worked: the session being busy since says nothing about it.
    entered_while_busy: bool = false,
    /// Enter was pressed for this text (at `entered_at`), but the prompt box still held it when Gasho stopped waiting.
    entered: bool = false,
    entered_at: ?i64 = null,
    /// The session was seen busy since Enter was pressed: Claude Code took it.
    seen_busy: bool = false,
    /// Sent by gasho-daemon on its own: it never empties a prompt box that holds text, and does not count as an input
    /// waiting.
    auto: bool = false,
    /// An automation's text: sent only while the prompt box takes it as a message.
    as_message: bool = false,
    /// Sent to a hibernated session, which has come back since (when, in ms).
    kept_at: ?i64 = null,
    /// When it was put on the queue (ms), and so first saved (see INPUT_EXPIRY_MS).
    saved_at: ?i64 = null,
    /// When typing this input began (ms), saved before the first key: only such an input may have been typed.
    typing_at: ?i64 = null,
    /// It may have been typed without Gasho knowing: the transcript tells, once Claude is not working.
    recheck: bool = false,
};

/// A hibernated session: what it goes on with once it is brought back (Hibernated of managed.ts).
pub const Hibernated = struct {
    at: i64 = 0,
    /// The model and effort level it used, as Gasho shows them.
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    ultracode: ?bool = null,
    /// Fast mode was on: it is turned on again.
    fast: ?bool = null,
    /// The permission mode it was in.
    permission_mode: ?[]const u8 = null,
    /// Nothing was said in it: it is started anew under the same id.
    unused: ?bool = null,
    /// Renamed while hibernated: Claude Code is told with /rename once it runs again.
    renamed: ?bool = null,
    /// Why it could not be brought back the last time.
    resume_error: ?[]const u8 = null,
    /// The id of Claude's question it was left with, once that was answered from Gasho while it slept.
    answered_question: ?[]const u8 = null,
    /// The terminal it is being brought back in.
    resuming_in: ?[]const u8 = null,
    /// What this version does not read, kept as it was (and, only while it is read, the inputs saved with it).
    rest: json.Object = .empty,
};

/// What the start of a session asks for besides what every session is given (mcp.rs's StartOptions): kept with it.
pub const StartOptions = struct {
    no_screen: bool = false,
    tables: bool = false,
    g2rusl: bool = false,
    orchestration: bool = false,
    subtask: ?Subtask = null,
};

/// A session Gasho started (ManagedSession of managed.ts). `terminal` and `zellij` are saved as `terminal` or
/// `zellijSession`; the other fields under their names in camelCase, then `rest`.
pub const ManagedSession = struct {
    session_id: []const u8,
    /// The session's terminal, by name (gasho-<name>-xxxx).
    terminal: []const u8 = "",
    /// The terminal is a zellij session: gasho-daemon 0.10 and before started it.
    zellij: bool = false,
    /// Claude Code's PID.
    pid: i64,
    cwd: []const u8,
    name: []const u8,
    launched_at: i64,
    /// Started with `gasho-daemon session launch` from another session's Claude Code.
    launched_by: ?p.SessionParent = null,
    /// A fork: the session it was forked from.
    fork_of: ?[]const u8 = null,
    /// Started with `--chrome`.
    chrome: bool = false,
    /// Started without a name: it is to be named after its first message.
    auto_name: bool = false,
    /// The profile it was started with ("chat"), as it is saved.
    profile: ?[]const u8 = null,
    /// Its Claude Code, a chat, was started with Read for the files attached to it.
    reads_attachments: bool = false,
    /// Its Claude Code was started with the hook that tells Claude something with a message.
    prompt_hook: bool = false,
    /// 「回答を簡略化」 is on.
    simplify: bool = false,
    /// The account of Claude Code it was started with ("home" or a UUID).
    account: ?[]const u8 = null,
    /// The ids the session had before, oldest first.
    previous_ids: ?[]const []const u8 = null,
    /// Earlier ids that another session has taken over by opening that conversation again.
    released_ids: ?[]const []const u8 = null,
    /// The session is hibernated.
    hibernated: ?Hibernated = null,
    /// What it has just come back from, saved with the inputs waiting for it while one kept for it is still to be typed.
    woken_from: ?Hibernated = null,
    no_screen: bool = false,
    tables: bool = false,
    g2rusl: bool = false,
    orchestration: bool = false,
    /// How the person has switched them since; a fork has them so too.
    switched: Switched = .{},
    /// The permission mode it was in before plan mode, while it is in plan mode and Gasho saw the one before.
    before_plan: ?[]const u8 = null,
    /// Started by orchestration_delegate: what it is kept to.
    subtask: ?Subtask = null,
    /// Started by an automation when it ran: its id.
    reaction_id: ?[]const u8 = null,
    /// What this version does not read (forkedAt, effort, scheduledAt, …), kept as it was.
    rest: json.Object = .empty,

    /// A session just started (`ManagedSession::new`). The strings are not copied.
    pub fn init(session_id: []const u8, terminal: []const u8, pid: i64, cwd: []const u8, name: []const u8) ManagedSession {
        return .{
            .session_id = session_id,
            .terminal = terminal,
            .pid = pid,
            .cwd = cwd,
            .name = name,
            .launched_at = util.nowMs(),
            .prompt_hook = true,
        };
    }

    /// The profile it was started with (see chat.profileOf). Named so since `profile` is the field.
    pub fn sessionProfile(m: ManagedSession) ?p.SessionProfile {
        return chat.profileOf(m.profile);
    }

    pub fn isChat(m: ManagedSession) bool {
        return m.sessionProfile() != null;
    }

    /// When it was forked (`forkedAt`).
    pub fn forkedAt(m: ManagedSession) ?i64 {
        return int.fromJson(m.rest.get("forkedAt") orelse return null);
    }

    /// The effort level last known of it (`effort`).
    pub fn effort(m: ManagedSession) ?[]const u8 {
        return json.Value.asString(m.rest.get("effort"));
    }

    /// `a` is the arena of the record (allocatorOf).
    pub fn setEffort(m: *ManagedSession, a: Allocator, value: []const u8) Allocator.Error!void {
        try m.rest.put(a, "effort", .{ .string = try a.dupe(u8, value) });
    }

    /// When Claude last scheduled work in this Claude Code (`scheduledAt`).
    pub fn scheduledAt(m: ManagedSession) ?i64 {
        return int.fromJson(m.rest.get("scheduledAt") orelse return null);
    }

    pub fn setScheduledAt(m: *ManagedSession, a: Allocator, at: ?i64) Allocator.Error!void {
        if (at) |v| {
            try m.rest.put(a, "scheduledAt", .{ .int = v });
        } else {
            _ = m.rest.orderedRemove("scheduledAt");
        }
    }

    /// What its start asked for: it is started again with the same.
    pub fn startOptions(m: ManagedSession) StartOptions {
        return .{
            .no_screen = m.no_screen,
            .tables = m.tables,
            .g2rusl = m.g2rusl,
            .orchestration = m.orchestration,
            .subtask = m.subtask,
        };
    }

    /// Keeps what its start asked for. The subtask's strings are not copied.
    pub fn setStartOptions(m: *ManagedSession, o: StartOptions) void {
        m.no_screen = o.no_screen;
        m.tables = o.tables;
        m.g2rusl = o.g2rusl;
        m.orchestration = o.orchestration;
        m.subtask = o.subtask;
    }

    /// How many inputs were saved with the record as it was read (`inputs`).
    pub fn inputsRead(m: ManagedSession) usize {
        return if (json.Value.asArray(m.rest.get(inputs_key))) |a| a.len else 0;
    }

    /// The record as it is saved: `terminal` (or `zellijSession`) after the rest, as managed.ts writes it.
    fn saved(m: ManagedSession, a: Allocator, inputs: ?Inputs) Allocator.Error!json.Value {
        var v = try writeStruct(a, ManagedSession, m);
        // What it came back from is saved only with the inputs kept for it.
        if (inputs == null or inputs.?.within != .woken_from) _ = v.object.swapRemove("wokenFrom");
        if (inputs) |in| {
            const list = try writeInputs(a, in.list);
            const part: ?*json.Value = switch (in.within) {
                .hibernated => v.object.getPtr("hibernated"),
                .woken_from => v.object.getPtr("wokenFrom"),
                .record => &v,
            };
            if (part) |part_v| if (part_v.* == .object) try part_v.object.put(a, inputs_key, list);
        }
        try v.object.put(a, if (m.zellij) "zellijSession" else "terminal", .{ .string = m.terminal });
        return v;
    }
};

/// Whether two hibernations are the same in all that is kept of them.
pub fn sameHibernated(a: Allocator, x: Hibernated, y: Hibernated) Allocator.Error!bool {
    const xs = try json.prettyAlloc(a, try writeStruct(a, Hibernated, x));
    const ys = try json.prettyAlloc(a, try writeStruct(a, Hibernated, y));
    return std.mem.eql(u8, xs, ys);
}

/// The field the inputs waiting for a session are saved in.
const inputs_key = "inputs";

/// How long after it was saved an input that a session that runs had waiting may still be typed after a restart.
pub const INPUT_EXPIRY_MS: i64 = 24 * 60 * 60 * 1000;

/// Where the inputs waiting for a session are saved in its record.
const InputsIn = enum {
    /// `hibernated.inputs`: typed once it is back.
    hibernated,
    /// `wokenFrom.inputs`: it has come back, and an input kept for it is still to be typed.
    woken_from,
    /// `inputs`: it runs.
    record,
};

const Inputs = struct { within: InputsIn, list: []const QueuedInput };

// ---- reading and writing the records as serde does --------------------------------------------------------------

fn camel(comptime name: []const u8) []const u8 {
    comptime {
        var out: []const u8 = "";
        var up = false;
        for (name) |c| {
            if (c == '_') {
                up = true;
                continue;
            }
            out = out ++ &[_]u8{if (up) std.ascii.toUpper(c) else c};
            up = false;
        }
        return out;
    }
}

const ReadError = error{ Invalid, OutOfMemory };

/// Why a record did not read (serde's words, without the place in the text).
const Reading = struct {
    a: Allocator,
    why: []const u8 = "",

    fn fail(r: *Reading, comptime fmt: []const u8, args: anytype) ReadError {
        r.why = try std.fmt.allocPrint(r.a, fmt, args);
        return error.Invalid;
    }
};

/// Fields that must be there (no serde default).
fn required(comptime T: type, comptime name: []const u8) bool {
    const list: []const []const u8 = if (T == ManagedSession)
        &.{ "session_id", "pid", "cwd", "name", "launched_at" }
    else if (T == QueuedInput)
        &.{"text"}
    else if (T == p.SessionParent)
        &.{ "cwd", "session_id" }
    else if (T == Subtask)
        &.{ "access", "isolation" }
    else
        &.{};
    for (list) |n| if (std.mem.eql(u8, n, name)) return true;
    return false;
}

fn readValue(r: *Reading, comptime F: type, v: json.Value) ReadError!F {
    if (F == []const u8) return switch (v) {
        .string => |s| s,
        else => r.fail("invalid type: expected a string", .{}),
    };
    if (F == bool) return switch (v) {
        .bool => |b| b,
        else => r.fail("invalid type: expected a boolean", .{}),
    };
    if (F == i64) return int.fromJson(v) orelse r.fail("invalid type: expected an integer (a finite number is rounded)", .{});
    if (F == []const []const u8) {
        if (v != .array) return r.fail("invalid type: expected a sequence", .{});
        const out = try r.a.alloc([]const u8, v.array.items.len);
        for (v.array.items, out) |item, *o| o.* = try readValue(r, []const u8, item);
        return out;
    }
    switch (@typeInfo(F)) {
        .optional => |o| return if (v == .null) null else try readValue(r, o.child, v),
        .@"enum" => {
            if (v != .string) return r.fail("invalid type: expected a string", .{});
            return std.meta.stringToEnum(F, v.string) orelse r.fail("unknown variant `{s}`", .{v.string});
        },
        .@"struct" => {
            if (v != .object) return r.fail("invalid type: expected a map", .{});
            return readStruct(r, F, v.object);
        },
        else => @compileError("managed: cannot read " ++ @typeName(F)),
    }
}

fn hasRest(comptime T: type) bool {
    return @hasField(T, "rest");
}

/// The fields of T from `o`; what T does not have goes into `rest` (kept in order) or is ignored.
fn readStruct(r: *Reading, comptime T: type, o: json.Object) ReadError!T {
    @setEvalBranchQuota(20_000);
    const s = @typeInfo(T).@"struct";
    var out: T = undefined;
    var seen: [s.field_names.len]bool = @splat(false);
    if (comptime hasRest(T)) out.rest = .empty;
    entries: for (o.keys(), o.values()) |k, v| {
        inline for (s.field_names, s.field_types, 0..) |name, F, i| {
            if (comptime !skipped(T, name)) {
                if (std.mem.eql(u8, k, comptime camel(name))) {
                    @field(out, name) = try readValue(r, F, v);
                    seen[i] = true;
                    continue :entries;
                }
            }
        }
        if (comptime hasRest(T)) {
            try out.rest.put(r.a, k, v);
        } else if (T == p.SessionParent) {
            return r.fail("unknown field `{s}`", .{k});
        }
    }
    inline for (s.field_names, s.field_types, 0..) |name, F, i| {
        if (!seen[i] and !std.mem.eql(u8, name, "rest")) {
            if (comptime required(T, name)) return r.fail("missing field `{s}`", .{comptime camel(name)});
            @field(out, name) = comptime absent(F, T, name);
        }
    }
    return out;
}

fn skipped(comptime T: type, comptime name: []const u8) bool {
    if (std.mem.eql(u8, name, "rest")) return true;
    return T == ManagedSession and (std.mem.eql(u8, name, "terminal") or std.mem.eql(u8, name, "zellij"));
}

fn absent(comptime F: type, comptime T: type, comptime name: []const u8) F {
    _ = T;
    _ = name;
    return switch (@typeInfo(F)) {
        .optional => null,
        .bool => false,
        .int => 0,
        .pointer => "",
        .@"struct" => .{},
        .@"enum" => unreachable,
        else => @compileError("no default"),
    };
}

/// The fields in order, leaving out null, false bools (serde's is_false) and a default `switched`; then `rest`.
fn writeStruct(a: Allocator, comptime T: type, x: T) Allocator.Error!json.Value {
    @setEvalBranchQuota(20_000);
    var o: json.Object = .empty;
    const s = @typeInfo(T).@"struct";
    inline for (s.field_names, s.field_types) |name, F| {
        if (comptime !skipped(T, name)) {
            if (try writeField(a, F, @field(x, name))) |v| try o.put(a, comptime camel(name), v);
        }
    }
    if (comptime hasRest(T)) for (x.rest.keys(), x.rest.values()) |k, v| try o.put(a, k, v);
    return .{ .object = o };
}

fn writeField(a: Allocator, comptime F: type, x: F) Allocator.Error!?json.Value {
    if (F == []const u8) return .{ .string = x };
    if (F == bool) return if (x) .{ .bool = true } else null;
    if (F == i64) return .{ .int = x };
    if (F == Switched) return if (x.isDefault()) null else try writeStruct(a, Switched, x);
    switch (@typeInfo(F)) {
        .optional => |o| {
            const v = x orelse return null;
            // Some(false) of an Option<bool> is written.
            if (o.child == bool) return .{ .bool = v };
            if (o.child == []const []const u8) {
                var arr: json.Array = .empty;
                for (v) |s| try arr.append(a, .{ .string = s });
                return .{ .array = arr };
            }
            return try writeField(a, o.child, v);
        },
        .@"enum" => return .{ .string = @tagName(x) },
        .@"struct" => return try writeStruct(a, F, x),
        else => @compileError("managed: cannot write " ++ @typeName(F)),
    }
}

fn writeInputs(a: Allocator, list: []const QueuedInput) Allocator.Error!json.Value {
    var out: json.Array = .empty;
    for (list) |i| try out.append(a, try writeStruct(a, QueuedInput, i));
    return .{ .array = out };
}

/// The inputs saved in a part of a record, taken out of it. Null when one of them does not read (all are dropped).
fn takeInputs(a: Allocator, rest: *json.Object) Allocator.Error![]const QueuedInput {
    const v = (rest.fetchOrderedRemove(inputs_key) orelse return &.{}).value;
    if (v != .array) return &.{};
    var r: Reading = .{ .a = a };
    const out = try a.alloc(QueuedInput, v.array.items.len);
    for (v.array.items, out) |item, *o| {
        o.* = readValue(&r, QueuedInput, item) catch |e| switch (e) {
            error.Invalid => return &.{},
            error.OutOfMemory => return error.OutOfMemory,
        };
    }
    return out;
}

/// A saved record: `terminal`, or `zellijSession` for a session in zellij.
fn sessionOf(r: *Reading, v: json.Value) ReadError!ManagedSession {
    if (v != .object) return r.fail("a session is not an object", .{});
    var o = try v.object.clone(r.a);
    const z = if (o.fetchSwapRemove("zellijSession")) |e| e.value else null;
    const t = if (o.fetchSwapRemove("terminal")) |e| e.value else null;
    var terminal: []const u8 = "";
    var zellij = false;
    if (z != null and z.? == .string) {
        terminal = z.?.string;
        zellij = true;
    } else if (t != null and t.? == .string) {
        terminal = t.?.string;
    }
    var m = try readStruct(r, ManagedSession, o);
    m.terminal = terminal;
    m.zellij = zellij;
    return m;
}

/// Reads managed.json, into `a`. Null when there is none yet, or when it cannot be read (logged).
pub fn readSaved(a: Allocator, io: Io, file: []const u8) Allocator.Error!?[]ManagedSession {
    var why: Why = .{};
    return savedOf(a, io, file, &why) catch |e| switch (e) {
        error.Failed => {
            log("cannot read {s}; starting without the sessions it kept {s}", .{ file, why.text });
            return null;
        },
        error.OutOfMemory => return error.OutOfMemory,
    };
}

/// managed.json as read: none when there is none yet, or why it cannot be read.
fn savedOf(a: Allocator, io: Io, file: []const u8, why: *Why) error{ Failed, OutOfMemory }!?[]ManagedSession {
    const text = (fs.readFileIfExists(a, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(a, "{s}", .{try osError(a, e)}),
    }) orelse return null;
    if (!std.unicode.utf8ValidateSlice(text)) return why.fail(a, "stream did not contain valid UTF-8", .{});
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(a, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(a, "{f}", .{diag}),
    };
    if (v != .array) return why.fail(a, "not a list", .{});
    const out = try a.alloc(ManagedSession, v.array.items.len);
    for (v.array.items, out) |item, *o| {
        var r: Reading = .{ .a = a };
        o.* = sessionOf(&r, item) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Invalid => return why.fail(a, "{s}", .{r.why}),
        };
    }
    return out;
}

// ---- the sessions -------------------------------------------------------------------------------------------------

const Entry = struct {
    arena: Arena,
    m: ManagedSession,

    fn create(gpa: Allocator, m: ManagedSession) Allocator.Error!*Entry {
        const e = try gpa.create(Entry);
        errdefer gpa.destroy(e);
        e.arena = .init(gpa);
        errdefer e.arena.deinit();
        e.m = try clone(e.arena.allocator(), m);
        return e;
    }

    fn destroy(e: *Entry) void {
        const gpa = e.arena.child_allocator;
        e.arena.deinit();
        gpa.destroy(e);
    }
};

/// An input of a queue, with what it points to.
const Waiting = struct {
    arena: Arena,
    input: QueuedInput,

    fn init(gpa: Allocator, input: QueuedInput) Allocator.Error!Waiting {
        var arena: Arena = .init(gpa);
        errdefer arena.deinit();
        const copy = try clone(arena.allocator(), input);
        return .{ .arena = arena, .input = copy };
    }

    fn set(w: *Waiting, input: QueuedInput) Allocator.Error!void {
        const next = try init(w.arena.child_allocator, input);
        w.arena.deinit();
        w.* = next;
    }

    fn deinit(w: *Waiting) void {
        w.arena.deinit();
    }
};

const Queue = std.ArrayList(Waiting);

fn freeQueue(gpa: Allocator, q: *Queue) void {
    for (q.items) |*w| w.deinit();
    q.deinit(gpa);
}

/// The sessions Gasho started and the input waiting for each (ManagedSessions of managed.ts). Saving is the daemon's,
/// one write at a time, of the sessions as they are when it runs.
pub const ManagedSessions = struct {
    gpa: Allocator,
    file: []const u8,
    sessions: std.array_hash_map.String(*Entry) = .empty,
    queues: std.array_hash_map.String(Queue) = .empty,
    /// The input being typed into each session, if someone asked for it: off the queue, and still saved.
    typing: std.array_hash_map.String(Waiting) = .empty,
    /// Inputs read from the file and dropped as too old, until the screen is told.
    expired: std.array_hash_map.String(Queue) = .empty,

    pub fn init(gpa: Allocator, file: []const u8) Allocator.Error!ManagedSessions {
        return .{ .gpa = gpa, .file = try gpa.dupe(u8, file) };
    }

    pub fn deinit(s: *ManagedSessions) void {
        const gpa = s.gpa;
        for (s.sessions.keys(), s.sessions.values()) |k, e| {
            gpa.free(k);
            e.destroy();
        }
        s.sessions.deinit(gpa);
        for (s.queues.keys(), s.queues.values()) |k, *q| {
            gpa.free(k);
            freeQueue(gpa, q);
        }
        s.queues.deinit(gpa);
        for (s.typing.keys(), s.typing.values()) |k, *w| {
            gpa.free(k);
            w.deinit();
        }
        s.typing.deinit(gpa);
        for (s.expired.keys(), s.expired.values()) |k, *q| {
            gpa.free(k);
            freeQueue(gpa, q);
        }
        s.expired.deinit(gpa);
        gpa.free(s.file);
    }

    /// Puts `value` under `id` in a map with keys of its own; the value it replaced is returned.
    fn putKeyed(s: *ManagedSessions, map: anytype, id: []const u8, value: anytype) Allocator.Error!?@TypeOf(value) {
        const found = try map.getOrPut(s.gpa, id);
        if (found.found_existing) {
            const old = found.value_ptr.*;
            found.value_ptr.* = value;
            return old;
        }
        found.key_ptr.* = s.gpa.dupe(u8, id) catch |e| {
            _ = map.orderedRemove(id);
            return e;
        };
        found.value_ptr.* = value;
        return null;
    }

    /// Takes a key and its value out of a map with keys of its own; `keep` keeps the order of the rest.
    fn takeKeyed(s: *ManagedSessions, map: anytype, id: []const u8, comptime keep: bool) ?@TypeOf(map.values()[0]) {
        const e = (if (keep) map.fetchOrderedRemove(id) else map.fetchSwapRemove(id)) orelse return null;
        s.gpa.free(e.key);
        return e.value;
    }

    /// A session read from the file and kept: its saved inputs wait again.
    pub fn addLoaded(s: *ManagedSessions, record: ManagedSession) Allocator.Error!void {
        var scratch: Arena = .init(s.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        var m = try clone(a, record);
        // A hibernated session's inputs wait for it however long; so do those kept for one that has come back.
        const none: []const QueuedInput = &.{};
        const from_hibernated = if (m.hibernated) |*h| try takeInputs(a, &h.rest) else none;
        const from_woken = if (m.woken_from) |*h| try takeInputs(a, &h.rest) else none;
        var inputs = if (from_hibernated.len > 0) from_hibernated else from_woken;
        const running = try takeInputs(a, &m.rest);
        var expired: std.ArrayList(QueuedInput) = .empty;
        if (inputs.len == 0) {
            const now = util.nowMs();
            var fresh: std.ArrayList(QueuedInput) = .empty;
            for (running) |i| {
                if (i.saved_at != null and now -% i.saved_at.? > INPUT_EXPIRY_MS) try expired.append(a, i) else try fresh.append(a, i);
            }
            if (expired.items.len > 0) log("{s} ({s}): dropping {d} input(s) saved more than a day ago, not typed", .{ m.name, m.session_id, expired.items.len });
            inputs = fresh.items;
        }
        const id = m.session_id;
        if (expired.items.len > 0) {
            var q: Queue = .empty;
            errdefer freeQueue(s.gpa, &q);
            for (expired.items) |i| try q.append(s.gpa, try Waiting.init(s.gpa, i));
            if (try s.putKeyed(&s.expired, id, q)) |old| {
                var o = old;
                freeQueue(s.gpa, &o);
            }
        }
        try s.insert(m);
        if (inputs.len > 0) {
            var q: Queue = .empty;
            errdefer freeQueue(s.gpa, &q);
            for (inputs) |i| try q.append(s.gpa, try Waiting.init(s.gpa, i));
            if (try s.putKeyed(&s.queues, id, q)) |old| {
                var o = old;
                freeQueue(s.gpa, &o);
            }
        }
        s.recheckTyped(id);
    }

    fn insert(s: *ManagedSessions, m: ManagedSession) Allocator.Error!void {
        const e = try Entry.create(s.gpa, m);
        errdefer e.destroy();
        if (try s.putKeyed(&s.sessions, m.session_id, e)) |old| old.destroy();
    }

    /// The file's text: the sessions as they are now, with the inputs waiting for each until they are typed.
    pub fn savedText(s: *const ManagedSessions, a: Allocator) Allocator.Error![]const u8 {
        var scratch: Arena = .init(s.gpa);
        defer scratch.deinit();
        const t = scratch.allocator();
        var list: json.Array = .empty;
        for (s.sessions.values()) |e| {
            const m = e.m;
            const inputs = try s.inputsToSave(t, m.session_id);
            var v: json.Value = undefined;
            if (inputs.len == 0) {
                v = try m.saved(t, null);
            } else if (m.hibernated != null) {
                v = try m.saved(t, .{ .within = .hibernated, .list = inputs });
            } else if (m.woken_from != null and anyKept(inputs)) {
                v = try m.saved(t, .{ .within = .woken_from, .list = inputs });
            } else {
                v = try m.saved(t, .{ .within = .record, .list = inputs });
            }
            try list.append(t, v);
        }
        const text = try json.prettyAlloc(t, .{ .array = list });
        return std.fmt.allocPrint(a, "{s}\n", .{text});
    }

    fn anyKept(inputs: []const QueuedInput) bool {
        for (inputs) |i| if (i.kept_at != null) return true;
        return false;
    }

    /// The inputs waiting for a session that someone asked for, the one being typed first: those saved.
    fn inputsToSave(s: *const ManagedSessions, a: Allocator, session_id: []const u8) Allocator.Error![]const QueuedInput {
        var out: std.ArrayList(QueuedInput) = .empty;
        if (s.typing.get(session_id)) |w| if (!w.input.auto) try out.append(a, w.input);
        if (s.queues.get(session_id)) |q| for (q.items) |w| if (!w.input.auto) try out.append(a, w.input);
        return out.items;
    }

    /// Whether inputs kept for a session that has come back are still to be typed.
    pub fn hasKept(s: *const ManagedSessions, session_id: []const u8) bool {
        if (s.typing.get(session_id)) |w| if (!w.input.auto and w.input.kept_at != null) return true;
        if (s.queues.get(session_id)) |q| for (q.items) |w| if (!w.input.auto and w.input.kept_at != null) return true;
        return false;
    }

    /// Gasho lost sight of the session: the inputs it had begun to type are looked for in the transcript first.
    pub fn recheckTyped(s: *ManagedSessions, session_id: []const u8) void {
        const q = s.queues.getPtr(session_id) orelse return;
        for (q.items) |*w| if (w.input.typing_at != null) {
            w.input.recheck = true;
        };
    }

    /// The session has come back: what waits for it stays saved until it is typed. Whether anything does.
    pub fn keepWaiting(s: *ManagedSessions, session_id: []const u8) bool {
        const q = s.queues.getPtr(session_id) orelse return false;
        const now = util.nowMs();
        var any = false;
        for (q.items) |*w| {
            if (w.input.auto) continue;
            if (w.input.kept_at == null) w.input.kept_at = now;
            any = true;
        }
        return any;
    }

    /// The input taken with `next` is dealt with. Whether it was one saved, so that the file changes.
    pub fn typed(s: *ManagedSessions, session_id: []const u8) bool {
        var w = s.takeKeyed(&s.typing, session_id, false) orelse return false;
        w.deinit();
        return true;
    }

    pub fn has(s: *const ManagedSessions, session_id: []const u8) bool {
        return s.sessions.contains(session_id);
    }

    /// The record, pointing into the store: only while the caller's lock is held.
    pub fn get(s: *const ManagedSessions, session_id: []const u8) ?*const ManagedSession {
        return if (s.sessions.get(session_id)) |e| &e.m else null;
    }

    /// For changes in place (get_mut); new strings and `rest` entries go into `allocatorOf`.
    pub fn getPtr(s: *ManagedSessions, session_id: []const u8) ?*ManagedSession {
        return if (s.sessions.get(session_id)) |e| &e.m else null;
    }

    pub fn allocatorOf(s: *ManagedSessions, session_id: []const u8) ?Allocator {
        return if (s.sessions.get(session_id)) |e| e.arena.allocator() else null;
    }

    /// Puts a changed copy in place of the record of `session_id` (which keeps its place and id).
    pub fn replace(s: *ManagedSessions, session_id: []const u8, m: ManagedSession) Allocator.Error!void {
        const slot = s.sessions.getPtr(session_id) orelse return;
        const e = try Entry.create(s.gpa, m);
        slot.*.destroy();
        slot.* = e;
    }

    /// The session that runs in `terminal`.
    pub fn byTerminal(s: *const ManagedSessions, terminal: []const u8) ?*const ManagedSession {
        for (s.sessions.values()) |e| if (std.mem.eql(u8, e.m.terminal, terminal)) return &e.m;
        return null;
    }

    /// The session that runs under `session_id`, or that had it before /clear.
    pub fn find(s: *const ManagedSessions, session_id: []const u8) ?*const ManagedSession {
        if (s.get(session_id)) |m| return m;
        for (s.sessions.values()) |e| {
            if (e.m.previous_ids) |prev| for (prev) |x| if (std.mem.eql(u8, x, session_id)) return &e.m;
        }
        return null;
    }

    pub fn count(s: *const ManagedSessions) usize {
        return s.sessions.count();
    }

    /// The i-th session in order (`all()`).
    pub fn at(s: *const ManagedSessions, i: usize) *const ManagedSession {
        return &s.sessions.values()[i].m;
    }

    /// Copies of all the sessions, in order, into `a`.
    pub fn all(s: *const ManagedSessions, a: Allocator) Allocator.Error![]ManagedSession {
        const out = try a.alloc(ManagedSession, s.sessions.count());
        for (s.sessions.values(), out) |e, *o| o.* = try clone(a, e.m);
        return out;
    }

    pub fn add(s: *ManagedSessions, m: ManagedSession) Allocator.Error!void {
        try s.insert(m);
        // `m.session_id` may point at what was replaced: the key is the store's.
        const at_i = s.sessions.getIndex(m.session_id) orelse return;
        try s.claim(s.sessions.keys()[at_i]);
    }

    /// `id` is a session's own now (an earlier conversation opened again): a session that had it before /clear lets it
    /// go.
    fn claim(s: *ManagedSessions, id: []const u8) Allocator.Error!void {
        for (s.sessions.values()) |e| {
            const m = &e.m;
            if (std.mem.eql(u8, m.session_id, id)) continue;
            const prev = m.previous_ids orelse continue;
            if (!contains(prev, id)) continue;
            const a = e.arena.allocator();
            const kept = try without(a, prev, id);
            m.previous_ids = if (kept.len == 0) null else kept;
            const released = try latest(a, try without(a, m.released_ids orelse &.{}, id), id);
            m.released_ids = released;
        }
    }

    /// Whether a session kept here may still need the temporary folder of `id`.
    pub fn needsTmpOf(s: *const ManagedSessions, id: []const u8) bool {
        if (s.find(id) != null) return true;
        for (s.sessions.values()) |e| {
            if (e.m.fork_of) |f| if (std.mem.eql(u8, f, id)) return true;
            if (e.m.released_ids) |r| if (contains(r, id)) return true;
        }
        return false;
    }

    /// Whether the name changed.
    pub fn setName(s: *ManagedSessions, session_id: []const u8, name: []const u8) Allocator.Error!bool {
        const e = s.sessions.get(session_id) orelse return false;
        if (std.mem.eql(u8, e.m.name, name)) return false;
        e.m.name = try e.arena.allocator().dupe(u8, name);
        return true;
    }

    /// The session is named now, so it no longer takes a name from its first message. Whether it was still to.
    pub fn named(s: *ManagedSessions, session_id: []const u8) bool {
        const m = s.getPtr(session_id) orelse return false;
        if (!m.auto_name) return false;
        m.auto_name = false;
        return true;
    }

    /// Takes waiting inputs off the queue that `matches`, except one whose Enter was pressed already. Returns how many
    /// were taken off. `matches` is called with `context` and each input.
    pub fn dropWhere(s: *ManagedSessions, session_id: []const u8, context: anytype, comptime matches: fn (@TypeOf(context), QueuedInput) bool) usize {
        const q = s.queues.getPtr(session_id) orelse return 0;
        const before = q.items.len;
        var kept: usize = 0;
        for (q.items) |*w| {
            if (w.input.entered or !matches(context, w.input)) {
                q.items[kept] = w.*;
                kept += 1;
            } else w.deinit();
        }
        q.items.len = kept;
        return before - kept;
    }

    pub fn remove(s: *ManagedSessions, session_id: []const u8) void {
        // The id may be the one of the record removed: it is freed last.
        const e = s.takeKeyed(&s.sessions, session_id, true);
        defer if (e) |x| x.destroy();
        const id = if (e) |x| x.m.session_id else session_id;
        if (s.takeKeyed(&s.queues, id, false)) |old| {
            var q = old;
            freeQueue(s.gpa, &q);
        }
        if (s.takeKeyed(&s.typing, id, false)) |old| {
            var w = old;
            w.deinit();
        }
        if (s.takeKeyed(&s.expired, id, false)) |old| {
            var q = old;
            freeQueue(s.gpa, &q);
        }
    }

    /// The session goes on under the id `to`, with its waiting inputs.
    pub fn rekey(s: *ManagedSessions, from: []const u8, to: []const u8) Allocator.Error!bool {
        if (s.sessions.contains(to)) return false;
        if (!s.sessions.contains(from)) return false;
        var scratch: Arena = .init(s.gpa);
        defer scratch.deinit();
        // `from` and `to` may point into the record.
        const old_id = try scratch.allocator().dupe(u8, from);
        const new_id = try scratch.allocator().dupe(u8, to);
        const e = s.takeKeyed(&s.sessions, old_id, true).?;
        errdefer e.destroy();
        const a = e.arena.allocator();
        // Back to an earlier conversation (/resume): that id is the session's again, not an earlier one.
        const prev = try without(a, e.m.previous_ids orelse &.{}, new_id);
        e.m.previous_ids = try latest(a, prev, try a.dupe(u8, old_id));
        e.m.session_id = try a.dupe(u8, new_id);
        _ = try s.putKeyed(&s.sessions, new_id, e);
        try s.claim(new_id);
        if (s.takeKeyed(&s.queues, old_id, false)) |q| _ = try s.putKeyed(&s.queues, new_id, q);
        if (s.takeKeyed(&s.typing, old_id, false)) |w| _ = try s.putKeyed(&s.typing, new_id, w);
        if (s.takeKeyed(&s.expired, old_id, false)) |q| _ = try s.putKeyed(&s.expired, new_id, q);
        return true;
    }

    /// The inputs dropped as too old when the session was read from the file, taken to tell the screen once.
    pub fn takeExpired(s: *ManagedSessions, a: Allocator, session_id: []const u8) Allocator.Error![]const QueuedInput {
        var q = s.takeKeyed(&s.expired, session_id, false) orelse return &.{};
        defer freeQueue(s.gpa, &q);
        const out = try a.alloc(QueuedInput, q.items.len);
        for (q.items, out) |w, *o| o.* = try clone(a, w.input);
        return out;
    }

    fn queueOf(s: *ManagedSessions, session_id: []const u8) Allocator.Error!*Queue {
        const found = try s.queues.getOrPut(s.gpa, session_id);
        if (!found.found_existing) {
            found.value_ptr.* = .empty;
            found.key_ptr.* = s.gpa.dupe(u8, session_id) catch |e| {
                _ = s.queues.orderedRemove(session_id);
                return e;
            };
        }
        return found.value_ptr;
    }

    /// Puts an input at the end of the queue (copied). Returns how many wait.
    pub fn enqueue(s: *ManagedSessions, session_id: []const u8, input: QueuedInput) Allocator.Error!usize {
        var i = input;
        if (!i.auto and i.saved_at == null) i.saved_at = util.nowMs();
        const q = try s.queueOf(session_id);
        var w = try Waiting.init(s.gpa, i);
        errdefer w.deinit();
        try q.append(s.gpa, w);
        return q.items.len;
    }

    /// Where the input to type next waits (null: none). While Claude works (`busy`), it is the first one not
    /// gasho-daemon's own, and only if it may be typed then and is not to be looked for in the transcript first.
    pub fn nextAt(s: *const ManagedSessions, session_id: []const u8, busy: bool) ?usize {
        const q = s.queues.get(session_id) orelse return null;
        if (!busy) return if (q.items.len > 0) 0 else null;
        for (q.items, 0..) |w, i| {
            if (w.input.auto) continue;
            return if (w.input.while_busy and !w.input.recheck) i else null;
        }
        return null;
    }

    /// Takes the input to type next off the queue (see `nextAt`), a copy in `a`.
    pub fn next(s: *ManagedSessions, a: Allocator, session_id: []const u8, busy: bool) Allocator.Error!?QueuedInput {
        const i = s.nextAt(session_id, busy) orelse return null;
        const q = s.queues.getPtr(session_id) orelse return null;
        const item = try clone(a, q.items[i].input);
        if (!item.auto) {
            var w = try Waiting.init(s.gpa, item);
            errdefer w.deinit();
            if (try s.putKeyed(&s.typing, session_id, w)) |old| {
                var o = old;
                o.deinit();
            }
        }
        var taken = q.orderedRemove(i);
        taken.deinit();
        return item;
    }

    /// The input being typed has changed (marked as begun, or to be typed from the start): it is saved so.
    pub fn typingAs(s: *ManagedSessions, session_id: []const u8, input: QueuedInput) Allocator.Error!void {
        if (s.typing.getPtr(session_id)) |w| try w.set(input);
    }

    /// Puts an input back at the front, e.g. when sending it failed (copied).
    pub fn unshift(s: *ManagedSessions, session_id: []const u8, input: QueuedInput) Allocator.Error!void {
        var w = try Waiting.init(s.gpa, input);
        errdefer w.deinit();
        if (s.takeKeyed(&s.typing, session_id, false)) |old| {
            var o = old;
            o.deinit();
        }
        const q = try s.queueOf(session_id);
        try q.insert(s.gpa, 0, w);
    }

    pub fn pending(s: *const ManagedSessions, session_id: []const u8) usize {
        return if (s.queues.get(session_id)) |q| q.items.len else 0;
    }

    /// The input that is sent next, without taking it off the queue: change only its flags and numbers (peek_mut).
    pub fn peekPtr(s: *ManagedSessions, session_id: []const u8) ?*QueuedInput {
        const q = s.queues.getPtr(session_id) orelse return null;
        return if (q.items.len > 0) &q.items[0].input else null;
    }

    /// None of the inputs waiting asks for the orchestration tools any more.
    pub fn askNoOrchestration(s: *ManagedSessions, session_id: []const u8) void {
        const q = s.queues.getPtr(session_id) orelse return;
        for (q.items) |*w| w.input.orchestration = false;
    }

    /// The i-th input waiting, pointing into the store (only while the caller's lock is held).
    pub fn waitingAt(s: *const ManagedSessions, session_id: []const u8, i: usize) *const QueuedInput {
        return &s.queues.getPtr(session_id).?.items[i].input;
    }

    /// The inputs waiting, the next first, copied into `a`.
    pub fn waiting(s: *const ManagedSessions, a: Allocator, session_id: []const u8) Allocator.Error![]QueuedInput {
        const q = s.queues.get(session_id) orelse return &.{};
        const out = try a.alloc(QueuedInput, q.items.len);
        for (q.items, out) |w, *o| o.* = try clone(a, w.input);
        return out;
    }

    /// The inputs waiting that someone asked for (not gasho-daemon's own).
    pub fn pendingInputs(s: *const ManagedSessions, session_id: []const u8) usize {
        const q = s.queues.get(session_id) orelse return 0;
        var n: usize = 0;
        for (q.items) |w| {
            if (!w.input.auto) n += 1;
        }
        return n;
    }
};

fn contains(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

fn without(a: Allocator, list: []const []const u8, x: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (list) |y| if (!std.mem.eql(u8, x, y)) try out.append(a, y);
    return out.items;
}

/// `list` and then `x`, keeping only the latest MAX_PREVIOUS_IDS.
fn latest(a: Allocator, list: []const []const u8, x: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    try out.appendSlice(a, list);
    try out.append(a, try a.dupe(u8, x));
    return out.items[out.items.len -| MAX_PREVIOUS_IDS..];
}

// ---- what may be typed --------------------------------------------------------------------------------------------

/// Claude Code's commands that open a panel in its terminal and wait there for the person.
pub const PANEL_COMMANDS = [19][]const u8{
    "help",   "status",        "permissions",      "allowed-tools", "theme", "memory", "hooks", "rewind",  "checkpoint", "undo",
    "skills", "release-notes", "privacy-settings", "feedback",      "ide",   "mobile", "ios",   "android", "workflows",
};

/// …and those that open one only when nothing follows them.
pub const BARE_PANEL_COMMANDS = [8][]const u8{
    "config", "settings", "mcp", "plugin", "plugins", "marketplace", "export", "add-dir",
};

fn lower(a: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const c: ?u21 = if (i + n <= s.len) std.unicode.utf8Decode(s[i..][0..n]) catch null else null;
        if (c) |cp| {
            // U+0130 is the one char whose lowercase is two.
            if (cp == 0x130) {
                try out.appendSlice(a, "i\u{307}");
            } else {
                var buf: [4]u8 = undefined;
                const len = std.unicode.utf8Encode(@intCast(gs_char_lower(cp)), &buf) catch unreachable;
                try out.appendSlice(a, buf[0..len]);
            }
            i += n;
        } else {
            try out.append(a, s[i]);
            i += 1;
        }
    }
    return out.items;
}

/// The first word of `s` (without white space) and what follows the white space char after it.
fn splitWhite(s: []const u8) struct { []const u8, []const u8 } {
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const end = @min(i + n, s.len);
        if (screen.trimStartWhite(s[i..end]).len == 0) return .{ s[0..i], s[end..] };
        i = end;
    }
    return .{ s, "" };
}

/// `split_whitespace`.
fn words(a: Allocator, s: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var rest = screen.trimStartWhite(s);
    while (rest.len > 0) {
        const word, const after = splitWhite(rest);
        try out.append(a, word);
        rest = screen.trimStartWhite(after);
    }
    return out.items;
}

/// Why Gasho does not type a command, or null when the text can be sent (the reason is shown over the prompt box).
pub fn refusedCommand(a: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    const trimmed = screen.trimStartWhite(text);
    if (trimmed.len == 0 or trimmed[0] != '/') return null;
    const name_raw, const args_raw = splitWhite(trimmed[1..]);
    const name = try lower(a, name_raw);
    var args: std.ArrayList([]const u8) = .empty;
    for (try words(a, args_raw)) |w| try args.append(a, try lower(a, w));
    const eql = struct {
        fn f(x: []const u8, y: []const u8) bool {
            return std.mem.eql(u8, x, y);
        }
    }.f;
    const ultracode = args.items.len == 2 and eql(args.items[0], "ultracode") and (eql(args.items[1], "on") or eql(args.items[1], "off"));
    const instead: []const u8 = if (eql(name, "model"))
        "入力欄のモデルの選択で切り替えてください。"
    else if (eql(name, "effort") and !ultracode)
        "入力欄の Effort のボタンで切り替えてください。"
    else if (eql(name, "fast"))
        "入力欄のツールのボタンで切り替えてください。"
    else if (eql(name, "resume") or eql(name, "continue"))
        // With an id, too: Gasho has not been checked to follow the session through a conversation opened in it.
        "Gasho の過去の会話から開いてください。"
    else if (eql(name, "usage") or eql(name, "cost") or eql(name, "stats"))
        "使用量は、セッションの画面のいちばん下の行で見てください。"
    else if (contains(&PANEL_COMMANDS, name))
        "ターミナルで送ってください。"
    else if (args.items.len == 0 and contains(&BARE_PANEL_COMMANDS, name))
        return try std.fmt.allocPrint(a, "引数の無い /{s} は Gasho から送れません。引数を付けるか、ターミナルで送ってください。", .{name})
    else
        return null;
    return try std.fmt.allocPrint(a, "/{s} は Gasho から送れません。{s}", .{ name, instead });
}

/// Why an input in Claude Code's shell mode ("!" and a command, `body` trimmed) cannot be typed, or null.
pub fn shellInputProblem(body: []const u8, files: usize) ?[]const u8 {
    if (body.len == 0 or body[0] != '!') return null;
    if (screen.trimWhite(body[1..]).len == 0) return "「!」のあとに、実行するコマンドを入れてください。";
    if (files > 0) return "シェルのコマンド（「!」で始まる入力）には、ファイルを添付できません。";
    return null;
}

/// A file name that is safe on disk and in an `@path` mention: letters (any script), digits, dot, dash and underscore;
/// everything else becomes "_". The end of the name (with its extension) is kept when it is long.
pub fn safeFileName(a: Allocator, name: []const u8) Allocator.Error![]const u8 {
    const slash = std.mem.findLastAny(u8, name, "\\/");
    const base = if (slash) |i| name[i + 1 ..] else name;
    var len: usize = 0;
    const nfc = gs_nfc(base.ptr, base.len, &len);
    const composed = if (nfc) |ptr| try a.dupe(u8, ptr[0..len]) else base;
    if (nfc) |ptr| gs_free(ptr, len);
    const cleaned_all = try regex.of(r_unsafe).replaceAll(a, composed, "_");
    var cleaned: []const u8 = cleaned_all;
    while (cleaned.len > 0 and (cleaned[0] == '.' or cleaned[0] == '_')) cleaned = cleaned[1..];
    // The last 100 UTF-16 units, as `slice(-100)` takes them.
    var start = cleaned.len;
    var units: usize = 0;
    while (start > 0) {
        var at = start - 1;
        while (at > 0 and cleaned[at] & 0xc0 == 0x80) at -= 1;
        const w: usize = if (cleaned[at] >= 0xf0) 2 else 1;
        if (units + w > 100) break;
        units += w;
        start = at;
    }
    const out = cleaned[start..];
    return if (out.len == 0) "file" else try a.dupe(u8, out);
}

const r_unsafe = "[^\\p{L}\\p{N}._-]+";

/// Whether `s` has a control character (Unicode Cc).
fn hasControl(s: []const u8) bool {
    var i: usize = 0;
    while (i < s.len) {
        const b = s[i];
        if (b < 0x20 or b == 0x7f) return true;
        if (b == 0xc2 and i + 1 < s.len and s[i + 1] >= 0x80 and s[i + 1] <= 0x9f) return true;
        i += 1;
    }
    return false;
}

/// Checks a session's name for Gasho and for Claude Code's /rename. Returns the name without spaces around it.
pub fn sessionName(a: Allocator, name: []const u8, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
    const trimmed = screen.trimWhite(name);
    if (trimmed.len == 0) return why.fail(a, "名前を入れてください。", .{});
    if (util.jsLen(trimmed) > MAX_SESSION_NAME) return why.fail(a, "名前は{d}文字までです。", .{MAX_SESSION_NAME});
    if (hasControl(trimmed)) return why.fail(a, "名前に改行や制御文字は使えません。", .{});
    return trimmed;
}

/// The name of a fork, when none is given.
pub fn forkName(a: Allocator, of: []const u8) Allocator.Error![]const u8 {
    return nameWith(a, of, " のフォーク");
}

/// The name of the session that goes on with the work of `of`: once, however often it is handed on.
pub fn handoffName(a: Allocator, of: []const u8) Allocator.Error![]const u8 {
    const suffix = " の引き継ぎ";
    return nameWith(a, if (std.mem.endsWith(u8, of, suffix)) of[0 .. of.len - suffix.len] else of, suffix);
}

fn nameWith(a: Allocator, of: []const u8, suffix: []const u8) Allocator.Error![]const u8 {
    const room = MAX_SESSION_NAME - util.jsLen(suffix);
    var units: usize = 0;
    var end: usize = 0;
    while (end < of.len) {
        const n = std.unicode.utf8ByteSequenceLength(of[end]) catch 1;
        const next_end = @min(end + n, of.len);
        const w = util.jsLen(of[end..next_end]);
        if (units + w > room) break;
        units += w;
        end = next_end;
    }
    return std.fmt.allocPrint(a, "{s}{s}", .{ screen.trimEndWhite(of[0..end]), suffix });
}

/// What renames a session in Claude Code (and its Remote Control session).
pub fn renameCommand(a: Allocator, name: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "/rename {s}", .{name});
}

/// Whether an input is a /rename (or its alias /name).
pub fn isRename(text: []const u8) bool {
    const t = screen.trimStartWhite(text);
    for ([_][]const u8{ "/rename", "/name" }) |c| {
        if (!std.mem.startsWith(u8, t, c)) continue;
        const rest = t[c.len..];
        if (rest.len == 0 or screen.trimStartWhite(rest).len < rest.len) return true;
    }
    return false;
}

// ---- ids, names and processes ---------------------------------------------------------------------------------------

/// A few random bytes, as hex.
pub fn randomHex(a: Allocator, io: Io, bytes: usize) Allocator.Error![]const u8 {
    const buf = try a.alloc(u8, bytes);
    io.random(buf);
    const out = try a.alloc(u8, bytes * 2);
    const digits = "0123456789abcdef";
    for (buf, 0..) |b, i| {
        out[2 * i] = digits[b >> 4];
        out[2 * i + 1] = digits[b & 0xf];
    }
    return out;
}

/// A random UUID (version 4), as `crypto.randomUUID()` gives.
pub const randomUuid = @import("permissions.zig").randomUuid;

/// The name of a new session's terminal: "gasho-", the start of `label` in lowercase letters and digits, and a random
/// suffix.
pub fn terminalName(a: Allocator, io: Io, label: []const u8, suffix: ?[]const u8) Allocator.Error![]const u8 {
    var slug: std.ArrayList(u8) = .empty;
    var dash = false;
    for (try lower(a, label)) |c| {
        // Each byte of a character that is not kept writes at most the one dash.
        if ((c >= 'a' and c <= 'z') or (c >= '0' and c <= '9')) {
            try slug.append(a, c);
            dash = false;
        } else if (!dash) {
            try slug.append(a, '-');
            dash = true;
        }
    }
    var s: []const u8 = std.mem.trim(u8, slug.items, "-");
    s = s[0..@min(s.len, 24)];
    const tail = suffix orelse try randomHex(a, io, 2);
    return std.fmt.allocPrint(a, "gasho-{s}-{s}", .{ if (s.len == 0) "session" else s, tail });
}

/// Whether a process runs (`process.kill(pid, 0)`).
pub fn isAlive(pid: i64) bool {
    const small = std.math.cast(proc.Pid, pid) orelse return false;
    return proc.alive(small);
}

/// Sends a signal to a process; nothing happens if it has ended.
pub fn signal(pid: i64, sig: std.c.SIG) void {
    const small = std.math.cast(proc.Pid, pid) orelse return;
    if (small > 0) _ = std.c.kill(small, sig);
}

test {
    _ = @import("managed_test.zig");
}
