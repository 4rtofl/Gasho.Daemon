// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Answering Claude Code's permission requests and Claude's questions from Gasho (daemon/answering.rs:
//! permission.answer): through the PermissionRequest hook the daemon holds (permissions.zig), or, for a session started
//! from Gasho when it holds none (it restarted while the dialog was open, or the hook timed out), from the transcript,
//! by the keys of Claude Code's dialog. Also which requests each session shows, on the screens and in
//! `gasho-daemon session list` (4rtofl/Gasho.Epic#2066), and the answers of `gasho-daemon session answer` to a
//! question (4rtofl/Gasho.Epic#1251).

const std = @import("std");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const screen = @import("../visual/screen.zig");
const transcript = @import("transcript.zig");
const dialogs = @import("dialogs.zig");
const permissions = @import("permissions.zig");
const busy = @import("busy.zig");
const Launched = @import("launched.zig").Launched;
const launch = @import("launch.zig");
const asleep = @import("asleep.zig");
const stopping = @import("stopping.zig");

pub const CommandResult = protocol.CommandResult;
const Info = protocol.PermissionRequestInfo;

const GONE = "この確認には、すでに答えられています。";
const QUESTION_GONE = "この質問には、すでに答えられています。";
/// Why an answer to a question that Claude Code asks in the terminal only is refused (as gasho-hub refuses it).
pub const TERMINAL_ONLY = "この質問は Gasho から答えられなくなりました。ターミナルで答えてください。";
/// How the id of a question shown from the screen only starts (see undeliveredQuestion).
const UNDELIVERED = "undelivered:";
const NOT_STARTED_BY_GASHO = "Gasho が起動した Claude Code のセッションではないので、答えられません。";
/// Why `session answer` refuses a session of Codex, Antigravity or Qwen Code.
const CLAUDE_ONLY = "session answer は、Claude Code のセッションだけに使えます。このセッションが何を確認しているかは、gasho-daemon session list --json で見られます。";
const NO_QUESTION = "このセッションは、いま質問を出していません。";
const NOT_A_QUESTION = "このセッションは、質問ではなく、権限の確認か計画の承認で止まっています。session answer では答えられません。";
const ANOTHER_QUESTION = "--id の質問は、いまの質問ではありません。答えを付けずに session answer を実行して、読み直してください。";
/// Why an answer to a permission dialog is refused that is not on the screen, or may be another call's.
const DIALOG_NOT_HERE = "この確認は Gasho から答えられません。ターミナルか公式アプリで答えてください。";
/// Why an answer whose keys could not be pressed is refused.
const NOT_PRESSED = "答えを送れませんでした。ターミナルか公式アプリで答えてください。";
/// Why a plan approved to go on in auto mode goes on asking before each edit.
pub const PLAN_NOT_AUTO = "Fast がオンのあいだは auto mode を使えないので、計画を承認し、編集の前に確かめるモードで続けます。auto mode で続けるには、Fast をオフにしてください。";

fn ok() CommandResult {
    return .{ .ok = true };
}

fn failed(why: []const u8) CommandResult {
    return .{ .ok = false, .@"error" = why };
}

fn failure(a: Allocator, why: []const u8) Allocator.Error!json.Value {
    return json.from(a, .{ .ok = false, .@"error" = why });
}

/// What `--answer` says to a question: the option of that name, or else the text itself.
fn answerOf(a: Allocator, q: protocol.AskedQuestion, given: []const u8) Allocator.Error!protocol.QuestionAnswer {
    const g = js.trim(given);
    for (q.options, 0..) |o, i| {
        if (std.mem.eql(u8, js.trim(o.label), g)) {
            const picked = try a.alloc(protocol.Int, 1);
            picked[0] = @intCast(i);
            return .{ .picked = picked };
        }
    }
    return .{ .picked = &.{}, .text = g };
}

fn isQuestion(r: Info) bool {
    return std.mem.eql(u8, r.tool_name, "AskUserQuestion");
}

