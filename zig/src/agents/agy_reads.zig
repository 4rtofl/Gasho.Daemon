// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reading the sessions over ACP and their past conversations, forking, and what is saved (agy.zig's AgySessions; the
//! parts of antigravity.rs from turns to write_over).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const clone = @import("../base/clone.zig").clone;
const p = @import("../proto/protocol.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const agy = @import("agy.zig");
const acp = @import("../codex/acp_rpc.zig");
const codex_sessions = @import("../codex/sessions.zig");
const cards_of = @import("../visual/cards.zig");
const turns_mod = @import("../session/turns.zig");
const history_mod = @import("../session/history.zig");
const dialogs = @import("../session/dialogs.zig");
const chat_mod = @import("../session/chat.zig");

const Value = json.Value;
const AgySessions = agy.AgySessions;
const AcpRpc = acp.AcpRpc;
const Session = session_mod.Session;
const Error = agy.Error;
const Entry = p.TranscriptEntry;
pub const ChatFolder = codex_sessions.ChatFolder;
const oom = pure.oom;
const eq = pure.eq;
const eqOpt = pure.eqOpt;
const strAt = pure.strAt;

/// The turns of a session's conversation (session-paging), oldest first: by the entries kept, as `page` counts them. In
/// `arena`.
pub fn turns(s: *AgySessions, arena: Allocator, id: []const u8) ?[]const p.TranscriptTurn {
    s.lock();
    defer s.unlock();
    const one = s.get(id) orelse return null;
    const all = turns_mod.turnsOf(arena, one.whole(arena)) catch oom();
    return clone(arena, all) catch oom();
}

/// Takes an input waiting off a session's queue (session.cancelInput); false when it is not waiting there (it has been
/// sent).
pub fn cancelInput(s: *AgySessions, id: []const u8, input_id: []const u8) Io.Cancelable!bool {
    const taken = taken: {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return false;
        for (one.saved.queue.items, 0..) |q, i| if (eqOpt(q.id, input_id)) {
            _ = one.saved.queue.orderedRemove(i);
            break :taken true;
        };
        break :taken false;
    };
    if (taken) {
        try s.save();
        s.changed();
    }
    return taken;
}

pub const Page = codex_sessions.Page;

/// A page of a session's conversation: its entries, where it starts, how many there are, and why it could not be read.
/// In `arena`.
pub fn page(s: *AgySessions, arena: Allocator, id: []const u8, before: ?i64, limit: i64) Page {
    var out: []Entry = &.{};
    var placed: cards_of.Placed = .{};
    var start: i64 = 0;
    var total: i64 = 0;
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return .{ .entries = &.{}, .start = 0, .total = 0, .why = "session not found" };
        const entries = one.whole(arena);
        total = @intCast(entries.len);
        const end = std.math.clamp(before orelse total, 0, total);
        start = @max(end -| @max(limit, 0), 0);
        out = arena.alloc(Entry, @intCast(end - start)) catch oom();
        for (entries[@intCast(start)..@intCast(end)], out) |e, *o| o.* = clone(arena, e) catch oom();
        placed = one.saved.cards.placed(arena, out) catch oom();
    }
    placed.attach(arena, out) catch oom();
    return .{ .entries = out, .start = start, .total = total, .why = null };
}

/// A page of a session's conversation as `page` gives it, once what Gasho let go of has been read from the agent
/// (_session/read, codex-acp's), so that its older pages have the turns before as Codex's app-server's do. Read once;
/// one that cannot be read leaves the pages to what Gasho kept.
pub fn readPage(s: *AgySessions, arena: Allocator, id: []const u8, before: ?i64, limit: i64) Io.Cancelable!Page {
    try readOlder(s, id);
    return page(s, arena, id, before, limit);
}

