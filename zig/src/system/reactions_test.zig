// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/reactions/tests.rs: the Reactions' messages and conversations, with the start of a session (State.started)
//! and of a conversation's session (State.chats) recorded in their place.

const std = @import("std");
const t = std.testing;
const Io = std.Io;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const state_mod = @import("../session/state.zig");
const launch = @import("../session/launch.zig");
const session_args = @import("../session/session_args.zig");
const am = @import("automations.zig");
const run = @import("automations_run.zig");
const reactions = @import("reactions.zig");
const world = @import("automations_world.zig");

const io = t.io;
const World = world.World;
const at = world.at;
const text = world.text;
const ok = world.ok;

/// A world whose conversations' sessions are recorded in place of starting, with their folders as the Rust tests have
/// them (apart from where they were before).
fn setUp(w: *World, stand_in: bool) !void {
    try w.init();
    try w.setReactionsDir("data/reactions");
    if (stand_in) w.d().system.automations.chats = &w.chats;
}

const Answer = struct {
    result: json.Value,
    /// What was sent before it.
    seen: []const json.Value,
};

/// What the daemon sent, until its answer to `request_id` (waited for a while).
fn answerTo(w: *World, request_id: []const u8) !Answer {
    var seen: std.ArrayList(json.Value) = .empty;
    for (0..500) |_| {
        try w.t.drain();
        while (w.t.inbox.items.len > 0) {
            const m = w.t.inbox.orderedRemove(0);
            if (std.mem.eql(u8, text(m, "type"), "command.result") and std.mem.eql(u8, text(m, "requestId"), request_id))
                return .{ .result = at(m, "result"), .seen = seen.items };
            try seen.append(w.al(), m);
        }
        try io.sleep(.fromMilliseconds(10), .awake);
    }
    return error.NoAnswer;
}

fn drain(w: *World) ![]const json.Value {
    try w.t.drain();
    const seen = try w.al().dupe(json.Value, w.t.inbox.items);
    w.t.inbox.clearRetainingCapacity();
    return seen;
}

fn last(seen: []const json.Value, kind: []const u8) json.Value {
    var i = seen.len;
    while (i > 0) {
        i -= 1;
        if (std.mem.eql(u8, text(seen[i], "type"), kind)) return seen[i];
    }
    return .null;
}

/// A message of the Gasho server's (`source`: its JSON), and its answer.
fn ask(w: *World, source: []const u8) !Answer {
    const m = try w.parse(source);
    try w.t.fromHub(m);
    return answerTo(w, text(m, "requestId"));
}

fn asked(w: *World, kind: []const u8, request_id: []const u8, id: []const u8) !Answer {
    return ask(w, w.fmt("{{\"type\":\"{s}\",\"requestId\":\"{s}\",\"id\":\"{s}\"}}", .{ kind, request_id, id }));
}

const Made = struct { id: []const u8, session: []const u8 };

/// Makes a draft from a screen (automation.create).
fn create(w: *World, name: []const u8, emoji: ?[]const u8) !Made {
    const e = if (emoji) |x| w.fmt(",\"emoji\":\"{s}\"", .{x}) else "";
    const r = (try ask(w, w.fmt("{{\"type\":\"automation.create\",\"requestId\":\"create {s}\",\"name\":\"{s}\"{s}}}", .{ name, name, e }))).result;
    try t.expect(ok(r));
    return .{ .id = text(r, "automationId"), .session = text(r, "sessionId") };
}

/// The automation `id` as it is listed; null when it is not there.
fn listed(w: *World, id: []const u8) json.Value {
    const x = w.store();
    defer x.release();
    const v = x.s.byId(id) orelse return .null;
    return protocol.toJson(w.al(), @import("../base/clone.zig").clone(w.al(), v.*) catch unreachable) catch unreachable;
}

