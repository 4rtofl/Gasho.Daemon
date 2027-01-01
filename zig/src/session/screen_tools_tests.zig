// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of daemon/screen/tests.rs, and of the parts of screen_tools.zig.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const hubs = @import("../core/hub.zig");
const control = @import("../core/control.zig");
const senju = @import("../visual/senju.zig");
const answering = @import("answering.zig");
const state = @import("state.zig");
const screen_tools = @import("screen_tools.zig");
const ScreenTools = screen_tools.ScreenTools;
const testing = std.testing;

const SID = "s-1";

const Fake = struct {
    emitted: std.atomic.Value(u32) = .init(0),
    /// The last line told to a session, and whether there is one.
    told: [512]u8 = undefined,
    told_len: std.atomic.Value(usize) = .init(0),

    fn managedSessionId(_: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        return if (std.mem.eql(u8, id, SID)) SID else null;
    }
    fn codexOrAcpHas(_: *anyopaque, _: []const u8) bool {
        return false;
    }
    fn emitSessions(ctx: *anyopaque) void {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        _ = f.emitted.fetchAdd(1, .seq_cst);
    }
    fn tell(ctx: *anyopaque, _: Allocator, _: []const u8, _: []const u8, line: []const u8) Allocator.Error!?[]const u8 {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        const n = @min(line.len, f.told.len);
        @memcpy(f.told[0..n], line[0..n]);
        f.told_len.store(n, .seq_cst);
        return null;
    }
    const vtable: screen_tools.Host.VTable = .{
        .managedSessionId = managedSessionId,
        .codexOrAcpHas = codexOrAcpHas,
        .emitSessions = emitSessions,
        .tell = tell,
    };
};

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    hub: *hubs.Hub,
    group: Io.Group = .init,
    fake: Fake = .{},
    tools: *ScreenTools = undefined,

    fn init(f: *Fixture) !void {
        const io = testing.io;
        const gpa = testing.allocator;
        f.* = .{ .arena = .init(gpa), .dir = try fs.TempDir.init(io, gpa, "gasho-screen-"), .hub = try hubs.Hub.init(gpa, io) };
        f.hub.ready.store(true, .seq_cst);
        f.tools = try f.open();
    }

    fn open(f: *Fixture) !*ScreenTools {
        return ScreenTools.create(testing.allocator, testing.io, f.hub, &f.group, .{ .ctx = &f.fake, .vtable = &Fake.vtable }, f.dir.path, "m");
    }

    fn deinit(f: *Fixture) void {
        f.group.cancel(testing.io);
        f.tools.destroy();
        f.hub.deinit();
        f.dir.deinit();
        f.arena.deinit();
    }

    fn call(f: *Fixture, key: []const u8, tool: []const u8, arguments: []const u8) !json.Value {
        const a = f.arena.allocator();
        var why: Why = .{};
        const text = try std.fmt.allocPrint(a, "{{\"op\":\"screen.call\",\"key\":\"{s}\",\"tool\":\"{s}\",\"arguments\":{s}}}", .{ key, tool, arguments });
        const req = try control.parseRequest(a, try json.parse(a, text), screen_tools.parseCall, &why);
        return f.tools.call(a, req);
    }

    /// A Senju "pc" (dev-1), and the session SID with the key "k".
    fn ready(f: *Fixture, policy: protocol.SenjuPolicy) !void {
        _ = try f.tools.onHubMessage(.{ .senju = .{ .devices = &.{senjuOf(policy)} } });
        try f.tools.bindKey("k", SID);
    }

    /// A call of the key "k" that goes on beside the test.
    fn start(f: *Fixture, tool: []const u8, arguments: []const u8) !Io.Future(@typeInfo(@TypeOf(Fixture.call)).@"fn".return_type.?) {
        return testing.io.concurrent(Fixture.call, .{ f, "k", tool, arguments });
    }

    /// The next message of the kind sent to the Gasho server: those before it are passed over.
    fn nextOf(f: *Fixture, kind: []const u8) !json.Value {
        const a = f.arena.allocator();
        const h = f.hub;
        for (0..500) |_| {
            while (true) {
                const text = text: {
                    h.mutex.lockUncancelable(h.io);
                    defer h.mutex.unlock(h.io);
                    if (h.out.items.len == 0) break;
                    const t = h.out.orderedRemove(0);
                    defer h.gpa.free(t);
                    break :text try a.dupe(u8, t);
                };
                const v = try json.parse(a, text);
                if (std.mem.eql(u8, v.get("type").?.string, kind)) return v;
            }
            try testing.io.sleep(.fromMilliseconds(10), .awake);
        }
        std.debug.print("no {s}\n", .{kind});
        return error.NotSent;
    }

    fn asked(f: *Fixture) ![]const protocol.PermissionRequestInfo {
        return f.tools.questions(f.arena.allocator(), SID);
    }

    /// The question the session shows, once it is asked.
    fn question(f: *Fixture) !protocol.PermissionRequestInfo {
        for (0..500) |_| {
            const q = try f.asked();
            if (q.len > 0) return q[0];
            try testing.io.sleep(.fromMilliseconds(10), .awake);
        }
        return error.NotAsked;
    }

    fn answer(f: *Fixture, id: []const u8, decision: protocol.PermissionDecision, message: ?[]const u8) !void {
        try testing.expect(try f.tools.onHubMessage(.{ .@"permission.answer" = .{
            .request_id = "r",
            .session_id = SID,
            .permission_id = id,
            .decision = decision,
            .message = message,
        } }));
    }

    fn result(f: *Fixture, req: json.Value, r: protocol.ScreenResult) !void {
        _ = try f.tools.onHubMessage(.{ .@"screen.result" = .{ .request_id = req.get("requestId").?.string, .result = r } });
    }

    fn granted(f: *Fixture) ?protocol.ScreenLevel {
        f.tools.mutex.lockUncancelable(testing.io);
        defer f.tools.mutex.unlock(testing.io);
        return f.tools.access.granted(SID, "dev-1");
    }

    fn grant(f: *Fixture, level: protocol.ScreenLevel) !void {
        f.tools.mutex.lockUncancelable(testing.io);
        defer f.tools.mutex.unlock(testing.io);
        try f.tools.access.grant(SID, "dev-1", level);
    }

    /// The messages sent to the Gasho server, as one text.
    fn sent(f: *Fixture) ![]const u8 {
        var all: std.ArrayList(u8) = .empty;
        for (f.hub.out.items) |t| try all.appendSlice(f.arena.allocator(), t);
        return all.items;
    }
};

