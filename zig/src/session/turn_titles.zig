// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The titles of the turns of conversations (turn_titles.rs), for the session screen that shows a turn at a time
//! (Gasho.Hub's docs/session-paging.md): made once a turn ends (the Stop hook of Claude Code's sessions, the end of the
//! turn of Codex's and Antigravity's), from the mark that begins the reply when it has one, else by Claude Code's Haiku,
//! and kept by the uuid of the turn's instruction. Codex's and Antigravity's turns are titled by Haiku too, with the
//! default account of Claude Code: their titles are those of Claude Code's sessions, and the protocol has no other
//! maker of them.
//!
//! Haiku runs as the plan's usage is read (plan_usage.zig): in a folder of its own inside the plugins' data folder,
//! where gasho-daemon takes no Claude Code for a session and passes on no hook, its hooks off and its conversation not
//! saved.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const why_mod = @import("../base/why.zig");
const p = @import("../proto/protocol.zig");
const claude_tmp = @import("claude_tmp.zig");
const plan_usage = @import("plan_usage.zig");
const turns = @import("turns.zig");

const Value = json.Value;
const Title = p.TurnTitle;

/// How long a title is: about 20 characters, which a line of the list shows whole; more is cut.
const TITLE_CHARS = 40;
/// How much of the reply Haiku reads: its end is what it came to, and its start says what it is about.
const REPLY_CHARS = 6000;
/// How long Haiku may take: a few seconds, more on a Mac under load.
const RUN: Io.Duration = .fromSeconds(90);

const SYSTEM = "You title a turn of a conversation between a person and Claude Code, for a list of the turns. " ++
    "Read the person's instruction and Claude's reply that ended the turn. Answer with JSON only, nothing else: " ++
    "{\"title\": \"...\", \"state\": \"done\"} or {\"title\": \"...\", \"state\": \"ask\"}. " ++
    "title: what came of the instruction, in the language of the instruction, about 20 characters (in Japanese, a phrase " ++
    "of about 20 characters without a final period). " ++
    "state: ask when the reply asks the person to answer, choose or check something before Claude can go on; done " ++
    "otherwise.";

/// Claude Code's arguments: Haiku, no tool, no MCP server, its hooks off, the conversation not saved.
const ARGS = [_][]const u8{
    "-p",
    "--model",
    "haiku",
    "--output-format",
    "json",
    "--no-session-persistence",
    "--settings",
    "{\"disableAllHooks\":true}",
    "--strict-mcp-config",
    "--tools",
    "",
    "--disable-slash-commands",
    "--system-prompt",
    SYSTEM,
};

/// Titles by the uuid of each turn's instruction.
pub const Titles = std.array_hash_map.String(Title);

