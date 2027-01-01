// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What Rust's `str` and `char` do with a text, which G2RUSL counts in characters. The text is UTF-8; a byte that is
//! not is taken for one character.

const std = @import("std");
const Allocator = std.mem.Allocator;
const unicode = @import("unicode.zig");

pub const Char = struct { c: u21, len: usize };

pub fn decode(s: []const u8, at: usize) Char {
    const b = s[at];
    if (b < 0x80) return .{ .c = b, .len = 1 };
    const n = std.unicode.utf8ByteSequenceLength(b) catch return .{ .c = 0xfffd, .len = 1 };
    if (at + n > s.len) return .{ .c = 0xfffd, .len = 1 };
    const c = std.unicode.utf8Decode(s[at..][0..n]) catch return .{ .c = 0xfffd, .len = 1 };
    return .{ .c = c, .len = n };
}

/// The character that ends at `end` (> 0).
pub fn decodeLast(s: []const u8, end: usize) Char {
    var at = end - 1;
    while (at > 0 and end - at < 4 and (s[at] & 0xc0) == 0x80) at -= 1;
    const d = decode(s, at);
    if (at + d.len == end) return d;
    return .{ .c = 0xfffd, .len = 1 };
}

pub const Chars = struct {
    s: []const u8,
    at: usize = 0,

    pub fn next(it: *Chars) ?u21 {
        if (it.at >= it.s.len) return null;
        const d = decode(it.s, it.at);
        it.at += d.len;
        return d.c;
    }
};

pub fn chars(s: []const u8) Chars {
    return .{ .s = s };
}

pub fn count(s: []const u8) usize {
    var n: usize = 0;
    var it = chars(s);
    while (it.next()) |_| n += 1;
    return n;
}

/// The byte where the `n`th character (from 0) starts; null when there are not so many.
pub fn indexOfChar(s: []const u8, n: usize) ?usize {
    var i: usize = 0;
    var at: usize = 0;
    while (at < s.len) : (i += 1) {
        if (i == n) return at;
        at += decode(s, at).len;
    }
    return null;
}

/// The first `n` characters.
pub fn head(s: []const u8, n: usize) []const u8 {
    return s[0 .. indexOfChar(s, n) orelse s.len];
}

/// What is after the first `n` characters.
pub fn tail(s: []const u8, n: usize) []const u8 {
    return s[indexOfChar(s, n) orelse s.len ..];
}

/// At most `most` characters, with "…" where there are more.
pub fn clipped(a: Allocator, s: []const u8, most: usize) Allocator.Error![]const u8 {
    const at = indexOfChar(s, most) orelse return s;
    return std.mem.concat(a, u8, &.{ s[0..at], "…" });
}

/// char::is_whitespace.
pub fn isWhitespace(c: u21) bool {
    return switch (c) {
        0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

pub fn isControl(c: u21) bool {
    return c < 0x20 or (c >= 0x7f and c <= 0x9f);
}

pub fn isAlphanumeric(c: u21) bool {
    if (c < 0x80) return std.ascii.isAlphanumeric(@intCast(c));
    const ranges = unicode.alphanumeric;
    var lo: usize = 0;
    var hi: usize = ranges.len;
    while (lo < hi) {
        const mid = (lo + hi) / 2;
        if (c < ranges[mid][0]) hi = mid else if (c > ranges[mid][1]) lo = mid + 1 else return true;
    }
    return false;
}

/// str::to_lowercase, as characters into `out`; what does not fit is left out. A capital sigma at the end of a word is
/// the final one.
pub fn lowercase(s: []const u8, out: []u21) []u21 {
    var n: usize = 0;
    var it = chars(s);
    var before: u21 = 0;
    while (it.next()) |c| {
        defer before = c;
        var two: [2]u21 = .{ c, 0 };
        if (c < 0x80) {
            two[0] = std.ascii.toLower(@intCast(c));
        } else if (c == 0x3a3) {
            const rest = s[it.at..];
            const word_goes_on = rest.len > 0 and isAlphanumeric(decode(rest, 0).c);
            two[0] = if (isAlphanumeric(before) and !word_goes_on) 0x3c2 else 0x3c3;
        } else {
            const table = unicode.lowercase;
            var lo: usize = 0;
            var hi: usize = table.len;
            while (lo < hi) {
                const mid = (lo + hi) / 2;
                if (c < table[mid][0]) hi = mid else if (c > table[mid][0]) lo = mid + 1 else {
                    two = .{ table[mid][1], table[mid][2] };
                    break;
                }
            }
        }
        for (two, 0..) |l, i| {
            if (i == 1 and l == 0) break;
            if (n == out.len) return out;
            out[n] = l;
            n += 1;
        }
    }
    return out[0..n];
}

/// str::trim_start_matches of the characters `is` takes.
pub fn trimStartBy(s: []const u8, comptime is: fn (u21) bool) []const u8 {
    var at: usize = 0;
    while (at < s.len) {
        const d = decode(s, at);
        if (!is(d.c)) break;
        at += d.len;
    }
    return s[at..];
}

pub fn trimEndBy(s: []const u8, comptime is: fn (u21) bool) []const u8 {
    var end: usize = s.len;
    while (end > 0) {
        const d = decodeLast(s, end);
        if (!is(d.c)) break;
        end -= d.len;
    }
    return s[0..end];
}

/// str::trim.
pub fn trim(s: []const u8) []const u8 {
    return trimEndBy(trimStartBy(s, isWhitespace), isWhitespace);
}

/// Appends a character.
pub fn push(a: Allocator, out: *std.ArrayList(u8), c: u21) Allocator.Error!void {
    var buf: [4]u8 = undefined;
    const n = std.unicode.utf8Encode(c, &buf) catch {
        try out.appendSlice(a, "\u{fffd}");
        return;
    };
    try out.appendSlice(a, buf[0..n]);
}

/// Whether a character takes the width of two.
pub fn wide(c: u21) bool {
    return c > 0xff;
}
