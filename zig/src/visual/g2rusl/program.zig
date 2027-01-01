// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A text that is checked, and running it with the person's values and what the app knows now
//! (g2rusl/src/program.rs).
//!
//! Memory: `check` puts everything it gives (the program and the diagnostics) in the allocator it is given, which is to
//! be an arena. What `run`, `tick`, `figures`, `lives` and the others give is in the allocator they are given (an arena
//! too), and may point into the program, the state and `now`.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const catalog = @import("catalog.zig");
const diagnostic = @import("diagnostic.zig");
const draw_ = @import("draw.zig");
const eval = @import("eval.zig");
const limits = @import("limits.zig");
const look = @import("look.zig");
const number_ = @import("number.zig");
const parse = @import("parse.zig");
const reach = @import("reach.zig");
const stop = @import("stop.zig");
const syntax = @import("syntax.zig");
const tree = @import("tree.zig");
const txt = @import("text.zig");
const types = @import("types.zig");
const value_ = @import("value.zig");
const state_ = @import("state.zig");
const State = state_.State;
const Slot = state_.Slot;
const Value = value_.Value;
const Problem = diagnostic.Problem;
const Problems = diagnostic.Problems;
const Drawn = draw_.Drawn;
const Evaluator = eval.Evaluator;
const Halt = stop.Halt;
const Name = syntax.Name;
const Declaration = syntax.Declaration;
const Tree = tree.Tree;

/// Whether a text's screen changes.
pub const Kind = enum {
    /// It stays as it is first.
    static,
    /// It changes with what the app knows, but the person does nothing with it.
    live,
    /// The person changes or sends something.
    dynamic,
};

/// What a text reads from the app (`Program.lives`).
pub const Live = union(enum) {
    /// "owner/repository#number": goes into `Now.github`.
    github: []const u8,
    /// Goes into `Now.session`.
    session,

    pub fn eql(a: Live, b: Live) bool {
        return switch (a) {
            .github => |x| b == .github and std.mem.eql(u8, x, b.github),
            .session => b == .session,
        };
    }
};

/// What the app knows now. What it does not know yet is nothing in the text.
pub const Now = struct {
    /// By the name of a `clock(…)`: how far it is. `Program.tick` moves them.
    clocks: std.array_hash_map.String(f64) = .empty,
    /// Where the sound is, in seconds; 0 while there is none.
    sound: f64 = 0,
    /// By "owner/repository#number".
    github: std.array_hash_map.String(Github) = .empty,
    session: ?Session = null,

    /// From JSON (camelCase; what is not known is left out, unknown names are passed over). Null when something is of
    /// another kind.
    pub fn fromJson(a: Allocator, v: json.Value) Allocator.Error!?Now {
        if (v != .object) return null;
        var out: Now = .{};
        if (v.get("clocks")) |c| {
            if (c != .object) return null;
            for (c.object.keys(), c.object.values()) |k, x| try out.clocks.put(a, k, json.Value.asFloat(x) orelse return null);
        }
        if (v.get("sound")) |s| out.sound = json.Value.asFloat(s) orelse return null;
        if (v.get("github")) |g| {
            if (g != .object) return null;
            for (g.object.keys(), g.object.values()) |k, x| try out.github.put(a, k, fieldsFromJson(Github, x) orelse return null);
        }
        if (v.get("session")) |s| {
            if (s != .null) out.session = fieldsFromJson(Session, s) orelse return null;
        }
        return out;
    }

    fn copy(n: Now, a: Allocator) Allocator.Error!Now {
        var out = n;
        out.clocks = try n.clocks.clone(a);
        return out;
    }
};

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

fn fieldsFromJson(comptime T: type, v: json.Value) ?T {
    if (v != .object) return null;
    var out: T = .{};
    inline for (@typeInfo(T).@"struct".field_names) |name| {
        if (v.get(comptime camel(name))) |x| {
            const F = @typeInfo(@TypeOf(@field(out, name))).optional.child;
            if (x != .null) {
                @field(out, name) = switch (F) {
                    bool => if (x == .bool) x.bool else return null,
                    f64 => json.Value.asFloat(x) orelse return null,
                    else => if (x == .string) x.string else return null,
                };
            }
        }
    }
    return out;
}

/// A pull request.
pub const Github = struct {
    /// "open", "closed" or "merged".
    state: ?[]const u8 = null,
    title: ?[]const u8 = null,
    draft: ?bool = null,
    url: ?[]const u8 = null,
    comments: ?f64 = null,
    additions: ?f64 = null,
    deletions: ?f64 = null,
    changed_files: ?f64 = null,
    /// "pending", "success" or "failure".
    checks: ?[]const u8 = null,
    checks_done: ?f64 = null,
    checks_total: ?f64 = null,
};

