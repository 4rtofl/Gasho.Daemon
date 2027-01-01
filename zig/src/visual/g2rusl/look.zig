// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Looks at a drawing's words as they are placed (g2rusl/src/look.rs): whether they can be read. The app's fonts are
//! not known here, so the width of a letter is a guess, and all of it is only warned of.

const std = @import("std");
const Allocator = std.mem.Allocator;
const diagnostic = @import("diagnostic.zig");
const format = @import("format.zig");
const libm = @import("libm.zig");
const number = @import("number.zig");
const txt = @import("text.zig");
const tree = @import("tree.zig");
const Span = @import("syntax.zig").Span;
const Problem = diagnostic.Problem;

/// How wide a letter is, of its size: one of two columns, and one of one.
const WIDE: f64 = 1.0;
const NARROW: f64 = 0.58;
/// The width of the narrowest screen a drawing is shown in, and the smallest letters that are read there.
const SCREEN: f64 = 340.0;
const SMALLEST: f64 = 9.0;
/// The size of a Tag's words, what is around them, and its height.
const TAG_SIZE: f64 = 11.0;
const TAG_AROUND: f64 = 14.0;
const TAG_HEIGHT: f64 = 20.0;

/// The characters of a drawing's words a warning has: which ones they are is enough.
const QUOTED: usize = 40;

const Rgb = [3]u8;

pub const Seen = std.AutoHashMapUnmanaged(struct { u8, u32, u32 }, void);

/// Adds what is hard to read in the drawings of `shown`. `when` says with what values it is so; a place is warned of
/// once (`seen`). `a` is for the work and what `seen` keeps.
pub fn look(a: Allocator, shown: tree.Tree, when: []const u8, seen: *Seen, problems: *diagnostic.Problems) Allocator.Error!void {
    const theme = shown.theme();
    for (shown.nodes) |node| {
        if (node.part != .canvas) continue;
        const canvas = node.part.canvas;
        var looker: Looker = .{ .a = a, .theme = theme, .width = canvas.width, .height = canvas.height, .when = when, .seen = seen, .problems = problems };
        try looker.shapes(canvas.shapes, .{ .x = 0.0, .y = 0.0, .scale = 1.0, .angle = 0.0, .opacity = 1.0 });
    }
}

/// Where a group puts what it holds.
const Frame = struct {
    x: f64,
    y: f64,
    scale: f64,
    /// In radians.
    angle: f64,
    opacity: f64,

    fn place(f: Frame, x: f64, y: f64) [2]f64 {
        const sin = libm.sin(f.angle);
        const cos = libm.cos(f.angle);
        return .{ f.x + f.scale * (x * cos - y * sin), f.y + f.scale * (x * sin + y * cos) };
    }
};

/// A shape that is filled: its middle, half its width and height, and its color.
const Floor = struct { at: [2]f64, half: [2]f64, color: Rgb };

const Placed = struct { text: []const u8, left: f64, right: f64, top: f64, bottom: f64 };

fn blend(under: Rgb, over: Rgb, opacity: f64) Rgb {
    var out: Rgb = undefined;
    for (&out, under, over) |*o, u, v| {
        o.* = @intFromFloat(std.math.clamp(@round(@as(f64, @floatFromInt(u)) * (1.0 - opacity) + @as(f64, @floatFromInt(v)) * opacity), 0.0, 255.0));
    }
    return out;
}

fn light(c: Rgb) f64 {
    var parts: [3]f64 = undefined;
    for (&parts, c) |*p, b| {
        const v = @as(f64, @floatFromInt(b)) / 255.0;
        p.* = if (v <= 0.03928) v / 12.92 else libm.pow((v + 0.055) / 1.055, 2.4);
    }
    return 0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2];
}

/// WCAG's contrast of two colors: 1 to 21.
fn contrast(x: Rgb, y: Rgb) f64 {
    const a = light(x);
    const b = light(y);
    return (@max(a, b) + 0.05) / (@min(a, b) + 0.05);
}

fn widthOf(text: []const u8, size: f64) f64 {
    var sum: f64 = 0;
    var it = txt.chars(text);
    while (it.next()) |c| sum += if (txt.wide(c)) WIDE else NARROW;
    return sum * size;
}

const Box = struct { left: f64, middle: f64, wide: f64, high: f64 };

