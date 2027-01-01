// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of senju/tests.rs and senju/tools/tests.rs.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const Why = @import("../../base/why.zig").Why;
const protocol = @import("../../proto/protocol.zig");
const senju = @import("../senju.zig");
const tools = senju.tools;
const Access = senju.Access;
const testing = std.testing;

const MACHINE = "m1";

/// An Access with its arena: what the calls give lives until the end of the test.
const T = struct {
    arena: std.heap.ArenaAllocator,
    a: Access,
    /// The receivers not yet released.
    held: std.ArrayList(*senju.Waiter) = .empty,

    fn init(t: *T, devices: []const protocol.SenjuInfo) !void {
        t.* = .{ .arena = .init(testing.allocator), .a = .init(testing.allocator, testing.io) };
        _ = try t.set(devices);
    }

    fn deinit(t: *T) void {
        for (t.held.items) |w| w.release();
        t.a.deinit(testing.allocator);
        t.arena.deinit();
    }

    fn al(t: *T) Allocator {
        return t.arena.allocator();
    }

    fn set(t: *T, devices: []const protocol.SenjuInfo) !senju.Changed {
        return t.a.setDevices(t.al(), devices, MACHINE);
    }

    fn decide(t: *T, session: []const u8, device: []const u8, level: protocol.ScreenLevel, now: i64) !senju.Decision {
        const d = try t.a.decide(t.al(), try t.me(session), device, level, now);
        if (d == .ask) try t.held.append(t.al(), d.ask.answer);
        return d;
    }

    fn me(t: *T, session: []const u8) !protocol.ScreenSession {
        return .{ .machine = MACHINE, .session_id = session, .name = try std.fmt.allocPrint(t.al(), "{s} の名前", .{session}) };
    }

    fn wait(t: *T, w: *senju.Waiter) !senju.Answer {
        return w.wait(testing.io, t.al(), .fromSeconds(5));
    }

    fn questions(t: *T, session: []const u8) ![]const protocol.PermissionRequestInfo {
        return t.a.questionsOf(t.al(), session);
    }

    fn answer(t: *T, session: []const u8, id: []const u8, decision: protocol.PermissionDecision, message: ?[]const u8) !bool {
        var why: Why = .{};
        return t.a.answer(t.al(), session, id, decision, message, &why);
    }
};

fn senjuInfo(comptime id: []const u8, policy: protocol.SenjuPolicy) protocol.SenjuInfo {
    return .{ .connected = true, .id = id, .name = id ++ "-pc", .policy = policy, .screens = &.{} };
}

fn expectRefused(d: senju.Decision, kind: protocol.ScreenRefusalKind) !void {
    try testing.expect(d == .refused);
    try testing.expectEqual(kind, d.refused.kind);
}

fn expectGo(d: senju.Decision) !void {
    try testing.expect(d == .go);
    try testing.expect(d.go == null);
}

test "screenshot and zoom view and the rest operate" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const view = [_][]const u8{ "{\"type\":\"screenshot\"}", "{\"type\":\"zoom\",\"x\":0,\"y\":0,\"width\":10,\"height\":10}" };
    const operate = [_][]const u8{
        "{\"type\":\"click\",\"x\":1,\"y\":2}",
        "{\"type\":\"type_text\",\"text\":\"日本語\"}",
        "{\"type\":\"key\",\"keys\":\"ctrl+s\"}",
        "{\"type\":\"scroll\",\"x\":1,\"y\":2,\"dx\":0,\"dy\":3}",
        "{\"type\":\"move\",\"x\":1,\"y\":2}",
        "{\"type\":\"drag\",\"x\":1,\"y\":2,\"toX\":3,\"toY\":4}",
    };
    for (view) |c| try testing.expectEqual(protocol.ScreenLevel.view, senju.levelOf(try protocol.parse(protocol.ScreenCommand, a, c)));
    for (operate) |c| try testing.expectEqual(protocol.ScreenLevel.operate, senju.levelOf(try protocol.parse(protocol.ScreenCommand, a, c)));
}

