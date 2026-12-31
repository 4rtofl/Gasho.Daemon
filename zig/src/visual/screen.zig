// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reading Claude Code's screen in a session's terminal (screen.rs; the screen readers of managed.ts): the prompt box,
//! what is typed in it, and the pickers, questions and dialogs that take the keys from it. Only what starting sessions
//! and typing into them needs; switching models, the permission dialogs' text and the list of background tasks are read
//! further in session/dialogs.zig.
//!
//! What a function returns points into the screen given or into `arena`.

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const screen_read = @import("screen_read.zig");
const regex = @import("regex.zig");
const dialogs = @import("../session/dialogs.zig");
const model_catalog = @import("../session/model_catalog.zig");

pub const Screen = screen_read.Screen;
pub const readScreen = screen_read.readScreen;

const re = regex.of;
pub const Error = Allocator.Error;

/// Claude Code's question whether to trust a folder, as words (TRUST_PROMPT_RE).
pub fn trustPromptRe() *regex.Re {
    return re("(?i)trust this (?:folder|repository)|Quick safety check");
}

/// A permission dialog's question (PERMISSION_PROMPT_RE).
pub fn permissionPromptRe() *regex.Re {
    return re("Do you want to proceed\\?");
}

/// A screen read from plain text, where nothing is dim (for screens that need no more).
pub fn plainScreen(plain: []const u8) Screen {
    return .{ .plain = plain, .typed = plain, .reversed = "" };
}

// ---- texts as Rust's str has them ----

fn whiteAt(s: []const u8, i: usize) ?usize {
    const n = std.unicode.utf8ByteSequenceLength(s[i]) catch return null;
    if (i + n > s.len) return null;
    const c = std.unicode.utf8Decode(s[i..][0..n]) catch return null;
    return if (model_catalog.isWhite(c)) n else null;
}

/// `str::trim_start`.
pub fn trimStartWhite(s: []const u8) []const u8 {
    var i: usize = 0;
    while (i < s.len) i += whiteAt(s, i) orelse break;
    return s[i..];
}

/// `str::trim_end`.
pub fn trimEndWhite(s: []const u8) []const u8 {
    var end = s.len;
    while (end > 0) {
        var start = end - 1;
        while (start > 0 and end - start < 4 and s[start] & 0xc0 == 0x80) start -= 1;
        if ((whiteAt(s, start) orelse break) != end - start) break;
        end = start;
    }
    return s[0..end];
}

/// `str::trim`.
pub fn trimWhite(s: []const u8) []const u8 {
    return trimEndWhite(trimStartWhite(s));
}

pub fn screenLines(arena: Allocator, screen: []const u8) Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, screen, '\n');
    while (it.next()) |l| try out.append(arena, trimEndWhite(l));
    return out.items;
}

fn nonEmptyLines(arena: Allocator, lines: []const []const u8) Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (lines) |l| if (l.len > 0) try out.append(arena, l);
    return out.items;
}

fn countNonEmpty(lines: []const []const u8) usize {
    var n: usize = 0;
    for (lines) |l| {
        if (l.len > 0) n += 1;
    }
    return n;
}

/// `s.replace(/\s+/g, " ")`.
pub fn squeeze(arena: Allocator, s: []const u8) Error![]const u8 {
    return re("\\s+").replaceAll(arena, s, " ");
}

fn squeezeJoined(arena: Allocator, lines: []const []const u8) Error![]const u8 {
    return squeeze(arena, try std.mem.join(arena, " ", lines));
}

/// The index of the last line that `r` matches.
fn lastMatch(lines: []const []const u8, r: *regex.Re) ?usize {
    var i = lines.len;
    while (i > 0) {
        i -= 1;
        if (r.isMatch(lines[i])) return i;
    }
    return null;
}

fn lastN(lines: []const []const u8, n: usize) []const []const u8 {
    return lines[lines.len -| n..];
}

/// The last `n` non-empty lines of the screen. Pickers, questions and dialogs are drawn at the bottom; the conversation
/// above them can contain the same words (a quoted dialog, a diff of this file), so checks for them look only here.
pub fn bottomLines(arena: Allocator, screen: []const u8, n: usize) Error![]const []const u8 {
    return lastN(try nonEmptyLines(arena, try screenLines(arena, screen)), n);
}

/// Whether `r` matches the last `n` non-empty lines of the screen, read as one text (a narrow pane wraps lines).
pub fn atBottom(arena: Allocator, screen: []const u8, r: *regex.Re, n: usize) Error!bool {
    return r.isMatch(try squeezeJoined(arena, try bottomLines(arena, screen, n)));
}

// ---- questions and dialogs ----

/// Claude's question (AskUserQuestion) in Claude Code's own dialog at the bottom of the screen, found by its key help
/// ("Enter to select · … · Esc to cancel", in lowercase from 2.1.345) under a question's heading ("☐ 版の番号" in 2.1.325,
/// "Ask · 好きな色" in 2.1.339, and in 2.1.353 for more than one question the row of their tabs with no "·" after "Ask",
/// "Ask  No.51 区分の版   No.53 掃除対象", wrapped onto more lines in a narrow pane and ending with "Submit"), or by its
/// last choice "Chat about this" (2.1.325). Under the key help can be the rule with the session's name (2.1.353,
/// "──── <名前> ─"). `question`: the first line of its question, as far as the screen shows it.
pub const QuestionDialog = struct {
    question: ?[]const u8,
};