/// Whether a page of the session waits for what Gasho let go of to be read from the agent first (readPage): a session of
/// Codex that let go of some, not read yet.
pub fn readsOlder(s: *AgySessions, id: []const u8) bool {
    if (!s.o.flavor.as_codex) return false;
    s.lock();
    defer s.unlock();
    const one = s.get(id) orelse return false;
    return one.saved.dropped > 0 and one.older == null;
}

fn readOlder(s: *AgySessions, id: []const u8) Io.Cancelable!void {
    if (!readsOlder(s, id)) return;
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const all = readConversation(s, a, id, &why) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
        error.Failed => return log("could not read the older part of {s}'s session {s} {s}", .{ s.o.flavor.name, id, why.text }),
    };
    s.lock();
    defer s.unlock();
    const one = s.get(id) orelse return;
    if (one.older != null) return;
    // What comes before the first message Gasho kept, under ids of its own place (a turn's title is kept by them).
    var seen: usize = 0;
    const cut = for (all, 0..) |e, i| {
        if (pure.saidByPerson(e)) seen += 1;
        if (seen > one.saved.dropped_said) break i;
    } else all.len;
    var older: std.ArrayList(Entry) = .empty;
    for (all[0..cut], 0..) |e, i| {
        var copy = one.copy(e);
        copy.uuid = std.fmt.allocPrint(one.a(), "{s}:{d}", .{ id, i }) catch oom();
        older.append(s.gpa, copy) catch oom();
    }
    one.older = older;
}

/// What the agent says of one conversation while it is read.
const Reading = struct {
    gpa: Allocator,
    io: Io,
    id: []const u8,
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator,
    updates: std.ArrayList(Value) = .empty,

    fn heard(ctx: *anyopaque, _: *AcpRpc, m: agy.Incoming) void {
        const r: *Reading = @ptrCast(@alignCast(ctx));
        if (m != .notification or !eq(m.notification.method, "session/update")) return;
        const params = m.notification.params;
        if (!eqOpt(strAt(params, "sessionId"), r.id)) return;
        const u = params.get("update") orelse return;
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        const a = r.arena.allocator();
        r.updates.append(a, clone(a, u) catch oom()) catch oom();
    }
};

/// Reads a conversation of the agent's as entries, without opening it (codex-acp's _session/read): in a process of its
/// own, as codex-acp refuses to read a session open on the connection, with the session's account (else the default). For
/// the older pages (readPage), and for a conversation to be read again. In `arena`.
pub fn readConversation(s: *AgySessions, arena: Allocator, id: []const u8, why: *Why) Error![]const Entry {
    var cwd: ?[]const u8 = null;
    var account: ?[]const u8 = null;
    {
        s.lock();
        defer s.unlock();
        if (s.get(id)) |one| {
            cwd = arena.dupe(u8, one.info.cwd) catch oom();
            account = if (one.saved.account) |n| arena.dupe(u8, n) catch oom() else null;
        }
    }
    // The connection keeps calling it until it has closed: it lives as long as the sessions' group.
    var reading: Reading = .{ .gpa = s.gpa, .io = s.io, .id = id, .arena = .init(s.gpa) };
    defer reading.arena.deinit();
    const dir: []const u8 = dir: {
        const c = cwd orelse break :dir "/";
        const st = Io.Dir.cwd().statFile(s.io, c, .{}) catch break :dir "/";
        break :dir if (st.kind == .directory) c else "/";
    };
    const rpc = try s.o.vtable.start(s.o.ctx, arena, dir, false, account, "", .{ .ctx = &reading, .call = Reading.heard }, why);
    defer rpc.unref();
    // Ended before `reading` goes: nothing is heard after.
    defer rpc.finished.waitUncancelable(s.io);
    defer rpc.close();
    var answer = try rpc.request(arena, "initialize", pure.hello(arena, s.o.flavor, s.o.version), pure.OPEN_TIMEOUT);
    if (answer == .ok) {
        var params = pure.obj(arena, .{ .sessionId = id });
        if (cwd) |c| pure.put(arena, &params, "cwd", pure.str(c));
        answer = try rpc.request(arena, "_session/read", params, pure.OPEN_TIMEOUT);
    }
    if (answer == .err) return why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, answer.err)});
    const updates = updates: {
        reading.mutex.lockUncancelable(s.io);
        defer reading.mutex.unlock(s.io);
        break :updates reading.updates.items;
    };
    return entriesOf(s, arena, id, cwd orelse "", updates);
}

