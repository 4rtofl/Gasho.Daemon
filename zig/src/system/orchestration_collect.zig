// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! orchestration_collect (daemon/orchestration/collect.rs): how the subtasks a session gave go, and what they answered.
//! They are found by the sessions' own records (who launched each, and what it is kept to as a subtask), so a call after
//! gasho-daemon started again goes on where the one before it ended.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const Why = @import("../base/why.zig").Why;
const Daemon = @import("../core/daemon.zig").Daemon;
const agents_daemon = @import("../agents/daemon.zig");
const p = @import("../proto/protocol.zig");
const said = @import("../session/said.zig");
const launch = @import("../session/launch.zig");
const messages = @import("../plugins/messages.zig");
const worktrees = @import("../repo/worktrees.zig");
const own = @import("orchestration.zig");
const tools = @import("orchestration_tools.zig");
const limits = @import("orchestration_limits.zig");
const state = @import("orchestration_state.zig");
const reroute = @import("orchestration_reroute.zig");
const delegate = @import("orchestration_delegate.zig");

const Message = messages.Message;
const Subtask = own.Subtask;

/// How often the sessions are looked at while a call waits.
pub const LOOK_EVERY_MS: i64 = 1000;
/// How much of the replies one answer has, in characters: an agent cuts a tool's answer that is longer than what it takes
/// (Codex at some 10,000 tokens). They share it, but each has at least the second.
const REPLIES: usize = 12_000;
const REPLY_AT_LEAST: usize = 1_500;
/// One that has not answered is taken to have stopped once nothing has happened in it for this long: its turn may be
/// about to start.
pub const SILENT_MS: i64 = 30_000;
/// Whether the person stopped it is not told: Codex marks a turn that stopped with its app-server alike.
const CUT = "ターンが途中で中断され、作業は終わっていません。利用者が止めた場合もあるので、やり直す前に、利用者に確かめてください。reply があれば、中断するまでの途中の返答です。";
const REFUSED = "利用者が許可（または質問への答え）を断り、そのあとの返答がないまま止まりました。作業は終わっていません。やり直す前に、利用者に確かめてください。reply があれば、断られるまでの途中の返答です。";
/// How much of the error that a turn ended with is told: it may be a whole page that a server answered with.
pub const MAX_ERROR: usize = 500;

/// How a subtask goes.
pub const State = union(enum) {
    working,
    /// It goes on once the person has answered this.
    waiting: []const u8,
    /// Its turn ended, with this reply.
    done: []const u8,
    /// Its turn was cut before its end, for this reason, with this reply until then.
    cut: struct { why: []const u8, until_then: ?[]const u8 },
    failed: []const u8,

    fn dupe(s: State, a: Allocator) Allocator.Error!State {
        return switch (s) {
            .working => .working,
            .waiting => |x| .{ .waiting = try a.dupe(u8, x) },
            .done => |x| .{ .done = try a.dupe(u8, x) },
            .cut => |x| .{ .cut = .{
                .why = try a.dupe(u8, x.why),
                .until_then = if (x.until_then) |t| try a.dupe(u8, t) else null,
            } },
            .failed => |x| .{ .failed = try a.dupe(u8, x) },
        };
    }
};

/// What the person is asked, in short.
fn asked(a: Allocator, r: p.PermissionRequestInfo) Allocator.Error![]const u8 {
    const summary = r.summary orelse "";
    if (r.questions) |q| {
        const all = try a.alloc([]const u8, q.len);
        for (q, all) |x, *to| to.* = x.question;
        return std.fmt.allocPrint(a, "質問：{s}", .{try std.mem.join(a, " / ", all)});
    }
    if (r.plan != null) return "計画の承認を求めています";
    if (summary.len == 0) return std.fmt.allocPrint(a, "{s} を使う許可を求めています", .{r.tool_name});
    return std.fmt.allocPrint(a, "{s} を使う許可を求めています：{s}", .{ r.tool_name, summary });
}

