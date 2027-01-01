// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sample Reactions of the mocks (mock_agents/reactions.rs; docs/mock-agents.md): automations with an emoji and
//! without, a draft and a paused one, and their runs (with the session's reply, let pass, and run from a screen), put
//! back at each start with the same ids. They are kept in the mocks' folder (DaemonConfig.automations_dir), apart from
//! the real ones. Those enabled run at a time, or when a mock's session in the sample folder asks a question, and start
//! a session of the mocks there: GitHub is never read for them.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const log = @import("../../base/log.zig").log;
const codec = @import("../../proto/codec.zig");
const protocol = @import("../../proto/protocol.zig");
const mock = @import("mock.zig");
const system = @import("../../system/automations.zig");
const Automation = protocol.Automation;
const Run = protocol.AutomationRun;
const Event = protocol.AutomationEvent;
const Trigger = protocol.AutomationTrigger;
const Folder = protocol.AutomationFolder;
const SessionState = protocol.AutomationSessionState;

const HOUR: i64 = 3600 * 1000;
const DAY: i64 = 24 * HOUR;

/// The ids of the sample Reactions, and of their runs: those of an earlier start are replaced.
pub const SAMPLE_PREFIX = "mock-";

const AUTOMATIONS_FILE = "automations.json";
const RUNS_FILE = "automation-runs.json";

fn automation(comptime id: []const u8, name: []const u8, emoji: ?[]const u8, now: i64) Automation {
    return .{
        .id = SAMPLE_PREFIX ++ id,
        .name = name,
        .emoji = emoji,
        .enabled = true,
        .created_at = now - 7 * DAY,
        // Only the times from this start on run them.
        .active_since = now,
    };
}

fn defined(a: Automation, trigger: Trigger, folder: Folder, prompt: []const u8) Automation {
    var out = a;
    out.trigger = trigger;
    out.folder = folder;
    out.prompt = prompt;
    return out;
}

fn event(kind: protocol.AutomationEventKind, at: i64) Event {
    return .{ .kind = kind, .at = at };
}

/// automations.rs's session_state_word.
fn sessionStateWord(s: SessionState) []const u8 {
    return switch (s) {
        .question => "question",
        .ended => "ended",
        .unrecognized => "",
    };
}

/// The session `name` in `folder` (one that is not there) that stopped so at `at`.
fn stopped(state: SessionState, name: []const u8, folder: []const u8, at: i64) Event {
    var e = event(.session, at);
    e.title = name;
    e.state = sessionStateWord(state);
    e.session_id = SAMPLE_PREFIX ++ "stopped";
    e.cwd = folder;
    return e;
}

/// A run of `a` at `at` that started a session (one that is not there: the samples' sessions are not kept), which
/// replied `summary` `took` later.
fn replied(comptime n: u32, a: Automation, e: Event, folder: []const u8, took: i64, summary: []const u8) Run {
    const number = std.fmt.comptimePrint("{d}", .{n});
    return .{
        .id = SAMPLE_PREFIX ++ "run-" ++ number,
        .automation_id = a.id,
        .name = a.name,
        .at = e.at,
        .event = e,
        .cwd = folder,
        .session_id = SAMPLE_PREFIX ++ "session-" ++ number,
        .summary = summary,
        .finished_at = e.at + took,
    };
}

pub const Samples = struct { automations: []Automation, runs: []Run };

