// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Sessions started from Gasho that nobody uses are hibernated: their Claude Code and terminal end, the session stays in
//! Gasho, and `claude --resume` brings it back when it is used (hibernate.rs). What decides is kept here, free of the
//! daemon, so that it can be tested alone; the daemon's part is in asleep.zig.

const std = @import("std");
const Allocator = std.mem.Allocator;
const js = @import("../base/js.zig");
const regex = @import("../visual/regex.zig");
const screen = @import("../visual/screen.zig");
const transcript_text = @import("transcript_text.zig");

/// Claude Code's prompt cache lasts an hour, so a session left for longer reads its conversation again on the next
/// message whether it was stopped or not: hibernating it after that costs no extra usage.
pub const MIN_HIBERNATE_MINUTES: f64 = 60.0;
pub const DEFAULT_HIBERNATE_MINUTES: f64 = 90.0;

/// After how long without activity (ms) sessions are hibernated; null when it is turned off (`GASHO_HIBERNATE=off`).
/// `GASHO_HIBERNATE_AFTER_MINUTES` below the minimum counts as the minimum; one that is no number is ignored.
pub fn hibernateAfterMs(hibernate: ?[]const u8, after_minutes: ?[]const u8) ?i64 {
    if (hibernate) |h| {
        if (std.ascii.eqlIgnoreCase(screen.trimWhite(h), "off")) return null;
    }
    var asked: ?f64 = null;
    if (after_minutes) |raw| {
        const t = screen.trimWhite(raw);
        if (t.len > 0) {
            if (parseRustFloat(t)) |n| if (std.math.isFinite(n)) {
                asked = n;
            };
        }
    }
    const minutes = if (asked) |a| @max(a, MIN_HIBERNATE_MINUTES) else DEFAULT_HIBERNATE_MINUTES;
    return std.math.lossyCast(i64, @round(minutes * 60_000.0));
}

/// What Rust's f64::from_str reads: no underscores and no hex, which Zig's parser would take.
fn parseRustFloat(t: []const u8) ?f64 {
    for (t) |ch| if (ch == '_' or ch == 'x' or ch == 'X' or ch == 'p' or ch == 'P') return null;
    return std.fmt.parseFloat(f64, t) catch null;
}

/// What is known about a session started from Gasho when deciding whether to hibernate it (HibernateFacts).
pub const HibernateFacts = struct {
    /// It runs in zellij (started by gasho-daemon 0.10 or before).
    zellij: bool,
    /// This machine can start a terminal again, the session has a transcript to resume, and its folder is there.
    resumable: bool,
    /// The session's state in Gasho ("idle", "busy", …).
    status: []const u8,
    /// Claude Code's own state ("shell" while shells or monitors run on, which Gasho shows as idle).
    claude_status: ?[]const u8,
    /// Background work still running.
    background: usize,
    /// Inputs waiting to be typed, and permission requests or questions waiting for an answer.
    pending_inputs: usize,
    permission_requests: usize,
    /// Claude's question (AskUserQuestion) has no answer in the transcript yet.
    question: bool,
    /// gasho-daemon is typing into it, switching its model, or otherwise working on it.
    operating: bool,
    /// Claude scheduled work in this process (CronCreate, ScheduleWakeup), which would be lost with it.
    scheduled: bool,
    /// What the prompt box holds: null when it is not shown (a dialog has the keys).
    typed: ?[]const u8,
    /// Someone has its terminal open (`gasho-daemon attach`).
    attached: bool,
    /// The permission mode under the prompt box: null when it cannot be told, or cannot be gone back to.
    permission_mode: ?[]const u8,
    /// When it was last used, as far as each source knows: the latest counts.
    activity: []const ?i64,
};

fn eqlOpt(a: ?[]const u8, b: []const u8) bool {
    return if (a) |x| std.mem.eql(u8, x, b) else false;
}