/// How the session goes, as far as its status says; none when its turn ended, or has not begun. In `a`.
pub fn stateOfInfo(a: Allocator, info: p.SessionInfo) Allocator.Error!?State {
    if (info.permission_requests) |r| if (r.len > 0) return .{ .waiting = try asked(a, r[0]) };
    switch (info.status) {
        .waiting => return .{ .waiting = info.waiting_for orelse "利用者の答えを待っています" },
        // `gasho-daemon session wait`: it goes on by itself.
        .idle => if (info.awaiting == null and (info.pending_inputs orelse 0) == 0) return null else return .working,
        else => return .working,
    }
}

/// How a session whose status says nothing goes, by what was said in it, each message as it was said: its reply is the
/// last one, without what the agent said on the way to it.
pub fn stateBy(messages_said: []const Message, last_activity_at: i64, now: i64) State {
    var i = messages_said.len;
    while (i > 0) {
        i -= 1;
        const text = js.trim(messages_said[i].text);
        if (text.len == 0) continue;
        if (std.mem.eql(u8, messages_said[i].role, "assistant")) return .{ .done = text };
        break;
    }
    if (now -% last_activity_at < SILENT_MS) return .working;
    return .{ .failed = "返答がないまま止まっています。Gasho の画面で、このセッションの様子を確かめてください。" };
}

/// Whether the agent said nothing from `at` (ms) on. What it said before it asked for what was refused is no answer.
fn isSilentSince(messages_said: []const Message, at: i64) bool {
    for (messages_said) |m| {
        if (!std.mem.eql(u8, m.role, "assistant")) continue;
        const t = m.at orelse continue;
        if (@as(i64, @intCast(t)) >= at) return false;
    }
    return true;
}

/// The bytes of the first `n` characters of `text`.
fn chars(text: []const u8, n: usize) usize {
    var i: usize = 0;
    var left = n;
    while (i < text.len and left > 0) : (left -= 1) {
        i += 1;
        while (i < text.len and text[i] & 0xc0 == 0x80) i += 1;
    }
    return i;
}

fn count(text: []const u8) usize {
    var n: usize = 0;
    for (text) |c| {
        if (c & 0xc0 != 0x80) n += 1;
    }
    return n;
}

pub const Part = struct { told: []const u8, cut: ?[]const u8 };

/// What is told at once of a reply of the session `id`, `max` characters of it, and how the rest of it is read, if it is
/// longer: its beginning and its end, or what comes after its first `from` characters.
pub fn partOf(a: Allocator, reply: []const u8, from: ?usize, max: usize, id: []const u8) Allocator.Error!Part {
    const all = count(reply);
    const f = from orelse {
        if (all <= max) return .{ .told = reply, .cut = null };
        const begins = max / 2;
        const ends = max - max / 2;
        const left = all - max;
        return .{
            .told = try std.fmt.allocPrint(a, "{s}\n\n（…ここで {d} 文字を省いています…）\n\n{s}", .{
                reply[0..chars(reply, begins)],
                left,
                reply[chars(reply, all - ends)..],
            }),
            .cut = try std.fmt.allocPrint(a, "長いので、全 {d} 文字のうち、途中の {d} 文字を省いています。{s}", .{ all, left, try readOn(a, id, begins) }),
        };
    };
    const to = f +| max;
    const rest = reply[chars(reply, f)..];
    return .{
        .told = rest[0..chars(rest, max)],
        .cut = if (to < all) try std.fmt.allocPrint(a, "全 {d} 文字のうち、{d} 文字目までです。{s}", .{ all, to, try readOn(a, id, to) }) else null,
    };
}

fn readOn(a: Allocator, id: []const u8, from: usize) Allocator.Error![]const u8 {
    var args: json.Value = json.empty_object;
    var ids: json.Array = .empty;
    try ids.append(a, .{ .string = id });
    try json.put(a, &args, "sessions", .{ .array = ids });
    try json.put(a, &args, "replyFrom", .{ .int = @intCast(from) });
    return std.fmt.allocPrint(a, "続きは、{s} に {s} を渡すと読めます。", .{ tools.COLLECT, try json.stringifyAlloc(a, args) });
}

