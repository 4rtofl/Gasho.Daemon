// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Whether a session's screen tool may use a Senju (senju.rs, 4rtofl/Gasho.Epic#782): decided here, in one place, for
//! every agent. `Access.decide` looks, in this order, at
//!   1. the Senju: stopped, waiting for the person, or not connected -> refused;
//!   2. its policy "off" -> refused;
//!   3. its policy lets the call go without asking ("operate", or "view" for viewing) -> it goes;
//!   4. the session's grant has the level -> it goes;
//!   5. the person refused that level in this session -> refused, not asked again;
//!   6. else the person is asked (a question with `screen`); a question already open for the same is waited on.
//! The grants are kept in memory only (SessionInfo.screenGrants tells them), and only the person's operations that the
//! Gasho server relays make them (an answer to a question, screen.grant) or take them away (screen.revoke). Nothing of
//! the control socket does: it only calls the tools. They go when the session ends, at screen.revoke, when another
//! session is given the Senju to operate (senju's `operator`), when the Senju stops (or is off, or taken away), and
//! when gasho-daemon restarts. The Gasho server checks every call again against what it recorded itself
//! (Gasho.Hub's docs/senju.md), and refuses it with "notAllowed" when it has no record: after gasho-daemon connected
//! again, it has none, and the session's grant is dropped and the person asked again (forgetDevice).
//!
//! What a caller gets is in its arena. An `Access` is not safe for use by two tasks at once: the caller locks it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");

pub const tools = @import("senju/tools.zig");

/// How the id of a question asked here starts: an answer to it (permission.answer) is senju's.
pub const QUESTION_PREFIX = "screen-";
/// The tool name the questions show.
pub const QUESTION_TOOL = "Gasho の画面の道具";

/// The level a command needs: screenshot and zoom view, the rest operate.
pub fn levelOf(c: protocol.ScreenCommand) protocol.ScreenLevel {
    return switch (c) {
        .screenshot, .zoom => .view,
        else => .operate,
    };
}

/// The level in Gasho's words: 見る, 操作する.
pub fn levelWords(level: protocol.ScreenLevel) []const u8 {
    return switch (level) {
        .view => "見る",
        .operate, .unrecognized => "操作する",
    };
}

/// What "always" gives, in Gasho's words (PermissionRequestInfo.always).
fn alwaysWords(arena: Allocator, level: protocol.ScreenLevel, holder: bool) Allocator.Error![]const u8 {
    if (holder) return "このセッションのあいだ、画面を操作する（ほかのセッションから移す）";
    return std.fmt.allocPrint(arena, "このセッションのあいだ、画面を{s}", .{levelWords(level)});
}

pub fn refusal(kind: protocol.ScreenRefusalKind, reason: []const u8) protocol.ScreenRefusal {
    return .{ .kind = kind, .reason = reason };
}

/// What a call is told while the person has not answered yet.
pub fn waitingReason(arena: Allocator, device: []const u8, level: protocol.ScreenLevel) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(
        arena,
        "Gasho のアプリで、{s}の画面を{s}かを利用者に聞いています。まだ答えがありません。答えが来たら Gasho がこのセッションに知らせるので、それまでほかの作業を進めるか、待ってからもう一度呼んでください。",
        .{ device, levelWords(level) },
    );
}

/// How the person answered a question, as a call waiting on it is told.
pub const Answer = union(enum) {
    /// This call only: the question's id goes with it (screen.request's permissionId).
    once: []const u8,
    /// From now on in this session (the grant is made).
    always,
    /// Refused, with what the person wrote.
    denied: ?[]const u8,
    /// The question went without an answer (the session ended, the Senju stopped, …): why.
    gone: protocol.ScreenRefusal,
};

