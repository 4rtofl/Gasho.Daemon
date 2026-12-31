// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of daemon/screen/tests.rs that need no Senju (the visual area's `Access` is not ported), and of the parts
//! of screen_tools.zig that need none.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const hubs = @import("../core/hub.zig");
const control = @import("../core/control.zig");
const screen_tools = @import("screen_tools.zig");
const ScreenTools = screen_tools.ScreenTools;
const testing = std.testing;

const SID = "s-1";

const Fake = struct {
    emitted: u32 = 0,

    fn managedSessionId(_: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        return if (std.mem.eql(u8, id, SID)) SID else null;
    }
    fn codexOrAcpHas(_: *anyopaque, _: []const u8) bool {
        return false;
    }
    fn emitSessions(ctx: *anyopaque) void {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        f.emitted += 1;
    }
    fn tell(_: *anyopaque, _: Allocator, _: []const u8, _: []const u8, _: []const u8) Allocator.Error!?[]const u8 {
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

    /// The messages sent to the Gasho server, as one text.
    fn sent(f: *Fixture) ![]const u8 {
        var all: std.ArrayList(u8) = .empty;
        for (f.hub.out.items) |t| try all.appendSlice(f.arena.allocator(), t);
        return all.items;
    }
};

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