/// The titles made, by session, each by the uuid of its turn's instruction; a file a session in `dir`.
pub const TurnTitles = struct {
    gpa: Allocator,
    dir: []const u8,
    claude: []const u8,
    /// Where Claude Code runs: a folder gasho-daemon does not list sessions of.
    cwd: []const u8,
    /// The sessions read, each with its arena of the texts. Owned.
    read: std.array_hash_map.String(*Session) = .empty,
    read_mutex: Io.Mutex = .init,
    /// The run of Haiku under way for each turn (by the uuid of its instruction): when the turn's Stop comes again (a
    /// Stop hook made Claude go on), the title of the later reply is the one kept. Taken before `read_mutex`.
    making: std.array_hash_map.String(u64) = .empty,
    making_mutex: Io.Mutex = .init,
    runs: std.atomic.Value(u64) = .init(0),
    /// Set when gasho-daemon stops: a run under way ends at once and Claude Code is stopped.
    stopped: Io.Event = .unset,
    reapers: Io.Group = .init,
    run: Io.Duration = RUN,

    const Session = struct {
        arena: std.heap.ArenaAllocator,
        titles: Titles = .empty,
    };

    /// Its texts are copied.
    pub fn init(gpa: Allocator, claude: []const u8, dir: []const u8, cwd: []const u8) Allocator.Error!TurnTitles {
        const d = try gpa.dupe(u8, dir);
        errdefer gpa.free(d);
        const c = try gpa.dupe(u8, claude);
        errdefer gpa.free(c);
        return .{ .gpa = gpa, .dir = d, .claude = c, .cwd = try gpa.dupe(u8, cwd) };
    }

    /// Stops what runs, waits for it, and frees. No call of `make` may be under way.
    pub fn deinit(t: *TurnTitles, io: Io) void {
        t.stop(io);
        {
            const old = io.swapCancelProtection(.blocked);
            defer _ = io.swapCancelProtection(old);
            t.reapers.await(io) catch {};
        }
        for (t.read.keys(), t.read.values()) |k, s| {
            t.gpa.free(k);
            s.arena.deinit();
            t.gpa.destroy(s);
        }
        t.read.deinit(t.gpa);
        for (t.making.keys()) |k| t.gpa.free(k);
        t.making.deinit(t.gpa);
        t.gpa.free(t.dir);
        t.gpa.free(t.claude);
        t.gpa.free(t.cwd);
        t.* = undefined;
    }

    /// The file of a session's titles: by its id, which is a UUID for Claude Code's and Codex's sessions; an id of
    /// another agent's is taken when it is a plain name (letters, digits, "-" and "_"), and no file is kept otherwise.
    fn file(t: *const TurnTitles, arena: Allocator, session_id: []const u8) Allocator.Error!?[]const u8 {
        const plain = session_id.len >= 1 and session_id.len <= 128 and for (session_id) |c| {
            if (!(std.ascii.isAlphanumeric(c) or c == '-' or c == '_')) break false;
        } else true;
        if (!claude_tmp.isSessionId(session_id) and !plain) return null;
        return try std.fs.path.join(arena, &.{ t.dir, try std.fmt.allocPrint(arena, "{s}.json", .{session_id}) });
    }

    /// The titles of a session's turns, by the uuid of each instruction. The result is in `arena`.
    pub fn of(t: *TurnTitles, arena: Allocator, io: Io, session_id: []const u8) Allocator.Error!Titles {
        t.read_mutex.lockUncancelable(io);
        defer t.read_mutex.unlock(io);
        const s = try t.entry(io, session_id);
        var out: Titles = .empty;
        for (s.titles.keys(), s.titles.values()) |k, v|
            try out.put(arena, try arena.dupe(u8, k), .{ .by = v.by, .state = v.state, .text = try arena.dupe(u8, v.text) });
        return out;
    }

    /// The session's titles, read from its file the first time. Under `read_mutex`.
    fn entry(t: *TurnTitles, io: Io, session_id: []const u8) Allocator.Error!*Session {
        if (t.read.get(session_id)) |s| return s;
        const s = try t.gpa.create(Session);
        errdefer t.gpa.destroy(s);
        s.* = .{ .arena = .init(t.gpa) };
        errdefer s.arena.deinit();
        try t.saved(s, io, session_id);
        const key = try t.gpa.dupe(u8, session_id);
        errdefer t.gpa.free(key);
        try t.read.put(t.gpa, key, s);
        return s;
    }

    /// The titles in a session's file, into `s`; none when the file is not one of titles.
    fn saved(t: *TurnTitles, s: *Session, io: Io, session_id: []const u8) Allocator.Error!void {
        const a = s.arena.allocator();
        const path = try t.file(a, session_id) orelse return;
        const text = fs.readText(a, io, path) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => {
                if (e == error.Canceled) io.recancel();
                return;
            },
        };
        const v = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return,
        };
        if (v != .object) return;
        var out: Titles = .empty;
        for (v.object.keys(), v.object.values()) |uuid, item| {
            const title = p.fromJson(Title, a, item) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                else => return,
            };
            try out.put(a, uuid, title);
        }
        s.titles = out;
    }

    /// Keeps the title of a turn, and saves the session's titles: one title at a time, until it is saved.
    fn keep(t: *TurnTitles, io: Io, session_id: []const u8, uuid: []const u8, title: Title) Allocator.Error!void {
        t.read_mutex.lockUncancelable(io);
        defer t.read_mutex.unlock(io);
        const s = try t.entry(io, session_id);
        const a = s.arena.allocator();
        const got = try s.titles.getOrPut(a, uuid);
        if (!got.found_existing) got.key_ptr.* = a.dupe(u8, uuid) catch |e| {
            _ = s.titles.pop();
            return e;
        };
        got.value_ptr.* = .{ .by = title.by, .state = title.state, .text = try a.dupe(u8, title.text) };
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const path = try t.file(arena.allocator(), session_id) orelse return;
        save(arena.allocator(), io, t.dir, path, s.titles) catch |e| {
            if (e == error.Canceled) io.recancel();
            log("could not save the titles of the turns of {s} {s}", .{ session_id, try why_mod.osError(arena.allocator(), e) });
        };
    }

    /// Makes the title of a turn (`uuid`) of a session that ended with this reply, from its mark, else by Haiku (with
    /// the default account's environment, `env`), and keeps it. Null, and nothing kept, when Haiku gave none, or when
    /// the turn ended again meanwhile. The title's text is in `arena`.
    pub fn make(
        t: *TurnTitles,
        arena: Allocator,
        io: Io,
        session_id: []const u8,
        uuid: []const u8,
        prompt: []const u8,
        reply: []const u8,
        env: []const util.EnvVar,
    ) error{ OutOfMemory, Canceled }!?Title {
        if (try byMark(arena, reply)) |title| {
            // A run of Haiku under way titles an earlier reply of the turn.
            t.making_mutex.lockUncancelable(io);
            defer t.making_mutex.unlock(io);
            t.forget(uuid);
            try t.keep(io, session_id, uuid, title);
            return title;
        }
        const run = run: {
            t.making_mutex.lockUncancelable(io);
            defer t.making_mutex.unlock(io);
            const n = t.runs.fetchAdd(1, .monotonic) + 1;
            const got = try t.making.getOrPut(t.gpa, uuid);
            if (!got.found_existing) got.key_ptr.* = t.gpa.dupe(u8, uuid) catch |e| {
                _ = t.making.pop();
                return e;
            };
            got.value_ptr.* = n;
            break :run n;
        };
        const title = try t.askHaiku(arena, io, prompt, reply, env);
        // Held until the title is kept: a later reply's is kept after it.
        t.making_mutex.lockUncancelable(io);
        defer t.making_mutex.unlock(io);
        if ((t.making.get(uuid) orelse return null) != run) return null;
        t.forget(uuid);
        const kept = title orelse return null;
        try t.keep(io, session_id, uuid, kept);
        return kept;
    }

    /// Under `making_mutex`.
    fn forget(t: *TurnTitles, uuid: []const u8) void {
        if (t.making.fetchSwapRemove(uuid)) |kv| t.gpa.free(kv.key);
    }

    fn askHaiku(
        t: *TurnTitles,
        arena: Allocator,
        io: Io,
        prompt: []const u8,
        reply: []const u8,
        env: []const util.EnvVar,
    ) error{ OutOfMemory, Canceled }!?Title {
        fs.makeDirs(io, t.cwd, 0o777) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            log("could not title a turn {s}", .{try why_mod.osError(arena, e)});
            return null;
        };
        const input = try std.fmt.allocPrint(arena, "<instruction>\n{s}\n</instruction>\n<reply>\n{s}\n</reply>\n", .{
            prompt,
            try replyForHaiku(arena, reply),
        });
        const asked = try plan_usage.runClaude(t.gpa, arena, io, &t.reapers, t.claude, t.cwd, env, .{
            .args = &ARGS,
            .input = input,
            .is_answer = isResult,
        }, t.run, &t.stopped);
        const title = if (asked.answer) |line| try titleOf(arena, line) else null;
        if (title == null) {
            var lines = std.mem.splitScalar(u8, js.trim(asked.stderr), '\n');
            const why = std.mem.trimEnd(u8, lines.first(), "\r");
            const code = if (asked.code) |c| try std.fmt.allocPrint(arena, "Some({d})", .{c}) else "None";
            log("Haiku gave no title for a turn (killed {}, code {s}, {s}) {s}", .{ asked.killed, code, asked.spawn_error orelse "started", why });
        }
        return title;
    }

    /// Stops a run under way (gasho-daemon is stopping).
    pub fn stop(t: *TurnTitles, io: Io) void {
        t.stopped.set(io);
    }
};