/// How far up from the bottom of the screen a question's dialog is looked for: a question with its options and their
/// descriptions.
const QUESTION_LINES = 30;

/// How many lines a row of the questions' tabs (2.1.353) is looked for its end ("Submit") in, after its first line.
const TAB_ROW_LINES = 3;

pub fn questionDialog(arena: Allocator, screen: []const u8) Error!?QuestionDialog {
    const lines = try bottomLines(arena, screen, QUESTION_LINES);
    const chat = try atBottom(arena, screen, re("Chat about this"), 12);
    const keys = try atBottom(arena, screen, re("(?i)Enter to select\\b.*\\bEsc to cancel"), 3);
    const heading = lastMatch(lines, re("^\\s*(?:[☐☒✔]\\s|Ask(?: · |\\s{2,}\\S))"));
    if (!(chat or (keys and heading != null))) return null;
    // Where the question starts: after the heading, and after the rest of a row of tabs wrapped onto more lines
    // ("   No.10/39 集約   No.62 日程   Submit"), which is not the question.
    const submit = re("\\bSubmit$");
    var body: usize = 0;
    if (heading) |at| {
        const wrapped = re("^\\s*Ask\\s{2,}").isMatch(lines[at]) and !submit.isMatch(lines[at]);
        var end = at;
        if (wrapped) {
            const after = lines[at + 1 ..];
            for (after[0..@min(after.len, TAB_ROW_LINES)], 0..) |l, i| {
                if (submit.isMatch(l)) {
                    end = at + 1 + i;
                    break;
                }
            }
        }
        body = end + 1;
    }
    const rest = lines[body..];
    // 2.1.325 draws the question after a bar ("│ どちらの版にしますか？"), and 2.1.353 a long one on more such lines;
    // 2.1.339 on the line under the heading.
    const bar = re("^\\s*│\\s+(\\S.*)$");
    var question: ?[]const u8 = null;
    if (lastMatch(rest, bar)) |last| {
        var first = last;
        while (first > 0 and bar.isMatch(rest[first - 1])) first -= 1;
        if (bar.match(rest[first])) |m| question = m.group(1);
    }
    if (question == null and heading != null) {
        for (rest) |l| {
            const t = trimWhite(l);
            if (t.len == 0) continue;
            if (!re("^(?:❯\\s*)?\\d+\\.\\s").isMatch(t)) question = t;
            break;
        }
    }
    return .{ .question = question };
}

/// Claude Code's question before a switch that makes it read the whole conversation again ("… Switching to Haiku 5.5
/// means the full history gets re-read. ❯ 1. Yes, switch to Haiku 5.5 / 2. No, go back"). Null unless its two choices
/// are at the bottom of the screen. `about_cache` is false for other questions with the same choices, such as a
/// confirmation that a hook asks for: those are not Gasho's to answer.
pub const SwitchQuestion = struct {
    on_yes: bool,
    about_cache: bool,
};

pub fn switchQuestion(arena: Allocator, screen: []const u8) Error!?SwitchQuestion {
    const all = try nonEmptyLines(arena, try screenLines(arena, screen));
    const yes = lastMatch(all, re("^\\s*(?:❯\\s*)?1\\.\\s+Yes, switch to\\b")) orelse return null;
    const no = lastMatch(all, re("^\\s*(?:❯\\s*)?2\\.\\s+No, go back\\b")) orelse return null;
    // The choices, then at most a line or two of key help.
    if (no <= yes or no - yes > 2 or all.len - no > 3) return null;
    // The question's own lines: from its title ("Switch model?", "Change effort level?") down to the choices. Without a
    // title, the few lines above the choices; the conversation above them must not decide.
    const from = yes -| 10;
    const title = lastMatch(all[from..yes], re("^\\s*(?:Switch model|Change effort level)\\?\\s*$"));
    const start = if (title) |t| from + t else yes -| 6;
    const text = try squeezeJoined(arena, all[start..yes]);
    return .{
        .on_yes = re("^\\s*❯").isMatch(all[yes]),
        .about_cache = re("(?i)conversation is cached").isMatch(text) and
            re("(?i)history gets re-read").isMatch(text) and
            !re("(?i)PreModelSwitch|hook asked you to confirm").isMatch(text),
    };
}

/// Claude Code's question when it resumes a session whose last message is old and whose conversation is long, in
/// either of its two forms ("This session is 3h 5m old and 120k tokens." with "Resume full session as-is"; "This
/// conversation has been inactive for 1h 37m and is 583.9k tokens long." with "Esc to resume"). Esc answers both so
/// that the conversation goes on as it was. The second form is matched only with "Esc to resume": the same question
/// asked of a running session says "Esc to dismiss" (see idleResumeQuestion). With the prompt box at the bottom, the
/// words are only quoted in the conversation.
pub fn resumeQuestionOpen(arena: Allocator, screen: []const u8) Error!bool {
    if (promptBoxAtBottom(try screenLines(arena, screen))) return false;
    return atBottom(arena, screen, re(
        "This session is .+? old and .+? tokens\\..*Resume full ?session|This conversation has been inactive for .+? tokens long\\..*(?i:Esc to resume)",
    ), 20);
}

