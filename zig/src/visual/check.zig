// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What g2_check says of a G2RUSL text (g2/check.rs): G2RUSL's check, then the check of the figures in it
//! (visuals.zig), whose contents G2RUSL leaves unchecked. A figure is checked with the values G2RUSL tries the text
//! with, so that one that shows only when something is chosen, pressed or turned on is checked too, and what is wrong
//! in it is told at its line and column in the text, as the rest is.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const g = @import("g2rusl/root.zig");
const guide_of = @import("guide.zig");
const visuals = @import("visuals.zig");

const E = Allocator.Error;

/// The words of a card are cut to this many characters where they are told (ReplyCard.words, and g2_check's answer).
pub const MAX_WORDS = 4000;
/// What is told of the figures of a text at most: one wrong shape can be wrong in every item.
const MAX_FIGURE_ISSUES = 20;
/// The texts whose words are remembered: the latest ones.
const MAX_REMEMBERED = 512;
/// The codes of what is wrong in a figure, beside G2RUSL's ("S…", "T…", "D…").
const FIGURE_ERROR = "F01";
const FIGURE_WARNING = "F02";

/// A text that can be placed.
pub const Passed = struct {
    /// What a reply places it by (`[g2:…]`).
    ticket: []const u8,
    /// What the card shows first, in words.
    words: []const u8,
    /// The warnings.
    found: []const g.Diagnostic,
};

pub const Result = union(enum) {
    passed: Passed,
    /// What is wrong, the errors first.
    wrong: []const g.Diagnostic,
};

/// Checks a text. What it gives is in `arena`.
pub fn check(arena: Allocator, source: []const u8) E!Result {
    const checked = try g.check(arena, source);
    const program = checked.program orelse return .{ .wrong = checked.diagnostics };
    var state = try program.start(arena);
    const now: g.Now = .{};
    const first = switch (try program.run(arena, &state, &now)) {
        .ok => |t| t,
        .stopped => |s| {
            const one = try arena.alloc(g.Diagnostic, 1);
            one[0] = s.diagnostic;
            return .{ .wrong = one };
        },
    };
    // A figure alone has no card to say its title.
    const alone = if (first.root()) |n| n.part == .figure else false;
    var found: std.ArrayList(g.Diagnostic) = .empty;
    try found.appendSlice(arena, checked.diagnostics);
    try found.appendSlice(arena, try figures(arena, program, alone));
    std.sort.block(g.Diagnostic, found.items, {}, struct {
        fn less(_: void, x: g.Diagnostic, y: g.Diagnostic) bool {
            return x.level == .@"error" and y.level == .warning;
        }
    }.less);
    for (found.items) |d| if (d.level == .@"error") return .{ .wrong = found.items };
    const t = g.ticket(source);
    return .{ .passed = .{
        .ticket = try arena.dupe(u8, &t),
        .words = try util.clip(arena, try g.describe(arena, first), MAX_WORDS),
        .found = found.items,
    } };
}

// ---- what the texts checked say ---------------------------------------------------------------------------------------

/// What the texts checked since gasho-daemon started say, by what they are: null for one that does not pass.
const Remembered = struct {
    lock: std.atomic.Mutex = .unlocked,
    map: std.array_hash_map.Auto([32]u8, ?[]const u8) = .empty,

    fn acquire(r: *Remembered) void {
        while (!r.lock.tryLock()) std.atomic.spinLoopHint();
    }
};

var all: Remembered = .{};
const keep = std.heap.smp_allocator;

fn keyOf(source: []const u8) [32]u8 {
    var out: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(source, &out, .{});
    return out;
}

/// What `words` has found of a text, if it has been asked (for the tests).
pub fn remembered(source: []const u8) ??[]const u8 {
    all.acquire();
    defer all.lock.unlock();
    return all.map.get(keyOf(source));
}

