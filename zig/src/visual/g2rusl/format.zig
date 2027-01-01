// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! How a number is written, in Japanese (g2rusl/src/format.rs): grouped by 3 digits, with its unit apart. Numbers are
//! rounded as they are written (1.005 to two digits is 1.01), half away from 0.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const limits = @import("limits.zig");
const txt = @import("text.zig");
const libm = @import("libm.zig");
const Value = @import("value.zig").Value;

/// What is written where there is no value.
pub const NOTHING = "—";
/// The most digits after the point.
const DIGITS: u8 = 12;

/// What a number is.
pub const Style = enum {
    number,
    /// Of 100: 42 is 42%.
    percent,
    currency,
    /// Of seconds.
    duration,
};

/// The attribute `format`.
pub const Format = struct {
    style: Style = .number,
    digits: ?u8 = null,
    unit: ?[]const u8 = null,
    /// ISO 4217; JPY when absent.
    currency: ?[]const u8 = null,

    /// The format a value of the attribute says. Null when its unit or its currency is over UNIT. Its texts are the
    /// value's.
    pub fn read(v: Value) ?Format {
        switch (v) {
            .text => |t| {
                if (std.meta.stringToEnum(Style, t)) |style| return .{ .style = style };
                if (!shortEnough(t)) return null;
                return .{ .unit = t };
            },
            .record => |r| {
                const text = struct {
                    fn of(rec: anytype, name: []const u8) ?[]const u8 {
                        return (rec.get(name) orelse return null).asText();
                    }
                }.of;
                var out: Format = .{};
                if (text(r, "style")) |s| out.style = std.meta.stringToEnum(Style, s) orelse .number;
                if (r.get("digits")) |d| if (d.asNumber()) |n| {
                    out.digits = @intFromFloat(std.math.clamp(n, 0.0, @as(f64, DIGITS)));
                };
                if (text(r, "unit")) |u| if (u.len > 0) {
                    if (!shortEnough(u)) return null;
                    out.unit = u;
                };
                if (text(r, "currency")) |c| {
                    if (!shortEnough(c)) return null;
                    out.currency = c;
                }
                return out;
            },
            else => return .{},
        }
    }

    pub fn toJson(f: Format, a: Allocator) Allocator.Error!json.Value {
        var o: json.Object = .empty;
        try o.put(a, "style", .{ .string = @tagName(f.style) });
        if (f.digits) |d| try o.put(a, "digits", .{ .int = d });
        if (f.unit) |u| try o.put(a, "unit", .{ .string = u });
        if (f.currency) |c| try o.put(a, "currency", .{ .string = c });
        return .{ .object = o };
    }
};

/// Whether a unit is within UNIT.
pub fn shortEnough(unit: []const u8) bool {
    return txt.indexOfChar(unit, limits.UNIT) == null;
}

/// A piece of a written number: the number itself, or its unit.
pub const Piece = struct {
    text: []const u8,
    unit: bool,
};