/// Claude Code's question "Resume this conversation?" as it asks a running session that has sat idle since its prompt
/// cache expired. Claude Code 2.1.337 opens it on its own while nothing is typed, and leaves the numbers off its
/// choices then; keys typed meanwhile go into the prompt box behind it. Null unless both choices are at the bottom of
/// the screen. `on_resume`: the cursor is on "Resume", the upper choice; on "Start a new conversation", Enter would
/// start a new conversation.
pub const IdleResumeQuestion = struct {
    on_resume: bool,
};

pub fn idleResumeQuestion(arena: Allocator, screen: []const u8) Error!?IdleResumeQuestion {
    const lines = try screenLines(arena, screen);
    if (promptBoxAtBottom(lines) or !try atBottom(
        arena,
        screen,
        re("This conversation has been inactive for .+? tokens long\\..*(?i:Esc to dismiss)"),
        20,
    )) return null;
    const all = try nonEmptyLines(arena, lines);
    const resume_at = lastMatch(all, re("^\\s*(?:❯\\s*)?(?:\\d+\\.\\s+)?Resume\\s*$")) orelse return null;
    const new = lastMatch(all, re("^\\s*(?:❯\\s*)?(?:\\d+\\.\\s+)?Start a new conversation\\b")) orelse return null;
    // The choices, then the description of the second, folded into a few lines in a narrow pane, and the key help.
    if (new != resume_at + 1 or all.len - new > 8) return null;
    return .{ .on_resume = re("^\\s*❯").isMatch(all[resume_at]) };
}

/// Whether Claude Code's question about resuming an old, long conversation has the keys, in any form: also one that
/// gasho-daemon cannot tell how to answer.
pub fn resumeQuestionShown(arena: Allocator, screen: []const u8) Error!bool {
    if (try resumeQuestionOpen(arena, screen)) return true;
    if (try idleResumeQuestion(arena, screen) != null) return true;
    return !promptBoxAtBottom(try screenLines(arena, screen)) and
        try atBottom(arena, screen, re("Resume this conversation\\?"), 20);
}

/// Claude Code's question whether to trust a folder it does not trust yet, found by its two choices at the bottom of the
/// screen, with at most the key help below them. `on_yes`: the cursor is on "Yes, …"; `yes_below`: it is the lower
/// choice. `warnings`: what Claude Code points out about the folder's own settings and its repository, one paragraph
/// each.
pub const TrustQuestion = struct {
    on_yes: bool,
    yes_below: bool,
    warnings: []const []const u8,
};

pub fn trustQuestion(arena: Allocator, screen: []const u8) Error!?TrustQuestion {
    return trustQuestionWith(arena, screen, re("^Yes, I trust this (?:folder(?: and its repository)?|repository)$"));
}

/// The trust question whose "Yes, …" trusts the user's home folder too ("Yes, I trust this repository and my home
/// folder", 2.1.358): more than the folder a session is started in, so gasho-daemon does not answer it.
pub fn homeTrustQuestion(arena: Allocator, screen: []const u8) Error!?TrustQuestion {
    return trustQuestionWith(arena, screen, re("^Yes, I trust this repository and my home folder$"));
}

/// The trust question whose choice to trust reads as `yes_re`.
fn trustQuestionWith(arena: Allocator, screen: []const u8, yes_re: *regex.Re) Error!?TrustQuestion {
    const lines = try screenLines(arena, screen);
    if (promptBoxAtBottom(lines)) return null;
    var yes: usize = 0;
    var yes_end: usize = 0;
    var i = lines.len;
    while (i > 0) {
        i -= 1;
        const c = try yesChoice(arena, lines, i) orelse continue;
        if (yes_re.isMatch(c.text)) {
            yes = i;
            yes_end = c.end;
            break;
        }
    } else return null;
    const no = lastMatch(lines, re("^\\s*(?:❯\\s*)?(?:\\d+\\.\\s+)?No, exit\\s*$")) orelse return null;
    if (@max(yes, no) - @min(yes, no) > 2) return null;
    if (countNonEmpty(lines[@max(yes_end, no) + 1 ..]) > 3) return null;
    return .{
        .on_yes = re("^\\s*❯").isMatch(lines[yes]),
        .yes_below = yes > no,
        .warnings = try trustWarnings(arena, lines[0..@min(yes, no)]),
    };
}

const Choice = struct { text: []const u8, end: usize };

/// The choice "Yes, …" that starts on line `i`, and its last line. A narrow pane wraps a long one, and its first line
/// can then read like a shorter choice that trusts less, so the lines up to an empty one, the next choice or the key
/// help belong to it.
fn yesChoice(arena: Allocator, lines: []const []const u8, i: usize) Error!?Choice {
    const first = re("^\\s*(?:❯\\s*)?(?:\\d+\\.\\s+)?(Yes, .*)$").match(lines[i]) orelse return null;
    var text: std.ArrayList(u8) = .empty;
    try text.appendSlice(arena, first.group(1).?);
    var end = i;
    for (lines[i + 1 ..]) |l| {
        if (l.len == 0 or re("^\\s*(?:❯|(?:\\d+\\.\\s+)?(?:Yes|No), |(?i:enter to )\\b)").isMatch(l)) break;
        try text.append(arena, ' ');
        try text.appendSlice(arena, trimWhite(l));
        end += 1;
    }
    return .{ .text = text.items, .end = end };
}

