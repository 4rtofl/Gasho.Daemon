// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Holds a session's next tool call while gasho-daemon types a message into it as Claude works (tool_hold.rs;
//! tool-hold.ts of 4rtofl/Gasho.Legacy's gasho-daemon): a permission dialog that opens as Enter is pressed takes the
//! Enter as a yes. Claude Code checks a tool call's permission only once its PreToolUse hooks have answered, so no
//! dialog opens while gasho-daemon holds the answer to its PreToolUse. The times are given by the caller, in ms of a
//! clock that only goes forward (`Io.Timestamp.now(io, .awake)`), so that the tests can move the clock.
//!
//! Not thread-safe: its owner locks around it. A tool call's answer is a `hooks.Reply`, always sent with no body (an
//! empty 200).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const hooks = @import("../core/hooks.zig");

/// How long a message typed while Claude works holds its next tool call at most, under the 5 s Claude Code waits for a
/// hook (busy.rs's TOOL_HOLD).
pub const TOOL_HOLD_MS: i64 = 3000;
/// How long a tool call may still open a permission dialog after its PreToolUse was answered: other PreToolUse hooks
/// may still run, and in auto mode a model decides on the permission first, which takes seconds.
pub const DIALOG_MAY_OPEN_MS: i64 = 15_000;
/// How long after a PermissionRequest its dialog may not be drawn yet: Claude Code sends the hook as it opens it.
pub const DIALOG_DRAWN_MS: i64 = 2000;

/// A tool call waiting for a hold to end: its id (null without one), and the answer to its PreToolUse.
const Waiting = struct { call: ?[]u8, reply: *hooks.Reply };

const Hold = struct {
    /// Tells this hold from a later one of the same session (see release).
    nth: u64,
    waiting: std.ArrayList(Waiting) = .empty,
};

/// A hold of a session's tool calls (see ToolHold.hold).
pub const HeldTools = struct {
    nth: u64,
    /// When the hold ends by itself, still under the 5 s Claude Code waits for a hook.
    until: i64,
};

/// Keys (owned) to when each may open a dialog.
const Calls = std.array_hash_map.String(i64);