/// The digits of a number as they are written: 0.d1d2d3… × 10^point.
const Decimal = struct {
    negative: bool,
    digits: [32]u8,
    len: usize,
    point: i32,

    fn of(n: f64) Decimal {
        // The shortest digits that are read back as `n`: "1.2345e3".
        var buf: [64]u8 = undefined;
        const written = std.fmt.bufPrint(&buf, "{e}", .{@abs(n)}) catch unreachable;
        const e_at = std.mem.indexOfScalar(u8, written, 'e').?;
        var d: Decimal = .{ .negative = n < 0, .digits = undefined, .len = 0, .point = 0 };
        for (written[0..e_at]) |c| {
            if (c < '0' or c > '9') continue;
            d.digits[d.len] = c - '0';
            d.len += 1;
        }
        d.point = (std.fmt.parseInt(i32, written[e_at + 1 ..], 10) catch 0) + 1;
        return d;
    }

    /// Rounded to `places` digits after the point (before it when negative), half away from 0.
    fn roundTo(self: Decimal, places: i32) Decimal {
        var d = self;
        const keep = d.point +| places;
        if (keep < 0) {
            d.len = 0;
        } else if (@as(usize, @intCast(keep)) < d.len) {
            const k: usize = @intCast(keep);
            const up = d.digits[k] >= 5;
            d.len = k;
            if (up) {
                var i = d.len;
                while (i > 0 and d.digits[i - 1] >= 9) i -= 1;
                if (i > 0) {
                    d.digits[i - 1] += 1;
                    d.len = i;
                } else {
                    d.digits[0] = 1;
                    d.len = 1;
                    d.point += 1;
                }
            }
        }
        while (d.len > 0 and d.digits[d.len - 1] == 0) d.len -= 1;
        if (d.len == 0) {
            d.negative = false;
            d.point = 0;
        }
        return d;
    }

    /// Read from its few digits.
    fn number(d: Decimal) ?f64 {
        var buf: [96]u8 = undefined;
        var digits: [32]u8 = undefined;
        for (d.digits[0..d.len], digits[0..d.len]) |x, *c| c.* = '0' + x;
        const s = std.fmt.bufPrint(&buf, "{s}0.{s}0e{d}", .{ if (d.negative) "-" else "", digits[0..d.len], d.point }) catch return null;
        return std.fmt.parseFloat(f64, s) catch null;
    }

    /// Written with at least `least` digits after the point, the whole part grouped by `group`.
    fn write(d: Decimal, a: Allocator, least: usize, group: []const u8) Allocator.Error![]const u8 {
        const whole: usize = @intCast(@max(d.point, 0));
        var out: std.ArrayList(u8) = .empty;
        if (d.negative) try out.append(a, '-');
        if (whole == 0) try out.append(a, '0');
        for (0..whole) |i| {
            if (i > 0 and (whole - i) % 3 == 0) try out.appendSlice(a, group);
            try out.append(a, '0' + if (i < d.len) d.digits[i] else 0);
        }
        var fraction: std.ArrayList(u8) = .empty;
        try fraction.appendNTimes(a, '0', @intCast(-@min(d.point, 0)));
        var i = whole;
        while (i < d.len) : (i += 1) try fraction.append(a, '0' + d.digits[i]);
        while (fraction.items.len < least) try fraction.append(a, '0');
        if (fraction.items.len > 0 and !(d.len == 0 and least == 0)) {
            try out.append(a, '.');
            try out.appendSlice(a, fraction.items);
        }
        return out.items;
    }
};

/// `n` rounded to `places` digits after the point, as it is written.
pub fn round(n: f64, places: f64) f64 {
    const p: i32 = @intFromFloat(std.math.clamp(places, -300.0, 300.0));
    return Decimal.of(n).roundTo(p).number() orelse n;
}

/// The digits after the point of a number no format says.
fn digitsOf(n: f64) u8 {
    const size = @abs(n);
    if (@trunc(n) == n) return 0;
    if (size >= 100.0) return 1;
    if (size >= 1.0) return 2;
    return @intFromFloat(std.math.clamp(2.0 - @floor(libm.log10(size)), 0.0, @as(f64, DIGITS)));
}

/// `{:.2e}` of a number of at least 1e21 (a whole number), rounded half to even by its exact digits.
fn scientific(a: Allocator, n: f64) Allocator.Error![]const u8 {
    const whole: u1100 = @intFromFloat(@abs(n));
    var buf: [400]u8 = undefined;
    const digits = std.fmt.bufPrint(&buf, "{d}", .{whole}) catch unreachable;
    var exp = digits.len - 1;
    var head: u32 = (@as(u32, digits[0] - '0') * 100) + @as(u32, digits[1] - '0') * 10 + (digits[2] - '0');
    const next = digits[3] - '0';
    var rest_zero = true;
    for (digits[4..]) |c| if (c != '0') {
        rest_zero = false;
    };
    if (next > 5 or (next == 5 and (!rest_zero or head % 2 == 1))) head += 1;
    if (head == 1000) {
        head = 100;
        exp += 1;
    }
    return std.fmt.allocPrint(a, "{s}{d}.{d:0>2}e{d}", .{ if (n < 0) "-" else "", head / 100, head % 100, exp });
}

/// 1,234.5: with `digits` after the point, or at most as many as `n` needs.
fn grouped(a: Allocator, n: f64, digits: ?u8) Allocator.Error![]const u8 {
    // Beyond this, a row of digits says nothing.
    if (@abs(n) >= 1e21) return scientific(a, n);
    const places = @min(digits orelse digitsOf(n), DIGITS);
    return Decimal.of(n).roundTo(places).write(a, digits orelse 0, ",");
}

