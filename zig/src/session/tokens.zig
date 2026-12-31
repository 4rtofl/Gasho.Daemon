// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tokens a session has used (tokens.ts), from Claude Code's transcripts: the session's own and its subagents'
//! (kept beside it in <project>/<sessionId>/subagents/, workflows included). Every reply records its usage; a reply
//! written as several records (one per content block) repeats the same usage, so each reply (its message id) counts
//! once.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const int = @import("../proto/int.zig");
const protocol = @import("../proto/protocol.zig");
const token_days = @import("token_days.zig");
const DayTokens = token_days.DayTokens;

pub const HOUR: i64 = 3_600_000;
/// Hours of use kept per session: the home screen compares the last 24 hours with the 24 before.
pub const TOKEN_HOURS: i64 = 48;
/// Bytes read from one file per update; the rest is read the next time.
const READ_MAX: u64 = 32 * 1024 * 1024;

pub const Usage = struct {
    input: i64 = 0,
    output: i64 = 0,
    cache_write: i64 = 0,
    cache_read: i64 = 0,

    pub fn add(u: *Usage, other: Usage, sign: i64) void {
        u.input +%= sign *% other.input;
        u.output +%= sign *% other.output;
        u.cache_write +%= sign *% other.cache_write;
        u.cache_read +%= sign *% other.cache_read;
    }

    pub fn sum(u: Usage) i64 {
        return u.input +% u.output +% u.cache_write +% u.cache_read;
    }

    pub fn wire(u: Usage) protocol.TokenUsage {
        return .{ .input = u.input, .output = u.output, .cache_write = u.cache_write, .cache_read = u.cache_read };
    }

    pub fn eql(a: Usage, b: Usage) bool {
        return std.meta.eql(a, b);
    }
};

/// The usage a transcript line records (a reply of Claude).
pub const Reply = struct {
    id: []const u8,
    at: i64,
    usage: Usage,
    /// The line is a copy of a reply made before /branch moved the conversation to this transcript (Claude Code marks
    /// these with forkedFrom).
    copied: bool,
};

/// Whether a value is what JavaScript takes as true.
fn truthy(v: ?json.Value) bool {
    return switch (v orelse return false) {
        .null => false,
        .bool => |b| b,
        .int => |i| i != 0,
        .uint => |u| u != 0,
        .float => |f| f != 0 and !std.math.isNan(f),
        .string => |s| s.len != 0,
        else => true,
    };
}

/// The usage a transcript line records (a reply of Claude), or null. `id` points into `arena` (or `line`).
pub fn usageOfLine(arena: Allocator, line: []const u8) Allocator.Error!?Reply {
    // Most lines record no usage; skip them before parsing.
    if (std.mem.find(u8, line, "\"usage\"") == null) return null;
    const r = json.parse(arena, line) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const message = r.get("message") orelse return null;
    const u = message.get("usage") orelse return null;
    if (!truthy(u)) return null;
    const id = json.Value.asString(message.get("id")) orelse return null;
    const kind = json.Value.asString(r.get("type")) orelse return null;
    if (!std.mem.eql(u8, kind, "assistant")) return null;
    const N = struct {
        fn of(usage: json.Value, k: []const u8) i64 {
            const v = usage.get(k) orelse return 0;
            const n = json.Value.asFloat(v) orelse return 0;
            if (!(std.math.isFinite(n) and n > 0)) return 0;
            return int.fromJson(v) orelse 0;
        }
    };
    const at = if (json.Value.asString(r.get("timestamp"))) |t| js.dateParse(t) orelse 0 else 0;
    return .{
        .id = id,
        .at = at,
        .usage = .{
            .input = N.of(u, "input_tokens"),
            .output = N.of(u, "output_tokens"),
            .cache_write = N.of(u, "cache_creation_input_tokens"),
            .cache_read = N.of(u, "cache_read_input_tokens"),
        },
        .copied = truthy(r.get("forkedFrom")),
    };
}

