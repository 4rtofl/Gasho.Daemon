// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The checks of a text that is read (g2rusl/src/types.rs): its names, its types, and the rules of its parts. Nothing
//! is calculated here; what only shows when it is, `program.check` tries.

const std = @import("std");
const Allocator = std.mem.Allocator;
const catalog = @import("catalog.zig");
const diagnostic = @import("diagnostic.zig");
const limits = @import("limits.zig");
const txt = @import("text.zig");
const syntax = @import("syntax.zig");
const Value = @import("value.zig").Value;
const rules = @import("types/rules.zig");
const Uses = @import("types/uses.zig").Uses;
const Problem = diagnostic.Problem;
const Span = syntax.Span;
const Name = syntax.Name;
const Expr = syntax.Expr;
const Element = syntax.Element;
const Lambda = syntax.Lambda;
const Declaration = syntax.Declaration;
const Takes = catalog.Takes;
const Part = catalog.Part;
const Function = catalog.Function;

pub const isPath = rules.isPath;
pub const optionsHint = rules.optionsHint;
pub const tooTall = rules.tooTall;

pub const Error = Allocator.Error;

/// What the checks learned of a text without errors.
pub const Facts = struct {
    /// The person changes or sends something.
    dynamic: bool = false,
    /// What the parts that change a state say of it.
    bounds: []const Bounds = &.{},
    /// It has a drawing, a scene, a plot or a sound: its card has a color of its own.
    art: bool = false,
};

pub const Bounds = struct {
    state: Name,
    /// Its bind's place.
    span: Span,
    /// What the value of an input is one of; empty for a shape, which shows none.
    kinds: []const Takes,
    /// Of a Slider or a Step, where they are written as numbers.
    least: ?f64,
    most: ?f64,
    /// It is a Choice.
    choice: bool,
};

/// `a` is for what is kept (Facts) and for the work: an arena.
pub fn check(a: Allocator, document: *const syntax.Document, problems: *diagnostic.Problems) Error!Facts {
    const globals = try a.alloc(?Global, document.names.len());
    @memset(globals, null);
    var checker: Checker = .{
        .a = a,
        .document = document,
        .problems = problems,
        .globals = globals,
        .uses = try Uses.init(a, document),
    };
    for (document.declarations, 0..) |*d, i| try checker.declaration(i, d);
    if (document.root) |root| {
        const place: Place = .{ .source = root.attribute("source") != null };
        try checker.element(root, place);
        try rules.together(&checker, root);
    }
    const bounds = try a.alloc(Bounds, checker.inputs.items.len);
    for (checker.inputs.items, bounds) |i, *b| {
        b.* = .{
            .state = i.state,
            .span = i.span,
            .kinds = i.kinds,
            .least = if (i.element.value("min")) |e| e.literalNumber() else null,
            .most = if (i.element.value("max")) |e| e.literalNumber() else null,
            .choice = i.element.is("Choice"),
        };
    }
    return .{
        .dynamic = checker.inputs.items.len > 0 or checker.sends.items.len > 0,
        .bounds = bounds,
        .art = checker.art,
    };
}

pub const Type = union(enum) {
    any,
    nothing,
    number,
    text,
    flag,
    list: *const ListType,
    record: *const RecordType,

    pub const ListType = struct { of: Type, depth: u8 };
    pub const RecordType = struct { fields: []const TypedField, depth: u8 };

    fn depth(t: Type) u8 {
        return switch (t) {
            .list => |l| l.depth,
            .record => |r| r.depth,
            else => 0,
        };
    }

    /// A type nested deeper than a value may be is not followed: the calculation says so.
    fn listOf(a: Allocator, of: Type) Error!Type {
        const d = of.depth() + 1;
        if (d > limits.VALUE_DEPTH) return .any;
        const l = try a.create(ListType);
        l.* = .{ .of = of, .depth = d };
        return .{ .list = l };
    }

    fn recordOf(a: Allocator, fields: []const TypedField) Error!Type {
        var d: u8 = 0;
        for (fields) |f| d = @max(d, f.ty.depth());
        d += 1;
        if (d > limits.VALUE_DEPTH) return .any;
        const r = try a.create(RecordType);
        r.* = .{ .fields = fields, .depth = d };
        return .{ .record = r };
    }

    fn ofTakes(a: Allocator, takes: Takes) Error!Type {
        return switch (takes) {
            .number => .number,
            .text => .text,
            .flag => .flag,
            .list => listOf(a, .any),
            else => .any,
        };
    }

    fn ofLive(a: Allocator, fields: []const catalog.LiveField) Error!Type {
        const out = try a.alloc(TypedField, fields.len);
        for (fields, out) |f, *o| o.* = .{ .name = f.name, .ty = try ofTakes(a, f.takes) };
        return recordOf(a, out);
    }

    pub fn written(t: Type) []const u8 {
        return switch (t) {
            .any => "値",
            .nothing => "null",
            .number => "数",
            .text => "文字列",
            .flag => "true/false",
            .list => "並び",
            .record => "{ } の値",
        };
    }

    pub fn sameKind(t: Type, other: Type) bool {
        return std.meta.activeTag(t) == std.meta.activeTag(other);
    }

    pub fn isOpen(t: Type) bool {
        return t == .any or t == .nothing;
    }

    pub fn is(t: Type, takes: Takes) bool {
        return switch (takes) {
            .number => t == .number,
            .text => t == .text,
            .flag => t == .flag,
            .list => t == .list,
            .record => t == .record,
            else => true,
        };
    }
};

pub const TypedField = struct { name: []const u8, ty: Type };

pub fn fieldOf(fields: []const TypedField, name: []const u8) ?Type {
    for (fields) |f| if (std.mem.eql(u8, f.name, name)) return f.ty;
    return null;
}

pub const Global = struct {
    /// Its place in the declarations.
    declaration: usize,
    ty: Type,
};

const Local = struct {
    name: Name,
    ty: Type,
    /// The state it is given as: a function that returns parts may bind it.
    state: ?Name = null,
};

/// A part that changes a state.
pub const Input = struct {
    element: *const Element,
    state: Name,
    /// Its bind's place.
    span: Span,
    kinds: []const Takes,
};

/// Where a part is.
pub const Place = struct {
    /// The part it is in, over the repetitions and conditions; none outermost.
    container: ?*const Part = null,
    depth: usize = 0,
    /// Whether what it is in says its source.
    source: bool = false,
    /// Of an option: the type of the state it is chosen for.
    chosen: ?Type = null,
};

/// The fields one step looks through.
pub const FIELDS_STEP: usize = 16;
/// The steps a diagnostic takes: its words are made each time, also where it is told already.
const TOLD_STEPS: u32 = 8;
/// The characters of a name a message has: one as long as the text would be copied each time.
const SHOWN: usize = 80;

