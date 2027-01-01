// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The screen tools in the mock agents (mock_agents/screen.rs): a step call calls one as the real agents do, by what
//! gasho-daemon gave the session for Gasho's MCP server. gasho-daemon gives the server the session's key and its control
//! socket in its environment (session_args, GashoMcp): in Claude Code's --mcp-config, in Codex's mcp_servers.gasho of
//! thread/start and thread/resume, in the mcpServers of ACP's session/new, load and resume. The mock reads them there
//! and calls the tool with what `gasho-daemon mcp` does with it (callDaemon): over the control socket (screen.call),
//! where gasho-daemon decides it, asks the person when it must, and sends it to the Gasho server. Only the stdio of
//! `gasho-daemon mcp` is left out: the mock does not start the server. The orchestration tools go the same way
//! (orchestration.call; orchestration.zig).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const Why = @import("../../base/why.zig").Why;
const tools = @import("../../visual/senju/tools.zig");
const mcp = @import("../../visual/mcp.zig");
const names = @import("../../system/orchestration.zig");
const giving = @import("orchestration.zig");
const senju = @import("senju.zig");
const Value = json.Value;

/// What a session was given for the tools that gasho-daemon answers: its key and gasho-daemon's control socket, and
/// which of them it has.
pub const ScreenEnv = struct {
    key: []const u8,
    socket: []const u8,
    screen: bool,
    orchestration: bool,

    /// Whether the session has the tool.
    pub fn has(e: ScreenEnv, tool: []const u8) bool {
        return if (isOrchestration(tool)) e.orchestration else e.screen;
    }
};

fn isOrchestration(tool: []const u8) bool {
    for (names.NAMES) |n| if (std.mem.eql(u8, n, tool)) return true;
    return false;
}

fn isScreen(tool: []const u8) bool {
    for (tools.NAMES) |n| if (std.mem.eql(u8, n, tool)) return true;
    return false;
}

/// What the mock says when its session has not the tool, and the turn ends. Of a screen tool: why there are no mock
/// Senjus, when the mocks' folder `home` says it (senju.MISSING_FILE), else how a session is given them.
pub fn noToolsText(arena: Allocator, io: Io, tool: []const u8, home: ?[]const u8) Allocator.Error![]const u8 {
    if (isOrchestration(tool)) return giving.NO_TOOLS_TEXT;
    if (home) |h| if (try senju.missingReason(arena, io, h)) |why|
        return std.fmt.allocPrint(arena, "仮の Senju がありません（{s}）。このセッションには、Gasho の画面の道具がありません。ここで止めます。", .{why});
    return "このセッションには、Gasho の画面の道具がありません。画面の道具は、Beta 機能 senju が On で、Senju（検証ステージでは仮の Senju）が Gasho の端末の一覧にあるときに起動したセッションにだけ渡ります。設定でチャネルを Beta にし、senju を On にしてから、新しいセッションを起動して、もう一度選んでください。ここで止めます。";
}

/// What the mock says when a call was refused (the tool answered an error: refused, or the person's answer has not come
/// yet), and the step does not go on: the turn ends, as the rule on the screen tools says.
pub const REFUSED_TEXT = "画面の道具が使えないと答えた（断られた、または確認の答えを待っている）ので、答えの文のとおりにし、同じ呼び出しは繰り返さずに、ここで止めます。";

/// What the mock says when the call of `tool` was refused.
pub fn refusedText(tool: []const u8) []const u8 {
    return if (isOrchestration(tool)) giving.REFUSED_TEXT else REFUSED_TEXT;
}

/// A server's entry with the screen tools or the orchestration tools: its `--tools` has `screen` or `orchestration`, and
/// its environment the key and the socket (`env` as an object, as Claude Code and Codex take it, or as ACP's list of
/// names and values).
pub fn ofServer(entry: Value) ?ScreenEnv {
    const args = Value.asArray(entry.get("args")) orelse return null;
    var i: usize = 0;
    while (i < args.len and !std.mem.eql(u8, Value.asString(args[i]) orelse "", mcp.TOOLS_OPTION)) i += 1;
    if (i + 1 >= args.len) return null;
    const list = Value.asString(args[i + 1]) orelse return null;
    var screen = false;
    var orchestration = false;
    var parts = std.mem.splitScalar(u8, list, ',');
    while (parts.next()) |t| {
        const word = std.mem.trim(u8, t, " \t\r\n");
        if (std.mem.eql(u8, word, "screen")) screen = true;
        if (std.mem.eql(u8, word, "orchestration")) orchestration = true;
    }
    if (!screen and !orchestration) return null;
    const key = variable(entry, mcp.KEY_ENV) orelse return null;
    const socket = variable(entry, mcp.SOCKET_ENV) orelse return null;
    if (key.len == 0 or socket.len == 0) return null;
    return .{ .key = key, .socket = socket, .screen = screen, .orchestration = orchestration };
}

