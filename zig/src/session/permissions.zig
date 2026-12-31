// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Permission requests that Claude Code asks through the PermissionRequest hook (permissions.rs; permissions.ts of
//! 4rtofl/Gasho.Legacy's gasho-daemon). The hook's HTTP response is held until the request is answered in Gasho; Claude
//! Code shows its own dialog meanwhile, so the request can also be answered in the terminal or the official apps, and
//! then Gasho lets go of it (answering the hook with no decision).
//! Two tools ask the person for more than a yes: AskUserQuestion (questions with options) and ExitPlanMode (a plan to
//! approve). For them, "allow" alone answers nothing and Claude Code keeps its dialog open: the answers, or the plan,
//! go back in the tool's input (updatedInput), as Claude Code's hooks documentation says.
//! A question or a permission dialog that gasho-daemon holds no hook for is shown from the transcript instead, and
//! which call a dialog on the screen is about is told from what it shows.
//!
//! `PermissionRequests` is not thread-safe: its owner locks around it. What the queries return is in the arena given.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const hooks = @import("../core/hooks.zig");
const p = @import("../proto/protocol.zig");
const regex = @import("../visual/regex.zig");
const screen = @import("../visual/screen.zig");
const dialogs = @import("dialogs.zig");
const transcript = @import("transcript.zig");

const DialogText = dialogs.DialogText;
const OpenCall = transcript.OpenCall;
const Question = transcript.Question;
const re = regex.of;

/// The tool input shown in Gasho: pretty JSON, clipped.
const MAX_INPUT = 4000;
/// Why an answer to a question is refused that Gasho cannot give Claude Code.
pub const QUESTION_NOT_HERE = "この質問は Gasho から答えられません。ターミナルか公式アプリで答えてください。";
/// A plan shown in Gasho, clipped. The plan Claude Code gets back is the one it sent, whole.
const MAX_PLAN = 40_000;
/// What one answer to a question may say, written in Gasho.
const MAX_ANSWER = 4000;

/// What Gasho answers when the person denies: Claude stops, as with "No" in the terminal, and waits for them.
const DENY_MESSAGE = "The user denied this in Gasho.";
/// …and when they deny with a message: Claude is told it and goes on, as with feedback in the terminal.
const DENY_WITH_MESSAGE = "The user declined this in Gasho and said:";

fn strAt(o: Value, key: []const u8) ?[]const u8 {
    return Value.asString(o.get(key));
}

fn nonEmptyAt(o: Value, key: []const u8) ?[]const u8 {
    const s = strAt(o, key) orelse return null;
    return if (s.len == 0) null else s;
}

fn isText(v: ?Value, want: []const u8) bool {
    return std.mem.eql(u8, Value.asString(v) orelse return false, want);
}

/// The suggestions "allow from now on" applies: rules that allow the tool. The others are left out: a folder added to
/// the session does not spare the next prompt for a command, and a change of mode (accept edits) is more than this one
/// request asks for.
pub fn alwaysSuggestions(arena: Allocator, suggestions: []const Value) Allocator.Error![]const Value {
    var out: std.ArrayList(Value) = .empty;
    for (suggestions) |s| {
        if (isText(s.get("type"), "addRules") and isText(s.get("behavior"), "allow")) try out.append(arena, s);
    }
    return out.items;
}

/// What those rules allow, in Claude Code's notation ("Bash(npm test:*)"), and "（このセッションのみ）" when they are kept
/// only for the session.
pub fn alwaysLabel(arena: Allocator, rules: []const Value) Allocator.Error!?[]const u8 {
    var parts: std.ArrayList([]const u8) = .empty;
    var session_only = true;
    for (rules) |s| {
        if (!isText(s.get("destination"), "session")) session_only = false;
        for (Value.asArray(s.get("rules")) orelse &.{}) |r| {
            const tool = nonEmptyAt(r, "toolName") orelse continue;
            try parts.append(arena, if (nonEmptyAt(r, "ruleContent")) |content|
                try std.fmt.allocPrint(arena, "{s}({s})", .{ tool, content })
            else
                tool);
        }
    }
    if (parts.items.len == 0) return null;
    return try std.fmt.allocPrint(arena, "{s}{s}", .{
        try std.mem.join(arena, "、", parts.items),
        if (session_only) "（このセッションのみ）" else "",
    });
}

/// What finds a call's PostToolUse from its PermissionRequest: the tool input. AskUserQuestion's PostToolUse carries the
/// answers besides the questions, and ExitPlanMode's carries no input at all (Claude Code puts the plan into the
/// PermissionRequest only), so those two go by their questions, and by the tool alone.
pub fn callKey(arena: Allocator, tool_name: ?[]const u8, input: ?Value) Allocator.Error![]const u8 {
    const name = tool_name orelse "";
    if (std.mem.eql(u8, name, "ExitPlanMode")) return "";
    if (std.mem.eql(u8, name, "AskUserQuestion")) {
        const questions = if (input) |i| i.get("questions") orelse Value.null else Value.null;
        return js.stringify(arena, questions);
    }
    const i = input orelse return "{}";
    if (i == .null) return "{}";
    return js.stringify(arena, i);
}

