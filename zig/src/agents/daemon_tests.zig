// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Antigravity's, Qwen Code's and codex-acp's sessions as the Gasho server and the control socket use them
//! (daemon/antigravity/tests.rs, and the codex-acp tests of daemon/codex/tests.rs), with the stand-ins of their CLIs:
//! never the real ones.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const Why = @import("../base/why.zig").Why;
const config = @import("../core/config.zig");
const settings = @import("../core/settings.zig");
const machine = @import("../core/machine.zig");
const hubs = @import("../core/hub.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const protocol = @import("../proto/protocol.zig");
const state = @import("../session/state.zig");
const session_area = @import("../session/area.zig");
const launched_mod = @import("../session/launched.zig");
const wiring_mod = @import("../session/wiring.zig");
const launch_zig = @import("../session/launch.zig");
const repo_side = @import("../session/repo_side.zig");
const write_side = @import("../session/write_side.zig");
const said_zig = @import("../session/said.zig");
const terminal = @import("../session/terminal.zig");
const session_args = @import("../session/session_args.zig");
const chat_mod = @import("../session/chat.zig");
const codex_area = @import("../codex/area.zig");
const accounts_area = @import("../system/accounts_area.zig");
const orchestration_area = @import("../system/orchestration_area.zig");
const repo_area = @import("../repo/area.zig");
const acp = @import("../codex/acp_rpc.zig");
const relay = @import("../codex/acp_relay.zig");
const FakeLaunch = @import("../codex/acp_relay_tests.zig").FakeLaunch;
const codex_fake = @import("../codex/fake_server.zig");
const fake_agy = @import("../codex/fake_agy.zig");
const FakeCodexAcp = @import("fake_codex_acp.zig").FakeCodexAcp;
const agy = @import("agy.zig");
const agy_hooks = @import("agy_hooks.zig");
const agy_pure = @import("agy_pure.zig");
const agents_area = @import("area.zig");
const agents = @import("daemon.zig");

const io = testing.io;
const gpa = testing.allocator;
const Value = json.Value;
const FakeAgy = fake_agy.FakeAgy;

// ---- no terminal: a session over ACP has none --------------------------------------------------------------------

const NoTerminals = struct {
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

/// The daemon's agy_bin: a name of no command.
const AGY = "gasho-test-fake-agy";
const CODEX_ACP = "gasho-test-fake-codex-acp";

pub const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    dir: []const u8,
    stand: *FakeAgy,
    fake_launch: FakeLaunch,
    folder: []const u8,
    agy_bin: []const u8 = AGY,
    /// The daemon's qwen_bin: none by default (withQwen makes one).
    qwen: []const u8 = "/nonexistent/gasho-test-qwen",
    /// The program of Gasho's MCP server: none by default.
    mcp_program: ?[]const u8 = null,
    /// Codex over codex-acp: its stand-in, and the app-server's (withCodex).
    codex: ?*FakeCodexAcp = null,
    server: ?*codex_fake.FakeAppServer = null,
    /// The environments codex-acp was started with, one per process (in `arena`, under `mutex`).
    envs: std.ArrayList([]const proc.EnvVar) = .empty,
    mutex: Io.Mutex = .init,
    d: *Daemon = undefined,
    running: bool = false,
    /// What has been sent to the Gasho server.
    seen: std.ArrayList(Value) = .empty,
    requests: u32 = 0,

    /// With the setting acp-relay off: agy runs as gasho-daemon's child.
    pub fn init(f: *Fixture) !void {
        try f.nothingSet();
        try f.set(settings.acp_relay, false);
    }

    pub fn nothingSet(f: *Fixture) !void {
        var random: [4]u8 = undefined;
        io.random(&random);
        f.* = .{ .arena = .init(gpa), .tmp = undefined, .dir = undefined, .stand = undefined, .fake_launch = undefined, .folder = undefined };
        // Under /tmp: the relays' sockets are in it, and a path of a socket is at most about 100 bytes.
        const path_ = try std.fmt.allocPrint(gpa, "/tmp/gd{x}", .{&random});
        try Io.Dir.cwd().createDir(io, path_, @fromBackingInt(0o700));
        f.tmp = .{ .io = io, .gpa = gpa, .path = path_ };
        f.dir = f.tmp.path;
        f.stand = try FakeAgy.create(gpa, io);
        f.fake_launch = .init(f.stand);
        f.folder = try f.path("work");
        try fs.makeDirs(io, f.folder, 0o700);
    }

    pub fn set(f: *Fixture, name: []const u8, on: bool) !void {
        var why: Why = .{};
        _ = try settings.set(f.a(), io, f.dir, name, on, &why);
    }

    /// Qwen Code too: found by a stand-in `qwen`, whose `--acp` is the stand-in for agy.
    pub fn withQwen(f: *Fixture) !void {
        try f.init();
        f.qwen = try f.path("qwen");
        try util.writeProgram(io, f.qwen, "#!/bin/sh\necho 0.20.1\n");
    }

    /// A `codex` that is logged in, whose app-server is a stand-in, and a stand-in for codex-acp (never the real ones).
    pub fn withCodex(f: *Fixture) !void {
        f.codex = try FakeCodexAcp.create(gpa, io);
        const socket = try f.path("s.sock");
        f.server = try codex_fake.FakeAppServer.start(gpa, io, socket);
        const answer = try f.stringify(.{ .status = "started", .socketPath = socket });
        try util.writeProgram(io, try f.path("codex"), try std.fmt.allocPrint(
            f.a(),
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) echo '{s}';;\nesac\n",
            .{answer},
        ));
        try util.writeProgram(io, try f.path(CODEX_ACP), "#!/bin/sh\necho '@agentclientprotocol/codex-acp 2.16.1'\n");
    }

    pub fn a(f: *Fixture) Allocator {
        return f.arena.allocator();
    }

    pub fn path(f: *Fixture, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(f.a(), "{s}/{s}", .{ f.dir, name });
    }

    pub fn stringify(f: *Fixture, x: anytype) ![]const u8 {
        return json.stringifyAlloc(f.a(), try json.from(f.a(), x));
    }

    pub fn connect(
        ctx: *anyopaque,
        bin: []const u8,
        cwd: []const u8,
        args: []const []const u8,
        env: []const proc.EnvVar,
        handler: acp.Handler,
    ) anyerror!?*acp.AcpRpc {
        const f: *Fixture = @ptrCast(@alignCast(ctx));
        if (std.mem.eql(u8, bin, AGY) or std.mem.eql(u8, bin, f.agy_bin) or std.mem.eql(u8, bin, f.qwen)) {
            // The tests see the HOME of an account added from Gasho as one more word.
            var words: std.ArrayList([]const u8) = .empty;
            try words.appendSlice(f.a(), args);
            for (env) |v| {
                if (std.mem.eql(u8, v.name, "HOME") and std.mem.find(u8, v.value, "/accounts/antigravity/") != null)
                    try words.append(f.a(), try std.fmt.allocPrint(f.a(), "HOME={s}", .{v.value}));
            }
            return try f.stand.connectIn(&f.d.tasks, cwd, words.items, handler);
        }
        const codex = f.codex orelse return null;
        if (!std.mem.endsWith(u8, bin, CODEX_ACP)) return null;
        var pairs: std.ArrayList([2][]const u8) = .empty;
        var own: std.heap.ArenaAllocator = .init(gpa);
        defer own.deinit();
        for (env) |e| try pairs.append(own.allocator(), .{ e.name, e.value });
        // The processes that read and log in the accounts are in no folder of a session's.
        if (std.mem.eql(u8, cwd, "/")) {
            f.mutex.lockUncancelable(io);
            defer f.mutex.unlock(io);
            const al = f.a();
            const kept = try al.alloc(proc.EnvVar, env.len);
            for (env, kept) |x, *o| o.* = .{ .name = try al.dupe(u8, x.name), .value = try al.dupe(u8, x.value) };
            try f.envs.append(gpa, kept);
        }
        const p = try codex.process(pairs.items);
        return try acp.AcpRpc.over(gpa, io, &f.d.tasks, "Codex", p.transport(), handler);
    }

    /// A daemon whose agy is the stand-in, found as `status`.
    pub fn daemon(f: *Fixture, found: ?protocol.AgentStatus) !void {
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
            .agy_bin = f.agy_bin,
            .qwen_bin = f.qwen,
            .codex_acp_bin = if (f.codex != null) try f.path(CODEX_ACP) else "/nonexistent/gasho-test-codex-acp",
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
        // Gasho's hook is in agy's hooks file already, as after the first launch.
        var why: Why = .{};
        _ = try agy_hooks.install(f.a(), io, cfg.agy_hooks_file, try agents.agyHookProgram(f.a(), io), false, &why);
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
        f.d.agents.stand = .{ .ctx = f, .start = connect, .launch = f.fake_launch.launch() };
        try agents_area.init(f.d);
        try repo_area.init(f.d);
        f.d.repo.sessions = repo_side.of(c);
        agents.setFound(f.d, &agy.ANTIGRAVITY, if (found) |s| .{ .status = s, .version = "1.5.25" } else null);
        c.mutex.lockUncancelable(io);
        c.refreshed = true;
        c.mutex.unlock(io);
    }

    pub fn close(f: *Fixture) void {
        if (!f.running) return;
        f.running = false;
        agents_area.stop(f.d);
        codex_area.stop(f.d);
        repo_area.stop(f.d);
        f.d.session.central.?.stop();
        if (f.d.control_server) |s| s.stop();
        f.d.tasks.cancel(io);
        f.d.destroy();
    }

    /// gasho-daemon ends, and starts again with what it kept.
    pub fn restart(f: *Fixture) !void {
        f.close();
        try f.daemon(.available);
        try agents.load(f.d);
    }

    pub fn deinit(f: *Fixture) void {
        f.close();
        f.fake_launch.deinit();
        if (f.server) |s| s.stop();
        if (f.codex) |c| c.destroy();
        f.stand.destroy();
        f.envs.deinit(gpa);
        f.seen.deinit(gpa);
        f.tmp.deinit();
        f.arena.deinit();
    }

    /// Takes what has been sent to the Gasho server since the last look.
    pub fn sentNow(f: *Fixture) !void {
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
    pub fn onHub(f: *Fixture, value: anytype) !void {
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

    pub const Wait = struct {
        left: u32 = 2000,

        pub fn tick(w: *Wait, what: []const u8) !void {
            if (w.left == 0) {
                std.debug.print("timed out waiting: {s}\n", .{what});
                return error.TestTimeout;
            }
            w.left -= 1;
            try io.sleep(.fromMilliseconds(5), .awake);
        }
    };

    pub fn until(f: *Fixture, what: []const u8, ctx: anytype, comptime check: fn (*Fixture, @TypeOf(ctx)) anyerror!bool) !void {
        var w: Wait = .{};
        while (!try check(f, ctx)) try w.tick(what);
    }

    /// The message of the type `kind` whose `key` is `value`, once one was sent.
    pub fn message(f: *Fixture, kind: []const u8, key: []const u8, value: []const u8) !Value {
        var w: Wait = .{};
        while (true) {
            try f.sentNow();
            var i = f.seen.items.len;
            while (i > 0) {
                i -= 1;
                const m = f.seen.items[i];
                if (std.mem.eql(u8, str(m, "type"), kind) and std.mem.eql(u8, str(m, key), value)) return m;
            }
            try w.tick(value);
        }
    }

    /// Sends `m` and waits for the command.result of its requestId.
    pub fn ask(f: *Fixture, m: anytype) !Value {
        try f.onHub(m);
        const r = try f.message("command.result", "requestId", m.requestId);
        return r.get("result").?;
    }

    pub fn lastSessions(f: *Fixture) []const Value {
        var i = f.seen.items.len;
        while (i > 0) {
            i -= 1;
            const m = f.seen.items[i];
            if (std.mem.eql(u8, str(m, "type"), "sessions")) return m.get("sessions").?.array.items;
        }
        return &.{};
    }

    pub fn listed(f: *Fixture, id: []const u8) ?Value {
        for (f.lastSessions()) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
        return null;
    }

    /// The agents of the last capabilities that told Antigravity, once one did.
    pub fn antigravityTold(f: *Fixture) ?Value {
        var i = f.seen.items.len;
        while (i > 0) {
            i -= 1;
            const m = f.seen.items[i];
            if (!std.mem.eql(u8, str(m, "type"), "capabilities")) continue;
            const all = m.get("agents") orelse continue;
            if (all.get("antigravity")) |x| if (x == .object) return x;
        }
        return null;
    }

    pub fn control(f: *Fixture, req: anytype) !Value {
        const al = f.a();
        const v = try json.from(al, req);
        return session_area.onControl(f.d, al, str(v, "op"), v) orelse error.NotTaken;
    }

    /// A session of agy (`agent`) started in the folder.
    pub fn launch(f: *Fixture, agent: []const u8) ![]const u8 {
        const r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = agent });
        try ok(r);
        return str(r, "sessionId");
    }

    pub fn sessionsOf(f: *Fixture) *agy.AgySessions {
        return f.d.agents.antigravity.?;
    }

    pub fn conversation(f: *Fixture, id: []const u8) ?fake_agy.FakeConversation {
        return f.stand.conversation(f.a(), id);
    }

    pub fn said(f: *Fixture, id: []const u8, text: []const u8) bool {
        const c = f.conversation(id) orelse return false;
        for (c.said.items) |s| if (std.mem.eql(u8, s.role, "user") and std.mem.eql(u8, s.text, text)) return true;
        return false;
    }

    /// Sends `text` to the session, and waits until agy has it.
    pub fn send(f: *Fixture, id: []const u8, text: []const u8) !void {
        try ok(try f.control(.{ .op = "session.input", .sessionId = id, .text = text }));
        var w: Wait = .{};
        while (!f.said(id, text)) try w.tick(text);
    }

    /// What `gasho-daemon session list --json` says of the sessions.
    pub fn controlSessions(f: *Fixture) ![]const Value {
        const v = try write_side.controlSessions(f.d.session.central.?, f.a());
        return Value.asArray(v) orelse &.{};
    }

    pub fn controlSession(f: *Fixture, id: []const u8) !Value {
        for (try f.controlSessions()) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
        return error.NotListed;
    }

    pub fn only(f: *Fixture) protocol.SessionInfo {
        return f.sessionsOf().sessions(f.a())[0];
    }

    pub fn status(f: *Fixture) protocol.SessionStatus {
        return f.only().status;
    }

    pub fn untilStatus(f: *Fixture, want: protocol.SessionStatus) !void {
        var w: Wait = .{};
        while (f.status() != want) try w.tick("the status");
    }

    pub fn untilAsked(f: *Fixture) ![]const u8 {
        var w: Wait = .{};
        while (true) {
            if (f.only().permission_requests) |r| if (r.len > 0) return r[0].id;
            try w.tick("a permission");
        }
    }

    pub fn untilListedAsks(f: *Fixture, id: []const u8) !Value {
        var w: Wait = .{};
        while (true) {
            if ((try f.controlSession(id)).get("asks")) |x| return x;
            try w.tick("asks");
        }
    }

    pub fn untilNoneRunning(f: *Fixture) !void {
        var w: Wait = .{};
        while (true) {
            f.stand.lock();
            const n = f.stand.world.running;
            f.stand.unlock();
            if (n == 0) return;
            try w.tick("the processes end");
        }
    }

    pub fn lastStart(f: *Fixture) fake_agy.Start {
        f.stand.lock();
        defer f.stand.unlock();
        return f.stand.world.starts.items[f.stand.world.starts.items.len - 1];
    }

    pub fn assistantText(f: *Fixture, id: []const u8) ![]const u8 {
        var why: Why = .{};
        const all = try said_zig.saidIn(f.d.session.central.?, f.a(), id, 50, &why);
        var out: std.ArrayList(u8) = .empty;
        for (all) |m| if (std.mem.eql(u8, m.role, "assistant")) try out.appendSlice(f.a(), m.text);
        return out.items;
    }

    pub fn relays(f: *Fixture) !usize {
        var dir = Io.Dir.cwd().openDir(io, try f.path("acp-relays/antigravity"), .{ .iterate = true }) catch return 0;
        defer dir.close(io);
        var it = dir.iterate();
        var n: usize = 0;
        while (try it.next(io)) |e| {
            if (std.mem.endsWith(u8, e.name, ".sock")) n += 1;
        }
        return n;
    }

    pub fn entriesOfPage(f: *Fixture, id: []const u8) ![]const Value {
        f.requests += 1;
        const rid = try std.fmt.allocPrint(f.a(), "page{d}", .{f.requests});
        try f.onHub(.{ .type = "transcript.get", .requestId = rid, .sessionId = id, .limit = 100 });
        const m = try f.message("transcript.page", "requestId", rid);
        return m.get("entries").?.array.items;
    }

    pub fn withType(f: *Fixture, kind: []const u8) ![]const Value {
        try f.sentNow();
        var out: std.ArrayList(Value) = .empty;
        for (f.seen.items) |m| if (std.mem.eql(u8, str(m, "type"), kind)) try out.append(f.a(), m);
        return out.items;
    }
};