/// `s.slice(0, n)` of a text, by UTF-16 units as JavaScript counts (a character cut in half is left out).
fn jsSlice(s: []const u8, n: usize) []const u8 {
    var units: usize = 0;
    var i: usize = 0;
    while (i < s.len) {
        const len = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const u: usize = if (len == 4) 2 else 1;
        if (units + u > n) break;
        units += u;
        i += len;
    }
    var out = s[0..@min(i, s.len)];
    while (std.mem.endsWith(u8, out, "\u{fffd}")) out = out[0 .. out.len - 3];
    return out;
}

const Paragraphs = struct {
    arena: Allocator,
    all: std.ArrayList([]const u8) = .empty,
    current: std.ArrayList([]const u8) = .empty,

    fn end(p_: *Paragraphs) Error!void {
        if (p_.current.items.len == 0) return;
        try p_.all.append(p_.arena, jsSlice(try std.mem.join(p_.arena, " ", p_.current.items), 600));
        p_.current.clearRetainingCapacity();
    }
};

/// What the trust question says about the folder, one paragraph each. Before 2.1.358: the paragraphs after "… execute
/// files here.", but its line "Security guide". Those after that line say which repository the folder is part of, its
/// folder in a box ("│ …", one line wrapped in several), and that saying yes trusts the whole repository.
///
/// From 2.1.358: the paragraphs under the heading "Trust this repository?" (or from the box on, when the heading is not
/// on the screen), but the line "Learn more". The box has the repository's folder and, for a worktree, a second line
/// "Opened from …", each a paragraph here.
fn trustWarnings(arena: Allocator, lines: []const []const u8) Error![]const []const u8 {
    const old = lastMatch(lines, re("execute files here\\.?\\s*$"));
    const link = lastMatch(lines, if (old != null) re("^\\s*Security guide\\s*$") else re("^\\s*Learn more\\s*$"));
    var from: usize = undefined;
    if (old) |start| {
        if (link == null or link.? <= start) return &.{};
        from = start + 1;
    } else {
        from = underTrustHeading(lines) orelse return &.{};
    }
    var paragraphs: Paragraphs = .{ .arena = arena };
    var boxed = false;
    var i = from;
    while (i <= lines.len) : (i += 1) {
        var l: []const u8 = if (i == lines.len) "" else lines[i];
        l = if (link != null and i == link.?) "" else trimWhite(l);
        if (std.mem.startsWith(u8, l, "│")) {
            const part = trimWhite(l["│".len..]);
            const new_line = !boxed or (old == null and std.mem.startsWith(u8, part, "Opened from "));
            if (new_line and old == null) try paragraphs.end();
            const current = &paragraphs.current;
            if (current.items.len > 0 and !new_line) {
                const last = &current.items[current.items.len - 1];
                last.* = try std.mem.concat(arena, u8, &.{ last.*, part });
            } else try current.append(arena, part);
            boxed = true;
            continue;
        }
        if (l.len == 0 or (boxed and old == null)) try paragraphs.end();
        boxed = false;
        if (l.len > 0) try paragraphs.current.append(arena, l);
    }
    return paragraphs.all.items[0..@min(paragraphs.all.items.len, 12)];
}

fn inBox(l: []const u8) bool {
    return std.mem.startsWith(u8, trimStartWhite(l), "│");
}

/// The line under the heading of the trust question of 2.1.358, or the first of its last box without the heading.
fn underTrustHeading(lines: []const []const u8) ?usize {
    const heading = re("^\\s*Trust this (?:folder|repository)(?: and your home folder)?\\?\\s*$");
    if (lastMatch(lines, heading)) |h| return h + 1;
    var last = lines.len;
    while (last > 0) {
        last -= 1;
        if (inBox(lines[last])) break;
    } else return null;
    while (last > 0) {
        if (!inBox(lines[last - 1])) break;
        last -= 1;
    }
    return last;
}

/// Claude Code's question about the MCP servers in a folder's .mcp.json that it has not been told about yet ("New MCP
/// server found in this project: demo"). Esc answers it like "Continue without using this MCP server".
pub fn mcpQuestionOpen(arena: Allocator, screen: []const u8) Error!bool {
    if (promptBoxAtBottom(try screenLines(arena, screen))) return false;
    return atBottom(arena, screen, re("(?i)\\bnew MCP servers? found in this project\\b"), 20);
}

/// Claude Code's explanation the first time it starts with `--chrome` ("Claude can use Chrome through its extension:
/// …", with Enter to continue). It asks nothing: Enter only closes it.
pub fn chromeOnboardingOpen(arena: Allocator, screen: []const u8) Error!bool {
    if (promptBoxAtBottom(try screenLines(arena, screen))) return false;
    return atBottom(arena, screen, re("\\bClaude can use Chrome through its extension\\b"), 20);
}

