// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The messages of IntegratedBrowser (protocol/tests/browser.rs).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const p = @import("protocol.zig");
const h = @import("testing.zig");

fn bothWays(comptime T: type, a: Allocator, text: []const u8) !T {
    const m = try p.parse(T, a, text);
    try h.expectSame(a, text, m);
    return m;
}

test "the messages of a view are types of their direction" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const key =
        \\{"type":"browser.input","view":"v","tab":"t","input":{"type":"key","action":"down","code":"KeyA","key":"a","modifiers":["shift"],"text":"A"}}
    ;
    try testing.expect((try bothWays(p.HubToDaemon, a, key)).@"browser.input".input == .key);
    const refused = "{\"type\":\"browser.refused\",\"view\":\"v\",\"message\":\"browser.frame\",\"seq\":3,\"error\":\"x\"}";
    try testing.expect(try bothWays(p.HubToDaemon, a, refused) == .@"browser.refused");
    try testing.expect(try bothWays(p.DaemonToHub, a, refused) == .@"browser.refused");
    const state = "{\"type\":\"browser.state\",\"view\":\"v\",\"status\":\"missing\",\"tabs\":[]}";
    try testing.expectEqual(p.BrowserStatus.missing, (try bothWays(p.DaemonToHub, a, state)).@"browser.state".status);
}

test "what a newer peer adds to a view is unrecognized" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(try p.parse(p.HubToDaemon, a, "{\"type\":\"browser.later\",\"view\":\"v\"}") == .unrecognized);
    const touch = "{\"type\":\"browser.input\",\"view\":\"v\",\"tab\":\"t\",\"input\":{\"type\":\"touch\",\"x\":1}}";
    try testing.expect((try p.parse(p.HubToDaemon, a, touch)).@"browser.input".input == .unrecognized);
}