/// The session the reply is in.
pub const Session = struct {
    state: ?[]const u8 = null,
    title: ?[]const u8 = null,
    model: ?[]const u8 = null,
    step: ?[]const u8 = null,
    steps_done: ?f64 = null,
    steps_total: ?f64 = null,
};

/// The record of `github(…)` or `session()`: the fields of a Github or a Session, under their names in a text.
fn recordValue(a: Allocator, v: anytype) Allocator.Error!Value {
    const names = @typeInfo(@TypeOf(v)).@"struct".field_names;
    const fields = try a.alloc(value_.Field, names.len);
    inline for (names, 0..) |name, i| {
        const x = @field(v, name);
        const F = @typeInfo(@TypeOf(x)).optional.child;
        const made: Value = if (x) |y| switch (F) {
            bool => .{ .flag = y },
            f64 => Value.num(y),
            else => Value.str(y),
        } else .none;
        fields[i] = .{ .name = comptime camel(name), .value = made };
    }
    return try Value.recordOf(a, fields) orelse .none;
}

/// What `check` found. `program` is there when nothing is an error.
pub const Checked = struct {
    program: ?Program,
    /// The errors first, each level in the order of the text.
    diagnostics: []const diagnostic.Diagnostic,

    /// The diagnostics as the agent reads them: the line, a mark under the place, and how to mend it.
    pub fn report(c: Checked, a: Allocator) Allocator.Error![]const u8 {
        const all = try a.alloc([]const u8, c.diagnostics.len);
        for (c.diagnostics, all) |d, *o| o.* = try d.report(a);
        return std.mem.join(a, "\n", all);
    }
};

const Inner = struct {
    source: []const u8,
    document: syntax.Document,
    facts: types.Facts,
    /// By declaration: the value of one that no state and nothing live changes.
    settled: []const ?Value,
    slots: []const Slot,
};

/// A figure of a text (`Program.figures`).
pub const Figure = struct {
    /// Where its tag starts in the text: the byte its `<` is at.
    at: usize,
    /// gasho-ui's JSON, as the figure of a tree has it.
    json: json.Value,
};

/// What a calculation gives, or why it stops.
pub fn Outcome(comptime T: type) type {
    return union(enum) {
        ok: T,
        stopped: stop.Stopped,
    };
}

/// Reads and checks a text. Whatever it is, this ends, and says all it finds at once. `a` is an arena.
pub fn check(a: Allocator, source_: []const u8) Allocator.Error!Checked {
    var problems: Problems = .{ .arena = a };
    if (source_.len > limits.SOURCE) {
        const message = try std.fmt.allocPrint(a, "文が長すぎます（{d} KB まで）。", .{limits.SOURCE / 1024});
        try problems.push(Problem.err("D09", .{}, message, "データを減らすか、2 つの返答に分けます"));
        return .{ .program = null, .diagnostics = try diagnostic.locateAll(a, source_, problems.list.items) };
    }
    const source = try a.dupe(u8, source_);
    const document = try a.create(syntax.Document);
    document.* = try parse.parse(a, source, &problems);
    const facts = try types.check(a, document, &problems);
    var program: ?Program = null;
    if (!wrong(problems.list.items)) {
        switch (try Program.make(a, source, document, facts)) {
            .ok => |made| {
                var scratch: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
                defer scratch.deinit();
                try made.tries(scratch.allocator(), &problems);
                if (!wrong(problems.list.items)) program = made;
            },
            .problem => |p| try problems.push(p),
        }
    }
    return .{ .program = program, .diagnostics = try diagnostic.locateAll(a, source, problems.list.items) };
}

fn wrong(problems: []const Problem) bool {
    for (problems) |p| if (p.level == .@"error") return true;
    return false;
}

/// The characters of a label and a value a message has.
const SHOWN: usize = 40;

/// The Plays time is tried with.
const PLAYS: usize = 2;

const Settled = union(enum) {
    ok: struct { drawn: Drawn, steps: u32 },
    halt: Halt,
};

const Declared = union(enum) {
    ok: Evaluator,
    halt: Halt,
};

/// A value `check` tries a text with.
const Try = struct {
    name: []const u8,
    value: Value,
    when: []const u8,
};

