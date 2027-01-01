// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tree of a screen (g2rusl/src/tree.rs): a flat list of nodes. The last is the root; a part holds only nodes before
//! it, each held once. What a node says is settled: numbers are finite, words are in their final form, and defaults are
//! filled in. `toJson` writes it as serde does.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const format = @import("format.zig");
const libm = @import("libm.zig");
const value = @import("value.zig");
const Value = value.Value;
const Scalar = value.Scalar;
const Span = @import("syntax.zig").Span;

/// Where the children of a stack are, across it.
pub const Align = enum { start, center, end, stretch };
/// The side of a label its x is.
pub const Anchor = enum { start, center, end };
pub const Direction = enum { column, row };
pub const FieldKind = enum { text, multiline, number };
pub const Gap = enum { none, small, medium, large };
/// The style of a text.
pub const Look = enum { normal, muted, strong, small, heading };
pub const SendStyle = enum { primary, secondary };
pub const SeriesKind = enum {
    line,
    area,
    bar,
    /// Bars that lie down.
    row,
};
/// The ground of a card with a drawing, a scene, a plot or a sound.
pub const Theme = enum {
    ink,
    ocean,
    rose,
    violet,
    forest,
    amber,
    paper,

    /// The ground, ink, soft, faint and accent.
    pub fn colors(t: Theme) [5][3]u8 {
        const all: [5]u32 = switch (t) {
            .ink => .{ 0x0a0a0a, 0xfafafa, 0xa1a1a1, 0x3a3a3a, 0x7cb7ff },
            .ocean => .{ 0x0b5fd9, 0xffffff, 0xd3e4ff, 0x4b8bea, 0xffe59a },
            .rose => .{ 0xf1dcdb, 0x23402f, 0x4d6656, 0xd3bab8, 0xa83a3a },
            .violet => .{ 0x7a35e8, 0xffffff, 0xeadcff, 0x9d6af2, 0xffe59a },
            .forest => .{ 0x12382b, 0xf0f7ea, 0xa9c7b4, 0x2f5a49, 0xffb86b },
            .amber => .{ 0xf7d58a, 0x3a2606, 0x6b4a12, 0xe0b75f, 0xa8321a },
            .paper => .{ 0xf7f5f0, 0x1c1b19, 0x5d5a53, 0xd9d5cb, 0x1f5fbf },
        };
        var out: [5][3]u8 = undefined;
        for (all, &out) |n, *o| o.* = .{ @truncate(n >> 16), @truncate(n >> 8), @truncate(n) };
        return out;
    }
};
pub const TimeFormat = enum { relative, date, @"date-time", @"time-of-day" };
/// What a color means; the app has the color.
pub const Tone = enum { neutral, accent, success, warning, danger };
pub const Wave = enum { sine, triangle, square, sawtooth, noise };
pub const Weight = enum { normal, strong };

const SERIES = [6][3]u8{
    .{ 0x4f, 0x9d, 0xff },
    .{ 0x33, 0xc4, 0x8d },
    .{ 0xf5, 0xa5, 0x24 },
    .{ 0xf2, 0x64, 0x7a },
    .{ 0xa7, 0x8b, 0xfa },
    .{ 0x22, 0xb8, 0xcf },
};