const Looker = struct {
    a: Allocator,
    theme: tree.Theme,
    width: f64,
    height: f64,
    when: []const u8,
    floors: std.ArrayList(Floor) = .empty,
    boxes: std.ArrayList(Placed) = .empty,
    seen: *Seen,
    problems: *diagnostic.Problems,

    fn print(l: *Looker, comptime fmt: []const u8, args: anytype) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(l.a, fmt, args);
    }

    fn say(l: *Looker, comptime code: *const [3]u8, at: Span, message: []const u8, hint: []const u8) Allocator.Error!void {
        if ((try l.seen.getOrPut(l.a, .{ code[2], at.at, at.len })).found_existing) return;
        try l.problems.push(Problem.warning(code, at, message, hint));
    }

    fn under(l: *const Looker, x: f64, y: f64) Rgb {
        var i = l.floors.items.len;
        while (i > 0) {
            i -= 1;
            const f = l.floors.items[i];
            if (@abs(x - f.at[0]) <= f.half[0] and @abs(y - f.at[1]) <= f.half[1]) return f.color;
        }
        return l.theme.colors()[0];
    }

    fn shapes(l: *Looker, all: []const tree.Shape, frame: Frame) Allocator.Error!void {
        for (all) |shape| {
            const opacity = frame.opacity * shape.opacity;
            if (opacity <= 0.0) continue;
            switch (shape.form) {
                .group => |g| {
                    const p = frame.place(g.x, g.y);
                    const angle = frame.angle + shape.rotate * (std.math.pi / 180.0);
                    try l.shapes(g.shapes, .{ .x = p[0], .y = p[1], .scale = frame.scale * g.scale, .angle = angle, .opacity = opacity });
                },
                .circle => |c| try l.floor(frame, .{ c.x, c.y }, .{ c.r, c.ry }, c.paint.fill, opacity),
                .rect => |r| {
                    const half = [2]f64{ r.w / 2.0, r.h / 2.0 };
                    try l.floor(frame, .{ r.x + half[0], r.y + half[1] }, half, r.paint.fill, opacity);
                },
                .label => |b| {
                    const size = b.size * @abs(frame.scale);
                    const wide = widthOf(b.text, size);
                    const p = frame.place(b.x, b.y);
                    const left = switch (b.@"align") {
                        .start => p[0],
                        .center => p[0] - wide / 2.0,
                        .end => p[0] - wide,
                    };
                    try l.words(shape.at, b.text, size, .{ .left = left, .middle = p[1], .wide = wide, .high = size * 1.2 });
                    try l.color(shape.at, b.text, b.fill, opacity, .{ left + wide / 2.0, p[1] });
                },
                .tag => |t| {
                    const wide = widthOf(t.text, TAG_SIZE * @abs(frame.scale)) + TAG_AROUND;
                    const p = frame.place(t.x, t.y);
                    try l.words(shape.at, t.text, TAG_SIZE * @abs(frame.scale), .{ .left = p[0] - wide / 2.0, .middle = p[1], .wide = wide, .high = TAG_HEIGHT });
                },
                .path, .line => {},
            }
        }
    }

    fn floor(l: *Looker, frame: Frame, middle: [2]f64, half: [2]f64, fill: tree.Color, opacity: f64) Allocator.Error!void {
        const own = fill.rgbOn(l.theme) orelse return;
        const at = frame.place(middle[0], middle[1]);
        const scale = @abs(frame.scale);
        const c = blend(l.under(at[0], at[1]), own, opacity);
        try l.floors.append(l.a, .{ .at = at, .half = .{ half[0] * scale, half[1] * scale }, .color = c });
    }

    /// Words of `size` in a box: its left, its middle, its width and its height.
    fn words(l: *Looker, at: Span, text: []const u8, size: f64, box: Box) Allocator.Error!void {
        if (text.len == 0) return;
        const quoted = try txt.clipped(l.a, text, QUOTED);
        const new: Placed = .{
            .text = text,
            .left = box.left,
            .right = box.left + box.wide,
            .top = box.middle - box.high / 2.0,
            .bottom = box.middle + box.high / 2.0,
        };
        if (new.left < -1.0 or new.right > l.width + 1.0 or new.top < -1.0 or new.bottom > l.height + 1.0) {
            const message = try l.print("「{s}」が絵の外にはみ出します（{s}）。", .{ quoted, l.when });
            const hint = try l.print("絵は {s}×{s} です。中に寄せるか、size を小さくします", .{ try number.display(l.a, l.width), try number.display(l.a, l.height) });
            try l.say("D13", at, message, hint);
        }
        const shown = size * @min(SCREEN / l.width, 1.0);
        if (shown < SMALLEST) {
            const message = try l.print("「{s}」は、幅の狭い画面で文字が小さすぎます（{s}px）。", .{ quoted, try format.fixed1(l.a, shown) });
            try l.say("D15", at, message, "Canvas の width を 400 前後にするか、size を上げます");
        }
        for (l.boxes.items) |other| {
            if (@min(new.right, other.right) - @max(new.left, other.left) > 2.0 and @min(new.bottom, other.bottom) - @max(new.top, other.top) > 2.0) {
                const message = try l.print("「{s}」と「{s}」が重なります（{s}）。", .{ quoted, try txt.clipped(l.a, other.text, QUOTED), l.when });
                try l.say("D14", at, message, "どちらかの x か y をずらします");
                break;
            }
        }
        try l.boxes.append(l.a, new);
    }

    fn color(l: *Looker, at: Span, text: []const u8, fill: tree.Color, opacity: f64, middle: [2]f64) Allocator.Error!void {
        const own = fill.rgbOn(l.theme) orelse return;
        if (text.len == 0) return;
        const below = l.under(middle[0], middle[1]);
        // What is let through is meant to be quiet, but not to be gone.
        const least: f64 = if (opacity < 1.0) 1.4 else 3.0;
        if (contrast(blend(below, own, opacity), below) >= least) return;
        const roles = l.theme.colors();
        const hint: []const u8 = if (contrast(roles[0], below) > contrast(roles[1], below)) "fill=\"bg\" にします" else "fill=\"ink\" にします";
        const quoted = try txt.clipped(l.a, text, QUOTED);
        const message = try l.print("「{s}」の色が、下の色（#{x:0>2}{x:0>2}{x:0>2}）と近くて読みにくいです（{s}）。", .{ quoted, below[0], below[1], below[2], l.when });
        try l.say("D12", at, message, hint);
    }
};

test "contrasts" {
    try std.testing.expectEqual(@as(f64, 21.0), contrast(.{ 0, 0, 0 }, .{ 255, 255, 255 }));
    try std.testing.expectEqual(@as(f64, 1.0), contrast(.{ 9, 8, 7 }, .{ 9, 8, 7 }));
    try std.testing.expectEqual(Rgb{ 128, 0, 50 }, blend(.{ 0, 0, 0 }, .{ 255, 0, 100 }, 0.5));
}
