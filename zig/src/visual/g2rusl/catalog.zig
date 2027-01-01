// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The parts, their attributes and the functions there are (g2rusl/src/catalog.rs): what `check` compares a text with,
//! and what a guide of the language is made from.

const std = @import("std");
const Allocator = std.mem.Allocator;
const tree = @import("tree.zig");

/// The words of an enum, each a tag's name.
pub fn wordsOf(comptime E: type) []const []const u8 {
    comptime {
        const tags = std.meta.fieldNames(E);
        var out: [tags.len][]const u8 = undefined;
        for (tags, 0..) |n, i| out[i] = n;
        const final = out;
        return &final;
    }
}

/// What an attribute takes.
pub const Takes = union(enum) {
    text,
    number,
    flag,
    list,
    record,
    /// Any value.
    any,
    /// A role's name, c1 to c6, or #rrggbb.
    color,
    /// One of the words.
    word: []const []const u8,
    /// A state's name, whose value is one of these (text, number, flag or list).
    state: []const Takes,
    /// The name a repetition gives its item.
    name,

    /// As a guide writes it. What is not static is in `a`.
    pub fn describe(t: Takes, a: Allocator) Allocator.Error![]const u8 {
        return switch (t) {
            .text => "文字列",
            .number => "数",
            .flag => "true/false",
            .list => "並び",
            .record => "{ }",
            .any => "値",
            .color => "色",
            .name => "名前",
            .word => |words| {
                var out: std.ArrayList(u8) = .empty;
                for (words, 0..) |w, i| {
                    if (i > 0) try out.append(a, '|');
                    try out.print(a, "\"{s}\"", .{w});
                }
                return out.items;
            },
            .state => |of| {
                var out: std.ArrayList(u8) = .empty;
                try out.appendSlice(a, "state の名前（");
                for (of, 0..) |x, i| {
                    if (i > 0) try out.appendSlice(a, "か");
                    try out.appendSlice(a, try x.describe(a));
                }
                try out.appendSlice(a, "）");
                return out.items;
            },
        };
    }

    pub fn eql(a: Takes, b: Takes) bool {
        if (std.meta.activeTag(a) != std.meta.activeTag(b)) return false;
        return switch (a) {
            .word => |w| w.len == b.word.len and for (w, b.word) |x, y| {
                if (!std.mem.eql(u8, x, y)) break false;
            } else true,
            .state => |s| s.len == b.state.len and for (s, b.state) |x, y| {
                if (!x.eql(y)) break false;
            } else true,
            else => true,
        };
    }
};

pub const Attribute = struct {
    name: []const u8,
    takes: Takes,
    required: bool,
};

/// What a part has between its tags.
pub const Holds = union(enum) {
    nothing,
    words,
    /// Parts and words.
    parts,
    /// Shapes of a drawing.
    shapes,
    /// Solids of a scene.
    solids,
    /// These parts only.
    only: []const []const u8,
};

/// Where a part is placed.
pub const Within = union(enum) {
    /// Outermost.
    root,
    /// Anywhere parts are, and outermost.
    root_or_parts,
    /// Anywhere parts are.
    parts,
    canvas,
    scene,
    /// In these parts only.
    only: []const []const u8,
    /// Wherever what it holds may be.
    anywhere,
};

/// What a part is for: the guide's headings.
pub const Group = enum { show, act, draw, solid, sound, figure, repeat };

pub const Part = struct {
    name: []const u8,
    group: Group,
    within: Within,
    holds: Holds,
    /// In groups, in the order they are told.
    attribute_groups: []const []const Attribute,

    pub const Iterator = struct {
        groups: []const []const Attribute,
        i: usize = 0,
        j: usize = 0,

        pub fn next(it: *Iterator) ?*const Attribute {
            while (it.i < it.groups.len) {
                if (it.j < it.groups[it.i].len) {
                    defer it.j += 1;
                    return &it.groups[it.i][it.j];
                }
                it.i += 1;
                it.j = 0;
            }
            return null;
        }
    };

    pub fn attributes(p: *const Part) Iterator {
        return .{ .groups = p.attribute_groups };
    }

    pub fn attribute(p: *const Part, name: []const u8) ?*const Attribute {
        var it = p.attributes();
        while (it.next()) |a| if (std.mem.eql(u8, a.name, name)) return a;
        return null;
    }

    /// The figure's name in gasho-ui.
    pub fn figure(p: *const Part) ?[]const u8 {
        for (FIGURES) |f| if (std.mem.eql(u8, f[0], p.name)) return f[1];
        return null;
    }

    /// Whether the person changes a value with it.
    pub fn isInput(p: *const Part) bool {
        return (p.group == .act or p.group == .sound) and p.attribute("bind") != null;
    }
};