pub const ToolHold = struct {
    gpa: Allocator,
    /// Sessions whose hooks reach gasho-daemon, every one since a turn of theirs began: a UserPromptSubmit came.
    seen: std.array_hash_map.String(void) = .empty,
    /// By session: the tool calls answered (by their tool_use_id), and until when each may open a dialog.
    calls: std.array_hash_map.String(Calls) = .empty,
    /// By session: until when a dialog that has just opened may not be drawn yet.
    drawing: std.array_hash_map.String(i64) = .empty,
    holds: std.array_hash_map.String(Hold) = .empty,
    unnamed: u64 = 0,
    holds_made: u64 = 0,

    pub fn init(gpa: Allocator) ToolHold {
        return .{ .gpa = gpa };
    }

    /// Answers whoever still waits, and frees.
    pub fn deinit(t: *ToolHold, io: Io) void {
        for (t.holds.keys(), t.holds.values()) |k, *h| {
            for (h.waiting.items) |w| {
                _ = w.reply.send(io, null);
                if (w.call) |c| t.gpa.free(c);
            }
            h.waiting.deinit(t.gpa);
            t.gpa.free(k);
        }
        t.holds.deinit(t.gpa);
        for (t.seen.keys()) |k| t.gpa.free(k);
        t.seen.deinit(t.gpa);
        for (t.calls.keys(), t.calls.values()) |k, *calls| {
            t.freeCalls(calls);
            t.gpa.free(k);
        }
        t.calls.deinit(t.gpa);
        for (t.drawing.keys()) |k| t.gpa.free(k);
        t.drawing.deinit(t.gpa);
    }

    fn freeCalls(t: *ToolHold, calls: *Calls) void {
        for (calls.keys()) |k| t.gpa.free(k);
        calls.deinit(t.gpa);
    }

    /// The entry of `key` in `map`, made (with `value`) when it is not there.
    fn entry(t: *ToolHold, map: anytype, key: []const u8, value: anytype) Allocator.Error!void {
        const g = try map.getOrPut(t.gpa, key);
        if (!g.found_existing) {
            g.key_ptr.* = t.gpa.dupe(u8, key) catch |e| {
                _ = map.orderedRemove(key);
                return e;
            };
            g.value_ptr.* = value;
        }
    }

    /// A hook other than PreToolUse.
    pub fn observe(t: *ToolHold, payload: Value, now: i64) Allocator.Error!void {
        const id = nonEmpty(payload, "session_id") orelse return;
        const event = Value.asString(payload.get("hook_event_name")) orelse return;
        if (std.mem.eql(u8, event, "UserPromptSubmit")) {
            try t.entry(&t.seen, id, {});
        } else if (std.mem.eql(u8, event, "PostToolUse") or std.mem.eql(u8, event, "PostToolUseFailure")) {
            const call = Value.asString(payload.get("tool_use_id")) orelse return;
            const calls = t.calls.getPtr(id) orelse return;
            if (calls.fetchOrderedRemove(call)) |kv| t.gpa.free(kv.key);
        } else if (std.mem.eql(u8, event, "PermissionRequest")) {
            try t.entry(&t.drawing, id, now);
            t.drawing.getPtr(id).?.* = now + DIALOG_DRAWN_MS;
        } else if (std.mem.eql(u8, event, "SessionEnd")) {
            if (t.seen.fetchOrderedRemove(id)) |kv| t.gpa.free(kv.key);
            if (t.calls.fetchOrderedRemove(id)) |kv| {
                var calls = kv.value;
                t.freeCalls(&calls);
                t.gpa.free(kv.key);
            }
            if (t.drawing.fetchOrderedRemove(id)) |kv| t.gpa.free(kv.key);
        }
    }

    /// A PreToolUse: `reply` is answered (with no decision) at once, or when the hold on its session ends.
    pub fn preToolUse(t: *ToolHold, io: Io, payload: Value, reply: *hooks.Reply, now: i64) void {
        const id = nonEmpty(payload, "session_id");
        const call = Value.asString(payload.get("tool_use_id"));
        if (id) |session| {
            if (t.holds.getPtr(session)) |h| {
                const owned: ?[]u8 = if (call) |c| t.gpa.dupe(u8, c) catch null else null;
                h.waiting.append(t.gpa, .{ .call = owned, .reply = reply }) catch {
                    // Out of memory: the call goes on.
                    if (owned) |c| t.gpa.free(c);
                    _ = reply.send(io, null);
                };
                return;
            }
        }
        _ = reply.send(io, null);
        if (id) |session| t.answered(session, call, now);
    }

    /// A tool call of the session has been answered: it may open a dialog for a while. Without an id, its end cannot
    /// be told: it is taken as able to open a dialog for as long as any call.
    fn answered(t: *ToolHold, session_id: []const u8, call: ?[]const u8, now: i64) void {
        var buf: [32]u8 = undefined;
        const key = call orelse key: {
            t.unnamed += 1;
            break :key std.fmt.bufPrint(&buf, "unnamed-{d}", .{t.unnamed}) catch unreachable;
        };
        t.entry(&t.calls, session_id, Calls.empty) catch return;
        const calls = t.calls.getPtr(session_id).?;
        t.entry(calls, key, now) catch return;
        calls.getPtr(key).?.* = now + DIALOG_MAY_OPEN_MS;
    }

    /// Holds the session's next tool calls for `ms` at most, if no dialog can open meanwhile: its hooks reach
    /// gasho-daemon, and none of its tool calls may still open one. Null when it cannot hold. The caller ends the hold
    /// (release) once `until` has come, if not before.
    pub fn hold(t: *ToolHold, session_id: []const u8, ms: i64, now: i64) Allocator.Error!?HeldTools {
        if (t.holds.contains(session_id) or !t.quiet(session_id, now)) return null;
        t.holds_made += 1;
        const nth = t.holds_made;
        try t.entry(&t.holds, session_id, Hold{ .nth = nth });
        return .{ .nth = nth, .until = now + ms };
    }

    /// Ends a hold: the tool calls that waited go on. Returns how many waited (0 when the hold had ended already).
    pub fn release(t: *ToolHold, io: Io, session_id: []const u8, held: HeldTools, now: i64) usize {
        const h = t.holds.getPtr(session_id) orelse return 0;
        if (h.nth != held.nth) return 0;
        const kv = t.holds.fetchOrderedRemove(session_id).?;
        var ended = kv.value;
        defer t.gpa.free(kv.key);
        defer ended.waiting.deinit(t.gpa);
        const n = ended.waiting.items.len;
        for (ended.waiting.items) |w| {
            _ = w.reply.send(io, null);
            t.answered(session_id, w.call, now);
            if (w.call) |c| t.gpa.free(c);
        }
        return n;
    }

    fn quiet(t: *ToolHold, session_id: []const u8, now: i64) bool {
        if (!t.seen.contains(session_id)) return false;
        if (t.drawing.get(session_id)) |d| {
            if (d > now) return false;
        }
        const calls = t.calls.getPtr(session_id) orelse return true;
        for (calls.values()) |until| {
            if (until > now) return false;
        }
        for (calls.keys()) |k| t.gpa.free(k);
        calls.clearRetainingCapacity();
        return true;
    }
};

