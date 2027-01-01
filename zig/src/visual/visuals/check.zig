// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! visual_check (visuals/check.rs): a gasho-ui block's JSON, checked for its shape (errors: it cannot be placed) and
//! its use (warnings: it can, but is not advised), and the block tidied (the prototype's check.ts of
//! 4rtofl/Gasho.Epic#647, as Gasho.Web's check of the shape: the same block can be placed in both, or in neither). The
//! messages are the prototype's.
//!
//! It reads the JSON as JavaScript would: the keys of an object in the order of Object.keys, numbers as JSON.stringify
//! writes them, and the blanks of trim().

const std = @import("std");
const Allocator = std.mem.Allocator;
const js = @import("../../base/js.zig");
const json = @import("../../base/json.zig");
const Value = json.Value;
const visuals = @import("../visuals.zig");
const DATA_TABLE = visuals.DATA_TABLE;
const MAX_CELLS = visuals.MAX_CELLS;
const MAX_COLUMNS = visuals.MAX_COLUMNS;
const MAX_JSON_BYTES = visuals.MAX_JSON_BYTES;
const MAX_POINTS = visuals.MAX_POINTS;
const MAX_ROWS = visuals.MAX_ROWS;
const MAX_SERIES = visuals.MAX_SERIES;

const E = Allocator.Error;

/// A place in the block (`stats[0].goodWhen`; "" for the whole) and what is wrong there.
pub const Issue = struct { path: []const u8, message: []const u8 };

/// What visual_check finds.
pub const CheckResult = struct {
    ok: bool,
    errors: []const Issue,
    warnings: []const Issue,
    /// The component's name, when it could be read.
    component: ?[]const u8 = null,
    /// The block to place in the reply as it is (when ok): the tidied JSON in a gasho-ui fence.
    block: ?[]const u8 = null,

    pub fn toJson(r: CheckResult, arena: Allocator) E!Value {
        var o: json.Object = .empty;
        try o.put(arena, "ok", .{ .bool = r.ok });
        if (r.component) |c| try o.put(arena, "component", .{ .string = c });
        try o.put(arena, "errors", try json.from(arena, r.errors));
        try o.put(arena, "warnings", try json.from(arena, r.warnings));
        if (r.block) |b| try o.put(arena, "block", .{ .string = b });
        return .{ .object = o };
    }
};

const Obj = json.Object;

const TOO_MANY = "色を繰り返さないため 8 個までです。小さいものは「その他」にまとめます";

/// Words of a measure that is worse when it goes up (for the warning of a missing goodWhen). `/…/i` of JavaScript,
/// which folds the case of ASCII letters alone.
const BAD_WHEN_UP = [_][]const u8{
    "費用",
    "コスト",
    "料金",
    "遅延",
    "待ち",
    "時間",
    "失敗",
    "エラー",
    "解約",
    "落ち",
    "latency",
    "cost",
    "error",
    "fail",
    "churn",
};

fn badWhenUp(s: []const u8) bool {
    for (BAD_WHEN_UP) |w| {
        // The words are lowercase; only ASCII is folded.
        var i: usize = 0;
        while (i + w.len <= s.len) : (i += 1) {
            for (s[i..][0..w.len], w) |c, d| {
                if (std.ascii.toLower(c) != d) break;
            } else return true;
        }
    }
    return false;
}

fn asObj(v: ?Value) ?Obj {
    return Value.asObject(v);
}

fn str(v: []const u8) Value {
    return .{ .string = v };
}

fn n(x: f64) Value {
    return if (std.math.isFinite(x)) .{ .float = x } else .null;
}

fn optStr(v: ?[]const u8) ?Value {
    return if (v) |x| str(x) else null;
}

fn optNum(v: ?f64) ?Value {
    return if (v) |x| n(x) else null;
}

/// Inserts `v` under `k` when there is one (what JSON.stringify keeps of an undefined).
fn put(arena: Allocator, o: *Obj, k: []const u8, v: ?Value) E!void {
    if (v) |x| try o.put(arena, k, x);
}

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

/// `^\d{4}-\d{2}-\d{2}$` and a date `Date.parse` reads (V8 takes any day up to 31).
fn isDate(v: ?Value) bool {
    const s = Value.asString(v) orelse return false;
    if (s.len != 10 or s[4] != '-' or s[7] != '-') return false;
    for ([_]usize{ 0, 1, 2, 3, 5, 6, 8, 9 }) |i| if (!std.ascii.isDigit(s[i])) return false;
    const month = std.fmt.parseInt(u32, s[5..7], 10) catch 0;
    const day = std.fmt.parseInt(u32, s[8..10], 10) catch 0;
    return month >= 1 and month <= 12 and day >= 1 and day <= 31;
}

/// Whether `Number(s)` of a string is a number (not NaN).
fn jsNumberText(s: []const u8) bool {
    const t = js.trim(s);
    if (t.len == 0 or eq(t, "Infinity") or eq(t, "+Infinity") or eq(t, "-Infinity")) return true;
    const radixes = [_]struct { []const u8, u8 }{ .{ "0x", 16 }, .{ "0X", 16 }, .{ "0o", 8 }, .{ "0O", 8 }, .{ "0b", 2 }, .{ "0B", 2 } };
    for (radixes) |r| {
        if (std.mem.startsWith(u8, t, r[0])) {
            const digits = t[r[0].len..];
            if (digits.len == 0) return false;
            for (digits) |c| _ = std.fmt.charToDigit(c, r[1]) catch return false;
            return true;
        }
    }
    const body = if (t[0] == '+' or t[0] == '-') t[1..] else t;
    const e_at = std.mem.findAny(u8, body, "eE");
    const mantissa = if (e_at) |i| body[0..i] else body;
    const dot = std.mem.findScalar(u8, mantissa, '.');
    const int = if (dot) |i| mantissa[0..i] else mantissa;
    const frac = if (dot) |i| mantissa[i + 1 ..] else "";
    if (!allDigits(int) or !allDigits(frac) or (int.len == 0 and frac.len == 0)) return false;
    const at_e = e_at orelse return true;
    var exp = body[at_e + 1 ..];
    if (exp.len > 0 and (exp[0] == '+' or exp[0] == '-')) exp = exp[1..];
    return exp.len > 0 and allDigits(exp);
}

fn allDigits(s: []const u8) bool {
    for (s) |c| if (!std.ascii.isDigit(c)) return false;
    return true;
}

fn isCurrency(c: []const u8) bool {
    if (c.len != 3) return false;
    for (c) |b| if (!std.ascii.isUpper(b)) return false;
    return true;
}

/// An item with a date (a point, a bar), and what it is written as.
const Dated = struct { date: []const u8, value: Obj };

fn datedValues(arena: Allocator, items: []const Dated) E!Value {
    var a: json.Array = .empty;
    for (items) |d| try a.append(arena, .{ .object = d.value });
    return .{ .array = a };
}

