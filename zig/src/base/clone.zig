// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A deep copy of a value of plain types (the protocol's): structs, optionals, slices, unions, arrays. A JSON value
//! and a map are copied too.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("json.zig");

/// `x` with everything it points to copied into `a`.
pub fn clone(a: Allocator, x: anytype) Allocator.Error!@TypeOf(x) {
    const T = @TypeOf(x);
    if (T == json.Value) return cloneJson(a, x);
    switch (@typeInfo(T)) {
        .bool, .int, .float, .@"enum", .void => return x,
        .optional => return if (x) |v| try clone(a, v) else null,
        .pointer => |p| {
            if (p.size != .slice) @compileError("clone: " ++ @typeName(T));
            const out = try a.alloc(p.child, x.len);
            for (x, out) |v, *o| o.* = try clone(a, v);
            return out;
        },
        .array => {
            var out: T = undefined;
            for (x, &out) |v, *o| o.* = try clone(a, v);
            return out;
        },
        .@"struct" => |s| {
            if (@hasDecl(T, "keys") and @hasDecl(T, "values")) {
                // std.array_hash_map.String
                var out: T = .empty;
                try out.ensureTotalCapacity(a, x.count());
                for (x.keys(), x.values()) |k, v| out.putAssumeCapacity(try a.dupe(u8, k), try clone(a, v));
                return out;
            }
            var out: T = undefined;
            inline for (s.field_names) |name| @field(out, name) = try clone(a, @field(x, name));
            return out;
        },
        .@"union" => {
            switch (x) {
                inline else => |v, tag| return @unionInit(T, @tagName(tag), try clone(a, v)),
            }
        },
        else => @compileError("clone: " ++ @typeName(T)),
    }
}

fn cloneJson(a: Allocator, v: json.Value) Allocator.Error!json.Value {
    switch (v) {
        .string => |s| return .{ .string = try a.dupe(u8, s) },
        .array => |arr| {
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(a, arr.items.len);
            for (arr.items) |i| out.appendAssumeCapacity(try cloneJson(a, i));
            return .{ .array = out };
        },
        .object => |o| {
            var out: json.Object = .empty;
            try out.ensureTotalCapacity(a, o.count());
            for (o.keys(), o.values()) |k, i| out.putAssumeCapacity(try a.dupe(u8, k), try cloneJson(a, i));
            return .{ .object = out };
        },
        else => return v,
    }
}

test "a clone does not share memory with what it is of" {
    var one: std.heap.ArenaAllocator = .init(std.testing.allocator);
    var two: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer two.deinit();
    const S = struct { name: ?[]const u8, list: []const []const u8 };
    const x: S = .{ .name = try one.allocator().dupe(u8, "a"), .list = &.{try one.allocator().dupe(u8, "b")} };
    const y = try clone(two.allocator(), x);
    one.deinit();
    try std.testing.expectEqualStrings("a", y.name.?);
    try std.testing.expectEqualStrings("b", y.list[0]);
}
