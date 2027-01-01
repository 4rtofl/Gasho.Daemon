// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the host reads from the terminal and types into it (terminal-host/src/screen.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const t = @import("term.zig");
const Term = t.Term;
const Cell = t.Cell;
const flag = t.flag;
const mode = t.mode;

pub const Error = error{ UnknownKey, OutOfMemory };

/// The bytes of a key, by the names gasho-daemon uses (keyBytes in terminal.ts). `buf` holds what is not a constant.
/// Null when there is no such key.
pub fn keyBytes(key: []const u8, app_cursor: bool, buf: *[4]u8) ?[]const u8 {
    const named = [_][2][]const u8{
        .{ "Enter", "\r" },
        .{ "Esc", "\x1b" },
        .{ "Backspace", "\x7f" },
        .{ "Tab", "\t" },
        .{ "Shift Tab", "\x1b[Z" },
        .{ "Space", " " },
    };
    for (named) |n| if (std.mem.eql(u8, key, n[0])) return n[1];
    const arrows = [_][2][]const u8{ .{ "Up", "A" }, .{ "Down", "B" }, .{ "Right", "C" }, .{ "Left", "D" } };
    for (arrows) |a| if (std.mem.eql(u8, key, a[0])) {
        buf[0] = 0x1b;
        buf[1] = if (app_cursor) 'O' else '[';
        buf[2] = a[1][0];
        return buf[0..3];
    };
    if (key.len == 6 and std.ascii.eqlIgnoreCase(key[0..5], "ctrl ") and std.ascii.isAlphabetic(key[5])) {
        buf[0] = std.ascii.toLower(key[5]) - 96;
        return buf[0..1];
    }
    // One character that is no control character.
    if (key.len == 0) return null;
    const n = std.unicode.utf8ByteSequenceLength(key[0]) catch return null;
    if (n != key.len) return null;
    const c = std.unicode.utf8Decode(key) catch return null;
    if (c <= 0x1f or (c >= 0x7f and c <= 0x9f)) return null;
    return key;
}

/// "unknown key: \"…\"" as the Rust one words it.
pub fn unknownKey(arena: Allocator, key: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "unknown key: {f}", .{json.Value{ .string = key }});
}

/// The bytes that paste `text` (pasteBytes in terminal.ts).
pub fn pasteBytes(gpa: Allocator, text: []const u8, bracketed: bool) Allocator.Error![]u8 {
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    if (bracketed) try out.appendSlice(gpa, "\x1b[200~");
    var it = std.mem.splitScalar(u8, text, 0x1b);
    while (it.next()) |part| try out.appendSlice(gpa, part);
    if (bracketed) try out.appendSlice(gpa, "\x1b[201~");
    return out.toOwnedSlice(gpa);
}

fn appendCodepoint(gpa: Allocator, s: *std.ArrayList(u8), c: u32) Allocator.Error!void {
    var buf: [4]u8 = undefined;
    const n = std.unicode.utf8Encode(@intCast(c), &buf) catch std.unicode.utf8Encode(0xfffd, &buf) catch unreachable;
    try s.appendSlice(gpa, buf[0..n]);
}

fn pushChars(gpa: Allocator, s: *std.ArrayList(u8), term: Term, y: i32, x: usize, cell: Cell) Allocator.Error!void {
    if (cell.flags & flag.leading_wide_char_spacer != 0) {
        try s.append(gpa, ' ');
        return;
    }
    try appendCodepoint(gpa, s, cell.c);
    if (cell.zerowidth == 0) return;
    var small: [16]u32 = undefined;
    const marks = if (cell.zerowidth <= small.len) small[0..cell.zerowidth] else try gpa.alloc(u32, cell.zerowidth);
    defer if (cell.zerowidth > small.len) gpa.free(marks);
    term.zerowidth(y, x, marks);
    for (marks) |c| try appendCodepoint(gpa, s, c);
}

/// The screen with only dim and reverse video marked (dumpScreen in terminal.ts).
pub fn dumpScreen(gpa: Allocator, term: Term) Allocator.Error![]u8 {
    const info = term.info();
    const cells = try gpa.alloc(Cell, info.cols);
    defer gpa.free(cells);
    var out: std.ArrayList(u8) = .empty;
    errdefer out.deinit(gpa);
    for (0..info.rows) |row| {
        const y: i32 = @intCast(row);
        term.line(y, cells);
        if (row > 0) try out.append(gpa, '\n');
        var dim = false;
        var inverse = false;
        for (cells, 0..) |cell, x| {
            if (cell.flags & flag.wide_char_spacer != 0) continue;
            const d = cell.flags & flag.dim != 0;
            const i = cell.flags & flag.inverse != 0;
            if (d != dim) try out.appendSlice(gpa, if (d) "\x1b[2m" else "\x1b[22m");
            if (i != inverse) try out.appendSlice(gpa, if (i) "\x1b[7m" else "\x1b[27m");
            dim = d;
            inverse = i;
            try pushChars(gpa, &out, term, y, x, cell);
        }
        if (dim or inverse) try out.appendSlice(gpa, "\x1b[0m");
    }
    return out.toOwnedSlice(gpa);
}

