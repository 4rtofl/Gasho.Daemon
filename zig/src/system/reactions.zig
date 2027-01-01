// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The Reactions (daemon/reactions.rs; 4rtofl/Gasho.Epic#823): the screens' name for the automations. A screen makes one
//! as a draft with a name and an emoji (automation.create), renames it (automation.edit), removes it
//! (automation.remove), runs it now (automation.run), and talks with it in its conversation: a session of Claude Code
//! that gasho-daemon starts in the automation's own empty folder (reactions/<id>), told by its rule to change that
//! automation only, with the skill manage-gasho-automations. Nothing starts a conversation's session by itself:
//! automation.create does, and automation.chat when a screen opens one that has none (or whose session is gone).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const osError = @import("../base/why.zig").osError;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hubs = @import("../core/hub.zig");
const asleep = @import("../session/asleep.zig");
const launch = @import("../session/launch.zig");
const transcript = @import("../session/transcript.zig");
const managed_zig = @import("../session/managed.zig");
const automations = @import("automations.zig");
const run = @import("automations_run.zig");
const area = @import("automations_area.zig");

const Automation = automations.Automation;
const Event = automations.Event;
const CommandResult = protocol.CommandResult;
const Error = run.Error;

pub const DRAFT_NOT_RUN = "作りかけの Reaction は、いつ何をするかが決まるまで動かせません。会話で決めてください。";
pub const WORKTREE_NOT_RUN = "PR のブランチの worktree で動く Reaction は、動かす PR が決まらないので、今すぐ動かせません。";
pub const STOPPED_NOT_RUN = "止まったセッションのフォルダーで動く Reaction は、止まったセッションが決まらないので、今すぐ動かせません。";
pub const NO_SUCH_REACTION = "その Reaction はありません。";

/// The rule a Reaction's conversation is given (appended to the system prompt; session_args::reaction_args): which
/// automation it changes, and how.
pub fn reactionRuleText(a: Allocator, id: []const u8, name: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a,
        \\この会話は、Gasho の Reaction（gasho-daemon の自動処理）の 1 つ、ID {[id]s} の会話である（今の名前は「{[name]s}」。名前と絵文字は画面からも変わる）。利用者はこの会話で、この Reaction がいつ（GitHub の出来事・決まった時刻・ほかのセッションが止まったとき）、どのフォルダーで、何を送るかを決め、直す。
        \\- 決める・直す・止める・再開するときは、スキル gasho:manage-gasho-automations に従い、この Reaction だけを `gasho-daemon automation edit {[id]s} …`（止めるのは `gasho-daemon automation pause {[id]s}`、再開は `gasho-daemon automation resume {[id]s}`）で直す。ほかの自動処理は作らず、直さず、消さない（`automation add` と `automation remove` は使わない。Reaction を消すのは画面のごみ箱から）。
        \\- コマンドは `gasho-daemon automation …` の形のまま実行する（前に変数やパスを付けない。この形は許可を聞かずに動く）。
        \\- 今の決めは `gasho-daemon automation list` の id が {[id]s} のもの、動いた記録は `gasho-daemon automation runs {[id]s}` で読める。作りかけ（"draft": true）のあいだは、いつ何をするかが決まっていない。`--on`・`--worktree` か `--cwd`・`--prompt` をまとめて渡すと、作りかけでなくなり有効になる。
        \\- 頼まれた文で出来事・条件・フォルダー・送る文が決まるなら、確かめを挟まずに直し、決めたこと（出来事・条件・フォルダー・送る文）を表にして返す。決まらないところがあれば、直す前に聞く。
        \\- Reaction が動いた結果（起動したセッションの最後の返答）は、Gasho の画面がこの会話に投稿として並べる。この会話から動かすのではない。
    , .{ .id = id, .name = name });
}

/// Whether a folder's name can be an automation's id: letters, digits and "-".
fn isId(s: []const u8) bool {
    if (s.len == 0 or s.len > 100) return false;
    for (s) |b| if (!std.ascii.isAlphanumeric(b) and b != '-') return false;
    return true;
}

