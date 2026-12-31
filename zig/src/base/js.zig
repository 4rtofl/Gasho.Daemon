// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What JavaScript does that the TypeScript gasho-daemon relies on, done the same way: `Date.parse` of ISO times,
//! `JSON.stringify` of a parsed value (numbers and the order of keys as JavaScript writes them), `String(v)`, and the
//! blanks of `\s` and `trim()`. The text given is UTF-8.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Writer = std.Io.Writer;
const json = @import("json.zig");
const Value = json.Value;

/// A blank as JavaScript's `\s` and `trim()` take it (WhiteSpace and LineTerminator).
pub fn isSpace(c: u21) bool {
    return switch (c) {
        '\t', '\n', 0x0b, 0x0c, '\r', ' ', 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff => true,
        else => false,
    };
}

/// `s.trim()`.
pub fn trim(s: []const u8) []const u8 {
    return trimEnd(trimStart(s));
}

/// `s.trimStart()`.
pub fn trimStart(s: []const u8) []const u8 {
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch break;
        if (i + n > s.len) break;
        const c = std.unicode.utf8Decode(s[i..][0..n]) catch break;
        if (!isSpace(c)) break;
        i += n;
    }
    return s[i..];
}

/// `s.trimEnd()`.
pub fn trimEnd(s: []const u8) []const u8 {
    var end = s.len;
    while (end > 0) {
        var start = end - 1;
        while (start > 0 and end - start < 4 and s[start] & 0xc0 == 0x80) start -= 1;
        const c = std.unicode.utf8Decode(s[start..end]) catch break;
        if (!isSpace(c)) break;
        end = start;
    }
    return s[0..end];
}

/// A character of `\w`.
pub fn isWord(c: u21) bool {
    return c < 128 and (std.ascii.isAlphanumeric(@intCast(c)) or c == '_');
}

/// How many UTF-16 code units the first `bytes` bytes of `s` are (an index of JavaScript's).
pub fn utf16Index(s: []const u8, bytes: usize) usize {
    var units: usize = 0;
    for (s[0..bytes]) |b| {
        // One for each character, two for one outside the BMP (4 bytes).
        if (b & 0xc0 != 0x80) units += if (b >= 0xf0) 2 else 1;
    }
    return units;
}

/// `Number.prototype.toString()` (Number::toString of ECMAScript).
pub fn writeNumber(w: *Writer, x: f64) Writer.Error!void {
    if (x == 0) return w.writeAll("0");
    if (std.math.isNan(x)) return w.writeAll("NaN");
    if (std.math.isInf(x)) return w.writeAll(if (x > 0) "Infinity" else "-Infinity");
    if (x < 0) try w.writeByte('-');
    // The shortest digits that read back as x, and the exponent: "1.2345e-7".
    var buf: [64]u8 = undefined;
    const sci = std.fmt.bufPrint(&buf, "{e}", .{@abs(x)}) catch unreachable;
    const e_at = std.mem.findScalar(u8, sci, 'e').?;
    var digits_buf: [32]u8 = undefined;
    var len: usize = 0;
    for (sci[0..e_at]) |c| {
        if (c == '.') continue;
        digits_buf[len] = c;
        len += 1;
    }
    const digits = digits_buf[0..len];
    const k: i64 = @intCast(len);
    const n = (std.fmt.parseInt(i64, sci[e_at + 1 ..], 10) catch unreachable) + 1;
    if (k <= n and n <= 21) {
        try w.writeAll(digits);
        for (0..@intCast(n - k)) |_| try w.writeByte('0');
    } else if (0 < n and n <= 21) {
        try w.print("{s}.{s}", .{ digits[0..@intCast(n)], digits[@intCast(n)..] });
    } else if (-6 < n and n <= 0) {
        try w.writeAll("0.");
        for (0..@intCast(-n)) |_| try w.writeByte('0');
        try w.writeAll(digits);
    } else {
        const e = n - 1;
        try w.writeByte(digits[0]);
        if (k > 1) try w.print(".{s}", .{digits[1..]});
        try w.writeByte('e');
        try w.writeByte(if (e < 0) '-' else '+');
        try w.print("{d}", .{@abs(e)});
    }
}

pub fn numberToString(arena: Allocator, x: f64) Allocator.Error![]const u8 {
    var buf: [64]u8 = undefined;
    var w: Writer = .fixed(&buf);
    writeNumber(&w, x) catch unreachable;
    return arena.dupe(u8, w.buffered());
}