fn need(name: []const u8, takes: Takes) Attribute {
    return .{ .name = name, .takes = takes, .required = true };
}

fn may(name: []const u8, takes: Takes) Attribute {
    return .{ .name = name, .takes = takes, .required = false };
}

const PRESS: []const Attribute = &.{ may("bind", .{ .state = &.{ .text, .number, .flag, .list } }), may("value", .any) };
const PAINT: []const Attribute = &.{
    may("fill", .color),
    may("stroke", .color),
    may("width", .number),
    may("dash", .list),
    may("opacity", .number),
    may("rotate", .number),
};
const SOLID: []const Attribute = &.{ may("color", .color), may("opacity", .number) };
const FIGURE: []const Attribute = &.{ may("title", .text), may("caption", .text), may("source", .text), may("format", .any) };
const CHOOSE: []const Attribute = &.{
    need("bind", .{ .state = &.{ .text, .number } }),
    need("label", .text),
    may("assumed", .flag),
};

fn part(name: []const u8, group: Group, within: Within, holds: Holds, groups: []const []const Attribute) Part {
    return .{ .name = name, .group = group, .within = within, .holds = holds, .attribute_groups = groups };
}

fn show(name: []const u8, holds: Holds, groups: []const []const Attribute) Part {
    return part(name, .show, .parts, holds, groups);
}

fn act(name: []const u8, holds: Holds, groups: []const []const Attribute) Part {
    return part(name, .act, .parts, holds, groups);
}

fn shape(name: []const u8, holds: Holds, groups: []const []const Attribute) Part {
    return part(name, .draw, .canvas, holds, groups);
}

fn solid(name: []const u8, holds: Holds, groups: []const []const Attribute) Part {
    return part(name, .solid, .scene, holds, groups);
}

fn figurePart(name: []const u8, groups: []const []const Attribute) Part {
    return part(name, .figure, .root_or_parts, .nothing, groups);
}

const OPTIONS: Holds = .{ .only = &.{ "Option", "Each", "If" } };