fn senjuOf(policy: protocol.SenjuPolicy) protocol.SenjuInfo {
    return .{ .connected = true, .id = "dev-1", .name = "pc", .policy = policy, .screens = &.{} };
}

fn shot() protocol.ScreenResult {
    return .{ .image = .{ .data = "iVBOR", .height = 900, .mime = "image/png", .width = 1440 } };
}

fn has(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

fn answerText(r: json.Value) []const u8 {
    return r.get("result").?.get("content").?.array.items[0].get("text").?.string;
}

fn isError(r: json.Value) bool {
    return r.get("result").?.get("isError").?.bool;
}

test "a key gasho-daemon did not make names no session; the keys outlast a restart" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const a = f.arena.allocator();
    try f.tools.bindKey("k", SID);
    const r = try f.call("other", "screen_screenshot", "{}");
    try testing.expect(isError(r));
    try testing.expect(std.mem.startsWith(u8, answerText(r), "Gasho が、このセッションを見分けられません"));
    const saved = try fs.readText(a, testing.io, try f.dir.join(a, screen_tools.KEYS_FILE));
    try testing.expectEqualStrings("{\"k\":\"s-1\"}", saved);
    const again = try f.open();
    defer again.destroy();
    try testing.expectEqualStrings(SID, (try again.sessionOfKey(a, "k")).?);
    const env = try f.tools.makeKey(a, SID);
    try testing.expectEqualStrings(SID, (try f.tools.sessionOfKey(a, env.key)).?);
    try testing.expect(std.mem.startsWith(u8, env.socket, f.dir.path));
}

test "the list of the devices and wait need no leave, and are recorded" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.tools.bindKey("k", SID);
    try testing.expect(!f.tools.ready());
    var r = try f.call("k", "screen_devices", "{}");
    try testing.expect(!isError(r));
    try testing.expectEqualStrings("Gasho に登録された Senju（画面を見せる端末）はありません。", answerText(r));
    r = try f.call("k", "screen_wait", "{\"seconds\":0}");
    try testing.expectEqualStrings("0 秒待ちました。画面は撮っていません（screen_screenshot で撮ります）。", answerText(r));
    const sent = try f.sent();
    try testing.expect(std.mem.find(u8, sent, "Gasho:screen.devices") != null);
    try testing.expect(std.mem.find(u8, sent, "待つ 0 秒") != null);
}

test "an answer to a question that is not open is refused" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const taken = try f.tools.onHubMessage(.{ .@"permission.answer" = .{
        .request_id = "r",
        .session_id = SID,
        .permission_id = "screen-x",
        .decision = .allow,
    } });
    try testing.expect(taken);
    try testing.expect(std.mem.find(u8, try f.sent(), "この確認には、すでに答えられています。") != null);
    try testing.expect(!try f.tools.onHubMessage(.{ .@"permission.answer" = .{
        .request_id = "r",
        .session_id = SID,
        .permission_id = "other",
        .decision = .allow,
    } }));
}

