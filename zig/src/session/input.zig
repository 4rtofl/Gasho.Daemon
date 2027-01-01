// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Typing into the sessions started from Gasho (launch.rs's input and flush, with the parts of daemon/busy.rs,
//! daemon/conversation.rs and asleep.rs that keep what a session is and is told): session.input, session.cancelInput,
//! the queue of inputs, the switches typed before them (switching.zig), and the screen checks of each key.
//!
//! The screen texts that decide, and the order they are looked at, are the Rust version's.
//!
//! Codex's, Antigravity's and Qwen's conversations are none yet, so the branches for them are not there; handoffs
//! (orchestration) keep from any input but the screen's.

const std = @import("std");
const accounts_area = @import("../system/accounts_area.zig");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const protocol = @import("../proto/protocol.zig");
const machine = @import("../core/machine.zig");
const sc = @import("../visual/screen.zig");
const mcp = @import("../visual/mcp.zig");
const orchestration = @import("../system/orchestration.zig");
const orchestration_reroute = @import("../system/orchestration_reroute.zig");
const launched = @import("launched.zig");
const Launched = launched.Launched;
const CommandResult = launched.CommandResult;
const managed_zig = @import("managed.zig");
const QueuedInput = managed_zig.QueuedInput;
const terminal_mod = @import("terminal.zig");
const switching = @import("switching.zig");
const sessions = @import("sessions.zig");
const reading = @import("reading.zig");
const transcript = @import("transcript.zig");
const tool_hold = @import("tool_hold.zig");
const dialogs = @import("dialogs.zig");
const turns_zig = @import("turns.zig");
const chat = @import("chat.zig");
const asleep = @import("asleep.zig");
const launch = @import("launch.zig");
const busy_zig = @import("busy.zig");
const models_mod = @import("models.zig");
const task = @import("../base/task.zig");

const Screen = sc.Screen;
pub const TypeResult = switching.TypeResult;

pub const MAX_INPUT: usize = 20_000;
/// What an input from elsewhere than the screen is answered once the session's work went on in another.
pub const HANDED_ON = "このセッションの作業は、利用枠の上限のため、ほかのセッションに引き継いでいます。続きは、引き継いだセッションに送ってください。";
/// Why an input longer than MAX_INPUT is refused.
pub const TOO_LONG = "入力が長すぎます。20,000 文字までにしてください。";
/// When the box did not let go of a text after Enter, how long to wait before looking at it again.
const UNSURE_RETRY_MS: i64 = 20_000;
/// How much of a hold of the tool calls is left at least when a key is pressed (#15).
const TOOL_HOLD_MARGIN_MS: i64 = 1000;
/// When nothing could be typed, how long to wait before trying again.
const RETRY_MS: i64 = 5000;
/// …for what gasho-daemon sends on its own, which waits while the prompt box holds text.
const AUTO_RETRY_MS: i64 = 30_000;
/// After a slash command typed from Gasho, how long a panel it opens may take to show.
const COMMAND_PANEL_WAIT_MS: i64 = 1500;
/// …and how long one that shows later still counts as the command's.
const COMMAND_PANEL_LATE_MS: i64 = 30_000;
/// What Claude Code's file says the session waits for while a command's panel has the keys.
const DIALOG_OPEN = "dialog open";
/// The most characters an agent takes as a goal.
const MAX_GOAL: usize = 4000;
/// How much of an input waiting the screen is told.
pub const WAITING_TEXT: usize = 500;

const RESUMED_FOR_INPUT = "次の返答は会話をすべて読み直すので、時間とトークンが多くかかります。";
const RESUME_UNANSWERED = "会話の再開の確認には Gasho から答えられません。ターミナルで Resume を選んでください。";
/// 「回答を簡略化」 asked of a session whose Claude Code an older gasho-daemon started.
const NOT_TOLD = "このセッションは前の gasho-daemon が起動したため、「回答を簡略化」をまだ Claude に伝えられません。休止から再開すると効きます。";
pub const CHAT_NO_ORCHESTRATION = "チャットのセッションでは、オーケストレーションを使えません。";
const SUBTASK_NO_ORCHESTRATION = "ほかのセッションから任された作業のセッションでは、オーケストレーションを使えません。";

/// g2/simplify.rs's TOLD: what Claude is told with a message while simpler replies are asked for.
pub const SIMPLIFY_TOLD = @import("../visual/simplify.zig").TOLD;

/// `not_given` of orchestration.rs.
pub fn notGiven(a: Allocator, why: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "オーケストレーションをオンにできませんでした：{s}", .{why});
}

/// Tell::text (orchestration.rs): what Claude is told of the orchestration tools switched on in a session.
pub fn tellText(a: Allocator, t: orchestration.Tell) Allocator.Error![]const u8 {
    return switch (t) {
        .rule => std.fmt.allocPrint(a, "利用者が、このセッションの途中でオーケストレーションをオンにしました。ここから先の作業では、次の規則に従ってください。{s}", .{mcp.ORCHESTRATION_RULE_TEXT}),
        .again => "利用者が、このセッションのオーケストレーションをもう一度オンにしました。orchestration_* の道具をまた使えます。はじめに渡したオーケストレーションの規則に、また従ってください。",
    };
}

/// Where an input came from: Gasho's screen, the control socket, or a run of an automation (its text is always a
/// message for the agent).
pub const InputFrom = enum { screen, control, automation };

/// What an input asks to switch first, and a model of Codex's and its effort level.
pub const Switches = struct {
    model: ?[]const u8 = null,
    effort: ?protocol.EffortLevel = null,
    ultracode: ?bool = null,
    fast: ?bool = null,
    agent_model: ?[]const u8 = null,
    agent_effort: ?[]const u8 = null,
    /// 「回答を簡略化」: nothing to switch, only what it is told from this message on.
    simplify: ?bool = null,
    plan: ?bool = null,
    goal: bool = false,
    orchestration: ?bool = null,

    /// The fields asked for that Claude Code is switched to by commands and keys of their own.
    fn hasFields(s: Switches) bool {
        return s.model != null or s.effort != null or s.ultracode != null or s.fast != null or s.plan != null;
    }
};

/// What happened to the switches asked for with an input (`id`: the request of the input that was handled). Its strings
/// are in the arena of the call.
pub const InputOutcome = struct {
    id: ?[]const u8 = null,
    warnings: []const []const u8 = &.{},
    unapplied: []const protocol.SwitchField = &.{},
    /// Nothing was typed: the next input asks for the orchestration tools, which the session does not have.
    asks_for_tools: bool = false,
};

/// `text` after the warnings of `o`.
fn warn(o: *InputOutcome, a: Allocator, text: []const u8) Allocator.Error!void {
    o.warnings = try std.mem.concat(a, []const u8, &.{ o.warnings, &.{text} });
}

/// Why a session is shown waiting while Claude Code asks about resuming its conversation.
pub fn resumeWaitingFor(a: Allocator, terminal: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "会話の再開の確認で止まっています。gasho-daemon attach {s} でターミナルにつなぎ、Resume を選んでください。待っている入力は、答えたあとに送ります。", .{terminal});
}

pub const Failure = error{ Failed, OutOfMemory, Canceled };

fn effortWord(e: protocol.EffortLevel) ?[]const u8 {
    return if (e == .unrecognized) null else @tagName(e);
}

fn is(value: ?[]const u8, want: []const u8) bool {
    return if (value) |v| std.mem.eql(u8, v, want) else false;
}

// ---- reading the screen and Claude Code's file ---------------------------------------------------------------------

fn sleepMs(l: *Launched, ms: i64) Io.Cancelable!void {
    try l.io.sleep(.fromMilliseconds(ms), .awake);
}

/// The screen now, or null when it cannot be read.
fn tryScreen(l: *Launched, a: Allocator, terminal: []const u8) error{ OutOfMemory, Canceled }!?Screen {
    var why: Why = .{};
    return l.terminals.screen(a, terminal, &why) catch |e| switch (e) {
        error.Failed => null,
        else => |x| x,
    };
}

/// Waits until the screen satisfies `done.check(a, screen)` (polling every `step_ms`, up to `ms`): launch.rs's
/// wait_screen.
pub fn waitScreen(l: *Launched, a: Allocator, terminal: []const u8, done: anytype, ms: i64, step_ms: i64) !?Screen {
    var waited: i64 = 0;
    while (waited < ms) {
        try sleepMs(l, step_ms);
        waited += step_ms;
        if (try tryScreen(l, a, terminal)) |s| {
            if (try done.check(a, s)) return s;
        }
    }
    return null;
}

fn keys(l: *Launched, a: Allocator, terminal: []const u8, list: []const []const u8, why: *Why) terminal_mod.Error!void {
    return l.terminals.keys(a, terminal, list, why);
}

fn registry(l: *Launched, a: Allocator, pid: i64) error{ OutOfMemory, Canceled }!?sessions.RegistryInfo {
    return sessions.readRegistry(a, l.io, l.d.cfg.claude_dir, pid);
}

/// The session's status right now (not the last poll): from its file while its Claude Code runs, else from the list.
pub fn currentStatus(l: *Launched, a: Allocator, pid: i64) error{ OutOfMemory, Canceled }!?protocol.SessionStatus {
    const reg = if (managed_zig.isAlive(pid)) try registry(l, a, pid) else null;
    if (reg) |r| if (r.status) |s| if (s.len > 0) return sessions.sessionStatus(null, reg);
    var why: Why = .{};
    const env = try l.c.defaultClaudeEnv(a);
    const rows = sessions.listAgents(a, l.io, l.d.cfg.claude_bin, env, &why) catch |e| switch (e) {
        error.Failed => return null,
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
    };
    for (rows) |row| {
        if (row.pid == pid) return sessions.sessionStatus(row, try registry(l, a, pid));
    }
    return null;
}

/// Whether Claude Code asks of its own what Esc would answer (other_question_open).
fn otherQuestionOpen(a: Allocator, screen: []const u8) !bool {
    return try sc.resumeQuestionShown(a, screen) or try sc.mcpQuestionOpen(a, screen) or
        try dialogs.permissionDialog(a, screen) != null or try sc.atBottom(a, screen, sc.permissionPromptRe(), 15);
}