test "decide refuses a senju that is stopped waits for the person or is not connected before anything else" {
    var stopped = senjuInfo("a", .operate);
    stopped.stopped = true;
    var human = senjuInfo("b", .operate);
    human.needs_human = "UAC の確認に答えてください";
    var away = senjuInfo("c", .operate);
    away.connected = false;
    var t: T = undefined;
    try t.init(&.{ stopped, human, away });
    defer t.deinit();
    // Even with the policy that asks nothing, and a grant.
    try t.a.grant("s1", "b", .operate);
    try t.a.grant("s1", "c", .operate);
    try expectRefused(try t.decide("s1", "a", .view, 1), .stopped);
    try expectRefused(try t.decide("s1", "b", .view, 1), .needsHuman);
    try expectRefused(try t.decide("s1", "c", .view, 1), .offline);
    // One not registered.
    try expectRefused(try t.decide("s1", "z", .view, 1), .offline);
}

test "decide refuses with the policy off and lets through what the policy asks nothing for" {
    var t: T = undefined;
    try t.init(&.{ senjuInfo("off", .off), senjuInfo("ask", .ask), senjuInfo("view", .view), senjuInfo("operate", .operate) });
    defer t.deinit();
    // "off": refused, not even asked (and a grant does not let it through).
    try t.a.grant("s1", "off", .operate);
    try expectRefused(try t.decide("s1", "off", .view, 1), .policy);
    // "view": viewing goes, operating is asked for.
    try expectGo(try t.decide("s1", "view", .view, 1));
    try testing.expect(try t.decide("s1", "view", .operate, 1) == .ask);
    // "operate": both go.
    try expectGo(try t.decide("s1", "operate", .view, 1));
    try expectGo(try t.decide("s1", "operate", .operate, 1));
    // "ask": both are asked for.
    try testing.expect(try t.decide("s1", "ask", .view, 1) == .ask);
}

test "a grant lets its level through and operating has viewing in it" {
    var t: T = undefined;
    try t.init(&.{senjuInfo("a", .ask)});
    defer t.deinit();
    try t.a.grant("s1", "a", .view);
    try expectGo(try t.decide("s1", "a", .view, 1));
    try testing.expect(try t.decide("s1", "a", .operate, 1) == .ask);
    try t.a.grant("s1", "a", .operate);
    try expectGo(try t.decide("s1", "a", .operate, 1));
    try expectGo(try t.decide("s1", "a", .view, 1));
    // A grant does not fall by a lower one; another session has none.
    try t.a.grant("s1", "a", .view);
    try testing.expectEqual(protocol.ScreenLevel.operate, t.a.granted("s1", "a").?);
    try testing.expect(try t.decide("s2", "a", .view, 1) == .ask);
    const g = (try t.a.grantsOf(t.al(), "s1")).?;
    try testing.expectEqualStrings("a", g[0].device);
    try testing.expectEqualStrings("a-pc", g[0].device_name);
    try testing.expectEqual(protocol.ScreenLevel.operate, g[0].level);
}

test "allow lets this call go once with the questions id" {
    var t: T = undefined;
    try t.init(&.{senjuInfo("a", .ask)});
    defer t.deinit();
    const d = try t.decide("s1", "a", .view, 5);
    try testing.expect(d.ask.new);
    const id = d.ask.id;
    // The question, as the session's permissionRequests show it.
    const q = try t.questions("s1");
    try testing.expectEqual(1, q.len);
    const s = q[0].screen.?;
    try testing.expectEqualStrings("a", s.device);
    try testing.expectEqualStrings("a-pc", s.device_name);
    try testing.expectEqual(protocol.ScreenLevel.view, s.level);
    try testing.expect(s.holder == null);
    try testing.expectEqualStrings("このセッションのあいだ、画面を見る", q[0].always.?);
    try testing.expect(std.mem.startsWith(u8, id, senju.QUESTION_PREFIX));
    try testing.expectEqual(true, try t.answer("s1", id, .allow, null));
    try testing.expectEqualStrings(id, (try t.wait(d.ask.answer)).once);
    // Once only: the next call is asked again.
    try testing.expectEqual(0, (try t.questions("s1")).len);
    try testing.expect(t.a.granted("s1", "a") == null);
    try testing.expect(try t.decide("s1", "a", .view, 6) == .ask);
    // An answer to it again, or by another session, is refused.
    try testing.expectError(error.Failed, t.answer("s1", id, .allow, null));
}