/// Writes a session's titles to its file, through a file beside it renamed over it: a save that fails, or that
/// gasho-daemon ends in the middle of, leaves the titles saved before.
fn save(arena: Allocator, io: Io, dir: []const u8, path: []const u8, titles: Titles) !void {
    var object = json.empty_object;
    for (titles.keys(), titles.values()) |k, v| try json.put(arena, &object, k, try p.toJson(arena, v));
    const text = try json.stringifyAlloc(arena, object);
    try fs.makeDirs(io, dir, 0o777);
    try fs.replace(io, path, try fs.tmpWithExtension(arena, path, "json.tmp"), text, .{});
}

/// The bytes of `s` that are its first `units` UTF-16 code units, and whether a character was cut in half there.
fn byteAt(s: []const u8, units: usize) struct { usize, bool } {
    var i: usize = 0;
    var n: usize = 0;
    while (i < s.len and n < units) {
        const len = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const u: usize = if (len == 4) 2 else 1;
        if (n + u > units) return .{ i, true };
        n += u;
        i += len;
    }
    return .{ @min(i, s.len), false };
}

/// The reply as Haiku reads it: whole when short, else its start and its end.
fn replyForHaiku(arena: Allocator, reply: []const u8) Allocator.Error![]const u8 {
    const total = util.jsLen(reply);
    if (total <= REPLY_CHARS) return reply;
    const half = REPLY_CHARS / 2;
    const head_end, const head_half = byteAt(reply, half);
    // Where the last `half` code units begin: after the character that is cut in half there, if one is.
    var tail_start, const tail_half = byteAt(reply, total - half);
    if (tail_half) tail_start += 4;
    return std.mem.concat(arena, u8, &.{
        reply[0..head_end],
        if (head_half) "\u{fffd}" else "",
        "\n…\n",
        if (tail_half) "\u{fffd}" else "",
        reply[tail_start..],
    });
}