pub const Checker = struct {
    a: Allocator,
    document: *const syntax.Document,
    problems: *diagnostic.Problems,
    /// By name; what is declared so far.
    globals: []?Global,
    locals: std.ArrayList(Local) = .empty,
    /// The first of the locals that are seen: a function sees only its own.
    frame: usize = 0,
    /// The names said to be missing.
    missing: std.AutoHashMapUnmanaged(Name, void) = .empty,
    steps: u32 = 0,
    depth: u32 = 0,
    /// The checks have taken too long: nothing more is followed.
    over: bool = false,
    /// The functions being called.
    busy: std.ArrayList(Name) = .empty,
    part_calls: usize = 0,
    inputs: std.ArrayList(Input) = .empty,
    /// The states of the inputs, the shapes that are pressed apart.
    bound: std.AutoHashMapUnmanaged(Name, void) = .empty,
    sends: std.ArrayList(*const Element) = .empty,
    art: bool = false,
    uses: Uses,

    pub fn print(c: *Checker, comptime fmt: []const u8, args: anytype) Error![]const u8 {
        return std.fmt.allocPrint(c.a, fmt, args);
    }

    pub fn joined(c: *Checker, all: []const []const u8, sep: []const u8) Error![]const u8 {
        return std.mem.join(c.a, sep, all);
    }

    pub fn shown(c: *Checker, name: []const u8) Error![]const u8 {
        return txt.clipped(c.a, name, SHOWN);
    }

    pub fn err(c: *Checker, code: []const u8, span: Span, message: []const u8, hint: []const u8) Error!void {
        try c.tell(Problem.err(code, span, message, hint));
    }

    /// Whether an error would be kept: its hint is looked for only then. Otherwise its steps are counted.
    pub fn keeps(c: *Checker, code: []const u8, span: Span, message: []const u8) bool {
        if (c.problems.keeps(Problem.err(code, span, message, ""))) return true;
        c.steps +|= TOLD_STEPS;
        return false;
    }

    pub fn tell(c: *Checker, problem: Problem) Error!void {
        c.steps +|= TOLD_STEPS;
        try c.problems.add(problem);
    }

    /// "〜 のことですか" for the one of `all` nearest to `name`, or `otherwise`. Each one is a step.
    pub fn perhaps(c: *Checker, name: []const u8, all: []const []const u8, span: Span, otherwise: []const u8) Error![]const u8 {
        if (try c.spendOn(all.len * FIELDS_STEP, span)) return diagnostic.perhaps(c.a, name, all, otherwise);
        return otherwise;
    }

    pub fn warn(c: *Checker, code: []const u8, span: Span, message: []const u8, hint: []const u8) Error!void {
        try c.tell(Problem.warning(code, span, message, hint));
    }

    pub fn text(c: *const Checker, name: Name) []const u8 {
        return c.document.text(name);
    }

    pub fn declared(c: *const Checker, name: Name) ?*const Declaration {
        if (name >= c.globals.len) return null;
        const global = c.globals[name] orelse return null;
        return &c.document.declarations[global.declaration];
    }

    pub fn local(c: *const Checker, name: Name) ?*const Local {
        var i = c.locals.items.len;
        while (i > c.frame) {
            i -= 1;
            if (c.locals.items[i].name == name) return &c.locals.items[i];
        }
        return null;
    }

    fn globalType(c: *const Checker, name: Name) Type {
        return if (c.globals[name]) |g| g.ty else .any;
    }

    /// Counts a step: whether the checks may go on.
    pub fn spend(c: *Checker, span: Span) Error!bool {
        return c.spendOn(0, span);
    }

    /// A step, and those of `fields` fields that are looked through.
    pub fn spendOn(c: *Checker, fields: usize, span: Span) Error!bool {
        const steps = std.math.cast(u32, 1 + fields / FIELDS_STEP) orelse std.math.maxInt(u32);
        c.steps +|= steps;
        if (!c.over and (c.steps > limits.STEPS or c.depth > limits.CALLS)) {
            c.over = true;
            try c.err("D09", span, "式が込み入りすぎています。", "関数の中で関数を呼ぶ段や、くり返しの中の計算を減らします");
        }
        return !c.over;
    }

    // ---- declarations ----

    fn declaration(c: *Checker, index: usize, d: *const Declaration) Error!void {
        const name = c.text(d.name);
        if (c.declared(d.name) != null) {
            try c.err("T05", d.span, try c.print("「{s}」を 2 回宣言しています。", .{name}), "どちらかの名前を変えます");
        }
        if (catalog.find(name) != null) {
            try c.err("T05", d.span, try c.print("「{s}」は部品の名前なので、宣言に使えません。", .{name}), "小文字で始まる別の名前にします");
        }
        var ty: Type = .any;
        if (d.lambda() != null and d.keyword == .let) {
            if (Function.fromName(name) != null or isLive(name)) {
                try c.err("T05", d.span, try c.print("「{s}」は決まった関数の名前なので、使えません。", .{name}), "別の名前にします");
            }
        } else if (d.keyword == .live) {
            ty = try c.live(d);
        } else {
            ty = try c.typeOf(&d.value);
        }
        if (d.keyword == .data or d.keyword == .state) try c.onlyData(d);
        c.globals[d.name] = .{ .declaration = index, .ty = ty };
    }

    /// What `data` and `state` say is there before anything is calculated.
    fn onlyData(c: *Checker, d: *const Declaration) Error!void {
        var used_names = try c.uses.of(&d.value);
        for (used_names.keys()) |name| {
            const used = c.declared(name) orelse continue;
            if (used.keyword == .data) continue;
            const message = if (used.lambda() != null)
                try c.print("{s} の値に、自分で作った関数「{s}」は使えません。", .{ d.keyword.written(), c.text(name) })
            else
                try c.print("{s} の値に「{s}」は使えません。", .{ d.keyword.written(), c.text(name) });
            try c.err("T07", d.span, message, "計算した値は let で宣言します");
        }
    }

    fn live(c: *Checker, d: *const Declaration) Error!Type {
        const SOURCES = "live pr = github(\"所有者/リポジトリ#番号\")・live s = session()・live t = clock(速さ)・live at = sound() のどれかで書きます";
        const call = d.source() orelse {
            if (d.value.kind != .lost) try c.err("T06", d.span, "live の元が読めません。", SOURCES);
            return .any;
        };
        const span = d.value.span;
        const what = c.text(call.name);
        if (std.mem.eql(u8, what, "clock")) {
            if (call.arguments.len == 1) {
                const speed = &call.arguments[0];
                const ty = try c.typeOf(speed);
                if (!ty.is(.number) and !ty.isOpen()) {
                    const message = try c.print("clock( ) に渡すのは、1 秒に進める量（数）です（{s}が来ています）。", .{ty.written()});
                    try c.err("T06", speed.span, message, "live t = clock(moving ? 1 : 0)");
                }
            } else {
                try c.err("T06", span, "clock( ) には、1 秒に進める量を 1 つ渡します。", "live t = clock(moving ? 1 : 0)");
            }
            return .number;
        }
        if (std.mem.eql(u8, what, "sound")) {
            if (call.arguments.len > 0) try c.err("T06", span, "sound( ) には何も渡しません。", "live at = sound() と書きます");
            return .number;
        }
        if (std.mem.eql(u8, what, "session")) {
            if (call.arguments.len > 0) try c.err("T06", span, "session( ) には何も渡しません。", "live s = session() と書きます");
            return Type.ofLive(c.a, catalog.SESSION);
        }
        if (std.mem.eql(u8, what, "github")) {
            const to = if (call.arguments.len == 1) call.arguments[0].literalText() else null;
            if (to == null or !isPullRequest(to.?)) {
                try c.err("T06", span, "github( ) に渡すのは \"所有者/リポジトリ#番号\" です。", "live pr = github(\"4rtofl/Gasho.GPUI#636\") のように、文字列で書きます");
            }
            return Type.ofLive(c.a, catalog.GITHUB);
        }
        try c.err("T06", d.span, "live の元が読めません。", SOURCES);
        return .any;
    }

    // ---- expressions ----

    pub fn typeOf(c: *Checker, e: *const Expr) Error!Type {
        if (!try c.spend(e.span)) return .any;
        c.depth += 1;
        defer c.depth -= 1;
        return c.typeOfKind(e);
    }

    fn typeOfKind(c: *Checker, e: *const Expr) Error!Type {
        switch (e.kind) {
            .lost => return .any,
            .literal => |v| return switch (v) {
                .number => .number,
                .text => .text,
                .flag => .flag,
                else => .nothing,
            },
            .template => |parts| {
                for (parts) |*p| {
                    const ty = try c.typeOf(p);
                    try c.speakable(ty, p.span, true);
                }
                return .text;
            },
            .list => |items| {
                var of: ?Type = null;
                for (items) |*i| {
                    const ty = try c.typeOf(i);
                    of = if (of) |before| try c.join(before, ty) else ty;
                }
                return Type.listOf(c.a, of orelse .any);
            },
            .record => |fields| {
                if (!try c.spendOn(fields.len * fields.len, e.span)) return .any;
                var out: std.ArrayList(TypedField) = .empty;
                try out.ensureTotalCapacity(c.a, fields.len);
                next: for (fields) |*f| {
                    const ty = try c.typeOf(&f.value);
                    for (out.items) |*o| {
                        if (std.mem.eql(u8, o.name, f.name)) {
                            o.ty = ty;
                            continue :next;
                        }
                    }
                    out.appendAssumeCapacity(.{ .name = f.name, .ty = ty });
                }
                return Type.recordOf(c.a, out.items);
            },
            .name => |name| return c.nameType(name, e.span),
            .field => |f| {
                const ty = try c.typeOf(f.of);
                return c.field(ty, f.name, e.span);
            },
            .index => |two| {
                const ty = try c.typeOf(&two[0]);
                const by = try c.typeOf(&two[1]);
                const index = &two[1];
                if (index.literalText()) |name| {
                    if (ty == .record or ty == .list) return c.field(ty, name, index.span);
                    return .any;
                }
                if (ty == .list) {
                    try c.want(by, .number, index.span, "[ ] の番号");
                    return ty.list.of;
                }
                return .any;
            },
            .not => |of| {
                _ = try c.typeOf(of);
                return .flag;
            },
            .negate => |of| {
                const ty = try c.typeOf(of);
                try c.want(ty, .number, of.span, "- の後ろ");
                return .number;
            },
            .cond => |three| {
                _ = try c.typeOf(&three[0]);
                const then = try c.typeOf(&three[1]);
                const otherwise = try c.typeOf(&three[2]);
                return c.join(then, otherwise);
            },
            .binary => |b| return c.binary(b.op, b.two, e.span),
            .call => |*call| return c.callType(call, e.span),
            .method => |m| return c.method(m.of, m.name, m.arguments, e.span),
            .lambda => {
                try c.err("S05", e.span, "「x => 式」は .filter( )・.map( )・.scan( ) の中か、let 名前 = (x) => 式 でだけ書けます。", "値になる式を書きます");
                return .any;
            },
        }
    }

    /// The type of what is one or the other.
    fn join(c: *Checker, x: Type, y: Type) Error!Type {
        if (!try c.spend(.{})) return .any;
        if (x == .nothing) return y;
        if (y == .nothing) return x;
        if (x == .list and y == .list) {
            if (x.list == y.list) return x;
            // An empty list says nothing of its items.
            const p = x.list.of;
            const q = y.list.of;
            const of = if (p == .any) q else if (q == .any) p else try c.join(p, q);
            return Type.listOf(c.a, of);
        }
        if (x == .record and y == .record) {
            if (x.record == y.record) return x;
            if (!try c.spendOn((x.record.fields.len + 1) * (y.record.fields.len + 1), .{})) return .any;
            var fields: std.ArrayList(TypedField) = .empty;
            try fields.appendSlice(c.a, x.record.fields);
            next: for (y.record.fields) |f| {
                for (fields.items, 0..) |o, i| {
                    if (std.mem.eql(u8, o.name, f.name)) {
                        fields.items[i].ty = try c.join(o.ty, f.ty);
                        continue :next;
                    }
                }
                try fields.append(c.a, f);
            }
            return Type.recordOf(c.a, fields.items);
        }
        return if (x.sameKind(y)) x else .any;
    }

    fn nameType(c: *Checker, name: Name, span: Span) Error!Type {
        if (c.local(name)) |l| return l.ty;
        const written = c.text(name);
        if (c.declared(name)) |d| {
            if (d.lambda()) |lambda| {
                const message = try c.print("「{s}」は関数です。", .{try c.shown(written)});
                const hint = try c.print("{s} と呼びます", .{try c.shownCall(name, lambda)});
                try c.err("T04", span, message, hint);
                return .any;
            }
            return c.globalType(name);
        }
        const got = try c.missing.getOrPut(c.a, name);
        if (!got.found_existing) {
            const later = for (c.document.declarations) |d| {
                if (d.name == name) break true;
            } else false;
            if (later) {
                const message = try c.print("「{s}」は、ここより後で宣言しています。", .{try c.shown(written)});
                const hint = try c.print("{s} の宣言を、使う所より前に移します", .{try c.shown(written)});
                try c.err("T01", span, message, hint);
            } else {
                const message = try c.print("「{s}」という名前はありません。", .{try c.shown(written)});
                if (c.keeps("T01", span, message)) {
                    const hint = try c.namesNear(written, span, null, "先に data・state・let で宣言します");
                    try c.err("T01", span, message, hint);
                }
            }
        }
        return .any;
    }

    /// A hint to the name nearest to `written` of those seen here: those declared with `keyword`, when it is given.
    fn namesNear(c: *Checker, written: []const u8, span: Span, keyword: ?syntax.Keyword, otherwise: []const u8) Error![]const u8 {
        var all: std.ArrayList([]const u8) = .empty;
        for (c.document.declarations) |d| {
            if (keyword != null and d.keyword != keyword.?) continue;
            if (c.declared(d.name) != null) try all.append(c.a, c.text(d.name));
        }
        for (c.locals.items[c.frame..]) |l| try all.append(c.a, c.text(l.name));
        return c.perhaps(written, all.items, span, otherwise);
    }

    fn shownCall(c: *Checker, name: Name, lambda: *const Lambda) Error![]const u8 {
        const parameters = try c.a.alloc([]const u8, lambda.parameters.len);
        for (lambda.parameters, parameters) |p, *o| o.* = try c.shown(c.text(p));
        return c.print("{s}({s})", .{ try c.shown(c.text(name)), try c.joined(parameters, ", ") });
    }

    fn field(c: *Checker, of: Type, name: []const u8, span: Span) Error!Type {
        if (std.mem.eql(u8, name, "length") and (of == .list or of == .text or of == .any)) return .number;
        const record = if (of == .list) of.list.of else of;
        const list = of == .list;
        if (record == .record) {
            if (!try c.spendOn(record.record.fields.len, span)) return .any;
        }
        switch (record) {
            .record => |r| {
                if (fieldOf(r.fields, name)) |ty| return if (list) Type.listOf(c.a, ty) else ty;
                const message = try c.print("「{s}」という項目はありません。", .{try c.shown(name)});
                if (c.keeps("T02", span, message)) {
                    const all = try c.a.alloc([]const u8, r.fields.len);
                    for (r.fields, all) |f, *o| o.* = f.name;
                    const first = try c.a.alloc([]const u8, @min(all.len, 8));
                    for (all[0..first.len], first) |n, *o| o.* = try c.shown(n);
                    const otherwise = try c.print("あるのは {s} です", .{try c.joined(first, "・")});
                    try c.err("T02", span, message, try c.perhaps(name, all, span, otherwise));
                }
                return .any;
            },
            .number, .text, .flag => {
                const what = if (list) try c.print("{s}の並び", .{record.written()}) else record.written();
                try c.err("T02", span, try c.print("{s}に「{s}」という項目はありません。", .{ what, try c.shown(name) }), "{ 名前: 値 } の値から引きます");
                return .any;
            },
            else => return .any,
        }
    }

    pub fn want(c: *Checker, ty: Type, takes: Takes, span: Span, place: []const u8) Error!void {
        // Nothing where a text is asked is an empty one; where a number is, the calculation has no answer.
        if (ty.is(takes) or ty == .any or (ty == .nothing and takes != .number)) return;
        const hint: []const u8 = if (takes == .number and ty == .list)
            "sum(並び.項目) か count(並び) で数にします"
        else if (takes == .number and ty == .text)
            "数を \" \" で囲まずに書きます"
        else if (takes == .text and (ty == .number or ty == .flag))
            "`${値}` と書くと文字列になります"
        else if (takes == .text and ty == .list)
            "join(並び, \"、\") で文字列にします"
        else if (takes == .flag)
            "比べる式（値 == 1・count(並び) > 0 など）で書きます"
        else if (takes == .list)
            "[ ] で書くか、range(0, 回数) で並びを作ります"
        else
            "渡す値を直します";
        const message = try c.print("{s}は{s}です（{s}が来ています）。", .{ place, try takes.describe(c.a), ty.written() });
        try c.err("T03", span, message, hint);
    }

    /// Whether a value can be part of words; a list can in `…`, where it is joined.
    fn speakable(c: *Checker, ty: Type, span: Span, lists: bool) Error!void {
        if (ty == .list and !lists) {
            try c.err("T03", span, "並びは、そのまま文に出せません。", "join(並び, \"、\") か <Each> を使います");
        } else if (ty == .record) {
            try c.err("T03", span, "{ } の値は、そのまま文に出せません。", "値.項目 で、出す項目を選びます");
        }
    }

    fn binary(c: *Checker, operator: syntax.Operator, two: *const [2]Expr, span: Span) Error!Type {
        const left = try c.typeOf(&two[0]);
        const right = try c.typeOf(&two[1]);
        const written = operator.written();
        switch (operator) {
            .@"and", .@"or" => return c.join(left, right),
            .equal, .unequal => {
                if (!left.sameKind(right) and !left.isOpen() and !right.isOpen()) {
                    const message = try c.print("{s}と{s}を比べています。", .{ left.written(), right.written() });
                    try c.err("T03", span, message, "いつも同じにならない比べ方です。種類をそろえます");
                }
                return .flag;
            },
            .add => if (left == .text or right == .text) return .text,
            else => {},
        }
        if (left == .list or right == .list) {
            try c.err("T03", span, try c.print("並びに {s} は使えません。", .{written}), "sum(並び.項目) か 並び.map(x => 式) で計算します");
        } else {
            try c.want(left, .number, two[0].span, try c.print("{s} の左", .{written}));
            try c.want(right, .number, two[1].span, try c.print("{s} の右", .{written}));
        }
        return if (operator.compares()) .flag else .number;
    }

    /// The function a call names, when it is one of the text's own.
    pub fn ownFunction(c: *const Checker, call: *const syntax.Call) ?*const Lambda {
        const d = c.declared(call.name) orelse return null;
        return d.lambda();
    }

    /// Whether as many values are given as `lambda` takes, and it is not calling itself.
    fn callable(c: *Checker, call: *const syntax.Call, lambda: *const Lambda, span: Span) Error!bool {
        const name = try c.shown(c.text(call.name));
        if (std.mem.indexOfScalar(Name, c.busy.items, call.name) != null) {
            try c.err("T04", span, try c.print("関数「{s}」は、自分を呼べません。", .{name}), "くり返しは range(0, 回数).scan(初め, (前, i) => 次) で書きます");
            return false;
        }
        const takes = lambda.parameters.len;
        const given = call.arguments.len;
        if (takes != given) {
            const message = try c.print("{s}( ) に渡す値は {d} つです（{d} つあります）。", .{ name, takes, given });
            const hint = try c.print("{s} と呼びます", .{try c.shownCall(call.name, lambda)});
            try c.err("T04", span, message, hint);
            return false;
        }
        return true;
    }

    const Frame = struct { start: usize, frame: usize };

    /// From here only the function's own names are seen, with what is given to it.
    fn enterFunction(c: *Checker, call: *const syntax.Call, lambda: *const Lambda) Error!Frame {
        const count = @min(lambda.parameters.len, call.arguments.len);
        const given = try c.a.alloc(Local, count);
        for (given, 0..) |*g, i| {
            const argument = &call.arguments[i];
            const ty = try c.typeOf(argument);
            g.* = .{ .name = lambda.parameters[i], .ty = ty, .state = c.stateOf(argument) };
        }
        const out: Frame = .{ .start = c.locals.items.len, .frame = c.frame };
        try c.locals.appendSlice(c.a, given);
        c.frame = out.start;
        try c.busy.append(c.a, call.name);
        return out;
    }

    fn leaveFunction(c: *Checker, f: Frame) void {
        _ = c.busy.pop();
        c.locals.shrinkRetainingCapacity(f.start);
        c.frame = f.frame;
    }

    /// The state an expression is, when it is only its name.
    pub fn stateOf(c: *const Checker, e: *const Expr) ?Name {
        if (e.kind != .name) return null;
        const name = e.kind.name;
        if (c.local(name)) |l| return l.state;
        const d = c.declared(name) orelse return null;
        return if (d.keyword == .state) d.name else null;
    }

    fn callType(c: *Checker, call: *const syntax.Call, span: Span) Error!Type {
        const written = c.text(call.name);
        if (c.ownFunction(call)) |lambda| {
            if (lambda.body != .value) {
                try c.err("T04", span, try c.print("「{s}」は部品を返す関数です。値としては使えません。", .{try c.shown(written)}), try c.print("部品を並べる所に {{{s}(…)}} と書きます", .{try c.shown(written)}));
                return .any;
            }
            if (!try c.callable(call, lambda, span)) return .any;
            const f = try c.enterFunction(call, lambda);
            defer c.leaveFunction(f);
            return c.typeOf(&lambda.body.value);
        }
        const given = try c.a.alloc(Type, call.arguments.len);
        for (call.arguments, given) |*arg, *t| t.* = try c.typeOf(arg);
        if (isLive(written)) {
            const message = try c.print("{s}( ) は live の宣言でだけ使えます。", .{written});
            try c.err("T04", span, message, try c.print("live 名前 = {s}(…) と宣言して、その名前を使います", .{written}));
            return .any;
        }
        const f = call.function orelse {
            const message = try c.print("「{s}」という関数はありません。", .{try c.shown(written)});
            if (c.keeps("T04", span, message)) {
                var all: std.ArrayList([]const u8) = .empty;
                try all.appendSlice(c.a, Function.NAMES);
                for (c.document.declarations) |d| {
                    if (d.lambda() != null) try all.append(c.a, c.text(d.name));
                }
                const otherwise = try c.print("使えるのは {s} です", .{try c.joined(Function.NAMES, "・")});
                try c.err("T04", span, message, try c.perhaps(written, all.items, span, otherwise));
            }
            return .any;
        };
        return c.function(f, given, call.arguments, span);
    }

    fn function(c: *Checker, f: Function, given: []const Type, arguments: []const Expr, span: Span) Error!Type {
        const name = f.name();
        const signature = f.takes();
        const takes = signature.takes;
        const needed = signature.needed;
        const most: usize = if (f.takesMany()) std.math.maxInt(usize) else takes.len;
        if (given.len < needed or given.len > most) {
            const wanted = if (needed == most)
                try c.print("{d} 個", .{needed})
            else if (most == std.math.maxInt(usize))
                try c.print("{d} 個以上", .{needed})
            else
                try c.print("{d}〜{d} 個", .{ needed, most });
            const message = try c.print("{s} の引数は {s}です（{d} 個あります）。", .{ name, wanted, given.len });
            const all = try c.a.alloc([]const u8, takes.len);
            for (takes, all) |t, *o| o.* = try t.describe(c.a);
            try c.err("T04", span, message, try c.print("{s}({s}) と書きます", .{ name, try c.joined(all, ", ") }));
        }
        const n = @min(given.len, takes.len, arguments.len);
        for (given[0..n], takes[0..n], arguments[0..n]) |ty, t, *argument| {
            if (t != .any) try c.want(ty, t, argument.span, try c.print("{s} に渡すの", .{name}));
        }
        const numbers = f == .sum or f == .avg or f == .min or f == .max;
        if (numbers and given.len > 0 and arguments.len > 0 and given[0] == .list) {
            const of = given[0].list.of;
            if (of != .number and of != .any and of != .nothing) {
                const message = try c.print("{s} に渡すのは数の並びです（{s}の並びです）。", .{ name, of.written() });
                try c.err("T03", arguments[0].span, message, try c.print("{s}(並び.項目) のように、数の項目を選びます", .{name}));
            }
        }
        return if (f == .range) Type.listOf(c.a, .number) else Type.ofTakes(c.a, f.gives());
    }

    fn method(c: *Checker, of: *const Expr, name: []const u8, arguments: []const Expr, span: Span) Error!Type {
        if (of.kind == .name) {
            const object = of.kind.name;
            const object_text = c.text(object);
            const foreign = for ([_][]const u8{ "Math", "Object", "Number", "JSON", "Date", "Array", "String" }) |n| {
                if (std.mem.eql(u8, n, object_text)) break true;
            } else false;
            if (foreign and c.local(object) == null and c.declared(object) == null) {
                const hint = if (Function.fromName(name) != null)
                    try c.print("{s}(…) と書きます", .{name})
                else
                    try c.print("使えるのは {s} です", .{try c.joined(Function.NAMES, "・")});
                const message = try c.print("{s}.{s}() は使えません。", .{ object_text, try c.shown(name) });
                try c.err("T04", span, message, hint);
                try c.argumentsOnly(arguments);
                return .any;
            }
        }
        const ty = try c.typeOf(of);
        const item: Type = if (ty == .list) ty.list.of else .any;
        const scan = std.mem.eql(u8, name, "scan");
        const filter = std.mem.eql(u8, name, "filter");
        if (!scan and !filter and !std.mem.eql(u8, name, "map")) {
            try c.err("T04", span, try c.print("「.{s}()」は使えません。", .{try c.shown(name)}), catalog.methodHint(name));
            try c.argumentsOnly(arguments);
            return .any;
        }
        if (ty != .list and ty != .any) {
            const message = try c.print(".{s}() は並びに使います（{s}です）。", .{ name, ty.written() });
            try c.err("T03", span, message, "回数なら range(0, 回数) で並びにします");
        }
        if (scan) {
            if (arguments.len < 2 or arguments[1].kind != .lambda) {
                try c.err("T04", span, ".scan( ) には、初めの値と「(前の値, x) => 次の値」を渡します。", "range(0, 5).scan({ lo: 0, hi: 15 }, (s, i) => ({ … }))");
                return Type.listOf(c.a, .any);
            }
            const before = try c.typeOf(&arguments[0]);
            const after = try c.lambdaType(arguments[1].kind.lambda, &.{ before, item }, span);
            if (!before.isOpen() and !after.isOpen() and !before.sameKind(after)) {
                const message = try c.print("次の値は、初めの値と同じ形にします（初めは{s}、次は{s}です）。", .{ before.written(), after.written() });
                try c.err("T03", arguments[1].span, message, "初めの値か、=> の後ろを直します");
            }
            return Type.listOf(c.a, try c.join(before, after));
        }
        if (arguments.len == 0 or arguments[0].kind != .lambda) {
            const message = try c.print(".{s}( ) には「x => 式」を渡します。", .{name});
            try c.err("T04", span, message, try c.print("並び.{s}(x => 式) と書きます", .{name}));
            return Type.listOf(c.a, .any);
        }
        const out = try c.lambdaType(arguments[0].kind.lambda, &.{ item, .number }, span);
        return Type.listOf(c.a, if (filter) item else out);
    }

    /// Follows what is given to a function there is not, for its own errors.
    fn argumentsOnly(c: *Checker, arguments: []const Expr) Error!void {
        for (arguments) |*x| {
            if (x.kind != .lambda) _ = try c.typeOf(x);
        }
    }

    /// What `x => …` gives, where the names around it are seen too.
    fn lambdaType(c: *Checker, lambda: *const Lambda, given: []const Type, span: Span) Error!Type {
        if (lambda.body != .value) {
            try c.err("T04", span, "並びから部品は作れません。", "<Each of={並び} as=\"x\">…</Each> でくり返します");
            return .any;
        }
        if (lambda.parameters.len > given.len) {
            const message = try c.print("=> の前に書ける名前は {d} つまでです。", .{given.len});
            try c.err("T04", span, message, "(x, i) => 式 と書きます。i は 0 からの番号です");
        }
        const start = c.locals.items.len;
        for (lambda.parameters, 0..) |name, i| {
            try c.locals.append(c.a, .{ .name = name, .ty = if (i < given.len) given[i] else .any });
        }
        const ty = try c.typeOf(&lambda.body.value);
        c.locals.shrinkRetainingCapacity(start);
        return ty;
    }

    // ---- parts ----

    pub fn element(c: *Checker, el: *const Element, place: Place) Error!void {
        if (!try c.spend(el.span)) return;
        if (place.depth > limits.DEPTH) {
            const message = try c.print("部品の入れ子が深すぎます（{d} 段まで）。", .{limits.DEPTH});
            try c.err("D09", el.span, message, "Section や Stack を減らして、平らに並べます");
            return;
        }
        const part = el.part orelse {
            const message = try c.print("<{s}> という部品はありません。", .{try c.shown(el.name)});
            if (c.keeps("T08", el.span, message)) {
                const hint = if (catalog.partHint(el.name)) |h|
                    try c.print("{s} を使います", .{h})
                else blk: {
                    const all = try c.a.alloc([]const u8, catalog.PARTS.len);
                    for (catalog.PARTS, all) |p, *o| o.* = p.name;
                    var names: std.ArrayList(u8) = .empty;
                    for (catalog.PARTS) |*p| {
                        if (try c.fits(p, place.container) != null) continue;
                        if (names.items.len > 0) try names.appendSlice(c.a, "・");
                        try names.appendSlice(c.a, p.name);
                    }
                    break :blk try c.perhaps(el.name, all, el.span, try c.print("使えるのは {s} です", .{names.items}));
                };
                try c.err("T08", el.span, message, hint);
            }
            for (el.children) |*child| {
                if (child.* != .part) continue;
                var within = place;
                within.depth += 1;
                try c.element(&child.part, within);
            }
            return;
        };
        if (try c.fits(part, place.container)) |wrong| try c.err(wrong.code, el.span, wrong.message, wrong.hint);
        for ([_][]const u8{ "Canvas", "Scene", "Plot", "Sound" }) |n| {
            if (std.mem.eql(u8, n, part.name)) c.art = true;
        }
        // Each attribute is looked for among those before it.
        if (!try c.spendOn(el.attributes.len * el.attributes.len / 4, el.span)) return;
        var of: Type = .any;
        var chosen: ?Type = null;
        for (el.attributes, 0..) |*a, i| {
            for (el.attributes[0..i]) |b| {
                if (std.mem.eql(u8, a.name, b.name)) {
                    try c.err("T09", a.span, try c.print("{s} が 2 回あります。", .{try c.shown(a.name)}), "1 つにします");
                    break;
                }
            }
            const attribute = part.attribute(a.name) orelse {
                try c.noAttribute(part, a);
                continue;
            };
            switch (attribute.takes) {
                .state => |kinds| chosen = try c.bind(el, part, a, kinds),
                .name => {
                    if (el.item == null) {
                        try c.err("T11", a.value.span, "as には、1 つずつの値に付ける名前を書きます。", "as=\"x\" のように、英字で始まる文字列で書きます");
                    }
                },
                else => {
                    const ty = try c.typeOf(&a.value);
                    try rules.attribute(c, el, attribute, a, ty);
                    if (std.mem.eql(u8, a.name, "of")) {
                        of = ty;
                    } else if (attribute.takes == .any and std.mem.eql(u8, part.name, "Option")) {
                        try c.optionValue(ty, a.value.span, place.chosen);
                    }
                },
            }
        }
        var required = part.attributes();
        while (required.next()) |attribute| {
            if (!attribute.required) continue;
            if (!c.document.cut and el.attribute(attribute.name) == null) {
                const hint = if (attribute.takes == .state)
                    "bind={state の名前} を書きます"
                else if (std.mem.eql(u8, attribute.name, "label"))
                    "label=\"…\" に、何を変えるのか・何の絵なのかが分かる名前を書きます"
                else
                    try c.print("{s} に{s}を書きます", .{ attribute.name, try attribute.takes.describe(c.a) });
                try c.err("T12", el.span, try c.print("<{s}> に {s} がありません。", .{ el.name, attribute.name }), hint);
            }
        }
        try rules.partRules(c, el, part, place);

        const start = c.locals.items.len;
        if (el.item) |item| {
            const ty: Type = if (of == .list) of.list.of else .any;
            try c.locals.append(c.a, .{ .name = item[0], .ty = ty });
            try c.locals.append(c.a, .{ .name = item[1], .ty = .number });
        }
        const within: Place = .{
            .container = if (part.within == .anywhere) place.container else part,
            .depth = place.depth + 1,
            .source = place.source or el.attribute("source") != null,
            .chosen = chosen orelse place.chosen,
        };
        try c.children(el, part, within);
        c.locals.shrinkRetainingCapacity(start);
    }

    fn children(c: *Checker, el: *const Element, part: *const Part, within: Place) Error!void {
        const holds: catalog.Holds = if (within.container) |p| p.holds else .parts;
        const words = holds == .words or holds == .parts;
        for (el.children) |*child| {
            switch (child.*) {
                .part => |*e| try c.element(e, within),
                .words => |w| {
                    if (!words and txt.trim(w.text).len > 0) try c.noWords(within, w.span);
                },
                .value => |*e| {
                    if (e.kind == .call) {
                        if (c.ownFunction(&e.kind.call)) |lambda| {
                            if (lambda.body == .part) {
                                try c.partCall(&e.kind.call, lambda, &lambda.body.part, e.span, within);
                                continue;
                            }
                        }
                    }
                    if (!words) try c.noWords(within, e.span);
                    const ty = try c.typeOf(e);
                    try c.speakable(ty, e.span, false);
                },
            }
        }
        if (el.children.len == 0 and !c.document.cut) {
            switch (part.holds) {
                .words => {
                    const message = try c.print("<{s}> の中身がありません。", .{el.name});
                    try c.err("T12", el.span, message, try c.print("<{s}>文</{s}> と、間に文を書きます", .{ el.name, el.name }));
                },
                .nothing => {},
                else => if (!std.mem.eql(u8, part.name, "Row")) {
                    const message = try c.print("<{s}> の中身が空です。", .{el.name});
                    try c.warn("D08", el.span, message, "中に部品を置くか、この部品を消します");
                },
            }
        }
    }

    fn noWords(c: *Checker, within: Place, span: Span) Error!void {
        const name = if (within.container) |p| p.name else "";
        const hint: []const u8 = if (std.mem.eql(u8, name, "Canvas") or std.mem.eql(u8, name, "Group"))
            "絵の中の文は <Label x={…} y={…}>文</Label> と書きます"
        else if (std.mem.eql(u8, name, "Scene") or std.mem.eql(u8, name, "Body"))
            "立体の中の文は <Mark x={…} y={…} z={…}>文</Mark> と書きます"
        else
            "文を消すか、この部品の外に <Text> で書きます";
        try c.err("T08", span, try c.print("<{s}> の中に文は置けません。", .{name}), hint);
    }

    /// Parts a function returns, where they are used.
    fn partCall(c: *Checker, call: *const syntax.Call, lambda: *const Lambda, body: *const Element, span: Span, within: Place) Error!void {
        c.part_calls += 1;
        if (c.part_calls > limits.PART_CALLS) {
            if (c.part_calls == limits.PART_CALLS + 1) {
                const message = try c.print("部品を返す関数を使いすぎています（{d} 回まで）。", .{limits.PART_CALLS});
                try c.err("D09", span, message, "<Each> でくり返します");
            }
            return;
        }
        if (try c.callable(call, lambda, span)) {
            const f = try c.enterFunction(call, lambda);
            defer c.leaveFunction(f);
            try c.element(body, within);
        }
    }

    fn noAttribute(c: *Checker, part: *const Part, a: *const syntax.Attribute) Error!void {
        const message = try c.print("<{s}> に {s} という属性はありません。", .{ part.name, try c.shown(a.name) });
        if (c.keeps("T09", a.span, message)) {
            const hint: []const u8 = catalog.attributeHint(a.name) orelse blk: {
                var all: std.ArrayList([]const u8) = .empty;
                var it = part.attributes();
                while (it.next()) |x| try all.append(c.a, x.name);
                if (all.items.len == 0) break :blk "この部品に属性はありません。消します";
                const otherwise = try c.print("使えるのは {s} です", .{try c.joined(all.items, "・")});
                break :blk try c.perhaps(a.name, all.items, a.span, otherwise);
            };
            try c.err("T09", a.span, message, hint);
        }
        if (a.value.kind != .lambda) _ = try c.typeOf(&a.value);
    }

    /// The state a part is bound to: its type.
    fn bind(c: *Checker, el: *const Element, part: *const Part, a: *const syntax.Attribute, kinds: []const Takes) Error!?Type {
        const span = a.value.span;
        const name: Name = switch (a.value.kind) {
            .lost => return null,
            .name => |n| n,
            .literal => |v| {
                const message = "bind に渡すのは、値でなく state の名前です。";
                if (c.keeps("T10", span, message)) {
                    const looked = try c.spendOn(c.document.declarations.len, span);
                    var hint: []const u8 = "bind={state の名前} と書きます";
                    if (v.asText()) |t| {
                        const there = looked and for (c.document.declarations) |d| {
                            if (std.mem.eql(u8, c.text(d.name), t)) break true;
                        } else false;
                        if (there) hint = try c.print("bind={{{s}}} と書きます", .{t});
                    }
                    try c.err("T10", span, message, hint);
                }
                return null;
            },
            else => {
                try c.err("T10", span, "bind には state の名前だけを書きます。", "計算した値は let で作り、bind には元の state を書きます");
                return null;
            },
        };
        const written = c.text(name);
        const state = c.stateOf(&a.value) orelse {
            if (c.local(name) != null) {
                try c.err("T10", span, try c.print("「{s}」は state ではありません。", .{written}), "bind できるのは、state の名前だけです");
            } else if (c.declared(name)) |d| {
                const message = try c.print("「{s}」は {s} です。bind できるのは state だけです。", .{ written, d.keyword.written() });
                try c.err("T10", span, message, try c.print("state {s} = 初めの値 と宣言します", .{written}));
            } else {
                const message = try c.print("「{s}」という state がありません。", .{try c.shown(written)});
                if (c.keeps("T10", span, message)) {
                    const otherwise = try c.print("state {s} = 初めの値 を先に書きます", .{try c.shown(written)});
                    try c.err("T10", span, message, try c.namesNear(written, span, .state, otherwise));
                }
            }
            return null;
        };
        const ty = c.globalType(state);
        const fits_ = ty.isOpen() or for (kinds) |k| {
            if (ty.is(k)) break true;
        } else false;
        if (!fits_) {
            const wanted = try c.a.alloc([]const u8, kinds.len);
            for (kinds, wanted) |k, *o| o.* = try k.describe(c.a);
            const message = try c.print("<{s}> につなぐ state は{s}です（{s}です）。", .{ part.name, try c.joined(wanted, "か"), ty.written() });
            try c.err("T10", span, message, try c.print("state {s} の初めの値の種類を変えます", .{c.text(state)}));
        }
        if (part.isInput() and ty == .nothing) {
            const v = try valueless(c.a, c.text(state));
            try c.err("T10", span, v.message, v.hint);
        }
        if (part.isInput()) {
            const got = try c.bound.getOrPut(c.a, state);
            if (got.found_existing) {
                const message = try c.print("「{s}」に 2 つの部品がつながっています。", .{c.text(state)});
                try c.err("T10", span, message, "部品ごとに別の state を用意します");
            }
        }
        try c.inputs.append(c.a, .{ .element = el, .state = state, .span = span, .kinds = if (part.isInput()) kinds else &.{} });
        // The options are not measured by a state that is wrong itself.
        return if (fits_) ty else null;
    }

    fn optionValue(c: *Checker, ty: Type, span: Span, chosen: ?Type) Error!void {
        switch (ty) {
            .list, .record => {
                try c.err("T03", span, try c.print("value に{s}は書けません。", .{ty.written()}), "文字列か数を書きます");
            },
            .text, .number, .flag => {
                const state = chosen orelse return;
                if (state != .text and state != .number) return;
                if (!state.sameKind(ty)) {
                    const message = try c.print("value の種類が、つないだ state と違います（state は{s}です）。", .{state.written()});
                    const hint: []const u8 = if (state == .number) "value={数} と書きます" else "value=\"文字列\" と書きます";
                    try c.err("T10", span, message, hint);
                }
            },
            else => {},
        }
    }

    const Wrong = struct { code: []const u8, message: []const u8, hint: []const u8 };

    /// Why `part` may not be in `container`, if it may not.
    fn fits(c: *Checker, part: *const Part, container: ?*const Part) Error!?Wrong {
        const name = part.name;
        const holder_part = container orelse {
            if (part.within == .root or part.within == .root_or_parts) return null;
            const message = try c.print("いちばん外は Card か図です（<{s}> です）。", .{name});
            return .{ .code = "D01", .message = message, .hint = "<Card title=\"…\"> の中に入れます" };
        };
        const holder = holder_part.name;
        var parts: []const u8 = undefined;
        switch (holder_part.holds) {
            .only => |all| {
                for (all) |p| if (std.mem.eql(u8, p, name)) return null;
                parts = try c.joined(all, "・");
            },
            .shapes, .solids => {
                const want_within: std.meta.Tag(catalog.Within) = if (holder_part.holds == .shapes) .canvas else .scene;
                if (part.within == want_within) return null;
                if (part.within == .anywhere) return c.fitsElsewhere(part);
                var out: std.ArrayList(u8) = .empty;
                for (catalog.PARTS) |*p| {
                    if (std.meta.activeTag(p.within) != want_within) continue;
                    if (out.items.len > 0) try out.appendSlice(c.a, "・");
                    try out.appendSlice(c.a, p.name);
                }
                parts = out.items;
            },
            .nothing, .words => {
                const message = try c.print("<{s}> の中に部品は置けません。", .{holder});
                return .{ .code = "T08", .message = message, .hint = try c.print("<{s}> を <{s}> の外に出します", .{ name, holder }) };
            },
            .parts => return c.fitsElsewhere(part),
        }
        const message = try c.print("<{s}> の中に <{s}> は置けません。", .{ holder, name });
        return .{ .code = "T08", .message = message, .hint = try c.print("置けるのは {s} です", .{parts}) };
    }

    fn fitsElsewhere(c: *Checker, part: *const Part) Error!?Wrong {
        const name = part.name;
        const place: []const u8 = switch (part.within) {
            .root => return .{ .code = "D01", .message = "Card の中に Card は置けません。", .hint = "Section で分けます" },
            .canvas => "Canvas",
            .scene => "Scene",
            .only => |parts| try c.joined(parts, "・"),
            .root_or_parts, .parts, .anywhere => return null,
        };
        const message = try c.print("<{s}> は {s} の中に置きます。", .{ name, place });
        return .{ .code = "T08", .message = message, .hint = try c.print("<{s}> を {s} の中に移します", .{ name, place }) };
    }
};