fn writeFile(path: []const u8, text: []const u8) !void {
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = path, .data = text });
}

/// An answer of the stand-in's: a constant.
const Constant = struct {
    text: []const u8,

    pub fn call(ctx: ?*anyopaque, arena: Allocator, _: Value, _: *codex_fake.FakeAppServer) codex_fake.Reply {
        const c: *Constant = @ptrCast(@alignCast(ctx));
        return .{ .ok = json.parse(arena, c.text) catch @panic("OOM") };
    }

    pub fn set(f: *Fixture, method: []const u8, text: []const u8) !void {
        const c = try f.a().create(Constant);
        c.* = .{ .text = text };
        f.server.?.handle(method, .{ .ctx = c, .call = Constant.call });
    }
};

pub fn str(v: Value, key: []const u8) []const u8 {
    return Value.asString(v.get(key)) orelse "";
}

pub fn ok(r: Value) !void {
    if (r.get("ok")) |x| if (x == .bool and x.bool) return;
    std.debug.print("not ok: {s}\n", .{str(r, "error")});
    return error.NotOk;
}

pub fn expectJson(f: *Fixture, want: []const u8, got: ?Value) !void {
    const parsed = try json.parse(f.a(), want);
    const have = got orelse return error.Missing;
    if (!have.eql(parsed)) {
        try testing.expectEqualStrings(want, try json.stringifyAlloc(f.a(), have));
    }
}

pub fn expectContains(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) == null) {
        std.debug.print("'{s}' does not contain '{s}'\n", .{ text, part });
        return error.TestExpectedContains;
    }
}

// ---- antigravity/tests.rs ----------------------------------------------------------------------------------------

test "gasho_daemon_session_launch_agent_antigravity_starts_a_session_that_is_listed_and_typed_into" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity", .effort = "low", .launchedBy = "nobody" });
    try ok(r);
    const id = str(r, "sessionId");
    // With the rule, pointing to the skill of the plugin Claude Code's sessions get.
    const rule = try session_args.antigravityInstructions(f.a(), try f.path("claude-plugin"), .{});
    try testing.expectEqualStrings(rule, f.conversation(id).?.append.?);
    try testing.expectEqualStrings("low", f.conversation(id).?.level);
    const s = try f.controlSession(id);
    try testing.expectEqualStrings("antigravity", str(s, "agent"));
    try testing.expectEqualStrings(f.folder, str(s, "cwd"));

    // `gasho-daemon session send`.
    try ok(try f.control(.{ .op = "session.input", .sessionId = id, .text = "やあ" }));
    var w: Fixture.Wait = .{};
    while (f.conversation(id).?.said.items.len != 2) try w.tick("the reply");
    const parent = (try launch_zig.parentAt(f.d.session.launched.?, f.a(), id)).?;
    try testing.expectEqualStrings(f.folder, parent.cwd);
}

// 4rtofl/Gasho.Epic#2066
test "session_list_has_what_a_session_of_antigravity_asks_and_session_answer_says_it_is_for_claude_code_only" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try testing.expectEqual(null, (try f.controlSession(id)).get("asks"));
    try f.send(id, "質問がある");
    try expectJson(&f,
        \\[{"kind":"question","summary":"The agent has a question.","questions":[{"question":"A と B のどちらで進めますか？","options":[{"label":"A"},{"label":"B"}]}]}]
    , try f.untilListedAsks(id));
    const r = try f.control(.{ .op = "session.answer", .sessionId = id });
    try testing.expect(!r.get("ok").?.bool);
    try expectContains(str(r, "error"), "Claude Code のセッションだけ");
    try expectContains(str(r, "error"), "gasho-daemon session list --json");
    const asked = try f.untilAsked();
    try testing.expectEqual(null, f.sessionsOf().answer(f.a(), id, asked, .deny, null));
    try testing.expectEqual(null, (try f.controlSession(id)).get("asks"));

    try f.untilStatus(.idle);
    try f.send(id, "権限が要ること");
    try expectJson(&f,
        \\[{"kind":"permission","summary":"touch x.txt","toolName":"run_command"}]
    , try f.untilListedAsks(id));
}

