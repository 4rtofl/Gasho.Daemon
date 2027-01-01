// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A session of Codex as the Gasho server and the control socket use it (daemon/codex/tests.rs), with a stand-in
//! `codex` that starts a stand-in for its app-server.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const clone = @import("../base/clone.zig").clone;
const config = @import("../core/config.zig");
const hubs = @import("../core/hub.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const protocol = @import("../proto/protocol.zig");
const state = @import("../session/state.zig");
const session_area = @import("../session/area.zig");
const launched_mod = @import("../session/launched.zig");
const wiring_mod = @import("../session/wiring.zig");
const launch_zig = @import("../session/launch.zig");
const terminal = @import("../session/terminal.zig");
const session_args = @import("../session/session_args.zig");
const codex_area = @import("area.zig");
const accounts_area = @import("../system/accounts_area.zig");
const orchestration_area = @import("../system/orchestration_area.zig");
const orchestration_call = @import("../system/orchestration_call.zig");
const managed = @import("../session/managed.zig");
const mcp = @import("../visual/mcp.zig");
const fake = @import("fake_server.zig");

const io = testing.io;
const gpa = testing.allocator;
const Value = json.Value;
const FakeAppServer = fake.FakeAppServer;
const THREAD = fake.THREAD;
const T = "\"" ++ THREAD ++ "\"";

// ---- no terminal: a session of Codex has none --------------------------------------------------------------------

const NoTerminals = struct {
    const Why = @import("../base/why.zig").Why;

    fn start(_: *anyopaque, a: Allocator, _: terminal.TerminalStart, why: *Why) terminal.Error!i64 {
        return why.fail(a, "no terminal", .{});
    }
    fn screen(_: *anyopaque, a: Allocator, _: []const u8, why: *Why) terminal.Error!terminal.Screen {
        return why.fail(a, "no terminal", .{});
    }
    fn keys(_: *anyopaque, a: Allocator, _: []const u8, _: []const []const u8, why: *Why) terminal.Error!void {
        return why.fail(a, "no terminal", .{});
    }
    fn paste(_: *anyopaque, a: Allocator, _: []const u8, _: []const u8, why: *Why) terminal.Error!void {
        return why.fail(a, "no terminal", .{});
    }
    fn kill(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!void {}
    fn live(_: *anyopaque, _: Allocator) terminal.Error![]const terminal.Named {
        return &.{};
    }
    fn hello(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!?terminal.HostHello {
        return null;
    }
    fn zellijSessions(_: *anyopaque, _: Allocator) terminal.Error![]const []const u8 {
        return &.{};
    }
    fn useZellij(_: *anyopaque, _: []const u8) terminal.Error!void {}
    fn inOwnScope(_: *anyopaque, _: Allocator, _: []const u8, command: []const []const u8) terminal.Error![]const []const u8 {
        return command;
    }

    const vtable: terminal.SessionTerminal.VTable = .{
        .start = start,
        .screen = screen,
        .keys = keys,
        .paste = paste,
        .kill = kill,
        .live = live,
        .hello = hello,
        .zellijSessions = zellijSessions,
        .useZellij = useZellij,
        .inOwnScope = inOwnScope,
    };
    var nothing: u8 = 0;
    const interface: terminal.SessionTerminal = .{ .context = &nothing, .vtable = &vtable };
};

// ---- the daemon of a test ----------------------------------------------------------------------------------------

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    dir: []const u8,
    server: *FakeAppServer,
    folder: []const u8,
    /// The daemon's codex_acp_bin: none by default.
    codex_acp: []const u8 = "/nonexistent/gasho-test-codex-acp",
    /// The program of Gasho's MCP server: none by default.
    mcp_program: ?[]const u8 = null,
    d: *Daemon = undefined,
    running: bool = false,
    /// What has been sent to the Gasho server.
    seen: std.ArrayList(Value) = .empty,

    /// A `codex` that is logged in, and whose app-server is the stand-in.
    fn init(f: *Fixture) !void {
        f.* = .{ .arena = .init(gpa), .tmp = try .init(io, gpa, "gasho-cd-"), .dir = undefined, .server = undefined, .folder = undefined };
        f.dir = f.tmp.path;
        const al = f.a();
        const socket = try f.path("s.sock");
        f.server = try FakeAppServer.start(gpa, io, socket);
        const answer = try f.stringify(.{ .status = "started", .socketPath = socket });
        try util.writeProgram(io, try f.path("codex"), try std.fmt.allocPrint(
            al,
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) echo '{s}';;\nesac\n",
            .{answer},
        ));
        f.folder = try f.path("work");
        try fs.makeDirs(io, f.folder, 0o700);
    }

    fn a(f: *Fixture) Allocator {
        return f.arena.allocator();
    }

    fn path(f: *Fixture, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(f.a(), "{s}/{s}", .{ f.dir, name });
    }

    fn stringify(f: *Fixture, x: anytype) ![]const u8 {
        return json.stringifyAlloc(f.a(), try json.from(f.a(), x));
    }

    fn daemon(f: *Fixture) !void {
        const cfg: config.DaemonConfig = .{
            .hub_url = "ws://127.0.0.1:1",
            .server = null,
            .machine_id = "m",
            .token = "t",
            .hook_port = 0,
            .hook_secret = null,
            .claude_dir = try f.path("claude-dir"),
            .claude_bin = try f.path("no-claude"),
            .codex_bin = try f.path("codex"),
            .agy_bin = "/nonexistent/gasho-test-agy",
            .qwen_bin = "/nonexistent/gasho-test-qwen",
            .codex_acp_bin = f.codex_acp,
            .agy_hooks_file = try f.path("agy-hooks.json"),
            .agy_home = try f.path("agy-home"),
            .codex_home = null,
            .accounts_dir = null,
            .automations_dir = null,
            .reactions_dir = try f.path("reactions"),
            .poll_interval_ms = 60_000,
            .state_dir = f.dir,
            .plugin_data_dir = try f.path("plugin-data"),
            .plugin_cache_dir = try f.path("plugin-cache"),
            .run_plugins = false,
            .gh_bin = "gh",
            .attachments_dir = try f.path("attachments"),
            .claude_tmp_dir = try f.path("claude-tmp"),
            .hibernate_after_ms = null,
            .mock_home = null,
        };
        f.d = try Daemon.create(gpa, io, cfg);
        f.running = true;
        const c = try state.Central.create(f.d);
        f.d.session.central = c;
        f.d.hub.ready.store(true, .seq_cst);
        f.d.hub.gained = null;
        const l = try launched_mod.Launched.create(c, NoTerminals.interface, "/x/gasho-terminal-host");
        f.d.session.launched = l;
        c.launched = l;
        l.plugin_dir = try f.path("claude-plugin");
        l.mcp_program = f.mcp_program;
        f.d.session.wiring = try wiring_mod.Wiring.create(l);
        try f.d.session.wiring.?.startScreens();
        try accounts_area.init(f.d);
        try orchestration_area.init(f.d);
        try codex_area.init(f.d);
        c.mutex.lockUncancelable(io);
        c.refreshed = true;
        c.mutex.unlock(io);
    }

    fn close(f: *Fixture) void {
        if (!f.running) return;
        f.running = false;
        codex_area.stop(f.d);
        f.d.session.central.?.stop();
        f.d.tasks.cancel(io);
        f.d.destroy();
    }

    fn deinit(f: *Fixture) void {
        f.close();
        f.server.stop();
        f.seen.deinit(gpa);
        f.tmp.deinit();
        f.arena.deinit();
    }

    /// Takes what has been sent to the Gasho server since the last look.
    fn sentNow(f: *Fixture) !void {
        const h = f.d.hub;
        h.mutex.lockUncancelable(io);
        defer h.mutex.unlock(io);
        for (h.out.items) |text| {
            defer gpa.free(text);
            try f.seen.append(gpa, try json.parse(f.a(), try f.a().dupe(u8, text)));
        }
        h.out.clearRetainingCapacity();
    }

    /// A message of the Gasho server's, as its JSON.
    fn onHub(f: *Fixture, value: anytype) !void {
        const in = try gpa.create(hubs.Incoming);
        in.* = .{ .arena = .init(gpa), .msg = undefined };
        const al = in.arena.allocator();
        const text = try json.stringifyAlloc(al, try json.from(al, value));
        in.msg = hubs.messageOf(al, text) orelse {
            in.deinit();
            return error.NotAMessage;
        };
        f.d.onHubMessage(in);
    }

    const Wait = struct {
        left: u32 = 4000,

        fn tick(w: *Wait, what: []const u8) !void {
            if (w.left == 0) {
                std.debug.print("timed out waiting: {s}\n", .{what});
                return error.TestTimeout;
            }
            w.left -= 1;
            try io.sleep(.fromMilliseconds(5), .awake);
        }
    };

    /// The message of the type `kind` whose `key` is `value`, once one was sent.
    fn message(f: *Fixture, kind: []const u8, key: []const u8, value: []const u8) !Value {
        var w: Wait = .{};
        while (true) {
            try f.sentNow();
            for (f.seen.items) |m| {
                if (std.mem.eql(u8, str(m, "type"), kind) and std.mem.eql(u8, str(m, key), value)) return m;
            }
            try w.tick(value);
        }
    }

    /// Sends `m` and waits for the command.result of its requestId.
    fn ask(f: *Fixture, m: anytype) !Value {
        try f.onHub(m);
        const r = try f.message("command.result", "requestId", m.requestId);
        return r.get("result").?;
    }

    fn lastSessions(f: *Fixture) []const Value {
        var i = f.seen.items.len;
        while (i > 0) {
            i -= 1;
            const m = f.seen.items[i];
            if (std.mem.eql(u8, str(m, "type"), "sessions")) return m.get("sessions").?.array.items;
        }
        return &.{};
    }

    fn listed(f: *Fixture, id: []const u8) ?Value {
        for (f.lastSessions()) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
        return null;
    }

    /// The agents of the last capabilities that told Codex, once one did.
    fn codexTold(f: *Fixture) ?Value {
        var i = f.seen.items.len;
        while (i > 0) {
            i -= 1;
            const m = f.seen.items[i];
            if (!std.mem.eql(u8, str(m, "type"), "capabilities")) continue;
            const agents = m.get("agents") orelse continue;
            if (agents.get("codex")) |c| if (c == .object) return c;
        }
        return null;
    }

    fn control(f: *Fixture, req: anytype) !Value {
        const al = f.a();
        const v = try json.from(al, req);
        return session_area.onControl(f.d, al, str(v, "op"), v) orelse error.NotTaken;
    }

    fn called(f: *Fixture, method: []const u8) []const Value {
        return f.server.called(f.a(), method);
    }

    fn untilCalled(f: *Fixture, method: []const u8, n: usize) !void {
        var w: Wait = .{};
        while (f.called(method).len < n) try w.tick(method);
    }

    const Fixed = struct {
        text: []const u8,
        err: bool,

        fn call(ctx: ?*anyopaque, al: Allocator, _: Value, _: *FakeAppServer) fake.Reply {
            const x: *Fixed = @ptrCast(@alignCast(ctx.?));
            if (x.err) return .{ .err = x.text };
            return .{ .ok = json.parse(al, x.text) catch @panic("bad JSON of a test") };
        }
    };

    fn answers(f: *Fixture, method: []const u8, result: []const u8) !void {
        const x = try f.a().create(Fixed);
        x.* = .{ .text = result, .err = false };
        f.server.handle(method, .{ .ctx = x, .call = Fixed.call });
    }

    fn fails(f: *Fixture, method: []const u8, why: []const u8) !void {
        const x = try f.a().create(Fixed);
        x.* = .{ .text = why, .err = true };
        f.server.handle(method, .{ .ctx = x, .call = Fixed.call });
    }

    fn expect(f: *Fixture, want: []const u8, got: ?Value) !void {
        const w = try json.parse(f.a(), want);
        const g = got orelse Value.null;
        if (!w.eql(g)) {
            std.debug.print("want {s}\ngot  {s}\n", .{ want, try json.stringifyAlloc(f.a(), g) });
            return error.TestExpectedEqual;
        }
    }

    /// The rule a thread is started with, without tools.
    fn rule(f: *Fixture) ![]const u8 {
        return session_args.codexInstructions(f.a(), try f.path("claude-plugin"), .{});
    }

    fn sessionsNow(f: *Fixture) []const protocol.SessionInfo {
        return f.d.codex.sessions.?.sessions(f.a());
    }
};

fn str(v: Value, key: []const u8) []const u8 {
    return util.strOf(v.get(key)) orelse "";
}

/// session.launch of Codex from Gasho's screen.
fn launchCodex(cwd: []const u8, id: []const u8, account: ?[]const u8) struct {
    type: []const u8,
    requestId: []const u8,
    cwd: []const u8,
    trust: bool,
    agent: []const u8,
    account: ?[]const u8,
} {
    return .{ .type = "session.launch", .requestId = id, .cwd = cwd, .trust = true, .agent = "codex", .account = account };
}

/// An input of text from Gasho's screen.
fn input(id: []const u8, text: []const u8) struct {
    type: []const u8,
    requestId: []const u8,
    sessionId: []const u8,
    text: []const u8,
} {
    return .{ .type = "session.input", .requestId = id, .sessionId = THREAD, .text = text };
}

const EFFORTS_LOW_HIGH = "[{\"reasoningEffort\":\"low\",\"description\":\"\"},{\"reasoningEffort\":\"high\",\"description\":\"\"}]";
const OPERATIONS = "\"files\",\"skills\",\"shell\",\"fork\",\"background\",\"simplify\",\"plan\",\"goal\",\"orchestration\"";

// ---- tests ---------------------------------------------------------------------------------------------------------

test "a_session_of_codex_is_started_listed_read_typed_into_and_removed_as_from_gashos_screen" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const al = f.a();

    const r = try f.ask(.{
        .type = "session.launch",
        .requestId = "launch",
        .cwd = f.folder,
        .name = " 調査 ",
        .trust = true,
        .agent = "codex",
        // An alias of Claude Code's, as a plugin may send with any agent: left, as before.
        .model = "opus",
    });
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", r);
    // With the rule, which points to the skill of the plugin the daemon starts Claude Code with.
    try f.expect(try f.stringify(.{ .cwd = f.folder, .developerInstructions = try f.rule() }), f.called("thread/start")[0]);
    try f.expect("{\"threadId\":" ++ T ++ ",\"name\":\"調査\"}", f.called("thread/name/set")[0]);
    try f.sentNow();
    const s = f.listed(THREAD).?;
    try testing.expectEqualStrings("codex", str(s, "agent"));
    try f.expect("true", s.get("managed"));
    try testing.expectEqualStrings("調査", str(s, "name"));
    // A session launched from a command of the thread (CODEX_THREAD_ID) has it as its parent.
    const parent = (try launch_zig.parentAt(f.d.session.launched.?, al, THREAD)).?;
    try testing.expectEqualStrings(THREAD, parent.session_id);
    try testing.expectEqualStrings(f.folder, parent.cwd);
    // As the TypeScript version keeps it.
    const kept = try json.parse(al, try fs.readFile(al, io, try f.path("codex-threads.json")));
    try testing.expectEqualStrings(THREAD, str(kept.array.items[0], "threadId"));
    try testing.expectEqualStrings(f.folder, str(kept.array.items[0], "cwd"));
    try testing.expectEqualStrings("調査", str(kept.array.items[0], "name"));

    // An input with what only Claude Code switches: the text goes, the switch is said to be left.
    const typed = try f.ask(.{ .type = "session.input", .requestId = "input", .sessionId = THREAD, .text = " こんにちは ", .model = "opus", .fast = true });
    try f.expect("true", typed.get("ok"));
    try f.expect("[\"model\",\"fast\"]", typed.get("unapplied"));
    // Its model is not known to have Codex's.
    try testing.expect(std.mem.indexOf(u8, str(typed, "warning"), "Fast") != null);
    try testing.expectEqualStrings("こんにちは", str(f.called("turn/start")[0].get("input").?.array.items[0], "text"));

    try f.onHub(.{ .type = "transcript.get", .requestId = "page", .sessionId = THREAD, .limit = 80 });
    const page = try f.message("transcript.page", "requestId", "page");
    try f.expect("0", page.get("total"));
    try testing.expect(page.get("error") == null);

    // What the conversation gains reaches the browsers, and the turn's events the notifications.
    f.server.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"こんにちは！\"}}");
    f.server.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\"}}");
    var w: Fixture.Wait = .{};
    const stop = stop: while (true) {
        try f.sentNow();
        for (f.seen.items) |m| {
            if (!std.mem.eql(u8, str(m, "type"), "hook")) continue;
            if (std.mem.eql(u8, str(m.get("event").?, "event"), "Stop")) break :stop m.get("event").?;
        }
        try w.tick("the Stop");
    };
    const append = try f.message("transcript.append", "sessionId", THREAD);
    try testing.expectEqualStrings("m1", str(append.get("entries").?.array.items[0], "uuid"));
    try testing.expectEqualStrings("こんにちは！", str(stop, "summary"));
    try testing.expectEqualStrings(THREAD, str(stop, "sessionId"));

    // Its work in the background is listed, and stopped from the list: none runs now.
    try f.expect("[" ++ OPERATIONS ++ "]", f.codexTold().?.get("operations"));
    try f.expect("{\"ok\":true}", try f.ask(.{ .type = "session.stopTask", .requestId = "stop", .sessionId = THREAD }));

    // Codex's sessions hibernate and come back as threads of the app-server, not as those Gasho keeps in managed.json.
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", try f.ask(.{ .type = "session.wake", .requestId = "wake", .sessionId = THREAD }));
    // It is not hibernated: nothing to load again.
    try testing.expectEqual(@as(usize, 0), f.called("thread/resume").len);
    try testing.expect(!f.d.session.launched.?.has(THREAD));
    // "/" offers compacting it and Codex's skills for its folder.
    try f.answers("skills/list", "{\"data\":[{\"cwd\":\"/work\",\"errors\":[],\"skills\":[{\"name\":\"review-agent\",\"description\":\"Review\",\"path\":\"/s/review/SKILL.md\",\"enabled\":true,\"scope\":\"system\"}]}]}");
    const skills = try f.ask(.{ .type = "session.skills", .requestId = "skills", .sessionId = THREAD });
    try f.expect("{\"ok\":true,\"skills\":[{\"name\":\"compact\",\"description\":\"これまでの会話を要約して、コンテキストを空けます\"},{\"name\":\"review-agent\",\"description\":\"Review\"}]}", skills);
    try f.expect(try f.stringify([_][]const u8{f.folder}), f.called("skills/list")[0].get("cwds"));
    const answered = try f.ask(.{ .type = "permission.answer", .requestId = "answer", .sessionId = THREAD, .permissionId = "codex-1", .decision = "allow" });
    try testing.expectEqualStrings("この確認は、すでに答えが出ています。", str(answered, "error"));

    // The control socket lists it, and takes inputs and names for it.
    const list = try rows(&f);
    try f.expect(try std.fmt.allocPrint(al, "[{{\"sessionId\":\"{s}\",\"name\":\"調査\",\"cwd\":{s},\"agent\":\"codex\",\"status\":\"busy\"}}]", .{ THREAD, try f.stringify(f.folder) }), list);
    try f.expect("{\"ok\":true}", try f.control(.{ .op = "session.rename", .sessionId = THREAD, .name = "続き" }));
    try testing.expectEqualStrings("続き", str(f.called("thread/name/set")[1], "name"));

    try f.expect("{\"ok\":true}", try f.ask(.{ .type = "session.remove", .requestId = "remove", .sessionId = THREAD }));
    try testing.expectEqual(@as(usize, 1), f.called("thread/unsubscribe").len);
    try testing.expect(!f.d.codex.sessions.?.has(THREAD));
}

