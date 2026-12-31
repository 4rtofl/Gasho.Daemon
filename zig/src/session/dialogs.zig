// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! More of Claude Code's screen (dialogs.rs; the screen readers of managed.ts that need it): the permission dialog's
//! choices and text, the list of background tasks (/tasks) and the footer item that opens it, the line that says Claude
//! waits for its subagents, the effort level in the /model picker and its output, and the name taken from the
//! conversation's title. visual/screen.zig has the prompt box and what starting and typing need.
//!
//! What a function returns points into the screen given or into `arena`.

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");
const js = @import("../base/js.zig");
const regex = @import("../visual/regex.zig");
const sc = @import("../visual/screen.zig");
const model_catalog = @import("model_catalog.zig");
const transcript_text = @import("transcript_text.zig");

const re = regex.of;
const Error = Allocator.Error;

/// The most UTF-16 units of a session's name (managed.rs's MAX_SESSION_NAME).
pub const MAX_SESSION_NAME = 60;

/// One choice of a dialog: "❯ 1. Yes" (the cursor is on it), "  2. No".
pub const DialogOption = struct {
    n: usize,
    label: []const u8,
    selected: bool,
};

/// Claude Code's permission dialog for a tool, whatever it asks ("Do you want to proceed?" for a command, "Do you want
/// to make this edit to …?", "Do you want to allow Claude to fetch this content?"): its numbered choices at the bottom
/// of the screen, the first "Yes" and another "No…", one of them under the cursor. Null when the bottom of the screen
/// shows no such choices, or the prompt box is there.
pub fn permissionDialog(arena: Allocator, screen: []const u8) Error!?[]const DialogOption {
    const found = try dialogChoices(arena, screen) orelse return null;
    return found.options;
}

const Choices = struct {
    options: []const DialogOption,
    /// Where the first is among the screen's non-empty lines (`all`).
    first: usize,
    all: []const []const u8,
};

/// permissionDialog's choices, and where the first is among the screen's non-empty lines.
fn dialogChoices(arena: Allocator, screen: []const u8) Error!?Choices {
    const lines = try sc.screenLines(arena, screen);
    if (sc.promptBoxAtBottom(lines)) return null;
    var all: std.ArrayList([]const u8) = .empty;
    for (lines) |l| if (l.len > 0) try all.append(arena, l);
    var options: std.ArrayList(DialogOption) = .empty;
    var first: usize = 0;
    var i = all.items.len -| 15;
    while (i < all.items.len) : (i += 1) {
        const m = re("^\\s*(❯)?\\s*(\\d+)\\.\\s+(\\S.*)$").match(all.items[i]) orelse continue;
        const n = std.fmt.parseInt(usize, m.group(2).?, 10) catch continue;
        const option: DialogOption = .{ .n = n, .label = js.trim(m.group(3).?), .selected = m.group(1) != null };
        // A choice that wraps goes on without a number; numbers that start again from 1 are another list.
        if (n == 1) {
            options.clearRetainingCapacity();
            try options.append(arena, option);
            first = i;
        } else if (n == options.items.len + 1) {
            try options.append(arena, option);
        }
    }
    const list = options.items;
    if (list.len == 0 or !std.mem.eql(u8, list[0].label, "Yes")) return null;
    var no = false;
    for (list[1..]) |o| {
        if (re("^No\\b").isMatch(o.label)) no = true;
    }
    var selected: usize = 0;
    for (list) |o| {
        if (o.selected) selected += 1;
    }
    if (!no or selected != 1) return null;
    return .{ .options = list, .first = first, .all = all.items };
}

/// What a permission dialog shows above its choices (see permissionDialogText).
pub const DialogText = struct {
    /// Its non-empty lines, from below the rule drawn above it down to the question.
    lines: []const []const u8 = &.{},
    /// Whether that rule is on the screen: a dialog taller than the screen has its top cut off.
    top: bool = false,
};

/// What Claude Code's permission dialog shows above its choices (the tool, the command or the file, the question), to
/// tell which call it is about. Null when no permission dialog is open.
pub fn permissionDialogText(arena: Allocator, screen: []const u8) Error!?DialogText {
    const found = try dialogChoices(arena, screen) orelse return null;
    const above = found.all[0..found.first];
    // The rule between the conversation and the dialog.
    var rule: ?usize = null;
    for (above, 0..) |l, i| {
        if (re("^─{8,}$").isMatch(l)) rule = i;
    }
    return .{ .lines = above[if (rule) |r| r + 1 else 0..], .top = rule != null };
}