/// The automation whose conversation's folder `dir` is (reactions/<id>, or one kept where they were before), whether or
/// not the automation is there.
pub fn reactionOfFolder(d: *Daemon, a: Allocator, dir_in: []const u8) Allocator.Error!?[]const u8 {
    const dir = try util.resolve(a, dir_in);
    const parent = std.fs.path.dirname(dir) orelse return null;
    const inside = struct {
        fn f(dd: *Daemon, al: Allocator, root: []const u8, p: []const u8) Allocator.Error!bool {
            if (std.mem.eql(u8, p, try util.resolve(al, root))) return true;
            const real = fs.canonicalize(al, dd.io, root) catch return false;
            return std.mem.eql(u8, p, real);
        }
    }.f;
    const id = std.fs.path.basename(dir);
    if ((try inside(d, a, d.cfg.reactions_dir, parent) or try inside(d, a, try d.cfg.oldReactionsDir(a), parent)) and isId(id)) return id;
    return null;
}

/// The name of the automation `id`, there or being made.
fn nameOfId(d: *Daemon, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    if (run.lockStore(d)) |x| {
        defer x.release();
        if (x.s.byId(id)) |v| return try a.dupe(u8, v.name);
    }
    const st = &d.system.automations;
    st.making_mutex.lockUncancelable(d.io);
    defer st.making_mutex.unlock(d.io);
    return if (st.making.get(id)) |n| try a.dupe(u8, n) else null;
}

/// The rule of the conversation in `dir`, when it is the folder of an automation that is there (or being made).
pub fn reactionRule(d: *Daemon, a: Allocator, dir: []const u8) Allocator.Error!?[]const u8 {
    const id = try reactionOfFolder(d, a, dir) orelse return null;
    const name = try nameOfId(d, a, id) orelse return null;
    return try reactionRuleText(a, id, name);
}

/// The ids of the automations there are, and of those being made (automation.create).
pub fn automationIds(d: *Daemon, a: Allocator) Allocator.Error![]const []const u8 {
    var ids: std.ArrayList([]const u8) = .empty;
    if (run.lockStore(d)) |x| {
        defer x.release();
        for (x.s.automations.items) |h| try ids.append(a, try a.dupe(u8, h.v.id));
    }
    const st = &d.system.automations;
    st.making_mutex.lockUncancelable(d.io);
    defer st.making_mutex.unlock(d.io);
    for (st.making.keys()) |k| try ids.append(a, try a.dupe(u8, k));
    return ids.items;
}

/// Whether the session of `m` in `cwd` is the conversation of one of `ids` (SessionInfo.automationId).
pub fn conversationOf(d: *Daemon, a: Allocator, ids: []const []const u8, cwd: []const u8) Allocator.Error!?[]const u8 {
    const id = try reactionOfFolder(d, a, cwd) orelse return null;
    for (ids) |x| if (std.mem.eql(u8, x, id)) return id;
    return null;
}

const Kept = struct { session_id: []const u8, cwd: []const u8, launched_at: i64, previous: []const []const u8 };

fn keptSessions(d: *Daemon, a: Allocator) Allocator.Error![]const Kept {
    const l = run.launchedOf(d) orelse return &.{};
    var out: std.ArrayList(Kept) = .empty;
    l.lock();
    defer l.unlock();
    for (try l.managed.all(a)) |m| {
        try out.append(a, .{ .session_id = m.session_id, .cwd = m.cwd, .launched_at = m.launched_at, .previous = m.previous_ids orelse &.{} });
    }
    return out.items;
}

/// The sessions started from Gasho in the folder of the automation `id`, the latest started last.
fn sessionsOfReaction(d: *Daemon, a: Allocator, id: []const u8) Allocator.Error![]const []const u8 {
    var found: std.ArrayList(Kept) = .empty;
    for (try keptSessions(d, a)) |m| {
        const of = try reactionOfFolder(d, a, m.cwd) orelse continue;
        if (std.mem.eql(u8, of, id)) try found.append(a, m);
    }
    std.mem.sort(Kept, found.items, {}, struct {
        fn lt(_: void, x: Kept, y: Kept) bool {
            if (x.launched_at != y.launched_at) return x.launched_at < y.launched_at;
            return std.mem.lessThan(u8, x.session_id, y.session_id);
        }
    }.lt);
    const out = try a.alloc([]const u8, found.items.len);
    for (found.items, out) |m, *o| o.* = m.session_id;
    return out;
}

