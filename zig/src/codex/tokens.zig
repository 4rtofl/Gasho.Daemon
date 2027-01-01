// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The context window and the tokens of a session of Codex (codex_tokens.rs), from its app-server's
//! thread/tokenUsage/updated (4rtofl/Gasho.Epic#55). Codex's `total` adds up every reply of the thread, but starts
//! again from zero when a context overflows: what each report adds to it is counted instead, in all, per hour and per
//! day (as session/tokens.zig counts Claude Code's replies), and kept with the thread in codex-threads.json, so that a
//! restart counts nothing twice.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const int = @import("../proto/int.zig");
const p = @import("../proto/protocol.zig");
const token_days = @import("../session/token_days.zig");
const tokens_of = @import("../session/tokens.zig");
const DayTokens = token_days.DayTokens;

pub const Usage = tokens_of.Usage;
pub const HourUsage = tokens_of.HourUsage;
const HOUR = tokens_of.HOUR;
const TOKEN_HOURS = tokens_of.TOKEN_HOURS;

/// A count of the app-server's: an integer of 0 or more, a fraction rounded; 0 for anything else.
fn count(v: ?json.Value) i64 {
    const n = int.fromJson(v orelse return 0) orelse return 0;
    return @max(n, 0);
}

fn get(v: ?json.Value, key: []const u8) ?json.Value {
    return (v orelse return null).get(key);
}

/// A breakdown of the app-server's (TokenUsageBreakdown) in Gasho's kinds, which do not overlap: its `inputTokens`
/// holds the cached ones and those written to the cache (they come from the Responses API's `input_tokens_details`).
pub fn usageOfBreakdown(b: json.Value) Usage {
    const cache_read = count(b.get("cachedInputTokens"));
    const cache_write = count(b.get("cacheWriteInputTokens"));
    return .{
        .input = @max(count(b.get("inputTokens")) -| cache_read -| cache_write, 0),
        .output = count(b.get("outputTokens")),
        .cache_write = cache_write,
        .cache_read = cache_read,
    };
}

/// The context window a report (ThreadTokenUsage) gives: the latest reply's tokens (`last.totalTokens`, an estimate
/// after a compaction) over the model's window. Null when the app-server does not know the window. The same numbers
/// keep the time they were first reported at: a report is sent again with the account's rate limits.
pub fn contextOf(before: ?p.ContextWindow, usage: json.Value, now: i64) ?p.ContextWindow {
    const size = count(usage.get("modelContextWindow"));
    if (size == 0) return null;
    const used = count(get(usage.get("last"), "totalTokens"));
    if (before) |b| {
        if (b.used == used and b.size == size) return b;
    }
    const share = @as(f64, @floatFromInt(used)) / @as(f64, @floatFromInt(size)) * 100.0;
    return .{ .used = used, .size = size, .percent = @min(@round(share), 100.0), .at = now };
}

const Days = std.array_hash_map.String(i64);