// ---- the screen predicates -----------------------------------------------------------------------------------------

const BoxTyped = struct {
    fn check(_: BoxTyped, a: Allocator, s: Screen) !bool {
        return try sc.typedInBox(a, s) != null;
    }
};

const BoxAtBottom = struct {
    fn check(_: BoxAtBottom, a: Allocator, s: Screen) !bool {
        return sc.promptBoxAtBottom(try sc.screenLines(a, s.plain));
    }
};

const NoTasks = struct {
    fn check(_: NoTasks, a: Allocator, s: Screen) !bool {
        return !try sc.tasksDialogOpen(a, s.plain);
    }
};

const NoticeGone = struct {
    fn check(_: NoticeGone, a: Allocator, s: Screen) !bool {
        return try sc.noticeKey(a, s.plain) == null and try sc.typedInBox(a, s) != null;
    }
};

fn inShell(a: Allocator, s: Screen, as_message: bool) !bool {
    return as_message and try sc.promptInShellMode(a, s.plain);
}

const Emptied = struct {
    as_message: bool,
    fn check(c: Emptied, a: Allocator, s: Screen) !bool {
        const t = try sc.typedInBox(a, s) orelse return false;
        return t.len == 0 and !try inShell(a, s, c.as_message);
    }
};

const Holds = struct {
    text: []const u8,
    fn check(h: Holds, a: Allocator, s: Screen) !bool {
        return sc.promptHolds(a, s, h.text);
    }
};

/// Taken: the box lets go of the text, or what Claude Code opens takes the place of the box.
const Taken = struct {
    text: []const u8,
    command: bool,
    fn check(t: Taken, a: Allocator, s: Screen) !bool {
        if (try sc.typedInBox(a, s) != null) return !try sc.promptHolds(a, s, t.text);
        return t.command or try sc.dialogOpen(a, s.plain) or try sc.questionDialog(a, s.plain) != null or
            try sc.tasksDialogOpen(a, s.plain);
    }
};

// ---- Claude Code's list of background tasks ------------------------------------------------------------------------

/// Closes Claude Code's list of background tasks with Esc (close_tasks).
pub fn closeTasks(l: *Launched, a: Allocator, terminal: []const u8) !void {
    for (0..3) |_| {
        const s = try tryScreen(l, a, terminal) orelse return;
        if (!try sc.tasksDialogOpen(a, s.plain)) return;
        var why: Why = .{};
        keys(l, a, terminal, &.{"Esc"}, &why) catch |e| switch (e) {
            error.Failed => break,
            else => return e,
        };
        if (try waitScreen(l, a, terminal, NoTasks{}, 1500, 150) != null) return;
    }
    log("could not close the list of background tasks in {s}", .{terminal});
}

// ---- typing -------------------------------------------------------------------------------------------------------

/// Whether enough of the hold of the tool calls is left to press a key.
fn inTime(hold_until: ?i64) bool {
    return if (hold_until) |h| util.nowMs() + TOOL_HOLD_MARGIN_MS < h else true;
}

/// Types `text` into Claude Code's prompt box and presses Enter once, checking each step on the screen (see launch.rs's
/// type_text): nothing unless the prompt box is shown; the box emptied first; the text in the box before Enter; Enter
/// never twice for one paste. `entered`: an earlier call returned unsure. `keep_typed`: a box that holds text is left as
/// it is. `hold_until` (ms): Claude works, and its tool calls are held until then. `as_message`: Enter only while the box
/// takes what it holds as a message.
pub fn typeText(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    text: []const u8,
    entered: bool,
    keep_typed: bool,
    hold_until: ?i64,
    as_message: bool,
    why: *Why,
) !TypeResult {
    const step = 150;
    // A paste shows in the box, and an Enter lets go of it, some 10-20 ms after the key.
    const key_step = 50;
    // A command's panel takes the place of the box.
    const command = std.mem.startsWith(u8, sc.trimStartWhite(text), "/");

    // The prompt box is mostly there already. Right after a picker or a command, Claude Code is still redrawing.
    var ready: Screen = ready: {
        if (try tryScreen(l, a, terminal)) |s| if (try sc.typedInBox(a, s) != null) break :ready s;
        break :ready try waitScreen(l, a, terminal, BoxTyped{}, 3000, step) orelse return .not_typed;
    };
    if (entered) {
        // Taken after all if the box no longer holds the text. Otherwise press Enter, unless a notice above the box has
        // the keys.
        if (!try sc.promptHolds(a, ready, text)) return .sent;
        if (try sc.noticeKey(a, ready.plain) != null or try inShell(a, ready, as_message) or !inTime(hold_until))
            return .not_typed;
        return pressEnter(l, a, terminal, text, command, hold_until, key_step);
    }
    const key = try sc.noticeKey(a, ready.plain);
    if ((is(key, "Esc") and hold_until != null) or !inTime(hold_until)) return .not_typed;
    if (key) |k| {
        try keys(l, a, terminal, &.{k}, why);
        // Decide on what the screen shows now: had the notice not taken the key, a "0" is in the box.
        ready = try waitScreen(l, a, terminal, NoticeGone{}, 1500, step) orelse return .not_typed;
    }
    const holds_text = if (try sc.typedInBox(a, ready)) |b| b.len > 0 else false;
    if (holds_text or try inShell(a, ready, as_message)) {
        if (keep_typed) return .not_typed;
        try clearBox(l, a, terminal, ready, why);
        if (try waitScreen(l, a, terminal, Emptied{ .as_message = as_message }, 1500, step) == null or !inTime(hold_until))
            return .not_typed;
    }
    try l.terminals.paste(a, terminal, text, why);
    // Enter only once the text is in the box. Otherwise an empty box after Enter could not tell "sent" from "never
    // typed" (a redraw can drop a paste).
    const held = try waitScreen(l, a, terminal, Holds{ .text = text }, 2000, key_step);
    const bad = if (held) |s| try inShell(a, s, as_message) else true;
    if (bad or !inTime(hold_until)) {
        if (try tryScreen(l, a, terminal)) |s| {
            const typed = if (try sc.typedInBox(a, s)) |b| b.len > 0 else false;
            if (typed or try inShell(a, s, as_message)) try clearBox(l, a, terminal, s, why);
        }
        return .not_typed;
    }
    return pressEnter(l, a, terminal, text, command, hold_until, key_step);
}

/// A collapsed box's hidden lines are emptied too.
fn clearBox(l: *Launched, a: Allocator, terminal: []const u8, s: Screen, why: *Why) !void {
    const lines = try sc.promptBoxHeight(a, s.plain) orelse 1;
    try keys(l, a, terminal, try sc.clearPromptKeys(a, lines), why);
}

fn pressEnter(l: *Launched, a: Allocator, terminal: []const u8, text: []const u8, command: bool, hold_until: ?i64, key_step: i64) !TypeResult {
    var why: Why = .{};
    keys(l, a, terminal, &.{"Enter"}, &why) catch |e| switch (e) {
        error.Failed => {
            // The key may have reached the pane before the call failed.
            log("pressing Enter failed {s}", .{why.text});
            return .unsure;
        },
        else => return e,
    };
    // Taken: the box lets go of the text (or a picker, such as /model's, takes its place).
    const ms = if (hold_until) |h| @min(l.enter_wait_ms, @max(h - util.nowMs(), 0)) else l.enter_wait_ms;
    const s = try waitScreen(l, a, terminal, Taken{ .text = text, .command = command }, ms, key_step) orelse return .unsure;
    // Claude Code's question about resuming the conversation took the place of the box, and maybe the Enter.
    return if (try sc.resumeQuestionShown(a, s.plain)) .unsure else .sent;
}

/// type_input.
pub fn typeInput(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    text: []const u8,
    entered: bool,
    keep_typed: bool,
    hold_until: ?i64,
    why: *Why,
) !TypeResult {
    return typeText(l, a, terminal, text, entered, keep_typed, hold_until, false, why);
}

// ---- the panel a command opens -------------------------------------------------------------------------------------

/// Claude was seen working in the session (busy, or a tool call).
pub fn sawWork(l: *Launched, session_id: []const u8) void {
    l.lock();
    defer l.unlock();
    l.worked_at.put(l.gpa, session_id, util.nowMs()) catch {};
}

fn waitsForDialog(l: *Launched, a: Allocator, pid: i64) !bool {
    if (!managed_zig.isAlive(pid)) return false;
    const r = try registry(l, a, pid) orelse return false;
    return is(r.status, "waiting") and is(r.waiting_for, DIALOG_OPEN);
}

fn commandPanelOpen(l: *Launched, a: Allocator, terminal: []const u8, pid: i64) !bool {
    if (!try waitsForDialog(l, a, pid)) return false;
    const s = try tryScreen(l, a, terminal) orelse return false;
    return !sc.promptBoxAtBottom(try sc.screenLines(a, s.plain)) and !try otherQuestionOpen(a, s.plain);
}

/// Closes with Esc a panel that a slash command typed from Gasho opened. Whether it is closed now; null when no panel is
/// open.
fn closeCommandPanel(l: *Launched, a: Allocator, terminal: []const u8, pid: i64) !?bool {
    if (!try commandPanelOpen(l, a, terminal, pid)) return null;
    for (0..4) |_| {
        var why: Why = .{};
        keys(l, a, terminal, &.{"Esc"}, &why) catch |e| switch (e) {
            error.Failed => return false,
            else => return e,
        };
        _ = try waitScreen(l, a, terminal, BoxAtBottom{}, 1500, 150);
        if (!try commandPanelOpen(l, a, terminal, pid)) break;
    }
    // Claude Code writes its file once it has drawn the prompt box again.
    for (0..10) |_| {
        if (!try waitsForDialog(l, a, pid)) return true;
        try sleepMs(l, 100);
    }
    return false;
}

fn forgetCommand(l: *Launched, terminal: []const u8) void {
    l.lock();
    defer l.unlock();
    _ = l.command_typed.remove(l.gpa, terminal);
}