/// The receiver of an Answer (tokio's oneshot). Held by the call that waits, and by the question until it is answered
/// or goes; freed when both have let it go.
pub const Waiter = struct {
    gpa: Allocator,
    io: Io,
    arena: std.heap.ArenaAllocator,
    holders: std.atomic.Value(u8) = .init(2),
    state: std.atomic.Value(State) = .init(.waiting),
    done: Io.Event = .unset,
    /// Written by the sender before `state` says it is there; null when the sender went without an answer.
    got: ?Answer = null,

    const State = enum(u8) { waiting, sent, closed };

    fn create(gpa: Allocator, io: Io) Allocator.Error!*Waiter {
        const w = try gpa.create(Waiter);
        w.* = .{ .gpa = gpa, .io = io, .arena = .init(gpa) };
        return w;
    }

    fn unref(w: *Waiter) void {
        if (w.holders.fetchSub(1, .acq_rel) != 1) return;
        const gpa = w.gpa;
        w.arena.deinit();
        gpa.destroy(w);
    }

    /// The sender's side, once: true when a receiver still waited. Lets go of the sender's hold.
    fn send(w: *Waiter, answer: ?Answer) bool {
        defer w.unref();
        // An answer that cannot be copied is as none.
        w.got = if (answer) |a| clone(w.arena.allocator(), a) catch null else null;
        if (w.state.cmpxchgStrong(.waiting, .sent, .acq_rel, .acquire) != null) return false;
        w.done.set(w.io);
        return true;
    }

    /// No longer waited on. False: an answer is there already.
    fn close(w: *Waiter) bool {
        return w.state.cmpxchgStrong(.waiting, .closed, .acq_rel, .acquire) == null;
    }

    /// error.Timeout: not answered yet (and no answer is taken any more). error.Withdrawn: the sender went without an
    /// answer. The answer is in `arena`.
    pub fn wait(w: *Waiter, io: Io, arena: Allocator, duration: Io.Duration) error{ Timeout, Withdrawn, Canceled, OutOfMemory }!Answer {
        w.done.waitTimeout(io, .{ .duration = .{ .raw = duration, .clock = .awake } }) catch |e| switch (e) {
            error.Timeout => if (w.close()) return error.Timeout,
            error.Canceled => {
                _ = w.close();
                return error.Canceled;
            },
        };
        _ = w.state.load(.acquire);
        return try clone(arena, w.got orelse return error.Withdrawn);
    }

    /// The call stops waiting.
    pub fn release(w: *Waiter) void {
        _ = w.close();
        w.unref();
    }
};

/// A question asked of the person.
const Asked = struct {
    /// Holds what follows but `waiting`.
    arena: std.heap.ArenaAllocator,
    info: protocol.PermissionRequestInfo,
    session_id: []const u8,
    device: []const u8,
    level: protocol.ScreenLevel,
    holder: bool,
    waiting: std.ArrayList(*Waiter) = .empty,

    /// Tells every call that waits, and frees the question. True: one still waited.
    fn finish(q: *Asked, gpa: Allocator, answer: ?Answer) bool {
        var waited = false;
        for (q.waiting.items) |w| {
            if (w.send(answer)) waited = true;
        }
        q.waiting.deinit(gpa);
        q.arena.deinit();
        gpa.destroy(q);
        return waited;
    }
};

/// What decide says of a call.
pub const Decision = union(enum) {
    refused: protocol.ScreenRefusal,
    /// It goes, with the id of a question answered "allow" for it, when it goes on that.
    go: ?[]const u8,
    /// The person is asked (question `id`; `new`: just now): the answer comes on `answer`, to `release`.
    ask: struct { id: []const u8, new: bool, answer: *Waiter },
};

pub const Question = struct { session_id: []const u8, device: []const u8, level: protocol.ScreenLevel };

/// What a change of the Senjus took away: the sessions whose grants or questions changed.
pub const Changed = struct { sessions: []const []const u8 = &.{} };

const Grant = struct { device: []u8, level: protocol.ScreenLevel, name: []u8 };

const Denied = struct { session: []u8, device: []u8, level: protocol.ScreenLevel };

const Spare = struct { session: []u8, device: []u8, level: protocol.ScreenLevel, id: []u8 };

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

