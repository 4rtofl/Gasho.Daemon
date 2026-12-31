// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tokens used per day (token-days.ts), kept in token-days.json in gasho-daemon's state folder: the home screen's
//! heatmap looks back a year, further than transcripts are read for, and a session's days stay after the session is
//! removed. Each session's day holds what its transcripts add up to, so reading them again after a restart replaces
//! the value and counts nothing twice. When each fork was made is kept beside them, in token-forks.json: a fork opened
//! again after it was removed has no other record of it, and its transcript starts with a copy of the conversation it
//! was forked from. Both files are written as the TypeScript gasho-daemon writes them, and read by it.
//!
//! Not locked: the owner holds a mutex around it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const why_mod = @import("../base/why.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const int = @import("../proto/int.zig");
const protocol = @import("../proto/protocol.zig");

const DAY: i64 = 86_400_000;
/// Japan Standard Time, whatever the time zone of the working server or the browser.
const JST: i64 = 9 * 3_600_000;
/// The days kept and sent: the 53 weeks that the heatmap can show.
pub const TOKEN_DAYS: i64 = 371;

/// A day as YYYY-MM-DD.
pub const Day = [10]u8;

/// A day and its tokens (an entry of the IndexMap<String, i64> of the Rust version).
pub const DayTokens = struct { day: []const u8, tokens: i64 };

/// The day (YYYY-MM-DD, Japan Standard Time) that a moment falls on.
pub fn tokenDayOf(at: i64) Day {
    var buf: [32]u8 = undefined;
    const t = util.isoTime(&buf, at +| JST);
    return t[0..10].*;
}

/// The first day of the last year: the oldest one kept and sent.
pub fn firstDay(now: i64) Day {
    return tokenDayOf(now - (TOKEN_DAYS - 1) * DAY);
}

/// A number of the files that the TypeScript gasho-daemon keeps: finite and above 0, as an integer.
fn positive(v: json.Value) ?i64 {
    const n = json.Value.asFloat(v) orelse return null;
    if (!(std.math.isFinite(n) and n > 0)) return null;
    return int.fromJson(v);
}

fn readObject(arena: Allocator, io: Io, file: []const u8) ?json.Object {
    const text = fs.readText(arena, io, file) catch return null;
    const v = json.parse(arena, text) catch return null;
    return switch (v) {
        .object => |o| o,
        else => null,
    };
}

const Days = std.array_hash_map.String(i64);

