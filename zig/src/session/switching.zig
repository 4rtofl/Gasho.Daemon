// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The switches typed with an input (daemon/busy.rs): the model and the effort level through Claude Code's /model
//! picker, ultracode with /effort ultracode, fast mode with /fast, plan mode with /plan and Shift+Tab; and the user's
//! messages the transcript recorded (to tell whether an Enter taken late went through, and whether an input kept over a
//! restart was typed).
//!
//! It knows nothing of the Daemon: the caller fills a `Host`.
//!
//!   - `gpa`, `io`, `tasks`: for the task that puts `fastMode` back after /fast (it frees what it takes).
//!   - `terminals`: the sessions' terminals (only `screen` and `keys` are used).
//!   - `ctx` and `vtable`: what only the caller has. Each takes `ctx` first; what it returns is in the arena given.
//!       typeInput       launch.rs's type_input(terminal, text, entered=false, keep_typed=false, hold_until=None)
//!       info            the tracked SessionInfo's model, effort, ultracode and fast (null: not tracked)
//!       models          the names read from the /model picker (models.zig's Names.current)
//!       catalog         catalog_of_session: the account's list of Claude Code's models
//!       runsOnApi       whether the session runs with an API connection
//!       rememberModels  models.zig's Names.remember (its answer), and capabilities sent again when it took them
//!       followsTranscript, readTailsNow, sessionSwitches, fastRecord
//!                       what the followed transcript says (TranscriptMeta's session_switches, fast_records, fast,
//!                       fast_refused); readTailsNow reads what was appended now
//!       fastSettings    the settings file of the session's account (null: none)
//!       setFast         sets the tracked session's `fast`, and sends the sessions again when that changed it
//!       notePlan        conversation.rs's note_plan(id, mode, before = null)
//!       beforePlan      the managed session's before_plan
//!       keepBeforePlan  sets the managed session's before_plan (when there is one), then saves the managed sessions
//!
//! Everything is logged with base/log.zig. Strings of a `Outcome` are in the arena given to the call.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const p = @import("../proto/protocol.zig");
const machine = @import("../core/machine.zig");
const terminal_mod = @import("terminal.zig");
const sc = @import("../visual/screen.zig");
const regex = @import("../visual/regex.zig");
const dialogs = @import("dialogs.zig");
const models_mod = @import("models.zig");
const model_catalog = @import("model_catalog.zig");
const fast_setting = @import("fast_setting.zig");
const transcript = @import("transcript.zig");
const transcript_text = @import("transcript_text.zig");

const Screen = sc.Screen;

/// The most presses of Shift+Tab that go round Claude Code's permission modes, whichever it has (see setPlan).
const MODES_ROUND = 6;
/// How many of a session's user messages are kept (see Prompts.note).
const PROMPTS_KEPT = 20;
/// What Gasho says when turning fast mode on took the session out of auto mode.
pub const AUTO_LEFT = "Fast をオンにしたので、auto mode から外れました（Fast がオンのあいだは auto mode を使えません）。";
/// How long /fast is given to say what it did.
const FAST_WAIT_MS = 5000;

pub const Error = error{
    /// Claude Code did not show that it took the Enter of a command (`Fail.command`: "/model", "/effort ultracode",
    /// "/fast", "/plan"). It may still take it, so nothing else is typed now (keys typed behind it could land in what it
    /// opens); the input is tried again later.
    EnterNotTaken,
    /// The terminal could not be used, or a /model picker could not be closed (`Fail.why`).
    Failed,
    OutOfMemory,
    Canceled,
};

pub const Fail = struct {
    why: Why = .{},
    command: []const u8 = "",

    fn notTaken(f: *Fail, command: []const u8) error{EnterNotTaken} {
        f.command = command;
        return error.EnterNotTaken;
    }
};

/// What typing an input came to (launch.rs's TypeResult).
pub const TypeResult = enum { sent, not_typed, unsure };

/// The part of launch.rs's InputOutcome that the switches fill.
pub const Outcome = struct {
    warnings: std.ArrayList([]const u8) = .empty,
    unapplied: std.ArrayList(p.SwitchField) = .empty,
};

pub const Info = struct {
    model: ?[]const u8 = null,
    effort: ?p.EffortLevel = null,
    ultracode: ?bool = null,
    fast: ?bool = null,
};

/// What the transcript says of /fast: how many of its outputs were read, the state the latest one says, and Claude
/// Code's reason when the latest did not switch it.
pub const FastRecord = struct {
    records: i64 = 0,
    state: ?bool = null,
    refused: ?[]const u8 = null,
};

