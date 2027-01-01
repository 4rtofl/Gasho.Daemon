// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The automations (automations.rs; 4rtofl/Gasho.Epic#251): an event on GitHub, a time, or a session that stopped
//! that starts a session in a folder and sends it a prompt. This keeps them, what they ran (the runs) and the events
//! done with in the state folder, checks a definition and tells whether an event is one of an automation's. Reading
//! GitHub is automations_github.zig's, the times automations_schedule.zig's; the daemon's part (automations_run.zig)
//! runs them.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const protocol = @import("../proto/protocol.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const stopped = @import("../session/stopped.zig");
pub const schedule = @import("automations_schedule.zig");

pub const Automation = protocol.Automation;
pub const Trigger = protocol.AutomationTrigger;
pub const Folder = protocol.AutomationFolder;
pub const Run = protocol.AutomationRun;
pub const EndedTurn = stopped.EndedTurn;
pub const OpenQuestion = stopped.OpenQuestion;

/// Sessions started a day (from the working server's midnight), by all the automations together.
pub const DAILY_LIMIT: usize = 20;
/// The runs kept, the latest.
pub const RUNS_KEPT: usize = 500;
/// How far back from the last read a read of GitHub looks again: its search may list a change a little late.
pub const OVERLAP_MS: i64 = 5 * 60 * 1000;
/// How far back the events done with are kept, at least: a schedule looks back a week, and a read of GitHub takes the
/// reviews and comments this far back.
pub const KEPT_MS: i64 = stopped.KEPT_MS;
/// The words of a prompt filled in with the event's.
pub const PLACEHOLDERS = [_][]const u8{ "number", "repo", "branch", "url", "author", "title", "session", "cwd" };
const MAX_NAME: usize = 80;
const MAX_FILTER: usize = 1000;
const MAX_PROMPT: usize = 20_000;
/// The UTF-16 code units an emoji may have (Automation.emoji).
const MAX_EMOJI_UNITS: usize = 32;
/// The characters a run's summary keeps (AutomationRun.summary), "…" included.
pub const MAX_SUMMARY: usize = 4000;
/// The login "@me" stands for: the one gh is logged in as.
pub const ME = "@me";

pub const Kind = enum {
    review,
    checks,
    comment,
    schedule,
    review_request,
    /// A session of Claude Code that Gasho started stopped.
    session,
    /// Run from a screen (automation.run).
    manual,
};

/// An event, as read from GitHub or a schedule, or of a session that stopped.
pub const Event = struct {
    /// The same event has the same key, read again or not.
    key: []const u8 = "",
    kind: Kind = .review,
    at: i64 = 0,
    repo: ?[]const u8 = null,
    number: ?i64 = null,
    /// The pull request's or the issue's, or the name of the session that stopped.
    title: ?[]const u8 = null,
    url: ?[]const u8 = null,
    /// Who reviewed or commented; for a review requested, who opened the pull request.
    author: ?[]const u8 = null,
    /// Of whom a review was requested (its login).
    reviewer: ?[]const u8 = null,
    /// Who gh is logged in as, when the event was read: what a reviewer "@me" is.
    viewer: ?[]const u8 = null,
    /// A review's verdict, the checks' conclusion, how a session stopped.
    state: ?[]const u8 = null,
    branch: ?[]const u8 = null,
    /// A review's or comment's text, a session's question or last reply.
    body: ?[]const u8 = null,
    /// The session that stopped, and the folder it was started in.
    session_id: ?[]const u8 = null,
    cwd: ?[]const u8 = null,
    /// Of a pull request (a comment may be of an issue).
    pr: bool = false,
    /// A pull request from a fork: its branch is not one of the repository's.
    fork: bool = false,

    pub fn toProtocol(e: Event) protocol.AutomationEvent {
        return .{
            .kind = switch (e.kind) {
                .review => .review,
                .checks => .checks,
                .comment => .comment,
                .schedule => .schedule,
                .review_request => .reviewRequest,
                .session => .session,
                .manual => .manual,
            },
            .at = e.at,
            .repo = e.repo,
            .number = e.number,
            .title = e.title,
            .url = e.url,
            .author = e.author,
            .reviewer = e.reviewer,
            .state = e.state,
            .branch = e.branch,
            .session_id = e.session_id,
            .cwd = e.cwd,
        };
    }
};

/// The repository an automation reads on GitHub ("owner/name"), for a trigger of GitHub's.
pub fn repoOf(t: Trigger) ?[]const u8 {
    return switch (t) {
        .review => |x| x.repo,
        .checks => |x| x.repo,
        .comment => |x| x.repo,
        .reviewRequest => |x| x.repo,
        .schedule, .session, .unrecognized => null,
    };
}

fn same(a: []const u8, b: []const u8) bool {
    return std.ascii.eqlIgnoreCase(a, b);
}

/// Whether the folder `dir` is `root` or one below it, as they are written or as their symbolic links lead.
fn inFolder(a: Allocator, io: Io, dir: []const u8, root: []const u8) Allocator.Error!bool {
    if (try util.isInside(a, dir, root)) return true;
    const real_dir = fs.canonicalize(a, io, dir) catch dir;
    const real_root = fs.canonicalize(a, io, root) catch root;
    return util.isInside(a, real_dir, real_root);
}