/// A session started from Gasho in `cwd`, as managed.json keeps it.
fn addManaged(w: *World, id: []const u8, cwd: []const u8, before: []const []const u8) !void {
    const l = w.d().session.launched.?;
    l.lock();
    defer l.unlock();
    var m: @import("../session/managed.zig").ManagedSession = .init(id, w.fmt("t-{s}", .{id}), 1, cwd, "chat");
    if (before.len > 0) m.previous_ids = before;
    try l.managed.add(m);
}

fn removeManaged(w: *World, id: []const u8) void {
    const l = w.d().session.launched.?;
    l.lock();
    defer l.unlock();
    l.managed.remove(id);
}

fn reactionFolder(w: *World, id: []const u8) []const u8 {
    return w.fmt("{s}/data/reactions/{s}", .{ w.t.dir, id });
}

fn schedule(w: *World, prompt: []const u8) []const u8 {
    return w.fmt("{{\"name\":\"朝のまとめ\",\"trigger\":{{\"type\":\"schedule\",\"at\":\"09:00\"}},\"folder\":{{\"type\":\"path\",\"path\":\"{s}\"}},\"prompt\":\"{s}\"}}", .{ w.t.dir, prompt });
}

fn isThere(path: []const u8) bool {
    _ = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    return true;
}

/// Claude Code's transcript of `id`.
fn kept(w: *World, id: []const u8) !void {
    const projects = w.fmt("{s}/claude/projects/-x", .{w.t.dir});
    try fs.makeDirs(io, projects, 0o700);
    try w.t.write(w.fmt("{s}/{s}.jsonl", .{ projects, id }), "{}\n");
}

test "create makes a draft with its conversation and tells them" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const a = try ask(&w, "{\"type\":\"automation.create\",\"requestId\":\"c\",\"name\":\"朝のまとめ\",\"emoji\":\"☀️\"}");
    try t.expect(ok(a.result));
    const id = text(a.result, "automationId");
    try t.expectEqualStrings("chat1", text(a.result, "sessionId"));
    // Told before the answer, so that a screen opens it at once.
    const told = at(last(a.seen, "automations"), "automations.0");
    try t.expectEqualStrings(id, text(told, "id"));
    try t.expectEqualStrings("朝のまとめ", text(told, "name"));
    try t.expectEqualStrings("☀️", text(told, "emoji"));
    try t.expectEqual(true, json.Value.asBool(told.get("draft")).?);
    try t.expectEqual(false, json.Value.asBool(told.get("enabled")).?);
    try t.expectEqualStrings("chat1", text(told, "chatSessionId"));
    for ([_][]const u8{ "trigger", "folder", "prompt" }) |absent| try t.expect(told.get(absent) == null);
    // Its conversation runs in its own folder, named after it, and is told which automation it changes.
    const folder = reactionFolder(&w, id);
    try t.expect(isThere(folder));
    try t.expectEqual(1, w.chats.list.items.len);
    try t.expectEqualStrings(folder, w.chats.list.items[0].dir);
    try t.expectEqualStrings("朝のまとめ", w.chats.list.items[0].name);
    try t.expectEqual(null, w.chats.list.items[0].resume_from);
    const rule = (try reactions.reactionRule(w.d(), w.al(), folder)).?;
    try t.expect(std.mem.find(u8, rule, w.fmt("gasho-daemon automation edit {s}", .{id})) != null);
    try t.expect(std.mem.find(u8, rule, "朝のまとめ") != null and std.mem.find(u8, rule, "gasho:manage-gasho-automations") != null);
    try t.expectEqual(null, try reactions.reactionRule(w.d(), w.al(), reactionFolder(&w, "zzzz")));
    try t.expectEqual(null, try reactions.reactionRule(w.d(), w.al(), w.t.dir));
    const args = try session_args.reactionArgs(w.al(), null, null, rule);
    var allowed = false;
    var prompts: usize = 0;
    for (args) |x| {
        if (std.mem.eql(u8, x, "--allowedTools=Bash(gasho-daemon automation:*),Skill")) allowed = true;
        if (std.mem.eql(u8, x, "--append-system-prompt")) prompts += 1;
    }
    try t.expect(allowed);
    try t.expectEqual(1, prompts);
    // Saved: it is there after a restart.
    {
        var again = try am.Store.load(t.allocator, io, w.d().cfg.automationsStateDir());
        defer again.deinit();
        try t.expectEqual(true, again.automations.items[0].v.draft.?);
    }

    // The same name, a wrong emoji, a wrong name: refused, and nothing is started.
    for ([_][2][]const u8{ .{ "朝のまとめ", "" }, .{ "夜", "ab" }, .{ " 夜", "" }, .{ "", "" } }) |c| {
        const e = if (c[1].len > 0) w.fmt(",\"emoji\":\"{s}\"", .{c[1]}) else "";
        const r = (try ask(&w, w.fmt("{{\"type\":\"automation.create\",\"requestId\":\"c2\",\"name\":\"{s}\"{s}}}", .{ c[0], e }))).result;
        try t.expect(!ok(r));
        try t.expect(util.strOf(r.get("error")) != null);
    }
    try t.expectEqual(1, w.chats.list.items.len);
    const x = w.store();
    defer x.release();
    try t.expectEqual(1, x.s.automations.items.len);
}

