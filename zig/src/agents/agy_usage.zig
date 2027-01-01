// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The usage limits of an account of Antigravity, as `agy usage --json` tells them (4rtofl/Gasho.Epic#1053), for
//! usage.get with agent antigravity (agy_usage.rs). agy reads its own login: Gasho reads none of it. Each group of
//! models (command.data.groups) has a 5-hour limit and a weekly one (its buckets' `window`); only the JSON's fields are
//! read, never the words agy prints for the person, but for the names of a group's models, which agy tells only in the
//! group's description ("Models within this group: Gemini 4 Neon, …").
//!
//! agy is run only when a screen asks, and what it told is told again for KEEP_MS. When agy tells nothing (not
//! installed, or not logged in: it then ends with 1 and a line on stderr), the account has no groups, not an error.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const p = @import("../proto/protocol.zig");

const Value = json.Value;

/// What agy told is told again for this long: the limits change slowly.
pub const KEEP_MS: i64 = 30_000;
/// What the Gasho server passes on (its isAntigravityUsage): names of up to 80 UTF-16 units, up to 20 groups of up to
/// 50 models each.
const NAME_UNITS: usize = 80;
const GROUPS: usize = 20;
const MODELS: usize = 50;

/// `name` cut to NAME_UNITS units, as JavaScript counts them (half a pair becomes U+FFFD).
fn cut(arena: Allocator, name: []const u8) Allocator.Error![]const u8 {
    var units: usize = 0;
    var i: usize = 0;
    while (i < name.len) {
        const n = std.unicode.utf8ByteSequenceLength(name[i]) catch 1;
        const width: usize = if (n == 4) 2 else 1;
        if (units + width > NAME_UNITS) {
            if (units < NAME_UNITS) return std.mem.concat(arena, u8, &.{ name[0..i], "\u{FFFD}" });
            break;
        }
        units += width;
        i += n;
    }
    return arena.dupe(u8, name[0..@min(i, name.len)]);
}

/// The names of a group's models, from its description: what follows its first colon, split at the commas.
fn modelsOf(arena: Allocator, description: ?[]const u8) Allocator.Error![]const []const u8 {
    const d = description orelse return &.{};
    const colon = std.mem.findScalar(u8, d, ':') orelse return &.{};
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, d[colon + 1 ..], ',');
    while (it.next()) |raw| {
        const m = js.trim(raw);
        if (m.len == 0) continue;
        if (out.items.len == MODELS) break;
        try out.append(arena, try cut(arena, m));
    }
    return out.items;
}

/// A bucket's limit: the share used is what does not remain.
fn windowOf(bucket: Value) ?p.PlanUsageWindow {
    const remaining = Value.asFloat(bucket.get("remaining_fraction")) orelse return null;
    if (!std.math.isFinite(remaining)) return null;
    return .{
        .percent = (1.0 - std.math.clamp(remaining, 0.0, 1.0)) * 100.0,
        .resets_at = if (Value.asString(bucket.get("reset_time"))) |t| js.dateParse(t) else null,
    };
}

fn groupOf(arena: Allocator, g: Value) Allocator.Error!?p.AntigravityUsageGroup {
    const name = js.trim(Value.asString(g.get("name")) orelse return null);
    if (name.len == 0) return null;
    var group: p.AntigravityUsageGroup = .{
        .name = try cut(arena, name),
        .models = try modelsOf(arena, Value.asString(g.get("description"))),
        .five_hour = null,
        .weekly = null,
    };
    if (Value.asArray(g.get("buckets"))) |buckets| for (buckets) |b| {
        const window = Value.asString(b.get("window")) orelse continue;
        const slot = if (std.mem.eql(u8, window, "5h"))
            &group.five_hour
        else if (std.mem.eql(u8, window, "weekly"))
            &group.weekly
        else
            continue;
        if (slot.* == null) slot.* = windowOf(b);
    };
    return if (group.five_hour != null or group.weekly != null) group else null;
}

/// The groups in what `agy usage --json` printed: none when it is not that JSON. In `arena`.
pub fn usageOf(arena: Allocator, stdout: []const u8, now: i64) Allocator.Error!p.AntigravityUsage {
    var out: std.ArrayList(p.AntigravityUsageGroup) = .empty;
    const parsed: ?Value = json.parse(arena, stdout) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => null,
    };
    if (parsed) |v| {
        const groups = blk: {
            const c = v.get("command") orelse break :blk null;
            const d = c.get("data") orelse break :blk null;
            break :blk Value.asArray(d.get("groups"));
        };
        if (groups) |list| for (list) |g| {
            if (out.items.len == GROUPS) break;
            if (try groupOf(arena, g)) |x| try out.append(arena, x);
        };
    }
    return .{ .at = now, .groups = out.items };
}