/// A color of a drawing: a role, whose color is the theme's, one of the series, or its own.
pub const Color = union(enum) {
    /// Words, and what matters.
    ink,
    /// Quiet lines and words.
    soft,
    /// Faint lines.
    faint,
    accent,
    /// The ground.
    ground,
    /// c1 to c6: 0 to 5.
    series: u8,
    rgb: [3]u8,
    /// Not painted.
    none,

    /// The names; #rrggbb is one too.
    pub const NAMES: []const []const u8 = &.{ "ink", "soft", "faint", "accent", "bg", "c1", "c2", "c3", "c4", "c5", "c6", "none" };

    pub fn read(text: []const u8) ?Color {
        const words = std.StaticStringMap(Color).initComptime(.{
            .{ "ink", Color.ink },
            .{ "soft", Color.soft },
            .{ "faint", Color.faint },
            .{ "accent", Color.accent },
            .{ "bg", Color.ground },
            .{ "none", Color.none },
        });
        if (words.get(text)) |c| return c;
        if (text.len == 2 and text[0] == 'c' and text[1] >= '1' and text[1] <= '6') return .{ .series = text[1] - '1' };
        if (text.len == 7 and text[0] == '#') {
            for (text[1..]) |c| if (!std.ascii.isHex(c)) return null;
            const n = std.fmt.parseInt(u32, text[1..], 16) catch return null;
            return .{ .rgb = .{ @truncate(n >> 16), @truncate(n >> 8), @truncate(n) } };
        }
        return null;
    }

    /// Red, green and blue on a card of `theme`; null when it is not painted.
    pub fn rgbOn(c: Color, theme: Theme) ?[3]u8 {
        const roles = theme.colors();
        return switch (c) {
            .ground => roles[0],
            .ink => roles[1],
            .soft => roles[2],
            .faint => roles[3],
            .accent => roles[4],
            .series => |n| SERIES[n % SERIES.len],
            .rgb => |v| v,
            .none => null,
        };
    }

    /// As it is written; "#rrggbb" is made in `a`.
    pub fn written(c: Color, a: Allocator) Allocator.Error![]const u8 {
        return switch (c) {
            .ink => "ink",
            .soft => "soft",
            .faint => "faint",
            .accent => "accent",
            .ground => "bg",
            .none => "none",
            .series => |n| NAMES[5 + @as(usize, n)],
            .rgb => |v| std.fmt.allocPrint(a, "#{x:0>2}{x:0>2}{x:0>2}", .{ v[0], v[1], v[2] }),
        };
    }

    pub fn toJson(c: Color, a: Allocator) Allocator.Error!json.Value {
        return .{ .string = try c.written(a) };
    }

    pub fn eql(a: Color, b: Color) bool {
        return std.meta.eql(a, b);
    }
};

/// A note's height in Hz: a number of 20 to 12000, or a name (C4, F#3, Bb1; A4 is 440).
pub fn pitch(v: Value) ?f64 {
    switch (v) {
        .number => |n| return if (n >= 20 and n <= 12000) n else null,
        .text => |t| {
            if (t.len == 0) return null;
            const semitone: i32 = switch (t[0]) {
                'C' => 0,
                'D' => 2,
                'E' => 4,
                'F' => 5,
                'G' => 7,
                'A' => 9,
                'B' => 11,
                else => return null,
            };
            const rest = t[1..];
            var shift: i32 = 0;
            var octave: u8 = undefined;
            if (rest.len == 2 and rest[0] == '#') {
                shift = 1;
                octave = rest[1];
            } else if (rest.len == 2 and rest[0] == 'b') {
                shift = -1;
                octave = rest[1];
            } else if (rest.len == 1) {
                octave = rest[0];
            } else return null;
            if (octave < '0' or octave > '8') return null;
            const from_a4 = semitone + shift + (@as(i32, octave - '0') - 4) * 12 - 9;
            return 440.0 * libm.exp2(@as(f64, @floatFromInt(from_a4)) / 12.0);
        },
        else => return null,
    }
}

/// A node's place in the tree.
pub const NodeId = u32;

pub const Tree = struct {
    nodes: []const Node = &.{},

    /// The outermost node.
    pub fn root(t: Tree) ?*const Node {
        return if (t.nodes.len > 0) &t.nodes[t.nodes.len - 1] else null;
    }

    pub fn node(t: Tree, id: NodeId) ?*const Node {
        return if (id < t.nodes.len) &t.nodes[id] else null;
    }

    /// The theme of the card.
    pub fn theme(t: Tree) Theme {
        const r = t.root() orelse return .ink;
        return switch (r.part) {
            .card => |c| c.theme orelse .ink,
            else => .ink,
        };
    }

    pub fn toJson(t: Tree, a: Allocator) Allocator.Error!json.Value {
        return write(a, t);
    }
};

pub const Node = struct {
    part: Part,
    /// What it is from one tree to the next, unique in a tree: an input's is its state's name.
    key: ?[]const u8 = null,
};

pub const Part = union(enum) {
    card: Card,
    stack: Stack,
    section: Section,
    disclosure: Disclosure,
    divider,
    text: Text,
    value: Shown,
    badge: Badge,
    callout: Callout,
    progress: Progress,
    code: Code,
    diff: Diff,
    time: Time,
    link: Link,
    rows: Rows,
    row: Row,
    slider: Slider,
    field: Field,
    select: Choices,
    segment: Choices,
    choice: Choices,
    checkbox: Checkbox,
    checklist: Checklist,
    step: Step,
    play: Play,
    send: Send,
    reset: Reset,
    canvas: Canvas,
    scene: Scene,
    plot: Plot,
    sound: Sound,
    /// gasho-ui's JSON (`"v": 1`): its contents are not checked here.
    figure: json.Value,

    /// The nodes it holds, in order.
    pub fn children(p: *const Part) []const NodeId {
        return switch (p.*) {
            .card => |x| x.children,
            .stack => |x| x.children,
            .section => |x| x.children,
            .disclosure => |x| x.children,
            .rows => |x| x.children,
            .row => |x| x.trailing,
            else => &.{},
        };
    }
};