const all_underlines = flag.underline | flag.double_underline | flag.undercurl | flag.dotted_underline | flag.dashed_underline;
const style = flag.bold | flag.dim | flag.italic | all_underlines | flag.inverse | flag.hidden | flag.strikeout;

const Pen = struct {
    fg: u32,
    bg: u32,
    flags: u16,

    fn eql(a: Pen, b: Pen) bool {
        return a.fg == b.fg and a.bg == b.bg and a.flags == b.flags;
    }
};

const plain: Pen = .{ .fg = t.color.foreground, .bg = t.color.background, .flags = 0 };

fn penOf(cell: Cell) Pen {
    return .{ .fg = cell.fg, .bg = cell.bg, .flags = cell.flags & style };
}

/// The number of a named color among the 16 (the dim ones as their bright-less selves), null for the others.
fn namedIndex(n: u32) ?u32 {
    if (n <= 15) return n;
    if (n >= t.color.dim_black and n <= t.color.dim_white) return n - t.color.dim_black;
    return null;
}

fn pushColor(gpa: Allocator, s: *std.ArrayList(u8), c: u32, base: u32, bright: u32, ext: u32) Allocator.Error!void {
    const value = c & 0xff_ffff;
    switch (c >> 24) {
        t.color.named_kind => if (namedIndex(value)) |i| {
            try s.print(gpa, ";{d}", .{if (i < 8) base + i else bright + i - 8});
        },
        t.color.indexed_kind => try s.print(gpa, ";{d};5;{d}", .{ ext, value }),
        else => try s.print(gpa, ";{d};2;{d};{d};{d}", .{ ext, value >> 16, (value >> 8) & 0xff, value & 0xff }),
    }
}

fn pushPen(gpa: Allocator, s: *std.ArrayList(u8), p: Pen) Allocator.Error!void {
    try s.appendSlice(gpa, "\x1b[0");
    const codes = [_]struct { u16, []const u8 }{
        .{ flag.bold, "1" },
        .{ flag.dim, "2" },
        .{ flag.italic, "3" },
        .{ flag.underline, "4" },
        .{ flag.double_underline, "4:2" },
        .{ flag.undercurl, "4:3" },
        .{ flag.dotted_underline, "4:4" },
        .{ flag.dashed_underline, "4:5" },
        .{ flag.inverse, "7" },
        .{ flag.hidden, "8" },
        .{ flag.strikeout, "9" },
    };
    for (codes) |code| if (p.flags & code[0] != 0) {
        try s.append(gpa, ';');
        try s.appendSlice(gpa, code[1]);
    };
    try pushColor(gpa, s, p.fg, 30, 90, 38);
    try pushColor(gpa, s, p.bg, 40, 100, 48);
    try s.append(gpa, 'm');
}

fn blank(cell: Cell) bool {
    return cell.c == ' ' and cell.flags & flag.extra == 0 and penOf(cell).eql(plain);
}

