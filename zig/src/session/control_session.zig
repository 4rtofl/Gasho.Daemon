// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The session ops of the control socket (launch.rs's on_control and control_sessions), the names of worktrees the Gasho
//! server keeps (name_worktree), and what a worktree's removal asks of the sessions Gasho started.

const std = @import("std");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const chat = @import("chat.zig");
const sessions_mod = @import("sessions.zig");
const launched = @import("launched.zig");
const Launched = launched.Launched;
const CommandResult = launched.CommandResult;
const launch = @import("launch.zig");
const input = @import("input.zig");
const asleep = @import("asleep.zig");
const answering = @import("answering.zig");
const claude_sessions = @import("sessions.zig");
const proc = @import("../base/proc.zig");
const scheduled_run = @import("scheduled_run.zig");
const managed_zig = @import("managed.zig");
const Central = @import("state.zig").Central;

const failed = launched.failed;

fn toValue(a: Allocator, r: anytype) Allocator.Error!json.Value {
    return protocol.toJson(a, r) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        else => answerFailed(a, "could not answer"),
    };
}

fn answerFailed(a: Allocator, text: []const u8) Allocator.Error!json.Value {
    return json.from(a, .{ .ok = false, .@"error" = text });
}

fn str(req: json.Value, k: []const u8) ?[]const u8 {
    return util.strOf(req.get(k));
}

fn flag(req: json.Value, k: []const u8) bool {
    return if (req.get(k)) |v| v == .bool and v.bool else false;
}

/// The model a new session starts with when `--model` is not given.
fn launchModel(m: ?protocol.SessionModel) ?[]const u8 {
    const x = m orelse return null;
    return if (std.mem.eql(u8, x, "default") or !@import("model_catalog.zig").isValue(x)) null else x;
}

/// Answers the session ops of the control socket; null for an op that is not the sessions'.
pub fn onControl(l: *Launched, a: Allocator, op: []const u8, req: json.Value) !?json.Value {
    const random = try @import("permissions.zig").randomUuid(a, l.io);
    const request_id = try std.fmt.allocPrint(a, "control-{s}", .{random});
    const eql = std.mem.eql;
    if (eql(u8, op, "session.launch")) {
        const cwd = str(req, "cwd") orelse "";
        log("session.launch in {s} from the control socket", .{cwd});
        const agent: ?protocol.AgentKind = if (str(req, "agent")) |x| blk: {
            if (eql(u8, x, "codex")) break :blk .codex;
            if (eql(u8, x, "antigravity")) break :blk .antigravity;
            if (eql(u8, x, "qwen")) break :blk .qwen;
            if (eql(u8, x, "claude")) break :blk .claude;
            break :blk null;
        } else null;
        var effort = str(req, "effort");
        var model = str(req, "model");
        {
            l.lock();
            defer l.unlock();
            // The Gasho server's default effort level and model are Claude Code's: Codex goes on at its own.
            if (effort == null and agent != .codex) if (l.launch_defaults.effort) |e| {
                effort = @tagName(e);
            };
            if (model == null and (agent == null or agent == .claude)) if (l.launch_defaults.model) |m| {
                model = try a.dupe(u8, m);
            };
        }
        const r = try launch.launch(l, a, .{
            .cwd = cwd,
            .name = str(req, "name"),
            .trust = flag(req, "trust"),
            .agent = agent,
            .chrome = flag(req, "chrome"),
            .effort = effort,
            .model = model,
            .launched_by = str(req, "launchedBy"),
            .account = str(req, "account"),
            // Not the orchestration tools: only the person's screen gives them.
            .options = .{ .no_screen = flag(req, "noScreen"), .tables = flag(req, "tables"), .g2rusl = flag(req, "g2rusl") },
            .reaction = str(req, "reactionId"),
        });
        return try toValue(a, r);
    }
    if (eql(u8, op, "session.fork")) {
        const id = str(req, "sessionId") orelse "";
        const chrome = flag(req, "chrome");
        log("session.fork of {s}{s} from the control socket", .{ id, if (chrome) " with Claude in Chrome" else "" });
        return try toValue(a, try asleep.fork(l, a, id, str(req, "name"), if (chrome) true else null, null));
    }
    if (eql(u8, op, "session.input")) {
        const r = try input.inputFrom(l, a, request_id, str(req, "sessionId") orelse "", str(req, "text") orelse "", .{}, &.{}, .control);
        return try toValue(a, r);
    }
    if (eql(u8, op, "session.rename")) {
        return try toValue(a, try launch.rename(l, a, str(req, "sessionId") orelse "", str(req, "name") orelse "", request_id));
    }
    if (eql(u8, op, "session.answer")) {
        const id = str(req, "sessionId") orelse "";
        var answers: ?[]const []const u8 = null;
        if (json.Value.asArray(req.get("answers"))) |list| {
            const out = try a.alloc([]const u8, list.len);
            for (list, out) |v, *o| o.* = util.strOf(v) orelse "";
            answers = out;
            log("session.answer of {s} from the control socket", .{id});
        }
        return try answering.answerFromControl(l, a, request_id, id, str(req, "id"), answers);
    }
    if (eql(u8, op, "session.list")) {
        return try json.from(a, .{ .ok = true, .sessions = try listedNow(l, a, flag(req, "fresh")) });
    }
    if (eql(u8, op, "schedule.create")) {
        const at = json.Value.asInt(req.get("sendAt")) orelse 0;
        return try toValue(a, try scheduled_run.scheduleCreate(l, a, str(req, "sessionId") orelse "", str(req, "text") orelse "", at));
    }
    if (eql(u8, op, "schedule.list")) {
        const messages = try scheduled_run.scheduledMessages(l, a);
        var v = try json.from(a, .{ .ok = true });
        try json.put(a, &v, "messages", protocol.toJson(a, messages) catch return error.OutOfMemory);
        return v;
    }
    if (eql(u8, op, "schedule.cancel")) {
        return try toValue(a, try scheduled_run.scheduleCancel(l, a, str(req, "id") orelse ""));
    }
    if (eql(u8, op, "session.remove")) {
        const id = str(req, "sessionId") orelse "";
        log("session.remove of {s} from the control socket", .{id});
        return try toValue(a, try launch.remove(l, a, id));
    }
    if (eql(u8, op, "worktree.name")) {
        return try controlNameWorktree(l, a, str(req, "path") orelse "", str(req, "name"));
    }
    return null;
}

