// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Work that Claude started in the background (transcript.rs): followed through the transcript, and whether Claude
//! Code's own state says it may still run.

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const text_of = @import("transcript_text.zig");

const Task = p.BackgroundTask;
const Kind = p.BackgroundTaskKind;

/// The tools whose calls can start work that runs in the background, and what that work is.
fn backgroundKind(tool: []const u8) ?Kind {
    const table = [_]struct { []const u8, Kind }{
        .{ "Bash", .shell },  .{ "PowerShell", .shell }, .{ "Monitor", .monitor },
        .{ "Agent", .agent }, .{ "Task", .agent },       .{ "Workflow", .workflow },
    };
    for (table) |t| {
        if (std.mem.eql(u8, t[0], tool)) return t[1];
    }
    return null;
}

/// Tools that stop background work by its id: TaskStop, and KillShell and KillBash before it.
fn isStopTool(name: []const u8) bool {
    for ([_][]const u8{ "TaskStop", "KillShell", "KillBash" }) |t| {
        if (std.mem.eql(u8, t, name)) return true;
    }
    return false;
}

/// `[\w-]+` at the start of `s`.
fn idAt(s: []const u8) ?[]const u8 {
    var n: usize = 0;
    while (n < s.len and (js.isWord(s[n]) or s[n] == '-')) n += 1;
    return if (n > 0) s[0..n] else null;
}

fn after(s: []const u8, prefix: []const u8) ?[]const u8 {
    return if (std.mem.startsWith(u8, s, prefix)) s[prefix.len..] else null;
}

/// The id that the result of a call names, for a record whose result Claude Code did not keep apart.
fn startedId(kind: Kind, text: []const u8) ?[]const u8 {
    switch (kind) {
        .shell => {
            const rest = after(text, "Command ") orelse return null;
            for ([_][]const u8{
                "running in background with ID: ",
                "was manually backgrounded by user with ID: ",
                "was moved to the background (ID: ",
            }) |prefix| {
                if (after(rest, prefix)) |r| return idAt(r);
            }
            return null;
        },
        .monitor => return idAt(after(text, "Monitor started (task ") orelse return null),
        .agent => {
            const rest = after(text, "Async agent launched") orelse return null;
            var from: usize = 0;
            while (std.mem.findPos(u8, rest, from, "agentId: ")) |i| : (from = i + 1) {
                // \b before "agentId": the text before it ends with "launched" when it comes at once.
                if (i > 0 and !js.isWord(rest[i - 1])) {
                    if (idAt(rest[i + "agentId: ".len ..])) |id| return id;
                }
            }
            return null;
        },
        .workflow => return idAt(after(text, "Workflow launched in background. Task ID: ") orelse return null),
        .unrecognized => return null,
    }
}

/// `<task-id>\s*([^<\s]+)\s*</task-id>`.
fn taskId(notice: []const u8) ?[]const u8 {
    var from: usize = 0;
    while (std.mem.findPos(u8, notice, from, "<task-id>")) |at| {
        const start = at + "<task-id>".len;
        const rest = js.trimStart(notice[start..]);
        var n: usize = 0;
        while (n < rest.len and rest[n] != '<') {
            const len: usize = std.unicode.utf8ByteSequenceLength(rest[n]) catch 1;
            const end = @min(n + len, rest.len);
            if (js.trimStart(rest[n..end]).len == 0) break;
            n = end;
        }
        if (n > 0 and std.mem.startsWith(u8, js.trimStart(rest[n..]), "</task-id>")) return rest[0..n];
        from = start;
    }
    return null;
}

/// `<status>\s*(?:completed|failed|killed|stopped)\s*</status>`, or `<event>\s*\[Monitor expired`: a monitor that timed
/// out says so only in an event, without a status.
fn taskEnded(notice: []const u8) bool {
    var from: usize = 0;
    while (std.mem.findPos(u8, notice, from, "<status>")) |at| {
        const start = at + "<status>".len;
        const rest = js.trimStart(notice[start..]);
        for ([_][]const u8{ "completed", "failed", "killed", "stopped" }) |w| {
            if (after(rest, w)) |r| {
                if (std.mem.startsWith(u8, js.trimStart(r), "</status>")) return true;
                break;
            }
        }
        from = start;
    }
    from = 0;
    while (std.mem.findPos(u8, notice, from, "<event>")) |at| {
        from = at + "<event>".len;
        if (std.mem.startsWith(u8, js.trimStart(notice[from..]), "[Monitor expired")) return true;
    }
    return false;
}