/// The entries the updates of a conversation make, as a session's would be recorded (onUpdate), told to no one. In
/// `arena`.
pub fn entriesOf(s: *AgySessions, arena: Allocator, id: []const u8, cwd: []const u8, updates: []const Value) []const Entry {
    const serial = serial: {
        s.lock();
        defer s.unlock();
        const serial = s.nextSerial();
        const one = Session.create(s.gpa, s.io, serial);
        one.saved.session_id = one.dupe(id);
        one.saved.cwd = one.dupe(cwd);
        one.begin(s.o.flavor.kind);
        one.reading = true;
        one.replay = .empty;
        s.reads.put(s.gpa, serial, one) catch oom();
        break :serial serial;
    };
    for (updates) |u| @import("agy_events.zig").onUpdate(s, id, serial, u);
    s.lock();
    defer s.unlock();
    const one = (s.reads.fetchOrderedRemove(serial) orelse return &.{}).value;
    defer one.destroy();
    _ = one.flush();
    if (s.get(id)) |own| own.saved.cards.addOlder(s.gpa, &one.saved.cards) catch oom();
    const replayed: []const Entry = if (one.replay) |r| r.items else &.{};
    const out = arena.alloc(Entry, replayed.len) catch oom();
    for (replayed, out) |e, *o| o.* = clone(arena, e) catch oom();
    return out;
}

pub fn refreshDetails(s: *AgySessions) Io.Cancelable!void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const Of = struct { id: []const u8, serial: u64 };
    var ids: std.ArrayList(Of) = .empty;
    {
        s.lock();
        defer s.unlock();
        for (s.sessions_.values()) |one| {
            ids.append(a, .{ .id = a.dupe(u8, one.info.session_id) catch oom(), .serial = one.serial }) catch oom();
        }
    }
    var changed = false;
    for (ids.items) |x| {
        if (try describe(s, x.id, x.serial)) changed = true;
    }
    if (changed) s.changed();
}

pub fn describe(s: *AgySessions, id: []const u8, serial: u64) Io.Cancelable!bool {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var cwd: []const u8 = "";
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return false;
        cwd = a.dupe(u8, one.info.cwd) catch oom();
    }
    const folder = try s.o.vtable.describe(s.o.ctx, a, cwd) orelse return false;
    s.lock();
    defer s.unlock();
    const one = s.session(id, serial) orelse return false;
    const before = infoText(a, one.info);
    one.info.github = one.copy(folder.github);
    one.info.repos = one.copy(folder.repos);
    one.info.worktree = one.copy(folder.worktree);
    one.info.git_branch = one.copy(folder.git_branch);
    return !eq(before, infoText(a, one.info));
}

fn infoText(a: Allocator, info: p.SessionInfo) []const u8 {
    return json.stringifyAlloc(a, p.toJson(a, info) catch oom()) catch oom();
}

/// Ends the agent of the sessions nobody used for `after_ms`, with nothing under way. Their conversations stay; an input
/// starts it again.
pub fn hibernateIdle(s: *AgySessions, after_ms: i64) Io.Cancelable!void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const now = util.nowMs();
    const Ended = struct { id: []const u8, rpc: *AcpRpc };
    var ended: std.ArrayList(Ended) = .empty;
    {
        s.lock();
        defer s.unlock();
        for (s.sessions_.values()) |one| {
            const idle = one.connected() and one.turn == null and one.pending.count() == 0 and
                one.saved.queue.items.len == 0 and !one.sending and one.shell == null and
                now - @max(one.info.last_activity_at orelse 0, one.saved.launched_at) >= after_ms;
            if (!idle) continue;
            one.hibernated = true;
            one.saved.relay = null;
            if (one.takeRpc()) |r| ended.append(a, .{ .id = a.dupe(u8, one.info.session_id) catch oom(), .rpc = r }) catch oom();
        }
    }
    if (ended.items.len == 0) return;
    for (ended.items) |e| {
        defer e.rpc.unref();
        try s.letGo(e.id, e.rpc, false);
        log("hibernated {s}'s session {s}", .{ s.o.flavor.name, e.id });
    }
    s.changed();
}