test "a_session_of_codex_has_its_turns_their_titles_and_its_inputs_waiting_as_claude_codes_do" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const r = try f.ask(.{ .type = "session.launch", .requestId = "launch", .cwd = f.folder, .name = "めくる", .trust = true, .agent = "codex" });
    try f.expect("true", r.get("ok"));
    try f.onHub(.{ .type = "transcript.get", .requestId = "page", .sessionId = THREAD, .limit = 80, .turns = true });
    const page = try f.message("transcript.page", "requestId", "page");
    try f.expect("[]", page.get("turns"));

    try f.expect("false", (try f.ask(input("i1", "挨拶して"))).get("queued"));
    // Sent while the thread works: it waits, listed, and may be cancelled.
    try f.expect("true", (try f.ask(input("i2", "あとで"))).get("queued"));
    try f.expect("true", (try f.ask(input("i3", "それから"))).get("queued"));
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    try f.expect("[{\"id\":\"i2\",\"text\":\"あとで\",\"next\":true},{\"id\":\"i3\",\"text\":\"それから\",\"next\":true}]", f.listed(THREAD).?.get("queuedInputs"));
    try f.expect("{\"ok\":true}", try f.ask(.{ .type = "session.cancelInput", .requestId = "cancel", .sessionId = THREAD, .inputId = "i2" }));
    const again = try f.ask(.{ .type = "session.cancelInput", .requestId = "again", .sessionId = THREAD, .inputId = "i2" });
    try f.expect("false", again.get("ok"));

    // The turn begins with the person's message, and ends with a reply whose mark titles it (without Claude Code).
    f.server.notify("item/completed", "{\"item\":{\"type\":\"userMessage\",\"id\":\"u1\",\"content\":[{\"type\":\"text\",\"text\":\"挨拶して\"}]}}");
    f.server.notify("item/completed", "{\"item\":{\"type\":\"agentMessage\",\"id\":\"m1\",\"text\":\"✅ 完了: 挨拶した\\n\\nこんにちは！\"}}");
    f.server.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\"}}");
    var w: Fixture.Wait = .{};
    var first: ?Value = null;
    const titled = titled: while (true) {
        try f.sentNow();
        first = null;
        for (f.seen.items) |m| {
            if (!std.mem.eql(u8, str(m, "type"), "transcript.turn")) continue;
            if (first == null) first = m;
            const t = m.get("turn").?.get("title") orelse continue;
            if (t == .object) break :titled m;
        }
        try w.tick("the title");
    };
    try testing.expectEqualStrings(THREAD, str(first.?, "sessionId"));
    const told = first.?.get("turn").?;
    try testing.expectEqualStrings("u1", str(told, "uuid"));
    try testing.expectEqualStrings("挨拶して", str(told, "prompt"));
    try testing.expect(told.get("title") == null);
    try f.expect("{\"text\":\"挨拶した\",\"state\":\"done\",\"by\":\"mark\"}", titled.get("turn").?.get("title"));
    try testing.expectEqualStrings("✅ 完了: 挨拶した", str(titled.get("turn").?, "answer"));
    // A page asked for again has the title.
    try f.onHub(.{ .type = "transcript.get", .requestId = "page2", .sessionId = THREAD, .limit = 80, .turns = true });
    const page2 = try f.message("transcript.page", "requestId", "page2");
    try testing.expectEqualStrings("挨拶した", str(page2.get("turns").?.array.items[0].get("title").?, "text"));
}

