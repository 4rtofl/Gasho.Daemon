// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the tests of the protocol share.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const p = @import("protocol.zig");

/// `text` read as a T, then written again.
pub fn again(comptime T: type, a: Allocator, text: []const u8) !json.Value {
    return p.toJson(a, try p.parse(T, a, text));
}

/// `x` is written as `expected`, byte for byte.
pub fn expectJson(a: Allocator, expected: []const u8, x: anytype) !void {
    try std.testing.expectEqualStrings(expected, try p.stringify(a, x));
}

/// `x` is written as the value `expected` is (serde_json's `==` of Values: the order of keys aside).
pub fn expectSame(a: Allocator, expected: []const u8, x: anytype) !void {
    const want = try json.parse(a, expected);
    const got = try p.toJson(a, x);
    if (!want.eql(got)) {
        try std.testing.expectEqualStrings(expected, try json.stringifyAlloc(a, got));
        return error.TestExpectedEqual;
    }
}