/// What a thread has used: Codex's total as it last reported it, and what each report added to that, in all, per hour
/// (the last TOKEN_HOURS) and per day (the last year). What it holds is `gpa`'s: `deinit` frees it.
pub const ThreadUsage = struct {
    /// Null until Codex first reports, when what the thread had used before it was taken in is not known.
    seen_total: ?Usage = null,
    total: Usage = .{},
    hour_list: std.ArrayList(HourUsage) = .empty,
    /// The tokens used per day (Japan Standard Time), keys owned.
    day_map: Days = .empty,

    /// A thread started here: all it reports is its own, from zero.
    pub fn started() ThreadUsage {
        return fromBase(.{});
    }

    /// A thread forked from one whose total Codex last reported as `base`: the fork's total starts from it (Codex
    /// carries it over with the conversation copied), and only what is added to it is the fork's own.
    pub fn fromBase(base: Usage) ThreadUsage {
        return .{ .seen_total = base };
    }

    /// A thread taken in with what it had used before unknown (kept by a gasho-daemon that did not count its tokens,
    /// or opened again from Codex's past conversations): what it reports first is what it had used by then, in its
    /// total but in no hour or day, as when it was used is not known. `counted` are the days already counted for it
    /// (the home screen's TokenDays of a thread opened again), which what it uses from then on adds to.
    pub fn awaiting(gpa: Allocator, counted: []const DayTokens) Allocator.Error!ThreadUsage {
        var u: ThreadUsage = .{};
        errdefer u.deinit(gpa);
        for (counted) |d| try u.putDay(gpa, d.day, d.tokens);
        return u;
    }

    pub fn deinit(u: *ThreadUsage, gpa: Allocator) void {
        u.hour_list.deinit(gpa);
        for (u.day_map.keys()) |k| gpa.free(k);
        u.day_map.deinit(gpa);
        u.* = undefined;
    }

    fn putDay(u: *ThreadUsage, gpa: Allocator, day: []const u8, used: i64) Allocator.Error!void {
        const got = try u.day_map.getOrPut(gpa, day);
        if (!got.found_existing) {
            got.key_ptr.* = gpa.dupe(u8, day) catch |e| {
                _ = u.day_map.pop();
                return e;
            };
        }
        got.value_ptr.* = used;
    }

    pub fn clone(u: ThreadUsage, gpa: Allocator) Allocator.Error!ThreadUsage {
        var out: ThreadUsage = .{ .seen_total = u.seen_total, .total = u.total };
        errdefer out.deinit(gpa);
        try out.hour_list.appendSlice(gpa, u.hour_list.items);
        for (u.day_map.keys(), u.day_map.values()) |d, t| try out.putDay(gpa, d, t);
        return out;
    }

    pub fn eql(a: ThreadUsage, b: ThreadUsage) bool {
        if (!std.meta.eql(a.seen_total, b.seen_total) or !a.total.eql(b.total)) return false;
        if (a.hour_list.items.len != b.hour_list.items.len) return false;
        for (a.hour_list.items, b.hour_list.items) |x, y| {
            if (!std.meta.eql(x, y)) return false;
        }
        // IndexMap's equality takes no account of the order.
        if (a.day_map.count() != b.day_map.count()) return false;
        for (a.day_map.keys(), a.day_map.values()) |d, t| {
            if ((b.day_map.get(d) orelse return false) != t) return false;
        }
        return true;
    }

    /// Takes Codex's total as reported at `now`; returns whether what is kept changed. A kind that went down (a
    /// context overflow) takes nothing back: it is the base for the next report.
    pub fn report(u: *ThreadUsage, gpa: Allocator, seen_now: Usage, now: i64) Allocator.Error!bool {
        const before = u.seen_total orelse {
            u.seen_total = seen_now;
            u.total.add(seen_now, 1);
            return true;
        };
        const gained: Usage = .{
            .input = @max(seen_now.input -| before.input, 0),
            .output = @max(seen_now.output -| before.output, 0),
            .cache_write = @max(seen_now.cache_write -| before.cache_write, 0),
            .cache_read = @max(seen_now.cache_read -| before.cache_read, 0),
        };
        const changed = !seen_now.eql(before);
        u.seen_total = seen_now;
        if (gained.sum() == 0) return changed;
        u.total.add(gained, 1);
        const hour = @divFloor(now, HOUR) * HOUR;
        var kept: usize = 0;
        for (u.hour_list.items) |h| {
            if (h.hour > hour - TOKEN_HOURS * HOUR) {
                u.hour_list.items[kept] = h;
                kept += 1;
            }
        }
        u.hour_list.shrinkRetainingCapacity(kept);
        if (kept > 0 and u.hour_list.items[kept - 1].hour == hour) {
            u.hour_list.items[kept - 1].usage.add(gained, 1);
        } else {
            try u.hour_list.append(gpa, .{ .hour = hour, .usage = gained });
        }
        const first = token_days.firstDay(now);
        var i: usize = 0;
        while (i < u.day_map.count()) {
            const key = u.day_map.keys()[i];
            if (std.mem.order(u8, key, &first) == .lt) {
                u.day_map.orderedRemoveAt(i);
                gpa.free(key);
            } else i += 1;
        }
        const today = token_days.tokenDayOf(now);
        const had = u.day_map.get(&today) orelse 0;
        try u.putDay(gpa, &today, had +| gained.sum());
        return true;
    }

    /// What the session has used, once it has used any.
    pub fn tokens(u: ThreadUsage) ?p.TokenUsage {
        return if (u.total.sum() > 0) u.total.wire() else null;
    }

    /// The use per hour over the last TOKEN_HOURS hours, oldest first, once there is any. In `arena`.
    pub fn hours(u: ThreadUsage, arena: Allocator, now: i64) Allocator.Error!?[]const HourUsage {
        const since = @divFloor(now, HOUR) * HOUR - (TOKEN_HOURS - 1) * HOUR;
        var out: std.ArrayList(HourUsage) = .empty;
        for (u.hour_list.items) |h| {
            if (h.hour >= since) try out.append(arena, h);
        }
        return if (out.items.len > 0) out.items else null;
    }

    /// The tokens used per day, in the order kept. The names point into this. In `arena`.
    pub fn days(u: ThreadUsage, arena: Allocator) Allocator.Error![]const DayTokens {
        const out = try arena.alloc(DayTokens, u.day_map.count());
        for (u.day_map.keys(), u.day_map.values(), out) |d, t, *o| o.* = .{ .day = d, .tokens = t };
        return out;
    }

    /// Codex's total as it last reported it, once it has.
    pub fn seen(u: ThreadUsage) ?Usage {
        return u.seen_total;
    }

    /// As codex-threads.json keeps it. In `arena`.
    pub fn toJson(u: ThreadUsage, arena: Allocator) Allocator.Error!json.Value {
        var out = json.empty_object;
        try json.put(arena, &out, "seen", if (u.seen_total) |s| try wireJson(arena, s) else .null);
        try json.put(arena, &out, "total", try wireJson(arena, u.total));
        var hour_array: json.Array = .empty;
        for (u.hour_list.items) |h| {
            var pair: json.Array = .empty;
            try pair.append(arena, .{ .int = h.hour });
            try pair.append(arena, try wireJson(arena, h.usage));
            try hour_array.append(arena, .{ .array = pair });
        }
        try json.put(arena, &out, "hours", .{ .array = hour_array });
        var day_array: json.Array = .empty;
        for (u.day_map.keys(), u.day_map.values()) |d, t| {
            var pair: json.Array = .empty;
            try pair.append(arena, .{ .string = try arena.dupe(u8, d) });
            try pair.append(arena, .{ .int = t });
            try day_array.append(arena, .{ .array = pair });
        }
        try json.put(arena, &out, "days", .{ .array = day_array });
        return out;
    }

    /// What codex-threads.json kept; null when it is not that. A `seen` of null is a thread that Codex has not
    /// reported since it was taken in (a gasho-daemon before that reads it as a thread kept without its tokens).
    pub fn fromJson(gpa: Allocator, v: json.Value) Allocator.Error!?ThreadUsage {
        const seen_value = v.get("seen") orelse return null;
        const seen_now: ?Usage = if (seen_value == .null) null else usageOfKept(seen_value) orelse return null;
        const total = usageOfKept(v.get("total") orelse return null) orelse return null;
        var u: ThreadUsage = .{ .seen_total = seen_now, .total = total };
        errdefer u.deinit(gpa);
        for (json.Value.asArray(v.get("hours")) orelse &.{}) |pair| {
            const items = json.Value.asArray(pair) orelse continue;
            if (items.len < 2) continue;
            const hour = int.fromJson(items[0]) orelse continue;
            const usage = usageOfKept(items[1]) orelse continue;
            try u.hour_list.append(gpa, .{ .hour = hour, .usage = usage });
        }
        for (json.Value.asArray(v.get("days")) orelse &.{}) |pair| {
            const items = json.Value.asArray(pair) orelse continue;
            if (items.len < 2) continue;
            const day = json.Value.asString(items[0]) orelse continue;
            const t = count(items[1]);
            if (t > 0) try u.putDay(gpa, day, t);
        }
        return u;
    }
};

