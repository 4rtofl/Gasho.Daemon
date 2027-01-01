// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/awaiting.rs, reads.rs, sessions_sent.rs, pins.rs, said/tests.rs and conversation/tests.rs that
// need a daemon with more of its areas than daemon_test.zig's: the repo area (files, media), the sessions started from
// Gasho, the plugins, the accounts and the other agents'.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const control = @import("../core/control.zig");
const media = @import("../repo/media.zig");
const repo_area = @import("../repo/area.zig");
const plugins_area = @import("../plugins/area.zig");
const wasm_plugins = @import("../plugins/daemon/wasm_plugins.zig");
const codex_area = @import("../codex/area.zig");
const codex_threads = @import("../codex/sessions_thread.zig");
const agents = @import("../agents/daemon.zig");
const agy_pure = @import("../agents/agy_pure.zig");
const scenario = @import("../agents/mock/scenario.zig");
const mock = @import("../agents/mock/mock.zig");
const mock_claude = @import("../agents/mock/claude.zig");
const mock_codex = @import("../agents/mock/codex.zig");
const mock_agy = @import("../agents/mock/agy.zig");
const accounts = @import("../system/accounts.zig");
const state = @import("state.zig");
const reading = @import("reading.zig");
const said = @import("said.zig");
const repo_side = @import("repo_side.zig");
const control_session = @import("control_session.zig");
const launched_mod = @import("launched.zig");
const managed = @import("managed.zig");
const Test = @import("daemon_test.zig").Test;

const io = testing.io;
const gpa = testing.allocator;

// ---- helpers ---------------------------------------------------------------------------------------------------------

fn str(v: json.Value, key: []const u8) []const u8 {
    return util.strOf(v.get(key)) orelse "";
}

fn num(v: json.Value, key: []const u8) !i64 {
    const x = v.get(key) orelse return error.Missing;
    return protocol.int.fromJson(x) orelse error.NotAnInt;
}

fn now() Io.Timestamp {
    return Io.Clock.awake.now(io);
}

fn msSince(at: Io.Timestamp) i64 {
    return at.durationTo(now()).toMilliseconds();
}

fn isNull(v: ?json.Value) bool {
    return v == null or v.? == .null;
}

fn percent(v: json.Value) !f64 {
    return switch (v.get("percent") orelse return error.Missing) {
        .int => |i| @floatFromInt(i),
        .float => |f| f,
        else => error.NotANumber,
    };
}

/// The sessions Gasho starts, as the daemon ties them to the sessions it tracks.
fn launch(t: *Test) !*launched_mod.Launched {
    const l = try launched_mod.Launched.create(t.c, null, "/x/gasho-terminal-host");
    t.d.session.launched = l;
    t.c.launched = l;
    return l;
}

fn manage(l: *launched_mod.Launched, id: []const u8, cwd: []const u8, previous: ?[]const []const u8) !void {
    var m = managed.ManagedSession.init(id, "t1", 0, cwd, id);
    m.previous_ids = previous;
    l.lock();
    defer l.unlock();
    try l.managed.add(m);
}

/// The repo area, which answers what is read of a session's folder (dir.get, file.get, media.get).
fn repo(t: *Test) !void {
    t.d.repo.sessions = repo_side.of(t.c);
    try repo_area.init(t.d);
}

fn nextMedia(t: *Test) !json.Value {
    return t.next("media");
}

fn mediaOf(t: *Test, path: []const u8, offset: i64) !json.Value {
    const id = try std.fmt.allocPrint(t.alloc(), "r{d}", .{offset});
    try t.fromHub(.{ .type = "media.get", .requestId = id, .sessionId = "s1", .path = path, .offset = offset, .length = media.max_media_part });
    return nextMedia(t);
}

const Whole = struct { mime: []const u8, bytes: []const u8 };

/// The whole of a file, part by part as the Gasho server reads it, and the type it was told.
fn wholeOf(t: *Test, path: []const u8) !Whole {
    var bytes: std.ArrayList(u8) = .empty;
    while (true) {
        const m = try mediaOf(t, path, @intCast(bytes.items.len));
        const part = m.get("media") orelse {
            std.debug.print("{s}: {s}\n", .{ path, str(m, "error") });
            return error.NoMedia;
        };
        const data = str(part, "data");
        const decoder = std.base64.standard.Decoder;
        const n = try decoder.calcSizeForSlice(data);
        try decoder.decode(try bytes.addManyAsSlice(t.alloc(), n), data);
        if (n == 0 or bytes.items.len >= try num(part, "size")) {
            return .{ .mime = str(part, "mime"), .bytes = bytes.items };
        }
    }
}

const not_shown = "この会話で Claude が送ったファイルでも、添付したファイルでも、セッションのフォルダーの中のファイルでもありません。";
const not_regular = "ふつうのファイルではありません。";
const gone = "ファイルがありません（消されたか、移された）。";

fn expectRefused(m: json.Value, why: []const u8, path: []const u8) !void {
    errdefer std.debug.print("{s}\n", .{path});
    try testing.expect(isNull(m.get("media")));
    try testing.expectEqualStrings(why, str(m, "error"));
}

/// Has the daemon follow s1, a session in `cwd`.
fn followS1(t: *Test, cwd: []const u8) !void {
    try t.track("s1", cwd);
    try t.follow("s1");
}

fn write(path: []const u8, data: []const u8) !void {
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = path, .data = data });
}

fn symlink(target: []const u8, path: []const u8) !void {
    try Io.Dir.cwd().symLink(io, target, path, .{});
}

extern "c" fn mkfifo(path: [*:0]const u8, mode: std.c.mode_t) c_int;

fn fifo(t: *Test, path: []const u8) !void {
    try testing.expectEqual(0, mkfifo(try t.alloc().dupeSentinel(u8, path, 0), 0o600));
}

/// `n` bytes of a file of more than one part.
fn zipBytes(a: Allocator, n: usize) ![]u8 {
    const bytes = try a.alloc(u8, n);
    for (bytes, 0..) |*b, i| b.* = @intCast((i * 7) % 251);
    return bytes;
}

