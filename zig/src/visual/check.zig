// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What g2_check says of a text (g2/check.rs). Only the entry that the cards of a reply need is here, and it is not
//! ported: it runs the crate g2rusl's check.

const std = @import("std");

/// What the card of a text shows first, in words; null for one that does not pass.
pub fn words(arena: std.mem.Allocator, source: []const u8) std.mem.Allocator.Error!?[]const u8 {
    _ = arena;
    _ = source;
    @panic("unported: g2::check::words");
}
