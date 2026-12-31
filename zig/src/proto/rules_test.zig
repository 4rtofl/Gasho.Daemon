// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The rules of the side that reads the protocol (4rtofl/Gasho.Hub#1): protocol/tests/rules.rs.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const p = @import("protocol.zig");
const h = @import("testing.zig");

fn h2d(a: Allocator, s: []const u8) !p.HubToDaemon {
    return p.parse(p.HubToDaemon, a, s);
}

fn d2h(a: Allocator, s: []const u8) !p.DaemonToHub {
    return p.parse(p.DaemonToHub, a, s);
}

test "a type not known is unrecognized" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(try h2d(a, "{\"type\":\"future.message\",\"x\":1}") == .unrecognized);
    try testing.expect(try d2h(a, "{\"type\":\"future.message\"}") == .unrecognized);
    // Fields not known are left out.
    try testing.expect(try h2d(a, "{\"type\":\"welcome\",\"extra\":1}") == .welcome);
}

test "a field not known is left out of the settings of the orchestration and the rest is read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const known =
        \\{"type":"orchestration.settings","settings":{
        \\"commander":{"agent":"claude"},
        \\"models":[{"agent":"claude","model":"opus","tags":[],"note":""}],
        \\"roles":[{"name":"r","candidates":[{"agent":"claude","model":"opus"}]}]}}
    ;
    const added =
        \\{"type":"orchestration.settings","settings":{"x":{"y":1},
        \\"commander":{"agent":"claude","x":1},
        \\"models":[{"agent":"claude","model":"opus","tags":[],"note":"","x":1}],
        \\"roles":[{"name":"r","x":1,"candidates":[{"agent":"claude","model":"opus","x":1}]}]}}
    ;
    try testing.expectEqualStrings(
        try p.stringify(a, try h2d(a, known)),
        try p.stringify(a, try h2d(a, added)),
    );
}

test "a value not known is unrecognized" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const m = try h2d(a, "{\"type\":\"launch.defaults\",\"effort\":\"ultra-future\"}");
    try testing.expectEqual(p.EffortLevel.unrecognized, m.@"launch.defaults".effort.?);
    try testing.expectEqual(null, m.@"launch.defaults".model);
    try testing.expectEqual(p.SessionStatus.unknown, try p.parse(p.SessionStatus, a, "\"unknown\""));
    try testing.expectEqual(p.SessionStatus.unrecognized, try p.parse(p.SessionStatus, a, "\"asleep\""));
    // A union of enums of strings is one enum.
    try testing.expectEqual(p.InputFeature.files, try p.parse(p.InputFeature, a, "\"files\""));
    try testing.expectEqual(p.InputFeature.model, try p.parse(p.InputFeature, a, "\"model\""));
    try testing.expectEqual(p.InputFeature.unrecognized, try p.parse(p.InputFeature, a, "\"voice\""));
    // Unrecognized is never written.
    try testing.expectError(error.Unrecognized, p.stringify(a, p.SessionStatus.unrecognized));
}

test "absent and empty stay apart" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const with = try h.again(p.DaemonToHub, a, "{\"type\":\"capabilities\",\"canLaunch\":true,\"folders\":[],\"folderRepos\":[]}");
    try testing.expectEqual(0, with.get("folderRepos").?.array.items.len);
    const without = try h.again(p.DaemonToHub, a, "{\"type\":\"capabilities\",\"canLaunch\":true,\"folders\":[]}");
    try testing.expectEqual(null, without.get("folderRepos"));
    // A required array is written also when empty.
    try testing.expectEqual(0, without.get("folders").?.array.items.len);
}

fn limit(a: Allocator, v: []const u8) !p.Int {
    const s = try std.fmt.allocPrint(a, "{{\"type\":\"transcript.get\",\"requestId\":\"r\",\"sessionId\":\"s\",\"limit\":{s}}}", .{v});
    return (try h2d(a, s)).@"transcript.get".limit;
}

test "integers are read rounded and written whole" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqual(80, try limit(a, "80"));
    try testing.expectEqual(3, try limit(a, "2.5"));
    try testing.expectEqual(-3, try limit(a, "-2.5"));
    try testing.expectEqual(80, try limit(a, "8e1"));
    try testing.expectEqual(1005, try limit(a, "1004.9999999999999"));
    try testing.expectError(error.Invalid, limit(a, "null"));
    try testing.expectError(error.Invalid, limit(a, "\"80\""));
    try testing.expectError(error.Invalid, limit(a, "1e19"));
    // An optional integer that is null is absent.
    const m = try h2d(a, "{\"type\":\"transcript.get\",\"requestId\":\"r\",\"sessionId\":\"s\",\"limit\":80,\"before\":null}");
    try testing.expectEqual(null, m.@"transcript.get".before);
    // Inside a tuple and an optional object, and written as integers.
    const days = try h.again(p.DaemonToHub, a, "{\"type\":\"token.days\",\"days\":[[\"2026-12-01\",12345.4]]}");
    try testing.expectEqualStrings("[[\"2026-12-01\",12345]]", try json.stringifyAlloc(a, days.get("days").?));
    const memory = try d2h(a, "{\"type\":\"memory\",\"memory\":{\"total\":1.7179869184e10,\"used\":8589934592.6}}");
    try testing.expectEqualStrings(
        "{\"type\":\"memory\",\"memory\":{\"total\":17179869184,\"used\":8589934593}}",
        try p.stringify(a, memory),
    );
}