test "the control socket calls the screen tools only and cannot make a grant or set a policy" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const parse = struct {
        fn of(al: Allocator, text: []const u8, why: *Why) !json.Value {
            return control.parseRequest(al, try json.parse(al, text), screen_tools.parseCall, why);
        }
    }.of;
    var why: Why = .{};
    const ok = try parse(a, "{\"op\":\"screen.call\",\"key\":\"k\",\"tool\":\"screen_click\",\"arguments\":{\"x\":1,\"y\":2},\"level\":\"operate\"}", &why);
    try testing.expectEqualStrings("{\"op\":\"screen.call\",\"key\":\"k\",\"tool\":\"screen_click\",\"arguments\":{\"x\":1,\"y\":2}}", try json.stringifyAlloc(a, ok));
    for ([_][]const u8{
        "{\"op\":\"screen.call\",\"key\":\"k\",\"tool\":\"grant\"}",
        "{\"op\":\"screen.call\",\"tool\":\"screen_click\"}",
        "{\"op\":\"screen.call\",\"key\":\"k\",\"tool\":\"screen_click\",\"arguments\":[1]}",
    }) |bad| try testing.expectError(error.Failed, parse(a, bad, &why));
    for ([_][]const u8{ "screen.grant", "screen.revoke", "screen.allow", "senju.policy.set", "permission.answer", "screen.request" }) |op| {
        const text = try std.fmt.allocPrint(a, "{{\"op\":\"{s}\",\"sessionId\":\"s-1\",\"device\":\"dev-1\",\"level\":\"operate\",\"policy\":\"operate\"}}", .{op});
        try testing.expectError(error.Failed, parse(a, text, &why));
        try testing.expect(std.mem.startsWith(u8, why.text, "unknown op"));
    }
}

test "what a command and a refusal are recorded as" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("押す (1, 2) ×2", try screen_tools.commandSummary(a, .{ .click = .{ .x = 1, .y = 2, .count = 2 } }));
    try testing.expectEqualStrings("押す (1, 2)", try screen_tools.commandSummary(a, .{ .click = .{ .x = 1, .y = 2 } }));
    try testing.expectEqualStrings("ドラッグ (1, 2) → (3, 4)", try screen_tools.commandSummary(a, .{ .drag = .{ .x = 1, .y = 2, .to_x = 3, .to_y = 4 } }));
    try testing.expectEqualStrings("断られた", screen_tools.refusalWords(.denied));
}

// 4rtofl/Gasho.Epic#2066
test "session list has the permission to use a screen that a session waits for" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    const a = f.arena.allocator();
    // What `session list` says of a session (control_session.zig): the questions of the screen tools among its asks.
    try testing.expectEqual(null, try answering.listedAsks(a, &.{}, try f.asked()));
    var done = try f.start("screen_screenshot", "{}");
    defer _ = done.cancel(testing.io) catch {};
    const q = try f.question();
    const asks = (try answering.listedAsks(a, &.{}, try f.asked())).?;
    try testing.expectEqualStrings("permission", asks[0].get("kind").?.string);
    try testing.expect(std.mem.startsWith(u8, asks[0].get("summary").?.string, "pcの画面を"));
    try f.answer(q.id, .deny, null);
    _ = try done.await(testing.io);
    try testing.expectEqual(null, try answering.listedAsks(a, &.{}, try f.asked()));
}

test "allow sends this call with the question's id and the answer has the screenshot" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    var done = try f.start("screen_screenshot", "{}");
    defer _ = done.cancel(testing.io) catch {};
    const q = try f.question();
    try testing.expectEqual(.view, q.screen.?.level);
    try f.answer(q.id, .allow, null);
    const said = try f.nextOf("command.result");
    try testing.expect(said.get("result").?.get("ok").?.bool);
    const req = try f.nextOf("screen.request");
    try testing.expectEqualStrings(SID, req.get("sessionId").?.string);
    try testing.expectEqualStrings("dev-1", req.get("device").?.string);
    try testing.expectEqualStrings("{\"type\":\"screenshot\"}", try json.stringifyAlloc(f.arena.allocator(), req.get("command").?));
    try testing.expectEqualStrings(q.id, req.get("permissionId").?.string);
    try f.result(req, shot());
    const r = try done.await(testing.io);
    try testing.expect(r.get("ok").?.bool);
    try testing.expect(!isError(r));
    try testing.expectEqualStrings("image", r.get("result").?.get("content").?.array.items[0].get("type").?.string);
    // Recorded as an operation, as Gasho shows them.
    const event = (try f.nextOf("hook")).get("event").?;
    try testing.expectEqualStrings("Gasho:screen.screenshot", event.get("event").?.string);
    try testing.expectEqualStrings(SID, event.get("sessionId").?.string);
    try testing.expect(has(event.get("summary").?.string, "pc: 撮る → 済み"));
    // Once only: the next call is asked again.
    var again = try f.start("screen_screenshot", "{}");
    defer _ = again.cancel(testing.io) catch {};
    _ = try f.question();
}