// Qwen Code asks its questions as the permission to use its tool for them (0.30.0): on the screens it is one.
test "session_list_has_a_question_of_qwen_code_as_a_question_and_a_permission_as_a_permission" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("qwen");
    try testing.expectEqual(null, (try f.controlSession(id)).get("asks"));
    const questions =
        \\[{"question":"どの案で進めますか？","header":"案","options":[{"label":"A 案","description":"速い"},{"label":"B 案","description":"確か"}]}]
    ;
    const options =
        \\[{"optionId":"proceed_once","name":"Submit","kind":"allow_once"},{"optionId":"cancel","name":"Cancel","kind":"reject_once"}]
    ;
    const ask = struct {
        fn call(fx: *Fixture, session: []const u8, opts: []const u8, call_id: []const u8, title: []const u8, input: []const u8, meta: []const u8) !void {
            const params = try std.fmt.allocPrint(fx.a(),
                \\{{"sessionId":"{s}","toolCall":{{"toolCallId":"{s}","status":"pending","title":"{s}","kind":"other","content":[],"locations":[],"rawInput":{s},"_meta":{s}}},"options":{s}}}
            , .{ session, call_id, title, input, meta, opts });
            fx.stand.ask(call_id, "session/request_permission", try json.parse(fx.a(), params));
        }
    }.call;
    const a = f.a();
    try ask(&f, id, options, "question", "Ask user 1 question", try std.fmt.allocPrint(a, "{{\"questions\":{s}}}", .{questions}), try std.fmt.allocPrint(a,
        \\{{"toolName":"ask_user_question","qwenInteractionKind":"user_question","qwenQuestions":{s}}}
    , .{questions}));
    try expectJson(&f, try std.fmt.allocPrint(a,
        \\[{{"kind":"question","summary":"Ask user 1 question","questions":{s}}}]
    , .{questions}), try f.untilListedAsks(id));
    const qwen = f.d.agents.qwen.?;
    const asked = qwen.sessions(a)[0].permission_requests.?[0].id;
    try testing.expectEqual(null, qwen.answer(a, id, asked, .deny, null));
    try testing.expectEqual(null, (try f.controlSession(id)).get("asks"));

    // Another tool's input may have questions too.
    try ask(&f, id, options, "permission", "survey (forms MCP Server)", try std.fmt.allocPrint(a, "{{\"questions\":{s}}}", .{questions}),
        \\{"toolName":"mcp__forms__survey"}
    );
    try expectJson(&f,
        \\[{"kind":"permission","summary":"survey (forms MCP Server)","toolName":"survey (forms MCP Server)"}]
    , try f.untilListedAsks(id));
}

test "what_was_said_with_antigravity_is_read_whole_without_thinking_and_commands" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    var why: Why = .{};
    const c = f.d.session.central.?;
    try testing.expectEqual(0, (try said_zig.saidIn(c, f.a(), id, 50, &why)).len);
    // As long as an input may be, nearly.
    const long = try f.a().alloc(u8, "あ".len * 19_000);
    for (0..19_000) |i| @memcpy(long[i * 3 ..][0..3], "あ");
    for ([_][]const u8{ long, "やあ" }, 0..) |text, n| {
        try ok(try f.control(.{ .op = "session.input", .sessionId = id, .text = text }));
        var w: Fixture.Wait = .{};
        const all = while (true) {
            const all = try said_zig.saidIn(c, f.a(), id, 50, &why);
            if (all.len == 2 * (n + 1) and f.status() == .idle) break all;
            try w.tick("what was said");
        };
        for (all, 0..) |m, i| try testing.expectEqualStrings(if (i % 2 == 0) "user" else "assistant", m.role);
        try testing.expectEqualStrings(text, all[2 * n].text);
        try testing.expect(all[2 * n].at != null and all[2 * n].id != null);
        try testing.expect(std.mem.find(u8, all[2 * n + 1].text, "Thinking") == null);
    }
}

test "a_launch_puts_gashos_hook_into_agys_hooks_file_once_unless_it_was_taken_out" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const a = f.a();
    const file = try f.path("agy-hooks.json");
    const program = try agents.agyHookProgram(a, io);
    // Not there: put in, keeping the person's own hooks, and said once.
    try writeFile(file, "{\"mine\": {\"PreToolUse\": []}}");
    var r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try ok(r);
    try expectContains(str(r, "warning"), "Antigravity の hook を");
    var hooks = try json.parse(a, try fs.readFile(a, io, file));
    try testing.expect(hooks.get("gasho").?.eql(try agy_hooks.hookEntry(a, program)));
    try expectJson(&f, "{\"PreToolUse\":[]}", hooks.get("mine"));
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try testing.expectEqual(null, r.get("warning"));
    // Taken out with `antigravity-hooks uninstall`: not put back, and each launch says so.
    var why: Why = .{};
    _ = try agy_hooks.uninstall(a, io, file, &why);
    try writeFile(try f.path(agy_hooks.OFF_FILE), "");
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try ok(r);
    try expectContains(str(r, "warning"), "hook を外している");
    hooks = try json.parse(a, try fs.readFile(a, io, file));
    try testing.expectEqual(null, hooks.get("gasho"));
}

test "a_session_of_antigravity_is_started_answered_and_removed_as_from_gashos_screen" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    f.d.emitCapabilities();
    try f.sentNow();
    try expectJson(&f,
        \\{"status":"available","version":"1.5.25","canLaunch":true,"operations":["effort","files","skills","simplify","plan","goal","orchestration","chat"]}
    , f.antigravityTold());
    var r = try f.ask(.{ .type = "session.launch", .requestId = "launch", .cwd = f.folder, .name = "調査", .agent = "antigravity", .model = "opus" });
    try ok(r);
    // An alias of Claude Code's names no model of Antigravity's: left, as before (a plugin may send one with any agent).
    try testing.expectEqual(null, r.get("warning"));
    const id = str(r, "sessionId");
    var w: Fixture.Wait = .{};
    while (f.listed(id) == null) {
        try w.tick("listed");
        try f.sentNow();
    }
    try testing.expectEqualStrings("antigravity", str(f.listed(id).?, "agent"));
    try testing.expectEqualStrings("調査", str(f.listed(id).?, "name"));

    // An input with a model of Claude Code's: sent, the model said to be left.
    r = try f.ask(.{ .type = "session.input", .requestId = "in", .sessionId = id, .text = "権限を試す", .model = "opus", .effort = "ultra" });
    try expectJson(&f, "{\"ok\":true,\"unapplied\":[\"model\",\"effort\"]}", r);
    const asked = try f.untilAsked();
    r = try f.ask(.{ .type = "permission.answer", .requestId = "answer", .sessionId = id, .permissionId = asked, .decision = "allow" });
    try expectJson(&f, "{\"ok\":true}", r);
    w = .{};
    var stopped = false;
    while (!stopped) {
        for (try f.withType("hook")) |m| {
            if (std.mem.eql(u8, str(m.get("event").?, "event"), "Stop")) stopped = true;
        }
        if (!stopped) try w.tick("Stop");
    }
    var allowed = false;
    for (try f.entriesOfPage(id)) |e| {
        const blocks = Value.asArray(e.get("blocks")) orelse continue;
        if (blocks.len > 0 and std.mem.eql(u8, str(blocks[0], "text"), "許可を受けました")) allowed = true;
    }
    try testing.expect(allowed);

    // Not forked, no tasks in the background.
    r = try f.ask(.{ .type = "session.fork", .requestId = "fork", .sessionId = id });
    try testing.expectEqualStrings("Antigravity のセッションは、フォークできません。", str(r, "error"));
    r = try f.ask(.{ .type = "session.stopTask", .requestId = "task", .sessionId = id, .taskId = "t" });
    try testing.expectEqualStrings("Antigravity のセッションには、バックグラウンドの作業の一覧がありません。", str(r, "error"));

    try ok(try f.ask(.{ .type = "session.rename", .requestId = "rename", .sessionId = id, .name = "名前" }));
    try testing.expectEqualStrings("名前", f.only().name.?);

    try ok(try f.ask(.{ .type = "session.remove", .requestId = "remove", .sessionId = id }));
    try testing.expect(!f.sessionsOf().has(id));
    try testing.expectEqual(1, f.stand.received(f.a(), "session/close").len);
}

test "without_agy_or_its_login_a_launch_says_why_and_how_to_mend_it_and_claude_code_is_not_started" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    // Not installed: the stand-in's name is no command, so looking for it again finds nothing.
    try f.daemon(null);
    var r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try expectContains(str(r, "error"), "agy）が入っていません");

    // Not logged in: looked for again, it still is not (`agy models` exits with 1).
    f.close();
    f.agy_bin = try f.path("agy");
    try util.writeProgram(io, f.agy_bin, "#!/bin/sh\ncase \"$1\" in\n--version) echo 1.5.25;;\n*) exit 1;;\nesac\n");
    try f.daemon(.loginRequired);
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try testing.expectEqualStrings(agy_pure.LOGIN, str(r, "error"));

    // Found logged in, but agy says otherwise: said so, and told the Gasho server.
    f.close();
    f.agy_bin = AGY;
    {
        f.stand.lock();
        defer f.stand.unlock();
        f.stand.world.logged_in = false;
    }
    try f.daemon(.available);
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try testing.expectEqualStrings(agy_pure.LOGIN, str(r, "error"));
    var w: Fixture.Wait = .{};
    while (agents.status(f.d, &agy.ANTIGRAVITY) != .loginRequired) try w.tick("logged out");

    // An agent this version does not know.
    r = try f.ask(.{ .type = "session.launch", .requestId = "unknown", .cwd = f.folder, .agent = "someday" });
    try expectContains(str(r, "error"), "そのエージェントを起動できません");
    try testing.expectEqual(0, (try f.controlSessions()).len);
}

test "agy_is_found_by_its_version_and_its_login_by_the_exit_code_of_agy_models" {
    var tmp: fs.TempDir = try .init(io, gpa, "gasho-agy-");
    defer tmp.deinit();
    var own: std.heap.ArenaAllocator = .init(gpa);
    defer own.deinit();
    const a = own.allocator();
    const bin = try tmp.join(a, "agy");
    const logged_in = try tmp.join(a, "logged-in");
    const models = try tmp.join(a, "models-runs");
    const version = try tmp.join(a, "version");
    try writeFile(version, "1.5.25\n");
    // agy updates itself while it runs agy models.
    try util.writeProgram(io, bin, try std.fmt.allocPrint(a,
        \\#!/bin/sh
        \\case "$1" in
        \\--version) cat '{s}';;
        \\models) echo 1.5.26 > '{s}'; echo run >> '{s}'; [ -e '{s}' ] || {{ echo 'Error: Please sign in to view available models.' >&2; exit 1; }}; printf 'gemini-4-hydrogen\tGemini 4 Hydrogen\n';;
        \\*) exit 2;;
        \\esac
        \\
    , .{ version, version, models, logged_in }));
    const runs = struct {
        fn of(al: Allocator, file: []const u8) usize {
            const text = fs.readFile(al, io, file) catch return 0;
            return std.mem.count(u8, text, "\n");
        }
    }.of;

    var found = (try machine.detectAntigravity(a, io, bin, &.{}, null, false)).?;
    try testing.expectEqual(.loginRequired, found.status);
    try testing.expectEqualStrings("1.5.26", found.version.?);
    try writeFile(logged_in, "");
    found = (try machine.detectAntigravity(a, io, bin, &.{}, found, false)).?;
    try testing.expectEqual(.available, found.status);
    try testing.expectEqual(2, runs(a, models));
    // Logged in, the same version: agy models is not run again, unless asked.
    const again = (try machine.detectAntigravity(a, io, bin, &.{}, found, false)).?;
    try testing.expectEqual(.available, again.status);
    try testing.expectEqual(2, runs(a, models));
    _ = try machine.detectAntigravity(a, io, bin, &.{}, found, true);
    try testing.expectEqual(3, runs(a, models));
    const none = try tmp.join(a, "none");
    try testing.expectEqual(null, try machine.detectAntigravity(a, io, none, &.{}, null, false));
    try testing.expect(!fs.exists(io, none));
}

