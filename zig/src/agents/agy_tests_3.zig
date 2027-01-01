// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! antigravity/tests.rs's tests of the sessions in relays (the setting acp-relay), of the cards of a reply,
//! 「回答を簡略化」 and the turns cut with gasho-daemon. Against the stand-in for `agy acp`: never the real agy.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const agy = @import("agy.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const relay = @import("../codex/acp_relay.zig");
const g = @import("../visual/g2rusl/root.zig");
const simplify = @import("../visual/simplify.zig");
const h = @import("agy_testing.zig");
const first = @import("agy_tests.zig");

const Setup = h.Setup;
const Said = h.Said;
const Value = h.Value;
const at = h.at;
const strAt = h.strAt;
const expectStrings = h.expectStrings;
const contains = h.contains;

// ---- in relays (the setting acp-relay; 4rtofl/Gasho.Daemon#350) ----------------------------------------------------

/// A session in a relay whose turn goes on while gasho-daemon is away, and ends then: what it said meanwhile and the
/// end of the turn are in the conversation once gasho-daemon is back, and the session did not hibernate.
fn aTurnGoesOnOverARestart(flavor: *const agy.Flavor) !void {
    const s = try Setup.relayed(flavor);
    defer s.destroy();
    const id = try s.launch();
    // The agent runs as the relay's child: started by the relay, and gasho-daemon is connected to the relay's socket.
    try testing.expectEqual(@as(usize, 1), s.runningRelays().len);
    try testing.expectEqual(@as(usize, 1), s.started());
    try testing.expect((try s.send(id, "区切りて")).ok);
    try s.receivedPrompt(id, "区切りて");
    try testing.expectEqual(p.SessionStatus.busy, s.info(id).status);

    try s.stop();
    s.stand.release();
    try s.answered(id, 1);
    try s.startAgain();
    // Not started again: the same process of the agent goes on.
    try testing.expectEqual(@as(usize, 1), s.started());
    try s.idle(id);
    try testing.expect(s.info(id).hibernation == null);
    try testing.expectEqualStrings("書きはじめ。書きおわり。応答：区切りて（text）", s.written(id));
    try s.event_("Stop");
    try testing.expectEqual(@as(usize, 0), s.received("session/resume").len);
    try testing.expectEqual(@as(usize, 1), s.received("initialize").len);
}

test "in a relay a session of antigravity goes on with its turn over a restart of gasho daemon" {
    try aTurnGoesOnOverARestart(&agy.ANTIGRAVITY);
}

test "in a relay a session of qwen code goes on with its turn over a restart of gasho daemon" {
    try aTurnGoesOnOverARestart(&agy.QWEN);
}

fn writingEndsWith(s: *Setup, id: []const u8, text: []const u8) bool {
    return if (s.beingWritten(id)) |t| std.mem.endsWith(u8, t, text) else false;
}

fn writingAny(s: *Setup, id: []const u8) bool {
    return s.beingWritten(id) != null;
}

/// A session in a relay, its agent in the middle of writing "書きはじめ。" and gasho-daemon ended then.
fn stoppedWhileWriting() !struct { s: *Setup, id: []const u8 } {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    errdefer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "区切りて");
    try s.until(Setup.writing, .{ id, "書きはじめ。" });
    try s.stop();
    return .{ .s = s, .id = id };
}

// 4rtofl/Gasho.Daemon#529: cut in two entries, a reply showed only its second half, as Gasho shows a turn's last.
test "in a relay a reply being written over restarts of gasho daemon is one entry told once" {
    const t = try stoppedWhileWriting();
    const s = t.s;
    const id = t.id;
    defer s.destroy();
    for ([_][]const u8{ "つづき。", "またつづき。" }) |more| {
        s.stand.say(id, more);
        try s.startAgain();
        try s.until(writingEndsWith, .{ id, more });
        // Told half, the browsers would not take the rest: they add no entry twice.
        try testing.expectEqual(@as(usize, 0), s.textsOf(id, .assistant).len);
        try s.stop();
    }
    try s.startAgain();
    s.stand.release();
    try s.idle(id);
    try expectStrings(&.{"書きはじめ。つづき。またつづき。書きおわり。応答：区切りて（text）"}, s.textsOf(id, .assistant));
    var told: std.ArrayList([]const u8) = .empty;
    for (s.appended()) |e| if (e.role == .assistant) try told.append(s.a(), e.uuid);
    const entries = s.entries(id);
    try expectStrings(&.{entries[entries.len - 1].uuid}, told.items);
}

