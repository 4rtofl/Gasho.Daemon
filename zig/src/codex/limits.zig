// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The usage limits of the plan Codex uses (codex_limits.rs), from its app-server's account/rateLimits/read and
//! account/rateLimits/updated (4rtofl/Gasho.Epic#56). They are the account's: the sessions keep one copy and put it in
//! every session of Codex. The app-server tells an update only to the clients of the thread that replied, so what Codex
//! is used for outside Gasho shows at the next reply of a session of Gasho's, or the next connection. Over codex-acp
//! (the setting codex-acp, 4rtofl/Gasho.Daemon#349), they are read of its quota (quota/status, quota/status_update)
//! in the same shape.
//!
//! Nothing is allocated: `plan` points into the snapshot, `before` or `plan` given. Clone what is kept.

const std = @import("std");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const int = @import("../proto/int.zig");
const p = @import("../proto/protocol.zig");

/// The limit Codex's own use counts against. The app-server may tell others (`limitId`), which Gasho leaves out.
const CODEX_LIMIT = "codex";

/// `get` followed by a non-null object lookup as serde_json's `get` on any Value.
fn get(v: ?json.Value, key: []const u8) ?json.Value {
    return (v orelse return null).get(key);
}

/// A window of a snapshot (RateLimitWindow): null without its share. Codex gives times in seconds.
fn windowOf(w: ?json.Value) ?p.CodexLimitWindow {
    const window = w orelse return null;
    const percent = json.Value.asFloat(window.get("usedPercent")) orelse return null;
    const minutes: ?i64 = if (window.get("windowDurationMins")) |m| int.fromJson(m) else null;
    return .{
        .percent = percent,
        .minutes = if (minutes != null and minutes.? > 0) minutes else null,
        .resets_at = if (json.Value.asFloat(window.get("resetsAt"))) |s| int.fromF64(s * 1000.0) else null,
    };
}

/// The limits a snapshot (RateLimitSnapshot) tells at `now`, or null when it tells nothing to go by: one of another
/// limit, and one without windows (the app-server also tells the credits alone). An update keeps the limits known
/// before then; an answer to a read leaves none. A snapshot without the plan keeps the plan known `before`.
pub fn limitsOf(snapshot: ?json.Value, before: ?p.CodexLimits, now: i64) ?p.CodexLimits {
    const s = snapshot orelse return null;
    if (s != .object) return null;
    if (json.Value.asString(s.get("limitId"))) |id| {
        if (!std.mem.eql(u8, id, CODEX_LIMIT)) return null;
    }
    const primary = windowOf(s.get("primary"));
    const secondary = windowOf(s.get("secondary"));
    if (primary == null and secondary == null) return null;
    var plan: ?[]const u8 = null;
    if (json.Value.asString(s.get("planType"))) |x| {
        if (x.len > 0) plan = x;
    }
    if (plan == null) {
        if (before) |b| plan = b.plan;
    }
    return .{ .primary = primary, .secondary = secondary, .plan = plan, .at = now };
}

fn positiveInt(s: []const u8) ?i64 {
    // Rust's parse takes no "_".
    if (std.mem.findScalar(u8, s, '_') != null) return null;
    const n = std.fmt.parseInt(i64, s, 10) catch return null;
    return if (n > 0) n else null;
}

/// The minutes of a window as codex-acp writes it (formatRateLimitWindow of its RateLimitsMap.ts): "P7D", "PT5H",
/// "PT90M". Another (a month) has none.
fn minutesOf(window: []const u8) ?i64 {
    if (std.mem.cutPrefix(u8, window, "PT")) |t| {
        if (std.mem.cutSuffix(u8, t, "H")) |h| return if (positiveInt(h)) |n| n *| 60 else null;
        if (std.mem.cutSuffix(u8, t, "M")) |m| return positiveInt(m);
        return null;
    }
    const t = std.mem.cutPrefix(u8, window, "P") orelse return null;
    const d = std.mem.cutSuffix(u8, t, "D") orelse return null;
    return if (positiveInt(d)) |n| n *| 1440 else null;
}

fn parseI64(s: []const u8) ?i64 {
    if (std.mem.findScalar(u8, s, '_') != null) return null;
    return std.fmt.parseInt(i64, s, 10) catch null;
}