fn variable(entry: Value, name: []const u8) ?[]const u8 {
    const env = entry.get("env") orelse return null;
    return switch (env) {
        .object => |o| Value.asString(o.get(name)),
        .array => |a| for (a.items) |e| {
            if (std.mem.eql(u8, Value.asString(e.get("name")) orelse "", name)) break Value.asString(e.get("value"));
        } else null,
        else => null,
    };
}

/// Claude Code's: the server gasho of `--mcp-config` (`--mcp-config=<JSON>` or `--mcp-config <JSON>`).
pub fn ofClaudeArgs(arena: Allocator, args: []const []const u8) Allocator.Error!?ScreenEnv {
    for (args, 0..) |a, i| {
        const config = if (std.mem.startsWith(u8, a, "--mcp-config="))
            a["--mcp-config=".len..]
        else if (std.mem.eql(u8, a, "--mcp-config") and i + 1 < args.len)
            args[i + 1]
        else
            continue;
        const v = json.parse(arena, config) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const servers = v.get("mcpServers") orelse continue;
        const server = servers.get(mcp.SERVER_NAME) orelse continue;
        if (ofServer(server)) |env| return env;
    }
    return null;
}

/// Codex's: mcp_servers.gasho in the config of thread/start or thread/resume.
pub fn ofCodex(params: Value) ?ScreenEnv {
    const config = params.get("config") orelse return null;
    const entry = config.get("mcp_servers." ++ mcp.SERVER_NAME) orelse
        (config.get("mcp_servers") orelse return null).get(mcp.SERVER_NAME) orelse return null;
    return ofServer(entry);
}

/// Antigravity's: the server gasho of the mcpServers of session/new, load or resume.
pub fn ofAcp(params: Value) ?ScreenEnv {
    for (Value.asArray(params.get("mcpServers")) orelse return null) |s| {
        if (std.mem.eql(u8, Value.asString(s.get("name")) orelse "", mcp.SERVER_NAME)) return ofServer(s);
    }
    return null;
}

/// A call's answer, as the MCP tool answers it (tools/call's result: content, isError). What it makes is in the arena
/// given to each.
pub const Called = struct {
    answer: Value,

    pub fn isError(c: Called) bool {
        return Value.asBool(c.answer.get("isError")) == true;
    }

    fn content(c: Called) []const Value {
        return Value.asArray(c.answer.get("content")) orelse &.{};
    }

    /// Its texts, a line between them.
    pub fn text(c: Called, arena: Allocator) Allocator.Error![]const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (c.content()) |item| if (Value.asString(item.get("text"))) |t| try out.append(arena, t);
        return std.mem.join(arena, "\n", out.items);
    }

    fn isImage(item: Value) bool {
        return std.mem.eql(u8, Value.asString(item.get("type")) orelse "", "image");
    }

    /// Whether it has a screenshot.
    pub fn hasImage(c: Called) bool {
        for (c.content()) |item| if (isImage(item)) return true;
        return false;
    }

    /// The content as Claude Code keeps an MCP tool's result in its transcript: an image as a block with its source.
    pub fn claudeContent(c: Called, arena: Allocator) Allocator.Error!Value {
        var out: json.Array = .empty;
        for (c.content()) |item| {
            if (!isImage(item)) {
                try out.append(arena, item);
                continue;
            }
            try out.append(arena, try json.from(arena, .{ .type = "image", .source = .{
                .type = "base64",
                .media_type = item.get("mimeType") orelse Value{ .string = "image/png" },
                .data = item.get("data") orelse Value{ .string = "" },
            } }));
        }
        return .{ .array = out };
    }

    /// The content as the MCP server gave it (Codex's mcpToolCall result).
    pub fn mcpContent(c: Called, arena: Allocator) Allocator.Error!Value {
        var out: json.Array = .empty;
        try out.appendSlice(arena, c.content());
        return .{ .array = out };
    }

    /// The content without its images, for the screen of the terminal: what the mock says it got.
    pub fn shown(c: Called, arena: Allocator) Allocator.Error![]const u8 {
        const t = try c.text(arena);
        return if (c.hasImage()) std.fmt.allocPrint(arena, "[画像] {s}", .{t}) else t;
    }
};

