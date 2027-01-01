// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The rules of the parts (g2rusl/src/types/rules.rs): what an attribute may be beyond its type, and how the parts are
//! used together.

const std = @import("std");
const Allocator = std.mem.Allocator;
const catalog = @import("../catalog.zig");
const format = @import("../format.zig");
const limits = @import("../limits.zig");
const txt = @import("../text.zig");
const syntax = @import("../syntax.zig");
const send = @import("../send.zig");
const tree = @import("../tree.zig");
const types = @import("../types.zig");
const number = @import("../number.zig");
const Checker = types.Checker;
const Type = types.Type;
const Place = types.Place;
const Error = types.Error;
const Span = syntax.Span;
const Name = syntax.Name;
const Expr = syntax.Expr;
const Element = syntax.Element;
const Declaration = syntax.Declaration;
const Part = catalog.Part;

/// What a Send may say that starts a piece of work: nouns before して or する, and verbs before て.
const WORKS = [_][]const u8{
    "実装",
    "修正",
    "マージ",
    "削除",
    "デプロイ",
    "リリース",
    "コミット",
    "リファクタ",
    "リファクタリング",
    "再起動",
    "変更",
    "更新",
    "追加",
    "作成",
    "着手",
    "起動",
    "ロールバック",
    "インストール",
};
const VERBS = [_][]const u8{
    "直し",
    "消し",
    "作っ",
    "始め",
    "流し",
    "戻し",
    "書き換え",
    "置き換え",
    "取り除い",
    "組み込ん",
    "上げ",
    "ようにし",
};

/// What follows "〜して" when it asks: not "〜しています", "〜してある".
fn asks(after: []const u8) bool {
    if (after.len == 0 or !txt.isAlphanumeric(txt.decode(after, 0).c)) return true;
    for ([_][]const u8{ "ください", "下さい", "ほしい", "欲しい", "くれ", "もら", "いただ", "頂", "おいて", "進め" }) |w| {
        if (std.mem.startsWith(u8, after, w)) return true;
    }
    return false;
}

fn find(a: Allocator, text: []const u8, word: []const u8, endings: []const []const u8) Allocator.Error!?[]const u8 {
    var from: usize = 0;
    while (std.mem.indexOfPos(u8, text, from, word)) |at| {
        const after = text[at + word.len ..];
        for (endings) |end| {
            if (std.mem.startsWith(u8, after, end) and asks(after[end.len..])) return try std.mem.concat(a, u8, &.{ word, end });
        }
        from = at + word.len;
    }
    return null;
}

/// The words in `text` that ask for work to be started, if any do.
pub fn asksForWork(a: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    for (WORKS) |w| {
        if (try find(a, text, w, &.{ "して", "を進めて", "を始めて", "する", "を頼む", "をお願いします", "お願いします" })) |out| return out;
    }
    for (VERBS) |v| {
        if (try find(a, text, v, &.{ "て", "で" })) |out| return out;
    }
    return null;
}

/// Whether `d` is a path as SVG writes it: commands with as many numbers as each takes, from an M.
pub fn isPath(d: []const u8) bool {
    var rest = trimStart(d);
    var command: ?struct { u8, usize } = null;
    var numbers: usize = 0;
    if (rest.len == 0 or (rest[0] != 'M' and rest[0] != 'm')) return false;
    while (rest.len > 0) {
        const c = rest[0];
        const takes: ?usize = switch (std.ascii.toUpper(c)) {
            'M', 'L', 'T' => 2,
            'H', 'V' => 1,
            'C' => 6,
            'S', 'Q' => 4,
            'A' => 7,
            'Z' => 0,
            else => null,
        };
        if (takes) |t| {
            if (command) |have| {
                if (!complete(have[1], numbers)) return false;
            }
            command = .{ c, t };
            numbers = 0;
            rest = rest[1..];
        } else {
            // The flags of an arc may be written without a space after them.
            const flag = command != null and std.ascii.toUpper(command.?[0]) == 'A' and (numbers % 7 == 3 or numbers % 7 == 4);
            const length = if (flag) @as(usize, @intFromBool(c == '0' or c == '1')) else numberLength(rest);
            if (length == 0) return false;
            rest = rest[length..];
            numbers += 1;
        }
        rest = trimStart(rest);
        if (rest.len > 0 and rest[0] == ',') rest = trimStart(rest[1..]);
    }
    return command == null or complete(command.?[1], numbers);
}

