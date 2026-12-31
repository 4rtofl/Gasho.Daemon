// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of answering, scheduled messages and stopped sessions (daemon/busy/tests.rs's "answering" part), with fake
//! terminals that behave as Claude Code does. Stopping is stopping_test.zig's.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const config = @import("../core/config.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const state = @import("state.zig");
const terminal = @import("terminal.zig");
const screen_read = @import("../visual/screen_read.zig");
const df = @import("dialog_fixtures.zig");
const transcript = @import("transcript.zig");
const Launched = @import("launched.zig").Launched;
const answering = @import("answering.zig");
const stopping = @import("stopping.zig");
const stopped = @import("stopped.zig");
const scheduled = @import("scheduled.zig");
const scheduled_run = @import("scheduled_run.zig");
const input = @import("input.zig");
const launch = @import("launch.zig");
const asleep = @import("asleep.zig");
const busy = @import("busy.zig");
const dialogs = @import("dialogs.zig");
const screen = @import("../visual/screen.zig");
const hooks = @import("../core/hooks.zig");
const util = @import("../base/util.zig");

const io = testing.io;
const gpa = testing.allocator;
pub const SID = "0f8fad5b-d9cb-469f-a165-70867728950e";
const QUESTION = "版の番号はどれにしますか？";

/// What a fake Claude Code does with a key and a paste, and what it shows.
pub const Fake = struct {
    ctx: *anyopaque,
    key: *const fn (*anyopaque, []const u8) void,
    paste: ?*const fn (*anyopaque, []const u8) void = null,
    /// Whether this call of keys fails, and the keys do not reach the pane.
    keys_fail: ?*const fn (*anyopaque, []const []const u8) bool = null,
    ansi: *const fn (*anyopaque, Allocator) anyerror![]const u8,
};

const Term = struct {
    fake: Fake,

    fn screenFn(ctx: *anyopaque, a: Allocator, _: []const u8, why: *Why) terminal.Error!terminal.Screen {
        const t: *Term = @ptrCast(@alignCast(ctx));
        const text = t.fake.ansi(t.fake.ctx, a) catch return why.fail(a, "no screen", .{});
        return screen_read.readScreen(a, text);
    }
    fn keysFn(ctx: *anyopaque, a: Allocator, _: []const u8, list: []const []const u8, why: *Why) terminal.Error!void {
        const t: *Term = @ptrCast(@alignCast(ctx));
        if (t.fake.keys_fail) |f| if (f(t.fake.ctx, list)) return why.fail(a, "the pane did not answer", .{});
        for (list) |k| t.fake.key(t.fake.ctx, k);
    }
    fn startFn(_: *anyopaque, a: Allocator, _: terminal.TerminalStart, why: *Why) terminal.Error!i64 {
        return why.fail(a, "not in this test", .{});
    }
    fn pasteFn(ctx: *anyopaque, _: Allocator, _: []const u8, text: []const u8, _: *Why) terminal.Error!void {
        const t: *Term = @ptrCast(@alignCast(ctx));
        if (t.fake.paste) |f| f(t.fake.ctx, text);
    }
    fn killFn(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!void {}
    fn liveFn(_: *anyopaque, _: Allocator) terminal.Error![]const terminal.Named {
        return &.{};
    }
    fn helloFn(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!?terminal.HostHello {
        return null;
    }
    fn zellijFn(_: *anyopaque, _: Allocator) terminal.Error![]const []const u8 {
        return &.{};
    }
    fn useZellijFn(_: *anyopaque, _: []const u8) terminal.Error!void {}
    fn scopeFn(_: *anyopaque, _: Allocator, _: []const u8, c: []const []const u8) terminal.Error![]const []const u8 {
        return c;
    }

    const vtable: terminal.SessionTerminal.VTable = .{
        .start = startFn,
        .screen = screenFn,
        .keys = keysFn,
        .paste = pasteFn,
        .kill = killFn,
        .live = liveFn,
        .hello = helloFn,
        .zellijSessions = zellijFn,
        .useZellij = useZellijFn,
        .inOwnScope = scopeFn,
    };

    fn interface(t: *Term) terminal.SessionTerminal {
        return .{ .context = t, .vtable = &vtable };
    }
};

/// A daemon with one session Gasho started (SID), whose Claude Code (this process's pid) says `status`.
pub const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    d: *Daemon,
    c: *state.Central,
    term: Term,
    l: *Launched,

    pub fn init(f: *Fixture, fake: Fake, status: []const u8) !void {
        f.arena = .init(gpa);
        f.tmp = try .init(io, gpa, "gasho-answer-");
        const a = f.arena.allocator();
        const dir = f.tmp.path;
        const P = struct {
            fn of(al: Allocator, d: []const u8, name: []const u8) ![]const u8 {
                return std.fmt.allocPrint(al, "{s}/{s}", .{ d, name });
            }
        };
        const cfg: config.DaemonConfig = .{
            .hub_url = "ws://127.0.0.1:1",
            .server = null,
            .machine_id = "m",
            .token = "t",
            .hook_port = 0,
            .hook_secret = null,
            .claude_dir = try P.of(a, dir, "claude"),
            .claude_bin = "/bin/false",
            .codex_bin = "/nonexistent/codex",
            .agy_bin = "/nonexistent/agy",
            .qwen_bin = "/nonexistent/qwen",
            .codex_acp_bin = "/nonexistent/codex-acp",
            .agy_hooks_file = try P.of(a, dir, "agy-hooks.json"),
            .agy_home = try P.of(a, dir, "agy-home"),
            .codex_home = null,
            .accounts_dir = null,
            .automations_dir = null,
            .reactions_dir = try P.of(a, dir, "reactions"),
            .poll_interval_ms = 60_000,
            .state_dir = dir,
            .plugin_data_dir = try P.of(a, dir, "plugin-data"),
            .plugin_cache_dir = try P.of(a, dir, "plugin-cache"),
            .run_plugins = false,
            .gh_bin = "gh",
            .attachments_dir = try P.of(a, dir, "attachments"),
            .claude_tmp_dir = try P.of(a, dir, "claude-tmp"),
            .hibernate_after_ms = null,
            .mock_home = null,
        };
        f.d = try Daemon.create(gpa, io, cfg);
        f.c = try state.Central.create(f.d);
        f.d.session.central = f.c;
        f.d.hub.gained = null;
        f.term = .{ .fake = fake };
        f.l = try Launched.create(f.c, f.term.interface(), "gasho-terminal-host");
        const pid = std.c.getpid();
        const sessions_dir = try P.of(a, dir, "claude/sessions");
        try fs.makeDirs(io, sessions_dir, 0o700);
        try f.setStatus(status);
        {
            f.l.lock();
            defer f.l.unlock();
            try f.l.managed.add(.init(SID, "gasho-t-0000", pid, dir, "テスト"));
        }
        var info = state.newSession(.{ .session_id = SID, .cwd = dir });
        info.status = std.meta.stringToEnum(protocol.SessionStatus, status).?;
        try f.track(info);
    }

    pub fn setStatus(f: *Fixture, status: []const u8) !void {
        const a = f.arena.allocator();
        const file = try std.fmt.allocPrint(a, "{s}/claude/sessions/{d}.json", .{ f.tmp.path, std.c.getpid() });
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = try std.fmt.allocPrint(a, "{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"{s}\"}}", .{ std.c.getpid(), SID, status }) });
    }

    pub fn track(f: *Fixture, info: protocol.SessionInfo) !void {
        f.c.mutex.lockUncancelable(io);
        defer f.c.mutex.unlock(io);
        if (f.c.tracked.get(info.session_id)) |kept| return kept.set(info);
        const entry = try gpa.create(state.Tracked);
        entry.* = .{ .arena = .init(gpa), .info = undefined };
        try entry.set(info);
        try f.c.tracked.put(gpa, try gpa.dupe(u8, info.session_id), entry);
    }

    pub fn deinit(f: *Fixture) void {
        f.d.tasks.cancel(io);
        f.l.destroy();
        f.d.destroy();
        f.tmp.deinit();
        f.arena.deinit();
    }

    pub fn a_(f: *Fixture) Allocator {
        return f.arena.allocator();
    }

    pub fn shown(f: *Fixture) !protocol.SessionInfo {
        return (try f.c.info(f.a_(), SID)).?;
    }

    pub fn requests(f: *Fixture) !?[]const protocol.PermissionRequestInfo {
        const list = try f.a_().alloc(protocol.SessionInfo, 1);
        list[0] = try f.shown();
        answering.withPermissionRequests(f.l, f.a_(), list);
        return list[0].permission_requests;
    }

    pub fn waiting(f: *Fixture) ![]const @import("managed.zig").QueuedInput {
        f.l.lock();
        defer f.l.unlock();
        return f.l.managed.waiting(f.a_(), SID);
    }

    pub fn askQuestion(f: *Fixture) !void {
        var meta: std.heap.ArenaAllocator = .init(gpa);
        defer meta.deinit();
        const tool_input = try json.parse(meta.allocator(),
            \\{"questions":[{"question":"版の番号はどれにしますか？","header":"版の番号","options":[{"label":"PR #9 を 0.11.0 で出す (Recommended)"},{"label":"PR #8 を先に待つ"}],"multiSelect":false}]}
        );
        const b = &f.c.busy;
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        const x = try b.askedOfTest(SID);
        x.question = try (transcript.Question{ .tool_use_id = "toolu_1", .input = tool_input, .at = 5 }).clone(x.transcript_arena.allocator());
    }
};