/// The root of a card.
pub const Card = struct {
    title: []const u8,
    caption: ?[]const u8,
    source: ?[]const u8,
    /// Only of a card with a drawing, a scene, a plot or a sound.
    theme: ?Theme,
    children: []const NodeId,
};
pub const Stack = struct { direction: Direction, gap: Gap, @"align": Align, spread: bool, children: []const NodeId };
pub const Section = struct { title: []const u8, children: []const NodeId };
/// `open` is how it is first.
pub const Disclosure = struct { summary: []const u8, open: bool, children: []const NodeId };
pub const Text = struct { text: []const u8, style: Look, tone: Tone };
/// A value with its name.
pub const Shown = struct {
    label: []const u8,
    /// The whole of it, as it is written.
    text: []const u8,
    /// The same with its units apart.
    pieces: []const format.Piece,
    /// The number, to move from one to the next.
    number: ?f64,
    format: ?format.Format,
    tone: Tone,
    note: ?[]const u8,
};
pub const Badge = struct { label: []const u8, tone: Tone, icon: ?[]const u8 };
pub const Callout = struct { tone: Tone, title: ?[]const u8, body: []const u8 };
pub const Progress = struct {
    label: []const u8,
    /// 0 to 1; null while how far it is is not known.
    value: ?f64,
};
pub const Code = struct { text: []const u8, language: ?[]const u8 };
pub const Diff = struct { text: []const u8 };
/// `at` is as the text says it.
pub const Time = struct { at: []const u8, format: TimeFormat };
/// `url` starts with https://.
pub const Link = struct { label: []const u8, url: []const u8 };
pub const Rows = struct { children: []const NodeId };
pub const Row = struct { title: []const u8, subtitle: ?[]const u8, icon: ?[]const u8, trailing: []const NodeId };
/// `assumed`: the value is a guess the person has not touched.
pub const Slider = struct {
    name: []const u8,
    label: []const u8,
    min: f64,
    max: f64,
    step: f64,
    unit: ?[]const u8,
    value: f64,
    assumed: bool,
};
pub const Field = struct {
    name: []const u8,
    label: []const u8,
    kind: FieldKind,
    value: []const u8,
    placeholder: ?[]const u8,
    assumed: bool,
};
/// A Select, a Segment or a Choice.
pub const Choices = struct {
    name: []const u8,
    label: []const u8,
    options: []const Choosable,
    value: Scalar,
    /// Of a Choice of texts: 「その他」 is offered.
    takes_other: bool,
    /// The value is what the person wrote for 「その他」.
    other: ?[]const u8,
    assumed: bool,
    /// How many options are left out.
    omitted: usize,
};
pub const Choosable = struct {
    value: Scalar,
    label: []const u8,
    note: ?[]const u8,
    badge: ?[]const u8,
    tone: ?Tone,
    color: ?Color,
};
pub const Checkbox = struct { name: []const u8, label: []const u8, checked: bool, @"switch": bool };
pub const Checklist = struct {
    name: []const u8,
    label: []const u8,
    options: []const Choosable,
    /// What is checked.
    value: []const Scalar,
    omitted: usize,
};
pub const Step = struct { name: []const u8, label: []const u8, min: f64, max: f64, unit: ?[]const u8, value: f64 };
pub const Play = struct { name: []const u8, label: []const u8, on: bool };
/// Sends `text` as the person's words.
pub const Send = struct { label: []const u8, text: []const u8, style: SendStyle, enabled: bool, starts: bool };
/// `enabled`: a value is not its first one.
pub const Reset = struct { label: []const u8, enabled: bool };
pub const Canvas = struct {
    width: f64,
    height: f64,
    label: []const u8,
    /// The later ones over the earlier.
    shapes: []const Shape,
    omitted: usize,
};
/// What is pressed: the state's name and the value it takes. `on`: it has the value.
pub const Press = struct { name: []const u8, value: Scalar, on: bool };
pub const Paint = struct { fill: Color, stroke: Color, width: f64, dash: []const f64 };
pub const Point = struct { x: f64, y: f64 };
/// `size` is what the width holds; x is to the right, y up and z to the front. Angles are in degrees.
pub const Scene = struct {
    width: f64,
    height: f64,
    size: f64,
    yaw: f64,
    pitch: f64,
    label: []const u8,
    solids: []const Solid,
    omitted: usize,
};
pub const Plot = struct {
    height: f64,
    min: ?f64,
    max: ?f64,
    unit: ?[]const u8,
    label: []const u8,
    series: []const Series,
    omitted: usize,
};
pub const Series = struct { kind: SeriesKind, color: Color, dash: bool, label: ?[]const u8, points: []const PlotPoint };
/// `y` is absent where there is no value.
pub const PlotPoint = struct { x: Scalar, y: ?f64 };
pub const Sound = struct {
    name: []const u8,
    label: []const u8,
    on: bool,
    /// "loop" in JSON.
    repeats: bool,
    /// In seconds; where it is repeated from.
    length: ?f64,
    notes: []const Note,
    omitted: usize,
};
/// `at` and `length` are in seconds, `pitch` in Hz, `volume` 0 to 1.
pub const Note = struct { pitch: f64, at: f64, length: f64, wave: Wave, volume: f64, fade: bool };