fn trimStart(s: []const u8) []const u8 {
    return txt.trimStartBy(s, txt.isWhitespace);
}

fn complete(takes: usize, numbers: usize) bool {
    return if (takes == 0) numbers == 0 else numbers > 0 and numbers % takes == 0;
}

fn digitsAt(s: []const u8, from: usize) usize {
    var i = from;
    while (i < s.len and std.ascii.isDigit(s[i])) i += 1;
    return i - from;
}

/// The length of the number `text` starts with; 0 when it does not.
fn numberLength(s: []const u8) usize {
    var at: usize = @intFromBool(s.len > 0 and (s[0] == '+' or s[0] == '-'));
    const whole = digitsAt(s, at);
    at += whole;
    var fraction: usize = 0;
    if (at < s.len and s[at] == '.') {
        fraction = digitsAt(s, at + 1);
        at += 1 + fraction;
    }
    if (whole + fraction == 0) return 0;
    if (at < s.len and (s[at] == 'e' or s[at] == 'E')) {
        const sign: usize = @intFromBool(at + 1 < s.len and (s[at + 1] == '+' or s[at + 1] == '-'));
        const exponent = digitsAt(s, @min(at + 1 + sign, s.len));
        if (exponent > 0) at += 1 + sign + exponent;
    }
    return at;
}

/// The literal a value ends in: each of a condition's two.
fn ends(a: Allocator, e: *const Expr, out: *std.ArrayList(*const Expr)) Allocator.Error!void {
    if (e.kind == .cond) {
        try ends(a, &e.kind.cond[1], out);
        try ends(a, &e.kind.cond[2], out);
    } else {
        try out.append(a, e);
    }
}

fn pointed(ty: Type) bool {
    if (ty != .list) return true;
    return switch (ty.list.of) {
        .any, .nothing => true,
        .record => |r| types.fieldOf(r.fields, "x") != null and types.fieldOf(r.fields, "y") != null,
        else => false,
    };
}