fn joinSqueezed(arena: Allocator, lines: []const []const u8) Error![]const u8 {
    return sc.squeeze(arena, try std.mem.join(arena, " ", lines));
}

/// Whether Claude's turn has ended and Claude waits for subagents or workflows running in the background: Claude
/// Code's line above the prompt box then says "✻ Waiting for 1 background agent to finish". Claude Code still reports
/// the session as busy then, but Esc stops nothing.
pub fn waitingForBackground(arena: Allocator, screen: []const u8) Error!bool {
    const lines = try sc.screenLines(arena, screen);
    const box = sc.promptBox(lines) orelse return false;
    return re("\\bWaiting for \\d+ background \\w+").isMatch(try joinSqueezed(arena, lines[box.top -| 6..box.top]));
}

/// Whether Claude Code waits for its usage limit to be reset and goes on by itself then: the lines at the bottom of its
/// screen say so, and that Esc cancels it (code.claude.com/docs/en/interactive-mode, "Wait for a usage limit to
/// reset").
pub fn waitsForReset(arena: Allocator, screen: []const u8) Error!bool {
    const last = try joinSqueezed(arena, try sc.bottomLines(arena, screen, 8));
    return re("\\bContinuing (?:automatically at|shortly)\\b.*\\besc to cancel\\b").isMatch(last);
}

/// Whether the item for the background tasks in the footer under the prompt box ("1 shell", "2 local agents") has the
/// keys: ↓ from the prompt box gives it to it, and Claude Code then draws it in reverse video. Enter then opens the list
/// of background tasks. When only subagents run, ↓ selects the row of agents under the footer instead, which is not
/// this.
pub fn tasksItemFocused(arena: Allocator, s: sc.Screen) Error!bool {
    const lines = try sc.screenLines(arena, s.plain);
    const box = sc.promptBox(lines) orelse return false;
    if (s.reversed.len == 0) return false;
    var reversed: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, s.reversed, '\n');
    while (it.next()) |l| try reversed.append(arena, l);
    const from = box.bottom + 1;
    const to = @min(box.bottom + 3, reversed.items.len);
    const footer: []const []const u8 = if (from <= to) reversed.items[from..to] else &.{};
    return re("(?i)\\b\\d+ [a-z]").isMatch(try joinSqueezed(arena, footer));
}

/// Whether ↓ from the prompt box gave the keys to the row of subagents under the footer ("❯ ● main", shown while
/// subagents run) instead of the item for the background tasks; ↑ gives them back to the prompt box.
pub fn agentRowFocused(arena: Allocator, screen: []const u8) Error!bool {
    const lines = try sc.screenLines(arena, screen);
    const box = sc.promptBox(lines) orelse return false;
    for (lines[box.bottom + 1 ..]) |l| {
        if (re("^\\s*❯\\s*[●◯○◉]\\s").isMatch(l)) return true;
    }
    return false;
}

/// A row of Claude Code's list of background tasks (/tasks).
pub const TaskRow = struct {
    /// What the row shows of the task (a shell's command, a subagent's description), cut with "…" to fit.
    label: []const u8,
    /// The word after it: "running", "done", …
    state: []const u8,
    /// The row has the cursor (❯).
    selected: bool,
    /// The group it is listed in ("Shells", "Local agents", "Completed", …), or for a list of one group, what its
    /// summary says ("1 active shell").
    group: []const u8,
};

/// Claude Code's list of background tasks, or its view of one task (shown at once when /tasks finds only one; ← goes
/// back to the list from it). `cursor_away`: the cursor is on a row that is no task ("Earlier in this session").
pub const TasksDialog = union(enum) {
    list: struct {
        summary: []const u8,
        rows: []const TaskRow,
        cursor_away: bool,
    },
    details,
};

/// The states of a row whose task has ended.
const ENDED_STATES = [_][]const u8{ "done", "completed", "failed", "error", "stopped", "killed", "cancelled", "canceled" };

