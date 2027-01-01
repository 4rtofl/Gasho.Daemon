// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of daemon/browser.rs.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const fs = @import("../../base/fs.zig");
const json = @import("../../base/json.zig");
const Test = @import("../../session/daemon_test.zig").Test;
const visual = @import("../area.zig");

const io = testing.io;

fn str(v: json.Value, key: []const u8) []const u8 {
    return json.Value.asString(v.get(key)) orelse "";
}

/// Whether a message of the type was sent.
fn sent(t: *Test, kind: []const u8) !bool {
    try t.drain();
    for (t.inbox.items) |m| if (std.mem.eql(u8, str(m, "type"), kind)) return true;
    return false;
}

fn exists(t: *Test) !bool {
    return fs.exists(io, try t.path("browser", .{}));
}

test "a view of no session is refused and the gasho server is told of browsers" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try visual.init(t.d);
    t.setRefreshed();
    t.c.first_refreshed.set(io);
    t.d.emitCapabilities();
    try testing.expectEqual(true, json.Value.asBool((try t.next("capabilities")).get("canBrowser")));
    try t.fromHub(.{ .type = "browser.open", .view = "v", .sessionId = "none", .width = 800, .height = 600, .scale = 2 });
    const answer = try t.next("browser.opened");
    try testing.expectEqualStrings("v", str(answer, "view"));
    try testing.expectEqualStrings("noSession", str(answer, "reason"));
    // Nothing was made for it.
    try testing.expect(!try exists(&t));
}

// A view that ends while its session is still looked for is not opened: it would keep a Chromium running with nobody to
// close it.
test "a view closed while its session is looked for opens nothing" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try visual.init(t.d);
    t.setRefreshed();
    try t.track("s", t.dir);
    for ([_][]const u8{ "v", "w" }) |view| {
        try t.fromHub(.{ .type = "browser.open", .view = view, .sessionId = "s", .width = 800, .height = 600, .scale = 1 });
        if (std.mem.eql(u8, view, "v")) {
            try t.fromHub(.{ .type = "browser.close", .view = "v" });
        } else {
            // The connection to the Gasho server ends, and the view with it.
            visual.onReady(t.d);
        }
    }
    try io.sleep(.fromMilliseconds(500), .awake);
    try testing.expect(!try sent(&t, "browser.opened"));
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    try testing.expectEqual(@as(usize, 0), (try t.d.visual.browsers.?.sessionIds(arena.allocator())).len);
    try testing.expect(!try exists(&t));
}
