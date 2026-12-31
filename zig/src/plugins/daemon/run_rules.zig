// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a daemon part may run, and where (wasm_plugins/run_rules.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");

/// The variables a component may give a command: how it writes its output, nothing that says what it runs or reads. The
/// rest of its environment is gasho-daemon's own.
pub const ENV = [_][]const u8{ "GIT_OPTIONAL_LOCKS", "LC_ALL", "LANG", "NO_COLOR" };

/// The first name of `env` (entries with a `.name`) that is not one of ENV.
pub fn refusedName(env: anytype) ?[]const u8 {
    for (env) |e| {
        for (ENV) |name| {
            if (std.mem.eql(u8, name, e.name)) break;
        } else return e.name;
    }
    return null;
}

/// The file that runs for `program`, as an absolute path: a name is looked for on `path` (PATH, of gasho-daemon) in the
/// absolute folders alone, as a relative one would be a folder of where the command runs, which the component may write
/// to. Null when there is none. In `arena`.
pub fn findProgram(arena: Allocator, io: Io, program: []const u8, path: ?[]const u8) Allocator.Error!?[]const u8 {
    // GASHO_CLAUDE_BIN and the like may be paths.
    if (std.mem.findScalar(u8, program, '/') != null) return try util.resolve(arena, program);
    if (program.len == 0) return null;
    var folders = std.mem.splitScalar(u8, try absolutePath(arena, path) orelse return null, ':');
    while (folders.next()) |d| {
        const file = try std.fs.path.join(arena, &.{ d, program });
        const st = Io.Dir.cwd().statFile(io, file, .{}) catch continue;
        if (st.kind == .file and try executable(arena, file)) return file;
    }
    return null;
}

/// access(2) with X_OK (install::executable).
fn executable(arena: Allocator, file: []const u8) Allocator.Error!bool {
    const z = try arena.dupeSentinel(u8, file, 0);
    return std.c.access(z.ptr, std.c.X_OK) == 0;
}

/// `path` (PATH) with its absolute folders alone, for a command too: what it looks for by a name
/// (`#!/usr/bin/env node`) is not in the folder it runs in. Null when there is none: an empty PATH would be that folder.
pub fn absolutePath(arena: Allocator, path: ?[]const u8) Allocator.Error!?[]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var folders = std.mem.splitScalar(u8, path orelse return null, ':');
    while (folders.next()) |d| {
        if (d.len == 0 or d[0] != '/') continue;
        if (out.items.len != 0) try out.append(arena, ':');
        try out.appendSlice(arena, d);
    }
    return if (out.items.len == 0) null else out.items;
}

/// `Path::starts_with` of two canonical paths.
fn within(path: []const u8, dir: []const u8) bool {
    if (!std.mem.startsWith(u8, path, dir)) return false;
    return path.len == dir.len or dir.len == 1 or path[dir.len] == '/';
}

fn real(arena: Allocator, io: Io, path: []const u8) Allocator.Error!?[]const u8 {
    return fs.canonicalize(arena, io, path) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        else => null,
    };
}

/// `cwd` without symbolic links and "..", when it is a folder that is one of `exact`, or one of `roots` or in one: these
/// are read in the same way. In `arena`.
pub fn folder(
    arena: Allocator,
    io: Io,
    cwd: []const u8,
    roots: []const []const u8,
    exact: []const []const u8,
) Allocator.Error!?[]const u8 {
    if (cwd.len == 0 or cwd[0] != '/') return null;
    const at = try real(arena, io, cwd) orelse return null;
    const st = Io.Dir.cwd().statFile(io, at, .{}) catch return null;
    if (st.kind != .directory) return null;
    for (roots) |r| if (try real(arena, io, r)) |x| {
        if (within(at, x)) return at;
    };
    for (exact) |r| if (try real(arena, io, r)) |x| {
        if (std.mem.eql(u8, at, x)) return at;
    };
    return null;
}

const testing = std.testing;

const Var = struct { name: []const u8, value: []const u8 = "1" };

test "only the variables of the list are given" {
    try testing.expectEqual(null, refusedName(&[_]Var{
        .{ .name = "GIT_OPTIONAL_LOCKS" }, .{ .name = "LC_ALL" }, .{ .name = "LANG" }, .{ .name = "NO_COLOR" },
    }));
    for ([_][]const u8{ "PATH", "LD_PRELOAD", "GIT_SSH_COMMAND", "lang", "LANG ", "", "LC_CTYPE", "GH_HOST" }) |name| {
        try testing.expectEqualStrings(name, refusedName(&[_]Var{ .{ .name = "LANG" }, .{ .name = name } }).?);
    }
}

