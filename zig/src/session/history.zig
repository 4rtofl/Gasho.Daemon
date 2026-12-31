// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The conversations Claude Code keeps for a folder, which Gasho can open again (session.history and session.resume):
//! conversationFacts and pastConversations of transcript.ts. Codex's are its threads (codex_sessions.rs), listed with
//! them here.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const isWhite = @import("model_catalog.zig").isWhite;

/// How much of a transcript is read for its folder and first message, and for its latest name and title.
const HEAD_BYTES: u64 = 64 * 1024;
const TAIL_BYTES: u64 = 256 * 1024;
/// How many transcripts one listing reads at most: those of other folders under the same directory name count too.
const MAX_READ: usize = 200;
/// How many conversations one listing gives at most.
pub const HISTORY_LIMIT: usize = 30;
/// Why a conversation of session.history cannot be opened again: neither Claude Code nor Codex has it.
pub const NO_RECORD = "この会話の記録が見つかりません。";

/// Claude Code cuts a longer directory name to this many characters, and adds "-" and a hash.
const DIR_NAME_MAX: usize = 200;

/// Claude Code's directory for a folder's transcripts (~/.claude/projects/<this>), before it is cut (DIR_NAME_MAX): what
/// is not a letter or a digit becomes "-" (one per UTF-16 unit, as JavaScript's replace counts them).
pub fn projectDirName(arena: Allocator, folder: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < folder.len) {
        const c = folder[i];
        if (c < 0x80) {
            try out.append(arena, if (std.ascii.isAlphanumeric(c)) c else '-');
            i += 1;
            continue;
        }
        const n = std.unicode.utf8ByteSequenceLength(c) catch 1;
        try out.appendSlice(arena, if (n == 4) "--" else "-");
        i += n;
    }
    return out.items;
}

/// Whether the directory `name` may hold transcripts of the folder whose directory name is `dir_name` (with
/// `subfolders`, also of the folders inside it). The hash of a name that was cut is not looked at: how it is made
/// differs between versions of Claude Code.
fn mayHold(name: []const u8, dir_name: []const u8, subfolders: bool) bool {
    const F = struct {
        fn follows(n: []const u8, start: []const u8) bool {
            return std.mem.startsWith(u8, n, start) and std.mem.startsWith(u8, n[start.len..], "-");
        }
    };
    return std.mem.eql(u8, name, dir_name) or
        (subfolders and F.follows(name, dir_name)) or
        (dir_name.len > DIR_NAME_MAX and F.follows(name, dir_name[0..DIR_NAME_MAX]));
}

/// At most `length` bytes of a file from `start`. In `arena`.
pub fn readRange(arena: Allocator, io: Io, file: []const u8, start: u64, length: u64) ![]u8 {
    const f = try Io.Dir.cwd().openFile(io, file, .{});
    defer f.close(io);
    const buf = try arena.alloc(u8, @intCast(length));
    const n = try f.readPositionalAll(io, buf, start);
    return buf[0..n];
}

/// The records in what was read: a line cut at the edge of what was read, or not JSON, is passed over.
fn records(arena: Allocator, bytes: []const u8, out: *std.ArrayList(json.Value)) Allocator.Error!void {
    var lines = std.mem.splitScalar(u8, bytes, '\n');
    while (lines.next()) |raw| {
        const line = try util.utf8Lossy(arena, raw);
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        if (v == .object) try out.append(arena, v);
    }
}

fn str(v: json.Value, key: []const u8) ?[]const u8 {
    return json.Value.asString(v.get(key));
}

/// The text of a message the person typed: not a tool's result, nor what Claude Code adds on its own.
fn typedText(arena: Allocator, rec: json.Value) Allocator.Error!?[]const u8 {
    if (!std.mem.eql(u8, str(rec, "type") orelse "", "user")) return null;
    if (json.Value.asBool(rec.get("isMeta")) == true or json.Value.asBool(rec.get("isSidechain")) == true) return null;
    const content = if (rec.get("message")) |m| m.get("content") else null;
    const text: []const u8 = switch (content orelse json.Value.null) {
        .string => |s| s,
        .array => |blocks| text: {
            var parts: std.ArrayList([]const u8) = .empty;
            for (blocks.items) |b| {
                var part: []const u8 = "";
                if (std.mem.eql(u8, str(b, "type") orelse "", "text")) {
                    if (b.get("text")) |t| if (t != .null) {
                        part = try js.stringOf(arena, t);
                    };
                }
                try parts.append(arena, part);
            }
            break :text try std.mem.join(arena, "\n", parts.items);
        },
        else => "",
    };
    return plain(arena, text);
}