// ---- the sessions Gasho started, for `gasho-daemon session list` --------------------------------------------------

/// What a session's file says now, over what the last refresh found.
const FileSays = struct { name: ?[]const u8, status: ?protocol.SessionStatus };

/// The sessions Gasho started, under the names `claude agents` shows (the value of `session.list`'s `sessions`).
pub fn sessions(l: *Launched, a: Allocator) !json.Value {
    var none: std.array_hash_map.String(FileSays) = .empty;
    return sessionsWith(l, a, &none);
}

/// What `session.list` answers: a list that may be out of date is read again first; with `fresh`, also one that has
/// what the caller has just changed.
fn listedNow(l: *Launched, a: Allocator, fresh: bool) !json.Value {
    if (fresh) {
        try l.c.refreshWait();
    } else {
        // Just started: until the first refresh ends, the sessions are not tracked yet.
        try l.c.firstRefresh();
        if (try filesNow(l, a)) |found| {
            var files = found;
            return sessionsWith(l, a, &files);
        }
        try l.c.refreshJoin();
    }
    return sessions(l, a);
}

/// What the files (~/.claude/sessions/<pid>.json) of the sessions Gasho started and that are not hibernated say now:
/// the state, and the name, which is taken only while `claude agents --json` listed the one the file had when it was
/// last run and the file is still of the session that was listed (another process may have been given the PID of one
/// that ended). Null when what the last refresh found may be out of date: a refresh is asked for or runs, a session
/// whose Claude Code runs is not tracked yet (it has just started), a file names a conversation that no refresh has
/// followed yet (/clear), or the sessions folder is not watched (none of that is heard of).
fn filesNow(l: *Launched, a: Allocator) !?std.array_hash_map.String(FileSays) {
    const c = l.c;
    const Seen = struct { pid: ?protocol.Int, started_at: ?protocol.Int, named: bool };
    var tracked: std.array_hash_map.String(Seen) = .empty;
    var followed: std.array_hash_map.String(void) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        if (!c.watching or c.refresh_pending or c.refresh_running) return null;
        for (c.tracked.keys(), c.tracked.values()) |k, t| {
            try tracked.put(a, try a.dupe(u8, k), .{ .pid = t.info.pid, .started_at = t.info.started_at, .named = c.named_in_file.contains(k) });
        }
        for (c.moved_listed.keys()) |k| try followed.put(a, try a.dupe(u8, k), {});
    }
    var awake: std.ArrayList(struct { id: []const u8, pid: i64 }) = .empty;
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| {
            if (m.hibernated == null) try awake.append(a, .{ .id = try a.dupe(u8, m.session_id), .pid = m.pid });
        }
    }
    var files: std.array_hash_map.String(FileSays) = .empty;
    for (awake.items) |w| {
        const seen = tracked.get(w.id) orelse {
            const reg = try claude_sessions.readRegistry(a, c.io, c.d.cfg.claude_dir, w.pid) orelse continue;
            if (proc.alive(std.math.cast(proc.Pid, w.pid) orelse continue) and reg.session_id != null and std.mem.eql(u8, reg.session_id.?, w.id)) return null;
            continue;
        };
        const pid = seen.pid orelse continue;
        if (pid == 0) continue;
        const reg = try claude_sessions.readRegistry(a, c.io, c.d.cfg.claude_dir, pid) orelse continue;
        const named_id = reg.session_id orelse continue;
        if (!std.mem.eql(u8, named_id, w.id)) {
            // Followed: another Claude Code's, or the one before the session went on under a new id.
            if (named_id.len == 0 or followed.contains(named_id)) continue;
            // The refresh asked for now follows it (the states read again would ask for one too).
            try c.noteMoved(w.id, named_id);
            return null;
        }
        if (!std.meta.eql(reg.started_at, seen.started_at)) continue;
        const name: ?[]const u8 = if (reg.name) |n| (if (n.len > 0 and seen.named) n else null) else null;
        const status = claude_sessions.sessionStatus(null, reg);
        try files.put(a, w.id, .{ .name = name, .status = if (status == .unknown) null else status });
    }
    return files;
}