// ---- the prompt box ----

pub const PromptBox = struct { top: usize, bottom: usize };

/// The prompt box: the last horizontal rule on the screen (the one under the box); above it, the box's first line,
/// which starts with "❯" (or "!" in shell mode), with only the indented lines a long text folds into in between; and
/// the rule right above that line. Claude Code writes the session's name and "ultracode" into that rule, at its
/// right: "──── name ─". In Gasho's 50-column terminals, a long name leaves only a few "─" before it, or none.
///
/// A box of more lines than Claude Code shows (20 in a 50-line terminal, from 2.1.353) is collapsed: its first lines,
/// the one with the "❯" among them, are hidden, and the rule right above the indented lines says how many, before the
/// name: "─── ↑ 6 more ──── name ─" (see collapsedRule; 4rtofl/Gasho.Daemon#363).
pub fn promptBox(lines: []const []const u8) ?PromptBox {
    const bottom = lastMatch(lines, re("^─{8,}")) orelse return null;
    var first: isize = @as(isize, @intCast(bottom)) - 1;
    while (first > 0 and re("^(?:\\s|$)").isMatch(lines[@intCast(first)])) first -= 1;
    if (first >= 0 and collapsedRule(lines[@intCast(first)]) != null) {
        return .{ .top = @intCast(first), .bottom = bottom };
    }
    if (first - 1 < 0) return null;
    const f: usize = @intCast(first);
    const top = f - 1;
    // Fast mode's `↯` may be drawn before the "❯" (see promptFast).
    if (!re("^(?:↯\\s*)?[❯!]").isMatch(lines[f]) or !re("^─|─$").isMatch(lines[top])) return null;
    return .{ .top = top, .bottom = bottom };
}

/// How many lines the rule above a collapsed prompt box says are hidden ("─── ↑ 6 more ───", with the session's
/// name or "ultracode" after it). Null for any other line.
fn collapsedRule(line: []const u8) ?usize {
    const m = re("^─+\\s*↑\\s*(\\d+)\\s+more\\b").match(line) orelse return null;
    return std.fmt.parseInt(usize, m.group(1).?, 10) catch null;
}

/// How many lines of the prompt box are hidden above the ones it shows: 0 when the box is not collapsed. Null when the
/// screen does not show the prompt box.
pub fn promptBoxHidden(arena: Allocator, screen: []const u8) Error!?usize {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return null;
    return collapsedRule(lines[box.top]) orelse 0;
}

/// How many lines the text in the prompt box takes: the lines shown, and those hidden in a collapsed box. Null when
/// the screen does not show the prompt box.
pub fn promptBoxHeight(arena: Allocator, screen: []const u8) Error!?usize {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return null;
    return box.bottom - box.top - 1 + (collapsedRule(lines[box.top]) orelse 0);
}

/// At most this many lines (mode, hints, a status line) follow the prompt box when nothing else is open.
const FOOTER_LINES = 4;

/// Whether the prompt box is at the bottom of the screen, with only Claude Code's footer below it. Claude Code hides
/// the box while a picker, question or dialog has the keys, so then none of them is open.
pub fn promptBoxAtBottom(lines: []const []const u8) bool {
    const box = promptBox(lines) orelse return false;
    return countNonEmpty(lines[box.bottom + 1 ..]) <= FOOTER_LINES;
}

/// Claude Code's occasional feedback survey, drawn right above the prompt box ("● How is Claude doing this session?
/// (optional)" / "1: Bad 2: Fine 3: Good 0: Dismiss"). It takes the keys while it is shown; "0" dismisses it.
pub fn surveyOpen(arena: Allocator, screen: []const u8) Error!bool {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return false;
    const above = lastN(try nonEmptyLines(arena, lines[0..box.top]), 2);
    const first: []const u8 = if (above.len > 0) above[0] else "";
    const second: []const u8 = if (above.len > 1) above[1] else "";
    return re("How is Claude doing this session\\?").isMatch(first) and re("\\b0:\\s*Dismiss\\b").isMatch(second);
}

/// Claude Code's offer to set up auto mode, drawn right above the prompt box while the box stays shown ("Teach auto
/// mode about your environment?" / … / "Enter to confirm · Esc to cancel", in lowercase from 2.1.345). It takes the
/// keys while it is shown; Esc answers it like "Not now".
pub fn autoModeOfferOpen(arena: Allocator, screen: []const u8) Error!bool {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return false;
    var above: std.ArrayList([]const u8) = .empty;
    for (lines[0..box.top]) |l| if (trimWhite(l).len > 0) try above.append(arena, l);
    const last: []const u8 = if (above.items.len > 0) above.items[above.items.len - 1] else "";
    if (!re("(?i)Enter to confirm · Esc to cancel").isMatch(last)) return false;
    // The offer's own lines: up to the rule drawn above it.
    const from = if (lastMatch(above.items, re("^─{8,}"))) |r| r + 1 else 0;
    for (above.items[from..]) |l| {
        if (re("(?i)Teach auto mode about your environment\\?").isMatch(l)) return true;
    }
    return false;
}