/// A message as one line, without tags; null if nothing is left. (The regexes `<[^>]+>` and `\s+`, each replaced by a
/// blank.)
fn plain(arena: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    var no_tags: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < text.len) {
        if (text[i] == '<') {
            if (std.mem.findScalarPos(u8, text, i + 1, '>')) |end| {
                if (end > i + 1) {
                    try no_tags.append(arena, ' ');
                    i = end + 1;
                    continue;
                }
            }
        }
        try no_tags.append(arena, text[i]);
        i += 1;
    }
    var out: std.ArrayList(u8) = .empty;
    var in_space = false;
    i = 0;
    const s = no_tags.items;
    while (i < s.len) {
        var n: usize = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        if (i + n > s.len) n = 1;
        const c: u21 = std.unicode.utf8Decode(s[i..][0..n]) catch 0xFFFD;
        if (isWhite(c)) {
            if (!in_space) try out.append(arena, ' ');
            in_space = true;
        } else {
            try out.appendSlice(arena, s[i..][0..n]);
            in_space = false;
        }
        i += n;
    }
    const trimmed = js.trim(out.items);
    return if (trimmed.len == 0) null else trimmed;
}

/// A title as a past conversation of Codex has it: as one line, without tags, its first 80 characters; null if nothing
/// is left.
pub fn oneLine(arena: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    const p = try plain(arena, text) orelse return null;
    return try clipChars(arena, p, 80);
}

/// The first `max` characters (code points) of a text, with "…" when it was longer.
fn clipChars(arena: Allocator, text: []const u8, max: usize) Allocator.Error![]const u8 {
    var i: usize = 0;
    var chars: usize = 0;
    while (i < text.len and chars < max) : (chars += 1) {
        i += std.unicode.utf8ByteSequenceLength(text[i]) catch 1;
    }
    if (i >= text.len) return text;
    return std.fmt.allocPrint(arena, "{s}…", .{text[0..i]});
}

/// What a conversation is: its folder and its title.
pub const ConversationFacts = struct {
    cwd: []const u8,
    title: ?[]const u8,
};

/// A transcript's folder (the `cwd` its records give) and its title: the name given with /rename, else the title
/// Claude Code gave it, else the start of its first message. Null for a transcript with no message in what is read.
/// Only the head and the tail of the file are read. In `arena`.
pub fn conversationFacts(arena: Allocator, io: Io, file: []const u8) !?ConversationFacts {
    const size = (try Io.Dir.cwd().statFile(io, file, .{})).size;
    var all: std.ArrayList(json.Value) = .empty;
    try records(arena, try readRange(arena, io, file, 0, @min(size, HEAD_BYTES)), &all);
    const tail_start = @max(HEAD_BYTES, size -| TAIL_BYTES);
    if (size > tail_start) {
        try records(arena, try readRange(arena, io, file, tail_start, size - tail_start), &all);
    }
    const cwd = for (all.items) |r| {
        const c = str(r, "cwd") orelse continue;
        if (std.mem.startsWith(u8, c, "/")) break c;
    } else return null;
    for (all.items) |r| {
        const kind = str(r, "type") orelse continue;
        if (std.mem.eql(u8, kind, "user") or std.mem.eql(u8, kind, "assistant")) break;
    } else return null;
    var custom: ?[]const u8 = null;
    var ai: ?[]const u8 = null;
    const Field = struct {
        fn of(r: json.Value, k: []const u8) ?[]const u8 {
            const t = js.trim(str(r, k) orelse return null);
            return if (t.len == 0) null else t;
        }
    };
    for (all.items) |r| {
        const kind = str(r, "type") orelse continue;
        if (std.mem.eql(u8, kind, "custom-title")) {
            custom = Field.of(r, "customTitle") orelse custom;
        } else if (std.mem.eql(u8, kind, "ai-title")) {
            ai = Field.of(r, "aiTitle") orelse ai;
        }
    }
    var title = custom orelse ai;
    if (title == null) {
        for (all.items) |r| {
            if (try typedText(arena, r)) |first| {
                title = try clipChars(arena, first, 80);
                break;
            }
        }
    }
    return .{ .cwd = cwd, .title = title };
}

