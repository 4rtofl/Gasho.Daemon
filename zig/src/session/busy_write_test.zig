// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/busy/tests.rs that need the write side: what is typed while Claude works, goals, and the inputs
// kept over a restart, with the fake Claude Code of input_test.zig.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const input = @import("input.zig");
const launch = @import("launch.zig");
const managed = @import("managed.zig");
const state = @import("state.zig");
const reading = @import("reading.zig");
const tool_hold = @import("tool_hold.zig");
const hooks = @import("../core/hooks.zig");
const control_session = @import("control_session.zig");
const scheduled_run = @import("scheduled_run.zig");
const answer = @import("answer_test.zig");
const kit = @import("input_test.zig");
const World = kit.World;
const SID = kit.SID;

const io = testing.io;
const gpa = testing.allocator;

fn expectTexts(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn has(text: ?[]const u8, needle: []const u8) !void {
    if (text == null or std.mem.indexOf(u8, text.?, needle) == null) {
        std.debug.print("{?s} does not have {s}\n", .{ text, needle });
        return error.TestUnexpectedResult;
    }
}

fn observe(w: *World, event: []const u8) !void {
    const text = try std.fmt.allocPrint(w.al(), "{{\"session_id\":\"{s}\",\"hook_event_name\":\"{s}\"}}", .{ SID, event });
    const b = &w.t.c.busy;
    b.mutex.lockUncancelable(io);
    defer b.mutex.unlock(io);
    try b.tool_hold.observe(try json.parse(w.al(), text), util.nowMs());
}

fn enqueue(w: *World, q: managed.QueuedInput) !void {
    w.l.lock();
    defer w.l.unlock();
    _ = try w.l.managed.enqueue(SID, q);
}

fn waiting(w: *World) ![]managed.QueuedInput {
    w.l.lock();
    defer w.l.unlock();
    return w.l.managed.waiting(w.al(), SID);
}

fn managedFile(w: *World) []const u8 {
    return w.l.managed.file;
}

fn saved(w: *World) !json.Value {
    return json.parse(w.al(), try fs.readFile(w.al(), io, managedFile(w)));
}

/// The first record's `inputs` in `v` (managed.json), or of its `wokenFrom`.
fn inputsOf(v: json.Value) ?json.Value {
    return json.Value.asArray(v).?[0].get("inputs");
}

/// gasho-daemon started again with `then` as managed.json.
fn restartWith(w: *World, then: []const u8) !void {
    try fs.write(io, managedFile(w), then, .{});
    const read = (try managed.readSaved(w.al(), io, managedFile(w))).?;
    w.l.lock();
    defer w.l.unlock();
    w.l.managed.remove(SID);
    try w.l.managed.addLoaded(read[0]);
}

fn emptyTranscript(w: *World) ![]const u8 {
    try fs.makeDirs(io, try w.t.path("claude/projects/p", .{}), 0o700);
    const file = try w.t.path("claude/projects/p/" ++ SID ++ ".jsonl", .{});
    try fs.write(io, file, "", .{});
    return file;
}

fn record(w: *World, file: []const u8, lines: []const []const u8) !void {
    var all: std.ArrayList(u8) = .empty;
    try all.appendSlice(w.al(), try fs.readFile(w.al(), io, file));
    for (lines) |l| {
        try all.appendSlice(w.al(), "{\"sessionId\":\"" ++ SID ++ "\",");
        try all.appendSlice(w.al(), l[1..]);
        try all.append(w.al(), '\n');
    }
    try fs.write(io, file, all.items, .{});
}

fn userLine(w: *World, uuid: []const u8, timestamp: []const u8, content: []const u8) ![]const u8 {
    return std.fmt.allocPrint(w.al(), "{{\"type\":\"user\",\"uuid\":\"{s}\",\"timestamp\":\"{s}\",\"message\":{{\"role\":\"user\",\"content\":\"{s}\"}}}}", .{ uuid, timestamp, content });
}

fn queuedLine(w: *World, uuid: []const u8, prompt: []const u8) ![]const u8 {
    return std.fmt.allocPrint(w.al(), "{{\"type\":\"attachment\",\"uuid\":\"{s}\",\"timestamp\":\"2099-01-01T00:00:00.000Z\",\"attachment\":{{\"type\":\"queued_command\",\"prompt\":\"{s}\",\"commandMode\":\"prompt\",\"origin\":{{\"kind\":\"human\"}},\"humanTurn\":true}}}}", .{ uuid, prompt });
}

fn escaped(w: *World, text: []const u8) ![]const u8 {
    return std.mem.replaceOwned(u8, w.al(), text, "\n", "\\n");
}

/// The session followed with its transcript, as the daemon follows the ones it tracks.
fn followed(w: *World) ![]const u8 {
    const file = try emptyTranscript(w);
    try w.t.track(SID, w.t.dir);
    try w.t.follow(SID);
    return file;
}

fn typedSoFar(w: *World) !json.Value {
    return json.parse(w.al(), w.f.read_then.items[0]);
}

test "a text whose enter pressed while claude works came back unsure is not taken as sent by the session being busy" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.lose_enter = true;
    try w.status("busy");
    try observe(&w, "UserPromptSubmit");
    const r = try w.send("r", "途中で伝えたいこと");
    try has(r.warning, "まだ残っていれば送ります");
    w.settled();
    try w.flush();
    try io.sleep(.fromMilliseconds(100), .awake);
    try expectTexts(&.{"途中で伝えたいこと"}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "a text with files whose enter pressed while claude works was taken late is found in the transcript" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    const file = try followed(&w);
    var typed_again: std.ArrayList([]const u8) = .empty;
    const cases = [_]struct { uuid: []const u8, typed: []const u8, recorded: bool }{
        .{ .uuid = "q1", .typed = "この画像を見て\n\n@/home/u/.local/share/gasho/attachments/s/20261207T045925-1-a.png ", .recorded = true },
        .{ .uuid = "q2", .typed = "@/home/u/.local/share/gasho/attachments/s/20261207T045926-1-b.png ", .recorded = true },
        .{ .uuid = "q3", .typed = "まだ届いていない文\n\n@/home/u/.local/share/gasho/attachments/s/20261207T045927-1-c.png ", .recorded = false },
    };
    for (cases) |c| {
        try observe(&w, "UserPromptSubmit");
        const since = util.nowMs();
        try enqueue(&w, .{ .text = c.typed, .while_busy = true, .entered = true, .entered_at = since, .entered_while_busy = true });
        // The box still shows the text: had the transcript not told that it was taken, Enter would be pressed.
        w.f.setBox(c.typed);
        if (c.recorded) {
            try record(&w, file, &.{try queuedLine(&w, c.uuid, try escaped(&w, std.mem.trimEnd(u8, c.typed, " ")))});
        } else try typed_again.append(w.al(), c.typed);
        w.settled();
        try w.flush();
        try io.sleep(.fromMilliseconds(100), .awake);
        try testing.expectEqual(0, w.pending());
        try expectTexts(typed_again.items, w.submitted());
        w.f.box.clearRetainingCapacity();
    }
}

test "an enter taken late is found in the transcript and an input kept over a restart is not typed twice" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try emptyTranscript(&w);
    // An Enter came back unsure; Claude Code recorded the message since.
    const since = util.nowMs();
    try enqueue(&w, .{ .id = "late", .text = "遅れて届いた指示", .entered = true, .entered_at = since });
    try record(&w, file, &.{try userLine(&w, "u2", "2099-01-01T00:00:00.000Z", "遅れて届いた指示")});
    try w.flush();
    try testing.expectEqual(0, w.pending());
    try testing.expectEqual(0, w.submitted().len);
    // Kept over a restart with typing begun: the transcript has it as a whole message since then.
    try enqueue(&w, .{ .text = "!git status", .kept_at = 1, .typing_at = since - 1000, .recheck = true });
    try record(&w, file, &.{try userLine(&w, "u3", "2099-01-01T00:00:01.000Z", "<bash-input>git status</bash-input>")});
    try w.flush();
    try testing.expectEqual(0, w.pending());
    try testing.expectEqual(0, w.submitted().len);
    // One that is not in the transcript is typed from the start.
    try enqueue(&w, .{ .text = "まだ届いていない指示", .kept_at = 1, .typing_at = since, .recheck = true });
    try w.flush();
    try expectTexts(&.{"まだ届いていない指示"}, w.submitted());
}

