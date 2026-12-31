// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types of the Senju keep the protocol readable both ways (protocol/tests/senju.rs), and updating gasho-senju from
// Gasho (protocol/tests/senju_update.rs).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const p = @import("protocol.zig");
const h = @import("testing.zig");

fn read(comptime T: type, a: Allocator, text: []const u8) !T {
    return p.parse(T, a, text);
}

test "messages without the new fields read and are written as they were" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sessions =
        \\{"type":"sessions","sessions":[{"sessionId":"s1","cwd":"/w","status":"waiting","rcMode":"none","prLinks":[],"managed":true,
        \\"permissionRequests":[{"id":"p1","toolName":"Bash","input":"{\"command\":\"npm test\"}","summary":"npm test","at":1765780000000,"always":"Bash(npm test:*)"}]}]}
    ;
    const m = try read(p.DaemonToHub, a, sessions);
    const list = m.sessions.sessions;
    try testing.expect(list[0].screen_grants == null);
    try testing.expect(list[0].permission_requests.?[0].screen == null);
    try h.expectSame(a, sessions, m);

    const pair = "{\"code\":\"ABCD-1234\",\"kind\":\"machine\",\"name\":\"devbox\"}";
    const pr = try read(p.PairRequest, a, pair);
    try testing.expectEqual(p.DeviceKind.machine, pr.kind);
    try h.expectSame(a, pair, pr);

    // What a Gasho server of today sends a gasho-daemon reads as before.
    const answer = "{\"type\":\"permission.answer\",\"requestId\":\"r1\",\"sessionId\":\"s1\",\"permissionId\":\"p1\",\"decision\":\"always\"}";
    try testing.expect(try read(p.HubToDaemon, a, answer) == .@"permission.answer");
}

test "the new fields are read and written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sessions =
        \\{"type":"sessions","sessions":[{"sessionId":"s1","cwd":"/w","status":"waiting","rcMode":"none","prLinks":[],
        \\"screenGrants":[{"device":"d1","deviceName":"mac","level":"view"}],
        \\"permissionRequests":[{"id":"p2","toolName":"screen.click","input":"{}","at":1,"always":"このセッションのあいだ、画面を操作する",
        \\"screen":{"device":"d1","deviceName":"mac","level":"operate","holder":{"machine":"m2","sessionId":"s9","name":"other"}}}]}]}
    ;
    const m = try read(p.DaemonToHub, a, sessions);
    const list = m.sessions.sessions;
    try testing.expectEqual(p.ScreenLevel.view, list[0].screen_grants.?[0].level);
    const ask = list[0].permission_requests.?[0].screen.?;
    try testing.expectEqual(p.ScreenLevel.operate, ask.level);
    try testing.expectEqualStrings("s9", ask.holder.?.session_id);
    try h.expectSame(a, sessions, m);
    // An empty list of grants stays apart from none.
    const empty = try std.mem.replaceOwned(u8, a, sessions, "[{\"device\":\"d1\",\"deviceName\":\"mac\",\"level\":\"view\"}]", "[]");
    const written = try h.again(p.DaemonToHub, a, empty);
    try testing.expectEqual(0, written.get("sessions").?.array.items[0].get("screenGrants").?.array.items.len);

    const pair = "{\"code\":\"ABCD-1234\",\"kind\":\"senju\",\"name\":\"mac\"}";
    try testing.expectEqual(p.DeviceKind.senju, (try read(p.PairRequest, a, pair)).kind);
}