fn containsId(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

/// An automation's chatSessionId follows its conversation: to its id now after /clear, or to a session opened again in
/// its folder once the one it named is gone. Saved when it changes.
pub fn followChatIds(d: *Daemon) void {
    follow(d) catch |e| log("a task failed: {t}", .{e});
}

fn follow(d: *Daemon) Allocator.Error!void {
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const Mine = struct { of: []const u8, k: Kept };
    var sessions: std.ArrayList(Mine) = .empty;
    for (try keptSessions(d, a)) |m| {
        const id = try reactionOfFolder(d, a, m.cwd) orelse continue;
        try sessions.append(a, .{ .of = id, .k = m });
    }
    if (sessions.items.len == 0) return;
    const x = run.lockStore(d) orelse return;
    defer x.release();
    var changed = false;
    var i: usize = 0;
    while (i < x.s.automations.items.len) : (i += 1) {
        var v = x.s.automations.items[i].v;
        const chat = v.chat_session_id orelse continue;
        var mine: std.ArrayList(Kept) = .empty;
        for (sessions.items) |s| if (std.mem.eql(u8, s.of, v.id)) try mine.append(a, s.k);
        var there = false;
        for (mine.items) |m| {
            if (std.mem.eql(u8, m.session_id, chat)) there = true;
        }
        if (there) continue;
        var now: ?[]const u8 = null;
        for (mine.items) |m| if (containsId(m.previous, chat)) {
            now = m.session_id;
            break;
        };
        if (now == null and mine.items.len > 0) now = mine.items[mine.items.len - 1].session_id;
        const n = now orelse continue;
        log("automation {s}: its conversation is the session {s} now", .{ v.name, n });
        v.chat_session_id = n;
        try x.s.replace(i, v);
        changed = true;
    }
    if (changed) x.s.saveAutomations();
}

// ---- the Gasho server (canReactions) -----------------------------------------------------------------------------

/// Answers automation.create, .edit, .remove, .run and .chat (each on a task of its own); takes `in`. False: not one
/// of these.
pub fn onMessage(d: *Daemon, in: *hubs.Incoming) bool {
    switch (in.msg) {
        .@"automation.create", .@"automation.edit", .@"automation.remove", .@"automation.run", .@"automation.chat" => {},
        else => return false,
    }
    d.tasks.concurrent(d.io, answer, .{ d, in }) catch |e| {
        log("a task failed: {t}", .{e});
        in.deinit();
    };
    return true;
}

fn answer(d: *Daemon, in: *hubs.Incoming) Io.Cancelable!void {
    defer in.deinit();
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const request_id: []const u8, const result = switch (in.msg) {
        .@"automation.create" => |m| .{ m.request_id, createReaction(d, a, m.name, m.emoji) },
        .@"automation.edit" => |m| .{ m.request_id, editReaction(d, a, m.id, m.name, m.emoji) },
        .@"automation.remove" => |m| .{ m.request_id, removeOf(d, a, m.id) },
        .@"automation.run" => |m| .{ m.request_id, runReaction(d, a, m.id) },
        .@"automation.chat" => |m| .{ m.request_id, reactionChat(d, a, m.id) },
        else => unreachable,
    };
    const r = result catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("a task failed: {t}", .{e}),
    };
    d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = r } });
}

fn fail(why: []const u8) CommandResult {
    return .{ .ok = false, .@"error" = why };
}

fn removeOf(d: *Daemon, a: Allocator, id: []const u8) Error!CommandResult {
    const there = there: {
        const x = run.lockStore(d) orelse break :there false;
        defer x.release();
        break :there x.s.indexById(id) != null;
    };
    if (!there) return fail(NO_SUCH_REACTION);
    return switch (try removeAutomation(d, a, id)) {
        .ok => .{ .ok = true },
        .err => |e| fail(e),
    };
}

fn taken(d: *Daemon, name: []const u8) bool {
    if (run.lockStore(d)) |x| {
        defer x.release();
        for (x.s.automations.items) |h| if (std.mem.eql(u8, h.v.name, name)) return true;
    }
    const st = &d.system.automations;
    st.making_mutex.lockUncancelable(d.io);
    defer st.making_mutex.unlock(d.io);
    for (st.making.values()) |v| if (std.mem.eql(u8, v, name)) return true;
    return false;
}