fn sessionsWith(l: *Launched, a: Allocator, files: *std.array_hash_map.String(FileSays)) !json.Value {
    const c = l.c;
    var tracked: std.array_hash_map.String(protocol.SessionInfo) = .empty;
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        for (c.tracked.keys(), c.tracked.values()) |k, t| try tracked.put(a, try a.dupe(u8, k), try clone(a, t.info));
    }
    var records: []const managed_zig.ManagedSession = &.{};
    {
        l.lock();
        defer l.unlock();
        const all = try l.managed.all(a);
        const copies = try a.alloc(managed_zig.ManagedSession, all.len);
        for (all, copies) |m, *o| o.* = try clone(a, m);
        records = copies;
    }
    var out: std.ArrayList(json.Value) = .empty;
    for (records) |m| {
        const info: ?protocol.SessionInfo = tracked.get(m.session_id);
        const file = files.get(m.session_id);
        var listed: ?[]const u8 = if (file) |f| f.name else null;
        if (listed == null) if (info) |i| {
            listed = i.name;
        };
        if (listed) |n| if (n.len == 0) {
            listed = null;
        };
        const name = listed orelse m.name;
        var o = json.empty_object;
        try json.put(a, &o, "sessionId", .{ .string = m.session_id });
        if (m.previous_ids) |p| if (p.len > 0) try json.put(a, &o, "previousSessionIds", try json.from(a, p));
        try json.put(a, &o, "name", .{ .string = name });
        if (!std.mem.eql(u8, name, m.name)) try json.put(a, &o, "gashoName", .{ .string = m.name });
        try json.put(a, &o, "cwd", .{ .string = m.cwd });
        try json.put(a, &o, "agent", .{ .string = "claude" });
        try json.put(a, &o, "terminal", .{ .string = m.terminal });
        if (m.chrome) try json.put(a, &o, "chrome", .{ .bool = true });
        if (m.sessionProfile()) |p| try json.put(a, &o, "profile", .{ .string = chat.wordOf(p) });
        if (m.account) |x| try json.put(a, &o, "account", .{ .string = x });
        if (m.reaction_id) |x| try json.put(a, &o, "reactionId", .{ .string = x });
        const status: protocol.SessionStatus = status: {
            if (file) |f| if (f.status) |s| break :status s;
            if (info) |i| break :status i.status;
            break :status .unknown;
        };
        try json.put(a, &o, "status", .{ .string = if (status == .unrecognized) "unknown" else @tagName(status) });
        {
            l.lock();
            defer l.unlock();
            const pending = l.managed.pendingInputs(m.session_id);
            if (pending > 0) try json.put(a, &o, "pendingInputs", .{ .int = @intCast(pending) });
        }
        if (!fs.exists(l.io, m.cwd)) try json.put(a, &o, "cwdMissing", .{ .bool = true });
        {
            l.lock();
            defer l.unlock();
            if (m.launched_by) |lb| {
                const parent = if (l.managed.find(lb.session_id)) |p| p.session_id else lb.session_id;
                try json.put(a, &o, "launchedBy", .{ .string = try a.dupe(u8, parent) });
            }
        }
        {
            c.mutex.lockUncancelable(c.io);
            const waits = c.awaiting.get(m.session_id);
            const copy = if (waits) |w| try clone(a, w) else null;
            c.mutex.unlock(c.io);
            if (copy) |w| try json.put(a, &o, "awaiting", protocol.toJson(a, w) catch return error.OutOfMemory);
        }
        // With what the file says now over what the last refresh found.
        const requests = if (info) |i| requests: {
            var now = i;
            if (file) |f| if (f.status) |s| {
                now.status = s;
            };
            break :requests try answering.requestsIn(l, a, now);
        } else try answering.requestsOf(l, a, m.session_id);
        const of_screens = if (l.screens) |s| try s.questions(a, m.session_id) else &.{};
        if (try answering.listedAsks(a, requests, of_screens)) |asks| {
            try json.put(a, &o, "asks", try json.from(a, asks));
        }
        try out.append(a, o);
    }
    // The sessions of Codex, then Antigravity's, Qwen Code's and codex-acp's.
    const others = try std.mem.concat(a, protocol.SessionInfo, &.{ codex_daemon.list(l.d, a), agents.list(l.d, a) });
    for (others) |s| {
        var o = json.empty_object;
        try json.put(a, &o, "sessionId", .{ .string = s.session_id });
        try json.put(a, &o, "name", .{ .string = s.name orelse std.fs.path.basename(s.cwd) });
        try json.put(a, &o, "cwd", .{ .string = s.cwd });
        const agent: []const u8 = switch (s.agent orelse .codex) {
            .antigravity => "antigravity",
            .qwen => "qwen",
            else => "codex",
        };
        try json.put(a, &o, "agent", .{ .string = agent });
        try json.put(a, &o, "status", .{ .string = if (s.status == .unrecognized) "unknown" else @tagName(s.status) });
        if (s.pending_inputs) |n| try json.put(a, &o, "pendingInputs", .{ .int = @intCast(n) });
        if (!fs.exists(l.io, s.cwd)) try json.put(a, &o, "cwdMissing", .{ .bool = true });
        if (s.launched_by) |lb| {
            l.lock();
            defer l.unlock();
            const parent = if (l.managed.find(lb.session_id)) |x| x.session_id else lb.session_id;
            try json.put(a, &o, "launchedBy", .{ .string = try a.dupe(u8, parent) });
        }
        if (s.profile) |x| try json.put(a, &o, "profile", .{ .string = chat.wordOf(x) });
        {
            c.mutex.lockUncancelable(c.io);
            const waits = c.awaiting.get(s.session_id);
            const copy = if (waits) |w| try clone(a, w) else null;
            c.mutex.unlock(c.io);
            if (copy) |w| try json.put(a, &o, "awaiting", protocol.toJson(a, w) catch return error.OutOfMemory);
        }
        const of_screens = if (l.screens) |x| try x.questions(a, s.session_id) else &.{};
        const requests = if (agents.of(l.d, s.session_id)) |acp| acp.asked(a, s.session_id) else s.permission_requests orelse &.{};
        if (try answering.listedAsks(a, requests, of_screens)) |asks| {
            try json.put(a, &o, "asks", try json.from(a, asks));
        }
        try out.append(a, o);
    }
    return try json.from(a, out.items);
}

