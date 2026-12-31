// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The part of install.rs that starting a session needs: the programs of this release (this_release_program) and the one
//! that stays across updates (lasting_program). The rest of install.rs is not ported.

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

/// The path to run gasho-daemon by in a command kept across updates (lasting_program of this_install): `current`'s
/// gasho-daemon for an installed version, whose own folder an update removes; the program itself, built from a clone.
pub fn lastingProgram(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    const exe: []const u8 = std.process.executablePathAlloc(io, arena) catch "";
    const program = fs.canonicalize(arena, io, exe) catch exe;
    const root = try layoutRoot(arena);
    const current = try std.fs.path.join(arena, &.{ root, "current", PROGRAM });
    const copy = try std.fs.path.join(arena, &.{ root, PROGRAM });
    if (std.mem.eql(u8, program, copy) or std.mem.eql(u8, program, fs.canonicalize(arena, io, copy) catch "")) return current;
    const versions = try std.fs.path.join(arena, &.{ root, "versions" });
    for ([_][]const u8{ versions, fs.canonicalize(arena, io, versions) catch versions }) |dir| {
        if (!std.mem.startsWith(u8, program, dir) or program.len <= dir.len or program[dir.len] != '/') continue;
        const rel = program[dir.len + 1 ..];
        const slash = std.mem.indexOfScalar(u8, rel, '/') orelse continue;
        if (isVersion(rel[0..slash]) and std.mem.eql(u8, rel[slash + 1 ..], PROGRAM)) return current;
    }
    return program;
}

/// A version as a release has it, and as a folder of `versions` is named: x.y.z.
fn isVersion(s: []const u8) bool {
    var parts = std.mem.splitScalar(u8, s, '.');
    var n: usize = 0;
    while (parts.next()) |p| : (n += 1) {
        if (p.len < 1 or p.len > 9) return false;
        for (p) |c| if (!std.ascii.isDigit(c)) return false;
    }
    return n == 3;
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