// ---- Claude Code with its question open ----

pub const Asking = struct {
    question: bool = true,
    keys: std.ArrayList([]const u8) = .empty,
    no_question_on_screen: bool = false,
    v339: bool = false,
    v353: bool = false,
    box_text: std.ArrayList(u8) = .empty,
    submitted: std.ArrayList([]const u8) = .empty,

    fn key(ctx: *anyopaque, k: []const u8) void {
        const s: *Asking = @ptrCast(@alignCast(ctx));
        s.keys.append(gpa, k) catch {};
        if (s.question) {
            if (std.mem.eql(u8, k, "Esc")) s.question = false;
            return;
        }
        if (std.mem.eql(u8, k, "Enter") and s.box_text.items.len > 0) {
            s.submitted.append(gpa, gpa.dupe(u8, s.box_text.items) catch return) catch {};
            s.box_text.clearRetainingCapacity();
        } else if (std.mem.eql(u8, k, "Ctrl u")) {
            const keep = if (std.mem.findScalarLast(u8, s.box_text.items, '\n')) |i| i + 1 else 0;
            s.box_text.shrinkRetainingCapacity(keep);
        }
    }

    fn paste(ctx: *anyopaque, text: []const u8) void {
        const s: *Asking = @ptrCast(@alignCast(ctx));
        if (!s.question) s.box_text.appendSlice(gpa, text) catch {};
    }

    fn ansi(ctx: *anyopaque, a: Allocator) anyerror![]const u8 {
        const s: *Asking = @ptrCast(@alignCast(ctx));
        const rule = df.rule;
        var lines: std.ArrayList([]const u8) = .empty;
        try lines.appendSlice(a, &.{ " ▐▛███▛█   Claude Code v2.1.325", "❯ 版の番号を決めて", "● どちらの版にしますか？" });
        if (s.question and s.v353) {
            try lines.appendSlice(a, &.{ rule, "  Ask  No.51 区分の版   No.53 掃除対象", "   No.10/39 集約   No.62 日程   Submit", "", "  │ " ++ QUESTION, "  ❯ 1. PR #9 を 0.11.0 で出す (Recommended)", "       今の版で出す", "    2. PR #8 を先に待つ", "       先の PR を待つ", "    3. Type something else", "", "  enter to select · esc to cancel", "──────────── ダストセンサー要求仕様書（EPA AQI） ─" });
        } else if (s.question and s.v339) {
            try lines.appendSlice(a, &.{ rule, "  Ask · 版の番号", "  " ++ QUESTION, "  ❯ 1. PR #9 を 0.11.0 で出す (Recommended)", "    2. PR #8 を先に待つ", "    3. Type something else", "  Enter to select · Esc to cancel", rule });
        } else if (s.question and s.no_question_on_screen) {
            try lines.appendSlice(a, &.{ rule, " Bash command", "", "   npm test", "", " Do you want to proceed?", " ❯ 1. Yes", "   2. No, and tell Claude what to do differently", "", " Esc to cancel · Tab to amend", "" });
        } else if (s.question) {
            try lines.appendSlice(a, &.{ rule, " ☐ 版の番号", "", "│ " ++ QUESTION, "", "❯ 1. PR #9 を 0.11.0 で出す (Recommended)", "  2. PR #8 を先に待つ", "  3. Type something.", rule, "  4. Chat about this", "", "Enter to select · ↑/↓ to navigate · Esc to cancel", "" });
        } else {
            try lines.appendSlice(a, &.{ "● User declined to answer questions", rule });
            if (s.box_text.items.len == 0) {
                try lines.append(a, "❯ \x1b[2m前の指示をもう一度\x1b[22m");
            } else {
                var it = std.mem.splitScalar(u8, s.box_text.items, '\n');
                var i: usize = 0;
                while (it.next()) |l| : (i += 1) {
                    try lines.append(a, try std.fmt.allocPrint(a, "{s}{s}", .{ if (i == 0) "❯ " else "  ", l }));
                }
            }
            try lines.appendSlice(a, &.{ rule, "  ⏵⏵ auto mode on (shift+tab to cycle)", "" });
        }
        return std.mem.join(a, "\n", lines.items);
    }

    pub fn fake(s: *Asking) Fake {
        return .{ .ctx = s, .key = key, .paste = paste, .ansi = ansi };
    }

    pub fn deinit(s: *Asking) void {
        s.keys.deinit(gpa);
        s.box_text.deinit(gpa);
        for (s.submitted.items) |x| gpa.free(x);
        s.submitted.deinit(gpa);
    }
};

