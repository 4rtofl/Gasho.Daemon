// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Makes the tree of the screen from the text's parts and the values they calculate to (g2rusl/src/draw.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const eval = @import("eval.zig");
const format = @import("format.zig");
const libm = @import("libm.zig");
const limits = @import("limits.zig");
const number_ = @import("number.zig");
const send = @import("send.zig");
const txt = @import("text.zig");
const syntax = @import("syntax.zig");
const tree = @import("tree.zig");
const isPath = @import("types/rules.zig").isPath;
const State = @import("state.zig").State;
const value_ = @import("value.zig");
const Value = value_.Value;
const Scalar = value_.Scalar;
const Evaluator = eval.Evaluator;
const Run = eval.Run;
const Element = syntax.Element;
const Expr = syntax.Expr;
const Span = syntax.Span;
const NodeId = tree.NodeId;
const Part = tree.Part;
const Node = tree.Node;

/// What a value is to be instead: where an option is gone, or a range does not take it.
pub const Settle = struct {
    slot: usize,
    /// Null: the first one.
    to: ?Value,
};

/// A repetition that is longer than ITEMS.
pub const Omission = struct { span: Span, count: usize };

/// A Slider or a Step whose state starts outside of its range.
pub const Outside = struct { element: *const Element, slot: usize, min: f64, max: f64 };

/// A state whose first value is none of its options.
pub const Astray = struct {
    slot: usize,
    /// The parts that have the options.
    parts: []const *const Element,
};

pub const Command = struct { Span, send.RefusedSend };
pub const FigureAt = struct { NodeId, Span };
pub const ChoiceCount = struct { element: *const Element, count: usize };

pub const Drawn = struct {
    tree: tree.Tree = .{},
    settles: std.ArrayList(Settle) = .empty,
    omissions: std.ArrayList(Omission) = .empty,
    /// The texts of the Sends that something would run.
    commands: std.ArrayList(Command) = .empty,
    outsides: std.ArrayList(Outside) = .empty,
    /// The drawings and the scenes that are held to TALL.
    talls: std.ArrayList(*const Element) = .empty,
    astrays: std.ArrayList(Astray) = .empty,
    /// The nodes that are figures.
    figures: std.ArrayList(FigureAt) = .empty,
    /// The Choices, and how many options each has.
    choices: std.ArrayList(ChoiceCount) = .empty,
};

/// Draws `root`. `art`: the card has a drawing, a scene, a plot or a sound, so it has a theme. All of what comes out is
/// in the evaluator's allocator.
pub fn draw(evaluator: *Evaluator, root: *const Element, state: *const State, art: bool) Run!Drawn {
    var b: Builder = .{ .ev = evaluator, .a = evaluator.a, .state = state, .art = art };
    var out: std.ArrayList(NodeId) = .empty;
    try b.part(root, &out);
    try b.takeOut(root.span);
    b.drawn.tree = .{ .nodes = b.nodes.items };
    return b.drawn;
}

/// Coordinates and sizes stay within this, so that no app overflows on them.
const FAR: f64 = 1e7;
/// The most a drawing or a scene is wide or high.
const LARGEST: f64 = 10_000.0;
/// The values one step compares.
const COMPARED: usize = 16;

/// What the parts bound to a state offer for it.
const Offer = struct {
    values: std.ArrayList(Scalar) = .empty,
    /// The parts with options: what is chosen is to be among them.
    parts: std.ArrayList(*const Element) = .empty,
    /// The first of their options.
    first: ?Scalar = null,
    /// By a shape or a solid.
    pressed: bool = false,
    /// Some options are left out.
    omitted: bool = false,
};

/// A state a part is bound to.
const Bound = struct { slot: usize, name: []const u8, value: Value };

/// What is run for each of the parts that another holds.
const Each = struct {
    ctx: *anyopaque,
    f: *const fn (*anyopaque, *Builder, *const Element) Run!void,

    fn of(comptime T: type, ctx: *T) Each {
        return .{ .ctx = ctx, .f = struct {
            fn call(p: *anyopaque, b: *Builder, el: *const Element) Run!void {
                const c: *T = @ptrCast(@alignCast(p));
                return c.run(b, el);
            }
        }.call };
    }

    fn run(e: Each, b: *Builder, el: *const Element) Run!void {
        return e.f(e.ctx, b, el);
    }
};

/// What an If or an Each shows.
const Repeated = union(enum) {
    /// Its children, as nodes.
    children: *std.ArrayList(NodeId),
    /// What it holds that is not a node of its own.
    within: struct { each: Each, inner: *usize },
};

fn clampFar(n: f64) f64 {
    return std.math.clamp(n, -FAR, FAR);
}