/// Right after a slash command was typed: waits up to COMMAND_PANEL_WAIT_MS for a panel it opens, and closes it.
fn panelAfterCommand(l: *Launched, a: Allocator, terminal: []const u8, pid: i64) !?bool {
    const until = util.nowMs() + COMMAND_PANEL_WAIT_MS;
    while (true) {
        const reg = try registry(l, a, pid);
        const status = if (reg) |r| r.status else null;
        if (is(status, "busy")) {
            // Claude works on the command: what opens from now on is not its panel.
            forgetCommand(l, terminal);
            return null;
        }
        if (is(status, "waiting")) {
            if (!is(reg.?.waiting_for, DIALOG_OPEN)) return null;
            // Claude Code can write its file before the panel is drawn: looked at again until it is.
            if (try closeCommandPanel(l, a, terminal, pid)) |closed| return closed;
        }
        if (util.nowMs() >= until) return null;
        try sleepMs(l, 100);
    }
}

// ---- the host of switching.zig --------------------------------------------------------------------------------------

/// The switches of switching.zig run against this daemon.
pub fn switchHost(l: *Launched) switching.Host {
    return .{
        .gpa = l.gpa,
        .io = l.io,
        .tasks = &l.d.tasks,
        .terminals = l.terminals,
        .ctx = l,
        .vtable = &host_vtable,
    };
}

const host_vtable: switching.Host.VTable = .{
    .typeInput = hostTypeInput,
    .info = hostInfo,
    .models = hostModels,
    .catalog = hostCatalog,
    .runsOnApi = hostRunsOnApi,
    .rememberModels = hostRememberModels,
    .followsTranscript = hostFollowsTranscript,
    .readTailsNow = hostReadTailsNow,
    .sessionSwitches = hostSessionSwitches,
    .fastRecord = hostFastRecord,
    .fastSettings = hostFastSettings,
    .setFast = hostSetFast,
    .notePlan = hostNotePlan,
    .beforePlan = hostBeforePlan,
    .keepBeforePlan = hostKeepBeforePlan,
};

fn of(ctx: *anyopaque) *Launched {
    return @ptrCast(@alignCast(ctx));
}

fn hostTypeInput(ctx: *anyopaque, a: Allocator, terminal: []const u8, text: []const u8, why: *Why) terminal_mod.Error!TypeResult {
    return typeInput(of(ctx), a, terminal, text, false, false, null, why) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => error.Canceled,
        else => error.Failed,
    };
}

fn hostInfo(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?switching.Info {
    const i = try of(ctx).c.info(a, id) orelse return null;
    return .{ .model = i.model, .effort = i.effort, .ultracode = i.ultracode, .fast = i.fast };
}

fn hostModels(ctx: *anyopaque, a: Allocator) Allocator.Error!?machine.Models {
    const l = of(ctx);
    return try l.names.current(l.io, a) orelse l.d.models;
}

fn hostCatalog(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?[]const protocol.CatalogModel {
    return accounts_area.catalogOfSession(of(ctx).d, a, id);
}

fn hostRunsOnApi(ctx: *anyopaque, id: []const u8) bool {
    const d = of(ctx).d;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    return accounts_area.runsOnApi(d, arena.allocator(), id) catch false;
}

fn hostRememberModels(ctx: *anyopaque, a: Allocator, screen: []const u8) (Allocator.Error || Io.Cancelable)!bool {
    const l = of(ctx);
    if (!try l.names.remember(l.io, a, l.d.cfg.state_dir, screen, util.nowMs())) return false;
    if (try l.names.current(l.io, a)) |models| try l.d.setModels(models);
    l.d.emitCapabilities();
    return true;
}

fn hostFollowsTranscript(ctx: *anyopaque, id: []const u8) Io.Cancelable!bool {
    const l = of(ctx);
    const conv = l.c.reading.get(l.io, id) orelse return false;
    defer conv.release();
    try reading.readConversation(l.io, conv);
    defer conv.mutex.unlock(l.io);
    return conv.tail != null;
}

fn hostReadTailsNow(ctx: *anyopaque) (Allocator.Error || Io.Cancelable)!void {
    try reading.pollTails(of(ctx).c);
}

fn hostSessionSwitches(ctx: *anyopaque, id: []const u8) Io.Cancelable!i64 {
    const l = of(ctx);
    const conv = l.c.reading.get(l.io, id) orelse return 0;
    defer conv.release();
    try reading.readConversation(l.io, conv);
    defer conv.mutex.unlock(l.io);
    return conv.meta.session_switches orelse 0;
}

fn hostFastRecord(ctx: *anyopaque, a: Allocator, id: []const u8) (Allocator.Error || Io.Cancelable)!switching.FastRecord {
    const l = of(ctx);
    const conv = l.c.reading.get(l.io, id) orelse return .{};
    defer conv.release();
    try reading.readConversation(l.io, conv);
    defer conv.mutex.unlock(l.io);
    return .{
        .records = conv.meta.fast_records,
        .state = conv.meta.fast,
        .refused = if (conv.meta.fast_refused) |r| try a.dupe(u8, r) else null,
    };
}

/// The user's settings of the account the session runs with, where Claude Code saves fast mode.
fn hostFastSettings(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    const d = of(ctx).d;
    if (accounts_area.of(d)) |x| return try x.claudeSettings(a, try accounts_area.claudeAccountOf(d, a, id));
    return try std.fs.path.join(a, &.{ d.cfg.claude_dir, "settings.json" });
}

fn hostSetFast(ctx: *anyopaque, id: []const u8, on: bool) void {
    const l = of(ctx);
    l.c.mutex.lockUncancelable(l.io);
    defer l.c.mutex.unlock(l.io);
    const t = l.c.tracked.get(id) orelse return;
    var info = t.info;
    info.fast = on;
    t.set(info) catch {};
}

fn hostNotePlan(ctx: *anyopaque, id: []const u8, mode: []const u8) void {
    notePlan(of(ctx), id, mode, null);
}

fn hostBeforePlan(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    const m = try of(ctx).record(a, id) orelse return null;
    return m.before_plan;
}

fn hostKeepBeforePlan(ctx: *anyopaque, id: []const u8, mode: []const u8) (Allocator.Error || Io.Cancelable)!void {
    const l = of(ctx);
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(id)) |m| m.before_plan = try l.managed.allocatorOf(id).?.dupe(u8, mode);
    }
    l.save();
}

/// What the transcript or the screen says of the permission mode (note_plan, daemon/conversation.rs): whether that is
/// plan mode shows, and the mode to go back to is kept while it is.
pub fn notePlan(l: *Launched, id: []const u8, mode: []const u8, before: ?[]const u8) void {
    const on = std.mem.eql(u8, mode, sc.PLAN);
    const kept = kept: {
        l.lock();
        defer l.unlock();
        const m = l.managed.getPtr(id) orelse return;
        const was = m.before_plan != null;
        if (!on) {
            m.before_plan = null;
        } else if (!was) {
            // "default" is the hooks' name for manual mode.
            if (before) |b| if (!std.mem.eql(u8, b, sc.PLAN)) {
                const al = l.managed.allocatorOf(id).?;
                m.before_plan = al.dupe(u8, if (std.mem.eql(u8, b, "default")) "manual" else b) catch null;
            };
        }
        break :kept (m.before_plan != null) != was;
    };
    if (kept) l.save();
    const shown: ?bool = if (on) true else null;
    var changed = false;
    {
        l.c.mutex.lockUncancelable(l.io);
        defer l.c.mutex.unlock(l.io);
        if (l.c.tracked.get(id)) |t| {
            changed = t.info.plan != shown;
            var info = t.info;
            info.plan = shown;
            t.set(info) catch {};
        }
    }
    if (changed) l.c.scheduleEmit();
}

// ---- what a session is (asleep.rs's remember, busy.rs's name) --------------------------------------------------------

/// Keeps what a running session goes on with after /clear, which its new transcript does not say: its effort level, and
/// when Claude last scheduled work in its process.
pub fn remember(l: *Launched, id: []const u8, effort: ?protocol.EffortLevel, scheduled_at: ?i64) void {
    if (effort) |e| rememberEffort(l, id, e);
    const at = scheduled_at orelse return;
    var changed = false;
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(id)) |m| {
            // From before this Claude Code started, its transcript can still say so: that work ended with the process.
            if (m.hibernated == null and at >= m.launched_at and at > (m.scheduledAt() orelse 0)) {
                m.setScheduledAt(l.managed.allocatorOf(id).?, at) catch {};
                changed = true;
            }
        }
    }
    if (changed) l.save();
}

/// Keeps a running session's effort level.
pub fn rememberEffort(l: *Launched, id: []const u8, effort: protocol.EffortLevel) void {
    const e = effortWord(effort) orelse return;
    var changed = false;
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(id)) |m| {
            if (m.hibernated == null and !is(m.effort(), e)) {
                m.setEffort(l.managed.allocatorOf(id).?, e) catch {};
                changed = true;
            }
        }
    }
    if (changed) l.save();
}

/// The name Gasho gave a managed session, in `a`.
pub fn nameOf(l: *Launched, a: Allocator, id: []const u8) ?[]const u8 {
    l.lock();
    defer l.unlock();
    const m = l.managed.get(id) orelse return null;
    if (m.name.len == 0) return null;
    return a.dupe(u8, m.name) catch null;
}

pub fn has(l: *Launched, id: []const u8) bool {
    return l.has(id);
}

/// After a read of a transcript: a session started from Gasho takes the name Claude Code has just recorded for it, and
/// one started without a name is named after its first message. Returns whether the session changed.
pub fn afterTail(l: *Launched, id: []const u8, named: bool, custom_title: ?[]const u8, title: ?[]const u8) bool {
    var changed = false;
    if (named and followName(l, id, custom_title)) changed = true;
    if (nameAfterTitle(l, id, custom_title != null, title)) changed = true;
    return changed;
}

fn isAutoRename(_: void, i: QueuedInput) bool {
    return i.auto and managed_zig.isRename(i.text);
}