fn message(s: *Setup, message_id: []const u8, text: []const u8) !Value {
    return json.from(s.a(), .{ .sessionUpdate = "agent_message_chunk", .messageId = message_id, .content = .{ .type = "text", .text = text } });
}

test "in a relay another message said after a restart is not joined to the one being written" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    const id = try s.launch();
    s.stand.tell(id, try message(s, "m1", "一つめ。"));
    try s.until(writingAny, .{id});
    try s.stop();
    s.stand.tell(id, try message(s, "m2", "二つめ。"));
    try s.startAgain();
    try s.until(Setup.writing, .{ id, "二つめ。" });
    try expectStrings(&.{"一つめ。"}, s.textsOf(id, .assistant));
}

test "in a relay what was being written stays in the conversation when the relay has ended" {
    const t = try stoppedWhileWriting();
    const s = t.s;
    const id = t.id;
    defer s.destroy();
    s.stand.end();
    try s.relaysBecome(0);
    try s.startAgain();
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(id).hibernation.?);
    try expectStrings(&.{"書きはじめ。"}, s.textsOf(id, .assistant));
}

// A gasho-daemon up to 1.132 knows no `writing`: it reads what was being written as an entry, and leaves one so.
test "in a relay what was being written is an entry to an older gasho daemon and one it left is read as it is" {
    const t = try stoppedWhileWriting();
    const s = t.s;
    const id = t.id;
    defer s.destroy();
    var kept = try s.fileJson(s.file);
    const entries = at(kept, &.{ "0", "entries" }).?.array.items;
    const last = entries[entries.len - 1];
    try testing.expectEqualStrings("assistant", strAt(last, &.{"role"}));
    try h.expectJson(s.a(), "[{\"type\":\"text\",\"text\":\"書きはじめ。\"}]", last.get("blocks"));

    const relay_kept = kept.array.items[0].object.getPtr("relay").?;
    try testing.expect(relay_kept.object.orderedRemove("writing"));
    try @import("../base/fs.zig").write(s.io, s.file, try json.stringifyAlloc(s.a(), kept), .{});
    try s.startAgain();
    s.stand.release();
    try s.idle(id);
    try expectStrings(&.{ "書きはじめ。", "書きおわり。応答：区切りて（text）" }, s.textsOf(id, .assistant));
}

fn askedOnce(s: *Setup) bool {
    s.stand.lock();
    defer s.stand.unlock();
    return s.stand.world.asked == 1;
}

test "in a relay a permission asked while gasho daemon was away is shown after it is back and its answer reaches agy" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "区切り権限");
    try s.receivedPrompt(id, "区切り権限");
    try s.stop();
    s.stand.release();
    try s.until(askedOnce, .{});
    try s.startAgain();

    const permission = try s.waiting(id);
    try testing.expectEqual(p.SessionStatus.waiting, s.info(id).status);
    try testing.expect(s.answer(id, permission, .allow, null) == null);
    try s.idle(id);
    try testing.expect(std.mem.endsWith(u8, s.written(id), "許可を受けました"));
    const said = s.conversation(id).said.items;
    try testing.expectEqualStrings("許可を受けました", said[said.len - 1].text);
}