test "outside values are rounded or dropped" {
    try testing.expectEqual(12, p.int.fromJson(.{ .int = 12 }));
    try testing.expectEqual(13, p.int.fromJson(.{ .float = 12.5 }));
    try testing.expectEqual(null, p.int.fromJson(.{ .string = "12" }));
    try testing.expectEqual(null, p.int.fromJson(.null));
    try testing.expectEqual(null, p.int.fromJson(.{ .float = 1e300 }));
    try testing.expectEqual(null, p.int.fromF64(std.math.nan(f64)));
}

test "the messages of a plugins process follow the rules too" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Tagged by `t`: one not known is unrecognized, fields not known are left out.
    try testing.expect(try p.parse(p.FromHost, a, "{\"t\":\"future\",\"x\":1}") == .unrecognized);
    try testing.expect(try p.parse(p.FromHost, a, "{\"t\":\"ready\",\"x\":1}") == .ready);
    // A result that is ok and one that is not are one variant.
    const failed = (try p.parse(p.FromHost, a, "{\"t\":\"result\",\"id\":2.4,\"ok\":false,\"error\":\"e\",\"user\":true}")).result;
    try testing.expectEqual(null, failed.data);
    try testing.expectEqualStrings("e", failed.@"error".?);
    try testing.expectEqual(2, failed.id);
    try testing.expectEqual(false, failed.ok);
    try testing.expectEqual(true, failed.user);
    const ok = (try p.parse(p.FromHost, a, "{\"t\":\"result\",\"id\":1,\"ok\":true,\"data\":{\"a\":1}}")).result;
    try testing.expect(ok.ok and ok.data != null);
    // So are gh's answers.
    const to: p.ToHost = .{ .@"github.result" = .{ .id = 3, .ok = true, .stderr = "", .stdout = "o" } };
    try h.expectJson(a, "{\"t\":\"github.result\",\"id\":3,\"ok\":true,\"stderr\":\"\",\"stdout\":\"o\"}", to);
    try h.expectJson(a, "{\"t\":\"stop\"}", @as(p.ToHost, .stop));
}

test "null is a value in an optional unknown" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const m = try h2d(a, "{\"type\":\"plugin.request\",\"requestId\":\"r\",\"plugin\":\"p\",\"method\":\"m\",\"params\":null,\"timeoutMs\":1000}");
    try testing.expect(m.@"plugin.request".params.? == .null);
    const none = try h2d(a, "{\"type\":\"plugin.request\",\"requestId\":\"r\",\"plugin\":\"p\",\"method\":\"m\",\"timeoutMs\":1000}");
    try testing.expectEqual(null, none.@"plugin.request".params);
    const back: p.DaemonToHub = .{ .@"plugin.response" = .{ .request_id = "r", .result = .null } };
    try h.expectJson(a, "{\"type\":\"plugin.response\",\"requestId\":\"r\",\"result\":null}", back);
    const r = try p.parse(p.FromHost, a, "{\"t\":\"result\",\"id\":1,\"ok\":true,\"data\":null}");
    try testing.expect(r.result.data.? == .null);
}

test "null stays apart from absent in a nullable field" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const absent = (try h2d(a, "{\"type\":\"automation.edit\",\"requestId\":\"r\",\"id\":\"a\"}")).@"automation.edit".emoji;
    try testing.expect(absent == null);
    const nulled = (try h2d(a, "{\"type\":\"automation.edit\",\"requestId\":\"r\",\"id\":\"a\",\"emoji\":null}")).@"automation.edit".emoji;
    try testing.expect(nulled != null and nulled.? == null);
    const given = (try h2d(a, "{\"type\":\"automation.edit\",\"requestId\":\"r\",\"id\":\"a\",\"emoji\":\"👀\"}")).@"automation.edit".emoji;
    try testing.expectEqualStrings("👀", given.?.?);
    const back: p.HubToDaemon = .{ .@"automation.edit" = .{ .emoji = @as(?[]const u8, null), .id = "a", .request_id = "r" } };
    try h.expectJson(a, "{\"type\":\"automation.edit\",\"emoji\":null,\"id\":\"a\",\"requestId\":\"r\"}", back);
}

/// The trees of both revisions of the parts of plugin API 2 come in the same message, told apart by what they hold.
fn viewTree(a: Allocator, revision: i64, tree: []const u8) !p.PluginAnyTree {
    const m = try std.fmt.allocPrint(a, "{{\"type\":\"plugin.view.tree\",\"requestId\":\"r\",\"revision\":{d},\"tree\":{s}}}", .{ revision, tree });
    const read = try d2h(a, m);
    try h.expectSame(a, m, read);
    return read.@"plugin.view.tree".tree.?;
}

