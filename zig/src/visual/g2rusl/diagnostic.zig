// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What `check` tells the agent about its text (g2rusl/src/diagnostic.rs): where, what and how to mend it.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const limits = @import("limits.zig");
const txt = @import("text.zig");
const Span = @import("syntax.zig").Span;

pub const Level = enum {
    /// The text cannot be used.
    @"error",
    /// It can, but the card would be better otherwise.
    warning,
};

pub const Diagnostic = struct {
    level: Level,
    /// "S…" the syntax, "T…" names and types, "D…" the rules of use.
    code: []const u8,
    /// From 1.
    line: u32,
    /// In characters, from 1.
    column: u32,
    /// In characters: what to underline.
    length: u32,
    message: []const u8,
    /// The line it is in (a part of a long one).
    excerpt: []const u8,
    /// Where `excerpt` starts in the line, in characters from 0.
    excerpt_from: u32,
    /// How to mend it.
    hint: []const u8,

    pub fn report(d: Diagnostic, a: Allocator) Allocator.Error![]const u8 {
        const level = switch (d.level) {
            .@"error" => "誤り",
            .warning => "警告",
        };
        const before: usize = (d.column -| 1) -| d.excerpt_from;
        var space: std.ArrayList(u8) = .empty;
        var it = txt.chars(d.excerpt);
        var i: usize = 0;
        while (i < before) : (i += 1) {
            const c = it.next() orelse break;
            try space.appendSlice(a, if (c == '\t') "\t" else if (txt.wide(c)) "　" else " ");
        }
        var under: std.ArrayList(u8) = .empty;
        var rest = txt.chars(txt.tail(d.excerpt, before));
        var n: usize = std.math.clamp(d.length, 1, 40);
        while (n > 0) : (n -= 1) {
            const c = rest.next() orelse break;
            try under.appendSlice(a, if (txt.wide(c)) "＾" else "^");
        }
        return std.fmt.allocPrint(a, "{s} {s} {d}:{d} {s}\n{d:>5} | {s}\n      | {s}{s}\n  直し方：{s}", .{
            level,                                                         d.code,        d.line,    d.column,
            d.message,                                                     d.line,        d.excerpt, space.items,
            if (under.items.len == 0) @as([]const u8, "^") else under.items, d.hint,
        });
    }

    pub fn toJson(d: Diagnostic, a: Allocator) Allocator.Error!json.Value {
        return json.from(a, .{
            .level = if (d.level == .@"error") @as([]const u8, "error") else "warning",
            .code = d.code,
            .line = d.line,
            .column = d.column,
            .length = d.length,
            .message = d.message,
            .excerpt = d.excerpt,
            .excerpt_from = d.excerpt_from,
            .hint = d.hint,
        });
    }
};

/// The characters of a message or a hint.
const MESSAGE: usize = 400;

/// A diagnostic before its line and column are known.
pub const Problem = struct {
    level: Level,
    code: []const u8,
    span: Span,
    message: []const u8,
    hint: []const u8,

    pub fn err(code: []const u8, span: Span, message: []const u8, hint: []const u8) Problem {
        return .{ .level = .@"error", .code = code, .span = span, .message = message, .hint = hint };
    }

    pub fn warning(code: []const u8, span: Span, message: []const u8, hint: []const u8) Problem {
        return .{ .level = .warning, .code = code, .span = span, .message = message, .hint = hint };
    }

    /// Cut to length and copied into `a`.
    pub fn own(p: Problem, a: Allocator) Allocator.Error!Problem {
        var out = p;
        out.message = try a.dupe(u8, try txt.clipped(a, p.message, MESSAGE));
        out.hint = try a.dupe(u8, try txt.clipped(a, p.hint, MESSAGE));
        return out;
    }

    /// Whether it says the same of the same place.
    fn is(p: Problem, other: Problem) bool {
        if (!std.mem.eql(u8, p.code, other.code) or p.span.at != other.span.at) return false;
        // Messages are compared as they are kept, cut to length.
        const x = txt.head(p.message, MESSAGE);
        const y = txt.head(other.message, MESSAGE);
        return std.mem.eql(u8, x, y) and (p.message.len > x.len) == (other.message.len > y.len);
    }

    /// With its place in `source`. A place outside of it is its end.
    pub fn locate(p: Problem, a: Allocator, source: []const u8) Allocator.Error!Diagnostic {
        const WIDTH = 160;
        const BEFORE = 60;
        var at: usize = @min(p.span.at, source.len);
        while (at < source.len and (source[at] & 0xc0) == 0x80) at -= 1;
        const start = if (std.mem.lastIndexOfScalar(u8, source[0..at], '\n')) |i| i + 1 else 0;
        const end = if (std.mem.indexOfScalar(u8, source[at..], '\n')) |i| at + i else source.len;
        var until = @min(at + p.span.len, end);
        while (until < source.len and (source[until] & 0xc0) == 0x80) until -= 1;
        const column = txt.count(source[start..at]);
        const line = std.mem.trimEnd(u8, source[start..end], "\r");
        const from = if (txt.count(line) <= WIDTH) 0 else column -| BEFORE;
        return .{
            .level = p.level,
            .code = p.code,
            .line = @intCast(1 + std.mem.count(u8, source[0..start], "\n")),
            .column = @intCast(1 + column),
            .length = @intCast(@max(txt.count(source[at..@max(until, at)]), 1)),
            .message = try a.dupe(u8, p.message),
            .excerpt = try a.dupe(u8, txt.head(txt.tail(line, from), WIDTH)),
            .excerpt_from = @intCast(from),
            .hint = try a.dupe(u8, p.hint),
        };
    }
};

