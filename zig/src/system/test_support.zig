// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of the installation and the update share.

const std = @import("std");

/// `assert!(text.contains(part))`, showing both when it does not.
pub fn contains(text: []const u8, part: []const u8) !void {
    if (std.mem.indexOf(u8, text, part) != null) return;
    std.debug.print("\n{s}\ndoes not contain\n{s}\n", .{ text, part });
    return error.TestExpectedContains;
}