/// The one recorded in `custom-title`, unless a /rename asked for from Gasho still waits. A name from the first message
/// still waiting gives way instead: it is not sent.
fn followName(l: *Launched, id: []const u8, recorded: ?[]const u8) bool {
    const r = recorded orelse return false;
    if (r.len == 0) return false;
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const name = managed_zig.sessionName(a, r, &why) catch return false;
    {
        l.lock();
        defer l.unlock();
        if (!l.managed.has(id)) return false;
        const queue = l.managed.waiting(a, id) catch return false;
        for (queue) |i| if (managed_zig.isRename(i.text) and !i.auto) return false;
        const dropped = l.managed.dropWhere(id, {}, isAutoRename);
        const was_named = l.managed.named(id);
        const renamed = l.managed.setName(id, name) catch false;
        if (dropped == 0 and !was_named and !renamed) return false;
        if (renamed) log("{s} is now named \"{s}\" (recorded by Claude Code)", .{ id, name });
    }
    l.save();
    return true;
}

fn nameAfterTitle(l: *Launched, id: []const u8, has_custom_title: bool, title: ?[]const u8) bool {
    const t = title orelse return false;
    if (t.len == 0) return false;
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    {
        const m = (l.record(a, id) catch return false) orelse return false;
        if (!m.auto_name or m.hibernated != null) return false;
    }
    if (has_custom_title) {
        // Named in Claude Code already (seen when the transcript is read anew, as after a restart of gasho-daemon).
        const was_named = named: {
            l.lock();
            defer l.unlock();
            break :named l.managed.named(id);
        };
        if (was_named) l.save();
        return false;
    }
    // Sent, or waiting to be.
    {
        l.lock();
        defer l.unlock();
        if (l.title_sent.has(id)) return false;
        const queue = l.managed.waiting(a, id) catch return false;
        for (queue) |i| if (i.auto) return false;
    }
    const name = (dialogs.titleName(a, t) catch return false) orelse return false;
    const renamed = renamed: {
        l.lock();
        defer l.unlock();
        const renamed = l.managed.setName(id, name) catch false;
        const command = managed_zig.renameCommand(a, name) catch break :renamed renamed;
        _ = l.managed.enqueue(id, .{ .text = command, .auto = true }) catch {};
        break :renamed renamed;
    };
    if (renamed) {
        log("{s} is named \"{s}\" after its first message", .{ id, name });
        l.save();
    }
    // Usually still busy with the first message: then a refresh once it is done sends the /rename.
    spawnFlush(l, id, "could not send /rename to {s} yet {s}");
    return renamed;
}

// ---- what a hook of a message is told ----------------------------------------------------------------------------

/// What Claude is told with a message that reaches it: the hook's answer, once with what the person switched the
/// orchestration tools to, and while they want simpler replies. In `a`.
pub fn toldWithPrompt(l: *Launched, a: Allocator, payload: json.Value) ?json.Value {
    return told(l, a, payload) catch null;
}

fn told(l: *Launched, a: Allocator, payload: json.Value) !?json.Value {
    const session_id = util.strOf(payload.get("session_id")) orelse return null;
    var parts: std.ArrayList([]const u8) = .empty;
    var save = false;
    {
        l.lock();
        defer l.unlock();
        const found = l.managed.find(session_id) orelse return null;
        const id = try a.dupe(u8, found.session_id);
        const m = l.managed.getPtr(id) orelse return null;
        // Not with the /plan that Gasho types before the message: it does not reach Claude.
        const prompt = util.strOf(payload.get("prompt"));
        const plan = if (prompt) |p| std.mem.eql(u8, sc.trimWhite(p), "/plan") else false;
        if (!plan) {
            if (m.switched.due()) |due| {
                m.switched.tell = null;
                try parts.append(a, try tellText(a, due));
            }
        }
        save = parts.items.len > 0;
        if (m.simplify) try parts.append(a, SIMPLIFY_TOLD);
    }
    if (save) l.save();
    if (parts.items.len == 0) return null;
    return try json.from(a, .{ .hookSpecificOutput = .{
        .hookEventName = "UserPromptSubmit",
        .additionalContext = try std.mem.join(a, "\n\n", parts.items),
    } });
}

/// What the screen is told, once, of the inputs dropped as too old when gasho-daemon started.
pub fn expiredWarning(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    const dropped = dropped: {
        l.lock();
        defer l.unlock();
        break :dropped try l.managed.takeExpired(a, id);
    };
    if (dropped.len == 0) return null;
    const trimmed = sc.trimWhite(dropped[0].text);
    var it = std.unicode.Utf8View.initUnchecked(trimmed).iterator();
    var chars: usize = 0;
    var end: usize = 0;
    while (chars < 40) : (chars += 1) {
        const cp = it.nextCodepointSlice() orelse break;
        end += cp.len;
    }
    const more = if (it.nextCodepointSlice() != null) "…" else "";
    return try std.fmt.allocPrint(a, "保存してから 24 時間を過ぎた入力 {d} 件（「{s}{s}」など）は、送らずに捨てました。必要なら送り直してください。", .{ dropped.len, trimmed[0..end], more });
}

// ---- files sent with an input -------------------------------------------------------------------------------------

/// The base64 the screens send: the standard alphabet, padding or none, trailing bits allowed. The messages are the
/// base64 crate's.
pub fn decodeBase64(a: Allocator, text: []const u8, why: *Why) error{ Failed, OutOfMemory }![]u8 {
    var end = text.len;
    var pad: usize = 0;
    while (end > 0 and text[end - 1] == '=' and pad < 2) : (end -= 1) pad += 1;
    var out: std.ArrayList(u8) = .empty;
    try out.ensureTotalCapacity(a, end / 4 * 3 + 3);
    var bits: u32 = 0;
    var have: u5 = 0;
    for (text[0..end], 0..) |ch, i| {
        const v: u32 = switch (ch) {
            'A'...'Z' => ch - 'A',
            'a'...'z' => ch - 'a' + 26,
            '0'...'9' => ch - '0' + 52,
            '+' => 62,
            '/' => 63,
            else => return why.fail(a, "Invalid symbol {d}, offset {d}.", .{ ch, i }),
        };
        bits = ((bits << 6) | v) & 0xffff;
        have += 6;
        if (have >= 8) {
            have -= 8;
            try out.append(a, @truncate(bits >> have));
        }
    }
    if (end % 4 == 1) return why.fail(a, "Invalid input length: {d}", .{end});
    // Padding, when there is some, completes the last block.
    if (pad > 0 and (end + pad) % 4 != 0) return why.fail(a, "Invalid padding", .{});
    return out.items;
}

/// Saves files sent with an input into the session's attachment folder; returns their paths (in `a`).
pub fn saveAttachments(l: *Launched, a: Allocator, session_id: []const u8, files: []const protocol.InputFile, why: *Why) error{ Failed, OutOfMemory }![]const []const u8 {
    const dir = try l.attachmentsOf(a, session_id);
    fs.makeDirs(l.io, dir, 0o700) catch |e| return why.fail(a, "{s}", .{try osError(a, e)});
    var buf: [32]u8 = undefined;
    // 20261112T130512
    const iso = util.isoTime(&buf, util.nowMs());
    var stamp: std.ArrayList(u8) = .empty;
    for (iso) |ch| {
        if (ch != '-' and ch != ':') try stamp.append(a, ch);
    }
    const s = stamp.items[0..@min(stamp.items.len, 15)];
    var paths: std.ArrayList([]const u8) = .empty;
    for (files, 0..) |f, i| {
        const name = try std.fmt.allocPrint(a, "{s}-{d}-{s}", .{ s, i + 1, try managed_zig.safeFileName(a, f.name) });
        const file = try std.fs.path.join(a, &.{ dir, name });
        var clean: std.ArrayList(u8) = .empty;
        var it = std.unicode.Utf8View.initUnchecked(f.data).iterator();
        while (it.nextCodepointSlice()) |cp| {
            const code = std.unicode.utf8Decode(cp) catch 0;
            if (!js.isSpace(code)) try clean.appendSlice(a, cp);
        }
        const data = try decodeBase64(a, clean.items, why);
        fs.write(l.io, file, data, .{ .exclusive = true }) catch |e| return why.fail(a, "{s}", .{try osError(a, e)});
        try paths.append(a, file);
    }
    return paths.items;
}

// ---- the inputs waiting as the screen lists them ------------------------------------------------------------------

/// The name a file was sent under, from its name or path in a folder of attachments: "<stamp>-<n>-<name>".
pub fn attachmentName(path: []const u8) []const u8 {
    const name = std.fs.path.basename(path);
    var rest = name;
    for (0..2) |_| {
        const at = std.mem.indexOfScalar(u8, rest, '-') orelse return name;
        rest = rest[at + 1 ..];
    }
    return rest;
}

/// An input waiting as the screen lists it: by the request that asked for it (`id`), with its text, and the files sent
/// with it, the @paths of the session's folder of attachments (`attachments`) that the text ends with. In `a`.
pub fn waitingOf(a: Allocator, id: []const u8, text: []const u8, attachments: []const u8, next: bool) Allocator.Error!protocol.WaitingInput {
    const dir = try std.fmt.allocPrint(a, "@{s}/", .{attachments});
    var lines: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, sc.trimEndWhite(text), '\n');
    while (it.next()) |line| try lines.append(a, line);
    var files: std.ArrayList([]const u8) = .empty;
    while (lines.items.len > 0 and std.mem.startsWith(u8, lines.items[lines.items.len - 1], dir)) {
        const line = lines.pop().?;
        try files.insert(a, 0, try a.dupe(u8, attachmentName(line[dir.len..])));
    }
    const joined = try std.mem.join(a, "\n", lines.items);
    return .{
        .id = try a.dupe(u8, id),
        .text = try turns_zig.head(a, js.trim(joined), WAITING_TEXT),
        .files = if (files.items.len > 0) files.items else null,
        .next = next,
    };
}

/// The input as the screen lists it, if it is one of the person's that can be cancelled.
pub fn waitingInput(a: Allocator, q: *const QueuedInput, attachments: []const u8) Allocator.Error!?protocol.WaitingInput {
    if (q.auto or managed_zig.isRename(q.text)) return null;
    const id = q.id orelse return null;
    return try waitingOf(a, id, q.text, attachments, !q.while_busy);
}

// ---- session.input and session.cancelInput ------------------------------------------------------------------------