/// Whether a session has been left alone for `after_ms` and can be stopped without losing anything.
pub fn mayHibernate(f: *const HibernateFacts, now: i64, after_ms: i64) bool {
    if (f.zellij or !f.resumable) return false;
    if (!std.mem.eql(u8, f.status, "idle") or (f.claude_status != null and !eqlOpt(f.claude_status, "idle"))) return false;
    if (f.background > 0 or f.pending_inputs > 0 or f.permission_requests > 0 or f.question) return false;
    if (f.operating or f.scheduled or f.attached or !eqlOpt(f.typed, "")) return false;
    // Coming back in another mode could run what this one would have asked about.
    if (f.permission_mode == null) return false;
    var last: i64 = 0;
    for (f.activity) |a| last = @max(last, a orelse 0);
    // Never used, as far as anything says: not known to be left alone.
    return last > 0 and now -% last >= after_ms;
}

/// Why session.switchAccount refuses a session started from Gasho now: what it would lose if it were hibernated
/// (see switchRefused).
pub const SWITCH_IN_TURN =
    "ターンの最中は、アカウントを切り替えられません。待ち状態になってから切り替えてください。";
pub const SWITCH_INPUT_WAITS =
    "送る順番を待っている指示があります。送り終わって待ち状態になってから切り替えてください。";
pub const SWITCH_BACKGROUND = "バックグラウンドの作業が動いています。終わるか止めてから切り替えてください。";
pub const SWITCH_SCHEDULED = "セッションの中で予約した作業があります。終わるか取り消してから切り替えてください。";
pub const SWITCH_NO_CONVERSATION = "まだ会話がないため、アカウントを切り替えられません。";
pub const SWITCH_OLD_TERMINAL =
    "古い gasho-daemon が zellij で起動したセッションは、アカウントを切り替えられません。";
pub const SWITCH_NO_MODE = "Claude Code の画面から許可のモードを読めないため、アカウントを切り替えられません。";

/// Why a session started from Gasho cannot be hibernated now to come back with another account (session.switchAccount),
/// or null when it can. As mayHibernate, but asked for by the person: it does not wait for the session to be left
/// alone, nor for its prompt box to be empty or for nobody to have its terminal open.
pub fn switchRefused(f: *const HibernateFacts) ?[]const u8 {
    if (f.zellij) return SWITCH_OLD_TERMINAL;
    // "shell": Claude Code's turn has ended, and shells or monitors run on in its background.
    const shells = eqlOpt(f.claude_status, "shell");
    const turn = !std.mem.eql(u8, f.status, "idle") or
        (f.claude_status != null and !eqlOpt(f.claude_status, "idle") and !shells) or
        f.permission_requests > 0 or
        f.question or
        f.operating;
    if (turn) return SWITCH_IN_TURN;
    if (f.pending_inputs > 0) return SWITCH_INPUT_WAITS;
    if (f.background > 0 or shells) return SWITCH_BACKGROUND;
    if (f.scheduled) return SWITCH_SCHEDULED;
    if (!f.resumable) return SWITCH_NO_CONVERSATION;
    return if (f.permission_mode == null) SWITCH_NO_MODE else null;
}

/// What a session goes on with after a resume, which `claude --resume` does not bring back by itself (ResumeState).
pub const ResumeState = struct {
    /// "Opus 5.5", as Gasho shows it.
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    permission_mode: ?[]const u8 = null,
};

/// The name to resume a session's model by. A reply records only the model ("Opus 4.6"), and `--model` without `[1m]`
/// would bring a session that used the 1M context window back with 200K: `named` are the names Claude Code gave that
/// model in full, the most reliable first. One of another model says nothing about this one.
pub fn resumeModel(current: ?[]const u8, named: []const ?[]const u8) ?[]const u8 {
    const c = current orelse return null;
    const base = transcript_text.baseModel(c);
    for (named) |n| {
        const name = n orelse continue;
        if (std.mem.eql(u8, transcript_text.baseModel(name), base)) return name;
    }
    return c;
}