/// What `agy usage --json` printed, or why it printed nothing.
pub const Output = union(enum) { ok: []const u8, err: []const u8 };

/// Runs agy. The result is in `arena`.
pub const Agy = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, arena: Allocator) error{ OutOfMemory, Canceled }!Output,
};

const Kept = struct {
    arena: std.heap.ArenaAllocator,
    usage: p.AntigravityUsage,
};

/// What agy last told of each account, by account id (accounts.rs).
pub const AgyUsageCache = struct {
    gpa: Allocator,
    io: Io,
    /// The time now, in ms (the tests set it).
    now: *const fn () i64 = util.nowMs,
    mutex: Io.Mutex = .init,
    /// By account id (owned by gpa).
    last: std.array_hash_map.String(*Kept) = .empty,

    pub fn init(gpa: Allocator, io: Io) AgyUsageCache {
        return .{ .gpa = gpa, .io = io };
    }

    pub fn deinit(c: *AgyUsageCache) void {
        for (c.last.keys(), c.last.values()) |k, v| {
            c.gpa.free(k);
            v.arena.deinit();
            c.gpa.destroy(v);
        }
        c.last.deinit(c.gpa);
    }

    /// The limits of the account `account`: those told within KEEP_MS, else those `agy` tells now. In `arena`.
    pub fn read(
        c: *AgyUsageCache,
        arena: Allocator,
        account: []const u8,
        agy: Agy,
    ) error{ OutOfMemory, Canceled }!p.AntigravityUsage {
        {
            c.mutex.lockUncancelable(c.io);
            defer c.mutex.unlock(c.io);
            if (c.last.get(account)) |k| {
                if (c.now() - k.usage.at < KEEP_MS) return clone(arena, k.usage);
            }
        }
        const usage = switch (try agy.call(agy.ctx, arena)) {
            .ok => |out| try usageOf(arena, out, c.now()),
            .err => |why| u: {
                log("agy did not tell the usage limits of the account {s} {s}", .{ account, why });
                break :u try usageOf(arena, "", c.now());
            },
        };
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        const kept = try c.gpa.create(Kept);
        errdefer c.gpa.destroy(kept);
        kept.arena = .init(c.gpa);
        errdefer kept.arena.deinit();
        kept.usage = try clone(kept.arena.allocator(), usage);
        const slot = try c.last.getOrPut(c.gpa, account);
        if (slot.found_existing) {
            slot.value_ptr.*.arena.deinit();
            c.gpa.destroy(slot.value_ptr.*);
        } else {
            slot.key_ptr.* = c.gpa.dupe(u8, account) catch |e| {
                _ = c.last.swapRemove(account);
                return e;
            };
        }
        slot.value_ptr.* = kept;
        return usage;
    }
};

// ---- tests ----

const testing = std.testing;

/// What agy 1.6.0 printed, but for the words of the reply.
const PRINTED =
    \\{"status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t64%\t2026-12-20T10:53:03Z\n",
    \\"command":{"name":"usage","data":{"description":"Within each group, models share a weekly limit and a 5-hour limit.",
    \\"groups":[{"name":"Gemini Models",
    \\"description":"Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Orchestrator (Neon)",
    \\"buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.64,"reset_time":"2026-12-20T10:53:03Z"},
    \\{"id":"gemini-5h","window":"5h","remaining_fraction":0.9,"reset_time":"2026-12-18T17:43:15Z"}]},
    \\{"name":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5, Claude Sonnet 5.5",
    \\"buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1},
    \\{"id":"3p-5h","window":"5h","remaining_fraction":1}]}]}}}
;

test "usage_of_reads_each_group_s_windows_as_the_share_used" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const u = try usageOf(a, PRINTED, 7);
    try testing.expectEqual(7, u.at);
    try testing.expectEqual(2, u.groups.len);
    try testing.expectEqualStrings("Gemini Models", u.groups[0].name);
    try testing.expectEqualStrings("Claude and GPT models", u.groups[1].name);
    const gemini = u.groups[0];
    try testing.expectEqualDeep(@as([]const []const u8, &.{ "Gemini 4 Neon", "Gemini 4 Carbon", "Orchestrator (Neon)" }), gemini.models);
    const five = gemini.five_hour.?;
    try testing.expectApproxEqAbs(10.0, five.percent, 1e-9);
    try testing.expectEqual(js.dateParse("2026-12-18T17:43:15Z"), five.resets_at);
    try testing.expectApproxEqAbs(36.0, gemini.weekly.?.percent, 1e-9);
    // A bucket without reset_time: no time.
    const other = u.groups[1];
    try testing.expectEqualDeep(@as([]const []const u8, &.{ "Claude Opus 5.5", "Claude Sonnet 5.5" }), other.models);
    try testing.expectEqual(0.0, other.weekly.?.percent);
    try testing.expectEqual(null, other.weekly.?.resets_at);
}