/// Of a state without a value that an input is bound to: the message and the hint.
pub fn valueless(a: Allocator, state: []const u8) Error!struct { message: []const u8, hint: []const u8 } {
    return .{
        .message = try std.fmt.allocPrint(a, "「{s}」の初めの値がありません。部品につなぐ state には、値が要ります。", .{try txt.clipped(a, state, SHOWN)}),
        .hint = "選んでいない状態は \"\"、数は 0、並びは [] から始めます",
    };
}

/// What only a `live` declaration calls.
fn isLive(name: []const u8) bool {
    for ([_][]const u8{ "github", "session", "clock", "sound" }) |n| {
        if (std.mem.eql(u8, n, name)) return true;
    }
    return false;
}

fn isRepositoryWord(w: []const u8) bool {
    if (w.len < 1 or w.len > 100) return false;
    for (w) |c| {
        if (!std.ascii.isAlphanumeric(c) and c != '_' and c != '.' and c != '-') return false;
    }
    return true;
}

/// owner/repository#number
pub fn isPullRequest(text: []const u8) bool {
    const hash = std.mem.indexOfScalar(u8, text, '#') orelse return false;
    const repository = text[0..hash];
    const number = text[hash + 1 ..];
    const slash = std.mem.indexOfScalar(u8, repository, '/') orelse return false;
    if (!isRepositoryWord(repository[0..slash]) or !isRepositoryWord(repository[slash + 1 ..])) return false;
    if (number.len < 1 or number.len > 9) return false;
    for (number) |c| if (!std.ascii.isDigit(c)) return false;
    return true;
}

