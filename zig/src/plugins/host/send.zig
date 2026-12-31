// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The line a message to gasho-hub goes as (plugin-host/src/send.rs): no longer than gasho-hub reads.

const std = @import("std");
const Allocator = std.mem.Allocator;
const protocol = @import("../../proto/protocol.zig");

pub const max_line = (8 << 20) - (64 << 10);
pub const answer_too_large = "答えが大きすぎます（JSON にして 8MB まで）。";

pub const Line = struct {
    /// With its newline; null: nothing is sent.
    line: ?[]const u8 = null,
    /// What the log says of a message too large.
    said: ?[]const u8 = null,
};

fn withNewline(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    return std.mem.concat(arena, u8, &.{ text, "\n" });
}

pub fn lineOf(arena: Allocator, m: protocol.PluginHostToHub) Allocator.Error!Line {
    const text = protocol.stringify(arena, m) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{},
    };
    const len = text.len + 1;
    if (len <= max_line) return .{ .line = try withNewline(arena, text) };
    const instead: ?protocol.PluginHostToHub = switch (m) {
        .@"plugin.response" => |x| .{ .@"plugin.response" = .{ .@"error" = answer_too_large, .request_id = x.request_id } },
        .@"plugin.view.tree" => |x| .{ .@"plugin.view.tree" = .{ .@"error" = answer_too_large, .request_id = x.request_id } },
        .@"plugin.view.result" => |x| .{ .@"plugin.view.result" = .{ .@"error" = answer_too_large, .request_id = x.request_id } },
        else => null,
    };
    const what: []const u8 = if (instead != null) "an error goes instead" else "it is dropped";
    const said = try std.fmt.allocPrint(arena, "a message ({s}) of {d} bytes is too large for gasho-hub: {s}", .{ @tagName(m), len, what });
    const other = instead orelse return .{ .said = said };
    const t = protocol.stringify(arena, other) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{ .said = said },
    };
    return .{ .line = try withNewline(arena, t), .said = said };
}

const testing = std.testing;
const json = @import("../../base/json.zig");

fn sent(arena: Allocator, message: []const u8) !struct { line: ?json.Value, said: ?[]const u8 } {
    const m = try protocol.fromJson(protocol.PluginHostToHub, arena, try json.parse(arena, message));
    const got = try lineOf(arena, m);
    var line: ?json.Value = null;
    if (got.line) |l| {
        try testing.expect(l.len <= max_line);
        try testing.expectEqual(l.len - 1, std.mem.indexOfScalar(u8, l, '\n').?);
        line = try json.parse(arena, try arena.dupe(u8, l));
    }
    return .{ .line = line, .said = got.said };
}

fn large(arena: Allocator, n: usize) ![]const u8 {
    const x = try arena.alloc(u8, n);
    @memset(x, 'x');
    return x;
}

test "an answer too large goes as an error with its request id" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    const x = try large(arena, max_line);
    for ([_][2][]const u8{
        .{ "plugin.response", "\"result\":\"{s}\"" },
        .{ "plugin.response", "\"error\":\"{s}\"" },
        .{ "plugin.view.tree", "\"revision\":1,\"tree\":{{\"nodes\":[{{\"part\":{{\"tag\":\"markdown\",\"val\":\"{s}\"}}}}]}}" },
        .{ "plugin.view.result", "\"screen\":[{{\"type\":\"toast\",\"message\":\"{s}\"}}]" },
    }, 0..) |case, i| {
        const rest = switch (i) {
            0 => try std.fmt.allocPrint(arena, "\"result\":\"{s}\"", .{x}),
            1 => try std.fmt.allocPrint(arena, "\"error\":\"{s}\"", .{x}),
            2 => try std.fmt.allocPrint(arena, "\"revision\":1,\"tree\":{{\"nodes\":[{{\"part\":{{\"tag\":\"markdown\",\"val\":\"{s}\"}}}}]}}", .{x}),
            else => try std.fmt.allocPrint(arena, "\"screen\":[{{\"type\":\"toast\",\"message\":\"{s}\"}}]", .{x}),
        };
        const got = try sent(arena, try std.fmt.allocPrint(arena, "{{\"type\":\"{s}\",\"requestId\":\"r\",{s}}}", .{ case[0], rest }));
        const want = try json.parse(arena, try std.fmt.allocPrint(arena, "{{\"type\":\"{s}\",\"requestId\":\"r\",\"error\":\"{s}\"}}", .{ case[0], answer_too_large }));
        try testing.expect(got.line.?.eql(want));
        try testing.expect(std.mem.indexOf(u8, got.said.?, case[0]) != null and got.said.?.len < 200);
    }
}

test "what is no answer and too large is dropped and the log says its type and size only" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    const got = try sent(arena, try std.fmt.allocPrint(
        arena,
        "{{\"type\":\"plugin.shared.set\",\"requestId\":\"r\",\"plugin\":\"p\",\"key\":\"k\",\"value\":\"{s}\"}}",
        .{try large(arena, max_line)},
    ));
    try testing.expect(got.line == null);
    const said = got.said.?;
    try testing.expect(std.mem.indexOf(u8, said, "(plugin.shared.set)") != null);
    try testing.expect(std.mem.indexOf(u8, said, " bytes") != null and said.len < 200);
}

test "a line as long as gasho-hub reads goes as it is" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    const around = "{\"type\":\"plugin.response\",\"requestId\":\"r\",\"result\":\"\"}".len + 1;
    const message = try std.fmt.allocPrint(arena, "{{\"type\":\"plugin.response\",\"requestId\":\"r\",\"result\":\"{s}\"}}", .{try large(arena, max_line - around)});
    const got = try sent(arena, message);
    try testing.expect(got.said == null);
    try testing.expect(got.line.?.eql(try json.parse(arena, message)));
}
