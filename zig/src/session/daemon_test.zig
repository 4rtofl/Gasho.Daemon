// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/conversation/tests.rs, pins.rs, sessions_sent.rs and busy/tests.rs that need a daemon. The daemon has no connection: what it sends stays in the Hub's queue, and is read from there. No refresh and
// no other background task of the sessions runs unless a test starts it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const config = @import("../core/config.zig");
const hubs = @import("../core/hub.zig");
const hooks = @import("../core/hooks.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const state = @import("state.zig");
const reading = @import("reading.zig");
const sessions = @import("sessions.zig");
const sessions_sent = @import("sessions_sent.zig");
const history = @import("history.zig");

const io = testing.io;
const gpa = testing.allocator;

// ---- the daemon of a test --------------------------------------------------------------------------------------------

pub const Options = struct {
    claude_bin: []const u8 = "/bin/false",
    /// A command of the test's own in place of the folder's `no-codex`.
    codex_bin: ?[]const u8 = null,
    agy_bin: []const u8 = "/nonexistent/gasho-test-agy",
    /// With it, the mock agents are on, and this is their folder.
    mock_home: ?[]const u8 = null,
};

/// A daemon whose Claude Code folder is `dir/claude`, connected to nothing, and what it sends.
pub const Test = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    dir: []const u8,
    d: *Daemon,
    c: *state.Central,
    /// What was taken from the Hub's queue and not looked at yet.
    inbox: std.ArrayList(json.Value) = .empty,

    pub fn init(t: *Test, o: Options) !void {
        t.arena = .init(gpa);
        t.tmp = try .init(io, gpa, "gasho-dt-");
        t.dir = t.tmp.path;
        t.inbox = .empty;
        try t.open(o);
    }

    /// Starts a daemon on the folder of `t`.
    pub fn open(t: *Test, o: Options) !void {
        const a = t.alloc();
        const dir = t.dir;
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
            .claude_bin = o.claude_bin,
            .codex_bin = o.codex_bin orelse try P.of(a, dir, "no-codex"),
            .agy_bin = o.agy_bin,
            .qwen_bin = "/nonexistent/gasho-test-qwen",
            .codex_acp_bin = "/nonexistent/gasho-test-codex-acp",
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
            .mock_home = o.mock_home,
        };
        t.d = try Daemon.create(gpa, io, cfg);
        errdefer t.d.destroy();
        t.c = try state.Central.create(t.d);
        t.d.session.central = t.c;
        t.d.hub.ready.store(true, .seq_cst);
        t.d.hub.gained = null;
    }

    /// Ends the daemon; the folder stays.
    pub fn close(t: *Test) void {
        t.c.stop();
        t.d.tasks.cancel(io);
        t.d.destroy();
    }

    pub fn deinit(t: *Test) void {
        t.close();
        t.tmp.deinit();
        t.arena.deinit();
    }

    pub fn alloc(t: *Test) Allocator {
        return t.arena.allocator();
    }

    pub fn path(t: *Test, comptime fmt: []const u8, args: anytype) ![]const u8 {
        return std.fmt.allocPrint(t.alloc(), "{s}/" ++ fmt, .{t.dir} ++ args);
    }

    /// `dir/claude/projects/p`, made.
    pub fn projects(t: *Test) ![]const u8 {
        const p = try t.path("claude/projects/p", .{});
        try fs.makeDirs(io, p, 0o700);
        return p;
    }

    pub fn transcriptOf(t: *Test, id: []const u8) ![]const u8 {
        return t.path("claude/projects/p/{s}.jsonl", .{id});
    }

    pub fn write(t: *Test, file: []const u8, text: []const u8) !void {
        _ = t;
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = text });
    }

    pub fn append(t: *Test, file: []const u8, line: []const u8) !void {
        const before = try fs.readFile(t.alloc(), io, file);
        try t.write(file, try std.fmt.allocPrint(t.alloc(), "{s}{s}\n", .{ before, line }));
    }

    /// Tracks a session as a refresh first does, with this status.
    pub fn track(t: *Test, id: []const u8, cwd: []const u8) !void {
        try t.trackInfo(state.newSession(.{ .session_id = id, .cwd = cwd }));
    }

    pub fn trackInfo(t: *Test, info: protocol.SessionInfo) !void {
        t.c.mutex.lockUncancelable(io);
        defer t.c.mutex.unlock(io);
        if (t.c.tracked.get(info.session_id)) |kept| return kept.set(info);
        const entry = try gpa.create(state.Tracked);
        entry.* = .{ .arena = .init(gpa), .info = undefined };
        try entry.set(info);
        try t.c.tracked.put(gpa, try gpa.dupe(u8, info.session_id), entry);
    }

    pub fn untrack(t: *Test, id: []const u8) void {
        t.c.mutex.lockUncancelable(io);
        defer t.c.mutex.unlock(io);
        const e = t.c.tracked.fetchOrderedRemove(id) orelse return;
        gpa.free(e.key);
        e.value.arena.deinit();
        gpa.destroy(e.value);
    }

    pub fn infoOf(t: *Test, id: []const u8) !protocol.SessionInfo {
        return (try t.c.info(t.alloc(), id)).?;
    }

    pub fn setRefreshed(t: *Test) void {
        t.c.mutex.lockUncancelable(io);
        defer t.c.mutex.unlock(io);
        t.c.refreshed = true;
    }

    pub fn follow(t: *Test, id: []const u8) !void {
        try reading.follow(t.c, id, .{});
    }

    /// A message of the Gasho server's, as its JSON.
    pub fn fromHub(t: *Test, value: anytype) !void {
        const in = try gpa.create(hubs.Incoming);
        in.* = .{ .arena = .init(gpa), .msg = undefined };
        const al = in.arena.allocator();
        const text = try json.stringifyAlloc(al, try json.from(al, value));
        in.msg = hubs.messageOf(al, text) orelse {
            in.deinit();
            return error.NotAMessage;
        };
        t.d.onHubMessage(in);
    }

    pub fn getPage(t: *Test, id: []const u8, limit: i64, turns: bool) !void {
        try t.fromHub(.{ .type = "transcript.get", .requestId = "r", .sessionId = id, .limit = limit, .turns = turns });
    }

    /// Takes what was sent into `inbox`.
    pub fn drain(t: *Test) !void {
        const h = t.d.hub;
        h.mutex.lockUncancelable(io);
        defer h.mutex.unlock(io);
        for (h.out.items) |text| {
            defer gpa.free(text);
            const own = try t.alloc().dupe(u8, text);
            try t.inbox.append(t.alloc(), try json.parse(t.alloc(), own));
        }
        h.out.clearRetainingCapacity();
    }

    /// The first message of the type `kind`; those before it are dropped.
    pub fn next(t: *Test, kind: []const u8) !json.Value {
        const end = deadline(20_000);
        while (true) {
            try t.drain();
            while (t.inbox.items.len > 0) {
                const m = t.inbox.orderedRemove(0);
                if (std.mem.eql(u8, str(m, "type"), kind)) return m;
            }
            try tick(end);
        }
    }

    /// The messages of these types sent since the last look.
    pub fn sentOf(t: *Test, kinds: []const []const u8) ![]json.Value {
        try t.drain();
        var out: std.ArrayList(json.Value) = .empty;
        for (t.inbox.items) |m| {
            for (kinds) |k| if (std.mem.eql(u8, str(m, "type"), k)) {
                try out.append(t.alloc(), m);
                break;
            };
        }
        t.inbox.clearRetainingCapacity();
        return out.items;
    }

    /// The uuids of the entries sent in transcript.append since the last look.
    pub fn appended(t: *Test) ![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (try t.sentOf(&.{"transcript.append"})) |m| {
            for (m.get("entries").?.array.items) |e| try out.append(t.alloc(), str(e, "uuid"));
        }
        return out.items;
    }

    pub fn onHook(t: *Test, value: anytype) !void {
        t.c.onHook(t.alloc(), try json.from(t.alloc(), value));
    }
};