fn sendFileCall(t: *Test, cwd: []const u8, files: []const []const u8) ![]const u8 {
    const a = t.alloc();
    const line = try json.stringifyAlloc(a, try json.from(a, .{ .type = "assistant", .cwd = cwd, .message = .{ .content = .{.{ .type = "tool_use", .id = "f1", .name = "SendUserFile", .input = .{ .files = files } }} } }));
    return std.fmt.allocPrint(a, "{s}\n", .{line});
}

// ---- awaiting (daemon/awaiting.rs) ------------------------------------------------------------------------------------

const Pair = struct { []const u8, []const u8 };

/// What s1 is shown waiting for.
fn shown(t: *Test) ?Pair {
    var one = [_]protocol.SessionInfo{state.newSession(.{ .session_id = "s1", .cwd = "/w" })};
    const viewed = t.c.viewOf(t.alloc(), &one);
    const a = viewed[0].awaiting orelse return null;
    return .{ a.for_, a.then };
}

fn expectShown(t: *Test, want: ?Pair) !void {
    const got = shown(t);
    if (want) |w| {
        try testing.expect(got != null);
        try testing.expectEqualStrings(w[0], got.?[0]);
        try testing.expectEqualStrings(w[1], got.?[1]);
    } else try testing.expect(got == null);
}

fn onControl(t: *Test, req: json.Value) !json.Value {
    return Daemon.onControl(t.d, t.alloc(), req);
}

test "a session that says what it waits for shows it until its next turn starts" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const l = try launch(&t);
    try manage(l, "s1", "/w", null);
    const wait = try json.from(a, .{ .op = "session.wait", .sessionId = "s1", .@"for" = "CI の結果", .then = "落ちたら直す" });
    const pair: Pair = .{ "CI の結果", "落ちたら直す" };

    try expectShown(&t, null);
    const ok = try onControl(&t, wait);
    try testing.expectEqualStrings("{\"ok\":true}", try json.stringifyAlloc(a, ok));
    try expectShown(&t, pair);
    const rows = (try control_session.sessions(l, a)).array.items;
    const awaiting = rows[0].get("awaiting").?;
    try testing.expectEqualStrings("CI の結果", str(awaiting, "for"));
    try testing.expect(try num(awaiting, "at") > 0);
    // Only for a session Gasho started.
    const r = try onControl(&t, try json.from(a, .{ .op = "session.wait", .sessionId = "x", .@"for" = "a", .then = "b" }));
    try testing.expectEqual(false, r.get("ok").?.bool);

    // Another hook of the same turn leaves it; the next turn (a notification the agent goes on with) clears it.
    try t.onHook(.{ .hook_event_name = "Stop", .session_id = "s1", .cwd = "/w", .prompt = "<task-notification>…" });
    try expectShown(&t, pair);
    try t.onHook(.{ .hook_event_name = "UserPromptSubmit", .session_id = "s1", .cwd = "/w", .prompt = "<task-notification>…" });
    try expectShown(&t, null);
    try testing.expect((try control_session.sessions(l, a)).array.items[0].get("awaiting") == null);

    // A session of Codex or agy says it with the command it ran; any other command says nothing.
    try t.c.commandStarted(a, "s1", "gasho-daemon session list");
    try expectShown(&t, null);
    try t.c.commandStarted(a, "s1", "gasho-daemon session wait --for 'CI の結果' --then 落ちたら直す");
    try expectShown(&t, pair);
}

// The mocks say what they wait for as the real agents do: Claude Code's on the control socket (session.wait, as
// `gasho-daemon session wait` sends it), Codex's and agy's with the command as gasho-daemon reads it from their
// commandExecution and tool_call. Each is shown, until the next turn starts.
test "what the mocks wait for is shown as what the real agents wait for" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const l = try launch(&t);
    try manage(l, "s1", "/w", null);
    var seen: usize = 0;
    for (scenario.Agent.ALL) |agent| {
        for (try scenario.all().offered(a, agent)) |s| {
            for (s.steps) |step| {
                const w = switch (step) {
                    .wait => |w| w,
                    else => continue,
                };
                const command = try scenario.waitCommand(a, w.waits_for, w.then);
                switch (agent) {
                    .claude => {
                        const r = try onControl(&t, try control.waitRequest(a, "s1", w.waits_for, w.then));
                        try testing.expectEqualStrings("{\"ok\":true}", try json.stringifyAlloc(a, r));
                    },
                    .codex => {
                        const item = try mock_codex.commandItem(a, "i1", command, "/w", "", "inProgress");
                        try t.c.commandStarted(a, "s1", codex_threads.commandOf(a, item).?);
                    },
                    .antigravity => {
                        const call = try mock_agy.toolCall(a, "c1", command, "pending");
                        try t.c.commandStarted(a, "s1", agy_pure.commandLine(call).?);
                    },
                }
                try expectShown(&t, .{ w.waits_for, w.then });
                t.c.turnStarted("s1");
                try expectShown(&t, null);
                seen += 1;
            }
        }
    }
    // The scenario "wait", in each agent.
    try testing.expectEqual(3, seen);
}

// ---- usage.get (daemon/reads.rs) --------------------------------------------------------------------------------------

const claude_id = "0f8fad5b-d9cb-469f-a165-70867728950e";
const codex_id = "1f8fad5b-d9cb-469f-a165-70867728950e";
const agy_id = "2f8fad5b-d9cb-469f-a165-70867728950e";

const Usage = struct { agent: ?[]const u8 = null, account: ?[]const u8 = null };

fn askUsage(t: *Test, u: Usage) !json.Value {
    const a = t.alloc();
    var m = try json.from(a, .{ .type = "usage.get" });
    if (u.agent) |x| try json.put(a, &m, "agent", .{ .string = x });
    if (u.account) |x| try json.put(a, &m, "account", .{ .string = x });
    try t.fromHub(m);
    return t.next("usage");
}