/// The result in what Claude Code printed with --output-format json (a line), if this line is it.
fn resultOf(arena: Allocator, line: []const u8) ?Value {
    const v = json.parse(arena, line) catch return null;
    const t = Value.asString(v.get("type")) orelse return null;
    return if (std.mem.eql(u8, t, "result")) v else null;
}

fn isResult(arena: Allocator, line: []const u8) bool {
    return resultOf(arena, line) != null;
}

/// The title in Haiku's answer: the JSON object in its result, which may come in a code block.
fn titleOf(arena: Allocator, line: []const u8) Allocator.Error!?Title {
    const v = resultOf(arena, line) orelse return null;
    if (Value.asBool(v.get("is_error")) == true) return null;
    const text = Value.asString(v.get("result")) orelse return null;
    const open = std.mem.findScalar(u8, text, '{') orelse return null;
    const close = std.mem.findScalarLast(u8, text, '}') orelse return null;
    if (close < open) return null;
    const answer = json.parse(arena, text[open .. close + 1]) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    var title = js.trim(Value.asString(answer.get("title")) orelse return null);
    if (title.len == 0) return null;
    const asks = if (Value.asString(answer.get("state"))) |s| std.mem.eql(u8, s, "ask") else false;
    while (true) {
        if (std.mem.endsWith(u8, title, "。")) {
            title = title[0 .. title.len - "。".len];
        } else if (std.mem.endsWith(u8, title, ".")) {
            title = title[0 .. title.len - 1];
        } else break;
    }
    return .{
        .text = try turns.head(arena, title, TITLE_CHARS),
        .state = if (asks) .ask else .done,
        .by = .haiku,
    };
}