test "an input kept for a session that has come back is marked in the file before its first key is typed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.woken_from = .{};
        _ = try w.l.managed.enqueue(SID, .{ .text = "預けた発言" });
        try testing.expect(w.l.managed.keepWaiting(SID));
    }
    w.l.save();
    const before = json.Value.asArray(try saved(&w)).?[0].get("wokenFrom").?.get("inputs").?;
    try testing.expect(json.Value.asArray(before).?[0].get("typingAt") == null);
    w.f.read_at_paste = managedFile(&w);
    try w.flush();
    const then = json.Value.asArray(try typedSoFar(&w)).?[0].get("wokenFrom").?.get("inputs").?;
    try testing.expect(json.Value.asInt(json.Value.asArray(then).?[0].get("typingAt")) != null);
    try expectTexts(&.{"預けた発言"}, w.submitted());
}

test "an input that waits is saved at once and one begun before a restart is not typed twice" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    // A command waits for Claude's turn to end, saved at once.
    try testing.expectEqual(true, (try w.send("!git status", "!git status")).queued);
    const first = json.Value.asArray(inputsOf(try saved(&w)).?).?;
    try testing.expectEqual(1, first.len);
    try testing.expect(json.Value.asInt(first[0].get("savedAt")) != null);
    try testing.expectEqualStrings("!git status", util.strOf(first[0].get("text")).?);
    try testing.expectEqualStrings("!git status", util.strOf(first[0].get("id")).?);
    try testing.expect(first[0].get("typingAt") == null);
    // Typed once the turn has ended: marked in the file before its first key, and gone from it once typed.
    try w.status("idle");
    w.f.read_at_paste = managedFile(&w);
    try w.flush();
    try expectTexts(&.{"git status"}, w.ran());
    try testing.expect(inputsOf(try saved(&w)) == null);
    const then = w.f.read_then.items[0];
    const marked = json.Value.asArray(inputsOf(try json.parse(w.al(), then)).?).?;
    try testing.expect(json.Value.asInt(marked[0].get("typingAt")) != null);
    // gasho-daemon stopped as it typed it: started again, it reads the file as it was then, and finds the message in
    // the transcript.
    w.f.read_at_paste = null;
    try restartWith(&w, then);
    try testing.expect((try waiting(&w))[0].recheck);
    const file = try emptyTranscript(&w);
    try record(&w, file, &.{try userLine(&w, "u1", "2099-01-01T00:00:00.000Z", "<bash-input>git status</bash-input>")});
    try w.flush();
    try testing.expectEqual(0, w.pending());
    try expectTexts(&.{"git status"}, w.ran());
    try testing.expect(inputsOf(try saved(&w)) == null);
}