fn answer(f: *Fixture, id: []const u8, decision: protocol.PermissionDecision, answers: ?[]const protocol.QuestionAnswer, message: ?[]const u8) !protocol.CommandResult {
    return answering.answerPermission(f.l, f.a_(), "r1", SID, id, decision, answers, null, message);
}

fn picked(comptime k: i64) []const protocol.QuestionAnswer {
    return &.{.{ .picked = &.{k} }};
}

fn errorOf(r: protocol.CommandResult) []const u8 {
    return r.@"error" orelse "";
}

fn sameJson(a: Allocator, want: []const u8, got: json.Value) !void {
    if (json.Value.eql(try json.parse(a, want), got)) return;
    std.debug.print("want {s}\ngot  {s}\n", .{ want, try json.stringifyAlloc(a, got) });
    return error.TestExpectedEqual;
}

fn has(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) == null) {
        std.debug.print("\"{s}\" does not have \"{s}\"\n", .{ text, part });
        return error.TestExpectedContains;
    }
}

fn keysAre(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn clearAsked(f: *Fixture) void {
    const b = &f.c.busy;
    b.mutex.lockUncancelable(io);
    defer b.mutex.unlock(io);
    var it = b.asked.iterator();
    while (it.next()) |e| {
        e.value_ptr.*.question = null;
        e.value_ptr.*.open_calls = null;
        e.value_ptr.*.question_shown = null;
    }
}

/// A hook that waits for its answer, and the connection's end of it.
const Held = struct {
    hold: hooks.Hold,
    ended: bool = false,

    fn of(f: *Fixture, tool: []const u8, tool_input: []const u8) !Held {
        const a = f.a_();
        const payload = try json.parse(a, try std.fmt.allocPrint(a, "{{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"{s}\",\"tool_name\":\"{s}\",\"tool_input\":{s}}}", .{ SID, tool, tool_input }));
        return .{ .hold = f.c.busy.holdHook(f.c, a, "PermissionRequest", payload).? };
    }

    fn answered(h: *const Held) bool {
        return h.hold.reply.event.isSet();
    }

    fn body(h: *const Held, a: Allocator) !?json.Value {
        try testing.expect(h.answered());
        const text = h.hold.reply.body orelse return null;
        return try json.parse(a, try a.dupe(u8, text));
    }

    fn end(h: *Held, gave_up: bool) void {
        if (h.ended) return;
        h.ended = true;
        const r = h.hold.reply;
        r.abandoned.store(true, .release);
        if (r.refs.fetchSub(1, .acq_rel) == 1) {
            if (r.body) |b| r.gpa.free(b);
            r.gpa.destroy(r);
        }
        if (h.hold.done) |d| d.call(d.ctx, io, gave_up);
    }

    /// The connection closed before the answer (Claude Code gave up on it).
    fn gaveUp(h: *Held) void {
        h.end(true);
    }

    /// The same for a question of a session Gasho started. busy.zig's hookDone asks write_side.has, which is not
    /// wired to the launched sessions yet, so what it does for one of them is done here.
    fn expire(h: *Held, f: *Fixture, id: []const u8) !void {
        h.hold.reply.abandoned.store(true, .release);
        {
            const b = &f.c.busy;
            b.mutex.lockUncancelable(io);
            defer b.mutex.unlock(io);
            try testing.expect((try b.permissions.dropped(io, f.a_(), id)).?.expired);
        }
        h.end(false);
    }

    fn close(h: *Held) void {
        h.end(false);
    }
};

const QUESTION_INPUT =
    \\{"questions":[{"question":"版の番号はどれにしますか？","header":"版の番号","options":[{"label":"PR #9 を 0.11.0 で出す (Recommended)"},{"label":"PR #8 を先に待つ"}],"multiSelect":false}]}
;

fn holdsNothing(f: *Fixture) !bool {
    const b = &f.c.busy;
    b.mutex.lockUncancelable(io);
    defer b.mutex.unlock(io);
    return try b.permissions.of(f.a_(), SID) == null;
}

fn settleRequests(f: *Fixture) void {
    const b = &f.c.busy;
    b.mutex.lockUncancelable(io);
    defer b.mutex.unlock(io);
    _ = b.permissions.settleSession(io, SID);
}

/// The fixture of a fake Claude Code with its question open, which the transcript has.
fn asking(f: *Fixture, c: *Asking) !void {
    try f.init(c.fake(), "waiting");
    errdefer f.deinit();
    try f.askQuestion();
}

test "a question without a hook is shown while the session waits only for a session started from gasho" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try asking(&f, &c);
    defer f.deinit();
    const r = (try f.requests()).?[0];
    try testing.expectEqualStrings("question:toolu_1", r.id);
    try testing.expectEqual(true, r.answer_as_message);
    try testing.expectEqualStrings("版の番号", r.questions.?[0].header.?);
    var info = try f.shown();
    info.status = .idle;
    try f.track(info);
    try testing.expectEqual(null, try f.requests());
    info.status = .waiting;
    try f.track(info);
    {
        f.l.lock();
        defer f.l.unlock();
        f.l.managed.remove(SID);
    }
    try testing.expectEqual(null, try f.requests());
}

test "answering closes the dialog with esc then sends the answers as one message once the session is idle" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try asking(&f, &c);
    defer f.deinit();
    const r = try answer(&f, "question:toolu_1", .allow, picked(0), null);
    try testing.expect(r.ok);
    try testing.expectEqual(true, r.queued);
    try keysAre(&.{"Esc"}, c.keys.items);
    try testing.expect(!c.question);
    try f.setStatus("idle");
    // It waits for Claude Code to settle after the Esc, as after a stop.
    try testing.expectEqual(null, try input.flushInput(f.l, f.a_(), SID));
    try testing.expectEqual(@as(usize, 0), c.submitted.items.len);
    {
        f.l.lock();
        defer f.l.unlock();
        _ = f.l.settle_until.remove(f.l.gpa, SID);
    }
    _ = try input.flushInput(f.l, f.a_(), SID);
    try keysAre(&.{"さきほどの質問への答えです（Gasho から答えたため、質問の画面は閉じました）。\n- 「版の番号はどれにしますか？」→ PR #9 を 0.11.0 で出す (Recommended)"}, c.submitted.items);
}

test "declining only closes the dialog a wrong answer another question or a screen without it presses nothing" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try asking(&f, &c);
    defer f.deinit();
    try has(errorOf(try answer(&f, "question:toolu_1", .allow, &.{}, null)), "すべての質問に答えて");
    try has(errorOf(try answer(&f, "question:toolu_0", .allow, picked(0), null)), "すでに答えられて");
    // The status says waiting, but the dialog on the screen is not the question.
    c.no_question_on_screen = true;
    try has(errorOf(try answer(&f, "question:toolu_1", .allow, picked(1), null)), "この質問は Gasho から答えられません。ターミナルか公式アプリで");
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    c.no_question_on_screen = false;
    // 2.1.339 draws the question without "Chat about this".
    c.v339 = true;
    const r = try answer(&f, "question:toolu_1", .deny, null, null);
    try testing.expect(r.ok);
    try testing.expectEqual(null, r.queued);
    try keysAre(&.{"Esc"}, c.keys.items);
    try testing.expectEqual(@as(usize, 0), (try f.waiting()).len);
}