/// What the attribute may be, by what it takes and by its part.
pub fn attribute(c: *Checker, el: *const Element, takes: *const catalog.Attribute, a: *const syntax.Attribute, ty: Type) Error!void {
    const span = a.value.span;
    const name = takes.name;
    const place = try c.print("<{s}> の {s} ", .{ el.name, name });
    switch (takes.takes) {
        .word => |words| {
            try c.want(ty, .text, span, place);
            var all: std.ArrayList(*const Expr) = .empty;
            try ends(c.a, &a.value, &all);
            for (all.items) |e| {
                const word = e.literalText() orelse continue;
                const known = for (words) |w| {
                    if (std.mem.eql(u8, w, word)) break true;
                } else false;
                if (known) continue;
                const message = try c.print("{s} に「{s}」はありません。", .{ name, try c.shown(word) });
                if (c.keeps("T11", e.span, message)) {
                    const otherwise = try c.print("{s} から選びます", .{try c.joined(words, "・")});
                    try c.err("T11", e.span, message, try c.perhaps(word, words, e.span, otherwise));
                }
            }
        },
        .color => {
            try c.want(ty, .text, span, place);
            var all: std.ArrayList(*const Expr) = .empty;
            try ends(c.a, &a.value, &all);
            for (all.items) |e| {
                const word = e.literalText() orelse continue;
                if (tree.Color.read(word) != null) continue;
                const hint = try c.print("{s} か、#rrggbb で書きます", .{try c.joined(tree.Color.NAMES, "・")});
                try c.err("T11", e.span, try c.print("{s} に「{s}」という色はありません。", .{ name, try c.shown(word) }), hint);
            }
        },
        .any => {},
        else => try c.want(ty, takes.takes, span, place),
    }
    if ((el.is("Series") or el.is("Path")) and std.mem.eql(u8, name, "points")) {
        if (!pointed(ty)) try c.err("T13", span, "points の 1 つずつに、x と y が要ります。", "並び.map(p => ({ x: 数, y: 数 })) の形にします");
    } else if (el.is("Surface") and std.mem.eql(u8, name, "heights")) {
        const rows = ty != .list or switch (ty.list.of) {
            .list => |row| row.of == .number or row.of == .any or row.of == .nothing,
            .any, .nothing => true,
            else => false,
        };
        if (!rows) try c.err("T13", span, "heights には、数の並びの並びを渡します。", "並び.map(z => 並び.map(x => 高さ)) の形にします");
    } else if (el.is("Path") and std.mem.eql(u8, name, "d")) {
        if (a.value.literalText()) |d| {
            if (!isPath(d)) try c.err("T13", span, "d が SVG の道筋として読めません。", "M から始め、M L H V C S Q T A Z と、それぞれに要るだけの数で書きます");
        }
    } else if (el.is("Note") and std.mem.eql(u8, name, "pitch")) {
        const wrong = if (a.value.literal()) |v|
            (v != .number and v != .text) or tree.pitch(v) == null
        else
            ty == .list or ty == .record or ty == .flag;
        if (wrong) try c.err("T14", span, "音の高さが読めません。", "\"C4\"・\"F#3\" のような音名か、20〜12000 の周波数（Hz）で書きます");
    } else if (el.is("Link") and std.mem.eql(u8, name, "href")) {
        if (a.value.literalText()) |h| {
            if (!std.mem.startsWith(u8, h, "https://")) try c.err("D05", span, "リンクは https:// だけです。", "https:// で始まる URL にします");
        }
    }
}

/// The declaration of the state `el` binds, seen here.
fn boundOf(c: *const Checker, el: *const Element) ?*const Declaration {
    const v = el.value("bind") orelse return null;
    return c.declared(c.stateOf(v) orelse return null);
}

fn numberOf(el: *const Element, name: []const u8) ?f64 {
    const e = el.value(name) orelse return null;
    return e.literalNumber();
}

/// The rules of one part.
pub fn partRules(c: *Checker, el: *const Element, part: *const Part, place: Place) Error!void {
    const bound = boundOf(c, el);
    const name = part.name;
    const eq = std.mem.eql;
    if (eq(u8, name, "Slider") or eq(u8, name, "Step")) {
        if (numberOf(el, "min")) |min| if (numberOf(el, "max")) |max| if (el.attribute("min")) |at| {
            if (min >= max) {
                const message = try c.print("min（{s}）が max（{s}）より小さくありません。", .{ try number.display(c.a, min), try number.display(c.a, max) });
                try c.err("D02", at.span, message, "min に小さいほう、max に大きいほうを書きます");
            } else if (bound) |d| {
                if (d.value.literalNumber()) |first| {
                    if (first < min or first > max) {
                        const message = try c.print("「{s}」の初めの値 {s} が、<{s}> の範囲（{s}〜{s}）の外です。", .{
                            c.text(d.name), try number.display(c.a, first), name, try number.display(c.a, min), try number.display(c.a, max),
                        });
                        try c.err("D02", d.value.span, message, "初めの値を範囲に入れるか、min・max を広げます");
                    }
                }
            }
        };
    } else if (eq(u8, name, "Canvas") or eq(u8, name, "Scene")) {
        if (numberOf(el, "width")) |width| if (numberOf(el, "height")) |height| if (el.attribute("height")) |at| {
            if (height > @max(width, 1.0) * limits.TALL) {
                const message = try c.print("<{s}> の height（{s}）が、width（{s}）の {s} 倍を超えています。", .{
                    name, try number.display(c.a, height), try number.display(c.a, width), try number.display(c.a, limits.TALL),
                });
                try c.err("D02", at.span, message, try tooTall(c.a));
            }
        };
    } else if (eq(u8, name, "Choice") or eq(u8, name, "Select") or eq(u8, name, "Segment")) {
        try options(c, el, part, bound);
    } else if (eq(u8, name, "Sound")) {
        if (bound) |d| {
            const lit = d.value.literal();
            if (lit != null and lit.? == .flag and lit.?.flag) {
                const hint = try c.print("state {s} = false から始めます", .{c.text(d.name)});
                try c.err("D17", d.value.span, "音は、利用者が押すまで鳴らせません。", hint);
            }
        }
    } else if (eq(u8, name, "Send")) {
        try sendRules(c, el);
    } else if (eq(u8, name, "Path") and el.value("d") == null and el.value("points") == null and !c.document.cut) {
        try c.err("T12", el.span, "<Path> に d か points が要ります。", "d=\"M0 0 L10 10\" か points={並び} と書きます");
    }
    if ((part.group == .draw or part.group == .solid) and el.attribute("bind") != null and el.attribute("value") == null) {
        const message = try c.print("<{s}> を押したときの value がありません。", .{name});
        try c.err("T12", el.span, message, "value={…} に、state に入れる値を書きます");
    }
    if (part.group == .figure) try figure(c, el, part, place);
}

