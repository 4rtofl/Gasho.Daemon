// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The texts of a transcript's records (transcript.rs): names of models, slash commands and what they printed, pasted
//! text, Claude Code's notices and compaction summaries. Nothing here keeps state.

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");
const js = @import("../base/js.zig");

pub const EFFORTS = [_][]const u8{ "low", "medium", "high", "xhigh", "max" };

pub fn effortOf(s: []const u8) ?p.EffortLevel {
    for (EFFORTS) |e| {
        if (std.mem.eql(u8, e, s)) return std.meta.stringToEnum(p.EffortLevel, e);
    }
    return null;
}

/// "claude-opus-5-5" → "Opus 5.5". Other names are returned as they are.
pub fn modelLabel(arena: Allocator, id: []const u8) Allocator.Error![]const u8 {
    if (!std.mem.startsWith(u8, id, "claude-")) return id;
    var rest = id["claude-".len..];
    var n: usize = 0;
    while (n < rest.len and std.ascii.isLower(rest[n])) n += 1;
    const family = rest[0..n];
    rest = rest[n..];
    if (!std.mem.startsWith(u8, rest, "-")) return id;
    rest = rest[1..];
    n = 0;
    while (n < rest.len and std.ascii.isDigit(rest[n])) n += 1;
    if (family.len == 0 or n == 0) return id;
    const major = rest[0..n];
    rest = rest[n..];
    var minor: []const u8 = "";
    if (std.mem.startsWith(u8, rest, "-")) {
        var m: usize = 0;
        while (1 + m < rest.len and std.ascii.isDigit(rest[1 + m])) m += 1;
        minor = rest[1..][0..m];
    }
    return std.fmt.allocPrint(arena, "{c}{s} {s}{s}{s}", .{
        std.ascii.toUpper(family[0]), family[1..], major, if (minor.len != 0) "." else "", minor,
    });
}

/// `baseModel` of hibernate.ts: "Opus 4.6 (1M context)" → "Opus 4.6" (`/\s*\(.*\)\s*$/` removed). A slice of `name`.
pub fn baseModel(name: []const u8) []const u8 {
    var i: usize = 0;
    while (std.mem.findScalarPos(u8, name, i, '(')) |at| : (i = at + 1) {
        // `.*\)` cannot cross a line; after the ")" only blanks to the end.
        const after = name[at + 1 ..];
        const line = after[0 .. std.mem.findScalar(u8, after, '\n') orelse after.len];
        for (line, 0..) |c, j| {
            if (c == ')' and js.trimStart(after[j + 1 ..]).len == 0) return js.trimEnd(name[0..at]);
        }
    }
    return name;
}

/// `^\s*(?:<command-message>[\s\S]*?</command-message>\s*)?<command-name>([\s\S]*?)</command-name>`: the command's
/// name, as written.
pub fn commandName(content: []const u8) ?[]const u8 {
    const s = js.trimStart(content);
    const message_end = "</command-message>";
    if (std.mem.startsWith(u8, s, "<command-message>")) {
        const rest = s["<command-message>".len..];
        var from: usize = 0;
        while (std.mem.findPos(u8, rest, from, message_end)) |at| : (from = at + 1) {
            if (nameAt(js.trimStart(rest[at + message_end.len ..]))) |n| return n;
        }
    }
    return nameAt(s);
}

fn nameAt(s: []const u8) ?[]const u8 {
    if (!std.mem.startsWith(u8, s, "<command-name>")) return null;
    const rest = s["<command-name>".len..];
    const end = std.mem.find(u8, rest, "</command-name>") orelse return null;
    return rest[0..end];
}

/// `<command-args>([\s\S]*?)</command-args>`.
pub fn commandArgs(content: []const u8) ?[]const u8 {
    return inner(content, "<command-args>", "</command-args>");
}

/// What is between `<tag>` and the first `</tag>` after it.
pub fn inner(s: []const u8, open: []const u8, close: []const u8) ?[]const u8 {
    const start = (std.mem.find(u8, s, open) orelse return null) + open.len;
    const end = std.mem.findPos(u8, s, start, close) orelse return null;
    return s[start..end];
}

