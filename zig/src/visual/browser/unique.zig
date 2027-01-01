// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Names of files that are not used twice, and a file replaced whole (browser.rs `unique` and `replace`).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");

var next: std.atomic.Value(u64) = .init(0);

/// A name that is not used twice, by this process or another.
pub fn unique(a: Allocator) Allocator.Error![]const u8 {
    const n = next.fetchAdd(1, .monotonic);
    return std.fmt.allocPrint(a, "{d}-{x}-{d}", .{ std.c.getpid(), @as(u64, @intCast(util.nowMs())), n });
}

/// Writes `text` in place of what is in `file`, whole or not at all.
pub fn replace(a: Allocator, io: Io, file: []const u8, text: []const u8) !void {
    const dir = std.fs.path.dirname(file) orelse ".";
    const new = try std.fmt.allocPrint(a, "{s}/.new-{s}", .{ dir, try unique(a) });
    try fs.replace(io, file, new, text, .{ .mode = 0o600, .exclusive = true });
}