/// A checked text. It is read once and run as often as a value changes; a copy of it is the same one.
pub const Program = struct {
    inner: *const Inner,

    const Made = union(enum) { ok: Program, problem: Problem };

    fn make(a: Allocator, source_: []const u8, document: *const syntax.Document, facts: types.Facts) Allocator.Error!Made {
        const settled = try a.alloc(?Value, document.declarations.len);
        @memset(settled, null);
        var slots: std.ArrayList(Slot) = .empty;
        const changes = try reach.reached(a, document, .state_or_live);
        var evaluator = try Evaluator.init(a, document);
        for (document.declarations, 0..) |*d, i| {
            const steady = !changes[d.name] and d.lambda() == null;
            if (d.keyword == .state) {
                const first = evaluator.value(&d.value) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Halt => return .{ .problem = try evaluator.halted.problem(a) },
                };
                var least: ?f64 = null;
                var most: ?f64 = null;
                var choice = false;
                for (facts.bounds) |b| {
                    if (b.state != d.name) continue;
                    const takes_ = b.kinds.len == 0 or for (b.kinds) |k| {
                        if (first.is(k)) break true;
                    } else false;
                    if (!takes_) {
                        const name = document.text(d.name);
                        if (first == .none) {
                            const v = try types.valueless(a, name);
                            return .{ .problem = Problem.err("T10", b.span, v.message, v.hint) };
                        }
                        const kinds = try a.alloc([]const u8, b.kinds.len);
                        for (b.kinds, kinds) |k, *o| o.* = try k.describe(a);
                        const message = try std.fmt.allocPrint(a, "「{s}」につなぐ部品の値は{s}です。", .{ name, try std.mem.join(a, "か", kinds) });
                        return .{ .problem = Problem.err("T10", b.span, message, "state の初めの値の種類を変えます") };
                    }
                }
                for (facts.bounds) |b| {
                    if (b.state != d.name) continue;
                    if (least == null) least = b.least;
                    if (most == null) most = b.most;
                    if (b.choice) choice = true;
                }
                try slots.append(a, .{
                    .name = document.text(d.name),
                    .at = d.value.span,
                    .least = least,
                    .most = most,
                    .other = choice and first == .text,
                    .first = first,
                });
            } else if (steady) {
                const v = evaluator.value(&d.value) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Halt => return .{ .problem = try evaluator.halted.problem(a) },
                };
                evaluator.declare(d.name, v);
                settled[i] = v;
            }
        }
        const inner = try a.create(Inner);
        inner.* = .{ .source = source_, .document = document.*, .facts = facts, .settled = settled, .slots = slots.items };
        return .{ .ok = .{ .inner = inner } };
    }

    pub fn source(p: Program) []const u8 {
        return p.inner.source;
    }

    pub fn kind(p: Program) Kind {
        const live_ = for (p.inner.document.declarations) |d| {
            if (d.keyword == .live) break true;
        } else false;
        if (p.inner.facts.dynamic) return .dynamic;
        return if (live_) .live else .static;
    }

    /// What the app is to read for it, each once.
    pub fn lives(p: Program, a: Allocator) Allocator.Error![]const Live {
        var out: std.ArrayList(Live) = .empty;
        for (p.inner.document.declarations) |*d| {
            const call = d.source() orelse continue;
            const name = p.inner.document.text(call.name);
            var made: Live = .session;
            if (std.mem.eql(u8, name, "github") and call.arguments.len > 0) {
                made = .{ .github = call.arguments[0].literalText() orelse "" };
            } else if (!std.mem.eql(u8, name, "session")) {
                continue;
            }
            const there = for (out.items) |o| {
                if (o.eql(made)) break true;
            } else false;
            if (!there) try out.append(a, made);
        }
        return out.items;
    }

    /// The values it starts with. What is set of them is kept in `a` (an arena).
    pub fn start(p: Program, a: Allocator) Allocator.Error!State {
        return State.init(a, p.inner.slots);
    }

    /// The values that were written down as JSON. It is not trusted: a value the text has no state for, of another
    /// kind, too long or out of its range is left as it is first.
    pub fn restore(p: Program, a: Allocator, saved: json.Value) Allocator.Error!State {
        return State.read(a, p.inner.slots, saved);
    }

    /// The tree of the screen. A value that nothing bound to its state offers any more goes back to the first, or out
    /// of a Checklist's; and one out of its range goes into it: `state` has them after this. Of a value the person has
    /// not set it is the text's own that is fitted so, each time anew. While `now` has not all of what the text reads
    /// (`lives`), what there is to choose may not be all: the tree is drawn with values that fit it, and `state` stays
    /// as it was, as it does when it is stopped.
    pub fn run(p: Program, a: Allocator, state: *State, now: *const Now) Allocator.Error!Outcome(Tree) {
        var next = try p.own(a, state);
        const done = switch (try p.settle(a, &next, now)) {
            .ok => |d| d,
            .halt => |h| return .{ .stopped = try h.stopped(a, p.source()) },
        };
        if (try p.hasAll(a, now)) try commit(state, next);
        return .{ .ok = done.drawn.tree };
    }

    /// `state = next`, keeping what `state` already holds where the value is the same.
    fn commit(state: *State, next: State) Allocator.Error!void {
        if (state.slots.ptr != next.slots.ptr or state.slots.len != next.slots.len) {
            const sets = try state.a.alloc(@TypeOf(state.sets[0]), next.sets.len);
            for (next.sets, sets) |n, *s| {
                s.* = n;
                if (n) |x| s.*.?.value = try x.value.copy(state.a);
            }
            state.slots = next.slots;
            state.sets = sets;
            return;
        }
        for (state.sets, next.sets) |*s, n| {
            if (n) |x| {
                var kept = x;
                kept.value = if (s.* != null and s.*.?.value.eql(x.value)) s.*.?.value else try x.value.copy(state.a);
                s.* = kept;
            } else {
                s.* = null;
            }
        }
    }

    /// Whether `now` has all that is read for the text.
    fn hasAll(p: Program, a: Allocator, now: *const Now) Allocator.Error!bool {
        for (try p.lives(a)) |l| {
            switch (l) {
                .github => |to| if (!now.github.contains(to)) return false,
                .session => if (now.session == null) return false,
            }
        }
        return true;
    }

    /// Moves the clocks on by `seconds`. Whether any moves: while none does, nothing is to be drawn every frame. `a` is
    /// the allocator of `now.clocks`.
    pub fn tick(p: Program, a: Allocator, state: *const State, now: *Now, seconds: f64) Allocator.Error!Outcome(bool) {
        var scratch: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
        defer scratch.deinit();
        const s = scratch.allocator();
        const own_ = try p.own(s, state);
        const document = &p.inner.document;
        var evaluator = switch (try p.declared(s, &own_, now)) {
            .ok => |e| e,
            .halt => |h| return .{ .stopped = try h.stopped(a, p.source()) },
        };
        var names: std.ArrayList([]const u8) = .empty;
        var rates: std.ArrayList(f64) = .empty;
        // How much each clock goes on in a second.
        for (document.declarations) |*d| {
            const call = d.source() orelse continue;
            if (!std.mem.eql(u8, document.text(call.name), "clock") or call.arguments.len == 0) continue;
            const speed = evaluator.value(&call.arguments[0]) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Halt => return .{ .stopped = try evaluator.halted.stopped(a, p.source()) },
            };
            try names.append(s, document.text(d.name));
            try rates.append(s, speed.asNumber() orelse 0.0);
        }
        var moves = false;
        for (names.items, rates.items) |name, rate| {
            const got = try now.clocks.getOrPut(a, name);
            if (!got.found_existing) got.value_ptr.* = 0;
            const next = got.value_ptr.* + rate * seconds;
            if (rate != 0.0 and std.math.isFinite(next)) {
                got.value_ptr.* = next;
                moves = true;
            }
        }
        return .{ .ok = moves };
    }

    /// A copy of `state` in `a`; of another text's, what of it is this one's too.
    fn own(p: Program, a: Allocator, state: *const State) Allocator.Error!State {
        if (state.slots.ptr == p.inner.slots.ptr and state.slots.len == p.inner.slots.len) {
            return .{ .a = a, .slots = state.slots, .sets = try a.dupe(@TypeOf(state.sets[0]), state.sets) };
        }
        return p.restore(a, try state.toJson(a));
    }

    /// The values of the declarations.
    fn declared(p: Program, a: Allocator, state: *const State, now: *const Now) Allocator.Error!Declared {
        var evaluator = try Evaluator.init(a, &p.inner.document);
        for (p.inner.document.declarations, p.inner.settled) |*d, settled| {
            var v: Value = .none;
            if (settled) |x| {
                v = x;
            } else if (d.keyword == .state) {
                if (evaluator.slot(d.name)) |slot| v = state.value(slot);
            } else if (d.keyword == .live) {
                v = try p.live(a, d, now);
            } else if (d.lambda() != null) {
                continue;
            } else {
                v = evaluator.value(&d.value) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Halt => return .{ .halt = evaluator.halted },
                };
            }
            evaluator.declare(d.name, v);
        }
        return .{ .ok = evaluator };
    }

    fn live(p: Program, a: Allocator, d: *const Declaration, now: *const Now) Allocator.Error!Value {
        const document = &p.inner.document;
        const call = d.source() orelse return .none;
        const name = document.text(call.name);
        if (std.mem.eql(u8, name, "clock")) return Value.num(now.clocks.get(document.text(d.name)) orelse 0.0);
        if (std.mem.eql(u8, name, "sound")) return Value.num(now.sound);
        if (std.mem.eql(u8, name, "session")) return if (now.session) |s| recordValue(a, s) else .none;
        const to = if (call.arguments.len > 0) call.arguments[0].literalText() orelse "" else "";
        return if (now.github.get(to)) |g| recordValue(a, g) else .none;
    }

    /// The tree, once `state` is what it says: and the steps it took.
    fn settle(p: Program, a: Allocator, state: *State, now: *const Now) Allocator.Error!Settled {
        // The text's own values fit what there is now, whatever they did before.
        state.unfit();
        var steps: u32 = 0;
        var left: usize = limits.SETTLE + state.slots.len;
        // The one that goes over it and the last are within SETTLE calculations.
        const most: u32 = (@as(u32, limits.SETTLE) - 2) * limits.STEPS;
        while (true) {
            var evaluator = switch (try p.declared(a, state, now)) {
                .ok => |e| e,
                .halt => |h| return .{ .halt = h },
            };
            const drawn: Drawn = if (p.inner.document.root) |root|
                draw_.draw(&evaluator, root, state, p.inner.facts.art) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Halt => return .{ .halt = evaluator.halted },
                }
            else
                .{};
            steps +|= evaluator.steps;
            left -= 1;
            if (steps > most) left = @min(left, 1);
            // A value moves what it is measured by, over and over: what is drawn is as good as any.
            if (drawn.settles.items.len == 0 or left == 0) return .{ .ok = .{ .drawn = drawn, .steps = steps } };
            for (drawn.settles.items) |s| {
                if (s.to) |v| {
                    // What is offered may hang on what is chosen, and taking one out takes out the next: before the
                    // last time, all of it is, and nothing that is gone is left.
                    if (v == .list and left == 1) {
                        try state.fit(s.slot, try Value.listOf(a, &.{}) orelse .none);
                    } else {
                        try state.fit(s.slot, v);
                    }
                } else {
                    state.unset(s.slot);
                }
            }
        }
    }

    /// Finds the states that do not start as the text has them, by the tree it starts with.
    fn firstValues(p: Program, a: Allocator, first: *const Drawn, unread: reach.Unread, problems: *Problems) Allocator.Error!void {
        const slots = p.inner.slots;
        for (first.astrays.items) |astray| {
            var options: reach.Used = .{ .a = a };
            for (astray.parts) |part| try options.element(part);
            if (unread.isIn(&options)) continue;
            const slot = slots[astray.slot];
            const v = try written(a, slot.first);
            const message = try std.fmt.allocPrint(a, "「{s}」の初めの値「{s}」が、選択肢にありません。", .{ slot.name, v });
            const hint = "初めの値を選択肢のどれかにします。選んでいない状態で始めるなら \"\" にします";
            try problems.push(Problem.err("D03", slot.at, message, hint));
        }
        var told: std.AutoHashMapUnmanaged(usize, void) = .empty;
        for (first.outsides.items) |o| {
            // A range that hangs on what the app will know is not known yet.
            var range: reach.Used = .{ .a = a };
            for ([_][]const u8{ "min", "max" }) |name| {
                if (o.element.value(name)) |e| try range.expr(e);
            }
            if (unread.isIn(&range) or (try told.getOrPut(a, o.slot)).found_existing) continue;
            const slot = slots[o.slot];
            const n = slot.first.asNumber() orelse 0.0;
            const message = try std.fmt.allocPrint(a, "「{s}」の初めの値 {s} が、<{s}> の範囲（{s}〜{s}）の外なので、{s} から始まります。", .{
                slot.name,
                try number_.display(a, n),
                o.element.name,
                try number_.display(a, o.min),
                try number_.display(a, o.max),
                try number_.display(a, std.math.clamp(n, o.min, o.max)),
            });
            try problems.push(Problem.warning("D02", slot.at, message, "初めの値を範囲に入れるか、min・max を広げます"));
        }
    }

    /// Runs it with the values the person may give it, for what only shows then: a limit, what is left out, and words
    /// that are hard to read.
    fn tries(p: Program, a: Allocator, problems: *Problems) Allocator.Error!void {
        const Spans = std.AutoHashMapUnmanaged(struct { u32, u32 }, void);
        var ctx: struct {
            p: Program,
            a: Allocator,
            problems: *Problems,
            unread: reach.Unread,
            seen: look.Seen = .empty,
            omitted: Spans = .empty,
            commands: Spans = .empty,
            talls: Spans = .empty,
            choices: Spans = .empty,
            begun: bool = false,

            fn first(set: *Spans, al: Allocator, s: syntax.Span) Allocator.Error!bool {
                return !(try set.getOrPut(al, .{ s.at, s.len })).found_existing;
            }

            fn each(c: *@This(), run_: Run, when: []const u8) Allocator.Error!bool {
                const al = c.a;
                const drawn = switch (run_) {
                    .ok => |d| d,
                    .halt => |h| {
                        try c.problems.push(try h.problemWhen(al, when));
                        return false;
                    },
                };
                for (drawn.omissions.items) |o| {
                    if (try first(&c.omitted, al, o.span)) {
                        const message = try std.fmt.allocPrint(al, "くり返しが {d} を超えるので、{d} 件を省いて出します（{s}）。", .{ limits.ITEMS, o.count, when });
                        try c.problems.push(Problem.warning("D18", o.span, message, "並びを filter で絞るか、DataTable か Plot にまとめます"));
                    }
                }
                for (drawn.commands.items) |cmd| {
                    if (try first(&c.commands, al, cmd[0])) {
                        const why = cmd[1].problem();
                        const message = try std.fmt.allocPrint(al, "{s}（{s}）", .{ why[0], when });
                        try c.problems.push(Problem.err("D21", cmd[0], message, why[1]));
                    }
                }
                for (drawn.talls.items) |el| {
                    if (try first(&c.talls, al, el.span)) {
                        const message = try std.fmt.allocPrint(al, "<{s}> の height が width の {s} 倍を超えるので、そこまでの高さで出します（{s}）。", .{ el.name, try number_.display(al, limits.TALL), when });
                        try c.problems.push(Problem.warning("D02", el.span, message, try types.tooTall(al)));
                    }
                }
                for (drawn.choices.items) |ch| {
                    if ((ch.count < 2 or ch.count > 5) and try first(&c.choices, al, ch.element.span)) {
                        var used: reach.Used = .{ .a = al };
                        try used.element(ch.element);
                        if (!c.unread.isIn(&used)) {
                            const message = try std.fmt.allocPrint(al, "Choice の選択肢は 2〜5 個です（{s}、{d} 個あります）。", .{ when, ch.count });
                            try c.problems.push(Problem.err("D03", ch.element.span, message, types.optionsHint(ch.count)));
                        }
                    }
                }
                try look.look(al, drawn.tree, when, &c.seen, c.problems);
                if (!c.begun) {
                    c.begun = true;
                    try c.p.firstValues(al, &drawn, c.unread, c.problems);
                }
                return true;
            }
        } = .{ .p = p, .a = a, .problems = problems, .unread = try reach.Unread.init(a, &p.inner.document) };
        const now: Now = .{};
        try p.eachTry(a, &now, &ctx);
    }

    /// The figures it shows with `now` and the values the person may give it, those `check` tries: each once, by its
    /// place. What is in them is checked by who draws them.
    pub fn figures(p: Program, a: Allocator, now: *const Now) Allocator.Error![]const Figure {
        var ctx: struct {
            a: Allocator,
            seen: std.StringHashMapUnmanaged(void) = .empty,
            out: std.ArrayList(Figure) = .empty,

            fn each(c: *@This(), run_: Run, when: []const u8) Allocator.Error!bool {
                _ = when;
                // What stops at one value may still be drawn with the next.
                if (run_ != .ok) return true;
                const drawn = run_.ok;
                for (drawn.figures.items) |f| {
                    if (f[0] >= drawn.tree.nodes.len) continue;
                    const node = drawn.tree.nodes[f[0]];
                    if (node.part != .figure) continue;
                    if (c.out.items.len < limits.NODES) {
                        const written_ = try json.stringifyAlloc(c.a, node.part.figure);
                        const key = try std.fmt.allocPrint(c.a, "{d}:{s}", .{ f[1].at, written_ });
                        if (!(try c.seen.getOrPut(c.a, key)).found_existing) {
                            // The name comes right after it.
                            try c.out.append(c.a, .{ .at = f[1].at -| 1, .json = node.part.figure });
                        }
                    }
                }
                return c.out.items.len < limits.NODES;
            }
        } = .{ .a = a };
        try p.eachTry(a, now, &ctx);
        return ctx.out.items;
    }

    const Run = union(enum) { ok: Drawn, halt: Halt };

    /// Runs it with the values it starts with, then with those the person may give it, and as time goes on: `ctx.each`
    /// takes what comes of it and when that is, and says whether to go on.
    fn eachTry(p: Program, a: Allocator, now: *const Now, ctx: anytype) Allocator.Error!void {
        const FIRST = "初めの値のとき";
        var state = try p.start(a);
        const first = switch (try p.settle(a, &state, now)) {
            .ok => |d| d,
            .halt => |h| {
                _ = try ctx.each(.{ .halt = h }, FIRST);
                return;
            },
        };
        var steps = first.steps;
        const all = try valuesToTry(a, first.drawn.tree, &state);
        var plays: std.ArrayList(tree.Play) = .empty;
        for (first.drawn.tree.nodes) |node| {
            if (node.part == .play and !node.part.play.on and plays.items.len < PLAYS) try plays.append(a, node.part.play);
        }
        if (!try ctx.each(.{ .ok = first.drawn }, FIRST)) return;

        const Runner = struct {
            fn one(prog: Program, al: Allocator, total: *u32, c: @TypeOf(ctx), s: *State, n: *const Now, when: []const u8) Allocator.Error!bool {
                if (total.* > limits.TRY_STEPS) return false;
                const done = try prog.settle(al, s, n);
                switch (done) {
                    .ok => |d| {
                        total.* +|= d.steps;
                        return c.each(.{ .ok = d.drawn }, when);
                    },
                    .halt => |h| {
                        total.* +|= limits.STEPS;
                        return c.each(.{ .halt = h }, when);
                    },
                }
            }
        };
        for (all) |t| {
            var s = try p.start(a);
            if (s.set(t.name, t.value)) |_| {
                if (!try Runner.one(p, a, &steps, ctx, &s, now, t.when)) return;
            } else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                else => {},
            }
        }
        var starts: std.ArrayList(struct { State, []const u8 }) = .empty;
        try starts.append(a, .{ try p.start(a), "" });
        for (plays.items) |play| {
            var s = try p.start(a);
            if (s.set(play.name, .{ .flag = true })) |_| {
                try starts.append(a, .{ s, try std.fmt.allocPrint(a, "{s}を押して ", .{try txt.clipped(a, play.label, SHOWN)}) });
            } else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                else => {},
            }
        }
        for (starts.items) |begin| {
            for ([_]u32{ 1, 3, 7, 20, 60 }) |seconds| {
                var later = try now.copy(a);
                const moved = try p.tick(a, &begin[0], &later, @floatFromInt(seconds));
                if (moved != .ok or !moved.ok) break;
                var s: State = .{ .a = a, .slots = begin[0].slots, .sets = try a.dupe(@TypeOf(begin[0].sets[0]), begin[0].sets) };
                const when = try std.fmt.allocPrint(a, "{s}{d} 秒たったとき", .{ begin[1], seconds });
                if (!try Runner.one(p, a, &steps, ctx, &s, &later, when)) return;
            }
        }
    }
};