test "a question whose hook expired is answered on its dialog in the terminal" {
    var c: Asking = .{ .v339 = true };
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    var first = try Held.of(&f, "AskUserQuestion", QUESTION_INPUT);
    defer first.close();
    var id = (try f.requests()).?[0].id;
    try first.expire(&f, id);
    var r = (try f.requests()).?[0];
    try testing.expectEqualStrings(id, r.id);
    try testing.expectEqual(true, r.answer_as_message);
    try testing.expectEqual(@as(usize, 1), r.questions.?.len);

    // Its dialog is not on the screen: it is the terminal's only from then on.
    c.no_question_on_screen = true;
    c.v339 = false;
    try has(errorOf(try answer(&f, id, .allow, picked(1), null)), "ターミナルで答えてください");
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    r = (try f.requests()).?[0];
    try testing.expectEqual(null, r.answer_as_message);
    try testing.expectEqual(protocol.QuestionUnanswerable.expired, r.unanswerable.?);
    try has(errorOf(try answer(&f, id, .deny, null, null)), "Gasho から答えられなくなりました");

    // Again, with the dialog on the screen.
    settleRequests(&f);
    c.no_question_on_screen = false;
    c.v339 = true;
    var second = try Held.of(&f, "AskUserQuestion", QUESTION_INPUT);
    defer second.close();
    id = (try f.requests()).?[0].id;
    try second.expire(&f, id);
    const done = try answer(&f, id, .allow, picked(1), null);
    try testing.expect(done.ok);
    try testing.expectEqual(true, done.queued);
    try keysAre(&.{"Esc"}, c.keys.items);
    try testing.expectEqual(@as(usize, 1), (try f.waiting()).len);
    try testing.expect(try holdsNothing(&f));
}

test "a question whose hook expired is answered on the dialog of 2 1 353 in the terminal" {
    var c: Asking = .{ .v353 = true };
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    var hold = try Held.of(&f, "AskUserQuestion", QUESTION_INPUT);
    defer hold.close();
    const id = (try f.requests()).?[0].id;
    try hold.expire(&f, id);
    const shown = (try f.requests()).?[0];
    try testing.expectEqual(true, shown.answer_as_message);
    try testing.expectEqual(null, shown.unanswerable);
    const r = try answer(&f, id, .allow, picked(1), null);
    try testing.expectEqual(null, r.@"error");
    try testing.expect(r.ok);
    try testing.expectEqual(true, r.queued);
    try keysAre(&.{"Esc"}, c.keys.items);
    try testing.expectEqual(@as(usize, 1), (try f.waiting()).len);
    try testing.expect(try holdsNothing(&f));
    if (try f.requests()) |list| for (list) |x| try testing.expectEqual(null, x.unanswerable);
}

test "a question on the screen that no hook brought is shown as undelivered" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    try testing.expectEqual(null, try f.requests());
    const text = try Asking.ansi(&c, f.a_());
    try busy.Busy.noteDialog(f.c, SID, null, try screen.questionDialog(f.a_(), text));
    const r = (try f.requests()).?[0];
    try testing.expectEqual(protocol.QuestionUnanswerable.undelivered, r.unanswerable.?);
    try testing.expectEqualStrings(QUESTION, r.summary.?);
    try testing.expectEqual(null, r.answer_as_message);
    try has(errorOf(try answer(&f, r.id, .allow, picked(1), null)), "Gasho から答えられなくなりました");
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    // The session stops waiting: it was answered in the terminal.
    var info = try f.shown();
    info.status = .busy;
    try f.track(info);
    try testing.expectEqual(null, try f.requests());
    // The terminal's name goes with the session, for `gasho-daemon attach`.
    try testing.expectEqual(null, (try f.shown()).terminal);
    const list = try f.a_().alloc(protocol.SessionInfo, 1);
    list[0] = try f.shown();
    try testing.expectEqualStrings("gasho-t-0000", launch.view(f.l, f.a_(), list)[0].terminal.?);
}

test "a question a session was hibernated with is answered as a message kept for when it is back" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try asking(&f, &c);
    defer f.deinit();
    {
        f.l.lock();
        defer f.l.unlock();
        f.l.managed.getPtr(SID).?.hibernated = .{};
    }
    f.l.asleep.host = .{ .ctx = &NeverStarts.ctx, .vtable = &NeverStarts.vtable };
    try testing.expect(try f.requests() != null);
    const r = try answer(&f, "question:toolu_1", .allow, picked(1), null);
    try testing.expectEqual(true, r.queued);
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    {
        f.l.lock();
        defer f.l.unlock();
        try testing.expectEqualStrings("toolu_1", f.l.managed.getPtr(SID).?.hibernated.?.answered_question.?);
    }
    try has((try f.waiting())[0].text, "再開してから送っています");
    try testing.expectEqual(null, try f.requests());
    // Saved with the session, as TS writes it.
    const saved = try json.parse(f.a_(), try fs.readFile(f.a_(), io, try std.fmt.allocPrint(f.a_(), "{s}/managed.json", .{f.tmp.path})));
    const h = saved.array.items[0].get("hibernated").?;
    try testing.expectEqualStrings("toolu_1", json.Value.asString(h.get("answeredQuestion")).?);
    try testing.expectEqualStrings("r1", json.Value.asString(h.get("inputs").?.array.items[0].get("id")).?);
}

test "a question held through the hook is shown from it and answered with the answers in the tools input" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    try testing.expectEqual(null, try f.requests());
    // Twice: the person's own HTTP hook brings the same question as the session's.
    var one = try Held.of(&f, "AskUserQuestion", QUESTION_INPUT);
    defer one.close();
    var two = try Held.of(&f, "AskUserQuestion", QUESTION_INPUT);
    defer two.close();
    const cards = (try f.requests()).?;
    try testing.expectEqual(@as(usize, 1), cards.len);
    try testing.expectEqualStrings("版の番号", cards[0].questions.?[0].header.?);
    const r = try answer(&f, cards[0].id, .allow, picked(1), null);
    try testing.expectEqual(null, r.@"error");
    for ([_]*Held{ &one, &two }) |h| {
        const body = (try h.body(f.a_())).?;
        const given = body.get("hookSpecificOutput").?.get("decision").?.get("updatedInput").?.get("answers").?;
        try testing.expectEqualStrings("PR #8 を先に待つ", json.Value.asString(given.get(QUESTION)).?);
    }
    try testing.expectEqual(null, try f.requests());
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
}

/// A host whose account is never chosen: the session stays as it was hibernated until the daemon ends.
const NeverStarts = struct {
    fn accountToStart(_: *anyopaque, _: Allocator, _: protocol.AgentKind, _: ?[]const u8, _: ?[]const u8, _: *Why) anyerror![]const u8 {
        try io.sleep(.fromSeconds(600), .awake);
        return error.Unreachable;
    }
    fn flush(_: *anyopaque) void {}
    const vtable: asleep.Host.VTable = blk: {
        var v: asleep.Host.VTable = undefined;
        v.accountToStart = accountToStart;
        v.flushWaitingInputs = flush;
        break :blk v;
    };
    var ctx: u8 = 0;
};