/// The value of `--model` for a model as Gasho names it: "Opus 5.5" is claude-opus-5-5, "Opus 4.6 (1M context)"
/// claude-opus-4-6[1m]. Null for a name that says no such model: Claude Code then goes on with that of the last reply.
pub fn modelFlag(arena: Allocator, name: ?[]const u8) Allocator.Error!?[]const u8 {
    const re = regex.of("(?i)^(?:Claude\\s+)?([a-z]+)\\s+(\\d+)(?:\\.(\\d+))?\\s*(\\(.*\\))?\\s*$");
    const n = screen.trimWhite(name orelse return null);
    const m = re.match(n) orelse return null;
    const minor = if (m.group(3)) |v| try std.fmt.allocPrint(arena, "-{s}", .{v}) else "";
    const family = try std.ascii.allocLowerString(arena, m.group(1).?);
    const id = try std.fmt.allocPrint(arena, "claude-{s}-{s}{s}", .{ family, m.group(2).?, minor });
    const one_m = regex.of("(?i)\\b1M\\b");
    if (m.group(4)) |x| {
        if (one_m.isMatch(x)) return try std.fmt.allocPrint(arena, "{s}[1m]", .{id});
    }
    return id;
}

/// The arguments that bring a hibernated session back as it was. Claude Code goes back to its default effort, to the
/// model of the last reply (a switch made after that is lost), and after /clear to its default permission mode, as the
/// new transcript does not record the mode. These flags are for this session only: none is saved to the settings.
pub fn resumeArgs(arena: Allocator, session_id: []const u8, state: ResumeState) Allocator.Error![]const []const u8 {
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(arena, &.{ "--resume", session_id });
    if (try modelFlag(arena, state.model)) |model| try args.appendSlice(arena, &.{ "--model", model });
    if (state.effort) |e| try args.appendSlice(arena, &.{ "--effort", e });
    if (state.permission_mode) |m| try args.appendSlice(arena, &.{ "--permission-mode", m });
    return args.items;
}

// ---- tests -----------------------------------------------------------------------------------------------------------

const HOUR: i64 = 3_600_000;
const NOW: i64 = 1_800_000_000_000;
const RULE = "──────────────────────────────────────────────────";
const testing = std.testing;

fn facts() HibernateFacts {
    return .{
        .zellij = false,
        .resumable = true,
        .status = "idle",
        .claude_status = "idle",
        .background = 0,
        .pending_inputs = 0,
        .permission_requests = 0,
        .question = false,
        .operating = false,
        .scheduled = false,
        .typed = "",
        .attached = false,
        .permission_mode = "auto",
        .activity = &.{NOW - 2 * HOUR},
    };
}

fn expectRefused(f: HibernateFacts, want: []const u8) !void {
    try testing.expectEqualStrings(want, switchRefused(&f).?);
}

// 4rtofl/Gasho.Daemon#301: what a hibernation would lose refuses a switch of account, and only that.
test "a switch of account is refused while a turn runs or work waits but not for being used lately" {
    var idle = facts();
    idle.activity = &.{NOW - 1000};
    idle.attached = true;
    idle.typed = "打ちかけ";
    try testing.expectEqual(@as(?[]const u8, null), switchRefused(&idle));
    try testing.expect(!mayHibernate(&idle, NOW, HOUR));

    var f = idle;
    for ([_][]const u8{ "busy", "waiting", "unknown" }) |status| {
        f = idle;
        f.status = status;
        try expectRefused(f, SWITCH_IN_TURN);
    }
    f = idle;
    f.claude_status = "busy";
    try expectRefused(f, SWITCH_IN_TURN);
    f = idle;
    f.permission_requests = 1;
    try expectRefused(f, SWITCH_IN_TURN);
    f = idle;
    f.question = true;
    try expectRefused(f, SWITCH_IN_TURN);
    f = idle;
    f.operating = true;
    try expectRefused(f, SWITCH_IN_TURN);
    // What would be lost with its Claude Code.
    f = idle;
    f.pending_inputs = 1;
    try expectRefused(f, SWITCH_INPUT_WAITS);
    f = idle;
    f.background = 1;
    try expectRefused(f, SWITCH_BACKGROUND);
    f = idle;
    f.claude_status = "shell";
    try expectRefused(f, SWITCH_BACKGROUND);
    f = idle;
    f.scheduled = true;
    try expectRefused(f, SWITCH_SCHEDULED);
    // What cannot come back as it was.
    f = idle;
    f.resumable = false;
    try expectRefused(f, SWITCH_NO_CONVERSATION);
    f = idle;
    f.permission_mode = null;
    try expectRefused(f, SWITCH_NO_MODE);
    f = idle;
    f.zellij = true;
    try expectRefused(f, SWITCH_OLD_TERMINAL);
}

