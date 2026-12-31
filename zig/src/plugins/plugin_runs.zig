// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! How an agent's process is run for a plugin and for a copy of a session (plugin_runs.rs). The runs of a daemon
//! part (`Runs`) are the plugins area's to port; here is what session_run.zig and ask_copy.zig need.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");

/// How long a process may take to end after SIGTERM before SIGKILL.
pub const STOP: Io.Duration = .fromSeconds(5);

/// How to run a session's agent: its program, and what it runs with in place of gasho-daemon's environment. Never
/// sent to the daemon part, nor logged.
pub const RunSpec = struct {
    program: []const u8,
    /// A later entry of a name wins.
    env: []const util.EnvVar = &.{},
};

/// The program's file name, as the log and the person are told it.
pub fn displayName(program: []const u8) []const u8 {
    const name = std.fs.path.basename(program);
    return if (name.len == 0) program else name;
}

/// Why a program that is not there did not start, as run.exit's error says it.
pub fn notFound(arena: Allocator, program: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{s} が見つかりません（gasho-daemon の PATH か GASHO_*_BIN）。", .{displayName(program)});
}