test "in a relay gasho daemon back does not initialize again and what it asks then is answered" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    const id = try s.launch();
    try s.stop();
    try s.startAgain();
    try testing.expect(s.info(id).hibernation == null);
    try testing.expectEqual(@as(usize, 1), s.received("initialize").len);
    // The model and the level it ran on are known still: switched, and answered.
    const r = try s.input(id, .{ .text = "こんにちは" }, .{ .effort = "low" });
    try testing.expect(r.ok);
    try s.idle(id);
    try testing.expectEqualStrings("low", s.info(id).agent_effort.?);
    try testing.expectEqualStrings("low", s.conversation(id).level);
    try s.writes(id, "応答：こんにちは");
    try testing.expectEqual(@as(usize, 1), s.received("initialize").len);
}

test "in a relay past what it keeps the conversation says something is missing and the turn still ends" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    s.keep = 300;
    s.s = s.make();
    const id = try s.launch();
    _ = try s.send(id, "区切り");
    try s.receivedPrompt(id, "区切り");
    try s.stop();
    for (0..50) |i| s.stand.say(id, try std.fmt.allocPrint(s.a(), "出力{d:0>2}。", .{i}));
    s.stand.release();
    try s.answered(id, 1);
    try s.startAgain();
    try s.idle(id);
    try s.event_("Stop");
    try testing.expect(s.hasText(id, .system, pure.RELAY_GAP));
    try testing.expect(!contains(s.written(id), "出力49。"));
}

fn goneAll(s: *Setup) bool {
    return s.running() == 0 and s.runningRelays().len == 0;
}

test "in a relay removing the session ends its relay and agy and an agy that ends ends its relay" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    var id = try s.launch();
    try testing.expect((try s.s.remove(s.a(), id)).ok);
    try s.until(goneAll, .{});

    id = try s.launch();
    try testing.expectEqual(@as(usize, 1), s.runningRelays().len);
    s.stand.end();
    try s.hibernates(id);
    try s.relaysBecome(0);
    // The next input starts agy again, in a relay of its own.
    _ = try s.send(id, "また");
    try s.writes(id, "応答：また");
    try testing.expectEqual(@as(usize, 1), s.runningRelays().len);
}

test "with acp relay off agy runs as gasho daemons child and a restart hibernates it until the next input" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    try testing.expectEqual(@as(usize, 0), s.runningRelays().len);
    _ = try s.send(id, "こんにちは");
    try s.idle(id);
    try s.stop();
    try s.startAgain();
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(id).hibernation.?);
    _ = try s.send(id, "続き");
    try s.idle(id);
    try s.writes(id, "応答：続き");
    try testing.expectEqual(@as(usize, 1), s.received("session/resume").len);
    try testing.expectEqual(@as(usize, 0), s.runningRelays().len);
}

test "gasho daemon attaches again to a relay an older version started and stops one whose protocol it does not speak" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    // The relays started from now on speak so.
    s.fake_launch.speaks = .{ .protocol = relay.PROTOCOL, .version = "1.0.0" };
    const older = try s.launch();
    s.fake_launch.speaks = .{ .protocol = relay.PROTOCOL + 98, .version = "9.0.0" };
    const other = try s.launch();
    try s.stop();
    try s.startAgain();
    // The older one goes on; the other is stopped, and its session hibernates, to go on at its next input.
    try testing.expect(s.info(older).hibernation == null);
    try testing.expectEqual(p.SessionInfoHibernation.hibernated, s.info(other).hibernation.?);
    try s.relaysBecome(1);
    _ = try s.send(other, "続き");
    try s.idle(other);
    try s.writes(other, "応答：続き");
    // Gasho has nothing of its conversation (it said nothing yet): it is loaded.
    try testing.expectEqual(@as(usize, 1), s.received("session/load").len);
}

fn ignore(_: *anyopaque, _: *agy.AcpRpc, _: agy.Incoming) void {}