// ---- past conversations ----------------------------------------------------------------------------------------------

/// The conversations the agent keeps for `folder` (and the folders inside it) that no session here has open, as it lists
/// them (session/list, in a process of it started for it). A listing is used again for LIST_FRESH_MS. In `arena`.
pub fn history(s: *AgySessions, arena: Allocator, folder: []const u8, subfolders: bool) Io.Cancelable![]const p.PastConversation {
    return historyAs(s, arena, folder, subfolders, null);
}

pub fn clearListed(s: *AgySessions) void {
    for (s.listed.keys(), s.listed.values()) |k, v| {
        s.gpa.free(k);
        v.arena.deinit();
        s.gpa.destroy(v.arena);
    }
    s.listed.clearRetainingCapacity();
}

fn keepListed(s: *AgySessions, key: []const u8, listed: []const Value) void {
    const arena = s.gpa.create(std.heap.ArenaAllocator) catch oom();
    arena.* = .init(s.gpa);
    const copy = clone(arena.allocator(), listed) catch oom();
    const gop = s.listed.getOrPut(s.gpa, key) catch oom();
    if (gop.found_existing) {
        gop.value_ptr.arena.deinit();
        s.gpa.destroy(gop.value_ptr.arena);
    } else gop.key_ptr.* = s.gpa.dupe(u8, key) catch oom();
    gop.value_ptr.* = .{ .at = util.nowMs(), .arena = arena, .list = copy };
}

/// The conversations of `folder` as `history` lists them, with the account `account` (a shared process's: Codex's
/// account, whose sessions' process lists them). Codex's (as_codex) are asked for by the folder (session/list's cwd)
/// unless those inside it are wanted too, and are titled as its app-server's threads are: the name, else the first
/// message, as one line.
pub fn historyAs(
    s: *AgySessions,
    arena: Allocator,
    folder: []const u8,
    subfolders: bool,
    account: ?[]const u8,
) Io.Cancelable![]const p.PastConversation {
    const codex = s.o.flavor.as_codex;
    const cwd: ?[]const u8 = if (codex and !subfolders) folder else null;
    const key = if (cwd != null) pure.fmt(arena, "{s}\n=", .{folder}) else folder;
    const kept: ?[]const Value = kept: {
        s.lock();
        defer s.unlock();
        const l = s.listed.get(key) orelse break :kept null;
        if (util.nowMs() - l.at >= pure.LIST_FRESH_MS) break :kept null;
        break :kept clone(arena, l.list) catch oom();
    };
    const listed = kept orelse listed: {
        var why: Why = .{};
        const l = list(s, arena, folder, cwd, account, &why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("could not list {s}'s conversations {s}", .{ s.o.flavor.name, why.text });
                return &.{};
            },
        };
        s.lock();
        defer s.unlock();
        keepListed(s, key, l);
        break :listed l;
    };
    var out: std.ArrayList(p.PastConversation) = .empty;
    for (listed) |c| {
        const id = strAt(c, "sessionId") orelse continue;
        const in = strAt(c, "cwd") orelse continue;
        if (s.has(id) or !history_mod.inFolder(in, folder, subfolders)) continue;
        const title: ?[]const u8 = if (strAt(c, "title")) |t|
            (if (codex) history_mod.oneLine(arena, t) catch oom() else pure.clip(arena, t, 80))
        else
            null;
        const at: ?i64 = if (strAt(c, "updatedAt")) |t| pure.msOfIso(t) else null;
        out.append(arena, .{
            .agent = s.o.flavor.kind,
            .cwd = in,
            .last_activity_at = at orelse 0,
            .session_id = id,
            .title = title,
        }) catch oom();
    }
    return out.items;
}

