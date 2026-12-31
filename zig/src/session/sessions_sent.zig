// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What gasho-daemon sent of its sessions on the connection to the Gasho server, and what it sends next: the whole list
//! (sessions), or, to a Gasho server that said it takes them (hub.features), only the sessions that changed
//! (sessions.changed; 4rtofl/Gasho.Epic#927). The whole list is sent first on every connection, when the Gasho server
//! asks for it (sessions.get), and at least every `whole_every`. The Rust: daemon/sessions_sent.rs.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const protocol = @import("../proto/protocol.zig");
const SessionInfo = protocol.SessionInfo;

/// What hub.features names when the Gasho server takes sessions.changed.
pub const sessions_changed = "sessions.changed";
/// The whole list goes at least this often while only what changed goes.
pub const whole_every: Io.Duration = .fromSeconds(5 * 60);
/// A list in which only the tokens changed waits until this long after the last one sent (daemon.rs's TOKENS_EVERY).
pub const tokens_every: Io.Duration = .fromSeconds(40);

/// What was sent of the sessions on this connection. Guarded by the owner's lock.
pub const SentSessions = struct {
    /// Holds the ids, the bodies and the list without tokens of what was sent last.
    store: std.heap.ArenaAllocator,
    /// The ids of the sessions as sent, in the list's order, and each one's JSON.
    ids: []const []const u8 = &.{},
    bodies: []const []const u8 = &.{},
    untokened: []const u8 = "",
    at: ?Io.Timestamp = null,
    /// The Gasho server said it takes sessions.changed on this connection (hub.features).
    takes_changed: bool = false,
    /// When the whole list was sent on this connection last: none yet, the next list goes whole.
    whole_at: ?Io.Timestamp = null,
    /// The Gasho server asked for the whole list (sessions.get): the next goes whole, also when nothing changed.
    whole_asked: bool = false,

    pub fn init(gpa: Allocator) SentSessions {
        return .{ .store = .init(gpa) };
    }

    pub fn deinit(s: *SentSessions) void {
        s.store.deinit();
    }

    /// A new connection (welcome).
    pub fn forget(s: *SentSessions) void {
        const gpa = s.store.child_allocator;
        s.store.deinit();
        s.* = .init(gpa);
    }

    /// What the Gasho server said it takes (hub.features).
    pub fn features(s: *SentSessions, list: []const protocol.HubFeature) void {
        s.takes_changed = false;
        for (list) |f| if (f == .@"sessions.changed") {
            s.takes_changed = true;
        };
    }

    /// The Gasho server asked for the whole list (sessions.get).
    pub fn askWhole(s: *SentSessions) void {
        s.whole_asked = true;
    }

    /// What to send of `sessions`, the list as it is now in the order sent, and takes it as sent: null when nothing
    /// changed, or only the tokens since less than `tokens_every` ago. The caller sends it before another list is
    /// taken (under the same lock). The message is in `arena` and points into `sessions`.
    pub fn next(
        s: *SentSessions,
        arena: Allocator,
        io: Io,
        sessions: []const SessionInfo,
    ) error{OutOfMemory}!?protocol.DaemonToHub {
        const bodies = try arena.alloc([]const u8, sessions.len);
        const ids = try arena.alloc([]const u8, sessions.len);
        for (sessions, bodies, ids) |info, *body, *id| {
            body.* = protocol.stringify(arena, info) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Unrecognized => return null,
            };
            id.* = info.session_id;
        }
        const asked = s.whole_asked;
        // The first list on a connection goes also when it is empty: the Gasho server drops the sessions it kept.
        if (!asked and s.at != null and sameList(ids, s.ids) and sameList(bodies, s.bodies)) return null;
        const untokened = try withoutTokens(arena, sessions) orelse "";
        const now = Io.Clock.awake.now(io);
        if (!asked and std.mem.eql(u8, untokened, s.untokened)) {
            if (s.at) |at| if (at.durationTo(now).nanoseconds < tokens_every.nanoseconds) return null;
        }
        // Two sessions of one id cannot be told apart in what changed: the whole list goes.
        var unique = true;
        var seen: std.array_hash_map.String(void) = .empty;
        for (ids) |id| {
            if ((try seen.getOrPut(arena, id)).found_existing) unique = false;
        }
        const whole = asked or !s.takes_changed or !unique or
            (if (s.whole_at) |at| at.durationTo(now).nanoseconds >= whole_every.nanoseconds else true);
        var message: protocol.DaemonToHub = undefined;
        if (whole) {
            s.whole_at = now;
            s.whole_asked = false;
            message = .{ .sessions = .{ .sessions = sessions } };
        } else {
            var before: std.array_hash_map.String([]const u8) = .empty;
            for (s.ids, s.bodies) |id, body| try before.put(arena, id, body);
            var changed: std.ArrayList(SessionInfo) = .empty;
            for (sessions, bodies) |info, body| {
                const old = before.get(info.session_id);
                if (old == null or !std.mem.eql(u8, old.?, body)) try changed.append(arena, info);
            }
            // The order and the set, only when either changed: a session added or gone always changes the set.
            message = .{ .@"sessions.changed" = .{
                .ids = if (sameList(ids, s.ids)) null else ids,
                .sessions = changed.items,
            } };
        }

        _ = s.store.reset(.retain_capacity);
        const keep = s.store.allocator();
        const kept_ids = try keep.alloc([]const u8, ids.len);
        for (ids, kept_ids) |x, *y| y.* = try keep.dupe(u8, x);
        const kept_bodies = try keep.alloc([]const u8, bodies.len);
        for (bodies, kept_bodies) |x, *y| y.* = try keep.dupe(u8, x);
        s.ids = kept_ids;
        s.bodies = kept_bodies;
        s.untokened = try keep.dupe(u8, untokened);
        s.at = now;
        return message;
    }
};