test "gasho daemon stops the relays no session of its own runs in when it starts" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    const id = try s.launch();
    var why: @import("../base/why.zig").Why = .{};
    const orphan = try s.relaySet().start(
        s.a(),
        "Antigravity",
        .{ .bin = "agy", .args = &.{"acp"}, .cwd = s.cwd, .env = &.{} },
        .{ .ctx = s, .call = ignore },
        &why,
    );
    try orphan.rpc.detach();
    orphan.rpc.unref();
    try testing.expectEqual(@as(usize, 2), s.runningRelays().len);
    try s.stop();
    try s.startAgain();
    try s.relaysBecome(1);
    for (s.runningRelays()) |name| try testing.expect(!std.mem.eql(u8, name, orphan.name));
    try testing.expect(s.info(id).hibernation == null);
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) -----------------------------------------------------------------

fn fixture(s: *Setup, name: []const u8) ![]const u8 {
    const path = try std.fmt.allocPrint(s.a(), "../g2rusl/fixtures/good/{s}", .{name});
    return Io.Dir.cwd().readFileAlloc(testing.io, path, s.a(), .unlimited);
}

fn lineOf(s: *Setup, source: []const u8) ![]const u8 {
    const t = g.ticket(source);
    return std.fmt.allocPrint(s.a(), "[g2:{s}]", .{&t});
}

/// What agy 1.6.2 tells of a call of a tool of an MCP server: what its own tool was given has what the tool was.
fn agyChecks(s: *Setup, server: []const u8, call: []const u8, source: []const u8) ![]const Value {
    const a = s.a();
    const raw = try json.from(a, .{ .ServerName = server, .ToolName = "g2_check", .Arguments = .{ .source = source } });
    return a.dupe(Value, &.{
        try json.from(a, .{ .sessionUpdate = "tool_call", .toolCallId = call, .name = "call_mcp_tool", .title = "g2_check", .kind = "other", .status = "in_progress", .rawInput = raw }),
        try json.from(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call, .name = "call_mcp_tool", .title = "g2_check", .kind = "other", .status = "completed", .rawInput = raw }),
    });
}

/// What Qwen Code 0.30.3 tells of one: the call being prepared, then its input, then its end.
fn qwenChecks(s: *Setup, server: []const u8, call: []const u8, source: []const u8) ![]const Value {
    const a = s.a();
    const name = try std.fmt.allocPrint(a, "mcp__{s}__g2_check", .{server});
    return a.dupe(Value, &.{
        try json.from(a, .{ .sessionUpdate = "tool_call", .toolCallId = call, .status = "pending", .title = "g2_check", .kind = "other", .rawInput = json.empty_object, ._meta = .{ .toolName = name, .phase = "preparing" } }),
        try json.from(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call, .status = "in_progress", .title = "g2_check", .kind = "other", .rawInput = .{ .source = source }, ._meta = .{ .toolName = name } }),
        try json.from(a, .{ .sessionUpdate = "tool_call_update", .toolCallId = call, .status = "completed", ._meta = .{ .toolName = name }, .content = .{.{ .type = "content", .content = .{ .type = "text", .text = "置けます。" } }} }),
    });
}

/// The texts of the cards of all `entries`, in order.
fn sourcesOf(s: *Setup, entries: []const agy.Entry) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (entries) |e| for (e.blocks) |b| if (b == .text) {
        for (b.text.cards orelse &.{}) |c| try out.append(s.a(), c.source);
        break;
    };
    return out.items;
}

fn stopped(s: *Setup) bool {
    return s.countEvents("Stop") > 0;
}