pub const Host = struct {
    gpa: Allocator,
    io: Io,
    tasks: *Io.Group,
    terminals: terminal_mod.SessionTerminal,
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        typeInput: *const fn (*anyopaque, Allocator, []const u8, []const u8, *Why) terminal_mod.Error!TypeResult,
        info: *const fn (*anyopaque, Allocator, []const u8) Allocator.Error!?Info,
        models: *const fn (*anyopaque, Allocator) Allocator.Error!?machine.Models,
        catalog: *const fn (*anyopaque, Allocator, []const u8) Allocator.Error!?[]const p.CatalogModel,
        runsOnApi: *const fn (*anyopaque, []const u8) bool,
        rememberModels: *const fn (*anyopaque, Allocator, []const u8) (Allocator.Error || Io.Cancelable)!bool,
        followsTranscript: *const fn (*anyopaque, []const u8) Io.Cancelable!bool,
        readTailsNow: *const fn (*anyopaque) (Allocator.Error || Io.Cancelable)!void,
        sessionSwitches: *const fn (*anyopaque, []const u8) Io.Cancelable!i64,
        fastRecord: *const fn (*anyopaque, Allocator, []const u8) (Allocator.Error || Io.Cancelable)!FastRecord,
        fastSettings: *const fn (*anyopaque, Allocator, []const u8) Allocator.Error!?[]const u8,
        setFast: *const fn (*anyopaque, []const u8, bool) void,
        notePlan: *const fn (*anyopaque, []const u8, []const u8) void,
        beforePlan: *const fn (*anyopaque, Allocator, []const u8) Allocator.Error!?[]const u8,
        keepBeforePlan: *const fn (*anyopaque, []const u8, []const u8) (Allocator.Error || Io.Cancelable)!void,
    };

    fn screen(h: *const Host, arena: Allocator, name: []const u8, why: *Why) terminal_mod.Error!Screen {
        return h.terminals.screen(arena, name, why);
    }

    fn keys(h: *const Host, arena: Allocator, name: []const u8, list: []const []const u8, why: *Why) terminal_mod.Error!void {
        return h.terminals.keys(arena, name, list, why);
    }

    fn typeInput(h: *const Host, arena: Allocator, name: []const u8, text: []const u8, why: *Why) terminal_mod.Error!TypeResult {
        return h.vtable.typeInput(h.ctx, arena, name, text, why);
    }

    /// The screen, or null when the terminal cannot be read now.
    fn tryScreen(h: *const Host, arena: Allocator, name: []const u8) error{ OutOfMemory, Canceled }!?Screen {
        var why: Why = .{};
        return h.screen(arena, name, &why) catch |e| switch (e) {
            error.Failed => null,
            else => |x| x,
        };
    }

    fn sleep(h: *const Host, ms: i64) Io.Cancelable!void {
        try h.io.sleep(.fromMilliseconds(ms), .awake);
    }
};

/// Waits until the screen satisfies `done.check(arena, screen)` (polling every `step_ms`, up to `ms`; launch.rs's
/// wait_screen). Null when it did not.
pub fn waitScreen(
    h: *const Host,
    arena: Allocator,
    terminal: []const u8,
    done: anytype,
    ms: i64,
    step_ms: i64,
) error{ OutOfMemory, Canceled }!?Screen {
    var waited: i64 = 0;
    while (waited < ms) {
        try h.sleep(step_ms);
        waited += step_ms;
        if (try h.tryScreen(arena, terminal)) |s| {
            if (try done.check(arena, s)) return s;
        }
    }
    return null;
}

/// Waits for the screen as waitForScreen does (every 200 ms).
fn waitPicker(h: *const Host, arena: Allocator, terminal: []const u8, done: anytype, ms: i64) error{ OutOfMemory, Canceled }!?Screen {
    return waitScreen(h, arena, terminal, done, ms, 200);
}

const BoxIsBack = struct {
    fn check(_: BoxIsBack, a: Allocator, s: Screen) Allocator.Error!bool {
        return try sc.promptBoxLines(a, s.plain) != null and !try sc.dialogOpen(a, s.plain);
    }
};

/// Closes the /model picker, and the question it may have asked, with Esc (nothing is changed). Closed means that the
/// prompt box is back and nothing else has the keys; fails when that does not happen, so nothing is typed into them.
/// (launch.rs's close_picker.)
pub fn closePicker(h: *const Host, arena: Allocator, terminal: []const u8, why: *Why) terminal_mod.Error!void {
    for (0..3) |_| {
        try h.keys(arena, terminal, &.{"Esc"}, why);
        if (try waitPicker(h, arena, terminal, BoxIsBack{}, 3000) != null) return;
    }
    return why.fail(arena, "the /model picker did not close", .{});
}

/// The switches an input asks for, as they were asked (QueuedInput's).
pub const Request = struct {
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    ultracode: ?bool = null,
    fast: ?bool = null,
};

/// The switches an input needs, compared with the session's state (see switchesNeeded).
pub const Needed = struct {
    model: ?p.SessionModel = null,
    effort: ?p.EffortLevel = null,
    ultracode: ?bool = null,
    fast: ?bool = null,
};

fn effortName(e: p.EffortLevel) []const u8 {
    return switch (e) {
        .low => "Low",
        .medium => "Medium",
        .high => "High",
        .xhigh => "xHigh",
        .max => "Max",
        .unrecognized => "?",
    };
}

/// An effort level from the word it is written as ("high"); null for one this version does not know.
fn effortWord(word: []const u8) ?p.EffortLevel {
    const e = std.meta.stringToEnum(p.EffortLevel, word) orelse return null;
    return if (e == .unrecognized) null else e;
}

/// The switches asked for with an input, as the session needs them: compared with its state first, so what an earlier
/// try switched is not switched again.
pub fn switchesNeeded(h: *const Host, arena: Allocator, session_id: []const u8, item: Request) Allocator.Error!Needed {
    const info = try h.vtable.info(h.ctx, arena, session_id) orelse Info{};
    var needed: Needed = .{};
    if (item.model) |m| {
        if (model_catalog.isValue(m)) {
            const models = try h.vtable.models(h.ctx, arena);
            const catalog = try h.vtable.catalog(h.ctx, arena, session_id);
            if (!try models_mod.sameModel(arena, models, catalog, info.model, m)) needed.model = m;
        }
    }
    if (item.effort) |w| {
        if (effortWord(w)) |e| {
            if (info.effort == null or info.effort.? != e) needed.effort = e;
        }
    }
    if (item.ultracode) |u| {
        if (info.ultracode == null or info.ultracode.? != u) needed.ultracode = u;
    }
    if (item.fast) |f| {
        if (info.fast == null or info.fast.? != f) needed.fast = f;
    }
    return needed;
}

/// The row of the /model picker an option is on, counting the "More models" line, which the cursor stops on too.
fn rowOf(option: usize, more: ?sc.MoreModels) usize {
    return option + @intFromBool(if (more) |m| option >= m.after else false);
}

/// Moves the /model picker's cursor by `steps` rows (down when more than 0).
fn moveCursor(h: *const Host, arena: Allocator, terminal: []const u8, steps: i64, why: *Why) terminal_mod.Error!void {
    if (steps == 0) return;
    const keys = try arena.alloc([]const u8, @intCast(@abs(steps)));
    @memset(keys, if (steps > 0) "Down" else "Up");
    try h.keys(arena, terminal, keys, why);
}