test "nothing is made when its conversation does not start" {
    var w: World = undefined;
    // No stand-in: the session cannot start here (no terminal).
    try setUp(&w, false);
    defer w.deinit();
    const r = (try ask(&w, "{\"type\":\"automation.create\",\"requestId\":\"c\",\"name\":\"x\"}")).result;
    try t.expect(!ok(r));
    {
        const x = w.store();
        defer x.release();
        try t.expectEqual(0, x.s.automations.items.len);
    }
    var dir = Io.Dir.cwd().openDir(io, w.fmt("{s}/data/reactions", .{w.t.dir}), .{ .iterate = true }) catch return;
    defer dir.close(io);
    var it = dir.iterate();
    try t.expectEqual(null, try it.next(io));
}

fn turnEnded(w: *World, session: []const u8, reply: []const u8) !void {
    run.turnEnded(w.d(), session, try w.parse(w.fmt("{{\"last_assistant_message\":\"{s}\"}}", .{reply})));
}

test "its conversation defines the draft, and a run keeps the reply" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const id = (try create(&w, "朝のまとめ", "☀️")).id;
    // A draft can neither be resumed nor run.
    var r = (try ask(&w, w.fmt("{{\"type\":\"automation.set\",\"requestId\":\"s\",\"id\":\"{s}\",\"enabled\":true}}", .{id}))).result;
    try t.expect(!ok(r));
    r = (try asked(&w, "automation.run", "r", id)).result;
    try t.expect(!ok(r));
    try t.expectEqualStrings(reactions.DRAFT_NOT_RUN, text(r, "error"));

    // Its conversation: `gasho-daemon automation edit <id> --on schedule --at 09:00 --cwd … --prompt /cur`.
    r = try w.control("automation.update", w.fmt("{{\"id\":\"{s}\",\"automation\":{s}}}", .{ id, schedule(&w, "/cur") }));
    try t.expect(ok(r));
    try t.expect(r.get("automation").?.get("draft") == null);
    try t.expectEqual(true, json.Value.asBool(at(r, "automation.enabled")).?);
    // Its emoji and its conversation stay.
    try t.expectEqualStrings("☀️", text(r, "automation.emoji"));
    try t.expectEqualStrings("chat1", text(r, "automation.chatSessionId"));
    _ = try drain(&w);

    // Run now: an event of the kind "manual", told as it starts and again once the session replied.
    const a = try asked(&w, "automation.run", "r2", id);
    try t.expect(ok(a.result));
    try t.expectEqualStrings("s1", text(a.result, "sessionId"));
    try t.expectEqual(1, w.starts().len);
    try t.expectEqualStrings(w.t.dir, w.starts()[0].cwd);
    try t.expectEqualStrings("朝のまとめ", w.starts()[0].name);
    try t.expectEqualStrings("/cur", w.starts()[0].prompt);
    try t.expect(!w.starts()[0].chrome);
    var told = at(last(a.seen, "automationRun"), "run");
    try t.expectEqualStrings("manual", text(told, "event.kind"));
    try t.expectEqualStrings("s1", text(told, "sessionId"));
    try t.expect(told.get("finishedAt") == null and told.get("summary") == null);
    try turnEnded(&w, "s1", "  まとめました。\\n\\n| a | b |\\n");
    told = at(last(try drain(&w), "automationRun"), "run");
    try t.expectEqualStrings("まとめました。\n\n| a | b |", text(told, "summary"));
    try t.expect(json.Value.asInt(told.get("finishedAt")).? > 0);
    // The session's next turn is not the run's; another session's Stop is no run's.
    try turnEnded(&w, "s1", "続き");
    try turnEnded(&w, "s9", "?");
    try t.expect(last(try drain(&w), "automationRun") == .null);
    const x = w.store();
    defer x.release();
    const runs = try x.s.runsOf(w.al(), id, 10);
    try t.expectEqualStrings("まとめました。\n\n| a | b |", runs[0].summary.?);
    try t.expectEqual(protocol.AutomationEventKind.manual, runs[0].event.kind);
}

