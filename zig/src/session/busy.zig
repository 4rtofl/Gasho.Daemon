// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the daemon keeps of the sessions for the hooks it holds and for what the sessions ask (daemon/busy.rs): the
//! hooks held (a PermissionRequest until it is answered, a PreToolUse while a message is typed as Claude works), what
//! each transcript and screen say is asked, and the user's messages the transcript recorded. The switches typed with an
//! input, and the name a session takes from its first message, are the write side's.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const task = @import("../base/task.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const hooks = @import("../core/hooks.zig");
const screen = @import("../visual/screen.zig");
const transcript = @import("transcript.zig");
const dialogs = @import("dialogs.zig");
const permissions = @import("permissions.zig");
const tool_hold = @import("tool_hold.zig");
const write_side = @import("write_side.zig");
const state = @import("state.zig");
const Central = state.Central;

/// How long a message typed while Claude works holds its next tool call at most, under the 5 s Claude Code waits for a
/// hook.
const tool_hold_ms: i64 = 3000;
/// How many of a session's user messages are kept (see notePrompts).
const prompts_kept = 20;

/// What a session's transcript and screen say it asks: Claude's question, the tool calls without a result, and the
/// permission dialog on the screen (sessions started from Gasho). Kept as the transcript and the screen are read, for
/// the list of sessions (see withPermissionRequests).
pub const Asked = struct {
    /// Holds the question and the open calls, replaced together.
    transcript_arena: std.heap.ArenaAllocator,
    question: ?transcript.Question = null,
    open_calls: ?[]const transcript.OpenCall = null,
    /// Holds the dialog and the question shown.
    screen_arena: std.heap.ArenaAllocator,
    dialog: ?dialogs.DialogText = null,
    /// Claude's question in Claude Code's dialog on the screen (sessions started from Gasho), as last read: its question
    /// line, and since when it is shown (ms).
    question_shown: ?struct { question: ?[]const u8, since: i64 } = null,

    fn deinit(a: *Asked) void {
        a.transcript_arena.deinit();
        a.screen_arena.deinit();
    }
};

const Prompt = struct { at: i64, text: []const u8 };