fn control(f: *Fixture, id: ?[]const u8, answers: ?[]const []const u8) !json.Value {
    return answering.answerFromControl(f.l, f.a_(), "r", SID, id, answers);
}

fn okOf(v: json.Value) bool {
    return json.Value.asBool(v.get("ok")) orelse false;
}

test "session answer reads claudes question and answers each by an options name or in words" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    const questions =
        \\[{"question":"どの案？","header":"案","options":[{"label":"A 案","description":"速い"},{"label":"B 案"}]},{"question":"いつ出す？","header":"時期","options":[{"label":"今日"},{"label":"明日"}]}]
    ;
    var hold = try Held.of(&f, "AskUserQuestion", "{\"questions\":" ++ questions ++ "}");
    defer hold.close();
    const read = try control(&f, null, null);
    try testing.expect(okOf(read));
    try sameJson(f.a_(), questions, read.get("questions").?);
    const id = json.Value.asString(read.get("id")).?;

    // Not all of them answered, or another question asked meanwhile: nothing is answered.
    try testing.expect(!okOf(try control(&f, null, &.{"A 案"})));
    try testing.expect(!okOf(try control(&f, null, &.{ "A 案", "" })));
    try testing.expect(!okOf(try control(&f, "another", &.{ "A 案", "今日" })));
    try testing.expectEqualStrings(id, (try f.requests()).?[0].id);

    const r = try control(&f, id, &.{ "B 案", "来週の月曜" });
    try testing.expect(okOf(r));
    try testing.expectEqualStrings(id, json.Value.asString(r.get("id")).?);
    const decision = (try hold.body(f.a_())).?.get("hookSpecificOutput").?.get("decision").?;
    try testing.expectEqualStrings("allow", json.Value.asString(decision.get("behavior")).?);
    const given = decision.get("updatedInput").?.get("answers").?;
    try testing.expectEqualStrings("B 案", json.Value.asString(given.get("どの案？")).?);
    try testing.expectEqualStrings("来週の月曜", json.Value.asString(given.get("いつ出す？")).?);
    // Answered: it asks nothing now.
    try testing.expect(!okOf(try control(&f, null, &.{ "A 案", "今日" })));
}

test "session answer answers a question that only the transcript has as the next message" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try asking(&f, &c);
    defer f.deinit();
    try testing.expectEqualStrings("question:toolu_1", json.Value.asString((try control(&f, null, null)).get("id")).?);
    try testing.expect(okOf(try control(&f, null, &.{"PR #8 を先に待つ"})));
    try testing.expectEqualStrings("Esc", c.keys.items[0]);
}

test "session answer answers neither a permission nor a plan" {
    var c: Dialog = .{ .cursor = 0 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    try testing.expect(!okOf(try control(&f, null, null)));
    try testing.expect(!okOf(try control(&f, null, &.{"Yes"})));
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    var bash = try Held.of(&f, "Bash", "{\"command\":\"rm -rf x\"}");
    defer bash.close();
    try testing.expect(!okOf(try control(&f, null, &.{"Yes"})));
    try testing.expect(!bash.answered());
    var plan = try Held.of(&f, "ExitPlanMode", "{\"plan\":\"# 計画\"}");
    defer plan.close();
    try testing.expect(!okOf(try control(&f, null, &.{"Yes"})));
    try testing.expect(!plan.answered());
    try testing.expectEqual(@as(usize, 2), (try f.requests()).?.len);
    // One Gasho did not start.
    {
        f.l.lock();
        defer f.l.unlock();
        f.l.managed.remove(SID);
    }
    try testing.expect(!okOf(try control(&f, null, null)));
}

/// What `gasho-daemon session list --json` says the session waits for.
fn listedAsks(f: *Fixture) !json.Value {
    const list = try answering.listedAsks(f.a_(), try answering.requestsOf(f.l, f.a_(), SID), &.{}) orelse return .null;
    return .{ .array = .fromOwnedSlice(try f.a_().dupe(json.Value, list)) };
}

test "session list has claudes question while the session waits on it" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try asking(&f, &c);
    defer f.deinit();
    const asks =
        \\[{"kind":"question","summary":"版の番号はどれにしますか？","questions":[{"question":"版の番号はどれにしますか？","header":"版の番号","options":[{"label":"PR #9 を 0.11.0 で出す (Recommended)"},{"label":"PR #8 を先に待つ"}]}]}]
    ;
    try sameJson(f.a_(), asks, try listedAsks(&f));

    // Held through the hook.
    clearAsked(&f);
    var hold = try Held.of(&f, "AskUserQuestion", QUESTION_INPUT);
    defer hold.close();
    try sameJson(f.a_(), asks, try listedAsks(&f));

    // On the screen only: its options are not known.
    settleRequests(&f);
    {
        const b = &f.c.busy;
        b.mutex.lockUncancelable(io);
        defer b.mutex.unlock(io);
        (try b.askedOfTest(SID)).question_shown = .{ .question = "どの案？", .since = 5 };
    }
    defer clearAsked(&f);
    try sameJson(f.a_(), "[{\"kind\":\"question\",\"summary\":\"どの案？\"}]", try listedAsks(&f));
}

test "session list has a permission and a plan apart from a question with what each is for" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    var bash = try Held.of(&f, "Bash", "{\"command\":\"rm -rf x\"}");
    defer bash.close();
    var plan = try Held.of(&f, "ExitPlanMode", "{\"plan\":\"# 版を上げる\\n\\n1. 直す\"}");
    defer plan.close();
    try sameJson(f.a_(),
        \\[{"kind":"permission","summary":"rm -rf x","toolName":"Bash"},{"kind":"plan","summary":"版を上げる","toolName":"ExitPlanMode"}]
    , try listedAsks(&f));
}

// ---- a permission dialog without a hook (permission-dialog.test.ts) ----

const Dialog = struct {
    cursor: usize,
    command: []const u8 = df.FIRST,
    open: bool = true,
    keys: std.ArrayList([]const u8) = .empty,
    answered: ?[]const u8 = null,
    /// The command its dialog asks about once a key is pressed.
    after_key: ?[]const u8 = null,
    not_a_dialog: bool = false,

    fn key(ctx: *anyopaque, k: []const u8) void {
        const s: *Dialog = @ptrCast(@alignCast(ctx));
        s.keys.append(gpa, k) catch {};
        if (!s.open) return;
        if (std.mem.eql(u8, k, "Up")) {
            s.cursor -|= 1;
        } else if (std.mem.eql(u8, k, "Down")) {
            s.cursor = @min(s.cursor + 1, 3);
        } else if (std.mem.eql(u8, k, "Enter")) {
            s.answered = ([_][]const u8{ "yes", "always", "auto", "no" })[s.cursor];
            s.open = false;
        } else if (std.mem.eql(u8, k, "Esc")) {
            s.answered = "no";
            s.open = false;
        }
        if (s.after_key) |c| s.command = c;
    }

    fn ansi(ctx: *anyopaque, a: Allocator) anyerror![]const u8 {
        const s: *Dialog = @ptrCast(@alignCast(ctx));
        if (s.open) {
            const d = try df.dialog(a, s.cursor, s.command);
            return if (s.not_a_dialog) try std.mem.replaceOwned(u8, a, d, "1. Yes", "1. Opus") else d;
        }
        return std.mem.join(a, "\n", &.{ " ▐▛███▛█   Claude Code v2.1.326", df.rule, "❯ ", df.rule, "  ⏵⏵ auto mode on", "" });
    }

    fn fake(s: *Dialog) Fake {
        return .{ .ctx = s, .key = key, .ansi = ansi };
    }
};