/// Claude Code's list of background tasks (or the view of one), when it is at the bottom of the screen. The list's
/// hints end in "Esc to close" ("esc to close" in 2.1.345); what comes before changes with the version and with the row
/// the cursor is on, so only that end is looked for, under the list's heading ("Background") right below the top edge
/// of its panel ("▔▔▔…" in 2.1.331, "───…" in 2.1.325). One task's view ends in "← to go back · … to close".
pub fn tasksDialog(arena: Allocator, screen: []const u8) Error!?TasksDialog {
    const lines = try sc.screenLines(arena, screen);
    var end = lines.len;
    while (end > 0 and lines[end - 1].len == 0) end -= 1;
    const tail = try joinSqueezed(arena, lines[end -| 3..end]);
    if (re("← to go back\\b.*\\bto close\\b").isMatch(tail)) return .details;
    if (!re("(?i)\\bEsc to close$").isMatch(tail)) return null;
    // The list runs from its heading ("Background"), right under the top edge of its panel, down to the hints.
    var top = end;
    while (top > 0) {
        top -= 1;
        if (std.mem.eql(u8, js.trim(lines[top]), "Background")) break;
    } else return null;
    if (top < 1 or !re("^\\s*(▔{10,}|─{10,})\\s*$").isMatch(lines[top - 1])) return null;
    var body: std.ArrayList([]const u8) = .empty;
    for (lines[top + 1 .. end]) |l| if (l.len > 0) try body.append(arena, l);
    const first: []const u8 = if (body.items.len > 0) js.trim(body.items[0]) else "";
    // The list's summary under its heading ("1 active shell · 1 active agent", "1 shell", "No tasks currently
    // running"); 2.1.331 leaves it out once nothing runs.
    const summary: []const u8 = if (re("^(\\d+ |No tasks\\b)").isMatch(first)) first else "";
    var rows: std.ArrayList(TaskRow) = .empty;
    var group = summary;
    var cursor_away = false;
    for (body.items[@intFromBool(summary.len > 0)..]) |line| {
        // "❯ ● sleep 900          running", "✔ slow helper   done · Haiku 5.5": a status mark, the label, then its
        // state.
        if (re("^\\s*(❯\\s*)?[●◯○◉◎✔✓✗✘×■◆⏺]\\s+(.+?)\\s{2,}([a-z]+)\\b").match(line)) |row| {
            try rows.append(arena, .{
                .label = js.trim(row.group(2).?),
                .state = row.group(3).?,
                .selected = row.group(1) != null,
                .group = group,
            });
            continue;
        }
        if (std.mem.find(u8, line, "Earlier in this session") != null) {
            // Rows under it (when it is opened) are tasks of earlier, ended ones.
            group = "Earlier in this session";
            if (re("^\\s*❯").isMatch(line)) cursor_away = true;
            continue;
        }
        // "Shells (2)", "Local agents (1)", "Completed (1)" (2.1.325), "Background agents", "Completed" (2.1.331).
        if (re("^\\s*([A-Z][A-Za-z ]*?)(?: \\(\\d+\\))?\\s*$").match(line)) |heading| group = heading.group(1).?;
    }
    return .{ .list = .{ .summary = summary, .rows = rows.items, .cursor_away = cursor_away } };
}

/// Whether a row of the list is a task that still runs (and can be stopped).
pub fn taskRowActive(row: TaskRow) bool {
    for (ENDED_STATES) |s| {
        if (std.mem.eql(u8, row.state, s)) return false;
    }
    return !re("^(Completed|Earlier in this session)$").isMatch(row.group);
}

/// What kind of task a row of the list is, by its group's heading (or the list's summary): null when it does not say.
pub fn taskRowKind(row: TaskRow) ?p.BackgroundTaskKind {
    const g = row.group;
    if (re("(?i)shell").isMatch(g)) return .shell;
    if (re("(?i)monitor").isMatch(g)) return .monitor;
    if (re("(?i)workflow").isMatch(g)) return .workflow;
    if (re("(?i)agent|team").isMatch(g)) return .agent;
    return null;
}

/// Whether a row of the list shows a task: its label is one of `texts` (the task's command, its title), or the start
/// of one when the list cut it ("…"). Spaces and line breaks count as one space.
pub fn taskRowShows(arena: Allocator, row: TaskRow, texts: []const ?[]const u8) Error!bool {
    const label = js.trim(try sc.squeeze(arena, row.label));
    const cut = std.mem.endsWith(u8, label, "…");
    var head = label;
    if (cut) {
        while (std.mem.endsWith(u8, head, "…")) head = head[0 .. head.len - "…".len];
        head = js.trimEnd(head);
    }
    if (head.len == 0) return false;
    for (texts) |maybe| {
        const t = js.trim(try sc.squeeze(arena, maybe orelse continue));
        if (if (cut) std.mem.startsWith(u8, t, head) else std.mem.eql(u8, t, head)) return true;
    }
    return false;
}