/// Makes a draft automation named `name` with `emoji`, and starts the session of its conversation: nothing is kept when
/// that does not start.
fn createReaction(d: *Daemon, a: Allocator, name: []const u8, emoji: ?[]const u8) Error!CommandResult {
    if (try automations.checkName(a, name)) |why| return fail(why);
    if (emoji) |e| if (automations.checkEmoji(e)) |why| return fail(why);
    const st = &d.system.automations;
    try st.chatting.lock(d.io);
    defer st.chatting.unlock(d.io);
    if (taken(d, name)) return fail(try std.fmt.allocPrint(a, "同じ名前の Reaction があります：{s}", .{name}));
    const ids = try automationIds(d, a);
    var id = try managed_zig.randomHex(a, d.io, 4);
    while (containsId(ids, id)) id = try managed_zig.randomHex(a, d.io, 4);
    // Its session's rule names it while it starts (reactionRule).
    try st.addMaking(d, id, name);
    const started = startChat(d, a, id, name, null);
    st.removeMaking(d, id);
    const session_id = switch (try started) {
        .ok => |s| s,
        .err => |why| {
            log("automation {s}: its conversation did not start ({s}); nothing was made", .{ name, why });
            const dir = try std.fs.path.join(a, &.{ d.cfg.reactions_dir, id });
            Io.Dir.cwd().deleteTree(d.io, dir) catch {};
            return fail(why);
        },
    };
    const now = util.nowMs();
    const v: Automation = .{
        .id = id,
        .name = name,
        .emoji = emoji,
        .draft = true,
        .enabled = false,
        .created_at = now,
        .active_since = now,
        .chat_session_id = session_id,
    };
    {
        const x = run.lockStore(d) orelse return fail(NO_SUCH_REACTION);
        defer x.release();
        try x.s.append(v);
        x.s.saveAutomations();
    }
    log("automation {s} made as a draft, its conversation the session {s}", .{ name, session_id });
    run.emitAutomations(d);
    emitSessions(d);
    return .{ .ok = true, .automation_id = id, .session_id = session_id };
}

fn emitSessions(d: *Daemon) void {
    if (d.session.central) |c| c.emitSessions();
}

/// Renames an automation and changes its emoji (`.some(null)` takes it away); its definition stays.
fn editReaction(d: *Daemon, a: Allocator, id: []const u8, name: ?[]const u8, emoji: ??[]const u8) Error!CommandResult {
    if (name) |n| if (try automations.checkName(a, n)) |why| return fail(why);
    if (emoji) |e| if (e) |x| if (automations.checkEmoji(x)) |why| return fail(why);
    {
        const x = run.lockStore(d) orelse return fail(NO_SUCH_REACTION);
        defer x.release();
        const i = x.s.indexById(id) orelse return fail(NO_SUCH_REACTION);
        if (name) |n| for (x.s.automations.items, 0..) |h, j| {
            if (j != i and std.mem.eql(u8, h.v.name, n)) return fail(try std.fmt.allocPrint(a, "同じ名前の Reaction があります：{s}", .{n}));
        };
        var v = x.s.automations.items[i].v;
        if (name) |n| v.name = n;
        if (emoji) |e| v.emoji = e;
        try x.s.replace(i, v);
        log("automation {s} renamed or given another emoji", .{x.s.automations.items[i].v.name});
        x.s.saveAutomations();
    }
    run.emitAutomations(d);
    return .{ .ok = true };
}

pub const Removed = union(enum) { ok: Automation, err: []const u8 };