/// What the session `id` is kept to, as a subtask that another session gave or as one that went on with another's work.
pub fn keptTo(d: *Daemon, a: Allocator, id: []const u8) Allocator.Error!?Subtask {
    if (d.session.launched) |l| if (try l.record(a, id)) |m| if (m.subtask) |s| return s;
    if (d.codex.sessions) |s| if (s.subtask(a, id)) |t| return t;
    if (agents_daemon.of(d, id)) |x| return x.subtask(a, id);
    return null;
}

/// What the session `id` is kept to, as a subtask that another session gave.
pub fn subtaskOf(d: *Daemon, a: Allocator, id: []const u8) Allocator.Error!?Subtask {
    const kept = try keptTo(d, a, id) orelse return null;
    return if (kept.commander) null else kept;
}

pub const Found = struct { info: p.SessionInfo, kept: Subtask };

/// Whether `by` names the session `me`, by an id it had before /clear.
fn hadId(d: *Daemon, by: []const u8, me: []const u8) bool {
    const l = d.session.launched orelse return false;
    l.lock();
    defer l.unlock();
    const m = l.managed.find(by) orelse return false;
    return std.mem.eql(u8, m.session_id, me);
}

/// The sessions of all the subtasks that the session `me` gave, or the one whose work it is being sent, with what each is
/// kept to. In `a`.
pub fn givenBy(d: *Daemon, a: Allocator, me: []const u8) ![]Found {
    const o = state.of(d).?;
    const before = try o.handoffs.sendingOf(a, me);
    var out: std.ArrayList(Found) = .empty;
    for (try state.sessionsNow(d, a)) |i| {
        const by = if (i.launched_by) |x| x.session_id else continue;
        const gave = std.mem.eql(u8, by, me) or (before != null and std.mem.eql(u8, before.?, by)) or hadId(d, by, me);
        if (!gave) continue;
        const kept = try subtaskOf(d, a, i.session_id) orelse continue;
        try out.append(a, .{ .info = i, .kept = kept });
    }
    return out.items;
}

/// The subtasks that the session `me` gave, oldest first, with what each is kept to. Of one that went on in another
/// session after a usage limit, that one. In `a`.
pub fn subtasksOf(d: *Daemon, a: Allocator, me: []const u8) ![]Found {
    const o = state.of(d).?;
    const all = try givenBy(d, a, me);
    var out: std.ArrayList(Found) = .empty;
    for (all) |f| {
        if (std.mem.eql(u8, try o.reroutes.now(a, f.info.session_id), f.info.session_id)) try out.append(a, f);
    }
    std.sort.block(Found, out.items, {}, older);
    return out.items;
}

fn older(_: void, x: Found, y: Found) bool {
    return (x.info.started_at orelse 0) < (y.info.started_at orelse 0);
}

/// What was said in `id`, each message as it was said. In `a`.
fn eachSaid(d: *Daemon, a: Allocator, id: []const u8, why: *Why) ![]const Message {
    return said.eachSaidIn(d.session.central.?, a, id, REPLIES, why);
}

/// Whether the session `id`, whose turn ended, said nothing more once the person had refused what it asked for. Also when
/// what was said in it cannot be read: the person is asked then.
pub fn wasRefused(d: *Daemon, a: Allocator, id: []const u8) !bool {
    const o = state.of(d).?;
    const given = try o.reroutes.givenOf(a, id) orelse return false;
    const at = given.refused_at orelse return false;
    var why: Why = .{};
    const messages_said = said.saidIn(d.session.central.?, a, id, REPLIES, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => &.{},
    };
    return isSilentSince(messages_said, at);
}

