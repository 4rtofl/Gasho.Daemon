// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sessions that stopped, as the events that start an automation (`--on session`; daemon/stopped.rs,
//! 4rtofl/Gasho.Epic#1251): one that asks a question that can be answered from Gasho, and one whose turn ended. The
//! question is read, at each look, from what the screens show of it; the end of a turn is noted as its Stop hook comes,
//! for only that has the reply. Both are kept with the events done with (automations.rs's Events), so that a restart of
//! gasho-daemon neither loses one nor starts a session on it again. Without an enabled automation of such a trigger,
//! nothing is noted nor read.
//!
//! Left out: the sessions Gasho did not start, those an automation started and those of an automation's conversation
//! (else one answering another could go on forever), a turn that ended with `gasho-daemon session wait` (awaiting.rs),
//! and a permission or a plan to approve, which only the person answers.
//!
//! The automations themselves are the system area's: what this needs of them is `Automations`, which is `none` (no
//! automation is enabled) until that area gives one (system/automations_stops.zig).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const permissions = @import("permissions.zig");
const Launched = @import("launched.zig").Launched;
const stopping = @import("stopping.zig");
const answering = @import("answering.zig");

const State = protocol.AutomationSessionState;

/// A Stop this soon after another is the same end of a turn: the person's own hooks bring it to Gasho as well as the one
/// its sessions have.
const SAME_STOP_MS: i64 = 10_000;
/// What is done with is forgotten after this (automations.rs's KEPT_MS).
pub const KEPT_MS: i64 = 8 * 24 * 3600 * 1000;

pub const EndedTurn = struct {
    at: i64,
    /// The automations that start on it: told as it ends, as the reply is not kept.
    automations: []const []const u8,
};

/// A question a session asks, as it was first seen, and what tells it from the session's next one.
pub const OpenQuestion = struct {
    at: i64,
    text: []const u8,
    /// The request of its hook, while gasho-daemon holds one.
    request: ?[]const u8 = null,
    /// The tool call in the session's transcript, which may have it only later.
    call: ?[]const u8 = null,

    /// Whether `other` is this question seen again: it asks the same, and no id that both have differs. The hook's
    /// request is gone after a restart of gasho-daemon, and the transcript's call is all there is then.
    pub fn same(q: OpenQuestion, other: OpenQuestion) bool {
        return std.mem.eql(u8, q.text, other.text) and !differ(q.request, other.request) and !differ(q.call, other.call);
    }

    fn differ(x: ?[]const u8, y: ?[]const u8) bool {
        return x != null and y != null and !std.mem.eql(u8, x.?, y.?);
    }

    fn equals(q: OpenQuestion, o: OpenQuestion) bool {
        return q.at == o.at and std.mem.eql(u8, q.text, o.text) and eqlOpt(q.request, o.request) and eqlOpt(q.call, o.call);
    }
};

fn eqlOpt(x: ?[]const u8, y: ?[]const u8) bool {
    if (x == null or y == null) return x == null and y == null;
    return std.mem.eql(u8, x.?, y.?);
}

/// A session that stopped, as automations.rs's Event of the kind "session".
pub const Event = struct {
    key: []const u8,
    at: i64,
    title: []const u8,
    state: []const u8,
    body: []const u8,
    session_id: []const u8,
    cwd: []const u8,
};

pub const Due = struct { automation: []const u8, event: Event };

pub const Ended = struct { session_id: []const u8, turn: EndedTurn };

/// An enabled automation that starts on sessions that stopped.
pub const Watching = struct { id: []const u8, active_since: i64 };

/// What this needs of the automations (automations.rs's Store and Events). Strings put are copied by the callee; those
/// got are in `a`.
pub const Automations = struct {
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// The enabled automations that start on a session that stopped so.
        onStop: *const fn (*anyopaque, Allocator, State) Allocator.Error![]const Watching,
        /// Whether the automation's trigger is matched by the event (its time left aside).
        matches: *const fn (*anyopaque, []const u8, Event) bool,
        /// Whether the session's stops start nothing (an automation's own, or one it started).
        excluded: *const fn (*anyopaque, []const u8, []const u8) bool,
        /// Whether the automation is done with the event.
        done: *const fn (*anyopaque, []const u8, []const u8) bool,
        ended: *const fn (*anyopaque, Allocator, []const u8) Allocator.Error!?EndedTurn,
        /// Every session with an ended turn kept.
        allEnded: *const fn (*anyopaque, Allocator) Allocator.Error![]const Ended,
        /// Null forgets it. The events are saved after each change.
        setEnded: *const fn (*anyopaque, []const u8, ?EndedTurn) void,
        asked: *const fn (*anyopaque, Allocator, []const u8) Allocator.Error!?OpenQuestion,
        setAsked: *const fn (*anyopaque, []const u8, ?OpenQuestion) void,
    };
};