fn containsText(all: []const []const u8, t: []const u8) bool {
    for (all) |x| if (std.mem.eql(u8, x, t)) return true;
    return false;
}

fn optionValues(a: Allocator, all: []const *const Element) Allocator.Error!?[]const []const u8 {
    const out = try a.alloc([]const u8, all.len);
    for (all, out) |o, *v| {
        const e = o.value("value") orelse return null;
        v.* = e.literalText() orelse return null;
    }
    return out;
}

fn options(c: *Checker, el: *const Element, part: *const Part, bound: ?*const Declaration) Error!void {
    // What is repeated, or shown on a condition, is counted and looked at when it is drawn.
    const all = try writtenOptions(c.a, el) orelse return;
    const count = all.len;
    if (std.mem.eql(u8, part.name, "Choice") and (count < 2 or count > 5) and !c.document.cut) {
        const hint = optionsHint(count);
        const message = try c.print("Choice の選択肢は 2〜5 個です（{d} 個あります）。", .{count});
        try c.err("D03", el.span, message, hint);
    }
    const d = bound orelse return;
    const values = try optionValues(c.a, all) orelse return;
    const first = d.value.literalText() orelse return;
    if (first.len == 0 or count == 0 or containsText(values, first)) return;
    const message = try c.print("「{s}」の初めの値「{s}」が、選択肢にありません。", .{ c.text(d.name), try c.shown(first) });
    if (c.keeps("D03", d.value.span, message)) {
        try c.err("D03", d.value.span, message, try c.perhaps(first, values, d.value.span, "選んでいない状態で始めるなら \"\" にします"));
    }
}

fn starts(e: *const Element) bool {
    const v = e.value("starts") orelse return false;
    const lit = v.literal() orelse return true;
    return !(lit == .flag and !lit.flag);
}

fn primary(e: *const Element) bool {
    const v = e.value("style") orelse return true;
    const t = v.literalText() orelse return false;
    return std.mem.eql(u8, t, "primary");
}

fn countOf(all: []const *const Element, comptime is: fn (*const Element) bool) usize {
    var n: usize = 0;
    for (all) |e| n += @intFromBool(is(e));
    return n;
}

