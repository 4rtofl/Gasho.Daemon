// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! JSON as serde_json reads and writes it with preserve_order and float_roundtrip: the keys of an object keep their
//! order (a repeated key keeps its first place and takes its last value), an integer stays an integer, and a float
//! that is one is written with ".0" (zmij's form).
//!
//! All of a Value lives in the arena it was parsed or built into; nothing is freed one by one.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Writer = std.Io.Writer;

pub const Array = std.ArrayList(Value);
pub const Object = std.array_hash_map.String(Value);

pub const Value = union(enum) {
    null,
    bool: bool,
    /// Any integer that fits in i64.
    int: i64,
    /// Only an integer above maxInt(i64).
    uint: u64,
    float: f64,
    string: []const u8,
    array: Array,
    object: Object,

    /// The member `key` of an object; null for another kind of value or a missing key.
    pub fn get(v: Value, key: []const u8) ?Value {
        return switch (v) {
            .object => |o| o.get(key),
            else => null,
        };
    }

    pub fn asString(v: ?Value) ?[]const u8 {
        return switch (v orelse return null) {
            .string => |s| s,
            else => null,
        };
    }

    pub fn asBool(v: ?Value) ?bool {
        return switch (v orelse return null) {
            .bool => |b| b,
            else => null,
        };
    }

    /// serde_json's as_i64: integers only (not a float such as 1.0).
    pub fn asInt(v: ?Value) ?i64 {
        return switch (v orelse return null) {
            .int => |i| i,
            else => null,
        };
    }

    pub fn asU64(v: ?Value) ?u64 {
        return switch (v orelse return null) {
            .int => |i| if (i >= 0) @intCast(i) else null,
            .uint => |u| u,
            else => null,
        };
    }

    /// serde_json's as_f64: any number.
    pub fn asFloat(v: ?Value) ?f64 {
        return switch (v orelse return null) {
            .int => |i| @floatFromInt(i),
            .uint => |u| @floatFromInt(u),
            .float => |f| f,
            else => null,
        };
    }

    pub fn asArray(v: ?Value) ?[]const Value {
        return switch (v orelse return null) {
            .array => |a| a.items,
            else => null,
        };
    }

    pub fn asObject(v: ?Value) ?Object {
        return switch (v orelse return null) {
            .object => |o| o,
            else => null,
        };
    }

    pub fn isNull(v: Value) bool {
        return v == .null;
    }

    /// As serde_json's PartialEq: objects compare without their order; 1 and 1.0 differ.
    pub fn eql(a: Value, b: Value) bool {
        if (std.meta.activeTag(a) != std.meta.activeTag(b)) return false;
        return switch (a) {
            .null => true,
            .bool => |x| x == b.bool,
            .int => |x| x == b.int,
            .uint => |x| x == b.uint,
            .float => |x| x == b.float,
            .string => |x| std.mem.eql(u8, x, b.string),
            .array => |x| x.items.len == b.array.items.len and for (x.items, b.array.items) |i, j| {
                if (!i.eql(j)) break false;
            } else true,
            .object => |x| x.count() == b.object.count() and for (x.keys(), x.values()) |k, val| {
                const other = b.object.get(k) orelse break false;
                if (!val.eql(other)) break false;
            } else true,
        };
    }

    pub fn format(v: Value, w: *Writer) Writer.Error!void {
        try write(w, v);
    }
};

/// An empty object, to `put` into.
pub const empty_object: Value = .{ .object = .empty };

/// Sets `key` of the object `v` (which must be one), keeping the key's place when it is there.
pub fn put(arena: Allocator, v: *Value, key: []const u8, value: Value) Allocator.Error!void {
    try v.object.put(arena, key, value);
}