fn str(v: json.Value, key: []const u8) []const u8 {
    return util.strOf(v.get(key)) orelse "";
}

fn int(v: json.Value, key: []const u8) !i64 {
    const x = v.get(key) orelse return error.Missing;
    return protocol.int.fromJson(x) orelse error.NotAnInt;
}

fn now() Io.Timestamp {
    return Io.Clock.awake.now(io);
}

fn msSince(at: Io.Timestamp) i64 {
    return at.durationTo(now()).toMilliseconds();
}

fn deadline(ms: i64) Io.Timestamp {
    return now().addDuration(.fromMilliseconds(ms));
}

fn tick(end: Io.Timestamp) !void {
    if (now().nanoseconds > end.nanoseconds) return error.TimedOut;
    try io.sleep(.fromMilliseconds(5), .awake);
}

fn sleep(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

fn expectStrings(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

/// Whether `v` is, as JSON, what `want` is.
fn expectJson(t: *Test, want: anytype, v: ?json.Value) !void {
    const expected = try json.stringifyAlloc(t.alloc(), try json.from(t.alloc(), want));
    const got = try json.stringifyAlloc(t.alloc(), v orelse .null);
    try testing.expectEqualStrings(expected, got);
}

/// `n` messages of about 3 KB, each followed by a line without an entry: 1,000 of them cross the 1 MB pieces read.
fn writeMessages(t: *Test, file: []const u8, n: usize) !void {
    var out: std.ArrayList(u8) = .empty;
    const a = t.alloc();
    for (0..n) |i| {
        try out.print(a, "{{\"type\":\"user\",\"uuid\":\"u{d}\",\"message\":{{\"content\":\"{d} ", .{ i, i });
        for (0..1000 + (i % 13) * 7) |_| try out.appendSlice(a, "あ");
        try out.print(a, "\"}}}}\n{{\"type\":\"ai-title\",\"aiTitle\":\"t{d}\"}}\n", .{i});
    }
    try t.write(file, out.items);
}

fn userLine(t: *Test, uuid: []const u8) ![]const u8 {
    return std.fmt.allocPrint(t.alloc(), "{{\"type\":\"user\",\"uuid\":\"{s}\",\"message\":{{\"content\":\"{s}\"}}}}", .{ uuid, uuid });
}

/// s1 followed, with one entry of its transcript already sent.
fn followingS1(t: *Test) ![]const u8 {
    _ = try t.projects();
    const file = try t.transcriptOf("s1");
    try writeMessages(t, file, 1);
    try t.track("s1", t.dir);
    try t.follow("s1");
    _ = try t.appended();
    return file;
}

/// Returns once the first read of the session's transcript has begun.
fn firstReadBegun(t: *Test, id: []const u8) !void {
    const end = deadline(10_000);
    while (!t.c.reading.firstReading(io, id)) {
        if (now().nanoseconds > end.nanoseconds) return error.NotBegun;
        std.atomic.spinLoopHint();
    }
}

fn following(c: *state.Central, id: []const u8) anyerror!void {
    try reading.follow(c, id, .{});
}

// ---- pages of a conversation -----------------------------------------------------------------------------------------

test "a page asked for while the daemon first reads the transcript waits for the read" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    _ = try t.projects();
    try writeMessages(&t, try t.transcriptOf("s1"), 1000);
    try t.track("s1", t.dir);

    var f = try io.concurrent(following, .{ t.c, "s1" });
    defer f.cancel(io) catch {};
    // The first read has begun: the page waits until it is done.
    try firstReadBegun(&t, "s1");
    try t.getPage("s1", 80, false);
    const page = try t.next("transcript.page");
    try testing.expectEqual(920, try int(page, "start"));
    try testing.expectEqual(1000, try int(page, "total"));
    try f.await(io);
}

test "a session not known is told not found before the gasho server gives up on a first refresh that does not end" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    // No refresh runs.
    const at = now();
    try t.getPage("s1", 80, false);
    const page = try t.next("transcript.page");
    try testing.expectEqualStrings("session not found", str(page, "error"));
    // The Gasho server waits 15 s for an answer.
    try testing.expect(msSince(at) >= 10_000 and msSince(at) < 15_000);
}

test "after the first refresh a session not known is told not found at once" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    t.setRefreshed();
    t.c.first_refreshed.set(io);
    const at = now();
    try t.getPage("s1", 80, false);
    const page = try t.next("transcript.page");
    try testing.expectEqualStrings("session not found", str(page, "error"));
    try testing.expect(msSince(at) < 2000);
}

test "a page of a conversation without a transcript yet has no turns" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try t.track("s1", t.dir);
    try t.follow("s1");
    try t.getPage("s1", 80, true);
    const page = try t.next("transcript.page");
    // A list, empty: the screen pages the conversation, and its first turn, told once written, joins the list.
    try expectJson(&t, [_]protocol.TranscriptTurn{}, page.get("turns"));
}

// ---- reading after hooks ---------------------------------------------------------------------------------------------

/// The uuids appended once there are any, waiting at most 2 s.
fn nextAppended(t: *Test) ![]const []const u8 {
    const end = deadline(2000);
    while (true) {
        const got = try t.appended();
        if (got.len > 0) return got;
        try tick(end);
    }
}

fn hookOfS1(t: *Test, event: []const u8) !void {
    try t.onHook(.{ .hook_event_name = event, .session_id = "s1", .cwd = "/w" });
}

