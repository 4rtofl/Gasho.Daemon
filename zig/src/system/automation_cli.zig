// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon automation` (automation_cli.rs), not ported yet: its entry, for the mock of claude to run it in a
//! Reaction's conversation.

const std = @import("std");
const Allocator = std.mem.Allocator;

/// automation_cli::automation_command: what the command with `args` prints, its requests sent to the control socket
/// `control`.
pub fn automationCommand(arena: Allocator, io: std.Io, args: []const []const u8, control: []const u8) error{ Failed, OutOfMemory }![]const u8 {
    _ = .{ arena, io, args, control };
    @panic("unported: automation_cli::automation_command");
}