test "a views tree is read and written in either revision" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const one =
        \\{"nodes": [
        \\{"part": {"tag": "text", "val": {"text": "a", "style": "normal", "tone": "neutral", "selectable": false}}, "key": "k"},
        \\{"part": {"tag": "rows", "val": [0]}}
        \\]}
    ;
    try testing.expect(try viewTree(a, 1, one) == .tree);
    try testing.expect(try viewTree(a, 1, "{\"nodes\":[]}") == .tree);
    const two =
        \\{"nodes": [
        \\{"part": {"tag": "divider"}},
        \\{"part": {"tag": "markdown", "val": {
        \\"text": "[#17](u)", "images": [["a", "gasho-asset:m/00"]], "onTask": "task",
        \\"links": [["u", {"tag": "open", "val": {"tag": "page", "val": {"id": "issue", "params": [["n", "17"]]}}}]]
        \\}}, "hints": [["a", "b"]]},
        \\{"part": {"tag": "code", "val": {"text": "x", "fromEnd": true, "tones": [[0, "merged"]]}}},
        \\{"part": {"tag": "field", "val": {
        \\"name": "n", "label": "", "kind": "number", "value": "1.5", "min": 0.5, "max": 2.5, "maxLength": 9,
        \\"disabled": false, "autofocus": false, "keepDraft": true, "onEdit": "edit"
        \\}}},
        \\{"part": {"tag": "rows", "val": [1, 2, 3]}, "key": "root"}
        \\],
        \\"header": {"title": "t", "icon": {"name": "tag", "tone": "accent"}, "back": {"tag": "gasho", "val": "home"}, "actions": [0]},
        \\"fill": true}
    ;
    try testing.expect(try viewTree(a, 2, two) == .tree2);
    try testing.expect(try viewTree(a, 2, "{\"nodes\":[],\"fill\":false}") == .tree2);
}

// What came with plugin API 2.2, as each side writes it.
test "the messages of plugin api 2 2 are read and written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{
        \\{"type":"plugin.view.screen","plugin":"p","instance":"i","actions":[
        \\{"type":"open-session-panel","machine":"m","sessionId":"s","panel":"x","params":{"a":"b"}},
        \\{"type":"replace-page","page":"x","params":{}},
        \\{"type":"replace-worktree-view","machine":"m","path":"/w","view":"x","params":{}},
        \\{"type":"open-gasho","name":"home"},
        \\{"type":"keep","name":"sort","value":"new"},
        \\{"type":"keep","name":"sort"},
        \\{"type":"notify","message":"a","tone":"error","detail":"b","action":{"label":"c","action":"d"}},
        \\{"type":"end-terminal","machine":"m","sessionId":"s"},
        \\{"type":"send-input","machine":"m","sessionId":"s","text":"t"}
        \\]}
        ,
        "{\"type\":\"plugin.operation\",\"plugin\":\"p\",\"summary\":\"#17 を閉じる\",\"requestId\":\"r\"}",
        "{\"type\":\"plugin.asset\",\"requestId\":\"r\",\"media\":{\"mime\":\"image/png\",\"size\":3,\"mtime\":0,\"offset\":0,\"data\":\"AAAA\"}}",
        "{\"type\":\"plugin.asset\",\"requestId\":\"r\",\"notFound\":true}",
    }) |m| try h.expectSame(a, m, try d2h(a, m));
    for ([_][]const u8{
        "{\"type\":\"plugin.view.render\",\"requestId\":\"r\",\"plugin\":\"p\",\"instance\":\"i\",\"view\":{\"slot\":\"page\",\"id\":\"x\",\"drafts\":[\"k\"],\"app\":{\"kind\":\"web\",\"revision\":2,\"narrow\":false,\"settings\":{},\"utcOffset\":540,\"visible\":false,\"kept\":{\"sort\":\"new\"}}}}",
        "{\"type\":\"plugin.view.event\",\"requestId\":\"r\",\"plugin\":\"p\",\"instance\":\"i\",\"event\":{\"action\":\"labels\",\"value\":{\"tag\":\"texts\",\"val\":[\"a\",\"b\"]}}}",
        "{\"type\":\"plugin.view.event\",\"requestId\":\"r\",\"plugin\":\"p\",\"instance\":\"i\",\"event\":{\"action\":\"task\",\"value\":{\"tag\":\"task\",\"val\":{\"index\":2,\"checked\":true}}}}",
        "{\"type\":\"plugin.asset.get\",\"requestId\":\"r\",\"plugin\":\"p\",\"name\":\"00\",\"offset\":0,\"length\":10}",
        "{\"type\":\"machine.name\",\"name\":\"書斎の Mac\"}",
    }) |m| try h.expectSame(a, m, try h2d(a, m));
}