fn sameList(a: []const []const u8, b: []const []const u8) bool {
    if (a.len != b.len) return false;
    for (a, b) |x, y| if (!std.mem.eql(u8, x, y)) return false;
    return true;
}

/// The list as sent, without the tokens; null when it cannot be written.
fn withoutTokens(arena: Allocator, sessions: []const SessionInfo) error{OutOfMemory}!?[]const u8 {
    const bare = try arena.dupe(SessionInfo, sessions);
    for (bare) |*i| {
        i.tokens = null;
        i.token_hours = null;
    }
    return protocol.stringify(arena, @as([]const SessionInfo, bare)) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Unrecognized => null,
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn testSession(id: []const u8, active: i64) SessionInfo {
    return .{
        .session_id = id,
        .cwd = "/x",
        .pr_links = &.{},
        .rc_mode = .none,
        .status = .unknown,
        .last_activity_at = active,
    };
}

/// `[type, ids or null, [sessionIds]]` of what `next` makes of `list`, as JSON; "null" when it makes nothing.
fn sentOf(arena: Allocator, s: *SentSessions, list: []const SessionInfo) ![]const u8 {
    const m = (try s.next(arena, testing.io, list)) orelse return "null";
    const v = try protocol.toJson(arena, m);
    var of: std.ArrayList(u8) = .empty;
    for (v.get("sessions").?.array.items, 0..) |i, n| {
        if (n > 0) try of.append(arena, ',');
        try of.print(arena, "\"{s}\"", .{i.get("sessionId").?.string});
    }
    const ids = if (v.get("ids")) |x| try @import("../base/json.zig").stringifyAlloc(arena, x) else "null";
    return std.fmt.allocPrint(arena, "[\"{s}\",{s},[{s}]]", .{ v.get("type").?.string, ids, of.items });
}

fn takingChanged() SentSessions {
    var s: SentSessions = .init(testing.allocator);
    s.features(&.{.@"sessions.changed"});
    return s;
}

fn past(by: Io.Duration) Io.Timestamp {
    return Io.Clock.awake.now(testing.io).subDuration(by);
}

test "a gasho server that did not say it takes sessions changed is sent the whole list each time" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: SentSessions = .init(testing.allocator);
    defer s.deinit();
    var list = [_]SessionInfo{ testSession("a", 3), testSession("b", 2), testSession("c", 1) };
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\",\"c\"]]", try sentOf(a, &s, &list));
    try testing.expectEqualStrings("null", try sentOf(a, &s, &list));
    list[1].last_activity_at = 4;
    std.mem.swap(SessionInfo, &list[0], &list[1]);
    try testing.expectEqualStrings("[\"sessions\",null,[\"b\",\"a\",\"c\"]]", try sentOf(a, &s, &list));
    // A feature it does not know is not sessions.changed.
    s.features(&.{.unrecognized});
    list[2].title = "c2";
    try testing.expectEqualStrings("[\"sessions\",null,[\"b\",\"a\",\"c\"]]", try sentOf(a, &s, &list));
}