const Found = struct { session_id: []const u8, file: []const u8, mtime: f64 };

fn laterFirst(_: void, a: Found, b: Found) bool {
    return a.mtime > b.mtime;
}

/// The conversations Claude Code keeps for `folder` (with `subfolders`, also for the folders inside it), except the
/// `open` ones (their ids), the latest first, at most `limit`. A transcript's folder is the one its records give: the
/// directory's name only narrows the search, as "/a/b-c" and "/a/b/c" have the same one. In `arena`.
pub fn pastConversations(
    arena: Allocator,
    io: Io,
    claude_dir: []const u8,
    folder: []const u8,
    subfolders: bool,
    open: *const std.array_hash_map.String(void),
    limit: usize,
) (Allocator.Error || Io.Cancelable)![]const protocol.PastConversation {
    const projects = try std.fmt.allocPrint(arena, "{s}/projects", .{claude_dir});
    const dir_name = try projectDirName(arena, folder);
    var dirs = Io.Dir.cwd().openDir(io, projects, .{ .iterate = true }) catch |e| {
        if (e == error.Canceled) return error.Canceled;
        return &.{};
    };
    defer dirs.close(io);
    var files: std.ArrayList(Found) = .empty;
    var it = dirs.iterate();
    while (true) {
        const d = it.next(io) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            break;
        } orelse break;
        const name = try util.utf8Lossy(arena, d.name);
        var kind = d.kind;
        if (kind == .unknown) {
            if (dirs.statFile(io, d.name, .{ .follow_symlinks = false })) |st| kind = st.kind else |_| {}
        }
        if (kind != .directory or !mayHold(name, dir_name, subfolders)) continue;
        const inner_path = try std.fmt.allocPrint(arena, "{s}/{s}", .{ projects, d.name });
        var inside = Io.Dir.cwd().openDir(io, inner_path, .{ .iterate = true }) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            continue;
        };
        defer inside.close(io);
        var inner = inside.iterate();
        while (true) {
            const f = inner.next(io) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                break;
            } orelse break;
            if (!std.mem.endsWith(u8, f.name, ".jsonl")) continue;
            const session_id = try util.utf8Lossy(arena, try arena.dupe(u8, f.name[0 .. f.name.len - ".jsonl".len]));
            if (open.contains(session_id)) continue;
            const file = try std.fmt.allocPrint(arena, "{s}/{s}", .{ inner_path, f.name });
            const stat = Io.Dir.cwd().statFile(io, file, .{}) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                continue;
            };
            if (stat.kind != .file) continue;
            const ns = stat.mtime.nanoseconds;
            const mtime: f64 = if (ns < 0) 0 else (@as(f64, @floatFromInt(@divFloor(ns, std.time.ns_per_s))) +
                @as(f64, @floatFromInt(@mod(ns, std.time.ns_per_s))) / 1e9) * 1000.0;
            try files.append(arena, .{ .session_id = session_id, .file = file, .mtime = mtime });
        }
    }
    std.mem.sort(Found, files.items, {}, laterFirst);
    var out: std.ArrayList(protocol.PastConversation) = .empty;
    for (files.items[0..@min(files.items.len, MAX_READ)]) |found| {
        if (out.items.len >= limit) break;
        const facts = conversationFacts(arena, io, found.file) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => continue,
        } orelse continue;
        if (!inFolder(facts.cwd, folder, subfolders)) continue;
        try out.append(arena, .{
            .cwd = facts.cwd,
            .last_activity_at = @intFromFloat(@round(found.mtime)),
            .session_id = found.session_id,
            .title = facts.title,
        });
    }
    return out.items;
}