/// What stepping the /model picker's effort level came to (see stepEffort).
const Stepped = enum {
    set,
    /// The model does not have the level: put back as it was.
    unsupported,
    /// The picker shows no effort level: nothing pressed.
    unread,
    /// The level could not be put back.
    lost,
};

fn at(e: p.EffortLevel) i64 {
    for (dialogs.EFFORT_LEVELS, 0..) |x, i| {
        if (x == e) return @intCast(i);
    }
    return 0;
}

const EffortIsNot = struct {
    now: p.EffortLevel,
    fn check(c: EffortIsNot, a: Allocator, s: Screen) Allocator.Error!bool {
        const e = try dialogs.pickerEffort(a, s.plain) orelse return false;
        return e != c.now;
    }
};

const Anything = struct {
    fn check(_: Anything, _: Allocator, _: Screen) Allocator.Error!bool {
        return true;
    }
};

fn walk(h: *const Host, arena: Allocator, terminal: []const u8, from: p.EffortLevel, goal: p.EffortLevel, why: *Why) terminal_mod.Error!p.EffortLevel {
    var now = from;
    for (0..dialogs.EFFORT_LEVELS.len) |_| {
        if (now == goal) break;
        try h.keys(arena, terminal, &.{if (at(goal) > at(now)) "Right" else "Left"}, why);
        const moved = try waitPicker(h, arena, terminal, EffortIsNot{ .now = now }, 1500);
        // It did not move: the last level in that direction.
        const s = moved orelse break;
        const next = try dialogs.pickerEffort(arena, s.plain) orelse break;
        const passed = (at(next) - at(goal)) * (at(now) - at(goal)) < 0;
        now = next;
        if (passed) break; // the model skips `goal`
    }
    return now;
}

/// Steps the /model picker's effort level to `to` with ←/→, one press at a time, reading the picker after each: a model
/// may lack some levels, and the picker then skips them. When `to` cannot be reached, the level is put back. Returns
/// what that came to, and what the picker shows at the end, when known.
fn stepEffort(h: *const Host, arena: Allocator, terminal: []const u8, to: p.EffortLevel, why: *Why) terminal_mod.Error!struct { Stepped, ?p.EffortLevel } {
    const first = try waitPicker(h, arena, terminal, Anything{}, 3000) orelse return .{ .unread, null };
    const before = try dialogs.pickerEffort(arena, first.plain) orelse return .{ .unread, null };
    const reached = try walk(h, arena, terminal, before, to, why);
    if (reached == to) return .{ .set, to };
    if (reached == before) return .{ .unsupported, before };
    const back = try walk(h, arena, terminal, reached, before, why);
    return if (back == before) .{ .unsupported, before } else .{ .lost, null };
}

/// The message of a failure, when the switch is given up: nothing is switched, the session keeps its model and effort
/// level.
fn kept(arena: Allocator, out: *Outcome, why: []const u8, what: []const u8, model: bool, effort: bool) Allocator.Error!void {
    try out.warnings.append(arena, try std.fmt.allocPrint(arena, "{s}{s}のまま送ります。", .{ why, what }));
    if (model) try out.unapplied.append(arena, .model);
    if (effort) try out.unapplied.append(arena, .effort);
}

const PickerShown = struct {
    fn check(_: PickerShown, a: Allocator, s: Screen) Allocator.Error!bool {
        return (try sc.modelPickerOptions(a, s.plain)).len > 0;
    }
};
const OnMore = struct {
    fn check(_: OnMore, a: Allocator, s: Screen) Allocator.Error!bool {
        const x = try sc.moreModels(a, s.plain) orelse return false;
        return x.cursor and !x.open;
    }
};
const MoreOpened = struct {
    after: usize,
    fn check(c: MoreOpened, a: Allocator, s: Screen) Allocator.Error!bool {
        const x = try sc.moreModels(a, s.plain) orelse return false;
        return x.open and (try sc.modelPickerOptions(a, s.plain)).len > c.after;
    }
};
const CursorOn = struct {
    to: usize,
    fn check(c: CursorOn, a: Allocator, s: Screen) Allocator.Error!bool {
        const options = try sc.modelPickerOptions(a, s.plain);
        return c.to < options.len and options[c.to].cursor;
    }
};
const ReadyToApply = struct {
    target: ?usize,
    level: ?p.EffortLevel,
    fn check(c: ReadyToApply, a: Allocator, s: Screen) Allocator.Error!bool {
        const to = c.target orelse return false;
        if (!try (CursorOn{ .to = to }).check(a, s)) return false;
        const level = c.level orelse return true;
        const shown = try dialogs.pickerEffort(a, s.plain) orelse return false;
        return shown == level;
    }
};

