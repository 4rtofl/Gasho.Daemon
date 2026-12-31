// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The messages sent to a session at a time (daemon/scheduled.rs: schedule.create, schedule.edit, schedule.cancel,
//! `gasho-daemon session send --at`). They are kept in scheduled-messages.json beside managed.json, so that they are sent
//! with no screen open and are still there after a restart. At its time, a message is typed into its session as
//! `gasho-daemon session send` types one.
//!
//! One whose time passed while gasho-daemon was stopped is not sent: it is "failed" when gasho-daemon starts. One whose
//! session is not there at its time, or that cannot be typed, is "failed" too. Those failed stay until cancelled, at most
//! MAX_FAILED of them.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const log = @import("../base/log.zig").log;
const fs = @import("../base/fs.zig");
const why_mod = @import("../base/why.zig");
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");

/// At most this many failed messages are kept: past it, the one due earliest is let go.
pub const MAX_FAILED: usize = 50;
/// The longest the loop that sends them sleeps before it reads the clock again.
pub const LOOK_AGAIN_MS: i64 = 30_000;

pub const STOPPED = "gasho-daemon が止まっていたあいだに送る時刻を過ぎたので、送りませんでした";
pub const NO_SESSION = "送る時刻に、送り先のセッションがありませんでした";
pub const PAST = "送る時刻が過ぎています。これから先の日時を選んでください。";
pub const UNKNOWN = "この予約はありません。送ったか、取り消されています。";

/// A message and what it owns.
pub const Message = struct {
    arena: std.heap.ArenaAllocator,
    m: protocol.ScheduledMessage,

    fn create(gpa: Allocator, m: protocol.ScheduledMessage) Allocator.Error!*Message {
        const self = try gpa.create(Message);
        errdefer gpa.destroy(self);
        self.* = .{ .arena = .init(gpa), .m = undefined };
        errdefer self.arena.deinit();
        self.m = try clone(self.arena.allocator(), m);
        return self;
    }

    pub fn destroy(self: *Message) void {
        const gpa = self.arena.child_allocator;
        self.arena.deinit();
        gpa.destroy(self);
    }
};