/// `^\s*<local-command-(stdout|stderr)>([\s\S]*?)</local-command-\1>\s*$`: what a slash command printed.
pub fn commandOutput(content: []const u8) ?[]const u8 {
    const s = js.trim(content);
    inline for (.{ "stdout", "stderr" }) |tag| {
        const open = "<local-command-" ++ tag ++ ">";
        const close = "</local-command-" ++ tag ++ ">";
        if (std.mem.startsWith(u8, s, open)) {
            const rest = s[open.len..];
            // The lazy group stops at the first closing tag followed by blanks only: the last one here.
            if (std.mem.endsWith(u8, rest, close)) return rest[0 .. rest.len - close.len];
        }
    }
    return null;
}

/// ``Set model to `?([^`\n]+?)`?(?: and saved| for this session|$)``.
pub fn modelSet(text: []const u8) ?[]const u8 {
    const head = "Set model to ";
    var from: usize = 0;
    while (std.mem.findPos(u8, text, from, head)) |at| {
        const start = at + head.len;
        const rest = if (std.mem.startsWith(u8, text[start..], "`")) text[start + 1 ..] else text[start..];
        var end: usize = 0;
        while (end < rest.len) {
            end += 1;
            while (end < rest.len and rest[end] & 0xc0 == 0x80) end += 1;
            const taken = rest[0..end];
            if (std.mem.findAny(u8, taken, "`\n") != null) break;
            const after = rest[end..];
            if (std.mem.startsWith(u8, after, "`") and endsModel(after[1..])) return taken;
            if (endsModel(after)) return taken;
        }
        from = start;
    }
    return null;
}

fn endsModel(a: []const u8) bool {
    return a.len == 0 or std.mem.startsWith(u8, a, " and saved") or std.mem.startsWith(u8, a, " for this session");
}

/// ``(?:Set effort level to|Effort stays|with) `?(low|medium|high|xhigh|max)`?``, without regard to case.
pub fn effortSet(text: []const u8) ?p.EffortLevel {
    for (0..text.len) |i| {
        const rest = text[i..];
        const prefix_len = for ([_][]const u8{ "set effort level to", "effort stays", "with" }) |prefix| {
            if (std.ascii.startsWithIgnoreCase(rest, prefix)) break prefix.len;
        } else continue;
        var after = rest[prefix_len..];
        if (!std.mem.startsWith(u8, after, " ")) continue;
        after = after[1..];
        if (std.mem.startsWith(u8, after, "`")) after = after[1..];
        for (EFFORTS) |word| {
            if (std.ascii.startsWithIgnoreCase(after, word)) return effortOf(word);
        }
    }
    return null;
}

/// `^Ultracode (on|off)\b`, without regard to case.
pub fn ultracodeSet(text: []const u8) ?bool {
    if (!std.ascii.startsWithIgnoreCase(text, "ultracode ")) return null;
    const rest = text["ultracode ".len..];
    inline for (.{ .{ "on", true }, .{ "off", false } }) |w| {
        if (std.ascii.startsWithIgnoreCase(rest, w[0]) and !startsWithWord(rest[w[0].len..])) return w[1];
    }
    return null;
}

/// Whether the first character is one of `\w`.
fn startsWithWord(s: []const u8) bool {
    return s.len != 0 and js.isWord(s[0]);
}

/// What /fast printed: whether fast mode is on now, or else why it was not switched.
pub const FastPrinted = union(enum) { on: bool, refused: []const u8 };

/// "Fast mode ON", "Fast mode OFF" (also when its panel is closed without a change) and "Kept Fast mode ON|OFF" say the
/// state; other output ("Fast mode unavailable: Fast mode requires usage credits · …") is Claude Code's reason. Only
/// the output of /fast is read so: /model's "Fast mode OFF (/fast turns it on)" says nothing of a switch.
pub fn fastPrinted(text: []const u8) FastPrinted {
    const head = if (std.mem.startsWith(u8, text, "Kept ")) text["Kept ".len..] else text;
    inline for (.{ .{ "Fast mode ON", true }, .{ "Fast mode OFF", false } }) |w| {
        if (std.mem.startsWith(u8, head, w[0]) and !startsWithWord(head[w[0].len..])) return .{ .on = w[1] };
    }
    return .{ .refused = text };
}

/// The end of the tag `<name` with what may follow it (`(?:\s[^>]*)?>`) at the start of `s`: where it ends.
fn tagEnd(s: []const u8, name: []const u8) ?usize {
    if (!std.mem.startsWith(u8, s, name)) return null;
    const rest = s[name.len..];
    if (std.mem.startsWith(u8, rest, ">")) return name.len + 1;
    if (rest.len == 0) return null;
    // The first character must be a blank.
    const n: usize = std.unicode.utf8ByteSequenceLength(rest[0]) catch return null;
    if (n > rest.len or js.trimStart(rest[0..n]).len != 0) return null;
    const gt = std.mem.findScalar(u8, rest[n..], '>') orelse return null;
    return name.len + n + gt + 1;
}