fn sevenDay(m: json.Value) !f64 {
    return percent(m.get("usage").?.get("sevenDay").?);
}

test "usage get reads the limits of the account it names" {
    var tmp = try fs.TempDir.init(io, gpa, "gasho-usage-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const root = tmp.path;
    const at = struct {
        fn of(al: Allocator, dir: []const u8, name: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "{s}/{s}", .{ dir, name });
        }
    }.of;
    // Claude Code's get_usage answers 10 for home (no CLAUDE_CONFIG_DIR) and 20 for another account; Codex's
    // app-server 30 for home and 40 for another (CODEX_HOME).
    const claude = try at(a, root, "claude-cli");
    try util.writeProgram(io, claude,
        \\#!/bin/sh
        \\read a; read b
        \\p=10; [ -n "$CLAUDE_CONFIG_DIR" ] && p=20
        \\echo '{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"rate_limits":{"seven_day":{"utilization":'$p'}}}}}'
        \\
    );
    const codex_home = try at(a, root, "codex-home");
    try fs.makeDirs(io, codex_home, 0o700);
    const codex = try at(a, root, "codex");
    try util.writeProgram(io, codex, try std.fmt.allocPrint(a,
        \\#!/bin/sh
        \\p=40; [ "$CODEX_HOME" = '{s}' ] && p=30
        \\while IFS= read -r line; do
        \\  id=$(printf '%s' "$line" | sed -n 's/^{{"id":\([0-9]*\),.*/\1/p')
        \\  case "$line" in
        \\    *'"method":"account/rateLimits/read"'*) echo "{{\"id\":$id,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":$p}}}}}}}}";;
        \\    *) [ -n "$id" ] && echo "{{\"id\":$id,\"result\":{{}}}}";;
        \\  esac
        \\done
        \\
    , .{codex_home}));
    // agy tells a quarter used of home's Gemini week; the other account is not logged in.
    const agy = try at(a, root, "agy");
    try util.writeProgram(io, agy,
        \\#!/bin/sh
        \\case "$HOME" in */accounts/antigravity/*) echo 'Error: Please sign in to view account usage.' >&2; exit 1;; esac
        \\echo '{"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini 4 Neon","buckets":[{"window":"weekly","remaining_fraction":0.75,"reset_time":"2026-12-20T10:53:03Z"},{"window":"5h","remaining_fraction":1}]}]}}}'
        \\
    );

    var t: Test = undefined;
    try t.init(.{ .claude_bin = claude, .codex_bin = codex, .agy_bin = agy });
    defer t.deinit();
    // An account of each agent besides home.
    const Kind = struct { default: []const u8, accounts: []const []const u8 };
    try write(try t.path("accounts.json", .{}), try json.stringifyAlloc(a, try json.from(a, .{
        .claude = Kind{ .default = "home", .accounts = &.{claude_id} },
        .codex = Kind{ .default = "home", .accounts = &.{codex_id} },
        .antigravity = Kind{ .default = "home", .accounts = &.{agy_id} },
    })));
    for ([_][2][]const u8{ .{ "claude", claude_id }, .{ "codex", codex_id }, .{ "antigravity", agy_id } }) |x| {
        try fs.makeDirs(io, try t.path("accounts/{s}/{s}", .{ x[0], x[1] }), 0o700);
    }
    t.d.system.accounts.accounts = try accounts.Accounts.load(t.d.gpa, io, .{
        .state_dir = t.dir,
        .claude_home = try t.path("claude", .{}),
        .claude_json = try t.path(".claude.json", .{}),
        .codex_home = codex_home,
        .agy_home = try t.path("agy-home", .{}),
        .claude_bin = claude,
        .codex_bin = codex,
        .agy_bin = agy,
        .codex_acp = null,
    });
    t.d.agents.agy_usage = .init(t.d.gpa, io);

    // Without an agent or an account: the default account of Claude Code.
    var m = try askUsage(&t, .{});
    try testing.expectEqual(10.0, try sevenDay(m));
    try testing.expectEqualStrings("home", str(m.get("usage").?, "account"));
    try testing.expect(m.get("agent") == null and m.get("account") == null and m.get("error") == null);

    // The capabilities say an account's can be read.
    t.d.emitCapabilities();
    const capabilities = try t.next("capabilities");
    try testing.expectEqual(true, capabilities.get("canReadAccountUsage").?.bool);

    m = try askUsage(&t, .{ .agent = "claude", .account = claude_id });
    try testing.expectEqual(20.0, try sevenDay(m));
    try testing.expectEqualStrings(claude_id, str(m.get("usage").?, "account"));
    try testing.expectEqualStrings("claude", str(m, "agent"));
    try testing.expectEqualStrings(claude_id, str(m, "account"));
    // Each account's is kept apart.
    try testing.expectEqual(10.0, try sevenDay(try askUsage(&t, .{})));

    // Codex's, from an app-server of its own for the account (the sessions' app-server is not running).
    m = try askUsage(&t, .{ .agent = "codex", .account = codex_id });
    try testing.expectEqual(40.0, try percent(m.get("codex").?.get("primary").?));
    try testing.expect(m.get("usage") == null and m.get("error") == null);
    try testing.expectEqualStrings("codex", str(m, "agent"));
    try testing.expectEqualStrings(codex_id, str(m, "account"));
    m = try askUsage(&t, .{ .agent = "codex" });
    try testing.expectEqual(30.0, try percent(m.get("codex").?.get("primary").?));
    try testing.expect(m.get("account") == null);

    // An account that is not saved is not read.
    m = try askUsage(&t, .{ .agent = "codex", .account = claude_id });
    try testing.expectEqualStrings("このアカウントは保存されていません。", str(m, "error"));

    // Antigravity's, with no Beta feature to enable.
    m = try askUsage(&t, .{ .agent = "antigravity" });
    const group = m.get("antigravity").?.get("groups").?.array.items[0];
    try testing.expectEqualStrings("Gemini Models", str(group, "name"));
    try testing.expectEqualStrings("[\"Gemini 4 Neon\"]", try json.stringifyAlloc(a, group.get("models").?));
    try testing.expectEqual(25.0, try percent(group.get("weekly").?));
    try testing.expectEqual(0.0, try percent(group.get("fiveHour").?));
    try testing.expectEqual(1, group.get("fiveHour").?.object.count());
    try testing.expect(m.get("error") == null and m.get("usage") == null);
    // An account agy cannot read (not logged in): no groups, not an error.
    m = try askUsage(&t, .{ .agent = "antigravity", .account = agy_id });
    try testing.expectEqual(0, m.get("antigravity").?.get("groups").?.array.items.len);
    try testing.expectEqualStrings("antigravity", str(m, "agent"));
    try testing.expectEqualStrings(agy_id, str(m, "account"));
    try testing.expect(m.get("error") == null);
}

// ---- sessions_sent (daemon/sessions_sent.rs) ---------------------------------------------------------------------------

// It says it takes plugin.request's caller: a Gasho server sends a hub part's daemons.call only to a working server that
// says so, since an older one would run it as a call of the app.
test "gasho daemon says it takes the caller of plugin request" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    t.d.emitCapabilities();
    const capabilities = try t.next("capabilities");
    try testing.expectEqual(true, capabilities.get("canTakePluginCaller").?.bool);
}

// The daemon parts' hub.call goes to the Gasho server only while it says it relays it (hub.features "plugin.hub"), not
// by its version: an older one, which says nothing, gets none, and nor does one that says only other things.
test "hub call goes to the gasho server only while it says it relays it" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try repo(&t);
    try plugins_area.init(t.d);
    defer plugins_area.stop(t.d);
    const w = t.d.plugins.live.?.wasm;
    const relays = struct {
        fn of(x: @TypeOf(w), al: Allocator) !bool {
            var waiter: wasm_plugins.Waiter = .{ .arena = al };
            const id = try x.askHub(al, &waiter) orelse return false;
            x.forgetHub(id);
            return true;
        }
    }.of;
    t.d.onReady();
    try testing.expect(!try relays(w, t.alloc()));
    try t.fromHub(.{ .type = "hub.features", .features = .{"sessions.changed"} });
    try testing.expect(!try relays(w, t.alloc()));
    try t.fromHub(.{ .type = "hub.features", .features = .{"plugin.hub"} });
    try testing.expect(try relays(w, t.alloc()));
    // Connected again: none until the Gasho server says it again.
    t.d.onReady();
    try testing.expect(!try relays(w, t.alloc()));
}

// ---- pins (daemon/pins.rs) ---------------------------------------------------------------------------------------------

/// The result of session.pin, and the sessions sent before it.
fn pin(t: *Test, id: []const u8, pinned: bool) !struct { json.Value, json.Value } {
    try t.fromHub(.{ .type = "session.pin", .requestId = "r", .sessionId = id, .pinned = pinned });
    var list: json.Value = .null;
    const end = now().addDuration(.fromMilliseconds(10_000));
    while (true) {
        for (try t.sentOf(&.{ "sessions", "command.result" })) |m| {
            if (std.mem.eql(u8, str(m, "type"), "sessions")) list = m.get("sessions").?;
            if (std.mem.eql(u8, str(m, "type"), "command.result")) return .{ m.get("result").?, list };
        }
        if (now().nanoseconds > end.nanoseconds) return error.TimedOut;
        try io.sleep(.fromMilliseconds(5), .awake);
    }
}

fn listed(list: json.Value, id: []const u8) !json.Value {
    for (list.array.items) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
    return error.NotListed;
}

test "a session of qwen code or of codex over codex acp is pinned and unpinned" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    t.setRefreshed();
    try t.track("s1", "/x");
    try agents.create(t.d);
    // Listed from what was kept of them, as when gasho-daemon starts again: no agent runs.
    for ([_][2][]const u8{ .{ "q1", "qwen-sessions.json" }, .{ "c1", "codex-acp-sessions.json" } }) |x| {
        try write(try t.path("{s}", .{x[1]}), try std.fmt.allocPrint(a, "[{{\"sessionId\":\"{s}\",\"cwd\":\"/x\",\"launchedAt\":1}}]", .{x[0]}));
    }
    try agents.load(t.d);
    for ([_][2][]const u8{ .{ "q1", "qwen" }, .{ "c1", "codex" } }) |x| {
        const ok, const sessions = try pin(&t, x[0], true);
        try testing.expectEqualStrings("{\"ok\":true}", try json.stringifyAlloc(a, ok));
        const s = try listed(sessions, x[0]);
        try testing.expectEqualStrings(x[1], str(s, "agent"));
        try testing.expectEqual(true, s.get("pinned").?.bool);
        const unpinned, const after = try pin(&t, x[0], false);
        try testing.expectEqualStrings("{\"ok\":true}", try json.stringifyAlloc(a, unpinned));
        try testing.expect((try listed(after, x[0])).get("pinned") == null);
    }
}

// ---- said (daemon/said/tests.rs) ---------------------------------------------------------------------------------------

fn expectTexts(want: []const [2][]const u8, got: anytype) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(w[0], g.role);
        try testing.expectEqualStrings(w[1], g.text);
    }
}

fn repeated(a: Allocator, text: []const u8, n: usize) ![]u8 {
    const out = try a.alloc(u8, text.len * n);
    for (0..n) |i| @memcpy(out[i * text.len ..][0..text.len], text);
    return out;
}

test "a session of claude code is read from the end of its transcript" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    var why: Why = .{};
    try testing.expectError(error.Failed, said.saidIn(t.c, a, "s1", 50, &why));
    try testing.expectEqualStrings(@import("../system/orchestration.zig").no_session, why.text);
    try t.track("s1", "/work/app");
    const folder = try t.path("claude/projects/-work-app", .{});
    try fs.makeDirs(io, folder, 0o700);
    const line = struct {
        fn of(al: Allocator, role: []const u8, id: []const u8, text: []const u8) ![]const u8 {
            return json.stringifyAlloc(al, try json.from(al, .{ .type = role, .uuid = id, .timestamp = "2026-12-01T09:30:00.123Z", .message = .{ .content = .{.{ .type = "text", .text = text }} } }));
        }
    }.of;
    // Longer than what a screen shows of a message.
    const long = try repeated(a, "あ", 50_000);
    const lines = [_][]const u8{
        // More than the end that is read.
        try line(a, "user", "u0", try repeated(a, "古", 800_000)),
        try line(a, "assistant", "a0", "前の答え"),
        try line(a, "user", "u1", long),
        try line(a, "assistant", "a1", "読みました。"),
        try line(a, "assistant", "a2", "直しますか？"),
    };
    try write(try std.fmt.allocPrint(a, "{s}/s1.jsonl", .{folder}), try std.fmt.allocPrint(a, "{s}\n", .{try std.mem.join(a, "\n", &lines)}));
    const got = try said.saidIn(t.c, a, "s1", 50, &why);
    try expectTexts(&.{
        .{ "assistant", "前の答え" },
        .{ "user", long },
        .{ "assistant", "読みました。\n\n直しますか？" },
    }, got);
    try testing.expectEqualStrings("a2", got[2].id.?);
    try testing.expectEqual(1_796_117_400_123, got[2].at.?);
}

// ---- conversation (daemon/conversation/tests.rs) -----------------------------------------------------------------------

// gasho-daemon connects to the Gasho server before it first reads its sessions, and the browsers read the open sessions
// again as soon as it connects.
test "what is read of a session before the first refresh is answered after it" {
    var tmp = try fs.TempDir.init(io, gpa, "gasho-agents-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const agents_file = try std.fmt.allocPrint(a, "{s}/agents.json", .{tmp.path});
    // `claude agents` takes a while, as on a busy machine.
    const claude = try std.fmt.allocPrint(a, "{s}/claude-bin", .{tmp.path});
    try util.writeProgram(io, claude, try std.fmt.allocPrint(a, "#!/bin/sh\nsleep 0.5\ncat '{s}'\n", .{agents_file}));

    var t: Test = undefined;
    try t.init(.{ .claude_bin = claude });
    defer t.deinit();
    _ = try t.projects();
    var lines: std.ArrayList(u8) = .empty;
    for (0..10) |i| try lines.print(t.alloc(), "{{\"type\":\"user\",\"uuid\":\"u{d}\",\"message\":{{\"content\":\"{d}\"}}}}\n", .{ i, i });
    try t.write(try t.transcriptOf("s1"), lines.items);
    try write(agents_file, try std.fmt.allocPrint(a, "[{{\"sessionId\":\"s1\",\"cwd\":\"{s}\"}}]", .{t.dir}));
    // The file media.get asks for is in the session's folder.
    const asked = try t.path("agents.json", .{});
    try write(asked, try fs.readFile(a, io, agents_file));
    try repo(&t);
    try t.d.tasks.concurrent(io, state.Central.refreshLoop, .{t.c});
    t.c.refresh_now.set(io);

    try t.fromHub(.{ .type = "transcript.get", .requestId = "r1", .sessionId = "s1", .limit = 80 });
    try t.fromHub(.{ .type = "dir.get", .requestId = "r2", .sessionId = "s1", .path = "" });
    try t.fromHub(.{ .type = "media.get", .requestId = "r3", .sessionId = "s1", .path = asked, .offset = 0, .length = 1 });
    var page: ?json.Value = null;
    var dir: ?json.Value = null;
    var file: ?json.Value = null;
    const end = now().addDuration(.fromMilliseconds(10_000));
    while (page == null or dir == null or file == null) {
        for (try t.sentOf(&.{ "transcript.page", "dir", "media" })) |m| {
            const kind = str(m, "type");
            if (std.mem.eql(u8, kind, "transcript.page")) page = m else if (std.mem.eql(u8, kind, "dir")) dir = m else file = m;
        }
        if (now().nanoseconds > end.nanoseconds) return error.TimedOut;
        try io.sleep(.fromMilliseconds(5), .awake);
    }
    try testing.expect(isNull(page.?.get("error")));
    try testing.expectEqual(10, try num(page.?, "total"));
    try testing.expect(isNull(dir.?.get("error")));
    // A file in the session's folder.
    try testing.expect(isNull(file.?.get("error")));
}

test "any file claude sent is read whole and no other" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    _ = try t.projects();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, work, 0o700);
    // A zip of more than one part, and a few smaller files.
    const names = [_][]const u8{ "a.zip", "b.pdf", "c.csv", "shot.png" };
    const datas = [_][]const u8{
        try zipBytes(a, @intCast(media.max_media_part * 2 + 123)),
        "%PDF-1.7\n%\xe2\xe3\xcf\xd3\n",
        "名前,数\nあ,1\n",
        "\x89PNG\r\n\x1a\n",
    };
    for (names, datas) |name, data| try write(try t.path("work/{s}", .{name}), data);
    // Claude sends files from anywhere: its scratchpad is out of the session's folder.
    const scratchpad = try t.path("scratchpad", .{});
    try fs.makeDirs(io, scratchpad, 0o700);
    try write(try t.path("scratchpad/sent.zip", .{}), "PK");
    try write(try t.path("scratchpad/secret.txt", .{}), "x");
    try symlink(try t.path("scratchpad/sent.zip", .{}), try t.path("work/latest.zip", .{}));
    const sent = [_][]const u8{ "a.zip", "b.pdf", try t.path("work/c.csv", .{}), "shot.png", try t.path("scratchpad/sent.zip", .{}), "latest.zip" };
    try t.write(try t.transcriptOf("s1"), try sendFileCall(&t, work, &sent));
    try repo(&t);
    try followS1(&t, work);

    for (names, datas) |name, data| {
        const got = try wholeOf(&t, try t.path("work/{s}", .{name}));
        try testing.expectEqualStrings(if (std.mem.eql(u8, name, "shot.png")) "image/png" else "application/octet-stream", got.mime);
        try testing.expect(std.mem.eql(u8, got.bytes, data));
    }
    // Out of the session's folder, and by a link there that points out of it.
    for ([_][]const u8{ try t.path("scratchpad/sent.zip", .{}), try t.path("work/latest.zip", .{}) }) |path| {
        try testing.expectEqualStrings("PK", (try wholeOf(&t, path)).bytes);
    }
    // A file the conversation did not send is not read, though it is next to one it sent.
    try expectRefused(try mediaOf(&t, try t.path("scratchpad/secret.txt", .{}), 0), not_shown, "secret.txt");
}

test "a file in the sessions folder is read part by part" {
    var tmp = try fs.TempDir.init(io, gpa, "gasho-parts-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const at = struct {
        fn of(al: Allocator, dir: []const u8, name: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "{s}/{s}", .{ dir, name });
        }
    }.of;
    const dir = tmp.path;
    try fs.makeDirs(io, try at(a, dir, "work/out"), 0o700);
    // More than one part.
    const zip = try zipBytes(a, @intCast(media.max_media_part + 123));
    try write(try at(a, dir, "work/out/資料 1.zip"), zip);
    try symlink("out", try at(a, dir, "work/latest"));
    // An image kept by another name, as some tools keep the files of a folder.
    try write(try at(a, dir, "work/out/3f2a"), "\x89PNG\r\n\x1a\n");
    try symlink("3f2a", try at(a, dir, "work/out/logo.png"));
    // A session started in a folder by a link to it, as one in /tmp is on macOS.
    try symlink(try at(a, dir, "work"), try at(a, dir, "linked"));
    // A name written on another OS, which is no UTF-8 (macOS takes none).
    const linux = @import("builtin").os.tag == .linux;
    if (linux) {
        const name = "\x8e\x91\x97\xbf.zip";
        try write(try at(a, dir, "work/" ++ name), "PK");
        try symlink(name, try at(a, dir, "work/old.zip"));
    }
    for ([_][2][]const u8{ .{ "work", "linked" }, .{ "linked", "work" } }) |pair| {
        var t: Test = undefined;
        try t.init(.{});
        defer t.deinit();
        const cwd = try at(a, dir, pair[0]);
        const other = try at(a, dir, pair[1]);
        try repo(&t);
        try followS1(&t, cwd);
        // By its own path, by a link that stays in the folder, and by the folder's other path.
        for ([_][]const u8{
            try at(a, cwd, "out/資料 1.zip"),
            try at(a, cwd, "latest/資料 1.zip"),
            try at(a, other, "out/資料 1.zip"),
        }) |path| {
            const got = try wholeOf(&t, path);
            try testing.expectEqualStrings("application/octet-stream", got.mime);
            try testing.expect(std.mem.eql(u8, got.bytes, zip));
            const m = (try mediaOf(&t, path, media.max_media_part)).get("media").?;
            try testing.expectEqual(@as(i64, @intCast(zip.len)), try num(m, "size"));
            try testing.expectEqual(media.max_media_part, try num(m, "offset"));
            try testing.expect(try num(m, "mtime") > 0);
        }
        // By the name asked for.
        try testing.expectEqualStrings("image/png", (try wholeOf(&t, try at(a, cwd, "out/logo.png"))).mime);
        if (linux) try testing.expectEqualStrings("PK", (try wholeOf(&t, try at(a, cwd, "old.zip"))).bytes);
    }
}

test "a file is read or refused before the gasho server gives up on a first refresh that does not end" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const work = try t.path("work", .{});
    const attachments = try t.path("attachments/s1", .{});
    for ([_][]const u8{ work, attachments }) |folder| {
        try fs.makeDirs(io, folder, 0o700);
        try write(try std.fmt.allocPrint(t.alloc(), "{s}/a.zip", .{folder}), "PK");
    }
    // No refresh runs.
    const l = try launch(&t);
    // It had the id s0 before /clear, by which the Gasho server goes on asking for the rest of a file.
    try manage(l, "s1", work, &.{"s0"});
    try codex_area.init(t.d);
    defer codex_area.stop(t.d);
    t.d.codex.sessions.?.waitForTests("thread-1", work, "一つ目");
    try repo(&t);
    const ask = struct {
        fn of(x: *Test, session: []const u8, folder: []const u8) !Io.Timestamp {
            const path = try std.fmt.allocPrint(x.alloc(), "{s}/a.zip", .{folder});
            try x.fromHub(.{ .type = "media.get", .requestId = "r", .sessionId = session, .path = path, .offset = 0, .length = 2 });
            return now();
        }
    }.of;
    const first_refresh_wait = 10_000;
    // What the user attached, and a file in the folder of a session started from Gasho or of one of Codex, which are
    // known without a refresh.
    for ([_][2][]const u8{ .{ "s1", attachments }, .{ "s1", work }, .{ "s0", work }, .{ "thread-1", work } }) |x| {
        const at = try ask(&t, x[0], x[1]);
        const m = try nextMedia(&t);
        errdefer std.debug.print("{s}: {s}\n", .{ x[0], str(m, "error") });
        try testing.expectEqual(2, try num(m.get("media").?, "size"));
        try testing.expect(msSince(at) < first_refresh_wait);
    }
    // The Gasho server waits 15 s for an answer.
    const given_up = 15_000;
    var at = try ask(&t, "s2", work);
    var m = try nextMedia(&t);
    try testing.expectEqual(true, m.get("notFound").?.bool);
    try testing.expect(msSince(at) >= first_refresh_wait and msSince(at) < given_up);

    // One the refresh comes to meanwhile, whose long transcript it reads for longer: its folder is known.
    at = try ask(&t, "s3", work);
    try io.sleep(.fromSeconds(1), .awake);
    try t.track("s3", work);
    try t.follow("s3");
    const conv = t.c.reading.get(io, "s3").?;
    defer conv.release();
    conv.first_reading.store(true, .release);
    defer conv.first_reading.store(false, .release);
    // Not waited for till its transcript is read.
    m = try nextMedia(&t);
    try testing.expect(msSince(at) < given_up);
    try testing.expectEqual(2, try num(m.get("media").?, "size"));
}

test "nothing out of the sessions folder is read" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, try t.path("work/sub", .{}), 0o700);
    // The name of the second begins with the name of the session's folder.
    for ([_][]const u8{ "outside", "work-old" }) |folder| {
        try fs.makeDirs(io, try t.path("{s}", .{folder}), 0o700);
        try write(try t.path("{s}/a.zip", .{folder}), "PK");
    }
    try symlink(try t.path("outside/a.zip", .{}), try t.path("work/file-link.zip", .{}));
    try symlink(try t.path("outside", .{}), try t.path("work/folder-link", .{}));
    try repo(&t);
    try followS1(&t, work);
    for ([_][]const u8{
        try t.path("outside/a.zip", .{}),
        try t.path("work-old/a.zip", .{}),
        try std.fmt.allocPrint(a, "{s}/../outside/a.zip", .{work}),
        try std.fmt.allocPrint(a, "{s}/sub/../../outside/a.zip", .{work}),
        try t.path("work/file-link.zip", .{}),
        try t.path("work/folder-link/a.zip", .{}),
        // Whether a file is there is not told of one out of the folder.
        try t.path("outside/gone.zip", .{}),
    }) |path| {
        const m = try mediaOf(&t, path, 0);
        try expectRefused(m, not_shown, path);
        try testing.expect(isNull(m.get("notFound")));
    }
}

test "a file gone from the sessions folder is not found and a folder or a fifo in it is refused" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, try t.path("work/sub", .{}), 0o700);
    try fifo(&t, try t.path("work/pipe.zip", .{}));
    try repo(&t);
    try followS1(&t, work);
    const m = try mediaOf(&t, try t.path("work/gone.zip", .{}), 0);
    try testing.expectEqualStrings(gone, str(m, "error"));
    try testing.expectEqual(true, m.get("notFound").?.bool);
    // mediaOf gives up when no answer comes.
    for ([_][]const u8{ "sub", "pipe.zip" }) |name| {
        try expectRefused(try mediaOf(&t, try t.path("work/{s}", .{name}), 0), not_regular, name);
    }
    // The session's folder itself.
    try testing.expect(isNull((try mediaOf(&t, work, 0)).get("media")));
}

// The mock of Claude Code sends its sample files as Claude Code does: the files it put in its folder are read whole by
// media.get, and no other file of that folder.
test "the files the mock of claude code sends are read whole and no other" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    _ = try t.projects();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, work, 0o700);
    const files = try t.path("mock-agents/files", .{});
    try mock_claude.runForTests(gpa, io, try t.transcriptOf("s1"), "s1", work, files, "/mock:files");
    try write(try t.path("mock-agents/files/other.txt", .{}), "x");

    try repo(&t);
    try followS1(&t, work);
    try testing.expectEqual(4, scenario.SAMPLES.len);
    for (scenario.SAMPLES) |sample| {
        const got = try wholeOf(&t, try t.path("mock-agents/files/{s}", .{sample.name}));
        const ext = media.extname(sample.name);
        const want = if (std.mem.eql(u8, ext, ".png")) "image/png" else if (std.mem.eql(u8, ext, ".mp4")) "video/mp4" else "application/octet-stream";
        try testing.expectEqualStrings(want, got.mime);
        try testing.expect(std.mem.eql(u8, got.bytes, sample.data));
    }
    const m = try mediaOf(&t, try t.path("mock-agents/files/other.txt", .{}), 0);
    try testing.expect(isNull(m.get("media")));
}

/// A page of s1's conversation, as the screen reads it: the latest (`before` null), or the one before `before`.
fn pageOf(t: *Test, before: ?i64) !json.Value {
    const a = t.alloc();
    var m = try json.from(a, .{ .type = "transcript.get", .requestId = "r", .sessionId = "s1", .limit = 80, .turns = true });
    if (before) |b| try json.put(a, &m, "before", .{ .int = b });
    try t.fromHub(m);
    return t.next("transcript.page");
}

// /mock:older-page-error: with the mocks on, the read of an older page that the mock of Claude Code made fail fails
// once; the latest page and the read after it go through. With the real agents, the daemon does not look for the mark.
test "the older page the mock made fail fails once with the mocks on and not without them" {
    var tmp = try fs.TempDir.init(io, gpa, "gasho-older-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const home = try std.fmt.allocPrint(a, "{s}/mock-agents", .{tmp.path});
    const transcript = try std.fmt.allocPrint(a, "{s}/s1.jsonl", .{tmp.path});
    const work = try std.fmt.allocPrint(a, "{s}/work", .{tmp.path});
    try fs.makeDirs(io, work, 0o700);
    // The scenario's turn, then another: the second page.
    for ([_][]const u8{ "/mock:older-page-error", "/mock:plain" }) |prompt| {
        try mock_claude.runForTests(gpa, io, transcript, "s1", work, try std.fmt.allocPrint(a, "{s}/files", .{home}), prompt);
    }
    const copy = struct {
        fn of(t: *Test, from: []const u8) !void {
            _ = try t.projects();
            try t.write(try t.transcriptOf("s1"), try fs.readFile(t.alloc(), io, from));
        }
    }.of;

    const start = start: {
        var t: Test = undefined;
        try t.init(.{ .mock_home = home });
        defer t.deinit();
        try copy(&t, transcript);
        try followS1(&t, work);
        const latest = try pageOf(&t, null);
        try testing.expect(isNull(latest.get("error")));
        // The first turn begins before the latest page, the second in it: the screen reads back to the first.
        const start = try num(latest, "start");
        const turns = latest.get("turns").?.array.items;
        try testing.expectEqual(0, try num(turns[0], "index"));
        try testing.expect(start > 0);
        try testing.expect(try num(turns[1], "index") >= start);
        const failed = try pageOf(&t, start);
        try testing.expect(std.mem.find(u8, str(failed, "error"), "古いページの読み込みを一度だけ失敗させました") != null);
        const again = try pageOf(&t, start);
        try testing.expect(isNull(again.get("error")));
        try testing.expectEqual(0, try num(again, "start"));
        break :start start;
    };

    var why: Why = .{};
    try mock.failOlderPage(a, io, home, "s1", "x", &why);
    var real: Test = undefined;
    try real.init(.{});
    defer real.deinit();
    try copy(&real, transcript);
    try followS1(&real, work);
    const page = try pageOf(&real, start);
    try testing.expect(isNull(page.get("error")));
    try testing.expectEqual(0, try num(page, "start"));
    try testing.expectEqualStrings("x", (try mock.takeOlderPageError(a, io, home, "s1")).?);
}

test "a file attached in the conversation is read from the sessions attachment folders only" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    _ = try t.projects();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, work, 0o700);
    // s1 had the id s0 before /clear; s2 is another session.
    for ([_][]const u8{ "s0", "s1", "s2" }) |id| try fs.makeDirs(io, try t.path("attachments/{s}", .{id}), 0o700);
    const png = "\x89PNG\r\n\x1a\n";
    const shot = try t.path("attachments/s1/20261208T090000-1-shot.png", .{});
    const old = try t.path("attachments/s0/20261207T090000-1-old.png", .{});
    const others = try t.path("attachments/s2/20261208T090000-1-other.png", .{});
    for ([_][]const u8{ shot, old, others }) |path| try write(path, png);
    const secret = try t.path("secret.png", .{});
    try write(secret, png);
    try symlink(secret, try t.path("attachments/s1/link.png", .{}));
    try symlink(try t.path("attachments/s2", .{}), try t.path("attachments/s1/sub", .{}));
    const message = try json.stringifyAlloc(a, try json.from(a, .{ .type = "user", .cwd = work, .message = .{ .content = try std.fmt.allocPrint(a, "見て\n\n@{s} ", .{shot}) } }));
    try t.write(try t.transcriptOf("s1"), try std.fmt.allocPrint(a, "{s}\n", .{message}));

    const l = try launch(&t);
    try manage(l, "s1", work, &.{"s0"});
    try repo(&t);
    try followS1(&t, work);

    for ([_][]const u8{ shot, old }) |path| {
        const got = try wholeOf(&t, path);
        try testing.expectEqualStrings("image/png", got.mime);
        try testing.expectEqualStrings(png, got.bytes);
    }
    // Another session's, one out of the folders, and those a ".." or a link takes out of them.
    for ([_][]const u8{
        others,
        secret,
        try t.path("attachments/s1//../s2/20261208T090000-1-other.png", .{}),
        try t.path("attachments/s1/link.png", .{}),
        try t.path("attachments/s1/sub/20261208T090000-1-other.png", .{}),
    }) |path| {
        try expectRefused(try mediaOf(&t, path, 0), not_shown, path);
    }
    const m = try mediaOf(&t, try t.path("attachments/s1/gone.png", .{}), 0);
    try testing.expectEqualStrings(gone, str(m, "error"));
    try testing.expectEqual(true, m.get("notFound").?.bool);
}

test "a fifo claude sent is not waited for" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    _ = try t.projects();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, work, 0o700);
    // FIFOs with the name of an image and with none: opening one would wait for a writer.
    for ([_][]const u8{ "x.png", "noext" }) |name| try fifo(&t, try t.path("work/{s}", .{name}));
    try write(try t.path("work/shot.png", .{}), "\x89PNG\r\n\x1a\n");
    try t.write(try t.transcriptOf("s1"), try sendFileCall(&t, work, &.{ "x.png", "noext", "shot.png" }));
    try repo(&t);
    try followS1(&t, work);

    for ([_][]const u8{ "x.png", "noext" }) |name| {
        // mediaOf gives up when no answer comes.
        try expectRefused(try mediaOf(&t, try t.path("work/{s}", .{name}), 0), not_regular, name);
    }
    // A plain file is read as before.
    const got = try wholeOf(&t, try t.path("work/shot.png", .{}));
    try testing.expectEqualStrings("image/png", got.mime);
    try testing.expectEqualStrings("\x89PNG\r\n\x1a\n", got.bytes);
}

test "a file of the sessions folder is read in the encoding that file get asks for" {
    var t: Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const work = try t.path("work", .{});
    try fs.makeDirs(io, work, 0o700);
    try write(try t.path("work/sjis.txt", .{}), "\x93\xfa\x96\x7b\x8c\xea");
    try repo(&t);
    try t.track("s1", work);
    t.d.emitCapabilities();
    try testing.expectEqual(true, (try t.next("capabilities")).get("canReadFileEncodings").?.bool);

    const ask = struct {
        fn of(x: *Test, encoding: ?[]const u8) !json.Value {
            var m = try json.from(x.alloc(), .{ .type = "file.get", .requestId = "r", .sessionId = "s1", .path = "sjis.txt" });
            if (encoding) |e| try json.put(x.alloc(), &m, "encoding", .{ .string = e });
            try x.fromHub(m);
            return x.next("file");
        }
    }.of;
    var file = (try ask(&t, "auto")).get("file").?;
    try testing.expectEqualStrings("日本語", str(file, "text"));
    try testing.expectEqualStrings("Shift_JIS", str(file, "encoding"));
    file = (try ask(&t, null)).get("file").?;
    try testing.expectEqual(true, file.get("binary").?.bool);
    try testing.expect(isNull(file.get("encoding")));
    const refused = try ask(&t, "latin1");
    try testing.expect(isNull(refused.get("file")));
    try testing.expectEqualStrings("この文字コードでは読めません：latin1", str(refused, "error"));
}