pub const Busy = struct {
    gpa: Allocator,
    mutex: Io.Mutex = .init,
    tool_hold: tool_hold.ToolHold,
    permissions: permissions.PermissionRequests,
    /// The user's messages Claude Code recorded lately, per session (when each was seen, and its text): to tell whether
    /// an Enter it took late went through.
    prompts: std.array_hash_map.String(std.ArrayList(Prompt)) = .empty,
    asked: std.array_hash_map.String(Asked) = .empty,

    pub fn init(gpa: Allocator) Busy {
        return .{ .gpa = gpa, .tool_hold = .init(gpa), .permissions = .init(gpa) };
    }

    /// Answers who waits, and frees. `deinitWith` needs the `Io`.
    pub fn deinit(b: *Busy) void {
        const gpa = b.gpa;
        for (b.prompts.keys(), b.prompts.values()) |k, *list| {
            for (list.items) |p| gpa.free(p.text);
            list.deinit(gpa);
            gpa.free(k);
        }
        b.prompts.deinit(gpa);
        for (b.asked.keys(), b.asked.values()) |k, *a| {
            a.deinit();
            gpa.free(k);
        }
        b.asked.deinit(gpa);
    }

    /// The held hooks answered with no decision (when the daemon ends).
    pub fn letGo(b: *Busy, io: Io) void {
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        b.tool_hold.deinit(io);
        b.permissions.deinit(io);
        b.tool_hold = .init(b.gpa);
        b.permissions = .init(b.gpa);
    }

    fn lock(b: *Busy, io: Io) void {
        b.mutex.lockUncancelable(io);
    }

    /// For the tests: what a session asks, to be set.
    pub fn askedOfTest(b: *Busy, id: []const u8) Allocator.Error!*Asked {
        return b.askedOf(id);
    }

    fn askedOf(b: *Busy, id: []const u8) Allocator.Error!*Asked {
        const found = try b.asked.getOrPut(b.gpa, id);
        if (!found.found_existing) {
            found.key_ptr.* = b.gpa.dupe(u8, id) catch |e| {
                _ = b.asked.swapRemove(id);
                return e;
            };
            found.value_ptr.* = .{ .transcript_arena = .init(b.gpa), .screen_arena = .init(b.gpa) };
        }
        return found.value_ptr;
    }

    // ---- what the transcripts say ------------------------------------------------------------------------------

    /// Keeps what a session's transcript says it asks (its question and its calls without a result).
    pub fn noteAsked(b: *Busy, io: Io, id: []const u8, meta: *const transcript.TranscriptMeta) Allocator.Error!void {
        b.lock(io);
        defer b.mutex.unlock(io);
        const a = try b.askedOf(id);
        var arena: std.heap.ArenaAllocator = .init(b.gpa);
        errdefer arena.deinit();
        const al = arena.allocator();
        const question: ?transcript.Question = if (meta.question) |q| try q.clone(al) else null;
        var calls: ?[]const transcript.OpenCall = null;
        if (meta.openCalls()) |from| {
            const out = try al.alloc(transcript.OpenCall, from.len);
            for (from, out) |x, *o| o.* = try x.clone(al);
            calls = out;
        }
        a.transcript_arena.deinit();
        a.transcript_arena = arena;
        a.question = question;
        a.open_calls = calls;
    }

    /// Keeps the permission dialog and Claude's question on the screen of a session started from Gasho, as last read.
    pub fn noteDialog(c_: *Central, id: []const u8, dialog: ?dialogs.DialogText, question: ?screen.QuestionDialog) Allocator.Error!void {
        const b = &c_.busy;
        const io = c_.io;
        var newly = false;
        {
            b.lock(io);
            defer b.mutex.unlock(io);
            const a = try b.askedOf(id);
            var arena: std.heap.ArenaAllocator = .init(b.gpa);
            errdefer arena.deinit();
            const al = arena.allocator();
            const kept: ?dialogs.DialogText = if (dialog) |d| try clone(al, d) else null;
            newly = question != null and a.question_shown == null and a.question == null;
            const since = if (a.question_shown) |s| s.since else util.nowMs();
            const shown: @TypeOf(a.question_shown) = if (question) |q|
                .{ .question = if (q.question) |t| try al.dupe(u8, t) else null, .since = since }
            else
                null;
            a.screen_arena.deinit();
            a.screen_arena = arena;
            a.dialog = kept;
            a.question_shown = shown;
        }
        if (!newly) return;
        var arena: std.heap.ArenaAllocator = .init(c_.gpa);
        defer arena.deinit();
        const held = held: {
            b.lock(io);
            defer b.mutex.unlock(io);
            break :held try b.permissions.of(arena.allocator(), id);
        };
        if (held == null) {
            log("{s}: Claude's question is on the screen, but no hook brought it; it is answered in the terminal", .{
                label(c_, arena.allocator(), id),
            });
        }
    }

    /// Keeps the last user messages of a session.
    pub fn notePrompts(b: *Busy, io: Io, id: []const u8, entries: []const protocol.TranscriptEntry) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(b.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        b.lock(io);
        defer b.mutex.unlock(io);
        const found = try b.prompts.getOrPut(b.gpa, id);
        if (!found.found_existing) {
            found.key_ptr.* = b.gpa.dupe(u8, id) catch |e| {
                _ = b.prompts.swapRemove(id);
                return e;
            };
            found.value_ptr.* = .empty;
        }
        const list = found.value_ptr;
        for (entries) |e| {
            if (try userText(a, e)) |text| {
                const own = try b.gpa.dupe(u8, text);
                errdefer b.gpa.free(own);
                try list.append(b.gpa, .{ .at = util.nowMs(), .text = own });
            }
        }
        while (list.items.len > prompts_kept) {
            b.gpa.free(list.orderedRemove(0).text);
        }
    }

    /// Whether Claude Code recorded `text` as a user message since `since` (ms).
    pub fn promptTaken(b: *Busy, io: Io, arena: Allocator, id: []const u8, text: []const u8, since: i64) Allocator.Error!bool {
        // Claude Code records a command for the shell without its "!". After a space (a chat's), the "!" is part of the
        // message.
        const body = if (std.mem.startsWith(u8, text, "!")) text[1..] else js.trimStart(text);
        // The first 24 UTF-16 units, as JavaScript slices.
        const all = try noBlanks(arena, body);
        var units: usize = 0;
        var end: usize = 0;
        var it = std.unicode.Utf8View.initUnchecked(all).iterator();
        while (it.nextCodepointSlice()) |cp| {
            const n: usize = if (cp.len == 4) 2 else 1;
            if (units + n > 24) break;
            units += n;
            end += cp.len;
        }
        const head = all[0..end];
        b.lock(io);
        defer b.mutex.unlock(io);
        const list = b.prompts.get(id) orelse return false;
        for (list.items) |p| {
            if (p.at >= since and std.mem.indexOf(u8, try noBlanks(arena, p.text), head) != null) return true;
        }
        return false;
    }

    // ---- the hooks held ----------------------------------------------------------------------------------------

    const Gone = struct { c: *Central, id: []u8 };

    fn hookDone(ctx: *anyopaque, io: Io, gave_up: bool) void {
        const g: *Gone = @ptrCast(@alignCast(ctx));
        const c = g.c;
        defer {
            c.gpa.free(g.id);
            c.gpa.destroy(g);
        }
        if (!gave_up) return;
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const gone = gone: {
            c.busy.lock(io);
            defer c.busy.mutex.unlock(io);
            break :gone (c.busy.permissions.dropped(io, a, g.id) catch return) orelse return;
        };
        const name = label(c, a, gone.session_id);
        if (gone.expired) {
            // Answered from Gasho on its dialog (see answer_expired): only in a terminal of Gasho's.
            const reachable = write_side.has(c, gone.session_id);
            if (!reachable) {
                c.busy.lock(io);
                defer c.busy.mutex.unlock(io);
                _ = c.busy.permissions.markTerminalOnly(g.id);
            }
            log("{s}: the hook of Claude's question «{s}» ended before an answer (Claude Code's timeout); " ++
                "Claude Code asks it in the terminal now{s}", .{
                name,
                util.clip(a, gone.summary, 80) catch gone.summary,
                if (reachable) ", where Gasho answers it" else "; it is answered there only",
            });
        } else {
            log("{s}: the hook of {s} ended before an answer; let go of the request", .{ name, gone.tool_name });
        }
        c.emitSessions();
    }

    /// A hook the daemon holds: a PermissionRequest until it is answered here or elsewhere, a PreToolUse while a message
    /// is typed into its session. The caller has checked which event it is, and that it is not a plugin's Claude Code.
    pub fn holdHook(b: *Busy, c: *Central, a: Allocator, event: []const u8, payload: json.Value) ?hooks.Hold {
        const io = c.io;
        const reply = hooks.Reply.create(c.gpa) catch return null;
        if (std.mem.eql(u8, event, "PreToolUse")) {
            b.lock(io);
            defer b.mutex.unlock(io);
            b.tool_hold.preToolUse(io, payload, reply, util.nowMs());
            return .{ .reply = reply };
        }
        const added = added: {
            b.lock(io);
            defer b.mutex.unlock(io);
            // On failure the reply has been answered with no decision.
            break :added b.permissions.add(io, a, payload, reply, util.nowMs()) catch return .{ .reply = reply };
        };
        if (added.changed) {
            const tool = util.strOf(payload.get("tool_name")) orelse "";
            const sid = util.strOf(payload.get("session_id")) orelse "";
            const what = if (std.mem.eql(u8, tool, "AskUserQuestion")) "Claude's question" else "a permission request";
            log("{s}: holds the hook of {s} ({s}) until it is answered", .{ label(c, a, sid), what, tool });
            c.emitSessions();
        }
        const id = added.id orelse return .{ .reply = reply };
        const g = c.gpa.create(Gone) catch return .{ .reply = reply };
        g.* = .{ .c = c, .id = c.gpa.dupe(u8, id) catch {
            c.gpa.destroy(g);
            return .{ .reply = reply };
        } };
        return .{ .reply = reply, .done = .{ .ctx = g, .call = hookDone } };
    }

    /// Another hook of a session (not a plugin's): what it says of the tool calls that may open a dialog, and of the
    /// requests answered elsewhere. A message that waited for a tool call to end can go in now, before Claude's next
    /// step.
    pub fn hookSeen(b: *Busy, c: *Central, a: Allocator, payload: json.Value) void {
        const io = c.io;
        {
            b.lock(io);
            defer b.mutex.unlock(io);
            b.tool_hold.observe(payload, util.nowMs()) catch {};
        }
        const id = util.nonEmpty(payload, "session_id");
        const event = util.strOf(payload.get("hook_event_name")) orelse "";
        const post = std.mem.eql(u8, event, "PostToolUse") or std.mem.eql(u8, event, "PostToolUseFailure");
        // A tool call: Claude works, and a dialog that opens now is no command's panel.
        if (id) |sid| if (post or std.mem.eql(u8, event, "PreToolUse") or std.mem.eql(u8, event, "PermissionRequest")) {
            write_side.sawWork(c, sid);
        };
        const changed = changed: {
            b.lock(io);
            defer b.mutex.unlock(io);
            break :changed b.permissions.observe(io, a, payload) catch false;
        };
        if (changed) c.emitSessions();
        if (id != null and post) write_side.flushWaitingInputs(c);
    }

    /// A session's state as just read: a request whose dialog has closed is let go of. Returns whether the requests
    /// changed. (`c.mutex` may be held.)
    pub fn sawStatus(b: *Busy, c: *Central, id: []const u8, status: protocol.SessionStatus) bool {
        if (status == .busy) write_side.sawWork(c, id);
        b.lock(c.io);
        defer b.mutex.unlock(c.io);
        return b.permissions.status(c.io, id, status);
    }

    /// Sessions no longer running: their requests are let go of, and what they asked is forgotten.
    pub fn sessionsGone(b: *Busy, c: *Central, ids: []const []const u8) void {
        const io = c.io;
        b.lock(io);
        defer b.mutex.unlock(io);
        for (ids) |id| {
            _ = b.permissions.settleSession(io, id);
            if (b.asked.fetchSwapRemove(id)) |e| {
                var v = e.value;
                v.deinit();
                b.gpa.free(e.key);
            }
            if (b.prompts.fetchSwapRemove(id)) |e| {
                var list = e.value;
                for (list.items) |p| b.gpa.free(p.text);
                list.deinit(b.gpa);
                b.gpa.free(e.key);
            }
        }
    }

    /// Holds the session's next tool calls while a message is typed into it as Claude works, if no permission dialog can
    /// open meanwhile. The hold ends by itself in `tool_hold_ms`.
    pub fn holdTools(b: *Busy, c: *Central, id: []const u8) ?tool_hold.HeldTools {
        const held = held: {
            b.lock(c.io);
            defer b.mutex.unlock(c.io);
            break :held (b.tool_hold.hold(id, tool_hold_ms, util.nowMs()) catch return null) orelse return null;
        };
        // By value: a timer cancelled as gasho-daemon stops has nothing to free.
        var own: [128]u8 = undefined;
        if (id.len > own.len) return held;
        @memcpy(own[0..id.len], id);
        task.after(c.io, &c.d.tasks, .fromMilliseconds(tool_hold_ms), expireHold, .{ c, own, id.len, held }) catch {};
        return held;
    }

    fn expireHold(c: *Central, id: [128]u8, len: usize, held: tool_hold.HeldTools) void {
        _ = c.busy.releaseTools(c, id[0..len], held);
    }

    /// Ends a hold of the session's tool calls; returns how many waited.
    pub fn releaseTools(b: *Busy, c: *Central, id: []const u8, held: tool_hold.HeldTools) usize {
        b.lock(c.io);
        defer b.mutex.unlock(c.io);
        return b.tool_hold.release(c.io, id, held, util.nowMs());
    }

    // ---- what is sent of the sessions --------------------------------------------------------------------------

    /// The requests each session waits on, as they are sent: those held through the hook, else (for a session started
    /// from Gasho) Claude's question or the permission dialog as the transcript and the screen show them. `a` holds them.
    pub fn withPermissionRequests(b: *Busy, io: Io, a: Allocator, list: []protocol.SessionInfo) void {
        b.lock(io);
        defer b.mutex.unlock(io);
        for (list) |*i| {
            i.permission_requests = b.permissions.of(a, i.session_id) catch null;
        }
    }
};