pub const TokenDays = struct {
    gpa: Allocator,
    file: []u8,
    forks_file: []u8,
    sessions: std.array_hash_map.String(Days) = .empty,
    forks: std.array_hash_map.String(i64) = .empty,
    /// The days whose total changed since they were last taken.
    changed: std.array_hash_map.Auto(Day, void) = .empty,
    unsaved: bool = false,

    pub fn init(gpa: Allocator, file: []const u8) Allocator.Error!TokenDays {
        const own = try gpa.dupe(u8, file);
        errdefer gpa.free(own);
        const dir = std.fs.path.dirname(file) orelse "/";
        const forks = try std.fs.path.join(gpa, &.{ dir, "token-forks.json" });
        return .{ .gpa = gpa, .file = own, .forks_file = forks };
    }

    pub fn deinit(d: *TokenDays) void {
        const gpa = d.gpa;
        for (d.sessions.keys(), d.sessions.values()) |id, *days| {
            freeDays(gpa, days);
            gpa.free(id);
        }
        d.sessions.deinit(gpa);
        for (d.forks.keys()) |id| gpa.free(id);
        d.forks.deinit(gpa);
        d.changed.deinit(gpa);
        gpa.free(d.file);
        gpa.free(d.forks_file);
    }

    fn freeDays(gpa: Allocator, days: *Days) void {
        for (days.keys()) |k| gpa.free(k);
        days.deinit(gpa);
    }

    fn setIn(gpa: Allocator, map: *std.array_hash_map.String(i64), key: []const u8, value: i64) Allocator.Error!void {
        if (map.getPtr(key)) |p| {
            p.* = value;
            return;
        }
        const own = try gpa.dupe(u8, key);
        errdefer gpa.free(own);
        try map.put(gpa, own, value);
    }

    /// The days of a session, made when there are none.
    fn sessionDays(d: *TokenDays, id: []const u8) Allocator.Error!*Days {
        if (d.sessions.getPtr(id)) |p| return p;
        const own = try d.gpa.dupe(u8, id);
        errdefer d.gpa.free(own);
        try d.sessions.put(d.gpa, own, .empty);
        return d.sessions.getPtr(id).?;
    }

    pub fn load(d: *TokenDays, io: Io) Allocator.Error!void {
        var arena_state: std.heap.ArenaAllocator = .init(d.gpa);
        defer arena_state.deinit();
        const arena = arena_state.allocator();
        if (readObject(arena, io, d.forks_file)) |saved| {
            for (saved.keys(), saved.values()) |id, at| {
                if (positive(at)) |a| try setIn(d.gpa, &d.forks, id, a);
            }
        }
        const saved = readObject(arena, io, d.file) orelse return;
        for (saved.keys(), saved.values()) |id, v| {
            const days = switch (v) {
                .object => |o| o,
                else => continue,
            };
            var kept: Days = .empty;
            errdefer freeDays(d.gpa, &kept);
            for (days.keys(), days.values()) |day, t| {
                if (positive(t)) |n| try setIn(d.gpa, &kept, day, n);
            }
            if (kept.count() == 0) continue;
            const into = try d.sessionDays(id);
            freeDays(d.gpa, into);
            into.* = kept;
        }
    }

    /// The session is a fork made at `at`: replies in its transcript from before then are not its own.
    pub fn rememberFork(d: *TokenDays, session_id: []const u8, at: i64) Allocator.Error!void {
        if (d.forks.get(session_id)) |known| if (known == at) return;
        try setIn(d.gpa, &d.forks, session_id, at);
        d.unsaved = true;
    }

    /// When the session was forked, if it is a fork.
    pub fn forkedAt(d: *const TokenDays, session_id: []const u8) ?i64 {
        return d.forks.get(session_id);
    }

    /// What a session's transcripts add up to, per day. A day they no longer have keeps the value it had.
    pub fn record(d: *TokenDays, session_id: []const u8, days: []const DayTokens, now: i64) Allocator.Error!void {
        const first = firstDay(now);
        for (days) |e| {
            if (std.mem.order(u8, e.day, &first) == .lt) continue;
            if (d.sessions.getPtr(session_id)) |m| {
                if (m.get(e.day)) |had| if (had == e.tokens) continue;
            }
            try setIn(d.gpa, try d.sessionDays(session_id), e.day, e.tokens);
            var key: Day = @splat(0);
            @memcpy(key[0..@min(10, e.day.len)], e.day[0..@min(10, e.day.len)]);
            try d.changed.put(d.gpa, key, {});
            d.unsaved = true;
        }
    }

    /// What has been recorded for a session, per day. In `arena`.
    pub fn of(d: *const TokenDays, arena: Allocator, session_id: []const u8) Allocator.Error![]const DayTokens {
        const days = d.sessions.get(session_id) orelse return &.{};
        const out = try arena.alloc(DayTokens, days.count());
        for (out, days.keys(), days.values()) |*o, k, v| o.* = .{ .day = try arena.dupe(u8, k), .tokens = v };
        return out;
    }

    fn total(d: *const TokenDays, day: []const u8) i64 {
        var sum: i64 = 0;
        for (d.sessions.values()) |days| sum +%= days.get(day) orelse 0;
        return sum;
    }

    /// The days of `set` with their totals, oldest first. In `arena`.
    fn totals(d: *const TokenDays, arena: Allocator, set: []const Day) Allocator.Error![]const protocol.TokenDay {
        const sorted = try arena.dupe(Day, set);
        std.mem.sort(Day, sorted, {}, dayLess);
        const out = try arena.alloc(protocol.TokenDay, sorted.len);
        for (out, sorted) |*o, *day| {
            const key = std.mem.sliceTo(day, 0);
            o.* = .{ try arena.dupe(u8, key), d.total(key) };
        }
        return out;
    }

    fn dayLess(_: void, a: Day, b: Day) bool {
        return std.mem.order(u8, &a, &b) == .lt;
    }

    /// Every day of the last year with its total, oldest first. What had changed counts as told. In `arena`.
    pub fn all(d: *TokenDays, arena: Allocator, now: i64) Allocator.Error![]const protocol.TokenDay {
        d.changed.clearRetainingCapacity();
        const first = firstDay(now);
        var set: std.array_hash_map.Auto(Day, void) = .empty;
        for (d.sessions.values()) |days| for (days.keys()) |k| {
            if (std.mem.order(u8, k, &first) == .lt) continue;
            var key: Day = @splat(0);
            @memcpy(key[0..@min(10, k.len)], k[0..@min(10, k.len)]);
            try set.put(arena, key, {});
        };
        return d.totals(arena, set.keys());
    }

    /// The days whose total changed since the last call, oldest first. In `arena`.
    pub fn takeChanged(d: *TokenDays, arena: Allocator) Allocator.Error![]const protocol.TokenDay {
        const out = try d.totals(arena, d.changed.keys());
        d.changed.clearRetainingCapacity();
        return out;
    }

    /// Writes what changed, leaving out the days too old to be shown; a failure is tried again the next time.
    pub fn save(d: *TokenDays, io: Io, now: i64) Allocator.Error!void {
        if (!d.unsaved) return;
        const gpa = d.gpa;
        const first = firstDay(now);
        for (d.sessions.values()) |*days| {
            var i: usize = 0;
            while (i < days.count()) {
                const k = days.keys()[i];
                if (std.mem.order(u8, k, &first) == .lt) {
                    days.orderedRemoveAt(i);
                    gpa.free(k);
                } else i += 1;
            }
        }
        var i: usize = 0;
        while (i < d.sessions.count()) {
            if (d.sessions.values()[i].count() == 0) {
                const id = d.sessions.keys()[i];
                d.sessions.values()[i].deinit(gpa);
                d.sessions.orderedRemoveAt(i);
                gpa.free(id);
            } else i += 1;
        }
        // What a fork copied is older than the fork: once that is too old to be shown, it can no longer be counted
        // twice.
        i = 0;
        while (i < d.forks.count()) {
            const day = tokenDayOf(d.forks.values()[i]);
            if (std.mem.order(u8, &day, &first) == .lt) {
                const id = d.forks.keys()[i];
                d.forks.orderedRemoveAt(i);
                gpa.free(id);
            } else i += 1;
        }
        var arena_state: std.heap.ArenaAllocator = .init(gpa);
        defer arena_state.deinit();
        const arena = arena_state.allocator();
        var sessions: json.Object = .empty;
        for (d.sessions.keys(), d.sessions.values()) |id, days| {
            var o: json.Object = .empty;
            for (days.keys(), days.values()) |k, t| try o.put(arena, k, .{ .int = t });
            try sessions.put(arena, id, .{ .object = o });
        }
        var forks: json.Object = .empty;
        for (d.forks.keys(), d.forks.values()) |id, at| try forks.put(arena, id, .{ .int = at });
        const text = try json.stringifyAlloc(arena, .{ .object = sessions });
        const forks_text = try json.stringifyAlloc(arena, .{ .object = forks });
        d.unsaved = false;
        writeBoth(arena, io, d.file, text, d.forks_file, forks_text) catch |e| {
            d.unsaved = true;
            log("could not save the tokens per day {s}", .{try why_mod.osError(arena, e)});
        };
    }

    /// Saves at the time it is now.
    pub fn saveNow(d: *TokenDays, io: Io) Allocator.Error!void {
        try d.save(io, util.nowMs());
    }
};