/// Whether the event is one the trigger starts on (its time left aside).
pub fn matches(a: Allocator, io: Io, t: Trigger, e: Event) Allocator.Error!bool {
    const Of = struct {
        e: Event,
        fn repo(o: @This(), r: []const u8) bool {
            return o.e.repo != null and same(o.e.repo.?, r);
        }
        fn author(o: @This(), who: ?[]const u8) bool {
            const w = who orelse return true;
            return o.e.author != null and same(o.e.author.?, w);
        }
        fn body(o: @This(), b: ?[]const u8) bool {
            const w = b orelse return true;
            return o.e.body != null and std.mem.find(u8, o.e.body.?, w) != null;
        }
    };
    const of: Of = .{ .e = e };
    switch (t) {
        .review => |x| return e.kind == .review and of.repo(x.repo) and of.author(x.author) and of.body(x.body) and
            (x.state == null or (e.state != null and std.mem.eql(u8, e.state.?, reviewStateWord(x.state.?)))),
        .checks => |x| return e.kind == .checks and of.repo(x.repo) and
            (x.conclusion == null or (e.state != null and std.mem.eql(u8, e.state.?, conclusionWord(x.conclusion.?)))),
        .comment => |x| return e.kind == .comment and of.repo(x.repo) and of.author(x.author) and of.body(x.body) and
            (x.on == null or (x.on.? == .pr) == e.pr),
        .reviewRequest => |x| {
            const reviewer = if (x.reviewer) |who| ok: {
                const name: ?[]const u8 = if (same(who, ME)) e.viewer else who;
                break :ok name != null and e.reviewer != null and same(e.reviewer.?, name.?);
            } else true;
            return e.kind == .review_request and of.repo(x.repo) and of.author(x.author) and reviewer;
        },
        .session => |x| return e.kind == .session and
            (x.state == null or (e.state != null and std.mem.eql(u8, e.state.?, sessionStateWord(x.state.?)))) and
            of.body(x.body) and e.cwd != null and try inFolder(a, io, e.cwd.?, x.in_),
        .schedule, .unrecognized => return false,
    }
}

pub fn reviewStateWord(s: protocol.AutomationReviewState) []const u8 {
    return switch (s) {
        .approved => "approved",
        .changes_requested => "changes_requested",
        .commented => "commented",
        .unrecognized => "",
    };
}

pub fn conclusionWord(c: protocol.AutomationChecksConclusion) []const u8 {
    return switch (c) {
        .success => "success",
        .failure => "failure",
        .unrecognized => "",
    };
}

pub fn sessionStateWord(s: protocol.AutomationSessionState) []const u8 {
    return switch (s) {
        .question => "question",
        .ended => "ended",
        .unrecognized => "",
    };
}

/// Whether the trigger's event is always of a pull request: one whose branch a worktree can have checked out.
fn ofPullRequests(t: Trigger) bool {
    return switch (t) {
        .review, .checks, .reviewRequest => true,
        .comment => |x| x.on != null and x.on.? == .pr,
        .schedule, .session, .unrecognized => false,
    };
}

/// Whether the trigger's event is a session's that stopped.
pub fn ofSessions(t: Trigger) bool {
    return t == .session;
}

/// The placeholders written in a prompt ("{number}"): a word of a-z between braces.
fn placeholders(a: Allocator, prompt: []const u8) Allocator.Error![]const []const u8 {
    var found: std.ArrayList([]const u8) = .empty;
    var rest = prompt;
    while (std.mem.findScalar(u8, rest, '{')) |open| {
        rest = rest[open + 1 ..];
        const word = if (std.mem.findScalar(u8, rest, '}')) |c| rest[0..c] else rest;
        if (rest.len > word.len and word.len > 0) {
            var lower = true;
            for (word) |b| {
                if (!std.ascii.isLower(b)) lower = false;
            }
            if (lower) try found.append(a, word);
        }
    }
    return found.items;
}

extern fn gs_char_flags(c: u32) u8;

/// char::is_control.
pub fn isControl(c: u21) bool {
    return c < 0x20 or (c >= 0x7F and c <= 0x9F);
}

/// char::is_whitespace.
pub fn isWhitespace(c: u21) bool {
    return switch (c) {
        0x09...0x0D, 0x20, 0x85, 0xA0, 0x1680, 0x2000...0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000 => true,
        else => false,
    };
}

/// char::is_alphanumeric.
fn isAlphanumeric(c: u21) bool {
    return gs_char_flags(c) & 0b101 != 0;
}

fn codepoints(s: []const u8) std.unicode.Utf8Iterator {
    return .{ .bytes = s, .i = 0 };
}

fn trimmedBoth(s: []const u8) bool {
    if (s.len == 0) return false;
    var it = codepoints(s);
    var first: ?u21 = null;
    var last: u21 = 0;
    while (it.nextCodepoint()) |c| {
        if (first == null) first = c;
        last = c;
    }
    return !isWhitespace(first.?) and !isWhitespace(last);
}

fn hasControl(s: []const u8) bool {
    var it = codepoints(s);
    while (it.nextCodepoint()) |c| if (isControl(c)) return true;
    return false;
}

pub fn charCount(s: []const u8) usize {
    return std.unicode.utf8CountCodepoints(s) catch s.len;
}

