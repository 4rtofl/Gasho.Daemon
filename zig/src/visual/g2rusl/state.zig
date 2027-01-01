// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The person's values (g2rusl/src/state.rs): what they have set of a text's states. It outlives a calculation, so an
//! app may write it down as JSON and read it back (`Program.restore`); what is read back is not trusted.
//!
//! A State keeps its values in the allocator it is made with (an arena): what `set`, `press` and the calculation give it
//! is copied there.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const limits = @import("limits.zig");
const txt = @import("text.zig");
const value_ = @import("value.zig");
const Value = value_.Value;
const Span = @import("syntax.zig").Span;

/// A state of a text.
pub const Slot = struct {
    name: []const u8,
    /// Its first value's place in the text.
    at: Span,
    /// The value it has before the person sets it.
    first: Value,
    /// Of a Slider's or a Step's, as they are written.
    least: ?f64,
    most: ?f64,
    /// A Choice of texts sets it: 「その他」 is one of its values.
    other: bool,
};

const Set = struct {
    value: Value,
    /// The person wrote it for 「その他」.
    other: bool = false,
    /// The text's own first value, fitted to what there is: the person has not set it.
    fitted: bool = false,
};

/// Why a value is not set.
pub const Refused = enum {
    /// The text has no state of this name.
    unknown,
    /// The state's values are of another kind (a number state takes a text that is a number).
    kind,
    /// It is over STATE_TEXT or SEQUENCE.
    too_long,

    pub fn message(r: Refused) []const u8 {
        return switch (r) {
            .unknown => "この名前の値はありません。",
            .kind => "値の種類が違います。",
            .too_long => "値が長すぎます。",
        };
    }
};

pub const Error = error{ Unknown, Kind, TooLong, OutOfMemory };

pub fn refusedOf(e: Error) ?Refused {
    return switch (e) {
        error.Unknown => .unknown,
        error.Kind => .kind,
        error.TooLong => .too_long,
        error.OutOfMemory => null,
    };
}

fn short(text: []const u8) Error!void {
    if (text.len > limits.STATE_TEXT) return error.TooLong;
}

/// str::parse::<f64> takes no underscores and no hexadecimal, which Zig's does.
fn parseNumber(t: []const u8) ?f64 {
    for (t) |c| if (c == '_' or c == 'x' or c == 'X') return null;
    return std.fmt.parseFloat(f64, t) catch null;
}

/// `value` as this state has it.
fn takeValue(slot: *const Slot, v: Value) Error!Value {
    switch (slot.first) {
        .number => {
            if (v == .number) return Value.num(v.number);
            // As it is typed in a field.
            if (v == .text) {
                const n = parseNumber(txt.trim(v.text)) orelse return error.Kind;
                return if (std.math.isFinite(n)) Value.num(n) else error.Kind;
            }
        },
        .text => if (v == .text) {
            try short(v.text);
            return v;
        },
        .none => {
            if (v == .text) {
                try short(v.text);
                return v;
            }
            if (v == .flag or v == .number) return v;
        },
        .flag => if (v == .flag) return v,
        .list => if (v == .list) {
            if (v.list.items.len > limits.SEQUENCE) return error.TooLong;
            var length: usize = 0;
            for (v.list.items) |item| {
                switch (item) {
                    .text => |t| length += t.len,
                    .number, .flag => {},
                    else => return error.Kind,
                }
            }
            if (length > limits.STATE_TEXT) return error.TooLong;
            return v;
        },
        .record => {},
    }
    return error.Kind;
}