test "run fills the placeholders with nothing, runs a paused one and refuses a worktree" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const a = try w.add(w.fmt("{{\"name\":\"返す\",\"trigger\":{{\"type\":\"comment\",\"repo\":\"o/r\"}},\"folder\":{{\"type\":\"path\",\"path\":\"{s}\"}},\"prompt\":\"{{url}} の #{{number}} に答えて\",\"enabled\":false}}", .{w.t.dir}));
    const id = text(a, "id");
    var r = (try asked(&w, "automation.run", "r", id)).result;
    try t.expect(ok(r));
    // The space that the empty {url} leaves at the start goes too (4rtofl/Gasho.Epic#1424).
    try t.expectEqualStrings("の # に答えて", w.starts()[0].prompt);

    var other = try w.add("{\"name\":\"直す\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/r\"},\"folder\":{\"type\":\"worktree\"},\"prompt\":\"/fix {number}\"}");
    r = (try asked(&w, "automation.run", "w", text(other, "id"))).result;
    try t.expectEqualStrings(reactions.WORKTREE_NOT_RUN, text(r, "error"));
    other = try w.add(w.fmt("{{\"name\":\"答える\",\"trigger\":{{\"type\":\"session\",\"in\":\"{s}\"}},\"folder\":{{\"type\":\"worktree\"}},\"prompt\":\"{{session}}\"}}", .{w.t.dir}));
    r = (try asked(&w, "automation.run", "s", text(other, "id"))).result;
    try t.expectEqualStrings(reactions.STOPPED_NOT_RUN, text(r, "error"));
    r = (try asked(&w, "automation.run", "n", "nope")).result;
    try t.expectEqualStrings(reactions.NO_SUCH_REACTION, text(r, "error"));

    // Past the day's limit: let pass, recorded and told, and answered with why.
    {
        const x = w.store();
        defer x.release();
        for (0..am.DAILY_LIMIT) |i| {
            var one = try @import("../base/clone.zig").clone(w.al(), x.s.runs.items[0].v);
            one.id = w.fmt("x{d}", .{i});
            one.at = util.nowMs();
            try x.s.addRun(one);
        }
    }
    const l = try asked(&w, "automation.run", "l", id);
    try t.expect(!ok(l.result));
    try t.expect(std.mem.find(u8, text(l.result, "error"), "見送りました") != null);
    try t.expectEqualStrings("dailyLimit", text(last(l.seen, "automationRun"), "run.skipped"));
    {
        const x = w.store();
        defer x.release();
        const runs = try x.s.runsOf(w.al(), id, 1);
        try t.expectEqual(protocol.AutomationSkip.dailyLimit, runs[0].skipped.?);
    }
    try t.expectEqual(1, w.starts().len);
}

