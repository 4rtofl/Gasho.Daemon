// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A tree in words (g2rusl/src/words.rs): for a terminal, for a screen that cannot draw it, for reading aloud and for
//! copying. It says what the tree says, with the same values.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const draw = @import("draw.zig");
const format = @import("format.zig");
const tree = @import("tree.zig");
const Scalar = @import("value.zig").Scalar;

/// The points of a series, and the rows of a figure, that are written.
const POINTS: usize = 40;
const ROWS: usize = 50;

/// The tree in words, a line for each thing, indented by two spaces for what is in another. The text, and all that is
/// made on the way, is in `a` (an arena).
pub fn describe(a: Allocator, t: tree.Tree) Allocator.Error![]const u8 {
    var w: Writer = .{ .a = a, .tree = t };
    if (t.nodes.len > 0) try w.node(@intCast(t.nodes.len - 1), 0);
    return std.mem.join(a, "\n", w.out.items);
}

const Writer = struct {
    a: Allocator,
    tree: tree.Tree,
    out: std.ArrayList([]const u8) = .empty,

    fn print(w: *Writer, comptime fmt: []const u8, args: anytype) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(w.a, fmt, args);
    }

    fn join(w: *Writer, sep: []const u8, all: []const []const u8) Allocator.Error![]const u8 {
        return std.mem.join(w.a, sep, all);
    }

    fn scalar(w: *Writer, v: Scalar) Allocator.Error![]const u8 {
        return switch (v) {
            .none => format.NOTHING,
            .flag => |b| if (b) "はい" else "いいえ",
            .number => |n| format.plain(w.a, n),
            .text => |t| t,
        };
    }

    /// `before`, `text` and `after`, or nothing where there is no text.
    fn also(w: *Writer, text: ?[]const u8, before: []const u8, after: []const u8) Allocator.Error![]const u8 {
        const t = text orelse return "";
        return std.mem.concat(w.a, u8, &.{ before, t, after });
    }

    fn guess(assumed: bool) []const u8 {
        return if (assumed) "（仮）" else "";
    }

    fn omission(w: *Writer, omitted: usize) Allocator.Error![]const u8 {
        if (omitted == 0) return "";
        return w.print("（{s}）", .{try draw.leftOut(w.a, omitted)});
    }

    fn option(w: *Writer, o: tree.Choosable) Allocator.Error![]const u8 {
        const badge = try w.also(o.badge, "［", "］");
        const note = try w.also(o.note, "：", "");
        return w.print("{s}{s}{s}", .{ o.label, badge, note });
    }

    fn line(w: *Writer, depth: usize, text: []const u8) Allocator.Error!void {
        var rest = text;
        while (rest.len > 0) {
            var one: []const u8 = undefined;
            if (std.mem.indexOfScalar(u8, rest, '\n')) |i| {
                one = rest[0..i];
                if (one.len > 0 and one[one.len - 1] == '\r') one = one[0 .. one.len - 1];
                rest = rest[i + 1 ..];
            } else {
                one = rest;
                rest = "";
            }
            if (one.len == 0) continue;
            const out = try w.a.alloc(u8, depth * 2 + one.len);
            @memset(out[0 .. depth * 2], ' ');
            @memcpy(out[depth * 2 ..], one);
            try w.out.append(w.a, out);
        }
    }

    fn nodes(w: *Writer, ids: []const tree.NodeId, depth: usize) Allocator.Error!void {
        for (ids) |id| try w.node(id, depth);
    }

    fn node(w: *Writer, id: tree.NodeId, depth: usize) Allocator.Error!void {
        const n = w.tree.node(id) orelse return;
        if (try w.short(&n.part)) |s| return w.line(depth, s);
        switch (n.part) {
            .card => |p| {
                try w.line(depth, p.title);
                try w.line(depth, p.caption orelse "");
                try w.nodes(p.children, depth);
                try w.line(depth, try w.also(p.source, "出どころ：", ""));
            },
            .stack => |p| try w.nodes(p.children, depth),
            .section => |p| {
                try w.line(depth, try w.print("■ {s}", .{p.title}));
                try w.nodes(p.children, depth + 1);
            },
            .disclosure => |p| {
                try w.line(depth, p.summary);
                try w.nodes(p.children, depth + 1);
            },
            .rows => |p| try w.nodes(p.children, depth),
            .row => |p| {
                var text: std.ArrayList(u8) = .empty;
                try text.print(w.a, "・{s}{s}", .{ p.title, try w.also(p.subtitle, "（", "）") });
                var left: std.ArrayList(tree.NodeId) = .empty;
                for (p.trailing) |child| {
                    const s = if (w.tree.node(child)) |x| try w.short(&x.part) else null;
                    if (s) |v| try text.print(w.a, " {s}", .{v}) else try left.append(w.a, child);
                }
                try w.line(depth, text.items);
                try w.nodes(left.items, depth + 1);
            },
            .select, .choice => |p| try w.choices(p, depth),
            .checklist => |p| {
                try w.line(depth, p.label);
                for (p.options) |o| {
                    var mark: []const u8 = " ";
                    for (p.value) |v| if (v.eql(o.value)) {
                        mark = "x";
                        break;
                    };
                    try w.line(depth + 1, try w.print("[{s}] {s}", .{ mark, try w.option(o) }));
                }
                try w.leftOut(p.omitted, depth + 1);
            },
            .plot => |p| {
                try w.line(depth, try w.print("［図：{s}］{s}", .{ p.label, try w.omission(p.omitted) }));
                for (p.series, 0..) |s, i| try w.series(s, i, p.unit, depth + 1);
            },
            .figure => |j| try w.figure(j, depth),
            else => {},
        }
    }

    fn leftOut(w: *Writer, omitted: usize, depth: usize) Allocator.Error!void {
        if (omitted > 0) try w.line(depth, try w.print("・{s}", .{try draw.leftOut(w.a, omitted)}));
    }

    fn choices(w: *Writer, p: tree.Choices, depth: usize) Allocator.Error!void {
        try w.line(depth, try w.print("{s}（返事に書いてください）{s}", .{ p.label, guess(p.assumed) }));
        for (p.options) |o| {
            const now: []const u8 = if (p.other == null and o.value.eql(p.value)) "（今の選択）" else "";
            try w.line(depth + 1, try w.print("・{s}{s}", .{ try w.option(o), now }));
        }
        try w.leftOut(p.omitted, depth + 1);
        if (p.other) |other| {
            try w.line(depth + 1, try w.print("・その他：{s}（今の選択）", .{other}));
        } else if (p.takes_other) {
            try w.line(depth + 1, "・その他");
        }
    }

    fn series(w: *Writer, s: tree.Series, index: usize, unit: ?[]const u8, depth: usize) Allocator.Error!void {
        var points: std.ArrayList([]const u8) = .empty;
        for (s.points[0..@min(s.points.len, POINTS)]) |p| {
            const y: []const u8 = if (p.y) |v| try format.plain(w.a, v) else format.NOTHING;
            try points.append(w.a, try w.print("{s}={s}", .{ try w.scalar(p.x), y }));
        }
        const label = s.label orelse try w.print("系列 {d}", .{index + 1});
        const u = try w.also(unit, "（", "）");
        const left = try w.omission(s.points.len -| POINTS);
        try w.line(depth, try w.print("{s}：{s}{s}{s}", .{ label, try w.join("、", points.items), left, u }));
    }

    fn textOf(j: json.Value, name: []const u8) ?[]const u8 {
        const v = j.get(name) orelse return null;
        return if (v == .string) v.string else null;
    }

    /// A figure's title and what it holds, one line for each.
    fn figure(w: *Writer, j: json.Value, depth: usize) Allocator.Error!void {
        try w.line(depth, textOf(j, "title") orelse textOf(j, "component") orelse "");
        try w.line(depth, textOf(j, "caption") orelse "");
        const rows: ?[]const json.Value = for ([_][]const u8{ "stats", "data", "stages", "periods", "bars", "days", "rows", "channels" }) |name| {
            const v = j.get(name) orelse continue;
            if (v == .array) break v.array.items;
        } else null;
        if (rows) |all| {
            // A column that is there twice says nothing more, and would copy its cells once more.
            var seen: std.StringHashMapUnmanaged(void) = .empty;
            var columns: std.ArrayList([]const u8) = .empty;
            if (j.get("columns")) |c| {
                if (c == .array) for (c.array.items) |x| {
                    const key = textOf(x, "key") orelse continue;
                    if (!(try seen.getOrPut(w.a, key)).found_existing) try columns.append(w.a, key);
                };
            }
            for (all[0..@min(all.len, ROWS)]) |row| try w.line(depth + 1, try w.figureRow(row, columns.items));
            try w.leftOut(all.len -| ROWS, depth + 1);
        }
        try w.line(depth, try w.also(textOf(j, "source"), "出どころ：", ""));
    }

    fn figureRow(w: *Writer, row: json.Value, columns: []const []const u8) Allocator.Error![]const u8 {
        if (row != .object) return w.figureValue(row);
        const fields = row.object;
        var shown: std.ArrayList([]const u8) = .empty;
        if (columns.len > 0) {
            for (columns) |c| {
                try shown.append(w.a, if (fields.get(c)) |v| try w.figureValue(v) else format.NOTHING);
            }
            return w.join("｜", shown.items);
        }
        // The order of JSON's fields says nothing: its name first, and the rest by theirs.
        const names = try w.a.dupe([]const u8, fields.keys());
        std.sort.block([]const u8, names, {}, struct {
            fn named(n: []const u8) bool {
                for ([_][]const u8{ "label", "name", "date", "time" }) |x| if (std.mem.eql(u8, n, x)) return true;
                return false;
            }
            fn less(_: void, a: []const u8, b: []const u8) bool {
                if (named(a) != named(b)) return named(a);
                return std.mem.lessThan(u8, a, b);
            }
        }.less);
        for (names) |n| try shown.append(w.a, try w.figureValue(fields.get(n).?));
        return w.join("｜", shown.items);
    }

    fn figureValue(w: *Writer, v: json.Value) Allocator.Error![]const u8 {
        switch (v) {
            .null => return format.NOTHING,
            .bool => |b| return w.scalar(.{ .flag = b }),
            .int => |i| return format.plain(w.a, @floatFromInt(i)),
            .uint => |u| return format.plain(w.a, @floatFromInt(u)),
            .float => |f| return format.plain(w.a, f),
            .string => |t| return t,
            .array => |items| {
                var out: std.ArrayList([]const u8) = .empty;
                for (items.items) |i| try out.append(w.a, try w.figureValue(i));
                return w.join(" ", out.items);
            },
            .object => return w.figureRow(v, &.{}),
        }
    }

    /// The words in a drawing, in order.
    fn shapeWords(w: *Writer, shapes: []const tree.Shape, out: *std.ArrayList([]const u8)) Allocator.Error!void {
        for (shapes) |shape| {
            switch (shape.form) {
                .group => |g| try w.shapeWords(g.shapes, out),
                .label => |l| if (l.text.len > 0) try out.append(w.a, l.text),
                .tag => |l| if (l.text.len > 0) try out.append(w.a, l.text),
                else => {},
            }
        }
    }

    fn solidWords(w: *Writer, solids: []const tree.Solid, out: *std.ArrayList([]const u8)) Allocator.Error!void {
        for (solids) |solid| {
            switch (solid.form) {
                .body => |b| try w.solidWords(b.solids, out),
                .mark => |m| if (m.text.len > 0) try out.append(w.a, m.text),
                else => {},
            }
        }
    }

    fn picture(w: *Writer, what: []const u8, label: []const u8, all: []const []const u8, omitted: usize) Allocator.Error![]const u8 {
        const said = if (all.len == 0) "" else try w.print(" 文字：{s}", .{try w.join("、", all)});
        return w.print("［{s}：{s}］{s}{s}", .{ what, label, said, try w.omission(omitted) });
    }

    /// A part that is one thing, in words; none for what holds more. A button's is empty: words cannot be pressed.
    fn short(w: *Writer, part: *const tree.Part) Allocator.Error!?[]const u8 {
        switch (part.*) {
            .text => |p| return p.text,
            .value => |p| return try w.print("{s}：{s}{s}", .{ p.label, p.text, try w.also(p.note, "（", "）") }),
            .badge => |p| return try w.print("［{s}］", .{p.label}),
            .callout => |p| return try w.print("{s}{s}", .{ try w.also(p.title, "", "："), p.body }),
            .progress => |p| {
                const done = if (p.value) |v|
                    try w.print("{s}%", .{try format.plain(w.a, format.round(v * 100.0, 1.0))})
                else
                    "進行中";
                return try w.print("{s}：{s}", .{ p.label, done });
            },
            .code => |p| return p.text,
            .diff => |p| return p.text,
            .time => |p| return p.at,
            .link => |p| return try w.print("{s}（{s}）", .{ p.label, p.url }),
            .slider => |p| return try w.print("{s}：{s}{s}{s}", .{ p.label, try format.plain(w.a, p.value), try w.also(p.unit, " ", ""), guess(p.assumed) }),
            .field => |p| {
                const v = if (p.value.len == 0) "（空）" else p.value;
                return try w.print("{s}：{s}{s}", .{ p.label, v, guess(p.assumed) });
            },
            .segment => |p| {
                var all: std.ArrayList([]const u8) = .empty;
                for (p.options) |o| {
                    try all.append(w.a, if (o.value.eql(p.value)) try w.print("［{s}］", .{o.label}) else o.label);
                }
                return try w.print("{s}：{s}{s}{s}", .{ p.label, try w.join(" ", all.items), try w.omission(p.omitted), guess(p.assumed) });
            },
            .checkbox => |p| return try w.print("[{s}] {s}", .{ if (p.checked) "x" else " ", p.label }),
            .step => |p| {
                const min = try format.plain(w.a, p.min);
                const max = try format.plain(w.a, p.max);
                return try w.print("{s}：{s}{s}（{s}〜{s}）", .{ p.label, try format.plain(w.a, p.value), try w.also(p.unit, " ", ""), min, max });
            },
            .play => |p| return try w.print("{s}：{s}", .{ p.label, if (p.on) "動いている" else "止まっている" }),
            .canvas => |p| {
                var all: std.ArrayList([]const u8) = .empty;
                try w.shapeWords(p.shapes, &all);
                return try w.picture("絵", p.label, all.items, p.omitted);
            },
            .scene => |p| {
                var all: std.ArrayList([]const u8) = .empty;
                try w.solidWords(p.solids, &all);
                return try w.picture("立体", p.label, all.items, p.omitted);
            },
            .sound => |p| {
                const repeats: []const u8 = if (p.repeats) "、くり返し" else "";
                return try w.print("♪ {s}（{d} 音{s}）{s}", .{ p.label, p.notes.len, repeats, try w.omission(p.omitted) });
            },
            .divider, .send, .reset => return "",
            .card, .stack, .section, .disclosure, .rows, .row, .select, .choice, .checklist, .plot, .figure => return null,
        }
    }
};
