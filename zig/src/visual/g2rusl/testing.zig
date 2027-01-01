// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests share (g2rusl/tests/common): running a text, and comparing a tree with one that is written down.
//! Every allocator is an arena.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const g = @import("root.zig");

pub fn program(a: Allocator, source: []const u8) !g.Program {
    const checked = try g.check(a, source);
    return checked.program orelse {
        std.debug.print("{s}\n{s}\n", .{ try checked.report(a), source });
        return error.NoProgram;
    };
}

pub fn run(a: Allocator, p: g.Program, state: *g.State) !g.Tree {
    return runWith(a, p, state, &.{});
}

pub fn runWith(a: Allocator, p: g.Program, state: *g.State, now: *const g.Now) !g.Tree {
    switch (try p.run(a, state, now)) {
        .ok => |t| return t,
        .stopped => |s| {
            std.debug.print("{s}\n", .{try s.diagnostic.report(a)});
            return error.Stopped;
        },
    }
}

/// The tree a text starts with.
pub fn first(a: Allocator, source: []const u8) !g.Tree {
    const p = try program(a, source);
    var state = try p.start(a);
    return run(a, p, &state);
}

pub fn words(a: Allocator, t: g.Tree) ![]const u8 {
    return g.describe(a, t);
}

/// The codes of a text's diagnostics of `level`, in order.
pub fn codes(a: Allocator, checked: g.Checked, level: g.Level) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (checked.diagnostics) |d| if (d.level == level) try out.append(a, d.code);
    return out.items;
}

pub fn errors(a: Allocator, source: []const u8) ![]const []const u8 {
    return codes(a, try g.check(a, source), .@"error");
}

pub fn warnings(a: Allocator, source: []const u8) ![]const []const u8 {
    return codes(a, try g.check(a, source), .warning);
}

pub fn expectCodes(expected: []const []const u8, got: []const []const u8) !void {
    const same = expected.len == got.len and for (expected, got) |x, y| {
        if (!std.mem.eql(u8, x, y)) break false;
    } else true;
    if (same) return;
    std.debug.print("expected", .{});
    for (expected) |c| std.debug.print(" {s}", .{c});
    std.debug.print(", got", .{});
    for (got) |c| std.debug.print(" {s}", .{c});
    std.debug.print("\n", .{});
    return error.TestExpectedEqual;
}

pub fn has(codes_: []const []const u8, code: []const u8) bool {
    for (codes_) |c| if (std.mem.eql(u8, c, code)) return true;
    return false;
}

/// The Value of this label.
pub fn shown(t: g.Tree, label: []const u8) !g.tree.Shown {
    for (t.nodes) |n| {
        if (n.part == .value and std.mem.eql(u8, n.part.value.label, label)) return n.part.value;
    }
    std.debug.print("no Value of {s}\n", .{label});
    return error.NoValue;
}

/// A card of `body` after `declarations`.
pub fn card(a: Allocator, declarations: []const u8, body: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "{s}\n<Card title=\"t\">{s}</Card>", .{ declarations, body });
}

/// The text of `{expression}` in a card.
pub fn textOf(a: Allocator, declarations: []const u8, expression: []const u8) ![]const u8 {
    const t = try first(a, try card(a, declarations, try std.fmt.allocPrint(a, "<Value label=\"v\" value={{{s}}} />", .{expression})));
    return (try shown(t, "v")).text;
}

pub fn repeat(a: Allocator, piece: []const u8, times: usize) ![]const u8 {
    const out = try a.alloc(u8, piece.len * times);
    for (0..times) |i| @memcpy(out[i * piece.len ..][0..piece.len], piece);
    return out;
}

pub fn contains(haystack: []const u8, needle: []const u8) bool {
    return std.mem.indexOf(u8, haystack, needle) != null;
}

fn number(v: json.Value) ?f64 {
    return switch (v) {
        .int, .uint, .float => json.Value.asFloat(v),
        else => null,
    };
}

/// Where two JSON values part, if they do. Numbers may differ by a millionth: the fixtures' were calculated apart.
pub fn differs(a: Allocator, expected: json.Value, got: json.Value, path: []const u8) !?[]const u8 {
    const differ = struct {
        fn f(al: Allocator, x: json.Value, y: json.Value, p: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "{s}: expected {s}, got {s}", .{ p, try json.stringifyAlloc(al, x), try json.stringifyAlloc(al, y) });
        }
    }.f;
    if (number(expected)) |x| {
        const y = number(got) orelse return try differ(a, expected, got, path);
        if (@abs(x - y) <= 1e-6 * @max(@abs(x), 1.0)) return null;
        return try differ(a, expected, got, path);
    }
    if (expected == .array and got == .array) {
        const x = expected.array.items;
        const y = got.array.items;
        for (0..@min(x.len, y.len)) |i| {
            if (try differs(a, x[i], y[i], try std.fmt.allocPrint(a, "{s}[{d}]", .{ path, i }))) |d| return d;
        }
        if (x.len != y.len) return try std.fmt.allocPrint(a, "{s}: {d} items, got {d}", .{ path, x.len, y.len });
        return null;
    }
    if (expected == .object and got == .object) {
        for (expected.object.keys(), expected.object.values()) |name, x| {
            const y = got.object.get(name) orelse continue;
            if (try differs(a, x, y, try std.fmt.allocPrint(a, "{s}.{s}", .{ path, name }))) |d| return d;
        }
        for (expected.object.keys()) |name| {
            if (!got.object.contains(name)) return try std.fmt.allocPrint(a, "{s}.{s} is missing", .{ path, name });
        }
        for (got.object.keys()) |name| {
            if (!expected.object.contains(name)) return try std.fmt.allocPrint(a, "{s}.{s} is not expected", .{ path, name });
        }
        return null;
    }
    if (json.Value.eql(expected, got)) return null;
    return try differ(a, expected, got, path);
}