test "a slash command begun before a restart is found in the transcript and not typed twice" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    try testing.expectEqual(true, (try w.send("/compact", "/compact")).queued);
    try w.status("idle");
    w.f.read_at_paste = managedFile(&w);
    try w.flush();
    const then = w.f.read_then.items[0];
    w.f.read_at_paste = null;
    try restartWith(&w, then);
    try testing.expect((try waiting(&w))[0].recheck);
    // Claude Code records a slash command as the command, not as a message.
    const file = try emptyTranscript(&w);
    try record(&w, file, &.{try userLine(&w, "u1", "2099-01-01T00:00:00.000Z", "<command-message>compact</command-message>\\n<command-name>/compact</command-name>\\n<command-args></command-args>")});
    try w.flush();
    try testing.expectEqual(0, w.pending());
    try expectTexts(&.{"/compact"}, w.submitted());
}

test "a text typed while claude works and begun before a restart is looked for once the work has ended" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    try observe(&w, "UserPromptSubmit");
    w.f.read_at_paste = managedFile(&w);
    _ = try w.send("r", "作業中に伝えたいこと");
    try expectTexts(&.{"作業中に伝えたいこと"}, w.submitted());
    // gasho-daemon stopped after its Enter, before it noted the text as typed. Claude Code holds the text in its own
    // queue until Claude takes it: the transcript does not have it yet.
    const then = w.f.read_then.items[0];
    const marked = json.Value.asArray(inputsOf(try json.parse(w.al(), then)).?).?;
    try testing.expect(json.Value.asInt(marked[0].get("typingAt")) != null);
    w.f.read_at_paste = null;
    try restartWith(&w, then);
    try testing.expect((try waiting(&w))[0].recheck);
    const file = try emptyTranscript(&w);
    // While Claude works, it is not looked for, nor typed again (it would be sent twice).
    try observe(&w, "UserPromptSubmit");
    w.settled();
    try w.flush();
    try testing.expectEqual(1, w.pending());
    try expectTexts(&.{"作業中に伝えたいこと"}, w.submitted());
    // Claude took it as it worked; the work has ended since.
    try record(&w, file, &.{try queuedLine(&w, "a1", "作業中に伝えたいこと")});
    try w.status("idle");
    try w.flush();
    try testing.expectEqual(0, w.pending());
    try expectTexts(&.{"作業中に伝えたいこと"}, w.submitted());
    try testing.expect(inputsOf(try saved(&w)) == null);
}

test "an input whose typing failed is looked for in the transcript before it is typed again" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try emptyTranscript(&w);
    // The terminal failed as the text was typed: whether it went in is not known.
    w.f.paste_fails = true;
    const r = try w.send("r", "届いたかわからない指示");
    try has(r.warning, "あとで送ります");
    const back = (try waiting(&w))[0];
    try testing.expect(back.recheck and back.typing_at != null);
    // As saved before its first key: a restart now would look for it as well.
    const kept = json.Value.asArray(inputsOf(try saved(&w)).?).?;
    try testing.expect(json.Value.asInt(kept[0].get("typingAt")) != null);
    // Claude Code has it: it is not typed again.
    try record(&w, file, &.{try userLine(&w, "u1", "2099-01-01T00:00:00.000Z", "届いたかわからない指示")});
    w.settled();
    try w.flush();
    try testing.expectEqual(0, w.pending());
    try testing.expectEqual(0, w.submitted().len);
    // One that Claude Code does not have is typed from the start, once.
    w.f.box.clearRetainingCapacity();
    w.f.queue.clearRetainingCapacity();
    w.f.paste_fails = true;
    _ = try w.send("r", "届かなかった指示");
    try testing.expect((try waiting(&w))[0].recheck);
    w.settled();
    try w.flush();
    try expectTexts(&.{"届かなかった指示"}, w.submitted());
    try testing.expectEqual(0, w.pending());
    // gasho-daemon's own input needs no look: it would send it again if it is still needed.
    w.f.paste_fails = true;
    try enqueue(&w, .{ .text = "/rename x", .auto = true });
    w.settled();
    w.flush() catch {};
    try testing.expect(!(try waiting(&w))[0].recheck);
}

test "inputs left a day ago are not typed after a restart and the next input tells so" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.l.save();
    // gasho-daemon went back to a version that kept the inputs without reading them, and up again a day later.
    const base = std.mem.trimEnd(u8, try fs.readFile(w.al(), io, managedFile(&w)), " \n]");
    try testing.expectEqual('}', base[base.len - 1]);
    const old = util.nowMs() - managed.INPUT_EXPIRY_MS - 1000;
    const with = struct {
        fn f(x: *World, head: []const u8, inputs: []const u8) !void {
            try restartWith(x, try std.fmt.allocPrint(x.al(), "{s},\"inputs\":{s}}}]", .{ head[0 .. head.len - 1], inputs }));
        }
    }.f;
    try with(&w, base, try std.fmt.allocPrint(w.al(), "[{{\"id\":\"r0\",\"text\":\"!git push --force\",\"savedAt\":{d}}}]", .{old}));
    try testing.expectEqual(0, w.pending());
    var r = try w.send("今の指示", "今の指示");
    try has(r.warning, "24 時間を過ぎた入力 1 件");
    try has(r.warning, "!git push --force");
    try expectTexts(&.{"今の指示"}, w.submitted());
    // Told once.
    try testing.expectEqual(null, (try w.send("次の指示", "次の指示")).warning);
    // A /rename tells it too, when it comes first.
    try with(&w, base, try std.fmt.allocPrint(w.al(), "[{{\"text\":\"古い指示\",\"savedAt\":{d}}},{{\"text\":\"もう一つの古い指示\",\"savedAt\":{d}}}]", .{ old, old }));
    r = try launch.rename(w.l, w.al(), SID, "新しい名前", "r1");
    try has(r.warning, "入力 2 件（「古い指示」など）");
}

