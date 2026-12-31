// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The ticket of a G2RUSL text (g2rusl/src/ticket.rs): 6 letters and digits made from the whole of it, spaces and line
//! ends too. The same text has the same ticket; it is a name, not a proof.

const std = @import("std");

pub const LENGTH = 6;
const DIGITS = "0123456789abcdefghijklmnopqrstuvwxyz";
/// limits::SOURCE of g2rusl: the longest text.
pub const MAX_SOURCE = 32 * 1024;

pub fn ticket(source: []const u8) [LENGTH]u8 {
    // FNV-1a, then splitmix64's last steps, so that every bit of the text reaches the few digits kept.
    var hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (source) |byte| {
        hash ^= byte;
        hash *%= 0x0000_0100_0000_01b3;
    }
    hash = (hash ^ (hash >> 30)) *% 0xbf58_476d_1ce4_e5b9;
    hash = (hash ^ (hash >> 27)) *% 0x94d0_49bb_1331_11eb;
    hash ^= hash >> 31;
    var out: [LENGTH]u8 = undefined;
    for (&out) |*c| {
        c.* = DIGITS[@intCast(hash % 36)];
        hash /= 36;
    }
    return out;
}