test "the cards of a conversation are read from the calls agy and qwen code tell and are kept" {
    for ([_]bool{ false, true }) |is_qwen| {
        const s = if (is_qwen) try Setup.qwen() else try Setup.create();
        defer s.destroy();
        const bike = try fixture(s, "bike.g2");
        const choose = try fixture(s, "choose.g2");
        const id = try s.launch();
        _ = try s.send(id, "区切り");
        try s.receives("session/prompt", 1);
        const checks = if (is_qwen) &qwenChecks else &agyChecks;
        for (try checks(s, "gasho", "k1", bike)) |u| s.stand.tell(id, u);
        for (try checks(s, "other", "k2", choose)) |u| s.stand.tell(id, u);
        s.stand.say(id, try std.fmt.allocPrint(s.a(), "\n{s}\n{s}\n[g2:zzzzzz]\n", .{ try lineOf(s, bike), try lineOf(s, choose) }));
        s.stand.release();
        try s.until(stopped, .{});
        try s.idle(id);
        try expectStrings(&.{bike}, try sourcesOf(s, s.appended()));
        try expectStrings(&.{bike}, try sourcesOf(s, s.entries(id)));
        // Kept with the conversation over a restart of gasho-daemon.
        try s.fileGets(s.file, "書きおわり");
        const again = s.make();
        try again.load();
        try expectStrings(&.{bike}, try sourcesOf(s, s.pageOf(again, id)));
    }
}

const PAST = "11111111-1111-4111-8111-111111111111";

fn hasAssistant(s: *Setup, id: []const u8) bool {
    return s.textsOf(id, .assistant).len > 0;
}

test "a past conversation opened again has its cards from what agy plays back" {
    const s = try Setup.create();
    defer s.destroy();
    const bike = try fixture(s, "bike.g2");
    _ = try s.launch();
    var calls: [2][]const u8 = undefined;
    for (try agyChecks(s, "gasho", "k1", bike), &calls) |u, *o| o.* = try json.stringifyAlloc(s.a(), u);
    const placed = try std.fmt.allocPrint(s.a(), "結論です。\n\n{s}\n\n以上です。", .{try lineOf(s, bike)});
    s.stand.keep(PAST, s.cwd, "前の会話", &.{
        .{ .role = "user", .text = "前の質問" },
        .{ .role = "user", .text = try simplify.note(s.a()) },
        .{ .role = "update", .text = calls[0] },
        .{ .role = "update", .text = calls[1] },
        .{ .role = "agent", .text = placed },
    });
    _ = try s.s.history(s.a(), s.cwd, false);
    const id = try first.reopen(s, PAST, first.NO_CHAT);
    try s.until(hasAssistant, .{id});
    try expectStrings(&.{bike}, try sourcesOf(s, s.entries(id)));
    // What was told with a message is not shown as the person's.
    var by_person: std.ArrayList([]const u8) = .empty;
    for (s.textsOf(id, .user)) |t| if (!std.mem.startsWith(u8, t, "tool_result")) try by_person.append(s.a(), t);
    try expectStrings(&.{"前の質問"}, by_person.items);
}

test "a conversation whose start asked for the cards has their tools and keeps them" {
    const s = try Setup.create();
    defer s.destroy();
    s.visuals.store(true, .seq_cst);
    const id = (try s.tryStart(.{ .cwd = "", .options = .{ .g2rusl = true } })).session_id;
    const args = "[\"mcp\",\"--tools\",\"visuals,g2rusl\"]";
    try h.expectJson(s.a(), args, at(s.received("session/new")[0], &.{ "params", "mcpServers", "0", "args" }));
    try testing.expect(s.s.hasG2rusl(id) and !s.s.hasTables(id));
    try s.s.hibernateIdle(0);
    try s.runs(0);
    s.s.wake(id);
    try s.awake(id);
    try h.expectJson(s.a(), args, at(s.received("session/load")[0], &.{ "params", "mcpServers", "0", "args" }));
}

// ---- 「回答を簡略化」 ------------------------------------------------------------------------------------------------

/// Sends `text` with `simplify`, and what the agent was sent for it: the texts of its blocks.
fn sendSimply(s: *Setup, id: []const u8, text: []const u8, on: ?bool) ![]const []const u8 {
    const n = s.received("session/prompt").len;
    try testing.expect((try s.input(id, .{ .text = text, .simplify = on }, .{})).ok);
    try s.receives("session/prompt", n + 1);
    try s.idle(id);
    return promptTexts(s, s.received("session/prompt")[n]);
}

fn promptTexts(s: *Setup, m: Value) []const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (at(m, &.{ "params", "prompt" }).?.array.items) |b| out.append(s.a(), strAt(b, &.{"text"})) catch @panic("OOM");
    return out.items;
}