fn sendRules(c: *Checker, el: *const Element) Error!void {
    try c.sends.append(c.a, el);
    const count = c.sends.items.len;
    if (count > limits.SENDS) {
        const message = try c.print("会話に送るボタンは {d} つまでです。", .{limits.SENDS});
        try c.err("D04", el.span, message, "選ぶものは Choice にまとめ、送るボタンは 1 つにします");
        // Its text is not looked through: there may be as many as there are steps.
        return;
    }
    if (primary(el) and countOf(c.sends.items, primary) > 1) {
        try c.err("D04", el.span, "主のボタンは 1 つだけです。", "もう片方に style=\"secondary\" を付けます");
    }
    if (starts(el) and countOf(c.sends.items, starts) > 1) {
        try c.err("D04", el.span, "引いて送るもの（starts）は 1 つだけです。", "もう片方の starts を外します");
    }
    if (el.value("text")) |text| {
        if (try refused(c, text)) |why| {
            const p = why.problem();
            try c.err("D21", text.span, p[0], p[1]);
        }
    }
    if (!starts(el)) {
        if (el.value("text")) |text| {
            if (try asksForWork(c.a, try said(c, text))) |work| {
                const message = try c.print("「{s}」と頼む文が、1 回押すだけで送れます。", .{work});
                try c.warn("D16", el.span, message, "作業を始める文なら starts を付けます（引いて送る形になります）");
            }
        }
    }
}

/// How a text that is made of pieces may start: a set of openings, a bit each, in their order.
const Openings = u8;
const OPEN: Openings = 0b111;
const Known = std.AutoHashMapUnmanaged(struct { Name, Openings }, Openings);

/// Why the text `e` makes would not be sent, by what is written of it.
fn refused(c: *Checker, e: *const Expr) Error!?send.RefusedSend {
    var known: Known = .empty;
    const openings = try openingsOf(c, e, (send.Opening{ .blank = {} }).bit(), 0, &known);
    for (0..7) |i| {
        if (openings & (@as(u8, 1) << @intCast(i)) != 0) {
            if (send.Opening.ofBit(@intCast(i)).end()) |why| return why;
        }
    }
    return null;
}

fn readAll(open: Openings, text: []const u8) Openings {
    var out: Openings = 0;
    for (0..7) |i| {
        if (open & (@as(u8, 1) << @intCast(i)) != 0) out |= send.Opening.ofBit(@intCast(i)).read(text).bit();
    }
    return out;
}

/// How a text may start that has started as one of `from` and goes on with `e`, by what is written: a value that is
/// calculated is taken for words, as `program.check` tries what comes of it. `known` has what was found of a name.
fn openingsOf(c: *Checker, e: *const Expr, from: Openings, depth_: u32, known: *Known) Error!Openings {
    const open = from & OPEN;
    const out = from & ~OPEN;
    if (open == 0) return out;
    const depth = depth_ + 1;
    const words = (send.Opening{ .words = {} }).bit();
    var read: Openings = words;
    // Names go through as many others as there are.
    if (depth <= limits.CALLS) switch (e.kind) {
        .literal => |v| if (v == .text) {
            read = readAll(open, v.text);
        },
        .template => |parts| {
            var f = open;
            for (parts) |*p| f = try openingsOf(c, p, f, depth, known);
            read = f;
        },
        .binary => |b| switch (b.op) {
            .add => {
                var f = open;
                for (b.two) |*p| f = try openingsOf(c, p, f, depth, known);
                read = f;
            },
            .@"or", .@"and" => read = try openingsOf(c, &b.two[0], open, depth, known) | try openingsOf(c, &b.two[1], open, depth, known),
            else => {},
        },
        .cond => |three| read = try openingsOf(c, &three[1], open, depth, known) | try openingsOf(c, &three[2], open, depth, known),
        .name, .call => if (behind(c, e)) |b| {
            const key = .{ b.name, open };
            if (known.get(key)) |found| {
                read = found;
            } else {
                // Of a function that calls itself (an error of its own), while it is looked at.
                try known.put(c.a, key, words);
                read = try openingsOf(c, b.value, open, depth, known);
                try known.put(c.a, key, read);
            }
        },
        else => {},
    };
    return out | read;
}