test "always lets the rest of the session go, and deny tells the agent and is not asked again" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    const a = f.arena.allocator();
    var done = try f.start("screen_click", "{\"x\":10,\"y\":20}");
    defer _ = done.cancel(testing.io) catch {};
    var q = try f.question();
    try testing.expectEqual(.operate, q.screen.?.level);
    try f.answer(q.id, .always, null);
    var req = try f.nextOf("screen.request");
    try testing.expect(req.get("permissionId") == null);
    // The session's card shows the grant.
    var sessions = [_]protocol.SessionInfo{state.newSession(.{ .session_id = SID, .cwd = "/work" })};
    try f.tools.withScreen(a, &sessions);
    const g = sessions[0].screen_grants.?;
    try testing.expectEqualStrings("dev-1", g[0].device);
    try testing.expectEqual(.operate, g[0].level);
    try f.result(req, shot());
    try testing.expect(!isError(try done.await(testing.io)));
    // Viewing too, without a question.
    var view = try f.start("screen_screenshot", "{}");
    defer _ = view.cancel(testing.io) catch {};
    req = try f.nextOf("screen.request");
    try f.result(req, shot());
    try testing.expect(!isError(try view.await(testing.io)));

    // Revoked from the session's card: asked again; refused, the agent is told what the person wrote.
    _ = try f.tools.onHubMessage(.{ .@"screen.revoke" = .{ .request_id = "rv", .session_id = SID, .device = "dev-1" } });
    try testing.expect((try f.nextOf("command.result")).get("result").?.get("ok").?.bool);
    var denied = try f.start("screen_screenshot", "{}");
    defer _ = denied.cancel(testing.io) catch {};
    q = try f.question();
    try f.answer(q.id, .deny, "今はだめ");
    var r = try denied.await(testing.io);
    try testing.expect(isError(r));
    try testing.expect(has(answerText(r), "今はだめ"));
    r = try f.call("k", "screen_screenshot", "{}");
    try testing.expect(isError(r));
    try testing.expectEqual(0, (try f.asked()).len);
    // A grant from the session's card lets it go again.
    _ = try f.tools.onHubMessage(.{ .@"screen.grant" = .{ .request_id = "g", .session_id = SID, .device = "dev-1", .level = .view } });
    try testing.expectEqual(.view, f.granted().?);
}

test "with another session operating the question moves it, and allow is refused" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    var held = senjuOf(.ask);
    held.operator = .{ .machine = "m", .session_id = "s-other", .name = "ほか" };
    _ = try f.tools.onHubMessage(.{ .senju = .{ .devices = &.{held} } });
    var done = try f.start("screen_type_text", "{\"text\":\"こんにちは\"}");
    defer _ = done.cancel(testing.io) catch {};
    const q = try f.question();
    try testing.expectEqualStrings("s-other", q.screen.?.holder.?.session_id);
    try f.answer(q.id, .allow, null);
    try testing.expect(!(try f.nextOf("command.result")).get("result").?.get("ok").?.bool);
    try f.answer(q.id, .always, null);
    const req = try f.nextOf("screen.request");
    try testing.expectEqualStrings(
        "{\"type\":\"type_text\",\"text\":\"こんにちは\"}",
        try json.stringifyAlloc(f.arena.allocator(), req.get("command").?),
    );
}

test "not allowed from the Gasho server drops the grant and asks again" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    try f.grant(.operate);
    var done = try f.start("screen_key", "{\"keys\":\"Return\"}");
    defer _ = done.cancel(testing.io) catch {};
    var req = try f.nextOf("screen.request");
    // The Gasho server connected again meanwhile: it has no record of the person's leave.
    try f.result(req, .{ .refused = .{ .kind = .notAllowed, .reason = "no record" } });
    const q = try f.question();
    try testing.expectEqual(null, f.granted());
    try f.answer(q.id, .always, null);
    req = try f.nextOf("screen.request");
    try f.result(req, .{});
    try testing.expect(!isError(try done.await(testing.io)));
}