test "always grants the level for the session and deny refuses without asking again" {
    var t: T = undefined;
    try t.init(&.{senjuInfo("a", .ask)});
    defer t.deinit();
    const d = try t.decide("s1", "a", .operate, 1);
    const id = d.ask.id;
    // The same question while it is open: waited on, not asked twice.
    const d2 = try t.decide("s1", "a", .operate, 2);
    try testing.expectEqualStrings(id, d2.ask.id);
    try testing.expect(!d2.ask.new);
    try testing.expectEqual(1, (try t.questions("s1")).len);
    try testing.expectError(error.Failed, t.answer("s2", id, .always, null));
    try testing.expectEqual(true, try t.answer("s1", id, .always, null));
    try testing.expect(try t.wait(d.ask.answer) == .always);
    try testing.expect(try t.wait(d2.ask.answer) == .always);
    try expectGo(try t.decide("s1", "a", .operate, 3));

    const e = try t.decide("s2", "a", .view, 1);
    try testing.expectEqual(true, try t.answer("s2", e.ask.id, .deny, "いまは触らないで"));
    try testing.expectEqualStrings("いまは触らないで", (try t.wait(e.ask.answer)).denied.?);
    // Not asked again in this session: viewing, nor operating (which views).
    try expectRefused(try t.decide("s2", "a", .view, 2), .denied);
    try expectRefused(try t.decide("s2", "a", .operate, 2), .denied);
    try testing.expectEqual(0, (try t.questions("s2")).len);
    // A grant from the session's card (screen.grant) lifts the refusal.
    try t.a.grant("s2", "a", .view);
    try expectGo(try t.decide("s2", "a", .view, 3));
}

test "a refusal to operate still lets viewing be asked" {
    var t: T = undefined;
    try t.init(&.{senjuInfo("a", .ask)});
    defer t.deinit();
    const d = try t.decide("s1", "a", .operate, 1);
    _ = try t.answer("s1", d.ask.id, .deny, null);
    try expectRefused(try t.decide("s1", "a", .operate, 2), .denied);
    try testing.expect(try t.decide("s1", "a", .view, 2) == .ask);
}