/// Switches the model and/or the effort level for this session only, through Claude Code's /model picker: the cursor is
/// moved to the model (it starts on the current one), ←/→ step the effort level, and "s" applies both to this session
/// only. Enter would save them as the default for every new session, so Enter is never pressed on a model: only on "More
/// models", to open the other models of the account's list (4rtofl/Gasho.Epic#1159), which are found by the list's
/// names. What could not be switched goes into `out`.
pub fn switchModel(
    h: *const Host,
    arena: Allocator,
    terminal: []const u8,
    session_id: []const u8,
    model: ?p.SessionModel,
    effort: ?p.EffortLevel,
    out: *Outcome,
    fail: *Fail,
) Error!void {
    const why = &fail.why;
    const what: []const u8 = if (model != null and effort != null)
        "いまのモデルと Effort"
    else if (model != null)
        "いまのモデル"
    else
        "いまの Effort";
    const switches_before = try h.vtable.sessionSwitches(h.ctx, session_id);
    const typed = try h.typeInput(arena, terminal, "/model", why);
    if (typed == .unsure) return fail.notTaken("/model");
    if (typed == .not_typed) {
        return kept(arena, out, "モデルの選択画面を開けませんでした。", what, model != null, effort != null);
    }
    const Give = struct {
        h: *const Host,
        arena: Allocator,
        terminal: []const u8,
        out: *Outcome,
        why: *Why,
        what: []const u8,
        model: bool,
        effort: bool,

        fn up(g: @This(), reason: []const u8) terminal_mod.Error!void {
            try closePicker(g.h, g.arena, g.terminal, g.why);
            try kept(g.arena, g.out, reason, g.what, g.model, g.effort);
        }
    };
    const give: Give = .{
        .h = h,
        .arena = arena,
        .terminal = terminal,
        .out = out,
        .why = why,
        .what = what,
        .model = model != null,
        .effort = effort != null,
    };
    const opened = try waitPicker(h, arena, terminal, PickerShown{}, 3000) orelse
        return give.up("モデルの選択画面を開けませんでした。");
    // An API connection's picker names its own model for every one of Claude's.
    if (!h.vtable.runsOnApi(h.ctx, session_id)) _ = try h.vtable.rememberModels(h.ctx, arena, opened.plain);
    var options = try sc.modelPickerOptions(arena, opened.plain);
    var more = try sc.moreModels(arena, opened.plain);
    var cursor_at: ?usize = null;
    for (options, 0..) |o, i| {
        if (o.cursor) {
            cursor_at = i;
            break;
        }
    }
    var target = cursor_at;
    if (model) |m| {
        const catalog = try h.vtable.catalog(h.ctx, arena, session_id);
        const name = models_mod.modelName(try h.vtable.models(h.ctx, arena), catalog, m);
        // The row the cursor is on.
        var from = if (more != null and more.?.cursor) more.?.after else rowOf(cursor_at orelse 0, more);
        var found = try dialogs.pickerOption(arena, options, m, catalog);
        // Another of the account's models, not shown: among those "More models" opens.
        const listed = model_catalog.alias(m) == null and if (catalog) |c| for (c) |x| {
            if (std.mem.eql(u8, x.value, m)) break true;
        } else false else false;
        if (found == null and listed and more != null and !more.?.open) {
            const after = more.?.after;
            try moveCursor(h, arena, terminal, @as(i64, @intCast(after)) - @as(i64, @intCast(from)), why);
            if (try waitPicker(h, arena, terminal, OnMore{}, 3000) == null) return give.up("モデルを選べませんでした。");
            // On "More models", Enter only opens it.
            try h.keys(arena, terminal, &.{"Enter"}, why);
            const open = try waitPicker(h, arena, terminal, MoreOpened{ .after = after }, 3000) orelse
                return give.up("ほかのモデルの一覧を開けませんでした。");
            options = try sc.modelPickerOptions(arena, open.plain);
            more = try sc.moreModels(arena, open.plain);
            from = after;
            found = try dialogs.pickerOption(arena, options, m, catalog);
        }
        const to = found orelse
            return give.up(try std.fmt.allocPrint(arena, "{s} はこのセッションでは選べません。", .{name}));
        target = to;
        try moveCursor(h, arena, terminal, @as(i64, @intCast(rowOf(to, more))) - @as(i64, @intCast(from)), why);
        if (try waitPicker(h, arena, terminal, CursorOn{ .to = to }, 3000) == null) {
            return give.up("モデルを選べませんでした。");
        }
    } else if (cursor_at == null or !options[cursor_at.?].current) {
        // Effort only: "s" applies the model under the cursor too, so it must be the one the session uses (✔).
        return give.up("選択画面で、いまのモデルが見つかりませんでした。");
    }
    // The effort level the picker must show when "s" is pressed (null: the picker shows none).
    var level: ?p.EffortLevel = null;
    if (effort) |e| {
        const outcome, const shown = try stepEffort(h, arena, terminal, e, why);
        level = shown;
        if (outcome != .set) {
            const reason = try std.fmt.allocPrint(arena, "Effort を {s} にできませんでした{s}。", .{
                effortName(e),
                if (outcome == .unsupported) "（このモデルでは選べません）" else "",
            });
            if (outcome == .lost or model == null) return give.up(reason);
            // The level is as it was; the model is still switched.
            try out.warnings.append(arena, try std.fmt.allocPrint(arena, "{s}モデルだけ切り替えます。", .{reason}));
            try out.unapplied.append(arena, .effort);
        }
    }
    // Right before "s": the cursor must still be on the row to apply, and the picker must show the level to apply (an
    // arrow key taken late would have changed it).
    if (try waitPicker(h, arena, terminal, ReadyToApply{ .target = target, .level = level }, 3000) == null) {
        return give.up("モデルを選べませんでした。");
    }
    try h.keys(arena, terminal, &.{"s"}, why);
    // In a conversation Claude Code has cached, switching asks first, because the whole history is read again. The
    // switch was asked for in Gasho, so the answer is "Yes" (still for this session only). Any other question with the
    // same choices (a hook may ask to confirm) is for the person, and the switch is cancelled. Done when the transcript
    // records a new "… for this session only" (the screen can still show earlier ones); a session whose transcript is
    // not followed yet falls back to the output of the latest /model on the screen.
    var note: ?[]const u8 = null;
    var answered = false;
    var done = false;
    for (0..40) |_| {
        if (done) break;
        try h.sleep(200);
        const s = try h.tryScreen(arena, terminal) orelse continue;
        if (try sc.switchQuestion(arena, s.plain)) |q| {
            if (answered) continue; // answered already; the question is going away
            if (!q.about_cache or !q.on_yes) {
                return give.up("Claude Code が切り替えの確認を求めたので、切り替えませんでした。");
            }
            try h.keys(arena, terminal, &.{"Enter"}, why);
            answered = true;
            note = try std.fmt.allocPrint(arena, "{s}を切り替えたので、次の返答では会話の履歴を読み直します（時間とトークンが多くかかります）。", .{
                @as([]const u8, if (model != null) "モデル" else "Effort "),
            });
            continue;
        }
        if (try sc.dialogOpen(arena, s.plain) or try sc.promptBoxLines(arena, s.plain) == null) continue;
        if (try h.vtable.followsTranscript(h.ctx, session_id)) {
            try h.vtable.readTailsNow(h.ctx);
            done = try h.vtable.sessionSwitches(h.ctx, session_id) > switches_before;
        } else done = try dialogs.switchedForSession(arena, s.plain);
    }
    if (!done) {
        try closePicker(h, arena, terminal, why);
        try out.warnings.append(arena, "モデルと Effort を切り替えられたか確かめられませんでした。");
        return;
    }
    if (note) |n| try out.warnings.append(arena, n);
}