test "the time before hibernating is 90 minutes, can be changed down to an hour, and hibernating can be turned off" {
    try testing.expectEqual(@as(f64, 90.0), DEFAULT_HIBERNATE_MINUTES);
    try testing.expectEqual(@as(?i64, 90 * 60_000), hibernateAfterMs(null, null));
    try testing.expectEqual(@as(?i64, 120 * 60_000), hibernateAfterMs(null, "120"));
    try testing.expectEqual(@as(?i64, 60 * 60_000), hibernateAfterMs(null, "5"));
    try testing.expectEqual(@as(?i64, 90 * 60_000), hibernateAfterMs(null, "soon"));
    try testing.expectEqual(@as(?i64, null), hibernateAfterMs("off", null));
    try testing.expectEqual(@as(?i64, null), hibernateAfterMs("OFF", "120"));
}

test "a session left alone long enough is hibernated and the latest activity of any source counts" {
    var f = facts();
    try testing.expect(mayHibernate(&f, NOW, HOUR));
    f.activity = &.{NOW - HOUR};
    try testing.expect(mayHibernate(&f, NOW, HOUR));
    f.activity = &.{NOW - HOUR + 1};
    try testing.expect(!mayHibernate(&f, NOW, HOUR));
    f.activity = &.{ NOW - 5 * HOUR, null, NOW - 60_000 };
    try testing.expect(!mayHibernate(&f, NOW, HOUR));
    f.activity = &.{null};
    try testing.expect(!mayHibernate(&f, NOW, HOUR));
}

test "a session that is used or cannot come back as it was is not hibernated" {
    var kept: [16]HibernateFacts = @splat(facts());
    kept[0].zellij = true;
    kept[1].resumable = false;
    kept[2].status = "busy";
    kept[3].status = "waiting";
    kept[4].status = "unknown";
    kept[5].claude_status = "shell";
    kept[6].background = 1;
    kept[7].pending_inputs = 1;
    kept[8].permission_requests = 1;
    kept[9].question = true;
    kept[10].operating = true;
    kept[11].scheduled = true;
    kept[12].typed = "書きかけ";
    kept[13].typed = null;
    kept[14].attached = true;
    kept[15].permission_mode = null;
    for (kept) |f| try testing.expect(!mayHibernate(&f, NOW, HOUR));
}