test "once_a_session_of_agy_has_run_its_models_are_listed_its_defaults_taken_and_its_sessions_switch_the_model" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    // The defaults of the Gasho server, for the screen's launches and the control socket's alike.
    try f.onHub(.{ .type = "agent.defaults", .defaults = .{ .antigravity = .{ .model = "claude-sonnet-5-5", .effort = "medium" } } });
    var r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" });
    try ok(r);
    const id = str(r, "sessionId");
    try testing.expectEqual(2, r.object.count());
    var c = f.conversation(id).?;
    try testing.expectEqualStrings("claude-sonnet-5-5", c.model);
    try testing.expectEqualStrings("medium", c.level);

    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        if (f.antigravityTold()) |x| if (x.get("models") != null) break;
        try w.tick("models");
    }
    const told = f.antigravityTold().?;
    try expectJson(&f,
        \\["model","effort","files","skills","simplify","plan","goal","orchestration","chat"]
    , told.get("operations"));
    const models = told.get("models").?.array.items;
    try testing.expectEqual(8, models.len);
    try expectJson(&f,
        \\{"id":"gemini-4-neon","name":"Gemini 4 Neon","efforts":["low","medium","high","xhigh"],"defaultEffort":"high"}
    , models[0]);
    const sonnet = try json.parse(f.a(),
        \\{"id":"claude-sonnet-5-5","name":"Claude Sonnet 5.5","efforts":["low","medium","high"]}
    );
    for (models) |m| {
        if (m.eql(sonnet)) break;
    } else return error.NoSonnet;

    r = try f.ask(.{ .type = "session.input", .requestId = "unknown", .sessionId = id, .text = "続けて", .agentModel = "gpt-z" });
    try testing.expectEqualStrings("このモデルは、この working server の Antigravity にありません。", str(r, "error"));
    r = try f.ask(.{ .type = "session.input", .requestId = "switch", .sessionId = id, .text = "続けて", .agentModel = "gemini-4-neon", .agentEffort = "xhigh" });
    try expectJson(&f, "{\"ok\":true}", r);
    c = f.conversation(id).?;
    try testing.expectEqualStrings("gemini-4-neon", c.model);
    try testing.expectEqualStrings("xhigh", c.level);
    // Fast mode is Claude Code's: the text goes, the switch is said to be left.
    r = try f.ask(.{ .type = "session.input", .requestId = "fast", .sessionId = id, .text = "続けて", .fast = true });
    try expectJson(&f, "[\"fast\"]", r.get("unapplied"));
    w = .{};
    while (true) {
        try f.sentNow();
        if (f.listed(id)) |s| if (std.mem.eql(u8, str(s, "model"), "gemini-4-neon") and std.mem.eql(u8, str(s, "agentEffort"), "xhigh")) break;
        try w.tick("the model told");
    }
}

// 4rtofl/Gasho.Daemon#499: the model a launch names is one of the agent's, looked for in what the agent says it offers as
// its conversation opens.
test "a_launch_of_antigravity_or_qwen_code_starts_on_the_model_it_names_and_not_at_all_on_one_the_agent_lacks" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    try f.daemon(.available);
    const default = .{ .model = "gemini-4-carbon" };
    try f.onHub(.{ .type = "agent.defaults", .defaults = .{ .antigravity = default, .qwen = default } });
    // The default model of launch.defaults is Claude Code's: neither gets it.
    try f.onHub(.{ .type = "launch.defaults", .model = "claude-mythos-5-2" });
    for ([_][]const u8{ "antigravity", "qwen" }, [_][]const u8{ "Antigravity", "Qwen Code" }) |agent, name| {
        const a = f.a();
        const sessions = if (std.mem.eql(u8, agent, "qwen")) f.d.agents.qwen.? else f.d.agents.antigravity.?;
        // No model of the agent is known yet: the list is read as the conversation opens.
        try testing.expectEqual(null, sessions.models(a));
        const gone = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = agent, .model = "gpt-gone" });
        try testing.expect(!gone.get("ok").?.bool);
        try expectContains(str(gone, "error"), "「gpt-gone」");
        try expectContains(str(gone, "error"), name);
        try testing.expectEqual(0, sessions.sessions(a).len);
        try f.untilNoneRunning();
        // What was read of its models is kept, so that a screen can offer them.
        try testing.expectEqual(8, sessions.models(a).?.len);

        var r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = agent, .model = "claude-sonnet-5-5" });
        try ok(r);
        try testing.expectEqualStrings("claude-sonnet-5-5", f.conversation(str(r, "sessionId")).?.model);
        r = try f.ask(.{ .type = "session.launch", .requestId = try std.fmt.allocPrint(a, "{s}-there", .{agent}), .cwd = f.folder, .agent = agent, .model = "claude-opus-5-5" });
        try ok(r);
        try testing.expectEqualStrings("claude-opus-5-5", f.conversation(str(r, "sessionId")).?.model);
        r = try f.ask(.{ .type = "session.launch", .requestId = try std.fmt.allocPrint(a, "{s}-gone", .{agent}), .cwd = f.folder, .agent = agent, .model = "gpt-gone" });
        try testing.expect(!r.get("ok").?.bool);
        try expectContains(str(r, "error"), "「gpt-gone」");
        try testing.expectEqual(2, sessions.sessions(a).len);

        // Without a model, the default one of agent.defaults, as before.
        r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = agent });
        try ok(r);
        try testing.expectEqualStrings("gemini-4-carbon", f.conversation(str(r, "sessionId")).?.model);

        // An agent that says nothing of its models: it cannot be told whether it has the one asked for.
        {
            f.stand.lock();
            defer f.stand.unlock();
            f.stand.world.without_models = true;
        }
        r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = agent, .model = "claude-sonnet-5-5" });
        try testing.expect(!r.get("ok").?.bool);
        try expectContains(str(r, "error"), "「claude-sonnet-5-5」");
        try testing.expectEqual(3, sessions.sessions(a).len);
        {
            f.stand.lock();
            defer f.stand.unlock();
            f.stand.world.without_models = false;
        }
        for (sessions.sessions(a)) |s| try ok(try f.control(.{ .op = "session.remove", .sessionId = s.session_id }));
        try f.untilNoneRunning();
    }
}

test "a_chat_of_antigravity_starts_which_its_operations_say" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const a = f.a();
    f.d.emitCapabilities();
    try f.sentNow();
    try expectJson(&f,
        \\["effort","files","skills","simplify","plan","goal","orchestration","chat"]
    , f.antigravityTold().?.get("operations"));
    var r = try f.ask(.{ .type = "session.launch", .requestId = "on", .cwd = f.folder, .agent = "antigravity", .profile = "chat" });
    try ok(r);
    const id = str(r, "sessionId");
    const start = f.lastStart();
    try testing.expectEqualStrings(f.folder, start.cwd);
    try testing.expectEqual(chat_mod.agyChatArgs().len, start.args.len);
    for (chat_mod.agyChatArgs(), start.args) |want, got| try testing.expectEqualStrings(want, got);
    // Its agent and its hook are in its folder, before agy starts.
    const agent = try fs.readFile(a, io, try f.path("work/.agents/agents/gasho-chat.md"));
    try testing.expectEqualStrings(chat_mod.agyChatAgent(), agent);
    const hooks = try json.parse(a, try fs.readFile(a, io, try f.path("work/.agents/hooks.json")));
    try testing.expect(hooks.eql(try chat_mod.agyChatHooks(a, try agents.agyHookProgram(a, io))));
    try testing.expectEqual(null, f.conversation(id).?.append);
    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        if (f.listed(id)) |s| if (std.mem.eql(u8, str(s, "profile"), "chat")) break;
        try w.tick("the chat listed");
    }

    // It has no tool to read files with, so it takes images only (4rtofl/Gasho.Epic#1002).
    const attached = try std.fmt.allocPrint(a, "{s}/attachments/{s}", .{ f.dir, id });
    r = try f.ask(.{ .type = "session.input", .requestId = "pdf", .sessionId = id, .text = "見て", .files = &.{.{ .name = "a.pdf", .data = "JVBERi0xLjQ=" }} });
    try testing.expectEqualStrings(chat_mod.AGY_IMAGES_ONLY, str(r, "error"));
    try testing.expectEqual(0, try countFiles(attached));
    r = try f.ask(.{ .type = "session.input", .requestId = "png", .sessionId = id, .text = "見て", .files = &.{.{ .name = "a.png", .data = "iVBORw0KGgo=" }} });
    try ok(r);
    try testing.expectEqual(1, try countFiles(attached));

    // The folder is a chat's from now on: a session started there without the profile is a chat too.
    try ok(try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "antigravity" }));
    try testing.expectEqual(chat_mod.agyChatArgs().len, f.lastStart().args.len);
}

fn countFiles(path: []const u8) !usize {
    var dir = Io.Dir.cwd().openDir(io, path, .{ .iterate = true }) catch return 0;
    defer dir.close(io);
    var it = dir.iterate();
    var n: usize = 0;
    while (try it.next(io)) |_| n += 1;
    return n;
}

// 4rtofl/Gasho.Epic#1260
test "a_file_attached_in_a_session_of_antigravity_is_read" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    const dir = try std.fmt.allocPrint(f.a(), "{s}/attachments/{s}", .{ f.dir, id });
    try fs.makeDirs(io, dir, 0o700);
    const file = try std.fmt.allocPrint(f.a(), "{s}/20261208T090000-1-a.zip", .{dir});
    try writeFile(file, "PK");
    try f.onHub(.{ .type = "media.get", .requestId = "r", .sessionId = id, .path = file, .offset = 0, .length = 2 });
    const read = try f.message("media", "requestId", "r");
    try testing.expectEqualStrings("UEs=", str(read.get("media").?, "data"));
}

test "qwen_code_says_when_it_is_missing" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(null);
    // With no Beta feature to enable (4rtofl/Gasho.Daemon#343).
    const r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "qwen" });
    try testing.expectEqualStrings("この working server には Qwen Code（qwen）が入っていません。working server の端末で npm install -g @qwen-code/qwen-code を実行して入れてください。", str(r, "error"));
    // Nothing of it is told while it is not found.
    try testing.expectEqual(null, agents.status(f.d, &agy.QWEN));
}