/// The mark in the rule above the prompt box must show the new state twice in a row: a frame being redrawn can lack the
/// rule's label for a moment.
const UltracodeShown = struct {
    on: bool,
    seen: *u32,
    fn check(c: UltracodeShown, a: Allocator, s: Screen) Allocator.Error!bool {
        const shown = try sc.promptRuleUltracode(a, s.plain);
        c.seen.* = if (shown != null and shown.? == c.on) c.seen.* + 1 else 0;
        return c.seen.* >= 2;
    }
};

fn onOff(on: bool) []const u8 {
    return if (on) "オン" else "オフ";
}

/// Turns ultracode on or off for this session only (`/effort ultracode on|off`; the effort level stays).
pub fn setUltracode(h: *const Host, arena: Allocator, terminal: []const u8, on: bool, out: *Outcome, fail: *Fail) Error!void {
    const command = if (on) "/effort ultracode on" else "/effort ultracode off";
    var ok = false;
    switch (try h.typeInput(arena, terminal, command, &fail.why)) {
        .unsure => return fail.notTaken("/effort ultracode"),
        .not_typed => {},
        .sent => {
            var seen: u32 = 0;
            ok = try waitPicker(h, arena, terminal, UltracodeShown{ .on = on, .seen = &seen }, 3000) != null;
        },
    }
    if (!ok) {
        try out.warnings.append(arena, try std.fmt.allocPrint(arena, "Ultracode を{s}にできませんでした。", .{onOff(on)}));
        try out.unapplied.append(arena, .ultracode);
    }
}

/// Whether a model has no fast mode (Claude Code's fast mode is for Fable 5.2, Opus 5.5 and Opus 5; with another
/// model, `/fast on` switches the session to Opus).
fn withoutFast(name: []const u8) bool {
    return regex.of("(?i)\\b(sonnet|haiku)\\b").isMatch(name);
}

const WithoutFast = struct { name: []const u8, listed: bool };

/// The name of the model the session uses once `switched` (the model just switched to, if any) is applied, when that
/// model has no fast mode; null otherwise, and when it is not known. The account's list of Claude Code's models says
/// which have it (supportsFastMode; 4rtofl/Gasho.Epic#1159), and `listed` is then true; without it, Sonnet and Haiku
/// have none.
fn modelWithoutFast(h: *const Host, arena: Allocator, session_id: []const u8, switched: ?p.SessionModel) Allocator.Error!?WithoutFast {
    const models = try h.vtable.models(h.ctx, arena);
    const current: ?[]const u8 = if (try h.vtable.info(h.ctx, arena, session_id)) |i| i.model else null;
    const catalog = try h.vtable.catalog(h.ctx, arena, session_id);
    const name: []const u8 = if (switched) |m| name: {
        if (!std.mem.eql(u8, m, "default")) break :name models_mod.modelName(models, catalog, m);
        for ((models orelse return null).options) |o| {
            if (std.mem.eql(u8, o.id, "default")) break :name o.name;
        }
        return null;
    } else current orelse return null;
    var listed: ?p.CatalogModel = null;
    if (catalog) |c| {
        if (switched != null and model_catalog.alias(switched.?) == null) {
            for (c) |x| {
                if (std.mem.eql(u8, x.value, switched.?)) {
                    listed = x;
                    break;
                }
            }
        } else {
            const base = try std.ascii.allocLowerString(arena, sc.trimWhite(transcript_text.baseModel(name)));
            for (c) |x| {
                if (std.ascii.eqlIgnoreCase(x.display_name, base)) {
                    listed = x;
                    break;
                }
            }
        }
    }
    if (listed) |x| return if (x.fast == true) null else .{ .name = name, .listed = true };
    return if (withoutFast(name)) .{ .name = name, .listed = false } else null;
}

fn putBackTask(gpa: Allocator, io: Io, label: []const u8, file: []const u8, before: fast_setting.Remembered) Io.Cancelable!void {
    defer {
        before.deinit(gpa);
        gpa.free(label);
        gpa.free(file);
    }
    for ([_]i64{ 500, 1500, 3000 }) |wait| {
        try io.sleep(.fromMilliseconds(wait), .awake);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        var why: Why = .{};
        const wrote = fast_setting.putBack(arena.allocator(), io, file, before, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => return log("{s}: cannot put fastMode back {s}", .{ label, why.text }),
            error.OutOfMemory => return log("{s}: cannot put fastMode back out of memory", .{label}),
        };
        if (wrote) log("{s}: put fastMode in {s} back as it was before /fast", .{ label, file });
    }
}

/// Puts `fastMode` in `file` back as it was before /fast, now and again a little later: Claude Code saves it as it
/// switches, and may write the file after it has printed what it did.
fn putBackFastSetting(h: *const Host, session_id: []const u8, file: []const u8, before: fast_setting.Remembered) Allocator.Error!void {
    const label = try h.gpa.dupe(u8, session_id);
    errdefer h.gpa.free(label);
    const owned_file = try h.gpa.dupe(u8, file);
    errdefer h.gpa.free(owned_file);
    const owned = try before.dupe(h.gpa);
    errdefer owned.deinit(h.gpa);
    h.tasks.concurrent(h.io, putBackTask, .{ h.gpa, h.io, label, owned_file, owned }) catch return error.OutOfMemory;
}

