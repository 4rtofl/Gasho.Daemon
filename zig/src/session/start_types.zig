// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What starting a Claude Code takes and gives (launch.rs's ClaudeStart, ClaudeStarted and StartFailed): launch.zig
//! starts it, asleep.zig asks for it.

const managed = @import("managed.zig");

/// Which session ids a Claude Code that is starting is taken as started with.
pub const Accept = union(enum) {
    any,
    /// A session coming back: this one only.
    only: []const u8,
    /// A fork never takes the session it was forked from.
    other_than: []const u8,

    pub fn takes(a: Accept, id: []const u8) bool {
        const std = @import("std");
        return switch (a) {
            .any => true,
            .only => |x| std.mem.eql(u8, x, id),
            .other_than => |x| !std.mem.eql(u8, x, id),
        };
    }
};

pub const ClaudeStart = struct {
    claude_args: []const []const u8 = &.{},
    resuming: bool = false,
    trust: bool = false,
    /// Start it with `--chrome` (Claude in Chrome); its first explanation of it is closed with Enter.
    chrome: bool = false,
    /// Start it as a chat, without the plugin and the rule about worktrees.
    chat: bool = false,
    accept: Accept = .any,
    /// The account of Claude Code it runs with; the default when null.
    account: ?[]const u8 = null,
    /// What else it is given (ManagedSession::start_options).
    options: managed.StartOptions = .{},
};

pub const ClaudeStarted = struct {
    session_id: []const u8,
    terminal: []const u8,
    pid: i64,
    /// Claude Code asked how to resume an old, long session, and was answered with Esc.
    resume_asked: bool = false,
    mcp_declined: bool = false,
    reads_attachments: bool = false,
};

pub const StartResult = union(enum) {
    ok: ClaudeStarted,
    failed: struct { @"error": []const u8, needs_trust: bool = false, warnings: []const []const u8 = &.{} },
};