/// Why `body` is sent as it is and not made the session's goal, if it is not.
fn noGoal(body: []const u8) ?[]const u8 {
    if (body.len == 0) return "文が無いため、ゴールにしませんでした。";
    if (body[0] == '/' or body[0] == '!') return "コマンドはゴールにできないため、そのまま送りました。";
    return if (util.jsLen(body) > MAX_GOAL) "ゴールは 4,000 文字までのため、メッセージとして送りました。" else null;
}

fn sameId(input_id: []const u8, i: QueuedInput) bool {
    return is(i.id, input_id) and !i.auto;
}

/// Takes an input waiting off a session's queue (session.cancelInput), unless it is being typed or was typed already.
pub fn cancelInput(l: *Launched, a: Allocator, session_id: []const u8, input_id: []const u8) (Allocator.Error || Io.Cancelable)!CommandResult {
    // Codex's take it off their own queues: until it is being sent.
    if (codex_daemon.has(l.d, session_id)) {
        if (!try l.d.codex.sessions.?.cancelInput(session_id, input_id)) return launched.failed("この指示は、もう送ったため取り消せません。");
        log("cancelled an input waiting for {s}", .{session_id});
        return launched.result(true);
    }
    if (agents.of(l.d, session_id)) |acp| {
        if (!try acp.cancelInput(session_id, input_id)) return launched.failed("この指示は、もう送ったため取り消せません。");
        log("cancelled an input waiting for {s}", .{session_id});
        return launched.result(true);
    }
    const m = try l.found(a, session_id) orelse
        return launched.failed("このセッションは Gasho から起動したものではないため、指示を取り消せません。");
    const taken = taken: {
        l.lock();
        defer l.unlock();
        break :taken l.managed.dropWhere(m.session_id, input_id, sameId);
    };
    if (taken == 0) return launched.failed("この指示は、もう Claude Code に打ち込んだため取り消せません。");
    log("cancelled an input waiting for {s}", .{m.session_id});
    l.save();
    l.c.emitSessions();
    return launched.result(true);
}

/// Types an input into a session started from Gasho (session.input), from Gasho's screen.
pub fn input(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    text: []const u8,
    switches: Switches,
    files: []const protocol.InputFile,
) error{ OutOfMemory, Canceled }!CommandResult {
    return inputFrom(l, a, request_id, session_id, text, switches, files, .screen);
}

const REACTION_NO_ORCHESTRATION = "Reaction の会話では、オーケストレーションを使えません。";

/// Why the session cannot be given the orchestration tools (orchestration_refused).
pub fn orchestrationRefused(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    const acp = agents.of(l.d, id);
    if (acp) |x| if (x.flavor().kind == .qwen) return "Qwen Code のセッションでは、オーケストレーションを使えません。";
    const m = try l.found(a, id) orelse {
        // A session of Codex's, or one over ACP.
        var chat_ = false;
        var cwd: ?[]const u8 = null;
        var sub: ?@import("../system/orchestration.zig").Subtask = null;
        if (l.d.codex.sessions) |s| if (s.cwdOf(a, id)) |found| {
            cwd = found;
            chat_ = s.isChat(id);
            sub = s.subtask(a, id);
        };
        if (cwd == null) if (acp) |x| {
            cwd = x.cwdOf(a, id);
            chat_ = agents.isChat(l.d, a, id);
            sub = x.subtask(a, id);
        };
        const folder = cwd orelse return null;
        if (chat_) return CHAT_NO_ORCHESTRATION;
        if (sub) |x| if (!x.commander) return SUBTASK_NO_ORCHESTRATION;
        if (try @import("../system/reactions.zig").reactionOfFolder(l.d, a, folder) != null) return REACTION_NO_ORCHESTRATION;
        return null;
    };
    if (m.isChat()) return CHAT_NO_ORCHESTRATION;
    // One that went on with the work of another (commander) gives subtasks itself.
    if (m.subtask) |sub| if (!sub.commander) return SUBTASK_NO_ORCHESTRATION;
    if (try @import("../system/reactions.zig").reactionOfFolder(l.d, a, m.cwd) != null) return REACTION_NO_ORCHESTRATION;
    return null;
}

/// `input`, saying where the input came from. A request that was handled is answered ok, with what was left out.
pub fn inputFrom(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    text: []const u8,
    switches_in: Switches,
    files: []const protocol.InputFile,
    from: InputFrom,
) error{ OutOfMemory, Canceled }!CommandResult {
    // It would work beside the one that went on with its work, in the same folder: only the person has it do so.
    if (from != .screen and try orchestration_reroute.handedTo(l.d, a, session_id) != null) return .{ .ok = false, .@"error" = HANDED_ON };
    var switches = switches_in;
    var left: std.ArrayList(launched.Left) = .empty;
    if (switches.goal) if (noGoal(js.trim(text))) |why| {
        switches.goal = false;
        try left.append(a, .{ .field = .goal, .why = why });
    };
    if (switches.orchestration == true) if (try orchestrationRefused(l, a, session_id)) |why| {
        switches.orchestration = null;
        try left.append(a, .{ .field = .orchestration, .why = try notGiven(a, why) });
    };
    const r = try sendInput(l, a, request_id, session_id, text, switches, files, from);
    return if (r.ok) try launched.without(a, r, left.items) else r;
}

fn sendInput(
    l: *Launched,
    a: Allocator,
    request_id: []const u8,
    session_id: []const u8,
    text: []const u8,
    switches: Switches,
    files: []const protocol.InputFile,
    from: InputFrom,
) error{ OutOfMemory, Canceled }!CommandResult {
    if (codex_daemon.has(l.d, session_id)) {
        return codex_daemon.input(l.d, a, request_id, session_id, text, switches, files, from);
    }
    if (agents.has(l.d, session_id)) {
        return agents.input(l.d, a, request_id, session_id, text, switches, files, from);
    }
    // By the session's id from here on: `session_id` can be one the session had before /clear.
    const m = try l.found(a, session_id) orelse
        return launched.failed("このセッションには Gasho から入力できません。入力できるのは、Gasho が起動したセッションだけです。");
    const id = m.session_id;
    const terminal = m.terminal;
    const hibernated = m.hibernated != null;
    const is_chat = m.isChat();
    if (switches.agent_model != null or switches.agent_effort != null)
        return launched.failed("Claude Code のセッションでは、Codex のモデルと Effort を選べません。");
    var body = sc.trimWhite(text);
    if (body.len == 0 and files.len == 0) return launched.failed("入力が空です。");
    if (util.jsLen(body) > MAX_INPUT) return launched.failed(TOO_LONG);
    // A chat has no shell, and an automation's text is for the agent.
    const automation = from == .automation;
    const message_only = is_chat or automation;
    const shell = if (!message_only) managed_zig.shellInputProblem(body, files.len) else null;
    if (try managed_zig.refusedCommand(a, body) orelse shell) |refused| return launched.failed(refused);
    // A hibernated chat starts again with Read, as a chat started now does.
    const reads = hibernated or m.reads_attachments;
    if (is_chat and files.len > 0 and !reads) return launched.failed(chat.CANNOT_READ_FILES);
    if (switches.goal) {
        body = try std.fmt.allocPrint(a, "/goal {s}", .{body});
    } else if (message_only) {
        body = try chat.claudeChatText(a, body);
    }
    var message = body;
    if (files.len > 0) {
        // Claude Code reads the files mentioned as @path when the message is sent while Claude does not work (#96).
        var why: Why = .{};
        const paths = saveAttachments(l, a, id, files, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return launched.failed(why.text),
        };
        var mentions: std.ArrayList([]const u8) = .empty;
        for (paths) |p| try mentions.append(a, try std.fmt.allocPrint(a, "@{s}", .{p}));
        const joined = try std.mem.join(a, "\n", mentions.items);
        const parts = if (body.len == 0) joined else try std.fmt.allocPrint(a, "{s}\n\n{s}", .{ body, joined });
        // With the cursor right after an @path, Claude Code offers to complete it, and Enter takes the offer: a space
        // after the path closes it.
        message = try std.fmt.allocPrint(a, "{s} ", .{parts});
    }
    const give_tools = if (switches.orchestration) |on| switchOrchestration(l, id, on) else false;
    // A text, with files or not, may be typed while Claude works; a switch or a command waits for the turn to end.
    const plain = !switches.hasFields() and !give_tools and !std.mem.startsWith(u8, message, "/") and
        !std.mem.startsWith(u8, message, "!");
    {
        l.lock();
        defer l.unlock();
        _ = try l.managed.enqueue(id, .{
            .id = request_id,
            .text = message,
            .model = switches.model,
            .effort = if (switches.effort) |e| effortWord(e) else null,
            .ultracode = switches.ultracode,
            .fast = switches.fast,
            .simplify = switches.simplify,
            .plan = switches.plan,
            .orchestration = give_tools,
            .while_busy = plain,
            .as_message = automation,
        });
    }
    // Saved before it is typed, which can wait long: gasho-daemon may be restarted meanwhile.
    l.save();
    const expired = try expiredWarning(l, a, id);
    // One that comes back is started with the hook.
    const untold: ?[]const u8 = if (switches.simplify == true and !hibernated and !m.prompt_hook) NOT_TOLD else null;
    if (hibernated) {
        // Typed once it is back; the screen shows that it is coming back.
        const waking = try asleep.wake(l, id);
        waking.release(l.gpa);
        l.c.emitSessions();
        var r = launched.result(true);
        r.queued = true;
        r.warning = expired;
        return r;
    }
    var outcome: ?InputOutcome = null;
    var failed_note: ?[]const u8 = null;
    // The queue may have held earlier inputs: what happened to those is not this request's to report.
    var why: Why = .{};
    if (flushInputWhy(l, a, id, &why)) |o| {
        if (o) |x| if (is(x.id, request_id)) {
            outcome = x;
        };
    } else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => {
            // The input is back on the queue and is sent later: saying that it failed would invite sending it again.
            log("could not send the input to {s} yet {s}", .{ id, why.text });
            failed_note = "Claude Code の画面を操作できませんでした。入力は待たせてあり、あとで送ります。";
        },
    }
    var queued = false;
    {
        l.lock();
        defer l.unlock();
        const now = if (l.managed.byTerminal(terminal)) |s| s.session_id else id;
        for (try l.managed.waiting(a, now)) |i| queued = queued or is(i.id, request_id);
    }
    l.c.emitSessions();
    var warnings: std.ArrayList([]const u8) = .empty;
    var switched: []const protocol.SwitchField = &.{};
    if (outcome) |o| {
        try warnings.appendSlice(a, o.warnings);
        switched = o.unapplied;
    }
    if (failed_note) |w| try warnings.append(a, w);
    if (expired) |w| try warnings.append(a, w);
    if (untold) |w| try warnings.append(a, w);
    // Each once, in the order first met.
    var unapplied: std.ArrayList(protocol.SwitchField) = .empty;
    for (switched) |f| {
        if (std.mem.indexOfScalar(protocol.SwitchField, unapplied.items, f) == null) try unapplied.append(a, f);
    }
    var r = launched.result(true);
    r.queued = queued;
    if (warnings.items.len > 0) r.warning = try std.mem.join(a, " ", warnings.items);
    if (unapplied.items.len > 0) r.unapplied = unapplied.items;
    return r;
}