/// What the card of a text shows first, in words; null for one that does not pass. What a text gets depends on nothing
/// but itself, so it is checked once for all the sessions that place it. A check takes a while: not to be asked with the
/// lock of what others wait for. What it gives is in `arena`.
pub fn words(arena: Allocator, source: []const u8) E!?[]const u8 {
    const key = keyOf(source);
    {
        all.acquire();
        defer all.lock.unlock();
        if (all.map.get(key)) |known| return if (known) |w| try arena.dupe(u8, w) else null;
    }
    var scratch: std.heap.ArenaAllocator = .init(keep);
    defer scratch.deinit();
    const found: ?[]const u8 = switch (try check(scratch.allocator(), source)) {
        .passed => |p| p.words,
        .wrong => null,
    };
    all.acquire();
    defer all.lock.unlock();
    if (all.map.count() >= MAX_REMEMBERED) {
        if (all.map.values()[0]) |w| keep.free(w);
        all.map.orderedRemoveAt(0);
    }
    const entry = try all.map.getOrPut(keep, key);
    if (!entry.found_existing) {
        entry.value_ptr.* = null;
        if (found) |w| entry.value_ptr.* = try keep.dupe(u8, w);
    }
    return if (entry.value_ptr.*) |w| try arena.dupe(u8, w) else null;
}

// ---- the figures ------------------------------------------------------------------------------------------------------

/// What is wrong in a figure, before its place in the text is looked for: the errors sort first, then as they came.
const Wrong = struct {
    level: g.Level,
    /// Where the figure's tag starts, and its name.
    tag: usize,
    name: []const u8,
    issue: visuals.check.Issue,
};

/// What is wrong in the figures of a text, each thing once for a place: a figure is there with many values. One with
/// something live is looked at as if it had been read: until then what it gives is empty, which a figure of it would
/// only be told to be wrong for.
fn figures(arena: Allocator, program: g.Program, alone: bool) E![]const g.Diagnostic {
    const source = program.source();
    var seen: std.StringHashMapUnmanaged(void) = .empty;
    var list: std.ArrayList(Wrong) = .empty;
    const now = try asRead(arena, try program.lives(arena));
    for (try program.figures(arena, &now)) |figure| {
        const tag = figure.at;
        const name = nameAt(source, tag);
        const result = try visuals.checkVisual(arena, try json.stringifyAlloc(arena, figure.json), true);
        for (result.errors) |issue| try add(arena, &seen, &list, .@"error", tag, name, issue);
        // G2RUSL tells of a missing source, and looks at the card's too; the card has the title.
        for (result.warnings) |issue| {
            if (std.mem.eql(u8, issue.path, "source")) continue;
            if (!alone and std.mem.eql(u8, issue.path, "title")) continue;
            try add(arena, &seen, &list, .warning, tag, name, issue);
        }
    }
    // Before it is cut: a warning is not to be told in the place of an error, which keeps the ticket back.
    std.sort.block(Wrong, list.items, {}, struct {
        fn less(_: void, x: Wrong, y: Wrong) bool {
            return x.level == .@"error" and y.level == .warning;
        }
    }.less);
    const n = @min(list.items.len, MAX_FIGURE_ISSUES);
    const out = try arena.alloc(g.Diagnostic, n);
    for (list.items[0..n], out) |w, *o| o.* = try told(arena, source, w);
    return out;
}

fn add(
    arena: Allocator,
    seen: *std.StringHashMapUnmanaged(void),
    list: *std.ArrayList(Wrong),
    level: g.Level,
    tag: usize,
    name: []const u8,
    issue: visuals.check.Issue,
) E!void {
    const key = try std.fmt.allocPrint(arena, "{d}\x00{s}\x00{s}", .{ tag, issue.path, issue.message });
    const got = try seen.getOrPut(arena, key);
    if (!got.found_existing) try list.append(arena, .{ .level = level, .tag = tag, .name = name, .issue = issue });
}

/// What is wrong in a figure, at the attribute it is in, else at the figure's tag.
fn told(arena: Allocator, source: []const u8, wrong: Wrong) E!g.Diagnostic {
    const path = wrong.issue.path;
    const field = path[0 .. std.mem.findAny(u8, path, ".[") orelse path.len];
    var at = wrong.tag;
    var length = wrong.name.len + 1;
    if (attributeOf(source, wrong.tag + 1 + wrong.name.len, field)) |found| {
        at = found;
        length = field.len;
    }
    const place = if (path.len == 0) wrong.name else try std.fmt.allocPrint(arena, "{s} の {s}", .{ wrong.name, path });
    const hint = if (try guide_of.figureOf(arena, wrong.name)) |e|
        try std.fmt.allocPrint(arena, "{s} の形は {s}", .{ wrong.name, try util.clip(arena, e.shape, 300) })
    else
        "";
    const code: []const u8 = if (wrong.level == .@"error") FIGURE_ERROR else FIGURE_WARNING;
    const message = try std.fmt.allocPrint(arena, "{s}：{s}", .{ place, wrong.issue.message });
    return located(arena, source, at, length, wrong.level, code, message, hint);
}

