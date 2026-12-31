// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The part of install.rs that starting a session needs: the program of this release (this_release_program). The rest
//! of install.rs is not ported.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const version = @import("embed").daemon_version;

const PROGRAM = "gasho-daemon";

/// GASHO_DAEMON_HOME, else $XDG_DATA_HOME/gasho/daemon (~/.local/share/gasho/daemon).
fn layoutRoot(arena: Allocator) Allocator.Error![]const u8 {
    if (util.getenv("GASHO_DAEMON_HOME")) |r| if (r.len > 0) return r;
    const base = if (util.getenv("XDG_DATA_HOME")) |x| (if (x.len > 0) x else null) else null;
    const data = base orelse try std.fs.path.join(arena, &.{ util.homeDir(), ".local", "share" });
    return std.fs.path.join(arena, &.{ data, "gasho", "daemon" });
}

/// The gasho-daemon whose folder has this program's gasho-terminal-host and claude-plugin/: this program's real path,
/// or for the service's copy, which has nothing beside it, its version's in `versions`.
pub fn thisReleaseProgram(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    const exe: []const u8 = std.process.executablePathAlloc(io, arena) catch "";
    const program = fs.canonicalize(arena, io, exe) catch exe;
    const root = try layoutRoot(arena);
    const copy = try std.fs.path.join(arena, &.{ root, PROGRAM });
    const is_copy = std.mem.eql(u8, program, copy) or
        std.mem.eql(u8, program, fs.canonicalize(arena, io, copy) catch "");
    if (!is_copy) return program;
    const binary = try std.fs.path.join(arena, &.{ root, "versions", version, PROGRAM });
    return fs.canonicalize(arena, io, binary) catch binary;
}