test "the hooks before a write have the transcript read 200 ms after the first and after the last" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const file = try followingS1(&t);

    // No poll every second here: only the hooks have the transcript read.
    try hookOfS1(&t, "Notification");
    try t.append(file, try userLine(&t, "a"));
    try sleep(400);
    try expectStrings(&.{}, try t.appended());

    var at = now();
    try hookOfS1(&t, "UserPromptSubmit");
    try sleep(100);
    const last = now();
    try hookOfS1(&t, "PostToolUse");
    try hookOfS1(&t, "Stop");
    try expectStrings(&.{"a"}, try nextAppended(&t));
    try testing.expect(msSince(at) >= 200);
    // The hooks that came meanwhile have one more read, 200 ms after the last of them.
    try t.append(file, try userLine(&t, "b"));
    try expectStrings(&.{"b"}, try nextAppended(&t));
    try testing.expect(msSince(last) >= 200);
    // And no more than that.
    try t.append(file, try userLine(&t, "c"));
    try sleep(1000);
    try expectStrings(&.{}, try t.appended());
    at = now();
    try hookOfS1(&t, "PostToolUseFailure");
    try expectStrings(&.{"c"}, try nextAppended(&t));
    try testing.expect(msSince(at) >= 200);
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ------------------------------------------------------------------

/// The records Claude Code writes of a call of g2_check with `source`, its answer, and a reply that places it.
fn cardRecords(t: *Test, n: usize, source: []const u8) ![3][]const u8 {
    const a = t.alloc();
    const id = try std.fmt.allocPrint(a, "toolu_{d}", .{n});
    const said = (try @import("../visual/check.zig").answer(a, source)).text;
    const ticket = @import("../visual/ticket.zig").ticket(source);
    return .{
        try json.stringifyAlloc(a, try json.from(a, .{ .type = "assistant", .uuid = try std.fmt.allocPrint(a, "c{d}", .{n}), .message = .{ .model = "claude-opus-5-5", .content = .{.{ .type = "tool_use", .id = id, .name = "mcp__gasho__g2_check", .input = .{ .source = source } }} } })),
        try json.stringifyAlloc(a, try json.from(a, .{ .type = "user", .uuid = try std.fmt.allocPrint(a, "d{d}", .{n}), .message = .{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = id, .content = .{.{ .type = "text", .text = said }} }} } })),
        try json.stringifyAlloc(a, try json.from(a, .{ .type = "assistant", .uuid = try std.fmt.allocPrint(a, "e{d}", .{n}), .message = .{ .model = "claude-opus-5-5", .content = .{.{ .type = "text", .text = try std.fmt.allocPrint(a, "結論です。\n\n[g2:{s}]\n\n以上です。", .{&ticket}) }} } })),
    };
}

/// The cards of the entry `uuid` among `entries`, as they are sent: their texts, each with its words.
fn cardsSent(t: *Test, entries: []const json.Value, uuid: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (entries) |e| {
        if (!std.mem.eql(u8, str(e, "uuid"), uuid)) continue;
        const block = e.get("blocks").?.array.items[0];
        const cards = block.get("cards") orelse return out.items;
        for (cards.array.items) |c| {
            const placed = try std.fmt.allocPrint(t.alloc(), "[g2:{s}]", .{str(c, "ticket")});
            try testing.expect(std.mem.find(u8, str(block, "text"), placed) != null);
            try testing.expect(str(c, "words").len != 0);
            try out.append(t.alloc(), str(c, "source"));
        }
        return out.items;
    }
    return error.NoEntry;
}

fn pageEntries(t: *Test) ![]const json.Value {
    try t.getPage("s1", 100, false);
    return (try t.next("transcript.page")).get("entries").?.array.items;
}

test "a reply with a ticket its session passed is sent with the whole text, also opened again and in a fork" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const bike = try Io.Dir.cwd().readFileAlloc(io, "../g2rusl/fixtures/good/bike.g2", a, .unlimited);
    const choose = try Io.Dir.cwd().readFileAlloc(io, "../g2rusl/fixtures/good/choose.g2", a, .unlimited);
    const file = try followingS1(&t);
    // Appended as it is written: a text longer than what is shown of a tool's input is whole.
    try testing.expect(try std.unicode.utf8CountCodepoints(bike) > 2000);
    for (try cardRecords(&t, 1, bike)) |line| try t.append(file, line);
    // A ticket of another session's text, and one of none.
    const other_ticket = @import("../visual/ticket.zig").ticket(choose);
    try t.append(file, try json.stringifyAlloc(a, try json.from(a, .{ .type = "assistant", .uuid = "o1", .message = .{ .model = "claude-opus-5-5", .content = .{.{ .type = "text", .text = try std.fmt.allocPrint(a, "[g2:{s}]\n\n[g2:zzzzzz]", .{&other_ticket}) }} } })));
    try hookOfS1(&t, "Stop");
    var told: std.ArrayList(json.Value) = .empty;
    const end = deadline(10_000);
    while (true) {
        for (try t.sentOf(&.{"transcript.append"})) |m| try told.appendSlice(a, m.get("entries").?.array.items);
        var has_o1 = false;
        for (told.items) |e| if (std.mem.eql(u8, str(e, "uuid"), "o1")) {
            has_o1 = true;
        };
        if (has_o1) break;
        try tick(end);
    }
    try expectStrings(&.{bike}, try cardsSent(&t, told.items, "e1"));
    try expectStrings(&.{}, try cardsSent(&t, told.items, "o1"));
    for (told.items) |e| if (std.mem.eql(u8, str(e, "uuid"), "o1")) {
        const block = e.get("blocks").?.array.items[0];
        try testing.expect(block.get("cards") == null);
        try testing.expect(std.mem.find(u8, str(block, "text"), "[g2:zzzzzz]") != null);
    };

    const page = try pageEntries(&t);
    try expectStrings(&.{bike}, try cardsSent(&t, page, "e1"));
    try expectStrings(&.{}, try cardsSent(&t, page, "o1"));

    // gasho-daemon started again reads them from the record; so does a fork, whose transcript has the records copied.
    var again: Test = undefined;
    try again.init(.{});
    defer again.deinit();
    _ = try again.projects();
    try again.write(try again.transcriptOf("s1"), try fs.readFile(a, io, file));
    try again.track("s1", again.dir);
    try again.follow("s1");
    const reread = try pageEntries(&again);
    try expectStrings(&.{bike}, try cardsSent(&again, reread, "e1"));
    try expectStrings(&.{}, try cardsSent(&again, reread, "o1"));
}

test "the answer written after the read for an earlier hook is sent 200 ms after its stop" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const file = try followingS1(&t);

    try hookOfS1(&t, "PostToolUse");
    try sleep(150);
    const stopped = now();
    try hookOfS1(&t, "Stop");
    // The answer is written after the read for the PostToolUse.
    try sleep(100);
    try t.append(file, try userLine(&t, "answer"));
    try expectStrings(&.{"answer"}, try nextAppended(&t));
    try testing.expect(msSince(stopped) >= 200);
}

// ---- states, and the list of sessions --------------------------------------------------------------------------------