/// In the order of the protocol's TokenUsage.
fn wireJson(arena: Allocator, u: Usage) Allocator.Error!json.Value {
    var out = json.empty_object;
    try json.put(arena, &out, "input", .{ .int = u.input });
    try json.put(arena, &out, "output", .{ .int = u.output });
    try json.put(arena, &out, "cacheWrite", .{ .int = u.cache_write });
    try json.put(arena, &out, "cacheRead", .{ .int = u.cache_read });
    return out;
}

fn usageOfKept(v: json.Value) ?Usage {
    if (v != .object) return null;
    return .{
        .input = count(v.get("input")),
        .output = count(v.get("output")),
        .cache_write = count(v.get("cacheWrite")),
        .cache_read = count(v.get("cacheRead")),
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const js = @import("../base/js.zig");
const gpa_t = testing.allocator;

fn at(iso: []const u8) i64 {
    return js.dateParse(iso).?;
}

/// A total as the app-server reports it: `inputTokens` holds the cached and the cache-written ones.
fn totalOf(input: i64, cached: i64, written: i64, output: i64) Usage {
    var buf: [1024]u8 = undefined;
    var fixed: std.heap.FixedBufferAllocator = .init(&buf);
    var scratch: [4096]u8 = undefined;
    var arena: std.heap.FixedBufferAllocator = .init(&scratch);
    const text = std.fmt.allocPrint(fixed.allocator(), "{{\"totalTokens\":{d},\"inputTokens\":{d},\"cachedInputTokens\":{d},\"cacheWriteInputTokens\":{d},\"outputTokens\":{d},\"reasoningOutputTokens\":0}}", .{ input + output, input, cached, written, output }) catch unreachable;
    return usageOfBreakdown(json.parse(arena.allocator(), text) catch unreachable);
}

fn sumOfDays(u: ThreadUsage) i64 {
    var s: i64 = 0;
    for (u.day_map.values()) |v| s += v;
    return s;
}

test "a_breakdown_is_split_into_kinds_that_do_not_overlap" {
    var arena: std.heap.ArenaAllocator = .init(gpa_t);
    defer arena.deinit();
    const u = totalOf(1000, 600, 100, 50);
    try testing.expectEqual(Usage{ .input = 300, .output = 50, .cache_write = 100, .cache_read = 600 }, u);
    // An older app-server has no cacheWriteInputTokens; nothing is below zero.
    const older = usageOfBreakdown(try json.parse(arena.allocator(), "{\"inputTokens\":10,\"cachedInputTokens\":30,\"outputTokens\":-1}"));
    try testing.expectEqual(Usage{ .input = 0, .output = 0, .cache_write = 0, .cache_read = 30 }, older);
}

test "the_context_window_is_the_latest_reply_over_the_models_window" {
    var arena: std.heap.ArenaAllocator = .init(gpa_t);
    defer arena.deinit();
    const a = arena.allocator();
    const now = at("2026-12-08T03:00:00Z");
    const report = struct {
        fn f(al: Allocator, used: i64, window: []const u8) json.Value {
            const text = std.fmt.allocPrint(al, "{{\"last\":{{\"totalTokens\":{d}}},\"modelContextWindow\":{s}}}", .{ used, window }) catch unreachable;
            return json.parse(al, text) catch unreachable;
        }
    }.f;
    const c = contextOf(null, report(a, 2100, "200000"), now).?;
    try testing.expectEqual(p.ContextWindow{ .used = 2100, .size = 200_000, .percent = 1.0, .at = now }, c);
    // The same numbers again keep their time; new ones take the time of the report.
    try testing.expectEqual(c, contextOf(c, report(a, 2100, "200000"), now + 60_000).?);
    try testing.expectEqual(now + 60_000, contextOf(c, report(a, 9000, "200000"), now + 60_000).?.at);
    try testing.expectEqual(100.0, contextOf(null, report(a, 300_000, "200000"), now).?.percent);
    // Without the model's window the share cannot be known.
    try testing.expectEqual(null, contextOf(null, report(a, 2100, "null"), now));
    try testing.expectEqual(null, contextOf(null, try json.parse(a, "{\"last\":{\"totalTokens\":5}}"), now));
}

test "each_report_counts_only_what_the_total_gained_and_an_overflow_takes_nothing_back" {
    const now = at("2026-12-08T03:00:00Z");
    var u = ThreadUsage.started();
    defer u.deinit(gpa_t);
    try testing.expectEqual(null, u.tokens());
    try testing.expect(try u.report(gpa_t, totalOf(1000, 600, 100, 50), now));
    try testing.expectEqual(1050, sumOfDays(u));
    // The same total again (sent again with the account's rate limits) changes nothing.
    try testing.expect(!try u.report(gpa_t, totalOf(1000, 600, 100, 50), now));
    try testing.expect(try u.report(gpa_t, totalOf(3000, 2000, 100, 150), now));
    try testing.expectEqual(3150, sumOfDays(u));
    // A context overflow starts Codex's totals again from zero: what follows is counted from there.
    try testing.expect(try u.report(gpa_t, .{}, now));
    try testing.expect(try u.report(gpa_t, totalOf(500, 0, 0, 20), now));
    try testing.expectEqual(3670, sumOfDays(u));
    const t = u.tokens().?;
    try testing.expectEqual(3670, t.input + t.output + t.cache_write + t.cache_read);
}

test "a_thread_kept_without_its_tokens_counts_only_what_it_uses_from_then_on" {
    var arena: std.heap.ArenaAllocator = .init(gpa_t);
    defer arena.deinit();
    const now = at("2026-12-08T03:00:00Z");
    var u = try ThreadUsage.awaiting(gpa_t, &.{});
    defer u.deinit(gpa_t);
    try testing.expect(try u.report(gpa_t, totalOf(9000, 0, 0, 100), now));
    try testing.expectEqual(0, u.day_map.count());
    try testing.expectEqual(null, try u.hours(arena.allocator(), now));
    _ = try u.report(gpa_t, totalOf(9200, 0, 0, 130), now);
    try testing.expectEqualSlices(i64, &.{230}, u.day_map.values());
    // What it had used before is in the session's total, though not in any day.
    try testing.expectEqual(9200, u.tokens().?.input);
}

test "a_fork_counts_only_what_is_added_to_the_total_it_carries_over" {
    const now = at("2026-12-08T03:00:00Z");
    var u = ThreadUsage.fromBase(totalOf(9000, 0, 0, 100));
    defer u.deinit(gpa_t);
    try testing.expectEqual(null, u.tokens());
    // Its first report holds the conversation it was forked from: only the reply after it is the fork's.
    try testing.expect(try u.report(gpa_t, totalOf(9200, 0, 0, 130), now));
    try testing.expectEqual(230, sumOfDays(u));
    try testing.expectEqual(230, u.tokens().?.input + u.tokens().?.output);
}

test "a_thread_opened_again_adds_to_the_days_already_counted_for_it" {
    const now = at("2026-12-08T03:00:00Z");
    var u = try ThreadUsage.awaiting(gpa_t, &.{ .{ .day = "2026-12-07", .tokens = 500 }, .{ .day = "2026-12-08", .tokens = 300 } });
    defer u.deinit(gpa_t);
    // What it reports first is what the whole conversation has used: in its total, in no day again.
    try testing.expect(try u.report(gpa_t, totalOf(9000, 0, 0, 100), now));
    try testing.expectEqual(2, u.day_map.count());
    try testing.expectEqualStrings("2026-12-07", u.day_map.keys()[0]);
    try testing.expectEqualSlices(i64, &.{ 500, 300 }, u.day_map.values());
    _ = try u.report(gpa_t, totalOf(9200, 0, 0, 130), now);
    try testing.expectEqual(530, u.day_map.get("2026-12-08").?);
    try testing.expectEqual(9200, u.tokens().?.input);
}

test "hours_and_days_are_those_of_the_report_days_end_at_midnight_in_japan" {
    var arena: std.heap.ArenaAllocator = .init(gpa_t);
    defer arena.deinit();
    const a = arena.allocator();
    var u = ThreadUsage.started();
    defer u.deinit(gpa_t);
    _ = try u.report(gpa_t, totalOf(10, 0, 0, 0), at("2026-12-07T14:59:59Z"));
    _ = try u.report(gpa_t, totalOf(30, 0, 0, 0), at("2026-12-07T15:00:00Z"));
    const days = try u.days(a);
    try testing.expectEqualStrings("2026-12-07", days[0].day);
    try testing.expectEqual(10, days[0].tokens);
    try testing.expectEqualStrings("2026-12-08", days[1].day);
    try testing.expectEqual(20, days[1].tokens);
    const hours = (try u.hours(a, at("2026-12-07T15:30:00Z"))).?;
    try testing.expectEqual(2, hours.len);
    try testing.expectEqual(at("2026-12-07T14:00:00Z"), hours[0].hour);
    try testing.expectEqual(10, hours[0].usage.input);
    try testing.expectEqual(at("2026-12-07T15:00:00Z"), hours[1].hour);
    try testing.expectEqual(20, hours[1].usage.input);
    // Hours older than TOKEN_HOURS are not shown, and are not kept past the next report.
    try testing.expectEqual(1, (try u.hours(a, at("2026-12-09T14:00:00Z"))).?.len);
    try testing.expectEqual(null, try u.hours(a, at("2026-12-09T15:00:00Z")));
    _ = try u.report(gpa_t, totalOf(31, 0, 0, 0), at("2026-12-09T15:00:00Z"));
    try testing.expectEqual(1, u.hour_list.items.len);
}

test "what_codex_threads_json_keeps_is_read_back_as_it_was" {
    var arena: std.heap.ArenaAllocator = .init(gpa_t);
    defer arena.deinit();
    const a = arena.allocator();
    var u = ThreadUsage.started();
    defer u.deinit(gpa_t);
    _ = try u.report(gpa_t, totalOf(1000, 600, 100, 50), at("2026-12-08T03:00:00Z"));
    const kept = try u.toJson(a);
    try testing.expectEqualStrings("{\"input\":300,\"output\":50,\"cacheWrite\":100,\"cacheRead\":600}", try json.stringifyAlloc(a, kept.get("seen").?));
    try testing.expectEqualStrings("[[\"2026-12-08\",1050]]", try json.stringifyAlloc(a, kept.get("days").?));
    var back = (try ThreadUsage.fromJson(gpa_t, kept)).?;
    defer back.deinit(gpa_t);
    try testing.expect(back.eql(u));
    try testing.expectEqual(null, try ThreadUsage.fromJson(gpa_t, try json.parse(a, "{\"total\":{}}")));
    // A thread Codex has not reported since it was taken in keeps the days counted for it, and no base.
    var waiting = try ThreadUsage.awaiting(gpa_t, &.{.{ .day = "2026-12-08", .tokens = 300 }});
    defer waiting.deinit(gpa_t);
    const kept2 = try waiting.toJson(a);
    try testing.expectEqual(json.Value.null, kept2.get("seen").?);
    var back2 = (try ThreadUsage.fromJson(gpa_t, kept2)).?;
    defer back2.deinit(gpa_t);
    try testing.expect(back2.eql(waiting));
}
