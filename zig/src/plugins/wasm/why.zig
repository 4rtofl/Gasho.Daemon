// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Why a plugin does not run, as the hosts keep it (wasm-host/src/errors.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");

/// The most of an error in plugin.status, in characters: gasho-hub keeps no more.
pub const max_error = 2000;

pub const memory_exceeded = "メモリーを 512MB より多く使おうとしたので止めました。";
pub const timed_out = "時間がかかりすぎたので止めました。";
pub const copied_too_much = "渡す値か答えが大きすぎます。1 回の呼び出しで 64MB までなので、プラグインを止めました。";

/// An error as plugin.status and the log have it: max_error characters at most.
pub fn cut(text: []const u8) []const u8 {
    var chars: usize = 0;
    var i: usize = 0;
    while (i < text.len) {
        if (chars == max_error) return text[0..i];
        i += std.unicode.utf8ByteSequenceLength(text[i]) catch 1;
        chars += 1;
    }
    return text;
}

/// Why a part stopped, or did not start. Both texts are owned (by the allocator given to make it).
pub const Why = struct {
    /// For the person: plugin.status, the answers to the calls, the screens.
    said: []const u8,
    /// For the log: all that is known, with where in the part it was when its code trapped.
    logged: []const u8,

    pub fn of(gpa: Allocator, text: []const u8) Allocator.Error!Why {
        const said = try gpa.dupe(u8, text);
        errdefer gpa.free(said);
        return .{ .said = said, .logged = try gpa.dupe(u8, text) };
    }

    pub fn print(gpa: Allocator, comptime fmt: []const u8, args: anytype) Allocator.Error!Why {
        const said = try std.fmt.allocPrint(gpa, fmt, args);
        errdefer gpa.free(said);
        return .{ .said = said, .logged = try gpa.dupe(u8, said) };
    }

    pub fn dupe(w: Why, gpa: Allocator) Allocator.Error!Why {
        const said = try gpa.dupe(u8, w.said);
        errdefer gpa.free(said);
        return .{ .said = said, .logged = try gpa.dupe(u8, w.logged) };
    }

    pub fn deinit(w: Why, gpa: Allocator) void {
        gpa.free(w.said);
        gpa.free(w.logged);
    }

    /// Of a part whose code ended with the shim's WHY `e`.
    pub fn ended(gpa: Allocator, e: json.Value) Allocator.Error!Why {
        if (flag(e, "exceeded")) return of(gpa, memory_exceeded);
        if (flag(e, "cut")) return of(gpa, timed_out);
        if (flag(e, "copied")) return of(gpa, copied_too_much);
        return trapped(gpa, e);
    }

    /// Of a component that could not be instantiated: as `ended` when its own code ran and trapped; otherwise what it
    /// lacks.
    pub fn notStarted(gpa: Allocator, e: json.Value) Allocator.Error!Why {
        if (flag(e, "guest")) return ended(gpa, e);
        return print(gpa, "component を始められませんでした：{s}", .{message(e)});
    }

    /// A trap (a panic is one) in one line: its innermost cause, without where in the part it was.
    fn trapped(gpa: Allocator, e: json.Value) Allocator.Error!Why {
        const root = json.Value.asString(e.get("rootCause")) orelse message(e);
        const first = root[0 .. std.mem.indexOfScalar(u8, root, '\n') orelse root.len];
        const said = try std.fmt.allocPrint(gpa, "プラグインの中でエラーが起きたので、止まりました（{s}）。", .{first});
        errdefer gpa.free(said);
        return .{ .said = said, .logged = try gpa.dupe(u8, message(e)) };
    }

    fn message(e: json.Value) []const u8 {
        return json.Value.asString(e.get("message")) orelse "";
    }

    fn flag(e: json.Value, key: []const u8) bool {
        return json.Value.asBool(e.get(key)) orelse false;
    }
};

test "an error is cut only when it is long" {
    const gpa = std.testing.allocator;
    try std.testing.expectEqualStrings("", cut(""));
    try std.testing.expectEqualStrings("offline", cut("offline"));
    const most = try gpa.alloc(u8, 3 * max_error);
    defer gpa.free(most);
    for (0..max_error) |i| @memcpy(most[i * 3 ..][0..3], "長");
    try std.testing.expectEqualStrings(most, cut(most));
    const more = try std.mem.concat(gpa, u8, &.{ most, "い" });
    defer gpa.free(more);
    try std.testing.expectEqualStrings(most, cut(more));
}

test "a cause of several lines is told by its first, and the limits keep their words" {
    const gpa = std.testing.allocator;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const e = try json.parse(a,
        \\{"exceeded":false,"cut":false,"copied":false,"guest":true,"rootCause":"the cause\nmore of it","message":"around it: the cause\nmore of it"}
    );
    const why = try Why.ended(gpa, e);
    defer why.deinit(gpa);
    try std.testing.expectEqualStrings("プラグインの中でエラーが起きたので、止まりました（the cause）。", why.said);
    try std.testing.expectEqualStrings("around it: the cause\nmore of it", why.logged);
    for ([_][2][]const u8{
        .{ "{\"exceeded\":true}", memory_exceeded },
        .{ "{\"cut\":true}", timed_out },
        .{ "{\"copied\":true}", copied_too_much },
    }) |case| {
        const w = try Why.ended(gpa, try json.parse(a, case[0]));
        defer w.deinit(gpa);
        try std.testing.expectEqualStrings(case[1], w.said);
    }
    const missing = try Why.notStarted(gpa, try json.parse(a, "{\"guest\":false,\"message\":\"missing import\"}"));
    defer missing.deinit(gpa);
    try std.testing.expectEqualStrings("component を始められませんでした：missing import", missing.said);
    try std.testing.expectEqualStrings(missing.said, missing.logged);
}

// wasm-host/tests/errors.rs: a trap of the component's start function comes from the shim as the part's own code.
test "a trap as the part starts is told the same" {
    const gpa = std.testing.allocator;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const why = try Why.notStarted(gpa, try json.parse(arena.allocator(),
        \\{"exceeded":false,"cut":false,"copied":false,"guest":true,"rootCause":"wasm trap: wasm `unreachable` instruction executed","message":"error while executing at wasm backtrace:\n    0: m!t: wasm trap: wasm `unreachable` instruction executed"}
    ));
    defer why.deinit(gpa);
    try std.testing.expectEqualStrings("プラグインの中でエラーが起きたので、止まりました（wasm trap: wasm `unreachable` instruction executed）。", why.said);
    try std.testing.expect(std.mem.find(u8, why.logged, "error while executing at wasm backtrace:\n") != null);
}