/// A shape of a drawing. x is to the right and y down; angles are in degrees, clockwise.
pub const Shape = struct {
    form: Form,
    /// Around its own middle; of a group, around its x and y.
    rotate: f64,
    opacity: f64,
    press: ?Press,
    /// Where it is written.
    at: Span,
};

pub const Form = union(enum) {
    group: struct { x: f64, y: f64, scale: f64, shapes: []const Shape },
    /// Either `d`, a path as SVG writes it, or `points`, moved by x and y.
    path: struct { d: ?[]const u8, points: []const Point, close: bool, x: f64, y: f64, paint: Paint },
    line: struct { x1: f64, y1: f64, x2: f64, y2: f64, arrow: bool, paint: Paint },
    /// An ellipse where `ry` is not `r`.
    circle: struct { x: f64, y: f64, r: f64, ry: f64, paint: Paint },
    rect: struct { x: f64, y: f64, w: f64, h: f64, radius: f64, paint: Paint },
    /// `y` is the middle of the words.
    label: struct { x: f64, y: f64, size: f64, @"align": Anchor, weight: Weight, fill: Color, text: []const u8 },
    /// A small mark with words in it, x and y its middle.
    tag: struct { x: f64, y: f64, text: []const u8 },
};

/// A solid of a scene.
pub const Solid = struct {
    form: Body,
    opacity: f64,
    press: ?Press,
};

pub const Body = union(enum) {
    /// Turned around z, then x, then y.
    body: struct { x: f64, y: f64, z: f64, turn_x: f64, turn_y: f64, turn_z: f64, scale: f64, solids: []const Solid },
    sphere: struct { x: f64, y: f64, z: f64, r: f64, color: Color },
    box: struct { x: f64, y: f64, z: f64, w: f64, h: f64, d: f64, color: Color },
    /// From one point to the other, `r` wide at the first and `r2` at the second.
    tube: struct { x1: f64, y1: f64, z1: f64, x2: f64, y2: f64, z2: f64, r: f64, r2: f64, color: Color },
    /// Rows from the back to the front, each of heights from the left to the right, all of one length.
    surface: struct { heights: []const []const f64, w: f64, d: f64, x: f64, y: f64, z: f64, color: Color, color2: Color },
    mark: struct { x: f64, y: f64, z: f64, text: []const u8 },
};

// ---- JSON -----------------------------------------------------------------------------------------------------------

fn camel(comptime name: []const u8) []const u8 {
    comptime {
        var out: []const u8 = "";
        var up = false;
        for (name) |c| {
            if (c == '_') {
                up = true;
                continue;
            }
            out = out ++ &[_]u8{if (up) std.ascii.toUpper(c) else c};
            up = false;
        }
        return out;
    }
}