/// Calls the tool `tool` with `input` as `gasho-daemon mcp` does, by what the session was given (`env`): null when it
/// was not given it (the agent has no such tool; noToolsText).
pub fn call(
    arena: Allocator,
    io: Io,
    env: ?ScreenEnv,
    tool: []const u8,
    input: Value,
) error{ OutOfMemory, Canceled }!?Called {
    const e = env orelse return null;
    if (!e.has(tool)) return null;
    const op = if (isOrchestration(tool)) names.CALL_OP else tools.CALL_OP;
    return .{ .answer = try tools.callDaemon(arena, io, op, tool, input, .{ .key = e.key, .socket = e.socket }) };
}

/// Checks a step call of a file that names a screen tool: the tool is one of the screen tools, and its input reads as its
/// command. Why it is not, or null.
pub fn check(arena: Allocator, tool: []const u8, input: Value) Allocator.Error!?[]const u8 {
    if (!isScreen(tool)) return try std.fmt.allocPrint(arena, "screen は画面の道具（{s}）のどれかです：{s}", .{
        try std.mem.join(arena, "・", &tools.NAMES),
        tool,
    });
    if (input != .object) return "screen の input はオブジェクトです";
    if (!std.mem.eql(u8, tool, tools.DEVICES) and !std.mem.eql(u8, tool, tools.WAIT)) {
        var why: Why = .{};
        _ = tools.commandOf(arena, tool, input, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return why.text,
        };
    }
    return null;
}

// ---- a gasho-daemon's control socket for the tests ------------------------------------------------------------------

/// A control socket that answers each call with the next of the answers given, and keeps what it was asked.
pub const FakeDaemon = struct {
    dir: fs.TempDir,
    server: Io.net.Server,
    env: ScreenEnv,
    answers: []const Value,
    asked: std.ArrayList(Value) = .empty,
    arena: std.heap.ArenaAllocator,
    task: Io.Future(void) = undefined,

    pub fn shotAnswer(arena: Allocator) !Value {
        return json.parse(arena,
            \\{"content":[{"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"},
            \\{"type":"text","text":"モックの Senju（つながっている）の画面 1280x800 画素（画面 main）。"}],"isError":false}
        );
    }

    pub fn refusedAnswer(arena: Allocator, reason: []const u8) !Value {
        return json.from(arena, .{ .content = .{.{ .type = "text", .text = reason }}, .isError = true });
    }

    /// `answers` must live as long as it.
    pub fn start(gpa: Allocator, io: Io, answers: []const Value) !*FakeDaemon {
        const d = try gpa.create(FakeDaemon);
        errdefer gpa.destroy(d);
        d.* = .{
            .dir = try .init(io, gpa, "gs"),
            .server = undefined,
            .env = undefined,
            .answers = answers,
            .arena = .init(gpa),
        };
        const socket = try d.dir.join(d.arena.allocator(), "c.sock");
        const address = try Io.net.UnixAddress.init(socket);
        d.server = try address.listen(io, .{});
        d.env = .{ .key = "key-1", .socket = socket, .screen = true, .orchestration = true };
        d.task = try io.concurrent(serve, .{ d, io });
        return d;
    }

    fn serve(d: *FakeDaemon, io: Io) void {
        for (d.answers) |answer| d.one(io, answer) catch return;
    }

    fn one(d: *FakeDaemon, io: Io, answer: Value) !void {
        const a = d.arena.allocator();
        var stream = try d.server.accept(io);
        defer stream.close(io);
        var rb: [4096]u8 = undefined;
        var r = stream.reader(io, &rb);
        var line: Io.Writer.Allocating = .init(a);
        _ = try r.interface.streamDelimiter(&line.writer, '\n');
        try d.asked.append(a, try json.parse(a, line.written()));
        var wb: [4096]u8 = undefined;
        var w = stream.writer(io, &wb);
        try json.write(&w.interface, try json.from(a, .{ .ok = true, .result = answer }));
        try w.interface.writeByte('\n');
        try w.interface.flush();
    }

    pub fn deinit(d: *FakeDaemon, gpa: Allocator, io: Io) void {
        d.task.cancel(io);
        d.server.deinit(io);
        d.dir.deinit();
        d.arena.deinit();
        gpa.destroy(d);
    }
};

// ---- tests (screen/tests.rs) ---------------------------------------------------------------------------------------

const testing = std.testing;
const session_args = @import("../../session/session_args.zig");

/// Gasho's MCP server as gasho-daemon gives it to a session, with the screen tools or without.
fn testServer(screen: bool) session_args.GashoMcp {
    var t = mcp.Tools.ALL;
    t.screen = screen;
    const m: session_args.GashoMcp = .{ .program = "/g/gasho-daemon", .tools = t };
    return m.withScreen("key-1", "/s/control.sock");
}

fn expectEnv(got: ?ScreenEnv) !void {
    const e = got.?;
    try testing.expectEqualStrings("key-1", e.key);
    try testing.expectEqualStrings("/s/control.sock", e.socket);
    try testing.expect(e.screen and !e.orchestration);
}

