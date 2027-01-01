// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What keeps the accounts' logins to the person's user on the working server (accounts/guard.rs, 4rtofl/Gasho.Epic#497):
//! the modes of the state folder, of the accounts' folders and of accounts.json, and what of a CLI's words may be logged.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const why_mod = @import("../../base/why.zig");
const log = @import("../../base/log.zig").log;

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// A file or folder that others than its owner may reach.
pub const TooWide = struct { path: []const u8, mode: u32, want: u32 };

/// The kind and permission bits of `path`, without following a link.
fn lstat(io: Io, path: []const u8) ?Io.Dir.Stat {
    return Io.Dir.cwd().statFile(io, path, .{ .follow_symlinks = false }) catch null;
}

fn modeOf(s: Io.Dir.Stat) u32 {
    return @intCast(@backingInt(s.permissions) & 0o777);
}

/// What of the state folder is wider than it should be. In `a`.
pub fn tooWide(a: Allocator, io: Io, state_dir: []const u8) Allocator.Error![]TooWide {
    const Guarded = struct { path: []const u8, want: u32 };
    var guarded: std.ArrayList(Guarded) = .empty;
    try guarded.append(a, .{ .path = state_dir, .want = DIR_MODE });
    try guarded.append(a, .{ .path = try std.fs.path.join(a, &.{ state_dir, "accounts.json" }), .want = FILE_MODE });
    var folders: std.ArrayList([]const u8) = .empty;
    try folders.append(a, try std.fs.path.join(a, &.{ state_dir, "accounts" }));
    while (folders.pop()) |dir| {
        const s = lstat(io, dir) orelse continue;
        if (s.kind != .directory) continue;
        if (Io.Dir.cwd().openDir(io, dir, .{ .iterate = true })) |handle| {
            var d = handle;
            defer d.close(io);
            var it = d.iterate();
            while (it.next(io) catch null) |e| {
                if (e.kind == .directory) try folders.append(a, try std.fs.path.join(a, &.{ dir, e.name }));
            }
        } else |_| {}
        try guarded.append(a, .{ .path = dir, .want = DIR_MODE });
    }
    // The keys of the API connections (api.rs).
    const keys = try std.fs.path.join(a, &.{ state_dir, "accounts/api-keys" });
    if (Io.Dir.cwd().openDir(io, keys, .{ .iterate = true })) |handle| {
        var d = handle;
        defer d.close(io);
        var it = d.iterate();
        while (it.next(io) catch null) |e| {
            if (e.kind == .file) try guarded.append(a, .{ .path = try std.fs.path.join(a, &.{ keys, e.name }), .want = FILE_MODE });
        }
    } else |_| {}
    var out: std.ArrayList(TooWide) = .empty;
    for (guarded.items) |g| {
        const s = lstat(io, g.path) orelse continue;
        const mode = modeOf(s);
        if (mode & ~g.want != 0) try out.append(a, .{ .path = g.path, .mode = mode, .want = g.want });
    }
    return out.toOwnedSlice(a);
}

/// Narrows what `tooWide` finds, at each start of gasho-daemon, and logs each.
pub fn narrow(a: Allocator, io: Io, state_dir: []const u8) Allocator.Error!void {
    for (try tooWide(a, io, state_dir)) |w| {
        if (fs.setMode(io, w.path, w.want)) |_| {
            log("{s} was {o}; it is {o} now", .{ w.path, w.mode, w.want });
        } else |e| {
            log("{s} is {o} and cannot be made {o} {s}", .{ w.path, w.mode, w.want, try why_mod.osError(a, e) });
        }
    }
}

/// `text` as it may be logged: a URL keeps its scheme, host and path; a word that looks like a code becomes "…".
pub fn redacted(a: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var rest = text;
    while (rest.len > 0) {
        if (std.mem.startsWith(u8, rest, "https://") or std.mem.startsWith(u8, rest, "http://")) {
            const end = urlEnd(rest);
            const url = rest[0..end];
            if (std.mem.indexOfAny(u8, url, "?#")) |at| {
                try out.appendSlice(a, url[0..at]);
                try out.appendSlice(a, "?…");
            } else try out.appendSlice(a, url);
            rest = rest[end..];
        } else if (isWord(rest[0])) {
            var end: usize = 0;
            while (end < rest.len) : (end += 1) {
                if (!isWord(rest[end]) or (end > 0 and (std.mem.startsWith(u8, rest[end..], "https://") or std.mem.startsWith(u8, rest[end..], "http://")))) break;
            }
            // A word that ends a sentence keeps its full stop.
            const cut = std.mem.trimEnd(u8, rest[0..end], ".");
            const word = if (cut.len == 0) rest[0..end] else cut;
            try out.appendSlice(a, if (codeLike(word)) "…" else word);
            rest = rest[word.len..];
        } else {
            const n = std.unicode.utf8ByteSequenceLength(rest[0]) catch 1;
            const len = @min(n, rest.len);
            try out.appendSlice(a, rest[0..len]);
            rest = rest[len..];
        }
    }
    return out.toOwnedSlice(a);
}