/// A value of the tree as serde writes it.
fn write(a: Allocator, x: anytype) Allocator.Error!json.Value {
    const T = @TypeOf(x);
    if (T == json.Value) return x;
    if (T == Color) return x.toJson(a);
    if (T == Scalar) return x.toJson(a);
    if (T == format.Format) return x.toJson(a);
    switch (@typeInfo(T)) {
        .bool => return .{ .bool = x },
        .int => return .{ .int = @intCast(x) },
        .float => return if (std.math.isFinite(x)) .{ .float = x } else .null,
        .@"enum" => return .{ .string = @tagName(x) },
        .optional => return if (x) |v| try write(a, v) else .null,
        .pointer => |p| {
            if (p.child == u8) return .{ .string = x };
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(a, x.len);
            for (x) |item| out.appendAssumeCapacity(try write(a, item));
            return .{ .array = out };
        },
        .@"struct" => {
            var o: json.Object = .empty;
            if (T == Shape) {
                try fields(a, &o, x.form, "kind");
                try o.put(a, "rotate", try write(a, x.rotate));
                try o.put(a, "opacity", try write(a, x.opacity));
                if (x.press) |p| try o.put(a, "press", try write(a, p));
            } else if (T == Solid) {
                try fields(a, &o, x.form, "kind");
                try o.put(a, "opacity", try write(a, x.opacity));
                if (x.press) |p| try o.put(a, "press", try write(a, p));
            } else {
                try struct_fields(a, &o, x);
            }
            return .{ .object = o };
        },
        .@"union" => {
            // Part: {"tag": …, "val": …}.
            var o: json.Object = .empty;
            switch (x) {
                inline else => |v, tag| {
                    try o.put(a, "tag", .{ .string = @tagName(tag) });
                    if (@TypeOf(v) != void) try o.put(a, "val", try write(a, v));
                },
            }
            return .{ .object = o };
        },
        else => @compileError("cannot write " ++ @typeName(T)),
    }
}

/// The fields of a tagged union's payload, with its tag under `tag_key`.
fn fields(a: Allocator, o: *json.Object, u: anytype, comptime tag_key: []const u8) Allocator.Error!void {
    switch (u) {
        inline else => |v, tag| {
            try o.put(a, tag_key, .{ .string = @tagName(tag) });
            try struct_fields(a, o, v);
        },
    }
}

fn struct_fields(a: Allocator, o: *json.Object, x: anytype) Allocator.Error!void {
    const T = @TypeOf(x);
    inline for (@typeInfo(T).@"struct".field_names) |name| {
        const v = @field(x, name);
        const F = @TypeOf(v);
        const key = if (comptime std.mem.eql(u8, name, "repeats")) "loop" else comptime camel(name);
        var skip = false;
        if (@typeInfo(F) == .optional) skip = v == null;
        if (comptime std.mem.eql(u8, name, "omitted")) skip = v == 0;
        // Paint's dash and a path's points are left out when empty.
        if (comptime std.mem.eql(u8, name, "dash") and F != bool) skip = v.len == 0;
        if (comptime std.mem.eql(u8, name, "points") and T != Series) skip = v.len == 0;
        if (!skip) try o.put(a, key, try write(a, v));
    }
}

test "colors are read and written" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for (Color.NAMES) |name| try std.testing.expectEqualStrings(name, try Color.read(name).?.written(a));
    try std.testing.expectEqualStrings("#0a1bff", try Color.read("#0a1bff").?.written(a));
    for ([_][]const u8{ "", "red", "c0", "c7", "#fff", "#0a1bfg", "#+a1bff", "＃0a1bff", "INK" }) |wrong| {
        try std.testing.expectEqual(@as(?Color, null), Color.read(wrong));
    }
    try std.testing.expectEqual(@as(?[3]u8, .{ 0xfa, 0xfa, 0xfa }), Color.rgbOn(Color.read("ink").?, .ink));
    try std.testing.expectEqual(@as(?[3]u8, null), Color.rgbOn(Color.read("none").?, .ink));
}

test "pitches" {
    const hz = struct {
        fn f(t: []const u8) ?f64 {
            return pitch(Value.str(t));
        }
    }.f;
    try std.testing.expectEqual(@as(?f64, 440.0), hz("A4"));
    try std.testing.expectEqual(@as(?f64, 220.0), hz("A3"));
    try std.testing.expectEqual(hz("F#3"), hz("Gb3"));
    try std.testing.expectEqual(@as(f64, 262.0), @round(hz("C4").?));
    for ([_][]const u8{ "", "H4", "C", "C9", "c4", "C##4", "C44", "ド" }) |wrong| try std.testing.expectEqual(@as(?f64, null), hz(wrong));
    try std.testing.expectEqual(@as(?f64, 55.0), pitch(Value.num(55.0)));
    try std.testing.expectEqual(@as(?f64, null), pitch(Value.num(5.0)));
}