/// A request as `gasho-daemon session list --json` has it (see SESSION_USAGE).
fn listedAsk(a: Allocator, r: Info) Allocator.Error!json.Value {
    const kind: []const u8 = if (isQuestion(r) or r.questions != null)
        "question"
    else if (std.mem.eql(u8, r.tool_name, "ExitPlanMode"))
        "plan"
    else
        "permission";
    var o = try json.from(a, .{ .kind = kind });
    if (r.summary) |s| if (s.len > 0) try json.put(a, &o, "summary", .{ .string = s });
    if (!std.mem.eql(u8, kind, "question")) {
        try json.put(a, &o, "toolName", .{ .string = r.tool_name });
    } else if (r.questions) |q| {
        try json.put(a, &o, "questions", protocol.toJson(a, q) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Unrecognized => unreachable,
        });
    }
    return o;
}

/// The requests a session waits on now, as the screens show them.
pub fn requestsOf(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error![]const Info {
    const info = try l.c.info(a, session_id) orelse return &.{};
    return requestsIn(l, a, info);
}

/// As `requestsOf`, of the session as `info` has it.
pub fn requestsIn(l: *Launched, a: Allocator, info: protocol.SessionInfo) Allocator.Error![]const Info {
    const session_id = info.session_id;
    const list = try a.alloc(protocol.SessionInfo, 1);
    list[0] = info;
    const view = launch.view(l, a, list);
    withPermissionRequests(l, a, view);
    for (view) |i| if (std.mem.eql(u8, i.session_id, session_id)) return i.permission_requests orelse &.{};
    return &.{};
}

/// What a session waits for the person to answer, as `gasho-daemon session list --json` has it: `requests`, and the
/// questions of its screen tools (`of_screens`). Null while it asks nothing.
pub fn listedAsks(a: Allocator, requests: []const Info, of_screens: []const Info) Allocator.Error!?[]const json.Value {
    var out: std.ArrayList(json.Value) = .empty;
    for (requests) |r| try out.append(a, try listedAsk(a, r));
    for (of_screens) |r| try out.append(a, try listedAsk(a, r));
    return if (out.items.len > 0) out.items else null;
}

/// Claude's question that a session waits on now; null while it asks none (a permission or a plan to approve is no
/// question).
pub fn questionOf(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error!?Info {
    for (try requestsOf(l, a, session_id)) |r| if (isQuestion(r)) return r;
    return null;
}

/// `gasho-daemon session answer` (session.answer): Claude's question with its options, or, with `answers` (one for
/// each of its questions, in their order), answers it as from a screen. `id`: only while it is this question. A
/// permission and a plan are left to the person.
pub fn answerFromControl(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    id: ?[]const u8,
    answers: ?[]const []const u8,
) error{ OutOfMemory, Canceled }!json.Value {
    // Codex's sessions are refused with CLAUDE_ONLY, as Antigravity's and Qwen Code's.
    if (codex_daemon.has(l.d, session_id) or agents.has(l.d, session_id)) return failure(a, CLAUDE_ONLY);
    if (!l.has(session_id)) return failure(a, NOT_STARTED_BY_GASHO);
    const requests = try requestsOf(l, a, session_id);
    const q: Info = q: {
        for (requests) |r| if (isQuestion(r)) break :q r;
        return failure(a, if (requests.len == 0) NO_QUESTION else NOT_A_QUESTION);
    };
    if (id) |x| if (!std.mem.eql(u8, x, q.id)) return failure(a, ANOTHER_QUESTION);
    if (q.questions == null or q.unanswerable != null) return failure(a, TERMINAL_ONLY);
    const questions = q.questions.?;
    const given_words = answers orelse {
        var o = try json.from(a, .{ .ok = true, .id = q.id });
        try json.put(a, &o, "questions", protocol.toJson(a, questions) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Unrecognized => unreachable,
        });
        return o;
    };
    if (given_words.len != questions.len) {
        return failure(a, try std.fmt.allocPrint(a, "問いは {d} つです。--answer を、問いの順に 1 つずつ付けてください。", .{questions.len}));
    }
    const given = try a.alloc(protocol.QuestionAnswer, questions.len);
    for (questions, given_words, given) |question, word, *o| o.* = try answerOf(a, question, word);
    const r = try answerPermission(l, a, request_id, session_id, q.id, .allow, given, null, null);
    var v = protocol.toJson(a, r) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Unrecognized => try failure(a, "could not answer"),
    };
    try json.put(a, &v, "id", .{ .string = q.id });
    return v;
}