/// The conversations the agent lists (session/list), of the folder `cwd` when it is given, else of every folder. A shared
/// process's agent (Flavor.shared) lists them in the process of `account`'s sessions; else in a process started in
/// `folder` for it, with the default account. In `arena`.
pub fn list(
    s: *AgySessions,
    arena: Allocator,
    folder: []const u8,
    cwd: ?[]const u8,
    account: ?[]const u8,
    why: *Why,
) Error![]const Value {
    const shared = s.o.flavor.shared;
    var starting: ?AgySessions.Starting = null;
    defer if (starting) |st| st.deinit();
    var own: ?*AcpRpc = null;
    defer if (own) |r| {
        // Closed also when the listing is given up on.
        r.close();
        r.unref();
    };
    const rpc: *AcpRpc = rpc: {
        if (shared) {
            const running = try s.process(arena, account, false, why);
            starting = running.starting;
            break :rpc running.starting.rpc;
        }
        const is_dir = if (Io.Dir.cwd().statFile(s.io, folder, .{})) |st| st.kind == .directory else |_| false;
        // Only listed, with the default account: no conversation goes on in it.
        const dir: []const u8 = if (is_dir) folder else "/";
        own = try s.o.vtable.start(s.o.ctx, arena, dir, false, null, "", .{ .ctx = s, .call = ignore }, why);
        break :rpc own.?;
    };
    if (!shared) {
        const answer = try rpc.request(arena, "initialize", pure.hello(arena, s.o.flavor, s.o.version), pure.OPEN_TIMEOUT);
        if (answer == .err) return why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, answer.err)});
    }
    var all: std.ArrayList(Value) = .empty;
    var cursor: ?[]const u8 = null;
    // A few pages at most.
    for (0..5) |_| {
        var params = if (cursor) |c| pure.obj(arena, .{ .cursor = c }) else json.empty_object;
        if (cwd) |c| pure.put(arena, &params, "cwd", pure.str(c));
        const answer = try rpc.request(arena, "session/list", params, pure.REQUEST_TIMEOUT);
        const got = switch (answer) {
            .ok => |v| v,
            .err => |e| return why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, e)}),
        };
        all.appendSlice(arena, pure.arrayAt(got, "sessions")) catch oom();
        cursor = strAt(got, "nextCursor");
        if (cursor == null) break;
    }
    return all.items;
}

fn ignore(_: *anyopaque, _: *AcpRpc, _: agy.Incoming) void {}

/// The conversation of that id in the listings kept (under the lock); in `arena`.
fn listedAs(s: *AgySessions, arena: Allocator, id: []const u8) ?Value {
    for (s.listed.values()) |l| for (l.list) |c| {
        if (eqOpt(strAt(c, "sessionId"), id)) return clone(arena, c) catch oom();
    };
    return null;
}