/// The title that a reply gives itself: its first line begins with ✅ (done), ⏳ (in progress) or ❓ (asks), then maybe
/// a short label and a colon ("✅ 完了: PR を作った"), then the title. The `**` around the label or the whole title are
/// left out; those around a part of the title stay. The text is in `arena`.
pub fn byMark(arena: Allocator, reply: []const u8) Allocator.Error!?Title {
    var lines = std.mem.splitScalar(u8, reply, '\n');
    var line: []const u8 = while (lines.next()) |l| {
        const t = js.trim(l);
        if (t.len > 0) break t;
    } else return null;
    const bold = std.mem.startsWith(u8, line, "**");
    if (bold) line = line[2..];
    const marks = [_]struct { []const u8, p.TurnTitleState }{ .{ "✅", .done }, .{ "⏳", .progress }, .{ "❓", .ask } };
    const state, var tail = for (marks) |m| {
        if (std.mem.startsWith(u8, line, m[0])) break .{ m[1], line[m[0].len..] };
    } else return null;
    while (std.mem.startsWith(u8, tail, "\u{fe0f}")) tail = tail["\u{fe0f}".len..];
    var rest = try after(arena, bold, tail);
    if (splitColon(rest)) |parts| {
        if (labelBold(parts[0])) |open| rest = try after(arena, open, parts[1]);
    }
    const text = withoutBold(rest);
    if (text.len == 0) return null;
    return .{ .text = try turns.head(arena, text, TITLE_CHARS), .state = state, .by = .mark };
}

/// Split at the first ":" or "：".
fn splitColon(s: []const u8) ?struct { []const u8, []const u8 } {
    const ascii = std.mem.findScalar(u8, s, ':');
    const wide = std.mem.find(u8, s, "：");
    if (wide) |w| if (ascii == null or w < ascii.?) return .{ s[0..w], s[w + "：".len ..] };
    const a = ascii orelse return null;
    return .{ s[0..a], s[a + 1 ..] };
}

/// Whether the `**` that begins a label is still open at its end; null for what is no label. A label is a short word
/// before the colon (完了, Done); a colon further on is part of the title.
fn labelBold(label_in: []const u8) ?bool {
    const label = js.trimEnd(label_in);
    var bold = false;
    var word = label;
    if (std.mem.startsWith(u8, label, "**")) {
        word = label[2..];
        if (std.mem.endsWith(u8, word, "**")) word = word[0 .. word.len - 2] else bold = true;
    }
    const count = std.unicode.utf8CountCodepoints(word) catch return null;
    return if (count <= 4 and std.mem.find(u8, word, "**") == null) bold else null;
}

/// What is left of a line once its start (the mark, the label) is taken off. When a `**` was open there (`bold`), the
/// one that closes it goes too if it comes first; else the rest begins with one, as bold as it was.
fn after(arena: Allocator, bold: bool, rest_in: []const u8) Allocator.Error![]const u8 {
    const rest = js.trim(rest_in);
    if (!bold) return rest;
    if (std.mem.startsWith(u8, rest, "**")) return js.trim(rest[2..]);
    return std.mem.concat(arena, u8, &.{ "**", rest });
}