/// The name of the tag whose `<` is at `tag`.
fn nameAt(source: []const u8, tag: usize) []const u8 {
    const rest = if (tag + 1 <= source.len) source[tag + 1 ..] else "";
    var end: usize = 0;
    while (end < rest.len and std.ascii.isAlphanumeric(rest[end])) end += 1;
    return rest[0..end];
}

/// What the app may come to know of these: enough for a figure of it to have its values.
fn asRead(arena: Allocator, lives: []const g.Live) E!g.Now {
    var now: g.Now = .{};
    for (lives) |live| switch (live) {
        .github => |which| try now.github.put(arena, which, .{
            .state = "open",
            .title = "題",
            .draft = false,
            .url = "https://github.com/o/r/pull/1",
            .comments = 1,
            .additions = 1,
            .deletions = 1,
            .changed_files = 1,
            .checks = "pending",
            .checks_done = 1,
            .checks_total = 2,
        }),
        .session => now.session = .{
            .state = "busy",
            .title = "題",
            .model = "モデル",
            .step = "工程",
            .steps_done = 1,
            .steps_total = 2,
        },
    };
    return now;
}

/// Where the attribute `name` of a tag is, whose attributes start at `from`. The text has passed G2RUSL's check: its
/// strings, comments and braces are closed.
fn attributeOf(source: []const u8, from: usize, name: []const u8) ?usize {
    var i = from;
    while (i < source.len) {
        if (afterComment(source, i)) |after| {
            i = after;
            continue;
        }
        switch (source[i]) {
            '>', '/' => return null,
            '"', '\'' => i = afterText(source, i),
            '{' => i = afterBraces(source, i),
            'a'...'z', 'A'...'Z', '_' => {
                const start = i;
                while (i < source.len and (std.ascii.isAlphanumeric(source[i]) or source[i] == '_')) i += 1;
                if (std.mem.eql(u8, source[start..i], name)) return start;
            },
            else => i += 1,
        }
    }
    return null;
}

/// The place after a string that starts at `at` with its quote.
fn afterText(bytes: []const u8, at: usize) usize {
    const quote = bytes[at];
    var i = at + 1;
    while (i < bytes.len) {
        const c = bytes[i];
        if (c == '\\') {
            i += 2;
        } else if (c == '$' and quote == '`' and i + 1 < bytes.len and bytes[i + 1] == '{') {
            i = afterBraces(bytes, i + 1);
        } else if (c == quote) {
            return i + 1;
        } else {
            i += 1;
        }
    }
    return bytes.len;
}

/// The place after the comment that starts at `at`; null when none does.
fn afterComment(bytes: []const u8, at: usize) ?usize {
    const rest = bytes[at..];
    var length: ?usize = null;
    if (std.mem.startsWith(u8, rest, "//")) {
        length = std.mem.findScalar(u8, rest, '\n');
    } else if (std.mem.startsWith(u8, rest, "/*")) {
        if (std.mem.find(u8, rest[2..], "*/")) |i| length = 2 + i + 2;
    } else return null;
    return if (length) |n| at + n else bytes.len;
}

/// The place after the `}` of the `{` at `at`.
fn afterBraces(bytes: []const u8, at: usize) usize {
    var deep: usize = 0;
    var i = at;
    while (i < bytes.len) {
        if (afterComment(bytes, i)) |after| {
            i = after;
            continue;
        }
        switch (bytes[i]) {
            '"', '\'', '`' => {
                i = afterText(bytes, i);
                continue;
            },
            '{' => deep += 1,
            '}' => {
                deep -= 1;
                if (deep == 0) return i + 1;
            },
            else => {},
        }
        i += 1;
    }
    return bytes.len;
}