/// The .jsonl files under `dir` (any depth); none when it does not exist. In `arena`.
fn transcriptsIn(arena: Allocator, io: Io, dir: []const u8, out: *std.ArrayList([]const u8)) (Allocator.Error || Io.Cancelable)!void {
    var todo: std.ArrayList([]const u8) = .empty;
    try todo.append(arena, dir);
    while (todo.pop()) |d| {
        var handle = Io.Dir.cwd().openDir(io, d, .{ .iterate = true }) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            continue;
        };
        defer handle.close(io);
        var it = handle.iterate();
        while (true) {
            const entry = it.next(io) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                break;
            } orelse break;
            const path = try std.fmt.allocPrint(arena, "{s}/{s}", .{ d, entry.name });
            var kind = entry.kind;
            if (kind == .unknown) {
                if (handle.statFile(io, entry.name, .{ .follow_symlinks = false })) |st| kind = st.kind else |_| {}
            }
            if (kind == .directory) try todo.append(arena, path);
            if (std.mem.endsWith(u8, path, ".jsonl")) try out.append(arena, path);
        }
    }
}

const Counted = struct {
    hour: i64,
    day: token_days.Day,
    day_tokens: i64,
    usage: Usage,
};

const Read = struct {
    offset: u64 = 0,
    rest: []u8 = &.{},
};

/// One hour of use.
pub const HourUsage = struct { hour: i64, usage: Usage };