test "a screen call goes from gasho daemon to gasho senju and back" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const request =
        \\{"type":"screen.request","requestId":"r1","sessionId":"s1","device":"d1","permissionId":"p2",
        \\"command":{"type":"click","x":640,"y":360.4,"button":"right","count":2,"modifiers":"shift"}}
    ;
    const m = (try read(p.DaemonToHub, a, request)).@"screen.request";
    try testing.expectEqualStrings("p2", m.permission_id.?);
    const click = m.command.click;
    try testing.expectEqual(640, click.x);
    try testing.expectEqual(360, click.y);
    try testing.expectEqual(p.MouseButton.right, click.button.?);
    try testing.expectEqual(2, click.count.?);
    try testing.expect(click.screenshot == null);

    const to_senju =
        \\{"type":"screen.request","requestId":"h1","session":{"machine":"m1","sessionId":"s1","name":"app"},
        \\"command":{"type":"type_text","text":"日本語","screenshot":false}}
    ;
    try h.expectSame(a, to_senju, try read(p.HubToSenju, a, to_senju));

    const refused = "{\"type\":\"screen.result\",\"requestId\":\"h1\",\"result\":{\"refused\":{\"kind\":\"needsHuman\",\"reason\":\"UAC の問いが出ています\"}}}";
    const s = try read(p.SenjuToHub, a, refused);
    try testing.expectEqual(p.ScreenRefusalKind.needsHuman, s.@"screen.result".result.refused.?.kind);

    const answered =
        \\{"type":"screen.result","requestId":"r1","result":{"image":{"mime":"image/png","data":"iVBORw0KGgo=","width":1440,"height":900,"screen":"0"},"text":"押しました"}}
    ;
    try h.expectSame(a, answered, try read(p.HubToDaemon, a, answered));
}

test "gasho daemon is told the senjus and the persons grants" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const senju =
        \\{"type":"senju","devices":[{"id":"d1","name":"mac","connected":true,"platform":"macos",
        \\"screens":[{"id":"0","primary":true,"width":1440,"height":900,"scale":2.0}],"commands":["screenshot","zoom","click"],
        \\"policy":"view","operator":{"machine":"m1","sessionId":"s1"}}]}
    ;
    const m = try read(p.HubToDaemon, a, senju);
    try testing.expectEqual(p.SenjuPolicy.view, m.senju.devices[0].policy);
    try h.expectSame(a, senju, m);

    const grant = "{\"type\":\"screen.grant\",\"requestId\":\"r\",\"sessionId\":\"s1\",\"device\":\"d1\",\"level\":\"operate\"}";
    try testing.expectEqual(p.ScreenLevel.operate, (try read(p.HubToDaemon, a, grant)).@"screen.grant".level);
    const revoke = "{\"type\":\"screen.revoke\",\"requestId\":\"r\",\"sessionId\":\"s1\",\"device\":\"d1\"}";
    try testing.expect(try read(p.HubToDaemon, a, revoke) == .@"screen.revoke");
}

test "what a newer peer adds is unrecognized" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // A type not known, in each direction and inside a command.
    try testing.expect(try read(p.HubToSenju, a, "{\"type\":\"screen.stream\"}") == .unrecognized);
    try testing.expect(try read(p.SenjuToHub, a, "{\"type\":\"screen.frame\"}") == .unrecognized);
    try testing.expect(try read(p.ScreenCommand, a, "{\"type\":\"pinch\",\"x\":1}") == .unrecognized);
    // A value not known.
    try testing.expectEqual(p.SenjuPolicy.unrecognized, try read(p.SenjuPolicy, a, "\"schedule\""));
    try testing.expectEqual(p.ScreenRefusalKind.unrecognized, try read(p.ScreenRefusalKind, a, "\"quota\""));
    try testing.expectEqual(p.DeviceKind.unrecognized, try read(p.DeviceKind, a, "\"watch\""));
    // Unrecognized is never written.
    try testing.expectError(error.Unrecognized, p.stringify(a, @as(p.ScreenCommand, .unrecognized)));
}