test "with another session operating allow is not offered and always moves the grant" {
    var held = senjuInfo("a", .ask);
    held.operator = .{ .machine = MACHINE, .session_id = "s1", .name = "s1 の名前" };
    var t: T = undefined;
    try t.init(&.{held});
    defer t.deinit();
    try t.a.grant("s1", "a", .operate);
    // The holder itself goes as granted.
    try expectGo(try t.decide("s1", "a", .operate, 1));
    // Another session is asked whether to move it.
    const d = try t.decide("s2", "a", .operate, 1);
    const q = (try t.questions("s2"))[0];
    try testing.expectEqualStrings("s1", q.screen.?.holder.?.session_id);
    try testing.expectEqualStrings("このセッションのあいだ、画面を操作する（ほかのセッションから移す）", q.always.?);
    try testing.expectEqualStrings("a-pcの画面を操作する（いまは「s1 の名前」が操作できます）", q.summary.?);
    // "allow" is not taken; the question stays.
    try testing.expectError(error.Failed, t.answer("s2", d.ask.id, .allow, null));
    try testing.expectEqual(1, (try t.questions("s2")).len);
    // Viewing is not held.
    for (try t.questions("s2")) |x| try testing.expectEqual(protocol.ScreenLevel.operate, x.screen.?.level);
    _ = try t.answer("s2", d.ask.id, .always, null);
    try testing.expect(try t.wait(d.ask.answer) == .always);
    try testing.expectEqual(protocol.ScreenLevel.operate, t.a.granted("s2", "a").?);
    // The Gasho server tells the new operator: the session that had it keeps viewing only.
    held.operator = .{ .machine = MACHINE, .session_id = "s2", .name = "s2 の名前" };
    const changed = try t.set(&.{held});
    try testing.expectEqual(1, changed.sessions.len);
    try testing.expectEqualStrings("s1", changed.sessions[0]);
    try testing.expectEqual(protocol.ScreenLevel.view, t.a.granted("s1", "a").?);
    try testing.expectEqual(protocol.ScreenLevel.operate, t.a.granted("s2", "a").?);
    // A session of another machine with the same id is another session.
    var other = senjuInfo("b", .ask);
    other.operator = .{ .machine = "m2", .session_id = "s2" };
    var u: T = undefined;
    try u.init(&.{other});
    defer u.deinit();
    try testing.expect(try u.decide("s2", "b", .operate, 1) == .ask);
    try testing.expect((try u.questions("s2"))[0].screen.?.holder != null);
}

test "an allow that comes after its call stopped waiting lets the next call go once" {
    var t: T = undefined;
    try t.init(&.{senjuInfo("a", .ask)});
    defer t.deinit();
    const d = try t.decide("s1", "a", .view, 1);
    t.held.pop().?.release();
    try testing.expectEqual(false, try t.answer("s1", d.ask.id, .allow, null));
    const e = try t.decide("s1", "a", .view, 2);
    try testing.expectEqualStrings(d.ask.id, e.go.?);
    try testing.expect(try t.decide("s1", "a", .view, 3) == .ask);
}

fn both(t: *T, session: []const u8) !void {
    try t.a.grant(session, "a", .operate);
    try t.a.grant(session, "b", .view);
}

const two = [_]protocol.SenjuInfo{ senjuInfo("a", .ask), senjuInfo("b", .ask) };