/// The messages kept, the earliest made first.
pub const Scheduled = struct {
    gpa: Allocator,
    io: Io,
    file: []const u8,
    messages: std.ArrayList(*Message) = .empty,
    mutex: Io.Mutex = .init,
    /// Held from a change of the list until the file has it, so that the file ends with the last list. Taken before
    /// `mutex`, which is free meanwhile: reading the list does not wait for the file.
    saving: Io.Mutex = .init,
    /// Told when the times may have changed: the loop that sends them reads them again.
    changed: Io.Event = .unset,
    /// The list as last told the Gasho server on this connection (JSON).
    sent: ?[]u8 = null,
    sent_mutex: Io.Mutex = .init,

    /// Reads `file` (none when there is none, or when it cannot be read: logged). Those whose time is before `now`
    /// were due while gasho-daemon was stopped: they fail (STOPPED).
    pub fn load(gpa: Allocator, io: Io, file: []const u8, now: i64) Allocator.Error!Scheduled {
        var s: Scheduled = .{ .gpa = gpa, .io = io, .file = try gpa.dupe(u8, file) };
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        if (fs.readFileIfExists(a, io, file)) |maybe| {
            if (maybe) |text| {
                if (protocol.parse([]const protocol.ScheduledMessage, a, text)) |loaded| {
                    for (loaded) |m| try s.messages.append(gpa, try Message.create(gpa, m));
                } else |e| {
                    log("cannot read {s}; starting without the scheduled messages {t}", .{ file, e });
                }
            }
        } else |e| {
            log("cannot read {s}; starting without the scheduled messages {s}", .{ file, try why_mod.osError(a, e) });
        }
        var missed = false;
        s.mutex.lockUncancelable(io);
        for (s.messages.items) |m| {
            if (m.m.state == .waiting and m.m.send_at <= now) {
                fail(m, STOPPED);
                missed = true;
            }
        }
        if (missed) {
            log("scheduled messages due while gasho-daemon was stopped were not sent", .{});
            s.letGoOfFailed();
        }
        s.mutex.unlock(io);
        if (missed) s.save();
        return s;
    }

    pub fn deinit(s: *Scheduled) void {
        for (s.messages.items) |m| m.destroy();
        s.messages.deinit(s.gpa);
        if (s.sent) |x| s.gpa.free(x);
        s.gpa.free(s.file);
    }

    /// The list, in `a`.
    pub fn list(s: *Scheduled, a: Allocator) Allocator.Error![]const protocol.ScheduledMessage {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        const out = try a.alloc(protocol.ScheduledMessage, s.messages.items.len);
        for (s.messages.items, out) |m, *o| o.* = try clone(a, m.m);
        return out;
    }

    pub fn add(s: *Scheduled, m: protocol.ScheduledMessage) Allocator.Error!void {
        const own = try Message.create(s.gpa, m);
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            s.messages.append(s.gpa, own) catch |e| {
                own.destroy();
                return e;
            };
        }
        s.saveHeld();
    }

    /// Sends the message `id` at `send_at`; one that failed waits again. Whether it is kept.
    pub fn edit(s: *Scheduled, id: []const u8, send_at: i64) bool {
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            const m = s.find(id) orelse return false;
            m.m.send_at = send_at;
            m.m.state = .waiting;
            m.m.@"error" = null;
        }
        s.saveHeld();
        return true;
    }

    /// Takes the message `id` away. Whether it was kept.
    pub fn cancel(s: *Scheduled, id: []const u8) bool {
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        var found = false;
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            var i: usize = 0;
            while (i < s.messages.items.len) {
                if (std.mem.eql(u8, s.messages.items[i].m.id, id)) {
                    s.messages.orderedRemove(i).destroy();
                    found = true;
                } else i += 1;
            }
        }
        if (found) s.saveHeld();
        return found;
    }

    /// The session goes on under another id (/clear): its messages go to it there.
    pub fn rekey(s: *Scheduled, from: []const u8, to: []const u8) void {
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        var moved = false;
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            for (s.messages.items) |m| {
                if (!std.mem.eql(u8, m.m.session_id, from)) continue;
                m.m.session_id = m.arena.allocator().dupe(u8, to) catch continue;
                moved = true;
            }
        }
        if (moved) s.saveHeld();
    }

    /// Takes away the messages waiting whose time is not after `now`, to be sent. The caller destroys each.
    pub fn takeDue(s: *Scheduled, a: Allocator, now: i64) Allocator.Error![]const *Message {
        var due: std.ArrayList(*Message) = .empty;
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            var i: usize = 0;
            while (i < s.messages.items.len) {
                const m = s.messages.items[i];
                if (m.m.state == .waiting and m.m.send_at <= now) {
                    try due.append(a, m);
                    _ = s.messages.orderedRemove(i);
                } else i += 1;
            }
        }
        if (due.items.len > 0) s.saveHeld();
        return due.items;
    }

    /// Keeps `m`, taken to be sent, as failed: `why`. Takes `m`.
    pub fn failed(s: *Scheduled, m: *Message, why: []const u8) void {
        fail(m, why);
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            var i: usize = 0;
            while (i < s.messages.items.len and s.messages.items[i].m.created_at <= m.m.created_at) i += 1;
            s.messages.insert(s.gpa, i, m) catch {
                m.destroy();
                return;
            };
            s.letGoOfFailed();
        }
        s.saveHeld();
    }

    /// When the next message waiting is due.
    pub fn nextAt(s: *Scheduled) ?i64 {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        var best: ?i64 = null;
        for (s.messages.items) |m| {
            if (m.m.state != .waiting) continue;
            const at = m.m.send_at;
            if (best == null or at < best.?) best = at;
        }
        return best;
    }

    fn find(s: *Scheduled, id: []const u8) ?*Message {
        for (s.messages.items) |m| if (std.mem.eql(u8, m.m.id, id)) return m;
        return null;
    }

    /// Past MAX_FAILED failed messages, lets go of those due earliest. `mutex` is held.
    fn letGoOfFailed(s: *Scheduled) void {
        var over: usize = 0;
        for (s.messages.items) |m| over += @intFromBool(m.m.state == .failed);
        over -|= MAX_FAILED;
        while (over > 0) : (over -= 1) {
            var earliest: ?usize = null;
            for (s.messages.items, 0..) |m, i| {
                if (m.m.state != .failed) continue;
                if (earliest == null or m.m.send_at < s.messages.items[earliest.?].m.send_at) earliest = i;
            }
            const i = earliest orelse return;
            s.messages.orderedRemove(i).destroy();
        }
    }

    fn save(s: *Scheduled) void {
        s.saving.lockUncancelable(s.io);
        defer s.saving.unlock(s.io);
        s.saveHeld();
    }

    /// Saves the list and wakes the loop that sends them. `saving` is held.
    fn saveHeld(s: *Scheduled) void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = text: {
            const l = s.list(a) catch return;
            break :text protocol.stringify(a, l) catch return;
        };
        const whole = std.fmt.allocPrint(a, "{s}\n", .{text}) catch return;
        fs.replacePrivate(s.io, a, s.file, whole) catch |e| {
            log("could not save {s} {s}", .{ s.file, why_mod.osError(a, e) catch "" });
        };
        s.changed.set(s.io);
    }

    /// The list as JSON, in `a`, when it changed since it was last told (and remembers it).
    pub fn changedList(s: *Scheduled, a: Allocator) Allocator.Error!?[]const protocol.ScheduledMessage {
        const l = try s.list(a);
        const json = protocol.stringify(a, l) catch return null;
        s.sent_mutex.lockUncancelable(s.io);
        defer s.sent_mutex.unlock(s.io);
        if (s.sent) |old| {
            if (std.mem.eql(u8, old, json)) return null;
            s.gpa.free(old);
        }
        s.sent = try s.gpa.dupe(u8, json);
        return l;
    }

    /// Connected again: the Gasho server is told the list again.
    pub fn forgetSent(s: *Scheduled) void {
        s.sent_mutex.lockUncancelable(s.io);
        defer s.sent_mutex.unlock(s.io);
        if (s.sent) |x| s.gpa.free(x);
        s.sent = null;
    }
};