/// No automation is enabled.
pub const none: Automations = .{ .ctx = @constCast(&none_ctx), .vtable = &none_vtable };
const none_ctx: u8 = 0;
const none_vtable: Automations.VTable = .{
    .onStop = noOnStop,
    .matches = noMatches,
    .excluded = noExcluded,
    .done = noDone,
    .ended = noEnded,
    .allEnded = noAllEnded,
    .setEnded = noSetEnded,
    .asked = noAsked,
    .setAsked = noSetAsked,
};
fn noOnStop(_: *anyopaque, _: Allocator, _: State) Allocator.Error![]const Watching {
    return &.{};
}
fn noMatches(_: *anyopaque, _: []const u8, _: Event) bool {
    return false;
}
fn noExcluded(_: *anyopaque, _: []const u8, _: []const u8) bool {
    return false;
}
fn noDone(_: *anyopaque, _: []const u8, _: []const u8) bool {
    return false;
}
fn noEnded(_: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?EndedTurn {
    return null;
}
fn noAllEnded(_: *anyopaque, _: Allocator) Allocator.Error![]const Ended {
    return &.{};
}
fn noSetEnded(_: *anyopaque, _: []const u8, _: ?EndedTurn) void {}
fn noAsked(_: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?OpenQuestion {
    return null;
}
fn noSetAsked(_: *anyopaque, _: []const u8, _: ?OpenQuestion) void {}

fn stateWord(s: State) []const u8 {
    return switch (s) {
        .question => "question",
        .ended => "ended",
        else => "",
    };
}

/// The session `session_id` that stopped so at `at`, as an event; `body` is its question or its reply. Null for a
/// session whose stops start nothing.
fn stopEvent(l: *Launched, a: Allocator, session_id: []const u8, how: State, at: i64, body: []const u8) Allocator.Error!?Event {
    const m = try l.record(a, session_id) orelse return null;
    if (l.automations.vtable.excluded(l.automations.ctx, m.cwd, session_id)) return null;
    const word = stateWord(how);
    return .{
        .key = try std.fmt.allocPrint(a, "session:{s}:{s}:{d}", .{ session_id, word, at }),
        .at = at,
        .title = m.name,
        .state = word,
        .body = body,
        .session_id = try a.dupe(u8, session_id),
        .cwd = m.cwd,
    };
}

/// A turn of a session ended (its Stop hook, with Claude's reply): noted with the automations that start on it. A turn
/// that a Stop hook has go on ends once more: the last reply is what counts, and it is still the one turn.
pub fn noteEndedTurn(l: *Launched, session_id: []const u8, payload: json.Value) void {
    noteEnded(l, session_id, payload) catch {};
}

fn noteEnded(l: *Launched, session_id: []const u8, payload: json.Value) Allocator.Error!void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const au = l.automations;
    const automations = try au.vtable.onStop(au.ctx, a, .ended);
    if (automations.len == 0) return;
    const now = util.nowMs();
    const before = try au.vtable.ended(au.ctx, a, session_id);
    const goes_on = if (payload.get("stop_hook_active")) |v| v == .bool and v.bool else false;
    var at = now;
    if (before) |t| if (goes_on or now -% t.at < SAME_STOP_MS) {
        at = t.at;
    };
    const reply = util.strOf(payload.get("last_assistant_message")) orelse "";
    const awaiting = awaiting: {
        l.c.mutex.lockUncancelable(l.io);
        defer l.c.mutex.unlock(l.io);
        break :awaiting l.c.awaiting.get(session_id) != null;
    };
    var turn: ?EndedTurn = null;
    if (!awaiting) {
        if (try stopEvent(l, a, session_id, .ended, at, reply)) |e| {
            var ids: std.ArrayList([]const u8) = .empty;
            for (automations) |w| if (au.vtable.matches(au.ctx, w.id, e)) try ids.append(a, w.id);
            turn = .{ .at = at, .automations = ids.items };
        }
    }
    if (sameTurn(turn, before)) return;
    au.vtable.setEnded(au.ctx, session_id, turn);
}

fn sameTurn(x: ?EndedTurn, y: ?EndedTurn) bool {
    if (x == null or y == null) return x == null and y == null;
    if (x.?.at != y.?.at or x.?.automations.len != y.?.automations.len) return false;
    for (x.?.automations, y.?.automations) |i, j| if (!std.mem.eql(u8, i, j)) return false;
    return true;
}

/// A turn of the session started: how it stopped before is over.
pub fn forgetStoppedTurn(l: *Launched, session_id: []const u8) void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const au = l.automations;
    if ((au.vtable.ended(au.ctx, a, session_id) catch null) != null) au.vtable.setEnded(au.ctx, session_id, null);
    if ((au.vtable.asked(au.ctx, a, session_id) catch null) != null) au.vtable.setAsked(au.ctx, session_id, null);
}

/// What `--body` is looked for in, and what tells a question from the next one: the words of all it asks.
fn textOf(a: Allocator, questions: []const protocol.AskedQuestion) Allocator.Error![]const u8 {
    const texts = try a.alloc([]const u8, questions.len);
    for (questions, texts) |q, *t| t.* = q.question;
    return std.mem.join(a, "\n", texts);
}

