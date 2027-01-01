// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Where Claude Code's sessions of an account besides "home" keep their memory (accounts/memory.rs,
//! 4rtofl/Gasho.Epic#1744).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const json = @import("../../base/json.zig");

/// The setting of Claude Code that names the folder.
pub const MEMORY_SETTING = "autoMemoryDirectory";
/// The longest name Claude Code gives a project's folder.
const LONGEST_NAME: usize = 200;
/// What moves or names the memory's folder in Claude Code's environment.
pub const MOVED_BY = [3][]const u8{
    "CLAUDE_CODE_PROJECT_DIR_NAME",
    "CLAUDE_CODE_REMOTE_MEMORY_DIR",
    "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
};

/// The memory folder, in the folder `claude_home` of "home", of a session started in `cwd` with `env`. Null when Claude
/// Code's own name for it is not sure, or when the person set a memory folder. In `a`.
pub fn memoryDir(
    a: Allocator,
    io: Io,
    claude_home: []const u8,
    cwd_given: []const u8,
    env: *const std.array_hash_map.String([]const u8),
) Allocator.Error!?[]const u8 {
    for (MOVED_BY) |name| {
        if (env.get(name)) |v| if (v.len > 0) return null;
    }
    const cwd = fs.canonicalize(a, io, cwd_given) catch return null;
    const project = try projectOf(a, io, cwd) orelse return null;
    var settings: std.ArrayList([]const u8) = .empty;
    try settings.append(a, try std.fs.path.join(a, &.{ claude_home, "settings.json" }));
    var folders: std.ArrayList([]const u8) = .empty;
    var d: ?[]const u8 = cwd;
    while (d) |x| : (d = std.fs.path.dirname(x)) {
        if (!under(x, project.top)) break;
        try folders.append(a, x);
    }
    try folders.append(a, project.named_after);
    for (folders.items) |folder| {
        for ([_][]const u8{ "settings.json", "settings.local.json" }) |name| {
            try settings.append(a, try std.fs.path.join(a, &.{ folder, ".claude", name }));
        }
    }
    for (settings.items) |file| if (try maySetMemory(a, io, file)) return null;
    // Without a link on the way: that is what Claude Code asks about.
    const projects = fs.canonicalize(a, io, try std.fs.path.join(a, &.{ claude_home, "projects" })) catch return null;
    const name = try nameOf(a, project.named_after) orelse return null;
    const dir = try std.fs.path.join(a, &.{ projects, name, "memory" });
    return if (std.unicode.utf8ValidateSlice(dir)) dir else null;
}

/// Path::starts_with: `path` is `top` or inside it.
fn under(path: []const u8, top: []const u8) bool {
    if (std.mem.eql(u8, path, top)) return true;
    if (std.mem.eql(u8, top, "/")) return std.mem.startsWith(u8, path, "/");
    return path.len > top.len and std.mem.startsWith(u8, path, top) and path[top.len] == '/';
}

const Project = struct {
    /// The top of the working tree the folder is in, else the folder itself.
    top: []const u8,
    /// The path the memory's folder is named after.
    named_after: []const u8,
};

/// The project of the real path `cwd`. Null when what git keeps there does not say it plainly.
fn projectOf(a: Allocator, io: Io, cwd: []const u8) Allocator.Error!?Project {
    var d: ?[]const u8 = cwd;
    while (d) |dir| : (d = std.fs.path.dirname(dir)) {
        const dot = try std.fs.path.join(a, &.{ dir, ".git" });
        const stat = Io.Dir.cwd().statFile(io, dot, .{ .follow_symlinks = false }) catch |e| switch (e) {
            error.FileNotFound => continue,
            else => return null,
        };
        const named_after = switch (stat.kind) {
            .directory => dir,
            .file => try namedByGitFile(a, io, dir, dot) orelse return null,
            else => return null,
        };
        return .{ .top = dir, .named_after = named_after };
    }
    return .{ .top = cwd, .named_after = cwd };
}