/// Whether a T holds an N somewhere in it.
fn reaches(comptime T: type, comptime N: type, comptime seen: []const type) bool {
    if (T == N) return true;
    for (seen) |S| if (S == T) return false;
    const next = seen ++ [_]type{T};
    return switch (@typeInfo(T)) {
        .optional => |o| reaches(o.child, N, next),
        .pointer => |ptr| reaches(ptr.child, N, next),
        .array => |arr| reaches(arr.child, N, next),
        inline .@"struct", .@"union" => |info, tag| blk: {
            // The maps hold strings and Values only.
            if (tag == .@"struct" and (T == @import("../base/json.zig").Object or T == std.array_hash_map.String([]const u8))) break :blk false;
            if (T == @import("../base/json.zig").Value) break :blk false;
            for (info.field_types) |F| if (reaches(F, N, next)) break :blk true;
            break :blk false;
        },
        else => false,
    };
}

test "what gasho daemon reads holds none of the types that gained fields" {
    @setEvalBranchQuota(2_000_000);
    // gasho-daemon drops a message with a field it does not know: the fields added for the Senju are in types it never
    // reads. (The Rust test walks the schema; the generated types have the same references.)
    inline for (.{ p.SessionInfo, p.PermissionRequestInfo, p.PairRequest }) |Gained| {
        try testing.expect(!comptime reaches(p.HubToDaemon, Gained, &.{}));
    }
    // (DeviceKind is an enum.)
    try testing.expect(!comptime reaches(p.HubToDaemon, p.DeviceKind, &.{}));
    try testing.expect(comptime reaches(p.DaemonToHub, p.PermissionRequestInfo, &.{}));
}

// ---- senju_update.rs -------------------------------------------------------------------------------------------------

/// A Senju as the Gasho server told it before the update was added.
const senju_before =
    \\{"id":"d1","name":"mac","connected":true,"version":"0.3.0","platform":"macos","screens":[{"id":"0","primary":true,"width":1440,"height":900}],"policy":"ask"}
;

/// Every field of SenjuUpdateInfo.
const update_info =
    \\{"canUpdate":true,"progress":{"version":"0.4.0","step":"install","at":1767000000000},"failed":{"version":"0.3.9","error":"SHA-256 が合いません","at":1766000000000},"rolledBack":{"from":"0.3.8","to":"0.3.0","error":"起動しませんでした","at":1765000000000}}
;

test "the gasho server tells gasho senju to update" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const update = "{\"type\":\"update\",\"requestId\":\"r1\",\"version\":\"0.4.0\"}";
    const m = try read(p.HubToSenju, a, update);
    try testing.expectEqualStrings("r1", m.update.request_id);
    try testing.expectEqualStrings("0.4.0", m.update.version);
    try h.expectSame(a, update, m);
}

test "gasho senju answers an update and tells how far it is" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const done = "{\"type\":\"update.result\",\"requestId\":\"r1\",\"ok\":true}";
    var m = try read(p.SenjuToHub, a, done);
    try testing.expect(m.@"update.result".ok and m.@"update.result".@"error" == null);
    try h.expectSame(a, done, m);

    const refused = "{\"type\":\"update.result\",\"requestId\":\"r1\",\"ok\":false,\"error\":\"今より古いバージョンです\"}";
    m = try read(p.SenjuToHub, a, refused);
    try testing.expect(!m.@"update.result".ok);
    try testing.expectEqualStrings("今より古いバージョンです", m.@"update.result".@"error".?);
    try h.expectSame(a, refused, m);

    const status = "{\"type\":\"status\",\"stopped\":false,\"screens\":[],\"update\":" ++ update_info ++ "}";
    m = try read(p.SenjuToHub, a, status);
    const update = m.status.update.?;
    try testing.expect(update.can_update);
    try testing.expect(update.reason == null);
    const progress = update.progress.?;
    try testing.expectEqualStrings("0.4.0", progress.version);
    try testing.expectEqual(p.SenjuUpdateStep.install, progress.step);
    try testing.expectEqual(1767000000000, progress.at);
    try testing.expectEqualStrings("SHA-256 が合いません", update.failed.?.@"error");
    const back = update.rolled_back.?;
    try testing.expectEqualStrings("0.3.8", back.from);
    try testing.expectEqualStrings("0.3.0", back.to);
    try testing.expectEqualStrings("起動しませんでした", back.@"error".?);
    try h.expectSame(a, status, m);

    // A gasho-senju that cannot be updated from Gasho says why; the step of restarting; a step of a newer gasho-senju.
    const cannot = try read(p.SenjuUpdateInfo, a, "{\"canUpdate\":false,\"reason\":\"install.sh で入れたものではありません\"}");
    try testing.expect(!cannot.can_update);
    try testing.expectEqualStrings("install.sh で入れたものではありません", cannot.reason.?);
    try testing.expectEqual(p.SenjuUpdateStep.restart, try read(p.SenjuUpdateStep, a, "\"restart\""));
    try testing.expectEqual(p.SenjuUpdateStep.unrecognized, try read(p.SenjuUpdateStep, a, "\"trial\""));
}