/// Counts the tokens of one session; `update` reads what was written since the last call. `since` (ms): replies made
/// before it are not counted. A fork's transcript starts with a copy of the conversation it was forked from, with the
/// replies' times and usage; those tokens were used by that session, not by the fork. After /branch the same process
/// goes on in a new transcript that starts with such a copy: the session still shows them as its own, but the days
/// leave them out, as the days of the id they were made under already hold them.
///
/// Not locked: one read at a time, so the caller holds a mutex around it for the whole read.
pub const TokenCounter = struct {
    gpa: Allocator,
    transcript: []u8,
    since: i64,
    replies: std.StringHashMapUnmanaged(Counted) = .empty,
    total: Usage = .{},
    by_hour: std.AutoHashMapUnmanaged(i64, Usage) = .empty,
    by_day: std.array_hash_map.Auto(token_days.Day, i64) = .empty,
    files: std.StringHashMapUnmanaged(Read) = .empty,
    unread: bool = false,

    pub fn init(gpa: Allocator, transcript: []const u8, since: ?i64) Allocator.Error!TokenCounter {
        return .{ .gpa = gpa, .transcript = try gpa.dupe(u8, transcript), .since = since orelse 0 };
    }

    pub fn deinit(c: *TokenCounter) void {
        const gpa = c.gpa;
        var replies = c.replies.keyIterator();
        while (replies.next()) |k| gpa.free(k.*);
        c.replies.deinit(gpa);
        c.by_hour.deinit(gpa);
        c.by_day.deinit(gpa);
        var files = c.files.iterator();
        while (files.next()) |e| {
            gpa.free(e.key_ptr.*);
            gpa.free(e.value_ptr.rest);
        }
        c.files.deinit(gpa);
        gpa.free(c.transcript);
    }

    /// Reads the session's transcript and its subagents' from where the last call stopped; whether anything changed.
    pub fn update(c: *TokenCounter, io: Io) (Allocator.Error || Io.Cancelable)!bool {
        var arena_state: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena_state.deinit();
        const arena = arena_state.allocator();
        const slash = std.mem.findScalarLast(u8, c.transcript, '/');
        const name = if (slash) |i| c.transcript[i + 1 ..] else c.transcript;
        const parent = c.transcript[0 .. c.transcript.len - name.len];
        const stem = if (std.mem.endsWith(u8, name, ".jsonl")) name[0 .. name.len - ".jsonl".len] else name;
        const subagents = try std.fmt.allocPrint(arena, "{s}{s}/subagents", .{ parent, stem });
        var changed = false;
        c.unread = false;
        var files: std.ArrayList([]const u8) = .empty;
        try files.append(arena, c.transcript);
        try transcriptsIn(arena, io, subagents, &files);
        for (files.items) |file| {
            if (try c.read(io, file)) changed = true;
        }
        return changed;
    }

    fn read(c: *TokenCounter, io: Io, file: []const u8) (Allocator.Error || Io.Cancelable)!bool {
        const gpa = c.gpa;
        const entry = try c.files.getOrPut(gpa, file);
        if (!entry.found_existing) {
            entry.key_ptr.* = gpa.dupe(u8, file) catch |e| {
                _ = c.files.remove(file);
                return e;
            };
            entry.value_ptr.* = .{};
        }
        // `readOn` puts nothing into `files`: the pointer stays.
        return c.readOn(io, file, entry.value_ptr);
    }

    fn readOn(c: *TokenCounter, io: Io, file: []const u8, known: *Read) (Allocator.Error || Io.Cancelable)!bool {
        const gpa = c.gpa;
        const fh = Io.Dir.cwd().openFile(io, file, .{}) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            return false;
        };
        defer fh.close(io);
        const size = fh.length(io) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            return false;
        };
        if (size < known.offset) {
            // Rewritten: what was counted from it stays counted (replies are counted by id), and it is read again.
            known.offset = 0;
            gpa.free(known.rest);
            known.rest = &.{};
        }
        if (size == known.offset) return false;
        const want: usize = @intCast(@min(size - known.offset, READ_MAX));
        // Only whole lines: the rest (with a character split between reads) waits for the next read.
        const data = try gpa.alloc(u8, known.rest.len + want);
        defer gpa.free(data);
        @memcpy(data[0..known.rest.len], known.rest);
        const got = fh.readPositionalAll(io, data[known.rest.len..], known.offset) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            return false;
        };
        const have = data[0 .. known.rest.len + got];
        const whole = if (std.mem.findScalarLast(u8, have, '\n')) |i| i + 1 else 0;
        const rest = try gpa.dupe(u8, have[whole..]);
        gpa.free(known.rest);
        known.rest = rest;
        known.offset += got;
        if (known.offset < size) c.unread = true;
        var changed = false;
        var line_arena: std.heap.ArenaAllocator = .init(gpa);
        defer line_arena.deinit();
        var lines = std.mem.splitScalar(u8, have[0..whole], '\n');
        while (lines.next()) |raw| {
            _ = line_arena.reset(.retain_capacity);
            if (std.mem.find(u8, raw, "\"usage\"") == null) continue;
            const line = try util.utf8Lossy(line_arena.allocator(), raw);
            const said = try usageOfLine(line_arena.allocator(), line) orelse continue;
            if (said.at >= c.since and try c.count(said)) changed = true;
        }
        return changed;
    }

    /// Counts a reply, replacing what an earlier record of the same reply counted.
    fn count(c: *TokenCounter, r: Reply) Allocator.Error!bool {
        const gpa = c.gpa;
        const hour = @divFloor(r.at, HOUR) * HOUR;
        const day = token_days.tokenDayOf(r.at);
        const day_tokens: i64 = if (r.copied) 0 else r.usage.sum();
        // Room for everything first, so that a failure leaves the sums as they were.
        try c.by_hour.ensureUnusedCapacity(gpa, 1);
        try c.by_day.ensureUnusedCapacity(gpa, 1);
        if (c.replies.getPtr(r.id)) |before| {
            if (before.hour == hour and std.mem.eql(u8, &before.day, &day) and before.day_tokens == day_tokens and
                before.usage.eql(r.usage)) return false;
            c.total.add(before.usage, -1);
            if (c.by_hour.getPtr(before.hour)) |h| h.add(before.usage, -1);
            const d = c.by_day.getOrPutAssumeCapacity(before.day);
            if (!d.found_existing) d.value_ptr.* = 0;
            d.value_ptr.* -%= before.day_tokens;
            before.* = .{ .hour = hour, .day = day, .day_tokens = day_tokens, .usage = r.usage };
        } else {
            const id = try gpa.dupe(u8, r.id);
            errdefer gpa.free(id);
            try c.replies.put(gpa, id, .{ .hour = hour, .day = day, .day_tokens = day_tokens, .usage = r.usage });
        }
        c.total.add(r.usage, 1);
        const d = c.by_day.getOrPutAssumeCapacity(day);
        if (!d.found_existing) d.value_ptr.* = 0;
        d.value_ptr.* +%= day_tokens;
        const h = c.by_hour.getOrPutAssumeCapacity(hour);
        if (!h.found_existing) h.value_ptr.* = .{};
        h.value_ptr.add(r.usage, 1);
        return true;
    }

    pub fn totals(c: *const TokenCounter) Usage {
        return c.total;
    }

    /// Whether the last update reached the end of every file: until then, the days add up to less than they will.
    pub fn complete(c: *const TokenCounter) bool {
        return !c.unread;
    }

    /// The tokens used per day (Japan Standard Time); days without use are left out. In `arena`.
    pub fn days(c: *const TokenCounter, arena: Allocator) Allocator.Error![]const DayTokens {
        var out: std.ArrayList(DayTokens) = .empty;
        for (c.by_day.keys(), c.by_day.values()) |d, t| {
            if (t > 0) try out.append(arena, .{ .day = try arena.dupe(u8, &d), .tokens = t });
        }
        return out.items;
    }

    /// The use per hour over the last TOKEN_HOURS hours, oldest first; hours without use are left out. In `arena`.
    pub fn hours(c: *const TokenCounter, arena: Allocator, now: i64) Allocator.Error![]const HourUsage {
        const since = @divFloor(now, HOUR) * HOUR - (TOKEN_HOURS - 1) * HOUR;
        var out: std.ArrayList(HourUsage) = .empty;
        var it = c.by_hour.iterator();
        while (it.next()) |e| {
            if (e.key_ptr.* >= since and e.value_ptr.sum() > 0) {
                try out.append(arena, .{ .hour = e.key_ptr.*, .usage = e.value_ptr.* });
            }
        }
        const less = struct {
            fn f(_: void, a: HourUsage, b: HourUsage) bool {
                return a.hour < b.hour;
            }
        }.f;
        std.mem.sort(HourUsage, out.items, {}, less);
        return out.items;
    }
};

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;
const fs = @import("../base/fs.zig");