/// How the session goes whose status says nothing (stateOfInfo): how its last turn ended, or that it goes on after a
/// usage limit or has yet to begin. In `a`.
pub fn stateAtEnd(d: *Daemon, a: Allocator, info: p.SessionInfo) !State {
    const id = info.session_id;
    if (try reroute.afterLimit(d, a, id)) |s| return s;
    var why: Why = .{};
    const each = eachSaid(d, a, id, &why) catch |e| switch (e) {
        error.Failed => return .{ .failed = why.text },
        else => return e,
    };
    const until_then: ?[]const u8 = until: {
        const joined = try messages.joined(a, each);
        if (joined.len == 0) break :until null;
        const last = joined[joined.len - 1];
        break :until if (std.mem.eql(u8, last.role, "assistant")) last.text else null;
    };
    if (try wasRefused(d, a, id)) return .{ .cut = .{ .why = REFUSED, .until_then = until_then } };
    if (try said.wasTurnCut(d.session.central.?, a, id)) return .{ .cut = .{ .why = CUT, .until_then = until_then } };
    if (try said.turnError(d.session.central.?, a, id)) |err| {
        const text = try std.fmt.allocPrint(a, "ターンがエラーで終わり、作業は終わっていません（エラー：{s}）。reply があれば、エラーになるまでの途中の返答です。", .{try util.clip(a, err, MAX_ERROR)});
        // Claude Code has the error as the last of what it said.
        const reply: ?[]const u8 = if (until_then) |t| reply: {
            const trimmed = js.trim(err);
            const kept = if (std.mem.endsWith(u8, t, trimmed)) t[0 .. t.len - trimmed.len] else t;
            const left = js.trimEnd(kept);
            break :reply if (left.len == 0) null else left;
        } else null;
        return .{ .cut = .{ .why = text, .until_then = reply } };
    }
    const since = info.last_activity_at orelse info.started_at orelse 0;
    return stateBy(each, since, util.nowMs());
}

/// Waits until each of the subtasks asked for has ended (or one, by Collect.wait_for), one waits for the person, or the
/// time is up, and says how each goes. In `a`.
pub fn collect(d: *Daemon, a: Allocator, me_given: []const u8, q: tools.Collect, why: *Why) !json.Value {
    const o = state.of(d).?;
    if (q.reply_from != null and (q.sessions == null or q.sessions.?.len != 1)) {
        return why.fail(a, "replyFrom は、sessions に ID を 1 つだけ渡したときに使えます。", .{});
    }
    const longest = delegate.longestWait(d, me_given);
    const wait: i64 = if (q.wait_seconds) |s| @min(longest, @as(i64, @intCast(@min(s, 1_000_000))) * 1000) else longest;
    // By the monotonic clock, as the Rust version waits.
    const began = Io.Clock.awake.now(d.io);
    const l = o.launched();
    const me = if (try launch.parentAt(l, a, me_given)) |x| x.session_id else me_given;
    // What each that has ended answered: read once.
    var ended: std.array_hash_map.String(State) = .empty;
    while (true) {
        var turn: std.heap.ArenaAllocator = .init(d.gpa);
        defer turn.deinit();
        const t = turn.allocator();
        var found = try subtasksOf(d, t, me);
        if (q.sessions) |ids| {
            const now = try t.alloc([]const u8, ids.len);
            for (ids, now) |id, *to| to.* = try o.reroutes.now(t, id);
            for (now) |id| {
                for (found) |f| {
                    if (std.mem.eql(u8, f.info.session_id, id)) break;
                } else return why.fail(a, "このセッションが任せたサブタスクではありません：{s}", .{id});
            }
            var kept: std.ArrayList(Found) = .empty;
            for (found) |f| for (now) |id| {
                if (std.mem.eql(u8, f.info.session_id, id)) {
                    try kept.append(t, f);
                    break;
                }
            };
            found = kept.items;
        }
        const states = try t.alloc(State, found.len);
        for (found, states) |f, *to| {
            const id = f.info.session_id;
            if (try stateOfInfo(t, f.info)) |s| {
                _ = ended.orderedRemove(id);
                to.* = s;
            } else if (ended.get(id)) |s| {
                to.* = s;
            } else {
                to.* = try stateAtEnd(d, t, f.info);
                if (to.* != .working) try ended.put(a, try a.dupe(u8, id), try to.dupe(a));
            }
        }
        // Those that did not start, and those still starting, have no session to ask for.
        var givers: std.ArrayList([]const u8) = .empty;
        try givers.append(t, me);
        if (try o.handoffs.sendingOf(t, me)) |x| try givers.append(t, x);
        var starting = false;
        var failed = false;
        if (q.sessions == null) for (givers.items) |by| {
            starting = starting or o.subtasks.starting(by);
            failed = failed or o.subtasks.failed(by);
        };
        var waits = false;
        var working = starting;
        var one_ended = failed;
        for (states) |s| {
            if (s == .waiting) waits = true;
            if (s == .working) working = true else one_ended = true;
        }
        const over = !working or (q.wait_for == .any and one_ended);
        // In nanoseconds, so that the whole of the time has passed when it says so.
        const left = @as(i96, wait) * std.time.ns_per_ms - began.durationTo(Io.Clock.awake.now(d.io)).toNanoseconds();
        if (waits or over or left <= 0) {
            var unstarted: std.ArrayList(delegate.Unstarted) = .empty;
            if (q.sessions == null) for (givers.items) |by| try o.subtasks.take(a, by, &unstarted);
            const answer = try told(d, t, found, states, unstarted.items, q.reply_from);
            return state.copy(a, answer);
        }
        try d.io.sleep(.fromNanoseconds(@min(left, @as(i96, LOOK_EVERY_MS) * std.time.ns_per_ms)), .awake);
    }
}