/// Whether a conversation that ran in `cwd` is one of `folder`'s (with `subfolders`, also of the folders inside it).
pub fn inFolder(cwd: []const u8, folder: []const u8, subfolders: bool) bool {
    if (std.mem.eql(u8, cwd, folder)) return true;
    if (!subfolders or !std.mem.startsWith(u8, cwd, folder)) return false;
    return std.mem.endsWith(u8, folder, "/") or std.mem.startsWith(u8, cwd[folder.len..], "/");
}

/// A thread of Codex (one of thread/list's) as a past conversation: its name, else its first message. In `arena`.
pub fn codexConversation(arena: Allocator, thread: json.Value) Allocator.Error!?protocol.PastConversation {
    var title: ?[]const u8 = null;
    if (str(thread, "name")) |n| {
        const t = js.trim(n);
        if (t.len > 0) title = t;
    }
    if (title == null) {
        if (str(thread, "preview")) |p| title = try oneLine(arena, p);
    }
    const cwd = str(thread, "cwd") orelse return null;
    const id = str(thread, "id") orelse return null;
    return .{
        .agent = .codex,
        .cwd = cwd,
        .last_activity_at = (json.Value.asInt(thread.get("updatedAt")) orelse 0) *% 1000,
        .session_id = id,
        .title = title,
    };
}

fn latestFirst(_: void, a: protocol.PastConversation, b: protocol.PastConversation) bool {
    return a.last_activity_at > b.last_activity_at;
}

/// Claude Code's and Codex's conversations together, the latest first, at most `limit`. In `arena`.
pub fn merged(
    arena: Allocator,
    claude: []const protocol.PastConversation,
    codex: []const protocol.PastConversation,
    limit: usize,
) Allocator.Error![]const protocol.PastConversation {
    const all = try std.mem.concat(arena, protocol.PastConversation, &.{ claude, codex });
    std.mem.sort(protocol.PastConversation, all, {}, latestFirst);
    return all[0..@min(all.len, limit)];
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;
const fs = @import("../base/fs.zig");

fn writeTranscript(a: Allocator, claude: []const u8, folder: []const u8, id: []const u8, lines: []const []const u8, mtime: i64) !void {
    const dir = try std.fmt.allocPrint(a, "{s}/projects/{s}", .{ claude, try projectDirName(a, folder) });
    try fs.makeDirs(testing.io, dir, 0o755);
    const file = try std.fmt.allocPrint(a, "{s}/{s}.jsonl", .{ dir, id });
    try fs.write(testing.io, file, try std.fmt.allocPrint(a, "{s}\n", .{try std.mem.join(a, "\n", lines)}), .{});
    const fh = try Io.Dir.cwd().openFile(testing.io, file, .{ .mode = .read_write });
    defer fh.close(testing.io);
    try fh.setTimestamps(testing.io, .{ .modify_timestamp = .{ .new = .{ .nanoseconds = @as(i96, mtime) * std.time.ns_per_s } } });
}

fn said(a: Allocator, cwd: []const u8, text: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "{{\"type\":\"user\",\"cwd\":\"{s}\",\"message\":{{\"role\":\"user\",\"content\":\"{s}\"}}}}", .{ cwd, text });
}