fn reply(a: Allocator, id: []const u8, at_text: []const u8, usage: []const u8, extra: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "{{\"type\":\"assistant\",\"timestamp\":\"{s}\",\"message\":{{\"id\":\"{s}\",\"model\":\"claude-opus-5-5\",\"usage\":{s},\"content\":[{{\"type\":\"text\",\"text\":\"はい{s}\"}}]}}}}\n", .{ at_text, id, usage, extra });
}

fn usageText(a: Allocator, input: i64, output: i64, cache_write: i64, cache_read: i64) ![]const u8 {
    return std.fmt.allocPrint(a, "{{\"input_tokens\":{d},\"output_tokens\":{d},\"cache_creation_input_tokens\":{d},\"cache_read_input_tokens\":{d}}}", .{ input, output, cache_write, cache_read });
}

fn ms(s: []const u8) i64 {
    return js.dateParse(s).?;
}

fn expectDays(c: *const TokenCounter, a: Allocator, expected: []const DayTokens) !void {
    const got = try c.days(a);
    try testing.expectEqual(expected.len, got.len);
    for (expected, got) |e, g| {
        try testing.expectEqualStrings(e.day, g.day);
        try testing.expectEqual(e.tokens, g.tokens);
    }
}

fn append(file: []const u8, data: []const u8) !void {
    const fh = try Io.Dir.cwd().openFile(testing.io, file, .{ .mode = .read_write });
    defer fh.close(testing.io);
    const size = try fh.length(testing.io);
    try fh.writePositionalAll(testing.io, data, size);
}

test "usage of a line" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const line = try reply(a, "m1", "2026-11-12T10:15:00Z", try usageText(a, 2, 738, 3101, 45541), "");
    const r = (try usageOfLine(a, std.mem.trimEnd(u8, line, "\n"))).?;
    try testing.expectEqualStrings("m1", r.id);
    try testing.expectEqual(ms("2026-11-12T10:15:00Z"), r.at);
    try testing.expect(r.usage.eql(.{ .input = 2, .output = 738, .cache_write = 3101, .cache_read = 45541 }));
    try testing.expect(!r.copied);
    try testing.expect(try usageOfLine(a, "{\"type\":\"user\",\"message\":{\"usage\":{}}}") == null);
    try testing.expect(try usageOfLine(a, "{\"type\":\"assistant\",\"usage\": broken") == null);
}