/// The bytes of `s` from its first alphanumeric character on.
fn trimToAlnum(s: []const u8) []const u8 {
    var it = codepoints(s);
    while (true) {
        const at = it.i;
        const c = it.nextCodepoint() orelse return "";
        if (isAlphanumeric(c)) return s[at..];
    }
}

fn isBlank(s: []const u8) bool {
    var it = codepoints(s);
    while (it.nextCodepoint()) |c| if (!isWhitespace(c)) return false;
    return true;
}

fn placeholderValue(a: Allocator, e: Event, name: []const u8) Allocator.Error!?[]const u8 {
    const eql = std.mem.eql;
    if (eql(u8, name, "number")) return if (e.number) |n| try std.fmt.allocPrint(a, "{d}", .{n}) else null;
    if (eql(u8, name, "repo")) return e.repo;
    if (eql(u8, name, "branch")) return e.branch;
    if (eql(u8, name, "url")) return e.url;
    if (eql(u8, name, "author")) return e.author;
    if (eql(u8, name, "title")) return e.title;
    if (eql(u8, name, "session")) return e.session_id;
    if (eql(u8, name, "cwd")) return e.cwd;
    return null;
}

fn isPlaceholder(name: []const u8) bool {
    for (PLACEHOLDERS) |p| if (std.mem.eql(u8, p, name)) return true;
    return false;
}

/// The prompt with the event's values in place of its placeholders. A value that comes at the start loses its leading
/// symbols and spaces, and so does the prompt's text after values that came to nothing. What the prompt itself starts
/// with is kept ("/a-skill {number}").
pub fn fill(a: Allocator, prompt: []const u8, e: Event) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    // Whether a placeholder was filled in: up to the first one, the text is the prompt's own start.
    var filled = false;
    const put = struct {
        fn f(al: Allocator, o: *std.ArrayList(u8), s: []const u8, after_value: bool) Allocator.Error!void {
            const starts = after_value and isBlank(o.items);
            try o.appendSlice(al, if (starts) trimToAlnum(s) else s);
        }
    }.f;
    var rest = prompt;
    while (std.mem.findScalar(u8, rest, '{')) |open| {
        try put(a, &out, rest[0..open], filled);
        const after = rest[open + 1 ..];
        const close = std.mem.findScalar(u8, after, '}');
        if (close != null and isPlaceholder(after[0..close.?])) {
            // In one pass, so that a value is not filled in again; the values are typed into the session's terminal,
            // so they bring no control characters.
            const v = try placeholderValue(a, e, after[0..close.?]) orelse "";
            var clean: std.ArrayList(u8) = .empty;
            var it = codepoints(v);
            while (it.nextCodepointSlice()) |cp| {
                const c = std.unicode.utf8Decode(cp) catch 0xFFFD;
                if (!isControl(c)) try clean.appendSlice(a, cp);
            }
            filled = true;
            try put(a, &out, clean.items, filled);
            rest = after[close.? + 1 ..];
        } else {
            try put(a, &out, "{", filled);
            rest = after;
        }
    }
    try put(a, &out, rest, filled);
    return out.items;
}

fn isRepo(s: []const u8) bool {
    var parts = std.mem.splitScalar(u8, s, '/');
    var n: usize = 0;
    while (parts.next()) |p| : (n += 1) {
        if (p.len == 0 or p.len > 100) return false;
        for (p) |b| if (!std.ascii.isAlphanumeric(b) and std.mem.findScalar(u8, "-_.", b) == null) return false;
    }
    return n == 2;
}

fn filterOk(v: ?[]const u8) bool {
    const x = v orelse return true;
    return x.len > 0 and charCount(x) <= MAX_FILTER and std.mem.findAny(u8, x, "\n\r") == null;
}

pub const Definition = struct { trigger: Trigger, folder: Folder, prompt: []const u8 };

/// An automation's definition: its trigger, folder and prompt. Null for a draft (Automation.draft), which has none.
pub fn definition(x: Automation) ?Definition {
    if (x.draft == true) return null;
    return .{ .trigger = x.trigger orelse return null, .folder = x.folder orelse return null, .prompt = x.prompt orelse return null };
}

/// What a name gets wrong, in words for the person; null when it is right.
pub fn checkName(a: Allocator, name: []const u8) Allocator.Error!?[]const u8 {
    const len = charCount(name);
    if (len == 0 or len > MAX_NAME or !trimmedBoth(name) or hasControl(name)) {
        return try std.fmt.allocPrint(a, "名前は、前後に空白の無い 1〜{d} 文字にしてください（改行は入れられません）。", .{MAX_NAME});
    }
    return null;
}

/// What an emoji gets wrong (Automation.emoji), in words for the person; null when it is one emoji.
pub fn checkEmoji(emoji: []const u8) ?[]const u8 {
    return if (isEmoji(emoji)) null else "絵文字は 1 つだけにしてください（文字や空白は入れられません）。";
}

fn isRegionalIndicator(c: u21) bool {
    return c >= 0x1F1E6 and c <= 0x1F1FF;
}

fn isSkinTone(c: u21) bool {
    return c >= 0x1F3FB and c <= 0x1F3FF;
}

fn isTag(c: u21) bool {
    return c >= 0xE0020 and c <= 0xE007E;
}