/// Every part.
pub const PARTS: []const Part = &.{
    part("Card", .show, .root, .parts, &.{&.{
        need("title", .text),
        may("caption", .text),
        may("source", .text),
        may("theme", .{ .word = wordsOf(tree.Theme) }),
    }}),
    show("Stack", .parts, &.{&.{
        may("direction", .{ .word = wordsOf(tree.Direction) }),
        may("gap", .{ .word = wordsOf(tree.Gap) }),
        may("align", .{ .word = wordsOf(tree.Align) }),
        may("spread", .flag),
    }}),
    show("Section", .parts, &.{&.{need("title", .text)}}),
    show("Disclosure", .parts, &.{&.{ need("summary", .text), may("open", .flag) }}),
    show("Divider", .nothing, &.{}),
    show("Text", .words, &.{&.{ may("style", .{ .word = wordsOf(tree.Look) }), may("tone", .{ .word = wordsOf(tree.Tone) }) }}),
    show("Value", .nothing, &.{&.{
        need("label", .text),
        need("value", .any),
        may("format", .any),
        may("tone", .{ .word = wordsOf(tree.Tone) }),
        may("note", .text),
    }}),
    show("Badge", .words, &.{&.{ may("tone", .{ .word = wordsOf(tree.Tone) }), may("icon", .text) }}),
    show("Callout", .words, &.{&.{ may("tone", .{ .word = wordsOf(tree.Tone) }), may("title", .text) }}),
    show("Progress", .nothing, &.{&.{ need("label", .text), may("value", .number) }}),
    show("Code", .nothing, &.{&.{ need("text", .text), may("language", .text) }}),
    show("Diff", .nothing, &.{&.{need("text", .text)}}),
    show("Time", .nothing, &.{&.{ need("at", .text), may("format", .{ .word = wordsOf(tree.TimeFormat) }) }}),
    show("Link", .words, &.{&.{need("href", .text)}}),
    show("Rows", .{ .only = &.{ "Row", "Each", "If" } }, &.{}),
    part("Row", .show, .{ .only = &.{"Rows"} }, .parts, &.{&.{ need("title", .text), may("subtitle", .text), may("icon", .text) }}),
    act("Slider", .nothing, &.{&.{
        need("bind", .{ .state = &.{.number} }),
        need("label", .text),
        need("min", .number),
        need("max", .number),
        may("step", .number),
        may("unit", .text),
        may("assumed", .flag),
    }}),
    act("Field", .nothing, &.{ CHOOSE, &.{ may("kind", .{ .word = wordsOf(tree.FieldKind) }), may("placeholder", .text) } }),
    act("Select", OPTIONS, &.{CHOOSE}),
    act("Choice", OPTIONS, &.{CHOOSE}),
    act("Checkbox", .nothing, &.{&.{ need("bind", .{ .state = &.{.flag} }), need("label", .text), may("switch", .flag) }}),
    act("Checklist", OPTIONS, &.{&.{ need("bind", .{ .state = &.{.list} }), need("label", .text) }}),
    part("Option", .act, .{ .only = &.{ "Choice", "Select", "Checklist", "Segment" } }, .nothing, &.{&.{
        need("value", .any),
        may("label", .text),
        may("note", .text),
        may("badge", .text),
        may("tone", .{ .word = wordsOf(tree.Tone) }),
        may("color", .color),
    }}),
    act("Send", .words, &.{&.{
        need("text", .text),
        may("style", .{ .word = wordsOf(tree.SendStyle) }),
        may("when", .flag),
        may("starts", .flag),
    }}),
    act("Reset", .words, &.{}),
    act("Segment", OPTIONS, &.{CHOOSE}),
    act("Step", .nothing, &.{&.{
        need("bind", .{ .state = &.{.number} }),
        need("label", .text),
        need("min", .number),
        need("max", .number),
        may("unit", .text),
    }}),
    act("Play", .nothing, &.{&.{ need("bind", .{ .state = &.{.flag} }), need("label", .text) }}),
    part("Canvas", .draw, .parts, .shapes, &.{&.{ need("width", .number), need("height", .number), need("label", .text) }}),
    shape("Group", .shapes, &.{ &.{
        may("x", .number),
        may("y", .number),
        may("scale", .number),
        may("rotate", .number),
        may("opacity", .number),
    }, PRESS }),
    shape("Path", .nothing, &.{ &.{
        may("d", .text),
        may("points", .list),
        may("close", .flag),
        may("x", .number),
        may("y", .number),
    }, PAINT, PRESS }),
    shape("Line", .nothing, &.{ &.{
        need("x1", .number),
        need("y1", .number),
        need("x2", .number),
        need("y2", .number),
        may("arrow", .flag),
    }, PAINT, PRESS }),
    shape("Circle", .nothing, &.{ &.{ need("x", .number), need("y", .number), need("r", .number), may("ry", .number) }, PAINT, PRESS }),
    shape("Rect", .nothing, &.{ &.{
        need("x", .number),
        need("y", .number),
        need("w", .number),
        need("h", .number),
        may("radius", .number),
    }, PAINT, PRESS }),
    shape("Label", .words, &.{ &.{
        need("x", .number),
        need("y", .number),
        may("size", .number),
        may("align", .{ .word = wordsOf(tree.Anchor) }),
        may("weight", .{ .word = wordsOf(tree.Weight) }),
        may("fill", .color),
        may("opacity", .number),
    }, PRESS }),
    shape("Tag", .words, &.{ &.{ need("x", .number), need("y", .number) }, PRESS }),
    part("Plot", .draw, .parts, .{ .only = &.{ "Series", "Each", "If" } }, &.{&.{
        may("height", .number),
        may("min", .number),
        may("max", .number),
        may("unit", .text),
        need("label", .text),
    }}),
    part("Series", .draw, .{ .only = &.{"Plot"} }, .nothing, &.{&.{
        need("points", .list),
        may("kind", .{ .word = wordsOf(tree.SeriesKind) }),
        may("color", .color),
        may("dash", .flag),
        may("label", .text),
    }}),
    part("Scene", .solid, .parts, .solids, &.{&.{
        need("width", .number),
        need("height", .number),
        need("size", .number),
        need("label", .text),
        may("yaw", .number),
        may("pitch", .number),
    }}),
    solid("Body", .solids, &.{ &.{
        may("x", .number),
        may("y", .number),
        may("z", .number),
        may("turnX", .number),
        may("turnY", .number),
        may("turnZ", .number),
        may("scale", .number),
        may("opacity", .number),
    }, PRESS }),
    solid("Sphere", .nothing, &.{ &.{ need("x", .number), need("y", .number), need("z", .number), need("r", .number) }, SOLID, PRESS }),
    solid("Box", .nothing, &.{ &.{
        need("x", .number),
        need("y", .number),
        need("z", .number),
        need("w", .number),
        need("h", .number),
        need("d", .number),
    }, SOLID, PRESS }),
    solid("Tube", .nothing, &.{ &.{
        need("x1", .number),
        need("y1", .number),
        need("z1", .number),
        need("x2", .number),
        need("y2", .number),
        need("z2", .number),
        need("r", .number),
        may("r2", .number),
    }, SOLID, PRESS }),
    solid("Surface", .nothing, &.{ &.{
        need("heights", .list),
        need("w", .number),
        need("d", .number),
        may("x", .number),
        may("y", .number),
        may("z", .number),
        may("color2", .color),
    }, SOLID }),
    solid("Mark", .words, &.{ &.{ need("x", .number), need("y", .number), need("z", .number) }, PRESS }),
    part("Sound", .sound, .parts, .{ .only = &.{ "Note", "Each", "If" } }, &.{&.{
        need("bind", .{ .state = &.{.flag} }),
        need("label", .text),
        may("loop", .flag),
        may("length", .number),
    }}),
    part("Note", .sound, .{ .only = &.{"Sound"} }, .nothing, &.{&.{
        need("pitch", .any),
        may("at", .number),
        need("length", .number),
        may("wave", .{ .word = wordsOf(tree.Wave) }),
        may("volume", .number),
        may("fade", .flag),
    }}),
    figurePart("StatCard", &.{ &.{need("stats", .list)}, FIGURE }),
    figurePart("BarChart", &.{ &.{ need("series", .list), need("data", .list), may("variant", .{ .word = &.{ "grouped", "stacked" } }) }, FIGURE }),
    figurePart("DonutChart", &.{ &.{ need("data", .list), may("variant", .{ .word = &.{ "donut", "semi" } }) }, FIGURE }),
    figurePart("AreaChart", &.{ &.{
        need("ranges", .record),
        may("defaultRange", .text),
        may("goodWhen", .{ .word = &.{ "up", "down", "neither" } }),
    }, FIGURE }),
    figurePart("FunnelChart", &.{ &.{need("stages", .list)}, FIGURE }),
    figurePart("ActivityHeatmap", &.{ &.{ need("unit", .text), need("days", .list) }, FIGURE }),
    figurePart("TrafficCard", &.{ &.{ need("channels", .list), need("ranges", .list) }, FIGURE }),
    figurePart("Earnings", &.{ &.{ need("periods", .list), may("currency", .text), may("goodWhen", .{ .word = &.{ "up", "down" } }) }, FIGURE }),
    figurePart("CandlestickChart", &.{ &.{
        need("symbol", .text),
        may("name", .text),
        may("currency", .text),
        need("bars", .list),
    }, FIGURE }),
    figurePart("DataTable", &.{ &.{ need("columns", .list), need("rows", .list), may("defaultSort", .record) }, FIGURE }),
    part("If", .repeat, .anywhere, .parts, &.{&.{need("test", .any)}}),
    part("Each", .repeat, .anywhere, .parts, &.{&.{ need("of", .list), need("as", .name) }}),
};