/// A number of a parsed value as JavaScript writes it; an integer keeps all its digits. `v` must be a number.
pub fn writeNumberValue(w: *Writer, v: Value) Writer.Error!void {
    switch (v) {
        .int => |i| try w.print("{d}", .{i}),
        .uint => |u| try w.print("{d}", .{u}),
        .float => |f| try writeNumber(w, f),
        else => unreachable,
    }
}

/// number_json of js.rs. `v` must be a number.
pub fn numberJson(arena: Allocator, v: Value) Allocator.Error![]const u8 {
    var buf: [64]u8 = undefined;
    var w: Writer = .fixed(&buf);
    writeNumberValue(&w, v) catch unreachable;
    return arena.dupe(u8, w.buffered());
}

/// Whether a key of an object is an array index, which JavaScript puts first, in the order of their values.
fn indexKey(k: []const u8) ?u32 {
    if (k.len == 0 or k.len > 10 or (k.len > 1 and k[0] == '0')) return null;
    for (k) |b| if (!std.ascii.isDigit(b)) return null;
    const n = std.fmt.parseInt(u64, k, 10) catch return null;
    return if (n < std.math.maxInt(u32)) @intCast(n) else null;
}

pub const Entry = struct { key: []const u8, value: Value };

/// The entries of an object in the order JavaScript gives them (`Object.keys`, `Object.entries`): the array indexes
/// first, by their values, then the other keys in their order.
pub fn entries(arena: Allocator, o: json.Object) Allocator.Error![]const Entry {
    const out = try arena.alloc(Entry, o.count());
    var n: usize = 0;
    for (o.keys(), o.values()) |k, v| {
        if (indexKey(k) == null) continue;
        out[n] = .{ .key = k, .value = v };
        n += 1;
    }
    std.mem.sort(Entry, out[0..n], {}, struct {
        fn lessThan(_: void, a: Entry, b: Entry) bool {
            return indexKey(a.key).? < indexKey(b.key).?;
        }
    }.lessThan);
    for (o.keys(), o.values()) |k, v| {
        if (indexKey(k) != null) continue;
        out[n] = .{ .key = k, .value = v };
        n += 1;
    }
    return out;
}

const WriteError = Writer.Error || Allocator.Error;

/// `indent` null: JSON.stringify(v); else JSON.stringify(v, null, 2) at that depth.
fn write(arena: Allocator, w: *Writer, v: Value, depth: ?usize) WriteError!void {
    const inner: ?usize = if (depth) |d| d + 1 else null;
    switch (v) {
        .null => try w.writeAll("null"),
        .bool => |b| try w.writeAll(if (b) "true" else "false"),
        .int, .uint, .float => try writeNumberValue(w, v),
        .string => |s| try json.writeString(w, s),
        .array => |a| {
            try w.writeByte('[');
            for (a.items, 0..) |x, i| {
                if (i > 0) try w.writeByte(',');
                try pad(w, inner);
                try write(arena, w, x, inner);
            }
            if (a.items.len > 0) try pad(w, depth);
            try w.writeByte(']');
        },
        .object => |o| {
            // JSON.parse keeps the keys in their order, except the array indexes, which come first.
            try w.writeByte('{');
            for (try entries(arena, o), 0..) |e, i| {
                if (i > 0) try w.writeByte(',');
                try pad(w, inner);
                try json.writeString(w, e.key);
                try w.writeByte(':');
                if (depth != null) try w.writeByte(' ');
                try write(arena, w, e.value, inner);
            }
            if (o.count() > 0) try pad(w, depth);
            try w.writeByte('}');
        },
    }
}

fn pad(w: *Writer, depth: ?usize) Writer.Error!void {
    const d = depth orelse return;
    try w.writeByte('\n');
    for (0..d) |_| try w.writeAll("  ");
}

fn writeAlloc(arena: Allocator, v: Value, depth: ?usize) Allocator.Error![]const u8 {
    var out: Writer.Allocating = .init(arena);
    write(arena, &out.writer, v, depth) catch return error.OutOfMemory;
    return out.written();
}

/// `JSON.stringify(v)` of a value that `JSON.parse` gave.
pub fn stringify(arena: Allocator, v: Value) Allocator.Error![]const u8 {
    return writeAlloc(arena, v, null);
}

/// `JSON.stringify(v, null, 2)` of a value that `JSON.parse` gave.
pub fn stringifyPretty(arena: Allocator, v: Value) Allocator.Error![]const u8 {
    return writeAlloc(arena, v, 0);
}