test "the states read again without the list follow a transcript written since and let ended background work go" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    // Where Claude Code writes it: in the folder it makes of the session's folder.
    const projects = try t.path("claude/projects/{s}", .{try history.projectDirName(t.alloc(), t.dir)});
    try fs.makeDirs(io, projects, 0o700);
    try fs.makeDirs(io, try t.path("claude/sessions", .{}), 0o700);
    const pid: i64 = std.c.getpid();
    var info = state.newSession(.{ .session_id = "s1", .cwd = t.dir });
    info.pid = pid;
    try t.trackInfo(info);
    const registry = try t.path("claude/sessions/{d}.json", .{pid});
    const S = struct {
        fn set(x: *Test, file: []const u8, p: i64, status: []const u8, at: i64) !void {
            try x.write(file, try std.fmt.allocPrint(x.alloc(), "{{\"pid\":{d},\"sessionId\":\"s1\",\"status\":\"{s}\",\"statusUpdatedAt\":{d}}}", .{ p, status, at }));
        }
    };
    const background = struct {
        fn of(x: *Test) !usize {
            return if ((try x.infoOf("s1")).background) |b| b.len else 0;
        }
    }.of;
    // 2026-11-14T16:13:41Z: Claude starts a shell in the background on the first message.
    const called: i64 = 1_794_672_821_000;
    try S.set(&t, registry, pid, "idle", called - 60_000);
    try t.c.readStatuses(null);
    const lines =
        \\{"type":"assistant","uuid":"a-t1","timestamp":"2026-11-14T16:13:41.000Z","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 300","description":"sleep","run_in_background":true}}]}}
        \\{"type":"user","uuid":"u-t1","timestamp":"2026-11-14T16:13:42.000Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"Command running in background with ID: b1."}]},"toolUseResult":{"backgroundTaskId":"b1"}}
        \\
    ;
    try t.write(try t.path("claude/projects/{s}/s1.jsonl", .{try history.projectDirName(t.alloc(), t.dir)}), lines);
    try S.set(&t, registry, pid, "busy", called + 1_000);
    try t.c.readStatuses(null);
    try reading.pollTails(t.c);
    try testing.expectEqual(1, try background(&t));
    // Claude Code says nothing runs any more; the transcript has no notice of the end.
    try S.set(&t, registry, pid, "idle", called + 60_000);
    try t.c.readStatuses(null);
    try testing.expectEqual(0, try background(&t));
    try S.set(&t, registry, pid, "busy", called + 120_000);
    try t.c.readStatuses(null);
    try reading.pollTails(t.c);
    try testing.expectEqual(0, try background(&t));
}

test "a list in which only the tokens changed waits and a state goes at once with them" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const S = struct {
        fn emit(x: *Test, status: protocol.SessionStatus, n: i64) !void {
            x.setRefreshed();
            const tokens: protocol.TokenUsage = .{ .cache_read = 0, .cache_write = 0, .input = n, .output = 0 };
            var info = state.newSession(.{ .session_id = "s1", .cwd = "/x" });
            info.status = status;
            info.tokens = tokens;
            info.token_hours = &.{.{ 0, tokens }};
            try x.trackInfo(info);
            x.c.emitSessions();
        }
        /// (status, tokens.input, tokenHours[0][1].input) of each list sent since the last look.
        fn sent(x: *Test) ![]const u8 {
            var out: std.ArrayList(u8) = .empty;
            for (try x.sentOf(&.{"sessions"})) |m| {
                const s = m.get("sessions").?.array.items[0];
                try out.print(x.alloc(), "{s} {d} {d};", .{
                    str(s, "status"),
                    try int(s.get("tokens").?, "input"),
                    try int(s.get("tokenHours").?.array.items[0].array.items[1], "input"),
                });
            }
            return out.items;
        }
    };

    try S.emit(&t, .busy, 1);
    try testing.expectEqualStrings("busy 1 1;", try S.sent(&t));
    try S.emit(&t, .busy, 2);
    try testing.expectEqualStrings("", try S.sent(&t));
    // Once tokens_every has passed since the last list sent, the next refresh sends the tokens.
    t.c.sent.at = now().addDuration(.fromNanoseconds(-sessions_sent.tokens_every.nanoseconds));
    try S.emit(&t, .busy, 3);
    try testing.expectEqualStrings("busy 3 3;", try S.sent(&t));
    // The end of the work goes at once, with the tokens held back.
    try S.emit(&t, .busy, 4);
    try testing.expectEqualStrings("", try S.sent(&t));
    try S.emit(&t, .idle, 5);
    try testing.expectEqualStrings("idle 5 5;", try S.sent(&t));
}

/// (type, ids, ids of the sessions) of the lists sent since the last look.
fn lists(t: *Test) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (try t.sentOf(&.{ "sessions", "sessions.changed" })) |m| {
        try out.print(t.alloc(), "{s} ", .{str(m, "type")});
        if (m.get("ids")) |ids| {
            for (ids.array.items) |i| try out.print(t.alloc(), "{s},", .{i.string});
        } else try out.appendSlice(t.alloc(), "-");
        try out.appendSlice(t.alloc(), " ");
        for (m.get("sessions").?.array.items) |s| try out.print(t.alloc(), "{s},", .{str(s, "sessionId")});
        try out.appendSlice(t.alloc(), ";");
    }
    return out.items;
}

fn trackActive(t: *Test, id: []const u8, active: i64) !void {
    t.setRefreshed();
    var info = state.newSession(.{ .session_id = id, .cwd = "/x" });
    info.last_activity_at = active;
    try t.trackInfo(info);
}

test "gasho daemon sends what changed on a connection whose gasho server said it takes it and the whole list when asked" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try trackActive(&t, "a", 2);
    try trackActive(&t, "b", 1);
    // Without hub.features, the whole list each time, as before.
    t.d.onReady();
    try testing.expectEqualStrings("sessions - a,b,;", try lists(&t));
    try trackActive(&t, "b", 3);
    t.c.emitSessions();
    try testing.expectEqualStrings("sessions - b,a,;", try lists(&t));

    try t.fromHub(.{ .type = "hub.features", .features = [_][]const u8{"sessions.changed"} });
    try trackActive(&t, "b", 4);
    t.c.emitSessions();
    try testing.expectEqualStrings("sessions.changed - b,;", try lists(&t));
    try trackActive(&t, "a", 5);
    t.c.emitSessions();
    try testing.expectEqualStrings("sessions.changed a,b, a,;", try lists(&t));
    t.untrack("b");
    t.c.emitSessions();
    try testing.expectEqualStrings("sessions.changed a, ;", try lists(&t));

    try t.fromHub(.{ .type = "sessions.get" });
    try testing.expectEqualStrings("sessions - a,;", try lists(&t));

    // Connected again: the whole list, and the whole list each time until the Gasho server says it again.
    t.d.onReady();
    try testing.expectEqualStrings("sessions - a,;", try lists(&t));
    try trackActive(&t, "a", 6);
    t.c.emitSessions();
    try testing.expectEqualStrings("sessions - a,;", try lists(&t));
}