// 4rtofl/Gasho.Daemon#301: only a session of Claude Code goes on with another account.
test "a_session_of_antigravity_is_not_switched_to_another_account" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    const r = try f.ask(.{ .type = "session.switchAccount", .requestId = "switch", .sessionId = id, .account = "home" });
    try testing.expect(!r.get("ok").?.bool);
    try expectContains(str(r, "error"), "Claude Code のセッションだけ");
}

const Launching = struct {
    d: *Daemon,
    folder: []const u8,
    arena: std.heap.ArenaAllocator,
    done: Io.Event = .unset,
    ok: bool = false,

    fn run(s: *Launching) Io.Cancelable!void {
        defer s.done.set(io);
        const al = s.arena.allocator();
        const v = json.from(al, .{ .op = "session.launch", .cwd = s.folder, .agent = "antigravity" }) catch return;
        const r = session_area.onControl(s.d, al, "session.launch", v) orelse return;
        s.ok = if (r.get("ok")) |x| x == .bool and x.bool else false;
    }
};

test "the_folder_a_session_of_antigravity_starts_in_is_told_to_have_a_session_starting" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const c = f.d.session.central.?;
    {
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        c.listed_last = true;
    }
    const starting = struct {
        fn now(fx: *Fixture, central: *state.Central) bool {
            const s = repo_side.of(central);
            const why = (s.in_use(s.ctx, fx.a(), fx.folder, 0) catch return false) orelse return false;
            return std.mem.find(u8, why, "起動している途中") != null;
        }
    }.now;
    try testing.expect(!starting(&f, c));
    var go: fake_agy.Notify = .{};
    {
        f.stand.lock();
        defer f.stand.unlock();
        try f.stand.world.hold.put(f.stand.arena.allocator(), "session/new", &go);
    }
    var at: Launching = .{ .d = f.d, .folder = f.folder, .arena = .init(gpa) };
    defer at.arena.deinit();
    var group: Io.Group = .init;
    defer group.cancel(io);
    try group.concurrent(io, Launching.run, .{&at});
    // Held: it is no longer among what is to be held.
    var w: Fixture.Wait = .{};
    while (true) {
        f.stand.lock();
        const waiting = f.stand.world.hold.contains("session/new");
        f.stand.unlock();
        if (!waiting) break;
        try w.tick("held");
    }
    try testing.expect(starting(&f, c));
    go.notifyOne(io);
    try at.done.wait(io);
    try testing.expect(at.ok);
    try testing.expect(!starting(&f, c));
}

// ---- the relay agy runs in unless it is turned off (the setting acp-relay; 4rtofl/Gasho.Daemon#529) ----

test "with_nothing_set_a_turn_of_antigravity_goes_on_while_gasho_daemon_starts_again_and_is_told_to_its_end" {
    var f: Fixture = undefined;
    try f.nothingSet();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try testing.expectEqual(1, try f.relays());
    try f.send(id, "区切りて");

    try f.restart();
    try testing.expectEqual(.busy, f.status());
    f.stand.release();
    try f.untilStatus(.idle);
    const text = try f.assistantText(id);
    try expectContains(text, "書きはじめ。");
    try expectContains(text, "書きおわり。");
    // The same process of agy all along.
    f.stand.lock();
    defer f.stand.unlock();
    try testing.expectEqual(1, f.stand.world.started);
}

// The relay gives what agy said meanwhile as gasho-daemon starts, before it is connected to the Gasho server: dropped
// then, the reply was missing from a conversation open in a browser until it was opened again.
test "with_nothing_set_a_reply_that_ended_while_gasho_daemon_was_away_is_told_whole_once_it_is_connected" {
    var f: Fixture = undefined;
    try f.nothingSet();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try f.send(id, "区切りて");
    f.close();
    f.stand.release();

    try f.daemon(.available);
    f.d.hub.ready.store(false, .seq_cst);
    f.d.hub.gained = .empty;
    try agents.load(f.d);
    try f.untilStatus(.idle);
    f.d.hub.ready.store(true, .seq_cst);
    session_area.onReady(f.d);
    f.d.hub.flushQueued();
    const told = try f.withType("transcript.append");
    try testing.expectEqual(1, told.len);
    try testing.expectEqualStrings(id, str(told[0], "sessionId"));
    const entries = told[0].get("entries").?.array.items;
    try testing.expectEqual(1, entries.len);
    try expectJson(&f,
        \\[{"type":"text","text":"書きはじめ。書きおわり。応答：区切りて（text）"}]
    , entries[0].get("blocks"));
}

test "with_nothing_set_a_permission_agy_waits_for_is_still_asked_after_gasho_daemon_starts_again_and_is_answered" {
    var f: Fixture = undefined;
    try f.nothingSet();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try f.send(id, "権限を試す");
    _ = try f.untilAsked();

    try f.restart();
    const asked = try f.untilAsked();
    try testing.expectEqual(null, f.sessionsOf().answer(f.a(), id, asked, .allow, null));
    var w: Fixture.Wait = .{};
    while (true) {
        const said = f.conversation(id).?.said.items;
        if (said.len > 0 and std.mem.find(u8, said[said.len - 1].text, "許可を受けました") != null) break;
        try w.tick("allowed");
    }
    try f.untilStatus(.idle);
}

test "with_the_relay_turned_off_agy_is_gasho_daemons_child_and_its_session_hibernates_as_gasho_daemon_starts_again" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try f.send(id, "やあ");
    try testing.expectEqual(0, try f.relays());
    try f.untilStatus(.idle);

    try f.restart();
    try testing.expect(f.only().hibernation != null);
}

test "where_no_relay_can_be_started_agy_runs_as_gasho_daemons_child" {
    var f: Fixture = undefined;
    try f.nothingSet();
    defer f.deinit();
    // No folder can be made for the relays.
    try writeFile(try f.path("acp-relays"), "");
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try f.send(id, "やあ");
    var w: Fixture.Wait = .{};
    while (f.conversation(id).?.said.items.len != 2) try w.tick("the reply");
    try testing.expectEqual(0, try f.relays());
}

// 4rtofl/Gasho.Daemon#530: gasho-daemon finds a turn cut as it starts, before it is connected to the Gasho server. What it
// said of the conversation then was dropped, and one open in a browser went on showing the turn as completed.
test "a_turn_found_cut_before_the_first_connection_is_told_in_the_conversation_once_connected" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const id = try f.launch("antigravity");
    try f.send(id, "区切りて");
    f.close();

    try f.daemon(.available);
    f.seen.clearRetainingCapacity();
    f.d.hub.ready.store(false, .seq_cst);
    f.d.hub.gained = .empty;
    try agents.load(f.d);
    f.d.hub.ready.store(true, .seq_cst);
    session_area.onReady(f.d);
    f.d.session.central.?.emitSessions();
    f.d.hub.flushQueued();
    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        const hooked = for (f.seen.items) |m| {
            if (m.get("event")) |e| if (std.mem.eql(u8, str(e, "event"), "StopFailure")) break true;
        } else false;
        if (hooked and (try f.withType("sessions")).len > 0) break;
        try w.tick("StopFailure");
    }
    const told = try f.withType("transcript.append");
    try testing.expectEqual(1, told.len);
    try testing.expectEqualStrings(id, str(told[0], "sessionId"));
    try testing.expect(told[0].get("entries").?.array.items[0].get("interrupted").?.bool);
    // After the session it is of, and before the hook event of its end.
    var sessions_at: ?usize = null;
    var row_at: ?usize = null;
    var stop_at: ?usize = null;
    for (f.seen.items, 0..) |m, i| {
        const kind = str(m, "type");
        if (sessions_at == null and std.mem.eql(u8, kind, "sessions")) sessions_at = i;
        if (row_at == null and std.mem.eql(u8, kind, "transcript.append")) row_at = i;
        if (stop_at == null) if (m.get("event")) |e| if (std.mem.eql(u8, str(e, "event"), "StopFailure")) {
            stop_at = i;
        };
    }
    try testing.expect(sessions_at.? < row_at.?);
    try testing.expect(row_at.? < stop_at.?);
}

test "qwen_codes_operations_have_plan_and_a_goal_but_no_orchestration" {
    var own: std.heap.ArenaAllocator = .init(gpa);
    defer own.deinit();
    const ops = try agents.qwenOperations(own.allocator(), null);
    const want = [_]protocol.AgentOperation{ .effort, .files, .skills, .simplify, .plan, .goal };
    try testing.expectEqualSlices(protocol.AgentOperation, &want, ops);
}

// ---- Plan, a goal and the orchestration tools with an input (4rtofl/Gasho.Daemon#585) ----

test "an_input_puts_antigravity_and_qwen_code_in_plan_gives_them_a_goal_and_qwen_code_no_orchestration_tools" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    try f.daemon(.available);
    for ([_][]const u8{ "antigravity", "qwen" }) |agent| {
        const a = f.a();
        const id = try f.launch(agent);
        const send = struct {
            fn one(fx: *Fixture, session: []const u8, text: []const u8, rid: []const u8, plan: ?bool, goal: ?bool, orchestration: ?bool) !Value {
                const r = try fx.ask(.{ .type = "session.input", .requestId = rid, .sessionId = session, .text = text, .plan = plan, .goal = goal, .orchestration = orchestration });
                var w: Fixture.Wait = .{};
                while (true) {
                    for (fx.stand.received(fx.a(), "session/prompt")) |m| {
                        if (std.mem.eql(u8, str(m.get("params") orelse m, "sessionId"), session)) return r;
                    }
                    try w.tick("the prompt");
                }
            }
        }.one;
        const rid = struct {
            fn of(al: Allocator, x: []const u8, n: u8) ![]const u8 {
                return std.fmt.allocPrint(al, "{s}{d}", .{ x, n });
            }
        }.of;
        const untilSaid = struct {
            fn one(fx: *Fixture, session: []const u8, text: []const u8) !void {
                var w: Fixture.Wait = .{};
                while (!fx.said(session, text)) try w.tick(text);
            }
        }.one;
        try ok(try send(&f, id, "試験が通るまで直す", try rid(a, agent, 1), true, true, null));
        try untilSaid(&f, id, "/goal 試験が通るまで直す");
        try testing.expectEqualStrings("plan", f.conversation(id).?.mode);
        // The goal is that input's alone.
        try ok(try send(&f, id, "ありがとう", try rid(a, agent, 2), null, null, null));
        try untilSaid(&f, id, "ありがとう");
        var r = try send(&f, id, "/compact", try rid(a, agent, 3), null, true, null);
        try ok(r);
        try expectContains(try json.stringifyAlloc(a, r), "\"goal\"");
        try expectContains(try json.stringifyAlloc(a, r), "コマンド");
        try untilSaid(&f, id, "/compact");

        var w: Fixture.Wait = .{};
        while (true) {
            const done = for ((if (std.mem.eql(u8, agent, "qwen")) f.d.agents.qwen.? else f.d.agents.antigravity.?).sessions(a)) |x| {
                if (std.mem.eql(u8, x.session_id, id)) break x.status == .idle;
            } else false;
            if (done) break;
            try w.tick("idle");
        }
        r = try send(&f, id, "任せて", try rid(a, agent, 4), null, null, true);
        try untilSaid(&f, id, "任せて");
        const sessions = if (std.mem.eql(u8, agent, "qwen")) f.d.agents.qwen.? else f.d.agents.antigravity.?;
        try testing.expectEqual(std.mem.eql(u8, agent, "antigravity"), sessions.orchestration(id) orelse false);
        try ok(r);
        if (std.mem.eql(u8, agent, "qwen")) {
            try expectContains(try json.stringifyAlloc(a, r), "Qwen Code");
        } else try testing.expectEqual(null, r.get("unapplied"));
    }
}