/// The sample Reactions and their runs (the oldest first), for the sample folder `folder`, as of `now`. In `arena`.
pub fn samples(arena: Allocator, folder: []const u8, now: i64) Allocator.Error!Samples {
    const path: Folder = .{ .path = folder };
    const weekdays = try arena.dupe(protocol.AutomationDay, &.{ .mon, .tue, .wed, .thu, .fri });
    const morning = defined(
        automation("morning", "朝のまとめ", "☀️", now),
        .{ .schedule = .{ .at = "09:00", .days = weekdays } },
        path,
        "/cur",
    );
    const release = defined(
        automation("release", "リリースを見張る", "🚀", now),
        .{ .schedule = .{ .at = "15:00", .days = null } },
        path,
        "今日のリリースが出たかを確かめて",
    );
    const night = defined(
        automation("night", "夜の片付け", "🌙", now),
        .{ .schedule = .{ .at = "23:00", .days = null } },
        path,
        "/prume",
    );
    var comment = defined(
        automation("comment", "コメントに返す", null, now),
        .{ .comment = .{ .repo = "4rtofl/Gasho.Epic", .on = .pr, .author = null, .body = "@claude" } },
        .worktree,
        "{url} のコメントに答えてください。",
    );
    comment.enabled = false;
    const weekly = defined(
        automation("weekly", "weekly report", null, now),
        .{ .schedule = .{ .at = "17:00", .days = try arena.dupe(protocol.AutomationDay, &.{.fri}) } },
        path,
        "今週マージした PR を一覧にして",
    );
    const answer = defined(
        automation("answer", "質問に答える", "💬", now),
        .{ .session = .{ .in_ = folder, .state = .question, .body = null } },
        .worktree,
        "セッション {session}（{title}）の質問を gasho-daemon session answer で読み、答えてください。",
    );
    var confirm = defined(
        automation("confirm", "確認に答える", "❓", now),
        .{ .session = .{ .in_ = folder, .state = .ended, .body = "❓" } },
        .worktree,
        "セッション {session}（{title}）の最後の返答を読み、gasho-daemon session send で答えてください。",
    );
    confirm.enabled = false;
    var draft = automation("draft", "nightly-e2e", "🧪", now);
    draft.draft = true;
    draft.enabled = false;

    var comment_event = event(.comment, now - 5 * HOUR - 60 * 1000);
    comment_event.repo = "4rtofl/Gasho.Epic";
    comment_event.number = 241;
    comment_event.title = "見本の PR";
    comment_event.url = "https://github.com/4rtofl/Gasho.Epic/pull/241#issuecomment-1";
    comment_event.author = "someone";
    comment_event.branch = "feat/241-sample";

    const runs = try arena.dupe(Run, &.{
        replied(
            1,
            night,
            event(.schedule, now - 3 * DAY),
            folder,
            3 * 60 * 1000,
            "マージ済みのワークツリー 4 つと、止まったセッション 2 つを片付けました。",
        ),
        replied(
            2,
            morning,
            event(.schedule, now - DAY - 2 * HOUR),
            folder,
            2 * 60 * 1000,
            "/cur の結果です。進んでいる Epic は 3 つです。\n\n| Epic | 状況 |\n|---|---|\n| 見本の Epic A | sub PR 2 件を実装中 |\n| 見本の Epic B | Epic の PR が Approve 待ち |\n| 見本の Epic C | sub-issue 6 件のうち 2 件がマージ済み |",
        ),
        replied(
            3,
            release,
            event(.schedule, now - 20 * HOUR),
            folder,
            2 * 60 * 1000,
            "今日のリリース 1.90.2 が出ていました。Web・Daemon・GPUI の 3 つがそろっています。",
        ),
        .{
            .id = SAMPLE_PREFIX ++ "run-4",
            .automation_id = comment.id,
            .name = comment.name,
            .at = now - 5 * HOUR,
            .event = comment_event,
            .skipped = .noWorktree,
            .@"error" = "ブランチ feat/241-sample の worktree がありません。",
        },
        replied(
            5,
            morning,
            event(.schedule, now - 2 * HOUR),
            folder,
            2 * 60 * 1000,
            "/cur の結果です。昨日から、見本の Epic D が増えて 4 つになりました。止まっているものはありません。",
        ),
        replied(
            6,
            morning,
            event(.manual, now - 30 * 60 * 1000),
            folder,
            40 * 1000,
            "今すぐ動かしたので、/cur を流しました。2 時間前のまとめから変わったものはありません。",
        ),
        replied(
            7,
            confirm,
            stopped(.ended, "Issue #241 見本の実装", folder, now - 20 * 60 * 1000),
            folder,
            60 * 1000,
            "「どちらの進め方にしますか」に、A で進めるよう答えました。",
        ),
        replied(
            8,
            answer,
            stopped(.question, "Issue #242 見本のレビュー", folder, now - 10 * 60 * 1000),
            folder,
            60 * 1000,
            "「どの形でまとめますか」に、「表」と答えました。",
        ),
    });
    const automations = try arena.dupe(Automation, &.{ morning, release, night, comment, weekly, answer, confirm, draft });
    for (automations) |*a| {
        for (runs) |r| if (std.mem.eql(u8, r.automation_id, a.id)) {
            a.last_run_at = if (a.last_run_at) |last| @max(last, r.at) else r.at;
        };
    }
    return .{ .automations = automations, .runs = runs };
}