/// antigravity.rs `ms_of_iso`: the ms since the epoch of "YYYY-MM-DDTHH:MM[:SS.sss][Z|±HH[:MM]]".
pub fn msOfIso(s: []const u8) ?i64 {
    const t_at = std.mem.findScalar(u8, s, 'T') orelse return null;
    const date = s[0..t_at];
    const time = s[t_at + 1 ..];
    var d = std.mem.splitScalar(u8, date, '-');
    var y = parseI64(d.next() orelse return null) orelse return null;
    const m = parseI64(d.next() orelse return null) orelse return null;
    const day = parseI64(d.next() orelse return null) orelse return null;
    const cut = std.mem.findAny(u8, time, "Z+-") orelse time.len;
    const clock = time[0..cut];
    const offset = time[cut..];
    var c = std.mem.splitScalar(u8, clock, ':');
    const h = parseI64(c.next() orelse return null) orelse return null;
    const min = parseI64(c.next() orelse return null) orelse return null;
    const sec_text = c.next() orelse "0";
    if (std.mem.findAny(u8, sec_text, "_xX") != null) return null;
    const sec = std.fmt.parseFloat(f64, sec_text) catch return null;
    var off: i64 = 0;
    if (offset.len > 0 and !std.mem.eql(u8, offset, "Z")) {
        const sign: i64 = if (offset[0] == '-') -1 else 1;
        var o = std.mem.splitScalar(u8, offset[1..], ':');
        const oh = parseI64(o.next() orelse return null) orelse return null;
        const om = parseI64(o.next() orelse "0") orelse return null;
        off = sign *% (oh *% 60 +% om);
    }
    // Howard Hinnant's days_from_civil.
    if (m <= 2) y -%= 1;
    const era = @divFloor(y, 400);
    const yoe = y - era * 400;
    const mp = @mod(m +% 9, 12);
    const doy = @divTrunc(153 * mp + 2, 5) +% day -% 1;
    const doe = yoe * 365 + @divTrunc(yoe, 4) - @divTrunc(yoe, 100) +% doy;
    const days = era *% 146_097 +% doe -% 719_468;
    const secs = days *% 86_400 +% h *% 3600 +% min *% 60 -% off *% 60;
    const ms = @round(sec * 1000.0);
    // `as i64`: saturating, NaN to 0.
    const ms_int: i64 = if (std.math.isNan(ms)) 0 else if (ms >= 9223372036854775807.0) std.math.maxInt(i64) else if (ms <= -9223372036854775808.0) std.math.minInt(i64) else @trunc(ms);
    return secs *% 1000 +% ms_int;
}

/// A meter of codex-acp's quota (QuotaMeter) as a window: null without its share.
fn windowOfMeter(m: json.Value) ?p.CodexLimitWindow {
    return .{
        .percent = json.Value.asFloat(m.get("usedPercent")) orelse return null,
        .minutes = if (json.Value.asString(m.get("window"))) |w| minutesOf(w) else null,
        .resets_at = if (json.Value.asString(m.get("resetsAt"))) |r| msOfIso(r) else null,
    };
}

fn findBy(list: ?json.Value, key: []const u8, id: []const u8) ?json.Value {
    for (json.Value.asArray(list) orelse return null) |x| {
        const got = json.Value.asString(x.get(key)) orelse continue;
        if (std.mem.eql(u8, got, id)) return x;
    }
    return null;
}

/// The limits codex-acp's quota (quota/status's answer, quota/status_update; its AccountQuota.ts) tells at `now`: the
/// meters `primary` and `secondary` of the pool `codex`, Codex's own limit, as `limitsOf` reads them of the
/// app-server. Its other pools (another limit, the credits) are left out. codex-acp tells no plan: `plan` is the one
/// its auth/status names. Null when the pool has no window.
pub fn limitsOfQuota(quota: json.Value, plan: ?[]const u8, now: i64) ?p.CodexLimits {
    const pool = findBy(quota.get("pools"), "poolId", CODEX_LIMIT) orelse return null;
    const primary = if (findBy(pool.get("meters"), "meterId", "primary")) |m| windowOfMeter(m) else null;
    const secondary = if (findBy(pool.get("meters"), "meterId", "secondary")) |m| windowOfMeter(m) else null;
    if (primary == null and secondary == null) return null;
    return .{
        .primary = primary,
        .secondary = secondary,
        .plan = if (plan != null and plan.?.len > 0) plan else null,
        .at = now,
    };
}