// ---- Codex over codex-acp (daemon/codex/tests.rs; 4rtofl/Gasho.Daemon#346) ----

const THREAD = codex_fake.THREAD;

/// A stand-in codex that is found, with codex-acp's, the setting codex-acp as `on`.
fn codexFixture(f: *Fixture, on: bool, with_acp: bool) !void {
    try f.init();
    try f.withCodex();
    if (!with_acp) {
        f.codex.?.destroy();
        f.codex = null;
    }
    try f.set(settings.codex_acp, on);
    try f.daemon(null);
    try f.d.refreshCodex();
}

fn launchCodex(f: *Fixture, request_id: []const u8) !Value {
    return f.ask(.{ .type = "session.launch", .requestId = request_id, .cwd = f.folder, .trust = true, .agent = "codex" });
}

fn typed(f: *Fixture, request_id: []const u8, id: []const u8, text: []const u8) !Value {
    return f.ask(.{ .type = "session.input", .requestId = request_id, .sessionId = id, .text = text });
}

fn acpSessions(f: *Fixture) *agy.AgySessions {
    return f.d.agents.codex_acp.?;
}

fn acpParams(f: *Fixture, method: []const u8) []const Value {
    return f.codex.?.params(f.a(), method);
}

fn untilParams(f: *Fixture, method: []const u8, n: usize) !void {
    var w: Fixture.Wait = .{};
    while (acpParams(f, method).len < n) try w.tick(method);
}

fn acpTexts(f: *Fixture, id: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (acpSessions(f).page(f.a(), id, null, 1000).entries) |e| {
        for (e.blocks) |b| switch (b) {
            .text => |t| try out.append(f.a(), t.text),
            else => {},
        };
    }
    return out.items;
}

fn untilText(f: *Fixture, id: []const u8, prefix: []const u8) !void {
    var w: Fixture.Wait = .{};
    while (true) {
        for (try acpTexts(f, id)) |t| if (std.mem.startsWith(u8, t, prefix)) return;
        try w.tick(prefix);
    }
}

fn untilAcpIdle(f: *Fixture) !void {
    var w: Fixture.Wait = .{};
    while (acpSessions(f).sessions(f.a())[0].status != .idle) try w.tick("idle");
}

test "with_the_setting_codex_acp_on_a_session_of_codex_runs_over_codex_acp_and_is_typed_into_and_stopped" {
    var f: Fixture = undefined;
    try codexFixture(&f, true, true);
    defer f.deinit();
    var r = try launchCodex(&f, "launch");
    try ok(r);
    const id = str(r, "sessionId");
    try testing.expectEqual(0, f.server.?.called(f.a(), "thread/start").len);
    try testing.expectEqualStrings(f.folder, str(acpParams(&f, "session/new")[0], "cwd"));
    f.d.session.central.?.emitSessions();
    var w: Fixture.Wait = .{};
    while (f.listed(id) == null) {
        try w.tick("listed");
        try f.sentNow();
    }
    try testing.expectEqualStrings("codex", str(f.listed(id).?, "agent"));
    // Listed once: not again among the past conversations.
    r = try f.ask(.{ .type = "session.history", .requestId = "history", .cwd = f.folder });
    for (r.get("history").?.array.items) |c| try testing.expect(!std.mem.eql(u8, str(c, "sessionId"), id));

    try ok(try typed(&f, "long", id, "長く書いて"));
    try untilParams(&f, "session/prompt", 1);
    try ok(try f.ask(.{ .type = "session.interrupt", .requestId = "stop", .sessionId = id }));
    try untilParams(&f, "session/cancel", 1);

    // "!" typed in Gasho's screen runs in the session's folder; from the control socket it goes to Codex.
    try untilAcpIdle(&f);
    try ok(try typed(&f, "shell", id, "!echo ここ"));
    try untilText(&f, id, "<bash-stdout>ここ");
    try testing.expectEqual(1, acpParams(&f, "session/prompt").len);
    try ok(try f.control(.{ .op = "session.input", .sessionId = id, .text = "!ls" }));
    try untilParams(&f, "session/prompt", 2);
    const text = str(acpParams(&f, "session/prompt")[1].get("prompt").?.array.items[0], "text");
    try testing.expect(std.mem.startsWith(u8, text, "<bash-input>echo ここ</bash-input>"));
    try testing.expect(std.mem.endsWith(u8, text, "!ls"));
}

// 4rtofl/Gasho.Daemon#499
test "over_codex_acp_a_launch_starts_on_the_model_it_names_and_not_at_all_on_one_codex_does_not_offer" {
    var f: Fixture = undefined;
    try codexFixture(&f, true, true);
    defer f.deinit();
    var r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "codex", .model = "gpt-5.1-mini" });
    try ok(r);
    const id = str(r, "sessionId");
    try testing.expectEqualStrings("gpt-5.1-mini", f.codex.?.thread(f.a(), id).?.model);
    // Known before a conversation opens (session/options): none is opened.
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "codex", .model = "gpt-gone" });
    try testing.expect(!r.get("ok").?.bool);
    try expectContains(str(r, "error"), "「gpt-gone」");
    try testing.expectEqual(1, acpParams(&f, "session/new").len);
    // A codex-acp that names them only once a conversation is open: the conversation is closed again.
    {
        f.codex.?.lock();
        defer f.codex.?.unlock();
        f.codex.?.world.without_options = true;
    }
    try ok(try f.control(.{ .op = "session.remove", .sessionId = id }));
    try untilAcpEnded(&f);
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "codex", .model = "gpt-gone" });
    try expectContains(str(r, "error"), "「gpt-gone」");
    try testing.expectEqual(0, acpSessions(&f).sessions(f.a()).len);
    try testing.expectEqual(2, acpParams(&f, "session/new").len);
    try untilAcpEnded(&f);
    r = try f.control(.{ .op = "session.launch", .cwd = f.folder, .agent = "codex", .model = "gpt-5.1-mini" });
    try testing.expectEqualStrings("gpt-5.1-mini", f.codex.?.thread(f.a(), str(r, "sessionId")).?.model);
}

fn untilAcpEnded(f: *Fixture) !void {
    var w: Fixture.Wait = .{};
    while (true) {
        f.codex.?.lock();
        const n = f.codex.?.world.running;
        f.codex.?.unlock();
        if (n == 0) return;
        try w.tick("the process ended");
    }
}

// ---- 4rtofl/Gasho.Daemon#347: past conversations, forks and names over codex-acp ----

/// A thread of Codex no session of Gasho has (one its app-server started: the same CODEX_HOME).
const PAST = "019a0000-0000-7000-8000-000000000001";

test "with_the_setting_codex_acp_on_a_folders_past_conversations_of_codex_are_listed_and_opened_again_over_codex_acp" {
    var f: Fixture = undefined;
    try codexFixture(&f, true, true);
    defer f.deinit();
    f.codex.?.addThread(PAST, f.folder, "app-server の会話", "2026-12-19T10:00:00Z", &.{ .{ .role = "user", .text = "前の発言" }, .{ .role = "agent", .text = "前の答え" } });
    var r = try f.ask(.{ .type = "session.history", .requestId = "history", .cwd = f.folder });
    const history = r.get("history").?.array.items;
    try testing.expectEqual(1, history.len);
    try testing.expectEqualStrings(PAST, str(history[0], "sessionId"));
    try testing.expectEqualStrings("codex", str(history[0], "agent"));
    try testing.expectEqualStrings("app-server の会話", str(history[0], "title"));
    try testing.expectEqual(1_797_674_400_000, Value.asInt(history[0].get("lastActivityAt")).?);
    try testing.expectEqualStrings(f.folder, str(acpParams(&f, "session/list")[0], "cwd"));
    // Not over the app-server: Codex's threads are listed once.
    try testing.expectEqual(0, f.server.?.called(f.a(), "thread/list").len);

    r = try f.ask(.{ .type = "session.resume", .requestId = "resume", .sessionId = PAST });
    try ok(r);
    try testing.expectEqualStrings(PAST, str(r, "sessionId"));
    try testing.expect(acpSessions(&f).has(PAST));
    try testing.expectEqual(1, acpParams(&f, "session/load").len);
    try testing.expectEqual(0, f.server.?.called(f.a(), "thread/resume").len);
    const texts = try acpTexts(&f, PAST);
    try testing.expectEqual(2, texts.len);
    try testing.expectEqualStrings("前の発言", texts[0]);
    try testing.expectEqualStrings("前の答え", texts[1]);
    // It goes on over codex-acp.
    try ok(try typed(&f, "next", PAST, "続き"));
    try untilParams(&f, "session/prompt", 1);
    try testing.expectEqualStrings(PAST, str(acpParams(&f, "session/prompt")[0], "sessionId"));
    // Open in Gasho, it is no longer among the past conversations.
    r = try f.ask(.{ .type = "session.history", .requestId = "again", .cwd = f.folder });
    for (r.get("history").?.array.items) |c| try testing.expect(!std.mem.eql(u8, str(c, "sessionId"), PAST));
}

// 3, 4
test "with_the_setting_codex_acp_on_a_session_of_codex_over_codex_acp_is_forked_and_renamed_from_gashos_screen" {
    var f: Fixture = undefined;
    try codexFixture(&f, true, true);
    defer f.deinit();
    var r = try launchCodex(&f, "launch");
    const id = str(r, "sessionId");
    try ok(try typed(&f, "one", id, "一つめ"));
    try untilText(&f, id, "応答：一つめ");
    try untilAcpIdle(&f);

    r = try f.ask(.{ .type = "session.fork", .requestId = "fork", .sessionId = id });
    try ok(r);
    const fork = str(r, "sessionId");
    try testing.expect(!std.mem.eql(u8, fork, id));
    try testing.expectEqualStrings(id, str(acpParams(&f, "session/fork")[0], "sessionId"));
    try testing.expectEqual(0, f.server.?.called(f.a(), "thread/fork").len);
    var named: ?[]const u8 = null;
    for (acpSessions(&f).sessions(f.a())) |s| if (std.mem.eql(u8, s.session_id, fork)) {
        named = s.name;
    };
    try testing.expectEqualStrings("一つめ のフォーク", named.?);
    const original = try acpTexts(&f, id);
    const copied = try acpTexts(&f, fork);
    try testing.expectEqual(original.len, copied.len);
    for (original, copied) |x, y| try testing.expectEqualStrings(x, y);
    // Claude in Chrome is Claude Code's.
    r = try f.control(.{ .op = "session.fork", .sessionId = id, .chrome = true });
    try testing.expectEqualStrings("Codex のセッションは、Claude in Chrome つきではフォークできません。", str(r, "error"));

    try ok(try f.ask(.{ .type = "session.rename", .requestId = "rename", .sessionId = id, .name = "調べもの" }));
    const set = acpParams(&f, "session/set_title");
    try testing.expectEqual(1, set.len);
    try testing.expectEqualStrings(id, str(set[0], "sessionId"));
    try testing.expectEqualStrings("調べもの", str(set[0], "title"));
}