/// The values the inputs of a tree may give: one of each input in turn, so that many of one leave none of another out.
fn valuesToTry(a: Allocator, shown: Tree, state: *const State) Allocator.Error![]const Try {
    const STEPS = 12;
    var inputs: std.ArrayList([]const Try) = .empty;
    const Make = struct {
        a: Allocator,

        fn is(m: @This(), name: []const u8, label: []const u8, v: Value) Allocator.Error!Try {
            const when = try std.fmt.allocPrint(m.a, "{s}が {s} のとき", .{ try txt.clipped(m.a, label, SHOWN), try written(m.a, v) });
            return .{ .name = name, .value = v, .when = when };
        }

        fn turned(m: @This(), name: []const u8, label: []const u8, on: bool) Allocator.Error![]const Try {
            const when = try std.fmt.allocPrint(m.a, "{s}を{s}にしたとき", .{ try txt.clipped(m.a, label, SHOWN), if (on) "オフ" else "オン" });
            return m.a.dupe(Try, &.{.{ .name = name, .value = .{ .flag = !on }, .when = when }});
        }
    };
    const m: Make = .{ .a = a };
    for (shown.nodes) |node| {
        switch (node.part) {
            .step => |p| {
                var all: std.ArrayList(Try) = .empty;
                var i: usize = 0;
                while (i < STEPS) : (i += 1) {
                    const at = p.min + @as(f64, @floatFromInt(i));
                    if (at <= p.max) try all.append(a, try m.is(p.name, p.label, Value.num(at)));
                }
                try inputs.append(a, all.items);
            },
            .slider => |p| try inputs.append(a, try a.dupe(Try, &.{ try m.is(p.name, p.label, Value.num(p.min)), try m.is(p.name, p.label, Value.num(p.max)) })),
            .select, .segment, .choice => |p| {
                const all = try a.alloc(Try, @min(p.options.len, limits.TRIES));
                for (all, 0..) |*t, i| t.* = try m.is(p.name, p.label, p.options[i].value.value());
                try inputs.append(a, all);
            },
            .checklist => |p| {
                const all = try a.alloc(Value, p.options.len);
                for (p.options, all) |o, *v| v.* = o.value.value();
                const when = try std.fmt.allocPrint(a, "{s}を全部選んだとき", .{try txt.clipped(a, p.label, SHOWN)});
                if (try Value.listOf(a, all)) |v| try inputs.append(a, try a.dupe(Try, &.{.{ .name = p.name, .value = v, .when = when }}));
            },
            .checkbox => |p| try inputs.append(a, try m.turned(p.name, p.label, p.checked)),
            .play => |p| try inputs.append(a, try m.turned(p.name, p.label, p.on)),
            .sound => |p| try inputs.append(a, try m.turned(p.name, p.label, p.on)),
            .canvas => |p| {
                var presses: std.ArrayList(tree.Press) = .empty;
                try pressed(a, p.shapes, &presses);
                try pressesToTry(a, presses.items, p.label, state, &inputs);
            },
            .scene => |p| {
                var presses: std.ArrayList(tree.Press) = .empty;
                for (p.solids) |s| if (s.press) |x| try presses.append(a, x);
                try pressesToTry(a, presses.items, p.label, state, &inputs);
            },
            else => {},
        }
    }
    var out: std.ArrayList(Try) = .empty;
    var round: usize = 0;
    while (out.items.len < limits.TRIES) : (round += 1) {
        const before = out.items.len;
        for (inputs.items) |i| {
            if (round < i.len) try out.append(a, i[round]);
        }
        if (out.items.len == before) break;
    }
    return out.items[0..@min(out.items.len, limits.TRIES)];
}