/// The requests each session waits on, as they are sent: those held through the hook, else (for a session started
/// from Gasho) Claude's question or the permission dialog as the transcript and the screen show them. `a` holds them.
pub fn withPermissionRequests(l: *Launched, a: Allocator, list: []protocol.SessionInfo) void {
    const b = &l.c.busy;
    for (list) |*i| {
        const held = held: {
            b.mutex.lockUncancelable(l.io);
            defer b.mutex.unlock(l.io);
            break :held b.permissions.of(a, i.session_id) catch null;
        };
        i.permission_requests = held orelse
            (openQuestion(l, a, i) catch null) orelse
            (undeliveredQuestion(l, a, i) catch null) orelse
            (openPermission(l, a, i) catch null);
    }
}

fn one(a: Allocator, r: Info) Allocator.Error![]const Info {
    const out = try a.alloc(Info, 1);
    out[0] = r;
    return out;
}

/// Claude's question in Claude Code's dialog on the screen of a session started from Gasho, while it waits, that
/// gasho-daemon knows nothing more of: no hook brought it (gasho-daemon was away or restarted while it was asked) and
/// the transcript does not have it yet. Shown for the person to answer it in the terminal.
fn undeliveredQuestion(l: *Launched, a: Allocator, info: *const protocol.SessionInfo) Allocator.Error!?[]const Info {
    if (info.status != .waiting) return null;
    {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(info.session_id) orelse return null;
        if (m.hibernated != null) return null;
    }
    const b = &l.c.busy;
    var question: ?[]const u8 = null;
    const at = at: {
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        const x = b.asked.getPtr(info.session_id) orelse return null;
        const shown = x.question_shown orelse return null;
        if (shown.question) |q| question = try a.dupe(u8, q);
        break :at shown.since;
    };
    return try one(a, .{
        .id = try std.fmt.allocPrint(a, "{s}{s}", .{ UNDELIVERED, info.session_id }),
        .tool_name = "AskUserQuestion",
        .input = "",
        .summary = question,
        .at = at,
        .unanswerable = .undelivered,
    });
}