/// `String(v)`. A string is returned as it is.
pub fn stringOf(arena: Allocator, v: Value) Allocator.Error![]const u8 {
    switch (v) {
        .null => return "null",
        .bool => |b| return if (b) "true" else "false",
        .int, .uint, .float => return numberJson(arena, v),
        .string => |s| return s,
        .array => |a| {
            const parts = try arena.alloc([]const u8, a.items.len);
            for (a.items, parts) |x, *p| p.* = if (x == .null) "" else try stringOf(arena, x);
            return std.mem.join(arena, ",", parts);
        },
        .object => return "[object Object]",
    }
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar (Howard Hinnant's days_from_civil).
pub fn daysFromCivil(year: i64, m: i64, d: i64) i64 {
    const y = if (m <= 2) year - 1 else year;
    const era = @divFloor(y, 400);
    const yoe = y - era * 400;
    const mp = @rem(m + 9, 12);
    const doy = @divTrunc(153 * mp + 2, 5) + d - 1;
    const doe = yoe * 365 + @divTrunc(yoe, 4) - @divTrunc(yoe, 100) + doy;
    return era * 146_097 + doe - 719_468;
}

fn daysInMonth(y: i64, m: i64) i64 {
    return switch (m) {
        2 => if ((@rem(y, 4) == 0 and @rem(y, 100) != 0) or @rem(y, 400) == 0) 29 else 28,
        4, 6, 9, 11 => 30,
        else => 31,
    };
}

/// struct tm of glibc, musl and macOS.
const Tm = extern struct {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: ?[*:0]const u8,
};

extern "c" fn localtime_r(timep: *const std.c.time_t, result: *Tm) ?*Tm;

/// The offset of local time from UTC at the local time `utc_like` (ms, read as if it were UTC), as Date does.
fn localOffsetMs(utc_like: i64) i64 {
    const secs: std.c.time_t = @intCast(@divFloor(utc_like, 1000));
    var tm: Tm = undefined;
    if (localtime_r(&secs, &tm) == null) return 0;
    // A first guess at the offset, from the time as UTC; then the offset at the time it gives.
    const guess = @as(i64, tm.gmtoff) * 1000;
    const at: std.c.time_t = @intCast(@divFloor(utc_like - guess, 1000));
    var tm2: Tm = undefined;
    if (localtime_r(&at, &tm2) == null) return guess;
    return @as(i64, tm2.gmtoff) * 1000;
}

/// Reads exactly `n` digits at `i`.
fn num(s: []const u8, i: *usize, n: usize) ?i64 {
    if (i.* + n > s.len) return null;
    var v: i64 = 0;
    for (s[i.*..][0..n]) |c| {
        if (!std.ascii.isDigit(c)) return null;
        v = v * 10 + (c - '0');
    }
    i.* += n;
    return v;
}

fn byteAt(s: []const u8, i: usize) u8 {
    return if (i < s.len) s[i] else 0;
}

/// `Date.parse(s)` of the date-time format of ECMAScript ("2026-12-01T09:30:00.123Z", "2026-12-01", "…+09:00"):
/// ms since the epoch, or null where it gives NaN. A date-time without an offset is in local time, as there.
pub fn dateParse(s: []const u8) ?i64 {
    var i: usize = 0;
    const year = blk: {
        if (s.len > 0 and (s[0] == '+' or s[0] == '-')) {
            const neg = s[0] == '-';
            i = 1;
            const y = num(s, &i, 6) orelse return null;
            if (neg and y == 0) return null;
            break :blk if (neg) -y else y;
        }
        break :blk num(s, &i, 4) orelse return null;
    };
    var month: i64 = 1;
    var day: i64 = 1;
    if (byteAt(s, i) == '-') {
        i += 1;
        month = num(s, &i, 2) orelse return null;
        if (byteAt(s, i) == '-') {
            i += 1;
            day = num(s, &i, 2) orelse return null;
        }
    }
    if (month < 1 or month > 12 or day < 1 or day > daysInMonth(year, month)) return null;
    var h: i64 = 0;
    var min: i64 = 0;
    var sec: i64 = 0;
    var ms: i64 = 0;
    var local = false;
    var offset: i64 = 0;
    if (i < s.len) {
        if (s[i] != 'T' and s[i] != 't') return null;
        i += 1;
        h = num(s, &i, 2) orelse return null;
        if (byteAt(s, i) != ':') return null;
        i += 1;
        min = num(s, &i, 2) orelse return null;
        if (byteAt(s, i) == ':') {
            i += 1;
            sec = num(s, &i, 2) orelse return null;
            if (byteAt(s, i) == '.') {
                i += 1;
                const start = i;
                while (std.ascii.isDigit(byteAt(s, i))) i += 1;
                if (i == start) return null;
                // The first three digits are the milliseconds; more are read and dropped.
                var scale: i64 = 100;
                for (s[start..@min(i, start + 3)]) |c| {
                    ms += (c - '0') * scale;
                    scale = @divTrunc(scale, 10);
                }
            }
        }
        if (i == s.len) {
            local = true;
        } else switch (s[i]) {
            'Z', 'z' => i += 1,
            '+', '-' => |c| {
                i += 1;
                const oh = num(s, &i, 2) orelse return null;
                if (byteAt(s, i) != ':') return null;
                i += 1;
                const om = num(s, &i, 2) orelse return null;
                if (oh > 23 or om > 59) return null;
                offset = (oh * 60 + om) * 60_000 * @as(i64, if (c == '-') -1 else 1);
            },
            else => return null,
        }
        if (i != s.len) return null;
        // 24:00 is the end of the day; nothing past it.
        if (h > 24 or min > 59 or sec > 59 or (h == 24 and (min != 0 or sec != 0 or ms != 0))) return null;
    }
    var t = daysFromCivil(year, month, day) * 86_400_000 + ((h * 60 + min) * 60 + sec) * 1000 + ms;
    t = if (local) t - localOffsetMs(t) else t - offset;
    // The range of Date: ±8.64e15 ms.
    return if (@abs(t) <= 8_640_000_000_000_000) t else null;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "numbers as javascript writes them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { f64, []const u8 }{
        .{ 1.0, "1" },                                          .{ -0.0, "0" },
        .{ 1.5, "1.5" },                                        .{ @as(f64, 0.1) + @as(f64, 0.2), "0.30000000000000004" },
        .{ 1e21, "1e+21" },                                     .{ 123e20, "1.23e+22" },
        .{ 1e20, "100000000000000000000" },                     .{ 0.000001, "0.000001" },
        .{ 1e-7, "1e-7" },                                      .{ -2.5e-8, "-2.5e-8" },
        .{ std.math.inf(f64), "Infinity" },                     .{ -std.math.inf(f64), "-Infinity" },
        .{ std.math.nan(f64), "NaN" },                          .{ 5e-324, "5e-324" },
        .{ 1.7976931348623157e308, "1.7976931348623157e+308" },
    };
    for (cases) |c| try testing.expectEqualStrings(c[1], try numberToString(a, c[0]));
}

test "stringify as javascript" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const v = try json.parse(a, "{\"b\":1.0,\"2\":\"x\",\"a\":[1e2,null,true],\"1\":\"\\u0001\\n\",\"10\":0.5}");
    try testing.expectEqualStrings("{\"1\":\"\\u0001\\n\",\"2\":\"x\",\"10\":0.5,\"b\":1,\"a\":[100,null,true]}", try stringify(a, v));
    try testing.expectEqualStrings("\"日本\\\"\"", try stringify(a, .{ .string = "日本\"" }));
    try testing.expectEqualStrings("1,,a,2,3", try stringOf(a, try json.parse(a, "[1,null,\"a\",[2,3]]")));
    try testing.expectEqualStrings("[object Object]", try stringOf(a, try json.parse(a, "{\"a\":1}")));
    // Not in the Rust tests.
    try testing.expectEqualStrings(
        "{\n  \"0\": [],\n  \"a\": [\n    1,\n    {}\n  ]\n}",
        try stringifyPretty(a, try json.parse(a, "{\"a\":[1.0,{}],\"0\":[]}")),
    );
}

