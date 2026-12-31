// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What others need of session_args.rs before it is ported.

const std = @import("std");
const Allocator = std.mem.Allocator;

/// The words quoted for sh, one space between them.
pub fn commandOf(arena: Allocator, words: []const []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (words, 0..) |w, i| {
        if (i > 0) try out.append(arena, ' ');
        try out.append(arena, '\'');
        try out.appendSlice(arena, try std.mem.replaceOwned(u8, arena, w, "'", "'\\''"));
        try out.append(arena, '\'');
    }
    return out.items;
}