test "usage_of_leaves_out_what_it_cannot_read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Not the JSON (agy not logged in prints an error on stderr, nothing on stdout).
    try testing.expectEqual(0, (try usageOf(a, "", 1)).groups.len);
    try testing.expectEqual(0, (try usageOf(a, "Error: Please sign in", 1)).groups.len);
    try testing.expectEqual(0, (try usageOf(a, "{\"status\":\"SUCCESS\"}", 1)).groups.len);
    // No name, no limit it knows, a fraction that is not a number: left out. No description: no models. A fraction
    // outside 0-1 is kept to it.
    const u = try usageOf(a,
        \\{"command":{"data":{"groups":[
        \\{"buckets":[{"window":"5h","remaining_fraction":0.5}]},
        \\{"name":"Other","buckets":[{"window":"monthly","remaining_fraction":0.5}]},
        \\{"name":"Odd","buckets":[{"window":"5h","remaining_fraction":"half"}]},
        \\{"name":"Kept","buckets":[{"window":"weekly","remaining_fraction":1.5}]}]}}}
    , 1);
    try testing.expectEqual(1, u.groups.len);
    try testing.expectEqualStrings("Kept", u.groups[0].name);
    try testing.expectEqual(0, u.groups[0].models.len);
    try testing.expectEqual(null, u.groups[0].five_hour);
    try testing.expectEqual(0.0, u.groups[0].weekly.?.percent);
    // Kept to what the Gasho server passes on.
    var many: std.ArrayList([]const u8) = .empty;
    for (0..60) |n| try many.append(a, try std.fmt.allocPrint(a, "M{d}", .{n}));
    const group = try std.fmt.allocPrint(a,
        \\{{"name":"{s}","description":"Models: {s}","buckets":[{{"window":"5h","remaining_fraction":0.5}}]}}
    , .{ try std.mem.concat(a, u8, &@as([100][]const u8, @splat("あ"))), try std.mem.join(a, ", ", many.items) });
    var groups: std.ArrayList([]const u8) = .empty;
    for (0..25) |_| try groups.append(a, group);
    const out = try std.fmt.allocPrint(a, "{{\"command\":{{\"data\":{{\"groups\":[{s}]}}}}}}", .{try std.mem.join(a, ",", groups.items)});
    const long = try usageOf(a, out, 1);
    try testing.expectEqual(GROUPS, long.groups.len);
    try testing.expectEqual(NAME_UNITS, util.jsLen(long.groups[0].name));
    try testing.expectEqual(MODELS, long.groups[0].models.len);
}

var test_now: std.atomic.Value(i64) = .init(1_000);
fn testNow() i64 {
    return test_now.load(.seq_cst);
}

const Told = struct {
    said: Output,
    runs: usize = 0,

    fn agy(t: *Told) Agy {
        return .{ .ctx = t, .call = call };
    }

    fn call(ctx: *anyopaque, _: Allocator) error{ OutOfMemory, Canceled }!Output {
        const t: *Told = @ptrCast(@alignCast(ctx));
        t.runs += 1;
        return t.said;
    }
};

test "the_cache_tells_again_what_agy_told_within_keep_ms_for_each_account" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var cache: AgyUsageCache = .init(testing.allocator, testing.io);
    defer cache.deinit();
    cache.now = testNow;
    test_now.store(1_000, .seq_cst);
    var printed: Told = .{ .said = .{ .ok = PRINTED } };
    const first = try cache.read(a, "home", printed.agy());
    try testing.expectEqual(2, first.groups.len);
    // Within KEEP_MS agy is not run again.
    test_now.store(1_000 + KEEP_MS - 1, .seq_cst);
    var again: Told = .{ .said = .{ .err = "agy ran again" } };
    try testing.expectEqualDeep(first, try cache.read(a, "home", again.agy()));
    try testing.expectEqual(0, again.runs);
    // Another account is its own; agy failing is no groups, not an error.
    var signed_out: Told = .{ .said = .{ .err = "Error: Please sign in" } };
    try testing.expectEqual(0, (try cache.read(a, "other", signed_out.agy())).groups.len);
    // Then it is read anew.
    test_now.store(1_000 + KEEP_MS, .seq_cst);
    var gone: Told = .{ .said = .{ .err = "gone" } };
    try testing.expectEqual(0, (try cache.read(a, "home", gone.agy())).groups.len);
    try testing.expectEqual(1, gone.runs);
}