fn dialogSetup(f: *Fixture, c: *Dialog) !void {
    try f.init(c.fake(), "waiting");
    errdefer f.deinit();
    var info = try f.shown();
    info.waiting_for = "permission prompt";
    try f.track(info);
    const b = &f.c.busy;
    b.mutex.lockUncancelable(io);
    defer b.mutex.unlock(io);
    const x = try b.askedOfTest(SID);
    const al = x.transcript_arena.allocator();
    const calls = try al.alloc(transcript.OpenCall, 2);
    for (calls, [_][]const u8{ df.FIRST, df.SECOND }, [_][]const u8{ "toolu_3", "toolu_4" }) |*o, command, id| {
        o.* = .{ .tool_use_id = id, .name = "Bash", .input = try json.parse(al, try std.fmt.allocPrint(al, "{{\"command\":\"{s}\"}}", .{command})), .at = 5 };
    }
    x.open_calls = calls;
}

fn noteDialogOf(f: *Fixture, command: ?[]const u8) !void {
    const shown = if (command) |x| try dialogs.permissionDialogText(f.a_(), try df.dialog(f.a_(), 0, x)) else null;
    try busy.Busy.noteDialog(f.c, SID, shown, null);
}

fn setWaitingFor(f: *Fixture, what: []const u8) !void {
    var info = try f.shown();
    info.waiting_for = what;
    try f.track(info);
}