fn numbersValue(arena: Allocator, list: []const f64) E!Value {
    var a: json.Array = .empty;
    for (list) |x| try a.append(arena, n(x));
    return .{ .array = a };
}

fn textsValue(arena: Allocator, list: []const []const u8) E!Value {
    var a: json.Array = .empty;
    for (list) |x| try a.append(arena, str(x));
    return .{ .array = a };
}

fn arr(a: json.Array) Value {
    return .{ .array = a };
}

const Checker = struct {
    arena: Allocator,
    errors: std.ArrayList(Issue) = .empty,
    warnings: std.ArrayList(Issue) = .empty,
    points: usize = 0,

    fn err(c: *Checker, path: []const u8, message: []const u8) E!void {
        try c.errors.append(c.arena, .{ .path = path, .message = message });
    }

    fn warn(c: *Checker, path: []const u8, message: []const u8) E!void {
        try c.warnings.append(c.arena, .{ .path = path, .message = message });
    }

    fn fmt(c: *Checker, comptime f: []const u8, args: anytype) E![]const u8 {
        return std.fmt.allocPrint(c.arena, f, args);
    }

    /// A place inside `path`: `path.key` (or `key` at the top) for a key.
    fn at(c: *Checker, path: []const u8, key: []const u8) E![]const u8 {
        if (path.len == 0) return key;
        return c.fmt("{s}.{s}", .{ path, key });
    }

    /// `path[i]` for an index.
    fn atI(c: *Checker, path: []const u8, i: usize) E![]const u8 {
        return c.fmt("{s}[{d}]", .{ path, i });
    }

    fn text(c: *Checker, o: Obj, key: []const u8, path: []const u8, required: bool) E!?[]const u8 {
        const v = o.get(key) orelse {
            if (required) try c.err(try c.at(path, key), "文字列が要ります");
            return null;
        };
        if (v == .string) {
            const t = js.trim(v.string);
            if (t.len > 0) return t;
        }
        try c.err(try c.at(path, key), "空でない文字列で書きます");
        return null;
    }

    fn num(c: *Checker, o: Obj, key: []const u8, path: []const u8, required: bool) E!?f64 {
        const v = o.get(key) orelse {
            if (required) try c.err(try c.at(path, key), "数が要ります");
            return null;
        };
        if (Value.asFloat(v)) |x| return x;
        const quoted = v == .string and js.trim(v.string).len > 0 and jsNumberText(v.string);
        try c.err(try c.at(path, key), if (quoted) "数を文字列で書いています（引用符を外す）" else "数で書きます");
        return null;
    }

    fn list(c: *Checker, o: Obj, key: []const u8, path: []const u8, min: usize) E!?[]const Value {
        if (o.get(key)) |v| {
            if (v == .array) {
                if (v.array.items.len >= min) return v.array.items;
                try c.err(try c.at(path, key), try c.fmt("{d} 個以上要ります", .{min}));
            } else try c.err(try c.at(path, key), "配列で書きます");
        } else try c.err(try c.at(path, key), "配列が要ります");
        return null;
    }

    fn oneOf(c: *Checker, o: Obj, key: []const u8, path: []const u8, values: []const []const u8) E!?[]const u8 {
        const v = o.get(key) orelse return null;
        if (v == .string) {
            for (values) |x| if (eq(x, v.string)) return v.string;
        }
        try c.err(try c.at(path, key), try c.oneOfWords(values));
        return null;
    }

    fn oneOfWords(c: *Checker, values: []const []const u8) E![]const u8 {
        const said = try c.arena.alloc([]const u8, values.len);
        for (values, said) |x, *s| s.* = try c.fmt("\"{s}\"", .{x});
        return c.fmt("{s} のどれかです", .{try std.mem.join(c.arena, "・", said)});
    }

    fn numbers(c: *Checker, o: Obj, key: []const u8, path: []const u8, min: usize) E!?[]const f64 {
        const v = o.get(key) orelse return null;
        const got: ?[]const f64 = got: {
            if (v != .array) break :got null;
            const out = try c.arena.alloc(f64, v.array.items.len);
            for (v.array.items, out) |x, *y| y.* = Value.asFloat(x) orelse break :got null;
            break :got out;
        };
        const out = got orelse {
            try c.err(try c.at(path, key), "数の配列で書きます");
            return null;
        };
        if (out.len < min) try c.warn(try c.at(path, key), try c.fmt("{d} 個未満なので、小さな線は出ません", .{min}));
        c.points += out.len;
        return out;
    }

    fn texts(c: *Checker, o: Obj, key: []const u8, path: []const u8) E!?[]const []const u8 {
        const v = o.get(key) orelse return null;
        const got: ?[]const []const u8 = got: {
            if (v != .array) break :got null;
            const out = try c.arena.alloc([]const u8, v.array.items.len);
            for (v.array.items, out) |x, *y| y.* = Value.asString(x) orelse break :got null;
            break :got out;
        };
        if (got == null) try c.err(try c.at(path, key), "文字列の配列で書きます");
        return got;
    }

    fn format(c: *Checker, o: Obj, path: []const u8) E!?Value {
        const v0 = o.get("format") orelse return null;
        const p = try c.at(path, "format");
        if (v0 != .object) {
            try c.err(p, "オブジェクトで書きます");
            return null;
        }
        const v = v0.object;
        var f: Obj = .empty;
        const style = try c.oneOf(v, "style", p, &.{ "number", "percent", "currency", "duration" });
        try put(c.arena, &f, "style", optStr(style));
        if (v.get("unit")) |unit| {
            if (unit == .string and js.utf16Index(unit.string, unit.string.len) <= 8) {
                try f.put(c.arena, "unit", unit);
            } else try c.err(try c.at(p, "unit"), "8 文字までの文字列で書きます");
        }
        var currency = false;
        if (v.get("currency")) |x| {
            if (x == .string and isCurrency(x.string)) {
                try f.put(c.arena, "currency", x);
                currency = true;
            } else try c.err(try c.at(p, "currency"), "ISO 4217 の 3 文字（JPY・USD）で書きます");
        }
        if (v.get("digits")) |x| {
            const d = Value.asFloat(x);
            if (d != null and @trunc(d.?) == d.? and d.? >= 0 and d.? <= 6) {
                try f.put(c.arena, "digits", n(d.?));
            } else try c.err(try c.at(p, "digits"), "0〜6 の整数で書きます");
        }
        if (v.get("compact")) |x| {
            if (x == .bool) {
                try f.put(c.arena, "compact", x);
            } else try c.err(try c.at(p, "compact"), "true か false で書きます");
        }
        if (currency and !(style != null and eq(style.?, "currency"))) {
            try c.warn(try c.at(p, "currency"), "style が currency でないので、通貨は使われません");
        }
        return .{ .object = f };
    }

    /// Points with a date, put in the order of their dates, one for each date.
    fn series(c: *Checker, o: Obj, key: []const u8, path: []const u8, min: usize) E!?[]const Dated {
        const items = try c.list(o, key, path, min) orelse return null;
        const here = try c.at(path, key);
        var out: std.ArrayList(Dated) = .empty;
        for (items, 0..) |raw0, i| {
            const p = try c.atI(here, i);
            const raw = asObj(raw0) orelse {
                try c.err(p, "{ \"date\", \"value\" } で書きます");
                continue;
            };
            const dated = isDate(raw.get("date"));
            if (!dated) try c.err(try c.at(p, "date"), "YYYY-MM-DD で書きます");
            const value = try c.num(raw, "value", p, true);
            if (dated and value != null) {
                const date = raw.get("date").?.string;
                var item: Obj = .empty;
                try item.put(c.arena, "date", str(date));
                try item.put(c.arena, "value", n(value.?));
                try out.append(c.arena, .{ .date = date, .value = item });
            }
        }
        c.points += out.items.len;
        return try c.byDate(out.items, here);
    }

    /// The items in the order of their dates (a stable sort), the later of two with the same date kept in the place of
    /// the first, as a Map of JavaScript keeps it.
    fn byDate(c: *Checker, items: []const Dated, path: []const u8) E![]const Dated {
        const sorted = try c.arena.dupe(Dated, items);
        std.mem.sort(Dated, sorted, {}, struct {
            fn lessThan(_: void, a: Dated, b: Dated) bool {
                return std.mem.lessThan(u8, a.date, b.date);
            }
        }.lessThan);
        for (sorted, items) |a, b| {
            if (a.value.keys().ptr != b.value.keys().ptr) {
                try c.warn(path, "日付の順に並べ替えました");
                break;
            }
        }
        var seen: std.array_hash_map.String(Dated) = .empty;
        for (sorted) |x| try seen.put(c.arena, x.date, x);
        if (seen.count() < sorted.len) {
            try c.warn(path, try c.fmt("同じ日付が {d} 個あったので、後のほうを残しました", .{sorted.len - seen.count()}));
        }
        return seen.values();
    }
};

