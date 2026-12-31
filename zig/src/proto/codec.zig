// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reads and writes the types of generated.zig as serde does the Rust ones (protocol/src/generated.rs). The shapes:
//! - struct: its fields, in the order they are written. `json_keys` (when the names differ from the Zig ones),
//!   `deny_unknown` (a field not known fails), `null_written` (`?T` fields written as `null` rather than left out),
//!   `skip_empty` (maps that are empty when absent, and not written when empty).
//! - `?T`: absent or `null` reads as null, and null is not written.
//! - `??T`: absent is null, `null` is `@as(?T, null)` (written as `null`).
//! - `?json.Value`: absent is null, `null` is a value.
//! - enum: its names are the strings; `unrecognized` takes any other string and is never written.
//! - union(enum): `tag_key` (the variant's name is the tag), with `content_key` when the payload is beside the tag
//!   instead of merged with it; `deny_unknown` as above; `unrecognized` takes a tag not known. `untagged`: the first
//!   variant that reads.
//!
//! What is read points into the Value it was read from and into the arena.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const int = @import("int.zig");

/// The value does not read as the type (`why` says how, in serde's words but without the place in the text).
pub const ReadError = error{ Invalid, OutOfMemory };
/// `unrecognized` was to be written.
pub const WriteError = error{ Unrecognized, OutOfMemory };

const StringMap = std.array_hash_map.String;