// ---- ultracode, the transcripts that are looked for, and first reads -------------------------------------------------

test "ultracode shown on the screen stays until the transcript records a switch and a list that did not change is not sent" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const file = try followingS1(&t);
    const S = struct {
        fn printed(x: *Test, f: []const u8, uuid: []const u8, text: []const u8) !void {
            try x.append(f, try std.fmt.allocPrint(x.alloc(), "{{\"type\":\"system\",\"uuid\":\"{s}\",\"content\":\"<local-command-stdout>{s}</local-command-stdout>\"}}", .{ uuid, text }));
        }
        fn ultracode(x: *Test) !?bool {
            return (try x.infoOf("s1")).ultracode;
        }
        /// ultracode of the first session of each list sent since the last look.
        fn sent(x: *Test) ![]const u8 {
            var out: std.ArrayList(u8) = .empty;
            for (try x.sentOf(&.{"sessions"})) |m| {
                const u = m.get("sessions").?.array.items[0].get("ultracode");
                try out.appendSlice(x.alloc(), if (u) |v| (if (v.bool) "true;" else "false;") else "none;");
            }
            return out.items;
        }
        /// The states and the screen read again and again, as they are while the session waits.
        fn readAgain(x: *Test, status: ?bool, rule: ?bool) !void {
            for (0..5) |_| {
                _ = try reading.screenShows(x.c, "s1", if (status) |u| .{ .effort = .high, .ultracode = u } else null, rule, false, null);
                x.c.emitSessions();
                try x.follow("s1");
                x.c.emitSessions();
            }
        }
    };
    t.setRefreshed();

    // The prompt box shows without ultracode, and the transcript records no /effort ultracode: off, sent once.
    try S.readAgain(&t, null, false);
    try testing.expectEqual(false, try S.ultracode(&t));
    try testing.expectEqualStrings("false;", try S.sent(&t));

    // /effort ultracode on: the transcript says so, and the screen too.
    const on = "Ultracode on (this session only): dynamic workflows on every task. Effort stays high.";
    try S.printed(&t, file, "on", on);
    try reading.pollTails(t.c);
    try testing.expectEqual(true, try S.ultracode(&t));
    try S.readAgain(&t, true, true);
    try S.readAgain(&t, null, true);
    try testing.expectEqual(true, try S.ultracode(&t));
    try testing.expectEqualStrings("true;", try S.sent(&t));

    // Switched off where the transcript records nothing: what the screen shows stays, and the transcript's on does not
    // come back.
    try S.readAgain(&t, null, false);
    try testing.expectEqual(false, try S.ultracode(&t));
    try testing.expectEqualStrings("false;", try S.sent(&t));

    // /effort ultracode on again: a new record counts, though the one before said on too.
    try S.printed(&t, file, "on-again", on);
    try reading.pollTails(t.c);
    try testing.expectEqual(true, try S.ultracode(&t));
    // And /effort ultracode off, with the screen showing it off.
    try S.printed(&t, file, "off", "Ultracode off. Effort stays high.");
    try reading.pollTails(t.c);
    try testing.expectEqual(false, try S.ultracode(&t));
    try S.readAgain(&t, null, false);
    try testing.expectEqualStrings("true;false;", try S.sent(&t));
}

/// The transcript that s is following after another follow of it.
fn followed(t: *Test, id: []const u8) !?[]const u8 {
    try t.follow(id);
    const conv = t.c.reading.get(io, id).?;
    defer conv.release();
    conv.mutex.lockUncancelable(io);
    defer conv.mutex.unlock(io);
    return if (conv.transcript) |f| try t.alloc().dupe(u8, f) else null;
}

test "a session without a transcript has the usual folder looked in at every read and all of them at most every 30 s" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const cwd = try t.path("work", .{});
    _ = try t.projects();
    for ([_][]const u8{ "s1", "s2" }) |id| try t.track(id, cwd);
    try testing.expect(try followed(&t, "s1") == null);
    try testing.expect(try followed(&t, "s2") == null);
    // Written where Claude Code writes it, in the folder it makes of the session's folder: followed at the next read.
    const usual = try t.path("claude/projects/{s}", .{try history.projectDirName(t.alloc(), cwd)});
    try fs.makeDirs(io, usual, 0o700);
    const first = try std.fmt.allocPrint(t.alloc(), "{s}/s1.jsonl", .{usual});
    try writeMessages(&t, first, 1);
    try testing.expectEqualStrings(first, (try followed(&t, "s1")).?);
    // In another folder: found once every folder is looked in again, at most every 30 s.
    const second = try t.transcriptOf("s2");
    try writeMessages(&t, second, 1);
    try testing.expect(try followed(&t, "s2") == null);
    {
        const conv = t.c.reading.get(io, "s2").?;
        defer conv.release();
        conv.mutex.lockUncancelable(io);
        defer conv.mutex.unlock(io);
        try testing.expect(msSince(conv.searched_at.?) < 30_000);
        conv.searched_at = now().addDuration(.fromSeconds(-31));
    }
    try testing.expectEqualStrings(second, (try followed(&t, "s2")).?);
}

test "the transcript a hook names is followed at once in any folder of claude codes" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const cwd = try t.path("work", .{});
    _ = try t.projects();
    try fs.makeDirs(io, try t.path("elsewhere", .{}), 0o700);
    const ids = [_][]const u8{ "s1", "s2", "s3" };
    for (ids) |id| try t.track(id, cwd);
    for (ids) |id| try testing.expect(try followed(&t, id) == null);
    const hook = struct {
        fn of(x: *Test, folder: []const u8, event: []const u8, id: []const u8, file: []const u8) !void {
            try x.onHook(.{ .hook_event_name = event, .session_id = id, .cwd = folder, .transcript_path = file });
        }
    }.of;
    // SessionStart names it before it is written; UserPromptSubmit too.
    const first = try t.transcriptOf("s1");
    try hook(&t, cwd, "SessionStart", "s1", first);
    try writeMessages(&t, first, 1);
    try testing.expectEqualStrings(first, (try followed(&t, "s1")).?);
    const second = try t.transcriptOf("s2");
    try writeMessages(&t, second, 1);
    try hook(&t, cwd, "UserPromptSubmit", "s2", second);
    try testing.expectEqualStrings(second, (try followed(&t, "s2")).?);
    // Not one outside Claude Code's folders, nor one named after another session.
    const outside = try t.path("elsewhere/s3.jsonl", .{});
    try writeMessages(&t, outside, 1);
    try hook(&t, cwd, "UserPromptSubmit", "s3", outside);
    const other = try t.transcriptOf("s9");
    try writeMessages(&t, other, 1);
    try hook(&t, cwd, "UserPromptSubmit", "s3", other);
    try testing.expect(try followed(&t, "s3") == null);
}