// ---- Each component ------------------------------------------------------------------------------------------------

fn statCard(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const items = try c.list(o, "stats", "", 1) orelse return null;
    if (items.len > 4) try c.warn("stats", try c.fmt("{d} 個あります。5 個以上は表のほうが読みやすいです", .{items.len}));
    var stats: json.Array = .empty;
    for (items, 0..) |raw0, i| {
        const p = try c.atI("stats", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "オブジェクトで書きます");
            try stats.append(a, .null);
            continue;
        };
        const label = try c.text(raw, "label", p, true);
        const value = try c.num(raw, "value", p, true);
        const trend = try c.numbers(raw, "trend", p, 2);
        const trend_labels = try c.texts(raw, "trendLabels", p);
        if (trend != null and trend_labels != null and trend.?.len != trend_labels.?.len) {
            try c.warn(try c.at(p, "trendLabels"), "trend と同じ数にします");
        }
        const previous = try c.num(raw, "previous", p, false);
        const delta = try c.num(raw, "delta", p, false);
        const good_when = try c.oneOf(raw, "goodWhen", p, &.{ "up", "down", "neither" });
        if (good_when == null) if (label) |l| if (badWhenUp(l) and (previous != null or delta != null)) {
            try c.warn(try c.at(p, "goodWhen"), try c.fmt("「{s}」は増えると悪い指標に見えます。そうなら \"goodWhen\": \"down\" にします", .{l}));
        };
        const period = try c.text(raw, "period", p, false);
        const fmt = try c.format(raw, p);
        c.points += 1;
        var s: Obj = .empty;
        try put(a, &s, "label", optStr(label));
        try put(a, &s, "value", optNum(value));
        try put(a, &s, "trend", if (trend) |t| try numbersValue(a, t) else null);
        try put(a, &s, "trendLabels", if (trend_labels) |l| try textsValue(a, l) else null);
        try put(a, &s, "previous", optNum(previous));
        try put(a, &s, "delta", optNum(delta));
        try put(a, &s, "goodWhen", optStr(good_when));
        try put(a, &s, "period", optStr(period));
        try put(a, &s, "format", fmt);
        try stats.append(a, .{ .object = s });
    }
    var body: Obj = .empty;
    try body.put(a, "stats", arr(stats));
    return body;
}

fn barChart(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const variant = try c.oneOf(o, "variant", "", &.{ "grouped", "stacked" });
    const series_raw0 = try c.list(o, "series", "", 1);
    const data_raw0 = try c.list(o, "data", "", 1);
    const series_raw = series_raw0 orelse return null;
    const data_raw = data_raw0 orelse return null;
    var keys: std.array_hash_map.String(void) = .empty;
    var series: json.Array = .empty;
    for (series_raw, 0..) |raw0, i| {
        const p = try c.atI("series", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "{ \"key\", \"label\" } で書きます");
            try series.append(a, .null);
            continue;
        };
        const key = try c.text(raw, "key", p, true);
        const label = try c.text(raw, "label", p, true);
        if (key) |k| {
            if (keys.contains(k)) try c.err(try c.at(p, "key"), try c.fmt("key「{s}」が重なっています", .{k}));
            try keys.put(a, k, {});
        }
        var s: Obj = .empty;
        try put(a, &s, "key", optStr(key));
        try put(a, &s, "label", optStr(label));
        try series.append(a, .{ .object = s });
    }
    if (series.items.len > MAX_SERIES) {
        try c.err("series", TOO_MANY);
    } else if (series.items.len > 5) {
        try c.warn("series", "系列が 5 を超えると色で見分けにくくなります");
    }
    if (data_raw.len > 24) {
        try c.warn("data", try c.fmt("項目が {d} 個あります。24 を超えると横軸のラベルが間引かれます", .{data_raw.len}));
    }
    var negatives: usize = 0;
    var data: json.Array = .empty;
    for (data_raw, 0..) |raw0, i| {
        const p = try c.atI("data", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "オブジェクトで書きます");
            try data.append(a, .null);
            continue;
        };
        const label = try c.text(raw, "label", p, true);
        var row: Obj = .empty;
        try put(a, &row, "label", optStr(label));
        for (keys.keys()) |k| {
            const v = raw.get(k) orelse {
                try c.warn(try c.at(p, k), "値がないので 0 として描きます");
                continue;
            };
            if (Value.asFloat(v)) |x| {
                if (x < 0.0) negatives += 1;
                try row.put(a, k, n(x));
                c.points += 1;
            } else try c.err(try c.at(p, k), "数で書きます");
        }
        for (try js.entries(a, raw)) |e| {
            if (!eq(e.key, "label") and !keys.contains(e.key)) try c.warn(try c.at(p, e.key), "series に無い key です（描きません）");
        }
        try data.append(a, .{ .object = row });
    }
    if (negatives > 0) {
        try c.warn("data", try c.fmt("負の値が {d} 個あります。棒グラフでは 0 として描かれるので、増減は文か表で伝えます", .{negatives}));
    }
    var body: Obj = .empty;
    try put(a, &body, "variant", optStr(variant));
    try body.put(a, "series", arr(series));
    try body.put(a, "data", arr(data));
    return body;
}