/// The effort levels, lowest first, as the /model picker steps through them.
pub const EFFORT_LEVELS = [_]p.EffortLevel{ .low, .medium, .high, .xhigh, .max };

/// The effort level the /model picker shows ("◐ Medium effort (default) ←/→ to adjust").
pub fn pickerEffort(arena: Allocator, screen: []const u8) Error!?p.EffortLevel {
    for (try sc.pickerLines(arena, screen) orelse &.{}) |line| {
        if (re("(?i)\\b(low|medium|high|xhigh|max) effort\\b").match(line)) |m| return sc.effortWord(m.group(1).?);
    }
    return null;
}

/// Which picker line stands for one of the picker's five models by its alias ("Default (recommended)", "Opus 5.5",
/// …). None of them stands for another of Claude Code's models (pickerOption).
pub fn pickerMatches(label: []const u8, model: p.SessionModel) bool {
    const word = model_catalog.alias(model) orelse return false;
    if (!std.ascii.startsWithIgnoreCase(label, word)) return false;
    return label.len == word.len or !js.isWord(label[word.len]);
}

fn lower(arena: Allocator, s: []const u8) Error![]const u8 {
    return std.ascii.allocLowerString(arena, s);
}

/// The option of the /model picker that stands for a model: one of the five by its alias, another of Claude Code's
/// (4rtofl/Gasho.Epic#1159) by the name the account's list (`catalog`) gives its value ("Mythos 5.2"), whatever its
/// family. A label with more after the name ("Opus 4.6 (1M context)") is taken only when no label is the name alone.
/// Null when it is not shown (it may be among the other models "More models" opens), or the list does not have it.
pub fn pickerOption(
    arena: Allocator,
    options: []const sc.PickerOption,
    model: p.SessionModel,
    catalog: ?[]const p.CatalogModel,
) Error!?usize {
    if (model_catalog.alias(model) != null) {
        for (options, 0..) |o, i| {
            if (pickerMatches(o.label, model)) return i;
        }
        return null;
    }
    const name = for (catalog orelse return null) |m| {
        if (std.mem.eql(u8, m.value, model)) break try lower(arena, m.display_name);
    } else return null;
    for (options, 0..) |o, i| {
        if (std.mem.eql(u8, try lower(arena, sc.trimWhite(o.label)), name)) return i;
    }
    for (options, 0..) |o, i| {
        const label = try lower(arena, sc.trimWhite(o.label));
        if (std.mem.eql(u8, transcript_text.baseModel(label), name)) return i;
    }
    return null;
}

/// Whether the output of the latest /model on the screen says the model was switched for this session only.
pub fn switchedForSession(arena: Allocator, screen: []const u8) Error!bool {
    const flat = try sc.squeeze(arena, screen);
    const i = std.mem.findLast(u8, flat, "❯ /model") orelse return false;
    return std.mem.find(u8, flat[i..], "for this session only") != null;
}

/// The name a session takes from Claude Code's title of its conversation (autoName): one line, clipped to the length
/// a name may have, without cutting a character in half. Null when nothing is left.
pub fn titleName(arena: Allocator, title: []const u8) Error!?[]const u8 {
    var line: std.ArrayList(u8) = .empty;
    var blank = false;
    var it = std.unicode.Utf8View.initUnchecked(title).iterator();
    while (it.nextCodepointSlice()) |bytes| {
        const c = std.unicode.utf8Decode(bytes) catch continue;
        // char::is_control (Cc) or a blank of JavaScript's.
        if (c < 0x20 or (c >= 0x7f and c <= 0x9f) or js.isSpace(c)) {
            if (!blank) try line.append(arena, ' ');
            blank = true;
        } else {
            try line.appendSlice(arena, bytes);
            blank = false;
        }
    }
    const trimmed = js.trim(line.items);
    var units: usize = 0;
    var end: usize = 0;
    while (end < trimmed.len) {
        const len = std.unicode.utf8ByteSequenceLength(trimmed[end]) catch 1;
        const u: usize = if (len == 4) 2 else 1;
        if (units + u > MAX_SESSION_NAME) break;
        units += u;
        end += len;
    }
    const name = js.trimEnd(trimmed[0..@min(end, trimmed.len)]);
    return if (name.len == 0) null else name;
}

test {
    _ = @import("dialogs_test.zig");
}
