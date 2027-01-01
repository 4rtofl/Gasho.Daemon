// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `{}` of an f64 as Rust writes it: the shortest digits that read back, never with an exponent.

const std = @import("std");
const Allocator = std.mem.Allocator;

pub fn display(a: Allocator, n: f64) Allocator.Error![]const u8 {
    if (std.math.isNan(n)) return "NaN";
    if (std.math.isPositiveInf(n)) return "inf";
    if (std.math.isNegativeInf(n)) return "-inf";
    return std.fmt.allocPrint(a, "{d}", .{n});
}