/// automation.edit of `id`; `more`: the name and emoji members.
fn edit(w: *World, id: []const u8, more: []const u8) !Answer {
    return ask(w, w.fmt("{{\"type\":\"automation.edit\",\"requestId\":\"e\",\"id\":\"{s}\"{s}{s}}}", .{ id, if (more.len > 0) "," else "", more }));
}

test "edit renames and changes the emoji and keeps the definition" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const a = try w.add(w.fmt("{{\"name\":\"朝\",\"emoji\":\"☀️\",\"trigger\":{{\"type\":\"schedule\",\"at\":\"09:00\"}},\"folder\":{{\"type\":\"path\",\"path\":\"{s}\"}},\"prompt\":\"/cur\"}}", .{w.t.dir}));
    const id = text(a, "id");
    const since = json.Value.asInt(a.get("activeSince")).?;
    _ = try w.add(schedule(&w, "/cur"));
    const r = try edit(&w, id, "\"name\":\"朝の 9 時\",\"emoji\":\"🌅\"");
    try t.expect(ok(r.result));
    const told = at(last(r.seen, "automations"), "automations.0");
    try t.expectEqualStrings("朝の 9 時", text(told, "name"));
    try t.expectEqualStrings("🌅", text(told, "emoji"));
    try t.expectEqual(since, json.Value.asInt(told.get("activeSince")).?);
    try t.expectEqualStrings("09:00", text(told, "trigger.at"));
    // Absent keeps the emoji; null takes it away.
    _ = try edit(&w, id, "\"name\":\"朝\"");
    try t.expectEqualStrings("🌅", text(listed(&w, id), "emoji"));
    _ = try edit(&w, id, "\"emoji\":null");
    try t.expect(listed(&w, id).get("emoji") == null);
    try t.expectEqualStrings("朝", text(listed(&w, id), "name"));
    // Refused: another's name, a wrong emoji, an id not there.
    for ([_][2][]const u8{ .{ id, "\"name\":\"朝のまとめ\"" }, .{ id, "\"emoji\":\"☀️☀️\"" }, .{ id, "\"name\":\"\"" }, .{ "nope", "\"name\":\"x\"" } }) |c| {
        try t.expect(!ok((try edit(&w, c[0], c[1])).result));
    }
    try t.expectEqualStrings("朝", text(listed(&w, id), "name"));
}

test "remove ends its conversation and takes its folder away" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const made = try create(&w, "朝", null);
    const id = made.id;
    const chat = made.session;
    const folder = reactionFolder(&w, id);
    // Its conversation, and one opened again in its folder; and a session elsewhere.
    try addManaged(&w, chat, folder, &.{});
    try addManaged(&w, "again", folder, &.{});
    try addManaged(&w, "other", w.t.dir, &.{});
    const other = (try create(&w, "夜", null)).id;
    const r = try asked(&w, "automation.remove", "x", id);
    try t.expect(ok(r.result));
    const told = at(last(r.seen, "automations"), "automations");
    try t.expectEqual(1, json.Value.asArray(told).?.len);
    try t.expectEqualStrings(other, text(told, "0.id"));
    const removed = try w.al().dupe([]const u8, w.chats.removed.items);
    try t.expectEqual(2, removed.len);
    for ([_][]const u8{ "again", chat }) |want| {
        var found = false;
        for (removed) |x| {
            if (std.mem.eql(u8, x, want)) found = true;
        }
        try t.expect(found);
    }
    try t.expect(!isThere(folder));
    try t.expectEqualStrings(reactions.NO_SUCH_REACTION, text((try asked(&w, "automation.remove", "y", id)).result, "error"));
    // `gasho-daemon automation remove` too.
    try t.expect(ok(try w.control("automation.remove", "{\"id\":\"夜\"}")));
    try t.expectEqual(2, w.chats.removed.items.len);
}