test "a text sent as a goal is typed as claude codes goal command and a command is no goal" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const goal: input.Switches = .{ .goal = true };
    var r = try input.input(w.l, w.al(), "1", SID, "試験が通るまで直す", goal, &.{});
    try testing.expect(r.ok and r.warning == null and r.unapplied == null);
    r = try w.send("2", "ありがとう");
    try testing.expect(r.ok and r.warning == null);
    r = try input.input(w.l, w.al(), "3", SID, "/review", goal, &.{});
    try testing.expect(r.ok);
    try testing.expectEqualSlices(protocol.SwitchField, &.{.goal}, r.unapplied.?);
    try has(r.warning, "コマンド");
    try expectTexts(&.{ "/goal 試験が通るまで直す", "ありがとう", "/review" }, w.submitted());
}

// ---- switches ------------------------------------------------------------------------------------------------------

/// The session tracked as the picker's model at medium effort (typing).
fn switching(w: *World) !void {
    var info = state.newSession(.{ .session_id = SID, .cwd = w.t.dir });
    info.status = .idle;
    info.model = "Sonnet 5.5";
    info.effort = .medium;
    info.ultracode = false;
    try w.t.trackInfo(info);
}

fn tracked(w: *World) protocol.SessionInfo {
    w.t.c.mutex.lockUncancelable(io);
    defer w.t.c.mutex.unlock(io);
    return w.t.c.tracked.get(SID).?.info;
}

fn said(w: *World, line: []const u8) !usize {
    for (w.f.conversation.items, 0..) |l, i| {
        if (std.mem.eql(u8, l, line)) return i;
    }
    return error.TestUnexpectedResult;
}

test "when model is taken late nothing is typed behind it the next try closes the late picker and switches" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try switching(&w);
    w.f.enter_delay_ms = 900;
    const r = try input.input(w.l, w.al(), "r", SID, "はいと言って", .{ .model = "haiku" }, &.{});
    try testing.expect(r.ok);
    try testing.expectEqual(true, r.queued);
    try has(r.warning, "やり直します");
    try io.sleep(.fromMilliseconds(700), .awake);
    // The late Enter opened it; nothing was typed into it.
    try expectTexts(&.{}, w.submitted());
    try testing.expect(w.f.picker);
    w.f.enter_delay_ms = 0;
    w.settled();
    const out = (try input.flushInput(w.l, w.al(), SID)).?;
    try testing.expectEqualStrings("r", out.id.?);
    try testing.expectEqual(0, out.warnings.len);
    try testing.expectEqual(0, out.unapplied.len);
    try testing.expectEqual(4, w.f.model);
    try expectTexts(&.{"はいと言って"}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "an input with fast switches the model first then fast mode and then types the text" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try switching(&w);
    const r = try input.input(w.l, w.al(), "r", SID, "急いで直して", .{ .model = "opus", .fast = true }, &.{});
    try testing.expectEqual(null, r.unapplied);
    try expectTexts(&.{"急いで直して"}, w.submitted());
    try testing.expect(try said(&w, "❯ /model") < try said(&w, "❯ /fast on"));
    try testing.expect(w.f.fast);
    try testing.expectEqual(true, tracked(&w).fast);
    // Asked again with fast mode on: nothing to type before the text.
    const before = w.f.conversation.items.len;
    _ = try input.input(w.l, w.al(), "r", SID, "もう一度", .{ .fast = true }, &.{});
    try testing.expectEqual(before + 1, w.f.conversation.items.len);
}

test "an input reports only its own outcome not that of an earlier queued input" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try switching(&w);
    try enqueue(&w, .{ .id = "earlier", .text = "先の指示", .model = "fable" });
    const r = try w.send("r", "後の指示");
    try testing.expectEqual(null, r.warning);
    try testing.expectEqual(null, r.unapplied);
    try testing.expectEqual(true, r.queued);
    // The earlier one was switched to Fable first.
    try testing.expectEqual(2, w.f.model);
    try expectTexts(&.{"先の指示"}, w.submitted());
}