test "once per reply across subagents as written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "tokens-");
    defer dir.deinit();
    const transcript = try dir.join(a, "s1.jsonl");
    const workflow = try dir.join(a, "s1/subagents/workflows/wf_1");
    try fs.makeDirs(testing.io, workflow, 0o755);
    const m1 = try usageText(a, 1, 10, 100, 1000);
    try fs.write(testing.io, transcript, try std.mem.concat(a, u8, &.{
        try reply(a, "m1", "2026-11-12T10:15:00Z", m1, ""),
        try reply(a, "m1", "2026-11-12T10:15:01Z", m1, ""),
    }), .{});
    try fs.write(testing.io, try dir.join(a, "s1/subagents/agent-a.jsonl"), try reply(a, "a1", "2026-11-12T11:00:00Z", try usageText(a, 2, 20, 0, 0), ""), .{});
    try fs.write(testing.io, try std.fmt.allocPrint(a, "{s}/agent-b.jsonl", .{workflow}), try reply(a, "b1", "2026-11-12T11:30:00Z", try usageText(a, 3, 30, 0, 300), ""), .{});
    var c = try TokenCounter.init(testing.allocator, transcript, null);
    defer c.deinit();
    try testing.expect(try c.update(testing.io));
    try testing.expect(c.totals().eql(.{ .input = 6, .output = 60, .cache_write = 100, .cache_read = 1300 }));
    try testing.expect(!try c.update(testing.io));
    // A reply written in two pieces, split inside a character, counts once the line is whole.
    const more = try reply(a, "m2", "2026-11-12T12:05:00Z", try usageText(a, 4, 40, 0, 0), "（続き）");
    const cut = std.mem.find(u8, more, "続").? + 1;
    try append(transcript, more[0..cut]);
    _ = try c.update(testing.io);
    try testing.expectEqual(@as(i64, 60), c.totals().output);
    try append(transcript, more[cut..]);
    try testing.expect(try c.update(testing.io));
    try testing.expectEqual(@as(i64, 100), c.totals().output);
    const hours = try c.hours(a, ms("2026-11-12T12:30:00Z"));
    try testing.expectEqual(@as(usize, 3), hours.len);
    for (hours, [_][]const u8{ "10:00", "11:00", "12:00" }, [_]i64{ 10, 50, 40 }) |h, time, output| {
        var buf: [32]u8 = undefined;
        try testing.expectEqualStrings(time, util.isoTime(&buf, h.hour)[11..16]);
        try testing.expectEqual(output, h.usage.output);
    }
    try testing.expectEqual(@as(usize, 0), (try c.hours(a, ms("2026-11-15T00:00:00Z"))).len);
}

// tokens.test.ts:68
test "counts at once read on from where the transcript was and miss none of what is written after" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "tokens-");
    defer dir.deinit();
    const transcript = try dir.join(a, "s1.jsonl");
    try fs.write(testing.io, transcript, try reply(a, "m1", "2026-11-18T02:00:00Z", "{\"output_tokens\":1}", ""), .{});
    // The daemon holds a counter with a mutex (conversation.rs), so the counts asked at once take turns.
    var c = try TokenCounter.init(testing.allocator, transcript, null);
    defer c.deinit();
    var mutex: Io.Mutex = .init;
    const Ask = struct {
        fn run(io: Io, m: *Io.Mutex, counter: *TokenCounter) void {
            m.lockUncancelable(io);
            defer m.unlock(io);
            _ = counter.update(io) catch {};
        }
    };
    var group: Io.Group = .init;
    defer group.cancel(testing.io);
    for (0..10) |_| try group.concurrent(testing.io, Ask.run, .{ testing.io, &mutex, &c });
    try group.await(testing.io);
    // A reply written after is longer than they could have moved the offset on (else the file seems rewritten and
    // is read again from the start).
    var long_buf: std.ArrayList(u8) = .empty;
    for (0..1000) |_| try long_buf.appendSlice(a, "、");
    const long = long_buf.items;
    try append(transcript, try std.mem.concat(a, u8, &.{
        try reply(a, "m2", "2026-11-18T02:01:00Z", "{\"output_tokens\":10}", long),
        try reply(a, "m3", "2026-11-18T02:02:00Z", "{\"output_tokens\":100}", ""),
    }));
    _ = try c.update(testing.io);
    try testing.expectEqual(@as(i64, 111), c.totals().output);
}

test "a fork leaves out what it copied" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "tokens-");
    defer dir.deinit();
    const transcript = try dir.join(a, "fork.jsonl");
    const x = try usageText(a, 1, 10, 0, 100);
    try fs.write(testing.io, transcript, try std.mem.concat(a, u8, &.{
        try reply(a, "m1", "2026-11-13T09:00:00Z", x, ""),
        try reply(a, "m2", "2026-11-13T09:30:00Z", x, ""),
        try reply(a, "m3", "2026-11-13T10:05:00Z", x, ""),
    }), .{});
    var fork = try TokenCounter.init(testing.allocator, transcript, ms("2026-11-13T10:00:00Z"));
    defer fork.deinit();
    _ = try fork.update(testing.io);
    try testing.expect(fork.totals().eql(.{ .input = 1, .output = 10, .cache_write = 0, .cache_read = 100 }));
    var whole = try TokenCounter.init(testing.allocator, transcript, null);
    defer whole.deinit();
    _ = try whole.update(testing.io);
    try testing.expectEqual(@as(i64, 30), whole.totals().output);
}