const Reader = struct {
    arena: Allocator,
    /// Null while only trying (no message is made).
    why: ?*Why,

    fn fail(r: Reader, comptime fmt: []const u8, args: anytype) ReadError {
        const why = r.why orelse return error.Invalid;
        why.text = try std.fmt.allocPrint(r.arena, fmt, args);
        return error.Invalid;
    }

    fn wrongType(r: Reader, v: json.Value, comptime expected: []const u8) ReadError {
        return switch (v) {
            .null => r.fail("invalid type: null, expected " ++ expected, .{}),
            .bool => |b| r.fail("invalid type: boolean `{}`, expected " ++ expected, .{b}),
            .int => |i| r.fail("invalid type: integer `{d}`, expected " ++ expected, .{i}),
            .uint => |u| r.fail("invalid type: integer `{d}`, expected " ++ expected, .{u}),
            .float => |f| r.fail("invalid type: floating point `{d}`, expected " ++ expected, .{f}),
            .string => |s| r.fail("invalid type: string \"{s}\", expected " ++ expected, .{s}),
            .array => r.fail("invalid type: sequence, expected " ++ expected, .{}),
            .object => r.fail("invalid type: map, expected " ++ expected, .{}),
        };
    }

    fn read(r: Reader, comptime T: type, v: json.Value) ReadError!T {
        if (T == json.Value) return v;
        if (T == json.Object) return switch (v) {
            .object => |o| o,
            else => r.wrongType(v, "a map"),
        };
        if (T == []const u8) return switch (v) {
            .string => |s| s,
            else => r.wrongType(v, "a string"),
        };
        if (T == StringMap([]const u8)) {
            if (v != .object) return r.wrongType(v, "a map");
            var out: StringMap([]const u8) = .empty;
            try out.ensureTotalCapacity(r.arena, v.object.count());
            for (v.object.keys(), v.object.values()) |k, item| out.putAssumeCapacity(k, try r.read([]const u8, item));
            return out;
        }
        switch (@typeInfo(T)) {
            .bool => return switch (v) {
                .bool => |b| b,
                else => r.wrongType(v, "a boolean"),
            },
            .int => {
                comptime std.debug.assert(T == int.Int);
                return switch (v) {
                    .int => |i| i,
                    .uint, .float => int.fromJson(v) orelse r.fail("{d} is out of the range of i64", .{json.Value.asFloat(v).?}),
                    else => r.wrongType(v, "an integer (a finite number is rounded)"),
                };
            },
            .float => return json.Value.asFloat(v) orelse r.wrongType(v, "f64"),
            .optional => |o| {
                if (v == .null) {
                    if (o.child == json.Value) return @as(T, v);
                    return null;
                }
                return try r.read(o.child, v);
            },
            .pointer => |p| {
                comptime std.debug.assert(p.size == .slice);
                if (v != .array) return r.wrongType(v, "a sequence");
                const out = try r.arena.alloc(p.child, v.array.items.len);
                for (out, v.array.items) |*to, item| to.* = try r.read(p.child, item);
                return out;
            },
            .array => |a| {
                if (v != .array) return r.wrongType(v, "an array");
                if (v.array.items.len != a.len) return r.fail("invalid length {d}, expected an array of length {d}", .{ v.array.items.len, a.len });
                var out: T = undefined;
                for (&out, v.array.items) |*to, item| to.* = try r.read(a.child, item);
                return out;
            },
            .@"enum" => {
                if (v != .string) return r.wrongType(v, "a string");
                if (std.meta.stringToEnum(T, v.string)) |e| return e;
                if (@hasField(T, "unrecognized")) return .unrecognized;
                return r.fail("unknown variant `{s}`", .{v.string});
            },
            .@"struct" => |s| {
                if (s.is_tuple) {
                    if (v != .array) return r.wrongType(v, "a tuple");
                    if (v.array.items.len != s.field_names.len) return r.fail("invalid length {d}, expected a tuple of size {d}", .{ v.array.items.len, s.field_names.len });
                    var out: T = undefined;
                    inline for (s.field_names, s.field_types, 0..) |name, F, i| @field(out, name) = try r.read(F, v.array.items[i]);
                    return out;
                }
                // serde's derived structs also take an array of the fields in order.
                if (v == .array) return r.positional(T, v.array.items);
                if (v != .object) return r.wrongType(v, "a map");
                return r.fields(T, v.object, null);
            },
            .@"union" => return r.readUnion(T, v),
            else => @compileError("the protocol has no " ++ @typeName(T)),
        }
    }

    /// The fields of the struct T from `o`. `skip` is the tag's key, which is no field.
    fn fields(r: Reader, comptime T: type, o: json.Object, comptime skip: ?[]const u8) ReadError!T {
        @setEvalBranchQuota(20_000);
        const s = @typeInfo(T).@"struct";
        const keys = comptime keysOf(T);
        if (@hasDecl(T, "deny_unknown")) {
            next: for (o.keys()) |k| {
                if (skip) |tag| if (std.mem.eql(u8, k, tag)) continue;
                for (keys) |known| if (std.mem.eql(u8, k, known)) continue :next;
                return r.fail("unknown field `{s}`", .{k});
            }
        }
        var out: T = undefined;
        inline for (s.field_names, s.field_types, 0..) |name, F, i| {
            if (o.get(keys[i])) |item| {
                if (comptime isNullable(F)) {
                    const Child = @typeInfo(F).optional.child;
                    @field(out, name) = @as(Child, try r.read(Child, item));
                } else {
                    @field(out, name) = try r.read(F, item);
                }
            } else if (@typeInfo(F) == .optional) {
                @field(out, name) = null;
            } else if (comptime listed(T, "skip_empty", name)) {
                @field(out, name) = .empty;
            } else {
                return r.fail("missing field `{s}`", .{keys[i]});
            }
        }
        return out;
    }

    fn positional(r: Reader, comptime T: type, items: []const json.Value) ReadError!T {
        @setEvalBranchQuota(20_000);
        const s = @typeInfo(T).@"struct";
        if (items.len > s.field_names.len) return r.fail("invalid length {d}, expected fewer elements in array", .{items.len});
        var out: T = undefined;
        inline for (s.field_names, s.field_types, 0..) |name, F, i| {
            if (i < items.len) {
                if (comptime isNullable(F)) {
                    const Child = @typeInfo(F).optional.child;
                    @field(out, name) = @as(Child, try r.read(Child, items[i]));
                } else {
                    @field(out, name) = try r.read(F, items[i]);
                }
            } else if (@typeInfo(F) == .optional and !comptime listed(T, "null_written", name)) {
                @field(out, name) = null;
            } else if (comptime listed(T, "skip_empty", name)) {
                @field(out, name) = .empty;
            } else {
                return r.fail("invalid length {d}, expected struct {s}", .{ items.len, shortName(T) });
            }
        }
        return out;
    }

    fn readUnion(r: Reader, comptime T: type, v: json.Value) ReadError!T {
        @setEvalBranchQuota(100_000);
        const u = @typeInfo(T).@"union";
        if (@hasDecl(T, "untagged")) {
            const quiet: Reader = .{ .arena = r.arena, .why = null };
            inline for (u.field_names, u.field_types) |name, F| {
                if (quiet.read(F, v)) |x| {
                    return @unionInit(T, name, x);
                } else |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Invalid => {},
                }
            }
            return r.fail("data did not match any variant of untagged enum " ++ shortName(T), .{});
        }
        const tag_key: []const u8 = T.tag_key;
        if (v != .object) return r.wrongType(v, "internally tagged enum " ++ shortName(T));
        const o = v.object;
        const tag_value = o.get(tag_key) orelse return r.fail("missing field `{s}`", .{tag_key});
        if (tag_value != .string) return r.wrongType(tag_value, "variant identifier");
        const tag = std.meta.stringToEnum(std.meta.Tag(T), tag_value.string) orelse blk: {
            if (@hasField(T, "unrecognized")) break :blk @field(std.meta.Tag(T), "unrecognized");
            return r.fail("unknown variant `{s}`", .{tag_value.string});
        };
        switch (tag) {
            inline else => |t| {
                const name = @tagName(t);
                const F = @FieldType(T, name);
                if (@hasDecl(T, "content_key")) {
                    const content = o.get(T.content_key);
                    if (F == void) {
                        // A variant with no payload takes no content, or null.
                        if (content) |c| if (c != .null) return r.wrongType(c, "unit variant");
                        return @unionInit(T, name, {});
                    }
                    const c = content orelse return r.fail("missing field `{s}`", .{@as([]const u8, T.content_key)});
                    return @unionInit(T, name, try r.read(F, c));
                }
                // A variant with no fields takes whatever else there is.
                if (F == void) return @unionInit(T, name, {});
                return @unionInit(T, name, try r.fields(F, o, T.tag_key));
            },
        }
    }
};