fn donutChart(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const variant = try c.oneOf(o, "variant", "", &.{ "donut", "semi" });
    const center_label = try c.text(o, "centerLabel", "", false);
    const items = try c.list(o, "data", "", 1) orelse return null;
    var total: f64 = 0.0;
    var data: json.Array = .empty;
    for (items, 0..) |raw0, i| {
        const p = try c.atI("data", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "{ \"label\", \"value\" } で書きます");
            try data.append(a, .null);
            continue;
        };
        const label = try c.text(raw, "label", p, true);
        const value = try c.num(raw, "value", p, true);
        if (value) |v| if (v < 0.0) try c.warn(try c.at(p, "value"), "負の値は 0 として描かれます");
        total += @max(value orelse 0.0, 0.0);
        c.points += 1;
        var d: Obj = .empty;
        try put(a, &d, "label", optStr(label));
        try put(a, &d, "value", optNum(value));
        try data.append(a, .{ .object = d });
    }
    if (items.len > MAX_SERIES) {
        try c.err("data", TOO_MANY);
    } else if (items.len > 5) {
        try c.warn("data", try c.fmt("項目が {d} 個あります。6 個以上は角度で見分けにくいので、bar-chart を勧めます", .{items.len}));
    }
    if (items.len == 1 and !(variant != null and eq(variant.?, "semi"))) {
        try c.warn("data", "項目が 1 つだけです。割合を見せるなら、残りも項目にします");
    }
    if (total == 0.0 and c.errors.items.len == 0) try c.err("data", "合計が 0 なので描けません");
    var body: Obj = .empty;
    try put(a, &body, "variant", optStr(variant));
    try put(a, &body, "centerLabel", optStr(center_label));
    try body.put(a, "data", arr(data));
    return body;
}

fn funnelChart(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const items = try c.list(o, "stages", "", 2) orelse return null;
    const Stage = struct { label: ?[]const u8, value: ?f64 };
    var stages: std.ArrayList(?Stage) = .empty;
    for (items, 0..) |raw0, i| {
        const p = try c.atI("stages", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "{ \"label\", \"value\" } で書きます");
            try stages.append(a, null);
            continue;
        };
        const label = try c.text(raw, "label", p, true);
        const value = try c.num(raw, "value", p, true);
        if (value) |v| if (v < 0.0) try c.err(try c.at(p, "value"), "負の値は書けません");
        c.points += 1;
        try stages.append(a, .{ .label = label, .value = value });
    }
    var i: usize = 1;
    while (i < stages.items.len) : (i += 1) {
        const now = stages.items[i] orelse continue;
        const prev = stages.items[i - 1] orelse continue;
        if (now.value == null or prev.value == null or !(now.value.? > prev.value.?)) continue;
        try c.warn(try c.atI("stages", i), try c.fmt(
            "前の段階（{s}）より多いので、抜けた割合がマイナスになります。順に減る流れでなければ bar-chart を勧めます",
            .{prev.label orelse "undefined"},
        ));
    }
    var out: json.Array = .empty;
    for (stages.items) |s| {
        if (s) |x| {
            var stage: Obj = .empty;
            try put(a, &stage, "label", optStr(x.label));
            try put(a, &stage, "value", optNum(x.value));
            try out.append(a, .{ .object = stage });
        } else try out.append(a, .null);
    }
    var body: Obj = .empty;
    try body.put(a, "stages", arr(out));
    return body;
}

fn areaChart(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const raw: Obj = raw: {
        if (asObj(o.get("ranges"))) |r| if (r.count() > 0) break :raw r;
        try c.err("ranges", "{ \"<期間>\": [{ \"date\", \"value\" }] } で書きます");
        return null;
    };
    var ranges: Obj = .empty;
    for (try js.entries(a, raw)) |e| {
        if (try c.series(raw, e.key, "ranges", 2)) |s| try ranges.put(a, e.key, try datedValues(a, s));
    }
    if (raw.count() > 4) try c.warn("ranges", "期間の切替が 5 つ以上あると、ボタンが狭い画面に収まりません");
    const good_when = try c.oneOf(o, "goodWhen", "", &.{ "up", "down", "neither" });
    if (good_when == null) if (Value.asString(o.get("title"))) |title| if (badWhenUp(title)) {
        try c.warn("goodWhen", try c.fmt("「{s}」は増えると悪い量に見えます。そうなら \"goodWhen\": \"down\" にします", .{title}));
    };
    var default_range = try c.text(o, "defaultRange", "", false);
    if (default_range) |d| if (!ranges.contains(d)) {
        try c.warn("defaultRange", try c.fmt("ranges に「{s}」が無いので、最初の期間を出します", .{d}));
        default_range = null;
    };
    var body: Obj = .empty;
    try put(a, &body, "defaultRange", optStr(default_range));
    try put(a, &body, "goodWhen", optStr(good_when));
    try body.put(a, "ranges", .{ .object = ranges });
    return body;
}

fn heatmap(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const unit = try c.text(o, "unit", "", false);
    if (unit == null) {
        try c.warn("unit", "数えているもの（「コミット」「セッション」）を unit に書くと、ツールチップが読みやすくなります");
    }
    const days = try c.series(o, "days", "", 1) orelse return null;
    for (days) |d| {
        if (Value.asFloat(d.value.get("value"))) |v| if (v < 0.0) {
            try c.err("days", "負の値は書けません");
            break;
        };
    }
    if (days.len > 371) try c.warn("days", "直近の 53 週だけを描きます");
    if (days.len < 14) try c.warn("days", "期間が 2 週間より短いと、ムラが見えません。bar-chart のほうが向きます");
    var body: Obj = .empty;
    try put(a, &body, "unit", optStr(unit));
    try body.put(a, "days", try datedValues(a, days));
    return body;
}

