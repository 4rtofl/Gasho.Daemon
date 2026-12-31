// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The plugin API the hosts serve (wasm-host/src/lib.rs).

const std = @import("std");

/// The plugin API 2 a host serves: plugins built for this one or an older 2.x.
pub const version = "2.3";

/// The version of the WIT package gasho:plugin, which names the interfaces a part exports.
pub const wit = "2.2.0";

/// "2.N" as numbers.
fn parse(v: []const u8) ?struct { u32, u32 } {
    const dot = std.mem.indexOfScalar(u8, v, '.') orelse return null;
    return .{ number(v[0..dot]) orelse return null, number(v[dot + 1 ..]) orelse return null };
}

fn number(s: []const u8) ?u32 {
    if (s.len == 0) return null;
    for (s) |c| if (!std.ascii.isDigit(c) and c != '+') return null;
    return std.fmt.parseInt(u32, s, 10) catch null;
}

/// Whether a plugin built for `api` knows what the plugin API `added` ("2.N") added.
pub fn since(api: []const u8, added: []const u8) bool {
    const a = parse(api) orelse return false;
    const b = parse(added) orelse return false;
    return a[0] > b[0] or (a[0] == b[0] and a[1] >= b[1]);
}

/// Whether a plugin built for `api` (gasho-plugin.json wasm.api, "2.N") runs on a host of `version`.
pub fn serves(api: []const u8) bool {
    const a = parse(api) orelse return false;
    const h = parse(version).?;
    return a[0] == h[0] and a[1] <= h[1];
}

test "the APIs served" {
    for ([_][]const u8{ "2.0", "2.1", "2.2", "2.3" }) |v| try std.testing.expect(serves(v));
    for ([_][]const u8{ "2.4", "1.31", "2", "x" }) |v| try std.testing.expect(!serves(v));
}

// The plugin API goes up without the WIT when it adds nothing for a component (2.3: `contributes` only).
test "the WIT is of its own version" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const text = try @import("../../base/fs.zig").readFile(arena.allocator(), std.testing.io, "../wasm-host/wit/plugin.wit");
    try std.testing.expect(std.mem.indexOf(u8, text, "package gasho:plugin@" ++ wit ++ ";") != null);
}

test "what a plugin knows" {
    try std.testing.expect(since("2.1", "2.1"));
    try std.testing.expect(since("2.10", "2.9"));
    try std.testing.expect(!since("2.0", "2.1"));
    try std.testing.expect(!since("x", "2.1"));
}