test "a status and a senju without update read as before" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const status =
        \\{"type":"status","stopped":false,"needsHuman":"ロック画面が出ています","screens":[{"id":"0","width":1440,"height":900}],"commands":["screenshot","zoom"]}
    ;
    const m = try read(p.SenjuToHub, a, status);
    try testing.expect(m.status.update == null);
    try h.expectSame(a, status, m);

    const info = try read(p.SenjuInfo, a, senju_before);
    try testing.expect(info.update == null);
    try h.expectSame(a, senju_before, info);

    // What the Gasho server sends gasho-daemon: without `update`, as before.
    const to_daemon = "{\"type\":\"senju\",\"devices\":[" ++ senju_before ++ "]}";
    try h.expectSame(a, to_daemon, try read(p.HubToDaemon, a, to_daemon));
}

test "a senju with update reads" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const with = senju_before[0 .. senju_before.len - 1] ++ ",\"update\":" ++ update_info ++ "}";
    const info = try read(p.SenjuInfo, a, with);
    try testing.expect(info.update.?.can_update);
    try testing.expectEqual(p.SenjuUpdateStep.install, info.update.?.progress.?.step);
    try h.expectSame(a, with, info);
}

/// The body of an exported declaration of protocol.ts (up to the next one), on one line with single spaces.
fn declaration(a: Allocator, name: []const u8) ![]const u8 {
    const source = try std.Io.Dir.cwd().readFileAlloc(testing.io, "../protocol/schema/protocol.ts", a, .unlimited);
    const start = for ([_][]const u8{ "export type ", "export interface " }) |kind| {
        if (std.mem.indexOf(u8, source, try std.fmt.allocPrint(a, "{s}{s} ", .{ kind, name }))) |at| break at;
    } else return error.NoDeclaration;
    const body = source[start..];
    const end = if (std.mem.indexOf(u8, body[1..], "\nexport ")) |i| i + 1 else body.len;
    var out: std.ArrayList(u8) = .empty;
    var words = std.mem.tokenizeAny(u8, body[0..end], " \t\r\n");
    while (words.next()) |w| {
        if (out.items.len > 0) try out.append(a, ' ');
        try out.appendSlice(a, w);
    }
    return out.items;
}

fn has(a: Allocator, name: []const u8, part: []const u8) !void {
    try testing.expect(std.mem.indexOf(u8, try declaration(a, name), part) != null);
}

test "the app asks the gasho server to update a senju" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    try has(arena.allocator(), "ClientToHub", "| { type: \"senju.update\"; requestId: string; device: string; version: string }");
}

test "the apps are told the latest gasho senju and a senjus update" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try has(a, "LatestVersions", " senju?: string;");
    try has(a, "SenjuInfo", " update?: SenjuUpdateInfo;");
    // The apps get SenjuInfo in snapshot's `senju` and in senju.
    try has(a, "HubToClient", "latest?: LatestVersions;");
    try has(a, "HubToClient", "senju?: SenjuInfo[];");
    try has(a, "HubToClient", "| { type: \"senju\"; devices: SenjuInfo[] }");
}