/// `n` to `places` digits after the point as `{:.N}` writes it (half to even, by the exact value). For n >= 0 under
/// 1e15.
pub fn fixed1(a: Allocator, n: f64) Allocator.Error![]const u8 {
    const bits: u64 = @bitCast(n);
    const raw_exp: i32 = @intCast((bits >> 52) & 0x7ff);
    var mantissa: u1200 = bits & ((@as(u64, 1) << 52) - 1);
    if (raw_exp != 0) mantissa |= @as(u1200, 1) << 52;
    const exp = (if (raw_exp == 0) @as(i32, -1074) else raw_exp - 1075);
    var q: u1200 = mantissa * 10;
    if (exp >= 0) {
        q <<= @intCast(exp);
    } else {
        const s: u11 = @intCast(-exp);
        const rem = q & ((@as(u1200, 1) << s) - 1);
        const half = @as(u1200, 1) << (s - 1);
        q >>= s;
        if (rem > half or (rem == half and (q & 1) == 1)) q += 1;
    }
    const v: u64 = @intCast(q);
    return std.fmt.allocPrint(a, "{s}{d}.{d}", .{ if (bits >> 63 == 1) "-" else "", v / 10, v % 10 });
}

fn one(a: Allocator, p: Piece) Allocator.Error![]const Piece {
    return a.dupe(Piece, &.{p});
}

/// A number in pieces, "—" when there is none.
pub fn formatNumber(a: Allocator, value: ?f64, f: Format) Allocator.Error![]const Piece {
    const n = value orelse return one(a, .{ .text = NOTHING, .unit = false });
    if (!std.math.isFinite(n)) return one(a, .{ .text = NOTHING, .unit = false });
    switch (f.style) {
        .percent => return a.dupe(Piece, &.{
            .{ .text = try grouped(a, n, f.digits), .unit = false },
            .{ .text = "%", .unit = true },
        }),
        .currency => {
            const code = f.currency orelse "JPY";
            const signs = std.StaticStringMap([]const u8).initComptime(.{
                .{ "JPY", "￥" },
                .{ "USD", "$" },
                .{ "EUR", "€" },
                .{ "GBP", "£" },
                .{ "KRW", "₩" },
                .{ "CNY", "元 " },
                .{ "TWD", "NT$" },
            });
            const sign = signs.get(code) orelse return a.dupe(Piece, &.{
                .{ .text = try std.fmt.allocPrint(a, "{s} ", .{code}), .unit = true },
                .{ .text = try grouped(a, n, f.digits orelse 0), .unit = false },
            });
            const written = try grouped(a, @abs(n), f.digits orelse 0);
            const negative = n < 0 and std.mem.indexOfAny(u8, written, "123456789") != null;
            return a.dupe(Piece, &.{
                .{ .text = try std.fmt.allocPrint(a, "{s}{s}", .{ if (negative) "-" else "", sign }), .unit = true },
                .{ .text = written, .unit = false },
            });
        },
        .duration => return duration(a, n),
        .number => {
            const first: Piece = .{ .text = try grouped(a, n, f.digits), .unit = false };
            if (f.unit) |u| return a.dupe(Piece, &.{ first, .{ .text = try std.fmt.allocPrint(a, " {s}", .{u}), .unit = true } });
            return one(a, first);
        },
    }
}

/// Seconds as "17 時間 30 分", the smaller units left out when they are 0.
fn duration(a: Allocator, seconds: f64) Allocator.Error![]const Piece {
    const whole = @round(@abs(seconds));
    const sign: []const u8 = if (seconds < 0 and whole > 0) "-" else "";
    const hours = @floor(whole / 3600.0);
    const minutes = @floor(libm.fmod(whole, 3600.0) / 60.0);
    const rest = libm.fmod(whole, 60.0);
    var first: f64 = rest;
    var first_unit: []const u8 = " 秒";
    var second: f64 = 0;
    var second_unit: []const u8 = "";
    if (hours > 0) {
        first = hours;
        first_unit = " 時間";
        second = minutes;
        second_unit = " 分";
    } else if (minutes > 0) {
        first = minutes;
        first_unit = " 分";
        second = rest;
        second_unit = " 秒";
    }
    var out: std.ArrayList(Piece) = .empty;
    try out.append(a, .{ .text = try std.fmt.allocPrint(a, "{s}{s}", .{ sign, try grouped(a, first, null) }), .unit = false });
    try out.append(a, .{ .text = first_unit, .unit = true });
    if (second > 0) {
        try out.append(a, .{ .text = try std.fmt.allocPrint(a, " {s}", .{try grouped(a, second, null)}), .unit = false });
        try out.append(a, .{ .text = second_unit, .unit = true });
    }
    return out.items;
}