fn writeBoth(arena: Allocator, io: Io, file: []const u8, text: []const u8, forks_file: []const u8, forks: []const u8) !void {
    if (std.fs.path.dirname(file)) |dir| try fs.makeDirs(io, dir, 0o700);
    for ([_][2][]const u8{ .{ forks_file, forks }, .{ file, text } }) |f| {
        const tmp = try std.fmt.allocPrint(arena, "{s}.tmp", .{f[0]});
        try fs.replace(io, f[0], tmp, f[1], .{ .remove_on_error = false });
    }
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;
const js = @import("../base/js.zig");

fn ms(s: []const u8) i64 {
    return js.dateParse(s).?;
}

fn testNow() i64 {
    return ms("2026-11-18T03:00:00Z");
}

fn expectDays(expected: []const DayTokens, got: []const protocol.TokenDay) !void {
    try testing.expectEqual(expected.len, got.len);
    for (expected, got) |e, g| {
        try testing.expectEqualStrings(e.day, g[0]);
        try testing.expectEqual(e.tokens, g[1]);
    }
}

fn readAll(arena: Allocator, path: []const u8) ![]u8 {
    return fs.readFile(arena, testing.io, path);
}

test "the day is that of japan" {
    try testing.expectEqualStrings("2026-11-17", &tokenDayOf(ms("2026-11-17T14:59:59.999Z")));
    try testing.expectEqualStrings("2026-11-18", &tokenDayOf(ms("2026-11-17T15:00:00Z")));
}

test "reading again replaces and sessions add up" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var d = try TokenDays.init(testing.allocator, "/nonexistent/token-days.json");
    defer d.deinit();
    try d.record("a", &.{.{ .day = "2026-11-18", .tokens = 10 }}, testNow());
    try d.record("a", &.{.{ .day = "2026-11-18", .tokens = 10 }}, testNow());
    try d.record("b", &.{.{ .day = "2026-11-18", .tokens = 5 }}, testNow());
    try expectDays(&.{.{ .day = "2026-11-18", .tokens = 15 }}, try d.takeChanged(a));
    try d.record("a", &.{.{ .day = "2026-11-18", .tokens = 10 }}, testNow());
    try expectDays(&.{}, try d.takeChanged(a));
    try d.record("a", &.{.{ .day = "2026-11-18", .tokens = 12 }}, testNow());
    try expectDays(&.{.{ .day = "2026-11-18", .tokens = 17 }}, try d.takeChanged(a));
}