fn shortName(comptime T: type) []const u8 {
    const full = @typeName(T);
    const dot = std.mem.lastIndexOfScalar(u8, full, '.') orelse return full;
    return full[dot + 1 ..];
}

/// `??T`: a field that may be `null` and may be absent, and the two say different things.
fn isNullable(comptime F: type) bool {
    return @typeInfo(F) == .optional and @typeInfo(@typeInfo(F).optional.child) == .optional;
}

fn keysOf(comptime T: type) []const []const u8 {
    if (@hasDecl(T, "json_keys")) return &T.json_keys;
    const names = @typeInfo(T).@"struct".field_names;
    var out: [names.len][]const u8 = undefined;
    for (&out, names) |*k, n| k.* = n;
    const final = out;
    return &final;
}

/// Whether T's declaration `list` names the field.
fn listed(comptime T: type, comptime list: []const u8, comptime field: []const u8) bool {
    if (!@hasDecl(T, list)) return false;
    for (@field(T, list)) |f| if (std.mem.eql(u8, f, field)) return true;
    return false;
}

/// `v` as a T. The strings and objects of the result point into `v`.
pub fn fromJson(comptime T: type, arena: Allocator, v: json.Value) ReadError!T {
    var why: Why = .{};
    return fromJsonWhy(T, arena, v, &why);
}

pub fn fromJsonWhy(comptime T: type, arena: Allocator, v: json.Value, why: *Why) ReadError!T {
    const r: Reader = .{ .arena = arena, .why = why };
    return r.read(T, v);
}

/// The JSON text `text` as a T; all of the result is in the arena (`text` may go).
pub fn parse(comptime T: type, arena: Allocator, text: []const u8) ReadError!T {
    var why: Why = .{};
    return parseWhy(T, arena, text, &why);
}

pub fn parseWhy(comptime T: type, arena: Allocator, text: []const u8, why: *Why) ReadError!T {
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(arena, try arena.dupe(u8, text), &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => {
            why.text = try std.fmt.allocPrint(arena, "{f}", .{diag});
            return error.Invalid;
        },
    };
    return fromJsonWhy(T, arena, v, why);
}