const Builder = struct {
    ev: *Evaluator,
    a: Allocator,
    state: *const State,
    art: bool,
    nodes: std.ArrayList(Node) = .empty,
    keys: std.StringHashMapUnmanaged(void) = .empty,
    /// The bytes of the texts so far (`limits.TEXT`).
    text_bytes: usize = 0,
    shape_count: usize = 0,
    part_calls: usize = 0,
    sends: usize = 0,
    /// What is found on the way; its tree is made last.
    drawn: Drawn = .{},
    /// By slot.
    offers: std.array_hash_map.Auto(usize, Offer) = .empty,
    /// The slots of the inputs so far, those with options apart.
    inputs: std.AutoHashMapUnmanaged(usize, void) = .empty,

    /// Counts a text of the tree. Texts are shared here, but whoever shows them copies each.
    fn say(b: *Builder, bytes: usize, span: Span) Run!void {
        b.text_bytes +|= bytes;
        if (b.text_bytes > limits.TEXT) return b.ev.halt(span, .{ .text = .{ .most_kb = limits.TEXT / 1024 } });
    }

    // ---- attributes ----

    fn value(b: *Builder, el: *const Element, name: []const u8) Run!?Value {
        const e = el.value(name) orelse return null;
        const v = try b.ev.value(e);
        if (v == .text) try b.say(v.text.len, el.span);
        return if (v == .none) null else v;
    }

    fn text(b: *Builder, el: *const Element, name: []const u8) Run!?[]const u8 {
        const v = try b.value(el, name) orelse return null;
        // Counted already.
        if (v == .text) return v.text;
        return try b.written(v, el.span);
    }

    /// A value as words has it, counted.
    fn written(b: *Builder, v: Value, span: Span) Run![]const u8 {
        const out = try b.ev.written(v, span);
        try b.say(out.len, span);
        return out;
    }

    /// The attribute `unit`, which is written with each number.
    fn unit(b: *Builder, el: *const Element) Run!?[]const u8 {
        const u = try b.someText(el, "unit") orelse return null;
        if (!format.shortEnough(u)) return b.ev.longUnit(el.span);
        return u;
    }

    fn neededText(b: *Builder, el: *const Element, name: []const u8) Run![]const u8 {
        return try b.text(el, name) orelse "";
    }

    /// A text that says something.
    fn someText(b: *Builder, el: *const Element, name: []const u8) Run!?[]const u8 {
        const t = try b.text(el, name) orelse return null;
        return if (t.len == 0) null else t;
    }

    fn number(b: *Builder, el: *const Element, name: []const u8) Run!?f64 {
        const v = try b.value(el, name) orelse return null;
        return v.asNumber();
    }

    /// A coordinate, or a size as large.
    fn place(b: *Builder, el: *const Element, name: []const u8, otherwise: f64) Run!f64 {
        return clampFar(try b.number(el, name) orelse otherwise);
    }

    fn size(b: *Builder, el: *const Element, name: []const u8, otherwise: f64) Run!f64 {
        return @max(try b.place(el, name, otherwise), 0.0);
    }

    /// Degrees. Those of a clock that has gone on for long are no place: beyond FAR it is only where they have turned
    /// to.
    fn turn(b: *Builder, el: *const Element, name: []const u8, otherwise: f64) Run!f64 {
        const degrees = try b.number(el, name) orelse otherwise;
        return if (@abs(degrees) > FAR) libm.fmod(degrees, 360.0) + 0.0 else degrees;
    }

    fn partOfOne(b: *Builder, el: *const Element, name: []const u8, otherwise: f64) Run!f64 {
        return std.math.clamp(try b.number(el, name) orelse otherwise, 0.0, 1.0);
    }

    fn flag(b: *Builder, el: *const Element, name: []const u8) Run!bool {
        const v = try b.value(el, name) orelse return false;
        return v.holds();
    }

    fn word(b: *Builder, comptime T: type, el: *const Element, name: []const u8) Run!?T {
        const v = try b.value(el, name) orelse return null;
        const t = v.asText() orelse return null;
        return std.meta.stringToEnum(T, t);
    }

    fn tone(b: *Builder, el: *const Element) Run!tree.Tone {
        return try b.word(tree.Tone, el, "tone") orelse .neutral;
    }

    fn color(b: *Builder, el: *const Element, name: []const u8) Run!?tree.Color {
        const v = try b.value(el, name) orelse return null;
        const t = v.asText() orelse return null;
        return tree.Color.read(t);
    }

    fn bound(b: *Builder, el: *const Element) Run!?Bound {
        const e = el.value("bind") orelse return null;
        const state_name = b.ev.stateOf(e) orelse return null;
        const slot = b.ev.slot(state_name) orelse return null;
        const out: Bound = .{ .slot = slot, .name = b.state.slots[slot].name, .value = b.state.value(slot) };
        const single = [1]Value{out.value};
        const all: []const Value = out.value.asList() orelse &single;
        try b.ev.spend(all.len, el.span);
        var texts: usize = 0;
        for (all) |v| if (v.asText()) |t| {
            texts += t.len;
        };
        try b.say(out.name.len + texts, el.span);
        return out;
    }

    /// Whether the value of `bound_` is a guess the text says it is, and the person has left.
    fn assumed(b: *Builder, el: *const Element, bound_: Bound) Run!bool {
        return try b.flag(el, "assumed") and !b.state.isSet(bound_.slot);
    }

    /// Whether any value is not its first one.
    fn changed(b: *Builder, span: Span) Run!bool {
        const state = b.state;
        try b.ev.spend(state.slots.len / COMPARED, span);
        for (state.slots, 0..) |slot, i| {
            if (state.isSet(i) and !try b.ev.same(state.value(i), slot.first, span)) return true;
        }
        return false;
    }

    fn offered(b: *Builder, known: *const Offer, v: Value, span: Span) Run!bool {
        try b.ev.spend(1 + known.values.items.len / COMPARED, span);
        const s = v.scalar();
        for (known.values.items) |o| if (o.eql(s)) return true;
        return false;
    }

    /// Settles what is chosen where nothing bound to its state offers it any more: it is taken out of a list, of which
    /// the rest stays chosen, and one value goes back to the first, or to the first option when that is gone too.
    fn takeOut(b: *Builder, span: Span) Run!void {
        const slots = try b.a.dupe(usize, b.offers.keys());
        std.mem.sort(usize, slots, {}, std.sort.asc(usize));
        for (slots) |slot| {
            const have = b.offers.getPtr(slot).?;
            // One that is left out is not gone. Of the shapes, which are is not known.
            if (have.parts.items.len == 0 or have.omitted or (have.pressed and b.drawn.omissions.items.len > 0)) continue;
            const state = b.state;
            const now = state.value(slot);
            if (now != .list) {
                const first = state.slots[slot].first;
                // Nothing chosen yet is no option, and is seen as that.
                const blank = first == .none or (first == .text and first.text.len == 0);
                const stays = blank or try b.offered(have, first, span);
                if (!stays and !state.isSet(slot)) {
                    try b.drawn.astrays.append(b.a, .{ .slot = slot, .parts = have.parts.items });
                }
                if (state.isOther(slot) or try b.offered(have, now, span)) continue;
                const to: ?Value = if (stays) null else if (have.first) |f| f.value() else null;
                if (to != null or !try b.ev.same(now, first, span)) {
                    try b.drawn.settles.append(b.a, .{ .slot = slot, .to = to });
                }
                continue;
            }
            var left: std.ArrayList(Value) = .empty;
            for (now.list.items) |v| {
                if (try b.offered(have, v, span)) try left.append(b.a, v);
            }
            if (left.items.len < now.list.items.len) {
                try b.drawn.settles.append(b.a, .{ .slot = slot, .to = try Value.listOf(b.a, left.items) });
            }
        }
    }

    // ---- nodes ----

    fn put(b: *Builder, made: Part, key_: ?[]const u8, span: Span) Run!NodeId {
        if (b.nodes.items.len >= limits.NODES) return b.ev.halt(span, .{ .parts = .{ .most = limits.NODES } });
        try b.say(if (key_) |k| k.len else 0, span);
        var key = key_;
        if (key) |k| {
            if ((try b.keys.getOrPut(b.a, k)).found_existing) key = null;
        }
        try b.nodes.append(b.a, .{ .part = made, .key = key });
        return @intCast(b.nodes.items.len - 1);
    }

    fn putText(b: *Builder, t: []const u8, span: Span) Run!NodeId {
        return b.put(.{ .text = .{ .text = t, .style = .normal, .tone = .neutral } }, null, span);
    }

    /// The words between its tags.
    fn words(b: *Builder, el: *const Element) Run![]const u8 {
        var out: std.ArrayList(u8) = .empty;
        for (el.children) |*child| {
            switch (child.*) {
                .words => |w| {
                    try b.say(w.text.len, w.span);
                    try out.appendSlice(b.a, w.text);
                },
                .value => |*e| {
                    const v = try b.ev.value(e);
                    try out.appendSlice(b.a, try b.written(v, e.span));
                },
                .part => {},
            }
        }
        return txt.trim(out.items);
    }

    fn runRepeated(b: *Builder, el: *const Element, what: Repeated) Run!void {
        switch (what) {
            .children => |out| try b.childrenInto(el, out),
            .within => |w| w.inner.* += try b.within(el, w.each),
        }
    }

    /// Runs `what` for what an If or an Each shows: how many are left out.
    fn repeat(b: *Builder, el: *const Element, what: Repeated) Run!usize {
        if (el.is("If")) {
            if (try b.flag(el, "test")) try b.runRepeated(el, what);
            return 0;
        }
        const of = try b.value(el, "of");
        if (of == null or el.item == null) return 0;
        const item = el.item.?;
        const items = of.?.items();
        for (items[0..@min(items.len, limits.ITEMS)], 0..) |v, i| {
            try b.ev.spend(1, el.span);
            const m = b.ev.mark();
            try b.ev.bind(item[0], v);
            try b.ev.bind(item[1], Value.num(@floatFromInt(i)));
            try b.runRepeated(el, what);
            b.ev.back(m);
        }
        const omitted = items.len -| limits.ITEMS;
        try b.leaveOut(omitted, el.span);
        return omitted;
    }

    fn leaveOut(b: *Builder, count: usize, span: Span) Allocator.Error!void {
        if (count > 0) try b.drawn.omissions.append(b.a, .{ .span = span, .count = count });
    }

    /// Runs `each` for the part a call returns, if `e` is a call of a function that returns one.
    fn called(b: *Builder, e: *const Expr, each: Each) Run!bool {
        if (e.kind != .call) return false;
        const call = &e.kind.call;
        const lambda = b.ev.function(call.name) orelse return false;
        if (lambda.body != .part) return false;
        b.part_calls += 1;
        if (b.part_calls > limits.PART_CALLS) return b.ev.halt(e.span, .{ .part_calls = .{ .most = limits.PART_CALLS } });
        const m = b.ev.mark();
        try b.ev.enter(lambda, call);
        try each.run(b, &lambda.body.part);
        b.ev.back(m);
        return true;
    }

    /// Goes over what `el` holds that is not a node of its own (shapes, options, notes…): `each` for each of them,
    /// through the repetitions, conditions and functions. How many are left out.
    fn within(b: *Builder, el: *const Element, each: Each) Run!usize {
        var omitted: usize = 0;
        for (el.children) |*child| {
            switch (child.*) {
                .words => {},
                .part => |*e| omitted += try b.oneWithin(e, each),
                .value => |*e| {
                    var one: struct {
                        each: Each,
                        inner: usize = 0,

                        fn run(c: *@This(), bb: *Builder, body: *const Element) Run!void {
                            c.inner += try bb.oneWithin(body, c.each);
                        }
                    } = .{ .each = each };
                    _ = try b.called(e, Each.of(@TypeOf(one), &one));
                    omitted += one.inner;
                },
            }
        }
        return omitted;
    }

    fn oneWithin(b: *Builder, el: *const Element, each: Each) Run!usize {
        if (el.part == null or el.part.?.group != .repeat) {
            try each.run(b, el);
            return 0;
        }
        var inner: usize = 0;
        const own = try b.repeat(el, .{ .within = .{ .each = each, .inner = &inner } });
        return own + inner;
    }

    fn childrenOf(b: *Builder, el: *const Element) Run![]const NodeId {
        var out: std.ArrayList(NodeId) = .empty;
        try b.childrenInto(el, &out);
        return out.items;
    }

    fn childrenInto(b: *Builder, el: *const Element, out: *std.ArrayList(NodeId)) Run!void {
        // Words and values side by side are one text.
        var t: std.ArrayList(u8) = .empty;
        for (el.children) |*child| {
            switch (child.*) {
                .words => |w| {
                    try b.say(w.text.len, w.span);
                    try t.appendSlice(b.a, w.text);
                },
                .part => |*e| {
                    try b.flush(&t, el.span, out);
                    try b.part(e, out);
                },
                .value => |*e| {
                    var c: struct {
                        t: *std.ArrayList(u8),
                        span: Span,
                        out: *std.ArrayList(NodeId),

                        fn run(c: *@This(), bb: *Builder, body: *const Element) Run!void {
                            try bb.flush(c.t, c.span, c.out);
                            try bb.part(body, c.out);
                        }
                    } = .{ .t = &t, .span = el.span, .out = out };
                    if (!try b.called(e, Each.of(@TypeOf(c), &c))) {
                        const v = try b.ev.value(e);
                        try t.appendSlice(b.a, try b.written(v, e.span));
                    }
                },
            }
        }
        try b.flush(&t, el.span, out);
    }

    fn flush(b: *Builder, t: *std.ArrayList(u8), span: Span, out: *std.ArrayList(NodeId)) Run!void {
        const all = t.items;
        t.* = .empty;
        const trimmed = txt.trim(all);
        if (trimmed.len > 0) try out.append(b.a, try b.putText(trimmed, span));
    }

    /// Adds the nodes of a part to `out`: one, or those a repetition or a condition shows.
    fn part(b: *Builder, el: *const Element, out: *std.ArrayList(NodeId)) Run!void {
        const p = el.part orelse return;
        if (p.group == .repeat) {
            const omitted = try b.repeat(el, .{ .children = out });
            if (omitted > 0) try out.append(b.a, try b.putText(try leftOut(b.a, omitted), el.span));
            return;
        }
        var key: ?[]const u8 = null;
        var made: Part = undefined;
        if (p.group == .figure) {
            made = .{ .figure = try b.figure(el) };
        } else if (el.value("bind") != null) {
            const x = try b.bound(el) orelse return;
            key = x.name;
            made = try b.input(el, x);
        } else {
            made = try b.shown(el, &key);
        }
        const id = try b.put(made, key, el.span);
        if (p.group == .figure) try b.drawn.figures.append(b.a, .{ id, el.span });
        try out.append(b.a, id);
    }

    fn shown(b: *Builder, el: *const Element, key: *?[]const u8) Run!Part {
        const Kind = enum { Card, Stack, Section, Disclosure, Divider, Text, Value, Badge, Callout, Progress, Code, Diff, Time, Link, Rows, Row, Send, Reset, Canvas, Scene, Plot };
        const kind = std.meta.stringToEnum(Kind, el.name) orelse return .divider;
        switch (kind) {
            .Card => {
                const theme = try b.word(tree.Theme, el, "theme") orelse .ink;
                const title = try b.neededText(el, "title");
                const caption = try b.someText(el, "caption");
                const source = try b.someText(el, "source");
                return .{ .card = .{
                    .title = title,
                    .caption = caption,
                    .source = source,
                    .theme = if (b.art) theme else null,
                    .children = try b.childrenOf(el),
                } };
            },
            .Stack => {
                const direction = try b.word(tree.Direction, el, "direction") orelse .column;
                const gap = try b.word(tree.Gap, el, "gap") orelse .medium;
                const align_ = try b.word(tree.Align, el, "align") orelse .stretch;
                const spread = try b.flag(el, "spread");
                return .{ .stack = .{ .direction = direction, .gap = gap, .@"align" = align_, .spread = spread, .children = try b.childrenOf(el) } };
            },
            .Section => {
                const title = try b.neededText(el, "title");
                return .{ .section = .{ .title = title, .children = try b.childrenOf(el) } };
            },
            .Disclosure => {
                const summary = try b.neededText(el, "summary");
                // No state has a name with a "#".
                key.* = try std.mem.concat(b.a, u8, &.{ "#", summary });
                const open = try b.flag(el, "open");
                return .{ .disclosure = .{ .summary = summary, .open = open, .children = try b.childrenOf(el) } };
            },
            .Divider => return .divider,
            .Text => {
                const t = try b.words(el);
                const style = try b.word(tree.Look, el, "style") orelse .normal;
                return .{ .text = .{ .text = t, .style = style, .tone = try b.tone(el) } };
            },
            .Value => return .{ .value = try b.shownValue(el) },
            .Badge => {
                const label = try b.words(el);
                const t = try b.tone(el);
                return .{ .badge = .{ .label = label, .tone = t, .icon = try b.someText(el, "icon") } };
            },
            .Callout => {
                const t = try b.tone(el);
                const title = try b.someText(el, "title");
                return .{ .callout = .{ .tone = t, .title = title, .body = try b.words(el) } };
            },
            .Progress => {
                const label = try b.neededText(el, "label");
                const n = try b.number(el, "value");
                return .{ .progress = .{ .label = label, .value = if (n) |x| std.math.clamp(x, 0.0, 1.0) else null } };
            },
            .Code => {
                const t = try b.neededText(el, "text");
                return .{ .code = .{ .text = t, .language = try b.someText(el, "language") } };
            },
            .Diff => return .{ .diff = .{ .text = try b.neededText(el, "text") } },
            .Time => {
                const at = try b.neededText(el, "at");
                return .{ .time = .{ .at = at, .format = try b.word(tree.TimeFormat, el, "format") orelse .@"date-time" } };
            },
            .Link => {
                const label = try b.words(el);
                const url = try b.neededText(el, "href");
                // One that is calculated may be anything: what cannot be opened is only its words.
                var opens = url.len > "https://".len and std.mem.startsWith(u8, url, "https://");
                var it = txt.chars(url);
                while (it.next()) |c| {
                    if (txt.isWhitespace(c) or txt.isControl(c)) opens = false;
                }
                if (opens) return .{ .link = .{ .label = label, .url = url } };
                return .{ .text = .{ .text = label, .style = .normal, .tone = .neutral } };
            },
            .Rows => return .{ .rows = .{ .children = try b.childrenOf(el) } },
            .Row => {
                const title = try b.neededText(el, "title");
                const subtitle = try b.someText(el, "subtitle");
                const icon = try b.someText(el, "icon");
                return .{ .row = .{ .title = title, .subtitle = subtitle, .icon = icon, .trailing = try b.childrenOf(el) } };
            },
            .Send => {
                b.sends += 1;
                if (b.sends > limits.SENDS) return b.ev.halt(el.span, .{ .sends = .{ .most = limits.SENDS } });
                key.* = if (b.sends == 1) "#send" else try std.fmt.allocPrint(b.a, "#send-{d}", .{b.sends});
                const t = send.trimmed(try b.neededText(el, "text"));
                if (send.refusedSend(t)) |why| {
                    const at = if (el.value("text")) |e| e.span else el.span;
                    try b.drawn.commands.append(b.a, .{ at, why });
                }
                const when = el.value("when") == null or try b.flag(el, "when");
                const label = try b.words(el);
                const style = try b.word(tree.SendStyle, el, "style") orelse .primary;
                return .{ .send = .{
                    .label = label,
                    .enabled = when and t.len > 0,
                    .text = t,
                    .style = style,
                    .starts = try b.flag(el, "starts"),
                } };
            },
            .Reset => {
                key.* = "#reset";
                const label = try b.words(el);
                return .{ .reset = .{ .label = label, .enabled = try b.changed(el.span) } };
            },
            .Canvas => {
                var all: std.ArrayList(tree.Shape) = .empty;
                const omitted = try b.shapes(el, &all);
                const d = try b.drawing(el);
                return .{ .canvas = .{
                    .width = d[0],
                    .height = d[1],
                    .label = try b.neededText(el, "label"),
                    .shapes = all.items,
                    .omitted = omitted,
                } };
            },
            .Scene => {
                var all: std.ArrayList(tree.Solid) = .empty;
                const omitted = try b.solids(el, &all);
                const d = try b.drawing(el);
                const sz = @max(try b.place(el, "size", 100.0), 1e-6);
                const yaw = try b.turn(el, "yaw", 30.0);
                const pitch = try b.turn(el, "pitch", 20.0);
                return .{ .scene = .{
                    .width = d[0],
                    .height = d[1],
                    .size = sz,
                    .yaw = yaw,
                    .pitch = pitch,
                    .label = try b.neededText(el, "label"),
                    .solids = all.items,
                    .omitted = omitted,
                } };
            },
            .Plot => return .{ .plot = try b.plot(el) },
        }
    }

    fn shownValue(b: *Builder, el: *const Element) Run!tree.Shown {
        const v: Value = try b.value(el, "value") orelse .none;
        const given = try b.value(el, "format");
        const n = v.asNumber();
        const how: ?format.Format = if (given) |f| try b.ev.formatOf(f, el.span) else null;
        const pieces: []const format.Piece = if (v == .number or v == .none)
            try format.formatNumber(b.a, n, how orelse .{})
        else
            try b.a.dupe(format.Piece, &.{.{ .text = try b.ev.written(v, el.span), .unit = false }});
        const t = try format.join(b.a, pieces);
        try b.say(t.len, el.span);
        const label = try b.neededText(el, "label");
        const tn = try b.tone(el);
        return .{
            .label = label,
            .text = t,
            .pieces = pieces,
            .number = n,
            .format = if (n != null) how else null,
            .tone = tn,
            .note = try b.someText(el, "note"),
        };
    }

    // ---- inputs ----

    const Range = struct { min: f64, max: f64, value: f64 };

    fn range(b: *Builder, el: *const Element, x: Bound) Run!Range {
        const min = try b.number(el, "min") orelse 0.0;
        const max = @max(try b.number(el, "max") orelse 1.0, min);
        // Held in silence, the input would show another value than what is calculated with.
        if (@max(@abs(min), @abs(max)) > limits.RANGE) return b.ev.halt(el.span, .{ .bounds = .{ .most = limits.RANGE } });
        if (b.state.slots[x.slot].first.asNumber()) |first| {
            if (!b.state.isSet(x.slot) and (first < min or first > max)) {
                try b.drawn.outsides.append(b.a, .{ .element = el, .slot = x.slot, .min = min, .max = max });
            }
        }
        const now = x.value.asNumber() orelse min;
        const v = std.math.clamp(now, min, max);
        // What is seen is what is calculated with: the person's value, and the text's own first one.
        if (v != now) try b.drawn.settles.append(b.a, .{ .slot = x.slot, .to = Value.num(v) });
        return .{ .min = min, .max = max, .value = v };
    }

    fn input(b: *Builder, el: *const Element, x: Bound) Run!Part {
        const name = x.name;
        const label = try b.neededText(el, "label");
        // Those with options share what is chosen; others would each hold the value to their own.
        const shared = el.is("Select") or el.is("Segment") or el.is("Choice") or el.is("Checklist");
        if (!shared and (try b.inputs.getOrPut(b.a, x.slot)).found_existing) {
            return b.ev.halt(el.span, .{ .shared_input = .{ .name = name } });
        }
        if (el.is("Slider")) {
            const r = try b.range(el, x);
            const given = try b.number(el, "step");
            const step: f64 = if (given != null and given.? > 0.0) given.? else 1.0;
            const u = try b.unit(el);
            return .{ .slider = .{ .name = name, .label = label, .min = r.min, .max = r.max, .step = step, .unit = u, .value = r.value, .assumed = try b.assumed(el, x) } };
        }
        if (el.is("Step")) {
            const r = try b.range(el, x);
            return .{ .step = .{ .name = name, .label = label, .min = r.min, .max = r.max, .unit = try b.unit(el), .value = r.value } };
        }
        if (el.is("Field")) {
            const is_number = x.value == .number;
            const kind = try b.word(tree.FieldKind, el, "kind") orelse if (is_number) tree.FieldKind.number else .text;
            // As it is typed, not as it is read: no commas.
            const v: []const u8 = switch (x.value) {
                .number => |n| try number_.display(b.a, n),
                .text => |t| t,
                else => "",
            };
            const placeholder = try b.someText(el, "placeholder");
            return .{ .field = .{ .name = name, .label = label, .kind = kind, .value = v, .placeholder = placeholder, .assumed = try b.assumed(el, x) } };
        }
        if (el.is("Checkbox")) {
            return .{ .checkbox = .{ .name = name, .label = label, .checked = x.value.holds(), .@"switch" = try b.flag(el, "switch") } };
        }
        if (el.is("Play")) return .{ .play = .{ .name = name, .label = label, .on = x.value.holds() } };
        if (el.is("Checklist")) {
            const o = try b.options(el);
            try b.offer(el, x.slot, o.options, o.omitted);
            const chosen = x.value.items();
            const v = try b.a.alloc(Scalar, chosen.len);
            for (chosen, v) |c, *s| s.* = c.scalar();
            return .{ .checklist = .{ .name = name, .label = label, .options = o.options, .value = v, .omitted = o.omitted } };
        }
        if (el.is("Sound")) return .{ .sound = try b.sound(el, name, label, x.value.holds()) };
        if (el.is("Select")) return .{ .select = try b.choices(el, x, label) };
        if (el.is("Segment")) return .{ .segment = try b.choices(el, x, label) };
        return .{ .choice = try b.choices(el, x, label) };
    }

    const Options = struct { options: []const tree.Choosable, omitted: usize };

    fn options(b: *Builder, el: *const Element) Run!Options {
        var c: struct {
            out: std.ArrayList(tree.Choosable) = .empty,
            over: usize = 0,

            fn run(c: *@This(), bb: *Builder, option: *const Element) Run!void {
                if (c.out.items.len >= limits.ITEMS) {
                    c.over += 1;
                    return;
                }
                const v: Value = try bb.value(option, "value") orelse .none;
                const label = try bb.someText(option, "label") orelse try bb.written(v, option.span);
                const note = try bb.someText(option, "note");
                const badge = try bb.someText(option, "badge");
                const t = try bb.word(tree.Tone, option, "tone");
                const col = try bb.color(option, "color");
                try c.out.append(bb.a, .{ .value = v.scalar(), .label = label, .note = note, .badge = badge, .tone = t, .color = col });
            }
        } = .{};
        const omitted = try b.within(el, Each.of(@TypeOf(c), &c));
        try b.leaveOut(c.over, el.span);
        return .{ .options = c.out.items, .omitted = omitted + c.over };
    }

    fn choices(b: *Builder, el: *const Element, x: Bound, label: []const u8) Run!tree.Choices {
        const o = try b.options(el);
        try b.offer(el, x.slot, o.options, o.omitted);
        if (el.is("Choice")) try b.drawn.choices.append(b.a, .{ .element = el, .count = o.options.len + o.omitted });
        const slot = b.state.slots[x.slot];
        const other = b.state.isOther(x.slot);
        return .{
            .name = x.name,
            .label = label,
            .options = o.options,
            .takes_other = el.is("Choice") and slot.other,
            .other = if (other) x.value.asText() else null,
            .value = x.value.scalar(),
            .assumed = try b.assumed(el, x),
            .omitted = o.omitted,
        };
    }

    fn offerOf(b: *Builder, slot: usize) Allocator.Error!*Offer {
        const got = try b.offers.getOrPut(b.a, slot);
        if (!got.found_existing) got.value_ptr.* = .{};
        return got.value_ptr;
    }

    /// Adds the options of a part to what is offered for its state.
    fn offer(b: *Builder, el: *const Element, slot: usize, all: []const tree.Choosable, omitted: usize) Allocator.Error!void {
        const o = try b.offerOf(slot);
        try o.parts.append(b.a, el);
        if (o.first == null and all.len > 0) o.first = all[0].value;
        o.omitted = o.omitted or omitted > 0;
        for (all) |c| try o.values.append(b.a, c.value);
    }

    // ---- drawings ----

    /// The width and the height of a drawing or a scene.
    fn drawing(b: *Builder, el: *const Element) Run![2]f64 {
        const width = std.math.clamp(try b.place(el, "width", 400.0), 1.0, LARGEST);
        const height = std.math.clamp(try b.place(el, "height", 200.0), 1.0, LARGEST);
        const most = width * limits.TALL;
        if (height > most) try b.drawn.talls.append(b.a, el);
        return .{ width, @min(height, most) };
    }

    fn countShape(b: *Builder, span: Span) Run!void {
        b.shape_count += 1;
        if (b.shape_count > limits.SHAPES) return b.ev.halt(span, .{ .shapes = .{ .most = limits.SHAPES } });
    }

    fn press(b: *Builder, el: *const Element) Run!?tree.Press {
        const x = try b.bound(el) orelse return null;
        const v: Value = try b.value(el, "value") orelse .none;
        const o = try b.offerOf(x.slot);
        o.pressed = true;
        try o.values.append(b.a, v.scalar());
        // Step by step: lists of lists take long to compare.
        var on = false;
        if (x.value == .list) {
            for (x.value.list.items) |item| {
                if (try b.ev.same(item, v, el.span)) {
                    on = true;
                    break;
                }
            }
        } else {
            on = try b.ev.same(x.value, v, el.span);
        }
        return .{ .name = x.name, .value = v.scalar(), .on = on };
    }

    fn paint(b: *Builder, el: *const Element, line: bool) Run!tree.Paint {
        const fill = try b.color(el, "fill");
        const stroke = try b.color(el, "stroke");
        // Nothing said: a line is drawn, and a shape is filled.
        const bare = fill == null and stroke == null;
        const given = try b.value(el, "dash");
        var dash: std.ArrayList(f64) = .empty;
        if (given) |d| for (d.items()) |v| {
            const n = v.asNumber() orelse continue;
            if (dash.items.len == 8) break;
            try dash.append(b.a, std.math.clamp(n, 0.0, FAR));
        };
        var sum: f64 = 0;
        for (dash.items) |n| sum += n;
        if (sum <= 0.0) dash.clearRetainingCapacity();
        return .{
            .fill = fill orelse if (bare and !line) tree.Color.ink else .none,
            .stroke = stroke orelse if (bare and line) tree.Color.ink else .none,
            .width = try b.size(el, "width", 2.0),
            .dash = dash.items,
        };
    }

    fn pointAt(v: Value, name: []const u8) f64 {
        if (v != .record) return 0.0;
        const got = v.record.get(name) orelse return clampFar(0.0);
        return clampFar(got.asNumber() orelse 0.0);
    }

    fn points(b: *Builder, v: Value, span: Span) Run![]const tree.Point {
        const items = v.items();
        try b.ev.lookFor(items, span);
        const out = try b.a.alloc(tree.Point, items.len);
        for (items, out) |i, *p| p.* = .{ .x = pointAt(i, "x"), .y = pointAt(i, "y") };
        return out;
    }

    const ShapeList = struct {
        out: *std.ArrayList(tree.Shape),
        inner: usize = 0,

        fn run(c: *@This(), b: *Builder, e: *const Element) Run!void {
            const s = try b.shape(e);
            c.inner += s.omitted;
            try c.out.append(b.a, s.shape);
        }
    };

    fn shapes(b: *Builder, el: *const Element, out: *std.ArrayList(tree.Shape)) Run!usize {
        var c: ShapeList = .{ .out = out };
        const omitted = try b.within(el, Each.of(ShapeList, &c));
        return omitted + c.inner;
    }

    const OneShape = struct { shape: tree.Shape, omitted: usize };

    fn shape(b: *Builder, el: *const Element) Run!OneShape {
        try b.countShape(el.span);
        var omitted: usize = 0;
        const x = try b.place(el, "x", 0.0);
        const y = try b.place(el, "y", 0.0);
        var form: tree.Form = undefined;
        if (el.is("Group")) {
            var all: std.ArrayList(tree.Shape) = .empty;
            omitted = try b.shapes(el, &all);
            form = .{ .group = .{ .x = x, .y = y, .scale = try b.place(el, "scale", 1.0), .shapes = all.items } };
        } else if (el.is("Path")) {
            const given = try b.value(el, "points");
            const pts: []const tree.Point = if (given) |v| try b.points(v, el.span) else &.{};
            var d = try b.text(el, "d");
            try b.ev.spend(if (d) |t| t.len else 0, el.span);
            const p = try b.paint(el, true);
            if (d) |t| {
                if (!(pts.len == 0 and isPath(t))) d = null;
            }
            const close = try b.flag(el, "close") or (d == null and p.fill != .none);
            form = .{ .path = .{ .d = d, .points = pts, .close = close, .x = x, .y = y, .paint = p } };
        } else if (el.is("Line")) {
            const x1 = try b.place(el, "x1", 0.0);
            const y1 = try b.place(el, "y1", 0.0);
            const x2 = try b.place(el, "x2", 0.0);
            const y2 = try b.place(el, "y2", 0.0);
            const arrow = try b.flag(el, "arrow");
            form = .{ .line = .{ .x1 = x1, .y1 = y1, .x2 = x2, .y2 = y2, .arrow = arrow, .paint = try b.paint(el, true) } };
        } else if (el.is("Circle")) {
            const r = try b.size(el, "r", 0.0);
            const ry = try b.size(el, "ry", r);
            form = .{ .circle = .{ .x = x, .y = y, .r = r, .ry = ry, .paint = try b.paint(el, false) } };
        } else if (el.is("Rect")) {
            const w = try b.size(el, "w", 0.0);
            const h = try b.size(el, "h", 0.0);
            const radius = try b.size(el, "radius", 0.0);
            form = .{ .rect = .{ .x = x, .y = y, .w = w, .h = h, .radius = radius, .paint = try b.paint(el, false) } };
        } else if (el.is("Label")) {
            const sz = try b.size(el, "size", 12.0);
            const align_ = try b.word(tree.Anchor, el, "align") orelse .start;
            const weight = try b.word(tree.Weight, el, "weight") orelse .normal;
            const fill = try b.color(el, "fill") orelse .ink;
            form = .{ .label = .{ .x = x, .y = y, .size = sz, .@"align" = align_, .weight = weight, .fill = fill, .text = try b.words(el) } };
        } else {
            form = .{ .tag = .{ .x = x, .y = y, .text = try b.words(el) } };
        }
        const rotate = try b.turn(el, "rotate", 0.0);
        const opacity = try b.partOfOne(el, "opacity", 1.0);
        const pressed = try b.press(el);
        return .{ .shape = .{ .form = form, .rotate = rotate, .opacity = opacity, .press = pressed, .at = el.span }, .omitted = omitted };
    }

    const SolidList = struct {
        out: *std.ArrayList(tree.Solid),
        inner: usize = 0,

        fn run(c: *@This(), b: *Builder, e: *const Element) Run!void {
            const s = try b.solid(e);
            c.inner += s.omitted;
            try c.out.append(b.a, s.solid);
        }
    };

    fn solids(b: *Builder, el: *const Element, out: *std.ArrayList(tree.Solid)) Run!usize {
        var c: SolidList = .{ .out = out };
        const omitted = try b.within(el, Each.of(SolidList, &c));
        return omitted + c.inner;
    }

    const OneSolid = struct { solid: tree.Solid, omitted: usize };

    fn solid(b: *Builder, el: *const Element) Run!OneSolid {
        try b.countShape(el.span);
        var omitted: usize = 0;
        const x = try b.place(el, "x", 0.0);
        const y = try b.place(el, "y", 0.0);
        const z = try b.place(el, "z", 0.0);
        const col = try b.color(el, "color") orelse tree.Color{ .series = 0 };
        var form: tree.Body = undefined;
        if (el.is("Body")) {
            var all: std.ArrayList(tree.Solid) = .empty;
            omitted = try b.solids(el, &all);
            const tx = try b.turn(el, "turnX", 0.0);
            const ty = try b.turn(el, "turnY", 0.0);
            const tz = try b.turn(el, "turnZ", 0.0);
            form = .{ .body = .{ .x = x, .y = y, .z = z, .turn_x = tx, .turn_y = ty, .turn_z = tz, .scale = try b.place(el, "scale", 1.0), .solids = all.items } };
        } else if (el.is("Sphere")) {
            form = .{ .sphere = .{ .x = x, .y = y, .z = z, .r = try b.size(el, "r", 0.0), .color = col } };
        } else if (el.is("Box")) {
            const w = try b.size(el, "w", 0.0);
            const h = try b.size(el, "h", 0.0);
            form = .{ .box = .{ .x = x, .y = y, .z = z, .w = w, .h = h, .d = try b.size(el, "d", 0.0), .color = col } };
        } else if (el.is("Tube")) {
            const r = try b.size(el, "r", 0.0);
            const x1 = try b.place(el, "x1", 0.0);
            const y1 = try b.place(el, "y1", 0.0);
            const z1 = try b.place(el, "z1", 0.0);
            const x2 = try b.place(el, "x2", 0.0);
            const y2 = try b.place(el, "y2", 0.0);
            const z2 = try b.place(el, "z2", 0.0);
            form = .{ .tube = .{ .x1 = x1, .y1 = y1, .z1 = z1, .x2 = x2, .y2 = y2, .z2 = z2, .r = r, .r2 = try b.size(el, "r2", r), .color = col } };
        } else if (el.is("Surface")) {
            const heights_ = try b.heights(el);
            const w = try b.size(el, "w", 0.0);
            const d = try b.size(el, "d", 0.0);
            form = .{ .surface = .{ .heights = heights_, .w = w, .d = d, .x = x, .y = y, .z = z, .color = col, .color2 = try b.color(el, "color2") orelse col } };
        } else {
            form = .{ .mark = .{ .x = x, .y = y, .z = z, .text = try b.words(el) } };
        }
        const opacity = try b.partOfOne(el, "opacity", 1.0);
        const pressed = try b.press(el);
        return .{ .solid = .{ .form = form, .opacity = opacity, .press = pressed }, .omitted = omitted };
    }

    /// The rows of a surface, all as long as the shortest; none where they make no surface.
    fn heights(b: *Builder, el: *const Element) Run![]const []const f64 {
        const v: Value = try b.value(el, "heights") orelse .none;
        var rows: std.ArrayList([]f64) = .empty;
        var shortest: ?usize = null;
        for (v.items()) |r| {
            const row = r.items();
            try b.ev.spend(1 + row.len, el.span);
            const out = try b.a.alloc(f64, row.len);
            for (row, out) |h, *o| o.* = clampFar(h.asNumber() orelse 0.0);
            try rows.append(b.a, out);
            shortest = @min(shortest orelse row.len, row.len);
        }
        const least = shortest orelse 0;
        if (rows.items.len < 2 or least < 2) return &.{};
        const out = try b.a.alloc([]const f64, rows.items.len);
        for (rows.items, out) |r, *o| o.* = r[0..least];
        return out;
    }

    fn plot(b: *Builder, el: *const Element) Run!tree.Plot {
        var c: struct {
            series: std.ArrayList(tree.Series) = .empty,
            over: usize = 0,

            fn run(c: *@This(), bb: *Builder, e: *const Element) Run!void {
                if (c.series.items.len >= limits.ITEMS) {
                    c.over += 1;
                    return;
                }
                const v: Value = try bb.value(e, "points") orelse .none;
                const given = v.items();
                try bb.ev.lookFor(given, e.span);
                var pts: std.ArrayList(tree.PlotPoint) = .empty;
                for (given) |p| {
                    if (p != .record) continue;
                    try pts.append(bb.a, .{
                        .x = if (p.record.get("x")) |x| x.scalar() else .none,
                        .y = if (p.record.get("y")) |y| y.asNumber() else null,
                    });
                }
                for (pts.items) |p| if (p.x == .text) try bb.say(p.x.text.len, e.span);
                const next: tree.Color = .{ .series = @intCast(c.series.items.len % 6) };
                const kind = try bb.word(tree.SeriesKind, e, "kind") orelse .line;
                const col = try bb.color(e, "color") orelse next;
                const dash = try bb.flag(e, "dash");
                try c.series.append(bb.a, .{ .kind = kind, .color = col, .dash = dash, .label = try bb.someText(e, "label"), .points = pts.items });
            }
        } = .{};
        const omitted = try b.within(el, Each.of(@TypeOf(c), &c));
        try b.leaveOut(c.over, el.span);
        const height = std.math.clamp(try b.place(el, "height", 180.0), 40.0, 1000.0);
        const min = try b.number(el, "min");
        const max = try b.number(el, "max");
        const u = try b.unit(el);
        return .{
            .height = height,
            .min = min,
            .max = max,
            .unit = u,
            .label = try b.neededText(el, "label"),
            .series = c.series.items,
            .omitted = omitted + c.over,
        };
    }

    fn tooLong(b: *Builder, span: Span) error{Halt} {
        return b.ev.halt(span, .{ .sound = .{ .notes = limits.NOTES, .seconds = limits.SOUND_SECONDS } });
    }

    fn sound(b: *Builder, el: *const Element, name: []const u8, label: []const u8, on: bool) Run!tree.Sound {
        var c: struct {
            notes: std.ArrayList(tree.Note) = .empty,

            fn run(c: *@This(), bb: *Builder, e: *const Element) Run!void {
                // A pitch there is not is a rest.
                const given = try bb.value(e, "pitch") orelse return;
                const pitch = tree.pitch(given) orelse return;
                const at = @max(try bb.number(e, "at") orelse 0.0, 0.0);
                const length = @max(try bb.number(e, "length") orelse 0.0, 0.02);
                if (c.notes.items.len >= limits.NOTES or at + length > limits.SOUND_SECONDS) return bb.tooLong(e.span);
                const wave = try bb.word(tree.Wave, e, "wave") orelse .sine;
                const volume = try bb.partOfOne(e, "volume", 0.5);
                try c.notes.append(bb.a, .{ .pitch = pitch, .at = at, .length = length, .wave = wave, .volume = volume, .fade = try bb.flag(e, "fade") });
            }
        } = .{};
        const omitted = try b.within(el, Each.of(@TypeOf(c), &c));
        var length = try b.number(el, "length");
        if (length) |l| {
            if (!(l > 0.0)) length = null;
        }
        if (length) |l| {
            if (l > limits.SOUND_SECONDS) return b.tooLong(el.span);
        }
        return .{ .name = name, .label = label, .on = on, .repeats = try b.flag(el, "loop"), .length = length, .notes = c.notes.items, .omitted = omitted };
    }

    /// gasho-ui's JSON.
    fn figure(b: *Builder, el: *const Element) Run!json.Value {
        var out: json.Object = .empty;
        try out.put(b.a, "v", .{ .int = 1 });
        const component = if (el.part) |p| p.figure() orelse "" else "";
        try out.put(b.a, "component", .{ .string = component });
        for (el.attributes) |a| {
            const v = try b.value(el, a.name) orelse continue;
            // A name alone, as Value takes it.
            const made = if (std.mem.eql(u8, a.name, "format") and v == .text)
                try (try b.ev.formatOf(v, a.span)).toJson(b.a)
            else
                try b.ev.jsonOf(v, a.span);
            try b.say(textsOf(made), a.span);
            try out.put(b.a, a.name, made);
        }
        return .{ .object = out };
    }
};

pub fn leftOut(a: Allocator, count: usize) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "ほか {d} 件は省いています", .{count});
}

/// The bytes of the texts in a figure's JSON, the names of its fields too.
fn textsOf(v: json.Value) usize {
    switch (v) {
        .string => |t| return t.len,
        .array => |all| {
            var n: usize = 0;
            for (all.items) |i| n += textsOf(i);
            return n;
        },
        .object => |o| {
            var n: usize = 0;
            for (o.keys(), o.values()) |k, x| n += k.len + textsOf(x);
            return n;
        },
        else => return 0,
    }
}