/// What the memory is named after in `dir`, whose `.git` is the file `dot`.
fn namedByGitFile(a: Allocator, io: Io, dir: []const u8, dot: []const u8) Allocator.Error!?[]const u8 {
    const text = fs.readFile(a, io, dot) catch return null;
    var lines = std.mem.splitScalar(u8, text, '\n');
    const first = lines.first();
    if (!std.mem.startsWith(u8, first, "gitdir:")) return null;
    const git_dir = fs.canonicalize(a, io, try pathIn(a, dir, first[7..]) orelse return null) catch return null;
    const common = common: {
        const c = fs.readFile(a, io, try std.fs.path.join(a, &.{ git_dir, "commondir" })) catch |e| switch (e) {
            error.FileNotFound => return dir,
            else => return null,
        };
        break :common fs.canonicalize(a, io, try pathIn(a, git_dir, c) orelse return null) catch return null;
    };
    // Claude Code takes a worktree for its repository's only when the repository knows it at this place.
    const back_text = fs.readFile(a, io, try std.fs.path.join(a, &.{ git_dir, "gitdir" })) catch return null;
    const back = fs.canonicalize(a, io, try pathIn(a, git_dir, back_text) orelse return null) catch return null;
    const worktrees = try std.fs.path.join(a, &.{ common, "worktrees" });
    const parent = std.fs.path.dirname(git_dir) orelse return null;
    if (!std.mem.eql(u8, parent, worktrees) or !std.mem.eql(u8, back, dot)) return null;
    if (std.mem.eql(u8, std.fs.path.basename(common), ".git")) return std.fs.path.dirname(common);
    return common;
}

/// A path written in a file of git's, relative to `base`.
fn pathIn(a: Allocator, base: []const u8, text: []const u8) Allocator.Error!?[]const u8 {
    const t = std.mem.trim(u8, text, &std.ascii.whitespace);
    if (t.len == 0) return null;
    if (std.fs.path.isAbsolute(t)) return try a.dupe(u8, t);
    return try std.fs.path.join(a, &.{ base, t });
}

/// Claude Code's name for the folder of the project at `path`: a "-" for each UTF-16 unit that is not an ASCII letter
/// or digit. Null for one it would cut.
pub fn nameOf(a: Allocator, path: []const u8) Allocator.Error!?[]const u8 {
    var view = std.unicode.Utf8View.init(path) catch return null;
    var it = view.iterator();
    var out: std.ArrayList(u8) = .empty;
    while (it.nextCodepoint()) |c| {
        if (c < 128 and std.ascii.isAlphanumeric(@intCast(c))) {
            try out.append(a, @intCast(c));
        } else {
            try out.append(a, '-');
            if (c > 0xffff) try out.append(a, '-');
        }
    }
    return if (out.items.len <= LONGEST_NAME) try out.toOwnedSlice(a) else null;
}

/// Whether the settings in `file` set the memory's folder, or cannot be read to tell.
pub fn maySetMemory(a: Allocator, io: Io, file: []const u8) Allocator.Error!bool {
    const text = fs.readFile(a, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.FileNotFound => return false,
        else => return true,
    };
    const v = json.parse(a, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return true,
    };
    return v.get(MEMORY_SETTING) != null;
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "a name has a dash for each utf 16 unit but ascii letters and digits" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // As Claude Code 2.1.358 named these.
    try testing.expectEqualStrings("-u-Foo-Bar-1", (try nameOf(a, "/u/Foo.Bar_1")).?);
    try testing.expectEqualStrings("----e", (try nameOf(a, "/絵😀e")).?);
    try testing.expectEqualStrings("-e-z", (try nameOf(a, "/e\u{301}z")).?);
}

test "an environment that moves or names the memory is given no folder" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, testing.allocator, "gasho-memory-");
    defer tmp.deinit();
    const home = try tmp.join(a, "claude");
    try fs.makeDirs(io, try std.fs.path.join(a, &.{ home, "projects" }), 0o700);
    var env: std.array_hash_map.String([]const u8) = .empty;
    try testing.expect(try memoryDir(a, io, home, tmp.path, &env) != null);
    for (MOVED_BY) |name| {
        try env.put(a, name, "");
        try testing.expect(try memoryDir(a, io, home, tmp.path, &env) != null);
        try env.put(a, name, "x");
        try testing.expect(try memoryDir(a, io, home, tmp.path, &env) == null);
        env.clearRetainingCapacity();
    }
}

test "settings that cannot be read may set the memorys folder" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, testing.allocator, "gasho-memory-");
    defer tmp.deinit();
    const file = try tmp.join(a, "settings.json");
    try testing.expect(!try maySetMemory(a, io, file));
    try fs.write(io, file, "{ not json", .{});
    try testing.expect(try maySetMemory(a, io, file));
    try fs.write(io, file, "{}", .{});
    try testing.expect(!try maySetMemory(a, io, file));
}