fn nonEmpty(p: Value, key: []const u8) ?[]const u8 {
    const s = Value.asString(p.get(key)) orelse return null;
    return if (s.len == 0) null else s;
}

const testing = std.testing;
const SID = "s1";

fn hook(a: Allocator, name: []const u8, call: ?[]const u8) !Value {
    var v = try json.from(a, .{ .hook_event_name = name, .session_id = SID });
    if (call) |c| try json.put(a, &v, "tool_use_id", .{ .string = c });
    return v;
}

/// The test's side of a Reply: whether it was answered; `deinit` gives up the connection's hold on it.
const Waiter = struct {
    reply: *hooks.Reply,

    fn init() !Waiter {
        return .{ .reply = try hooks.Reply.create(testing.allocator) };
    }
    fn answered(w: Waiter) bool {
        return w.reply.event.isSet();
    }
    fn deinit(w: Waiter) void {
        if (w.reply.refs.fetchSub(1, .acq_rel) != 1) return;
        if (w.reply.body) |b| testing.allocator.free(b);
        testing.allocator.destroy(w.reply);
    }
};

test "a hold needs the hooks seen and no tool call or dialog that may still open one" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t: ToolHold = .init(testing.allocator);
    defer t.deinit(io);
    var now: i64 = 1_000_000;
    const ms = 3000;
    // No hook seen since a turn began: they may not reach gasho-daemon.
    try testing.expectEqual(null, try t.hold(SID, ms, now));
    try t.observe(try hook(a, "UserPromptSubmit", null), now);
    // A tool call has gone on to its permission check.
    const rx: Waiter = try .init();
    defer rx.deinit();
    t.preToolUse(io, try hook(a, "PreToolUse", "t1"), rx.reply, now);
    try testing.expect(rx.answered());
    try testing.expectEqual(null, try t.hold(SID, ms, now));
    try t.observe(try hook(a, "PostToolUse", "t1"), now);
    var held = (try t.hold(SID, ms, now)).?;
    try testing.expectEqual(now + ms, held.until);
    // One hold at a time; a tool call waits for it to end.
    try testing.expectEqual(null, try t.hold(SID, ms, now));
    const waiting: Waiter = try .init();
    defer waiting.deinit();
    t.preToolUse(io, try hook(a, "PreToolUse", "t2"), waiting.reply, now);
    try testing.expect(!waiting.answered());
    try testing.expectEqual(1, t.release(io, SID, held, now));
    try testing.expect(waiting.answered());
    try testing.expectEqual(0, t.release(io, SID, held, now));
    // That call can open a dialog for a while, even without its end.
    now += DIALOG_MAY_OPEN_MS - 1;
    try testing.expectEqual(null, try t.hold(SID, ms, now));
    now += 1;
    held = (try t.hold(SID, ms, now)).?;
    _ = t.release(io, SID, held, now);
    // A dialog that has just opened may not be drawn yet.
    try t.observe(try hook(a, "PermissionRequest", null), now);
    try testing.expectEqual(null, try t.hold(SID, ms, now));
    now += DIALOG_DRAWN_MS;
    try testing.expect(try t.hold(SID, ms, now) != null);
    // Another session's tool calls never wait.
    const other: Waiter = try .init();
    defer other.deinit();
    t.preToolUse(io, try json.from(a, .{ .hook_event_name = "PreToolUse", .session_id = "s2" }), other.reply, now);
    try testing.expect(other.answered());
}