const FIGURES: []const [2][]const u8 = &.{
    .{ "StatCard", "stat-card" },
    .{ "BarChart", "bar-chart" },
    .{ "DonutChart", "donut-chart" },
    .{ "AreaChart", "interactive-area-chart" },
    .{ "FunnelChart", "funnel-chart" },
    .{ "ActivityHeatmap", "activity-heatmap" },
    .{ "TrafficCard", "traffic-card" },
    .{ "Earnings", "earnings" },
    .{ "CandlestickChart", "candlestick-chart" },
    .{ "DataTable", "data-table" },
};

pub fn find(name: []const u8) ?*const Part {
    for (PARTS) |*p| if (std.mem.eql(u8, p.name, name)) return p;
    return null;
}

/// The names of the parts `keep` takes, as a hint lists them.
pub fn names(a: Allocator, ctx: anytype, comptime keep: fn (@TypeOf(ctx), *const Part) bool) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (PARTS) |*p| {
        if (!keep(ctx, p)) continue;
        if (out.items.len > 0) try out.appendSlice(a, "・");
        try out.appendSlice(a, p.name);
    }
    return out.items;
}

/// The functions there are.
pub const Function = enum {
    sum,
    avg,
    count,
    min,
    max,
    round,
    floor,
    ceil,
    abs,
    clamp,
    join,
    includes,
    format,
    sin,
    cos,
    sqrt,
    pow,
    mix,
    range,

    pub const NAMES: []const []const u8 = wordsOf(Function);

    pub fn fromName(n: []const u8) ?Function {
        return std.meta.stringToEnum(Function, n);
    }

    pub fn name(f: Function) []const u8 {
        return @tagName(f);
    }

    pub const Signature = struct { takes: []const Takes, needed: usize };

    /// What it takes, in order, and how many of them it needs.
    pub fn takes(f: Function) Signature {
        const s = struct {
            fn of(t: []const Takes, n: usize) Signature {
                return .{ .takes = t, .needed = n };
            }
        };
        return switch (f) {
            .sum, .avg => s.of(&.{.list}, 1),
            .count, .min, .max => s.of(&.{.any}, 1),
            .round => s.of(&.{ .number, .number }, 1),
            .floor, .ceil, .abs, .sin, .cos, .sqrt => s.of(&.{.number}, 1),
            .clamp, .mix => s.of(&.{ .number, .number, .number }, 3),
            .join => s.of(&.{ .list, .text }, 1),
            .includes => s.of(&.{ .any, .any }, 2),
            .format => s.of(&.{ .number, .any }, 1),
            .pow => s.of(&.{ .number, .number }, 2),
            .range => s.of(&.{ .number, .number, .number }, 2),
        };
    }

    pub fn gives(f: Function) Takes {
        return switch (f) {
            .join, .format => .text,
            .includes => .flag,
            .range => .list,
            else => .number,
        };
    }

    /// Whether it takes any number of values.
    pub fn takesMany(f: Function) bool {
        return f == .min or f == .max;
    }
};