/// AskUserQuestion's questions as Gasho shows them (clipped); null when they are not as Claude Code sends them.
/// `input` is the tool input (an object).
pub fn askedQuestions(arena: Allocator, input: Value) Allocator.Error!?[]const p.AskedQuestion {
    const questions = Value.asArray(input.get("questions")) orelse return null;
    if (questions.len == 0) return null;
    var out: std.ArrayList(p.AskedQuestion) = .empty;
    for (questions) |q| {
        const question = nonEmptyAt(q, "question") orelse return null;
        const raw_options = Value.asArray(q.get("options")) orelse return null;
        var options: std.ArrayList(p.AskedOption) = .empty;
        for (raw_options) |o| {
            const label = strAt(o, "label") orelse return null;
            const description = nonEmptyAt(o, "description");
            const preview = nonEmptyAt(o, "preview");
            try options.append(arena, .{
                .label = try util.clip(arena, label, 300),
                // Claude sometimes repeats the label as the description.
                .description = if (description) |d|
                    (if (std.mem.eql(u8, d, label)) null else try util.clip(arena, d, 2000))
                else
                    null,
                .preview = if (preview) |v| try util.clip(arena, v, 8000) else null,
            });
        }
        try out.append(arena, .{
            .question = try util.clip(arena, question, 4000),
            .header = if (nonEmptyAt(q, "header")) |h| try util.clip(arena, h, 60) else null,
            .options = options.items,
            .multi_select = if (Value.asBool(q.get("multiSelect")) == true) true else null,
        });
    }
    return out.items;
}

/// The answers AskUserQuestion takes: each question's text → the labels of the options chosen and what was written,
/// joined with ", " (as Claude Code joins a multiSelect question's labels). `input` is the tool input as Claude Code
/// sent it, so labels and questions are whole even where Gasho showed them clipped. `why` is an error message: a
/// question is left unanswered, or an answer does not fit its question.
pub fn questionAnswers(
    arena: Allocator,
    input: Value,
    given_answers: ?[]const p.QuestionAnswer,
    why: *Why,
) error{ Failed, OutOfMemory }!json.Object {
    const unanswered = "すべての質問に答えてください。";
    const questions = Value.asArray(input.get("questions")) orelse &.{};
    const given = given_answers orelse return why.fail(arena, unanswered, .{});
    if (given.len != questions.len) return why.fail(arena, unanswered, .{});
    var answers: json.Object = .empty;
    for (questions, given) |q, a| {
        const options = Value.asArray(q.get("options")) orelse &.{};
        const picked = a.picked;
        const text = if (a.text) |t| js.trim(t) else "";
        const unique = try arena.dupe(p.Int, picked);
        std.mem.sort(p.Int, unique, {}, std.sort.asc(p.Int));
        var n: usize = 0;
        for (unique) |k| {
            if (n > 0 and unique[n - 1] == k) continue;
            unique[n] = k;
            n += 1;
        }
        var fits = n == picked.len and
            (Value.asBool(q.get("multiSelect")) == true or picked.len + @intFromBool(text.len > 0) <= 1);
        for (picked) |k| {
            if (k < 0 or k >= options.len) fits = false;
        }
        if (!fits) {
            return why.fail(arena, "答えが質問に合っていません。画面を読み込み直してから、もう一度答えてください。", .{});
        }
        var parts: std.ArrayList([]const u8) = .empty;
        for (unique[0..n]) |k| try parts.append(arena, strAt(options[@intCast(k)], "label") orelse "");
        if (text.len > 0) try parts.append(arena, try util.clip(arena, text, MAX_ANSWER));
        if (parts.items.len == 0) return why.fail(arena, unanswered, .{});
        try answers.put(arena, strAt(q, "question") orelse "", .{ .string = try std.mem.join(arena, ", ", parts.items) });
    }
    return answers;
}

/// How the id of a question shown from the transcript starts (see openQuestionRequest).
pub const OPEN_QUESTION = "question:";

/// Claude's question as the transcript has it, as a request that Gasho can answer although gasho-daemon holds no hook
/// for it (see PermissionRequestInfo.answer_as_message); null when its questions are not as Claude Code sends them.
pub fn openQuestionRequest(arena: Allocator, q: Question) Allocator.Error!?p.PermissionRequestInfo {
    const questions = try askedQuestions(arena, q.input) orelse return null;
    return .{
        .id = try std.fmt.allocPrint(arena, "{s}{s}", .{ OPEN_QUESTION, q.tool_use_id }),
        .tool_name = "AskUserQuestion",
        .input = try util.clip(arena, try js.stringifyPretty(arena, q.input), MAX_INPUT),
        .summary = try util.clip(arena, if (questions.len > 0) questions[0].question else "", 200),
        .at = q.at orelse 0,
        .questions = questions,
        .answer_as_message = true,
    };
}