test "the other sessions states are sent while a long conversation is first read and it is sent once read with its title" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    _ = try t.projects();
    try fs.makeDirs(io, try t.path("claude/sessions", .{}), 0o700);
    // About 25 MB: a piece of 1 MB is read at a time.
    const long = try t.transcriptOf("a");
    try writeMessages(&t, long, 8000);
    try t.append(long, "{\"type\":\"user\",\"uuid\":\"ub\",\"gitBranch\":\"feat/a\",\"message\":{\"content\":\"x\"}}\n" ++
        "{\"type\":\"assistant\",\"uuid\":\"aa\",\"message\":{\"model\":\"claude-opus-5-5\",\"content\":[{\"type\":\"text\",\"text\":\"はい\"}]}}");
    try writeMessages(&t, try t.transcriptOf("b"), 1);
    const S = struct {
        fn set(x: *Test, pid: i64, id: []const u8, status: []const u8) !void {
            try x.write(try x.path("claude/sessions/{d}.json", .{pid}), try std.fmt.allocPrint(x.alloc(), "{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"{s}\",\"statusUpdatedAt\":1794672821000}}", .{ pid, id, status }));
        }
        fn track(x: *Test, id: []const u8, pid: i64) !void {
            var info = state.newSession(.{ .session_id = id, .cwd = x.dir });
            info.pid = pid;
            try x.trackInfo(info);
        }
        fn find(m: json.Value, id: []const u8) ?json.Value {
            for (m.get("sessions").?.array.items) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
            return null;
        }
    };
    t.setRefreshed();
    try S.track(&t, "b", 1002);
    try S.set(&t, 1002, "b", "busy");
    try t.follow("b");
    try t.c.readStates(null);
    _ = try t.sentOf(&.{"sessions"});

    // A is seen for the first time, and followed as a refresh does; its conversation is long.
    try S.track(&t, "a", 1001);
    try S.set(&t, 1001, "a", "busy");
    var f = try io.concurrent(following, .{ t.c, "a" });
    defer f.cancel(io) catch {};
    try firstReadBegun(&t, "a");
    try S.set(&t, 1002, "b", "idle");
    try t.c.readStates(null);
    // The read of A has not ended before B's state was sent.
    try testing.expect(t.c.reading.firstReading(io, "a"));
    const sent = try t.sentOf(&.{"sessions"});
    try testing.expect(sent.len > 0);
    try testing.expectEqualStrings("idle", str(S.find(sent[sent.len - 1], "b").?, "status"));
    // A has none of what its conversation says yet: it is not sent until it is read.
    for (sent) |m| try testing.expect(S.find(m, "a") == null);

    try f.await(io);
    t.c.emitSessions();
    const after = try t.sentOf(&.{"sessions"});
    const a = S.find(after[0], "a").?;
    try testing.expectEqualStrings("t7999", str(a, "title"));
    try testing.expectEqualStrings("feat/a", str(a, "gitBranch"));
    try testing.expect(util.strOf(a.get("model")) != null);
}

test "a follow that comes while the transcript is first read does not read it again" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    _ = try t.projects();
    try writeMessages(&t, try t.transcriptOf("s1"), 1000);
    try t.track("s1", t.dir);

    var f = try io.concurrent(following, .{ t.c, "s1" });
    defer f.cancel(io) catch {};
    try firstReadBegun(&t, "s1");
    // One that does not wait (the states read again) gives the read its state and returns at once.
    try reading.followWith(t.c, "s1", .{ .status = "busy" }, false);
    try testing.expect(t.c.reading.firstReading(io, "s1"));
    try testing.expect((try t.infoOf("s1")).title == null);
    // One that waits (a refresh) returns once it is read, with what it says.
    try t.follow("s1");
    try testing.expect(!t.c.reading.firstReading(io, "s1"));
    try testing.expectEqualStrings("t999", (try t.infoOf("s1")).title.?);
    try f.await(io);
    const conv = t.c.reading.get(io, "s1").?;
    defer conv.release();
    try testing.expectEqual(1, conv.opened);
}

// ---- titles of turns -------------------------------------------------------------------------------------------------

/// A daemon following s1, whose Haiku titles every turn "a" once `dir/hold` is gone, and the turn of s1. Haiku makes
/// `dir/asked` as it starts.
fn titledByHaiku(t: *Test) !protocol.TranscriptTurn {
    const claude = try t.path("claude-bin", .{});
    try t.write(try t.path("answer", .{}), "{\"type\":\"result\",\"is_error\":false,\"result\":\"{\\\"title\\\": \\\"a\\\", \\\"state\\\": \\\"done\\\"}\"}\n");
    try util.writeProgram(io, claude, try std.fmt.allocPrint(t.alloc(), "#!/bin/sh\ncat > '{0s}/asked'\nwhile [ -e '{0s}/hold' ]; do sleep 0.02; done\ncat '{0s}/answer'\n", .{t.dir}));
    // Started again, with this Claude Code.
    t.close();
    try t.open(.{ .claude_bin = claude });
    _ = try followingS1(t);
    const turns = (try reading.turnsNow(t.c, t.alloc(), "s1")).?;
    return turns[turns.len - 1];
}

fn titleKept(t: *Test, uuid: []const u8) !?[]const u8 {
    var titles = try t.c.reading.titles.of(t.alloc(), io, "s1");
    return if (titles.get(uuid)) |x| x.text else null;
}

/// The titles told of the turns since the last look.
fn titlesTold(t: *Test) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (try t.sentOf(&.{"transcript.turn"})) |m| {
        try out.print(t.alloc(), "{s};", .{str(m.get("turn").?.get("title").?, "text")});
    }
    return out.items;
}

fn waitForFile(file: []const u8) !void {
    const end = deadline(10_000);
    while (true) {
        _ = Io.Dir.cwd().statFile(io, file, .{}) catch {
            try tick(end);
            continue;
        };
        return;
    }
}

fn makeTitle(c: *state.Central, turn: protocol.TranscriptTurn, reply: []const u8) anyerror!void {
    try reading.makeTitle(c, "s1", turn, reply, &.{});
}

fn waitForTitle(t: *Test, uuid: []const u8, want: []const u8) !void {
    const end = deadline(10_000);
    while (true) {
        if (try titleKept(t, uuid)) |x| if (std.mem.eql(u8, x, want)) return;
        try tick(end);
    }
}