test "once_codex_lists_its_models_its_sessions_switch_the_model_and_effort_level_and_claude_codes_stay_as_they_were" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.answers("model/list", "{\"data\":[{\"id\":\"gpt-a\",\"model\":\"gpt-a\",\"displayName\":\"GPT-A\",\"supportedReasoningEfforts\":[{\"reasoningEffort\":\"low\"},{\"reasoningEffort\":\"high\"}],\"defaultReasoningEffort\":\"low\"}],\"nextCursor\":null}");
    try f.daemon();
    const r = try f.ask(.{ .type = "session.launch", .requestId = "launch", .cwd = f.folder, .agent = "codex" });
    try f.expect("true", r.get("ok"));
    // Before the models are read, Codex's sessions switch nothing.
    const first: Value = for (f.seen.items) |m| {
        if (!std.mem.eql(u8, str(m, "type"), "capabilities")) continue;
        const c = m.get("agents").?.get("codex") orelse continue;
        if (c == .object) break c;
    } else return error.NoCapabilities;
    try f.expect("[" ++ OPERATIONS ++ "]", first.get("operations"));
    try testing.expect(first.get("models") == null);

    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        if (f.codexTold()) |c| if (c.get("models") != null) break;
        try w.tick("the models");
    }
    const codex = f.codexTold().?;
    try f.expect("[" ++ OPERATIONS ++ ",\"model\",\"effort\"]", codex.get("operations"));
    try f.expect("[{\"id\":\"gpt-a\",\"name\":\"GPT-A\",\"efforts\":[\"low\",\"high\"],\"defaultEffort\":\"low\"}]", codex.get("models"));
    var i = f.seen.items.len;
    while (i > 0) {
        i -= 1;
        if (!std.mem.eql(u8, str(f.seen.items[i], "type"), "capabilities")) continue;
        if (f.seen.items[i].get("agents").?.get("claude")) |claude| try testing.expect(claude == .null or claude.get("models") == null);
        break;
    }

    const unknown = try f.ask(.{ .type = "session.input", .requestId = "unknown", .sessionId = THREAD, .text = "続けて", .agentModel = "gpt-z", .agentEffort = "high" });
    try testing.expectEqualStrings("このモデルは、この working server の Codex にありません。", str(unknown, "error"));
    // What only Claude Code switches is still left as it is.
    const switched = try f.ask(.{ .type = "session.input", .requestId = "switch", .sessionId = THREAD, .text = "続けて", .model = "opus", .agentModel = "gpt-a", .agentEffort = "high" });
    try f.expect("{\"ok\":true,\"queued\":false,\"unapplied\":[\"model\"]}", switched);
    const call = f.called("turn/start")[0];
    try testing.expectEqualStrings("gpt-a", str(call, "model"));
    try testing.expectEqualStrings("high", str(call, "effort"));
    while (true) {
        try f.sentNow();
        if (f.listed(THREAD)) |s| {
            if (std.mem.eql(u8, str(s, "model"), "gpt-a") and std.mem.eql(u8, str(s, "agentEffort"), "high")) break;
        }
        try w.tick("the session");
    }
}

/// Each turn ends as soon as it starts.
fn endsAtOnce(_: ?*anyopaque, al: Allocator, _: Value, server: *FakeAppServer) fake.Reply {
    const id = std.fmt.allocPrint(al, "turn-{d}", .{server.called(al, "turn/start").len}) catch @panic("oom");
    const done = std.fmt.allocPrint(al, "{{\"turn\":{{\"id\":\"{s}\",\"status\":\"completed\"}}}}", .{id}) catch @panic("oom");
    server.notify("turn/completed", done);
    server.notify("thread/status/changed", "{\"status\":{\"type\":\"idle\"}}");
    return .{ .ok = json.parse(al, done) catch @panic("bad JSON of a test") };
}

test "a_text_that_starts_with_an_exclamation_mark_runs_in_codexs_shell_only_when_typed_in_gashos_screen" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "codex", .trust = true });
    try testing.expectEqualStrings(THREAD, str(r, "sessionId"));
    f.server.handle("turn/start", .{ .call = endsAtOnce });

    // From the control socket (gasho-daemon session send, or a model in Codex's sandbox that runs it): a message.
    var sent = try f.control(.{ .op = "session.input", .sessionId = THREAD, .text = "!rm -rf ~/work" });
    try f.expect("true", sent.get("ok"));
    try testing.expectEqualStrings("!rm -rf ~/work", str(f.called("turn/start")[0].get("input").?.array.items[0], "text"));
    sent = try f.control(.{ .op = "session.input", .sessionId = THREAD, .text = "!" });
    try f.expect("true", sent.get("ok"));
    try f.untilCalled("turn/start", 2);
    try testing.expectEqualStrings("!", str(f.called("turn/start")[1].get("input").?.array.items[0], "text"));
    try testing.expectEqual(@as(usize, 0), f.called("thread/shellCommand").len);

    // From Gasho's screen: the shell.
    var w: Fixture.Wait = .{};
    while (f.sessionsNow()[0].status != .idle) try w.tick("idle");
    try f.expect("true", (try f.ask(input("shell", "!ls -la"))).get("ok"));
    const shell = f.called("thread/shellCommand");
    try testing.expectEqual(@as(usize, 1), shell.len);
    try f.expect("{\"threadId\":" ++ T ++ ",\"command\":\"ls -la\"}", shell[0]);
    try testing.expectEqual(@as(usize, 2), f.called("turn/start").len);

    // A command for the shell takes no files, as in Claude Code.
    const files = try f.ask(.{ .type = "session.input", .requestId = "shell-with-files", .sessionId = THREAD, .text = "!cat", .files = [_]struct { name: []const u8, data: []const u8 }{.{ .name = "a.txt", .data = "YQ==" }} });
    try testing.expectEqualStrings("シェルのコマンド（「!」で始まる入力）には、ファイルを添付できません。", str(files, "error"));
    try testing.expectEqual(@as(usize, 1), f.called("thread/shellCommand").len);
}

const LAUNCHED = "{\"ok\":true,\"sessionId\":" ++ T ++ "}";

fn controlLaunch(f: *Fixture, effort: ?[]const u8, model: ?[]const u8) !Value {
    var req = try json.from(f.a(), .{ .op = "session.launch", .cwd = f.folder, .agent = "codex" });
    if (effort) |e| try json.put(f.a(), &req, "effort", .{ .string = e });
    if (model) |m| try json.put(f.a(), &req, "model", .{ .string = m });
    return session_area.onControl(f.d, f.a(), "session.launch", req) orelse error.NotTaken;
}

test "codex_starts_at_the_effort_level_session_launch_names_and_otherwise_at_its_own_default" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try f.answers("config/read", "{\"config\":{\"model\":\"gpt-test\"}}");
    try f.answers("model/list", "{\"data\":[{\"id\":\"gpt-test\",\"model\":\"gpt-test\",\"isDefault\":true,\"supportedReasoningEfforts\":" ++ EFFORTS_LOW_HIGH ++ "}]}");
    // The Gasho server's default is Claude Code's, and Codex does not get it.
    try f.onHub(.{ .type = "launch.defaults", .effort = "low" });
    try f.expect(LAUNCHED, try controlLaunch(&f, null, null));
    try f.expect(LAUNCHED, try controlLaunch(&f, "high", null));
    const refused = try controlLaunch(&f, "xhigh", null);
    try f.expect("false", refused.get("ok"));
    try testing.expectEqualStrings("Codex のセッションを起動できませんでした：Codex（gpt-test）は Effort「xhigh」を受け付けません。受け付けるのは low・high です。", str(refused, "error"));
    // From Gasho's screen, as before: its effort level is not given to Codex.
    try f.expect(LAUNCHED, try f.ask(.{ .type = "session.launch", .requestId = "launch", .cwd = f.folder, .trust = true, .agent = "codex", .effort = "high" }));
    const started = f.called("thread/start");
    try testing.expectEqual(@as(usize, 3), started.len);
    const plain = try f.stringify(.{ .cwd = f.folder, .developerInstructions = try f.rule() });
    try f.expect(plain, started[0]);
    try f.expect(try f.stringify(.{ .cwd = f.folder, .config = .{ .model_reasoning_effort = "high" }, .developerInstructions = try f.rule() }), started[1]);
    try f.expect(plain, started[2]);
    // config/read once a launch: the rule and the effort level are taken from one reading.
    try testing.expectEqual(@as(usize, 4), f.called("config/read").len);
}

const TWO_MODELS = "{\"data\":[{\"id\":\"gpt-a\",\"model\":\"gpt-a\",\"isDefault\":true,\"supportedReasoningEfforts\":" ++ EFFORTS_LOW_HIGH ++ "},{\"id\":\"gpt-b\",\"model\":\"gpt-b\",\"isDefault\":false,\"supportedReasoningEfforts\":[{\"reasoningEffort\":\"low\",\"description\":\"\"},{\"reasoningEffort\":\"max\",\"description\":\"\"}]}]}";

fn defaults(f: *Fixture, model: []const u8, effort: []const u8) !void {
    try f.onHub(.{ .type = "agent.defaults", .defaults = .{ .codex = .{ .model = model, .effort = effort } } });
}

test "codex_starts_with_the_defaults_of_agent_defaults_from_the_screen_and_the_control_socket_alike" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try f.answers("config/read", "{\"config\":{\"model\":null}}");
    try f.answers("model/list", TWO_MODELS);
    try defaults(&f, "gpt-b", "max");
    try f.expect(LAUNCHED, try f.ask(launchCodex(f.folder, "launch", null)));
    try f.expect(LAUNCHED, try controlLaunch(&f, null, null));
    // --effort goes before the default effort level.
    try f.expect(LAUNCHED, try controlLaunch(&f, "low", null));

    // Ones the working server's Codex does not offer are left out, and the launch says why.
    try defaults(&f, "gpt-gone", "max");
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ ",\"warning\":\"既定のモデル「gpt-gone」は、この working server の Codex にないため、使わずに起動しました。既定の Effort「max」は、Codex（gpt-a）では選べないため、使わずに起動しました。\"}", try controlLaunch(&f, null, null));
    // Forgotten when the Gasho server connects again, until it tells them.
    session_area.onReady(f.d);
    try f.expect(LAUNCHED, try controlLaunch(&f, null, null));
    const rule = try f.rule();
    const b = try f.stringify(.{ .cwd = f.folder, .model = "gpt-b", .config = .{ .model_reasoning_effort = "max" }, .developerInstructions = rule });
    const plain = try f.stringify(.{ .cwd = f.folder, .developerInstructions = rule });
    const started = f.called("thread/start");
    try testing.expectEqual(@as(usize, 5), started.len);
    try f.expect(b, started[0]);
    try f.expect(b, started[1]);
    try f.expect(try f.stringify(.{ .cwd = f.folder, .model = "gpt-b", .config = .{ .model_reasoning_effort = "low" }, .developerInstructions = rule }), started[2]);
    try f.expect(plain, started[3]);
    try f.expect(plain, started[4]);
}

fn screenLaunch(f: *Fixture, id: []const u8, model: []const u8) !Value {
    return f.ask(.{ .type = "session.launch", .requestId = id, .cwd = f.folder, .trust = true, .agent = "codex", .model = model });
}

fn errorHas(r: Value, part: []const u8) !void {
    try testing.expectEqual(false, Value.asBool(r.get("ok")).?);
    if (std.mem.indexOf(u8, str(r, "error"), part) == null) {
        std.debug.print("no \"{s}\" in: {s}\n", .{ part, str(r, "error") });
        return error.TestExpectedError;
    }
}

// 4rtofl/Gasho.Daemon#499: the model a launch names is one Codex offers with the account.
test "a_launch_of_codex_starts_on_the_model_it_names_and_not_at_all_on_one_codex_does_not_offer" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try f.answers("config/read", "{\"config\":{\"model\":\"gpt-a\"}}");
    try f.answers("model/list", TWO_MODELS);
    try defaults(&f, "gpt-a", "max");
    // The default model of launch.defaults is Claude Code's: Codex does not get it.
    try f.onHub(.{ .type = "launch.defaults", .model = "claude-mythos-5-2" });
    // The default effort level stays the default of the model asked for.
    try f.expect(LAUNCHED, try controlLaunch(&f, null, "gpt-b"));
    try f.expect(LAUNCHED, try screenLaunch(&f, "there", "gpt-b"));
    try f.expect(LAUNCHED, try controlLaunch(&f, "low", "gpt-b"));
    const started = f.called("thread/start");
    try testing.expectEqual(@as(usize, 3), started.len);
    for (started, [_][]const u8{ "max", "max", "low" }) |x, effort| {
        try testing.expectEqualStrings("gpt-b", str(x, "model"));
        try testing.expectEqualStrings(effort, str(x.get("config").?, "model_reasoning_effort"));
    }
    // An effort level the model asked for does not have.
    try errorHas(try controlLaunch(&f, "high", "gpt-b"), "Codex（gpt-b）は Effort「high」");

    // One it does not offer, on either way in: nothing starts.
    const gone = try controlLaunch(&f, null, "gpt-gone");
    try errorHas(gone, "「gpt-gone」");
    try errorHas(gone, "gpt-a・gpt-b");
    // An alias of Claude Code's is none of Codex's either (only a screen's is left: a plugin may send one with any agent).
    try errorHas(try controlLaunch(&f, null, "opus"), "「opus」");
    try errorHas(try screenLaunch(&f, "gone", "gpt-gone"), "「gpt-gone」");
    // Codex cannot say what it offers.
    try f.fails("model/list", "no models");
    try errorHas(try controlLaunch(&f, null, "gpt-b"), "「gpt-b」");
    try testing.expectEqual(@as(usize, 3), f.called("thread/start").len);
}

