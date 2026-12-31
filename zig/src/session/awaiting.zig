// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a session waits for before it goes on by itself (SessionInfo.awaiting; 4rtofl/Gasho.Epic#548), as the agent
//! says it with `gasho-daemon session wait --for … --then …`. It is forgotten when its next turn starts. The Rust:
//! daemon/awaiting.rs (its Daemon methods are in state.zig).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const protocol = @import("../proto/protocol.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const shlex = @import("../base/shlex.zig");

/// At most this much of `--for` and `--then` is kept: they are a line of the screen.
const max_text = 500;

pub const Wait = struct { waits_for: []const u8, then: []const u8 };

/// What each session waits for, by its id. Guarded by the owner's lock.
pub const Awaiting = struct {
    gpa: Allocator,
    map: std.array_hash_map.String(Entry) = .empty,

    const Entry = struct { arena: std.heap.ArenaAllocator, value: protocol.SessionAwaiting };

    pub fn deinit(w: *Awaiting) void {
        for (w.map.keys(), w.map.values()) |k, *v| {
            w.gpa.free(k);
            v.arena.deinit();
        }
        w.map.deinit(w.gpa);
    }

    /// `for_` and `then` are trimmed and clipped, and copied.
    pub fn set(w: *Awaiting, session_id: []const u8, waits_for: []const u8, then: []const u8, at: i64) Allocator.Error!*const protocol.SessionAwaiting {
        var arena: std.heap.ArenaAllocator = .init(w.gpa);
        errdefer arena.deinit();
        const value: protocol.SessionAwaiting = .{
            .for_ = try clipped(arena.allocator(), waits_for),
            .then = try clipped(arena.allocator(), then),
            .at = at,
        };
        const found = try w.map.getOrPut(w.gpa, session_id);
        if (found.found_existing) {
            found.value_ptr.arena.deinit();
        } else {
            found.key_ptr.* = try w.gpa.dupe(u8, session_id);
        }
        found.value_ptr.* = .{ .arena = arena, .value = value };
        return &found.value_ptr.value;
    }

    /// True when there was something.
    pub fn remove(w: *Awaiting, session_id: []const u8) bool {
        var e = w.map.fetchSwapRemove(session_id) orelse return false;
        w.gpa.free(e.key);
        e.value.arena.deinit();
        return true;
    }

    pub fn get(w: *const Awaiting, session_id: []const u8) ?protocol.SessionAwaiting {
        const e = w.map.getPtr(session_id) orelse return null;
        return e.value;
    }
};

fn clipped(a: Allocator, text: []const u8) Allocator.Error![]const u8 {
    return a.dupe(u8, try util.clip(a, js.trim(text), max_text));
}

/// `--for` and `--then` of `gasho-daemon session wait`, as the command a session of Codex or agy ran has them: the
/// command must begin with the words `gasho-daemon session wait` (gasho-daemon by any path) and be one command.
pub fn waitOfCommand(a: Allocator, command: []const u8) Allocator.Error!?Wait {
    const words = try shlex.split(a, command) orelse return null;
    for (words) |w| for ([_][]const u8{ "&&", "||", ";", "|", "&" }) |op| if (std.mem.eql(u8, w, op)) return null;
    if (words.len < 3) return null;
    const program = if (std.mem.findScalarLast(u8, words[0], '/')) |i| words[0][i + 1 ..] else words[0];
    if (!std.mem.eql(u8, program, "gasho-daemon") or !std.mem.eql(u8, words[1], "session") or !std.mem.eql(u8, words[2], "wait")) return null;
    const rest = words[3..];
    const waits_for = valueOf(rest, "--for") orelse return null;
    const then = valueOf(rest, "--then") orelse return null;
    return .{ .waits_for = waits_for, .then = then };
}

fn valueOf(rest: []const []const u8, name: []const u8) ?[]const u8 {
    for (rest, 0..) |w, i| if (std.mem.eql(u8, w, name)) {
        if (i + 1 >= rest.len or std.mem.startsWith(u8, rest[i + 1], "--")) return null;
        return rest[i + 1];
    };
    return null;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "a wait is a command that begins with gasho daemon session wait" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const one = (try waitOfCommand(a, "gasho-daemon session wait --for 'CI の結果' --then 'PR を直す'")).?;
    try testing.expectEqualStrings("CI の結果", one.waits_for);
    try testing.expectEqualStrings("PR を直す", one.then);
    const two = (try waitOfCommand(a, "/home/u/.local/bin/gasho-daemon session wait --then \"直す\" --for \"CI\"")).?;
    try testing.expectEqualStrings("CI", two.waits_for);
    try testing.expectEqualStrings("直す", two.then);
    for ([_][]const u8{
        "gasho-daemon session wait --for CI",
        "gasho-daemon session wait --for --then x",
        "echo gasho-daemon session wait --for a --then b",
        "cd /w && gasho-daemon session wait --for a --then b",
        "gasho-daemon session wait --for a --then b && rm -rf x",
        "gasho-daemon session list",
        "my-gasho-daemon session wait --for a --then b",
        "gasho-daemon session wait --for 'a --then b",
    }) |c| try testing.expect(try waitOfCommand(a, c) == null);
}

test "what a session waits for is replaced and forgotten" {
    var w: Awaiting = .{ .gpa = testing.allocator };
    defer w.deinit();
    _ = try w.set("s1", " CI ", "直す", 1);
    _ = try w.set("s1", "CI の結果", "直す", 2);
    try testing.expectEqualStrings("CI の結果", w.get("s1").?.for_);
    try testing.expect(w.remove("s1") and !w.remove("s1") and w.get("s1") == null);
}