/// Removes the automation `id` (or of that name), and the sessions of its conversation with its folder. Its runs stay.
pub fn removeAutomation(d: *Daemon, a: Allocator, id: []const u8) Error!Removed {
    const v = removed: {
        const x = run.lockStore(d) orelse return .{ .err = run.NO_SUCH };
        defer x.release();
        const i = x.s.find(id) orelse return .{ .err = run.NO_SUCH };
        const copy = try clone(a, x.s.automations.items[i].v);
        x.s.removeAt(i);
        x.s.saveAutomations();
        break :removed copy;
    };
    log("automation {s} removed", .{v.name});
    run.emitAutomations(d);
    var sessions: std.ArrayList([]const u8) = .empty;
    try sessions.appendSlice(a, try sessionsOfReaction(d, a, v.id));
    if (v.chat_session_id) |chat| {
        if (!containsId(sessions.items, chat) and try run.record(d, a, chat) != null) try sessions.append(a, chat);
    }
    for (sessions.items) |s| try removeChatSession(d, a, s);
    for ([_][]const u8{ d.cfg.reactions_dir, try d.cfg.oldReactionsDir(a) }) |root| {
        const folder = try std.fs.path.join(a, &.{ root, v.id });
        const stat = Io.Dir.cwd().statFile(d.io, folder, .{}) catch continue;
        if (stat.kind != .directory) continue;
        Io.Dir.cwd().deleteTree(d.io, folder) catch |e| log("could not remove {s}: {s}", .{ folder, try osError(a, e) });
    }
    return .{ .ok = v };
}

/// Removes a session of a conversation from Gasho, ending its Claude Code (session.remove).
fn removeChatSession(d: *Daemon, a: Allocator, session_id: []const u8) Error!void {
    if (d.system.automations.chats) |rec| return rec.removed.append(rec.arena.allocator(), try rec.arena.allocator().dupe(u8, session_id));
    const l = run.launchedOf(d) orelse return;
    const r = launch.remove(l, a, session_id) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("a task failed: {t}", .{e}),
    };
    if (!r.ok) log("could not remove the session {s} of a Reaction's conversation: {s}", .{ session_id, r.@"error" orelse "" });
}

/// Runs an automation now, as an event of the kind "manual": also a paused one, not a draft, nor one whose folder is a
/// pull request's worktree.
fn runReaction(d: *Daemon, a: Allocator, id: []const u8) Error!CommandResult {
    const v = found: {
        const x = run.lockStore(d) orelse return fail(NO_SUCH_REACTION);
        defer x.release();
        const p = x.s.byId(id) orelse return fail(NO_SUCH_REACTION);
        break :found try clone(a, p.*);
    };
    const def = automations.definition(v) orelse return fail(DRAFT_NOT_RUN);
    if (def.folder == .worktree) return fail(if (automations.ofSessions(def.trigger)) STOPPED_NOT_RUN else WORKTREE_NOT_RUN);
    const now = util.nowMs();
    const event: Event = .{ .key = try std.fmt.allocPrint(a, "manual:{d}", .{now}), .kind = .manual, .at = now };
    log("automation {s} run from a screen", .{v.name});
    const r = try run.startRun(d, a, v, event);
    return if (r.session_id) |s| .{ .ok = true, .session_id = s, .warning = r.@"error" } else fail(r.@"error" orelse "起動できませんでした。");
}

/// The session of an automation's conversation: the one it has (by its id now), else one opened again in its folder,
/// else its conversation opened again (when Claude Code has its transcript), else a new one.
fn reactionChat(d: *Daemon, a: Allocator, id: []const u8) Error!CommandResult {
    const st = &d.system.automations;
    try st.chatting.lock(d.io);
    defer st.chatting.unlock(d.io);
    followChatIds(d);
    const v = found: {
        const x = run.lockStore(d) orelse return fail(NO_SUCH_REACTION);
        defer x.release();
        const p = x.s.byId(id) orelse return fail(NO_SUCH_REACTION);
        break :found try clone(a, p.*);
    };
    var there: ?[]const u8 = null;
    if (v.chat_session_id) |chat| if (try run.record(d, a, chat)) |m| {
        there = m.session_id;
    };
    if (there == null) {
        const list = try sessionsOfReaction(d, a, id);
        if (list.len > 0) there = list[list.len - 1];
    }
    if (there) |s| {
        try setChatSession(d, id, s);
        return .{ .ok = true, .session_id = s };
    }
    var resume_from: ?[]const u8 = null;
    if (v.chat_session_id) |old| {
        const t = transcript.findTranscript(a, d.io, d.cfg.claude_dir, old) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
        };
        if (t != null) resume_from = old;
    }
    switch (try startChat(d, a, id, v.name, resume_from)) {
        .ok => |session_id| {
            log("automation {s}: its conversation {s} as the session {s}", .{ v.name, if (resume_from != null) "opened again" else "started", session_id });
            try setChatSession(d, id, session_id);
            emitSessions(d);
            return .{ .ok = true, .session_id = session_id };
        },
        .err => |why| return fail(why),
    }
}

