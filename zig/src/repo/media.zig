// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The parts of media.rs that reading a conversation needs: the files a call of Claude Code's SendUserFile names.

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");

/// The tool, and the most files one call names that are shown (Claude sends a few at a time).
pub const SEND_FILE_TOOL = "SendUserFile";
const MAX_FILES_PER_CALL = 50;
const MAX_PATH = 4096;

/// `path.extname(p)`: from the last "." of the last part of the path, unless the part starts with it.
pub fn extname(path: []const u8) []const u8 {
    const trimmed = std.mem.trimEnd(u8, path, "/");
    const base = trimmed[if (std.mem.findScalarLast(u8, trimmed, '/')) |i| i + 1 else 0..];
    const dot = std.mem.findScalarLast(u8, base, '.') orelse return "";
    return if (dot == 0) "" else base[dot..];
}

/// What a file is shown as, by the extension of its name.
pub fn sentFileKind(file: []const u8) p.SentFileKind {
    const ext = extname(file);
    for ([_][]const u8{ ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp", ".svg" }) |e| {
        if (std.ascii.eqlIgnoreCase(ext, e)) return .image;
    }
    for ([_][]const u8{ ".mp4", ".m4v", ".mov", ".webm", ".ogv" }) |e| {
        if (std.ascii.eqlIgnoreCase(ext, e)) return .video;
    }
    return .file;
}

/// `path.normalize(p)` of an absolute path: without "." and "..", and the slashes doubled, keeping a trailing one.
fn normalizeAbs(arena: Allocator, path: []const u8) Allocator.Error![]const u8 {
    const out = try util.resolve(arena, path);
    if (std.mem.endsWith(u8, path, "/") and !std.mem.eql(u8, out, "/")) return std.fmt.allocPrint(arena, "{s}/", .{out});
    return out;
}

/// The files a call of SendUserFile names (`files`, from `cwd` when not absolute), or null when its input is not that
/// shape (an older or newer Claude Code): the call is then shown as a tool call. All of it is in `arena`.
pub fn sentFiles(arena: Allocator, input: ?json.Value, cwd: ?[]const u8) Allocator.Error!?[]const p.SentFile {
    const i = input orelse return null;
    const files = json.Value.asArray(i.get("files")) orelse return null;
    if (files.len == 0) return null;
    for (files) |f| {
        if (f != .string) return null;
    }
    const out = try arena.alloc(p.SentFile, @min(files.len, MAX_FILES_PER_CALL));
    for (out, files[0..out.len]) |*sent, given_value| {
        const given = given_value.string;
        const path = js.trim(given);
        var abs: ?[]const u8 = null;
        if (std.mem.startsWith(u8, path, "/")) {
            abs = try normalizeAbs(arena, path);
        } else if (cwd) |dir| {
            if (std.mem.startsWith(u8, dir, "/") and path.len != 0) {
                abs = try util.resolve(arena, try std.fmt.allocPrint(arena, "{s}/{s}", .{ dir, path }));
            }
        }
        const usable = if (abs) |a| util.jsLen(a) <= MAX_PATH and std.mem.findScalar(u8, a, 0) == null else false;
        sent.* = if (usable)
            .{ .kind = sentFileKind(abs.?), .path = try arena.dupe(u8, abs.?) }
        else
            .{ .path = try arena.dupe(u8, given), .kind = .file };
    }
    return out;
}
