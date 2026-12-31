// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The protocol's integer (`Int` in protocol.ts). Written as an integer; read leniently: an integer as it is, a finite
//! number with a fraction rounded half away from zero, and a number out of the range of i64 or anything else does not
//! read. In Zig it is a plain i64 (no other integer is in the protocol).

const std = @import("std");
const json = @import("../base/json.zig");

pub const Int = i64;

/// A finite number rounded as the protocol reads it, or null (not finite, or out of the range of i64).
pub fn fromF64(v: f64) ?Int {
    const r = @round(v);
    // maxInt(i64) as f64 is 2^63, one more than maxInt(i64): compared with `<`.
    const limit: f64 = 9223372036854775808.0;
    if (std.math.isFinite(r) and r >= -limit and r < limit) return @trunc(r);
    return null;
}

/// An outside value that the protocol has as an integer: a finite number, rounded; anything else is none.
pub fn fromJson(v: json.Value) ?Int {
    return switch (v) {
        .int => |i| i,
        .uint => |u| fromF64(@floatFromInt(u)),
        .float => |f| fromF64(f),
        else => null,
    };
}