/// The value a name is declared as, or what a function of the text gives.
fn behind(c: *const Checker, e: *const Expr) ?struct { name: Name, value: *const Expr } {
    switch (e.kind) {
        .name => |name| {
            if (c.local(name) != null) return null;
            const d = c.declared(name) orelse return null;
            if (d.keyword != .let and d.keyword != .data) return null;
            return .{ .name = name, .value = &d.value };
        },
        .call => |*call| {
            const l = c.ownFunction(call) orelse return null;
            if (l.body != .value) return null;
            return .{ .name = call.name, .value = &l.body.value };
        },
        else => return null,
    }
}

/// The words written in `e`, and in the values it names.
fn said(c: *Checker, e: *const Expr) Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var seen: std.AutoHashMapUnmanaged(Name, void) = .empty;
    var left: std.ArrayList(*const Expr) = .empty;
    try left.append(c.a, e);
    while (left.pop()) |x| {
        if (x.literalText()) |text| {
            try out.appendSlice(c.a, text);
            // What is between two pieces is a value: it does not end a sentence, and "。" would.
            try out.appendSlice(c.a, "。");
        }
        if (x.kind == .name) {
            const name = x.kind.name;
            const got = try seen.getOrPut(c.a, name);
            if (!got.found_existing) {
                if (c.declared(name)) |d| {
                    if (d.keyword == .let or d.keyword == .data) try left.append(c.a, &d.value);
                }
            }
        }
        var under = x.under();
        while (under.next()) |u| try left.append(c.a, u);
    }
    return out.items;
}

fn figure(c: *Checker, el: *const Element, part: *const Part, place: Place) Error!void {
    const data: ?*const Expr = if (std.mem.eql(u8, part.name, "BarChart") or std.mem.eql(u8, part.name, "DonutChart"))
        el.value("data")
    else if (std.mem.eql(u8, part.name, "FunnelChart"))
        el.value("stages")
    else
        null;
    const count = if (data) |e| try numbersOf(c, e) else null;
    if (count) |n| if (n <= 3) {
        try c.warn("D06", el.span, try c.print("数が {d} つだけの図です。", .{n}), "3 つ以下なら文か Value で書きます");
    };
    if (!place.source and el.attribute("source") == null) {
        try c.warn("D07", el.span, "数の出どころ（source）がありません。", "コマンド・ファイル・URL を source に書きます");
    }
}

/// How many numbers a written list of records has.
fn numbersOf(c: *Checker, e_: *const Expr) Error!?usize {
    var e = e_;
    if (e.kind == .name) {
        const d = c.declared(e.kind.name) orelse return null;
        e = &d.value;
    }
    if (e.kind != .list) return null;
    const items = e.kind.list;
    if (!try c.spendOn(items.len * types.FIELDS_STEP, e.span)) return null;
    var count: usize = 0;
    for (items) |*item| {
        if (item.kind != .record) return null;
        for (item.kind.record) |*f| count += @intFromBool(f.value.literalNumber() != null);
    }
    return count;
}