fn trafficCard(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const unit = try c.text(o, "unit", "", false);
    const channels_raw0 = try c.list(o, "channels", "", 1);
    const ranges_raw0 = try c.list(o, "ranges", "", 1);
    const channels_raw = channels_raw0 orelse return null;
    const ranges_raw = ranges_raw0 orelse return null;
    var ids: std.array_hash_map.String(void) = .empty;
    var channels: json.Array = .empty;
    for (channels_raw, 0..) |raw0, i| {
        const p = try c.atI("channels", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "{ \"id\", \"label\" } で書きます");
            try channels.append(a, .null);
            continue;
        };
        const id = try c.text(raw, "id", p, true);
        const label = try c.text(raw, "label", p, true);
        if (id) |x| try ids.put(a, x, {});
        var ch: Obj = .empty;
        try put(a, &ch, "id", optStr(id));
        try put(a, &ch, "label", optStr(label));
        try channels.append(a, .{ .object = ch });
    }
    if (channels.items.len > MAX_SERIES) {
        try c.err("channels", TOO_MANY);
    } else if (channels.items.len > 5) {
        try c.warn("channels", "出どころが 5 を超えると色で見分けにくくなります");
    }
    var ranges: json.Array = .empty;
    for (ranges_raw, 0..) |raw0, i| {
        const p = try c.atI("ranges", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "オブジェクトで書きます");
            try ranges.append(a, .null);
            continue;
        };
        const id = try c.text(raw, "id", p, true);
        const label = try c.text(raw, "label", p, true);
        const caption = try c.text(raw, "caption", p, false);
        const points_raw = try c.list(raw, "points", p, 1);
        var points: json.Array = .empty;
        for (points_raw orelse &.{}, 0..) |pt0, j| {
            const pp = try c.atI(try c.at(p, "points"), j);
            const pt: ?Obj = asObj(pt0);
            const values_raw: ?Obj = if (pt) |x| asObj(x.get("values")) else null;
            if (values_raw == null) {
                try c.err(pp, "{ \"label\", \"values\": { \"<id>\": 数 } } で書きます");
                try points.append(a, .null);
                continue;
            }
            const plabel = try c.text(pt.?, "label", pp, true);
            var values: Obj = .empty;
            for (ids.keys()) |x| {
                const place = try c.at(try c.at(pp, "values"), x);
                if (values_raw.?.get(x)) |v| {
                    const num = Value.asFloat(v);
                    if (num != null and num.? >= 0.0) {
                        try values.put(a, x, n(num.?));
                    } else try c.err(place, "0 以上の数で書きます");
                } else try c.warn(place, "値がないので 0 として描きます");
                c.points += 1;
            }
            var point: Obj = .empty;
            try put(a, &point, "label", optStr(plabel));
            try point.put(a, "values", .{ .object = values });
            try points.append(a, .{ .object = point });
        }
        var r: Obj = .empty;
        try put(a, &r, "id", optStr(id));
        try put(a, &r, "label", optStr(label));
        try put(a, &r, "caption", optStr(caption));
        try r.put(a, "points", arr(points));
        try ranges.append(a, .{ .object = r });
    }
    var body: Obj = .empty;
    try put(a, &body, "unit", optStr(unit));
    try body.put(a, "channels", arr(channels));
    try body.put(a, "ranges", arr(ranges));
    return body;
}

/// The currency of the block (ISO 4217), and an error where it is not one.
fn blockCurrency(o: Obj, c: *Checker) E!?[]const u8 {
    var currency: ?[]const u8 = null;
    if (Value.asString(o.get("currency"))) |s| if (isCurrency(s)) {
        currency = s;
    };
    if (o.contains("currency") and currency == null) try c.err("currency", "ISO 4217 の 3 文字（JPY・USD）で書きます");
    return currency;
}

fn earnings(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const currency = try blockCurrency(o, c);
    const good_when = try c.oneOf(o, "goodWhen", "", &.{ "up", "down" });
    if (good_when == null) if (Value.asString(o.get("title"))) |title| if (badWhenUp(title)) {
        try c.warn("goodWhen", try c.fmt("「{s}」は増えると悪い金額に見えます。そうなら \"goodWhen\": \"down\" にします", .{title}));
    };
    const items = try c.list(o, "periods", "", 1) orelse return null;
    var periods: json.Array = .empty;
    for (items, 0..) |raw0, i| {
        const p = try c.atI("periods", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "オブジェクトで書きます");
            try periods.append(a, .null);
            continue;
        };
        const id = try c.text(raw, "id", p, true);
        const label = try c.text(raw, "label", p, true);
        const comparison = try c.text(raw, "comparison", p, false);
        const previous = try c.num(raw, "previous", p, false);
        const trend = try c.numbers(raw, "trend", p, 2);
        if (trend == null) try c.err(try c.at(p, "trend"), "推移の数の配列が要ります");
        const trend_labels = try c.texts(raw, "trendLabels", p);
        if (trend != null and trend_labels != null and trend.?.len != trend_labels.?.len) {
            try c.warn(try c.at(p, "trendLabels"), "trend と同じ数にします");
        }
        const sources_raw = try c.list(raw, "sources", p, 1);
        if (sources_raw) |s| if (s.len > MAX_SERIES) try c.err(try c.at(p, "sources"), TOO_MANY);
        var sources: json.Array = .empty;
        for (sources_raw orelse &.{}, 0..) |s0, j| {
            const sp = try c.atI(try c.at(p, "sources"), j);
            const s = asObj(s0) orelse {
                try c.err(sp, "{ \"id\", \"label\", \"amount\" } で書きます");
                try sources.append(a, .null);
                continue;
            };
            const amount = try c.num(s, "amount", sp, true);
            if (amount) |x| if (x < 0.0) try c.err(try c.at(sp, "amount"), "0 以上で書きます");
            c.points += 1;
            const sid = try c.text(s, "id", sp, true);
            const slabel = try c.text(s, "label", sp, true);
            const change = try c.num(s, "change", sp, false);
            var out: Obj = .empty;
            try put(a, &out, "id", optStr(sid));
            try put(a, &out, "label", optStr(slabel));
            try put(a, &out, "amount", optNum(amount));
            try put(a, &out, "change", optNum(change));
            try sources.append(a, .{ .object = out });
        }
        var period: Obj = .empty;
        try put(a, &period, "id", optStr(id));
        try put(a, &period, "label", optStr(label));
        try put(a, &period, "comparison", optStr(comparison));
        try put(a, &period, "previous", optNum(previous));
        try put(a, &period, "trend", if (trend) |t| try numbersValue(a, t) else null);
        try put(a, &period, "trendLabels", if (trend_labels) |l| try textsValue(a, l) else null);
        try period.put(a, "sources", arr(sources));
        try periods.append(a, .{ .object = period });
    }
    var body: Obj = .empty;
    try put(a, &body, "currency", optStr(currency));
    try put(a, &body, "goodWhen", optStr(good_when));
    try body.put(a, "periods", arr(periods));
    return body;
}