/// The key that closes what is drawn right above the prompt box and takes the keys while the box is still shown: "0"
/// for the feedback survey, Esc for the offer to set up auto mode. Null when neither is shown.
pub fn noticeKey(arena: Allocator, screen: []const u8) Error!?[]const u8 {
    if (try surveyOpen(arena, screen)) return "0";
    if (try autoModeOfferOpen(arena, screen)) return "Esc";
    return null;
}

/// The model in Claude Code's welcome banner, drawn when it starts and before the first message is recorded:
/// " ▐▛███▛█   Claude Code v2.1.322" / "▝▜██████▀  Sonnet 5.5 · Claude Ultra". In a narrow terminal the plan has a line
/// of its own, and the logo starts below the title. Null when the banner is not on the screen.
pub fn bannerModel(arena: Allocator, screen: []const u8) Error!?[]const u8 {
    var lines: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, screen, '\n');
    while (it.next()) |l| try lines.append(arena, l);
    const title = re("Claude Code v\\d");
    const at = for (lines.items, 0..) |l, i| {
        if (title.isMatch(l)) break i;
    } else return null;
    // The logo is drawn with block elements (U+2580–U+259F).
    const next: []const u8 = if (at + 1 < lines.items.len) lines.items[at + 1] else "";
    const rest = trimEndWhite(try re("^[\\s\\x{2580}-\\x{259f}]+").replaceAll(arena, next, ""));
    // Without the logo on the title's line, the line below it is the model alone; otherwise the model ends at "·".
    const model = if (re("^\\s*Claude Code v").isMatch(lines.items[at]))
        rest
    else
        (re("^(.+?)\\s+·\\s").match(rest) orelse return null).group(1).?;
    // Started with --effort, Claude Code adds the effort level ("Haiku 5.5 with low effort"), which a narrow terminal
    // can cut: "Opus 4.6 (1M context) with high ef…".
    const name = trimWhite(try re("(?i)\\s+with\\s+(?:\\S+\\s+effort|.*…)$").replaceAll(arena, model, ""));
    if (name.len == 0 or util.jsLen(name) > 40) return null;
    for (name) |c| {
        if (std.ascii.isDigit(c)) return name;
    }
    return null;
}

/// Whether the prompt box says ultracode is on: Claude Code writes "ultracode" into the rule above the box while it is
/// on. Null when the screen shows no prompt box.
pub fn promptRuleUltracode(arena: Allocator, screen: []const u8) Error!?bool {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return null;
    return re("(?i)\\bultracode\\b").isMatch(lines[box.top]);
}

/// The mark Claude Code draws beside its prompt while fast mode is on (gray while fast mode cools down after a rate
/// limit, still on).
pub const FAST_MARK = "↯";

/// Whether the screen shows fast mode's `↯` by the prompt box: in the box's lines, on the line right above it, or in
/// the footer under it (Claude Code's documentation says only "next to the prompt"). Only that it is on: a screen
/// without it says nothing, so false is not "off". False when the screen shows no prompt box.
pub fn promptFast(arena: Allocator, screen: []const u8) Error!bool {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return false;
    const from = box.top -| 1;
    const to = @min(box.bottom + 1 + FOOTER_LINES, lines.len);
    for (lines[from..to], from..) |l, i| {
        if (i != box.top and i != box.bottom and std.mem.find(u8, l, FAST_MARK) != null) return true;
    }
    return false;
}

/// The effort level by the name Claude Code shows, in any case. Only the five levels.
pub fn effortWord(word: []const u8) ?p.EffortLevel {
    var buf: [8]u8 = undefined;
    if (word.len > buf.len) return null;
    const level = std.meta.stringToEnum(p.EffortLevel, std.ascii.lowerString(&buf, word)) orelse return null;
    return if (level == .unrecognized) null else level;
}

pub const StatusLine = struct { effort: p.EffortLevel, ultracode: bool };

/// The effort level and ultracode as Claude Code shows them, for a while after a change, on the line right above the
/// prompt box ("◐ medium · ultracode · /effort"). Only that line counts: the terminal can still show such lines from
/// earlier frames higher up. Null when the line is not there.
pub fn statusLine(arena: Allocator, screen: []const u8) Error!?StatusLine {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return null;
    if (box.top == 0) return null;
    const m = re("(?i)\\b(low|medium|high|xhigh|max)\\b(\\s*·\\s*ultracode)?\\s*·\\s*/effort\\s*$").match(lines[box.top - 1]) orelse
        return null;
    const effort = effortWord(m.group(1).?) orelse return null;
    return .{ .effort = effort, .ultracode = m.group(2) != null };
}

/// Plan mode, by the name `--permission-mode` and the hooks give it.
pub const PLAN = "plan";

/// The permission mode Claude Code shows under the prompt box ("⏸ manual mode on · ? for shortcuts", "⏵⏵ accept edits
/// on (shift+tab to cycle)"), by the name `--permission-mode` takes. A status line can be drawn there too. Null when the
/// screen does not show one of these: "bypass permissions" is left out on purpose, as starting in it asks for a
/// confirmation that nobody would answer (permissionModeShown in managed.ts).
pub fn permissionModeShown(arena: Allocator, screen: []const u8) Error!?[]const u8 {
    const mode = try modeShown(arena, screen) orelse return null;
    return if (std.mem.eql(u8, mode, "bypassPermissions")) null else mode;
}