test "a call that waits too long says so, and a late answer is kept for the next call" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    f.tools.answer_wait = .fromMilliseconds(100);
    var done = try f.start("screen_screenshot", "{}");
    defer _ = done.cancel(testing.io) catch {};
    const q = try f.question();
    const r = try done.await(testing.io);
    try testing.expect(isError(r));
    try testing.expect(has(answerText(r), "答えがありません"));
    try testing.expect(f.tools.late.contains(q.id));
    // The question stays for the person to answer; when they do, the next call goes on it once.
    try testing.expectEqual(1, (try f.asked()).len);
    try f.answer(q.id, .allow, null);
    try testing.expect((try f.nextOf("command.result")).get("result").?.get("ok").?.bool);
    try testing.expect(!f.tools.late.contains(q.id));
    // The session is told in a line (by a task).
    for (0..500) |_| {
        if (f.fake.told_len.load(.seq_cst) > 0) break;
        try testing.io.sleep(.fromMilliseconds(10), .awake);
    }
    try testing.expect(has(f.fake.told[0..f.fake.told_len.load(.seq_cst)], "1 回だけ許しました"));
    var next = try f.start("screen_screenshot", "{}");
    defer _ = next.cancel(testing.io) catch {};
    const req = try f.nextOf("screen.request");
    try testing.expectEqualStrings(q.id, req.get("permissionId").?.string);
}

test "the policy and the Senju's state decide before anything is asked" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    // "operate": nothing asked.
    try f.ready(.operate);
    var done = try f.start("screen_drag", "{\"x\":1,\"y\":2,\"toX\":3,\"toY\":4}");
    {
        defer _ = done.cancel(testing.io) catch {};
        _ = try f.nextOf("screen.request");
        try testing.expectEqual(0, (try f.asked()).len);
    }
    // Stopped: refused, and its grants are gone.
    try f.grant(.view);
    var stopped = senjuOf(.ask);
    stopped.stopped = true;
    _ = try f.tools.onHubMessage(.{ .senju = .{ .devices = &.{stopped} } });
    try testing.expectEqual(null, f.granted());
    var r = try f.call("k", "screen_screenshot", "{}");
    try testing.expect(isError(r));
    try testing.expect(has(answerText(r), "止める"));
    // The list and wait need no leave.
    r = try f.call("k", "screen_devices", "{}");
    try testing.expect(!isError(r));
    try testing.expect(has(answerText(r), "pc（device: dev-1）：止められている"));
    r = try f.call("k", "screen_wait", "{\"seconds\":0}");
    try testing.expect(!isError(r));
}

test "a session no longer listed loses its grants, which are in memory only" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    const a = f.arena.allocator();
    try f.grant(.operate);
    const again = try f.open();
    defer again.destroy();
    try testing.expectEqual(null, try again.access.grantsOf(a, SID));
    try f.tools.withScreen(a, &.{});
    try testing.expectEqual(null, try f.tools.access.grantsOf(a, SID));
}

// 4rtofl/Gasho.Daemon#343: with no Beta feature to enable, the Senjus the Gasho server tells of are taken, and the
// sessions started once there is one get the screen tools.
test "the screen tools are there once the Gasho server tells of a Senju" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.tools.bindKey("k", SID);
    // No Senju yet: no tools.
    try testing.expect(!f.tools.ready());
    try f.ready(.ask);
    try testing.expect(f.tools.ready());
    var done = try f.start("screen_screenshot", "{}");
    defer _ = done.cancel(testing.io) catch {};
    _ = try f.question();
    // What an older Gasho server sends of the Beta features takes nothing away.
    const beta = try protocol.parse(protocol.HubToDaemon, f.arena.allocator(), "{\"type\":\"beta\",\"enabled\":[]}");
    try testing.expect(!try f.tools.onHubMessage(beta));
    try testing.expect(f.tools.ready());
    _ = try f.tools.onHubMessage(.{ .@"screen.grant" = .{ .request_id = "g", .session_id = SID, .device = "dev-1", .level = .view } });
    try testing.expect((try f.nextOf("command.result")).get("result").?.get("ok").?.bool);
}

test "a decision given as an argument of a call does not answer a question" {
    // Answering is the Gasho server's (the person's): the control socket's screen.call never takes a decision.
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.ready(.ask);
    const r = try f.call("k", "screen_screenshot", "{\"decision\":\"always\"}");
    // `decision` is not a field of the command: refused as such, and nothing was granted.
    try testing.expect(isError(r));
    try testing.expectEqual(null, try f.tools.access.grantsOf(f.arena.allocator(), SID));
}
