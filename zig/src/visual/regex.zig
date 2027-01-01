// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The regex crate (shim/src/lib.rs) for the readers of Claude Code's screen: a pattern is compiled once, when first
//! used, and kept for the process.
//!
//!     if (regex.of(r"^\s*(❯)?").match(line)) |m| _ = m.group(1);
//!     const out = try regex.of(r"\s+").replaceAll(arena, text, " ");

const std = @import("std");
const Allocator = std.mem.Allocator;

const GsRegex = opaque {};
extern fn gs_regex_new(ptr: [*]const u8, len: usize, err: *?[*]u8, err_len: *usize) ?*GsRegex;
extern fn gs_regex_free(re: *GsRegex) void;
extern fn gs_regex_captures(re: *const GsRegex, ptr: [*]const u8, len: usize, start: usize, out: [*]isize, out_len: usize) bool;
extern fn gs_free(ptr: [*]u8, len: usize) void;

const max_groups = 8;

pub const Match = struct {
    text: []const u8,
    offsets: [2 * max_groups]isize,

    pub fn start(m: Match) usize {
        return @intCast(m.offsets[0]);
    }
    pub fn end(m: Match) usize {
        return @intCast(m.offsets[1]);
    }
    /// Null for a group that did not take part.
    pub fn group(m: Match, i: usize) ?[]const u8 {
        const a = m.offsets[2 * i];
        const b = m.offsets[2 * i + 1];
        if (a < 0 or b < 0) return null;
        return m.text[@intCast(a)..@intCast(b)];
    }
};

/// Compiles a pattern; null when it is none (a pattern made from data can be too large). Freed with `free`.
pub fn compile(pattern: []const u8) ?*GsRegex {
    var err: ?[*]u8 = null;
    var err_len: usize = 0;
    const re = gs_regex_new(pattern.ptr, pattern.len, &err, &err_len);
    if (re == null) {
        if (err) |e| gs_free(e, err_len);
    }
    return re;
}

pub fn free(re: *GsRegex) void {
    gs_regex_free(re);
}

pub fn matchWith(re: *const GsRegex, text: []const u8, from: usize) ?Match {
    var m: Match = .{ .text = text, .offsets = @splat(-1) };
    if (!gs_regex_captures(re, text.ptr, text.len, from, &m.offsets, m.offsets.len)) return null;
    return m;
}

pub const Re = struct {
    pattern: []const u8,
    compiled: std.atomic.Value(?*GsRegex) = .init(null),

    fn get(r: *Re) *GsRegex {
        if (r.compiled.load(.acquire)) |c| return c;
        const made = compile(r.pattern) orelse @panic("a valid pattern");
        if (r.compiled.cmpxchgStrong(null, made, .acq_rel, .acquire)) |other| {
            gs_regex_free(made);
            return other.?;
        }
        return made;
    }

    /// The compiled pattern, for matchWith from another place than the start.
    pub fn compiledPattern(r: *Re) *GsRegex {
        return r.get();
    }

    /// The first match, with its groups.
    pub fn match(r: *Re, text: []const u8) ?Match {
        return matchWith(r.get(), text, 0);
    }

    pub fn isMatch(r: *Re, text: []const u8) bool {
        return r.match(text) != null;
    }

    /// Every match replaced by `with` (taken as it is). `text` itself when there is none.
    pub fn replaceAll(r: *Re, arena: Allocator, text: []const u8, with: []const u8) Allocator.Error![]const u8 {
        var out: std.ArrayList(u8) = .empty;
        var copied: usize = 0;
        var from: usize = 0;
        var found = false;
        while (from <= text.len) {
            const m = matchWith(r.get(), text, from) orelse break;
            const s = m.start();
            const e = m.end();
            // An empty match right after the one before it is none (as the crate's iterator has it).
            if (!(s == e and found and s == copied)) {
                try out.appendSlice(arena, text[copied..s]);
                try out.appendSlice(arena, with);
                copied = e;
                found = true;
            }
            if (s == e) {
                if (e >= text.len) break;
                from = e + (std.unicode.utf8ByteSequenceLength(text[e]) catch 1);
            } else from = e;
        }
        if (!found) return text;
        try out.appendSlice(arena, text[copied..]);
        return out.items;
    }
};

/// The pattern, compiled on first use.
pub fn of(comptime pattern: []const u8) *Re {
    const S = struct {
        var re: Re = .{ .pattern = pattern };
    };
    return &S.re;
}

test "a match gives its groups and every match is replaced" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const m = of("(a)(x)?b").match("zzab").?;
    try std.testing.expectEqualStrings("ab", m.group(0).?);
    try std.testing.expect(m.group(2) == null);
    try std.testing.expectEqualStrings(" a b ", try of("\\s+").replaceAll(arena.allocator(), "\n\na\t \tb  ", " "));
}