test "the open call is shown while the session waits on a permission prompt only for a session started from gasho" {
    var c: Dialog = .{ .cursor = 0 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    const r = (try f.requests()).?[0];
    try testing.expectEqualStrings("dialog:toolu_3", r.id);
    try testing.expectEqualStrings("Bash", r.tool_name);
    try testing.expectEqual(null, r.always);
    // Once the screen has been read, the call its dialog is about.
    try noteDialogOf(&f, df.SECOND);
    try testing.expectEqualStrings("dialog:toolu_4", (try f.requests()).?[0].id);
    try setWaitingFor(&f, "input needed");
    try testing.expectEqual(null, try f.requests());
    try setWaitingFor(&f, "permission prompt");
    {
        f.l.lock();
        defer f.l.unlock();
        f.l.managed.remove(SID);
    }
    try testing.expectEqual(null, try f.requests());
}

test "a decision this version does not know allows as typescript does" {
    var c: Dialog = .{ .cursor = 1 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    const r = try answer(&f, "dialog:toolu_3", .unrecognized, null, null);
    try testing.expectEqual(null, r.@"error");
    try keysAre(&.{ "Up", "Enter" }, c.keys.items);
    try testing.expectEqualStrings("yes", c.answered.?);
}

test "allowing puts the cursor on yes and presses enter" {
    var c: Dialog = .{ .cursor = 2 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    const r = try answer(&f, "dialog:toolu_3", .allow, null, null);
    try testing.expectEqual(null, r.@"error");
    try testing.expectEqual(null, r.queued);
    try keysAre(&.{ "Up", "Up", "Enter" }, c.keys.items);
    try testing.expectEqualStrings("yes", c.answered.?);
}

test "denying presses esc and sends a message given as the next message other answers press nothing" {
    var c: Dialog = .{ .cursor = 0 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    try has(errorOf(try answer(&f, "dialog:toolu_3", .always, null, null)), "今後も許可することはできません");
    try has(errorOf(try answer(&f, "dialog:toolu_0", .allow, null, null)), "すでに答えられて");
    c.not_a_dialog = true;
    try has(errorOf(try answer(&f, "dialog:toolu_3", .allow, null, null)), "この確認は Gasho から答えられません。ターミナルか公式アプリで");
    c.not_a_dialog = false;
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    const r = try answer(&f, "dialog:toolu_3", .deny, null, "先にテストを書いて");
    try testing.expect(r.ok);
    try testing.expectEqual(true, r.queued);
    try keysAre(&.{"Esc"}, c.keys.items);
    try testing.expectEqualStrings("no", c.answered.?);
    try testing.expectEqual(@as(usize, 1), (try f.waiting()).len);
}

test "nothing is pressed while the dialog is about another call than the cards" {
    var c: Dialog = .{ .cursor = 2 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    // The card shows the second call (the screen was read while its dialog was open); the terminal asks about the first.
    try noteDialogOf(&f, df.SECOND);
    for ([_]protocol.PermissionDecision{ .allow, .deny }) |decision| {
        try has(errorOf(try answer(&f, "dialog:toolu_4", decision, null, null)), "この確認は Gasho から答えられません。");
    }
    try testing.expectEqual(@as(usize, 0), c.keys.items.len);
    // While the cursor moves, the first is answered in the terminal and the second's dialog opens: Enter is not pressed.
    try noteDialogOf(&f, null);
    c.after_key = df.SECOND;
    try has(errorOf(try answer(&f, "dialog:toolu_3", .allow, null, null)), "この確認は Gasho から答えられません。");
    try keysAre(&.{ "Up", "Up" }, c.keys.items);
    try testing.expectEqual(null, c.answered);
}

test "a plan approved for auto mode while fast mode is on goes on asking before each edit and says why" {
    var c: Dialog = .{ .cursor = 0 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    for ([_]bool{ false, true }) |fast| {
        var info = try f.shown();
        info.fast = fast;
        try f.track(info);
        var hold = try Held.of(&f, "ExitPlanMode", "{\"plan\":\"# Plan\\n\\n1. 直す\"}");
        defer hold.close();
        const r = try answering.answerPermission(f.l, f.a_(), "r1", SID, (try f.requests()).?[0].id, .allow, null, .auto, null);
        try testing.expect(r.ok);
        if (fast) try testing.expectEqualStrings(answering.PLAN_NOT_AUTO, r.warning.?) else try testing.expectEqual(null, r.warning);
        const decision = (try hold.body(f.a_())).?.get("hookSpecificOutput").?.get("decision").?;
        const mode = decision.get("updatedPermissions").?.array.items[0].get("mode");
        try testing.expectEqualStrings(if (fast) "default" else "auto", json.Value.asString(mode).?);
    }
}

test "a permission request held through the hook is answered with claude codes decision and let go when answered elsewhere" {
    var c: Dialog = .{ .cursor = 0 };
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try dialogSetup(&f, &c);
    defer f.deinit();
    const tool_input = "{\"command\":\"" ++ df.FIRST ++ "\"}";
    var first = try Held.of(&f, "Bash", tool_input);
    defer first.close();
    // The request held is shown instead of the one from the transcript.
    const cards = (try f.requests()).?;
    try testing.expectEqual(@as(usize, 1), cards.len);
    try testing.expect(!std.mem.startsWith(u8, cards[0].id, "dialog:"));
    try testing.expect((try answer(&f, cards[0].id, .allow, null, null)).ok);
    try sameJson(f.a_(),
        \\{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}
    , (try first.body(f.a_())).?);
    // Answered in the terminal: the call's PostToolUse lets go of it with no decision.
    var second = try Held.of(&f, "Bash", tool_input);
    defer second.close();
    f.c.busy.hookSeen(f.c, f.a_(), try json.parse(f.a_(), "{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"" ++ SID ++ "\",\"tool_name\":\"Bash\",\"tool_input\":" ++ tool_input ++ "}"));
    try testing.expectEqual(null, try second.body(f.a_()));
    // Claude Code gave up on it (the connection closed): it is dropped.
    var third = try Held.of(&f, "Bash", tool_input);
    defer third.close();
    try testing.expect(!try holdsNothing(&f));
    third.gaveUp();
    try testing.expect(try holdsNothing(&f));
    // The session's state: a request seen waiting and then not is let go of.
    var fourth = try Held.of(&f, "Bash", tool_input);
    defer fourth.close();
    _ = f.c.busy.sawStatus(f.c, SID, .waiting);
    try testing.expect(f.c.busy.sawStatus(f.c, SID, .busy));
    try testing.expectEqual(null, try fourth.body(f.a_()));
}

// 4rtofl/Gasho.Epic#1749: the reasons are in the source as they are said, one to a line.
test "every reason an answer is refused for is two sentences at most and does not call the terminal a device" {
    var lines = std.mem.splitScalar(u8, @embedFile("answering.zig"), '\n');
    while (lines.next()) |line| {
        if (std.mem.startsWith(u8, std.mem.trimStart(u8, line, " "), "//")) continue;
        try testing.expect(std.mem.find(u8, line, "端末") == null);
        try testing.expect(std.mem.count(u8, line, "。") <= 2);
    }
}

// ---- messages sent at a time ----

test "a scheduled message is typed into its session at its time as session send types one and nothing before" {
    var c: Asking = .{ .question = false };
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "idle");
    defer f.deinit();
    try scheduled_run.start(f.l);
    const r = try scheduled_run.scheduleCreate(f.l, f.a_(), SID, "続けて", util.nowMs() + 300);
    try testing.expectEqual(null, r.@"error");
    // Kept, it types nothing: no agent is asked anything until its time.
    try io.sleep(.fromMilliseconds(100), .awake);
    try testing.expectEqual(@as(usize, 0), c.submitted.items.len);
    try testing.expectEqual(@as(usize, 1), (try scheduled_run.scheduledMessages(f.l, f.a_())).len);
    // At its time it goes the way of `gasho-daemon session send`, and leaves the list.
    try until(&c, "続けて");
    try testing.expectEqual(@as(usize, 0), (try scheduled_run.scheduledMessages(f.l, f.a_())).len);
    try testing.expectEqual(@as(usize, 0), (try f.waiting()).len);
}

fn until(c: *Asking, text: []const u8) !void {
    const end = util.nowMs() + 10_000;
    while (!(c.submitted.items.len == 1 and std.mem.eql(u8, c.submitted.items[0], text))) {
        if (util.nowMs() > end) return error.TestTimedOut;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
}

test "a scheduled message whose time was changed is typed then and a cancelled one never" {
    var c: Asking = .{ .question = false };
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "idle");
    defer f.deinit();
    try scheduled_run.start(f.l);
    const a = f.a_();
    const now = util.nowMs();
    const moved = (try scheduled_run.scheduleCreate(f.l, a, SID, "あとで", now + 200)).scheduled_id.?;
    const cancelled = (try scheduled_run.scheduleCreate(f.l, a, SID, "取り消し", now + 200)).scheduled_id.?;
    try testing.expect((try scheduled_run.scheduleEdit(f.l, a, moved, now + 600)).ok);
    try testing.expect((try scheduled_run.scheduleCancel(f.l, a, cancelled)).ok);
    try io.sleep(.fromMilliseconds(400), .awake);
    try testing.expectEqual(@as(usize, 0), c.submitted.items.len);
    try until(&c, "あとで");
    try testing.expectEqual(@as(usize, 0), (try scheduled_run.scheduledMessages(f.l, a)).len);
}

/// The last list of scheduled messages sent since the last look (null if none was).
fn toldList(f: *Fixture) !?[]const u8 {
    const h = f.d.hub;
    h.mutex.lockUncancelable(io);
    defer h.mutex.unlock(io);
    var last: ?[]const u8 = null;
    for (h.out.items) |text| {
        defer gpa.free(text);
        if (std.mem.find(u8, text, "\"type\":\"scheduledMessages\"") != null) last = try f.a_().dupe(u8, text);
    }
    h.out.clearRetainingCapacity();
    return last;
}

fn toldHas(text: ?[]const u8, part: []const u8) !void {
    try testing.expect(std.mem.find(u8, text orelse return error.NothingSent, part) != null);
}

test "a screen makes, changes and cancels a message and is told the list at each change" {
    var c: Asking = .{ .question = false };
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "idle");
    defer f.deinit();
    f.d.hub.ready.store(true, .seq_cst);
    const a = f.a_();
    const past = try scheduled_run.scheduleCreate(f.l, a, SID, "続けて", util.nowMs() - 1);
    try testing.expectEqualStrings(scheduled.PAST, past.@"error".?);
    try testing.expect(!(try scheduled_run.scheduleCreate(f.l, a, "nope", "続けて", util.nowMs() + 60_000)).ok);

    const at = util.nowMs() + 60_000;
    const made = try scheduled_run.scheduleCreate(f.l, a, SID, "続けて", at);
    try testing.expect(made.ok);
    const id = made.scheduled_id.?;
    const list = try toldList(&f);
    try toldHas(list, id);
    try toldHas(list, "\"text\":\"続けて\"");
    try toldHas(list, "\"state\":\"waiting\"");
    try toldHas(list, try std.fmt.allocPrint(a, "\"sendAt\":{d}", .{at}));

    const earlier = try scheduled_run.scheduleEdit(f.l, a, id, util.nowMs() - 1);
    try testing.expectEqualStrings(scheduled.PAST, earlier.@"error".?);
    try testing.expect((try scheduled_run.scheduleEdit(f.l, a, id, at + 900_000)).ok);
    try toldHas(try toldList(&f), try std.fmt.allocPrint(a, "\"sendAt\":{d}", .{at + 900_000}));

    try testing.expect((try scheduled_run.scheduleCancel(f.l, a, id)).ok);
    try toldHas(try toldList(&f), "\"messages\":[]");
    const again = try scheduled_run.scheduleCancel(f.l, a, id);
    try testing.expectEqualStrings(scheduled.UNKNOWN, again.@"error".?);
    // The list did not change: it is not sent again.
    try scheduled_run.emitScheduled(f.l, a);
    try testing.expectEqual(null, try toldList(&f));
}

test "a message whose session is not there at its time fails with why and is kept after a restart" {
    var c: Asking = .{ .question = false };
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "idle");
    defer f.deinit();
    f.d.hub.ready.store(true, .seq_cst);
    const a = f.a_();
    try testing.expect((try scheduled_run.scheduleCreate(f.l, a, SID, "続けて", util.nowMs() + 100)).ok);
    {
        f.l.lock();
        defer f.l.unlock();
        f.l.managed.remove(SID);
    }
    try scheduled_run.start(f.l);
    const end = util.nowMs() + 10_000;
    var failed: []const u8 = "";
    while (std.mem.find(u8, failed, "\"state\":\"failed\"") == null) {
        if (util.nowMs() > end) return error.TestTimedOut;
        try io.sleep(.fromMilliseconds(20), .awake);
        if (try toldList(&f)) |t| failed = t;
    }
    try toldHas(failed, scheduled.NO_SESSION);

    // Started again, it lists it as it was, and says it once connected.
    f.d.tasks.cancel(io);
    f.l.destroy();
    f.l = try Launched.create(f.c, f.term.interface(), "gasho-terminal-host");
    scheduled_run.onReady(f.l);
    try scheduled_run.emitScheduled(f.l, a);
    try testing.expectEqualStrings(failed, (try toldList(&f)).?);
}

// ---- sessions that stopped ----

/// A screen that stays as it is.
const Keys = struct {
    keys: std.ArrayList([]const u8) = .empty,

    fn key(ctx: *anyopaque, k: []const u8) void {
        const s: *Keys = @ptrCast(@alignCast(ctx));
        s.keys.append(gpa, k) catch {};
    }
    fn ansi(_: *anyopaque, _: Allocator) anyerror![]const u8 {
        return "";
    }
    fn fake(s: *Keys) Fake {
        return .{ .ctx = s, .key = key, .ansi = ansi };
    }
};

const FakeAutomations = struct {
    ended: ?stopped.EndedTurn = null,
    asked: ?stopped.OpenQuestion = null,
    done: bool = false,
    arena: std.heap.ArenaAllocator,

    fn of(ctx: *anyopaque) *FakeAutomations {
        return @ptrCast(@alignCast(ctx));
    }
    fn onStop(_: *anyopaque, a: Allocator, _: protocol.AutomationSessionState) Allocator.Error![]const stopped.Watching {
        return a.dupe(stopped.Watching, &.{.{ .id = "auto1", .active_since = 0 }});
    }
    fn matches(_: *anyopaque, _: []const u8, _: stopped.Event) bool {
        return true;
    }
    fn excluded(_: *anyopaque, _: []const u8, _: []const u8) bool {
        return false;
    }
    fn doneFn(ctx: *anyopaque, _: []const u8, _: []const u8) bool {
        return of(ctx).done;
    }
    fn endedFn(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?stopped.EndedTurn {
        return of(ctx).ended;
    }
    fn allEnded(ctx: *anyopaque, a: Allocator) Allocator.Error![]const stopped.Ended {
        const t = of(ctx).ended orelse return &.{};
        return a.dupe(stopped.Ended, &.{.{ .session_id = SID, .turn = t }});
    }
    fn setEnded(ctx: *anyopaque, _: []const u8, t: ?stopped.EndedTurn) void {
        const s = of(ctx);
        const al = s.arena.allocator();
        s.ended = null;
        if (t) |x| {
            const ids = al.alloc([]const u8, x.automations.len) catch return;
            for (x.automations, ids) |id, *o| o.* = al.dupe(u8, id) catch return;
            s.ended = .{ .at = x.at, .automations = ids };
        }
    }
    fn askedFn(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?stopped.OpenQuestion {
        return of(ctx).asked;
    }
    fn setAsked(ctx: *anyopaque, _: []const u8, q: ?stopped.OpenQuestion) void {
        const s = of(ctx);
        const al = s.arena.allocator();
        s.asked = null;
        if (q) |x| s.asked = .{ .at = x.at, .text = al.dupe(u8, x.text) catch return, .request = if (x.request) |r| al.dupe(u8, r) catch return else null, .call = if (x.call) |r| al.dupe(u8, r) catch return else null };
    }
    const vtable: stopped.Automations.VTable = .{
        .onStop = onStop,
        .matches = matches,
        .excluded = excluded,
        .done = doneFn,
        .ended = endedFn,
        .allEnded = allEnded,
        .setEnded = setEnded,
        .asked = askedFn,
        .setAsked = setAsked,
    };
};

test "a turn that ended is noted once, listed until done with it, and forgotten when a turn starts" {
    var c: Keys = .{};
    defer c.keys.deinit(gpa);
    var f: Fixture = undefined;
    try f.init(c.fake(), "idle");
    defer f.deinit();
    var au: FakeAutomations = .{ .arena = .init(gpa) };
    defer au.arena.deinit();
    f.l.automations = .{ .ctx = &au, .vtable = &FakeAutomations.vtable };
    const a = f.a_();
    const payload = try json.parse(a, "{\"last_assistant_message\":\"できました\"}");
    stopped.noteEndedTurn(f.l, SID, payload);
    const first = au.ended.?.at;
    // The same turn's end brought again (the person's own hooks too).
    stopped.noteEndedTurn(f.l, SID, payload);
    try testing.expectEqual(first, au.ended.?.at);
    const now = @import("../base/util.zig").nowMs();
    const due = try stopped.stoppedSessions(f.l, a, now);
    try testing.expectEqual(@as(usize, 1), due.len);
    try testing.expectEqualStrings("ended", due[0].event.state);
    try testing.expect(try stopped.stillStopped(f.l, a, due[0].event));
    au.done = true;
    try testing.expectEqual(@as(usize, 0), (try stopped.stoppedSessions(f.l, a, now)).len);
    stopped.forgetStoppedTurn(f.l, SID);
    try testing.expectEqual(null, au.ended);
}

test "a question is an event of its own and stays one while it is the same question" {
    var c: Asking = .{};
    defer c.deinit();
    var f: Fixture = undefined;
    try f.init(c.fake(), "waiting");
    defer f.deinit();
    try f.askQuestion();
    var au: FakeAutomations = .{ .arena = .init(gpa) };
    defer au.arena.deinit();
    f.l.automations = .{ .ctx = &au, .vtable = &FakeAutomations.vtable };
    const a = f.a_();
    const due = try stopped.stoppedSessions(f.l, a, 1_000);
    try testing.expectEqual(@as(usize, 1), due.len);
    try testing.expectEqualStrings("question", due[0].event.state);
    try testing.expectEqualStrings(QUESTION, due[0].event.body);
    try testing.expectEqual(@as(i64, 5), due[0].event.at);
    try testing.expectEqualStrings("toolu_1", au.asked.?.call.?);
    try testing.expect(try stopped.stillStopped(f.l, a, due[0].event));
}

// The functions that only the daemon calls, so that they are compiled here.
comptime {
    _ = &scheduled_run.sendScheduled;
    _ = &scheduled_run.onReady;
}