pub const LiveField = struct { name: []const u8, takes: Takes };

/// What `github(…)` gives.
pub const GITHUB: []const LiveField = &.{
    .{ .name = "state", .takes = .text },
    .{ .name = "title", .takes = .text },
    .{ .name = "draft", .takes = .flag },
    .{ .name = "url", .takes = .text },
    .{ .name = "comments", .takes = .number },
    .{ .name = "additions", .takes = .number },
    .{ .name = "deletions", .takes = .number },
    .{ .name = "changedFiles", .takes = .number },
    .{ .name = "checks", .takes = .text },
    .{ .name = "checksDone", .takes = .number },
    .{ .name = "checksTotal", .takes = .number },
};

/// What `session()` gives.
pub const SESSION: []const LiveField = &.{
    .{ .name = "state", .takes = .text },
    .{ .name = "title", .takes = .text },
    .{ .name = "model", .takes = .text },
    .{ .name = "step", .takes = .text },
    .{ .name = "stepsDone", .takes = .number },
    .{ .name = "stepsTotal", .takes = .number },
};

/// What a name an agent brings from another language is here.
pub fn partHint(name: []const u8) ?[]const u8 {
    return hintOf(&.{
        .{ &.{ "Button", "button" }, "Send（会話に送る）か Reset（値を戻す）" },
        .{ &.{ "Input", "input", "TextField" }, "Field" },
        .{ &.{ "Textarea", "textarea" }, "Field kind=\"multiline\"" },
        .{ &.{ "Radio", "RadioGroup" }, "Choice" },
        .{ &.{ "Dropdown", "select" }, "Select" },
        .{ &.{ "Switch", "Toggle" }, "Checkbox switch" },
        .{ &.{ "div", "Column", "Col", "VStack", "section" }, "Stack" },
        .{ &.{ "HStack", "Grid", "Flex" }, "Stack direction=\"row\"" },
        .{ &.{ "span", "p", "Markdown", "Paragraph" }, "Text" },
        .{ &.{ "h1", "h2", "h3", "Heading", "Title" }, "Text style=\"heading\"" },
        .{ &.{ "Table", "table" }, "DataTable" },
        .{ &.{ "Stat", "Metric" }, "Value" },
        .{ &.{"Tabs"}, "Segment と If" },
        .{ &.{ "svg", "Svg" }, "Canvas" },
        .{ &.{"Cube"}, "Box" },
        .{ &.{"Cylinder"}, "Tube" },
        .{ &.{"Cone"}, "Tube（r2={0}）" },
        .{ &.{"Mesh"}, "Surface" },
        .{ &.{ "Audio", "audio" }, "Sound" },
        .{ &.{"Tone"}, "Note" },
        .{ &.{"Text3D"}, "Mark" },
        .{ &.{"g"}, "Group" },
        .{ &.{ "path", "polyline", "polygon", "Polygon", "Polyline" }, "Path" },
        .{ &.{"circle"}, "Circle" },
        .{ &.{ "Ellipse", "ellipse" }, "Circle（ry を書く）" },
        .{ &.{"rect"}, "Rect" },
        .{ &.{"line"}, "Line" },
        .{ &.{"text"}, "Label" },
        .{ &.{"Chart"}, "Plot と Series" },
        .{ &.{"LineChart"}, "Plot と Series kind=\"line\"" },
        .{ &.{"PieChart"}, "DonutChart" },
        .{ &.{"Scroll"}, "Disclosure（返答の中にスクロールは置けない）" },
        .{ &.{ "Image", "img" }, "返答の Markdown の画像" },
        .{ &.{ "Form", "form" }, "Stack と Send" },
        .{ &.{"Alert"}, "Callout" },
        .{ &.{"a"}, "Link" },
        .{ &.{ "For", "for" }, "Each" },
    }, name);
}