/// How the id of a permission shown from the transcript starts (see openPermissionRequest).
pub const OPEN_DIALOG = "dialog:";

/// Tools whose dialog is not a permission to use them, or that do not ask for one.
const NOT_ASKING = [_][]const u8{ "AskUserQuestion", "ExitPlanMode", "Agent", "Task" };

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

/// Tools whose dialog asks about a file, and the verbs before its name that end the question ("Do you want to make this
/// edit to a.ts?").
fn fileVerbs(name: []const u8) ?[]const []const u8 {
    if (eq(name, "Edit") or eq(name, "MultiEdit")) return &.{"make this edit to"};
    if (eq(name, "Write")) return &.{ "create", "overwrite", "write to" };
    if (eq(name, "NotebookEdit")) return &.{ "make this edit to", "insert this cell into", "delete this cell from" };
    return null;
}

/// Claude Code's kinds of permission dialog: a command's, a file's, a fetch's, and any other tool's.
const DialogKind = enum { command, file, fetch, other };

fn callKind(name: []const u8) DialogKind {
    if (eq(name, "Bash")) return .command;
    if (fileVerbs(name) != null) return .file;
    if (eq(name, "WebFetch")) return .fetch;
    return .other;
}

/// The kind that a dialog's heading (its first line, below the rule) tells: "Bash command", "Edit file", "Fetch"… While
/// dialogs wait in a row, the heading ends with their count ("Edit file      1 of 2").
fn headingKind(heading: []const u8) DialogKind {
    const counted = re("\\s+\\d+ of \\d+$").match(heading);
    const h = js.trim(if (counted) |m| heading[0..m.start()] else heading);
    if (re("^(Bash|Run) command\\b").isMatch(h)) return .command;
    if (re("^((Edit|Create|Overwrite|Write) file|Edit notebook)$").isMatch(h)) return .file;
    if (eq(h, "Fetch")) return .fetch;
    return .other;
}

/// What Claude Code puts after the heading of a dialog about a call that is not the session's own: a subagent's, a
/// workflow's, a remote agent's or a plugin's ("Read file · from the general-purpose agent"). It goes on the lines
/// below when the heading's line has no room.
fn elsewhere(line: []const u8) bool {
    return re("(^|\\s)· from ").isMatch(line);
}

/// The dashes that Claude Code draws above and below the command in its dialog.
fn isDashes(line: []const u8) bool {
    return re("^╌{8,}$").isMatch(line);
}

/// What is compared with the screen: without the "│" left of a command's lines, spaces and line breaks (lines wrap).
fn flat(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    const unbarred = try re("(?m)^\\s*│ ?").replaceAll(arena, s, "");
    var out: std.ArrayList(u8) = .empty;
    var it = std.unicode.Utf8View.initUnchecked(unbarred).iterator();
    while (it.nextCodepointSlice()) |bytes| {
        const c = std.unicode.utf8Decode(bytes) catch continue;
        if (!js.isSpace(c)) try out.appendSlice(arena, bytes);
    }
    return out.items;
}

/// regex::escape.
fn escapeInto(arena: Allocator, out: *std.ArrayList(u8), word: []const u8) Allocator.Error!void {
    for (word) |c| {
        if (std.mem.findScalar(u8, "\\.+*?()|[]{}^$#&-~", c) != null) try out.append(arena, '\\');
        try out.append(arena, c);
    }
}

/// Whether lines of the screen show `text`. Where a line wraps, a space or a line break of the text is left out, or a
/// word is split; within a line, spaces must be where the text has them. `tail`: the lines may show only its end.
fn showsText(arena: Allocator, lines: []const []const u8, text: []const u8, tail: bool) Allocator.Error!bool {
    var pattern: std.ArrayList(u8) = .empty;
    try pattern.appendSlice(arena, if (tail) "" else "^\\s*");
    var pieces: usize = 0;
    for (lines) |l| {
        const bar = re("^\\s*│ ?").match(l);
        const piece = js.trim(if (bar) |m| l[m.end()..] else l);
        if (piece.len == 0) continue;
        if (pieces > 0) try pattern.appendSlice(arena, "\\s*");
        pieces += 1;
        // The words of the piece, at JavaScript's blanks.
        var i: usize = 0;
        var start: usize = 0;
        var words: usize = 0;
        while (i <= piece.len) {
            var len: usize = 1;
            var blank = i == piece.len;
            if (!blank) {
                len = std.unicode.utf8ByteSequenceLength(piece[i]) catch 1;
                blank = js.isSpace(std.unicode.utf8Decode(piece[i..][0..len]) catch 0);
            }
            if (blank) {
                if (i > start) {
                    if (words > 0) try pattern.appendSlice(arena, "[ \\t]+");
                    words += 1;
                    try escapeInto(arena, &pattern, piece[start..i]);
                }
                start = i + len;
            }
            i += len;
        }
    }
    if (pieces == 0) return false;
    try pattern.appendSlice(arena, "\\s*$");
    const compiled = regex.compile(pattern.items) orelse return false;
    defer regex.free(compiled);
    return regex.matchWith(compiled, text, 0) != null;
}