/// Claude's question as the transcript has it, copied into `a`.
fn transcriptQuestion(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error!?transcript.Question {
    const b = &l.c.busy;
    b.mutex.lockUncancelable(l.io);
    defer b.mutex.unlock(l.io);
    const x = b.asked.getPtr(session_id) orelse return null;
    const q = x.question orelse return null;
    return try q.clone(a);
}

/// Claude's question that gasho-daemon holds no hook for (see PermissionRequestInfo.answer_as_message): shown from
/// the transcript while a session started from Gasho waits on it. A question with a hook held is shown from that
/// instead.
fn openQuestion(l: *Launched, a: Allocator, info: *const protocol.SessionInfo) Allocator.Error!?[]const Info {
    const q = try transcriptQuestion(l, a, info.session_id) orelse return null;
    const answered = answered: {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(info.session_id) orelse return null;
        // A hibernated session still asks the question it was left with, until that is answered (see answerAsleep).
        if (m.hibernated) |h| break :answered h.answered_question != null and std.mem.eql(u8, h.answered_question.?, q.tool_use_id);
        break :answered info.status != .waiting;
    };
    if (answered) return null;
    const r = try permissions.openQuestionRequest(a, q) orelse return null;
    return try one(a, r);
}

/// A permission dialog that gasho-daemon holds no hook for (see openPermissionRequest): shown from the transcript
/// while a session started from Gasho waits on a permission prompt.
fn openPermission(l: *Launched, a: Allocator, info: *const protocol.SessionInfo) Allocator.Error!?[]const Info {
    if (info.status != .waiting) return null;
    const waiting = info.waiting_for orelse return null;
    if (!std.mem.eql(u8, waiting, "permission prompt") or !l.has(info.session_id)) return null;
    const c = found: {
        const b = &l.c.busy;
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        const x = b.asked.getPtr(info.session_id) orelse return null;
        const call = try permissions.dialogCall(a, x.open_calls, x.dialog) orelse return null;
        break :found try call.clone(a);
    };
    return try one(a, try permissions.openPermissionRequest(a, c));
}

/// Answers a permission or a question from Gasho (permission.answer).
pub fn answerPermission(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    permission_id: []const u8,
    decision: protocol.PermissionDecision,
    answers: ?[]const protocol.QuestionAnswer,
    mode_asked: ?protocol.PlanMode,
    message: ?[]const u8,
) error{ OutOfMemory, Canceled }!CommandResult {
    // Any decision but "deny" (one this version does not know too) allows, as permissions.ts does.
    if (std.mem.startsWith(u8, permission_id, permissions.OPEN_QUESTION)) {
        return answerQuestion(l, a, request_id, session_id, permission_id, decision, answers);
    }
    const b = &l.c.busy;
    const terminal_only = std.mem.startsWith(u8, permission_id, UNDELIVERED) or only: {
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        break :only b.permissions.terminalOnly(session_id, permission_id);
    };
    if (terminal_only) {
        log("{s}: refused an answer to Claude's question from Gasho: it is asked in the terminal only", .{busy.label(l.c, a, session_id)});
        return failed(TERMINAL_ONLY);
    }
    const expired = expired: {
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        break :expired try b.permissions.expiredQuestion(a, session_id, permission_id);
    };
    if (expired) |input| {
        return answerExpired(l, a, request_id, session_id, permission_id, decision, answers, input);
    }
    if (std.mem.startsWith(u8, permission_id, permissions.OPEN_DIALOG)) {
        return answerDialog(l, a, request_id, session_id, permission_id, decision, message);
    }
    // While fast mode is on, Claude Code cannot go on in auto mode: the plan goes on asking before each edit, and the
    // person is told why.
    const fast = if (try l.c.info(a, session_id)) |i| i.fast == true else false;
    var mode = mode_asked;
    var warning: ?[]const u8 = null;
    if (mode != null and mode.? == .auto and fast and decision != .deny) {
        mode = .default;
        warning = PLAN_NOT_AUTO;
    }
    var why: Why = .{};
    const answered = answered: {
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        break :answered b.permissions.answer(l.io, a, session_id, permission_id, decision, .{ .answers = answers, .mode = mode, .message = message }, &why);
    };
    answered catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return failed(why.text),
    };
    l.c.emitSessions();
    return .{ .ok = true, .warning = warning };
}

const Terminal = struct { terminal: []const u8, pid: i64, name: []const u8, hibernated: bool };