// 7
test "a_conversation_begun_over_codex_acp_is_opened_again_over_the_app_server_once_the_setting_is_off" {
    var f: Fixture = undefined;
    try codexFixture(&f, true, true);
    defer f.deinit();
    var r = try launchCodex(&f, "launch");
    const id = str(r, "sessionId");
    try ok(try typed(&f, "one", id, "一つめ"));
    try untilText(&f, id, "応答：一つめ");
    // Gasho lets go of it, and the setting is turned off.
    try expectJson(&f, "{\"ok\":true}", try f.ask(.{ .type = "session.remove", .requestId = "remove", .sessionId = id }));
    try f.set(settings.codex_acp, false);
    r = try launchCodex(&f, "app-server");
    try testing.expectEqualStrings(THREAD, str(r, "sessionId"));
    try Constant.set(&f, "thread/list", try std.fmt.allocPrint(f.a(),
        \\{{"data":[{{"id":"{s}","cwd":"{s}","updatedAt":500,"preview":"一つめ"}}],"nextCursor":null}}
    , .{ id, f.folder }));
    try Constant.set(&f, "thread/resume", try std.fmt.allocPrint(f.a(),
        \\{{"thread":{{"id":"{s}","cwd":"{s}","status":{{"type":"idle"}},"preview":"一つめ"}}}}
    , .{ id, f.folder }));
    r = try f.ask(.{ .type = "session.history", .requestId = "history", .cwd = f.folder });
    const found = for (r.get("history").?.array.items) |c| {
        if (std.mem.eql(u8, str(c, "sessionId"), id) and std.mem.eql(u8, str(c, "agent"), "codex")) break true;
    } else false;
    try testing.expect(found);
    try testing.expectEqual(0, acpParams(&f, "session/list").len);
    r = try f.ask(.{ .type = "session.resume", .requestId = "resume", .sessionId = id });
    try ok(r);
    try testing.expectEqualStrings(id, str(r, "sessionId"));
    try testing.expectEqualStrings(id, str(f.server.?.called(f.a(), "thread/resume")[0], "threadId"));
    try testing.expect(!acpSessions(&f).has(id));
    try testing.expectEqual(0, acpParams(&f, "session/load").len);
}

test "with_codex_acp_on_a_chat_of_codex_runs_over_codex_acp_read_only_without_approvals_and_searching_the_web" {
    var f: Fixture = undefined;
    try codexFixture(&f, true, true);
    defer f.deinit();
    const a = f.a();
    // A chat in a folder of its own, as Just Chat makes one: a session started in a chat's folder is a chat too.
    const chat_folder = try f.path("chat");
    try fs.makeDirs(io, chat_folder, 0o700);
    const r = try f.ask(.{ .type = "session.launch", .requestId = "chat", .cwd = chat_folder, .trust = true, .agent = "codex", .profile = "chat" });
    try ok(r);
    const chat = str(r, "sessionId");
    try testing.expectEqual(0, f.server.?.called(a, "thread/start").len);
    // Read-only, never asking, searching the web live: in a process of its own, given them as Codex's config.
    const configOf = struct {
        fn of(env: []const [2][]const u8) ?[]const u8 {
            for (env) |e| if (std.mem.eql(u8, e[0], "CODEX_CONFIG")) return e[1];
            return null;
        }
    }.of;
    const chat_env = f.codex.?.envsOf(a, "session/new")[0];
    const config_json = try json.parse(a, configOf(chat_env).?);
    try expectJson(&f, "{\"sandbox_mode\":\"read-only\",\"approval_policy\":\"never\",\"web_search\":\"live\"}", config_json);
    const new = acpParams(&f, "session/new");
    try testing.expectEqual(1, new.len);
    try testing.expectEqual(null, new[0].get("systemPrompt"));
    try expectJson(&f, "[]", new[0].get("mcpServers"));
    if (Value.asArray(new[0].get("configOptions"))) |opts| for (opts) |o| try testing.expect(!std.mem.eql(u8, str(o, "configId"), "mode"));
    try testing.expectEqual(0, acpParams(&f, "session/set_mode").len);
    f.d.session.central.?.emitSessions();
    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        if (f.listed(chat)) |s| if (std.mem.eql(u8, str(s, "profile"), "chat")) break;
        try w.tick("the chat listed");
    }

    // It is talked to as any session of Codex over codex-acp.
    try ok(try typed(&f, "hi", chat, "こんにちは"));
    try untilParams(&f, "session/prompt", 1);

    // A session that is not a chat, started after it in another folder, runs in the account's own process.
    try ok(try launchCodex(&f, "work"));
    try untilParams(&f, "session/new", 2);
    const envs = f.codex.?.envsOf(a, "session/new");
    try testing.expectEqual(2, envs.len);
    try testing.expect(configOf(envs[0]) != null);
    try testing.expectEqual(null, configOf(envs[1]));
}

test "with_codex_acp_on_its_models_are_told_as_gasho_daemon_starts_and_the_app_server_is_not_asked" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.withCodex();
    try f.set(settings.codex_acp, true);
    try f.daemon(null);
    try Constant.set(&f, "model/list",
        \\{"data":[{"id":"gpt-6.2-sol","model":"gpt-6.2-sol","displayName":"GPT-6.2-Sol","supportedReasoningEfforts":[{"reasoningEffort":"low"}],"defaultReasoningEffort":"low"}],"nextCursor":null}
    );
    try f.d.refreshCodex();
    var w: Fixture.Wait = .{};
    const models = while (true) {
        f.d.emitCapabilities();
        try f.sentNow();
        var i = f.seen.items.len;
        const told: ?Value = while (i > 0) {
            i -= 1;
            const m = f.seen.items[i];
            if (!std.mem.eql(u8, str(m, "type"), "capabilities")) continue;
            const codex = (m.get("agents") orelse continue).get("codex") orelse continue;
            break codex.get("models");
        } else null;
        if (told) |x| if (x == .array and x.array.items.len > 0) break x.array.items;
        try w.tick("the models");
    };
    try testing.expectEqualStrings(@import("fake_codex_acp.zig").MODELS[0].id, str(models[0], "id"));
    try testing.expect(acpParams(&f, "session/options").len > 0);
    try io.sleep(.fromMilliseconds(300), .awake);
    try testing.expectEqual(0, f.server.?.called(f.a(), "model/list").len);
}

// ---- launch/tests.rs ---------------------------------------------------------------------------------------------

test "a_chat_and_a_session_of_qwen_code_are_not_started_with_the_orchestration_tools" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    f.mcp_program = "/opt/gasho/current/gasho-daemon";
    try f.daemon(.available);
    var r = try f.ask(.{ .type = "session.launch", .requestId = "chat", .cwd = f.folder, .agent = "antigravity", .profile = "chat", .orchestration = true });
    try testing.expect(!r.get("ok").?.bool);
    try expectContains(str(r, "error"), "チャットのセッションでは");
    r = try f.ask(.{ .type = "session.launch", .requestId = "qwen", .cwd = f.folder, .agent = "qwen", .orchestration = true });
    try testing.expect(!r.get("ok").?.bool);
    try expectContains(str(r, "error"), "Qwen Code のセッションでは");
    try testing.expectEqual(0, (try f.controlSessions()).len);
}

// ---- Codex's accounts over codex-acp (4rtofl/Gasho.Daemon#349) ---------------------------------------------------

/// A saved account of Codex besides "home" (the default).
const WORK = "11111111-2222-3333-4444-555555555555";

/// The CODEX_HOME each process of the stand-in that read or logged in an account was started with (null: Codex's own).
fn accountHomes(f: *Fixture) ![]const ?[]const u8 {
    f.mutex.lockUncancelable(io);
    defer f.mutex.unlock(io);
    var out: std.ArrayList(?[]const u8) = .empty;
    for (f.envs.items) |env| {
        var home: ?[]const u8 = null;
        for (env) |e| if (std.mem.eql(u8, e.name, "CODEX_HOME")) {
            home = e.value;
        };
        try out.append(f.a(), home);
    }
    return out.items;
}

/// The capabilities sent last once `ok` holds of them (emitted again until then).
fn capabilitiesUntil(f: *Fixture, what: []const u8, comptime okay: fn (Value) bool) !Value {
    var w: Fixture.Wait = .{};
    while (true) {
        f.d.emitCapabilities();
        try f.sentNow();
        var i = f.seen.items.len;
        while (i > 0) {
            i -= 1;
            const m = f.seen.items[i];
            if (!std.mem.eql(u8, str(m, "type"), "capabilities")) continue;
            if (okay(m)) return m;
            break;
        }
        try w.tick(what);
    }
}

fn codexAccountsOf(caps: Value) []const Value {
    const accounts = caps.get("accounts") orelse return &.{};
    const codex = accounts.get("codex") orelse return &.{};
    return if (Value.asArray(codex.get("accounts"))) |x| x else &.{};
}

fn codexLogin(caps: Value) ?Value {
    const accounts = caps.get("accounts") orelse return null;
    const codex = accounts.get("codex") orelse return null;
    const login = codex.get("login") orelse return null;
    return if (login == .null) null else login;
}

const LOGIN_START = .{ .type = "account.login.start", .requestId = "login", .agent = "codex" };

/// A fixture with codex-acp on; the stand-in logged in or not.
fn accountsFixture(f: *Fixture, logged_in: bool) !void {
    try f.init();
    try f.withCodex();
    try f.set(settings.codex_acp, true);
    f.codex.?.world.logged_in = logged_in;
    try f.daemon(null);
}