test "the_sessions_kept_are_loaded_again_when_gasho_daemon_starts" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try fs.makeDirs(io, f.dir, 0o700);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try f.path("codex-threads.json"), .data = try std.fmt.allocPrint(
        f.a(),
        "[\n  {{\n    \"threadId\": \"{s}\",\n    \"cwd\": \"{s}\",\n    \"name\": \"続きの作業\",\n    \"launchedAt\": 1764547200000\n  }}\n]\n",
        .{ THREAD, f.folder },
    ) });
    try f.daemon();
    try codex_area.start(f.d);
    try f.untilCalled("thread/resume", 1);
    try testing.expectEqualStrings("続きの作業", f.sessionsNow()[0].name.?);
    const wire = (try codex_area.daemon.pluginSession(f.d, f.a(), THREAD, null)).?;
    try testing.expect(wire.managed and wire.agent.? == .codex);
}

const LaunchedBy = struct { session_id: []const u8, cwd: []const u8 };

/// session.launch of Codex through the control socket, as one run in the session `from`.
fn launchedFrom(f: *Fixture, name: ?[]const u8, from: []const u8) !Value {
    return f.control(.{ .op = "session.launch", .cwd = f.folder, .name = name, .agent = "codex", .launchedBy = from });
}

/// thread/start answered with another thread.
const NextThread = struct {
    id: []const u8,

    fn call(ctx: ?*anyopaque, al: Allocator, params: Value, _: *FakeAppServer) fake.Reply {
        const x: *NextThread = @ptrCast(@alignCast(ctx.?));
        const text = json.stringifyAlloc(al, json.from(al, .{
            .thread = .{ .id = x.id, .cwd = util.strOf(params.get("cwd")), .status = .{ .type = "idle" }, .name = @as(?u8, null), .createdAt = 100, .updatedAt = 200 },
            .model = "gpt-test",
        }) catch @panic("oom")) catch @panic("oom");
        return .{ .ok = json.parse(al, text) catch @panic("bad JSON of a test") };
    }
};

fn nextThread(f: *Fixture, id: []const u8) !void {
    const x = try f.a().create(NextThread);
    x.* = .{ .id = id };
    f.server.handle("thread/start", .{ .ctx = x, .call = NextThread.call });
}

fn infoOf(f: *Fixture, id: []const u8) ?protocol.SessionInfo {
    for (f.sessionsNow()) |s| if (std.mem.eql(u8, s.session_id, id)) return s;
    return null;
}

/// What `session list` gives (control_sessions): the op itself waits for the refresh loop, which no test here runs.
fn rows(f: *Fixture) !Value {
    return @import("../session/control_session.zig").sessions(f.d.session.launched.?, f.a());
}

fn rowOf(f: *Fixture, id: []const u8) !Value {
    for ((try rows(f)).array.items) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
    return error.NotListed;
}

test "a_session_of_codex_launched_from_another_session_remembers_it_as_the_parent" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const al = f.a();
    const l = f.d.session.launched.?;
    {
        l.lock();
        defer l.unlock();
        var parent = @import("../session/managed.zig").ManagedSession.init("parent-now", "t-p", 1, f.dir, "parent");
        parent.previous_ids = &.{"parent-before"};
        try l.managed.add(parent);
    }
    const r = try launchedFrom(&f, "子", "parent-before");
    try f.expect("true", r.get("ok"));
    const by = f.sessionsNow()[0].launched_by.?;
    try testing.expectEqualStrings("parent-now", by.session_id);
    try testing.expectEqualStrings(f.dir, by.cwd);
    const kept = try json.parse(al, try fs.readFile(al, io, try f.path("codex-threads.json")));
    try f.expect(try f.stringify(.{ .sessionId = "parent-now", .cwd = f.dir }), kept.array.items[0].get("launchedBy"));

    // The parent goes on under a new id (/clear): the child names it by that one, on the screen and in `session list`.
    {
        l.lock();
        defer l.unlock();
        _ = try l.managed.rekey("parent-now", "parent-later");
    }
    try testing.expectEqualStrings("parent-later", str(try rowOf(&f, THREAD), "launchedBy"));
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    try testing.expectEqualStrings("parent-later", str(f.listed(THREAD).?.get("launchedBy").?, "sessionId"));

    // A thread of Codex is a parent too (CODEX_THREAD_ID): a session of Codex launched from it has it as its parent.
    try nextThread(&f, "thread-2");
    const second = try launchedFrom(&f, null, THREAD);
    try testing.expectEqualStrings("thread-2", str(second, "sessionId"));
    const child = infoOf(&f, "thread-2").?.launched_by.?;
    try testing.expectEqualStrings(THREAD, child.session_id);
    try testing.expectEqualStrings(f.folder, child.cwd);
    // One launched from no session, or from one gasho-daemon does not know, has none.
    try nextThread(&f, "thread-3");
    try f.expect("true", (try launchedFrom(&f, null, "stranger")).get("ok"));
    try testing.expect(infoOf(&f, "thread-3").?.launched_by == null);
    try testing.expect((try rowOf(&f, "thread-3")).get("launchedBy") == null);
}

// 4rtofl/Gasho.Epic#2066
test "session_list_has_what_a_session_of_codex_asks_and_session_answer_says_it_is_for_claude_code_only" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "codex" });
    try f.expect("true", r.get("ok"));
    try testing.expect((try rowOf(&f, THREAD)).get("asks") == null);

    f.server.ask(.{ .int = 21 }, "item/tool/requestUserInput", "{\"questions\":[{\"id\":\"q1\",\"header\":\"進め方\",\"question\":\"どちらにしますか？\",\"isOther\":true,\"isSecret\":false,\"options\":[{\"label\":\"A\",\"description\":\"先に\"},{\"label\":\"B\",\"description\":\"\"}]}]}");
    var w: Fixture.Wait = .{};
    while ((try rowOf(&f, THREAD)).get("asks") == null) try w.tick("the question");
    try f.expect("[{\"kind\":\"question\",\"summary\":\"どちらにしますか？\",\"questions\":[{\"question\":\"どちらにしますか？\",\"header\":\"進め方\",\"options\":[{\"label\":\"A\",\"description\":\"先に\"},{\"label\":\"B\"}]}]}]", (try rowOf(&f, THREAD)).get("asks"));
    const answered = try f.control(.{ .op = "session.answer", .sessionId = THREAD });
    try f.expect("false", answered.get("ok"));
    try testing.expect(std.mem.indexOf(u8, str(answered, "error"), "Claude Code のセッションだけ") != null);
    try testing.expect(std.mem.indexOf(u8, str(answered, "error"), "gasho-daemon session list --json") != null);
    try testing.expect(f.d.codex.sessions.?.answer(f.a(), THREAD, "codex-21", .deny, null) == null);
    try testing.expect((try rowOf(&f, THREAD)).get("asks") == null);

    f.server.ask(.{ .int = 22 }, "item/commandExecution/requestApproval", "{\"command\":\"rm a\"}");
    while ((try rowOf(&f, THREAD)).get("asks") == null) try w.tick("the permission");
    try f.expect("[{\"kind\":\"permission\",\"summary\":\"rm a\",\"toolName\":\"Bash\"}]", (try rowOf(&f, THREAD)).get("asks"));
}

const PNG = "\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

fn base64(f: *Fixture, bytes: []const u8) []const u8 {
    const enc = std.base64.standard.Encoder;
    const out = f.a().alloc(u8, enc.calcSize(bytes.len)) catch @panic("oom");
    return enc.encode(out, bytes);
}

const File = struct { name: []const u8, data: []const u8 };

fn withFiles(id: []const u8, text: []const u8, files: []const File) struct {
    type: []const u8,
    requestId: []const u8,
    sessionId: []const u8,
    text: []const u8,
    files: []const File,
} {
    return .{ .type = "session.input", .requestId = id, .sessionId = THREAD, .text = text, .files = files };
}

fn lessThan(_: void, x: []const u8, y: []const u8) bool {
    return std.mem.lessThan(u8, x, y);
}

fn exists(path: []const u8) bool {
    Io.Dir.cwd().access(io, path, .{}) catch return false;
    return true;
}

test "files_sent_to_a_session_of_codex_are_kept_mentioned_and_its_images_shown_to_codex" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const al = f.a();
    try f.expect("true", (try f.ask(launchCodex(f.folder, "launch", null))).get("ok"));

    // An image by its bytes, whatever its name says; any other file by its path only.
    const r = try f.ask(withFiles("with-files", " 見て ", &.{
        .{ .name = "画面.png", .data = base64(&f, PNG) },
        .{ .name = "notes.txt", .data = base64(&f, "メモ") },
        .{ .name = "fake.png", .data = base64(&f, "not an image") },
    }));
    try f.expect("{\"ok\":true,\"queued\":false}", r);
    const folder = try f.path("attachments/" ++ THREAD);
    var saved: std.ArrayList([]const u8) = .empty;
    {
        var dir = try Io.Dir.cwd().openDir(io, folder, .{ .iterate = true });
        defer dir.close(io);
        var it = dir.iterate();
        while (try it.next(io)) |e| try saved.append(al, try std.fmt.allocPrint(al, "{s}/{s}", .{ folder, e.name }));
    }
    std.mem.sort([]const u8, saved.items, {}, lessThan);
    try testing.expectEqual(@as(usize, 3), saved.items.len);
    const image, const notes, const not_image = saved.items[0..3].*;
    try testing.expectEqualStrings(PNG, try fs.readFile(al, io, image));
    try testing.expect(std.mem.endsWith(u8, image, "-1-画面.png"));
    const said = try std.fmt.allocPrint(al, "見て\n\n@{s}\n@{s}\n@{s}", .{ image, notes, not_image });
    try f.expect(try f.stringify(.{
        .{ .type = "text", .text = said, .text_elements = [0]u32{} },
        .{ .type = "localImage", .path = image },
    }), f.called("turn/start")[0].get("input"));

    // Files alone are an input; nothing at all is not.
    try testing.expectEqualStrings("入力が空です。", str(try f.ask(withFiles("empty", "  ", &.{})), "error"));
    try f.expect("{\"ok\":true,\"queued\":true}", try f.ask(withFiles("image-alone", "", &.{.{ .name = "b.png", .data = base64(&f, PNG) }})));

    // The attachments stay with the session while gasho-daemon starts again, and go with it.
    try f.d.session.launched.?.pruneAttachments();
    try testing.expect(exists(folder));
    try f.expect("true", (try f.ask(.{ .type = "session.remove", .requestId = "remove", .sessionId = THREAD })).get("ok"));
    try testing.expect(!exists(folder));
}