/// The question a session asks now, while it can be answered from Gasho.
fn openQuestionNow(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error!?OpenQuestion {
    const r = try answering.questionOf(l, a, session_id) orelse return null;
    if (r.unanswerable != null) return null;
    const text = try textOf(a, r.questions orelse return null);
    var call: ?[]const u8 = null;
    const in_transcript = in: {
        const b = &l.c.busy;
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        const x = b.asked.getPtr(session_id) orelse break :in null;
        const q = x.question orelse break :in null;
        break :in try q.clone(a);
    };
    if (in_transcript) |q| {
        if (try permissions.askedQuestions(a, q.input)) |asked| {
            if (std.mem.eql(u8, try textOf(a, asked), text)) call = q.tool_use_id;
        }
    }
    return .{
        // The transcript may not tell when.
        .at = if (r.at > 0) r.at else util.nowMs(),
        .text = text,
        .request = if (std.mem.startsWith(u8, r.id, permissions.OPEN_QUESTION)) null else r.id,
        .call = call,
    };
}

/// The question as it was first seen, with what is known of it now; kept so.
fn knownQuestion(l: *Launched, a: Allocator, session_id: []const u8, q: OpenQuestion) Allocator.Error!OpenQuestion {
    const au = l.automations;
    const before = try au.vtable.asked(au.ctx, a, session_id);
    var known = q;
    if (before) |b| if (b.same(q)) {
        known = .{ .at = b.at, .text = q.text, .request = q.request orelse b.request, .call = q.call orelse b.call };
    };
    if (before == null or !before.?.equals(known)) au.vtable.setAsked(au.ctx, session_id, known);
    return known;
}

/// The sessions that stopped and start an enabled automation not done with that yet, the oldest first.
pub fn stoppedSessions(l: *Launched, a: Allocator, now: i64) Allocator.Error![]const Due {
    const au = l.automations;
    const Found = struct { w: Watching, e: Event };
    var found: std.ArrayList(Found) = .empty;
    const on_question = try au.vtable.onStop(au.ctx, a, .question);
    if (on_question.len > 0) {
        const ids = ids: {
            l.lock();
            defer l.unlock();
            const all = try l.managed.all(a);
            const out = try a.alloc([]const u8, all.len);
            for (all, out) |m, *o| o.* = m.session_id;
            break :ids out;
        };
        for (ids) |id| {
            var q = try openQuestionNow(l, a, id) orelse continue;
            q = try knownQuestion(l, a, id, q);
            const e = try stopEvent(l, a, id, .question, q.at, q.text) orelse continue;
            for (on_question) |w| if (au.vtable.matches(au.ctx, w.id, e)) try found.append(a, .{ .w = w, .e = e });
        }
    }
    const on_ended = try au.vtable.onStop(au.ctx, a, .ended);
    if (on_ended.len > 0) {
        for (try au.vtable.allEnded(au.ctx, a)) |x| {
            const e = try stopEvent(l, a, x.session_id, .ended, x.turn.at, "") orelse continue;
            for (on_ended) |w| {
                for (x.turn.automations) |id| if (std.mem.eql(u8, id, w.id)) {
                    try found.append(a, .{ .w = w, .e = e });
                    break;
                };
            }
        }
    }
    var due: std.ArrayList(Due) = .empty;
    for (found.items) |f| {
        // What is done with is forgotten after KEPT_MS.
        if (f.e.at >= @max(f.w.active_since, now - KEPT_MS) and !au.vtable.done(au.ctx, f.w.id, f.e.key)) {
            try due.append(a, .{ .automation = f.w.id, .event = f.e });
        }
    }
    std.sort.insertion(Due, due.items, {}, byAt);
    return due.items;
}

fn byAt(_: void, x: Due, y: Due) bool {
    return x.event.at < y.event.at;
}

/// Whether the session of `e` (one of stoppedSessions) still stands as it stopped: the same question is open, or no turn
/// has started since and Claude is done. One that a Stop hook has go on is not done yet, and is looked at again.
pub fn stillStopped(l: *Launched, a: Allocator, e: Event) error{ OutOfMemory, Canceled }!bool {
    const au = l.automations;
    const id = e.session_id;
    if (std.mem.eql(u8, e.state, stateWord(.question))) {
        const q = try openQuestionNow(l, a, id) orelse return false;
        const known = try au.vtable.asked(au.ctx, a, id) orelse return false;
        return known.at == e.at and known.same(q);
    }
    // Null for a hibernated session: it has no Claude Code, and has not gone on.
    const pid: ?i64 = pid: {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(id) orelse return false;
        // A message from Gasho waits to be typed: the person has answered.
        if (l.managed.pendingInputs(id) > 0) return false;
        break :pid if (m.hibernated == null) m.pid else null;
    };
    if (pid) |p| {
        const s = try stopping.currentStatus(l, a, p);
        if (s == null or s.? != .idle) return false;
    }
    const t = try au.vtable.ended(au.ctx, a, id) orelse return false;
    return t.at == e.at;
}