test "grants go when the session ends at revoke when the senju stops and when it is off or removed" {
    // 1. The session ends: its grants, refusals and questions go; its waiting calls are told.
    {
        var t: T = undefined;
        try t.init(&two);
        defer t.deinit();
        try both(&t, "s1");
        const d = try t.decide("s9", "a", .view, 1);
        try testing.expect(t.a.endSession("s1"));
        try testing.expect(try t.a.grantsOf(t.al(), "s1") == null);
        try testing.expect(t.a.endSession("s9"));
        try testing.expect(try t.wait(d.ask.answer) == .gone);
        try testing.expectEqual(0, (try t.a.sessions(t.al())).len);
    }
    // 2. screen.revoke: that Senju's only; the next call is asked again.
    {
        var t: T = undefined;
        try t.init(&two);
        defer t.deinit();
        try both(&t, "s1");
        try testing.expect(t.a.revoke("s1", "a"));
        try testing.expect(t.a.granted("s1", "a") == null);
        try testing.expectEqual(protocol.ScreenLevel.view, t.a.granted("s1", "b").?);
        try testing.expect(try t.decide("s1", "a", .view, 1) == .ask);
        try testing.expect(!t.a.revoke("s1", "a"));
    }
    // 3. The Senju stops: every grant of it goes, and its questions.
    {
        var t: T = undefined;
        try t.init(&two);
        defer t.deinit();
        try both(&t, "s1");
        try both(&t, "s2");
        const d = try t.decide("s3", "a", .view, 1);
        var stopped = two;
        stopped[0].stopped = true;
        const changed = try t.set(&stopped);
        try testing.expectEqual(3, changed.sessions.len);
        for ([_][]const u8{ "s1", "s2", "s3" }, changed.sessions) |want, got| try testing.expectEqualStrings(want, got);
        try testing.expect(t.a.granted("s1", "a") == null);
        try testing.expect(t.a.granted("s2", "a") == null);
        try testing.expectEqual(protocol.ScreenLevel.view, t.a.granted("s1", "b").?);
        try testing.expectEqual(protocol.ScreenRefusalKind.stopped, (try t.wait(d.ask.answer)).gone.kind);
        // Back again: asked again, not let through.
        _ = try t.set(&two);
        try testing.expect(try t.decide("s1", "a", .view, 2) == .ask);
    }
    // Its policy "off", or it is no longer registered: the same.
    {
        var t: T = undefined;
        try t.init(&two);
        defer t.deinit();
        try both(&t, "s1");
        var off = two;
        off[1].policy = .off;
        _ = try t.set(&off);
        try testing.expect(t.a.granted("s1", "b") == null);
        _ = try t.set(&.{senjuInfo("b", .ask)});
        try testing.expect(try t.a.grantsOf(t.al(), "s1") == null);
    }
    // Only disconnected: kept (the Gasho server keeps its record too).
    {
        var t: T = undefined;
        try t.init(&two);
        defer t.deinit();
        try both(&t, "s1");
        var away = two;
        away[0].connected = false;
        try testing.expectEqual(0, (try t.set(&away)).sessions.len);
        try testing.expectEqual(protocol.ScreenLevel.operate, t.a.granted("s1", "a").?);
    }
    // 4. Another session is given the Senju to operate: see "with another session operating …".
    // 5. gasho-daemon restarts: Access lives in memory only.
    // notAllowed from the Gasho server: the grant goes and the person is asked again.
    {
        var t: T = undefined;
        try t.init(&two);
        defer t.deinit();
        try both(&t, "s1");
        t.a.forgetDevice("s1", "a");
        try testing.expect(try t.decide("s1", "a", .operate, 1) == .ask);
    }
}

test "pick takes the only senju or the one named" {
    var why: Why = .{};
    var none: T = undefined;
    try none.init(&.{});
    defer none.deinit();
    try testing.expectError(error.Failed, none.a.pick(none.al(), null, &why));
    var one: T = undefined;
    try one.init(&.{senjuInfo("a", .ask)});
    defer one.deinit();
    try testing.expectEqualStrings("a", (try one.a.pick(one.al(), null, &why)).id);
    var t: T = undefined;
    try t.init(&two);
    defer t.deinit();
    try testing.expectError(error.Failed, t.a.pick(t.al(), null, &why));
    try testing.expect(std.mem.find(u8, why.text, "screen_devices") != null);
    try testing.expectEqualStrings("b", (try t.a.pick(t.al(), "b", &why)).id);
    try testing.expectEqualStrings("b", (try t.a.pick(t.al(), "b-pc", &why)).id);
    try testing.expectError(error.Failed, t.a.pick(t.al(), "c", &why));
}

// ---- senju/tools/tests.rs ------------------------------------------------------------------------------------------

test "the tools are listed by their names with short descriptions" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const list = try tools.list(arena.allocator());
    try testing.expectEqual(tools.NAMES.len, list.len);
    var read_only: std.ArrayList([]const u8) = .empty;
    for (list, tools.NAMES) |t, name| {
        try testing.expectEqualStrings(name, t.get("name").?.string);
        // Every session that has them carries them: a line each.
        try testing.expect(try std.unicode.utf8CountCodepoints(t.get("description").?.string) <= 60);
        try testing.expectEqualStrings("object", t.get("inputSchema").?.get("type").?.string);
        if (t.get("annotations").?.get("readOnlyHint").?.bool) try read_only.append(arena.allocator(), name);
    }
    // Viewing, the list and wait change nothing.
    for ([_][]const u8{ "screen_screenshot", "screen_zoom", "screen_devices", "screen_wait" }, read_only.items) |want, got| {
        try testing.expectEqualStrings(want, got);
    }
    try testing.expectEqual(4, read_only.items.len);
}