/// orchestration_collect's answer. `unstarted`: the subtasks without a session, with why (none: still starting). `from`:
/// how much of the reply was read before (Collect.reply_from).
pub fn told(d: *Daemon, a: Allocator, found: []const Found, states: []const State, unstarted: []const delegate.Unstarted, from: ?usize) !json.Value {
    var replies: usize = 0;
    var waits = false;
    for (states) |s| {
        if (s == .done or (s == .cut and s.cut.until_then != null)) replies += 1;
        if (s == .waiting) waits = true;
    }
    const each = @max(REPLY_AT_LEAST, REPLIES / @max(replies, 1));
    var subtasks: json.Array = .empty;
    for (found, states) |f, s| {
        const info = f.info;
        var one: json.Value = json.empty_object;
        try json.put(a, &one, "session", .{ .string = info.session_id });
        try json.put(a, &one, "name", if (info.name) |x| .{ .string = x } else .null);
        try json.put(a, &one, "agent", .{ .string = @tagName(info.agent orelse .claude) });
        try json.put(a, &one, "model", if (info.model) |x| .{ .string = x } else .null);
        if (info.rerouted) |r| try json.put(a, &one, "rerouted", try reroute.passed(a, r));
        var reply: ?[]const u8 = null;
        switch (s) {
            .working => try put(a, &one, "status", "working"),
            .waiting => |reason| {
                try put(a, &one, "status", "waiting");
                try put(a, &one, "reason", reason);
            },
            .failed => |err| {
                try put(a, &one, "status", "failed");
                try put(a, &one, "error", err);
            },
            .cut => |x| {
                try put(a, &one, "status", "failed");
                try put(a, &one, "error", x.why);
                reply = x.until_then;
            },
            .done => |all| {
                try put(a, &one, "status", "done");
                reply = all;
            },
        }
        if (reply) |r| {
            const part = try partOf(a, r, from, each, info.session_id);
            try put(a, &one, "reply", part.told);
            if (part.cut) |cut| try put(a, &one, "replyCut", cut);
        }
        if (s == .done) if (f.kept.base) |base| {
            var git_why: []const u8 = "";
            if (worktrees.changesSince(a, d.io, info.cwd, base, &git_why)) |changes| {
                try json.put(a, &one, "changes", try changes.toJson(a));
            } else |e| switch (e) {
                error.Failed => try put(a, &one, "changesError", git_why),
                else => return e,
            }
        };
        try subtasks.append(a, one);
    }
    for (unstarted) |u| {
        var one: json.Value = json.empty_object;
        try put(a, &one, "name", u.name);
        if (u.@"error") |e| {
            try put(a, &one, "status", "failed");
            try put(a, &one, "error", e);
        } else try put(a, &one, "status", "working");
        try subtasks.append(a, one);
    }
    var answer: json.Value = json.empty_object;
    try json.put(a, &answer, "subtasks", .{ .array = subtasks });
    if (waits) try put(a, &answer, "note", "確認待ちのものは、利用者が Gasho の画面で答えるまで進みません。利用者に伝えてください。ほかのサブタスクを待つなら、sessions にその ID だけを渡してください。");
    return answer;
}

fn put(a: Allocator, v: *json.Value, key: []const u8, text: []const u8) Allocator.Error!void {
    return json.put(a, v, key, .{ .string = text });
}