/// The values the person has set; the others are the text's first ones.
pub const State = struct {
    a: Allocator,
    slots: []const Slot,
    /// By slot.
    sets: []?Set,

    pub fn init(a: Allocator, slots: []const Slot) Allocator.Error!State {
        const sets = try a.alloc(?Set, slots.len);
        @memset(sets, null);
        return .{ .a = a, .slots = slots, .sets = sets };
    }

    /// What of `saved` (a State as JSON) is of these states; the rest is as it was first.
    pub fn read(a: Allocator, slots: []const Slot, saved: json.Value) Allocator.Error!State {
        var state = try State.init(a, slots);
        for (slots, 0..) |*s, i| {
            const found = saved.get(s.name) orelse continue;
            const other = found.get("other");
            const v = try plain(a, other orelse found) orelse continue;
            if (other != null and !(s.other and v == .text)) continue;
            // A saved text is no number: only what is typed is read as one.
            if (s.first == .number and v != .number) continue;
            const taken = takeValue(s, v) catch continue;
            if (taken.asNumber()) |n| {
                if (s.least) |l| if (n < l) continue;
                if (s.most) |m| if (n > m) continue;
            }
            state.sets[i] = .{ .value = taken, .other = other != null };
        }
        return state;
    }

    fn slotOf(st: *const State, name: []const u8) Error!usize {
        for (st.slots, 0..) |s, i| if (std.mem.eql(u8, s.name, name)) return i;
        return error.Unknown;
    }

    pub fn value(st: *const State, slot: usize) Value {
        return if (st.sets[slot]) |s| s.value else st.slots[slot].first;
    }

    /// Whether the person has set it.
    pub fn isSet(st: *const State, slot: usize) bool {
        return if (st.sets[slot]) |s| !s.fitted else false;
    }

    pub fn isOther(st: *const State, slot: usize) bool {
        return if (st.sets[slot]) |s| s.other else false;
    }

    pub fn unset(st: *State, slot: usize) void {
        st.sets[slot] = null;
    }

    pub fn put(st: *State, slot: usize, v: Value) Allocator.Error!void {
        st.sets[slot] = .{ .value = try v.copy(st.a) };
    }

    /// Changes a value to one there is: whether the person has set it stays as it is.
    pub fn fit(st: *State, slot: usize, v: Value) Allocator.Error!void {
        const fitted = !st.isSet(slot);
        st.sets[slot] = .{ .value = try v.copy(st.a), .fitted = fitted };
    }

    /// Puts back the text's own values: they are fitted to what there is each time.
    pub fn unfit(st: *State) void {
        for (st.sets) |*s| {
            if (s.* != null and s.*.?.fitted) s.* = null;
        }
    }

    /// The value of a state now.
    pub fn get(st: *const State, name: []const u8) ?Value {
        const i = st.slotOf(name) catch return null;
        return st.value(i);
    }

    /// Sets a state as an input does.
    pub fn set(st: *State, name: []const u8, v: Value) Error!void {
        const slot = try st.slotOf(name);
        const taken = try takeValue(&st.slots[slot], v);
        try st.put(slot, taken);
    }

    /// Sets a Choice's state to what the person wrote for 「その他」 (empty while they have not written).
    pub fn setOther(st: *State, name: []const u8, text: []const u8) Error!void {
        const slot = try st.slotOf(name);
        if (!st.slots[slot].other) return error.Kind;
        try short(text);
        st.sets[slot] = .{ .value = .{ .text = try st.a.dupe(u8, text) }, .other = true };
    }

    /// Presses a shape or a solid (its `Press`): a list takes the value in or out, a flag turns, and others take it.
    pub fn press(st: *State, name: []const u8, v: Value) Error!void {
        const slot = try st.slotOf(name);
        const now = st.value(slot);
        var next = v;
        if (now == .flag) {
            next = .{ .flag = !now.flag };
        } else if (now == .list) {
            var items: std.ArrayList(Value) = .empty;
            for (now.list.items) |i| if (!i.eql(v)) try items.append(st.a, i);
            if (items.items.len == now.list.items.len) try items.append(st.a, v);
            next = try Value.listOf(st.a, items.items) orelse return error.Kind;
        }
        try st.set(name, next);
    }

    /// Sets every state to its first value.
    pub fn reset(st: *State) void {
        @memset(st.sets, null);
    }

    /// The values the person has set, by name; one written for 「その他」 is `{"other": text}`.
    pub fn toJson(st: *const State, a: Allocator) Allocator.Error!json.Value {
        var out: json.Object = .empty;
        for (st.slots, st.sets) |s, set_| {
            const x = set_ orelse continue;
            if (x.fitted) continue;
            var v = try jsonOf(a, x.value);
            if (x.other) {
                var o: json.Object = .empty;
                try o.put(a, "other", v);
                v = .{ .object = o };
            }
            try out.put(a, s.name, v);
        }
        return .{ .object = out };
    }
};

fn jsonOf(a: Allocator, v: Value) Allocator.Error!json.Value {
    return switch (v) {
        .flag => |b| .{ .bool = b },
        .number => |n| value_.numberJson(n),
        .text => |t| .{ .string = t },
        .list => |l| blk: {
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(a, l.items.len);
            for (l.items) |i| out.appendAssumeCapacity(try jsonOf(a, i));
            break :blk .{ .array = out };
        },
        .none, .record => .null,
    };
}

fn one(a: Allocator, j: json.Value) Allocator.Error!?Value {
    switch (j) {
        .bool => |b| return .{ .flag = b },
        .int, .uint, .float => {
            const n = j.asFloat() orelse return null;
            return if (std.math.isFinite(n)) Value.num(n) else null;
        },
        .string => |t| return .{ .text = try a.dupe(u8, t) },
        else => return null,
    }
}

/// A value of one thing, or a list of them: all that a state the person sets is.
fn plain(a: Allocator, j: json.Value) Allocator.Error!?Value {
    if (j != .array) return one(a, j);
    const out = try a.alloc(Value, j.array.items.len);
    for (j.array.items, out) |i, *o| o.* = try one(a, i) orelse return null;
    return Value.listOf(a, out);
}