// ---- worktrees -----------------------------------------------------------------------------------------------------

/// The sessions Gasho started inside `top`.
pub fn startedInside(l: *Launched, a: Allocator, top: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    l.lock();
    defer l.unlock();
    for (try l.managed.all(a)) |m| {
        if (try util.isInside(a, m.cwd, top)) try out.append(a, try a.dupe(u8, m.session_id));
    }
    return out.items;
}

/// The name of a session Gasho started that runs in `top` and is not among `shown`.
pub fn startedRunningUnlisted(l: *Launched, a: Allocator, top: []const u8, shown: []const protocol.SessionInfo) !?[]const u8 {
    l.lock();
    defer l.unlock();
    for (try l.managed.all(a)) |m| {
        if (m.hibernated != null or !managed_zig.isAlive(m.pid) or !try util.isInside(a, m.cwd, top)) continue;
        const listed = for (shown) |i| {
            if (std.mem.eql(u8, i.session_id, m.session_id)) break true;
        } else false;
        if (!listed) return try a.dupe(u8, m.name);
    }
    return null;
}

const NAMING_WAIT_MS: i64 = 10_000;

/// Asks the Gasho server, which keeps the names of worktrees, to name the one whose top folder is `top` (or to take its
/// name away).
pub fn nameWorktree(l: *Launched, a: Allocator, top: []const u8, name: ?[]const u8) !CommandResult {
    if (!l.d.hub.connected()) return failed("Gasho サーバーにつながっていません。worktree の名前は Gasho サーバーに保存するので、つながってから試してください。");
    const request_id = try @import("permissions.zig").randomUuid(a, l.io);
    var waiting: Naming = .{ .arena = .init(l.gpa) };
    defer waiting.arena.deinit();
    {
        l.lock();
        defer l.unlock();
        try l.namings.put(l.gpa, request_id, &waiting);
    }
    defer {
        l.lock();
        defer l.unlock();
        _ = l.namings.swapRemove(request_id);
    }
    l.d.hub.send(.{ .@"worktree.name" = .{ .name = name, .path = top, .request_id = request_id } });
    waiting.done.waitTimeout(l.io, .{ .duration = .{ .raw = .fromMilliseconds(NAMING_WAIT_MS), .clock = .awake } }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.Timeout => return failed("Gasho サーバーが答えませんでした。worktree の名前を保存できない古い版かもしれません（Gasho の「端末」の画面から更新できます）。"),
    };
    return try clone(a, waiting.result);
}