test "after the whole list only the sessions that changed go with the ids only when the order or the set changed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    var list: std.ArrayList(SessionInfo) = .empty;
    try list.appendSlice(a, &.{ testSession("a", 3), testSession("b", 2), testSession("c", 1) });
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\",\"c\"]]", try sentOf(a, &s, list.items));
    list.items[0].last_activity_at = 5;
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"a\"]]", try sentOf(a, &s, list.items));
    try testing.expectEqualStrings("null", try sentOf(a, &s, list.items));
    list.items[2].last_activity_at = 6;
    std.mem.rotate(SessionInfo, list.items, 2);
    try testing.expectEqualStrings("[\"sessions.changed\",[\"c\",\"a\",\"b\"],[\"c\"]]", try sentOf(a, &s, list.items));
    _ = list.orderedRemove(2);
    try testing.expectEqualStrings("[\"sessions.changed\",[\"c\",\"a\"],[]]", try sentOf(a, &s, list.items));
    try list.insert(a, 0, testSession("d", 7));
    try testing.expectEqualStrings("[\"sessions.changed\",[\"d\",\"c\",\"a\"],[\"d\"]]", try sentOf(a, &s, list.items));
    // What is sent is the body as the whole list has it.
    const again = [_]SessionInfo{ testSession("d", 8), list.items[1], list.items[2] };
    const m = (try s.next(a, testing.io, &again)).?;
    const v = try protocol.toJson(a, m);
    try testing.expectEqualStrings(
        try protocol.stringify(a, testSession("d", 8)),
        try @import("../base/json.zig").stringifyAlloc(a, v.get("sessions").?.array.items[0]),
    );
}

test "a new connection starts again with the whole list until the gasho server says it takes sessions changed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    var list = [_]SessionInfo{ testSession("a", 2), testSession("b", 1) };
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    list[0].last_activity_at = 3;
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"a\"]]", try sentOf(a, &s, &list));

    s.forget();
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    list[0].last_activity_at = 4;
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    // Said after the welcome: the whole list was sent on this connection, then only what changed.
    s.features(&.{.@"sessions.changed"});
    list[1].title = "b2";
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"b\"]]", try sentOf(a, &s, &list));
    // Said before any list was sent on the connection: the first one is whole all the same.
    s.forget();
    s.features(&.{.@"sessions.changed"});
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
}

test "sessions get sends the whole list also when nothing changed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    var list = [_]SessionInfo{ testSession("a", 2), testSession("b", 1) };
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    s.askWhole();
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    try testing.expectEqualStrings("null", try sentOf(a, &s, &list));
    list[0].last_activity_at = 3;
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"a\"]]", try sentOf(a, &s, &list));
    // Asked for while only the tokens changed since a moment ago: the whole list goes, the tokens with it.
    list[1].tokens = .{ .cache_read = 0, .cache_write = 0, .input = 1, .output = 0 };
    s.askWhole();
    const m = (try s.next(a, testing.io, &list)).?;
    try testing.expectEqual(@as(i64, 1), m.sessions.sessions[1].tokens.?.input);
}

test "the whole list goes again once five minutes passed since the last whole one" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    var list = [_]SessionInfo{ testSession("a", 2), testSession("b", 1) };
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    s.whole_at = past(whole_every);
    list[0].last_activity_at = 3;
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    list[0].last_activity_at = 4;
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"a\"]]", try sentOf(a, &s, &list));
}

test "a change of the tokens only waits also while only what changed goes" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    var list = [_]SessionInfo{ testSession("a", 2), testSession("b", 1) };
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, &list));
    list[1].tokens = .{ .cache_read = 0, .cache_write = 0, .input = 1, .output = 0 };
    try testing.expectEqualStrings("null", try sentOf(a, &s, &list));
    s.at = past(tokens_every);
    list[1].tokens.?.input = 2;
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"b\"]]", try sentOf(a, &s, &list));
    // The end of the work goes at once, with the tokens held back.
    list[0].tokens = .{ .cache_read = 0, .cache_write = 0, .input = 3, .output = 0 };
    try testing.expectEqualStrings("null", try sentOf(a, &s, &list));
    list[0].status = .idle;
    try testing.expectEqualStrings("[\"sessions.changed\",null,[\"a\"]]", try sentOf(a, &s, &list));
}

test "the first list on a connection goes also when it is empty" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    try testing.expectEqualStrings("[\"sessions\",null,[]]", try sentOf(a, &s, &.{}));
    try testing.expectEqualStrings("null", try sentOf(a, &s, &.{}));
    s.forget();
    try testing.expectEqualStrings("[\"sessions\",null,[]]", try sentOf(a, &s, &.{}));
}

test "sessions of one id go in the whole list" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = takingChanged();
    defer s.deinit();
    const list = [_]SessionInfo{ testSession("a", 2), testSession("b", 1), testSession("a", 0) };
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\"]]", try sentOf(a, &s, list[0..2]));
    try testing.expectEqualStrings("[\"sessions\",null,[\"a\",\"b\",\"a\"]]", try sentOf(a, &s, &list));
}