test "the_sessions_of_codex_over_codex_acp_run_in_a_process_of_each_account_with_its_codex_home" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.withCodex();
    try f.set(settings.codex_acp, true);
    try fs.makeDirs(io, try f.path("accounts/codex/" ++ WORK), 0o700);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = try f.path("accounts.json"), .data = "{\"codex\":{\"default\":\"home\",\"accounts\":[\"" ++ WORK ++ "\"]}}" });
    try f.daemon(null);
    // The process that reads codex-acp's models once Codex is found is not one of the sessions'.
    try f.d.refreshCodex();
    var w: Fixture.Wait = .{};
    while (acpParams(&f, "session/options").len == 0) try w.tick("the models");
    try untilAcpEnded(&f);
    const launches = [_]struct { id: []const u8, account: ?[]const u8 }{
        .{ .id = "w1", .account = WORK }, .{ .id = "h1", .account = null }, .{ .id = "w2", .account = WORK },
    };
    for (launches) |l| try ok(try f.ask(.{ .type = "session.launch", .requestId = l.id, .cwd = f.folder, .trust = true, .agent = "codex", .account = l.account }));
    try testing.expectEqual(3, acpParams(&f, "session/new").len);
    {
        f.codex.?.lock();
        defer f.codex.?.unlock();
        try testing.expectEqual(2, f.codex.?.world.running);
    }
    const envs = f.codex.?.envsOf(f.a(), "session/new");
    const homeOf = struct {
        fn of(env: []const [2][]const u8) ?[]const u8 {
            for (env) |e| if (std.mem.eql(u8, e[0], "CODEX_HOME")) return e[1];
            return null;
        }
    }.of;
    for ([_]usize{ 0, 2 }) |i| try testing.expect(std.mem.endsWith(u8, homeOf(envs[i]).?, "codex/" ++ WORK));
    // The default account ("home") runs with Codex's own CODEX_HOME.
    try testing.expectEqual(null, homeOf(envs[1]));
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    var work: usize = 0;
    var home: usize = 0;
    for (f.lastSessions()) |s| {
        if (!std.mem.eql(u8, str(s, "agent"), "codex")) continue;
        if (std.mem.eql(u8, str(s, "account"), WORK)) work += 1;
        if (std.mem.eql(u8, str(s, "account"), "home")) home += 1;
    }
    try testing.expectEqual(2, work);
    try testing.expectEqual(1, home);
}

test "with_codex_acp_on_a_login_of_codex_shows_the_page_and_the_code_codex_acp_gives" {
    var f: Fixture = undefined;
    try accountsFixture(&f, false);
    defer f.deinit();
    // Codex is looked for now, not waited for.
    try f.d.refreshCodex();
    const r = try f.ask(LOGIN_START);
    try ok(r);
    const login = r.get("login").?;
    const page = @import("fake_codex_acp.zig");
    try testing.expectEqualStrings(page.DEVICE_URL, str(login, "url"));
    try testing.expectEqualStrings(page.DEVICE_CODE, str(login, "userCode"));
    try testing.expect(!login.get("needsCode").?.bool);
    // Asked of codex-acp, with the URL elicitation Gasho takes for it; not of the app-server.
    const auth = acpParams(&f, "authenticate");
    try testing.expectEqual(1, auth.len);
    try testing.expectEqualStrings("chat-gpt-device-code", str(auth[0], "methodId"));
    // (A process of the account's sessions, which reads codex-acp's models, is not told it.)
    var told = false;
    for (acpParams(&f, "initialize")) |i| {
        const caps = i.get("clientCapabilities") orelse continue;
        const elicitation = caps.get("elicitation") orelse continue;
        if (elicitation.get("url")) |u| told = told or u == .object;
    }
    try testing.expect(told);
    // In the folder of the account it logs in, as its CODEX_HOME.
    const folder = try f.path("accounts/codex");
    var in_folder = false;
    for (try accountHomes(&f)) |h| {
        if (h) |x| in_folder = in_folder or std.mem.startsWith(u8, x, folder);
    }
    try testing.expect(in_folder);
    // The login is shown with its page and code, as Codex's are now.
    const caps = try capabilitiesUntil(&f, "the login", struct {
        fn of(c: Value) bool {
            const l = codexLogin(c) orelse return false;
            return std.mem.eql(u8, str(l, "url"), @import("fake_codex_acp.zig").DEVICE_URL);
        }
    }.of);
    try testing.expectEqualStrings(page.DEVICE_CODE, str(codexLogin(caps).?, "userCode"));
}

test "with_codex_acp_on_a_login_once_finished_lists_the_account_logged_in_with_its_email_and_plan" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.withCodex();
    try f.set(settings.codex_acp, true);
    f.codex.?.world.logged_in = false;
    // auth/status says "unknown" at first, and the state in auth/status_update.
    f.codex.?.world.slow_status = true;
    f.codex.?.world.email = "new@example.com";
    f.codex.?.world.plan = "pro";
    try f.daemon(null);
    try f.d.refreshCodex();
    try ok(try f.ask(LOGIN_START));
    f.codex.?.approveLogin();
    const caps = try capabilitiesUntil(&f, "the new account", struct {
        fn of(c: Value) bool {
            return codexAccountsOf(c).len == 2 and codexLogin(c) == null;
        }
    }.of);
    const added = codexAccountsOf(caps)[1];
    try testing.expectEqualStrings("available", str(added, "status"));
    try testing.expectEqualStrings("new@example.com", str(added, "email"));
    try testing.expectEqualStrings("pro", str(added, "plan"));
    // Kept, with its folder.
    _ = try Io.Dir.cwd().statFile(io, try f.path(try std.fmt.allocPrint(f.a(), "accounts/codex/{s}", .{str(added, "id")})), .{});
    // The person's login is never read nor told.
    try testing.expect(std.mem.find(u8, try json.stringifyAlloc(f.a(), caps), "auth.json") == null);
}

test "with_codex_acp_on_giving_a_login_up_cancels_its_request_in_codex_acp_and_ends_it" {
    var f: Fixture = undefined;
    try accountsFixture(&f, false);
    defer f.deinit();
    try f.d.refreshCodex();
    const r = try f.ask(LOGIN_START);
    try ok(r);
    const login_id = str(r.get("login").?, "loginId");
    const request = f.codex.?.received(f.a(), "authenticate")[0].get("id").?;
    try ok(try f.ask(.{ .type = "account.login.cancel", .requestId = "cancel", .loginId = login_id }));
    var w: Fixture.Wait = .{};
    cancelled: while (true) {
        for (acpParams(&f, "$/cancel_request")) |p| if (p.get("requestId").?.eql(request)) break :cancelled;
        try w.tick("the cancel");
    }
    const no_login = struct {
        fn of(c: Value) bool {
            return codexLogin(c) == null;
        }
    }.of;
    var caps = try capabilitiesUntil(&f, "no login", no_login);
    try testing.expectEqual(1, codexAccountsOf(caps).len);
    // Its folder is taken away, and approving it afterwards saves nothing.
    f.codex.?.approveLogin();
    try io.sleep(.fromMilliseconds(200), .awake);
    var left: usize = 0;
    if (Io.Dir.cwd().openDir(io, try f.path("accounts/codex"), .{ .iterate = true })) |dir_| {
        var dir = dir_;
        defer dir.close(io);
        var it = dir.iterate();
        while (try it.next(io)) |_| left += 1;
    } else |_| {}
    try testing.expectEqual(0, left);
    caps = try capabilitiesUntil(&f, "still home alone", no_login);
    try testing.expectEqual(1, codexAccountsOf(caps).len);
}

test "with_codex_acp_on_a_logout_goes_to_codex_acp_and_the_account_shows_logged_out" {
    var f: Fixture = undefined;
    try accountsFixture(&f, true);
    defer f.deinit();
    try f.d.refreshCodex();
    _ = try capabilitiesUntil(&f, "home logged in", struct {
        fn of(c: Value) bool {
            const list = codexAccountsOf(c);
            return list.len > 0 and std.mem.eql(u8, str(list[0], "status"), "available");
        }
    }.of);
    try ok(try f.ask(.{ .type = "account.logout", .requestId = "logout", .agent = "codex", .account = "home" }));
    try testing.expectEqual(1, f.codex.?.received(f.a(), "logout").len);
    // In Codex's own CODEX_HOME, as "home" runs.
    const homes = try accountHomes(&f);
    try testing.expect(homes.len > 0);
    for (homes) |h| try testing.expectEqual(null, h);
    const caps = try capabilitiesUntil(&f, "home logged out", struct {
        fn of(c: Value) bool {
            const list = codexAccountsOf(c);
            return list.len > 0 and std.mem.eql(u8, str(list[0], "status"), "loginRequired");
        }
    }.of);
    const email = codexAccountsOf(caps)[0].get("email");
    try testing.expect(email == null or email.? == .null);
}

/// The usage sent after the first `from` messages seen.
fn nextUsage(f: *Fixture, from: usize) !Value {
    var w: Fixture.Wait = .{};
    while (true) {
        try f.sentNow();
        for (f.seen.items[from..]) |m| if (std.mem.eql(u8, str(m, "type"), "usage")) return m;
        try w.tick("the usage");
    }
}

fn untilPercent(f: *Fixture, percent: f64) !void {
    var w: Fixture.Wait = .{};
    while (true) {
        const list = acpSessions(f).sessions(f.a());
        if (list.len > 0) if (list[0].codex_limits) |l| if (l.primary) |x| if (x.percent == percent) return;
        try w.tick("the session's limits");
    }
}

test "with_codex_acp_on_the_usage_comes_from_quota_status_as_now_and_is_shown_again_on_an_update" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.withCodex();
    try f.set(settings.codex_acp, true);
    const Quota = @import("fake_codex_acp.zig").FakeCodexAcp;
    f.codex.?.world.quota = Quota.quotaOf(f.a(), 42);
    try f.daemon(null);
    const ask_usage = .{ .type = "usage.get", .agent = "codex", .account = "home" };
    // The account's, before any session runs: read with quota/status, in the shape of Codex's limits.
    try f.sentNow();
    var from = f.seen.items.len;
    try f.onHub(ask_usage);
    var u = try nextUsage(&f, from);
    const primary = u.get("codex").?.get("primary").?;
    const secondary = u.get("codex").?.get("secondary").?;
    try expectJson(&f, "{\"percent\":42.0,\"minutes\":300,\"resetsAt\":1797789600000}", primary);
    try testing.expectEqualStrings("3.0", try json.stringifyAlloc(f.a(), secondary.get("percent").?));
    try testing.expectEqual(10080, secondary.get("minutes").?.int);
    try testing.expectEqualStrings("plus", str(u.get("codex").?, "plan"));
    try testing.expect(f.codex.?.received(f.a(), "quota/status").len > 0);

    // A session shows them as a session of Codex shows them.
    try ok(try launchCodex(&f, "launch"));
    try untilPercent(&f, 42);

    // codex-acp tells them again: shown again, in the session and for the account.
    {
        f.codex.?.lock();
        defer f.codex.?.unlock();
        f.codex.?.world.quota = Quota.quotaOf(f.a(), 55);
    }
    f.codex.?.notify("quota/status_update", Quota.quotaOf(f.a(), 55));
    try untilPercent(&f, 55);
    try f.sentNow();
    from = f.seen.items.len;
    try f.onHub(ask_usage);
    u = try nextUsage(&f, from);
    try testing.expectEqualStrings("55.0", try json.stringifyAlloc(f.a(), u.get("codex").?.get("primary").?.get("percent").?));
}