fn terminalOf(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error!?Terminal {
    l.lock();
    defer l.unlock();
    const m = l.managed.get(session_id) orelse return null;
    return .{
        .terminal = try a.dupe(u8, m.terminal),
        .pid = m.pid,
        .name = try a.dupe(u8, m.name),
        .hibernated = m.hibernated != null,
    };
}

/// Answers a question shown from the transcript (see openQuestion). Esc closes Claude Code's dialog, as in the
/// terminal: Claude is told the person declined it, and stops. The answers then go as the next message, typed once the
/// session is idle like an input from Gasho. "deny" only closes the dialog. Nothing is pressed unless the session
/// still waits and its screen shows the question.
fn answerQuestion(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    permission_id: []const u8,
    decision: protocol.PermissionDecision,
    answers: ?[]const protocol.QuestionAnswer,
) error{ OutOfMemory, Canceled }!CommandResult {
    const q = try transcriptQuestion(l, a, session_id);
    const s = try terminalOf(l, a, session_id);
    if (q == null or s == null) return failed(QUESTION_GONE);
    const want = try std.fmt.allocPrint(a, "{s}{s}", .{ permissions.OPEN_QUESTION, q.?.tool_use_id });
    if (!std.mem.eql(u8, want, permission_id)) return failed(QUESTION_GONE);
    var message: ?[]const u8 = null;
    if (decision != .deny) {
        var why: Why = .{};
        const got = permissions.questionAnswers(a, q.?.input, answers, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return failed(why.text),
        };
        message = try permissions.answersMessage(a, got, s.?.hibernated);
    }
    if (s.?.hibernated) {
        return answerAsleep(l, session_id, s.?.name, q.?.tool_use_id, request_id, message);
    }
    if (try closeQuestion(l, a, s.?.terminal, s.?.pid, s.?.name)) |e| return failed(e);
    try settleAfterAnswer(l, session_id, request_id, message);
    answeredLog(s.?.name, message != null);
    return .{ .ok = true, .queued = if (message != null) true else null };
}

/// Answers a question whose hook expired (Claude Code's timeout): Claude Code asks it in its own dialog in the
/// terminal now, which is closed and answered as for a question shown from the transcript (see answerQuestion). Where
/// its dialog cannot be reached from Gasho, the question is the terminal's only from then on.
fn answerExpired(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    permission_id: []const u8,
    decision: protocol.PermissionDecision,
    answers: ?[]const protocol.QuestionAnswer,
    input: json.Value,
) error{ OutOfMemory, Canceled }!CommandResult {
    var message: ?[]const u8 = null;
    if (decision != .deny) {
        var why: Why = .{};
        const got = permissions.questionAnswers(a, input, answers, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return failed(why.text),
        };
        message = try permissions.answersMessage(a, got, false);
    }
    const found = try terminalOf(l, a, session_id);
    if (found == null or found.?.hibernated) {
        terminalOnly(l, a, session_id, permission_id, "the session has no terminal of Gasho's");
        return failed(TERMINAL_ONLY);
    }
    const s = found.?;
    if (try closeQuestion(l, a, s.terminal, s.pid, s.name)) |e| {
        if (std.mem.eql(u8, e, QUESTION_GONE)) return failed(QUESTION_GONE);
        terminalOnly(l, a, session_id, permission_id, "its dialog could not be closed");
        return failed(TERMINAL_ONLY);
    }
    {
        const b = &l.c.busy;
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        _ = b.permissions.forget(l.io, permission_id);
    }
    try settleAfterAnswer(l, session_id, request_id, message);
    answeredLog(s.name, message != null);
    return .{ .ok = true, .queued = if (message != null) true else null };
}

/// An expired question that Gasho cannot answer: shown as the terminal's only.
fn terminalOnly(l: *Launched, a: Allocator, session_id: []const u8, permission_id: []const u8, why: []const u8) void {
    const changed = changed: {
        const b = &l.c.busy;
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        break :changed b.permissions.markTerminalOnly(permission_id);
    };
    if (changed) {
        log("{s}: Claude's question can no longer be answered from Gasho ({s}); it is answered in the terminal", .{ busy.label(l.c, a, session_id), why });
        l.c.emitSessions();
    }
}

/// Closes Claude's question in Claude Code's dialog with Esc, as in the terminal: only while the session waits and its
/// screen shows the question (see questionDialog). Otherwise why not, as Gasho shows it; logged.
fn closeQuestion(l: *Launched, a: Allocator, terminal: []const u8, pid: i64, name: []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    const status = try stopping.currentStatus(l, a, pid);
    if (status == null or status.? != .waiting) {
        log("{s}: did not answer Claude's question from Gasho: the session no longer waits for it", .{name});
        return QUESTION_GONE;
    }
    var why: Why = .{};
    const plain: []const u8 = if (l.terminals.screen(a, terminal, &why)) |s| s.plain else |e| switch (e) {
        error.Failed => "",
        else => |x| return x,
    };
    if (try screen.questionDialog(a, plain) == null) {
        const lines = try screen.bottomLines(a, plain, 3);
        const tail = try screen.squeeze(a, try std.mem.join(a, " ", lines));
        log("{s}: did not answer Claude's question from Gasho: its dialog is not at the bottom of the screen ({s})", .{ name, try util.clip(a, tail, 200) });
        return permissions.QUESTION_NOT_HERE;
    }
    l.terminals.keys(a, terminal, &.{"Esc"}, &why) catch |e| switch (e) {
        error.Failed => {
            log("{s}: did not answer Claude's question from Gasho: Esc could not be pressed {s}", .{ name, why.text });
            return NOT_PRESSED;
        },
        else => |x| return x,
    };
    return null;
}

/// Answers the question a session was hibernated with. Its Claude Code has ended, and `claude --resume` does not bring
/// the dialog back: the answers go as the next message, kept with the session and typed once it is back, as an input
/// sent to it would be, and the session is brought back for them. "deny" only stops showing the question.
fn answerAsleep(
    l: *Launched,
    session_id: []const u8,
    name: []const u8,
    tool_use_id: []const u8,
    request_id: []const u8,
    message: ?[]const u8,
) error{ OutOfMemory, Canceled }!CommandResult {
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(session_id)) |m| {
            if (m.hibernated) |*h| {
                const own = try l.managed.allocatorOf(session_id).?.dupe(u8, tool_use_id);
                h.answered_question = own;
            }
        }
        if (message) |text| {
            _ = try l.managed.enqueue(session_id, .{ .id = request_id, .text = text });
        }
    }
    l.save();
    if (message != null) {
        if (asleep.wake(l, session_id)) |w| w.release(l.gpa) else |e| log("{s}: could not bring it back: {t}", .{ name, e });
    }
    l.c.emitSessions();
    log("{s}: answered the question it was hibernated with{s}", .{ name, if (message != null) "; the answers go once it is back" else "" });
    return .{ .ok = true, .queued = if (message != null) true else null };
}