test "while claude works a text with or without files is typed at once a switch or a command and the texts behind it wait" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try switching(&w);
    try w.status("busy");
    try observe(&w, "UserPromptSubmit");
    // The name from the first message waits for the session to be idle; the text goes before it.
    try enqueue(&w, .{ .text = "/rename 名前", .auto = true });
    try testing.expectEqual(false, (try w.send("r", "ついでに README も直して")).queued);
    const queue = try waiting(&w);
    try testing.expectEqual(1, queue.len);
    try testing.expect(queue[0].auto);
    // A text with files, too (#96): Claude gets it as typed, @path and all, and opens the files itself.
    const file: protocol.InputFile = .{ .name = "a.png", .data = "eA==" };
    var r = try input.input(w.l, w.al(), "with-file", SID, "この画像を見て", .{}, &.{file});
    try testing.expectEqual(false, r.queued);
    try testing.expectEqual(null, r.warning);
    var typed: std.ArrayList([]const u8) = .empty;
    try typed.appendSlice(w.al(), w.submitted());
    try testing.expectEqual(2, typed.items.len);
    const at = std.mem.indexOf(u8, typed.items[1], "\n\n").?;
    try testing.expectEqualStrings("この画像を見て", typed.items[1][0..at]);
    const mention = typed.items[1][at + 2 ..];
    try testing.expect(mention[0] == '@' and std.mem.endsWith(u8, mention, "-1-a.png "));
    try testing.expectEqual(1, (try waiting(&w)).len);
    takeNext(&w);
    const cases = [_]struct { text: []const u8, files: bool, model: bool }{
        .{ .text = "/compact", .files = false, .model = false },
        .{ .text = "!git status", .files = false, .model = false },
        .{ .text = "/compact", .files = true, .model = false },
        .{ .text = "Opus で続けて", .files = false, .model = true },
        .{ .text = "Opus でこの画像を見て", .files = true, .model = true },
    };
    for (cases) |c| {
        const attached = [_]protocol.InputFile{.{ .name = try std.fmt.allocPrint(w.al(), "{d}.png", .{c.text.len}), .data = "eA==" }};
        r = try input.input(w.l, w.al(), c.text, SID, c.text, .{ .model = if (c.model) "opus" else null }, if (c.files) &attached else &.{});
        try testing.expectEqual(true, r.queued);
        try testing.expectEqual(true, (try w.send("後ろ", "後ろの指示")).queued);
        try expectTexts(typed.items, w.submitted());
        takeNext(&w);
        takeNext(&w);
    }
    // Esc, which would close the offer to set up auto mode, would stop Claude: the text waits.
    for ([_][]const u8{ RULE, " Teach auto mode about your environment?", " 1. Yes", " 2. Not now", " Enter to confirm · Esc to cancel" }) |line| w.f.add(&w.f.above, line);
    try testing.expectEqual(true, (try w.send("r", "もう一つ")).queued);
    try testing.expectEqual(0, w.escs());
    try w.status("idle");
    w.f.above.clearRetainingCapacity();
    try w.flush();
    try expectTexts(&.{"もう一つ"}, w.submitted()[2..]);
}

fn takeNext(w: *World) void {
    w.l.lock();
    defer w.l.unlock();
    _ = w.l.managed.next(w.al(), SID, false) catch unreachable;
}

const RULE = "──────────────────────────────────────────────────";

/// A tool call of the session starting: its PreToolUse, to be answered at once or when a hold ends.
const Call = struct {
    w: *World,
    reply: ?*hooks.Reply = null,
    waited_at_enter: bool = false,

    fn start(c: *Call, id: []const u8) !void {
        const text = try std.fmt.allocPrint(c.w.al(), "{{\"session_id\":\"{s}\",\"hook_event_name\":\"PreToolUse\",\"tool_use_id\":\"{s}\"}}", .{ SID, id });
        const reply = try hooks.Reply.create(gpa);
        const b = &c.w.t.c.busy;
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        b.tool_hold.preToolUse(io, try json.parse(c.w.al(), text), reply, util.nowMs());
        c.reply = reply;
    }

    fn pasted(ctx: *anyopaque) void {
        const c: *Call = @ptrCast(@alignCast(ctx));
        c.start("t2") catch unreachable;
        c.waited_at_enter = !c.reply.?.event.isSet();
    }

    /// The call went on; its Reply is given up.
    fn wentOn(c: *Call) !void {
        const reply = c.reply.?;
        try testing.expect(reply.event.isSet());
        // The waiting side's own reference.
        if (reply.refs.fetchSub(1, .acq_rel) == 1) {
            if (reply.body) |b| gpa.free(b);
            gpa.destroy(reply);
        }
        c.reply = null;
    }
};

/// The hold's clock moved on: what may open a dialog is `by` ms nearer its end.
fn forward(w: *World, by: i64) void {
    const b = &w.t.c.busy;
    b.mutex.lockUncancelable(io);
    defer b.mutex.unlock(io);
    if (b.tool_hold.calls.getPtr(SID)) |calls| {
        for (calls.values()) |*until| until.* -= by;
    }
    if (b.tool_hold.drawing.getPtr(SID)) |until| until.* -= by;
}

test "while claude works a text waits while a permission dialog may open and claudes next tool call waits until it is in" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    // Its hooks have not been seen to reach gasho-daemon (none came since it started): it waits until the work has
    // ended.
    try testing.expectEqual(true, (try w.send("一つ目", "一つ目")).queued);
    try observe(&w, "UserPromptSubmit");
    // A tool call has gone on to its permission check: it may open a dialog.
    var t1: Call = .{ .w = &w };
    try t1.start("t1");
    try t1.wentOn();
    try w.flush();
    try expectTexts(&.{}, w.submitted());
    {
        const text = try std.fmt.allocPrint(w.al(), "{{\"session_id\":\"{s}\",\"hook_event_name\":\"PostToolUse\",\"tool_use_id\":\"t1\"}}", .{SID});
        const b = &w.t.c.busy;
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        try b.tool_hold.observe(try json.parse(w.al(), text), util.nowMs());
    }
    // A tool call that starts while the text is typed goes on once Claude Code has taken the Enter.
    var t2: Call = .{ .w = &w };
    w.f.on_paste = Call.pasted;
    w.f.on_paste_ctx = &t2;
    try w.flush();
    try expectTexts(&.{"一つ目"}, w.submitted());
    try testing.expect(t2.waited_at_enter);
    try t2.wentOn();
    w.f.on_paste = null;
    // That one has not ended, but can no longer open a dialog after a while.
    try testing.expectEqual(true, (try w.send("二つ目", "二つ目")).queued);
    forward(&w, tool_hold.DIALOG_MAY_OPEN_MS - 2000);
    try w.flush();
    try expectTexts(&.{"一つ目"}, w.submitted());
    forward(&w, 2000);
    try w.flush();
    try expectTexts(&.{ "一つ目", "二つ目" }, w.submitted());
    // A dialog that has just opened may not be drawn yet; once it is, it is on the screen, and nothing is typed.
    try observe(&w, "PermissionRequest");
    try testing.expectEqual(true, (try w.send("三つ目", "三つ目")).queued);
    forward(&w, tool_hold.DIALOG_DRAWN_MS);
    try w.flush();
    try expectTexts(&.{ "一つ目", "二つ目", "三つ目" }, w.submitted());
}