/// The ids of ended work that are remembered: a notice can be recorded before the result that started the work.
const MAX_ENDED = 1000;
pub const MAX_TASK_TITLE = 200;
pub const MAX_TASK_COMMAND = 1000;

/// The first line of a text, clipped; null when it has none.
pub fn firstLine(arena: Allocator, v: ?json.Value, max: usize) Allocator.Error!?[]const u8 {
    const s = json.Value.asString(v) orelse return null;
    const t = js.trim(s);
    const line = js.trim(t[0 .. std.mem.findScalar(u8, t, '\n') orelse t.len]);
    if (line.len == 0) return null;
    return try util.clip(arena, line, max);
}

/// The command a shell or a monitor runs (a monitor can watch a WebSocket instead).
pub fn firstCommand(arena: Allocator, input: json.Value) Allocator.Error!?[]const u8 {
    if (json.Value.asString(input.get("command"))) |c| {
        if (js.trim(c).len != 0) return try util.clip(arena, js.trim(c), MAX_TASK_COMMAND);
    }
    const ws = input.get("ws") orelse return null;
    const url = json.Value.asString(ws.get("url")) orelse return null;
    return try util.clip(arena, url, MAX_TASK_COMMAND);
}

/// A workflow's name: the saved workflow it runs, or the name in its script's `meta`
/// (``\bname\s*:\s*["'`]([^"'`\n]+)["'`]``).
fn workflowName(arena: Allocator, input: json.Value) Allocator.Error!?[]const u8 {
    if (try firstLine(arena, input.get("name"), MAX_TASK_TITLE)) |n| return n;
    const script = json.Value.asString(input.get("script")) orelse "";
    const quotes = "\"'`";
    var from: usize = 0;
    while (std.mem.findPos(u8, script, from, "name")) |i| {
        from = i + 1;
        if (i > 0 and js.isWord(script[i - 1])) continue;
        var rest = js.trimStart(script[i + 4 ..]);
        rest = after(rest, ":") orelse continue;
        rest = js.trimStart(rest);
        if (rest.len == 0 or std.mem.findScalar(u8, quotes, rest[0]) == null) continue;
        rest = rest[1..];
        const n = std.mem.findAny(u8, rest, quotes ++ "\n") orelse rest.len;
        if (n > 0 and n < rest.len and rest[n] != '\n') {
            return firstLine(arena, .{ .string = rest[0..n] }, MAX_TASK_TITLE);
        }
    }
    return null;
}

/// A call that can start or stop background work, while its result is not there.
const Call = struct {
    arena: std.heap.ArenaAllocator.State,
    name: []const u8,
    input: json.Value,
    at: ?i64,
};