/// automations.rs's read_json of one of the two files: nothing when it is not there or cannot be read.
fn readList(comptime File: type, arena: Allocator, io: Io, file: []const u8) Allocator.Error!File {
    const text = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{},
    };
    var why: Why = .{};
    return codec.parseWhy(File, arena, text, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => {
            log("{s}: cannot read it ({s}); starting without it", .{ file, why.text });
            return .{};
        },
    };
}

const AutomationsFile = struct { automations: []const Automation = &.{} };
const RunsFile = struct { runs: []const Run = &.{} };

/// automations.rs's Store.load of what the samples are put beside: one this version cannot run is left out.
pub fn load(arena: Allocator, io: Io, dir: []const u8) Allocator.Error!Samples {
    const automations = try readList(AutomationsFile, arena, io, try mock.join(arena, dir, AUTOMATIONS_FILE));
    const runs = try readList(RunsFile, arena, io, try mock.join(arena, dir, RUNS_FILE));
    var list: std.ArrayList(Automation) = .empty;
    for (automations.automations) |x| {
        var one = x;
        // `false` read as absent: Automation.draft is only ever true.
        if (one.draft == false) one.draft = null;
        if (try system.usable(arena, one)) try list.append(arena, one);
    }
    return .{ .automations = list.items, .runs = try arena.dupe(Run, runs.runs) };
}

/// automations.rs's write_json: beside the file and renamed over it, only its owner can read it.
fn writeJson(arena: Allocator, io: Io, file: []const u8, value: anytype) Allocator.Error!void {
    writeJsonTo(arena, io, file, value) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => log("could not save {s} {s}", .{ file, try why_mod.osError(arena, e) }),
    };
}

fn writeJsonTo(arena: Allocator, io: Io, file: []const u8, value: anytype) !void {
    if (std.fs.path.dirname(file)) |dir| try fs.makeDirs(io, dir, 0o700);
    const text = try std.mem.concat(arena, u8, &.{ try json.prettyAlloc(arena, try codec.toJson(arena, value)), "\n" });
    const tmp = try fs.tmpWithPid(arena, file);
    try fs.writePrivate(io, tmp, text);
    try fs.rename(io, tmp, file);
}

fn save(arena: Allocator, io: Io, dir: []const u8, store: Samples) Allocator.Error!void {
    try writeJson(arena, io, try mock.join(arena, dir, AUTOMATIONS_FILE), AutomationsFile{ .automations = store.automations });
    try writeJson(arena, io, try mock.join(arena, dir, RUNS_FILE), RunsFile{ .runs = store.runs });
}

fn earlier(_: void, a: Run, b: Run) bool {
    return a.at < b.at;
}