const LeftAuto = struct {
    fn check(_: LeftAuto, a: Allocator, s: Screen) Allocator.Error!bool {
        if (try sc.promptBoxLines(a, s.plain) == null) return false;
        const mode = try sc.permissionModeShown(a, s.plain) orelse return true;
        return !std.mem.eql(u8, mode, "auto");
    }
};

fn fastFailed(arena: Allocator, out: *Outcome, on: bool, reason: ?[]const u8) Allocator.Error!void {
    try out.warnings.append(arena, if (reason) |w|
        try std.fmt.allocPrint(arena, "Fast を{s}にできませんでした。Claude Code：{s}", .{ onOff(on), w })
    else
        try std.fmt.allocPrint(arena, "Fast を{s}にできませんでした。", .{onOff(on)}));
    try out.unapplied.append(arena, .fast);
}

/// Turns fast mode on or off for this session only (`/fast on|off`). Not typed when the model has no fast mode
/// (`switched`: the model the input switched to). Done when the transcript records what /fast printed ("Fast mode ON";
/// Claude Code's reason when it refused, which the warning quotes), or, for a session whose transcript is not followed
/// yet, when the screen shows the `↯` (or no longer does) twice in a row. `fastMode` in the account's settings is put
/// back as it was before (see fast_setting.zig). Turning it on leaves auto mode, which the warning tells.
pub fn setFast(
    h: *const Host,
    arena: Allocator,
    terminal: []const u8,
    session_id: []const u8,
    on: bool,
    switched: ?p.SessionModel,
    out: *Outcome,
    fail: *Fail,
) Error!void {
    const why = &fail.why;
    if (on) {
        if (try modelWithoutFast(h, arena, session_id, switched)) |w| {
            try out.warnings.append(arena, if (w.listed)
                try std.fmt.allocPrint(arena, "{s} には Fast が無いので、Fast をオンにしませんでした。", .{w.name})
            else
                try std.fmt.allocPrint(arena, "{s} には Fast が無いので、Fast をオンにしませんでした（Fast は Fable 5.2・Opus 5.5・Opus 5 で使えます）。", .{w.name}));
            try out.unapplied.append(arena, .fast);
            return;
        }
    }
    const settings = try h.vtable.fastSettings(h.ctx, arena, session_id);
    var remembered: ?fast_setting.Remembered = null;
    if (settings) |file| {
        var w: Why = .{};
        remembered = fast_setting.remember(arena, h.io, file, &w) catch |e| switch (e) {
            error.Failed => none: {
                log("{s}: cannot read fastMode before /fast {s}", .{ session_id, w.text });
                break :none null;
            },
            else => |x| return x,
        };
    }
    var mode_before: ?[]const u8 = null;
    if (try h.tryScreen(arena, terminal)) |s| mode_before = try sc.permissionModeShown(arena, s.plain);
    const followed = try h.vtable.followsTranscript(h.ctx, session_id);
    const records_before = (try h.vtable.fastRecord(h.ctx, arena, session_id)).records;
    const command = if (on) "/fast on" else "/fast off";
    const typed = h.typeInput(arena, terminal, command, why);
    // Whatever came of it, the default Claude Code saved is put back.
    if (remembered) |before| try putBackFastSetting(h, session_id, settings.?, before);
    switch (try typed) {
        .unsure => return fail.notTaken("/fast"),
        .not_typed => return fastFailed(arena, out, on, null),
        .sent => {},
    }
    var answered = false;
    var seen: u32 = 0;
    // What it came to: the state, or why it was not switched.
    var outcome: ?union(enum) { state: bool, refused: ?[]const u8 } = null;
    for (0..FAST_WAIT_MS / 200) |_| {
        try h.sleep(200);
        const s = try h.tryScreen(arena, terminal) orelse continue;
        // Like a model switch, a change of fast mode reads the whole history again: Claude Code may ask first.
        if (try sc.switchQuestion(arena, s.plain)) |q| {
            if (answered) continue;
            if (!q.about_cache or !q.on_yes) {
                try h.keys(arena, terminal, &.{"Esc"}, why);
                try out.warnings.append(arena, "Claude Code が切り替えの確認を求めたので、Fast を切り替えませんでした。");
                try out.unapplied.append(arena, .fast);
                return;
            }
            try h.keys(arena, terminal, &.{"Enter"}, why);
            answered = true;
            continue;
        }
        if (try sc.dialogOpen(arena, s.plain) or try sc.promptBoxLines(arena, s.plain) == null) continue;
        if (followed) {
            try h.vtable.readTailsNow(h.ctx);
            const r = try h.vtable.fastRecord(h.ctx, arena, session_id);
            if (r.records > records_before) {
                outcome = if (r.refused) |reason|
                    .{ .refused = reason }
                else if (r.state) |state|
                    .{ .state = state }
                else
                    .{ .refused = null };
                break;
            }
        } else {
            seen = if (try sc.promptFast(arena, s.plain) == on) seen + 1 else 0;
            if (seen >= 2) {
                outcome = .{ .state = on };
                break;
            }
        }
    }
    if (outcome == null) return fastFailed(arena, out, on, null);
    switch (outcome.?) {
        .refused => |reason| return fastFailed(arena, out, on, reason),
        .state => |now| if (now != on) return fastFailed(arena, out, on, null),
    }
    h.vtable.setFast(h.ctx, session_id, on);
    if (answered) {
        try out.warnings.append(arena, "Fast を切り替えたので、次の返答では会話の履歴を読み直します（時間とトークンが多くかかります）。");
    }
    if (on and mode_before != null and std.mem.eql(u8, mode_before.?, "auto")) {
        if (try waitPicker(h, arena, terminal, LeftAuto{}, 1000) != null) try out.warnings.append(arena, AUTO_LEFT);
    }
}