test "past conversations a folders by the folder their records give the latest first with their name or title" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(testing.io, testing.allocator, "history-");
    defer tmp.deinit();
    const claude = tmp.path;
    try writeTranscript(a, claude, "/w/app", "named", &.{
        try said(a, "/w/app", "最初の発言"),
        "{\"type\":\"ai-title\",\"aiTitle\":\"題\"}",
        "{\"type\":\"custom-title\",\"customTitle\":\"付けた名前\"}",
    }, 100);
    try writeTranscript(a, claude, "/w/app", "titled", &.{
        try said(a, "/w/app", "最初の発言"),
        "{\"type\":\"ai-title\",\"aiTitle\":\"Claude Code の題\"}",
    }, 300);
    try writeTranscript(a, claude, "/w/app", "untitled", &.{
        "{\"type\":\"user\",\"cwd\":\"/w/app\",\"isMeta\":true,\"message\":{\"content\":\"<command-name>/x</command-name>\"}}",
        try said(a, "/w/app", "<b>直して</b> ください"),
    }, 200);
    try writeTranscript(a, claude, "/w/app/web", "inside", &.{try said(a, "/w/app/web", "画面")}, 400);
    // "/w/app-x" has the same directory name as "/w/app/x": its records tell them apart.
    try writeTranscript(a, claude, "/w/app-x", "other", &.{try said(a, "/w/app-x", "別の worktree")}, 500);
    try writeTranscript(a, claude, "/w/app", "empty", &.{"{\"type\":\"file-history-snapshot\",\"cwd\":\"/w/app\"}"}, 600);
    try writeTranscript(a, claude, "/w/app", "running", &.{try said(a, "/w/app", "動いている")}, 700);

    var open: std.array_hash_map.String(void) = .empty;
    try open.put(a, "running", {});
    const top = try pastConversations(a, testing.io, claude, "/w/app", false, &open, HISTORY_LIMIT);
    try testing.expectEqual(@as(usize, 3), top.len);
    for (top, [_][2][]const u8{
        .{ "titled", "Claude Code の題" },
        .{ "untitled", "直して ください" },
        .{ "named", "付けた名前" },
    }) |c, e| {
        try testing.expectEqualStrings(e[0], c.session_id);
        try testing.expectEqualStrings(e[1], c.title.?);
    }
    const all = try pastConversations(a, testing.io, claude, "/w/app", true, &open, HISTORY_LIMIT);
    try testing.expectEqual(@as(usize, 4), all.len);
    for (all, [_][]const u8{ "inside /w/app/web", "titled /w/app", "untitled /w/app", "named /w/app" }) |c, e| {
        try testing.expectEqualStrings(e, try std.fmt.allocPrint(a, "{s} {s}", .{ c.session_id, c.cwd }));
    }
    try testing.expectEqual(@as(i64, 400_000), all[0].last_activity_at);
}

test "a folder with a long path has its conversations and not those of folders cut to the same name" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(testing.io, testing.allocator, "history-");
    defer tmp.deinit();
    var long: std.ArrayList(u8) = .empty;
    try long.appendSlice(a, "/w/");
    for (0..50) |_| try long.appendSlice(a, "long/");
    const folder = std.mem.trimEnd(u8, long.items, "/");
    // As Claude Code 2.1.357 names it: the first 200 characters, "-", and a hash of the whole path.
    const cut = (try projectDirName(a, folder))[0..200];
    for ([_][3][]const u8{
        .{ "i537gd", "own", folder },
        .{ "k2m9xa", "inside", try std.fmt.allocPrint(a, "{s}/web", .{folder}) },
        .{ "p04zrt", "other", try std.fmt.allocPrint(a, "{s}-2", .{folder}) },
    }) |w| {
        const dir = try std.fmt.allocPrint(a, "{s}/projects/{s}-{s}", .{ tmp.path, cut, w[0] });
        try fs.makeDirs(testing.io, dir, 0o755);
        try fs.write(testing.io, try std.fmt.allocPrint(a, "{s}/{s}.jsonl", .{ dir, w[1] }), try std.fmt.allocPrint(a, "{s}\n", .{try said(a, w[2], "やあ")}), .{});
    }
    const none: std.array_hash_map.String(void) = .empty;
    const cases = [_]struct { bool, []const []const u8 }{
        .{ false, &.{"own"} },
        .{ true, &.{ "inside", "own" } },
    };
    for (cases) |c| {
        const got = try pastConversations(a, testing.io, tmp.path, folder, c[0], &none, HISTORY_LIMIT);
        const ids = try a.alloc([]const u8, got.len);
        for (got, ids) |g, *id| id.* = g.session_id;
        const less = struct {
            fn f(_: void, x: []const u8, y: []const u8) bool {
                return std.mem.order(u8, x, y) == .lt;
            }
        }.f;
        std.mem.sort([]const u8, ids, {}, less);
        try testing.expectEqual(c[1].len, ids.len);
        for (c[1], ids) |e, g| try testing.expectEqualStrings(e, g);
    }
}

test "a folders directory name has a dash for each utf16 unit that is not a letter or a digit" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("-home-rg-a-b-c", try projectDirName(a, "/home/rg/a.b_c"));
    try testing.expectEqualStrings("-x---", try projectDirName(a, "/x/日本"));
    try testing.expectEqualStrings("-x---", try projectDirName(a, "/x/😀"));
}