/// How Claude Code may show a file's path: from the folder Claude is in, whole, or from the home folder ("~/…").
fn shownPaths(arena: Allocator, file: []const u8, cwd: ?[]const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    try out.append(arena, file);
    if (cwd) |c| {
        if (c.len > 0) {
            const rel = try util.relative(arena, c, file);
            if (rel.len > 0 and !std.mem.startsWith(u8, rel, "..") and !std.mem.startsWith(u8, rel, "/")) {
                try out.append(arena, rel);
            }
        }
    }
    const home = util.homeDir();
    if (std.mem.startsWith(u8, file, home) and file.len > home.len and file[home.len] == '/') {
        try out.append(arena, try std.fmt.allocPrint(arena, "~/{s}", .{file[home.len + 1 ..]}));
    }
    return out.items;
}

/// Path::file_name: the last part, "" for "..".
fn fileName(file: []const u8) []const u8 {
    const base = std.fs.path.basename(file);
    return if (eq(base, "..") or eq(base, ".")) "" else base;
}

/// Whether Claude Code's permission dialog shows this call. A dialog about another agent's or a plugin's call shows
/// none of the session's. Its heading must be of the call's kind; when the dialog's top is above the screen, only a
/// command can be told (by its end). A command must be all that is drawn between the dashes above the question; a
/// file's path below the heading must be the call's, and its question must end with its tool's verb and the file's
/// name; a fetch's URL must be all that its "url:" shows; another tool, with one text in its input, must show
/// "Name(text)" between the dashes. An MCP tool never fits: Claude Code shows it by a name made for people, not by its
/// own.
fn dialogShows(arena: Allocator, c: OpenCall, d: DialogText) Allocator.Error!bool {
    const kind = callKind(c.name);
    var dashes: std.ArrayList(usize) = .empty;
    for (d.lines, 0..) |l, i| {
        if (isDashes(l)) try dashes.append(arena, i);
    }
    if (!d.top) {
        if (kind != .command) return false;
    } else {
        const head = d.lines[0..if (dashes.items.len > 0) dashes.items[0] else d.lines.len];
        for (head) |l| {
            if (elsewhere(l)) return false;
        }
        if (headingKind(if (d.lines.len > 0) d.lines[0] else "") != kind) return false;
    }
    // What is drawn between the last two dashes: a command, or another tool's call.
    const count = dashes.items.len;
    const end: ?usize = if (count > 0) dashes.items[count - 1] else null;
    const start: ?usize = if (count >= 2) dashes.items[count - 2] else null;
    const block: []const []const u8 = if (end) |e| d.lines[if (start) |s| s + 1 else 0..e] else &.{};
    switch (kind) {
        .command => {
            const command = nonEmptyAt(c.input, "command") orelse return false;
            if (end == null or (start == null and d.top)) return false;
            return showsText(arena, block, command, start == null);
        },
        .file => {
            const file = strAt(c.input, "file_path") orelse strAt(c.input, "notebook_path") orelse return false;
            if (file.len == 0 or count == 0) return false;
            const ask = re("^\\s*Do you want to ");
            var question = d.lines.len;
            while (question > 0) {
                question -= 1;
                if (ask.isMatch(d.lines[question])) break;
            } else return false;
            const first = dashes.items[0];
            const below = d.lines[@min(1, first)..first];
            const base = fileName(file);
            const paths = try shownPaths(arena, file, c.cwd);
            const shows_path = for (paths) |path| {
                if (try showsText(arena, below, path, false)) break true;
            } else false;
            if (!shows_path) return false;
            for (fileVerbs(c.name) orelse &.{}) |verb| {
                const text = try std.fmt.allocPrint(arena, "Do you want to {s} {s}?", .{ verb, base });
                if (try showsText(arena, d.lines[question..], text, false)) return true;
            }
            return false;
        },
        .fetch => {
            // A long URL wraps: it goes on until the line of the prompt.
            const url = nonEmptyAt(c.input, "url") orelse return false;
            const at = for (d.lines, 0..) |l, i| {
                if (re("^\\s*url: ").isMatch(l)) break i;
            } else return false;
            const until = for (d.lines, 0..) |l, i| {
                if (i > at and re("^\\s*prompt: ").isMatch(l)) break i;
            } else return false;
            const shown = try flat(arena, try std.mem.join(arena, "\n", d.lines[at..until]));
            return eq(shown, try flat(arena, try std.fmt.allocPrint(arena, "url: {s}", .{url})));
        },
        .other => {
            var texts: std.ArrayList([]const u8) = .empty;
            if (c.input == .object) {
                for (c.input.object.values()) |v| {
                    if (v == .string and js.trim(v.string).len > 0) try texts.append(arena, v.string);
                }
            }
            if (texts.items.len != 1 or start == null) return false;
            const shown: []const []const u8 = if (eq(c.name, "Read"))
                try shownPaths(arena, texts.items[0], c.cwd)
            else
                texts.items;
            for (shown) |v| {
                const text = try std.fmt.allocPrint(arena, "{s}({s})", .{ c.name, v });
                if (try showsText(arena, block, text, false)) return true;
            }
            return false;
        },
    }
}