fn chatOf(w: *World, id: []const u8) ![]const u8 {
    const r = (try asked(w, "automation.chat", "chat", id)).result;
    try t.expect(ok(r));
    return text(r, "sessionId");
}

test "chat answers its session, follows it, and opens its conversation again" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const made = try create(&w, "朝", null);
    const id = made.id;
    const chat = made.session;
    const folder = reactionFolder(&w, id);
    // Its session is there: the same one.
    try addManaged(&w, chat, folder, &.{});
    try t.expectEqualStrings(chat, try chatOf(&w, id));
    try t.expectEqual(1, w.chats.list.items.len);
    // After /clear, by its id now.
    removeManaged(&w, chat);
    try addManaged(&w, "cleared", folder, &.{chat});
    try t.expectEqualStrings("cleared", try chatOf(&w, id));
    try t.expectEqualStrings("cleared", text(listed(&w, id), "chatSessionId"));
    // Gone, with its conversation kept by Claude Code: opened again.
    removeManaged(&w, "cleared");
    try kept(&w, "cleared");
    try t.expectEqualStrings("chat2", try chatOf(&w, id));
    try t.expectEqualStrings("cleared", w.chats.list.items[1].resume_from.?);
    try t.expectEqualStrings("chat2", text(listed(&w, id), "chatSessionId"));
    // Gone without a conversation (it never said anything): a new one in its folder.
    try t.expectEqualStrings("chat3", try chatOf(&w, id));
    try t.expectEqualStrings(folder, w.chats.list.items[2].dir);
    try t.expectEqualStrings("朝", w.chats.list.items[2].name);
    try t.expectEqual(null, w.chats.list.items[2].resume_from);
    // Opened again by another way (session.resume): the session in its folder is its conversation.
    try addManaged(&w, "resumed", folder, &.{});
    run.emitAutomations(w.d());
    try t.expectEqualStrings("resumed", text(listed(&w, id), "chatSessionId"));

    // One added with `gasho-daemon automation add` has none until it is opened.
    const a = try w.add(schedule(&w, "/cur"));
    const cli = text(a, "id");
    try t.expect(a.get("chatSessionId") == null);
    const r = (try asked(&w, "automation.chat", "c2", cli)).result;
    try t.expectEqualStrings("chat4", text(r, "sessionId"));
    try t.expectEqualStrings("chat4", text(listed(&w, cli), "chatSessionId"));
    try t.expect(std.mem.endsWith(u8, w.chats.list.items[3].dir, w.fmt("reactions/{s}", .{cli})));
    try t.expect(!ok((try asked(&w, "automation.chat", "c3", "nope")).result));
}

test "a folder kept where they were before is its conversation's until a new one moves it" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const a = try w.add(schedule(&w, "/cur"));
    const id = text(a, "id");
    // In the automations' folder (~/.config/gasho), with what Claude Code wrote there.
    const old = w.fmt("{s}/reactions/{s}", .{ w.t.dir, id });
    try fs.makeDirs(io, w.fmt("{s}/.claude", .{old}), 0o700);
    try w.t.write(w.fmt("{s}/.claude/settings.local.json", .{old}), "{}");
    // A session there is its conversation.
    try addManaged(&w, "before", old, &.{});
    try t.expectEqualStrings("before", try chatOf(&w, id));
    try t.expect(try reactions.reactionRule(w.d(), w.al(), old) != null);
    // Gone without a conversation: a new one, in the folder moved out of ~/.config, in place of an empty one there.
    removeManaged(&w, "before");
    const new = reactionFolder(&w, id);
    try fs.makeDirs(io, new, 0o700);
    try t.expectEqualStrings("chat1", try chatOf(&w, id));
    try t.expectEqualStrings(new, w.chats.list.items[0].dir);
    try t.expect(isThere(w.fmt("{s}/.claude/settings.local.json", .{new})));
    try t.expect(!isThere(old));
    // Removed, both its folders go.
    try fs.makeDirs(io, old, 0o700);
    try t.expect(ok(try w.control("automation.remove", w.fmt("{{\"id\":\"{s}\"}}", .{id}))));
    try t.expect(!isThere(new) and !isThere(old));
}