/// Opens a past conversation of the agent again (one of `history`'s) as a session: loads it, with what was said. One of a
/// folder `chat_folder` says is a chat's is opened again as a chat. `account`: the account it runs with, kept (null: the
/// default, not kept).
pub fn reopen(s: *AgySessions, arena: Allocator, id: []const u8, chat_folder: ChatFolder, account: ?[]const u8, why: *Why) Error![]const u8 {
    if (s.has(id)) {
        s.wake(id);
        return arena.dupe(u8, id) catch oom();
    }
    var found: ?Value = found: {
        s.lock();
        defer s.unlock();
        break :found listedAs(s, arena, id);
    };
    // Codex's: one the last listings do not have is looked for among all of its threads (the screen may ask for one
    // listed by Codex's app-server, or before a restart).
    if (found == null and s.o.flavor.as_codex) {
        var ignored: Why = .{};
        if (list(s, arena, "/", null, account, &ignored)) |all| {
            for (all) |c| if (eqOpt(strAt(c, "sessionId"), id)) {
                found = c;
                break;
            };
        } else |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        }
    }
    const conversation = found orelse return why.fail(arena, "{s}", .{history_mod.NO_RECORD});
    const cwd = strAt(conversation, "cwd") orelse "";
    const title = strAt(conversation, "title");
    // A conversation of a chat's folder comes back as a chat, never with every tool.
    const chat = cwd.len > 0 and chat_folder.call(chat_folder.ctx, cwd);
    const serial = serial: {
        s.lock();
        defer s.unlock();
        const serial = s.nextSerial();
        const one = Session.create(s.gpa, s.io, serial);
        const now = util.nowMs();
        one.saved.session_id = one.dupe(id);
        one.saved.profile = if (chat) chat_mod.wordOf(.chat) else null;
        one.saved.cwd = one.dupe(cwd);
        one.saved.name = if (title) |t| one.dupeOpt(dialogs.titleName(arena, t) catch oom()) else null;
        one.saved.title = one.dupeOpt(title);
        one.saved.auto_name = title == null;
        one.saved.launched_at = now;
        one.saved.last_activity_at = now;
        one.saved.account = one.dupeOpt(account);
        one.begin(s.o.flavor.kind);
        s.insert(one);
        break :serial serial;
    };
    s.ensure(arena, id, why) catch |e| {
        const gone: ?*Session = gone: {
            s.lock();
            defer s.unlock();
            break :gone if (s.session(id, serial) != null) s.take(id) else null;
        };
        if (gone) |one| one.destroy();
        s.changed();
        return e;
    };
    _ = try describe(s, id, serial);
    try save(s);
    s.changed();
    return arena.dupe(u8, id) catch oom();
}

/// The account a session runs with (as kept: null for the default when it is not). In `arena`.
pub fn accountOf(s: *AgySessions, arena: Allocator, id: []const u8) ?[]const u8 {
    s.lock();
    defer s.unlock();
    const one = s.get(id) orelse return null;
    return if (one.saved.account) |n| arena.dupe(u8, n) catch oom() else null;
}