/// Work that Claude started in the background, followed through the transcript: the tool call that can start some (Bash
/// or PowerShell with `run_in_background`, or moved there later; Monitor; Agent; Workflow), its result that names the
/// work it started, and Claude Code's notice when that work has ended (or the result of a TaskStop for it). Work whose
/// end is not recorded may still run; whether it does is Claude Code's to say (see mayRun).
///
/// It owns what it holds (`gpa` is the same for every call).
pub const BackgroundTasks = struct {
    /// Keyed by the task's id (the same memory), in the order they started.
    started: std.array_hash_map.String(Task) = .empty,
    calls: std.array_hash_map.String(Call) = .empty,
    ended: std.array_hash_map.String(void) = .empty,

    pub fn deinit(b: *BackgroundTasks, gpa: Allocator) void {
        for (b.started.values()) |t| freeTask(gpa, t);
        b.started.deinit(gpa);
        for (b.calls.keys(), b.calls.values()) |k, c| {
            gpa.free(k);
            c.arena.promote(gpa).deinit();
        }
        b.calls.deinit(gpa);
        for (b.ended.keys()) |k| gpa.free(k);
        b.ended.deinit(gpa);
        b.* = .{};
    }

    /// What was started and has no end recorded, in the order it started, without copying: the strings are good until
    /// the next change.
    pub fn items(b: *const BackgroundTasks) []const Task {
        return b.started.values();
    }

    /// As `items`, copied into `arena` (to use outside the lock).
    pub fn list(b: *const BackgroundTasks, arena: Allocator) Allocator.Error![]Task {
        const out = try arena.alloc(Task, b.started.count());
        for (out, b.started.values()) |*o, t| o.* = try copyTask(arena, t);
        return out;
    }

    /// A call of Claude's tools (main conversation only). `input` is copied.
    pub fn call(b: *BackgroundTasks, gpa: Allocator, id: ?[]const u8, name: []const u8, input: ?json.Value, at: ?i64) Allocator.Error!void {
        const call_id = id orelse return;
        if (call_id.len == 0) return;
        if (backgroundKind(name) == null and !isStopTool(name)) return;
        var arena: std.heap.ArenaAllocator = .init(gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        const kept: json.Value = if (input != null and input.? == .object) try cloneValue(a, input.?) else json.empty_object;
        const owned_name = try a.dupe(u8, name);
        try b.calls.ensureUnusedCapacity(gpa, 1);
        if (b.calls.getPtr(call_id)) |known| {
            known.arena.promote(gpa).deinit();
            known.* = .{ .arena = arena.state, .name = owned_name, .input = kept, .at = at };
        } else {
            const key = try gpa.dupe(u8, call_id);
            b.calls.putAssumeCapacity(key, .{ .arena = arena.state, .name = owned_name, .input = kept, .at = at });
        }
    }

    /// The result of a call: `kept` is what Claude Code kept about it (the record's `toolUseResult`, when the record
    /// holds only this result), `text` what Claude read.
    pub fn result(
        b: *BackgroundTasks,
        gpa: Allocator,
        tool_use_id: ?[]const u8,
        kept: ?json.Value,
        text: []const u8,
        is_error: bool,
        at: ?i64,
    ) Allocator.Error!void {
        const id_of_call = tool_use_id orelse return;
        if (id_of_call.len == 0) return;
        const removed = b.calls.fetchOrderedRemove(id_of_call) orelse return;
        gpa.free(removed.key);
        const c = removed.value;
        var arena = c.arena.promote(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        if (is_error) return;
        const r: json.Value = if (kept != null and kept.? == .object) kept.? else json.empty_object;
        const r_empty = if (kept) |k| switch (k) {
            .object => |o| o.count() == 0,
            .array => |x| x.items.len == 0,
            else => true,
        } else true;
        if (isStopTool(c.name)) {
            const id = json.Value.asString(c.input.get("task_id")) orelse
                json.Value.asString(c.input.get("shell_id")) orelse json.Value.asString(r.get("task_id"));
            if (id) |i| {
                if (i.len != 0) try b.end(gpa, i);
            }
            return;
        }
        const kind = backgroundKind(c.name) orelse return;
        var found: ?[]const u8 = switch (kind) {
            .shell => json.Value.asString(r.get("backgroundTaskId")),
            .agent => if (std.mem.eql(u8, json.Value.asString(r.get("status")) orelse "", "async_launched"))
                json.Value.asString(r.get("agentId"))
            else
                null,
            else => json.Value.asString(r.get("taskId")),
        };
        if ((found == null or found.?.len == 0) and r_empty) found = startedId(kind, js.trim(text));
        const id = found orelse return;
        if (id.len == 0 or b.ended.contains(id)) return;
        const command = if (kind == .shell or kind == .monitor) try firstCommand(a, c.input) else null;
        const title = try firstLine(a, c.input.get("description"), MAX_TASK_TITLE) orelse
            (if (kind == .workflow) try workflowName(a, c.input) else null) orelse
            try firstLine(a, if (command) |x| json.Value{ .string = x } else null, MAX_TASK_TITLE) orelse
            try firstLine(a, c.input.get("subagent_type"), MAX_TASK_TITLE) orelse
            c.name;
        try b.started.ensureUnusedCapacity(gpa, 1);
        const task = try copyTask(gpa, .{ .id = id, .kind = kind, .title = title, .command = command, .started_at = c.at orelse at });
        const slot = b.started.getOrPutAssumeCapacity(task.id);
        if (slot.found_existing) freeTask(gpa, slot.value_ptr.*);
        slot.key_ptr.* = task.id;
        slot.value_ptr.* = task;
    }

    /// Takes as ended the work that `running` says no longer runs (see mayRun).
    pub fn settle(
        b: *BackgroundTasks,
        gpa: Allocator,
        context: anytype,
        comptime running: fn (@TypeOf(context), Task) bool,
    ) Allocator.Error!void {
        var i: usize = 0;
        while (i < b.started.count()) {
            const t = b.started.values()[i];
            if (running(context, t)) {
                i += 1;
            } else {
                try b.end(gpa, t.id);
            }
        }
    }

    /// A text that may hold Claude Code's notices about background work (a queued or delivered message).
    pub fn notices(b: *BackgroundTasks, gpa: Allocator, text: []const u8) Allocator.Error!void {
        if (std.mem.find(u8, text, "<task-notification>") == null) return;
        var it: text_of.Notices = .{ .text = text };
        while (it.next()) |n| {
            const notice = text[n.start..n.end];
            if (taskId(notice)) |id| {
                if (taskEnded(notice)) try b.end(gpa, id);
            }
        }
    }

    fn end(b: *BackgroundTasks, gpa: Allocator, id: []const u8) Allocator.Error!void {
        // Remembered first: `id` may be the started task's own.
        try b.ended.ensureUnusedCapacity(gpa, 1);
        if (!b.ended.contains(id)) b.ended.putAssumeCapacity(try gpa.dupe(u8, id), {});
        if (b.started.fetchOrderedRemove(id)) |kv| freeTask(gpa, kv.value);
        if (b.ended.count() > MAX_ENDED) {
            const oldest = b.ended.keys()[0];
            b.ended.orderedRemoveAt(0);
            gpa.free(oldest);
        }
    }
};

fn copyTask(a: Allocator, t: Task) Allocator.Error!Task {
    const id = try a.dupe(u8, t.id);
    errdefer a.free(id);
    const title = try a.dupe(u8, t.title);
    errdefer a.free(title);
    const command = if (t.command) |c| try a.dupe(u8, c) else null;
    return .{ .id = id, .kind = t.kind, .title = title, .command = command, .started_at = t.started_at };
}

fn freeTask(gpa: Allocator, t: Task) void {
    gpa.free(t.id);
    gpa.free(t.title);
    if (t.command) |c| gpa.free(c);
}

/// A copy of a JSON value, all of it in `a` (an arena).
pub fn cloneValue(a: Allocator, v: json.Value) Allocator.Error!json.Value {
    switch (v) {
        .string => |s| return .{ .string = try a.dupe(u8, s) },
        .array => |arr| {
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(a, arr.items.len);
            for (arr.items) |x| out.appendAssumeCapacity(try cloneValue(a, x));
            return .{ .array = out };
        },
        .object => |o| {
            var out: json.Object = .empty;
            try out.ensureTotalCapacity(a, o.count());
            for (o.keys(), o.values()) |k, x| out.putAssumeCapacity(try a.dupe(u8, k), try cloneValue(a, x));
            return .{ .object = out };
        },
        else => return v,
    }
}

/// Claude Code's own state of a session (its registry's status, else its list's), and when it was written.
pub const ClaudeState = struct {
    status: ?[]const u8 = null,
    at: ?f64 = null,

    pub fn eql(a: ClaudeState, b: ClaudeState) bool {
        const status_same = if (a.status) |x| b.status != null and std.mem.eql(u8, x, b.status.?) else b.status == null;
        return status_same and a.at == b.at;
    }
};

/// Whether background work that a session's transcript started and has not seen end may still run, as far as Claude
/// Code's own state says: "idle" means that nothing runs in the background, "shell" that only shells and monitors do.
/// That state says nothing of work started after Claude Code wrote it. Work started before the session's Claude Code
/// (a conversation resumed or forked) ended with the Claude Code that ran it (mayRun of sessions.ts).
pub fn mayRun(task: Task, claude: ClaudeState, started_at: ?i64) bool {
    const task_at: ?f64 = if (task.started_at) |t| @floatFromInt(t) else null;
    if (started_at) |s| {
        if (task_at) |t| {
            if (t < @as(f64, @floatFromInt(s))) return false;
        }
    }
    if (claude.at) |at| {
        if (task_at) |t| {
            if (t > at) return true;
        }
    }
    const status = claude.status orelse return true;
    if (std.mem.eql(u8, status, "idle")) return false;
    if (std.mem.eql(u8, status, "shell")) return task.kind == .shell or task.kind == .monitor;
    return true;
}

/// The background work that may still run (see mayRun), in the order it started. The strings are those of `tasks`.
pub fn runningTasks(arena: Allocator, tasks: []const Task, claude: ClaudeState, started_at: ?i64) Allocator.Error![]const Task {
    var out: std.ArrayList(Task) = .empty;
    for (tasks) |t| {
        if (mayRun(t, claude, started_at)) try out.append(arena, t);
    }
    return out.items;
}