test "a title that haiku makes of an earlier reply does not replace the one of the last replys mark" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const hold = try t.path("hold", .{});
    try t.write(hold, "");
    const turn = try titledByHaiku(&t);
    var haiku = try io.concurrent(makeTitle, .{ t.c, turn, "直しました。" });
    defer haiku.cancel(io) catch {};
    try waitForFile(try t.path("asked", .{}));
    try makeTitle(t.c, turn, "✅ 完了: b");
    // Haiku answers after that.
    try Io.Dir.cwd().deleteFile(io, hold);
    try haiku.await(io);
    try testing.expectEqualStrings("b", (try titleKept(&t, turn.uuid)).?);
    try testing.expectEqualStrings("b;", try titlesTold(&t));
}

test "a title replaced before it is told is not told" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const turn = try titledByHaiku(&t);
    // The conversation is being read: a title made meanwhile is kept, and told once the read ends.
    const conv = t.c.reading.get(io, "s1").?;
    defer conv.release();
    conv.mutex.lockUncancelable(io);
    var locked = true;
    defer if (locked) conv.mutex.unlock(io);
    var haiku = try io.concurrent(makeTitle, .{ t.c, turn, "直しました。" });
    defer haiku.cancel(io) catch {};
    try waitForTitle(&t, turn.uuid, "a");
    var mark = try io.concurrent(makeTitle, .{ t.c, turn, "✅ 完了: b" });
    defer mark.cancel(io) catch {};
    try waitForTitle(&t, turn.uuid, "b");
    conv.mutex.unlock(io);
    locked = false;
    try haiku.await(io);
    try mark.await(io);
    try testing.expectEqualStrings("b;b;", try titlesTold(&t));
}

// ---- fast mode -------------------------------------------------------------------------------------------------------

test "fast mode follows the latest of the transcript and the status line" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const file = try followingS1(&t);
    const fast = struct {
        fn of(x: *Test) !?bool {
            return (try x.infoOf("s1")).fast;
        }
    }.of;
    try t.append(file, "{\"type\":\"user\",\"uuid\":\"f1\",\"message\":{\"role\":\"user\",\"content\":\"<command-name>/fast</command-name>\\n            <command-args>on</command-args>\"}}\n" ++
        "{\"type\":\"user\",\"uuid\":\"f2\",\"message\":{\"role\":\"user\",\"content\":\"<local-command-stdout>Fast mode ON</local-command-stdout>\"}}");
    try reading.pollTails(t.c);
    try testing.expectEqual(true, try fast(&t));
    // Turned off from elsewhere (Remote Control): the status line says so, and a later read of the transcript does not
    // put back what its /fast said before.
    const statusLine = struct {
        fn of(x: *Test, on: bool) !void {
            _ = x.c.onReceived(x.alloc(), .{ .status_line = try json.from(x.alloc(), .{ .session_id = "s1", .fast_mode = on }) });
        }
    }.of;
    try statusLine(&t, false);
    try testing.expectEqual(false, try fast(&t));
    try t.append(file, try userLine(&t, "next"));
    try reading.pollTails(t.c);
    try testing.expectEqual(false, try fast(&t));
    try statusLine(&t, true);
    try testing.expectEqual(true, try fast(&t));
}

// ---- pins ------------------------------------------------------------------------------------------------------------

/// A daemon that lists the session s1, as after its first refresh.
fn listing(t: *Test) !void {
    t.setRefreshed();
    try t.track("s1", "/x");
}

/// The result of session.pin, and the sessions sent before it (null when none were).
fn pin(t: *Test, id: []const u8, pinned: bool) !struct { json.Value, ?json.Value } {
    try t.fromHub(.{ .type = "session.pin", .requestId = "r", .sessionId = id, .pinned = pinned });
    var list: ?json.Value = null;
    for (try t.sentOf(&.{ "sessions", "command.result" })) |m| {
        if (std.mem.eql(u8, str(m, "type"), "sessions")) list = m.get("sessions");
        if (std.mem.eql(u8, str(m, "type"), "command.result")) return .{ m.get("result").?, list };
    }
    return error.NoResult;
}

test "a pinned session is listed as pinned also after a restart" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try listing(&t);
    const unknown, _ = try pin(&t, "nope", true);
    try expectJson(&t, .{ .@"error" = "このセッションは一覧にありません。", .ok = false }, unknown);
    const ok, const pinned = try pin(&t, "s1", true);
    try testing.expect(ok.get("ok").?.bool);
    try testing.expect(pinned.?.array.items[0].get("pinned").?.bool);

    // Started again, it lists the session pinned.
    t.close();
    try t.open(.{});
    try listing(&t);
    t.c.emitSessions();
    const again = try t.next("sessions");
    try testing.expect(again.get("sessions").?.array.items[0].get("pinned").?.bool);
    const unpinned, const after = try pin(&t, "s1", false);
    try testing.expect(unpinned.get("ok").?.bool);
    try testing.expect(after.?.array.items[0].get("pinned") == null);
}

// ---- the hooks held (busy/tests.rs) ----------------------------------------------------------------------------------

const sid = "11111111-2222-3333-4444-555555555555";

/// The session, started outside Gasho, waiting; its hooks are held.
fn waiting(t: *Test) !void {
    var info = state.newSession(.{ .session_id = sid, .cwd = t.dir });
    info.status = .waiting;
    try t.trackInfo(info);
}

fn held(t: *Test, payload: json.Value) ?hooks.Hold {
    return t.c.onReceived(t.alloc(), .{ .hook = payload });
}

/// The connection's end of a held hook: `gave_up`, it closes before an answer; else it waits for the answer (its
/// body, null when there is none).
fn connectionEnds(t: *Test, h: hooks.Hold, gave_up: bool) !?[]const u8 {
    const r = h.reply;
    var body: ?[]const u8 = null;
    if (gave_up) {
        r.abandoned.store(true, .release);
    } else {
        const end = deadline(5000);
        while (!r.event.isSet()) try tick(end);
        if (r.body) |b| body = try t.alloc().dupe(u8, b);
    }
    if (r.refs.fetchSub(1, .acq_rel) == 1) {
        if (r.body) |b| r.gpa.free(b);
        r.gpa.destroy(r);
    }
    if (h.done) |d| d.call(d.ctx, io, gave_up);
    return body;
}

fn requests(t: *Test) !?[]protocol.PermissionRequestInfo {
    var list = [_]protocol.SessionInfo{try t.infoOf(sid)};
    t.c.busy.withPermissionRequests(io, t.alloc(), &list);
    const got = list[0].permission_requests orelse return null;
    return try t.alloc().dupe(protocol.PermissionRequestInfo, got);
}

fn answerRequest(t: *Test, id: []const u8, decision: protocol.PermissionDecision, answers: ?[]const protocol.QuestionAnswer) !void {
    var why: Why = .{};
    t.c.busy.mutex.lockUncancelable(io);
    defer t.c.busy.mutex.unlock(io);
    try t.c.busy.permissions.answer(io, t.alloc(), sid, id, decision, .{ .answers = answers }, &why);
}