test "dates as date parse" {
    const cases = [_]struct { []const u8, ?i64 }{
        .{ "2026-12-01T09:30:00.123Z", 1_796_117_400_123 },
        .{ "2026-12-01T09:30:00Z", 1_796_117_400_000 },
        .{ "2026-12-01T18:30:00.123456+09:00", 1_796_117_400_123 },
        .{ "2026-12-01T09:30Z", 1_796_117_400_000 },
        .{ "2026-12-01", 1_796_083_200_000 },
        .{ "2026-12", 1_796_083_200_000 },
        .{ "1970-01-01T00:00:00.5Z", 500 },
        .{ "2026-02-30T00:00:00Z", null },
        .{ "not a date", null },
        .{ "", null },
        .{ "2026-12-01T25:00:00Z", null },
        .{ "2026-12-01T09:30:00.Z", null },
    };
    for (cases) |c| try testing.expectEqual(c[1], dateParse(c[0]));
}

test "blanks as javascript" {
    try testing.expectEqualStrings("a", trim("\u{feff} a \u{3000}"));
    try testing.expect(!isSpace(0x85));
    try testing.expectEqualStrings("", trim(" \u{a0}"));
    try testing.expectEqual(@as(usize, 4), utf16Index("a😀é", "a😀é".len));
}