fn commandOf(a: Allocator, name: []const u8, args: []const u8, why: *Why) !tools.Call {
    return tools.commandOf(a, name, try json.parse(a, args), why);
}

test "a call becomes the command of its tool and names its senju" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const click = try commandOf(a, "screen_click", "{\"device\":\"pc\",\"x\":10,\"y\":20,\"count\":2}", &why);
    try testing.expectEqualStrings("pc", click.device.?);
    try testing.expectEqualStrings("{\"type\":\"click\",\"count\":2,\"x\":10,\"y\":20}", try protocol.stringify(a, click.command));
    const typed = try commandOf(a, "screen_type_text", "{\"text\":\"こんにちは\"}", &why);
    try testing.expect(typed.device == null);
    try testing.expectEqualStrings("こんにちは", typed.command.type_text.text);
    const shot = try commandOf(a, "screen_screenshot", "null", &why);
    try testing.expectEqualStrings("{\"type\":\"screenshot\"}", try protocol.stringify(a, shot.command));
    const drag = try commandOf(a, "screen_drag", "{\"x\":1,\"y\":2,\"toX\":3,\"toY\":4}", &why);
    try testing.expectEqual(3, drag.command.drag.to_x);
    try testing.expectEqual(4, drag.command.drag.to_y);

    // What is wrong is said: a field missing, one not known, a value of another kind, a tool that sends nothing.
    const wrong = [_][3][]const u8{
        .{ "screen_click", "{\"x\":1}", "引数が違います：missing field `y`" },
        .{ "screen_click", "{\"x\":1,\"y\":2,\"z\":3}", "引数が違います：unknown field `z`, expected one of `button`, `count`, `modifiers`, `screen`, `screenshot`, `x`, `y`" },
        .{ "screen_key", "{\"keys\":1}", "引数が違います：invalid type: integer `1`, expected a string" },
        .{ "screen_click", "{\"device\":1,\"x\":1,\"y\":2}", "device は文字列で渡します。" },
        .{ "screen_devices", "{}", "画面の命令ではありません：screen_devices" },
        .{ "screen_wait", "{}", "画面の命令ではありません：screen_wait" },
        .{ "click", "{\"x\":1,\"y\":2}", "画面の命令ではありません：click" },
        .{ "screen_click", "[1]", "引数はオブジェクトで渡します。" },
        // Not in the Rust tests: serde's words.
        .{ "screen_type_text", "{\"nope\":1}", "引数が違います：unknown field `nope`, expected `screenshot` or `text`" },
        .{ "screen_click", "{\"x\":\"1\",\"y\":2}", "引数が違います：invalid type: string \"1\", expected an integer (a finite number is rounded)" },
        .{ "screen_key", "{\"keys\":\"a\",\"screenshot\":1.5}", "引数が違います：invalid type: floating point `1.5`, expected a boolean" },
        .{ "screen_move", "{\"x\":1e19,\"y\":2}", "引数が違います：10000000000000000000 is out of the range of i64" },
    };
    for (wrong) |w| {
        try testing.expectError(error.Failed, commandOf(a, w[0], w[1], &why));
        try testing.expectEqualStrings(w[2], why.text);
    }
}