fn charCount(s: []const u8) usize {
    var n: usize = 0;
    for (s) |c| {
        if (c & 0xc0 != 0x80) n += 1;
    }
    return n;
}

/// The bytes of the first `n` characters of `s`.
fn charsLen(s: []const u8, n: usize) usize {
    var i: usize = 0;
    var seen: usize = 0;
    while (i < s.len and seen < n) : (seen += 1) {
        i += 1;
        while (i < s.len and s[i] & 0xc0 == 0x80) i += 1;
    }
    return i;
}

/// A diagnostic at a place of the text, as G2RUSL makes one: its line and column, and a part of that line.
fn located(
    arena: Allocator,
    source: []const u8,
    at: usize,
    length: usize,
    level: g.Level,
    code: []const u8,
    message: []const u8,
    hint: []const u8,
) E!g.Diagnostic {
    const WIDTH = 160;
    const BEFORE = 60;
    const start = if (std.mem.findScalarLast(u8, source[0..at], '\n')) |i| i + 1 else 0;
    const rest = source[start..];
    var line = rest[0 .. std.mem.findScalar(u8, rest, '\n') orelse rest.len];
    if (line.len > 0 and line[line.len - 1] == '\r' and line.len < rest.len) line = line[0 .. line.len - 1];
    const column = charCount(source[start..at]);
    const from: usize = if (charCount(line) <= WIDTH) 0 else column -| BEFORE;
    const skipped = line[charsLen(line, from)..];
    return .{
        .level = level,
        .code = code,
        .line = @intCast(1 + std.mem.countScalar(u8, source[0..start], '\n')),
        .column = @intCast(1 + column),
        .length = @intCast(@max(length, 1)),
        .message = message,
        .excerpt = try arena.dupe(u8, skipped[0..charsLen(skipped, WIDTH)]),
        .excerpt_from = @intCast(from),
        .hint = hint,
    };
}

// ---- g2_check's answer -----------------------------------------------------------------------------------------------

fn reports(arena: Allocator, found: []const g.Diagnostic) E![]const u8 {
    const all_of = try arena.alloc([]const u8, found.len);
    for (found, all_of) |d, *o| o.* = try d.report(arena);
    return std.mem.join(arena, "\n", all_of);
}

fn diagnosticsJson(arena: Allocator, found: []const g.Diagnostic) E!json.Value {
    var list: json.Array = .empty;
    for (found) |d| try list.append(arena, try d.toJson(arena));
    return .{ .array = list };
}

pub const Answer = struct { text: []const u8, told: json.Value };

/// What g2_check answers: the text, and the same for a program (structuredContent). In `arena`.
pub fn answer(arena: Allocator, source: []const u8) E!Answer {
    var out = json.empty_object;
    switch (try check(arena, source)) {
        .passed => |passed| {
            const warned = if (passed.found.len == 0)
                "置けます。"
            else
                try std.fmt.allocPrint(arena, "置けますが、警告が {d} 件あります。直せるものは直して、もう一度通します。\n\n{s}", .{ passed.found.len, try reports(arena, passed.found) });
            const text = try std.fmt.allocPrint(
                arena,
                "{s}\n\n返答には、次の 1 行だけを、そのまま置きます（文は書きません）。\n\n[g2:{s}]\n\nカードを出せない画面には、次の文が出ます。\n\n{s}",
                .{ warned, passed.ticket, passed.words },
            );
            try json.put(arena, &out, "ok", .{ .bool = true });
            try json.put(arena, &out, "ticket", .{ .string = passed.ticket });
            try json.put(arena, &out, "words", .{ .string = passed.words });
            try json.put(arena, &out, "diagnostics", try diagnosticsJson(arena, passed.found));
            return .{ .text = text, .told = out };
        },
        .wrong => |found| {
            var errors: usize = 0;
            for (found) |d| {
                if (d.level == .@"error") errors += 1;
            }
            const text = try std.fmt.allocPrint(arena, "置けません。誤りが {d} 件あります。直して、もう一度通します。\n\n{s}", .{ errors, try reports(arena, found) });
            try json.put(arena, &out, "ok", .{ .bool = false });
            try json.put(arena, &out, "diagnostics", try diagnosticsJson(arena, found));
            return .{ .text = text, .told = out };
        },
    }
}
