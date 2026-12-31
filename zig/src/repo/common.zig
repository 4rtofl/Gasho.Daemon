// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the files of this area share: Rust's idea of whitespace, a regular expression of the shim, a deep copy and the
//! errno of an error of std.Io.

const std = @import("std");
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const why_mod = @import("../base/why.zig");

/// `char::is_whitespace`.
pub fn isRustSpace(c: u21) bool {
    return switch (c) {
        9...13, ' ', 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// `str::trim`.
pub fn trim(s: []const u8) []const u8 {
    var start: usize = 0;
    while (start < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[start]) catch break;
        if (start + n > s.len) break;
        const c = std.unicode.utf8Decode(s[start..][0..n]) catch break;
        if (!isRustSpace(c)) break;
        start += n;
    }
    var end: usize = s.len;
    while (end > start) {
        var i = end - 1;
        while (i > start and (s[i] & 0xc0) == 0x80) i -= 1;
        const c = std.unicode.utf8Decode(s[i..end]) catch break;
        if (!isRustSpace(c)) break;
        end = i;
    }
    return s[start..end];
}

/// A regular expression of the crate regex (through the shim), compiled when first asked and then kept.
pub const Regex = struct {
    pattern: []const u8,
    compiled: std.atomic.Value(?*anyopaque) = .init(null),

    pub fn isMatch(re: *Regex, text: []const u8) bool {
        var out: [2]isize = undefined;
        return gs_regex_captures(re.get(), text.ptr, text.len, 0, &out, out.len);
    }

    fn get(re: *Regex) *anyopaque {
        if (re.compiled.load(.acquire)) |r| return r;
        var err: ?[*]u8 = null;
        var err_len: usize = 0;
        const made = gs_regex_new(re.pattern.ptr, re.pattern.len, &err, &err_len) orelse @panic("a pattern");
        if (re.compiled.cmpxchgStrong(null, made, .acq_rel, .acquire)) |other| {
            gs_regex_free(made);
            return other.?;
        }
        return made;
    }
};

extern fn gs_regex_new(ptr: [*]const u8, len: usize, err: *?[*]u8, err_len: *usize) ?*anyopaque;
extern fn gs_regex_free(re: *anyopaque) void;
extern fn gs_regex_captures(re: *anyopaque, ptr: [*]const u8, len: usize, start: usize, out: [*]isize, out_len: usize) bool;

/// A copy of `v` (strings, slices, optionals, structs, enums and unions) that lives in `arena`.
pub fn dupe(arena: Allocator, v: anytype) Allocator.Error!@TypeOf(v) {
    const T = @TypeOf(v);
    switch (@typeInfo(T)) {
        .int, .float, .bool, .@"enum", .void => return v,
        .optional => return if (v) |x| try dupe(arena, x) else null,
        .pointer => |p| {
            if (p.size != .slice) @compileError("dupe: " ++ @typeName(T));
            if (p.child == u8) return try arena.dupe(u8, v);
            const out = try arena.alloc(p.child, v.len);
            for (v, out) |item, *to| to.* = try dupe(arena, item);
            return out;
        },
        .@"struct" => |s| {
            var out: T = v;
            inline for (s.field_names, s.field_types) |name, F| {
                if (needsCopy(F)) @field(out, name) = try dupe(arena, @field(v, name));
            }
            return out;
        },
        .@"union" => switch (v) {
            inline else => |x, tag| return @unionInit(T, @tagName(tag), if (@TypeOf(x) == void) x else try dupe(arena, x)),
        },
        else => @compileError("dupe: " ++ @typeName(T)),
    }
}

fn needsCopy(comptime T: type) bool {
    return switch (@typeInfo(T)) {
        .int, .float, .bool, .@"enum", .void => false,
        else => true,
    };
}

/// The errno of an error that std.Io gave; null for one that has none.
pub fn errnoOf(e: anyerror) ?std.c.E {
    return switch (e) {
        error.FileNotFound => .NOENT,
        error.AccessDenied => .ACCES,
        error.PermissionDenied => .PERM,
        error.PathAlreadyExists => .EXIST,
        error.NotDir => .NOTDIR,
        error.IsDir => .ISDIR,
        error.NoSpaceLeft => .NOSPC,
        error.DiskQuota => .DQUOT,
        error.ReadOnlyFileSystem => .ROFS,
        error.SymLinkLoop => .LOOP,
        else => null,
    };
}

pub const osError = why_mod.osError;
pub const lossy = util.utf8Lossy;

/// Runs `f(ctx, item)` for every item at once, and waits for all (`join_all`). One that cannot be started is run here.
pub fn forEach(io: std.Io, items: anytype, ctx: anytype, comptime f: anytype) std.Io.Cancelable!void {
    var group: std.Io.Group = .init;
    defer group.cancel(io);
    for (items) |item| group.concurrent(io, f, .{ ctx, item }) catch f(ctx, item);
    try group.await(io);
}