test "an_image_codex_can_see_is_told_by_its_bytes" {
    var tmp: fs.TempDir = try .init(io, gpa, "gasho-cd-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const al = arena.allocator();
    const cases = [_]struct { []const u8, []const u8, bool }{
        .{ "a.png", "\x89PNG\r\n\x1a\n\x00\x00\x00\r", true },
        .{ "a.jpg", "\xff\xd8\xff\xe0\x00\x10JFIF", true },
        .{ "a.gif", "GIF87a\x01\x00\x01\x00", true },
        .{ "b.gif", "GIF89a\x01\x00\x01\x00", true },
        .{ "a.webp", "RIFF\x24\x00\x00\x00WEBPVP8 ", true },
        .{ "a.wav", "RIFF\x24\x00\x00\x00WAVEfmt ", false },
        .{ "fake.gif", "GIF90a", false },
        .{ "empty.png", "", false },
    };
    for (cases) |case| {
        const name, const bytes, const viewable = case;
        const path = try std.fmt.allocPrint(al, "{s}/{s}", .{ tmp.path, name });
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = path, .data = bytes });
        testing.expectEqual(viewable, codex_area.daemon.viewableImage(io, path)) catch |e| {
            std.debug.print("{s}\n", .{name});
            return e;
        };
    }
    try testing.expect(!codex_area.daemon.viewableImage(io, try std.fmt.allocPrint(al, "{s}/missing.png", .{tmp.path})));
}

/// Starts a session of Codex named "調査" in the folder, as from Gasho's screen.
fn launched(f: *Fixture) !void {
    const r = try f.ask(.{ .type = "session.launch", .requestId = "launch", .cwd = f.folder, .name = "調査", .agent = "codex" });
    try testing.expectEqualStrings(THREAD, str(r, "sessionId"));
}

test "a_session_of_codex_is_forked_from_gashos_screen_and_through_the_control_socket" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try launched(&f);
    var capabilities: Value = .null;
    for (f.seen.items) |m| if (std.mem.eql(u8, str(m, "type"), "capabilities")) {
        capabilities = m;
    };
    try f.expect("[" ++ OPERATIONS ++ "]", capabilities.get("agents").?.get("codex").?.get("operations"));
    // Chats of Claude Code and of Codex are started here.
    try f.expect("[\"chat\"]", capabilities.get("profiles"));

    try f.expect("{\"ok\":true,\"sessionId\":\"fork-1\"}", try f.ask(.{ .type = "session.fork", .requestId = "fork", .sessionId = THREAD }));
    const named = f.called("thread/name/set");
    try f.expect("{\"threadId\":\"fork-1\",\"name\":\"調査 のフォーク\"}", named[named.len - 1]);
    try f.expect("{\"ok\":true,\"sessionId\":\"fork-2\"}", try f.control(.{ .op = "session.fork", .sessionId = THREAD, .name = "別の調べ" }));
    const list = (try rows(&f)).array.items;
    try testing.expectEqual(@as(usize, 3), list.len);
    for (list, [_][]const u8{ "調査", "調査 のフォーク", "別の調べ" }) |s, name| try testing.expectEqualStrings(name, str(s, "name"));
    // Claude in Chrome is Claude Code's.
    const r = try f.control(.{ .op = "session.fork", .sessionId = THREAD, .chrome = true });
    try testing.expectEqualStrings("Codex のセッションは、Claude in Chrome つきではフォークできません。", str(r, "error"));
    try testing.expectEqual(@as(usize, 2), f.called("thread/fork").len);
}

const FolderAnswer = struct {
    folder: []const u8,

    fn list(ctx: ?*anyopaque, al: Allocator, _: Value, _: *FakeAppServer) fake.Reply {
        const x: *FolderAnswer = @ptrCast(@alignCast(ctx.?));
        const value = json.from(al, .{
            .data = .{
                .{ .id = THREAD, .cwd = x.folder, .updatedAt = 400, .preview = "開いている" },
                .{ .id = "named", .cwd = x.folder, .updatedAt = 300, .name = "名前のある会話", .preview = "x" },
                .{ .id = "old", .cwd = x.folder, .updatedAt = 100, .preview = "Codex の\n会話" },
            },
            .nextCursor = @as(?u8, null),
        }) catch @panic("oom");
        return .{ .ok = value };
    }

    fn resumed(ctx: ?*anyopaque, al: Allocator, params: Value, _: *FakeAppServer) fake.Reply {
        const x: *FolderAnswer = @ptrCast(@alignCast(ctx.?));
        const id = util.strOf(params.get("threadId")).?;
        if (!std.mem.eql(u8, id, "old"))
            return .{ .err = std.fmt.allocPrint(al, "no rollout found for thread id {s}", .{id}) catch @panic("oom") };
        const value = json.from(al, .{
            .thread = .{ .id = id, .cwd = x.folder, .status = .{ .type = "idle" }, .preview = "Codex の\n会話" },
        }) catch @panic("oom");
        return .{ .ok = value };
    }
};

fn history(f: *Fixture, id: []const u8, subfolders: ?bool) ![]const Value {
    const r = try f.ask(.{ .type = "session.history", .requestId = id, .cwd = f.folder, .subfolders = subfolders });
    return r.get("history").?.array.items;
}

fn resumeOf(f: *Fixture, id: []const u8) !Value {
    const request = try std.fmt.allocPrint(f.a(), "resume-{s}", .{id});
    return f.ask(.{ .type = "session.resume", .requestId = request, .sessionId = id });
}

test "a_folders_past_conversations_have_codexs_threads_marked_among_claude_codes_and_one_is_opened_again" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const al = f.a();
    const claude = "11111111-2222-3333-4444-555555555555";
    // A conversation of Claude Code, last written at 200 s.
    const project = try std.fmt.allocPrint(al, "{s}/claude-dir/projects/{s}", .{ f.dir, try @import("../session/history.zig").projectDirName(al, f.folder) });
    try fs.makeDirs(io, project, 0o700);
    const transcript = try std.fmt.allocPrint(al, "{s}/" ++ claude ++ ".jsonl", .{project});
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = transcript, .data = try std.fmt.allocPrint(al, "{s}\n", .{try f.stringify(.{
        .type = "user",
        .cwd = f.folder,
        .message = .{ .role = "user", .content = "Claude Code の会話" },
    })}) });
    {
        const file = try Io.Dir.cwd().openFile(io, transcript, .{ .mode = .read_write });
        defer file.close(io);
        try file.setTimestamps(io, .{ .modify_timestamp = .{ .new = .{ .nanoseconds = 200 * std.time.ns_per_s } } });
    }
    try launched(&f);
    const answer = try al.create(FolderAnswer);
    answer.* = .{ .folder = f.folder };
    f.server.handle("thread/list", .{ .ctx = answer, .call = FolderAnswer.list });

    const first = try history(&f, "history", null);
    try testing.expectEqual(@as(usize, 3), first.len);
    for (first, [_]struct { []const u8, ?[]const u8, []const u8 }{
        .{ "named", "codex", "名前のある会話" },
        .{ claude, null, "Claude Code の会話" },
        .{ "old", "codex", "Codex の 会話" },
    }) |c, want| {
        try testing.expectEqualStrings(want[0], str(c, "sessionId"));
        if (want[1]) |agent| try testing.expectEqualStrings(agent, str(c, "agent")) else try testing.expect(c.get("agent") == null);
        try testing.expectEqualStrings(want[2], str(c, "title"));
    }
    try f.expect("300000", first[0].get("lastActivityAt"));
    try testing.expectEqualStrings(f.folder, str(f.called("thread/list")[0], "cwd"));

    // Opened again as a session of Codex: nothing tells Claude Code's from Codex's but where it is found.
    f.server.handle("thread/resume", .{ .ctx = answer, .call = FolderAnswer.resumed });
    try f.expect("{\"ok\":true,\"sessionId\":\"old\"}", try resumeOf(&f, "old"));
    try testing.expectEqualStrings("Codex の 会話", infoOf(&f, "old").?.name.?);
    try testing.expectEqualStrings("この会話の記録が見つかりません。", str(try resumeOf(&f, "99999999-2222-3333-4444-555555555555"), "error"));
    // One open in Gasho is gone to.
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", try resumeOf(&f, THREAD));

    // A Codex that does not list its threads leaves those it listed the last time (but the one open now), and Claude
    // Code's alone where it listed none.
    try f.fails("thread/list", "Method not found: thread/list");
    const again = try history(&f, "history-again", null);
    try testing.expectEqual(@as(usize, 2), again.len);
    try testing.expectEqualStrings("named", str(again[0], "sessionId"));
    try testing.expectEqualStrings(claude, str(again[1], "sessionId"));
    try testing.expectEqual(@as(usize, 1), (try history(&f, "history-inside", true)).len);
}

test "a_chat_of_codex_is_started_from_gashos_screen_read_only_and_marked_in_the_list" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    const r = try f.ask(.{ .type = "session.launch", .requestId = "chat", .cwd = f.folder, .trust = true, .agent = "codex", .profile = "chat" });
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", r);
    try f.expect(try f.stringify(.{ .cwd = f.folder, .sandbox = "read-only", .approvalPolicy = "never", .config = .{ .web_search = "live" } }), f.called("thread/start")[0]);
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    try testing.expectEqualStrings("chat", str(f.listed(THREAD).?, "profile"));
    try testing.expectEqualStrings("chat", str(try rowOf(&f, THREAD), "profile"));
    try testing.expect(f.d.session.launched.?.chat_folders.contains(io, f.folder));
}

// 4rtofl/Gasho.Daemon#301: only a session of Claude Code goes on with another account.
test "a_session_of_codex_is_not_switched_to_another_account" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try launched(&f);
    const r = try f.ask(.{ .type = "session.switchAccount", .requestId = "switch", .sessionId = THREAD, .account = "home" });
    try f.expect("false", r.get("ok"));
    try errorHas(r, "Claude Code のセッションだけ");
}

// With the setting codex-acp on and no codex-acp found, or with one found and the setting off: the app-server.
test "with_the_setting_off_or_without_codex_acp_a_session_of_codex_runs_over_the_app_server" {
    // On, but codex-acp is not found.
    {
        var f: Fixture = undefined;
        try f.init();
        defer f.deinit();
        var why: @import("../base/why.zig").Why = .{};
        _ = try @import("../core/settings.zig").set(f.a(), io, f.dir, @import("../core/settings.zig").codex_acp, true, &why);
        try f.daemon();
        try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", try f.ask(launchCodex(f.folder, "launch", null)));
        try testing.expectEqual(@as(usize, 1), f.called("thread/start").len);
    }
    // Found, but the setting is off (as on a working server where nothing was set).
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.codex_acp = try f.path("codex-acp");
    const ran = try f.path("codex-acp-ran");
    try util.writeProgram(io, f.codex_acp, try std.fmt.allocPrint(f.a(), "#!/bin/sh\ntouch '{s}'\n", .{ran}));
    try f.daemon();
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", try f.ask(launchCodex(f.folder, "launch", null)));
    try testing.expectEqual(@as(usize, 1), f.called("thread/start").len);
    try testing.expect(!exists(ran));
}

test "a_session_of_codex_given_to_another_parent_keeps_it" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try launched(&f);
    try f.d.codex.sessions.?.setParent(&.{THREAD}, .{ .session_id = "next", .cwd = "/w" });
    const by = f.sessionsNow()[0].launched_by.?;
    try testing.expectEqualStrings("next", by.session_id);
    try testing.expectEqualStrings("/w", by.cwd);
    const kept = try json.parse(f.a(), try fs.readFile(f.a(), io, try f.path("codex-threads.json")));
    try f.expect("{\"sessionId\":\"next\",\"cwd\":\"/w\"}", kept.array.items[0].get("launchedBy"));
}

// ---- the models Codex offers, read as gasho-daemon starts (4rtofl/Gasho.Daemon#565) ------------------------------

const SOL = "{\"data\":[{\"id\":\"gpt-6.2-sol\",\"model\":\"gpt-6.2-sol\",\"displayName\":\"GPT-6.2-Sol\",\"supportedReasoningEfforts\":[{\"reasoningEffort\":\"low\"},{\"reasoningEffort\":\"high\"}],\"defaultReasoningEffort\":\"low\"}],\"nextCursor\":null}";
const SOL_TOLD = "[{\"id\":\"gpt-6.2-sol\",\"name\":\"GPT-6.2-Sol\",\"efforts\":[\"low\",\"high\"],\"defaultEffort\":\"low\"}]";