test "days stay after a restart" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "token-days-");
    defer dir.deinit();
    const file = try dir.join(a, "token-days.json");
    var before = try TokenDays.init(testing.allocator, file);
    defer before.deinit();
    try before.record("removed", &.{.{ .day = "2026-11-10", .tokens = 40 }}, testNow());
    try before.record("kept", &.{.{ .day = "2026-11-18", .tokens = 7 }}, testNow());
    try before.save(testing.io, testNow());
    // The file as the TypeScript gasho-daemon writes it.
    try testing.expectEqualStrings("{\"removed\":{\"2026-11-10\":40},\"kept\":{\"2026-11-18\":7}}", try readAll(a, file));
    try testing.expectEqualStrings("{}", try readAll(a, try dir.join(a, "token-forks.json")));
    const st = try Io.Dir.cwd().statFile(testing.io, file, .{});
    try testing.expectEqual(@as(u32, 0o600), @as(u32, @intCast(st.permissions.toMode() & 0o777)));

    var after = try TokenDays.init(testing.allocator, file);
    defer after.deinit();
    try after.load(testing.io);
    try after.record("kept", &.{.{ .day = "2026-11-18", .tokens = 9 }}, testNow());
    try expectDays(&.{ .{ .day = "2026-11-10", .tokens = 40 }, .{ .day = "2026-11-18", .tokens = 9 } }, try after.all(a, testNow()));
    try expectDays(&.{}, try after.takeChanged(a));
}

test "only the last 371 days" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "token-days-");
    defer dir.deinit();
    const file = try dir.join(a, "token-days.json");
    var d = try TokenDays.init(testing.allocator, file);
    defer d.deinit();
    try d.record("a", &.{ .{ .day = "2025-11-12", .tokens = 1 }, .{ .day = "2025-11-13", .tokens = 2 } }, testNow());
    try expectDays(&.{.{ .day = "2025-11-13", .tokens = 2 }}, try d.all(a, testNow()));
    try d.save(testing.io, ms("2026-11-19T03:00:00Z"));
    try testing.expectEqualStrings("{}", try readAll(a, file));
}

test "forks stay until too old" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "token-days-");
    defer dir.deinit();
    const file = try dir.join(a, "token-days.json");
    var before = try TokenDays.init(testing.allocator, file);
    defer before.deinit();
    try before.rememberFork("recent", testNow() - 1000);
    try before.rememberFork("old", ms("2025-11-12T03:00:00Z"));
    try before.save(testing.io, testNow());
    var after = try TokenDays.init(testing.allocator, file);
    defer after.deinit();
    try after.load(testing.io);
    try testing.expectEqual(@as(?i64, testNow() - 1000), after.forkedAt("recent"));
    try testing.expectEqual(@as(?i64, null), after.forkedAt("old"));
    try testing.expectEqual(@as(?i64, null), after.forkedAt("other"));
}

test "reads what the typescript one wrote" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "token-days-");
    defer dir.deinit();
    const file = try dir.join(a, "token-days.json");
    // As token-days.ts writes them; values that are not counts are left out.
    try fs.write(testing.io, file, "{\"a\":{\"2026-11-17\":16,\"2026-11-18\":26},\"b\":{\"2026-11-18\":3,\"2026-11-16\":0,\"x\":\"y\"},\"c\":5,\"d\":{}}", .{});
    try fs.write(testing.io, try dir.join(a, "token-forks.json"), "{\"f\":1795398000000,\"g\":-1,\"h\":\"x\"}", .{});
    var d = try TokenDays.init(testing.allocator, file);
    defer d.deinit();
    try d.load(testing.io);
    try expectDays(&.{ .{ .day = "2026-11-17", .tokens = 16 }, .{ .day = "2026-11-18", .tokens = 29 } }, try d.all(a, testNow()));
    try testing.expectEqual(@as(?i64, 1_795_398_000_000), d.forkedAt("f"));
    try testing.expectEqual(@as(?i64, null), d.forkedAt("g"));
    try d.record("a", &.{.{ .day = "2026-11-18", .tokens = 27 }}, testNow());
    try d.save(testing.io, testNow());
    try testing.expectEqualStrings("{\"a\":{\"2026-11-17\":16,\"2026-11-18\":27},\"b\":{\"2026-11-18\":3}}", try readAll(a, file));
    try testing.expectEqualStrings("{\"f\":1795398000000}", try readAll(a, try dir.join(a, "token-forks.json")));
}