/// A Value from a Zig value, as `json!` builds one: bools, numbers, strings, optionals (null), enums (their names),
/// Values, tuples and slices (arrays), and structs (objects, in the order of their fields). A type with
/// `toJson(Allocator) !Value` gives its own. An optional field that is null is kept (as `json!` keeps it); leave it
/// out with `put` where serde would skip it.
///
/// `try json.from(arena, .{ .ok = false, .@"error" = why })`
pub fn from(arena: Allocator, x: anytype) Allocator.Error!Value {
    const T = @TypeOf(x);
    if (T == Value) return x;
    switch (@typeInfo(T)) {
        .null => return .null,
        .bool => return .{ .bool = x },
        .int, .comptime_int => {
            if (x > std.math.maxInt(i64)) return .{ .uint = @intCast(x) };
            return .{ .int = @intCast(x) };
        },
        .float, .comptime_float => return .{ .float = @floatCast(x) },
        .optional => return if (x) |v| try from(arena, v) else .null,
        .@"enum", .enum_literal => return .{ .string = @tagName(x) },
        .pointer => |p| {
            if (p.size == .slice) {
                if (p.child == u8) return .{ .string = x };
                var a: Array = .empty;
                try a.ensureTotalCapacity(arena, x.len);
                for (x) |item| a.appendAssumeCapacity(try from(arena, item));
                return .{ .array = a };
            }
            // A pointer to an array (a string literal included) or to a struct.
            const child = @typeInfo(p.child);
            if (child == .array) {
                const s: []const child.array.child = x;
                return from(arena, s);
            }
            return from(arena, x.*);
        },
        .array => return from(arena, @as([]const @typeInfo(T).array.child, &x)),
        .@"struct" => |s| {
            if (@hasDecl(T, "toJson")) return x.toJson(arena);
            if (s.is_tuple) {
                var a: Array = .empty;
                try a.ensureTotalCapacity(arena, s.field_names.len);
                inline for (s.field_names) |name| a.appendAssumeCapacity(try from(arena, @field(x, name)));
                return .{ .array = a };
            }
            var o: Object = .empty;
            try o.ensureTotalCapacity(arena, s.field_names.len);
            inline for (s.field_names) |name| o.putAssumeCapacity(name, try from(arena, @field(x, name)));
            return .{ .object = o };
        },
        .@"union" => {
            if (@hasDecl(T, "toJson")) return x.toJson(arena);
            @compileError("json.from cannot take " ++ @typeName(T));
        },
        else => @compileError("json.from cannot take " ++ @typeName(T)),
    }
}

// ---- writing --------------------------------------------------------------------------------------------------------

pub fn write(w: *Writer, v: Value) Writer.Error!void {
    switch (v) {
        .null => try w.writeAll("null"),
        .bool => |b| try w.writeAll(if (b) "true" else "false"),
        .int => |i| try w.print("{d}", .{i}),
        .uint => |u| try w.print("{d}", .{u}),
        .float => |f| try writeFloat(w, f),
        .string => |s| try writeString(w, s),
        .array => |a| {
            try w.writeByte('[');
            for (a.items, 0..) |item, i| {
                if (i > 0) try w.writeByte(',');
                try write(w, item);
            }
            try w.writeByte(']');
        },
        .object => |o| {
            try w.writeByte('{');
            for (o.keys(), o.values(), 0..) |k, item, i| {
                if (i > 0) try w.writeByte(',');
                try writeString(w, k);
                try w.writeByte(':');
                try write(w, item);
            }
            try w.writeByte('}');
        },
    }
}

/// to_string_pretty: two spaces, "key": value, {} and [] for empty ones.
pub fn writePretty(w: *Writer, v: Value) Writer.Error!void {
    try pretty(w, v, 0);
}

fn indent(w: *Writer, depth: usize) Writer.Error!void {
    for (0..depth) |_| try w.writeAll("  ");
}

fn pretty(w: *Writer, v: Value, depth: usize) Writer.Error!void {
    switch (v) {
        .array => |a| {
            if (a.items.len == 0) return w.writeAll("[]");
            try w.writeAll("[\n");
            for (a.items, 0..) |item, i| {
                if (i > 0) try w.writeAll(",\n");
                try indent(w, depth + 1);
                try pretty(w, item, depth + 1);
            }
            try w.writeByte('\n');
            try indent(w, depth);
            try w.writeByte(']');
        },
        .object => |o| {
            if (o.count() == 0) return w.writeAll("{}");
            try w.writeAll("{\n");
            for (o.keys(), o.values(), 0..) |k, item, i| {
                if (i > 0) try w.writeAll(",\n");
                try indent(w, depth + 1);
                try writeString(w, k);
                try w.writeAll(": ");
                try pretty(w, item, depth + 1);
            }
            try w.writeByte('\n');
            try indent(w, depth);
            try w.writeByte('}');
        },
        else => try write(w, v),
    }
}