fn candlestick(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const symbol = try c.text(o, "symbol", "", true);
    const name = try c.text(o, "name", "", false);
    const exchange = try c.text(o, "exchange", "", false);
    const currency = try blockCurrency(o, c);
    const items = try c.list(o, "bars", "", 2) orelse return null;
    var broken: usize = 0;
    var bars: std.ArrayList(Dated) = .empty;
    for (items, 0..) |raw0, i| {
        const p = try c.atI("bars", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "オブジェクトで書きます");
            continue;
        };
        const dated = isDate(raw.get("time"));
        if (!dated) try c.err(try c.at(p, "time"), "YYYY-MM-DD で書きます");
        const open = try c.num(raw, "open", p, true);
        const high = try c.num(raw, "high", p, true);
        const low = try c.num(raw, "low", p, true);
        const close = try c.num(raw, "close", p, true);
        const volume = try c.num(raw, "volume", p, false);
        if (open == null or high == null or low == null or close == null or !dated) continue;
        if (high.? < @max(open.?, close.?) or low.? > @min(open.?, close.?)) {
            if (broken < 3) try c.err(p, "高値が始値・終値より低いか、安値が始値・終値より高くなっています");
            broken += 1;
        }
        c.points += 1;
        const date = raw.get("time").?.string;
        var bar: Obj = .empty;
        try bar.put(a, "time", str(date));
        try bar.put(a, "open", n(open.?));
        try bar.put(a, "high", n(high.?));
        try bar.put(a, "low", n(low.?));
        try bar.put(a, "close", n(close.?));
        try put(a, &bar, "volume", optNum(volume));
        try bars.append(a, .{ .date = date, .value = bar });
    }
    if (broken > 3) try c.err("bars", try c.fmt("ほかにも {d} 本、値の食い違う足があります", .{broken - 3}));
    const sorted = try c.byDate(bars.items, "bars");
    var body: Obj = .empty;
    try put(a, &body, "symbol", optStr(symbol));
    try put(a, &body, "name", optStr(name));
    try put(a, &body, "exchange", optStr(exchange));
    try put(a, &body, "currency", optStr(currency));
    try body.put(a, "bars", try datedValues(a, sorted));
    return body;
}

/// The kinds of a table's columns.
const COLUMN_TYPES = [_][]const u8{ "text", "number", "sparkline", "delta" };

/// A table (the tables of a reply). Its cells are not points: a table is held to its rows, its cells and the size of
/// its JSON.
fn dataTable(o: Obj, c: *Checker) E!?Obj {
    const a = c.arena;
    const points = c.points;
    const columns_raw0 = try c.list(o, "columns", "", 1);
    const rows_raw0 = try c.list(o, "rows", "", 1);
    const columns_raw = columns_raw0 orelse return null;
    const rows_raw = rows_raw0 orelse return null;
    if (columns_raw.len > MAX_COLUMNS) try c.err("columns", try c.fmt("列は {d} つまでです", .{MAX_COLUMNS}));
    // The columns' keys, and the kind of those whose kind could be read.
    var keys: std.array_hash_map.String(void) = .empty;
    var kinds: std.array_hash_map.String([]const u8) = .empty;
    var columns: json.Array = .empty;
    for (columns_raw, 0..) |raw0, i| {
        const p = try c.atI("columns", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "{ \"key\", \"label\", \"type\" } で書きます");
            try columns.append(a, .null);
            continue;
        };
        const key = try c.text(raw, "key", p, true);
        const label = try c.text(raw, "label", p, true);
        var twice = false;
        if (key) |k| {
            twice = keys.contains(k);
            if (twice) try c.err(try c.at(p, "key"), try c.fmt("key「{s}」が重なっています", .{k}));
            try keys.put(a, k, {});
        }
        const kind = try c.oneOf(raw, "type", p, &COLUMN_TYPES);
        if (!raw.contains("type")) try c.err(try c.at(p, "type"), try c.oneOfWords(&COLUMN_TYPES));
        if (key != null and kind != null and !twice) try kinds.put(a, key.?, kind.?);
        var primary: ?bool = null;
        if (raw.get("primary")) |v| {
            if (v == .bool) {
                primary = v.bool;
            } else try c.err(try c.at(p, "primary"), "true か false で書きます");
        }
        // format and goodWhen are checked in every column; one of the right shape in a column that does not use it is
        // left out.
        const errors = c.errors.items.len;
        var fmt = try c.format(raw, p);
        if (fmt != null and c.errors.items.len == errors and kind != null and (eq(kind.?, "text") or eq(kind.?, "delta"))) {
            try c.warn(try c.at(p, "format"), "number・sparkline の列でないので、format は使われません");
            fmt = null;
        }
        var good_when = try c.oneOf(raw, "goodWhen", p, &.{ "up", "down", "neither" });
        if (good_when != null and kind != null and !eq(kind.?, "delta")) {
            try c.warn(try c.at(p, "goodWhen"), "delta の列でないので、goodWhen は使われません");
            good_when = null;
        }
        if (kind != null and eq(kind.?, "delta") and !raw.contains("goodWhen")) if (label) |l| if (badWhenUp(l)) {
            try c.warn(try c.at(p, "goodWhen"), try c.fmt("「{s}」は増えると悪い指標に見えます。そうなら \"goodWhen\": \"down\" にします", .{l}));
        };
        var col: Obj = .empty;
        try put(a, &col, "key", optStr(key));
        try put(a, &col, "label", optStr(label));
        try put(a, &col, "type", optStr(kind));
        try put(a, &col, "primary", if (primary) |b| Value{ .bool = b } else null);
        try put(a, &col, "format", fmt);
        try put(a, &col, "goodWhen", optStr(good_when));
        try columns.append(a, .{ .object = col });
    }
    if (rows_raw.len > MAX_ROWS) try c.err("rows", try c.fmt("行は {d} までです", .{MAX_ROWS}));
    const cells = rows_raw.len * columns_raw.len;
    if (cells > MAX_CELLS) try c.err("rows", try c.fmt("セルが {d} 個あります。{d} 個までにします", .{ cells, MAX_CELLS }));
    var rows: json.Array = .empty;
    for (rows_raw, 0..) |raw0, i| {
        const p = try c.atI("rows", i);
        const raw = asObj(raw0) orelse {
            try c.err(p, "オブジェクトで書きます");
            try rows.append(a, .null);
            continue;
        };
        var row: Obj = .empty;
        for (kinds.keys(), kinds.values()) |key, kind| {
            // A cell that is not there (or null) is empty.
            const v = raw.get(key) orelse continue;
            if (v == .null) continue;
            var cell: ?Value = null;
            if (eq(kind, "text")) {
                switch (v) {
                    .string, .int, .uint, .float => cell = v,
                    else => try c.err(try c.at(p, key), "文字列か数で書きます"),
                }
            } else if (eq(kind, "sparkline")) {
                if (try c.numbers(raw, key, p, 2)) |t| cell = try numbersValue(a, t);
            } else {
                cell = optNum(try c.num(raw, key, p, false));
            }
            try put(a, &row, key, cell);
        }
        for (try js.entries(a, raw)) |e| {
            if (!keys.contains(e.key)) try c.warn(try c.at(p, e.key), "columns に無い key です（出しません）");
        }
        try rows.append(a, .{ .object = row });
    }
    var default_sort: ?Value = null;
    if (o.get("defaultSort")) |v| {
        if (v == .object) {
            const s = v.object;
            const key = try c.text(s, "key", "defaultSort", true);
            const dir = try c.oneOf(s, "dir", "defaultSort", &.{ "asc", "desc" });
            if (key) |k| {
                if (!keys.contains(k)) {
                    try c.warn("defaultSort.key", try c.fmt("columns に「{s}」が無いので、並べ替えずに出します", .{k}));
                } else if (kinds.get(k) != null and eq(kinds.get(k).?, "sparkline")) {
                    try c.warn("defaultSort.key", "sparkline の列では並べ替えられません");
                } else {
                    var sort: Obj = .empty;
                    try sort.put(a, "key", str(k));
                    try sort.put(a, "dir", str(dir orelse "asc"));
                    default_sort = .{ .object = sort };
                }
            }
        } else try c.err("defaultSort", "{ \"key\", \"dir\" } で書きます");
    }
    // The numbers of the sparklines are not points either.
    c.points = points;
    var body: Obj = .empty;
    try body.put(a, "columns", arr(columns));
    try body.put(a, "rows", arr(rows));
    try put(a, &body, "defaultSort", default_sort);
    return body;
}