/// A title without the `**` around the whole of it (or the only one, at an end of it).
fn withoutBold(title: []const u8) []const u8 {
    var inner = title;
    if (std.mem.startsWith(u8, inner, "**")) inner = inner[2..];
    if (std.mem.endsWith(u8, inner, "**")) inner = inner[0 .. inner.len - 2];
    return if (std.mem.find(u8, inner, "**") != null) title else js.trim(inner);
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn expectMark(reply: []const u8, text: ?[]const u8, state: p.TurnTitleState) !void {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const got = try byMark(arena.allocator(), reply);
    if (text) |want| {
        const g = got orelse return error.TestExpectedEqual;
        try testing.expectEqualStrings(want, g.text);
        try testing.expectEqual(state, g.state);
        try testing.expectEqual(p.TurnTitleBy.mark, g.by);
    } else try testing.expect(got == null);
}

test "a reply that begins with a mark titles itself" {
    try expectMark("✅ 完了: PR を作った\n\n本文", "PR を作った", .done);
    try expectMark("\n⏳ 途中：テストを流している", "テストを流している", .progress);
    try expectMark("❓ 確認: どちらにしますか", "どちらにしますか", .ask);
    try expectMark("**✅ 直した**", "直した", .done);
    // A colon further on is the title's.
    try expectMark("✅ 版を上げた: 1.51 にした", "版を上げた: 1.51 にした", .done);
    // No mark, or nothing after it: Haiku makes it.
    try expectMark("直しました。", null, .done);
    try expectMark("✅ 完了:", null, .done);
    try expectMark("", null, .done);
}

// 4rtofl/Gasho.Epic#1586
test "a title leaves out the bold around its label and around itself" {
    for ([_][]const u8{
        "✅ **完了:** PR を作った",
        "**✅ 完了:** PR を作った",
        "**✅ 完了**: PR を作った",
        "**✅** 完了: PR を作った",
        "✅ **完了**：PR を作った",
        "✅ **完了: PR を作った**",
        "**✅ 完了: PR を作った**",
        "✅ 完了: **PR を作った**",
        "✅ **完了:** **PR を作った**",
        "✅ **PR を作った**",
        "**✅ PR を作った",
    }) |reply| try expectMark(reply, "PR を作った", .done);
    // What is bold in the title stays so.
    inline for (.{ "PR を **Draft** で作った", "**PR** を作った", "作ったのは **PR**", "**PR** と **Issue**", "**版**は: 1.51" }) |text|
        try expectMark("✅ " ++ text, text, .done);
    // Nothing after the label.
    try expectMark("✅ **完了:**", null, .done);
}

test "a long reply is read by its start and its end, a character cut in half replaced" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("short", try replyForHaiku(a, "short"));
    const long = try std.mem.concat(a, u8, &.{ &@as([2999]u8, @splat('a')), "😀", &@as([2000]u8, @splat('b')), "😀", &@as([2999]u8, @splat('c')) });
    const got = try replyForHaiku(a, long);
    try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ &@as([2999]u8, @splat('a')), "\u{fffd}\n…\n\u{fffd}", &@as([2999]u8, @splat('c')) }), got);
}

const SESSION = "0b5f7a4e-2a3b-4c5d-8e9f-0a1b2c3d4e5f";

/// The titles kept in `dir`, as a gasho-daemon that starts reads them.
fn titlesIn(dir: []const u8) !TurnTitles {
    return TurnTitles.init(testing.allocator, "claude", dir, dir);
}

fn done(text: []const u8) Title {
    return .{ .text = text, .state = .done, .by = .mark };
}

fn expectTitle(arena: Allocator, io: Io, dir: []const u8, session: []const u8, uuid: []const u8, text: []const u8) !void {
    var t = try titlesIn(dir);
    defer t.deinit(io);
    const titles = try t.of(arena, io, session);
    const got = titles.get(uuid) orelse return error.TestExpectedEqual;
    try testing.expectEqualStrings(text, got.text);
}

fn filesIn(arena: Allocator, io: Io, dir: []const u8) ![]const []const u8 {
    var d = try std.Io.Dir.cwd().openDir(io, dir, .{ .iterate = true });
    defer d.close(io);
    var out: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (try it.next(io)) |e| try out.append(arena, try arena.dupe(u8, e.name));
    return out.items;
}