/// `x` as a Value, with the keys in the order serde writes them. Its strings are those of `x`.
pub fn toJson(arena: Allocator, x: anytype) WriteError!json.Value {
    const T = @TypeOf(x);
    if (T == json.Value) return x;
    if (T == json.Object) return .{ .object = x };
    if (T == []const u8) return .{ .string = x };
    if (T == StringMap([]const u8)) {
        var out: json.Object = .empty;
        try out.ensureTotalCapacity(arena, x.count());
        for (x.keys(), x.values()) |k, item| out.putAssumeCapacity(k, .{ .string = item });
        return .{ .object = out };
    }
    switch (@typeInfo(T)) {
        .bool => return .{ .bool = x },
        .int => return .{ .int = x },
        .float => return .{ .float = x },
        .optional => return if (x) |some| try toJson(arena, some) else .null,
        .pointer, .array => {
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(arena, x.len);
            for (x) |item| out.appendAssumeCapacity(try toJson(arena, item));
            return .{ .array = out };
        },
        .@"enum" => {
            if (@hasField(T, "unrecognized")) {
                if (x == .unrecognized) return error.Unrecognized;
            }
            return .{ .string = @tagName(x) };
        },
        .@"struct" => |s| {
            if (s.is_tuple) {
                var out: json.Array = .empty;
                try out.ensureTotalCapacity(arena, s.field_names.len);
                inline for (s.field_names) |name| out.appendAssumeCapacity(try toJson(arena, @field(x, name)));
                return .{ .array = out };
            }
            var out: json.Object = .empty;
            try putFields(arena, &out, x);
            return .{ .object = out };
        },
        .@"union" => return unionToJson(arena, x),
        else => @compileError("the protocol has no " ++ @typeName(T)),
    }
}

fn putFields(arena: Allocator, out: *json.Object, x: anytype) WriteError!void {
    @setEvalBranchQuota(20_000);
    const T = @TypeOf(x);
    const s = @typeInfo(T).@"struct";
    const keys = comptime keysOf(T);
    inline for (s.field_names, s.field_types, 0..) |name, F, i| {
        const value = @field(x, name);
        if (@typeInfo(F) == .optional) {
            if (value) |some| {
                try out.put(arena, keys[i], try toJson(arena, some));
            } else if (comptime listed(T, "null_written", name)) {
                try out.put(arena, keys[i], .null);
            }
        } else if (comptime listed(T, "skip_empty", name)) {
            if (value.count() > 0) try out.put(arena, keys[i], try toJson(arena, value));
        } else {
            try out.put(arena, keys[i], try toJson(arena, value));
        }
    }
}

fn unionToJson(arena: Allocator, x: anytype) WriteError!json.Value {
    @setEvalBranchQuota(100_000);
    const T = @TypeOf(x);
    if (@hasDecl(T, "untagged")) {
        switch (x) {
            inline else => |payload| return toJson(arena, payload),
        }
    }
    if (@hasField(T, "unrecognized")) {
        if (x == .unrecognized) return error.Unrecognized;
    }
    var out: json.Object = .empty;
    switch (x) {
        inline else => |payload, t| {
            try out.put(arena, T.tag_key, .{ .string = @tagName(t) });
            if (@TypeOf(payload) != void) {
                if (@hasDecl(T, "content_key")) {
                    try out.put(arena, T.content_key, try toJson(arena, payload));
                } else {
                    try putFields(arena, &out, payload);
                }
            }
        },
    }
    return .{ .object = out };
}

/// The JSON text of `x`, byte for byte as `serde_json::to_string`.
pub fn stringify(arena: Allocator, x: anytype) WriteError![]u8 {
    return json.stringifyAlloc(arena, try toJson(arena, x));
}

/// For the `toJson` methods of the generated types, which `json.from` calls: writing `unrecognized` is a bug there
/// (serde fails too). What may hold a value from outside goes through `toJson` or `stringify` above.
pub fn mustToJson(arena: Allocator, x: anytype) Allocator.Error!json.Value {
    return toJson(arena, x) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Unrecognized => @panic("an unrecognized value of the protocol cannot be written"),
    };
}