/// What `run` does of Codex as gasho-daemon starts.
fn codexLookedFor(f: *Fixture) !void {
    try codex_area.start(f.d);
    try f.d.refreshCodex();
}

/// The models of Codex, once the capabilities tell them.
fn modelsTold(f: *Fixture) !Value {
    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        if (f.codexTold()) |c| if (c.get("models")) |m| return m;
        try w.tick("the models");
    }
}

fn untilLeft(f: *Fixture) !void {
    var w: Fixture.Wait = .{};
    while (f.server.clients() != 0) try w.tick("left");
}

// 1
test "with_no_session_of_codex_its_models_and_effort_levels_are_told_as_gasho_daemon_starts" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.answers("model/list", SOL);
    try f.daemon();
    try codexLookedFor(&f);
    try f.expect(SOL_TOLD, try modelsTold(&f));
    // No session of Codex uses the app-server: it is left again.
    try untilLeft(&f);
}

// 2
test "with_only_a_hibernated_session_of_codex_its_models_are_told_as_gasho_daemon_starts_and_it_stays_hibernated" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.answers("model/list", SOL);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try f.path("codex-threads.json"), .data = try f.stringify(.{
        .{ .threadId = THREAD, .cwd = f.folder, .launchedAt = 1, .hibernated = .{ .at = 2 } },
    }) });
    try f.daemon();
    try codexLookedFor(&f);
    try f.expect(SOL_TOLD, try modelsTold(&f));
    try testing.expectEqual(@as(usize, 0), f.called("thread/resume").len);
    try testing.expect(f.sessionsNow()[0].hibernation.? == .hibernated);
}

// 3
test "without_codex_or_its_login_no_app_server_is_started_for_its_models_as_gasho_daemon_starts" {
    for ([_]bool{ true, false }) |installed| {
        var f: Fixture = undefined;
        try f.init();
        defer f.deinit();
        try f.answers("model/list", SOL);
        const codex = try f.path("codex");
        const asked = try f.path("asked");
        if (installed) {
            const answer = try f.stringify(.{ .status = "started", .socketPath = try f.path("s.sock") });
            try util.writeProgram(io, codex, try std.fmt.allocPrint(
                f.a(),
                "#!/bin/sh\ncase \"$1 $2\" in\n'--version '*) echo 'codex-cli 0.170.0';;\n'login '*) echo 'Not logged in' >&2; exit 1;;\n'app-server daemon') echo \"$3\" >> '{s}'; echo '{s}';;\nesac\n",
                .{ asked, answer },
            ));
        } else try Io.Dir.cwd().deleteFile(io, codex);
        try f.daemon();
        try codexLookedFor(&f);
        {
            f.d.mutex.lockUncancelable(io);
            defer f.d.mutex.unlock(io);
            if (installed) {
                try testing.expect(f.d.codex_info.?.status == .loginRequired);
            } else try testing.expect(f.d.codex_info == null);
        }
        // It would be started in the background.
        try io.sleep(.fromMilliseconds(300), .awake);
        try testing.expect(!exists(asked));
        try testing.expectEqual(@as(usize, 0), f.called("model/list").len);
    }
}

test "a_codex_that_does_not_say_its_models_is_not_asked_again_each_time_it_is_looked_for" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.fails("model/list", "no models");
    try f.daemon();
    try codexLookedFor(&f);
    var w: Fixture.Wait = .{};
    while (f.called("model/list").len == 0 or f.server.clients() != 0) try w.tick("asked and left");
    const before = f.called("model/list").len;
    try f.d.refreshCodex();
    try io.sleep(.fromMilliseconds(300), .awake);
    try testing.expectEqual(before, f.called("model/list").len);
}

// ---- a worktree a thread is starting in (worktrees.remove-unused, 4rtofl/Gasho.Daemon#475, 14) -------------------

/// A request answered only once the test says so.
const Held = struct {
    go: Io.Event = .unset,
    text: []const u8,

    fn call(ctx: ?*anyopaque, al: Allocator, _: Value, _: *FakeAppServer) fake.Reply {
        const x: *Held = @ptrCast(@alignCast(ctx.?));
        x.go.waitTimeout(io, .{ .duration = .{ .raw = .fromSeconds(20), .clock = .awake } }) catch {};
        return .{ .ok = json.parse(al, x.text) catch @panic("bad JSON of a test") };
    }
};

fn held(f: *Fixture, method: []const u8, id: []const u8) !*Held {
    const x = try f.a().create(Held);
    x.* = .{ .text = try f.stringify(.{ .thread = thread(f, id), .model = "gpt-test" }) };
    f.server.handle(method, .{ .ctx = x, .call = Held.call });
    return x;
}

fn thread(f: *Fixture, id: []const u8) struct { id: []const u8, cwd: []const u8, status: struct { type: []const u8 }, name: ?[]const u8 } {
    return .{ .id = id, .cwd = f.folder, .status = .{ .type = "idle" }, .name = null };
}

/// Whether the folder is told to have a session starting in it (the reason `worktrees.remove-unused` gives).
fn startingIn(f: *Fixture) !bool {
    const top = try Io.Dir.cwd().realPathFileAlloc(io, f.folder, f.a());
    return @import("../session/write_side.zig").startingInside(f.d.session.central.?, top);
}

/// Sends `m`, holds the answer of `method` while the folder is looked at, then waits for its result.
fn whileStarting(f: *Fixture, method: []const u8, answered: []const u8, m: anytype) !void {
    try testing.expect(!try startingIn(f));
    const x = try held(f, method, answered);
    try f.onHub(m);
    try f.untilCalled(method, 1);
    try testing.expect(try startingIn(f));
    x.go.set(io);
    const r = try f.message("command.result", "requestId", m.requestId);
    try f.expect("true", r.get("result").?.get("ok"));
    var w: Fixture.Wait = .{};
    while (try startingIn(f)) try w.tick("the end of the start");
}

test "the_folder_a_thread_of_codex_is_started_forked_or_opened_again_in_is_told_to_have_a_session_starting" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try whileStarting(&f, "thread/start", THREAD, .{ .type = "session.launch", .requestId = "launch", .cwd = f.folder, .name = "調査", .agent = "codex" });
    try whileStarting(&f, "thread/fork", "fork-1", .{ .type = "session.fork", .requestId = "fork", .sessionId = THREAD });
    // Codex tells the folder of a thread it has kept.
    try f.answers("thread/read", try f.stringify(.{ .thread = thread(&f, "old") }));
    try whileStarting(&f, "thread/resume", "old", .{ .type = "session.resume", .requestId = "resume", .sessionId = "old" });
}

// ---- Fast, Plan, a goal and the orchestration tools with an input (4rtofl/Gasho.Daemon#585) -----------------------

test "codexs_operations_have_fast_once_a_model_has_it_and_an_input_switches_what_they_say" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.answers("model/list", "{\"data\":[{\"id\":\"gpt-test\",\"model\":\"gpt-test\",\"displayName\":\"GPT-T\",\"supportedReasoningEfforts\":[{\"reasoningEffort\":\"low\"}],\"serviceTiers\":[{\"id\":\"priority\",\"name\":\"Fast\"}]}],\"nextCursor\":null}");
    try f.daemon();
    try launched(&f);
    _ = try modelsTold(&f);
    const codex = f.codexTold().?;
    try f.expect("true", codex.get("models").?.array.items[0].get("fast"));
    try f.expect("[" ++ OPERATIONS ++ ",\"model\",\"effort\",\"fast\"]", codex.get("operations"));
    var i = f.seen.items.len;
    const features: []const Value = while (i > 0) {
        i -= 1;
        if (std.mem.eql(u8, str(f.seen.items[i], "type"), "capabilities")) break f.seen.items[i].get("features").?.array.items;
    } else return error.NoCapabilities;
    // Not "orchestration": the session area does not claim it while the orchestration is not ported.
    for ([_][]const u8{ "fast", "plan", "goal" }) |want| {
        for (features) |x| {
            if (std.mem.eql(u8, x.string, want)) break;
        } else {
            std.debug.print("no feature {s}\n", .{want});
            return error.NoFeature;
        }
    }

    const text = "試験が通るまで直す";
    const r = try f.ask(.{ .type = "session.input", .requestId = text, .sessionId = THREAD, .text = text, .fast = true, .plan = true, .goal = true, .via = "gasho" });
    try f.expect("{\"ok\":true,\"queued\":false}", r);
    try testing.expectEqualStrings(text, str(f.called("turn/start")[0].get("input").?.array.items[0], "text"));
    try testing.expectEqualStrings(text, str(f.called("thread/goal/set")[0], "objective"));
    var w: Fixture.Wait = .{};
    while (true) {
        f.d.session.central.?.emitSessions();
        try f.sentNow();
        if (f.listed(THREAD)) |s| {
            if (Value.asBool(s.get("fast")) == true and Value.asBool(s.get("plan")) == true) break;
        }
        try w.tick("the session");
    }
}

test "a_command_to_codex_is_no_goal_and_runs_as_it_is" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try launched(&f);
    const r = try f.ask(.{ .type = "session.input", .requestId = "!ls", .sessionId = THREAD, .text = "!ls", .goal = true });
    try f.expect("true", r.get("ok"));
    try f.expect("[\"goal\"]", r.get("unapplied"));
    try testing.expect(std.mem.indexOf(u8, str(r, "warning"), "コマンド") != null);
    try testing.expectEqualStrings("ls", str(f.called("thread/shellCommand")[0], "command"));
    try testing.expectEqual(@as(usize, 0), f.called("thread/goal/set").len);
}

// 完了の条件 3 of 4rtofl/Gasho.Daemon#475: what a plugin sets goes before the defaults picked in Gasho, and what Codex
// does not offer of it is left out, with why.
test "a_plugin_starts_codex_with_what_it_set_over_the_defaults" {
    const parts_host = @import("../plugins/daemon/parts_host.zig");
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try f.answers("config/read", "{\"config\":{\"model\":null}}");
    try f.answers("model/list", "{\"data\":[{\"id\":\"gpt-a\",\"model\":\"gpt-a\",\"isDefault\":true,\"supportedReasoningEfforts\":" ++ EFFORTS_LOW_HIGH ++ "},{\"id\":\"gpt-b\",\"model\":\"gpt-b\",\"isDefault\":false,\"supportedReasoningEfforts\":" ++ EFFORTS_LOW_HIGH ++ "}]}");
    try defaults(&f, "gpt-b", "low");
    var h = try parts_host.Host.init(f.d);
    defer h.deinit();
    const asked = [_]struct { ?[]const u8, ?[]const u8, ?[]const u8 }{
        .{ null, null, null },
        .{ "gpt-a", "high", null },
        .{ "gpt-gone", null, "モデル「gpt-gone」は、この working server の Codex にないため、使わずに起動しました。" },
    };
    for (asked) |x| {
        const model, const effort, const warning = x;
        const r = try parts_host.launchForPlugin(&h, f.a(), .{ .cwd = f.folder, .agent = "codex", .model = model, .effort = effort });
        try testing.expectEqualStrings(THREAD, r.session_id.?);
        if (warning) |w| try testing.expectEqualStrings(w, r.warning.?) else try testing.expect(r.warning == null);
    }
    const started = f.called("thread/start");
    try testing.expectEqual(@as(usize, 3), started.len);
    for (started, [_]struct { ?[]const u8, []const u8 }{ .{ "gpt-b", "low" }, .{ "gpt-a", "high" }, .{ null, "low" } }) |x, want| {
        if (want[0]) |m| try testing.expectEqualStrings(m, str(x, "model")) else try testing.expect(x.get("model") == null);
        try testing.expectEqualStrings(want[1], str(x.get("config").?, "model_reasoning_effort"));
    }
}

// ---- an app-server for each account (4rtofl/Gasho.Epic#499) ------------------------------------------------------