// ---- the name from the first message ---------------------------------------------------------------------------------

const FIRST_MESSAGE =
    \\{"type":"user","uuid":"u1","timestamp":"2026-11-13T00:00:00.000Z","message":{"role":"user","content":"セッションの最初のメッセージから、セッション名を自動で変更されるようにしたい。"}}
;
const AI_TITLE =
    \\{"type":"ai-title","aiTitle":"セッション名の自動設定"}
;
const CUSTOM_TITLE =
    \\{"type":"custom-title","customTitle":"セッション名の自動設定"}
;
const NAMED = "セッション名の自動設定";
const RENAME = "/rename " ++ NAMED;

fn startedWithoutName(w: *World) ![]const u8 {
    {
        w.l.lock();
        defer w.l.unlock();
        const m = w.l.managed.getPtr(SID).?;
        m.name = "repo-gasho";
        m.auto_name = true;
    }
    // What a read of the transcript tells the write side.
    w.t.c.launched = w.l;
    return followed(w);
}

fn record_(w: *World) managed.ManagedSession {
    w.l.lock();
    defer w.l.unlock();
    return w.l.managed.get(SID).?.*;
}

fn poll(w: *World) !void {
    try reading.pollTails(w.t.c);
    w.t.d.tasks.await(io) catch {};
}

test "a session started without a name is named after its first message in gasho at once in claude code once idle" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try startedWithoutName(&w);
    try w.status("busy");
    try record(&w, file, &.{FIRST_MESSAGE});
    try poll(&w);
    try testing.expectEqualStrings("repo-gasho", record_(&w).name);
    try record(&w, file, &.{AI_TITLE});
    try poll(&w);
    w.settled();
    try testing.expectEqualStrings(NAMED, record_(&w).name);
    // Busy with the first message: the /rename waits, and is no input of anyone's waiting.
    try expectTexts(&.{}, w.submitted());
    var list = [_]protocol.SessionInfo{state.newSession(.{ .session_id = SID, .cwd = w.t.dir })};
    const shown = launch.view(w.l, w.al(), &list)[0];
    try testing.expectEqualStrings(NAMED, shown.name.?);
    try testing.expectEqual(null, shown.pending_inputs);
    try w.status("idle");
    try w.flush();
    try expectTexts(&.{RENAME}, w.submitted());
    // Not sent again before Claude Code records the name, nor after.
    try poll(&w);
    try testing.expectEqual(0, w.pending());
    try record(&w, file, &.{CUSTOM_TITLE});
    try poll(&w);
    try testing.expect(!record_(&w).auto_name);
    try record(&w, file, &.{"{\"type\":\"ai-title\",\"aiTitle\":\"別のタイトル\"}"});
    try poll(&w);
    try testing.expectEqualStrings(NAMED, record_(&w).name);
    try expectTexts(&.{RENAME}, w.submitted());
}

test "a read of the transcript while the rename is typed does not ask for it once more" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // Claude Code takes the Enter a while after it is pressed: the /rename is still being typed meanwhile.
    w.f.enter_delay_ms = 300;
    const file = try startedWithoutName(&w);
    try w.status("busy");
    try record(&w, file, &.{ FIRST_MESSAGE, AI_TITLE });
    try poll(&w);
    try w.status("idle");
    w.settled();
    // The /rename is on no queue while it is typed; the transcript is read meanwhile, with no name recorded yet.
    var typing = try io.concurrent(World.flush, .{&w});
    try io.sleep(.fromMilliseconds(100), .awake);
    try reading.pollTails(w.t.c);
    try typing.await(io);
    try io.sleep(.fromMilliseconds(400), .awake);
    try expectTexts(&.{RENAME}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "the name from the first message never empties a box someone is typing in and gives way to a name given in the terminal" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.setBox("端末で打っている途中");
    const file = try startedWithoutName(&w);
    try record(&w, file, &.{ FIRST_MESSAGE, AI_TITLE });
    try poll(&w);
    w.settled();
    try w.flush();
    try testing.expectEqualStrings("端末で打っている途中", w.f.box.items);
    try expectTexts(&.{}, w.submitted());
    try testing.expect((try waiting(&w))[0].auto);
    try record(&w, file, &.{"{\"type\":\"custom-title\",\"customTitle\":\"端末で付けた名前\"}"});
    try poll(&w);
    try testing.expectEqualStrings("端末で付けた名前", record_(&w).name);
    try testing.expectEqual(0, w.pending());
    try testing.expect(!record_(&w).auto_name);
}