/// A session's name for the log, with its id; its id alone when it has none.
pub fn label(c: *Central, a: Allocator, id: []const u8) []const u8 {
    const name = write_side.nameOf(c, a, id) orelse name: {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        const t = c.tracked.get(id) orelse break :name null;
        break :name if (t.info.name) |n| a.dupe(u8, n) catch null else null;
    };
    const n = name orelse return id;
    return std.fmt.allocPrint(a, "{s} ({s})", .{ n, id }) catch id;
}

/// The text of a user's message (its text blocks), or null for another entry.
pub fn userText(a: Allocator, e: protocol.TranscriptEntry) Allocator.Error!?[]const u8 {
    if (e.role != .user or e.is_sidechain == true) return null;
    var list: std.ArrayList([]const u8) = .empty;
    for (e.blocks) |b| switch (b) {
        .text => |t| try list.append(a, t.text),
        else => {},
    };
    const text = try std.mem.join(a, "\n", list.items);
    return if (text.len == 0) null else text;
}

/// A slash command the user ran, as the transcript shows it (`/name args`, a system entry), or null for another entry.
pub fn commandText(e: protocol.TranscriptEntry) ?[]const u8 {
    if (e.role != .system or e.is_sidechain == true or e.compaction != null) return null;
    if (e.blocks.len != 1) return null;
    return switch (e.blocks[0]) {
        .text => |t| if (std.mem.startsWith(u8, t.text, "/")) t.text else null,
        else => null,
    };
}

/// `text` without blanks (JavaScript's `\s`).
fn noBlanks(a: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var it = std.unicode.Utf8View.initUnchecked(text).iterator();
    while (it.nextCodepointSlice()) |cp| {
        const code = std.unicode.utf8Decode(cp) catch 0;
        if (!js.isSpace(code)) try out.appendSlice(a, cp);
    }
    return out.items;
}