/// Where the URL at the start of `s` ends: at whitespace, a control character or one of `"'<>()[]{}` and a backquote.
fn urlEnd(s: []const u8) usize {
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const len = @min(n, s.len - i);
        const c = std.unicode.utf8Decode(s[i..][0..len]) catch s[i];
        const api = @import("api.zig");
        if (api.isSpace(c) or api.isControl(c) or (c < 128 and std.mem.findScalar(u8, "\"'<>()[]{}`", @intCast(c)) != null)) return i;
        i += len;
    }
    return s.len;
}

fn isWord(c: u8) bool {
    return std.ascii.isAlphanumeric(c) or std.mem.findScalar(u8, "_-+/=.~%", c) != null;
}

/// A word that may be a code or a token.
fn codeLike(w: []const u8) bool {
    var digits = false;
    var letters = false;
    var all_digits = true;
    for (w) |b| {
        if (std.ascii.isDigit(b)) digits = true else all_digits = false;
        if (std.ascii.isAlphabetic(b)) letters = true;
    }
    var groups: usize = 0;
    var grouped = true;
    var it = std.mem.splitScalar(u8, w, '-');
    while (it.next()) |g| : (groups += 1) {
        if (g.len < 4) grouped = false;
        for (g) |b| if (!std.ascii.isUpper(b) and !std.ascii.isDigit(b)) {
            grouped = false;
        };
    }
    return w.len >= 20 or (w.len >= 8 and digits and letters) or (w.len >= 6 and all_digits) or (groups >= 2 and grouped);
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "a logged line keeps a urls host and path and hides its query and codes" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_][2][]const u8{
        .{ "visit https://claude.ai/oauth/authorize?code=true&state=abc&code_challenge=xyz then", "visit https://claude.ai/oauth/authorize?… then" },
        .{ "url=https://auth.openai.com/codex/device#frag", "url=https://auth.openai.com/codex/device?…" },
        .{ "see https://example.com/a/b.", "see https://example.com/a/b." },
        .{ "Paste code here if prompted > Xq3vT9kLm2Pn8RsW4yZa#Bc7dE1fG2hJ3kL4mN5p", "Paste code here if prompted > …#…" },
        .{ "enter ABCD-1234 or ABCD-EFGHI", "enter … or …" },
        .{ "code 493817.", "code …." },
        .{ "Waiting... .", "Waiting... ." },
        .{ "{\"loginId\":\"0f8fad5b-d9cb-469f-a165-70867728950e\",\"userCode\":\"WXYZ-9876\"}", "{\"loginId\":\"…\",\"userCode\":\"…\"}" },
        .{ "token sk-ant-oat01-abcdefghijklmnop", "token …" },
        .{ "OAuth error: invalid_grant (400) in 2.1.339", "OAuth error: invalid_grant (400) in 2.1.339" },
        .{ "ログインできませんでした: Invalid code", "ログインできませんでした: Invalid code" },
    };
    for (cases) |c| try testing.expectEqualStrings(c[1], try redacted(a, c[0]));
}

test "the state folder and the accounts folders are kept to their owner and accounts json to reading and writing" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gasho-guard-");
    defer dir.deinit();
    const state = try dir.join(a, "state");
    const account = try std.fs.path.join(a, &.{ state, "accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e" });
    const home = try dir.join(a, "home");
    try fs.makeDirs(io, account, 0o700);
    try fs.makeDirs(io, home, 0o700);
    try Io.Dir.cwd().symLink(io, home, try std.fs.path.join(a, &.{ account, "projects" }), .{});
    const json_file = try std.fs.path.join(a, &.{ state, "accounts.json" });
    try fs.write(io, json_file, "{}", .{});
    const dirs = [_][]const u8{ state, try std.fs.path.join(a, &.{ state, "accounts" }), try std.fs.path.join(a, &.{ state, "accounts/claude" }), account };
    for (dirs) |p| try fs.setMode(io, p, 0o755);
    try fs.setMode(io, json_file, 0o644);
    try fs.setMode(io, home, 0o755);

    try testing.expectEqual(5, (try tooWide(a, io, state)).len);
    try narrow(a, io, state);
    try testing.expectEqual(0, (try tooWide(a, io, state)).len);
    for (dirs) |p| try testing.expectEqual(0o700, modeOf(lstat(io, p).?));
    try testing.expectEqual(0o600, modeOf(lstat(io, json_file).?));
    // What a link points to is the person's: left as it is.
    try testing.expectEqual(0o755, modeOf(lstat(io, home).?));
    // Narrower than asked is narrow enough.
    try fs.setMode(io, json_file, 0o400);
    try testing.expectEqual(0, (try tooWide(a, io, state)).len);
}