/// A saved account of Codex besides "home" (the default).
const WORK = "11111111-2222-3333-4444-555555555555";

fn workThread(_: ?*anyopaque, al: Allocator, params: Value, _: *FakeAppServer) fake.Reply {
    const cwd = util.strOf(params.get("cwd")) orelse "";
    const text = std.fmt.allocPrint(al, "{{\"thread\":{{\"id\":\"thread-w\",\"cwd\":\"{s}\",\"status\":{{\"type\":\"idle\"}}}},\"model\":\"gpt-test\"}}", .{cwd}) catch @panic("OOM");
    return .{ .ok = json.parse(al, text) catch @panic("bad JSON of a test") };
}

fn workLimits(_: ?*anyopaque, al: Allocator, _: Value, _: *FakeAppServer) fake.Reply {
    return .{ .ok = json.parse(al, "{\"rateLimits\":{\"limitId\":\"codex\",\"primary\":{\"usedPercent\":70},\"planType\":\"pro\"}}") catch @panic("bad JSON of a test") };
}

/// WORK saved, whose `codex` answers with the app-server of the account its CODEX_HOME is: `work` for WORK's folder, the
/// fixture's otherwise.
fn withWork(f: *Fixture) !*FakeAppServer {
    const work = try FakeAppServer.start(gpa, io, try f.path("work.sock"));
    work.handle("thread/start", .{ .ctx = null, .call = workThread });
    try fs.makeDirs(io, try f.path("accounts/codex/" ++ WORK), 0o700);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try f.path("accounts.json"), .data = "{\"codex\":{\"default\":\"home\",\"accounts\":[\"" ++ WORK ++ "\"]}}" });
    try util.writeProgram(io, try f.path("codex"), try std.fmt.allocPrint(
        f.a(),
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) case \"$CODEX_HOME\" in *" ++ WORK ++ ") echo '{s}';; *) echo '{s}';; esac;;\nesac\n",
        .{
            try f.stringify(.{ .status = "started", .socketPath = try f.path("work.sock") }),
            try f.stringify(.{ .status = "started", .socketPath = try f.path("s.sock") }),
        },
    ));
    return work;
}

test "a_session_of_codex_runs_with_the_account_asked_for_and_a_switch_stops_nothing" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const work = try withWork(&f);
    defer work.stop();
    try f.daemon();

    // Also before the Gasho server tells any Beta feature (Stable).
    f.d.emitCapabilities();
    try f.sentNow();
    var picks: ?Value = null;
    for (f.seen.items) |m| {
        if (std.mem.eql(u8, str(m, "type"), "capabilities")) picks = m.get("canPickCodexAccount");
    }
    try f.expect("true", picks);
    try f.expect("false", (try f.ask(launchCodex(f.folder, "nope", "nope"))).get("ok"));

    try f.expect("{\"ok\":true,\"sessionId\":\"thread-w\"}", try f.ask(launchCodex(f.folder, "work", WORK)));
    try f.expect("{\"ok\":true,\"sessionId\":" ++ T ++ "}", try f.ask(launchCodex(f.folder, "home", null)));
    try testing.expectEqual(1, f.called("thread/start").len);
    try testing.expectEqual(1, work.called(f.a(), "thread/start").len);
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    try testing.expectEqualStrings(WORK, str(f.listed("thread-w").?, "account"));
    try testing.expectEqualStrings("home", str(f.listed(THREAD).?, "account"));

    // The usage of an account is read on its app-server while one runs.
    work.handle("account/rateLimits/read", .{ .ctx = null, .call = workLimits });
    const read = work.called(f.a(), "account/rateLimits/read").len;
    try f.onHub(.{ .type = "usage.get", .agent = "codex", .account = WORK });
    const usage = try f.message("usage", "account", WORK);
    try f.expect("70.0", usage.get("codex").?.get("primary").?.get("percent"));
    try testing.expectEqual(read + 1, work.called(f.a(), "account/rateLimits/read").len);

    // Switching the default starts no app-server again.
    try f.expect("{\"ok\":true,\"stoppedTurns\":0}", try f.ask(.{ .type = "account.default.set", .requestId = "default", .agent = "codex", .account = WORK }));
    try io.sleep(.fromMilliseconds(100), .awake);
    try testing.expectEqual(1, f.server.clients());
    try testing.expectEqual(1, work.clients());
    try testing.expectEqual(0, f.called("thread/resume").len);

    // An account a session runs with is logged out only with force.
    const r = try f.ask(.{ .type = "account.logout", .requestId = "logout", .agent = "codex", .account = WORK });
    try f.expect("[\"thread-w\"]", r.get("inUse"));
    try f.expect("false", r.get("ok"));
}

/// withWork, whose `codex` starts WORK's app-server once: it runs already from then on. The starts and stops asked of it
/// (not those of the default account's, which Codex's models are read from).
const Once = struct {
    f: *Fixture,
    work: *FakeAppServer,
    log: []const u8,

    fn init(f: *Fixture) !Once {
        const work = try withWork(f);
        const log = try f.path("asked");
        const ran = try f.path("ran");
        const al = f.a();
        const other = try f.stringify(.{ .status = "started", .socketPath = try f.path("s.sock") });
        const running = try f.stringify(.{ .status = "alreadyRunning", .socketPath = try f.path("work.sock") });
        const started = try f.stringify(.{ .status = "started", .socketPath = try f.path("work.sock") });
        try util.writeProgram(io, try f.path("codex"), try std.fmt.allocPrint(
            al,
            "#!/bin/sh\ncase \"$1 $2\" in\n'--version '*) echo 'codex-cli 0.170.0';;\n'login '*) echo 'Logged in using ChatGPT' >&2;;\n'app-server daemon')\n  case \"$CODEX_HOME\" in *" ++ WORK ++ ") ;; *) echo '{s}'; exit;; esac\n  echo \"$3\" >> '{s}'\n  if [ -e '{s}' ]; then echo '{s}'; else touch '{s}'; echo '{s}'; fi;;\nesac\n",
            .{ other, log, ran, running, ran, started },
        ));
        return .{ .f = f, .work = work, .log = log };
    }

    /// What was asked since the last look.
    fn asked(o: Once) ![]const []const u8 {
        const al = o.f.a();
        const text = fs.readFile(al, io, o.log) catch "";
        Io.Dir.cwd().deleteFile(io, o.log) catch {};
        var out: std.ArrayList([]const u8) = .empty;
        var lines = std.mem.tokenizeScalar(u8, text, '\n');
        while (lines.next()) |l| try out.append(al, l);
        return out.items;
    }

    /// A gasho-daemon that started WORK's app-server for a session, and has ended.
    fn endedWithWorks(o: Once) !void {
        const f = o.f;
        try f.daemon();
        try f.expect("{\"ok\":true,\"sessionId\":\"thread-w\"}", try f.ask(launchCodex(f.folder, "work", WORK)));
        f.close();
        try expectLines(&.{"start"}, try o.asked());
    }
};

fn expectLines(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn untilResumed(f: *Fixture, server: *FakeAppServer) !void {
    var w: Fixture.Wait = .{};
    while (server.called(f.a(), "thread/resume").len < 1) try w.tick("loaded again");
}

const LOGOUT_OF_WORK = .{ .type = "account.logout", .requestId = "logout", .agent = "codex", .account = WORK, .force = true };

// 4rtofl/Gasho.Daemon#528.
test "the_app_server_of_an_account_outlives_gasho_daemon_and_the_next_one_stops_it_at_the_account_s_logout" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const o = try Once.init(&f);
    defer o.work.stop();
    try o.endedWithWorks();
    var w: Fixture.Wait = .{};
    while (o.work.clients() != 0) try w.tick("left");

    try f.daemon();
    try codex_area.start(f.d);
    try untilResumed(&f, o.work);
    try expectLines(&.{"start"}, try o.asked());
    try f.expect("true", (try f.ask(LOGOUT_OF_WORK)).get("ok"));
    const asked = try o.asked();
    try testing.expectEqualStrings("stop", asked[0]);
}

test "the_next_gasho_daemon_stops_the_app_server_of_an_account_no_session_runs_with_any_more" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const o = try Once.init(&f);
    defer o.work.stop();
    try f.daemon();
    try f.expect("{\"ok\":true,\"sessionId\":\"thread-w\"}", try f.ask(launchCodex(f.folder, "work", WORK)));
    _ = try f.d.codex.sessions.?.remove(f.a(), "thread-w");
    f.close();
    try expectLines(&.{"start"}, try o.asked());

    try f.daemon();
    try f.d.codex.sessions.?.stopIdle();
    try expectLines(&.{"stop"}, try o.asked());
}

test "an_app_server_started_again_apart_from_gasho_daemon_is_left_running" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const o = try Once.init(&f);
    try o.endedWithWorks();
    // The person's own, on the same socket.
    const socket = try f.path("work.sock");
    o.work.stop();
    Io.Dir.cwd().deleteFile(io, socket) catch {};
    const own = try FakeAppServer.start(gpa, io, socket);
    defer own.stop();

    try f.daemon();
    try codex_area.start(f.d);
    try untilResumed(&f, own);
    try f.expect("true", (try f.ask(LOGOUT_OF_WORK)).get("ok"));
    for (try o.asked()) |x| try testing.expect(!std.mem.eql(u8, x, "stop"));
}

// ---- the orchestration of Codex's sessions (4rtofl/Gasho.Daemon#500, #511, #512) ---------------------------------

const MCP = "/opt/gasho/current/gasho-daemon";

/// orchestration.call of `tool` with the key `key`: the text of its answer, which is no error.
fn orchestrate(f: *Fixture, key: []const u8, tool: []const u8) !Value {
    const al = f.a();
    const req = try json.parse(al, try std.fmt.allocPrint(al, "{{\"op\":\"orchestration.call\",\"key\":\"{s}\",\"tool\":\"{s}\",\"arguments\":{{}}}}", .{ key, tool }));
    const r = try orchestration_call.orchestrationCall(f.d, al, req);
    const result = r.get("result").?;
    const text = str(result.get("content").?.array.items[0], "text");
    if (result.get("isError").?.bool) {
        std.debug.print("{s}\n", .{text});
        return error.TestToolFailed;
    }
    return json.parse(al, text);
}

/// The session "claude-1" of Claude Code, which was given the orchestration tools, with the key "k".
fn claudeGiver(f: *Fixture) !void {
    const l = f.d.session.launched.?;
    var m = managed.ManagedSession.init("claude-1", "t-1", 1, f.folder, "作業");
    m.orchestration = true;
    {
        l.lock();
        defer l.unlock();
        try l.managed.add(m);
    }
    try l.screens.?.bindKey("k", "claude-1");
}

fn startWithOrchestration(f: *Fixture) !void {
    const r = try f.ask(.{ .type = "session.launch", .requestId = "on", .cwd = f.folder, .agent = "codex", .orchestration = true });
    try f.expect("true", r.get("ok"));
}

test "a_session_of_codex_started_with_orchestration_is_told_the_models_codex_lists_with_their_effort_levels" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.mcp_program = MCP;
    try f.answers("model/list", SOL);
    try f.daemon();
    try startWithOrchestration(&f);
    const start = f.called("thread/start")[0];
    const server = start.get("config").?.get("mcp_servers.gasho").?;
    try f.expect("[\"mcp\",\"--tools\",\"visuals,steps,orchestration\"]", server.get("args"));
    try testing.expect(std.mem.endsWith(u8, str(start, "developerInstructions"), mcp.ORCHESTRATION_RULE_TEXT));
    var w: Fixture.Wait = .{};
    while (f.d.codex.sessions.?.models(f.a()) == null) try w.tick("the models");

    const roster = try orchestrate(&f, str(server.get("env").?, "GASHO_SCREEN_KEY"), "orchestration_roster");
    const models = roster.get("models").?.array.items;
    try testing.expectEqual(1, models.len);
    try testing.expectEqualStrings("codex", str(models[0], "agent"));
    try testing.expectEqualStrings("gpt-6.2-sol", str(models[0], "model"));
    try f.expect("[\"low\",\"high\"]", models[0].get("efforts"));
}