/// The permission mode that the screen shows under the prompt box twice in a row, once it is one that is wanted: any
/// (`wanted` and `but` null), `wanted`, or any other than `but`.
const ModeTwice = struct {
    wanted: ?[]const u8 = null,
    but: ?[]const u8 = null,
    seen: *?[]const u8,

    fn check(c: ModeTwice, a: Allocator, s: Screen) Allocator.Error!bool {
        var now = try sc.modeShown(a, s.plain);
        if (now) |m| {
            if (c.wanted) |w| {
                if (!std.mem.eql(u8, m, w)) now = null;
            }
            if (c.but) |b| {
                if (std.mem.eql(u8, m, b)) now = null;
            }
        }
        const before = c.seen.*;
        c.seen.* = now;
        return now != null and before != null and std.mem.eql(u8, now.?, before.?);
    }
};

/// A frame being redrawn can lack the mode, or still show the one before.
fn modeOnScreen(h: *const Host, arena: Allocator, terminal: []const u8, wanted: ?[]const u8, but: ?[]const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    var seen: ?[]const u8 = null;
    const shown = try waitPicker(h, arena, terminal, ModeTwice{ .wanted = wanted, .but = but, .seen = &seen }, 3000) orelse return null;
    return sc.modeShown(arena, shown.plain);
}

/// Types /plan, which leaves a session in plan mode as it is. Whether it is in plan mode then.
fn typePlan(h: *const Host, arena: Allocator, terminal: []const u8, fail: *Fail) Error!bool {
    return switch (try h.typeInput(arena, terminal, "/plan", &fail.why)) {
        .unsure => fail.notTaken("/plan"),
        .not_typed => false,
        .sent => try modeOnScreen(h, arena, terminal, sc.PLAN, null) != null,
    };
}

fn planFailed(arena: Allocator, out: *Outcome, on: bool, reason: []const u8) Allocator.Error!void {
    try out.warnings.append(arena, try std.fmt.allocPrint(arena, "Plan を{s}にできませんでした。{s}", .{ onOff(on), reason }));
    try out.unapplied.append(arena, .plan);
}

/// Puts the session in plan mode (`/plan`), or back in the mode it was in before (Shift+Tab, which goes round the modes:
/// no command names one). It is left in no other: one that asks the person about less than the mode before would be a
/// permission they did not give.
pub fn setPlan(
    h: *const Host,
    arena: Allocator,
    terminal: []const u8,
    session_id: []const u8,
    on: bool,
    out: *Outcome,
    fail: *Fail,
) Error!void {
    const mode = try modeOnScreen(h, arena, terminal, null, null) orelse
        return planFailed(arena, out, on, "Claude Code の画面から、許可のモードを読めませんでした。");
    if (on == std.mem.eql(u8, mode, sc.PLAN)) {
        h.vtable.notePlan(h.ctx, session_id, mode);
        return;
    }
    if (on) {
        // Kept first: the /plan may be taken after Gasho stopped waiting for it.
        try h.vtable.keepBeforePlan(h.ctx, session_id, mode);
        if (try typePlan(h, arena, terminal, fail)) {
            h.vtable.notePlan(h.ctx, session_id, sc.PLAN);
        } else {
            h.vtable.notePlan(h.ctx, session_id, mode);
            try planFailed(arena, out, on, "/plan を打っても、許可のモードが変わりませんでした。");
        }
        return;
    }
    // Not known of one that was in plan mode already when Gasho first heard of its mode: the one that asks.
    const back = try h.vtable.beforePlan(h.ctx, arena, session_id) orelse "manual";
    var now: ?[]const u8 = mode;
    var reason: []const u8 = "前のモードに戻れなかったため、Plan のままにしています。";
    for (0..MODES_ROUND) |_| {
        var why: Why = .{};
        h.keys(arena, terminal, &.{"Shift Tab"}, &why) catch |e| switch (e) {
            error.Failed => {
                log("{s}: could not press Shift+Tab {s}", .{ session_id, why.text });
                reason = "この端末は、更新する前の gasho-daemon が用意したもので、Shift+Tab を送れません。セッションが休止して再開したあとは、切り替えられます。";
                break;
            },
            else => |x| return x,
        };
        const before = now;
        now = try modeOnScreen(h, arena, terminal, null, before);
        if (now != null and std.mem.eql(u8, now.?, back)) {
            h.vtable.notePlan(h.ctx, session_id, back);
            return;
        }
        if (now == null or std.mem.eql(u8, now.?, sc.PLAN)) break;
    }
    if ((now != null and std.mem.eql(u8, now.?, sc.PLAN)) or try typePlan(h, arena, terminal, fail)) {
        h.vtable.notePlan(h.ctx, session_id, sc.PLAN);
    } else {
        reason = "前のモードに戻れませんでした。ターミナルで、許可のモードを確かめてください。";
    }
    try planFailed(arena, out, on, reason);
}

// ---- the user's messages the transcript recorded ----

/// The text of a user's message (its text blocks), or null for another entry.
pub fn userText(arena: Allocator, e: p.TranscriptEntry) Allocator.Error!?[]const u8 {
    if (e.role != .user or e.is_sidechain == true) return null;
    var texts: std.ArrayList([]const u8) = .empty;
    for (e.blocks) |b| switch (b) {
        .text => |t| try texts.append(arena, t.text),
        else => {},
    };
    const text = try std.mem.join(arena, "\n", texts.items);
    return if (text.len == 0) null else text;
}

/// A slash command the user ran, as the transcript shows it (`/name args`, a system entry; see transcript.zig's command
/// note), or null for another entry.
pub fn commandText(e: p.TranscriptEntry) ?[]const u8 {
    if (e.role != .system or e.is_sidechain == true or e.compaction != null) return null;
    if (e.blocks.len != 1) return null;
    return switch (e.blocks[0]) {
        .text => |t| if (std.mem.startsWith(u8, t.text, "/")) t.text else null,
        else => null,
    };
}

pub const Prompt = struct { at: ?i64, text: []const u8 };