/// Answers a permission shown from the transcript (see openPermission) with the keys of Claude Code's dialog: "allow"
/// puts the cursor on "Yes" and presses Enter; "deny" presses Esc, as "No" in the terminal: Claude stops, and a
/// message given goes as the next message. Nothing is pressed unless the session still waits and its screen shows the
/// dialog, about the call on the card (see shownCall): with two calls without a result, the dialog may be about the
/// other.
fn answerDialog(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    permission_id: []const u8,
    decision: protocol.PermissionDecision,
    message_given: ?[]const u8,
) error{ OutOfMemory, Canceled }!CommandResult {
    const info = try l.c.info(a, session_id);
    var shown: ?Info = null;
    if (info) |*i| {
        if (try openPermission(l, a, i)) |r| shown = r[0];
    }
    const s = try terminalOf(l, a, session_id);
    if (s == null or shown == null or !std.mem.eql(u8, shown.?.id, permission_id)) return failed(GONE);
    const name = s.?.name;
    const terminal = s.?.terminal;
    if (decision == .always) return failed("この確認では、今後も許可することはできません。");
    const status = try stopping.currentStatus(l, a, s.?.pid);
    if (status == null or status.? != .waiting) return failed(GONE);

    var read = try readDialog(l, a, terminal, session_id);
    if (read.options == null) return missing(name);
    const first = read.options.?;
    if (!isCall(read.call, permission_id)) return other(name);
    var message: ?[]const u8 = null;
    if (decision == .deny) {
        if (message_given) |m| {
            const t = js.trim(m);
            if (t.len > 0) message = t;
        }
    }
    var why: Why = .{};
    const keyed: error{ Failed, OutOfMemory, Canceled }!?CommandResult = keyed: {
        if (decision == .deny) {
            l.terminals.keys(a, terminal, &.{"Esc"}, &why) catch |e| break :keyed e;
            break :keyed null;
        }
        for (0..first.len) |_| {
            if (read.options == null or read.options.?[0].selected) break;
            l.terminals.keys(a, terminal, &.{"Up"}, &why) catch |e| break :keyed e;
            try l.io.sleep(.fromMilliseconds(150), .awake);
            read = try readDialog(l, a, terminal, session_id);
        }
        if (read.options == null or !read.options.?[0].selected) break :keyed missing(name);
        // The dialog may have changed while the cursor moved (answered in the terminal, and the next one opened).
        if (!isCall(read.call, permission_id)) break :keyed other(name);
        l.terminals.keys(a, terminal, &.{"Enter"}, &why) catch |e| break :keyed e;
        break :keyed null;
    };
    if (keyed) |refused| {
        if (refused) |r| return r;
    } else |e| switch (e) {
        error.Failed => {
            log("{s}: could not answer Claude Code's permission dialog {s}", .{ name, why.text });
            return failed(NOT_PRESSED);
        },
        else => |x| return x,
    }
    try settleAfterAnswer(l, session_id, request_id, message);
    log("{s}: answered Claude Code's permission dialog ({s}) by its keys", .{ name, if (decision == .unrecognized) "" else @tagName(decision) });
    return .{ .ok = true, .queued = if (message != null) true else null };
}

