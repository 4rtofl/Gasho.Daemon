// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Calculates the expressions (g2rusl/src/eval.rs). It counts its steps, a long list or text as many, so that it always
//! ends; and it has no answer (`.none`) where JavaScript has NaN, Infinity or undefined.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const catalog = @import("catalog.zig");
const format = @import("format.zig");
const libm = @import("libm.zig");
const limits = @import("limits.zig");
const stop = @import("stop.zig");
const syntax = @import("syntax.zig");
const txt = @import("text.zig");
const value_ = @import("value.zig");
const Value = value_.Value;
const Name = syntax.Name;
const Span = syntax.Span;
const Expr = syntax.Expr;
const Lambda = syntax.Lambda;
const Call = syntax.Call;
const Halt = stop.Halt;

/// `Halt`: the calculation stops; why is in `Evaluator.halt`.
pub const Run = error{ Halt, OutOfMemory };

const Local = struct {
    name: Name,
    value: Value,
    /// The state it is given as.
    state: ?Name = null,
};

/// Where the locals are to go back to.
pub const Mark = struct { locals: usize, frame: usize };

/// The characters of a text one step goes over.
const TEXT_STEP: usize = 16;

pub const Evaluator = struct {
    /// Where the values are made.
    a: Allocator,
    /// By name.
    globals: []Value,
    functions: []?*const Lambda,
    /// By name: which of the states it is, in the order they are declared.
    states: []?usize,
    locals: std.ArrayList(Local) = .empty,
    /// The first of the locals that are seen: a function sees only its own.
    frame: usize = 0,
    steps: u32 = 0,
    depth: u32 = 0,
    halted: Halt = undefined,

    pub fn init(a: Allocator, document: *const syntax.Document) Allocator.Error!Evaluator {
        const n = document.names.len();
        const globals = try a.alloc(Value, n);
        @memset(globals, .none);
        const functions = try a.alloc(?*const Lambda, n);
        @memset(functions, null);
        const states = try a.alloc(?usize, n);
        @memset(states, null);
        var count: usize = 0;
        for (document.declarations) |*d| {
            functions[d.name] = d.lambda();
            if (d.keyword == .state) {
                states[d.name] = count;
                count += 1;
            }
        }
        return .{ .a = a, .globals = globals, .functions = functions, .states = states };
    }

    /// Stops the calculation at `span`.
    pub fn halt(e: *Evaluator, span: Span, reason: stop.StopReason) error{Halt} {
        e.halted = .{ .span = span, .reason = reason };
        return error.Halt;
    }

    pub fn declare(e: *Evaluator, name: Name, v: Value) void {
        e.globals[name] = v;
    }

    pub fn function(e: *const Evaluator, name: Name) ?*const Lambda {
        return e.functions[name];
    }

    pub fn spend(e: *Evaluator, steps: usize, span: Span) Run!void {
        e.steps +|= std.math.cast(u32, steps) orelse std.math.maxInt(u32);
        if (e.steps > limits.STEPS) return e.halt(span, .{ .steps = .{ .most = limits.STEPS } });
    }

    fn local(e: *const Evaluator, name: Name) ?*const Local {
        var i = e.locals.items.len;
        while (i > e.frame) {
            i -= 1;
            if (e.locals.items[i].name == name) return &e.locals.items[i];
        }
        return null;
    }

    /// The state `x` is, when it is only its name (or that of what it is given as).
    pub fn stateOf(e: *const Evaluator, x: *const Expr) ?Name {
        if (x.kind != .name) return null;
        const name = x.kind.name;
        if (e.local(name)) |l| return l.state;
        return if (e.slot(name) != null) name else null;
    }

    /// Which of the states `name` is.
    pub fn slot(e: *const Evaluator, name: Name) ?usize {
        return e.states[name];
    }

    pub fn mark(e: *const Evaluator) Mark {
        return .{ .locals = e.locals.items.len, .frame = e.frame };
    }

    pub fn back(e: *Evaluator, m: Mark) void {
        e.locals.shrinkRetainingCapacity(m.locals);
        e.frame = m.frame;
    }

    pub fn bind(e: *Evaluator, name: Name, v: Value) Allocator.Error!void {
        try e.locals.append(e.a, .{ .name = name, .value = v });
    }

    /// Goes into a function with what the call gives it, until `back`.
    pub fn enter(e: *Evaluator, lambda: *const Lambda, call: *const Call) Run!void {
        const count = @min(lambda.parameters.len, call.arguments.len);
        const given = try e.a.alloc(Local, count);
        for (given, 0..) |*g, i| {
            const argument = &call.arguments[i];
            const v = try e.value(argument);
            g.* = .{ .name = lambda.parameters[i], .value = v, .state = e.stateOf(argument) };
        }
        e.frame = e.locals.items.len;
        try e.locals.appendSlice(e.a, given);
    }

    pub fn value(e: *Evaluator, x: *const Expr) Run!Value {
        try e.spend(1, x.span);
        if (e.depth >= limits.CALLS) return e.halt(x.span, .calls);
        e.depth += 1;
        defer e.depth -= 1;
        return e.calculate(x);
    }

    fn values(e: *Evaluator, all: []const Expr) Run![]Value {
        const out = try e.a.alloc(Value, all.len);
        for (all, out) |*x, *o| o.* = try e.value(x);
        return out;
    }

    fn calculate(e: *Evaluator, x: *const Expr) Run!Value {
        switch (x.kind) {
            .lost, .lambda => return .none,
            .literal => |v| return v,
            .template => |parts| {
                var out: std.ArrayList(u8) = .empty;
                for (parts) |*p| {
                    const v = try e.value(p);
                    try e.write(v, p.span, &out);
                }
                return Value.str(out.items);
            },
            .list => |items| return e.list(try e.values(items), x.span),
            .record => |fields| {
                const out = try e.a.alloc(value_.Field, fields.len);
                for (fields, out) |*f, *o| o.* = .{ .name = f.name, .value = try e.value(&f.value) };
                // A name written twice is looked for among those before it.
                try e.spend(out.len * out.len / TEXT_STEP, x.span);
                return try Value.recordOf(e.a, out) orelse e.tooNested(x.span);
            },
            .name => |name| {
                if (e.local(name)) |l| return l.value;
                return e.globals[name];
            },
            .field => |f| {
                const of = try e.value(f.of);
                return e.field(of, f.name, x.span);
            },
            .index => |two| {
                const of = try e.value(&two[0]);
                const by = try e.value(&two[1]);
                if (by == .text) return e.field(of, by.text, x.span);
                if (of == .list and by == .number and by.number >= 0.0 and @trunc(by.number) == by.number) {
                    const items = of.list.items;
                    if (by.number >= @as(f64, @floatFromInt(items.len))) return .none;
                    return items[@intFromFloat(by.number)];
                }
                return .none;
            },
            .not => |of| return .{ .flag = !(try e.value(of)).holds() },
            .negate => |of| {
                const n = (try e.value(of)).asNumber() orelse return .none;
                return Value.num(-n);
            },
            .cond => |three| {
                const holds = (try e.value(&three[0])).holds();
                return e.value(if (holds) &three[1] else &three[2]);
            },
            .binary => |b| return e.binary(b.op, &b.two[0], &b.two[1], x.span),
            .call => |*call| return e.callOf(call, x.span),
            .method => |m| {
                const of = try e.value(m.of);
                return e.method(of, m.name, m.arguments, x.span);
            },
        }
    }

    pub fn list(e: *Evaluator, items: []const Value, span: Span) Run!Value {
        try e.spend(items.len / TEXT_STEP, span);
        return try Value.listOf(e.a, items) orelse e.tooNested(span);
    }

    /// Counts looking for a field in each of `all`: a record's are gone through one by one.
    pub fn lookFor(e: *Evaluator, all: []const Value, span: Span) Run!void {
        for (all) |v| {
            const fields: usize = if (v == .record) v.record.fields.len else 0;
            try e.spend(1 + fields / TEXT_STEP, span);
        }
    }

    /// `of.name`; of a list, that of each of its items.
    fn field(e: *Evaluator, of: Value, name: []const u8, span: Span) Run!Value {
        try e.lookFor(&.{of}, span);
        const length = std.mem.eql(u8, name, "length");
        switch (of) {
            .list => |l| {
                if (length) return Value.num(@floatFromInt(l.items.len));
                try e.lookFor(l.items, span);
                const out = try e.a.alloc(Value, l.items.len);
                for (l.items, out) |i, *o| o.* = fieldIn(i, name);
                return e.list(out, span);
            },
            .text => |t| if (length) {
                try e.spend(t.len / TEXT_STEP, span);
                return Value.num(@floatFromInt(txt.count(t)));
            },
            .none => if (length) return .{ .number = 0.0 },
            else => {},
        }
        return fieldIn(of, name);
    }

    fn fieldIn(v: Value, name: []const u8) Value {
        if (v != .record) return .none;
        return v.record.get(name) orelse .none;
    }

    fn binary(e: *Evaluator, operator: syntax.Operator, left: *const Expr, right: *const Expr, span: Span) Run!Value {
        const a = try e.value(left);
        switch (operator) {
            .@"and" => return if (!a.holds()) a else e.value(right),
            .@"or" => return if (a.holds()) a else e.value(right),
            else => {},
        }
        const b = try e.value(right);
        switch (operator) {
            .equal => return .{ .flag = try e.same(a, b, span) },
            .unequal => return .{ .flag = !try e.same(a, b, span) },
            .add => if (a == .text or b == .text) {
                var out: std.ArrayList(u8) = .empty;
                try e.write(a, left.span, &out);
                try e.write(b, right.span, &out);
                return Value.str(out.items);
            },
            else => {},
        }
        const m = a.asNumber();
        const n = b.asNumber();
        if (m == null or n == null) {
            // Nothing is neither less nor more than anything.
            return if (operator.compares()) .{ .flag = false } else .none;
        }
        const p = m.?;
        const q = n.?;
        return switch (operator) {
            .at_most => .{ .flag = p <= q },
            .at_least => .{ .flag = p >= q },
            .less => .{ .flag = p < q },
            .more => .{ .flag = p > q },
            .add => Value.num(p + q),
            .subtract => Value.num(p - q),
            .multiply => Value.num(p * q),
            .divide => Value.num(p / q),
            .remainder => Value.num(libm.fmod(p, q)),
            .@"or", .@"and", .equal, .unequal => .none,
        };
    }

    /// Whether two values are the same, all through. Values of two kinds are not.
    pub fn same(e: *Evaluator, a: Value, b: Value, span: Span) Run!bool {
        try e.spend(1, span);
        if (a == .list and b == .list) {
            if (a.list == b.list) return true;
            if (a.list.items.len != b.list.items.len) return false;
            for (a.list.items, b.list.items) |x, y| {
                if (!try e.same(x, y, span)) return false;
            }
            return true;
        }
        if (a == .record and b == .record) {
            if (a.record == b.record) return true;
            if (a.record.fields.len != b.record.fields.len) return false;
            for (a.record.fields) |x| {
                try e.spend(b.record.fields.len / TEXT_STEP, span);
                const y = b.record.get(x.name) orelse return false;
                if (!try e.same(x.value, y, span)) return false;
            }
            return true;
        }
        if (a == .text and b == .text) {
            try e.spend(@min(a.text.len, b.text.len) / TEXT_STEP, span);
            return std.mem.eql(u8, a.text, b.text);
        }
        return switch (a) {
            .none, .flag, .number => a.eql(b),
            else => false,
        };
    }

    /// Adds a value as words has it.
    fn write(e: *Evaluator, v: Value, span: Span, out: *std.ArrayList(u8)) Run!void {
        const before = out.items.len;
        switch (v) {
            .none, .record => try out.appendSlice(e.a, format.NOTHING),
            .flag => |b| try out.appendSlice(e.a, if (b) "はい" else "いいえ"),
            .number => |n| try out.appendSlice(e.a, try format.plain(e.a, n)),
            .text => |t| try out.appendSlice(e.a, t),
            .list => try e.join(v, "、", span, out),
        }
        try e.spend((out.items.len - before) / TEXT_STEP, span);
    }

    fn join(e: *Evaluator, v: Value, between: []const u8, span: Span, out: *std.ArrayList(u8)) Run!void {
        for (v.items(), 0..) |item, i| {
            try e.spend(1 + between.len / TEXT_STEP, span);
            if (i > 0) try out.appendSlice(e.a, between);
            try e.write(item, span, out);
        }
    }

    pub fn written(e: *Evaluator, v: Value, span: Span) Run![]const u8 {
        if (v == .text) return v.text;
        var out: std.ArrayList(u8) = .empty;
        try e.write(v, span, &out);
        return out.items;
    }

    pub fn formatOf(e: *Evaluator, v: Value, span: Span) Run!format.Format {
        return format.Format.read(v) orelse e.longUnit(span);
    }

    /// A unit over UNIT.
    pub fn longUnit(e: *Evaluator, span: Span) error{Halt} {
        return e.halt(span, .{ .unit = .{ .most = limits.UNIT } });
    }

    fn tooNested(e: *Evaluator, span: Span) error{Halt} {
        return e.halt(span, .{ .nesting = .{ .most = limits.VALUE_DEPTH } });
    }

    /// A value as JSON.
    pub fn jsonOf(e: *Evaluator, v: Value, span: Span) Run!json.Value {
        try e.spend(1, span);
        switch (v) {
            .none => return .null,
            .flag => |b| return .{ .bool = b },
            .number => |n| return value_.numberJson(n),
            .text => |t| {
                try e.spend(t.len / TEXT_STEP, span);
                return .{ .string = t };
            },
            .list => |l| {
                var out: json.Array = .empty;
                try out.ensureTotalCapacity(e.a, l.items.len);
                for (l.items) |i| out.appendAssumeCapacity(try e.jsonOf(i, span));
                return .{ .array = out };
            },
            .record => |r| {
                var out: json.Object = .empty;
                for (r.fields) |f| {
                    try e.spend(f.name.len / TEXT_STEP, span);
                    const made = try e.jsonOf(f.value, span);
                    try out.put(e.a, f.name, made);
                }
                return .{ .object = out };
            },
        }
    }

    fn callOf(e: *Evaluator, call: *const Call, span: Span) Run!Value {
        if (e.function(call.name)) |lambda| {
            if (lambda.body != .value) return .none;
            const m = e.mark();
            try e.enter(lambda, call);
            const out = try e.value(&lambda.body.value);
            e.back(m);
            return out;
        }
        const f = call.function orelse return .none;
        const given = try e.values(call.arguments);
        return e.known(f, given, span);
    }

    fn numberAt(given: []const Value, i: usize) ?f64 {
        return if (i < given.len) given[i].asNumber() else null;
    }

    fn known(e: *Evaluator, f: catalog.Function, given: []const Value, span: Span) Run!Value {
        const first: Value = if (given.len > 0) given[0] else .none;
        const second: Value = if (given.len > 1) given[1] else .none;
        const number = numberAt(given, 0);
        if (first == .list) try e.spend(first.list.items.len, span);
        const items = first.items();
        switch (f) {
            .sum, .avg => {
                var sum: f64 = 0.0;
                var count: usize = 0;
                for (items) |i| if (i.asNumber()) |n| {
                    sum += n;
                    count += 1;
                };
                return Value.num(if (f == .sum) sum else sum / @as(f64, @floatFromInt(count)));
            },
            .count => {
                if (first == .list) return Value.num(@floatFromInt(first.list.items.len));
                return .{ .number = if (first.holds()) 1.0 else 0.0 };
            },
            .min, .max => {
                var best: ?f64 = null;
                for (given) |*v| {
                    const all: []const Value = v.asList() orelse v[0..1];
                    try e.spend(all.len, span);
                    for (all) |i| if (i.asNumber()) |n| {
                        best = if (best) |b| (if (f == .min) @min(b, n) else @max(b, n)) else n;
                    };
                }
                return if (best) |b| Value.num(b) else .none;
            },
            .round => {
                const places: ?f64 = if (given.len > 1) numberAt(given, 1) else 0.0;
                if (number == null or places == null) return .none;
                return Value.num(format.round(number.?, places.?));
            },
            .floor, .ceil, .abs, .sqrt, .sin, .cos => {
                const n = number orelse return .none;
                return Value.num(switch (f) {
                    .floor => @floor(n),
                    .ceil => @ceil(n),
                    .abs => @abs(n),
                    .sqrt => @sqrt(@max(n, 0.0)),
                    .sin => turn(n, libm.sin),
                    else => turn(n, libm.cos),
                });
            },
            .clamp => {
                const least = numberAt(given, 1);
                const most = numberAt(given, 2);
                if (number == null or least == null or most == null) return .none;
                return Value.num(@min(@max(number.?, least.?), most.?));
            },
            .pow => {
                const by = numberAt(given, 1);
                if (number == null or by == null) return .none;
                return Value.num(libm.pow(number.?, by.?));
            },
            .mix => {
                const b = numberAt(given, 1);
                const at = numberAt(given, 2);
                if (number == null or b == null or at == null) return .none;
                return Value.num(number.? + (b.? - number.?) * at.?);
            },
            .join => {
                const between = second.asText() orelse "、";
                var out: std.ArrayList(u8) = .empty;
                try e.join(first, between, span, &out);
                return Value.str(out.items);
            },
            .includes => switch (first) {
                .list => |l| {
                    for (l.items) |item| {
                        if (try e.same(item, second, span)) return .{ .flag = true };
                    }
                    return .{ .flag = false };
                },
                .text => |t| {
                    const looked = try e.written(second, span);
                    try e.spend(t.len / TEXT_STEP, span);
                    return .{ .flag = std.mem.indexOf(u8, t, looked) != null };
                },
                else => return .{ .flag = false },
            },
            .format => {
                const how = try e.formatOf(second, span);
                const out = try format.join(e.a, try format.formatNumber(e.a, number, how));
                try e.spend(out.len / TEXT_STEP, span);
                return Value.str(out);
            },
            .range => {
                const step: ?f64 = if (given.len > 2) numberAt(given, 2) else 1.0;
                const to = numberAt(given, 1);
                if (number == null or to == null or step == null) return e.list(&.{}, span);
                return e.range(number.?, to.?, step.?, span);
            },
        }
    }

    /// `from`, `from + step`, … before `to`. Each is made from its number, so that an error does not add up.
    fn range(e: *Evaluator, from: f64, to: f64, step: f64, span: Span) Run!Value {
        var out: std.ArrayList(Value) = .empty;
        var i: u32 = 0;
        while (true) : (i += 1) {
            const at = from + @as(f64, @floatFromInt(i)) * step;
            const before = if (step > 0.0) at < to else step < 0.0 and at > to;
            if (!before) break;
            if (out.items.len >= limits.SEQUENCE) return e.halt(span, .{ .range = .{ .most = limits.SEQUENCE } });
            try e.spend(1, span);
            try out.append(e.a, Value.num(at));
        }
        return e.list(out.items, span);
    }

    fn method(e: *Evaluator, of: Value, name: []const u8, arguments: []const Expr, span: Span) Run!Value {
        const items = of.items();
        var out: std.ArrayList(Value) = .empty;
        if (std.mem.eql(u8, name, "scan")) {
            if (arguments.len < 2 or arguments[1].kind != .lambda) return .none;
            const next = arguments[1].kind.lambda;
            if (items.len > limits.SEQUENCE) return e.halt(span, .{ .scan = .{ .most = limits.SEQUENCE } });
            var before = try e.value(&arguments[0]);
            try out.append(e.a, before);
            for (items) |item| {
                before = try e.apply(next, .{ before, item });
                try out.append(e.a, before);
            }
            return e.list(out.items, span);
        }
        if (arguments.len == 0 or arguments[0].kind != .lambda) return .none;
        const each = arguments[0].kind.lambda;
        const filter = std.mem.eql(u8, name, "filter");
        for (items, 0..) |item, i| {
            const made = try e.apply(each, .{ item, Value.num(@floatFromInt(i)) });
            if (filter) {
                if (made.holds()) try out.append(e.a, item);
            } else {
                try out.append(e.a, made);
            }
        }
        return e.list(out.items, span);
    }

    /// `x => …` of a list, where the names around it are seen.
    fn apply(e: *Evaluator, lambda: *const Lambda, given: [2]Value) Run!Value {
        if (lambda.body != .value) return .none;
        const m = e.mark();
        for (lambda.parameters[0..@min(2, lambda.parameters.len)], 0..) |name, i| try e.bind(name, given[i]);
        const out = try e.value(&lambda.body.value);
        e.back(m);
        return out;
    }
};

/// sin or cos of degrees, to 12 digits: cos(90) is 0, and a text is the same on every machine.
fn turn(degrees: f64, f: *const fn (f64) callconv(.c) f64) f64 {
    const PLACES: f64 = 1e12;
    return @round(f(libm.fmod(degrees, 360.0) * (std.math.pi / 180.0)) * PLACES) / PLACES;
}
