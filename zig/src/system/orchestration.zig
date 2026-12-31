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

// ---- kept with a session (managed.json) ----

/// What a session is told of its orchestration tools with its next message, once the person has switched them on in it.
pub const Tell = enum {
    /// It was started without them, and so without the rule.
    rule,
    /// It has the rule, and they refused since.
    again,
};

/// How the person has switched the orchestration tools of a session that has them.
pub const Switched = struct {
    /// Its calls are refused (OFF).
    off: bool = false,
    tell: ?Tell = null,

    /// As it is right after a session started without the tools was given them.
    pub const given: Switched = .{ .off = false, .tell = .rule };

    pub fn isDefault(s: Switched) bool {
        return !s.off and s.tell == null;
    }

    pub fn switchOn(s: *Switched) void {
        if (s.off) {
            s.off = false;
            if (s.tell == null) s.tell = .again;
        }
    }

    pub fn switchOff(s: *Switched) void {
        s.off = true;
        // Not told yet: nothing to take back. The rule is still to be told, once they are on.
        if (s.tell == .again) s.tell = null;
    }

    pub fn set(s: *Switched, on: bool) void {
        if (on) s.switchOn() else s.switchOff();
    }

    /// What is to be told with the next message.
    pub fn due(s: Switched) ?Tell {
        return if (s.off) null else s.tell;
    }
};

/// How far a session goes without asking the person, the narrowest first (orchestration/access.rs).
pub const Access = enum { read, ask, edit, auto };

/// How a subtask is kept apart from the session that gives it.
pub const Isolation = enum { read, worktree };

/// What the session of a subtask is kept to: saved with it, and so also when it starts again or is forked.
pub const Subtask = struct {
    access: Access,
    isolation: Isolation,
    foreign: bool = false,
    elsewhere: bool = false,
    base: ?[]const u8 = null,
    commander: bool = false,

    /// Whether what its agent is allowed besides its mode would let it go further than the session that gave it.
    pub fn confined(s: Subtask) bool {
        return s.foreign and @intFromEnum(s.access) < @intFromEnum(Access.auto);
    }

    /// What its Claude Code is started with. `--restricted` leaves out the settings of the person and of the folder,
    /// with the commands they allow and the hooks they run, and holds the file tools to the folder.
    pub fn claudeArgs(s: Subtask, arena: std.mem.Allocator) std.mem.Allocator.Error![]const []const u8 {
        const writes = "Edit,Write,NotebookEdit";
        const reads_only = s.isolation == .read;
        const mode: []const u8 = switch (s.access) {
            // The person takes its plan before it changes anything. Not with the tools of `--restricted` below, which
            // lack the one that shows a plan.
            .read => if (s.commander and !s.foreign) "plan" else "manual",
            .ask => "manual",
            .edit => "acceptEdits",
            .auto => "auto",
        };
        var args: std.ArrayList([]const u8) = .empty;
        try args.appendSlice(arena, &.{ "--permission-mode", mode });
        if (s.foreign) {
            try args.append(arena, "--restricted");
            const tools = "--tools=Read,Grep,Glob,Bash,WebFetch,WebSearch,AskUserQuestion";
            try args.append(arena, if (reads_only) tools else tools ++ "," ++ writes);
        }
        if (reads_only) try args.append(arena, "--disallowedTools=" ++ writes);
        return args.items;
    }
};