test "while replies are to be simple a note goes after each message and is not shown" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    const note = try simplify.note(s.a());
    try expectStrings(&.{ "一つめ", note }, try sendSimply(s, id, "一つめ", true));
    try testing.expectEqual(@as(?bool, true), s.info(id).simplify);
    try expectStrings(&.{ "二つめ", note }, try sendSimply(s, id, "二つめ", null));
    // agy's own command takes the whole of what is sent.
    try expectStrings(&.{"/compact"}, try sendSimply(s, id, "/compact", null));
    try expectStrings(&.{"三つめ"}, try sendSimply(s, id, "三つめ", false));
    try testing.expect(s.info(id).simplify == null);
    try expectStrings(&.{ "一つめ", "二つめ", "/compact", "三つめ" }, s.textsOf(id, .user));
}

const Appending = struct {
    fn run(s: *agy.AgySessions, id: []const u8, entry: agy.Entry) Io.Cancelable!void {
        s.appended(id, &.{entry});
    }
};

fn countOf(s: *Setup, uuid: []const u8) usize {
    var n: usize = 0;
    for (s.appended()) |e| if (std.mem.eql(u8, e.uuid, uuid)) {
        n += 1;
    };
    return n;
}

// 4rtofl/Gasho.Daemon#410: a prompt's answer and what the agent says come on tasks of their own.
test "what a session appends waits for what it appended before" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    // One before it, whose cards are being checked.
    const before = before: {
        s.s.lock();
        defer s.s.unlock();
        break :before s.s.get(id).?.order.order.place();
    };
    const entry: agy.Entry = .{ .uuid = "a", .role = .assistant, .blocks = &.{.{ .text = .{ .text = "あとの文" } }} };
    var appending = try s.io.concurrent(Appending.run, .{ s.s, id, entry });
    try s.io.sleep(.fromMilliseconds(100), .awake);
    try testing.expectEqual(@as(usize, 0), countOf(s, "a"));
    before.release(s.io);
    try appending.await(s.io);
    try testing.expectEqual(@as(usize, 1), countOf(s, "a"));
}

// ---- turns cut with gasho-daemon ------------------------------------------------------------------------------------

/// How many times the conversation says that a turn was cut as gasho-daemon and the agent stopped (marked as
/// interrupted: Gasho shows the turn as such by the mark), and how many failures were told.
fn cuts(s: *Setup, id: []const u8) !struct { usize, usize } {
    const why = pure.turnCut(s.a(), s.flavor);
    const Count = struct {
        fn of(entries: []const agy.Entry, text: []const u8) usize {
            var n: usize = 0;
            for (entries) |e| {
                if (e.role != .system or e.interrupted != true) continue;
                if (e.blocks.len != 1 or e.blocks[0] != .text) continue;
                if (std.mem.eql(u8, e.blocks[0].text.text, text)) n += 1;
            }
            return n;
        }
    };
    const told = Count.of(s.appended(), why);
    const kept = Count.of(s.entries(id), why);
    // The browsers were told of it as it was kept.
    try testing.expectEqual(told, kept);
    return .{ kept, s.countEvents("StopFailure") };
}

fn expectCuts(s: *Setup, id: []const u8, kept: usize, failed: usize) !void {
    const got = try cuts(s, id);
    try testing.expectEqual(kept, got[0]);
    try testing.expectEqual(failed, got[1]);
}