/// Switches the orchestration tools that the session has, at once. One without them that sleeps wakes with them; else,
/// whether it is to be given them before the input is typed.
fn switchOrchestration(l: *Launched, id: []const u8, on: bool) bool {
    const waking = asleep.isWaking(l, id);
    l.lock();
    defer l.unlock();
    const m = l.managed.getPtr(id) orelse return false;
    if (m.orchestration) {
        m.switched.set(on);
    } else if (!on) {
        l.managed.askNoOrchestration(id);
    } else if (m.hibernated != null and !waking) {
        // give_orchestration of asleep/orchestrate.rs: one gone on with keeps the instructions of its start, so the rule
        // is told with its next message; one started anew has it in them.
        const anew = m.hibernated.?.unused == true;
        m.orchestration = true;
        m.switched = if (anew) .{} else orchestration.Switched.given;
    } else {
        return true;
    }
    return false;
}

// ---- flushing the queues --------------------------------------------------------------------------------------------

fn spawnFlush(l: *Launched, id: []const u8, name: []const u8) void {
    const own = l.gpa.dupe(u8, id) catch return;
    const own_name = l.gpa.dupe(u8, name) catch return l.gpa.free(own);
    const T = struct {
        fn run(x: *Launched, i: []u8, n: []u8) Io.Cancelable!void {
            defer x.gpa.free(i);
            defer x.gpa.free(n);
            var arena: std.heap.ArenaAllocator = .init(x.gpa);
            defer arena.deinit();
            var why: Why = .{};
            _ = flushInputWhy(x, arena.allocator(), i, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.OutOfMemory => log("a task failed: {t}", .{e}),
                else => log("could not send the waiting input to {s} {s}", .{ n, why.text }),
            };
        }
    };
    l.d.tasks.concurrent(l.io, T.run, .{ l, own, own_name }) catch |e| {
        log("a task failed: {t}", .{e});
        l.gpa.free(own);
        l.gpa.free(own_name);
    };
}

fn isReopening(l: *Launched, id: []const u8) bool {
    l.lock();
    defer l.unlock();
    return l.asleep.reopening.has(id);
}

/// Types the waiting inputs of the sessions started from Gasho, those that can take them now.
pub fn flushWaitingInputs(l: *Launched) void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const Waiting = struct { id: []const u8, name: []const u8 };
    var ids: std.ArrayList(Waiting) = .empty;
    {
        l.lock();
        defer l.unlock();
        const all = l.managed.all(a) catch return;
        for (all) |m| {
            if (m.hibernated == null and l.managed.pending(m.session_id) > 0) {
                const id = a.dupe(u8, m.session_id) catch return;
                const name = a.dupe(u8, m.name) catch return;
                ids.append(a, .{ .id = id, .name = name }) catch return;
            }
        }
    }
    // A failure leaves the input on the queue for the next try.
    for (ids.items) |x| {
        if (isReopening(l, x.id)) continue;
        spawnFlush(l, x.id, x.name);
    }
}

/// Types the next waiting input if the session is idle and no dialog is open: one message per idle period. What
/// happened (null when nothing was tried), in `a`. Fails when a /model picker cannot be closed, or the terminal cannot
/// be used; the input is then back on the queue. A session without the orchestration tools that the input asks for is
/// given them first.
pub fn flushInput(l: *Launched, a: Allocator, session_id: []const u8) !?InputOutcome {
    var why: Why = .{};
    return flushInputWhy(l, a, session_id, &why);
}

/// flushInput, saying why it failed.
pub fn flushInputWhy(l: *Launched, a: Allocator, session_id: []const u8, why: *Why) !?InputOutcome {
    const r = try flushNext(l, a, session_id, why);
    const asks = if (r) |o| o.asks_for_tools else false;
    if (!asks) return r;
    {
        l.lock();
        defer l.unlock();
        if (!try l.asleep.reopening.add(l.gpa, session_id)) return null;
    }
    const given = asleep.giveOrchestration(l, a, session_id);
    {
        l.lock();
        defer l.unlock();
        _ = l.asleep.reopening.remove(l.gpa, session_id);
    }
    const refused = try given;
    // In the terminal it runs in now, if it runs.
    const typed = try flushNext(l, a, session_id, why);
    const not = refused orelse return typed;
    var out = typed orelse r orelse InputOutcome{};
    out.asks_for_tools = false;
    out.unapplied = try std.mem.concat(a, protocol.SwitchField, &.{ out.unapplied, &.{.orchestration} });
    try warn(&out, a, try notGiven(a, not));
    return out;
}

fn flushNext(l: *Launched, a: Allocator, session_id: []const u8, why: *Why) !?InputOutcome {
    const m = try l.record(a, session_id) orelse return null;
    const terminal = m.terminal;
    {
        l.lock();
        defer l.unlock();
        if (!try l.flushing.add(l.gpa, terminal)) return null;
    }
    const r = flushIn(l, a, terminal, why);
    const typed = typed: {
        l.lock();
        defer l.unlock();
        _ = l.flushing.remove(l.gpa, terminal);
        const s = l.managed.byTerminal(terminal) orelse break :typed false;
        break :typed l.managed.typed(s.session_id);
    };
    if (typed) l.save();
    return r;
}

const Here = struct { id: []const u8, pid: i64, name: []const u8, hibernated: bool };

/// The session in `terminal` now: its id (which /clear changes), PID and name.
fn sessionIn(l: *Launched, a: Allocator, terminal: []const u8) Allocator.Error!?Here {
    l.lock();
    defer l.unlock();
    const m = l.managed.byTerminal(terminal) orelse return null;
    return .{ .id = try a.dupe(u8, m.session_id), .pid = m.pid, .name = try a.dupe(u8, m.name), .hibernated = m.hibernated != null };
}

fn settle(l: *Launched, id: []const u8, ms: i64) void {
    {
        l.lock();
        defer l.unlock();
        l.settle_until.put(l.gpa, id, util.nowMs() + ms) catch {};
    }
    l.c.scheduleRefresh(.fromMilliseconds(ms + 100));
}

fn flushIn(l: *Launched, a: Allocator, terminal: []const u8, why: *Why) !?InputOutcome {
    const here = try sessionIn(l, a, terminal) orelse return null;
    const id = here.id;
    const name = here.name;
    const pid = here.pid;
    var pending: usize = 0;
    // A session shown waiting on the question about resuming: no longer once the question is gone or nothing waits.
    var blocked = false;
    {
        l.lock();
        defer l.unlock();
        pending = l.managed.pending(id);
        blocked = l.resume_blocked.has(terminal);
    }
    if (blocked) {
        var gone = here.hibernated or pending == 0;
        if (!gone) {
            const s = try tryScreen(l, a, terminal);
            gone = if (s) |x| !try sc.resumeQuestionShown(a, x.plain) else true;
        }
        if (gone) {
            unblockResume(l, terminal);
            l.lock();
            defer l.unlock();
            _ = l.settle_until.remove(l.gpa, id);
        }
    }
    if (here.hibernated or pending == 0) return null;
    {
        const until = until: {
            l.lock();
            defer l.unlock();
            break :until l.settle_until.get(id);
        };
        if (until) |u| {
            const now = util.nowMs();
            if (u > now) {
                l.c.scheduleRefresh(.fromMilliseconds(u - now + 100));
                return null;
            }
            l.lock();
            defer l.unlock();
            _ = l.settle_until.remove(l.gpa, id);
        }
    }
    var status = try currentStatus(l, a, pid);
    if (status == .busy) sawWork(l, id);
    // A panel that a slash command typed from Gasho opened after flushItem stopped waiting for it, only while Claude has
    // not worked since the command.
    const lately = lately: {
        l.lock();
        defer l.unlock();
        const typed_at = l.command_typed.get(terminal) orelse break :lately false;
        if (util.nowMs() - typed_at >= COMMAND_PANEL_LATE_MS) break :lately false;
        const worked = l.worked_at.get(id);
        break :lately worked == null or worked.? < typed_at;
    };
    if (status == .waiting and lately) {
        if (try closeCommandPanel(l, a, terminal, pid)) |closed| {
            if (closed) {
                log("{s}: closed the panel that a command typed from Gasho opened late", .{name});
                forgetCommand(l, terminal);
                status = try currentStatus(l, a, pid);
            } else log("{s}: could not close the panel that a command typed from Gasho opened", .{name});
        }
    }
    // Claude Code's question about resuming an old, long conversation has the keys. Its file then says that a dialog of
    // its own is open, or still says idle; a permission request says otherwise, and Esc would refuse it.
    var resumed = false;
    var may_ask = false;
    if (status) |st| switch (st) {
        .idle => may_ask = true,
        .waiting => {
            if (try registry(l, a, pid)) |r| may_ask = is(r.waiting_for, DIALOG_OPEN);
        },
        else => {},
    };
    var asking = false;
    if (may_ask) {
        if (try tryScreen(l, a, terminal)) |s| asking = try sc.resumeQuestionShown(a, s.plain);
    }
    if (asking) {
        var resume_why: Why = .{};
        const answer = try launch.answerResumeQuestion(l, a, terminal, &resume_why);
        const answered = answer == .answered;
        const err = answer == .failed;
        if (answered) {
            log("{s}: answered Claude Code's question about resuming the conversation, to type the waiting input", .{name});
            resumed = true;
            unblockResume(l, terminal);
            // Claude Code writes its file once it has drawn the prompt box again.
            for (0..10) |_| {
                status = try currentStatus(l, a, pid);
                if (status != .waiting) break;
                try sleepMs(l, 100);
            }
        } else {
            if (err) {
                log("{s}: could not answer Claude Code's question about resuming {s}", .{ name, resume_why.text });
            } else log("{s}: Claude Code asks about resuming in a form gasho-daemon does not answer", .{name});
            // Tried again later, not at every look: each try presses keys.
            settle(l, id, AUTO_RETRY_MS);
            const added = added: {
                l.lock();
                defer l.unlock();
                break :added try l.resume_blocked.add(l.gpa, terminal);
            };
            if (added) l.c.emitSessions();
            var out: InputOutcome = .{};
            {
                l.lock();
                defer l.unlock();
                const queue = try l.managed.waiting(a, id);
                if (queue.len > 0) out.id = queue[0].id;
            }
            try warn(&out, a, RESUME_UNANSWERED);
            return out;
        }
    }
    const busy = status == .busy;
    var held: ?tool_hold.HeldTools = null;
    if (status != .idle) {
        // Busy after an Enter that came back "unsure", pressed while the session was idle: Claude Code took it.
        {
            l.lock();
            defer l.unlock();
            if (l.managed.peekPtr(id)) |head| {
                if (head.entered and !head.entered_while_busy) head.seen_busy = true;
            }
        }
        // Claude Code's list of background tasks left open is closed first, busy or not.
        if (try tryScreen(l, a, terminal)) |s| {
            if (try sc.tasksDialogOpen(a, s.plain)) {
                log("{s}: closing Claude Code's list of background tasks, left open, before typing", .{name});
                try closeTasks(l, a, terminal);
                l.c.scheduleRefresh(.fromMilliseconds(500));
                return null;
            }
        }
        const has_next = has_next: {
            l.lock();
            defer l.unlock();
            break :has_next l.managed.nextAt(id, true) != null;
        };
        if (!busy or !has_next) return null;
        // A permission dialog that opens as Enter is pressed takes it as a yes: nothing is typed while one may still
        // open, and the next tool call waits until the text is in.
        held = l.c.busy.holdTools(l.c, id) orelse return null;
    }
    defer if (held) |h| {
        const waited = l.c.busy.releaseTools(l.c, id, h);
        if (waited > 0) log("{s}: {d} tool call(s) waited while a message was typed", .{ name, waited });
    };
    var r = try flushItem(l, a, terminal, id, name, busy, held, why);
    if (resumed) if (r) |*o| {
        o.warnings = try std.mem.concat(a, []const u8, &.{ &.{RESUMED_FOR_INPUT}, o.warnings });
    };
    return r;
}