const Hint = struct { []const []const u8, []const u8 };

fn hintOf(comptime all: []const Hint, name: []const u8) ?[]const u8 {
    inline for (all) |h| {
        for (h[0]) |n| if (std.mem.eql(u8, n, name)) return h[1];
    }
    return null;
}

/// What an attribute an agent brings from another language is here.
pub fn attributeHint(name: []const u8) ?[]const u8 {
    return hintOf(&.{
        .{ &.{"onClick"}, "イベントの関数は書けません。会話に送るなら Send の text に書きます" },
        .{ &.{ "onChange", "onInput" }, "イベントの関数は書けません。bind で state につなぎます" },
        .{ &.{ "className", "class", "style" }, "見た目は選べません" },
        .{ &.{"color"}, "色は選べません。tone（意味の名前）を使います" },
        .{ &.{"cx"}, "x と書きます" },
        .{ &.{"cy"}, "y と書きます" },
        .{ &.{"strokeWidth"}, "width と書きます" },
        .{ &.{"transform"}, "x・y・scale・rotate で書きます" },
        .{ &.{"fontSize"}, "size と書きます" },
        .{ &.{"textAnchor"}, "align と書きます" },
        .{ &.{"rx"}, "radius（Rect）か r（Circle）と書きます" },
        .{ &.{ "value", "name" }, "state につなぐときは bind={名前} と書きます" },
        .{ &.{"defaultValue"}, "初めの値は state 名前 = 値 で書きます" },
        .{ &.{"key"}, "要りません。消します" },
    }, name);
}

/// How a method an agent brings from JavaScript is written here.
pub fn methodHint(name: []const u8) []const u8 {
    return hintOf(&.{
        .{ &.{"reduce"}, ".scan(初め, (前, x) => 次) を使います（途中の値が並びで返る）" },
        .{ &.{"forEach"}, "<Each of={…} as=\"x\"> を使います" },
        .{ &.{"toFixed"}, "round(値, 桁) か format(値, { digits: 桁 }) を使います" },
        .{ &.{ "toString", "toLocaleString" }, "format(値) を使います" },
        .{ &.{"join"}, "join(並び, \"、\") と書きます" },
        .{ &.{ "includes", "some" }, "includes(並び, 値) と書きます" },
        .{ &.{"find"}, "並び.filter(x => 条件)[0] と書きます" },
    }, name) orelse "並びに使えるのは .filter(x => 条件)・.map(x => 値)・.scan(初め, (前, x) => 次) です";
}