const Check = *const fn (Obj, *Checker) E!?Obj;

const Component = struct { id: []const u8, check: Check, keys: []const []const u8 };

/// Each component's check, and the keys of its own that the block may have.
const COMPONENTS = [_]Component{
    .{ .id = "stat-card", .check = statCard, .keys = &.{"stats"} },
    .{ .id = "bar-chart", .check = barChart, .keys = &.{ "variant", "series", "data" } },
    .{ .id = "donut-chart", .check = donutChart, .keys = &.{ "variant", "centerLabel", "data" } },
    .{ .id = "funnel-chart", .check = funnelChart, .keys = &.{"stages"} },
    .{ .id = "interactive-area-chart", .check = areaChart, .keys = &.{ "defaultRange", "goodWhen", "ranges" } },
    .{ .id = "activity-heatmap", .check = heatmap, .keys = &.{ "unit", "days" } },
    .{ .id = "traffic-card", .check = trafficCard, .keys = &.{ "unit", "channels", "ranges" } },
    .{ .id = "earnings", .check = earnings, .keys = &.{ "currency", "goodWhen", "periods" } },
    .{ .id = "candlestick-chart", .check = candlestick, .keys = &.{ "symbol", "name", "exchange", "currency", "bars" } },
    .{ .id = DATA_TABLE, .check = dataTable, .keys = &.{ "columns", "rows", "defaultSort" } },
};

/// data-table only with the tables (`table`).
fn checkOf(component: []const u8, table: bool) ?Component {
    for (COMPONENTS) |x| {
        if (eq(x.id, component) and (table or !eq(x.id, DATA_TABLE))) return x;
    }
    return null;
}

fn names(c: *Checker, table: bool) E![]const u8 {
    var ids: std.ArrayList([]const u8) = .empty;
    for (visuals.catalog(table)) |x| try ids.append(c.arena, x.id);
    return std.mem.join(c.arena, "・", ids.items);
}

/// The JSON of a block, from what the agent gave: the JSON itself, or the block with its fence (```gasho-ui … ```).
pub fn unfence(input: []const u8) []const u8 {
    const t = js.trim(input);
    if (!std.mem.startsWith(u8, t, "```")) return input;
    const rest = t[3..];
    // The fence's first line (its language) goes; so does the closing fence, if there is one.
    var body: []const u8 = if (std.mem.findScalar(u8, rest, '\n')) |i| rest[i + 1 ..] else "";
    body = js.trimEnd(body);
    if (std.mem.endsWith(u8, body, "```")) body = body[0 .. body.len - 3];
    return js.trimEnd(body);
}

fn failed(c: *Checker, component: ?[]const u8) CheckResult {
    return .{ .ok = false, .errors = c.errors.items, .warnings = c.warnings.items, .component = component };
}

/// Checks the JSON of a gasho-ui block (checkVisual of check.ts). `table`: whether data-table is a component (the
/// tables of a reply); without it, it is one that is not there. What it gives is in `arena` (and may point into
/// `input`).
pub fn checkVisual(arena: Allocator, input: []const u8, table: bool) E!CheckResult {
    var checker: Checker = .{ .arena = arena };
    const c = &checker;
    if (input.len > MAX_JSON_BYTES) {
        try c.err("", try c.fmt("JSON が {d} KB を超えています。点を減らすか、まとめます", .{MAX_JSON_BYTES / 1024}));
        return failed(c, null);
    }
    var diag: json.Diagnostic = .{};
    const parsed = json.parseWith(arena, input, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => {
            const hint = if (trailingComma(input))
                "（最後の要素の後ろの「,」を消します）"
            else if (std.mem.find(u8, input, "//") != null or std.mem.find(u8, input, "/*") != null)
                "（JSON にコメントは書けません）"
            else
                "";
            if (hint.len == 0) {
                try c.err("", try c.fmt("JSON として読めません：{f}", .{diag}));
            } else {
                try c.err("", try c.fmt("JSON として読めません{s}", .{hint}));
            }
            return failed(c, null);
        },
    };
    if (parsed != .object) {
        try c.err("", "JSON のオブジェクト（{ … }）で書きます");
        return failed(c, null);
    }
    const value = parsed.object;
    const component: []const u8 = component: {
        if (Value.asString(value.get("component"))) |s| if (s.len > 0) break :component s;
        try c.err("component", try c.fmt("部品の名前が要ります（{s}）", .{try names(c, table)}));
        return failed(c, null);
    };
    if (visuals.notInReplies(component)) |why| {
        try c.err("component", try c.fmt("{s}：{s}", .{ component, why }));
        return failed(c, component);
    }
    const chosen = checkOf(component, table) orelse {
        try c.err("component", try c.fmt("「{s}」という部品はありません（{s}）", .{ component, try names(c, table) }));
        return failed(c, component);
    };
    if (value.get("v")) |v| {
        const one = Value.asFloat(v);
        if (one == null or one.? != 1.0) try c.err("v", "形の版は 1 です");
    }
    const title = try c.text(value, "title", "", false);
    const caption = try c.text(value, "caption", "", false);
    const source = try c.text(value, "source", "", false);
    const fmt = try c.format(value, "");
    if (title == null and !eq(component, "candlestick-chart") and !eq(component, "stat-card")) {
        try c.warn("title", "題（title）を付けると、何の図かが文を読まなくてもわかります");
    }
    if (source == null) try c.warn("source", "数の出どころ（source）を書くと、読む人が確かめられます");
    const body = try chosen.check(value, c);
    if (c.points > MAX_POINTS) try c.err("", try c.fmt("点が {d} 個あります。{d} 個までにします", .{ c.points, MAX_POINTS }));
    // A shape that could not be read (no body) leaves unknown which keys it uses: no warning about them then.
    if (body != null) {
        const known = [_][]const u8{ "v", "component", "title", "caption", "source", "format" };
        next: for (try js.entries(arena, value)) |e| {
            for (known) |k| if (eq(k, e.key)) continue :next;
            for (chosen.keys) |k| if (eq(k, e.key)) continue :next;
            try c.warn(e.key, "この部品では使わない項目です（無視します）");
        }
    }
    if (body == null or c.errors.items.len > 0) return failed(c, component);
    var spec: Obj = .empty;
    try spec.put(arena, "v", .{ .int = 1 });
    try spec.put(arena, "component", str(component));
    try put(arena, &spec, "title", optStr(title));
    try put(arena, &spec, "caption", optStr(caption));
    try put(arena, &spec, "source", optStr(source));
    try put(arena, &spec, "format", fmt);
    for (body.?.keys(), body.?.values()) |k, v| try spec.put(arena, k, v);
    return .{
        .ok = true,
        .errors = &.{},
        .warnings = c.warnings.items,
        .component = component,
        .block = try toBlock(arena, .{ .object = spec }),
    };
}