test "a conversation's session says its automation" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const made = try create(&w, "朝", null);
    const id = made.id;
    const chat = made.session;
    try addManaged(&w, chat, reactionFolder(&w, id), &.{});
    try addManaged(&w, "work", w.t.dir, &.{});
    const l = w.d().session.launched.?;
    // A session the automation started when it ran is not its conversation.
    {
        l.lock();
        defer l.unlock();
        l.managed.getPtr("work").?.reaction_id = try l.managed.allocatorOf("work").?.dupe(u8, id);
    }
    // A folder of an automation that is not there (any more).
    try addManaged(&w, "gone", reactionFolder(&w, "beef"), &.{});
    var list = [_]protocol.SessionInfo{
        state_mod.newSession(.{ .session_id = chat, .cwd = "/" }),
        state_mod.newSession(.{ .session_id = "work", .cwd = "/" }),
        state_mod.newSession(.{ .session_id = "gone", .cwd = "/" }),
    };
    const view = launch.view(l, w.al(), &list);
    try t.expectEqualStrings(id, view[0].automation_id.?);
    try t.expectEqual(null, view[1].automation_id);
    try t.expectEqual(null, view[2].automation_id);
    // Its conversation was not started by a run of it.
    try t.expectEqual(null, view[0].reaction_id);
    try t.expectEqualStrings(id, view[1].reaction_id.?);
}

test "a conversation's session says its automation while it starts" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    // Made from a screen: before the draft is kept, what is sent says it (4rtofl/Gasho.Daemon#257).
    const id = (try create(&w, "朝", null)).id;
    try t.expectEqual(1, w.chats.views.items.len);
    // Its session gone without a conversation: a new one.
    try t.expectEqualStrings("chat2", try chatOf(&w, id));
    try t.expectEqual(null, w.chats.list.items[1].resume_from);
    // Gone with its conversation kept by Claude Code: opened again.
    try kept(&w, "chat2");
    try t.expectEqualStrings("chat3", try chatOf(&w, id));
    try t.expectEqualStrings("chat2", w.chats.list.items[2].resume_from.?);
    // One added with `gasho-daemon automation add`, opened for the first time.
    const cli = text(try w.add(schedule(&w, "/cur")), "id");
    try t.expectEqualStrings("chat4", try chatOf(&w, cli));
    const want = [_][]const u8{ id, id, id, cli };
    try t.expectEqual(want.len, w.chats.views.items.len);
    for (want, w.chats.views.items) |x, got| try t.expectEqualStrings(x, got.?);
}

test "a run whose session ended before its reply is finished without one" {
    var w: World = undefined;
    try setUp(&w, true);
    defer w.deinit();
    const id = text(try w.add(schedule(&w, "/cur")), "id");
    const session = text((try asked(&w, "automation.run", "r", id)).result, "sessionId");
    // It runs: nothing changes.
    try addManaged(&w, session, w.t.dir, &.{});
    try w.look();
    {
        const x = w.store();
        defer x.release();
        try t.expectEqual(null, x.s.runs.items[0].v.finished_at);
    }
    // It was removed before it replied.
    removeManaged(&w, session);
    _ = try drain(&w);
    try w.look();
    var run_id: []const u8 = "";
    {
        const x = w.store();
        defer x.release();
        const one = x.s.runs.items[0].v;
        try t.expect(one.finished_at != null and one.summary == null);
        run_id = try w.al().dupe(u8, one.id);
    }
    try t.expectEqualStrings(run_id, text(last(try drain(&w), "automationRun"), "run.id"));
}