/// A JSON string. Text that is not UTF-8 is written as it is (callers hold UTF-8).
pub fn writeString(w: *Writer, s: []const u8) Writer.Error!void {
    try w.writeByte('"');
    var start: usize = 0;
    for (s, 0..) |c, i| {
        const esc: ?[]const u8 = switch (c) {
            '"' => "\\\"",
            '\\' => "\\\\",
            0x08 => "\\b",
            0x0c => "\\f",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            0x00...0x07, 0x0b, 0x0e...0x1f => null,
            else => continue,
        };
        try w.writeAll(s[start..i]);
        if (esc) |e| try w.writeAll(e) else try w.print("\\u{x:0>4}", .{c});
        start = i + 1;
    }
    try w.writeAll(s[start..]);
    try w.writeByte('"');
}

/// A float as serde_json writes it (zmij); NaN and infinities are "null".
pub fn writeFloat(w: *Writer, f: f64) Writer.Error!void {
    if (!std.math.isFinite(f)) return w.writeAll("null");
    if (f == 0) return w.writeAll(if (std.math.signbit(f)) "-0.0" else "0.0");
    var buf: [64]u8 = undefined;
    // Shortest digits that read back, as d[.ddd]e[-]x.
    const sci = std.fmt.bufPrint(&buf, "{e}", .{@abs(f)}) catch unreachable;
    const e_at = std.mem.indexOfScalar(u8, sci, 'e').?;
    const exp = std.fmt.parseInt(i32, sci[e_at + 1 ..], 10) catch unreachable;
    var digits_buf: [32]u8 = undefined;
    var n: usize = 0;
    for (sci[0..e_at]) |c| {
        if (c == '.') continue;
        digits_buf[n] = c;
        n += 1;
    }
    const digits = digits_buf[0..n];
    // The place of the decimal point, counted from the start of the digits.
    const kk: i32 = exp + 1;
    const len: i32 = @intCast(n);
    if (f < 0) try w.writeByte('-');
    if (len <= kk and kk <= 16) {
        try w.writeAll(digits);
        for (0..@intCast(kk - len)) |_| try w.writeByte('0');
        try w.writeAll(".0");
    } else if (0 < kk and kk <= 16) {
        try w.writeAll(digits[0..@intCast(kk)]);
        try w.writeByte('.');
        try w.writeAll(digits[@intCast(kk)..]);
    } else if (-5 < kk and kk <= 0) {
        try w.writeAll("0.");
        for (0..@intCast(-kk)) |_| try w.writeByte('0');
        try w.writeAll(digits);
    } else {
        try w.writeByte(digits[0]);
        if (n > 1) {
            try w.writeByte('.');
            try w.writeAll(digits[1..]);
        }
        // zmij, as serde_json writes: the exponent has its sign.
        try w.print("e{s}{d}", .{ if (kk > 0) "+" else "", kk - 1 });
    }
}

pub fn stringifyAlloc(gpa: Allocator, v: Value) Allocator.Error![]u8 {
    var out: Writer.Allocating = .init(gpa);
    errdefer out.deinit();
    write(&out.writer, v) catch return error.OutOfMemory;
    return out.toOwnedSlice();
}

pub fn prettyAlloc(gpa: Allocator, v: Value) Allocator.Error![]u8 {
    var out: Writer.Allocating = .init(gpa);
    errdefer out.deinit();
    writePretty(&out.writer, v) catch return error.OutOfMemory;
    return out.toOwnedSlice();
}

// ---- reading --------------------------------------------------------------------------------------------------------

pub const ParseError = error{ Syntax, OutOfMemory };