/// Whether a call without a result may have a permission dialog (a subagent's call is in its own transcript).
fn asks(c: OpenCall) bool {
    for (NOT_ASKING) |n| {
        if (eq(c.name, n)) return false;
    }
    return true;
}

/// The call without a result that Claude Code's permission dialog shows (see dialogShows); null when none does, or
/// when calls that differ do (the same call made twice counts as one).
pub fn shownCall(arena: Allocator, calls: ?[]const OpenCall, d: DialogText) Allocator.Error!?OpenCall {
    var first: ?OpenCall = null;
    var first_input: []const u8 = "";
    for (calls orelse &.{}) |c| {
        if (!asks(c) or !try dialogShows(arena, c, d)) continue;
        const input = try js.stringify(arena, c.input);
        if (first) |f| {
            if (!eq(f.name, c.name) or !eq(first_input, input)) return null;
        } else {
            first = c;
            first_input = input;
        }
    }
    return first;
}

/// The call that Claude Code's permission dialog is about when gasho-daemon holds no hook for it (it restarted while
/// the dialog was open, or the hook timed out): the one the dialog on the screen shows, else the earliest of the calls
/// without a result (Claude Code asks about them in order). That is also the card while the screen shows a dialog that
/// none fits (a subagent's, for one): answering it then presses nothing and tells the person to answer in the terminal.
pub fn dialogCall(arena: Allocator, calls: ?[]const OpenCall, d: ?DialogText) Allocator.Error!?OpenCall {
    if (d) |text| {
        if (try shownCall(arena, calls, text)) |c| return c;
    }
    for (calls orelse &.{}) |c| {
        if (asks(c)) return c;
    }
    return null;
}

/// That call as a request that Gasho can answer by pressing the keys of Claude Code's dialog. Without the hook, "allow
/// from now on" is not offered: Claude Code's suggestion of a rule came with the hook.
pub fn openPermissionRequest(arena: Allocator, c: OpenCall) Allocator.Error!p.PermissionRequestInfo {
    return .{
        .id = try std.fmt.allocPrint(arena, "{s}{s}", .{ OPEN_DIALOG, c.tool_use_id }),
        .tool_name = c.name,
        .input = try util.clip(arena, try js.stringifyPretty(arena, c.input), MAX_INPUT),
        .summary = try util.inputSummary(arena, c.input, 200),
        .at = c.at orelse 0,
    };
}

/// The message that answers Claude's questions once their dialog has been closed: each question (on one line) and its
/// answer, as questionAnswers makes them. Written to Claude on the person's behalf, in the language of Gasho's screens.
pub fn answersMessage(arena: Allocator, answers: json.Object, asleep: bool) Allocator.Error![]const u8 {
    var lines: std.ArrayList([]const u8) = .empty;
    try lines.append(arena, if (asleep)
        "さきほどの質問への答えです（質問を出したままセッションが休止したため、再開してから送っています）。"
    else
        "さきほどの質問への答えです（Gasho から答えたため、質問の画面は閉じました）。");
    for (answers.keys(), answers.values()) |q, a| {
        const one = try screen.squeeze(arena, q);
        try lines.append(arena, try std.fmt.allocPrint(arena, "- 「{s}」→ {s}", .{
            try util.clip(arena, js.trim(one), 300),
            Value.asString(a) orelse "",
        }));
    }
    return std.mem.join(arena, "\n", lines.items);
}

/// A plan's title: its first line with text, without Markdown's heading marks.
fn planTitle(arena: Allocator, plan: []const u8) Allocator.Error![]const u8 {
    var it = std.mem.splitScalar(u8, plan, '\n');
    while (it.next()) |l| {
        const marks = re("^\\s*#+\\s*").match(l);
        const line = js.trim(if (marks) |m| l[m.end()..] else l);
        if (line.len > 0) return util.clip(arena, line, 200);
    }
    return "";
}

/// random_uuid of managed.rs: a version 4 UUID.
pub fn randomUuid(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    var bytes: [16]u8 = undefined;
    io.random(&bytes);
    const h = std.fmt.bytesToHex(bytes, .lower);
    const variant = "89ab"[h[16] % 4];
    return std.fmt.allocPrint(arena, "{s}-{s}-4{s}-{c}{s}-{s}", .{ h[0..8], h[8..12], h[13..16], variant, h[17..20], h[20..32] });
}