/// The snapshot of the limit `codex` in an answer to account/rateLimits/read.
pub fn snapshotOfRead(r: json.Value) ?json.Value {
    if (get(r.get("rateLimitsByLimitId"), CODEX_LIMIT)) |s| return s;
    return r.get("rateLimits");
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn parse(a: std.mem.Allocator, text: []const u8) !json.Value {
    return json.parse(a, text);
}

test "a_snapshot_gives_its_windows_in_ms_and_its_plan" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const s = try parse(arena.allocator(),
        \\{"limitId":"codex","primary":{"usedPercent":3,"windowDurationMins":43200,"resetsAt":1799249850},"secondary":null,"planType":"free"}
    );
    const l = limitsOf(s, null, 7).?;
    try testing.expectEqual(p.CodexLimitWindow{ .percent = 3.0, .minutes = 43200, .resets_at = 1_799_249_850_000 }, l.primary.?);
    try testing.expectEqual(null, l.secondary);
    try testing.expectEqualStrings("free", l.plan.?);
    try testing.expectEqual(7, l.at);
}

test "another_limit_and_a_snapshot_without_windows_tell_nothing_and_a_missing_plan_stays" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const before = limitsOf(try parse(a, "{\"primary\":{\"usedPercent\":10},\"planType\":\"plus\"}"), null, 1);
    const other = try parse(a, "{\"limitId\":\"codex_other\",\"primary\":{\"usedPercent\":50}}");
    try testing.expectEqual(null, limitsOf(other, before, 2));
    const credits = try parse(a, "{\"primary\":null,\"secondary\":null,\"credits\":{\"hasCredits\":true,\"unlimited\":false}}");
    try testing.expectEqual(null, limitsOf(credits, before, 2));
    try testing.expectEqual(null, limitsOf(.null, before, 2));
    const later = limitsOf(try parse(a, "{\"secondary\":{\"usedPercent\":20}}"), before, 3).?;
    try testing.expectEqual(null, later.primary);
    try testing.expectEqual(20.0, later.secondary.?.percent);
    try testing.expectEqualStrings("plus", later.plan.?);
}

test "codex_acps_quota_gives_the_windows_of_the_pool_codex_in_ms_with_the_plan_given" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const q = try parse(a,
        \\{"pools":[
        \\{"poolId":"codex_other","meters":[{"meterId":"primary","usedPercent":90,"window":"PT5H"}]},
        \\{"poolId":"codex","meters":[
        \\{"meterId":"secondary","usedPercent":3,"window":"P7D"},
        \\{"meterId":"primary","usedPercent":42.5,"window":"PT5H","resetsAt":"2026-12-20T18:00:00.000Z"}]},
        \\{"poolId":"credits","meters":[{"meterId":"balance","unit":"credits","remaining":10}]}]}
    );
    const l = limitsOfQuota(q, "plus", 7).?;
    try testing.expectEqual(p.CodexLimitWindow{ .percent = 42.5, .minutes = 300, .resets_at = 1_797_789_600_000 }, l.primary.?);
    try testing.expectEqual(p.CodexLimitWindow{ .percent = 3.0, .minutes = 10080, .resets_at = null }, l.secondary.?);
    try testing.expectEqualStrings("plus", l.plan.?);
    try testing.expectEqual(7, l.at);
    for ([_]struct { []const u8, ?i64 }{ .{ "PT90M", 90 }, .{ "P1M", null } }) |case| {
        const text = try std.fmt.allocPrint(a, "{{\"pools\":[{{\"poolId\":\"codex\",\"meters\":[{{\"meterId\":\"primary\",\"usedPercent\":1,\"window\":\"{s}\"}}]}}]}}", .{case[0]});
        try testing.expectEqual(case[1], limitsOfQuota(try parse(a, text), null, 0).?.primary.?.minutes);
    }
    // An account without a quota source, or a pool without windows, tells nothing to go by.
    try testing.expectEqual(null, limitsOfQuota(try parse(a, "{\"pools\":[]}"), "plus", 0));
    const credits = try parse(a, "{\"pools\":[{\"poolId\":\"codex\",\"state\":\"available\",\"meters\":[]}]}");
    try testing.expectEqual(null, limitsOfQuota(credits, null, 0));
}

test "a_read_gives_the_snapshot_of_the_limit_codex" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const r = try parse(a,
        \\{"rateLimits":{"limitId":"codex_other","primary":{"usedPercent":50}},"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"usedPercent":5}}}}
    );
    try testing.expectEqual(5, snapshotOfRead(r).?.get("primary").?.get("usedPercent").?.int);
    const old = try parse(a, "{\"rateLimits\":{\"primary\":{\"usedPercent\":6}}}");
    try testing.expectEqual(6, snapshotOfRead(old).?.get("primary").?.get("usedPercent").?.int);
}