/// Whether a character can begin an emoji: Unicode's Extended_Pictographic, as near as its blocks tell.
fn isPictographic(c: u21) bool {
    return switch (c) {
        0xA9, 0xAE, 0x203C, 0x2049, 0x2122, 0x2139, 0x2194...0x2199, 0x21A9...0x21AA, 0x231A...0x231B, 0x2328, 0x2388, 0x23CF, 0x23E9...0x23F3, 0x23F8...0x23FA, 0x24C2, 0x25AA...0x25AB, 0x25B6, 0x25C0, 0x25FB...0x25FE, 0x2600...0x27BF, 0x2934...0x2935, 0x2B05...0x2B07, 0x2B1B...0x2B1C, 0x2B50, 0x2B55, 0x3030, 0x303D, 0x3297, 0x3299, 0x1F000...0x1F1E5, 0x1F200...0x1FAFF, 0x1FC00...0x1FFFD => true,
        else => false,
    };
}

/// Whether `s` is one emoji: 1 to 32 UTF-16 code units without spaces nor control characters, that are a flag (two
/// regional indicators), a keycap, or pictographs joined by ZWJ, each with its variation selector, skin tone and tags.
pub fn isEmoji(s: []const u8) bool {
    if (s.len == 0 or util.jsLen(s) > MAX_EMOJI_UNITS) return false;
    var buf: [MAX_EMOJI_UNITS]u21 = undefined;
    var n: usize = 0;
    var it = codepoints(s);
    while (it.nextCodepoint()) |c| {
        if (isWhitespace(c) or isControl(c)) return false;
        buf[n] = c;
        n += 1;
    }
    const cs = buf[0..n];
    var all_regional = true;
    for (cs) |c| {
        if (!isRegionalIndicator(c)) all_regional = false;
    }
    if (all_regional) return cs.len == 2;
    const k = cs[0];
    if ((k >= '0' and k <= '9') or k == '#' or k == '*') {
        const rest = cs[1..];
        return (rest.len == 1 and rest[0] == 0x20E3) or (rest.len == 2 and rest[0] == 0xFE0F and rest[1] == 0x20E3);
    }
    var i: usize = 0;
    while (true) {
        if (i >= cs.len or !isPictographic(cs[i])) return false;
        i += 1;
        if (i < cs.len and (cs[i] == 0xFE0F or cs[i] == 0xFE0E)) i += 1;
        if (i < cs.len and isSkinTone(cs[i])) i += 1;
        if (i < cs.len and isTag(cs[i])) {
            while (i < cs.len and isTag(cs[i])) i += 1;
            if (i >= cs.len or cs[i] != 0xE007F) return false;
            i += 1;
        }
        if (i >= cs.len) return true;
        if (cs[i] != 0x200D) return false;
        i += 1;
    }
}

/// A reply as a run keeps it (AutomationRun.summary): trimmed, at most MAX_SUMMARY characters, cut with "…". Null when
/// it has no text.
pub fn summaryOf(a: Allocator, reply_in: []const u8) Allocator.Error!?[]const u8 {
    var reply = reply_in;
    var it = codepoints(reply_in);
    var start: ?usize = null;
    var end: usize = 0;
    while (true) {
        const at = it.i;
        const c = it.nextCodepoint() orelse break;
        if (!isWhitespace(c)) {
            if (start == null) start = at;
            end = it.i;
        }
    }
    reply = if (start) |x| reply_in[x..end] else "";
    if (reply.len == 0) return null;
    if (charCount(reply) <= MAX_SUMMARY) return try a.dupe(u8, reply);
    var cut = codepoints(reply);
    var n: usize = 0;
    while (n < MAX_SUMMARY - 1) : (n += 1) _ = cut.nextCodepointSlice();
    return try std.mem.concat(a, u8, &.{ reply[0..cut.i], "…" });
}

/// Whether an automation as kept can be used by this version.
pub fn usable(a: Allocator, x: Automation) Allocator.Error!bool {
    if (x.emoji) |e| if (!isEmoji(e)) return false;
    if (x.draft == true) {
        return try checkName(a, x.name) == null and x.trigger == null and x.folder == null and x.prompt == null;
    }
    const d = definition(x) orelse return false;
    return try check(a, x.name, d.trigger, d.folder, d.prompt) == null;
}

fn daysRepeat(days: []const protocol.AutomationDay) bool {
    for (days, 0..) |d, i| for (days[i + 1 ..]) |e| if (d == e) return true;
    return false;
}