test "the permission mode is read from under the prompt box as Claude Code 2.1.327 draws it at 50 columns" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const S = struct {
        fn of(al: Allocator, footer: []const []const u8) ![]const u8 {
            var l: std.ArrayList([]const u8) = .empty;
            try l.appendSlice(al, &.{ RULE, "❯ ", RULE });
            try l.appendSlice(al, footer);
            try l.append(al, "");
            return std.mem.join(al, "\n", l.items);
        }
    };
    const cases = [_][2][]const u8{
        .{ "  ⏸ manual mode on · ? for shortcuts · ← for ag…", "manual" },
        .{ "  ⏵⏵ accept edits on (shift+tab to cycle) · ← f…", "acceptEdits" },
        .{ "  ⏸ plan mode on (shift+tab to cycle) · ← for a…", "plan" },
        .{ "  ⏵⏵ auto mode on (shift+tab to cycle) · ← for …", "auto" },
        .{ "  ⏵⏵ don't ask on (shift+tab to cycle) · ← for …", "dontAsk" },
    };
    for (cases) |c| try testing.expectEqualStrings(c[1], (try screen.permissionModeShown(a, try S.of(a, &.{c[0]}))).?);
    // Under a status line of the user's own.
    try testing.expectEqualStrings("plan", (try screen.permissionModeShown(a, try S.of(a, &.{ "  main · 42%", "  ⏸ plan mode on" }))).?);
    // Starting in this one asks for a confirmation.
    const bypass = try S.of(a, &.{"  ⏵⏵ bypass permissions on (shift+tab to cycle)"});
    try testing.expect(try screen.permissionModeShown(a, bypass) == null);
    // A session that gives subtasks is in it all the same.
    try testing.expectEqualStrings("bypassPermissions", (try screen.modeShown(a, bypass)).?);
    try testing.expect(try screen.permissionModeShown(a, try S.of(a, &.{"  ? for shortcuts"})) == null);
    // The conversation can quote it; only what is under the box counts.
    try testing.expect(try screen.permissionModeShown(a, "  ⏸ plan mode on\n" ++ RULE ++ "\n❯ \n" ++ RULE ++ "\n") == null);
    try testing.expect(try screen.permissionModeShown(a, "  ⏸ plan mode on") == null);
}

test "a resume names the model and effort level the session had, for Claude Code does not keep them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("claude-opus-5-5", (try modelFlag(a, "Opus 5.5")).?);
    try testing.expectEqualStrings("claude-haiku-5-5", (try modelFlag(a, "Haiku 5.5")).?);
    try testing.expectEqualStrings("claude-sonnet-4", (try modelFlag(a, "Sonnet 4")).?);
    try testing.expectEqualStrings("claude-opus-4-6[1m]", (try modelFlag(a, "Opus 4.6 (1M context)")).?);
    try testing.expectEqualStrings("claude-sonnet-5-5", (try modelFlag(a, "Sonnet 5.5 (default)")).?);
    try testing.expect(try modelFlag(a, "<synthetic>") == null);
    try testing.expect(try modelFlag(a, null) == null);
    try expectArgs(try resumeArgs(a, "id", .{ .model = "Sonnet 5.5", .effort = "xhigh" }), &.{ "--resume", "id", "--model", "claude-sonnet-5-5", "--effort", "xhigh" });
    try expectArgs(try resumeArgs(a, "id", .{}), &.{ "--resume", "id" });
    try expectArgs(try resumeArgs(a, "id", .{ .permission_mode = "plan" }), &.{ "--resume", "id", "--permission-mode", "plan" });
}

fn expectArgs(got: []const []const u8, want: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (got, want) |g, w| try testing.expectEqualStrings(w, g);
}

test "a resume keeps the 1M context window that a reply's record does not mention" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const S = struct {
        fn flag(al: Allocator, current: ?[]const u8, named: []const ?[]const u8) !?[]const u8 {
            return modelFlag(al, resumeModel(current, named));
        }
    };
    try testing.expectEqualStrings("claude-opus-4-6[1m]", (try S.flag(a, "Opus 4.6", &.{"Opus 4.6 (1M context)"})).?);
    try testing.expectEqualStrings("claude-opus-4-6[1m]", (try S.flag(a, "Opus 4.6", &.{ null, "Opus 4.6 (1M context)" })).?);
    // The latest full name wins over the banner from when it started.
    try testing.expectEqualStrings("claude-opus-4-6", (try S.flag(a, "Opus 4.6", &.{ "Opus 4.6", "Opus 4.6 (1M context)" })).?);
    // Named for another model: nothing to go by.
    try testing.expectEqualStrings("claude-sonnet-5-5", (try S.flag(a, "Sonnet 5.5", &.{"Opus 4.6 (1M context)"})).?);
    try testing.expect(resumeModel(null, &.{"Opus 4.6 (1M context)"}) == null);
}