/// Removes Claude Code's wrapper around pasted text, keeping the text.
pub fn unwrapPasted(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    scan: while (std.mem.findPos(u8, text, i, "<pasted_content")) |open| {
        const len = tagEnd(text[open..], "<pasted_content") orelse {
            try out.appendSlice(arena, text[i .. open + 1]);
            i = open + 1;
            continue;
        };
        var start = open + len;
        if (std.mem.startsWith(u8, text[start..], "\n")) start += 1;
        var from = start;
        while (std.mem.findPos(u8, text, from, "</pasted_content")) |close| : (from = close + 1) {
            if (tagEnd(text[close..], "</pasted_content")) |clen| {
                const end = if (close > start and text[close - 1] == '\n') close - 1 else close;
                try out.appendSlice(arena, text[i..open]);
                try out.appendSlice(arena, text[start..end]);
                i = close + clen;
                continue :scan;
            }
        }
        try out.appendSlice(arena, text[i .. open + 1]);
        i = open + 1;
    }
    try out.appendSlice(arena, text[i..]);
    return std.mem.trim(u8, out.items, "\n");
}

/// The line before the summary of a compaction, and the start of the lines for the model after it.
const SUMMARY_HEAD = "\nSummary:\n";
const SUMMARY_TAIL = "\n\nIf you need specific details from before compaction";

/// The summary Claude Code wrote at a compaction, without the lines around it that are meant for the model. Text of
/// another shape is kept whole. The summary may quote these lines, so the last of the lines after it counts, and the
/// line before it only near the start. A <summary> tag the model left around it is dropped too. A slice of `raw`.
pub fn compactSummaryText(raw: []const u8) []const u8 {
    var body = raw;
    if (std.mem.find(u8, raw, SUMMARY_HEAD)) |head| {
        if (js.utf16Index(raw, head) < 2000) body = raw[head + SUMMARY_HEAD.len ..];
    }
    if (std.mem.findLast(u8, body, SUMMARY_TAIL)) |tail| body = body[0..tail];
    var t = js.trim(body);
    if (std.mem.startsWith(u8, t, "<summary>")) t = js.trimStart(t["<summary>".len..]);
    if (std.mem.endsWith(u8, t, "</summary>")) return js.trimEnd(t[0 .. t.len - "</summary>".len]);
    return t;
}

/// `<task-notification>[\s\S]*?</task-notification>`: each notice, in order.
pub const Notices = struct {
    text: []const u8,
    at: usize = 0,

    pub const Span = struct { start: usize, end: usize };

    pub fn next(n: *Notices) ?Span {
        const start = std.mem.findPos(u8, n.text, n.at, "<task-notification>") orelse return null;
        const close = std.mem.findPos(u8, n.text, start, "</task-notification>") orelse return null;
        n.at = close + "</task-notification>".len;
        return .{ .start = start, .end = n.at };
    }
};

pub const Split = struct { notes: []const []const u8, rest: []const u8 };

/// Claude Code's notices about background work, recorded as user messages: what each says (its summary) as a note, and
/// the rest of the text, which the person wrote. A text without notices comes back as it is.
pub fn splitNotices(arena: Allocator, text: []const u8) Allocator.Error!Split {
    if (std.mem.find(u8, text, "<task-notification>") == null) return .{ .notes = &.{}, .rest = text };
    var notes: std.ArrayList([]const u8) = .empty;
    var rest: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    var notices: Notices = .{ .text = text };
    while (notices.next()) |n| {
        const notice = text[n.start..n.end];
        const summary = if (inner(notice, "<summary>", "</summary>")) |s| js.trim(s) else "";
        try notes.append(arena, if (summary.len == 0) "Background task notification" else summary);
        try rest.appendSlice(arena, text[i..n.start]);
        i = n.end;
    }
    try rest.appendSlice(arena, text[i..]);
    return .{ .notes = notes.items, .rest = js.trim(rest.items) };
}

/// Transcripts record `cse_…`; the registry and the claude.ai URL use `session_…` with the same suffix.
pub fn toUrlSessionId(arena: Allocator, id: []const u8) Allocator.Error![]const u8 {
    if (!std.mem.startsWith(u8, id, "cse_")) return id;
    return std.fmt.allocPrint(arena, "session_{s}", .{id["cse_".len..]});
}