/// What a definition gets wrong (the folder's being there aside), in words for the person; null when it is right.
pub fn check(a: Allocator, name: []const u8, trigger: Trigger, folder: Folder, prompt: []const u8) Allocator.Error!?[]const u8 {
    if (try checkName(a, name)) |why| return why;
    if (repoOf(trigger)) |repo| if (!isRepo(repo)) return try std.fmt.allocPrint(a, "リポジトリは GitHub の owner/name の形で指定してください：{s}", .{repo});
    switch (trigger) {
        .review => |x| {
            if (x.state != null and x.state.? == .unrecognized) return "レビューの判定は approved・changes_requested・commented のどれかです。";
            if (!filterOk(x.author) or !filterOk(x.body)) return try std.fmt.allocPrint(a, "付けた人と本文の文字は、改行の無い 1〜{d} 文字にしてください。", .{MAX_FILTER});
        },
        .checks => |x| if (x.conclusion != null and x.conclusion.? == .unrecognized) return "CI の結果は success・failure のどちらかです。",
        .comment => |x| {
            if (x.on != null and x.on.? == .unrecognized) return "コメントの付く先は issue・pr のどちらかです。";
            if (!filterOk(x.author) or !filterOk(x.body)) return try std.fmt.allocPrint(a, "付けた人と本文の文字は、改行の無い 1〜{d} 文字にしてください。", .{MAX_FILTER});
        },
        .reviewRequest => |x| {
            if (!filterOk(x.reviewer) or !filterOk(x.author)) return try std.fmt.allocPrint(a, "頼まれた人と PR を立てた人は、改行の無い 1〜{d} 文字にしてください。", .{MAX_FILTER});
            if (x.reviewer) |r| if (std.mem.findScalar(u8, r, '/') != null) return "チームへのレビューの依頼では起動できません。頼まれた人の login を指定してください。";
        },
        .schedule => |x| {
            if (schedule.clockOf(x.at) == null) return try std.fmt.allocPrint(a, "時刻は HH:MM（00:00〜23:59）で指定してください：{s}", .{x.at});
            if (x.days) |days| {
                var unknown = false;
                for (days) |d| {
                    if (d == .unrecognized) unknown = true;
                }
                if (days.len == 0 or daysRepeat(days) or unknown) return "曜日は sun・mon・tue・wed・thu・fri・sat を重ねずに指定してください。";
            }
        },
        .session => |x| {
            if (x.state != null and x.state.? == .unrecognized) return "セッションの止まり方は question・ended のどちらかです。";
            if (!std.fs.path.isAbsolute(x.in_)) return try std.fmt.allocPrint(a, "対象のセッションのフォルダーは絶対パスで指定してください：{s}", .{x.in_});
            if (!filterOk(x.body)) return try std.fmt.allocPrint(a, "質問の文か最後の返答の文字は、改行の無い 1〜{d} 文字にしてください。", .{MAX_FILTER});
        },
        .unrecognized => return "この gasho-daemon の知らない出来事です。",
    }
    switch (folder) {
        .worktree => if (!ofPullRequests(trigger) and !ofSessions(trigger)) return "PR のブランチの worktree か、止まったセッションのフォルダーで起動できるのは、レビュー・CI・PR のコメント・レビューの依頼・セッションが止まったときの自動処理だけです。フォルダーを指定してください。",
        .path => |p| if (!std.fs.path.isAbsolute(p)) return try std.fmt.allocPrint(a, "フォルダーは絶対パスで指定してください：{s}", .{p}),
        .unrecognized => return "この gasho-daemon の知らないフォルダーの決め方です。",
    }
    if (isBlank(prompt) or charCount(prompt) > MAX_PROMPT) return try std.fmt.allocPrint(a, "送る文は 1〜{d} 文字にしてください。", .{MAX_PROMPT});
    for (try placeholders(a, prompt)) |p| {
        if (!isPlaceholder(p)) {
            var words: std.ArrayList(u8) = .empty;
            for (PLACEHOLDERS, 0..) |w, i| {
                if (i > 0) try words.appendSlice(a, "・");
                try words.print(a, "{{{s}}}", .{w});
            }
            return try std.fmt.allocPrint(a, "送る文の {{{s}}} は埋められません。使えるのは {s} です。", .{ p, words.items });
        }
        const eql = std.mem.eql;
        const has = if (eql(u8, p, "branch"))
            ofPullRequests(trigger)
        else if (eql(u8, p, "session") or eql(u8, p, "cwd"))
            ofSessions(trigger)
        else if (eql(u8, p, "title"))
            ofSessions(trigger) or repoOf(trigger) != null
        else
            repoOf(trigger) != null;
        if (!has) return try std.fmt.allocPrint(a, "送る文の {{{s}}} は、この出来事では埋められません。", .{p});
    }
    return null;
}

// ---- what is kept ------------------------------------------------------------------------------------------------

/// A value with the memory it points to.
pub fn Held(comptime T: type) type {
    return struct {
        arena: std.heap.ArenaAllocator,
        v: T,

        pub fn create(gpa: Allocator, v: T) Allocator.Error!*@This() {
            const h = try gpa.create(@This());
            errdefer gpa.destroy(h);
            h.arena = .init(gpa);
            errdefer h.arena.deinit();
            h.v = try clone(h.arena.allocator(), v);
            return h;
        }

        pub fn destroy(h: *@This()) void {
            const gpa = h.arena.child_allocator;
            h.arena.deinit();
            gpa.destroy(h);
        }
    };
}

/// A map by owned keys.
fn Owned(comptime V: type) type {
    return struct {
        map: std.array_hash_map.String(V) = .empty,

        fn deinit(m: *@This(), gpa: Allocator) void {
            for (m.map.keys(), m.map.values()) |k, v| {
                gpa.free(k);
                release(V, v);
            }
            m.map.deinit(gpa);
        }

        fn release(comptime T: type, v: T) void {
            if (@typeInfo(T) == .pointer) v.destroy();
        }

        pub fn put(m: *@This(), gpa: Allocator, k: []const u8, v: V) Allocator.Error!void {
            if (m.map.getPtr(k)) |p| {
                release(V, p.*);
                p.* = v;
                return;
            }
            const key = try gpa.dupe(u8, k);
            errdefer gpa.free(key);
            try m.map.put(gpa, key, v);
        }

        pub fn remove(m: *@This(), gpa: Allocator, k: []const u8) bool {
            const i = m.map.getIndex(k) orelse return false;
            const key = m.map.keys()[i];
            const v = m.map.values()[i];
            _ = m.map.orderedRemoveAt(i);
            gpa.free(key);
            release(V, v);
            return true;
        }

        fn retain(m: *@This(), gpa: Allocator, ctx: anytype, keep: fn (@TypeOf(ctx), V) bool) void {
            var i = m.map.count();
            while (i > 0) {
                i -= 1;
                if (keep(ctx, m.map.values()[i])) continue;
                const key = m.map.keys()[i];
                const v = m.map.values()[i];
                _ = m.map.orderedRemoveAt(i);
                gpa.free(key);
                release(V, v);
            }
        }
    };
}