/// permissionModeShown, with "bypassPermissions" too. What is returned is static.
pub fn modeShown(arena: Allocator, screen: []const u8) Error!?[]const u8 {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return null;
    const line = re("^\\s*\\S+\\s+(manual mode|accept edits|plan mode|auto mode|don't ask|bypass permissions) on\\b");
    for (lines[box.bottom + 1 ..]) |l| {
        const m = line.match(l) orelse continue;
        const said = m.group(1).?;
        const names = [_][2][]const u8{
            .{ "manual mode", "manual" },
            .{ "accept edits", "acceptEdits" },
            .{ "plan mode", PLAN },
            .{ "auto mode", "auto" },
            .{ "bypass permissions", "bypassPermissions" },
        };
        for (names) |n| {
            if (std.mem.eql(u8, said, n[0])) return n[1];
        }
        return "dontAsk";
    }
    return null;
}

/// The lines of Claude Code's prompt box. Null when the screen does not show the prompt box.
pub fn promptBoxLines(arena: Allocator, screen: []const u8) Error!?[]const []const u8 {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return null;
    return lines[box.top + 1 .. box.bottom];
}

// ---- the /model picker ----

/// The lines of the /model picker between its title ("Select model") and its key help. Only the last title counts,
/// and nothing but the rest of the key help may follow it: the conversation above can quote a picker. Null when the
/// picker is not open.
pub fn pickerLines(arena: Allocator, screen: []const u8) Error!?[]const []const u8 {
    const lines = try screenLines(arena, screen);
    const start = lastMatch(lines, re("^\\s*Select model\\s*$")) orelse return null;
    const help = re("(?i)Enter to set as default|Esc to cancel");
    const end = for (lines[start + 1 ..], start + 1..) |l, i| {
        if (help.isMatch(l)) break i;
    } else return null;
    if (countNonEmpty(lines[end + 1 ..]) > 3) return null;
    return lines[start + 1 .. end];
}

/// One line of Claude Code's /model picker.
pub const PickerOption = struct {
    label: []const u8,
    /// The start of the description column ("Sonnet 5.5 ·" for "Default (recommended)").
    detail: ?[]const u8 = null,
    /// The picker's cursor (❯) is on this line.
    cursor: bool = false,
    /// The model the session uses now (✔).
    current: bool = false,
};

const OPTION_LINE = "^\\s*(❯\\s*)?\\d+\\.\\s+(\\S.*?)(?:\\s{2,}(\\S.*))?$";
const CHECK = "✔";

/// The options of Claude Code's /model picker. Empty when the picker is not open.
pub fn modelPickerOptions(arena: Allocator, screen: []const u8) Error![]const PickerOption {
    var options: std.ArrayList(PickerOption) = .empty;
    for (try pickerLines(arena, screen) orelse &.{}) |line| {
        const m = re(OPTION_LINE).match(line) orelse continue;
        const label = m.group(2).?;
        // A label too long for its column wraps, and its ✔ is then drawn at the start of the description column
        // ("Default             ✔  Opus 5.5" above "(recommended)", in 2.1.353 at 50 columns).
        var detail: ?[]const u8 = m.group(3);
        const checked_detail = detail != null and std.mem.startsWith(u8, detail.?, CHECK);
        if (detail) |d| {
            var t = d;
            while (std.mem.startsWith(u8, t, CHECK)) t = t[CHECK.len..];
            t = trimWhite(t);
            detail = if (t.len == 0) null else t;
        }
        try options.append(arena, .{
            .label = trimWhite(try re("\\s*✔\\s*$").replaceAll(arena, label, "")),
            .detail = detail,
            .cursor = m.group(1) != null,
            .current = std.mem.find(u8, label, CHECK) != null or checked_detail,
        });
    }
    return options.items;
}

/// The line of the /model picker that opens Claude Code's other models below it ("▸   More models"; "▾" while open,
/// with Enter on it), and that the cursor stops on too (4rtofl/Gasho.Epic#1159).
pub const MoreModels = struct {
    /// How many of the picker's options (modelPickerOptions) are above it.
    after: usize,
    /// The picker's cursor (❯) is on it.
    cursor: bool,
    /// It is open: the other models are the options below it.
    open: bool,
};

/// The /model picker's "More models" line. Null when the picker is not open, or has no such line.
pub fn moreModels(arena: Allocator, screen: []const u8) Error!?MoreModels {
    var after: usize = 0;
    for (try pickerLines(arena, screen) orelse return null) |line| {
        if (re(OPTION_LINE).isMatch(line)) {
            after += 1;
            continue;
        }
        if (re("^\\s*(❯\\s*)?([▸▾])\\s+More models\\s*$").match(line)) |m| {
            return .{ .after = after, .cursor = m.group(1) != null, .open = std.mem.eql(u8, m.group(2).?, "▾") };
        }
    }
    return null;
}