pub fn join(a: Allocator, pieces: []const Piece) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (pieces) |p| try out.appendSlice(a, p.text);
    return out.items;
}

/// A number with no format.
pub fn plain(a: Allocator, n: f64) Allocator.Error![]const u8 {
    return grouped(a, n, null);
}

test "numbers are grouped and rounded as they are written" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { f64, []const u8 }{
        .{ 0.0, "0" },
        .{ -0.0, "0" },
        .{ 1234.0, "1,234" },
        .{ 1234567.0, "1,234,567" },
        .{ -1234.5, "-1,234.5" },
        .{ 12104.25, "12,104.3" },
        .{ 0.052, "0.052" },
        .{ 0.0523456, "0.0523" },
        .{ 1.0 / 3.0, "0.333" },
        .{ 99.999, "100" },
        .{ 0.1 + 0.2, "0.3" },
        .{ 0.99999, "1" },
        .{ 1e15, "1,000,000,000,000,000" },
        .{ 1e300, "1.00e300" },
        .{ 1e-300, "0" },
    };
    for (cases) |c| try std.testing.expectEqualStrings(c[1], try plain(a, c[0]));
}

test "a half is rounded away from zero by the digits written" {
    const eq = std.testing.expectEqual;
    try eq(@as(f64, 1.01), round(1.005, 2.0));
    for ([_]f64{ 1e300, -1e300, std.math.floatMax(f64), 1e-300, 9_007_199_254_740_992.0 }) |n| {
        try eq(if (@abs(n) < 1.0) @as(f64, 0.0) else n, round(n, 0.0));
        try eq(n, round(n, 300.0));
    }
    try eq(@as(f64, 1.3e300), round(1.26e300, -299.0));
    try eq(@as(f64, 3.0), round(2.5, 0.0));
    try eq(@as(f64, -3.0), round(-2.5, 0.0));
    try eq(@as(f64, 1300.0), round(1250.0, -2.0));
    try eq(@as(f64, 0.0), round(0.4, 0.0));
    try eq(@as(f64, 1.0), round(0.5, 0.0));
    try eq(@as(f64, 10.0), round(9.99, 1.0));
    try eq(@as(f64, 1.5), round(1.5, 1e9));
    try eq(@as(f64, 0.0), round(1.5, -1e9));
    try eq(@as(f64, 1e300), round(1e300, 3.0));
}

test "styles" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const written = struct {
        fn of(al: Allocator, n: f64, f: []const u8) ![]const u8 {
            return join(al, try formatNumber(al, n, Format.read(Value.str(f)).?));
        }
    }.of;
    const eq = std.testing.expectEqualStrings;
    try eq("64.29%", try written(a, 64.2857, "percent"));
    try eq("￥1,234", try written(a, 1234.0, "currency"));
    try eq("￥0", try written(a, -0.2, "currency"));
    try eq("17 時間 30 分", try written(a, 63000.0, "duration"));
    try eq("13 時間 54 分", try written(a, 50040.0, "duration"));
    try eq("1 時間", try written(a, 3600.0, "duration"));
    try eq("1 分 1 秒", try written(a, 61.0, "duration"));
    try eq("0 秒", try written(a, 0.2, "duration"));
    try eq("-1 分 30 秒", try written(a, -90.0, "duration"));
    try eq("5 日", try written(a, 5.0, "日"));
    try eq("—", try join(a, try formatNumber(a, null, .{})));
    try eq("—", try join(a, try formatNumber(a, std.math.nan(f64), .{})));
    const digits: Format = .{ .digits = 2 };
    try eq("3.00", try join(a, try formatNumber(a, 3.0, digits)));
    try eq("0.00", try join(a, try formatNumber(a, 0.0, digits)));
    try eq("0.00", try join(a, try formatNumber(a, 0.004, digits)));
    const yen: Format = .{ .style = .currency, .currency = "USD", .digits = 2 };
    try eq("-$1,234.50", try join(a, try formatNumber(a, -1234.5, yen)));
}