/// The events done with, and when each repository was read last: kept so that an event starts an automation once, also
/// when gasho-daemon starts again. With them, how the sessions stopped.
pub const Events = struct {
    gpa: Allocator,
    /// "<automation id> <event key>" → the event's time.
    done: Owned(i64) = .{},
    /// The repository ("owner/name", lower case) → when its last read began (ms).
    read: Owned(i64) = .{},
    /// The session → its last turn, ended.
    ended: Owned(*Held(EndedTurn)) = .{},
    /// The session → the question it asked last.
    asked: Owned(*Held(OpenQuestion)) = .{},

    pub fn deinit(e: *Events) void {
        e.done.deinit(e.gpa);
        e.read.deinit(e.gpa);
        e.ended.deinit(e.gpa);
        e.asked.deinit(e.gpa);
    }

    pub fn key(a: Allocator, automation: []const u8, event: []const u8) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(a, "{s} {s}", .{ automation, event });
    }

    pub fn setDone(e: *Events, k: []const u8, at: i64) Allocator.Error!void {
        try e.done.put(e.gpa, k, at);
    }

    pub fn setRead(e: *Events, repo: []const u8, at: i64) Allocator.Error!void {
        try e.read.put(e.gpa, repo, at);
    }

    pub fn setEnded(e: *Events, id: []const u8, t: ?EndedTurn) Allocator.Error!void {
        const x = t orelse {
            _ = e.ended.remove(e.gpa, id);
            return;
        };
        const h = try Held(EndedTurn).create(e.gpa, x);
        errdefer h.destroy();
        try e.ended.put(e.gpa, id, h);
    }

    pub fn setAsked(e: *Events, id: []const u8, q: ?OpenQuestion) Allocator.Error!void {
        const x = q orelse {
            _ = e.asked.remove(e.gpa, id);
            return;
        };
        const h = try Held(OpenQuestion).create(e.gpa, x);
        errdefer h.destroy();
        try e.asked.put(e.gpa, id, h);
    }

    /// Forgets the events that no read looks at any more: older than every repository's last read (less the overlap),
    /// and older than KEPT_MS.
    pub fn prune(e: *Events, now: i64) void {
        var oldest_read: i64 = now;
        for (e.read.map.values(), 0..) |v, i| {
            if (i == 0 or v < oldest_read) oldest_read = v;
        }
        const before = @min(oldest_read - 2 * OVERLAP_MS, now - KEPT_MS);
        const K = struct {
            fn done(b: i64, at: i64) bool {
                return at >= b;
            }
            fn ended(b: i64, h: *Held(EndedTurn)) bool {
                return h.v.at >= b;
            }
            fn asked(b: i64, h: *Held(OpenQuestion)) bool {
                return h.v.at >= b;
            }
        };
        e.done.retain(e.gpa, before, K.done);
        e.ended.retain(e.gpa, now - KEPT_MS, K.ended);
        e.asked.retain(e.gpa, now - KEPT_MS, K.asked);
    }
};

const AUTOMATIONS_FILE = "automations.json";
const RUNS_FILE = "automation-runs.json";
const EVENTS_FILE = "automation-events.json";

