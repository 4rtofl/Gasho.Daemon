// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Stopping Claude (session.interrupt) and the work it runs in the background (session.stopTask) in a session started
//! from Gasho, by the keys of Claude Code's terminal (daemon/stopping.rs): Esc for Claude's turn, and Claude Code's
//! list of background tasks (/tasks) for the rest. A key is pressed only when the screen shows what it is for: an Esc on
//! the prompt box stops Claude (two in a row open its rewind dialog), and an Enter there can send Claude Code's
//! suggestion for the next message.

const std = @import("std");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const screen = @import("../visual/screen.zig");
const dialogs = @import("dialogs.zig");
const terminal_mod = @import("terminal.zig");
const Launched = @import("launched.zig").Launched;
const sessions = @import("sessions.zig");
const input = @import("input.zig");

pub const CommandResult = protocol.CommandResult;
const Task = protocol.BackgroundTask;
const Kind = protocol.BackgroundTaskKind;
const TaskRow = dialogs.TaskRow;
const TasksDialog = dialogs.TasksDialog;
const Error = error{ OutOfMemory, Canceled };
const TermError = terminal_mod.Error;

/// How long input waits after an interrupt, so Claude Code has put the stopped prompt back first.
pub const INTERRUPT_SETTLE_MS: i64 = 1500;
/// A stop asked for again this soon after one is not sent: a second Esc right after the first opens Claude Code's
/// rewind dialog, which takes the keys. One that failed is not counted (see forgetStop).
const INTERRUPT_REPEAT_MS: i64 = 3000;
/// How many tasks one stop goes through at most, and how many keys move the cursor to one.
const MAX_TASK_STOPS: usize = 20;
const MAX_TASK_MOVES: usize = 30;
/// How long a session whose work is handed on has to stop, and how often it is looked at.
const HANDED_ON_WAIT_MS: i64 = 5000;
const HANDED_ON_STEP_MS: i64 = 200;
const ONLY_BACKGROUND = "Claude の作業は終わっています。バックグラウンドで動いているものは、その一覧の「止める」で止めてください。";
const UNSURE_STOPPED = "前のセッションが止まっているかを、確かめられませんでした。同じフォルダーで作業を続けていないか、前のセッションを見てください。";
const STOP_BUSY_TYPING = "いま端末に入力しているため、止められませんでした。少し待ってから、もう一度押してください。";
/// Why an interrupt is refused when nothing runs (antigravity.rs).
pub const NOT_WORKING = "作業中ではありません。";

fn ok() CommandResult {
    return .{ .ok = true };
}

fn failed(why: []const u8) CommandResult {
    return .{ .ok = false, .@"error" = why };
}

fn warned(warning: []const u8) CommandResult {
    return .{ .ok = true, .warning = warning };
}

fn sleep(l: *Launched, ms: i64) std.Io.Cancelable!void {
    try l.io.sleep(.fromMilliseconds(ms), .awake);
}

/// The screen, or null when the terminal cannot be read.
fn tryScreen(l: *Launched, a: Allocator, terminal: []const u8) Error!?terminal_mod.Screen {
    var why: Why = .{};
    return l.terminals.screen(a, terminal, &why) catch |e| switch (e) {
        error.Failed => null,
        else => |x| x,
    };
}

fn keys(l: *Launched, a: Allocator, terminal: []const u8, list: []const []const u8, why: *Why) TermError!void {
    return l.terminals.keys(a, terminal, list, why);
}

/// The state of the Claude Code `pid` now (launch.rs's current_status): its file's, else what `claude agents` lists.
pub fn currentStatus(l: *Launched, a: Allocator, pid: i64) Error!?protocol.SessionStatus {
    const reg: ?sessions.RegistryInfo = if (@import("managed.zig").isAlive(pid)) try sessions.readRegistry(a, l.io, l.d.cfg.claude_dir, pid) else null;
    if (reg) |r| if (r.status) |x| if (x.len > 0) return sessions.sessionStatus(null, r);
    var why: Why = .{};
    const rows = sessions.listAgents(a, l.io, l.d.cfg.claude_bin, try l.c.defaultClaudeEnv(a), &why) catch |e| switch (e) {
        error.Failed => return null,
        else => |x| return x,
    };
    for (rows) |row| if (row.pid == pid) {
        return sessions.sessionStatus(row, try sessions.readRegistry(a, l.io, l.d.cfg.claude_dir, pid));
    };
    return null;
}