test "a program is looked for in the absolute folders of path" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const io = testing.io;
    var dir: fs.TempDir = try .init(io, testing.allocator, "gasho-rules");
    defer dir.deinit();
    const a = try dir.join(arena, "a");
    const b = try dir.join(arena, "b");
    try Io.Dir.cwd().createDirPath(io, a);
    try Io.Dir.cwd().createDirPath(io, b);
    const tool = try std.fs.path.join(arena, &.{ b, "tool" });
    try util.writeProgram(io, tool, "#!/bin/sh\n");
    // Not one that runs.
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try std.fs.path.join(arena, &.{ a, "tool" }), .data = "" });
    const path = try std.fmt.allocPrint(arena, ".::bin:{s}:{s}", .{ a, b });
    try testing.expectEqualStrings(tool, (try findProgram(arena, io, "tool", path)).?);
    try testing.expectEqual(null, try findProgram(arena, io, "none", path));
    try testing.expectEqual(null, try findProgram(arena, io, "", path));
    try testing.expectEqual(null, try findProgram(arena, io, "tool", null));
    var cwd_buf: [std.c.PATH_MAX]u8 = undefined;
    _ = std.c.getcwd(&cwd_buf, cwd_buf.len) orelse return error.NoCwd;
    var up: std.ArrayList(u8) = .empty;
    var parts = std.mem.tokenizeScalar(u8, std.mem.sliceTo(&cwd_buf, 0), '/');
    while (parts.next()) |_| try up.appendSlice(arena, "../");
    try up.appendSlice(arena, b[1..]);
    const relative_tool = try std.fs.path.join(arena, &.{ up.items, "tool" });
    try testing.expectEqual(.file, (try Io.Dir.cwd().statFile(io, relative_tool, .{})).kind);
    try testing.expectEqual(null, try findProgram(arena, io, "tool", up.items));
    // What GASHO_CLAUDE_BIN names stays what runs.
    try testing.expectEqualStrings("/opt/claude", (try findProgram(arena, io, "/opt/claude", null)).?);
    try testing.expectEqual('/', (try findProgram(arena, io, "bin/claude", null)).?[0]);
}

test "a command gets only the absolute folders of path" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    try testing.expectEqualStrings("/a:/b c", (try absolutePath(arena, "/a:/b c")).?);
    try testing.expectEqualStrings("/a:/b", (try absolutePath(arena, ":/a::.:bin:../x:/b:")).?);
    // An empty PATH would be the folder it runs in.
    try testing.expectEqual(null, try absolutePath(arena, ""));
    try testing.expectEqual(null, try absolutePath(arena, ".:bin"));
    try testing.expectEqual(null, try absolutePath(arena, null));
}

test "a folder is allowed by where it leads" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const io = testing.io;
    const cwd = Io.Dir.cwd();
    var dir: fs.TempDir = try .init(io, testing.allocator, "gasho-rules");
    defer dir.deinit();
    const top = try fs.canonicalize(arena, io, dir.path);
    const at = struct {
        fn at(x: Allocator, base: []const u8, sub: []const u8) ![]const u8 {
            return std.fs.path.join(x, &.{ base, sub });
        }
    }.at;
    const data = try at(arena, top, "data");
    const outside = try at(arena, top, "outside");
    const session = try at(arena, top, "session");
    try cwd.createDirPath(io, try at(arena, data, "work"));
    try cwd.createDirPath(io, outside);
    try cwd.createDirPath(io, try at(arena, session, "inner"));
    const link = struct {
        fn link(x: Allocator, to: []const u8, from: []const u8) !void {
            const t = try x.dupeSentinel(u8, to, 0);
            const f = try x.dupeSentinel(u8, from, 0);
            try testing.expectEqual(0, std.c.symlink(t.ptr, f.ptr));
        }
    }.link;
    const escape = try at(arena, data, "escape");
    const to_data = try at(arena, top, "to-data");
    const to_session = try at(arena, top, "to-session");
    try link(arena, outside, escape);
    try link(arena, data, to_data);
    try link(arena, session, to_session);
    try cwd.writeFile(io, .{ .sub_path = try at(arena, data, "file"), .data = "" });
    const roots = [_][]const u8{ to_data, try at(arena, top, "none") };
    const exact = [_][]const u8{to_session};
    const work = try at(arena, data, "work");
    for ([_][2][]const u8{
        .{ data, data },
        .{ work, work },
        .{ try at(arena, to_data, "work/../work"), work },
        .{ session, session },
    }) |c| try testing.expectEqualStrings(c[1], (try folder(arena, io, c[0], &roots, &exact)).?);
    for ([_][]const u8{
        outside,
        try at(arena, data, "../outside"),
        escape,
        try at(arena, data, "none"),
        try at(arena, data, "file"),
        try at(arena, top, "none"),
        try at(arena, session, "inner"),
        top,
        "data",
        "",
    }) |refused| try testing.expectEqual(null, try folder(arena, io, refused, &roots, &exact));
}