/// The rules of the parts together, once all of them are followed.
pub fn together(c: *Checker, root: *const Element) Error!void {
    if (c.over) return;
    if (root.attribute("theme")) |theme| {
        if (!c.art and !c.document.lost) {
            try c.warn("D20", theme.span, "theme（地の色）は、絵・立体・音のあるカードだけに付きます。", "theme を消します。ほかのカードは、画面の地の色のまま出ます");
        }
    }
    if (c.sends.items.len >= 2 and c.inputs.items.len == 0) {
        const span = c.sends.items[1].span;
        try c.warn("D04", span, "選択肢ごとにボタンを並べています。", "Choice と Send 1 つにすると、送る前に見比べられます");
    }
    try otherChoices(c, root);
    // What could not be read, or names nothing, may be where a name is meant.
    const astray = for (c.problems.list.items) |p| {
        if (std.mem.eql(u8, p.code, "T01") or std.mem.eql(u8, p.code, "T10")) break true;
    } else false;
    if (c.document.lost or astray) return;
    const reached = try c.uses.reached(root);
    var said_: std.AutoHashMapUnmanaged(Name, void) = .empty;
    const Unused = struct { Span, []const u8, []const u8 };
    var unused: std.ArrayList(Unused) = .empty;
    for (c.inputs.items) |input| {
        const sound = input.element.is("Sound");
        if (!sound and !reached.contains(input.state)) {
            const got = try said_.getOrPut(c.a, input.state);
            if (!got.found_existing) try unused.append(c.a, .{ input.span, input.element.name, c.text(input.state) });
        }
    }
    const sends = c.sends.items.len > 0;
    for (unused.items) |u| {
        const hint: []const u8 = if (sends)
            try c.print("Send の text に ${{{s}}} を入れるか、計算に使います", .{u[2]})
        else
            "計算に使うか、Send で会話に送ります";
        try c.err("D10", u[0], try c.print("<{s}> の「{s}」を動かしても、何も変わりません。", .{ u[1], u[2] }), hint);
    }
    var bound: std.AutoHashMapUnmanaged(Name, void) = .empty;
    for (c.inputs.items) |i| try bound.put(c.a, i.state, {});
    for (c.document.declarations) |d| {
        if (!reached.contains(d.name) and !bound.contains(d.name)) {
            try c.warn("D11", d.span, try c.print("「{s}」を使っていません。", .{c.text(d.name)}), "要らなければ消します");
        }
    }
}

const Choices = std.AutoHashMapUnmanaged(Name, []const []const u8);
const Found = std.ArrayList(struct { Span, Name, []const u8 });

/// Finds where a Choice's options are told apart with one of them left for last: whatever the person writes for
/// 「その他」 is taken for that one.
fn otherChoices(c: *Checker, root: *const Element) Error!void {
    var choices: Choices = .empty;
    for (c.inputs.items) |input| {
        if (!input.element.is("Choice")) continue;
        const text = if (c.globals[input.state]) |g| g.ty == .text else false;
        const opts = if (try writtenOptions(c.a, input.element)) |o| try optionValues(c.a, o) else null;
        if (text) if (opts) |o| try choices.put(c.a, input.state, o);
    }
    if (choices.count() == 0) return;
    var found: Found = .empty;
    for (c.document.declarations) |*d| try chains(c.a, &d.value, &choices, &found);
    try elementChains(c.a, root, &choices, &found);
    for (found.items) |f| {
        const name = c.text(f[1]);
        const message = try c.print("「{s}」で「その他」を選ぶと、「{s}」のときの値になります。", .{ name, f[2] });
        const hint = try c.print("{s} == \"{s}\" も条件に書き、最後に、どれでもないときの値を書きます", .{ name, f[2] });
        try c.warn("D19", f[0], message, hint);
    }
}

/// The options of a part when each is written there, not repeated nor shown on a condition.
fn writtenOptions(a: Allocator, el: *const Element) Allocator.Error!?[]const *const Element {
    var out: std.ArrayList(*const Element) = .empty;
    for (el.children) |*child| {
        switch (child.*) {
            .words => {},
            .part => |*e| if (e.is("Option")) try out.append(a, e) else return null,
            .value => return null,
        }
    }
    return out.items;
}

/// How to mend a Choice that has not 2 to 5 options.
pub fn optionsHint(count: usize) []const u8 {
    return if (count > 5) "Select を使います" else "選択肢を足すか、選ばせずに Send だけにします";
}

/// How to mend a drawing that is higher than TALL.
pub fn tooTall(a: Allocator) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "height を width の {s} 倍までにします。長い一覧は、絵でなく Rows か DataTable で書きます", .{try number.display(a, limits.TALL)});
}