/// The presses of the shapes, those in groups too.
fn pressed(a: Allocator, shapes: []const tree.Shape, out: *std.ArrayList(tree.Press)) Allocator.Error!void {
    for (shapes) |shape| {
        if (shape.press) |x| try out.append(a, x);
        if (shape.form == .group) try pressed(a, shape.form.group.shapes, out);
    }
}

/// What the presses of one drawing set, by state.
fn pressesToTry(a: Allocator, presses: []const tree.Press, label: []const u8, state: *const State, out: *std.ArrayList([]const Try)) Allocator.Error!void {
    var seen: std.StringHashMapUnmanaged(void) = .empty;
    var by: std.array_hash_map.String(std.ArrayList(Try)) = .empty;
    for (presses) |press| {
        const v = press.value.value();
        const shown = try written(a, v);
        const got = try by.getOrPut(a, press.name);
        if (!got.found_existing) got.value_ptr.* = .empty;
        const list = got.value_ptr;
        if (list.items.len >= limits.TRIES) continue;
        // A state's name has no "\n".
        const key = try std.fmt.allocPrint(a, "{s}\n{s}", .{ press.name, shown });
        if ((try seen.getOrPut(a, key)).found_existing) continue;
        var after: State = .{ .a = a, .slots = state.slots, .sets = try a.dupe(@TypeOf(state.sets[0]), state.sets) };
        after.press(press.name, v) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        const now = after.get(press.name) orelse continue;
        try list.append(a, .{
            .name = press.name,
            .value = now,
            .when = try std.fmt.allocPrint(a, "{s}の {s} を押したとき", .{ try txt.clipped(a, label, SHOWN), shown }),
        });
    }
    const names = try a.dupe([]const u8, by.keys());
    std.sort.block([]const u8, names, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    for (names) |n| try out.append(a, by.get(n).?.items);
}

/// A value as a message has it.
fn written(a: Allocator, v: Value) Allocator.Error![]const u8 {
    return switch (v) {
        .text => |t| txt.clipped(a, t, SHOWN),
        .number => |n| number_.display(a, n),
        .flag => |b| if (b) "true" else "false",
        else => "—",
    };
}
