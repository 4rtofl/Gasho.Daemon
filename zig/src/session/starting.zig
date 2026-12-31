// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The folders a session is starting in (daemon/starting.rs): from when a start, a fork, or a conversation to open again
//! is asked for, or a hibernated session comes back, until the session is among those listed. Nothing else tells of it
//! then (a session shown before it is Gasho's would look like one opened outside), and a worktree with one is used.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");

pub const Starting = struct {
    gpa: Allocator,
    mutex: Io.Mutex = .init,
    folders: std.ArrayList(*Here) = .empty,

    pub fn init(gpa: Allocator) Starting {
        return .{ .gpa = gpa };
    }

    pub fn deinit(s: *Starting) void {
        for (s.folders.items) |h| s.destroyOne(h);
        s.folders.deinit(s.gpa);
    }

    fn destroyOne(s: *Starting, h: *Here) void {
        s.gpa.free(h.folder);
        s.gpa.destroy(h);
    }

    /// A session is starting in `cwd` until what is returned is ended (`end`). Null when there is no memory: the start
    /// goes on, unmarked.
    pub fn begin(s: *Starting, io: Io, cwd: []const u8) ?*Here {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        // As git names a worktree's folder.
        const real: []const u8 = fs.canonicalize(a, io, cwd) catch (util.resolve(a, cwd) catch return null);
        const h = s.gpa.create(Here) catch return null;
        h.* = .{ .owner = s, .io = io, .folder = s.gpa.dupe(u8, real) catch {
            s.gpa.destroy(h);
            return null;
        } };
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        s.folders.append(s.gpa, h) catch {
            s.destroyOne(h);
            return null;
        };
        return h;
    }

    /// Whether a session is starting in `top` or in a folder inside it.
    pub fn inside(s: *Starting, io: Io, top: []const u8) bool {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        for (s.folders.items) |h| {
            if (util.isInside(arena.allocator(), h.folder, top) catch false) return true;
        }
        return false;
    }
};

pub const Here = struct {
    owner: *Starting,
    io: Io,
    folder: []const u8,

    /// The session is listed, or did not start.
    pub fn end(h: *Here) void {
        const s = h.owner;
        // `h` is freed before the lock is given back.
        const io = h.io;
        s.mutex.lockUncancelable(io);
        defer s.mutex.unlock(io);
        for (s.folders.items, 0..) |x, i| {
            if (x == h) {
                _ = s.folders.swapRemove(i);
                break;
            }
        }
        s.destroyOne(h);
    }
};

/// `end` of what `begin` gave, when it gave something.
pub fn finish(h: ?*Here) void {
    if (h) |x| x.end();
}

test "a folder has a session starting until the last of them is dropped" {
    const testing = std.testing;
    const io = testing.io;
    var tmp = try fs.TempDir.init(io, testing.allocator, "gasho-starting-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const top = try fs.canonicalize(a, io, tmp.path);
    const w = try std.fs.path.join(a, &.{ top, "w" });
    const other = try std.fs.path.join(a, &.{ top, "w-other" });
    const sub = try std.fs.path.join(a, &.{ w, "sub" });
    try Io.Dir.cwd().createDirPath(io, sub);
    const link = try std.fs.path.join(a, &.{ top, "link" });
    try Io.Dir.cwd().symLink(io, w, link, .{});
    var s = Starting.init(testing.allocator);
    defer s.deinit();
    const first = s.begin(io, sub).?;
    // By the folder a link leads to.
    const b = s.begin(io, link).?;
    try testing.expect(s.inside(io, w) and !s.inside(io, other));
    first.end();
    try testing.expect(s.inside(io, w) and !s.inside(io, sub));
    b.end();
    try testing.expect(!s.inside(io, w));
    // One that is not there does not start, and is told by the name it was given.
    const c = s.begin(io, other).?;
    defer c.end();
    try testing.expect(s.inside(io, other));
}