/// A call of worktree.name waiting for worktree.nameResult.
pub const Naming = struct {
    arena: std.heap.ArenaAllocator,
    done: Io.Event = .unset,
    result: CommandResult = .{ .ok = false },
};

/// worktree.nameResult of the Gasho server.
pub fn onNameResult(l: *Launched, request_id: []const u8, result: CommandResult) void {
    l.lock();
    defer l.unlock();
    const n = l.namings.get(request_id) orelse return;
    n.result = clone(n.arena.allocator(), result) catch .{ .ok = false };
    n.done.set(l.io);
}

/// The name of a removed worktree is taken away: a worktree made later in the same folder is another one.
pub fn forgetWorktreeName(l: *Launched, top: []const u8) void {
    const own = l.gpa.dupe(u8, top) catch return;
    l.d.tasks.concurrent(l.io, forgetName, .{ l, own }) catch l.gpa.free(own);
}

fn forgetName(l: *Launched, top: []u8) Io.Cancelable!void {
    defer l.gpa.free(top);
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    _ = nameWorktree(l, arena.allocator(), top, null) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => {},
    };
}

/// worktree.name from the control socket: names the worktree `dir` is in, by its top folder as the sidebar knows it (a
/// folder outside any repository by itself), or takes its name away.
fn controlNameWorktree(l: *Launched, a: Allocator, dir: []const u8, name: ?[]const u8) !json.Value {
    if (!std.fs.path.isAbsolute(dir)) return answerFailed(a, "フォルダーを絶対パスで指定してください。");
    const real = fs.canonicalize(a, l.io, dir) catch return answerFailed(a, try std.fmt.allocPrint(a, "フォルダーがありません：{s}", .{dir}));
    const top = if (try @import("../repo/git.zig").worktreeOf(a, l.io, real)) |w| w.path else real;
    const r = try nameWorktree(l, a, top, name);
    const ok = r.ok;
    var v = try toValue(a, r);
    try json.put(a, &v, "path", .{ .string = top });
    if (ok) if (name) |n| {
        const t = @import("../visual/screen.zig").trimWhite(n);
        if (t.len > 0) try json.put(a, &v, "name", .{ .string = t });
    };
    return v;
}