test "the answer has the image and says what its pixels are" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const image: protocol.ScreenImage = .{ .data = "iVBOR", .height = 900, .mime = "image/png", .screen = "0", .width = 1440 };
    var x = try tools.answerOf(a, .{ .screenshot = .{} }, "pc", .{ .image = image, .text = "落ち着くまで 300 ms 待った" });
    try testing.expect(!x.get("isError").?.bool);
    try testing.expectEqualStrings("{\"type\":\"image\",\"data\":\"iVBOR\",\"mimeType\":\"image/png\"}", try json.stringifyAlloc(a, x.get("content").?.array.items[0]));
    var text = x.get("content").?.array.items[1].get("text").?.string;
    try testing.expectEqualStrings("pcの画面 1440x900 画素（画面 0）。座標は、この画像の画素のまま渡す（左上が原点）。\n落ち着くまで 300 ms 待った", text);

    // A zoom's image is not of the screen's pixels: how to turn them into the screen's is said.
    var small = image;
    small.width = 800;
    small.height = 400;
    x = try tools.answerOf(a, .{ .zoom = .{ .x = 100, .y = 50, .width = 200, .height = 100 } }, "pc", .{ .image = small });
    text = x.get("content").?.array.items[1].get("text").?.string;
    try testing.expect(std.mem.find(u8, text, "画面の画素ではない") != null);
    try testing.expect(std.mem.find(u8, text, "(100 + px×200/800, 50 + py×100/400)") != null);
    try testing.expect(std.mem.find(u8, text, "x=100〜300、y=50〜150 を拡大した 800x400 の画像（画面 0）") != null);

    // Refused: an error, with its reason.
    x = try tools.answerOf(a, .{ .screenshot = .{} }, "pc", .{ .refused = senju.refusal(.stopped, "止められています") });
    try testing.expect(x.get("isError").?.bool);
    try testing.expectEqualStrings("止められています", x.get("content").?.array.items[0].get("text").?.string);
}

test "outside a session gasho started a call is an error that says so" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var x = try tools.callDaemon(a, testing.io, tools.CALL_OP, "screen_screenshot", json.empty_object, .{});
    try testing.expect(x.get("isError").?.bool);
    try testing.expect(std.mem.find(u8, x.get("content").?.array.items[0].get("text").?.string, "Gasho が起動したセッション") != null);
    // gasho-daemon does not answer.
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "gasho-senju-");
    defer dir.deinit();
    x = try tools.callDaemon(a, testing.io, tools.CALL_OP, "screen_screenshot", json.empty_object, .{ .key = "k", .socket = try dir.join(a, "none.sock") });
    try testing.expect(x.get("isError").?.bool);
    try testing.expectEqualStrings(
        "gasho-daemon に届きませんでした（No such file or directory (os error 2)）。gasho-daemon が動いていないか、更新の途中かもしれません。少し待ってから、もう一度呼びます。",
        x.get("content").?.array.items[0].get("text").?.string,
    );
}

fn serveOne(server: *Io.net.Server, line: *Io.Writer.Allocating) !void {
    const io = testing.io;
    const stream = try server.accept(io);
    defer stream.close(io);
    var in_buffer: [1024]u8 = undefined;
    var reader = stream.reader(io, &in_buffer);
    _ = try reader.interface.streamDelimiter(&line.writer, '\n');
    var out_buffer: [1024]u8 = undefined;
    var writer = stream.writer(io, &out_buffer);
    try writer.interface.writeAll("{\"ok\":true,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}],\"isError\":false}}\n");
    try writer.interface.flush();
}

test "a call goes to the control socket with the sessions key" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gasho-senju-");
    defer dir.deinit();
    const path = try dir.join(a, "c.sock");
    const address = try Io.net.UnixAddress.init(path);
    var server = try address.listen(io, .{});
    defer server.deinit(io);
    var line: Io.Writer.Allocating = .init(testing.allocator);
    defer line.deinit();
    var served = try io.concurrent(serveOne, .{ &server, &line });
    defer served.cancel(io) catch {};
    const x = try tools.callDaemon(a, io, tools.CALL_OP, "screen_key", try json.parse(a, "{\"keys\":\"Return\"}"), .{ .key = "the-key", .socket = path });
    try served.await(io);
    try testing.expectEqualStrings("ok", x.get("content").?.array.items[0].get("text").?.string);
    try testing.expectEqualStrings("{\"op\":\"screen.call\",\"key\":\"the-key\",\"tool\":\"screen_key\",\"arguments\":{\"keys\":\"Return\"}}", line.written());
}
