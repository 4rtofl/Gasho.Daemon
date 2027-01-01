// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `Screen` and `read_screen` of screen.rs, which the terminals need. What reads the screens (the rest of screen.rs) is
//! the visual area's: it may move these two beside it.

const std = @import("std");
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");

/// A screen as text. `typed` leaves out dim text (and the reversed character before it, Claude Code's cursor); both keep
/// every line break, so their lines match. `reversed` keeps only what is drawn in reverse video (the rest is spaces).
pub const Screen = struct {
    plain: []const u8 = "",
    typed: []const u8 = "",
    reversed: []const u8 = "",
};

/// The length of an escape at the start of `s` (which starts with ESC), and its final byte and parameters when it is a
/// CSI. Null when it is none: CSI, OSC, character set selection, or another two-character escape.
const Escape = struct { len: usize, final: u8 = 0, params: []const u8 = "" };

fn escapeAt(s: []const u8) ?Escape {
    if (s.len < 2) return null;
    const second = s[1];
    csi: {
        if (second != '[') break :csi;
        var i: usize = 2;
        while (i < s.len and s[i] >= '0' and s[i] <= '?') i += 1;
        const params = s[2..i];
        while (i < s.len and s[i] >= ' ' and s[i] <= '/') i += 1;
        if (i >= s.len or s[i] < '@' or s[i] > '~') break :csi;
        return .{ .len = i + 1, .final = s[i], .params = params };
    }
    osc: {
        if (second != ']') break :osc;
        var i: usize = 2;
        while (i < s.len and s[i] != 0x07 and s[i] != 0x1b) i += 1;
        if (i < s.len and s[i] == 0x07) return .{ .len = i + 1 };
        if (i + 1 < s.len and s[i] == 0x1b and s[i + 1] == '\\') return .{ .len = i + 2 };
    }
    if (std.mem.findScalar(u8, "()*+", second) != null and s.len >= 3 and s[2] >= ' ' and s[2] <= '~') return .{ .len = 3 };
    if (second >= ' ' and second <= '~') return .{ .len = 2 };
    return null;
}

const Reader = struct {
    arena: Allocator,
    plain: std.ArrayList(u8) = .empty,
    typed: std.ArrayList(u8) = .empty,
    reversed: std.ArrayList(u8) = .empty,
    dim: bool = false,
    inverse: bool = false,
    /// A reversed character held back until it is known whether dim text follows it (then it is Claude Code's cursor).
    cursor: []const u8 = "",

    fn text(r: *Reader, s: []const u8) Allocator.Error!void {
        if (s.len == 0) return;
        const a = r.arena;
        try r.plain.appendSlice(a, s);
        if (r.inverse) {
            try r.reversed.appendSlice(a, s);
        } else {
            var it = std.unicode.Utf8View.initUnchecked(s).iterator();
            while (it.nextCodepoint()) |c| try r.reversed.append(a, if (c == '\n') '\n' else ' ');
        }
        if (r.dim) {
            for (s) |c| if (c == '\n') try r.typed.append(a, c);
            r.cursor = "";
        } else if (r.inverse and (std.unicode.utf8CountCodepoints(s) catch 0) == 1 and !std.mem.eql(u8, s, "\n")) {
            try r.typed.appendSlice(a, r.cursor);
            r.cursor = s;
        } else {
            try r.typed.appendSlice(a, r.cursor);
            try r.typed.appendSlice(a, s);
            r.cursor = "";
        }
    }

    fn sgr(r: *Reader, params_text: []const u8) Allocator.Error!void {
        var list: std.ArrayList([]const u8) = .empty;
        var it = std.mem.splitScalar(u8, if (params_text.len == 0) "0" else params_text, ';');
        while (it.next()) |p| try list.append(r.arena, p);
        var i: usize = 0;
        while (i < list.items.len) : (i += 1) {
            var parts = std.mem.splitScalar(u8, list.items[i], ':');
            const code = parts.next() orelse "";
            const has_sub = parts.next() != null;
            // Number("") is 0; anything that is no number is NaN, which is none of the codes below.
            const n: ?u32 = if (code.len == 0) 0 else std.fmt.parseInt(u32, code, 10) catch null;
            switch (n orelse continue) {
                // 38, 48 and 58 set a colour; the numbers after them are its value, not attributes.
                38, 48, 58 => if (!has_sub) {
                    const five = i + 1 < list.items.len and std.mem.eql(u8, list.items[i + 1], "5");
                    i += if (five) 2 else 4;
                },
                0 => {
                    r.dim = false;
                    r.inverse = false;
                },
                22 => r.dim = false,
                2 => r.dim = true,
                7 => r.inverse = true,
                27 => r.inverse = false,
                else => {},
            }
        }
    }
};

/// Reads the dump of a terminal's screen (the terminal host's `screen`, or zellij's `dump-screen --ansi`, which mark dim
/// and reverse video the same way). What is returned is in `arena`.
pub fn readScreen(arena: Allocator, bytes: []const u8) Allocator.Error!Screen {
    // What zellij printed need not be UTF-8 (Rust reads it into a String, with U+FFFD for what is not).
    const ansi = try util.utf8Lossy(arena, bytes);
    var r: Reader = .{ .arena = arena };
    var at: usize = 0;
    var look: usize = 0;
    while (std.mem.findScalarPos(u8, ansi, look, 0x1b)) |i| {
        const e = escapeAt(ansi[i..]) orelse {
            look = i + 1;
            continue;
        };
        try r.text(ansi[at..i]);
        at = i + e.len;
        look = at;
        if (e.final == 'm') try r.sgr(e.params);
    }
    try r.text(ansi[at..]);
    try r.typed.appendSlice(arena, r.cursor);
    return .{ .plain = r.plain.items, .typed = r.typed.items, .reversed = r.reversed.items };
}

test "a screen that is not UTF-8 is read with replacement characters" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const s = try readScreen(arena.allocator(), "a\xff\x1b[2mb");
    try std.testing.expectEqualStrings("a\u{fffd}b", s.plain);
}