fn elementChains(a: Allocator, el: *const Element, choices: *const Choices, found: *Found) Allocator.Error!void {
    for (el.attributes) |*attr| {
        // How the chosen one is made to stand out: another choice is simply not it.
        const takes: ?catalog.Takes = if (el.part) |p| (if (p.attribute(attr.name)) |x| x.takes else null) else null;
        var look = takes != null and (takes.? == .word or takes.? == .color);
        for ([_][]const u8{ "opacity", "width", "dash", "radius", "size" }) |n| {
            if (std.mem.eql(u8, attr.name, n)) look = true;
        }
        if (!look) try chains(a, &attr.value, choices, found);
    }
    for (el.children) |*child| {
        switch (child.*) {
            .part => |*e| try elementChains(a, e, choices, found),
            .value => |*e| try chains(a, e, choices, found),
            .words => {},
        }
    }
}

/// `state == "option"`, in either order.
fn compared(e: *const Expr) ?struct { Name, []const u8 } {
    if (e.kind != .binary or e.kind.binary.op != .equal) return null;
    const two = e.kind.binary.two;
    if (two[0].kind == .name) return .{ two[0].kind.name, two[1].literalText() orelse return null };
    if (two[1].kind == .name) return .{ two[1].kind.name, two[0].literalText() orelse return null };
    return null;
}

fn chains(a: Allocator, e: *const Expr, choices: *const Choices, found: *Found) Allocator.Error!void {
    if (e.kind == .lambda and e.kind.lambda.body == .part) {
        try elementChains(a, &e.kind.lambda.body.part, choices, found);
    }
    var start: ?Name = null;
    if (e.kind == .cond) {
        if (compared(&e.kind.cond[0])) |x| {
            if (choices.contains(x[0])) start = x[0];
        }
    }
    const state = start orelse {
        var under = e.under();
        while (under.next()) |u| try chains(a, u, choices, found);
        return;
    };
    var told: std.ArrayList([]const u8) = .empty;
    var last = e;
    while (last.kind == .cond) {
        const three = last.kind.cond;
        const x = compared(&three[0]) orelse break;
        if (x[0] != state) break;
        try told.append(a, x[1]);
        try chains(a, &three[1], choices, found);
        last = &three[2];
    }
    try chains(a, last, choices, found);
    var only: []const u8 = undefined;
    var left: usize = 0;
    for (choices.get(state).?) |o| {
        if (!containsText(told.items, o)) {
            only = o;
            left += 1;
        }
    }
    if (left == 1) try found.append(a, .{ e.span, state, only });
}

test "what asks for work" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { []const u8, ?[]const u8 }{
        .{ "案 A で実装してください。", "実装して" },
        .{ "実装して", "実装して" },
        .{ "直して", "直して" },
        .{ "A を直してください。", "直して" },
        .{ "上限 3 秒で待つようにしてください。", "ようにして" },
        .{ "この値で実装する", "実装する" },
        .{ "消してほしい", "消して" },
        .{ "修正をお願いします", "修正をお願いします" },
        .{ "案 A で進めてください。", null },
        .{ "確かめました：起動、通知。", null },
        .{ "実装しました", null },
        .{ "もう直しています", null },
        .{ "A を選びました", null },
    };
    for (cases) |case| {
        const got = try asksForWork(a, case[0]);
        if (case[1]) |want| {
            try std.testing.expectEqualStrings(want, got.?);
        } else {
            try std.testing.expect(got == null);
        }
    }
}

test "paths" {
    for ([_][]const u8{
        "M0 0",
        "M0 0 L10 10",
        "M165 68 L165 30 L60 30 M188 68 L188 48 L60 48",
        "m1-2.5.5.5z",
        "M0,0 10,10 20,0 Z",
        "M0 0 A5 5 0 01 10 10",
        "M0 0 C1 2 3 4 5 6 7 8 9 10 11 12",
        " M 1e2 -.5 H 3 V4 Q1 1 2 2 T 3 3 S 1 2 3 4",
    }) |d| try std.testing.expect(isPath(d));
    for ([_][]const u8{
        "",             "10 10 L5 5", "M",                   "M1", "M0 0 L1", "M0 0 X1 1",
        "M0 0 url(#a)", "M0 0 Z1",    "M0 0 A5 5 0 2 1 1 1",
        "M0 0 L1 1あ",
    }) |d| try std.testing.expect(!isPath(d));
}