/// Forks a session of Codex (as_codex) as a new one named `name` (session/fork, codex-acp's): at the end of its last turn
/// that ended (its end cursor, session-cursors.md), as Codex cuts whole turns. The copy starts with what Gasho kept of
/// the conversation up to there, and goes on in the process of `account` (else the session's), in its folder, with its
/// rule, its tools and its model; the session itself goes on as it was. The new id is in `arena`.
pub fn fork(s: *AgySessions, arena: Allocator, id: []const u8, name: []const u8, account: ?[]const u8, why: *Why) Error![]const u8 {
    const flavor = s.o.flavor;
    // What is taken of the session, in a session of its own (the copy).
    const copy = Session.create(s.gpa, s.io, 0);
    var inserted = false;
    defer if (!inserted) copy.destroy();
    var cursor: ?[]const u8 = null;
    var chat = false;
    var tools = agy.Tools{};
    var own: ?[]const u8 = null;
    var cwd: []const u8 = "";
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        // While a turn runs, up to the end of the last one that ended; else all of it.
        const working = one.turn != null or one.sending;
        const entries = one.saved.entries.items;
        const upto: usize = if (!working)
            entries.len
        else if (one.saved.end_at) |at|
            @min(at -| one.saved.dropped, entries.len)
        else upto: {
            var i = entries.len;
            while (i > 0) {
                i -= 1;
                if (pure.saidByPerson(entries[i])) break :upto i;
            }
            break :upto 0;
        };
        cwd = arena.dupe(u8, one.info.cwd) catch oom();
        chat = one.saved.profile != null;
        tools = one.saved.tools;
        own = if (one.saved.account) |n| arena.dupe(u8, n) catch oom() else null;
        cursor = if (one.saved.end_cursor) |c| arena.dupe(u8, c) catch oom() else null;
        copy.saved.switched = one.saved.switched;
        copy.saved.subtask = copy.copy(one.saved.subtask);
        for (entries[0..upto]) |e| copy.saved.entries.append(s.gpa, copy.copy(e)) catch oom();
        const cards = one.saved.cards.toJson(arena) catch oom();
        copy.saved.cards = cards_of.Cards.fromJson(s.gpa, cards) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Invalid => .{},
        };
        copy.saved.dropped = one.saved.dropped;
        copy.saved.dropped_said = one.saved.dropped_said;
        copy.saved.model = copy.dupeOpt(one.saved.model);
        copy.saved.level = copy.dupeOpt(one.saved.level);
        copy.saved.profile = copy.dupeOpt(one.saved.profile);
    }
    const with = account orelse own;
    // A chat's copy goes on as a chat, in the process of chats.
    const running = try s.process(arena, with, chat, why);
    var starting: ?AgySessions.Starting = running.starting;
    defer if (starting) |st| st.deinit();
    const rpc = running.starting.rpc.ref();
    defer rpc.unref();
    if (!pure.offers(running.caps, "fork")) return why.fail(arena, "この {s} は、会話をフォークできません。", .{flavor.name});
    // A copy of a chat is a chat too, without the rule; the screen tools as a session started now has them.
    if (!chat) tools = tools.again(s.o.vtable.mcpTools(s.o.ctx));
    const server_ = try s.server(arena, tools, null);
    tools = if (server_) |m| m.tools else .{};
    const instructions: []const u8 = if (chat) "" else s.o.vtable.instructions(s.o.ctx, arena, tools);
    var params = pure.obj(arena, .{ .sessionId = id, .cwd = cwd });
    var servers: json.Array = .empty;
    if (server_) |m| servers.append(arena, try m.acp(arena)) catch oom();
    pure.put(arena, &params, "mcpServers", .{ .array = servers });
    if (flavor.system_prompt and instructions.len > 0) {
        pure.put(arena, &params, "systemPrompt", pure.systemPrompt(arena, instructions));
    }
    if (cursor) |c| pure.put(arena, &params, "cursorId", pure.str(c));
    const answer = try rpc.request(arena, "session/fork", params, pure.OPEN_TIMEOUT);
    const forked = switch (answer) {
        .ok => |v| v,
        .err => |e| return why.fail(arena, "{s}", .{pure.messageOf(arena, flavor, e)}),
    };
    const new_id: []const u8 = new_id: {
        if (strAt(forked, "sessionId")) |x| if (x.len > 0) break :new_id x;
        return why.fail(arena, "{s} がセッションの ID を返しませんでした。", .{flavor.name});
    };
    if (server_) |m| if (m.key()) |key| if (s.o.screen_keys) |keys| keys.bind(key, new_id);
    const config: Value = forked.get("configOptions") orelse .null;
    var heard: std.ArrayList(agy.Heard) = .empty;
    var learnt = false;
    var serial: u64 = 0;
    {
        s.lock();
        defer s.unlock();
        heard = s.takeEarly(rpc, new_id);
        serial = s.nextSerial();
        const now = util.nowMs();
        copy.serial = serial;
        copy.saved.session_id = copy.dupe(new_id);
        copy.saved.cwd = copy.dupe(cwd);
        copy.saved.name = copy.dupe(name);
        copy.saved.launched_at = now;
        copy.saved.last_activity_at = now;
        copy.saved.tools = tools;
        copy.saved.account = copy.dupeOpt(with);
        copy.begin(flavor.kind);
        copy.applyConfig(config, false);
        if (rpc.open()) {
            copy.setRpc(rpc);
            copy.hibernated = false;
        }
        s.insert(copy);
        inserted = true;
        learnt = s.learnLocked(config, false);
    }
    // The copy has the process now.
    if (starting) |st| {
        starting = null;
        st.deinit();
    }
    if (learnt) s.modelsLearnt();
    s.hearKept(rpc, &heard);
    // On the model and at the level of the session, as it is opened again.
    var model: ?[]const u8 = null;
    var level: ?[]const u8 = null;
    {
        s.lock();
        defer s.unlock();
        if (s.session(new_id, serial)) |one| {
            model = if (one.saved.model) |m| arena.dupe(u8, m) catch oom() else null;
            level = if (one.saved.level) |l| arena.dupe(u8, l) catch oom() else null;
        }
    }
    const set = try s.switchTo(arena, new_id, serial, model, level, false);
    for ([_]?[]const u8{ set.model, set.level }) |x| if (x) |e| {
        log("could not set the fork {s} of {s}'s session {s} as it ran {s}", .{ new_id, flavor.name, id, e });
    };
    // A copy of a subtask is kept to what it was.
    var mode_why: Why = .{};
    s.setMode(arena, new_id, serial, &mode_why) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
        error.Failed => if (s.unkept(new_id)) {
            _ = try s.remove(arena, new_id);
            return why.fail(arena, "権限のモードを設定できませんでした：{s}", .{mode_why.text});
        },
    };
    _ = try describe(s, new_id, serial);
    try save(s);
    s.changed();
    log("forked {s}'s session {s} as {s}", .{ flavor.name, id, new_id });
    return arena.dupe(u8, new_id) catch oom();
}