/// `/,\s*[}\]]/.test(input)`.
fn trailingComma(input: []const u8) bool {
    for (input, 0..) |b, i| {
        if (b != ',') continue;
        const rest = js.trimStart(input[i + 1 ..]);
        if (rest.len > 0 and (rest[0] == '}' or rest[0] == ']')) return true;
    }
    return false;
}

fn isLeaf(v: Value) bool {
    return v != .object and v != .array;
}

fn writeLeaf(arena: Allocator, v: Value, out: *std.ArrayList(u8)) E!void {
    switch (v) {
        .int, .uint, .float => try out.appendSlice(arena, try js.numberToString(arena, Value.asFloat(v).?)),
        // json.writeString escapes as js.rs's quote does.
        else => try out.appendSlice(arena, try js.stringify(arena, v)),
    }
}

/// The JSON with each leaf (an array or object with no array nor object in it) on one line: short, and easy to read.
pub fn stringify(arena: Allocator, value: Value, indent: []const u8) E![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try write(arena, value, indent, &out);
    return out.items;
}

fn write(arena: Allocator, value: Value, indent: []const u8, out: *std.ArrayList(u8)) E!void {
    switch (value) {
        .array => |a| {
            const flat = for (a.items) |v| {
                if (!isLeaf(v)) break false;
            } else true;
            if (flat) {
                try out.append(arena, '[');
                for (a.items, 0..) |v, i| {
                    if (i > 0) try out.appendSlice(arena, ", ");
                    try writeLeaf(arena, v, out);
                }
                try out.append(arena, ']');
            } else {
                const inner = try std.mem.concat(arena, u8, &.{ indent, "  " });
                try out.appendSlice(arena, "[\n");
                for (a.items, 0..) |v, i| {
                    if (i > 0) try out.appendSlice(arena, ",\n");
                    try out.appendSlice(arena, inner);
                    try write(arena, v, inner, out);
                }
                try out.append(arena, '\n');
                try out.appendSlice(arena, indent);
                try out.append(arena, ']');
            }
        },
        .object => |o| {
            const items = try js.entries(arena, o);
            const flat = for (items) |e| {
                if (!isLeaf(e.value)) break false;
            } else true;
            if (flat) {
                try out.appendSlice(arena, "{ ");
                for (items, 0..) |e, i| {
                    if (i > 0) try out.appendSlice(arena, ", ");
                    try writeLeaf(arena, str(e.key), out);
                    try out.appendSlice(arena, ": ");
                    try writeLeaf(arena, e.value, out);
                }
                try out.appendSlice(arena, " }");
            } else {
                const inner = try std.mem.concat(arena, u8, &.{ indent, "  " });
                try out.appendSlice(arena, "{\n");
                for (items, 0..) |e, i| {
                    if (i > 0) try out.appendSlice(arena, ",\n");
                    try out.appendSlice(arena, inner);
                    try writeLeaf(arena, str(e.key), out);
                    try out.appendSlice(arena, ": ");
                    try write(arena, e.value, inner, out);
                }
                try out.append(arena, '\n');
                try out.appendSlice(arena, indent);
                try out.append(arena, '}');
            }
        },
        else => try writeLeaf(arena, value, out),
    }
}

/// The block to place in a reply: the JSON in a gasho-ui fence.
pub fn toBlock(arena: Allocator, spec: Value) E![]const u8 {
    return std.fmt.allocPrint(arena, "```{s}\n{s}\n```", .{ visuals.VISUAL_LANG, try stringify(arena, spec, "") });
}

fn issuesText(arena: Allocator, title: []const u8, list: []const Issue) E![]const u8 {
    if (list.len == 0) return "";
    const lines = try arena.alloc([]const u8, list.len);
    for (list, lines) |i, *line| {
        const place = if (i.path.len == 0) "（全体）" else try std.fmt.allocPrint(arena, "`{s}`", .{i.path});
        line.* = try std.fmt.allocPrint(arena, "- {s}：{s}", .{ place, i.message });
    }
    return std.fmt.allocPrint(arena, "\n\n{s}：\n{s}", .{ title, try std.mem.join(arena, "\n", lines) });
}

/// What visual_check answers (mcp.rs `check_answer`): the errors and the warnings, and the block to place when there
/// is no error. `block` may have its fence. `table`: whether data-table is a component (the tables of a reply).
pub fn checkAnswer(arena: Allocator, block: []const u8, table: bool) E!Value {
    const r = try checkVisual(arena, unfence(block), table);
    var text: std.ArrayList(u8) = .empty;
    if (!r.ok) {
        try text.print(arena, "置けません。誤りが {d} 件あります。直して、もう一度通します。", .{r.errors.len});
    } else if (r.warnings.len == 0) {
        try text.appendSlice(arena, "置けます。");
    } else {
        try text.print(arena, "置けますが、警告が {d} 件あります。直せるものは直して、もう一度通します。", .{r.warnings.len});
    }
    try text.appendSlice(arena, try issuesText(arena, "誤り", r.errors));
    try text.appendSlice(arena, try issuesText(arena, "警告", r.warnings));
    if (r.block) |b| try text.print(arena, "\n\n返答には、次のブロックをそのまま置きます。\n\n{s}", .{b});
    var answer = try json.from(arena, .{
        .content = .{.{ .type = @as([]const u8, "text"), .text = @as([]const u8, text.items) }},
        .isError = false,
    });
    try json.put(arena, &answer, "structuredContent", try r.toJson(arena));
    return answer;
}