/// The user's messages in a transcript, slash commands too, and when each was recorded (null when it does not say).
pub fn userPrompts(arena: Allocator, gpa: Allocator, io: Io, file: []const u8) (Allocator.Error || Io.Cancelable)![]const Prompt {
    const Collect = struct {
        arena: Allocator,
        out: std.ArrayList(Prompt) = .empty,

        fn each(c: *@This(), _: Allocator, _: *transcript.TranscriptMeta, entries: []p.TranscriptEntry) Allocator.Error!void {
            for (entries) |e| {
                const text = try userText(c.arena, e) orelse commandText(e) orelse continue;
                try c.out.append(c.arena, .{
                    .at = if (e.ts) |ts| js.dateParse(ts) else null,
                    // The entries live only for this call.
                    .text = try c.arena.dupe(u8, text),
                });
            }
        }
    };
    var meta: transcript.TranscriptMeta = .init(gpa);
    defer meta.deinit();
    var tail: transcript.TranscriptTail = try .init(gpa, file);
    defer tail.deinit();
    var collect: Collect = .{ .arena = arena };
    try tail.read(io, &meta, &collect, Collect.each);
    return collect.out.items;
}

/// `text` without blanks (JavaScript's `\s`).
pub fn noBlanks(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var it = std.unicode.Utf8View.initUnchecked(text).iterator();
    while (it.nextCodepointSlice()) |bytes| {
        const c = std.unicode.utf8Decode(bytes) catch continue;
        if (!js.isSpace(c)) try out.appendSlice(arena, bytes);
    }
    return out.items;
}

/// The comparable form of a message: without the tags of a command for the shell, the blanks before it, its "!", and
/// every blank.
fn comparable(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var t = try std.mem.replaceOwned(u8, arena, text, "<bash-input>", "");
    t = try std.mem.replaceOwned(u8, arena, t, "</bash-input>", "");
    var rest = js.trimStart(t);
    if (std.mem.startsWith(u8, rest, "!")) rest = rest[1..];
    return noBlanks(arena, rest);
}

/// Whether the transcript has a kept input that typing had begun on (`text`, since `since` ms: the input's typing_at,
/// else kept_at, else 0), as the whole message, since typing began: the same words said earlier are another message.
/// `file` is the transcript (the one followed, else transcript.zig's find of it); the answer for none is false.
pub fn typedBeforeRestart(
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    file: []const u8,
    text: []const u8,
    since: i64,
) (Allocator.Error || Io.Cancelable)!bool {
    const wanted = try comparable(arena, text);
    for (try userPrompts(arena, gpa, io, file)) |prompt| {
        // A message whose time is not recorded counts (NaN < since is false).
        if (prompt.at) |a| {
            if (a < since) continue;
        }
        if (std.mem.eql(u8, try comparable(arena, prompt.text), wanted)) return true;
    }
    return false;
}

/// The user's messages Claude Code recorded lately, per session (when each was seen, and its text): to tell whether an
/// Enter it took late went through. Not thread-safe: its owner locks around it.
pub const Prompts = struct {
    const Seen = struct { at: i64, text: []u8 };

    gpa: Allocator,
    all: std.array_hash_map.String(std.ArrayList(Seen)) = .empty,

    pub fn init(gpa: Allocator) Prompts {
        return .{ .gpa = gpa };
    }

    pub fn deinit(ps: *Prompts) void {
        while (ps.all.count() > 0) ps.forget(ps.all.keys()[0]);
        ps.all.deinit(ps.gpa);
    }

    /// Keeps the last user messages of a session (`now`: util.nowMs()).
    pub fn note(ps: *Prompts, session_id: []const u8, entries: []const p.TranscriptEntry, now: i64) Allocator.Error!void {
        const g = try ps.all.getOrPut(ps.gpa, session_id);
        if (!g.found_existing) {
            g.value_ptr.* = .empty;
            g.key_ptr.* = ps.gpa.dupe(u8, session_id) catch |e| {
                _ = ps.all.orderedRemove(session_id);
                return e;
            };
        }
        var arena: std.heap.ArenaAllocator = .init(ps.gpa);
        defer arena.deinit();
        const list = g.value_ptr;
        for (entries) |e| {
            const text = try userText(arena.allocator(), e) orelse continue;
            try list.ensureUnusedCapacity(ps.gpa, 1);
            list.appendAssumeCapacity(.{ .at = now, .text = try ps.gpa.dupe(u8, text) });
        }
        const over = list.items.len -| PROMPTS_KEPT;
        for (list.items[0..over]) |s| ps.gpa.free(s.text);
        list.replaceRangeAssumeCapacity(0, over, &.{});
    }

    /// Forgets a session that is no longer running.
    pub fn forget(ps: *Prompts, session_id: []const u8) void {
        var kv = ps.all.fetchOrderedRemove(session_id) orelse return;
        for (kv.value.items) |s| ps.gpa.free(s.text);
        kv.value.deinit(ps.gpa);
        ps.gpa.free(kv.key);
    }

    /// Whether Claude Code recorded `text` as a user message since `since` (ms).
    pub fn taken(ps: *const Prompts, arena: Allocator, session_id: []const u8, text: []const u8, since: i64) Allocator.Error!bool {
        // Claude Code records a command for the shell without its "!". After a space (a chat's, see chat.zig), the "!"
        // is part of the message.
        const body = if (std.mem.startsWith(u8, text, "!")) text[1..] else js.trimStart(text);
        // The first 24 UTF-16 units, as JavaScript slices.
        const all = try noBlanks(arena, body);
        var end: usize = 0;
        var units: usize = 0;
        while (end < all.len) {
            const len = std.unicode.utf8ByteSequenceLength(all[end]) catch 1;
            const u: usize = if (len == 4) 2 else 1;
            if (units + u > 24) break;
            units += u;
            end += len;
        }
        const head = all[0..@min(end, all.len)];
        const list = ps.all.get(session_id) orelse return false;
        for (list.items) |s| {
            if (s.at >= since and std.mem.find(u8, try noBlanks(arena, s.text), head) != null) return true;
        }
        return false;
    }
};

test {
    _ = @import("switching_test.zig");
}