test "days end at midnight in japan" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "tokens-");
    defer dir.deinit();
    const transcript = try dir.join(a, "s1.jsonl");
    try fs.write(testing.io, transcript, try std.mem.concat(a, u8, &.{
        try reply(a, "m1", "2026-11-17T14:59:59Z", try usageText(a, 10, 1, 2, 3), ""),
        try reply(a, "m2", "2026-11-17T15:00:00Z", try usageText(a, 20, 1, 2, 3), ""),
        try reply(a, "m2", "2026-11-17T15:00:00Z", try usageText(a, 20, 1, 2, 3), ""),
    }), .{});
    var c = try TokenCounter.init(testing.allocator, transcript, null);
    defer c.deinit();
    _ = try c.update(testing.io);
    try expectDays(&c, a, &.{ .{ .day = "2026-11-17", .tokens = 16 }, .{ .day = "2026-11-18", .tokens = 26 } });
    try testing.expect(c.complete());
}

test "a later record replaces" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "tokens-");
    defer dir.deinit();
    const transcript = try dir.join(a, "s1.jsonl");
    try fs.write(testing.io, transcript, try reply(a, "m1", "2026-11-18T01:00:00Z", "{\"input_tokens\":5}", ""), .{});
    var c = try TokenCounter.init(testing.allocator, transcript, null);
    defer c.deinit();
    _ = try c.update(testing.io);
    try append(transcript, try reply(a, "m1", "2026-11-18T01:00:00Z", "{\"input_tokens\":5,\"output_tokens\":7}", ""));
    _ = try c.update(testing.io);
    try expectDays(&c, a, &.{.{ .day = "2026-11-18", .tokens = 12 }});
}

test "a forks days and branch" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "tokens-");
    defer dir.deinit();
    const transcript = try dir.join(a, "fork.jsonl");
    try fs.write(testing.io, transcript, try std.mem.concat(a, u8, &.{
        try reply(a, "m1", "2026-11-16T01:00:00Z", "{\"input_tokens\":100}", ""),
        try reply(a, "m2", "2026-11-18T01:00:00Z", "{\"input_tokens\":3}", ""),
    }), .{});
    var c = try TokenCounter.init(testing.allocator, transcript, ms("2026-11-17T00:00:00Z"));
    defer c.deinit();
    _ = try c.update(testing.io);
    try expectDays(&c, a, &.{.{ .day = "2026-11-18", .tokens = 3 }});

    // After /branch, the days leave out the replies copied from before it.
    const before = try dir.join(a, "before.jsonl");
    const after = try dir.join(a, "after.jsonl");
    const first = try reply(a, "m1", "2026-11-18T01:00:00Z", "{\"input_tokens\":1100}", "");
    var copy = try json.parse(a, std.mem.trimEnd(u8, first, "\n"));
    var from: json.Value = json.empty_object;
    try json.put(a, &from, "sessionId", .{ .string = "before" });
    try json.put(a, &from, "messageUuid", .{ .string = "u1" });
    try json.put(a, &copy, "forkedFrom", from);
    try fs.write(testing.io, before, first, .{});
    try fs.write(testing.io, after, try std.mem.concat(a, u8, &.{
        try json.stringifyAlloc(a, copy),
        "\n",
        try reply(a, "m2", "2026-11-18T01:05:00Z", "{\"input_tokens\":1100}", ""),
    }), .{});
    var old = try TokenCounter.init(testing.allocator, before, null);
    defer old.deinit();
    var new = try TokenCounter.init(testing.allocator, after, null);
    defer new.deinit();
    _ = try old.update(testing.io);
    _ = try new.update(testing.io);
    try expectDays(&old, a, &.{.{ .day = "2026-11-18", .tokens = 1100 }});
    try expectDays(&new, a, &.{.{ .day = "2026-11-18", .tokens = 1100 }});
    try testing.expectEqual(@as(i64, 2200), new.totals().input);
    const now = ms("2026-11-18T03:00:00Z");
    var d = try token_days.TokenDays.init(testing.allocator, "/nonexistent/token-days.json");
    defer d.deinit();
    try d.record("before", try old.days(a), now);
    try d.record("after", try new.days(a), now);
    const all = try d.all(a, now);
    try testing.expectEqual(@as(usize, 1), all.len);
    try testing.expectEqualStrings("2026-11-18", all[0][0]);
    try testing.expectEqual(@as(i64, 2200), all[0][1]);
}