// ---- the files -------------------------------------------------------------------------------------------------------

/// One write at a time, renamed over the file, so that an exit while writing leaves the last one.
pub fn save(s: *AgySessions) Io.Cancelable!void {
    try s.saving.lock(s.io);
    defer s.saving.unlock(s.io);
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const exiting = s.exiting.load(.seq_cst);
    var text: []const u8 = "";
    {
        s.lock();
        defer s.unlock();
        var entries: json.Array = .empty;
        for (s.sessions_.values()) |one| entries.append(a, one.toJson(a, exiting)) catch oom();
        // Written as it is while the lock is held: what it holds is the sessions'.
        text = json.stringifyAlloc(a, .{ .array = entries }) catch oom();
        for (s.sessions_.values()) |one| one.compactIfGrown();
    }
    try writeOver(s, a, s.o.file, text);
}

/// Keeps what is known of the agent's models (antigravity-models.json).
pub fn saveModels(s: *AgySessions) Io.Cancelable!void {
    try s.saving.lock(s.io);
    defer s.saving.unlock(s.io);
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var text: []const u8 = "";
    {
        s.lock();
        defer s.unlock();
        var models: json.Array = .empty;
        for (s.known) |m| {
            var o = pure.obj(a, .{ .id = m.id, .name = m.name });
            if (m.levels) |l| pure.put(a, &o, "levels", pure.obj(a, l));
            if (m.default_level) |l| pure.put(a, &o, "defaultLevel", pure.str(l));
            models.append(a, o) catch oom();
        }
        text = json.stringifyAlloc(a, .{ .array = models }) catch oom();
    }
    try writeOver(s, a, s.modelsFile(a), text);
}

/// Writes a file of gasho-daemon's (only its user reads it): renamed over the file, so that an exit while writing leaves
/// the last one.
fn writeOver(s: *AgySessions, a: Allocator, file: []const u8, text: []const u8) Io.Cancelable!void {
    const tmp = pure.fmt(a, "{s}.tmp", .{file});
    fs.write(s.io, tmp, text, .{ .mode = 0o600 }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("could not save {s} {s}", .{ file, osError(a, e) catch oom() }),
    };
    fs.rename(s.io, tmp, file) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("could not save {s} {s}", .{ file, osError(a, e) catch oom() }),
    };
}