fn fail(m: *Message, why: []const u8) void {
    m.m.state = .failed;
    m.m.@"error" = m.arena.allocator().dupe(u8, why) catch why;
}

// ---- tests -----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn message(id: []const u8, send_at: i64) protocol.ScheduledMessage {
    return .{
        .id = id,
        .session_id = "s1",
        .text = "続けて",
        .send_at = send_at,
        .created_at = 0,
        .state = .waiting,
    };
}

const Fixture = struct {
    tmp: fs.TempDir,
    arena: std.heap.ArenaAllocator,

    fn init() !Fixture {
        return .{ .tmp = try fs.TempDir.init(testing.io, testing.allocator, "gasho-sched-"), .arena = .init(testing.allocator) };
    }
    fn deinit(f: *Fixture) void {
        f.arena.deinit();
        f.tmp.deinit();
    }
    fn file(f: *Fixture) ![]const u8 {
        return f.tmp.join(f.arena.allocator(), "scheduled-messages.json");
    }
    fn load(f: *Fixture, now: i64) !Scheduled {
        return Scheduled.load(testing.allocator, testing.io, try f.file(), now);
    }
};

// 4rtofl/Gasho.Epic#849: kept across a restart; one due while gasho-daemon was stopped fails, and is not sent.
test "messages are kept across a restart and one due while stopped fails with why" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    {
        var s = try f.load(0);
        defer s.deinit();
        try s.add(message("early", 1_000));
        try s.add(message("late", 5_000));
        s.rekey("s1", "s2");
    }
    var again = try f.load(2_000);
    defer again.deinit();
    const l = try again.list(a);
    try testing.expectEqual(2, l.len);
    try testing.expectEqual(protocol.ScheduledMessageState.failed, l[0].state);
    try testing.expectEqualStrings(STOPPED, l[0].@"error".?);
    try testing.expectEqual(protocol.ScheduledMessageState.waiting, l[1].state);
    for (l) |m| try testing.expectEqualStrings("s2", m.session_id);
    try testing.expectEqual(0, (try again.takeDue(a, 2_000)).len);
    try testing.expectEqual(@as(?i64, 5_000), again.nextAt());
    // Saved as failed: started again, it says so still.
    var third = try f.load(2_000);
    defer third.deinit();
    try testing.expectEqualStrings(try protocol.stringify(a, try again.list(a)), try protocol.stringify(a, try third.list(a)));
}

fn takenIds(s: *Scheduled, a: Allocator, now: i64) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (try s.takeDue(a, now)) |m| {
        try out.appendSlice(a, m.m.id);
        m.destroy();
    }
    return out.items;
}

test "a message due is taken once, a changed time holds and a cancelled one is never due" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var s = try f.load(0);
    defer s.deinit();
    for ([_][]const u8{ "a", "b", "c" }) |id| try s.add(message(id, 1_000));
    try testing.expect(s.edit("b", 3_000));
    try testing.expect(s.cancel("c"));
    try testing.expect(!s.cancel("c"));
    try testing.expect(!s.edit("c", 3_000));
    try testing.expectEqualStrings("a", try takenIds(&s, a, 1_000));
    try testing.expectEqualStrings("", try takenIds(&s, a, 2_000));
    try testing.expectEqualStrings("b", try takenIds(&s, a, 3_000));
    try testing.expectEqual(0, (try s.list(a)).len);
}