const Held = struct {
    /// Owns this and what it points to.
    arena: std.heap.ArenaAllocator,
    info: p.PermissionRequestInfo,
    session_id: []const u8,
    tool_name: []const u8,
    /// The tool input as Claude Code sent it: AskUserQuestion's and ExitPlanMode's go back with the answer. An object.
    input: Value,
    /// What finds the call when its PostToolUse comes (answered elsewhere); see callKey.
    call_key: []const u8,
    /// The allow rules "allow from now on" applies (see alwaysSuggestions).
    suggestions: []const Value,
    /// Claude Code's status showed the session waiting since the request came.
    saw_waiting: bool = false,
    /// A question comes twice where the person's own hooks reach Gasho as well as the one its sessions bring: one
    /// card, and its answer goes to both.
    replies: std.ArrayList(*hooks.Reply) = .empty,
    /// Its hooks ended before an answer (Claude Code's timeout): Claude Code asks the question in its own dialog in the
    /// terminal now. Kept for Gasho to answer it there (see expiredQuestion).
    expired: bool = false,
    /// An answer from Gasho cannot reach the dialog (no question on the screen, or no terminal of Gasho's).
    terminal_only: bool = false,
};

/// A request whose hook connection closed before an answer (see `dropped`). In the arena given.
pub const Dropped = struct {
    session_id: []const u8,
    tool_name: []const u8,
    summary: []const u8,
    /// A question kept as expired; else the request is gone.
    expired: bool,
};

/// What an answer from Gasho may carry besides the decision (see `answer`).
pub const AnswerDetails = struct {
    answers: ?[]const p.QuestionAnswer = null,
    mode: ?p.PlanMode = null,
    message: ?[]const u8 = null,
};

pub const Added = struct {
    /// Null when the hook was answered at once, with no decision. In the arena given.
    id: ?[]const u8,
    /// Whether the requests changed.
    changed: bool,
};