/// Notes the session of an automation's conversation, saved and told when it changes.
fn setChatSession(d: *Daemon, id: []const u8, session_id: []const u8) Allocator.Error!void {
    const changed = changed: {
        const x = run.lockStore(d) orelse break :changed false;
        defer x.release();
        const i = x.s.indexById(id) orelse break :changed false;
        var v = x.s.automations.items[i].v;
        if (v.chat_session_id != null and std.mem.eql(u8, v.chat_session_id.?, session_id)) break :changed false;
        v.chat_session_id = session_id;
        try x.s.replace(i, v);
        x.s.saveAutomations();
        break :changed true;
    };
    if (changed) run.emitAutomations(d);
}

const StartedChat = union(enum) { ok: []const u8, err: []const u8 };

/// Starts the session of the conversation of the automation `id` in its folder (made when it is not there), named
/// `name`, or opens the conversation `resume_from` again there. The folder is the automation's own and empty: Claude
/// Code's question whether to trust it is answered.
fn startChat(d: *Daemon, a: Allocator, id: []const u8, name: []const u8, resume_from: ?[]const u8) Error!StartedChat {
    const dir = try std.fs.path.join(a, &.{ d.cfg.reactions_dir, id });
    if (try makeFolders(d, a, id, dir, resume_from)) |why| return .{ .err = why };
    if (d.system.automations.chats) |rec| return .{ .ok = try rec.standIn(d, a, dir, name, resume_from) };
    const l = run.launchedOf(d) orelse return .{ .err = "会話のセッションを起動できませんでした。" };
    if (resume_from) |old| {
        const r = asleep.@"resume"(l, a, old, null) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => {
                log("a task failed: {t}", .{e});
                return .{ .err = "会話を開き直せませんでした。" };
            },
        };
        if (r.ok) if (r.session_id) |s| return .{ .ok = s };
        return .{ .err = r.@"error" orelse "会話を開き直せませんでした。" };
    }
    const req = try json.from(a, .{ .op = "session.launch", .cwd = dir, .name = name, .trust = true });
    const r = try run.sessionControl(d, a, "session.launch", req) orelse return .{ .err = "会話のセッションを起動できませんでした。" };
    if (util.strOf(r.get("sessionId"))) |s| if (json.Value.asBool(r.get("ok")) == true) return .{ .ok = s };
    return .{ .err = util.strOf(r.get("error")) orelse "会話のセッションを起動できませんでした。" };
}

/// Makes the folder of the conversation; a new conversation takes the folder kept where they were before with it.
fn makeFolders(d: *Daemon, a: Allocator, id: []const u8, dir: []const u8, resume_from: ?[]const u8) Error!?[]const u8 {
    if (try makeFolder(d, a, d.cfg.reactions_dir)) |w| return w;
    const old = try std.fs.path.join(a, &.{ try d.cfg.oldReactionsDir(a), id });
    if (resume_from == null and !std.mem.eql(u8, old, dir) and isDir(d.io, old)) {
        if (fs.rename(d.io, old, dir)) {
            log("moved {s} to {s}", .{ old, dir });
        } else |e| log("could not move {s} to {s}: {s}", .{ old, dir, try osError(a, e) });
    }
    return makeFolder(d, a, dir);
}

fn makeFolder(d: *Daemon, a: Allocator, path: []const u8) Allocator.Error!?[]const u8 {
    fs.makeDirs(d.io, path, 0o700) catch |e| return try std.fmt.allocPrint(a, "会話のフォルダーを作れませんでした（{s}）：{s}", .{ path, try osError(a, e) });
    return null;
}

fn isDir(io: Io, p: []const u8) bool {
    const s = Io.Dir.cwd().statFile(io, p, .{}) catch return false;
    return s.kind == .directory;
}