/// What draws the terminal again in another one of the same size (`attach`): up to `scrollback` lines above the screen,
/// the screen with its colors and styles, the cursor and the modes that change what keys and the mouse send. It is what
/// xterm.js's SerializeAddon gave the Node.js host.
pub fn serialize(gpa: Allocator, term: Term, scrollback: usize) Allocator.Error![]u8 {
    const info = term.info();
    var s: std.ArrayList(u8) = .empty;
    errdefer s.deinit(gpa);
    // The other screen's lines are not kept: what a program draws there, it draws again.
    const alt = info.mode & mode.alt_screen != 0;
    if (alt) try s.appendSlice(gpa, "\x1b[?1049h\x1b[H\x1b[2J");
    const above: i32 = if (alt) 0 else @intCast(@min(info.history, scrollback));
    const cells = try gpa.alloc(Cell, info.cols);
    defer gpa.free(cells);
    const last: i32 = @as(i32, @intCast(info.rows)) - 1;
    var pen = plain;
    var y: i32 = -above;
    while (y <= last) : (y += 1) {
        term.line(y, cells);
        const wraps = cells[cells.len - 1].flags & flag.wrapline != 0;
        var end: usize = cells.len;
        if (!wraps) while (end > 0 and blank(cells[end - 1])) {
            end -= 1;
        };
        for (cells[0..end], 0..) |cell, x| {
            if (cell.flags & flag.wide_char_spacer != 0) continue;
            const p = penOf(cell);
            if (!p.eql(pen)) {
                try pushPen(gpa, &s, p);
                pen = p;
            }
            try pushChars(gpa, &s, term, y, x, cell);
        }
        if (y != last and !wraps) {
            // A line break with a background color would paint the new line with it.
            if (!pen.eql(plain)) {
                try s.appendSlice(gpa, "\x1b[0m");
                pen = plain;
            }
            try s.appendSlice(gpa, "\r\n");
        }
    }
    if (!pen.eql(plain)) try s.appendSlice(gpa, "\x1b[0m");
    const modes = [_]struct { u32, []const u8 }{
        .{ mode.app_cursor, "\x1b[?1h" },
        .{ mode.app_keypad, "\x1b=" },
        .{ mode.insert, "\x1b[4h" },
        .{ mode.origin, "\x1b[?6h" },
        .{ mode.mouse_report_click, "\x1b[?1000h" },
        .{ mode.mouse_drag, "\x1b[?1002h" },
        .{ mode.mouse_motion, "\x1b[?1003h" },
        .{ mode.focus_in_out, "\x1b[?1004h" },
        .{ mode.utf8_mouse, "\x1b[?1005h" },
        .{ mode.sgr_mouse, "\x1b[?1006h" },
        .{ mode.bracketed_paste, "\x1b[?2004h" },
    };
    for (modes) |m| if (info.mode & m[0] != 0) try s.appendSlice(gpa, m[1]);
    if (info.mode & mode.line_wrap == 0) try s.appendSlice(gpa, "\x1b[?7l");
    try s.print(gpa, "\x1b[{d};{d}H", .{ info.cursor_line + 1, info.cursor_column + 1 });
    if (info.mode & mode.show_cursor == 0) try s.appendSlice(gpa, "\x1b[?25l");
    return s.toOwnedSlice(gpa);
}

// terminal.test.ts:81
test "keys are sent as a terminal sends them, the arrows in the program's cursor key mode" {
    const expect = std.testing.expectEqualStrings;
    var buf: [4]u8 = undefined;
    const normal = [_][2][]const u8{
        .{ "Enter", "\r" },    .{ "Esc", "\x1b" },    .{ "Backspace", "\x7f" }, .{ "Shift Tab", "\x1b[Z" },
        .{ "Ctrl u", "\x15" }, .{ "Ctrl c", "\x03" }, .{ "Down", "\x1b[B" },    .{ "s", "s" },
        .{ "0", "0" },         .{ "あ", "あ" },
    };
    for (normal) |n| try expect(n[1], keyBytes(n[0], false, &buf).?);
    try expect("\x1bOB", keyBytes("Down", true, &buf).?);
    try expect("\x1bOD", keyBytes("Left", true, &buf).?);
    for ([_][]const u8{ "F13", "Ctrl", "ab", "\x1b", "" }) |bad| try std.testing.expect(keyBytes(bad, false, &buf) == null);
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    try expect("unknown key: \"F13\"", try unknownKey(arena.allocator(), "F13"));
}

// terminal.test.ts:98
test "a paste is bracketed when the program asks for it and no escape character gets through" {
    const gpa = std.testing.allocator;
    const cases = [_]struct { []const u8, bool, []const u8 }{
        .{ "一行目\n二行目", true, "\x1b[200~一行目\n二行目\x1b[201~" },
        .{ "x\x1b[201~\ry", true, "\x1b[200~x[201~\ry\x1b[201~" },
        .{ "plain", false, "plain" },
    };
    for (cases) |c| {
        const got = try pasteBytes(gpa, c[0], c[1]);
        defer gpa.free(got);
        try std.testing.expectEqualStrings(c[2], got);
    }
}

// Rust's `blank` keeps a cell that has a link or an underline color (`zerowidth().is_some()`), also a space.
test "a space that is a link is not trimmed from the end of its line" {
    const gpa = std.testing.allocator;
    const noAnswer = struct {
        fn f(_: ?*anyopaque, _: [*]const u8, _: usize) callconv(.c) void {}
    }.f;
    const term = Term.init(10, 2, 100, noAnswer, null);
    defer term.deinit();
    term.process("a\x1b]8;;http://example.com\x1b\\ \x1b]8;;\x1b\\");
    const got = try serialize(gpa, term, 100);
    defer gpa.free(got);
    try std.testing.expectEqualStrings("a \r\n\x1b[1;3H", got);
}