// The mocks read the key and the socket where gasho-daemon gives them to each agent.
test "the_key_and_the_socket_are_read_where_gasho_daemon_gives_them_to_each_agent" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const with = testServer(true);
    const args = try with.claudeArgs(a);
    try expectEnv(try ofClaudeArgs(a, args));
    const split = [_][]const u8{ "--mcp-config", args[0]["--mcp-config=".len..], args[1] };
    try expectEnv(try ofClaudeArgs(a, &split));
    var thread = try json.parse(a, "{\"cwd\":\"/w\"}");
    try with.addToCodex(a, &thread);
    try expectEnv(ofCodex(thread));
    try expectEnv(ofAcp(try json.from(a, .{ .cwd = "/w", .mcpServers = .{try with.acp(a)} })));

    const without = testServer(false);
    try testing.expect(try ofClaudeArgs(a, try without.claudeArgs(a)) == null);
    var other = try json.parse(a, "{\"cwd\":\"/w\"}");
    try without.addToCodex(a, &other);
    try testing.expect(ofCodex(other) == null);
    try testing.expect(ofAcp(try json.from(a, .{ .mcpServers = .{try without.acp(a)} })) == null);
    try testing.expect(ofAcp(try json.parse(a, "{\"mcpServers\":[]}")) == null);
    try testing.expect(try ofClaudeArgs(a, &.{ "--model", "opus" }) == null);
}

// A call goes as `gasho-daemon mcp` sends it (screen.call with the session's key), and its answer is shown as each agent
// keeps an MCP tool's.
test "a_call_goes_over_the_control_socket_with_the_key_and_its_answer_is_kept_as_the_agents_keep_it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    const shot = try FakeDaemon.shotAnswer(a);
    const d = try FakeDaemon.start(testing.allocator, io, &.{ shot, try FakeDaemon.refusedAnswer(a, "断りました") });
    defer d.deinit(testing.allocator, io);
    const input = try json.from(a, .{ .device = "モックの Senju（つながっている）" });
    const called = (try call(a, io, d.env, "screen_screenshot", input)).?;
    try testing.expect(d.asked.items[0].eql(try json.from(a, .{ .op = "screen.call", .key = "key-1", .tool = "screen_screenshot", .arguments = input })));
    try testing.expect(!called.isError());
    try testing.expect(called.hasImage());
    try testing.expect(std.mem.startsWith(u8, try called.shown(a), "[画像] モックの Senju"));
    const blocks = try called.claudeContent(a);
    try testing.expect(blocks.array.items[0].eql(try json.from(a, .{ .type = "image", .source = .{ .type = "base64", .media_type = "image/png", .data = "iVBORw0KGgo=" } })));
    try testing.expect((try called.mcpContent(a)).eql(shot.get("content").?));
    const refused = (try call(a, io, d.env, "screen_click", try json.from(a, .{ .x = 1, .y = 2 }))).?;
    try testing.expect(refused.isError());
    try testing.expectEqualStrings("断りました", try refused.text(a));
    try testing.expect(!refused.hasImage());
    // Not given the tools: there is no call.
    try testing.expect(try call(a, io, null, "screen_screenshot", input) == null);
}

test "a_step_names_a_screen_tool_with_an_input_its_command_reads" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_]struct { []const u8, []const u8, bool }{
        .{ "screen_screenshot", "{}", true },
        .{ "screen_devices", "{}", true },
        .{ "screen_wait", "{\"seconds\":1}", true },
        .{ "screen_click", "{\"device\":\"d\",\"x\":1,\"y\":2}", true },
        .{ "screen_click", "{\"x\":1}", false },
        .{ "screen_type_text", "{\"text\":1}", false },
        .{ "screen_nope", "{}", false },
        .{ "set_steps", "{}", false },
        .{ "screen_screenshot", "[]", false },
    };
    for (cases) |c| try testing.expectEqual(c[2], try check(a, c[0], try json.parse(a, c[1])) == null);
}

// Why there are no mock Senjus is said, when the mocks' folder says it; else how a session is given the tools.
test "a_session_without_the_tools_says_why_there_are_no_mock_senjus" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    try testing.expect(std.mem.find(u8, try noToolsText(a, io, "screen_devices", t.path), "チャネルを Beta") != null);
    try testing.expect(std.mem.find(u8, try noToolsText(a, io, "screen_devices", null), "チャネルを Beta") != null);
    try fs.write(io, try t.join(a, senju.MISSING_FILE), "gasho-hub が見つからない", .{});
    try testing.expect(std.mem.startsWith(u8, try noToolsText(a, io, "screen_devices", t.path), "仮の Senju がありません（gasho-hub が見つからない）。"));
}