const Session = struct { terminal: []const u8, pid: i64, name: []const u8, hibernated: bool };

fn sessionOf(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error!?Session {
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

/// Stops Claude (session.interrupt): its turn with Esc, as in the terminal. Once the turn has ended, Claude Code still
/// reports the session as busy while subagents or workflows that Claude started run on in the background (Claude goes on
/// when they report); Esc would stop nothing then, so those are stopped instead (see stopTasks). Shells and monitors are
/// not: the session is idle while only they run, and they are stopped from the list of its background work. One stop at
/// a time (see INTERRUPT_REPEAT_MS).
pub fn interrupt(l: *Launched, a: Allocator, session_id: []const u8) Error!CommandResult {
    const s = try sessionOf(l, a, session_id) orelse
        return failed("このセッションは Gasho から止められません。公式アプリで止めてください。");
    if (s.hibernated) return failed(NOT_WORKING);
    const recently = recently: {
        l.lock();
        defer l.unlock();
        const at = l.last_stop.get(session_id) orelse break :recently false;
        break :recently util.nowMs() - at < INTERRUPT_REPEAT_MS;
    };
    if (recently) return ok();
    const status = try currentStatus(l, a, s.pid);
    if (status == null or status.? != .busy) {
        const why: []const u8 = if (status) |x| @tagName(x) else "out of Claude Code's list";
        log("{s}: not stopped, for being {s}", .{ s.name, why });
        const running = if (try l.c.info(a, session_id)) |i| (if (i.background) |b| b.len > 0 else false) else false;
        return failed(if (running) ONLY_BACKGROUND else NOT_WORKING);
    }
    const at = util.nowMs();
    try recordStop(l, session_id, at);
    if (try tryScreen(l, a, s.terminal)) |sc| if (try dialogs.waitingForBackground(a, sc.plain)) {
        log("{s}: Claude waits for work in the background; stopping its subagents and workflows", .{s.name});
        const r = try stopTasks(l, a, session_id, null, subagentsAndWorkflows);
        // Whatever failed, no Esc went to the prompt box: one only closes the list of background tasks.
        if (!r.ok or r.warning != null) forgetStop(l, session_id, at);
        return r;
    };
    // An input whose Enter came back "unsure" has been taken if the session is busy: it must not be sent again when
    // Claude Code puts the stopped text back into the box.
    {
        l.lock();
        defer l.unlock();
        if (l.managed.peekPtr(session_id)) |head| {
            if (head.entered and !head.entered_while_busy) head.seen_busy = true;
        }
    }
    var why: Why = .{};
    keys(l, a, s.terminal, &.{"Esc"}, &why) catch |e| switch (e) {
        error.Failed => {
            log("{s}: could not press Esc {s}", .{ s.name, why.text });
            forgetStop(l, session_id, at);
            return failed("端末を操作できなかったため、止められませんでした。");
        },
        else => |x| return x,
    };
    try recordStop(l, session_id, util.nowMs());
    {
        l.lock();
        defer l.unlock();
        try l.settle_until.put(l.gpa, session_id, util.nowMs() + INTERRUPT_SETTLE_MS);
    }
    l.c.scheduleRefresh(.fromMilliseconds(500));
    return ok();
}

fn subagentsAndWorkflows(k: Kind) bool {
    return k == .agent or k == .workflow;
}

fn recordStop(l: *Launched, session_id: []const u8, at: i64) Allocator.Error!void {
    l.lock();
    defer l.unlock();
    try l.last_stop.put(l.gpa, session_id, at);
}

/// The stop recorded `at` failed: it may be asked for again at once. (Unless another was recorded meanwhile.)
fn forgetStop(l: *Launched, session_id: []const u8, at: i64) void {
    l.lock();
    defer l.unlock();
    if (l.last_stop.get(session_id) == at) _ = l.last_stop.remove(l.gpa, session_id);
}

/// What stopHandedOn came to (Rust's Result<Option<String>, String>).
pub const HandedOn = union(enum) {
    /// Stopped (or idle); what may have it go on later all the same, for the person.
    stopped: ?[]const u8,
    /// Why it may still work.
    still: []const u8,
};

/// Stops the session `id`, whose work another one is to go on with in the same folder: its turn, or Claude Code's wait
/// to go on by itself once its usage limit is reset. One that does nothing is left as it is.
pub fn stopHandedOn(l: *Launched, a: Allocator, id: []const u8) Error!HandedOn {
    const r = if (codex_daemon.has(l.d, id)) try l.d.codex.sessions.?.interrupt(a, id) else if (agents.of(l.d, id)) |acp| acp.interrupt(a, id) else try interrupt(l, a, id);
    const background = if (r.@"error") |e| std.mem.eql(u8, e, ONLY_BACKGROUND) else false;
    if (r.@"error") |e| {
        if (!std.mem.eql(u8, e, NOT_WORKING) and !std.mem.eql(u8, e, ONLY_BACKGROUND)) return .{ .still = e };
    }
    if (r.warning) |w| return .{ .still = w };
    // An interrupt is only asked for: the turn ends later, and an input that waits starts another.
    const until = util.nowMs() + HANDED_ON_WAIT_MS;
    var status: ?protocol.SessionStatus = null;
    while (true) {
        // The session as it is shown: one of Codex's or over ACP is not among those tracked (info_of).
        const info = try @import("../system/orchestration_state.zig").infoOf(l.d, a, id);
        const claude: ?i64 = claude: {
            l.lock();
            defer l.unlock();
            const m = l.managed.get(id) orelse break :claude null;
            break :claude if (m.hibernated == null) m.pid else null;
        };
        status = if (claude) |pid| try currentStatus(l, a, pid) else if (info) |i| i.status else null;
        const waits = if (info) |i| (if (i.pending_inputs) |n| n > 0 else false) else false;
        if ((status == null or status.? != .busy) and !waits) break;
        if (util.nowMs() >= until) return .{ .still = "止めようとしましたが、まだ作業中か、待っている入力があります。" };
        try sleep(l, HANDED_ON_STEP_MS);
    }
    const sleeping = sleeping: {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(id) orelse break :sleeping true;
        break :sleeping m.hibernated != null;
    };
    if (!sleeping) switch (try stopWaitingForReset(l, a, id)) {
        .done => {},
        .unsure => return .{ .stopped = UNSURE_STOPPED },
        .left => |why| return .{ .still = why },
    };
    const awaits: ?[]const u8 = awaits: {
        l.c.mutex.lockUncancelable(l.io);
        defer l.c.mutex.unlock(l.io);
        break :awaits if (l.c.awaiting.get(id)) |x| try a.dupe(u8, x.for_) else null;
    };
    if (awaits) |what| {
        return .{ .stopped = try std.fmt.allocPrint(a, "前のセッションは「{s}」を待っていて、終わると自分で作業を続けます。続けさせないときは、前のセッションを削除してください。", .{what}) };
    }
    if (status != null and status.? == .waiting) {
        return .{ .stopped = "前のセッションは、確認を待ったまま残っています。答えると作業を続けるので、答えないでください。" };
    }
    if (background) {
        return .{ .stopped = "前のセッションがバックグラウンドで動かしているものは、止めていません。終わると、前のセッションが作業を続けることがあります。" };
    }
    if ((status != null and status.? == .idle) or sleeping) return .{ .stopped = null };
    return .{ .stopped = UNSURE_STOPPED };
}

const Reset = union(enum) { done, unsure, left: []const u8 };

/// Has the Claude Code of the session `id` no longer wait for its usage limit to be reset, if it does. `unsure`: its
/// screen could not be read.
fn stopWaitingForReset(l: *Launched, a: Allocator, id: []const u8) Error!Reset {
    const LEFT = "利用枠がリセットされると、自分で作業を続けます。";
    const terminal = terminal: {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(id) orelse return .done;
        break :terminal try a.dupe(u8, m.terminal);
    };
    var why: Why = .{};
    if (l.terminals.screen(a, terminal, &why)) |s| {
        if (!try dialogs.waitsForReset(a, s.plain)) return .done;
    } else |e| switch (e) {
        error.Failed => {
            log("{s}: could not read whether it goes on once its usage limit is reset {s}", .{ id, why.text });
            return .unsure;
        },
        else => |x| return x,
    }
    keys(l, a, terminal, &.{"Esc"}, &why) catch |e| switch (e) {
        error.Failed => {
            log("{s} goes on once its usage limit is reset: could not press Esc {s}", .{ id, why.text });
            return .{ .left = LEFT };
        },
        else => |x| return x,
    };
    const until = util.nowMs() + HANDED_ON_WAIT_MS;
    while (util.nowMs() < until) {
        if (try tryScreen(l, a, terminal)) |s| {
            if (!try dialogs.waitsForReset(a, s.plain)) return .done;
        }
        try sleep(l, HANDED_ON_STEP_MS);
    }
    return .{ .left = LEFT };
}

/// Stops work running in the background (session.stopTask): the task `task_id` of the session's `background`, or else
/// all the work that `which` takes (all of it without). Done as by hand in Claude Code's list of background tasks (see
/// openTasks): the cursor is moved to the task's row, x stops it, and Esc closes the list. Claude Code then tells Claude
/// that the person stopped it. A key is pressed only when the screen shows what it is for; nothing else is typed into
/// the session meanwhile.
pub fn stopTasks(
    l: *Launched,
    a: Allocator,
    session_id: []const u8,
    task_id: ?[]const u8,
    which: ?*const fn (Kind) bool,
) Error!CommandResult {
    const s = try sessionOf(l, a, session_id) orelse
        return failed("このセッションは Gasho から起動したものではないため、止められません。");
    if (s.hibernated) return failed("このタスクは、もう終わっています。");
    const known: []const Task = if (try l.c.info(a, session_id)) |i| (i.background orelse &.{}) else &.{};
    var target: ?Task = null;
    if (task_id) |id| {
        for (known) |x| if (std.mem.eql(u8, x.id, id)) {
            target = x;
            break;
        };
        if (target == null) return failed("このタスクは、もう終わっています。");
    }
    {
        l.lock();
        defer l.unlock();
        if (!try l.flushing.add(l.gpa, s.terminal)) return failed(STOP_BUSY_TYPING);
    }
    defer {
        {
            l.lock();
            defer l.unlock();
            _ = l.flushing.remove(l.gpa, s.terminal);
        }
        l.c.scheduleRefresh(.fromMilliseconds(500));
    }
    return stopTasksIn(l, a, s.terminal, s.pid, s.name, target, known, which);
}

const Keyed = struct { stopped: usize = 0, err: ?[]const u8 = null };

fn stopTasksIn(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    pid: i64,
    name: []const u8,
    target: ?Task,
    known: []const Task,
    which: ?*const fn (Kind) bool,
) Error!CommandResult {
    var why: Why = .{};
    if (openTasks(l, a, terminal, pid, &why)) |opened| switch (opened) {
        .refused => |r| return failed(r),
        .open => {},
    } else |e| switch (e) {
        error.Failed => {
            log("{s}: could not stop background work {s}", .{ name, why.text });
            return failed("端末を操作できなかったため、止められませんでした。");
        },
        else => |x| return x,
    }
    var k: Keyed = .{};
    if (stopRows(l, a, terminal, target, known, which, &k, &why)) |_| {} else |e| switch (e) {
        error.Failed => {
            log("{s}: could not stop background work {s}", .{ name, why.text });
            // Left open, the list hides that Claude waits: a stop asked for again would only close it.
            try closeTasks(l, a, terminal);
            return failed("端末を操作できなかったため、止められませんでした。");
        },
        else => |x| return x,
    }
    try closeTasks(l, a, terminal);
    log("{s}: stopped {d} background task(s){s}", .{ name, k.stopped, if (k.err) |e| try std.fmt.allocPrint(a, " ({s})", .{e}) else "" });
    if (k.err) |e| {
        return if (k.stopped == 0) failed(e) else warned(try std.fmt.allocPrint(a, "{d} 件は止めましたが、{s}", .{ k.stopped, e }));
    }
    return if (k.stopped == 0) warned("止めるものは動いていませんでした。") else ok();
}

fn stopRows(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    target: ?Task,
    known: []const Task,
    which: ?*const fn (Kind) bool,
    out: *Keyed,
    why: *Why,
) TermError!void {
    for (0..MAX_TASK_STOPS) |_| {
        if (out.err != null) break;
        // The view of one task closes once it is stopped.
        const d = try readTasks(l, a, terminal) orelse break;
        const rows = switch (d) {
            .details => {
                try keys(l, a, terminal, &.{"Left"}, why);
                if (try waitTasks(l, a, terminal, IsList{}, 2000) == .timed_out) {
                    out.err = "Claude Code のタスクの一覧を開けませんでした。";
                }
                continue;
            },
            .list => |x| x.rows,
        };
        var active: std.ArrayList(TaskRow) = .empty;
        for (rows) |r| if (dialogs.taskRowActive(r)) try active.append(a, r);
        var row: ?TaskRow = null;
        if (target) |task| {
            switch (try rowOfTask(a, active.items, task, known)) {
                .row => |r| row = r,
                .none => |m| out.err = m,
            }
        } else {
            for (active.items) |r| {
                if (which) |w| {
                    const kind = try kindOfRow(a, r, known) orelse continue;
                    if (!w(kind)) continue;
                }
                row = r;
                break;
            }
        }
        const picked = row orelse break;
        if (!try selectTaskRow(l, a, terminal, picked, out.stopped > 0, why)) {
            out.err = "Claude Code のタスクの一覧で、止めるタスクを選べませんでした。";
            break;
        }
        try keys(l, a, terminal, &.{"x"}, why);
        if (try waitTasks(l, a, terminal, FewerActive{ .count = active.items.len }, 2000) == .timed_out) {
            out.err = "タスクが止まったかどうか、確かめられませんでした。";
            break;
        }
        out.stopped += 1;
        if (target != null) break;
    }
}

const Opened = union(enum) { open, refused: []const u8 };

/// Opens Claude Code's list of background tasks in a session's terminal, from its prompt box: with /tasks once Claude's
/// turn has ended; while it runs (/tasks would only wait in Claude Code's queue), with ↓, which gives the keys to the
/// item for the background tasks under the prompt box, and Enter. Enter only once that item shows it has the keys: on the
/// prompt box, Enter could send Claude Code's suggestion for the next message.
fn openTasks(l: *Launched, a: Allocator, terminal: []const u8, pid: i64, why: *Why) TermError!Opened {
    const status = try currentStatus(l, a, pid);
    if (status != null and status.? == .waiting) {
        return .{ .refused = "Claude Code が確認を待っているため、止められませんでした。確認に答えてから、もう一度押してください。" };
    }
    const sc = try l.terminals.screen(a, terminal, why);
    if (try dialogs.tasksDialog(a, sc.plain) != null) return .open;
    const typed = try screen.typedInBox(a, sc) orelse
        return .{ .refused = "端末にほかの画面が開いているため、止められませんでした。" };
    if (typed.len > 0) return .{ .refused = "端末の入力欄に書きかけの文があるため、止められませんでした。" };
    if (status != null and status.? == .busy and !try dialogs.waitingForBackground(a, sc.plain)) {
        try keys(l, a, terminal, &.{"Down"}, why);
        var focused: ?terminal_mod.Screen = null;
        var waited: i64 = 0;
        while (waited < 1500) {
            try sleep(l, 150);
            waited += 150;
            if (try tryScreen(l, a, terminal)) |s| {
                if (try dialogs.tasksItemFocused(a, s) or try dialogs.agentRowFocused(a, s.plain)) {
                    focused = s;
                    break;
                }
            }
        }
        const item = if (focused) |f| try dialogs.tasksItemFocused(a, f) else false;
        if (!item) {
            // ↓ went to the row of subagents under the footer (when only they run): ↑ gives the keys back to the box.
            if (focused != null) try keys(l, a, terminal, &.{"Up"}, why);
            return .{ .refused = "Claude の作業中は、これを止められませんでした。作業が終わってから、もう一度押してください。" };
        }
        try keys(l, a, terminal, &.{"Enter"}, why);
    } else if (try input.typeInput(l, a, terminal, "/tasks", false, true, null, why) == .not_typed) {
        return .{ .refused = "端末に /tasks を入力できなかったため、止められませんでした。" };
    }
    return switch (try waitTasks(l, a, terminal, IsOpen{}, 3000)) {
        .shown => |d| if (d != null) .open else .{ .refused = "Claude Code のタスクの一覧が開かなかったため、止められませんでした。" },
        .timed_out => .{ .refused = "Claude Code のタスクの一覧が開かなかったため、止められませんでした。" },
    };
}

/// Closes the list of background tasks (or the view of one), if it is open, with Esc (Claude Code's close key).
pub fn closeTasks(l: *Launched, a: Allocator, terminal: []const u8) Error!void {
    input.closeTasks(l, a, terminal) catch |e| switch (e) {
        error.Failed => {},
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
}

/// Moves the cursor of the list of background tasks to `row`, one key at a time, looking after each. `moved`: x has
/// stopped a task in this list already. The list then shows the cursor on the next row, but x goes to the stopped task
/// until the cursor moves (Claude Code 2.1.325), so a cursor already on the row is moved off it and back (the last row is
/// "Earlier in this session", never a task).
fn selectTaskRow(l: *Launched, a: Allocator, terminal: []const u8, row: TaskRow, moved: bool, why: *Why) TermError!bool {
    var keyed = false;
    for (0..MAX_TASK_MOVES) |_| {
        const d = try readTasks(l, a, terminal) orelse return false;
        const rows = switch (d) {
            .list => |x| x.rows,
            .details => return false,
        };
        const to = to: {
            for (rows, 0..) |r, i| {
                if (std.mem.eql(u8, r.label, row.label) and std.mem.eql(u8, r.group, row.group) and std.mem.eql(u8, r.state, row.state)) break :to i;
            }
            return false;
        };
        if (rows[to].selected and (keyed or !moved)) return true;
        // No row has the cursor: it is on "Earlier in this session", under the tasks.
        var key: []const u8 = "Up";
        for (rows, 0..) |r, i| if (r.selected) {
            if (i <= to) key = "Down";
            break;
        };
        try keys(l, a, terminal, &.{key}, why);
        keyed = true;
        try sleep(l, 150);
    }
    return false;
}

fn readTasks(l: *Launched, a: Allocator, terminal: []const u8) Error!?TasksDialog {
    const s = try tryScreen(l, a, terminal) orelse return null;
    return dialogs.tasksDialog(a, s.plain);
}

const IsList = struct {
    fn check(_: IsList, d: ?TasksDialog) bool {
        return if (d) |x| x == .list else false;
    }
};
const IsOpen = struct {
    fn check(_: IsOpen, d: ?TasksDialog) bool {
        return d != null;
    }
};
const FewerActive = struct {
    count: usize,
    fn check(f: FewerActive, d: ?TasksDialog) bool {
        const x = d orelse return true;
        return switch (x) {
            .list => |list| n: {
                var n: usize = 0;
                for (list.rows) |r| n += @intFromBool(dialogs.taskRowActive(r));
                break :n n < f.count;
            },
            .details => true,
        };
    }
};

const Tasks = union(enum) {
    /// The list as `done` wanted it, or null when it was to be closed.
    shown: ?TasksDialog,
    timed_out,
};

/// Waits until the list of background tasks (null: none open) is as `done` says.
fn waitTasks(l: *Launched, a: Allocator, terminal: []const u8, done: anytype, ms: i64) Error!Tasks {
    var waited: i64 = 0;
    while (waited < ms) {
        try sleep(l, 150);
        waited += 150;
        const s = try tryScreen(l, a, terminal) orelse continue;
        const d = try dialogs.tasksDialog(a, s.plain);
        if (done.check(d)) return .{ .shown = d };
    }
    return .timed_out;
}

const RowOfTask = union(enum) { row: ?TaskRow, none: []const u8 };

/// The row of the list of background tasks that shows `task`, or why none can be told (null row: none is listed).
fn rowOfTask(a: Allocator, active: []const TaskRow, task: Task, known: []const Task) Allocator.Error!RowOfTask {
    const texts = [_]?[]const u8{ task.command, task.title };
    var rows: std.ArrayList(TaskRow) = .empty;
    for (active) |r| if (try dialogs.taskRowShows(a, r, &texts)) try rows.append(a, r);
    // A label that is not the task's own text: the only task of its kind on both sides is the same task.
    if (rows.items.len == 0) {
        var of_kind: std.ArrayList(TaskRow) = .empty;
        for (active) |r| if (dialogs.taskRowKind(r) == task.kind) try of_kind.append(a, r);
        var known_of_kind: usize = 0;
        for (known) |x| known_of_kind += @intFromBool(x.kind == task.kind);
        if (of_kind.items.len == 1 and known_of_kind == 1) rows = of_kind;
    }
    return switch (rows.items.len) {
        0 => .{ .none = "Claude Code のタスクの一覧に、このタスクが見つかりませんでした。もう終わっているかもしれません。" },
        1 => .{ .row = rows.items[0] },
        else => .{ .none = "Claude Code のタスクの一覧で、このタスクをほかと見分けられませんでした。端末で /tasks から止めてください。" },
    };
}

/// What kind of task a row is: by the list's heading, else by the task it shows.
fn kindOfRow(a: Allocator, row: TaskRow, known: []const Task) Allocator.Error!?Kind {
    if (dialogs.taskRowKind(row)) |k| return k;
    for (known) |x| {
        const texts = [_]?[]const u8{ x.command, x.title };
        if (try dialogs.taskRowShows(a, row, &texts)) return x.kind;
    }
    return null;
}