/// Puts the sample Reactions and their runs back in the automations' folder `dir` (the mocks'), for the sample folder
/// `folder`: those of an earlier start are replaced, the rest (made while the mocks ran) stay.
pub fn putSampleReactions(arena: Allocator, io: Io, dir: []const u8, folder: []const u8, why: *Why) mock.Error!void {
    _ = why;
    const made = try samples(arena, folder, util.nowMs());
    const store = try load(arena, io, dir);
    // The samples first, as if added before; their runs before those made since.
    var automations: std.ArrayList(Automation) = .empty;
    try automations.appendSlice(arena, made.automations);
    for (store.automations) |a| if (!std.mem.startsWith(u8, a.id, SAMPLE_PREFIX)) try automations.append(arena, a);
    var runs: std.ArrayList(Run) = .empty;
    try runs.appendSlice(arena, made.runs);
    for (store.runs) |r| if (!std.mem.startsWith(u8, r.id, SAMPLE_PREFIX)) try runs.append(arena, r);
    std.mem.sort(Run, runs.items, {}, earlier);
    try save(arena, io, dir, .{ .automations = automations.items, .runs = runs.items });
}

const testing = std.testing;

test "the_samples_have_each_kind_and_are_put_back_without_more_of_them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    const made = try samples(a, "/w", 100 * DAY);
    // An emoji or not, a draft, a paused one; more than the sidebar shows.
    var seen: packed struct { emoji: bool = false, plain: bool = false, draft: bool = false, paused: bool = false, never: bool = false } = .{};
    for (made.automations) |x| {
        if (x.emoji != null) seen.emoji = true;
        if (x.emoji == null and x.draft == null) seen.plain = true;
        if (x.draft == true and !x.enabled) seen.draft = true;
        if (x.draft == null and !x.enabled) seen.paused = true;
        if (x.draft == null and x.last_run_at == null) seen.never = true;
        // Enabled ones run at a time, or when a session in the sample folder stops: GitHub is never read for them.
        if (x.enabled) try testing.expect(x.trigger.? == .schedule or x.trigger.? == .session);
    }
    try testing.expect(seen.emoji and seen.plain and seen.draft and seen.paused and seen.never);
    try testing.expect(made.automations.len > 5);
    // Runs with a reply, let pass, and run from a screen.
    var replies = false;
    var passed = false;
    var manual = false;
    for (made.runs) |r| {
        if (r.summary != null and r.finished_at != null) replies = true;
        if (r.skipped != null and r.@"error" != null) passed = true;
        if (r.event.kind == .manual) manual = true;
    }
    try testing.expect(replies and passed and manual);
    // Both ways a session stops, and a run on each.
    for ([_][]const u8{ "question", "ended" }) |state| {
        var starts = false;
        for (made.automations) |x| if (x.trigger) |tr| switch (tr) {
            .session => |s| if (std.mem.eql(u8, s.in_, "/w") and std.mem.eql(u8, sessionStateWord(s.state.?), state)) {
                starts = true;
            },
            else => {},
        };
        var ran = false;
        for (made.runs) |r| if (r.event.kind == .session and std.mem.eql(u8, r.event.state orelse "", state) and r.event.title != null) {
            ran = true;
        };
        try testing.expect(starts and ran);
    }

    var why: Why = .{};
    try putSampleReactions(a, io, t.path, "/w", &why);
    // One made while the mocks ran stays; the samples are not doubled.
    const store = try load(a, io, t.path);
    var mine = store.automations[0];
    mine.id = "a1";
    mine.name = "mine";
    var list: std.ArrayList(Automation) = .empty;
    try list.appendSlice(a, store.automations);
    try list.append(a, mine);
    try save(a, io, t.path, .{ .automations = list.items, .runs = store.runs });
    try putSampleReactions(a, io, t.path, "/w", &why);
    const after = try load(a, io, t.path);
    try testing.expectEqual(made.automations.len + 1, after.automations.len);
    try testing.expectEqualStrings("a1", after.automations[after.automations.len - 1].id);
    try testing.expectEqual(made.runs.len, after.runs.len);
    for (after.runs[0 .. after.runs.len - 1], after.runs[1..]) |x, y| try testing.expect(x.at <= y.at);
}