/// The requests held until they are answered (in Gasho, or elsewhere), oldest first. The methods that change them say
/// so, for the sessions to be sent again.
pub const PermissionRequests = struct {
    gpa: Allocator,
    /// By id (the key is info.id, owned by the Held).
    held: std.array_hash_map.String(*Held) = .empty,

    pub fn init(gpa: Allocator) PermissionRequests {
        return .{ .gpa = gpa };
    }

    /// Lets go of every request (their hooks are answered with no decision), and frees.
    pub fn deinit(r: *PermissionRequests, io: Io) void {
        while (r.held.count() > 0) _ = r.settle(io, r.held.keys()[r.held.count() - 1], null);
        r.held.deinit(r.gpa);
    }

    /// A PermissionRequest hook: `reply` is held until the request is answered here or elsewhere (and then sent once).
    pub fn add(
        r: *PermissionRequests,
        io: Io,
        arena: Allocator,
        payload: Value,
        reply: *hooks.Reply,
        now: i64,
    ) Allocator.Error!Added {
        return r.addOrFail(io, arena, payload, reply, now) catch |e| {
            _ = reply.send(io, null);
            return e;
        };
    }

    fn addOrFail(
        r: *PermissionRequests,
        io: Io,
        arena: Allocator,
        payload: Value,
        reply: *hooks.Reply,
        now: i64,
    ) Allocator.Error!Added {
        const session_id = nonEmptyAt(payload, "session_id");
        const tool_name = nonEmptyAt(payload, "tool_name");
        if (session_id == null or tool_name == null) {
            _ = reply.send(io, null);
            return .{ .id = null, .changed = false };
        }
        const sid = session_id.?;
        const tool = tool_name.?;
        var raw = payload.get("tool_input") orelse json.empty_object;
        if (raw == .null) raw = json.empty_object;
        const key = try callKey(arena, tool, raw);
        // A question comes twice where the person's own hooks reach Gasho as well as the one its sessions bring (see
        // the question hook): one card, and its answer goes to both.
        if (eq(tool, "AskUserQuestion")) {
            for (r.held.values()) |h| {
                if (eq(h.session_id, sid) and eq(h.tool_name, tool) and eq(h.call_key, key)) {
                    try h.replies.append(h.arena.allocator(), reply);
                    return .{ .id = try arena.dupe(u8, h.info.id), .changed = false };
                }
            }
        }
        const h = try r.gpa.create(Held);
        errdefer r.gpa.destroy(h);
        var own: std.heap.ArenaAllocator = .init(r.gpa);
        errdefer own.deinit();
        const a = own.allocator();
        const kept = try clone(a, raw);
        const input = if (kept == .object) kept else json.empty_object;
        const suggestions = try alwaysSuggestions(a, try clone(a, @as([]const Value, Value.asArray(payload.get("permission_suggestions")) orelse &.{})));
        const id = try randomUuid(a, io);
        const questions = if (eq(tool, "AskUserQuestion")) try askedQuestions(a, input) else null;
        const plan = if (eq(tool, "ExitPlanMode")) strAt(input, "plan") else null;
        const summary = if (questions) |q|
            try util.clip(a, if (q.len > 0) q[0].question else "", 200)
        else if (plan) |text|
            try planTitle(a, text)
        else
            try util.inputSummary(a, kept, 200);
        const info: p.PermissionRequestInfo = .{
            .id = id,
            .tool_name = try a.dupe(u8, tool),
            .input = try util.clip(a, try js.stringifyPretty(a, kept), MAX_INPUT),
            .summary = summary,
            .at = now,
            .always = try alwaysLabel(a, suggestions),
            .questions = questions,
            .plan = if (plan) |text| try util.clip(a, text, MAX_PLAN) else null,
        };
        const out_id = try arena.dupe(u8, id);
        var replies: std.ArrayList(*hooks.Reply) = .empty;
        try replies.append(a, reply);
        const stored: Held = .{
            .arena = undefined,
            .info = info,
            .session_id = try a.dupe(u8, sid),
            .tool_name = info.tool_name,
            .input = input,
            .call_key = try a.dupe(u8, key),
            .suggestions = suggestions,
            .replies = replies,
        };
        try r.held.put(r.gpa, id, h);
        h.* = stored;
        h.arena = own;
        return .{ .id = out_id, .changed = true };
    }

    /// The requests waiting in a session, oldest first.
    pub fn of(r: *const PermissionRequests, arena: Allocator, session_id: []const u8) Allocator.Error!?[]const p.PermissionRequestInfo {
        var list: std.ArrayList(p.PermissionRequestInfo) = .empty;
        for (r.held.values()) |h| {
            if (!eq(h.session_id, session_id)) continue;
            var info = try clone(arena, h.info);
            if (h.expired) {
                if (h.terminal_only) info.unanswerable = .expired else info.answer_as_message = true;
            }
            try list.append(arena, info);
        }
        return if (list.items.len == 0) null else list.items;
    }

    /// Whether the request `id` of the session is a question whose hook expired, and Gasho can no longer answer it.
    pub fn terminalOnly(r: *const PermissionRequests, session_id: []const u8, id: []const u8) bool {
        const h = r.held.get(id) orelse return false;
        return eq(h.session_id, session_id) and h.expired and h.terminal_only;
    }

    /// A question of the session whose hook expired (see Held.expired): its tool input, which the answers are read
    /// against. Null for any other request.
    pub fn expiredQuestion(r: *const PermissionRequests, arena: Allocator, session_id: []const u8, id: []const u8) Allocator.Error!?Value {
        const h = r.held.get(id) orelse return null;
        if (!eq(h.session_id, session_id) or !h.expired) return null;
        return try clone(arena, h.input);
    }

    /// An expired question that Gasho cannot answer: Claude Code's dialog is not where Gasho can reach it. Returns
    /// whether that changed.
    pub fn markTerminalOnly(r: *PermissionRequests, id: []const u8) bool {
        const h = r.held.get(id) orelse return false;
        if (!h.expired or h.terminal_only) return false;
        h.terminal_only = true;
        return true;
    }

    /// Lets go of a request answered here by other means (an expired question answered on its dialog). Returns whether
    /// the requests changed.
    pub fn forget(r: *PermissionRequests, io: Io, id: []const u8) bool {
        return r.settle(io, id, null);
    }

    /// Answers a request from Gasho. `answers`: a question's, which "allow" needs; `mode`: the permission mode a plan
    /// approved goes on in; `message`: with "deny", what Claude is told, so that it goes on instead of stopping (a plan:
    /// it plans again). `why` is an error message when the request is no longer waiting or the answer does not fit it;
    /// the request then stays as it was.
    pub fn answer(
        r: *PermissionRequests,
        io: Io,
        arena: Allocator,
        session_id: []const u8,
        id: []const u8,
        decision: p.PermissionDecision,
        details: AnswerDetails,
        why: *Why,
    ) error{ Failed, OutOfMemory }!void {
        const h: *Held = found: {
            if (r.held.get(id)) |h| {
                if (eq(h.session_id, session_id) and !h.expired) break :found h;
            }
            return why.fail(arena, "この確認には、すでに答えられています。", .{});
        };
        if (decision == .always and h.suggestions.len == 0) {
            return why.fail(arena, "この確認では、今後も許可することはできません。", .{});
        }
        var message: ?[]const u8 = null;
        if (details.message) |m| {
            const t = js.trim(m);
            if (t.len > 0) message = t;
        }
        const body: Value = if (decision == .deny)
            if (message) |m| try json.from(arena, .{
                .behavior = "deny",
                .message = try std.fmt.allocPrint(arena, "{s}\n{s}", .{ DENY_WITH_MESSAGE, m }),
                .interrupt = false,
            }) else try json.from(arena, .{ .behavior = "deny", .message = DENY_MESSAGE, .interrupt = true })
        else if (eq(h.tool_name, "AskUserQuestion")) question: {
            if (h.info.questions == null) return why.fail(arena, QUESTION_NOT_HERE, .{});
            const answers = try questionAnswers(arena, h.input, details.answers, why);
            var input = try clone(arena, h.input);
            try json.put(arena, &input, "answers", .{ .object = answers });
            break :question try json.from(arena, .{ .behavior = "allow", .updatedInput = input });
        } else if (eq(h.tool_name, "ExitPlanMode")) plan: {
            var out = try json.from(arena, .{ .behavior = "allow", .updatedInput = h.input });
            if (details.mode) |mode| {
                if (mode == .auto or mode == .default) {
                    const set = .{ .type = "setMode", .mode = @tagName(mode), .destination = "session" };
                    try json.put(arena, &out, "updatedPermissions", try json.from(arena, .{set}));
                }
            }
            break :plan out;
        } else if (decision == .always)
            try json.from(arena, .{ .behavior = "allow", .updatedPermissions = h.suggestions })
        else
            try json.from(arena, .{ .behavior = "allow" });
        const output = try json.from(arena, .{
            .hookSpecificOutput = .{ .hookEventName = "PermissionRequest", .decision = body },
        });
        _ = r.settle(io, id, output);
    }

    /// Another hook of a session: a request answered elsewhere. The tool's PostToolUse (or its failure) settles the
    /// request for that call; a new prompt, the end of the turn or of the session settle all of the session's requests.
    /// Returns whether the requests changed.
    pub fn observe(r: *PermissionRequests, io: Io, arena: Allocator, payload: Value) Allocator.Error!bool {
        const session_id = nonEmptyAt(payload, "session_id") orelse return false;
        const event = strAt(payload, "hook_event_name") orelse return false;
        if (eq(event, "PostToolUse") or eq(event, "PostToolUseFailure")) {
            const tool_name = strAt(payload, "tool_name") orelse return false;
            const key = try callKey(arena, tool_name, payload.get("tool_input"));
            for (r.held.values()) |h| {
                if (eq(h.session_id, session_id) and eq(h.tool_name, tool_name) and eq(h.call_key, key)) {
                    return r.settle(io, h.info.id, null);
                }
            }
            return false;
        }
        for ([_][]const u8{ "UserPromptSubmit", "Stop", "StopFailure", "SessionEnd" }) |e| {
            if (eq(event, e)) return r.settleSession(io, session_id);
        }
        return false;
    }

    /// The session's status from Claude Code. A dialog keeps it "waiting"; once it has been seen waiting and is no
    /// longer, the dialog was answered (an interruption, for one, sends no hook). Before it has been seen waiting, the
    /// status may not have caught up with the request yet, so it settles nothing. Returns whether the requests changed.
    pub fn status(r: *PermissionRequests, io: Io, session_id: []const u8, now: p.SessionStatus) bool {
        var changed = false;
        var i: usize = 0;
        while (i < r.held.count()) {
            const h = r.held.values()[i];
            if (eq(h.session_id, session_id)) {
                if (now == .waiting) {
                    h.saw_waiting = true;
                } else if (h.saw_waiting) {
                    changed = r.settle(io, h.info.id, null) or changed;
                    continue;
                }
            }
            i += 1;
        }
        return changed;
    }

    /// Lets go of every request of a session (it ended). Returns whether the requests changed.
    pub fn settleSession(r: *PermissionRequests, io: Io, session_id: []const u8) bool {
        var changed = false;
        var i: usize = 0;
        while (i < r.held.count()) {
            const h = r.held.values()[i];
            if (eq(h.session_id, session_id)) {
                changed = r.settle(io, h.info.id, null) or changed;
            } else i += 1;
        }
        return changed;
    }

    /// A hook's connection closed before an answer: Claude Code gave up on it (its timeout, or the session ended). While
    /// another hook of the same request still waits (see Held.replies), nothing changes. A question is kept, as expired:
    /// Claude Code goes on asking it in its own dialog, where Gasho can still answer it (see expiredQuestion), until a
    /// hook or the session's status says it was answered or the session ended. Any other request is let go of. Returns
    /// what became of it; null when nothing changed.
    pub fn dropped(r: *PermissionRequests, io: Io, arena: Allocator, id: []const u8) Allocator.Error!?Dropped {
        const h = r.held.get(id) orelse return null;
        if (h.expired) return null;
        var i: usize = 0;
        while (i < h.replies.items.len) {
            if (h.replies.items[i].isClosed()) {
                // Sending gives the Reply up; nobody reads it.
                _ = h.replies.orderedRemove(i).send(io, null);
            } else i += 1;
        }
        if (h.replies.items.len > 0) return null;
        const expired = eq(h.tool_name, "AskUserQuestion") and h.info.questions != null;
        const out: Dropped = .{
            .session_id = try arena.dupe(u8, h.session_id),
            .tool_name = try arena.dupe(u8, h.tool_name),
            .summary = try arena.dupe(u8, h.info.summary orelse ""),
            .expired = expired,
        };
        if (expired) {
            h.expired = true;
        } else {
            _ = r.settle(io, id, null);
        }
        return out;
    }

    /// Sends `body` to the request's hooks and lets go of it. `id` may be the request's own.
    fn settle(r: *PermissionRequests, io: Io, id: []const u8, body: ?Value) bool {
        const kv = r.held.fetchOrderedRemove(id) orelse return false;
        const h = kv.value;
        for (h.replies.items) |reply| _ = reply.send(io, body);
        var own = h.arena;
        own.deinit();
        r.gpa.destroy(h);
        return true;
    }
};

test {
    _ = @import("permissions_test.zig");
}