test "a failed message goes back in its place and waits again once its time is changed" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var s = try f.load(0);
    defer s.deinit();
    var first = message("first", 1_000);
    first.created_at = 1;
    var second = message("second", 9_000);
    second.created_at = 2;
    try s.add(first);
    try s.add(second);
    const due = try s.takeDue(a, 1_000);
    try testing.expectEqual(1, due.len);
    s.failed(due[0], NO_SESSION);
    var l = try s.list(a);
    try testing.expectEqualStrings("first", l[0].id);
    try testing.expectEqual(protocol.ScheduledMessageState.failed, l[0].state);
    try testing.expectEqualStrings(NO_SESSION, l[0].@"error".?);
    try testing.expect(s.edit("first", 5_000));
    l = try s.list(a);
    try testing.expectEqual(protocol.ScheduledMessageState.waiting, l[0].state);
    try testing.expect(l[0].@"error" == null);
}

test "past the most failed kept, those due earliest are let go" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var s = try f.load(0);
    defer s.deinit();
    for (0..MAX_FAILED + 1) |n| {
        try s.add(message(try std.fmt.allocPrint(a, "{d}", .{n}), 100 + @as(i64, @intCast(n))));
    }
    try s.add(message("waiting", 10_000));
    for (try s.takeDue(a, 1_000)) |m| s.failed(m, NO_SESSION);
    const l = try s.list(a);
    try testing.expectEqual(MAX_FAILED + 1, l.len);
    var has_waiting = false;
    for (l) |m| {
        try testing.expect(!std.mem.eql(u8, m.id, "0"));
        has_waiting = has_waiting or std.mem.eql(u8, m.id, "waiting");
    }
    try testing.expect(has_waiting);
}

// 4rtofl/Gasho.Epic#1516: two messages due at once that both fail, while another is cancelled and one is added.
test "messages changed at once are saved as they are kept" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var s = try f.load(0);
    defer s.deinit();
    const W = struct {
        fn fail_(sch: *Scheduled, m: *Message) void {
            sch.failed(m, NO_SESSION);
        }
        fn cancel_(sch: *Scheduled, id: []const u8) void {
            _ = sch.cancel(id);
        }
        fn add_(sch: *Scheduled, id: []const u8) void {
            sch.add(message(id, 9_000)) catch {};
        }
    };
    var previous: []const u8 = "added-0";
    for (1..51) |round| {
        try s.add(message("due-1", 1_000));
        try s.add(message("due-2", 1_000));
        const due = try s.takeDue(a, 1_000);
        try testing.expectEqual(2, due.len);
        const next = try std.fmt.allocPrint(a, "added-{d}", .{round});
        var threads: [4]std.Thread = undefined;
        threads[0] = try std.Thread.spawn(.{}, W.fail_, .{ &s, due[0] });
        threads[1] = try std.Thread.spawn(.{}, W.fail_, .{ &s, due[1] });
        threads[2] = try std.Thread.spawn(.{}, W.cancel_, .{ &s, previous });
        threads[3] = try std.Thread.spawn(.{}, W.add_, .{ &s, next });
        for (threads) |t| t.join();
        previous = next;
        var again = try f.load(0);
        defer again.deinit();
        try testing.expectEqualStrings(try protocol.stringify(a, try s.list(a)), try protocol.stringify(a, try again.list(a)));
    }
}

test "a list that cannot be saved is logged and kept, and is saved whole at the next change" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const missing = try f.tmp.join(a, "missing");
    const file = try std.fs.path.join(a, &.{ missing, "scheduled-messages.json" });
    var s = try Scheduled.load(testing.allocator, testing.io, file, 0);
    defer s.deinit();
    const logged = @import("../base/log.zig");
    const before = logged.captured.items.len;
    try s.add(message("a", 5_000));
    const why = try std.fmt.allocPrint(a, "could not save {s} ", .{file});
    var seen = false;
    for (logged.captured.items[before..]) |l| seen = seen or std.mem.startsWith(u8, l, why);
    try testing.expect(seen);
    try testing.expectEqual(1, (try s.list(a)).len);
    try Io.Dir.cwd().createDir(testing.io, missing, .default_dir);
    try s.add(message("b", 5_000));
    try testing.expectEqual(2, (try s.list(a)).len);
    var again = try Scheduled.load(testing.allocator, testing.io, file, 0);
    defer again.deinit();
    try testing.expectEqualStrings(try protocol.stringify(a, try s.list(a)), try protocol.stringify(a, try again.list(a)));
}

test "what changes nothing is not saved" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var s = try f.load(0);
    defer s.deinit();
    try s.add(message("a", 5_000));
    try Io.Dir.cwd().deleteFile(testing.io, try f.file());
    try testing.expect(!s.edit("none", 6_000));
    try testing.expect(!s.cancel("none"));
    s.rekey("none", "s2");
    try testing.expectEqual(0, (try s.takeDue(a, 1_000)).len);
    try testing.expect(!fs.exists(testing.io, try f.file()));
}