/// Where and why a parse failed, worded as serde_json words it.
pub const Diagnostic = struct {
    reason: []const u8 = "expected value",
    line: usize = 1,
    column: usize = 0,

    pub fn format(d: Diagnostic, w: *Writer) Writer.Error!void {
        try w.print("{s} at line {d} column {d}", .{ d.reason, d.line, d.column });
    }
};

/// The JSON text `text` as a whole (trailing whitespace only). Strings without escapes point into `text`: parse a copy
/// if `text` does not live as long as the arena.
pub fn parse(arena: Allocator, text: []const u8) ParseError!Value {
    var diag: Diagnostic = .{};
    return parseWith(arena, text, &diag);
}

pub fn parseWith(arena: Allocator, text: []const u8, diag: *Diagnostic) ParseError!Value {
    var p: Parser = .{ .arena = arena, .text = text, .diag = diag };
    if (!std.unicode.utf8ValidateSlice(text)) return p.fail("invalid unicode code point", 0);
    const v = try p.value(0);
    p.space();
    if (p.at < text.len) return p.fail("trailing characters", p.at + 1);
    return v;
}

const Parser = struct {
    arena: Allocator,
    text: []const u8,
    at: usize = 0,
    diag: *Diagnostic,

    fn fail(p: *Parser, reason: []const u8, byte: usize) ParseError {
        const end = @min(byte, p.text.len);
        var line: usize = 1;
        var line_start: usize = 0;
        for (p.text[0..end], 0..) |c, i| if (c == '\n') {
            line += 1;
            line_start = i + 1;
        };
        p.diag.* = .{ .reason = reason, .line = line, .column = end - line_start };
        return error.Syntax;
    }

    fn space(p: *Parser) void {
        while (p.at < p.text.len) : (p.at += 1) switch (p.text[p.at]) {
            ' ', '\t', '\n', '\r' => {},
            else => return,
        };
    }

    fn peek(p: *Parser) ?u8 {
        return if (p.at < p.text.len) p.text[p.at] else null;
    }

    fn value(p: *Parser, depth: usize) ParseError!Value {
        p.space();
        const c = p.peek() orelse return p.fail("EOF while parsing a value", p.at);
        switch (c) {
            'n' => return p.literal("null", .null),
            't' => return p.literal("true", .{ .bool = true }),
            'f' => return p.literal("false", .{ .bool = false }),
            '"' => return .{ .string = try p.string() },
            '-', '0'...'9' => return p.number(),
            '[' => {
                if (depth >= 127) return p.fail("recursion limit exceeded", p.at + 1);
                p.at += 1;
                var a: Array = .empty;
                p.space();
                if (p.peek() == @as(u8, ']')) {
                    p.at += 1;
                    return .{ .array = a };
                }
                if (p.peek() == null) return p.fail("EOF while parsing a list", p.at);
                while (true) {
                    try a.append(p.arena, try p.value(depth + 1));
                    p.space();
                    const next = p.peek() orelse return p.fail("EOF while parsing a list", p.at);
                    p.at += 1;
                    if (next == ']') return .{ .array = a };
                    if (next != ',') return p.fail("expected `,` or `]`", p.at);
                    p.space();
                    if (p.peek() == @as(u8, ']')) return p.fail("trailing comma", p.at + 1);
                }
            },
            '{' => {
                if (depth >= 127) return p.fail("recursion limit exceeded", p.at + 1);
                p.at += 1;
                var o: Object = .empty;
                p.space();
                if (p.peek() == @as(u8, '}')) {
                    p.at += 1;
                    return .{ .object = o };
                }
                while (true) {
                    p.space();
                    const q = p.peek() orelse return p.fail("EOF while parsing an object", p.at);
                    if (q != '"') return p.fail("key must be a string", p.at + 1);
                    const key = try p.string();
                    p.space();
                    const colon = p.peek() orelse return p.fail("EOF while parsing an object", p.at);
                    p.at += 1;
                    if (colon != ':') return p.fail("expected `:`", p.at);
                    try o.put(p.arena, key, try p.value(depth + 1));
                    p.space();
                    const next = p.peek() orelse return p.fail("EOF while parsing an object", p.at);
                    p.at += 1;
                    if (next == '}') return .{ .object = o };
                    if (next != ',') return p.fail("expected `,` or `}`", p.at);
                    p.space();
                    if (p.peek() == @as(u8, '}')) return p.fail("trailing comma", p.at + 1);
                    if (p.peek() == null) return p.fail("EOF while parsing a value", p.at);
                }
            },
            else => return p.fail("expected value", p.at + 1),
        }
    }

    fn literal(p: *Parser, word: []const u8, v: Value) ParseError!Value {
        // Where the first byte that differs is, as serde_json says it: "not json" fails at column 2.
        const rest = p.text[p.at..];
        const same = std.mem.findDiff(u8, rest, word) orelse word.len;
        if (same < word.len) {
            if (same == rest.len) return p.fail("EOF while parsing a value", p.text.len);
            return p.fail("expected ident", p.at + same + 1);
        }
        p.at += word.len;
        return v;
    }

    fn digits(p: *Parser) usize {
        const start = p.at;
        while (p.peek()) |c| {
            if (c < '0' or c > '9') break;
            p.at += 1;
        }
        return p.at - start;
    }

    fn number(p: *Parser) ParseError!Value {
        const start = p.at;
        if (p.peek() == @as(u8, '-')) p.at += 1;
        const int_start = p.at;
        const n = p.digits();
        if (n == 0) {
            if (p.at >= p.text.len) return p.fail("EOF while parsing a value", p.at);
            return p.fail("invalid number", p.at + 1);
        }
        if (n > 1 and p.text[int_start] == '0') return p.fail("invalid number", int_start + 2);
        var is_float = false;
        if (p.peek() == @as(u8, '.')) {
            p.at += 1;
            is_float = true;
            if (p.digits() == 0) {
                if (p.at >= p.text.len) return p.fail("EOF while parsing a value", p.at);
                return p.fail("invalid number", p.at + 1);
            }
        }
        if (p.peek()) |c| if (c == 'e' or c == 'E') {
            p.at += 1;
            is_float = true;
            if (p.peek()) |s| if (s == '+' or s == '-') {
                p.at += 1;
            };
            if (p.digits() == 0) {
                if (p.at >= p.text.len) return p.fail("EOF while parsing a value", p.at);
                return p.fail("invalid number", p.at + 1);
            }
        };
        const s = p.text[start..p.at];
        if (!is_float) {
            // "-0" is the float -0.0 in serde_json.
            if (std.mem.eql(u8, s, "-0")) return .{ .float = -0.0 };
            if (std.fmt.parseInt(i64, s, 10)) |i| return .{ .int = i } else |_| {}
            if (std.fmt.parseInt(u64, s, 10)) |u| return .{ .uint = u } else |_| {}
        }
        const f = std.fmt.parseFloat(f64, s) catch return p.fail("invalid number", p.at);
        if (!std.math.isFinite(f)) return p.fail("number out of range", p.at);
        return .{ .float = f };
    }

    fn hex4(p: *Parser) ParseError!u16 {
        if (p.at + 4 > p.text.len) return p.fail("EOF while parsing a string", p.text.len);
        const v = std.fmt.parseInt(u16, p.text[p.at..][0..4], 16) catch return p.fail("invalid escape", p.at + 4);
        // parseInt accepts "_" and signs.
        for (p.text[p.at..][0..4]) |c| if (!std.ascii.isHex(c)) return p.fail("invalid escape", p.at + 4);
        p.at += 4;
        return v;
    }

    fn string(p: *Parser) ParseError![]const u8 {
        p.at += 1;
        const start = p.at;
        while (p.at < p.text.len) : (p.at += 1) {
            const c = p.text[p.at];
            if (c == '"') {
                defer p.at += 1;
                return p.text[start..p.at];
            }
            if (c == '\\') break;
            if (c < 0x20) return p.fail("control character (\\u0000-\\u001F) found while parsing a string", p.at + 1);
        }
        var out: std.ArrayList(u8) = .empty;
        try out.appendSlice(p.arena, p.text[start..p.at]);
        while (p.at < p.text.len) {
            const c = p.text[p.at];
            p.at += 1;
            if (c == '"') return out.items;
            if (c < 0x20) return p.fail("control character (\\u0000-\\u001F) found while parsing a string", p.at);
            if (c != '\\') {
                try out.append(p.arena, c);
                continue;
            }
            const e = p.peek() orelse break;
            p.at += 1;
            switch (e) {
                '"', '\\', '/' => try out.append(p.arena, e),
                'b' => try out.append(p.arena, 0x08),
                'f' => try out.append(p.arena, 0x0c),
                'n' => try out.append(p.arena, '\n'),
                'r' => try out.append(p.arena, '\r'),
                't' => try out.append(p.arena, '\t'),
                'u' => {
                    var cp: u21 = try p.hex4();
                    if (cp >= 0xdc00 and cp <= 0xdfff) return p.fail("lone leading surrogate in hex escape", p.at);
                    if (cp >= 0xd800 and cp <= 0xdbff) {
                        for ("\\u") |want| {
                            const got = p.peek() orelse return p.fail("EOF while parsing a string", p.at);
                            p.at += 1;
                            if (got != want) return p.fail("unexpected end of hex escape", p.at);
                        }
                        const low = try p.hex4();
                        if (low < 0xdc00 or low > 0xdfff) return p.fail("lone leading surrogate in hex escape", p.at);
                        cp = 0x10000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
                    }
                    var b: [4]u8 = undefined;
                    const len = std.unicode.utf8Encode(cp, &b) catch unreachable;
                    try out.appendSlice(p.arena, b[0..len]);
                },
                else => return p.fail("invalid escape", p.at),
            }
        }
        return p.fail("EOF while parsing a string", p.text.len);
    }
};

