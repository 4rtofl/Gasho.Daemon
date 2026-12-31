// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the operations log is told of the sessions and the worktrees that a plugin's daemon part changed
//! (plugin.operation, plugin API 2.2; wasm_plugins/operations.rs): what its screens, its tasks and its lifecycle.run
//! changed. The call of a "write" method is in the log already. The caller makes the change in a task of its own (it
//! goes on, and is told of, also when the part stops waiting for it):
//!
//!     const origin = Origin.now(write, api);                        // as the import is called, before it waits
//!     const n = if (origin.told) try note(arena, origin, id, try launched(arena, name, cwd)) else null;
//!     const result = change() catch json of {"ok": false, "error": NO_ANSWER};
//!     if (n) |x| if (done(result)) { log x.line; send x.message; }

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const p = @import("../../proto/generated.zig");
const api_version = @import("../wasm/api.zig");

/// The plugin API whose parts' changes are told.
const SINCE = "2.2";
pub const NO_ANSWER = "gasho-daemon が答えませんでした。";
pub const SUMMARY_MAX = 200;

/// Where a change came from.
pub const Origin = struct {
    told: bool,
    /// The message it came of, when it is told of one.
    request: ?[]const u8 = null,

    /// `write`: the permission to write of the code running now (`.screen`, `.request`), or null.
    pub fn now(write: anytype, api: []const u8) Origin {
        // A method of kind "write" is logged by the Gasho server.
        const logged = if (write) |w| !w.screen else false;
        if (logged or !api_version.since(api, SINCE)) return .{ .told = false };
        return .{ .told = true, .request = if (write) |w| w.request else null };
    }
};

pub const Note = struct {
    /// What gasho-daemon's own log says.
    line: []const u8,
    message: p.DaemonToHub,
};

/// What is to be told once the change is done; asked before, while what goes is still there.
pub fn note(arena: Allocator, origin: Origin, plugin: []const u8, summary: []const u8) Allocator.Error!?Note {
    if (!origin.told) return null;
    const short = try inShort(arena, summary, SUMMARY_MAX);
    return .{
        .line = try std.fmt.allocPrint(arena, "plugin {s}: {s}", .{ plugin, short }),
        .message = .{ .@"plugin.operation" = .{ .plugin = plugin, .request_id = origin.request, .summary = short } },
    };
}

/// Whether the change, whose value is its command.result, was done.
pub fn done(result: json.Value) bool {
    const ok = result.get("ok") orelse return false;
    return ok.asBool() == true;
}

fn isSpace(c: u21) bool {
    // Unicode's White_Space, as char::is_whitespace.
    return switch (c) {
        '\t'...'\r', ' ', 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// Words for the operations log: on one line, and not too long (`max` code points).
pub fn inShort(arena: Allocator, words: []const u8, max: usize) Allocator.Error![]const u8 {
    var line: std.ArrayList(u8) = .empty;
    var chars: usize = 0;
    var cut: usize = 0;
    var gap = false;
    var i: usize = 0;
    while (i < words.len) {
        const n = std.unicode.utf8ByteSequenceLength(words[i]) catch 1;
        const end = @min(i + n, words.len);
        const c: u21 = std.unicode.utf8Decode(words[i..end]) catch 0xfffd;
        defer i = end;
        if (isSpace(c)) {
            gap = line.items.len != 0;
            continue;
        }
        if (gap) {
            if (chars == max - 1) cut = line.items.len;
            try line.append(arena, ' ');
            chars += 1;
            gap = false;
        }
        if (chars == max - 1) cut = line.items.len;
        try line.appendSlice(arena, words[i..end]);
        chars += 1;
    }
    if (chars <= max) return line.items;
    return std.mem.concat(arena, u8, &.{ line.items[0..cut], "…" });
}

/// `name` trimmed with the folder, or the folder alone.
fn named(arena: Allocator, name: ?[]const u8, cwd: []const u8) Allocator.Error![]const u8 {
    const n = @import("../../base/js.zig").trim(name orelse "");
    if (n.len == 0) return cwd;
    return std.fmt.allocPrint(arena, "{s}（{s}）", .{ n, cwd });
}

pub fn launched(arena: Allocator, name: ?[]const u8, cwd: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "セッションを起動：{s}", .{try named(arena, name, cwd)});
}

/// `what` was done with the session `id`; `sessions` have `.id`, `.title`, `.name` and `.cwd`.
pub fn ofSession(arena: Allocator, sessions: anytype, what: []const u8, id: []const u8) Allocator.Error![]const u8 {
    const who = for (sessions) |s| {
        if (std.mem.eql(u8, s.id, id)) break try named(arena, s.title orelse s.name, s.cwd);
    } else id;
    return std.fmt.allocPrint(arena, "{s}：{s}", .{ what, who });
}

/// `worktrees` have `.path` and `.branch`.
pub fn worktreeRemoved(
    arena: Allocator,
    worktrees: anytype,
    path: []const u8,
    branch: ?[]const u8,
) Allocator.Error![]const u8 {
    const there: ?[]const u8 = for (worktrees) |w| {
        if (std.mem.eql(u8, w.path, path)) break w.branch;
    } else null;
    if (there orelse branch) |b| return std.fmt.allocPrint(arena, "worktree を削除：{s}（{s}）", .{ path, b });
    return std.fmt.allocPrint(arena, "worktree を削除：{s}", .{path});
}

const testing = std.testing;

test "what the operations log is told of" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const W = struct { screen: bool, request: []const u8 };
    try testing.expect(!Origin.now(@as(?W, .{ .screen = false, .request = "r" }), "2.2").told);
    try testing.expect(!Origin.now(@as(?W, null), "2.1").told);
    try testing.expectEqualStrings("r", Origin.now(@as(?W, .{ .screen = true, .request = "r" }), "2.2").request.?);
    const n = (try note(arena, Origin.now(@as(?W, null), "2.3"), "x", " a\n\t b ")).?;
    try testing.expectEqualStrings("plugin x: a b", n.line);
    try testing.expectEqualStrings("ab…", try inShort(arena, "abcd", 3));
    try testing.expectEqualStrings("abc", try inShort(arena, "abc", 3));
    try testing.expectEqualStrings("セッションを起動：n（/c）", try launched(arena, " n ", "/c"));
    try testing.expectEqualStrings("セッションを起動：/c", try launched(arena, "  ", "/c"));
}