const Keeping = struct {
    dir: []const u8,

    fn inLittleRoom(k: Keeping) anyerror!void {
        var t = try titlesIn(k.dir);
        try t.keep(testing.io, SESSION, "u2", done("b"));
    }
};

// A title is kept in a process that may write nothing into a file (`ulimit -f 0`): the write fails, or, where the
// signal it brings is not ignored, ends the process.
test "a save that fails or ends on the way leaves the titles before" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, testing.allocator, "gasho-titles-");
    defer tmp.deinit();
    const only = SESSION ++ ".json";
    {
        var t = try titlesIn(tmp.path);
        defer t.deinit(io);
        try t.keep(io, SESSION, "u1", done("a"));
    }
    try expectTitle(a, io, tmp.path, SESSION, "u1", "a");

    for ([_]bool{ false, true }) |cut_short| {
        const term = try util.inChildWithLittleRoom(0, cut_short, Keeping{ .dir = tmp.path }, Keeping.inLittleRoom);
        if (cut_short) try testing.expect(term == .signal) else try testing.expectEqual(std.process.Child.Term{ .exited = 0 }, term);
        var t = try titlesIn(tmp.path);
        defer t.deinit(io);
        const titles = try t.of(a, io, SESSION);
        try testing.expectEqual(@as(usize, 1), titles.count());
        try testing.expectEqualStrings("a", titles.get("u1").?.text);
        if (!cut_short) {
            const files = try filesIn(a, io, tmp.path);
            try testing.expectEqual(@as(usize, 1), files.len);
            try testing.expectEqualStrings(only, files[0]);
        }
    }
    // What the process that ended left is not in the way of the next save, which leaves nothing.
    {
        var t = try titlesIn(tmp.path);
        defer t.deinit(io);
        try t.keep(io, SESSION, "u3", done("c"));
    }
    var t = try titlesIn(tmp.path);
    defer t.deinit(io);
    try testing.expectEqual(@as(usize, 2), (try t.of(a, io, SESSION)).count());
    const files = try filesIn(a, io, tmp.path);
    try testing.expectEqual(@as(usize, 1), files.len);
    try testing.expectEqualStrings(only, files[0]);
}

test "the titles of two turns kept at once are both kept and saved" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, testing.allocator, "gasho-titles-");
    defer tmp.deinit();
    // They overlap for a moment only: over this many rounds, some do.
    for (0..200) |round| {
        const session = try std.fmt.allocPrint(a, "s{d}", .{round});
        var t = try titlesIn(tmp.path);
        defer t.deinit(io);
        var at_once: std.atomic.Value(usize) = .init(0);
        const Adding = struct {
            fn run(titles: *TurnTitles, ready: *std.atomic.Value(usize), s: []const u8, uuid: []const u8) void {
                _ = ready.fetchAdd(1, .seq_cst);
                while (ready.load(.seq_cst) < 2) std.atomic.spinLoopHint();
                titles.keep(testing.io, s, uuid, done(uuid)) catch {};
            }
        };
        var threads: [2]std.Thread = undefined;
        for (&threads, [_][]const u8{ "u1", "u2" }) |*th, uuid| th.* = try std.Thread.spawn(.{}, Adding.run, .{ &t, &at_once, session, uuid });
        for (threads) |th| th.join();
        const kept = try t.of(a, io, session);
        try testing.expectEqualStrings("u1", kept.get("u1").?.text);
        try testing.expectEqualStrings("u2", kept.get("u2").?.text);
        try expectTitle(a, io, tmp.path, session, "u1", "u1");
        try expectTitle(a, io, tmp.path, session, "u2", "u2");
    }
}