// 4rtofl/Gasho.Daemon#512
test "the_person_is_asked_about_a_session_of_codex_with_orchestration_that_stops_at_its_usage_limit" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.mcp_program = MCP;
    try f.answers("model/list", SOL);
    try f.daemon();
    try startWithOrchestration(&f);
    f.server.notify("turn/completed", "{\"turn\":{\"id\":\"turn-1\",\"status\":\"failed\",\"error\":{\"message\":\"x\",\"codexErrorInfo\":\"usageLimitExceeded\"}}}");
    var w: Fixture.Wait = .{};
    const h = while (true) {
        if (try toldOf(&f)) |x| if (x.get("handoff")) |h| if (h == .object) break h;
        try w.tick("the question");
    };
    const limit = h.get("limit").?;
    try testing.expectEqualStrings("codex", str(limit, "agent"));
    try testing.expectEqualStrings("reached", str(limit, "kind"));
    // All the models of Codex are under its limit, and no other agent is here.
    try testing.expectEqual(0, h.get("candidates").?.array.items.len);
    try testing.expectEqual(1, f.called("thread/start").len);
}

test "the_models_of_codex_are_read_for_the_roster_before_any_session_of_codex_has_run" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.fails("model/list", "no models");
    try f.daemon();
    try claudeGiver(&f);
    try f.d.refreshCodex();
    try testing.expectEqual(null, f.d.codex.sessions.?.models(f.a()));

    // Codex does not say them: it is told of, with why.
    var roster = try orchestrate(&f, "k", "orchestration_roster");
    try testing.expectEqual(0, roster.get("models").?.array.items.len);
    const unread = roster.get("unread").?.array.items[0];
    try testing.expectEqualStrings("codex", str(unread, "agent"));
    try testing.expect(str(unread, "reason").len > 0);

    try f.answers("model/list", SOL);
    roster = try orchestrate(&f, "k", "orchestration_roster");
    try testing.expectEqual(null, roster.get("unread"));
    const models = roster.get("models").?.array.items;
    try testing.expectEqual(1, models.len);
    try testing.expectEqualStrings("codex", str(models[0], "agent"));
    try testing.expectEqualStrings("gpt-6.2-sol", str(models[0], "model"));
    try testing.expectEqual(0, f.called("thread/start").len);
}

fn launchSubtask(f: *Fixture, options: @import("sessions.zig").StartOptions, parent: ?protocol.SessionParent) !void {
    var why: @import("../base/why.zig").Why = .{};
    _ = try f.d.codex.sessions.?.launch(f.a(), .{ .cwd = f.folder, .launched_by = parent, .options = options }, &why);
}

fn userItem(f: *Fixture, id: []const u8, text: []const u8) ![]const u8 {
    return std.fmt.allocPrint(f.a(), "{{\"type\":\"userMessage\",\"id\":\"{s}\",\"content\":[{{\"type\":\"text\",\"text\":\"{s}\"}}]}}", .{ id, text });
}

fn agentItem(f: *Fixture, id: []const u8, text: []const u8) ![]const u8 {
    return std.fmt.allocPrint(f.a(), "{{\"type\":\"agentMessage\",\"id\":\"{s}\",\"text\":\"{s}\"}}", .{ id, text });
}

fn notify(f: *Fixture, method: []const u8, comptime format: []const u8, args: anytype) !void {
    f.server.notify(method, try std.fmt.allocPrint(f.a(), format, args));
}

fn toldOfSubtask(f: *Fixture) !Value {
    return (try orchestrate(f, "k", "orchestration_collect")).get("subtasks").?.array.items[0];
}

/// A subtask on Codex that said something in `turn`, the first one, is told as failed for `why` with it, and as done
/// once it went on.
fn toldAsFailedUntilItGoesOn(turn: []const u8, why: []const u8) !void {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon();
    try claudeGiver(&f);
    try f.answers("config/read", "{\"config\":{}}");
    try launchSubtask(&f, .{ .subtask = .{ .access = .read, .isolation = .read } }, .{ .session_id = "claude-1", .cwd = f.folder });
    try f.answers("thread/items/list", try std.fmt.allocPrint(f.a(), "{{\"data\":[{{\"turnId\":\"turn-1\",\"item\":{s}}},{{\"turnId\":\"turn-1\",\"item\":{s}}}],\"nextCursor\":null}}", .{ try userItem(&f, "u1", "調べて"), try agentItem(&f, "m1", "調べはじめました。") }));
    try f.answers("thread/turns/list", try std.fmt.allocPrint(f.a(), "{{\"data\":[{s}],\"nextCursor\":null}}", .{turn}));
    const cut = try toldOfSubtask(&f);
    try testing.expectEqualStrings("failed", str(cut, "status"));
    try testing.expectEqualStrings("調べはじめました。", str(cut, "reply"));
    try testing.expect(std.mem.find(u8, str(cut, "error"), why) != null);

    // The person has it go on.
    try notify(&f, "turn/started", "{{\"turn\":{{\"id\":\"turn-2\"}}}}", .{});
    try notify(&f, "item/completed", "{{\"item\":{s}}}", .{try userItem(&f, "u2", "続けて") });
    // Not of its reply (4rtofl/Gasho.Daemon#571).
    try notify(&f, "item/completed", "{{\"item\":{s}}}", .{try agentItem(&f, "m2", "続きを調べます。") });
    try notify(&f, "item/completed", "{{\"item\":{s}}}", .{try agentItem(&f, "m3", "調べおわりました。") });
    try notify(&f, "turn/completed", "{{\"turn\":{{\"id\":\"turn-2\",\"status\":\"completed\",\"items\":[]}}}}", .{});
    var w: Fixture.Wait = .{};
    ended: while (true) {
        try f.sentNow();
        for (f.seen.items) |m| {
            if (!std.mem.eql(u8, str(m, "type"), "hook")) continue;
            const event = m.get("event") orelse continue;
            if (std.mem.eql(u8, str(event, "event"), "Stop")) break :ended;
        }
        try w.tick("the end of the turn");
    }
    const done = try toldOfSubtask(&f);
    try testing.expectEqualStrings("done", str(done, "status"));
    try testing.expectEqualStrings("調べおわりました。", str(done, "reply"));
}

// 4rtofl/Gasho.Daemon#511: what it had said until then was told as its answer.
test "a_subtask_on_codex_whose_turn_was_cut_is_told_as_failed_with_what_it_had_said_and_as_done_once_it_went_on" {
    try toldAsFailedUntilItGoesOn("{\"id\":\"turn-1\",\"status\":\"interrupted\"}", "途中で中断");
}

// 4rtofl/Gasho.Daemon#563: the same.
test "a_subtask_on_codex_whose_turn_failed_is_told_as_failed_with_the_error_and_as_done_once_it_went_on" {
    try toldAsFailedUntilItGoesOn(
        "{\"id\":\"turn-1\",\"status\":\"failed\",\"error\":{\"message\":\"stream disconnected before completion\",\"codexErrorInfo\":\"other\"}}",
        "stream disconnected before completion",
    );
}

/// The session as the screens are told it now.
fn toldOf(f: *Fixture) !?Value {
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    return f.listed(THREAD);
}

/// Its SessionInfo.subtask.
fn markOf(f: *Fixture) !?Value {
    const s = try toldOf(f) orelse return null;
    const mark = s.get("subtask") orelse return null;
    return if (mark == .object) mark else null;
}

// 4rtofl/Gasho.Daemon#554
test "a_subtask_on_codex_is_marked_as_failed_once_it_was_stopped_and_as_done_once_the_next_turn_ended" {
    // Stopped with a part of its answer written, and before any of it was; and ended with an error (#563).
    const cases = [_]struct { begun: bool, stopped: []const u8 }{
        .{ .begun = true, .stopped = "interrupted" },
        .{ .begun = false, .stopped = "interrupted" },
        .{ .begun = true, .stopped = "failed" },
    };
    for (cases) |c| {
        var f: Fixture = undefined;
        try f.init();
        defer f.deinit();
        // As orchestration_delegate keeps it.
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = try f.path("subtasks.json"), .data = try std.fmt.allocPrint(
            f.a(),
            "{{{s}:{{\"task\":{{\"prompt\":\"調べて\",\"isolation\":\"read\"}},\"name\":\"調査\",\"cwd\":\"{s}\",\"on\":{{\"agent\":\"codex\",\"model\":\"gpt-6.3-astra\"}},\"tried\":[],\"rerouted\":[],\"before\":[]}}}}",
            .{ T, f.folder },
        ) });
        try f.daemon();
        try launchSubtask(&f, .{}, null);

        const Steps = struct {
            /// What the thread has, for when it is read; what it gains is told too.
            fn said(x: *Fixture, turn: []const u8, items: []const []const u8) !void {
                var all: std.ArrayList(u8) = .empty;
                for (items, 0..) |i, n| {
                    if (n > 0) try all.append(x.a(), ',');
                    try all.appendSlice(x.a(), try std.fmt.allocPrint(x.a(), "{{\"turnId\":\"{s}\",\"item\":{s}}}", .{ turn, i }));
                }
                try x.answers("thread/items/list", try std.fmt.allocPrint(x.a(), "{{\"data\":[{s}],\"nextCursor\":null}}", .{all.items}));
                for (items) |i| try notify(x, "item/completed", "{{\"item\":{s}}}", .{i});
            }
            /// Codex tells the status by itself, before the start of a turn and after its end.
            fn isNow(x: *Fixture, status: []const u8) !void {
                try notify(x, "thread/status/changed", "{{\"status\":{s}}}", .{status});
            }
            fn starts(x: *Fixture, turn: []const u8) !void {
                try isNow(x, "{\"type\":\"active\",\"activeFlags\":[]}");
                try notify(x, "turn/started", "{{\"turn\":{{\"id\":\"{s}\"}}}}", .{turn});
                var w: Fixture.Wait = .{};
                while (x.sessionsNow()[0].status != .busy) try w.tick("the turn");
                var wm: Fixture.Wait = .{};
                const mark = while (true) {
                    if (try markOf(x)) |m| if (m.get("outcome") == null) break m;
                    try wm.tick("the mark");
                };
                try testing.expectEqualStrings(THREAD, str(mark, "firstSessionId"));
            }
            fn ends(x: *Fixture, turn: []const u8, status: []const u8) !void {
                const err = if (std.mem.eql(u8, status, "failed")) "{\"message\":\"stream disconnected\"}" else "null";
                const t = try std.fmt.allocPrint(x.a(), "{{\"id\":\"{s}\",\"status\":\"{s}\",\"items\":[],\"error\":{s}}}", .{ turn, status, err });
                try x.answers("thread/turns/list", try std.fmt.allocPrint(x.a(), "{{\"data\":[{s}],\"nextCursor\":null}}", .{t}));
                try notify(x, "turn/completed", "{{\"turn\":{s}}}", .{t});
                try isNow(x, "{\"type\":\"idle\"}");
            }
            fn outcome(x: *Fixture, want: []const u8) !void {
                var w: Fixture.Wait = .{};
                while (true) {
                    if (try markOf(x)) |m| if (std.mem.eql(u8, str(m, "outcome"), want)) return;
                    try w.tick(want);
                }
            }
        };
        try Steps.starts(&f, "turn-1");
        const user1 = try userItem(&f, "u1", "調べて");
        const reply1 = try agentItem(&f, "m1", "調べました。");
        try Steps.said(&f, "turn-1", if (c.begun) &.{ user1, reply1 } else &.{user1});
        try Steps.ends(&f, "turn-1", c.stopped);
        try Steps.outcome(&f, "failed");

        try Steps.starts(&f, "turn-2");
        try Steps.said(&f, "turn-2", &.{ try userItem(&f, "u2", "調べて"), try agentItem(&f, "m2", "調べました。") });
        try Steps.ends(&f, "turn-2", "completed");
        try Steps.outcome(&f, "done");
    }
}
