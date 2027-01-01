// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The values of a text (g2rusl/src/value.rs). A number is always finite: what has no answer is `.none`. Texts, lists
//! and records are shared and never changed; whoever made them owns the memory (an arena).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const catalog = @import("catalog.zig");
const limits = @import("limits.zig");

pub const Field = struct { name: []const u8, value: Value };

/// Values in order. It knows how deep it is nested.
pub const List = struct {
    items: []const Value,
    depth: u8,
};

/// Values by name, in the order they are written.
pub const Record = struct {
    fields: []const Field,
    depth: u8,

    pub fn get(r: *const Record, name: []const u8) ?Value {
        for (r.fields) |f| if (std.mem.eql(u8, f.name, name)) return f.value;
        return null;
    }
};

fn depthOver(comptime T: type, values: []const T) ?u8 {
    var most: u8 = 0;
    for (values) |v| most = @max(most, (if (T == Value) v else v.value).depth());
    if (most >= limits.VALUE_DEPTH) return null;
    return most + 1;
}

pub const Value = union(enum) {
    /// Nothing there.
    none,
    flag: bool,
    number: f64,
    text: []const u8,
    list: *const List,
    record: *const Record,

    /// A number, or none when it is not finite.
    pub fn num(n: f64) Value {
        // -0 is 0: it is written so.
        return if (std.math.isFinite(n)) .{ .number = n + 0.0 } else .none;
    }

    pub fn str(t: []const u8) Value {
        return .{ .text = t };
    }

    /// A list of `values` (which it keeps), unless it is nested deeper than VALUE_DEPTH.
    pub fn listOf(a: Allocator, values: []const Value) Allocator.Error!?Value {
        const d = depthOver(Value, values) orelse return null;
        const l = try a.create(List);
        l.* = .{ .items = values, .depth = d };
        return .{ .list = l };
    }

    /// A record, unless it is nested too deep. Of a name written twice, the later value is taken.
    pub fn recordOf(a: Allocator, fields: []const Field) Allocator.Error!?Value {
        var kept: std.ArrayList(Field) = .empty;
        try kept.ensureTotalCapacity(a, fields.len);
        next: for (fields) |f| {
            for (kept.items) |*k| {
                if (std.mem.eql(u8, k.name, f.name)) {
                    k.value = f.value;
                    continue :next;
                }
            }
            kept.appendAssumeCapacity(f);
        }
        const d = depthOver(Field, kept.items) orelse return null;
        const r = try a.create(Record);
        r.* = .{ .fields = kept.items, .depth = d };
        return .{ .record = r };
    }

    pub fn depth(v: Value) u8 {
        return switch (v) {
            .list => |l| l.depth,
            .record => |r| r.depth,
            else => 0,
        };
    }

    pub fn asNumber(v: Value) ?f64 {
        return switch (v) {
            .number => |n| n,
            else => null,
        };
    }

    pub fn asText(v: Value) ?[]const u8 {
        return switch (v) {
            .text => |t| t,
            else => null,
        };
    }

    pub fn asList(v: Value) ?[]const Value {
        return switch (v) {
            .list => |l| l.items,
            else => null,
        };
    }

    pub fn items(v: Value) []const Value {
        return v.asList() orelse &.{};
    }

    /// Whether it is of the kind a part takes; one that takes anything takes nothing too.
    pub fn is(v: Value, takes: catalog.Takes) bool {
        return switch (takes) {
            .number => v == .number,
            .text => v == .text,
            .flag => v == .flag,
            .list => v == .list,
            .record => v == .record,
            else => true,
        };
    }

    /// Whether a condition holds.
    pub fn holds(v: Value) bool {
        return switch (v) {
            .none => false,
            .flag => |b| b,
            .number => |n| n != 0,
            .text => |t| t.len > 0,
            .list => |l| l.items.len > 0,
            .record => true,
        };
    }

    pub fn scalar(v: Value) Scalar {
        return switch (v) {
            .flag => |b| .{ .flag = b },
            .number => |n| .{ .number = n },
            .text => |t| .{ .text = t },
            .none, .list, .record => .none,
        };
    }

    pub fn eql(a: Value, b: Value) bool {
        if (std.meta.activeTag(a) != std.meta.activeTag(b)) return false;
        return switch (a) {
            .none => true,
            .flag => |x| x == b.flag,
            .number => |x| x == b.number,
            .text => |x| std.mem.eql(u8, x, b.text),
            .list => |x| x == b.list or (x.items.len == b.list.items.len and for (x.items, b.list.items) |i, j| {
                if (!i.eql(j)) break false;
            } else true),
            .record => |x| x == b.record or (x.fields.len == b.record.fields.len and for (x.fields, b.record.fields) |i, j| {
                if (!std.mem.eql(u8, i.name, j.name) or !i.value.eql(j.value)) break false;
            } else true),
        };
    }

    /// A copy with its texts in `a`. Lists and records inside a list are the text's own (only a first value has them,
    /// and it lives as long as its program), so they are not copied.
    pub fn copy(v: Value, a: Allocator) Allocator.Error!Value {
        return switch (v) {
            .text => |t| .{ .text = try a.dupe(u8, t) },
            .list => |l| blk: {
                const out = try a.alloc(Value, l.items.len);
                for (l.items, out) |i, *o| o.* = switch (i) {
                    .text => |t| .{ .text = try a.dupe(u8, t) },
                    else => i,
                };
                const made = try a.create(List);
                made.* = .{ .items = out, .depth = l.depth };
                break :blk .{ .list = made };
            },
            else => v,
        };
    }
};

/// A value of one thing: what an option, a shape or a point of a plot holds.
pub const Scalar = union(enum) {
    none,
    flag: bool,
    number: f64,
    text: []const u8,

    pub fn eql(a: Scalar, b: Scalar) bool {
        if (std.meta.activeTag(a) != std.meta.activeTag(b)) return false;
        return switch (a) {
            .none => true,
            .flag => |x| x == b.flag,
            .number => |x| x == b.number,
            .text => |x| std.mem.eql(u8, x, b.text),
        };
    }

    pub fn value(s: Scalar) Value {
        return switch (s) {
            .none => .none,
            .flag => |b| .{ .flag = b },
            .number => |n| Value.num(n),
            .text => |t| .{ .text = t },
        };
    }

    pub fn toJson(s: Scalar, a: Allocator) Allocator.Error!json.Value {
        _ = a;
        return switch (s) {
            .none => .null,
            .flag => |b| .{ .bool = b },
            .number => |n| numberJson(n),
            .text => |t| .{ .string = t },
        };
    }
};

/// A number as JSON has it: 3 and not 3.0.
pub fn numberJson(n: f64) json.Value {
    if (@trunc(n) == n and @abs(n) < 9e15) return .{ .int = @intFromFloat(n) };
    return if (std.math.isFinite(n)) .{ .float = n } else .null;
}