test "pull requests" {
    try std.testing.expect(isPullRequest("4rtofl/Gasho.GPUI#636"));
    for ([_][]const u8{ "", "a", "a/b", "a/b#", "a/b#x", "/b#1", "a/#1", "a/b/c#1", "https://github.com/a/b#1", "a/b#1234567890" }) |wrong| {
        try std.testing.expect(!isPullRequest(wrong));
    }
}

test "every group has parts" {
    for (std.enums.values(catalog.Group)) |group| {
        const found = for (catalog.PARTS) |p| {
            if (p.group == group) break true;
        } else false;
        try std.testing.expect(found);
    }
    for (catalog.PARTS) |*p| {
        if (p.group == .figure) try std.testing.expect(p.figure() != null);
    }
}

// no more are compared than there are steps.
test "names are compared within the steps" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const g = @import("root.zig");
    const t = @import("testing.zig");
    const diagnostic_ = @import("diagnostic.zig");
    const counted = struct {
        fn f(al: Allocator, source: []const u8) !usize {
            diagnostic_.compared = 0;
            try std.testing.expect((try g.check(al, source)).program == null);
            return diagnostic_.compared;
        }
    }.f;
    var functions: std.ArrayList(u8) = .empty;
    for (0..1200) |i| try functions.print(a, "let abcdefg{d} = x => 1\n", .{i});
    try functions.appendSlice(a, "let f0 = x => abcdefh(x)\n");
    for (1..17) |i| try functions.print(a, "let f{d} = x => f{d}(x) + f{d}(x)\n", .{ i, i - 1, i - 1 });
    var names_: std.ArrayList(u8) = .empty;
    for (0..1300) |i| try names_.print(a, "let abcd{d} = 1\n", .{i});
    var body: std.ArrayList(u8) = .empty;
    for (0..1000) |i| try body.print(a, "{{abce{d}}}", .{i});
    const part = try std.fmt.allocPrint(a, "let part = () => <Stack>{s}</Stack>\n", .{try t.repeat(a, "<Text abc=\"1\">a</Text>", 500)});
    const texts = [_][]const u8{
        try t.card(a, functions.items, "<Text>{f16(1)}</Text>"),
        try t.card(a, names_.items, body.items),
        try t.card(a, part, try t.repeat(a, "{part()}", 200)),
    };
    for (texts) |source| {
        const count = try counted(a, source);
        try std.testing.expect(0 < count and count <= limits.STEPS);
    }
    // One that is wrong at one place is looked for once.
    const known = catalog.Function.NAMES.len;
    try std.testing.expect(try counted(a, try t.card(a, "", "<Text>{rouns(1)}</Text>")) <= known);
    try std.testing.expect(try counted(a, try t.card(a, "let f = x => rouns(x)\n", "<Text>{f(1)}{f(1)}{f(1)}</Text>")) <= known + 1);
}