test "a permission request held through the hook is answered with claude codes decision and let go when answered elsewhere" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try waiting(&t);
    const payload = try json.from(t.alloc(), .{ .hook_event_name = "PermissionRequest", .session_id = sid, .tool_name = "Bash", .tool_input = .{ .command = "npm test" } });
    var hold = held(&t, payload).?;
    const cards = (try requests(&t)).?;
    try testing.expectEqual(1, cards.len);
    try answerRequest(&t, cards[0].id, .allow, null);
    try testing.expectEqualStrings(
        "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}",
        (try connectionEnds(&t, hold, false)).?,
    );
    // Answered in the terminal: the call's PostToolUse lets go of it with no decision.
    hold = held(&t, payload).?;
    try t.onHook(.{ .hook_event_name = "PostToolUse", .session_id = sid, .tool_name = "Bash", .tool_input = .{ .command = "npm test" } });
    try testing.expect(try connectionEnds(&t, hold, false) == null);
    // Claude Code gave up on it (the connection closed): it is dropped.
    hold = held(&t, payload).?;
    try testing.expect(try requests(&t) != null);
    _ = try connectionEnds(&t, hold, true);
    try testing.expect(try requests(&t) == null);
    // The session's state: a request seen waiting and then not is let go of.
    hold = held(&t, payload).?;
    _ = t.c.busy.sawStatus(t.c, sid, .waiting);
    try testing.expect(t.c.busy.sawStatus(t.c, sid, .busy));
    try testing.expect(try connectionEnds(&t, hold, false) == null);
}

test "a question held through the hook is shown from it and answered with the answers in the tools input" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try waiting(&t);
    try testing.expect(try requests(&t) == null);
    const question = "daemon の版をどちらに使いますか？";
    const input = .{ .questions = .{.{
        .question = question,
        .header = "版の番号",
        .options = .{ .{ .label = "PR #9 を 0.11.0 で出す (Recommended)" }, .{ .label = "PR #8 を先に待つ" } },
        .multiSelect = false,
    }} };
    const payload = try json.from(t.alloc(), .{ .hook_event_name = "PermissionRequest", .session_id = sid, .tool_name = "AskUserQuestion", .tool_input = input });
    // Twice: the person's own HTTP hook brings the same question as the session's.
    const one = held(&t, payload).?;
    const two = held(&t, payload).?;
    const cards = (try requests(&t)).?;
    try testing.expectEqual(1, cards.len);
    try testing.expectEqualStrings("版の番号", cards[0].questions.?[0].header.?);
    try answerRequest(&t, cards[0].id, .allow, &.{.{ .picked = &.{1} }});
    for ([_]hooks.Hold{ one, two }) |h| {
        const body = try json.parse(t.alloc(), (try connectionEnds(&t, h, false)).?);
        const updated = body.get("hookSpecificOutput").?.get("decision").?.get("updatedInput").?;
        try testing.expectEqualStrings("PR #8 を先に待つ", str(updated.get("answers").?, question));
    }
    try testing.expect(try requests(&t) == null);
    // A plugin's own Claude Code (one Gasho did not start) is no session of Gasho's: nothing is held for it.
    const from_plugin = try json.from(t.alloc(), .{ .hook_event_name = "PermissionRequest", .session_id = "plugins-own", .cwd = try t.path("plugin-data/x", .{}), .tool_name = "AskUserQuestion", .tool_input = input });
    try testing.expect(held(&t, from_plugin) == null);
}

test "a hook still held when the daemon ends is answered with no decision" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try waiting(&t);
    const h = held(&t, try json.from(t.alloc(), .{ .hook_event_name = "PermissionRequest", .session_id = sid, .tool_name = "Bash", .tool_input = .{ .command = "ls" } })).?;
    // What the connection is told frees only its own (and it outlives no daemon).
    h.done.?.call(h.done.?.ctx, io, false);
    t.close();
    try testing.expect(h.reply.event.isSet() and h.reply.body == null);
    if (h.reply.refs.fetchSub(1, .acq_rel) == 1) h.reply.gpa.destroy(h.reply);
    try t.open(.{});
}

test "a read of one sessions state keeps what another sessions file said of clear and the list is not read again" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    // A `claude` that keeps how often it ran and lists nothing.
    const claude = try t.path("claude-bin", .{});
    const runs = try t.path("claude-runs", .{});
    try util.writeProgram(io, claude, try std.fmt.allocPrint(t.alloc(), "#!/bin/sh\necho \"$*\" >> '{s}'\nexit 1\n", .{runs}));
    t.close();
    try t.open(.{ .claude_bin = claude });
    const agentsRuns = struct {
        fn of(x: *Test, file: []const u8) !usize {
            const text = try fs.readFileIfExists(x.alloc(), io, file) orelse return 0;
            return std.mem.count(u8, text, "agents --json\n");
        }
    }.of;
    try fs.makeDirs(io, try t.path("claude/sessions", .{}), 0o700);
    const pid: i64 = std.c.getpid();
    const other = "11111111-2222-3333-4444-666666666666";
    const other_pid = 4_000_000;
    for ([_]struct { []const u8, i64 }{ .{ sid, pid }, .{ other, other_pid } }) |s| {
        var info = state.newSession(.{ .session_id = s[0], .cwd = t.dir });
        info.pid = s[1];
        info.status = .busy;
        try t.trackInfo(info);
    }
    try t.write(try t.path("claude/sessions/{d}.json", .{pid}), try std.fmt.allocPrint(t.alloc(), "{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"busy\"}}", .{ pid, sid }));
    // B, started outside Gasho, went on with another conversation (/clear): its file names that one.
    try t.write(try t.path("claude/sessions/{d}.json", .{other_pid}), "{\"pid\":4000000,\"sessionId\":\"after-clear\",\"status\":\"idle\"}");
    try t.d.tasks.concurrent(io, state.Central.refreshLoop, .{t.c});
    try t.d.tasks.concurrent(io, state.Central.statesLoop, .{t.c});
    try t.d.tasks.concurrent(io, state.Central.screensLoop, .{t.c});
    t.c.scheduleStates(null);
    const end = deadline(10_000);
    while (try agentsRuns(&t, runs) != 1) try tick(end);
    // A's hooks have A's state read only; the next read of all of them still knows B's.
    for (0..5) |i| {
        try t.onHook(.{ .hook_event_name = "PostToolUse", .session_id = sid, .tool_name = "Bash", .tool_use_id = try std.fmt.allocPrint(t.alloc(), "toolu_{d}", .{i}) });
        try sleep(150);
    }
    t.c.scheduleStates(null);
    try sleep(300);
    try t.onHook(.{ .hook_event_name = "PostToolUse", .session_id = sid, .tool_name = "Bash" });
    try sleep(300);
    t.c.scheduleStates(null);
    try sleep(300);
    try testing.expectEqual(1, try agentsRuns(&t, runs));
}