/// The Senjus as the Gasho server last told, the sessions' grants, what the person refused, and the questions open.
pub const Access = struct {
    gpa: Allocator,
    io: Io,
    devices_arena: std.heap.ArenaAllocator,
    list: []const protocol.SenjuInfo = &.{},
    /// session -> its grants, in the order of the Senjus' ids.
    grants: std.array_hash_map.String(std.ArrayList(Grant)) = .empty,
    /// (session, Senju, level) the person refused in this session.
    denied: std.ArrayList(Denied) = .empty,
    /// The questions open, by id, in the order they were asked.
    asked: std.array_hash_map.String(*Asked) = .empty,
    /// (session, Senju, level): the id of a question answered "allow" after its call stopped waiting, for the next
    /// call to go on it once.
    spare: std.ArrayList(Spare) = .empty,

    pub fn init(gpa: Allocator, io: Io) Access {
        return .{ .gpa = gpa, .io = io, .devices_arena = .init(gpa) };
    }

    pub fn deinit(a: *Access, gpa: Allocator) void {
        for (a.grants.keys(), a.grants.values()) |k, *g| {
            gpa.free(k);
            freeGrants(gpa, g);
        }
        a.grants.deinit(gpa);
        for (a.denied.items) |d| freeDenied(gpa, d);
        a.denied.deinit(gpa);
        for (a.asked.keys(), a.asked.values()) |k, q| {
            gpa.free(k);
            _ = q.finish(gpa, null);
        }
        a.asked.deinit(gpa);
        for (a.spare.items) |s| freeSpare(gpa, s);
        a.spare.deinit(gpa);
        a.devices_arena.deinit();
    }

    fn freeGrant(gpa: Allocator, g: Grant) void {
        gpa.free(g.device);
        gpa.free(g.name);
    }

    fn freeGrants(gpa: Allocator, list: *std.ArrayList(Grant)) void {
        for (list.items) |g| freeGrant(gpa, g);
        list.deinit(gpa);
    }

    fn freeDenied(gpa: Allocator, d: Denied) void {
        gpa.free(d.session);
        gpa.free(d.device);
    }

    fn freeSpare(gpa: Allocator, s: Spare) void {
        gpa.free(s.session);
        gpa.free(s.device);
        gpa.free(s.id);
    }

    /// Valid until the next `setDevices`.
    pub fn devices(a: *const Access) []const protocol.SenjuInfo {
        return a.list;
    }

    /// Valid until the next `setDevices`.
    pub fn device(a: *const Access, id: []const u8) ?*const protocol.SenjuInfo {
        for (a.list) |*d| if (eq(d.id, id)) return d;
        return null;
    }

    /// The Senju a call names, or the only one there is. error.Failed: why, in `why`.
    pub fn pick(a: *const Access, arena: Allocator, id: ?[]const u8, why: *Why) error{ Failed, OutOfMemory }!*const protocol.SenjuInfo {
        if (id) |x| if (x.len > 0) {
            for (a.list) |*d| if (eq(d.id, x) or eq(d.name, x)) return d;
            return why.fail(arena, "端末「{s}」は Gasho に登録されていません。screen_devices で一覧を見て、id を device に渡します。", .{x});
        };
        return switch (a.list.len) {
            0 => why.fail(arena, "Gasho に登録された Senju（画面を見せる端末）がありません。利用者に、Gasho.Senju を入れた機械を Gasho の端末として登録してもらいます。", .{}),
            1 => &a.list[0],
            else => why.fail(arena, "Senju が 2 つ以上あります。screen_devices で一覧を見て、使う端末の id を device に渡します。", .{}),
        };
    }

    /// The level this session was granted on this Senju.
    pub fn granted(a: *const Access, session_id: []const u8, device_id: []const u8) ?protocol.ScreenLevel {
        const g = a.grants.getPtr(session_id) orelse return null;
        for (g.items) |x| if (eq(x.device, device_id)) return x.level;
        return null;
    }

    /// The session's grants, as SessionInfo.screenGrants tells them.
    pub fn grantsOf(a: *const Access, arena: Allocator, session_id: []const u8) Allocator.Error!?[]const protocol.ScreenGrant {
        const g = a.grants.getPtr(session_id) orelse return null;
        if (g.items.len == 0) return null;
        const out = try arena.alloc(protocol.ScreenGrant, g.items.len);
        for (g.items, out) |x, *o| o.* = .{
            .device = try arena.dupe(u8, x.device),
            .device_name = try arena.dupe(u8, x.name),
            .level = x.level,
        };
        return out;
    }

    /// The questions open for the session, as its permissionRequests show them.
    pub fn questionsOf(a: *const Access, arena: Allocator, session_id: []const u8) Allocator.Error![]const protocol.PermissionRequestInfo {
        var out: std.ArrayList(protocol.PermissionRequestInfo) = .empty;
        for (a.asked.values()) |q| {
            if (eq(q.session_id, session_id)) try out.append(arena, try clone(arena, q.info));
        }
        return out.items;
    }

    /// The sessions with grants or questions (to find those that ended).
    pub fn sessions(a: *const Access, arena: Allocator) Allocator.Error![]const []const u8 {
        var out: std.array_hash_map.String(void) = .empty;
        for (a.grants.keys()) |k| try out.put(arena, try arena.dupe(u8, k), {});
        for (a.asked.values()) |q| try out.put(arena, try arena.dupe(u8, q.session_id), {});
        for (a.denied.items) |d| try out.put(arena, try arena.dupe(u8, d.session), {});
        return out.keys();
    }

    fn refused(a: *const Access, session_id: []const u8, device_id: []const u8, level: protocol.ScreenLevel) bool {
        for (a.denied.items) |d| {
            if (d.level == level and eq(d.session, session_id) and eq(d.device, device_id)) return true;
        }
        return false;
    }

    /// Decides a call of `me` (as the Gasho server names it) on the Senju at `level` (see the top).
    pub fn decide(
        a: *Access,
        arena: Allocator,
        me: protocol.ScreenSession,
        device_id: []const u8,
        level: protocol.ScreenLevel,
        now: i64,
    ) Allocator.Error!Decision {
        const d = a.device(device_id) orelse return .{ .refused = refusal(
            .offline,
            "この端末は Gasho に登録されていません。screen_devices で一覧を見ます。",
        ) };
        // 1. The Senju itself.
        if (d.stopped == true) return .{ .refused = refusal(.stopped, try std.fmt.allocPrint(
            arena,
            "{s}の Senju は、止めるスイッチで止められています。利用者が戻すまで、画面は使えません。もう一度呼ばずに、利用者に伝えます。",
            .{d.name},
        )) };
        if (d.needs_human) |what| return .{ .refused = refusal(.needsHuman, try std.fmt.allocPrint(
            arena,
            "{s}は、人の操作を待っています（{s}）。自分ではやり直さず、利用者にこの操作を頼みます。",
            .{ d.name, what },
        )) };
        if (!d.connected) return .{ .refused = refusal(.offline, try std.fmt.allocPrint(
            arena,
            "{s}の Senju が Gasho につながっていません。利用者に、その機械で Senju が動いているかを確かめてもらいます。",
            .{d.name},
        )) };
        // 2, 3. Its policy.
        switch (d.policy) {
            .off => return .{ .refused = refusal(.policy, try std.fmt.allocPrint(
                arena,
                "{s}は、Gasho の端末の設定で「使わせない」になっています。使うには、利用者に設定を変えてもらいます。",
                .{d.name},
            )) },
            .operate => return .{ .go = null },
            .view => if (level == .view) return .{ .go = null },
            else => {},
        }
        // 4. The session's grant.
        if (a.granted(me.session_id, device_id)) |g| if (@backingInt(g) >= @backingInt(level)) return .{ .go = null };
        // 5. Refused in this session: operating includes viewing, so a refusal to view refuses operating too.
        if (a.refused(me.session_id, device_id, level) or (level == .operate and a.refused(me.session_id, device_id, .view))) {
            return .{ .refused = refusal(.denied, try std.fmt.allocPrint(
                arena,
                "このセッションでは、利用者が{s}の画面を{s}ことを断りました。もう一度聞くことはしないので、画面を使わずに進めるか、利用者に頼みます。",
                .{ d.name, levelWords(level) },
            )) };
        }
        // An "allow" that came after its call stopped waiting: this call goes on it.
        for (a.spare.items, 0..) |s, i| {
            if (s.level == level and eq(s.session, me.session_id) and eq(s.device, device_id)) {
                const id = try arena.dupe(u8, s.id);
                freeSpare(a.gpa, a.spare.swapRemove(i));
                return .{ .go = id };
            }
        }
        // 6. Ask, or wait on the same question.
        for (a.asked.keys(), a.asked.values()) |id, q| {
            if (eq(q.session_id, me.session_id) and eq(q.device, device_id) and q.level == level) {
                const copy = try arena.dupe(u8, id);
                const w = try a.newWaiter(q);
                return .{ .ask = .{ .id = copy, .new = false, .answer = w } };
            }
        }
        const id = try a.ask(arena, d, me, device_id, level, now);
        const q = a.asked.get(id).?;
        const w = a.newWaiter(q) catch |e| {
            const got = a.asked.fetchOrderedRemove(id).?;
            a.gpa.free(got.key);
            _ = got.value.finish(a.gpa, null);
            return e;
        };
        return .{ .ask = .{ .id = id, .new = true, .answer = w } };
    }

    fn newWaiter(a: *Access, q: *Asked) Allocator.Error!*Waiter {
        try q.waiting.ensureUnusedCapacity(a.gpa, 1);
        const w = try Waiter.create(a.gpa, a.io);
        q.waiting.appendAssumeCapacity(w);
        return w;
    }

    /// A new question; its id, in `arena`.
    fn ask(
        a: *Access,
        arena: Allocator,
        d: *const protocol.SenjuInfo,
        me: protocol.ScreenSession,
        device_id: []const u8,
        level: protocol.ScreenLevel,
        now: i64,
    ) Allocator.Error![]const u8 {
        // Operating: another session may operate it now; the question is whether to move it here.
        const holder: ?protocol.ScreenSession = holder: {
            const o = d.operator orelse break :holder null;
            if (level != .operate or (eq(o.session_id, me.session_id) and eq(o.machine, me.machine))) break :holder null;
            break :holder o;
        };
        const id = try std.fmt.allocPrint(arena, "{s}{s}", .{ QUESTION_PREFIX, try randomUuid(arena, a.io) });
        const q = try a.gpa.create(Asked);
        q.* = .{
            .arena = .init(a.gpa),
            .info = undefined,
            .session_id = "",
            .device = "",
            .level = level,
            .holder = holder != null,
        };
        errdefer {
            q.arena.deinit();
            a.gpa.destroy(q);
        }
        const own = q.arena.allocator();
        q.session_id = try own.dupe(u8, me.session_id);
        q.device = try own.dupe(u8, device_id);
        const summary = if (holder) |h|
            try std.fmt.allocPrint(own, "{s}の画面を操作する（いまは「{s}」が操作できます）", .{ d.name, h.name orelse h.session_id })
        else
            try std.fmt.allocPrint(own, "{s}の画面を{s}", .{ d.name, levelWords(level) });
        q.info = .{
            .always = try alwaysWords(own, level, holder != null),
            .at = now,
            .id = try own.dupe(u8, id),
            .input = "",
            .screen = .{
                .device = q.device,
                .device_name = try own.dupe(u8, d.name),
                .holder = try clone(own, holder),
                .level = level,
            },
            .summary = summary,
            .tool_name = QUESTION_TOOL,
        };
        const key = try a.gpa.dupe(u8, id);
        errdefer a.gpa.free(key);
        try a.asked.put(a.gpa, key, q);
        return id;
    }

    /// Whether `id` is a question asked here, and of which session.
    pub fn question(a: *const Access, id: []const u8) ?Question {
        const q = a.asked.get(id) orelse return null;
        return .{ .session_id = q.session_id, .device = q.device, .level = q.level };
    }

    /// The person's answer to a question (permission.answer, relayed by the Gasho server). Its calls that still wait
    /// are told; when none does any more, an "allow" is kept for the next call (spare). error.Failed: why it cannot be
    /// taken. Else whether a call still waited on it.
    pub fn answer(
        a: *Access,
        arena: Allocator,
        session_id: []const u8,
        id: []const u8,
        decision: protocol.PermissionDecision,
        message: ?[]const u8,
        why: *Why,
    ) error{ Failed, OutOfMemory }!bool {
        const q = a.asked.get(id) orelse return why.fail(arena, "この確認には、すでに答えられています。", .{});
        if (!eq(q.session_id, session_id)) return why.fail(arena, "この確認は、このセッションのものではありません。", .{});
        if (decision == .allow and q.holder) return why.fail(
            arena,
            "ほかのセッションが操作している端末なので、この 1 回だけは許せません。「このセッションのあいだ」で移すか、断ります。",
            .{},
        );
        if (decision == .unrecognized) return why.fail(arena, "この答え方は、この版の gasho-daemon には分かりません。", .{});
        const own_id = try arena.dupe(u8, id);
        const got = a.asked.fetchOrderedRemove(id).?;
        a.gpa.free(got.key);
        var finished = false;
        errdefer if (!finished) {
            _ = got.value.finish(a.gpa, null);
        };
        const level = q.level;
        const session = try arena.dupe(u8, q.session_id);
        const device_id = try arena.dupe(u8, q.device);
        const words: Answer = switch (decision) {
            .allow => .{ .once = own_id },
            .always => words: {
                // The question is already taken out: `grant` does not answer it.
                try a.grant(session, device_id, level);
                break :words .always;
            },
            .deny, .unrecognized => words: {
                try a.deny(session, device_id, level);
                const m = if (message) |m| if (isBlank(m)) null else m else null;
                break :words .{ .denied = m };
            },
        };
        const waited = got.value.finish(a.gpa, words);
        finished = true;
        if (!waited and words == .once) try a.keepSpare(session, device_id, level, own_id);
        return waited;
    }

    fn deny(a: *Access, session_id: []const u8, device_id: []const u8, level: protocol.ScreenLevel) Allocator.Error!void {
        if (a.refused(session_id, device_id, level)) return;
        try a.denied.ensureUnusedCapacity(a.gpa, 1);
        const session = try a.gpa.dupe(u8, session_id);
        errdefer a.gpa.free(session);
        a.denied.appendAssumeCapacity(.{ .session = session, .device = try a.gpa.dupe(u8, device_id), .level = level });
    }

    fn keepSpare(a: *Access, session_id: []const u8, device_id: []const u8, level: protocol.ScreenLevel, id: []const u8) Allocator.Error!void {
        for (a.spare.items, 0..) |s, i| {
            if (s.level == level and eq(s.session, session_id) and eq(s.device, device_id)) {
                freeSpare(a.gpa, a.spare.swapRemove(i));
                break;
            }
        }
        try a.spare.ensureUnusedCapacity(a.gpa, 1);
        const session = try a.gpa.dupe(u8, session_id);
        errdefer a.gpa.free(session);
        const dev = try a.gpa.dupe(u8, device_id);
        errdefer a.gpa.free(dev);
        a.spare.appendAssumeCapacity(.{ .session = session, .device = dev, .level = level, .id = try a.gpa.dupe(u8, id) });
    }

    /// Lets the session use the Senju at `level` (an answer "always", screen.grant): a grant only rises (operate has
    /// view in it). A refusal of it in this session is forgotten.
    pub fn grant(a: *Access, session_id: []const u8, device_id: []const u8, level: protocol.ScreenLevel) Allocator.Error!void {
        const name = if (a.device(device_id)) |d| d.name else "";
        const got = try a.grants.getOrPut(a.gpa, session_id);
        if (!got.found_existing) {
            got.value_ptr.* = .empty;
            got.key_ptr.* = a.gpa.dupe(u8, session_id) catch |e| {
                _ = a.grants.pop();
                return e;
            };
        }
        const list = got.value_ptr;
        var at: usize = 0;
        while (at < list.items.len and std.mem.order(u8, list.items[at].device, device_id) == .lt) at += 1;
        if (at < list.items.len and eq(list.items[at].device, device_id)) {
            const e = &list.items[at];
            if (@backingInt(level) > @backingInt(e.level)) {
                const own = try a.gpa.dupe(u8, name);
                a.gpa.free(e.name);
                e.name = own;
                e.level = level;
            }
        } else {
            try list.ensureUnusedCapacity(a.gpa, 1);
            const dev = try a.gpa.dupe(u8, device_id);
            errdefer a.gpa.free(dev);
            list.insertAssumeCapacity(at, .{ .device = dev, .level = level, .name = try a.gpa.dupe(u8, name) });
        }
        var i: usize = 0;
        while (i < a.denied.items.len) {
            const d = a.denied.items[i];
            if (eq(d.session, session_id) and eq(d.device, device_id) and @backingInt(d.level) <= @backingInt(level)) {
                freeDenied(a.gpa, a.denied.orderedRemove(i));
            } else i += 1;
        }
        // The questions it answers: their calls go.
        i = 0;
        while (i < a.asked.count()) {
            const q = a.asked.values()[i];
            if (eq(q.session_id, session_id) and eq(q.device, device_id) and @backingInt(q.level) <= @backingInt(level)) {
                const key = a.asked.keys()[i];
                a.asked.orderedRemoveAt(i);
                a.gpa.free(key);
                _ = q.finish(a.gpa, .always);
            } else i += 1;
        }
    }

    /// Takes the session's grant of the Senju back (screen.revoke), and what it may still use of an "allow": its next
    /// call is asked for again. What the person refused stays refused.
    pub fn revoke(a: *Access, session_id: []const u8, device_id: []const u8) bool {
        var had = false;
        if (a.grants.getIndex(session_id)) |at| {
            const list = &a.grants.values()[at];
            for (list.items, 0..) |g, i| {
                if (eq(g.device, device_id)) {
                    freeGrant(a.gpa, list.orderedRemove(i));
                    had = true;
                    break;
                }
            }
            if (list.items.len == 0) a.removeGrants(at);
        }
        var i: usize = 0;
        while (i < a.spare.items.len) {
            const s = a.spare.items[i];
            if (eq(s.session, session_id) and eq(s.device, device_id)) {
                freeSpare(a.gpa, a.spare.swapRemove(i));
            } else i += 1;
        }
        return had;
    }

    fn removeGrants(a: *Access, at: usize) void {
        const key = a.grants.keys()[at];
        freeGrants(a.gpa, &a.grants.values()[at]);
        a.grants.orderedRemoveAt(at);
        a.gpa.free(key);
    }

    /// The Gasho server has no record of the person's leave for this session's calls on the Senju ("notAllowed": it
    /// connected again, or forgot it): gasho-daemon forgets it too, and asks again.
    pub fn forgetDevice(a: *Access, session_id: []const u8, device_id: []const u8) void {
        _ = a.revoke(session_id, device_id);
    }

    /// The session ended: its grants, refusals and questions go (the calls waiting are told why).
    pub fn endSession(a: *Access, session_id: []const u8) bool {
        var changed = false;
        if (a.grants.getIndex(session_id)) |at| {
            a.removeGrants(at);
            changed = true;
        }
        var i: usize = 0;
        while (i < a.denied.items.len) {
            if (eq(a.denied.items[i].session, session_id)) {
                freeDenied(a.gpa, a.denied.orderedRemove(i));
                changed = true;
            } else i += 1;
        }
        i = 0;
        while (i < a.spare.items.len) {
            if (eq(a.spare.items[i].session, session_id)) {
                freeSpare(a.gpa, a.spare.swapRemove(i));
            } else i += 1;
        }
        i = 0;
        while (i < a.asked.count()) {
            const q = a.asked.values()[i];
            if (eq(q.session_id, session_id)) {
                const key = a.asked.keys()[i];
                a.asked.orderedRemoveAt(i);
                a.gpa.free(key);
                _ = q.finish(a.gpa, .{ .gone = refusal(.failed, "セッションが終わりました。") });
                changed = true;
            } else i += 1;
        }
        return changed;
    }

    /// The Senjus as the Gasho server tells them now (senju). Every grant of a Senju that stopped, is "off" or is no
    /// longer registered goes, and its questions with it. A grant to operate a Senju that another session operates now
    /// (its operator) becomes one to view, as the Gasho server's record does. `machine`: this gasho-daemon's id.
    pub fn setDevices(a: *Access, arena: Allocator, new_devices: []const protocol.SenjuInfo, machine: []const u8) Allocator.Error!Changed {
        var gone: std.array_hash_map.String(void) = .empty;
        for (a.list) |d| try gone.put(arena, try arena.dupe(u8, d.id), {});
        for (a.grants.values()) |g| for (g.items) |x| try gone.put(arena, try arena.dupe(u8, x.device), {});
        var at: usize = 0;
        while (at < gone.count()) {
            const id = gone.keys()[at];
            const still = for (new_devices) |d| {
                if (eq(d.id, id)) break d.stopped != true and d.policy != .off;
            } else false;
            if (still) gone.swapRemoveAt(at) else at += 1;
        }
        var next: std.heap.ArenaAllocator = .init(a.gpa);
        errdefer next.deinit();
        const list = try clone(next.allocator(), new_devices);
        a.devices_arena.deinit();
        a.devices_arena = next;
        a.list = list;

        var changed: std.array_hash_map.String(void) = .empty;
        var s: usize = 0;
        while (s < a.grants.count()) {
            const session = a.grants.keys()[s];
            const g = &a.grants.values()[s];
            var differs = false;
            var i: usize = 0;
            while (i < g.items.len) {
                const x = &g.items[i];
                if (gone.contains(x.device)) {
                    freeGrant(a.gpa, g.orderedRemove(i));
                    differs = true;
                    continue;
                }
                const held_elsewhere = if (a.device(x.device)) |d|
                    if (d.operator) |o| !(eq(o.machine, machine) and eq(o.session_id, session)) else false
                else
                    false;
                if (x.level == .operate and held_elsewhere) {
                    x.level = .view;
                    differs = true;
                }
                i += 1;
            }
            if (differs) try changed.put(arena, try arena.dupe(u8, session), {});
            if (g.items.len == 0) a.removeGrants(s) else s += 1;
        }
        var i: usize = 0;
        while (i < a.spare.items.len) {
            if (gone.contains(a.spare.items[i].device)) {
                freeSpare(a.gpa, a.spare.swapRemove(i));
            } else i += 1;
        }
        i = 0;
        while (i < a.asked.count()) {
            const q = a.asked.values()[i];
            if (gone.contains(q.device)) {
                try changed.put(arena, try arena.dupe(u8, q.session_id), {});
                const key = a.asked.keys()[i];
                a.asked.orderedRemoveAt(i);
                a.gpa.free(key);
                _ = q.finish(a.gpa, .{ .gone = refusal(
                    .stopped,
                    "端末が止められたか、使わせない設定になったか、登録を外されたため、確認を取り下げました。",
                ) });
            } else i += 1;
        }
        const out = try arena.dupe([]const u8, changed.keys());
        std.mem.sort([]const u8, out, {}, struct {
            fn lessThan(_: void, x: []const u8, y: []const u8) bool {
                return std.mem.lessThan(u8, x, y);
            }
        }.lessThan);
        return .{ .sessions = out };
    }
};

/// managed.rs `random_uuid`. (Not session/permissions.zig's: that would pull the whole session area in here.)
fn randomUuid(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    var bytes: [16]u8 = undefined;
    io.random(&bytes);
    const h = std.fmt.bytesToHex(bytes, .lower);
    const variant = "89ab"[h[16] % 4];
    return std.fmt.allocPrint(arena, "{s}-{s}-4{s}-{c}{s}-{s}", .{ h[0..8], h[8..12], h[13..16], variant, h[17..20], h[20..32] });
}

/// Whether `s` is blank as Rust's `str::trim` takes it (Unicode White_Space).
fn isBlank(s: []const u8) bool {
    var it = (std.unicode.Utf8View.init(s) catch return false).iterator();
    while (it.nextCodepoint()) |c| switch (c) {
        0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => {},
        else => return false,
    };
    return true;
}