/// A Claude Code that says how it was started, and answers as Haiku would with `result`.
fn fakeClaude(arena: Allocator, io: Io, dir: []const u8, result: []const u8) ![]const u8 {
    const script = try std.fs.path.join(arena, &.{ dir, "claude" });
    const line = try json.stringifyAlloc(arena, try json.from(arena, .{
        .type = @as([]const u8, "result"),
        .subtype = @as([]const u8, "success"),
        .is_error = false,
        .result = result,
    }));
    try util.writeProgram(io, script, try std.fmt.allocPrint(
        arena,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{0s}/args\"\npwd > \"{0s}/cwd\"\ncat > \"{0s}/input\"\nprintf '%s\\n' '{1s}'\n",
        .{ dir, try std.mem.replaceOwned(u8, arena, line, "'", "'\\''") },
    ));
    return script;
}

test "haiku titles a reply without a mark and the title is kept" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, testing.allocator, "gasho-titles-");
    defer tmp.deinit();
    const dir = tmp.path;
    const claude = try fakeClaude(a, io, dir, "```json\n{\"title\": \"PR を作るか確認。\", \"state\": \"ask\"}\n```");
    const kept_in = try tmp.join(a, "titles");
    var titles = try TurnTitles.init(testing.allocator, claude, kept_in, try tmp.join(a, "plugin-data/_titles"));
    defer titles.deinit(io);
    const got = (try titles.make(a, io, SESSION, "u1", "PR を作って", "本文を書きました。作りますか？", &.{})).?;
    try testing.expectEqualStrings("PR を作るか確認", got.text);
    try testing.expectEqual(p.TurnTitleState.ask, got.state);
    try testing.expectEqual(p.TurnTitleBy.haiku, got.by);

    // Haiku, without tools, hooks or a saved conversation, in the folder kept apart; it reads the turn on stdin.
    const args = try fs.readFile(a, io, try tmp.join(a, "args"));
    var list: std.ArrayList([]const u8) = .empty;
    var lines = std.mem.splitScalar(u8, args, '\n');
    while (lines.next()) |l| try list.append(a, l);
    for ([_][2][]const u8{ .{ "--model", "haiku" }, .{ "--tools", "" }, .{ "--output-format", "json" } }) |pair| {
        const at = for (list.items, 0..) |x, i| {
            if (std.mem.eql(u8, x, pair[0])) break i;
        } else return error.TestExpectedEqual;
        try testing.expectEqualStrings(pair[1], list.items[at + 1]);
    }
    try testing.expect(std.mem.find(u8, args, "\n--no-session-persistence\n") != null);
    try testing.expect(std.mem.find(u8, args, "\n{\"disableAllHooks\":true}\n") != null);
    const cwd = try fs.readFile(a, io, try tmp.join(a, "cwd"));
    try testing.expect(std.mem.endsWith(u8, std.mem.trimEnd(u8, cwd, "\n"), "plugin-data/_titles"));
    const input = try fs.readFile(a, io, try tmp.join(a, "input"));
    try testing.expect(std.mem.find(u8, input, "PR を作って") != null and std.mem.find(u8, input, "作りますか？") != null);

    // Kept, it is read back by another gasho-daemon.
    try expectTitle(a, io, kept_in, SESSION, "u1", "PR を作るか確認");

    // A reply with a mark does not start Claude Code.
    fs.removeQuietly(io, try tmp.join(a, "args"));
    const marked = (try titles.make(a, io, SESSION, "u1", "a", "✅ 完了: 直した", &.{})).?;
    try testing.expectEqual(p.TurnTitleBy.mark, marked.by);
    try testing.expect(!fs.exists(io, try tmp.join(a, "args")));

    // An answer without a title gives none, nor does one whose braces close before they open.
    for ([_][]const u8{ "I cannot.", "} or {" }) |answer| {
        const other = try fakeClaude(a, io, dir, answer);
        var t = try TurnTitles.init(testing.allocator, other, kept_in, try tmp.join(a, "t"));
        defer t.deinit(io);
        try testing.expect(try t.make(a, io, SESSION, "u1", "a", "b", &.{}) == null);
    }
}