test "a session renamed from gasho before its first message keeps that name" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try startedWithoutName(&w);
    try testing.expect((try launch.rename(w.l, w.al(), SID, "自分で付けた名前", "r1")).ok);
    try record(&w, file, &.{ FIRST_MESSAGE, AI_TITLE });
    try poll(&w);
    w.settled();
    try testing.expectEqualStrings("自分で付けた名前", record_(&w).name);
    try expectTexts(&.{"/rename 自分で付けた名前"}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "after a restart of gasho daemon a rename lost with the queue is sent again a name claude code recorded ends it" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const file = try startedWithoutName(&w);
    // Named in Gasho before the restart, but the /rename waiting was lost with it.
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.name = NAMED;
    }
    try record(&w, file, &.{ FIRST_MESSAGE, AI_TITLE });
    try poll(&w);
    w.settled();
    try expectTexts(&.{RENAME}, w.submitted());
    // Restarted again once Claude Code had recorded it: the transcript is read anew, and nothing is sent.
    try record(&w, file, &.{CUSTOM_TITLE});
    const kv = w.t.c.tracked.fetchOrderedRemove(SID).?;
    try reading.forgetConversations(w.t.c);
    try w.t.c.tracked.put(gpa, kv.key, kv.value);
    try w.t.follow(SID);
    {
        w.l.lock();
        defer w.l.unlock();
        _ = w.l.title_sent.remove(gpa, SID);
        w.l.managed.getPtr(SID).?.auto_name = true;
    }
    try poll(&w);
    w.settled();
    try testing.expect(!record_(&w).auto_name);
    try testing.expectEqual(0, w.pending());
    try expectTexts(&.{RENAME}, w.submitted());
}

// ---- goals and the orchestration tools -------------------------------------------------------------------------------

test "a chat a subtask and a reactions conversation are not given the orchestration tools and the text goes" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const m = record_(&w);
    var chat = m;
    chat.profile = "chat";
    var given = m;
    given.subtask = .{ .access = .edit, .isolation = .read };
    var reaction = m;
    reaction.cwd = try std.fmt.allocPrint(w.al(), "{s}/abc123", .{w.t.d.cfg.reactions_dir});
    for ([_]struct { m: managed.ManagedSession, why: []const u8 }{ .{ .m = chat, .why = "チャット" }, .{ .m = given, .why = "任された" }, .{ .m = reaction, .why = "Reaction" } }) |c| {
        {
            w.l.lock();
            defer w.l.unlock();
            w.l.managed.getPtr(SID).?.* = c.m;
        }
        const r = try input.input(w.l, w.al(), c.why, SID, c.why, .{ .orchestration = true }, &.{});
        try testing.expectEqualSlices(protocol.SwitchField, &.{.orchestration}, r.unapplied.?);
        try has(r.warning, c.why);
        try testing.expect(!record_(&w).orchestration);
    }
    try expectTexts(&.{ "チャット", "任された", "Reaction" }, w.submitted());
    {
        w.l.lock();
        defer w.l.unlock();
        var commander = given;
        commander.subtask.?.commander = true;
        w.l.managed.getPtr(SID).?.* = commander;
    }
    // One that went on with the work of another gives subtasks itself.
    try testing.expectEqual(null, try input.orchestrationRefused(w.l, w.al(), SID));
}

// ---- plan mode -------------------------------------------------------------------------------------------------------

fn plan(w: *World, on: bool, text: []const u8) !protocol.CommandResult {
    return input.input(w.l, w.al(), text, SID, text, .{ .plan = on }, &.{});
}

fn planOf(w: *World) ?bool {
    return tracked(w).plan;
}

fn beforePlan(w: *World) ?[]const u8 {
    return record_(w).before_plan;
}

test "an input puts claude code in plan mode before its text and back in the mode it was in" {
    for ([_][]const u8{ "acceptEdits", "manual", "auto" }) |mode| {
        var w: World = undefined;
        try w.init();
        defer w.deinit();
        try switching(&w);
        w.t.c.launched = w.l;
        w.f.mode = mode;
        var r = try plan(&w, true, "計画して");
        try testing.expect(r.ok and r.warning == null and r.unapplied == null);
        try testing.expectEqualStrings("plan", w.f.mode);
        try testing.expectEqual(true, planOf(&w));
        try testing.expect(try said(&w, "❯ /plan") < try said(&w, "❯ 計画して"));
        // Kept for a restart of gasho-daemon meanwhile.
        const kept = (try managed.readSaved(w.al(), io, managedFile(&w))).?;
        try testing.expectEqualStrings(mode, kept[0].before_plan.?);
        // It stays until it is switched back.
        _ = try w.send("続けて", "続けて");
        try testing.expectEqualStrings("plan", w.f.mode);
        r = try plan(&w, false, "進めて");
        try testing.expect(r.ok and r.warning == null);
        try testing.expectEqualStrings(mode, w.f.mode);
        try testing.expectEqual(null, planOf(&w));
        try expectTexts(&.{ "計画して", "続けて", "進めて" }, w.submitted());
        try testing.expectEqual(null, beforePlan(&w));
    }
}