/// The automations, their runs and the events done with, as kept in the state folder.
pub const Store = struct {
    gpa: Allocator,
    io: Io,
    dir: []const u8,
    /// In the order they were added.
    automations: std.ArrayList(*Held(Automation)) = .empty,
    /// The latest last.
    runs: std.ArrayList(*Held(Run)) = .empty,
    events: Events,

    pub fn load(gpa: Allocator, io: Io, dir: []const u8) Allocator.Error!Store {
        var s: Store = .{ .gpa = gpa, .io = io, .dir = try gpa.dupe(u8, dir), .events = .{ .gpa = gpa } };
        errdefer s.deinit();
        var scratch: std.heap.ArenaAllocator = .init(gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        if (try s.readJson(a, AUTOMATIONS_FILE, AutomationsFile)) |file| {
            for (file.automations) |x| {
                var v = x;
                // `false` read as absent: Automation.draft is only ever true.
                if (v.draft == false) v.draft = null;
                // One this version cannot run is left out (it could not be written again either).
                if (!try usable(a, v)) continue;
                const h = try Held(Automation).create(gpa, v);
                errdefer h.destroy();
                try s.automations.append(gpa, h);
            }
        }
        if (try s.readJson(a, RUNS_FILE, RunsFile)) |file| {
            for (file.runs) |x| {
                const h = try Held(Run).create(gpa, x);
                errdefer h.destroy();
                try s.runs.append(gpa, h);
            }
        }
        try s.loadEvents(a);
        return s;
    }

    pub fn deinit(s: *Store) void {
        for (s.automations.items) |h| h.destroy();
        s.automations.deinit(s.gpa);
        for (s.runs.items) |h| h.destroy();
        s.runs.deinit(s.gpa);
        s.events.deinit();
        s.gpa.free(s.dir);
    }

    fn readJson(s: *Store, a: Allocator, name: []const u8, comptime T: type) Allocator.Error!?T {
        const file = try std.fs.path.join(a, &.{ s.dir, name });
        const text = fs.readText(a, s.io, file) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return null,
        };
        var why: Why = .{};
        return protocol.parseWhy(T, a, text, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => {
                log("{s}: cannot read it ({s}); starting without it", .{ file, why.text });
                return null;
            },
        };
    }

    fn loadEvents(s: *Store, a: Allocator) Allocator.Error!void {
        const file = try std.fs.path.join(a, &.{ s.dir, EVENTS_FILE });
        const text = fs.readText(a, s.io, file) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return,
        };
        var diag: json.Diagnostic = .{};
        const v = json.parseWith(a, text, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => {
                log("{s}: cannot read it ({f}); starting without it", .{ file, diag });
                return;
            },
        };
        const o = json.Value.asObject(v) orelse return;
        const Map = struct {
            fn of(obj: json.Object, key: []const u8) ?json.Object {
                return json.Value.asObject(obj.get(key));
            }
        };
        if (Map.of(o, "done")) |m| for (m.keys(), m.values()) |k, x| try s.events.setDone(k, json.Value.asInt(x) orelse 0);
        if (Map.of(o, "read")) |m| for (m.keys(), m.values()) |k, x| try s.events.setRead(k, json.Value.asInt(x) orelse 0);
        if (Map.of(o, "ended")) |m| for (m.keys(), m.values()) |k, x| {
            var ids: std.ArrayList([]const u8) = .empty;
            if (json.Value.asArray(x.get("automations"))) |l| for (l) |id| if (util.strOf(id)) |n| try ids.append(a, n);
            try s.events.setEnded(k, .{ .at = json.Value.asInt(x.get("at")) orelse 0, .automations = ids.items });
        };
        if (Map.of(o, "asked")) |m| for (m.keys(), m.values()) |k, x| try s.events.setAsked(k, .{
            .at = json.Value.asInt(x.get("at")) orelse 0,
            .text = util.strOf(x.get("text")) orelse "",
            .request = util.strOf(x.get("request")),
            .call = util.strOf(x.get("call")),
        });
    }

    /// Written beside the file and renamed over it, only its owner can read it: an exit while writing leaves the last
    /// one.
    fn writeJson(s: *Store, a: Allocator, name: []const u8, v: json.Value) void {
        const file = std.fs.path.join(a, &.{ s.dir, name }) catch return;
        s.writeFile(a, file, v) catch |e| log("could not save {s} {s}", .{ file, osError(a, e) catch "" });
    }

    fn writeFile(s: *Store, a: Allocator, file: []const u8, v: json.Value) !void {
        try fs.makeDirs(s.io, s.dir, 0o700);
        const text = try std.mem.concat(a, u8, &.{ try json.prettyAlloc(a, v), "\n" });
        try fs.replacePrivate(s.io, a, file, text);
    }

    pub fn saveAutomations(s: *Store) void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const list = s.automationsIn(a) catch return;
        s.writeJson(a, AUTOMATIONS_FILE, wrap(a, "automations", protocol.toJson(a, list) catch return) catch return);
    }

    pub fn saveRuns(s: *Store) void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const list = a.alloc(Run, s.runs.items.len) catch return;
        for (s.runs.items, list) |h, *o| o.* = h.v;
        s.writeJson(a, RUNS_FILE, wrap(a, "runs", protocol.toJson(a, list) catch return) catch return);
    }

    fn wrap(a: Allocator, key: []const u8, v: json.Value) Allocator.Error!json.Value {
        var o = json.empty_object;
        try json.put(a, &o, key, v);
        return o;
    }

    pub fn saveEvents(s: *Store) void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const v = s.eventsJson(a) catch return;
        s.writeJson(a, EVENTS_FILE, v);
    }

    fn sortedKeys(a: Allocator, keys: []const []const u8) Allocator.Error![]const []const u8 {
        const out = try a.dupe([]const u8, keys);
        std.mem.sort([]const u8, out, {}, struct {
            fn lt(_: void, x: []const u8, y: []const u8) bool {
                return std.mem.lessThan(u8, x, y);
            }
        }.lt);
        return out;
    }

    fn eventsJson(s: *Store, a: Allocator) !json.Value {
        var out = json.empty_object;
        var done = json.empty_object;
        for (try sortedKeys(a, s.events.done.map.keys())) |k| try json.put(a, &done, k, .{ .int = s.events.done.map.get(k).? });
        try json.put(a, &out, "done", done);
        var read = json.empty_object;
        for (try sortedKeys(a, s.events.read.map.keys())) |k| try json.put(a, &read, k, .{ .int = s.events.read.map.get(k).? });
        try json.put(a, &out, "read", read);
        if (s.events.ended.map.count() > 0) {
            var ended = json.empty_object;
            for (try sortedKeys(a, s.events.ended.map.keys())) |k| {
                const t = s.events.ended.map.get(k).?.v;
                try json.put(a, &ended, k, try json.from(a, .{ .at = t.at, .automations = t.automations }));
            }
            try json.put(a, &out, "ended", ended);
        }
        if (s.events.asked.map.count() > 0) {
            var asked = json.empty_object;
            for (try sortedKeys(a, s.events.asked.map.keys())) |k| {
                const q = s.events.asked.map.get(k).?.v;
                var o = try json.from(a, .{ .at = q.at, .text = q.text });
                if (q.request) |r| try json.put(a, &o, "request", .{ .string = r });
                if (q.call) |c| try json.put(a, &o, "call", .{ .string = c });
                try json.put(a, &asked, k, o);
            }
            try json.put(a, &out, "asked", asked);
        }
        return out;
    }

    /// The automations, in `a` (still pointing into the store).
    pub fn automationsIn(s: *const Store, a: Allocator) Allocator.Error![]const Automation {
        const out = try a.alloc(Automation, s.automations.items.len);
        for (s.automations.items, out) |h, *o| o.* = h.v;
        return out;
    }

    /// The automation an id names, or else a name.
    pub fn find(s: *const Store, id_or_name: []const u8) ?usize {
        for (s.automations.items, 0..) |h, i| if (std.mem.eql(u8, h.v.id, id_or_name)) return i;
        for (s.automations.items, 0..) |h, i| if (std.mem.eql(u8, h.v.name, id_or_name)) return i;
        return null;
    }

    pub fn byId(s: *const Store, id: []const u8) ?*const Automation {
        for (s.automations.items) |h| if (std.mem.eql(u8, h.v.id, id)) return &h.v;
        return null;
    }

    pub fn indexById(s: *const Store, id: []const u8) ?usize {
        for (s.automations.items, 0..) |h, i| if (std.mem.eql(u8, h.v.id, id)) return i;
        return null;
    }

    pub fn append(s: *Store, v: Automation) Allocator.Error!void {
        const h = try Held(Automation).create(s.gpa, v);
        errdefer h.destroy();
        try s.automations.append(s.gpa, h);
    }

    /// Puts `v` in place of the automation `i`; `v` may point into it.
    pub fn replace(s: *Store, i: usize, v: Automation) Allocator.Error!void {
        const h = try Held(Automation).create(s.gpa, v);
        s.automations.items[i].destroy();
        s.automations.items[i] = h;
    }

    pub fn removeAt(s: *Store, i: usize) void {
        s.automations.orderedRemove(i).destroy();
    }

    pub fn addRun(s: *Store, run: Run) Allocator.Error!void {
        if (s.indexById(run.automation_id)) |i| {
            var v = s.automations.items[i].v;
            v.last_run_at = run.at;
            try s.replace(i, v);
        }
        const h = try Held(Run).create(s.gpa, run);
        errdefer h.destroy();
        try s.runs.append(s.gpa, h);
        while (s.runs.items.len > RUNS_KEPT) s.runs.orderedRemove(0).destroy();
    }

    /// The run of the session `session_id` that has not ended yet (the latest), with its summary and the time it ended
    /// filled in: the run as it is then, in `a`. Null when no such run is waiting for it.
    pub fn finishRun(s: *Store, a: Allocator, session_id: []const u8, summary: ?[]const u8, at: i64) Allocator.Error!?Run {
        var i = s.runs.items.len;
        while (i > 0) {
            i -= 1;
            const h = s.runs.items[i];
            const sid = h.v.session_id orelse continue;
            if (!std.mem.eql(u8, sid, session_id) or h.v.finished_at != null) continue;
            var v = h.v;
            v.summary = summary;
            v.finished_at = at;
            const new = try Held(Run).create(s.gpa, v);
            s.runs.items[i].destroy();
            s.runs.items[i] = new;
            return try clone(a, new.v);
        }
        return null;
    }

    /// The sessions started since `since` (the day's midnight).
    pub fn startedSince(s: *const Store, since: i64) usize {
        var n: usize = 0;
        for (s.runs.items) |h| {
            if (h.v.session_id != null and h.v.at >= since) n += 1;
        }
        return n;
    }

    /// The automation whose run started the session `session_id` (as it was then), while that run is kept.
    pub fn startedBy(s: *const Store, session_id: []const u8) ?[]const u8 {
        var i = s.runs.items.len;
        while (i > 0) {
            i -= 1;
            const h = s.runs.items[i];
            if (h.v.session_id) |x| if (std.mem.eql(u8, x, session_id)) return h.v.automation_id;
        }
        return null;
    }

    /// The runs of the automation `id` (or of all), the latest first, at most `limit`, in `a`.
    pub fn runsOf(s: *const Store, a: Allocator, id: ?[]const u8, limit: usize) Allocator.Error![]const Run {
        var out: std.ArrayList(Run) = .empty;
        var i = s.runs.items.len;
        while (i > 0 and out.items.len < limit) {
            i -= 1;
            const h = s.runs.items[i];
            if (id) |x| if (!std.mem.eql(u8, h.v.automation_id, x)) continue;
            try out.append(a, try clone(a, h.v));
        }
        return out.items;
    }
};

const AutomationsFile = struct { automations: []const Automation = &.{} };
const RunsFile = struct { runs: []const Run = &.{} };