/// Whether something at the bottom of the screen has the keys instead of the prompt box: the /model picker, the
/// question before a switch, a permission dialog, the trust dialog, the question about a folder's MCP servers, the
/// question about resuming an old, long conversation or the explanation of Claude in Chrome.
pub fn dialogOpen(arena: Allocator, screen: []const u8) Error!bool {
    if (promptBoxAtBottom(try screenLines(arena, screen))) return false;
    return (try modelPickerOptions(arena, screen)).len > 0 or
        try switchQuestion(arena, screen) != null or
        try atBottom(arena, screen, permissionPromptRe(), 15) or
        try dialogs.permissionDialog(arena, screen) != null or
        try atBottom(arena, screen, trustPromptRe(), 15) or
        try mcpQuestionOpen(arena, screen) or
        try resumeQuestionShown(arena, screen) or
        try chromeOnboardingOpen(arena, screen);
}

// ---- what is typed ----

/// What is typed in the prompt box, without the "❯", spaces and line breaks (the box folds long text), and without
/// what is drawn dim or the `↯` of fast mode beside the "❯" or at the end of the box. Of a collapsed box, only the
/// lines it shows. Null when the screen shows no prompt box, or when a dialog has the keys.
pub fn typedInBox(arena: Allocator, s: Screen) Error!?[]const u8 {
    if (try dialogOpen(arena, s.plain)) return null;
    const box = promptBox(try screenLines(arena, s.plain)) orelse return null;
    var typed: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, s.typed, '\n');
    while (it.next()) |l| try typed.append(arena, l);
    const joined = if (box.top + 1 <= box.bottom and box.bottom <= typed.items.len)
        try std.mem.concat(arena, u8, typed.items[box.top + 1 .. box.bottom])
    else
        "";
    var t = try re("\\s+").replaceAll(arena, joined, "");
    if (re("^↯?([❯!])↯?").match(t)) |m| t = try std.mem.concat(arena, u8, &.{ m.group(1).?, t[m.end()..] });
    if (re("^[❯!]").match(t)) |m| t = t[m.end()..];
    if (std.mem.endsWith(u8, t, FAST_MARK)) t = t[0 .. t.len - FAST_MARK.len];
    return t;
}

/// Whether the prompt box holds `text`: its first characters (spaces aside), or the "[Pasted text #N]" that Claude
/// Code shows for a long or multi-line paste. A collapsed box hides the first characters: there, its last characters
/// count. False when the screen shows no prompt box.
pub fn promptHolds(arena: Allocator, s: Screen, text: []const u8) Error!bool {
    const in_box = try typedInBox(arena, s) orelse return false;
    if (in_box.len == 0) return false;
    if (re("\\[Pastedtext#\\d+").isMatch(in_box)) return true;
    // A text starting with "!" puts the box in shell mode, and Claude Code drops the "!" from it. After a space (a
    // chat's, see chat.zig), the box keeps it.
    const body = if (std.mem.startsWith(u8, text, "!")) text[1..] else text;
    const squeezed = try re("\\s+").replaceAll(arena, body, "");
    const collapsed = (try promptBoxHidden(arena, s.plain) orelse 0) > 0;
    // The first (or last) 12 UTF-16 units, as JavaScript slices; a character cut in half is kept whole.
    var n: usize = 0;
    var units: usize = 0;
    while (n < squeezed.len and units < 12) {
        var len: usize = 1;
        if (collapsed) {
            while (len < 4 and squeezed[squeezed.len - n - len] & 0xc0 == 0x80) len += 1;
        } else len = std.unicode.utf8ByteSequenceLength(squeezed[n]) catch 1;
        units += if (len == 4) 2 else 1;
        n += len;
    }
    const part = if (collapsed) squeezed[squeezed.len - n ..] else squeezed[0..n];
    return part.len > 0 and std.mem.find(u8, in_box, part) != null;
}

/// Whether the prompt box is in shell mode, where Enter runs what it holds: its first line starts with "!" in place of
/// the "❯". False for a collapsed box, which hides that line, and when the screen shows no prompt box.
pub fn promptInShellMode(arena: Allocator, screen: []const u8) Error!bool {
    const lines = try screenLines(arena, screen);
    const box = promptBox(lines) orelse return false;
    return collapsedRule(lines[box.top]) == null and re("^(?:↯\\s*)?!").isMatch(lines[box.top + 1]);
}

/// Keys that empty the prompt box, for a box that takes `lines` lines on the screen. Ctrl+U deletes back to the start
/// of the line on the screen, and Backspace then deletes the line break before it (or a whole "[Pasted text]"), so one
/// pair per line is enough. Ctrl+C would also empty the box, but a second Ctrl+C within a few seconds quits Claude Code.
pub fn clearPromptKeys(arena: Allocator, lines: usize) Error![]const []const u8 {
    const out = try arena.alloc([]const u8, 2 * (@max(lines, 1) + 1));
    for (out, 0..) |*k, i| k.* = if (i % 2 == 0) "Ctrl u" else "Backspace";
    return out;
}

/// Whether Claude Code's list of background tasks (/tasks), or its view of one task, is at the bottom of the screen.
pub fn tasksDialogOpen(arena: Allocator, screen: []const u8) Error!bool {
    return try dialogs.tasksDialog(arena, screen) != null;
}

test {
    _ = @import("screen_test.zig");
}