// 4rtofl/Gasho.Daemon#530: a turn that stopped with gasho-daemon left the conversation as it was, without a word.
fn aTurnCutWithGashoDaemonIsToldOnce(flavor: *const agy.Flavor) !void {
    const s = try Setup.create();
    defer s.destroy();
    s.flavor = flavor;
    s.s = s.make();
    const id = try s.launch();
    _ = try s.send(id, "区切りて");
    try s.receivedPrompt(id, "区切りて");
    try s.stop();
    try s.startAgain();
    const texts = s.texts(id);
    try testing.expectEqual(p.TranscriptEntryRole.system, texts[texts.len - 1].role);
    try testing.expectEqualStrings(pure.turnCut(s.a(), flavor), texts[texts.len - 1].text);
    try expectCuts(s, id, 1, 1);
    try testing.expectEqual(p.SessionStatus.idle, s.info(id).status);
    for (0..2) |_| {
        try s.stop();
        try s.startAgain();
        try expectCuts(s, id, 1, 1);
    }
    // The person sends it again if they want it: gasho-daemon does not.
    try testing.expectEqual(@as(usize, 1), s.received("session/prompt").len);
}

test "a turn of antigravity cut with gasho daemon is told once however often it starts again" {
    try aTurnCutWithGashoDaemonIsToldOnce(&agy.ANTIGRAVITY);
}

test "a turn of qwen code cut with gasho daemon is told once however often it starts again" {
    try aTurnCutWithGashoDaemonIsToldOnce(&agy.QWEN);
}

// 4rtofl/Gasho.Daemon#530: what was being written was not told as gasho-daemon ended, for a relay to go on with it.
test "what a turn cut with gasho daemon was writing is told before it is told cut" {
    const t = try stoppedWhileWriting();
    const s = t.s;
    const id = t.id;
    defer s.destroy();
    s.stand.end();
    try s.relaysBecome(0);
    s.clearAppended();
    for (0..2) |_| {
        try s.startAgain();
        const entries = s.entries(id);
        var told: std.ArrayList([]const u8) = .empty;
        for (s.appended()) |e| try told.append(s.a(), e.uuid);
        var kept: std.ArrayList([]const u8) = .empty;
        for (entries[entries.len - 2 ..]) |e| try kept.append(s.a(), e.uuid);
        try expectStrings(kept.items, told.items);
        try s.stop();
    }
    const texts = s.texts(id);
    try h.expectTexts(&.{
        .{ .role = .assistant, .text = "書きはじめ。" },
        .{ .role = .system, .text = pure.turnCut(s.a(), &agy.ANTIGRAVITY) },
    }, texts[texts.len - 2 ..]);
}

fn keptAsBegun(s: *Setup) bool {
    const kept = s.fileText(s.file);
    return contains(kept, "区切りて") and !contains(kept, "\"queue\"");
}

test "a turn cut as gasho daemon was killed is told as it starts again" {
    const s = try Setup.create();
    defer s.destroy();
    const id = try s.launch();
    _ = try s.send(id, "区切りて");
    // Killed, it does not write what it knows as it ends: what it wrote as the turn began is what the next one has.
    try s.until(keptAsBegun, .{});
    try s.startAgain();
    try expectCuts(s, id, 1, 1);
}

test "in a relay a turn is told as cut only when the relay ended with agy while gasho daemon was away" {
    const s = try Setup.relayed(&agy.ANTIGRAVITY);
    defer s.destroy();
    const id = try s.launch();
    // One that ended meanwhile, and one that goes on.
    _ = try s.send(id, "区切りて一");
    try s.receivedPrompt(id, "区切りて一");
    try s.stop();
    s.stand.release();
    try s.answered(id, 1);
    try s.startAgain();
    try s.idle(id);
    _ = try s.send(id, "区切りて二");
    try s.receivedPrompt(id, "区切りて二");
    try s.stop();
    try s.startAgain();
    try testing.expectEqual(p.SessionStatus.busy, s.info(id).status);
    s.stand.release();
    try s.idle(id);
    try s.stop();
    try s.startAgain();
    try expectCuts(s, id, 0, 0);

    _ = try s.send(id, "区切りて三");
    try s.receivedPrompt(id, "区切りて三");
    try s.stop();
    s.stand.end();
    try s.relaysBecome(0);
    try s.startAgain();
    try expectCuts(s, id, 1, 1);
    try s.stop();
    try s.startAgain();
    try expectCuts(s, id, 1, 1);
}