/// The problems of a text, kept in the arena they are copied into.
pub const Problems = struct {
    arena: Allocator,
    list: std.ArrayList(Problem) = .empty,

    /// Whether a problem is to be added: once, and a text wrong all over has more than anyone reads. The warnings leave
    /// room for the errors.
    pub fn keeps(ps: *const Problems, p: Problem) bool {
        const most: usize = switch (p.level) {
            .@"error" => 2 * limits.PROBLEMS,
            .warning => limits.PROBLEMS,
        };
        if (ps.list.items.len >= most) return false;
        for (ps.list.items) |k| if (p.is(k)) return false;
        return true;
    }

    /// Adds a problem that `keeps` takes.
    pub fn add(ps: *Problems, p: Problem) Allocator.Error!void {
        if (ps.keeps(p)) try ps.push(p);
    }

    pub fn push(ps: *Problems, p: Problem) Allocator.Error!void {
        try ps.list.append(ps.arena, try p.own(ps.arena));
    }
};

/// The diagnostics of a text's problems: each once, the errors first, and no more than DIAGNOSTICS.
pub fn locateAll(a: Allocator, source: []const u8, problems: []Problem) Allocator.Error![]Diagnostic {
    std.sort.block(Problem, problems, {}, struct {
        fn less(_: void, x: Problem, y: Problem) bool {
            if (x.level != y.level) return @backingInt(x.level) < @backingInt(y.level);
            return x.span.at < y.span.at;
        }
    }.less);
    var kept: std.ArrayList(Problem) = .empty;
    for (problems) |p| {
        if (kept.items.len >= limits.DIAGNOSTICS) break;
        for (kept.items) |k| {
            if (k.is(p)) break;
        } else try kept.append(a, p);
    }
    const out = try a.alloc(Diagnostic, kept.items.len);
    for (kept.items, out) |p, *d| d.* = try p.locate(a, source);
    return out;
}

/// The names `near` has compared, for the tests of what the checks may take.
pub threadlocal var compared: usize = 0;

/// The name of `all` nearest to `name`, if one is near enough to be what was meant.
pub fn near(name: []const u8, all: []const []const u8) ?[]const u8 {
    // A name this long is no slip of a known one.
    const LONGEST = 40;
    if (txt.indexOfChar(name, LONGEST) != null) return null;
    var name_buf: [2 * LONGEST]u21 = undefined;
    const lower = txt.lowercase(name, &name_buf);
    var best: ?[]const u8 = null;
    var least: usize = 3;
    for (all) |candidate| {
        if (txt.indexOfChar(candidate, LONGEST) != null) continue;
        var other_buf: [2 * LONGEST]u21 = undefined;
        const other = txt.lowercase(candidate, &other_buf);
        if (builtin.is_test) compared += 1;
        const d = distance(lower, other);
        // Of a short name, all of it would be "near": at least half of it is to be the same.
        if (d < least and d * 2 <= @max(lower.len, other.len)) {
            least = d;
            best = candidate;
        }
    }
    return best;
}

fn distance(x: []const u21, y: []const u21) usize {
    var row: [81]usize = undefined;
    for (0..y.len + 1) |j| row[j] = j;
    for (x, 0..) |cx, i| {
        var diagonal = row[0];
        row[0] = i + 1;
        for (y, 0..) |cy, j| {
            const cost = diagonal + @intFromBool(cx != cy);
            diagonal = row[j + 1];
            row[j + 1] = @min(cost, row[j] + 1, diagonal + 1);
        }
    }
    return row[y.len];
}

/// "〜 のことですか", or `otherwise`.
pub fn perhaps(a: Allocator, name: []const u8, all: []const []const u8, otherwise: []const u8) Allocator.Error![]const u8 {
    const n = near(name, all) orelse return otherwise;
    return std.fmt.allocPrint(a, "{s} のことですか", .{n});
}
