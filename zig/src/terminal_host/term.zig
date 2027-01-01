// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The terminal's screen, kept by alacritty_terminal (shim/src/lib.rs). Not thread-safe: its owner locks around it.

const std = @import("std");
const Allocator = std.mem.Allocator;

pub const GsTerm = opaque {};

/// Called with what the terminal answers the program (device status reports and the like).
pub const Write = *const fn (ctx: ?*anyopaque, ptr: [*]const u8, len: usize) callconv(.c) void;

extern fn gs_term_new(cols: u16, rows: u16, scrollback: usize, write: Write, ctx: ?*anyopaque) *GsTerm;
extern fn gs_term_free(t: *GsTerm) void;
extern fn gs_term_process(t: *GsTerm, ptr: [*]const u8, len: usize) void;
extern fn gs_term_resize(t: *GsTerm, cols: u16, rows: u16) void;
extern fn gs_term_info(t: *const GsTerm, out: *Info) void;
extern fn gs_term_line(t: *const GsTerm, line: i32, out: [*]Cell, len: usize) void;
extern fn gs_term_zerowidth(t: *const GsTerm, line: i32, column: usize, out: [*]u32, len: usize) void;

/// The bits of Cell.flags (alacritty's, which the shim asserts, and `extra`).
pub const flag = struct {
    pub const inverse: u16 = 1 << 0;
    pub const bold: u16 = 1 << 1;
    pub const italic: u16 = 1 << 2;
    pub const underline: u16 = 1 << 3;
    pub const wrapline: u16 = 1 << 4;
    pub const wide_char_spacer: u16 = 1 << 6;
    pub const dim: u16 = 1 << 7;
    pub const hidden: u16 = 1 << 8;
    pub const strikeout: u16 = 1 << 9;
    pub const leading_wide_char_spacer: u16 = 1 << 10;
    pub const double_underline: u16 = 1 << 11;
    pub const undercurl: u16 = 1 << 12;
    pub const dotted_underline: u16 = 1 << 13;
    pub const dashed_underline: u16 = 1 << 14;
    /// The shim's own: the cell has zero-width characters, an underline color or a link.
    pub const extra: u16 = 1 << 15;
};

/// The bits of Info.mode.
pub const mode = struct {
    pub const app_cursor: u32 = 1 << 0;
    pub const app_keypad: u32 = 1 << 1;
    pub const insert: u32 = 1 << 2;
    pub const origin: u32 = 1 << 3;
    pub const mouse_report_click: u32 = 1 << 4;
    pub const mouse_drag: u32 = 1 << 5;
    pub const mouse_motion: u32 = 1 << 6;
    pub const focus_in_out: u32 = 1 << 7;
    pub const utf8_mouse: u32 = 1 << 8;
    pub const sgr_mouse: u32 = 1 << 9;
    pub const bracketed_paste: u32 = 1 << 10;
    pub const line_wrap: u32 = 1 << 11;
    pub const show_cursor: u32 = 1 << 12;
    pub const alt_screen: u32 = 1 << 13;
};

/// A color: the kind in the top byte (named_kind, indexed_kind, rgb_kind), the value in the rest.
pub const color = struct {
    pub const named_kind = 0;
    pub const indexed_kind = 1;
    pub const rgb_kind = 2;
    pub const foreground: u32 = 256;
    pub const background: u32 = 257;
    pub const dim_black: u32 = 259;
    pub const dim_white: u32 = 266;
};

pub const Cell = extern struct {
    c: u32,
    fg: u32,
    bg: u32,
    flags: u16,
    zerowidth: u16,
};

pub const Info = extern struct {
    cols: u32,
    rows: u32,
    history: u32,
    mode: u32,
    cursor_line: i32,
    cursor_column: u32,
};

pub const Term = struct {
    ptr: *GsTerm,

    pub fn init(cols: u16, rows: u16, scrollback: usize, write: Write, ctx: ?*anyopaque) Term {
        return .{ .ptr = gs_term_new(cols, rows, scrollback, write, ctx) };
    }

    pub fn deinit(t: Term) void {
        gs_term_free(t.ptr);
    }

    pub fn process(t: Term, bytes: []const u8) void {
        gs_term_process(t.ptr, bytes.ptr, bytes.len);
    }

    pub fn resize(t: Term, cols: u16, rows: u16) void {
        gs_term_resize(t.ptr, cols, rows);
    }

    pub fn info(t: Term) Info {
        var out: Info = undefined;
        gs_term_info(t.ptr, &out);
        return out;
    }

    /// The cells of line `y` (0 is the first of the screen, those above it negative); `cells` is as long as the columns.
    pub fn line(t: Term, y: i32, cells: []Cell) void {
        gs_term_line(t.ptr, y, cells.ptr, cells.len);
    }

    pub fn zerowidth(t: Term, y: i32, x: usize, out: []u32) void {
        gs_term_zerowidth(t.ptr, y, x, out.ptr, out.len);
    }
};