test "keys keep their order and a repeated key its place" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const v = try parse(a, "{\"b\":1,\"a\":2.5,\"b\":3,\"c\":\"\\u3042\\n\"}");
    try std.testing.expectEqualStrings("{\"b\":3,\"a\":2.5,\"c\":\"あ\\n\"}", try stringifyAlloc(a, v));
}

test "floats are written as serde_json writes them" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][2][]const u8{
        .{ "1.0", "1.0" },                                     .{ "1e2", "100.0" },
        .{ "1e16", "1e+16" },                                  .{ "123456.789", "123456.789" },
        .{ "1e-5", "0.00001" },                                .{ "1e-6", "1e-6" },
        .{ "0.0001", "0.0001" },                               .{ "1.5e-7", "1.5e-7" },
        .{ "-0", "-0.0" },                                     .{ "1e300", "1e+300" },
        .{ "0.1", "0.1" },                                     .{ "18446744073709551615", "18446744073709551615" },
        .{ "18446744073709551616", "1.8446744073709552e+19" },
    }) |c| {
        try std.testing.expectEqualStrings(c[1], try stringifyAlloc(a, try parse(a, c[0])));
    }
}

test "from builds an object in field order" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const v = try from(a, .{ .ok = false, .@"error" = "x", .n = @as(u32, 3), .list = [_]u16{ 1, 2 }, .t = .{ 1, "s" }, .none = @as(?u8, null) });
    try std.testing.expectEqualStrings("{\"ok\":false,\"error\":\"x\",\"n\":3,\"list\":[1,2],\"t\":[1,\"s\"],\"none\":null}", try stringifyAlloc(a, v));
}

test "errors are worded as serde_json's" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    var d: Diagnostic = .{};
    try std.testing.expectError(error.Syntax, parseWith(arena.allocator(), "{\"a\":}", &d));
    try std.testing.expectEqualStrings("expected value", d.reason);
    try std.testing.expectEqual(@as(usize, 6), d.column);
    try std.testing.expectError(error.Syntax, parseWith(arena.allocator(), "not json", &d));
    try std.testing.expectEqualStrings("expected ident", d.reason);
    try std.testing.expectEqual(@as(usize, 2), d.column);
}