/// The session in `terminal` is no longer shown waiting on the question about resuming.
fn unblockResume(l: *Launched, terminal: []const u8) void {
    const removed = removed: {
        l.lock();
        defer l.unlock();
        break :removed l.resume_blocked.remove(l.gpa, terminal);
    };
    if (removed) l.c.emitSessions();
}

/// Types the switches the item asks for, then its text.
fn typeItem(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    id: []const u8,
    item: *const QueuedInput,
    held_until: ?i64,
    out: *switching.Outcome,
    fail: *switching.Fail,
) !TypeResult {
    if (!item.entered) {
        const h = switchHost(l);
        // The switches asked for with an input, as the session needs them.
        const needed = try switching.switchesNeeded(&h, a, id, .{ .model = item.model, .effort = item.effort, .ultracode = item.ultracode, .fast = item.fast });
        if (item.simplify) |on| {
            l.lock();
            defer l.unlock();
            if (l.managed.getPtr(id)) |m| m.simplify = on;
        }
        if (needed.model != null or needed.effort != null) {
            try switching.switchModel(&h, a, terminal, id, needed.model, needed.effort, out, fail);
        }
        if (needed.ultracode) |on| try switching.setUltracode(&h, a, terminal, on, out, fail);
        // After the model: whether fast mode can be turned on depends on the model the session uses then.
        if (needed.fast) |on| {
            const model_failed = std.mem.indexOfScalar(protocol.SwitchField, out.unapplied.items, .model) != null;
            try switching.setFast(&h, a, terminal, id, on, if (model_failed) null else needed.model, out, fail);
        }
        // Last: turning fast mode on can leave the permission mode it was in.
        if (item.plan) |on| try switching.setPlan(&h, a, terminal, id, on, out, fail);
    }
    return typeText(l, a, terminal, item.text, item.entered, item.auto, held_until, item.as_message, &fail.why);
}

/// The text up to its first white space (`split_whitespace`: also U+3000 and the like).
fn firstWord(t: []const u8) []const u8 {
    var i: usize = 0;
    while (i < t.len) {
        const n = @min(std.unicode.utf8ByteSequenceLength(t[i]) catch 1, t.len - i);
        if (sc.trimStartWhite(t[i..][0..n]).len == 0) break;
        i += n;
    }
    return t[0..i];
}

test "a command's name ends at any white space, the full-width one too" {
    try std.testing.expectEqualStrings("/tasks", firstWord("/tasks\u{3000}more"));
    try std.testing.expectEqualStrings("/add-dir", firstWord("/add-dir /tmp/x"));
    try std.testing.expectEqualStrings("/clear", firstWord("/clear"));
}

/// The rest of flushIn, once the session can take an input: while Claude works (`busy`), with its tool calls `held`.
fn flushItem(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    id: []const u8,
    name: []const u8,
    busy: bool,
    held: ?tool_hold.HeldTools,
    why: *Why,
) !?InputOutcome {
    const screen = (try l.terminals.screen(a, terminal, why)).plain;
    // A /model picker (or its question) still open: closed first. Any other dialog is the person's to answer.
    if ((try sc.modelPickerOptions(a, screen)).len > 0 or try sc.switchQuestion(a, screen) != null) {
        if (busy) return null;
        const h = switchHost(l);
        try switching.closePicker(&h, a, terminal, why);
    } else if (try sc.tasksDialogOpen(a, screen)) {
        log("{s}: closing Claude Code's list of background tasks, left open, before typing", .{name});
        try closeTasks(l, a, terminal);
    } else if (try sc.dialogOpen(a, screen) or (busy and is(try sc.noticeKey(a, screen), "Esc"))) {
        return null;
    }
    if (!busy) {
        l.lock();
        defer l.unlock();
        const queue = try l.managed.waiting(a, id);
        if (queue.len > 0 and queue[0].orchestration) {
            if (l.managed.get(id)) |m| if (!m.orchestration) return .{ .id = queue[0].id, .asks_for_tools = true };
        }
    }
    var item: QueuedInput = item: {
        l.lock();
        defer l.unlock();
        break :item try l.managed.next(a, id, busy) orelse return null;
    };
    if (item.auto) {
        // Counted as sent from here on: while it is typed, it is on no queue.
        l.lock();
        defer l.unlock();
        _ = try l.title_sent.add(l.gpa, id);
    }
    var out: InputOutcome = .{ .id = item.id };
    if (item.recheck) {
        if (try typedBeforeRestart(l, a, id, &item)) {
            log("{s}: the input kept over the restart had been typed already", .{name});
            l.c.emitSessions();
            return out;
        }
        // Not in the transcript: whatever an earlier try did to the prompt box, it is typed from the start.
        item.recheck = false;
        item.typing_at = null;
        item.entered = false;
        item.entered_at = null;
        item.seen_busy = false;
        item.entered_while_busy = false;
        l.lock();
        defer l.unlock();
        try l.managed.typingAs(id, item);
    }
    if (!item.auto and !item.entered) {
        // Saved first: after a restart, only an input marked so can have been typed.
        item.typing_at = util.nowMs();
        {
            l.lock();
            defer l.unlock();
            try l.managed.typingAs(id, item);
        }
        l.save();
    }
    if (item.entered) {
        // Taken since the Enter: by its transcript when it is followed, or else by the session having been busy.
        const followed = try hostFollowsTranscript(l, id);
        if (followed) try reading.pollTails(l.c);
        const taken = if (followed)
            try l.c.busy.promptTaken(l.io, a, id, item.text, item.entered_at orelse 0)
        else
            item.seen_busy;
        if (taken) {
            log("{s}: the input whose Enter was late has been taken", .{name});
            l.c.emitSessions();
            return out;
        }
    }
    const entered_at = util.nowMs();
    var fail: switching.Fail = .{};
    var switched: switching.Outcome = .{};
    const typed = typeItem(l, a, terminal, id, &item, if (held) |h| h.until else null, &switched, &fail) catch |e| {
        // Its Enter may have been pressed: it is looked for in the transcript before it is typed again.
        var back = item;
        if (!back.auto) back.recheck = true;
        {
            l.lock();
            defer l.unlock();
            try l.managed.unshift(id, back);
        }
        if (e != error.EnterNotTaken) {
            why.* = fail.why;
            return e;
        }
        const secs = @divTrunc(UNSURE_RETRY_MS, 1000);
        settle(l, id, UNSURE_RETRY_MS);
        log("{s}: Claude Code did not take the Enter of {s} yet; trying the input again in {d}s", .{ name, fail.command, secs });
        out.warnings = switched.warnings.items;
        out.unapplied = switched.unapplied.items;
        try warn(&out, a, try std.fmt.allocPrint(a, "Claude Code がすぐに反応しなかったので、{d} 秒後にやり直します。", .{secs}));
        l.c.emitSessions();
        return out;
    };
    out.warnings = switched.warnings.items;
    out.unapplied = switched.unapplied.items;
    // Kept on a retry: the item and its Enter stay as they were. What it asked to switch is switched already; only the
    // text waits for the next try.
    var base: QueuedInput = .{
        .id = item.id,
        .text = item.text,
        .auto = item.auto,
        .as_message = item.as_message,
        .while_busy = item.while_busy,
        .kept_at = item.kept_at,
        .saved_at = item.saved_at,
        .typing_at = item.typing_at,
    };
    switch (typed) {
        .not_typed => {
            // A text whose Enter was pressed before stays marked so: it must never be pasted again.
            if (item.entered) {
                base.entered = true;
                base.entered_at = item.entered_at orelse entered_at;
                base.seen_busy = item.seen_busy;
                base.entered_while_busy = item.entered_while_busy;
            }
            {
                l.lock();
                defer l.unlock();
                try l.managed.unshift(id, base);
            }
            settle(l, id, if (item.auto) AUTO_RETRY_MS else RETRY_MS);
            log("{s}: could not type the input; trying again later", .{name});
            try warn(&out, a, "入力欄に入れられませんでした。少ししてから送り直します。");
        },
        .unsure => {
            // Enter was pressed, but the box still held the text: it is never typed again; a later look drops it if it
            // was taken, and presses Enter only if the box still holds it.
            base.entered = true;
            base.entered_at = item.entered_at orelse entered_at;
            base.entered_while_busy = busy or item.entered_while_busy;
            {
                l.lock();
                defer l.unlock();
                try l.managed.unshift(id, base);
            }
            const secs = @divTrunc(UNSURE_RETRY_MS, 1000);
            settle(l, id, UNSURE_RETRY_MS);
            log("{s}: the input was not taken yet; looking again in {d}s", .{ name, secs });
            try warn(&out, a, try std.fmt.allocPrint(a, "送ったことを画面で確かめられませんでした。{d} 秒後に入力欄を見て、まだ残っていれば送ります。", .{secs}));
        },
        .sent => {
            // gasho-daemon's own commands (/rename) open no panel.
            var command: ?[]const u8 = null;
            if (!item.auto) {
                const t = sc.trimStartWhite(item.text);
                if (std.mem.startsWith(u8, t, "/")) command = firstWord(t);
            }
            const pid: ?i64 = pid: {
                l.lock();
                defer l.unlock();
                break :pid if (l.managed.get(id)) |m| m.pid else null;
            };
            if (command != null and pid != null) {
                {
                    l.lock();
                    defer l.unlock();
                    try l.command_typed.put(l.gpa, terminal, util.nowMs());
                }
                if (try panelAfterCommand(l, a, terminal, pid.?)) |closed| {
                    if (closed) {
                        log("{s}: closed the panel that {s} opened", .{ name, command.? });
                        forgetCommand(l, terminal);
                        try warn(&out, a, try std.fmt.allocPrint(a, "{s} の画面は Gasho から操作できないので、閉じました。", .{command.?}));
                    } else {
                        log("{s}: could not close the panel that {s} opened", .{ name, command.? });
                        try warn(&out, a, try std.fmt.allocPrint(a, "{s} の画面を閉じられませんでした。ターミナルで閉じてください。", .{command.?}));
                    }
                }
            } else forgetCommand(l, terminal);
            l.c.scheduleRefresh(.fromMilliseconds(500));
        },
    }
    l.c.emitSessions();
    return out;
}