test "plan mode that cannot be left for the mode before it stays and the text goes" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try switching(&w);
    w.t.c.launched = w.l;
    // Shift+Tab does not come by the mode before it, but by ones that ask the person about less.
    w.f.modes = &.{ "plan", "bypassPermissions", "acceptEdits" };
    w.f.mode = "plan";
    {
        w.l.lock();
        defer w.l.unlock();
        w.l.managed.getPtr(SID).?.before_plan = "manual";
    }
    var r = try plan(&w, false, "進めて");
    try testing.expectEqualSlices(protocol.SwitchField, &.{.plan}, r.unapplied.?);
    try has(r.warning, "前のモード");
    try testing.expectEqualStrings("plan", w.f.mode);
    try testing.expectEqual(true, planOf(&w));
    // A terminal started before gasho-daemon had Shift+Tab to press.
    w.f.old_host = true;
    r = try plan(&w, false, "もう一度");
    try testing.expectEqualSlices(protocol.SwitchField, &.{.plan}, r.unapplied.?);
    try has(r.warning, "端末");
    try testing.expectEqualStrings("plan", w.f.mode);
    try testing.expectEqual(true, planOf(&w));
    try expectTexts(&.{ "進めて", "もう一度" }, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "plan mode that claude code leaves or takes by itself shows by its hooks and its screen" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try switching(&w);
    w.t.c.launched = w.l;
    const inMode = struct {
        fn of(x: *World, mode: []const u8, extra: []const u8) !void {
            const text = try std.fmt.allocPrint(x.al(), "{{\"session_id\":\"{s}\",\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Read\",\"permission_mode\":\"{s}\"{s}}}", .{ SID, mode, extra });
            x.t.c.onHook(x.al(), try json.parse(x.al(), text));
        }
    }.of;
    try inMode(&w, "acceptEdits", "");
    try testing.expectEqual(null, planOf(&w));
    try testing.expectEqual(null, beforePlan(&w));
    try inMode(&w, "plan", "");
    try testing.expectEqual(true, planOf(&w));
    try testing.expectEqualStrings("acceptEdits", beforePlan(&w).?);
    // A subagent's mode is not the session's.
    try inMode(&w, "default", ",\"agent_id\":\"a1\"");
    try testing.expectEqual(true, planOf(&w));
    try inMode(&w, "default", "");
    try testing.expectEqual(null, planOf(&w));
    try testing.expectEqual(null, beforePlan(&w));
    w.f.mode = "plan";
    input.readManagedScreens(w.l, null);
    try testing.expectEqual(true, planOf(&w));
    w.f.mode = "auto";
    input.readManagedScreens(w.l, null);
    try testing.expectEqual(null, planOf(&w));
}

// ---- session.list --------------------------------------------------------------------------------------------------

test "session list has nothing asked once the sessions file says that it works again" {
    var f: answer.Fixture = undefined;
    var claude: answer.Asking = .{};
    defer claude.deinit();
    try f.init(claude.fake(), "waiting");
    defer f.deinit();
    f.c.launched = f.l;
    try f.askQuestion();
    var info = try f.shown();
    info.pid = std.c.getpid();
    try f.track(info);
    {
        f.c.mutex.lockUncancelable(io);
        defer f.c.mutex.unlock(io);
        f.c.watching = true;
    }
    f.c.first_refreshed.set(io);
    const listed = struct {
        fn of(x: *answer.Fixture) ![]const u8 {
            const v = (try control_session.onControl(x.l, x.a_(), "session.list", json.empty_object)).?;
            return json.stringifyAlloc(x.a_(), v);
        }
    }.of;
    try has(try listed(&f), "\"asks\"");
    // No refresh has found it yet.
    try f.setStatus("busy");
    const now = try listed(&f);
    try has(now, "\"status\":\"busy\"");
    try testing.expect(std.mem.indexOf(u8, now, "\"asks\"") == null);
    try testing.expectEqual(.waiting, (try f.shown()).status);
}

// ---- the shell, from a screen, `session send` and scheduled; a rename over /clear ------------------------------------

test "a command for the shell from a screen from session send and scheduled still runs" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const r = try w.send("r", "!git status");
    try testing.expect(r.ok);
    // `gasho-daemon session send`, as the control socket has it.
    const req = try json.parse(w.al(), "{\"op\":\"session.input\",\"sessionId\":\"" ++ SID ++ "\",\"text\":\"!git log\"}");
    const answered = (try control_session.onControl(w.l, w.al(), "session.input", req)).?;
    try has(try json.stringifyAlloc(w.al(), answered), "\"ok\":true");
    try scheduled_run.start(w.l);
    try testing.expect((try scheduled_run.scheduleCreate(w.l, w.al(), SID, "!git diff", util.nowMs() + 200)).ok);
    const end = util.nowMs() + 10_000;
    while (w.ran().len < 3) {
        if (util.nowMs() > end) return error.TestUnexpectedResult;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    try expectTexts(&.{ "git status", "git log", "git diff" }, w.ran());
    try expectTexts(&.{}, w.submitted());
}

test "a rename that waits while clear gives the session a new id waits under the new id" {
    const NEW = "11111111-2222-3333-4444-666666666667";
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    // /clear while the new name is saved.
    w.l.save_lock.lockUncancelable(io);
    var renaming = try io.concurrent(launch.rename, .{ w.l, w.al(), SID, "y", "r1" });
    try io.sleep(.fromMilliseconds(100), .awake);
    {
        w.l.lock();
        defer w.l.unlock();
        try testing.expect(try w.l.managed.rekey(SID, NEW));
    }
    w.l.save_lock.unlock(io);
    const r = try renaming.await(io);
    try testing.expectEqual(true, r.queued);
    w.l.lock();
    defer w.l.unlock();
    const queue = try w.l.managed.waiting(w.al(), NEW);
    try testing.expectEqual(1, queue.len);
    try testing.expectEqualStrings("/rename y", queue[0].text);
    try testing.expectEqual(0, w.l.managed.pending(SID));
}
