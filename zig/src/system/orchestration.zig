// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The parts of orchestration.rs that reading a conversation needs.

const std = @import("std");

pub const DELEGATE = "orchestration_delegate";
pub const COLLECT = "orchestration_collect";

/// How many subtasks one call of orchestration_delegate starts at most.
pub const MAX_TASKS = 8;

/// How much of an answer of orchestration_delegate or orchestration_collect the screens are given, in UTF-16 units: they
/// read in it which sessions were started there and why the others were not, or how each goes, so all of it, with room
/// for the paths, the reasons and the replies.
pub const MAX_ANSWER_SHOWN = MAX_TASKS * 4000;

/// Whether `name` is orchestration_delegate or orchestration_collect, as the agents' conversations name them: agy in the
/// second way.
pub fn isOnSubtasks(name: []const u8) bool {
    const tool = if (std.mem.startsWith(u8, name, "mcp__gasho__"))
        name["mcp__gasho__".len..]
    else if (std.mem.startsWith(u8, name, "mcp_gasho_"))
        name["mcp_gasho_".len..]
    else
        return false;
    return std.mem.eql(u8, tool, DELEGATE) or std.mem.eql(u8, tool, COLLECT);
}

/// wasm_plugins's NO_SESSION.
pub const no_session = "このセッションは見つかりません。";

/// The line of the API error that the end of a transcript ends with (orchestration/limits.rs's claude_error).
pub fn claudeError(arena: std.mem.Allocator, tail: []const u8) !?@import("../base/json.zig").Value {
    _ = .{ arena, tail };
    @panic("unported: orchestration::limits::claude_error");
}

/// The steps that the last set_steps call of these entries has (orchestration/handoff.rs's last_steps).
pub fn lastSteps(arena: std.mem.Allocator, entries: []const @import("../proto/protocol.zig").TranscriptEntry) !?@import("../base/json.zig").Value {
    _ = .{ arena, entries };
    @panic("unported: orchestration::handoff::last_steps");
}