/// Whether the transcript has a kept input that typing had begun on, as the whole message, since typing began.
fn typedBeforeRestart(l: *Launched, a: Allocator, id: []const u8, item: *const QueuedInput) !bool {
    var file: ?[]const u8 = null;
    if (l.c.reading.get(l.io, id)) |conv| {
        defer conv.release();
        try reading.readConversation(l.io, conv);
        defer conv.mutex.unlock(l.io);
        if (conv.transcript) |t| file = try a.dupe(u8, t);
    }
    if (file == null) file = try transcript.findTranscript(a, l.io, l.d.cfg.claude_dir, id);
    const f = file orelse return false;
    return switching.typedBeforeRestart(a, l.gpa, l.io, f, item.text, item.typing_at orelse item.kept_at orelse 0);
}

// ---- what the screens of the sessions show -------------------------------------------------------------------------

/// How long the screens read again wait for a session's screen (the reads before typing wait the terminal's own
/// timeout). A terminal host answers in milliseconds.
const REFRESH_SCREEN_WAIT_MS: i64 = 1000;

fn contains(set: []const []const u8, id: []const u8) bool {
    for (set) |x| if (std.mem.eql(u8, x, id)) return true;
    return false;
}

const Looked = struct {
    id: []const u8,
    terminal: []const u8,
    planned: ?bool = null,
    arena: std.heap.ArenaAllocator,
    screen: ?[]const u8 = null,
};

fn readOne(l: *Launched, x: *Looked) Io.Cancelable!void {
    const a = x.arena.allocator();
    const S = struct {
        fn get(t: terminal_mod.SessionTerminal, al: Allocator, name: []const u8) terminal_mod.Error![]const u8 {
            var why: Why = .{};
            return (try t.screen(al, name, &why)).plain;
        }
    };
    x.screen = task.withTimeout(l.io, .fromMilliseconds(REFRESH_SCREEN_WAIT_MS), S.get, .{ l.terminals, a, x.terminal }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => null,
    };
}

/// read_managed_screens_of: what the screens of the sessions started from Gasho show (the permission dialog, the status
/// line, plan mode), and, when all of them were read, a look at the model names if they are old. `only`: these sessions
/// only (null: all of them).
pub fn readManagedScreens(l: *Launched, only: ?[]const []const u8) void {
    readScreensOf(l, only) catch |e| switch (e) {
        error.Canceled => l.io.recancel(),
        else => log("a task failed: {t}", .{e}),
    };
}

fn readScreensOf(l: *Launched, only: ?[]const []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var looked: std.ArrayList(Looked) = .empty;
    defer for (looked.items) |*x| x.arena.deinit();
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| {
            if (only) |o| if (!contains(o, m.session_id)) continue;
            if (m.hibernated != null or l.flushing.has(m.terminal)) continue;
            try looked.append(a, .{ .id = m.session_id, .terminal = m.terminal, .arena = .init(l.gpa) });
        }
    }
    // Only those tracked, with whether they were in plan mode.
    var i: usize = 0;
    while (i < looked.items.len) {
        const x = &looked.items[i];
        if (try l.c.info(a, x.id)) |info| {
            x.planned = info.plan;
            i += 1;
        } else {
            x.arena.deinit();
            _ = looked.orderedRemove(i);
        }
    }
    {
        var group: Io.Group = .init;
        defer group.cancel(l.io);
        for (looked.items) |*x| {
            group.concurrent(l.io, readOne, .{ l, x }) catch try readOne(l, x);
        }
        try group.await(l.io);
    }
    var unanswered: std.ArrayList([]const u8) = .empty;
    for (looked.items) |*x| {
        const screen = x.screen orelse {
            try unanswered.append(a, x.terminal);
            continue;
        };
        const sa = x.arena.allocator();
        try busy_zig.Busy.noteDialog(l.c, x.id, try dialogs.permissionDialogText(sa, screen), try sc.questionDialog(sa, screen));
        const state = try sc.statusLine(sa, screen);
        _ = try reading.screenShows(
            l.c,
            x.id,
            if (state) |s| .{ .effort = s.effort, .ultracode = s.ultracode } else null,
            try sc.promptRuleUltracode(sa, screen),
            try sc.promptFast(sa, screen),
            try sc.bannerModel(sa, screen),
        );
        // Not when an input switches it since the screen was read.
        const switching_now = now: {
            l.lock();
            defer l.unlock();
            break :now l.flushing.has(x.terminal);
        };
        if (try sc.modeShown(sa, screen)) |mode| {
            if (!switching_now) {
                if (try l.c.info(sa, x.id)) |info| {
                    if (info.plan == x.planned) notePlan(l, x.id, mode, reading.modeInHooks(l.c, sa, x.id));
                }
            }
        }
        if (state) |s| rememberEffort(l, x.id, s.effort);
        const h = switchHost(l);
        try l.names.closeProbePicker(&h, probes(l), sa, x.id, x.terminal, screen, util.nowMs());
    }
    if (only == null) try probeModelsWhenStale(l, a, unanswered.items);
}

fn probes(l: *Launched) models_mod.Probes {
    return .{ .ctx = l, .vtable = &probe_vtable };
}

const probe_vtable: models_mod.Probes.VTable = .{
    .currentStatus = probeStatus,
    .takeTerminal = probeTake,
    .releaseTerminal = probeRelease,
};

fn probeStatus(ctx: *anyopaque, pid: i64) Io.Cancelable!?protocol.SessionStatus {
    const l = of(ctx);
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    return currentStatus(l, arena.allocator(), pid) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => null,
    };
}

fn probeTake(ctx: *anyopaque, terminal: []const u8) bool {
    const l = of(ctx);
    l.lock();
    defer l.unlock();
    return l.flushing.add(l.gpa, terminal) catch false;
}

fn probeRelease(ctx: *anyopaque, terminal: []const u8) void {
    const l = of(ctx);
    l.lock();
    defer l.unlock();
    _ = l.flushing.remove(l.gpa, terminal);
}

/// When the model names are unknown or old, the /model picker of the newest idle session is opened and closed again.
fn probeModelsWhenStale(l: *Launched, a: Allocator, unanswered: []const []const u8) !void {
    if (l.d.models) |m| {
        if (try l.names.current(l.io, a) == null) try l.names.set(l.io, m);
    }
    var candidates: std.ArrayList(models_mod.Candidate) = .empty;
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| {
            try candidates.append(a, .{
                .session_id = m.session_id,
                .terminal = m.terminal,
                .pid = m.pid,
                .name = m.name,
                .launched_at = m.launched_at,
                .hibernated = m.hibernated != null,
                .idle = false,
                .pending = l.managed.pending(m.session_id),
                .flushing = l.flushing.has(m.terminal),
                .unanswered = contains(unanswered, m.terminal),
            });
        }
    }
    // Not one of an API connection: its picker names other models.
    if (accounts_area.of(l.d)) |x| for (candidates.items) |*c| {
        const account = account: {
            l.lock();
            defer l.unlock();
            const m = l.managed.find(c.session_id) orelse break :account null;
            break :account if (m.account) |id| try a.dupe(u8, id) else null;
        };
        if (account) |id| c.api = x.isApi(id);
    };
    for (candidates.items) |*c| {
        if (try l.c.info(a, c.session_id)) |info| c.idle = info.status == .idle;
    }
    const h = switchHost(l);
    try l.names.probeWhenStale(&h, probes(l), a, candidates.items, util.nowMs());
}
