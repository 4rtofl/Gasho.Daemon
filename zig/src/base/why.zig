// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The message of a failure that a person or a caller reads: what Rust has in `Result<_, String>`. A function that can
//! fail with one takes `why: *Why`, sets it and returns `error.Failed`:
//!
//!     fn open(arena: Allocator, path: []const u8, why: *Why) error{ Failed, OutOfMemory }!File {
//!         ... catch |e| return why.fail(arena, "{s}: {t}", .{ path, e });
//!     }
//!
//! The text is in the arena passed to `fail`.

const std = @import("std");

pub const Why = struct {
    text: []const u8 = "",

    pub fn fail(w: *Why, arena: std.mem.Allocator, comptime fmt: []const u8, args: anytype) error{ Failed, OutOfMemory } {
        w.text = try std.fmt.allocPrint(arena, fmt, args);
        return error.Failed;
    }
};

/// As `std::io::Error`'s Display ("No such file or directory (os error 2)"), which many messages end with.
pub fn osError(arena: std.mem.Allocator, err: anyerror) std.mem.Allocator.Error![]const u8 {
    const E = std.c.E;
    const e: ?E = switch (err) {
        error.FileNotFound => .NOENT,
        error.AccessDenied => .ACCES,
        error.PermissionDenied => .PERM,
        error.PathAlreadyExists => .EXIST,
        error.NotDir => .NOTDIR,
        error.IsDir => .ISDIR,
        error.DirNotEmpty => .NOTEMPTY,
        error.NameTooLong => .NAMETOOLONG,
        error.NoSpaceLeft => .NOSPC,
        error.DiskQuota => .DQUOT,
        error.ReadOnlyFileSystem => .ROFS,
        error.FileBusy => .TXTBSY,
        error.SymLinkLoop => .LOOP,
        error.ProcessFdQuotaExceeded => .MFILE,
        error.SystemFdQuotaExceeded => .NFILE,
        error.BrokenPipe => .PIPE,
        error.ConnectionRefused => .CONNREFUSED,
        error.ConnectionResetByPeer => .CONNRESET,
        else => null,
    };
    if (e) |code| {
        const text = std.mem.span(strerror(@intFromEnum(code)));
        return std.fmt.allocPrint(arena, "{s} (os error {d})", .{ text, @intFromEnum(code) });
    }
    return std.fmt.allocPrint(arena, "{t}", .{err});
}

extern "c" fn strerror(errnum: c_int) [*:0]u8;

test "os errors are worded as Rust's" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    try std.testing.expectEqualStrings("No such file or directory (os error 2)", try osError(arena.allocator(), error.FileNotFound));
}