fn missing(name: []const u8) CommandResult {
    log("{s}: did not answer Claude Code's permission dialog: it is not on the screen", .{name});
    return failed(DIALOG_NOT_HERE);
}

fn other(name: []const u8) CommandResult {
    log("{s}: did not answer Claude Code's permission dialog: it may be another call's", .{name});
    return failed(DIALOG_NOT_HERE);
}

fn isCall(call: ?[]const u8, permission_id: []const u8) bool {
    return if (call) |c| std.mem.eql(u8, c, permission_id) else false;
}

const DialogRead = struct {
    options: ?[]const dialogs.DialogOption,
    /// The id of the request of the call the dialog is about.
    call: ?[]const u8,
};

fn readDialog(l: *Launched, a: Allocator, terminal: []const u8, session_id: []const u8) error{ OutOfMemory, Canceled }!DialogRead {
    var why: Why = .{};
    const plain: []const u8 = if (l.terminals.screen(a, terminal, &why)) |s| s.plain else |e| switch (e) {
        error.Failed => "",
        else => |x| return x,
    };
    var call: ?[]const u8 = null;
    if (try dialogs.permissionDialogText(a, plain)) |text| {
        const b = &l.c.busy;
        b.mutex.lockUncancelable(l.io);
        defer b.mutex.unlock(l.io);
        const calls = if (b.asked.getPtr(session_id)) |x| x.open_calls else null;
        if (try permissions.shownCall(a, calls, text)) |c| {
            call = try std.fmt.allocPrint(a, "{s}{s}", .{ permissions.OPEN_DIALOG, c.tool_use_id });
        }
    }
    return .{ .options = try dialogs.permissionDialog(a, plain), .call = call };
}

/// After a dialog was answered by its keys: input waits until Claude Code has settled, a message given goes as the
/// next message, and the session is read again soon.
fn settleAfterAnswer(l: *Launched, session_id: []const u8, request_id: []const u8, message: ?[]const u8) error{ OutOfMemory, Canceled }!void {
    {
        l.lock();
        defer l.unlock();
        try l.settle_until.put(l.gpa, session_id, util.nowMs() + stopping.INTERRUPT_SETTLE_MS);
        if (message) |text| _ = try l.managed.enqueue(session_id, .{ .id = request_id, .text = text });
    }
    if (message != null) l.save();
    l.c.scheduleRefresh(.fromMilliseconds(500));
    l.c.emitSessions();
}

fn answeredLog(name: []const u8, with_message: bool) void {
    log("{s}: closed Claude's question{s}", .{ name, if (with_message) "; the answers go as the next message" else "" });
}
