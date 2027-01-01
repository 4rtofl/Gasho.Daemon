// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of agy.zig (those of mock_agents/agy.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const testing = std.testing;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const p = @import("../../proto/protocol.zig");
const Why = @import("../../base/why.zig").Why;
const acp_rpc = @import("../../codex/acp_rpc.zig");
const agy_pure = @import("../agy_pure.zig");
const agy_usage = @import("../agy_usage.zig");
const orchestration_limits = @import("../../system/orchestration_limits.zig");
const awaiting = @import("../../session/awaiting.zig");
const session_args = @import("../../session/session_args.zig");
const mcp = @import("../../visual/mcp.zig");
const agy = @import("agy.zig");
const login = @import("login.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const Value = json.Value;
const io = testing.io;
const t_ = scenario.testing_;

fn str(v: Value, key: []const u8) []const u8 {
    return Value.asString(v.get(key)) orelse "";
}

fn at(v: Value, path: []const []const u8) Value {
    var x = v;
    for (path) |k| x = x.get(k) orelse return .null;
    return x;
}

fn contains(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

const Accounts = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    mocks: []const u8 = "",
    own: []const u8 = "",
    account: login.Account = undefined,

    fn init(f: *Accounts) !void {
        f.* = .{ .arena = .init(testing.allocator), .dir = try .init(io, testing.allocator, "ga") };
        const a = f.arena.allocator();
        f.mocks = try f.dir.join(a, "mock-agents");
        f.own = try f.dir.join(a, "mock-agents/accounts/antigravity/0f8fad5b-d9cb-469f-a165-70867728950e");
        try fs.makeDirs(io, f.own, 0o777);
        f.account = try .of(a, io, .agy, f.mocks, f.own);
    }

    fn deinit(f: *Accounts) void {
        f.arena.deinit();
        f.dir.deinit();
    }

    fn login_(f: *Accounts, input: []const u8) !struct { code: i32, out: []const u8 } {
        const a = f.arena.allocator();
        var reader: Io.Reader = .fixed(input);
        var out: Io.Writer.Allocating = .init(a);
        const code = try agy.login(a, io, f.account, &reader, &out.writer);
        return .{ .code = code, .out = out.written() };
    }
};

test "login_takes_a_code_of_the_page_once_and_ends_on_a_short_one_as_agy_does" {
    var f: Accounts = undefined;
    try f.init();
    defer f.deinit();
    const a = f.arena.allocator();
    // What accounts.rs reads as "login required": the status's exit code and text.
    try testing.expectEqual(1, (try agy.loginStatus(a, io, f.account)).code);
    const short = try f.login_("abc\n");
    try testing.expectEqual(1, short.code);
    try testing.expect(contains(short.out, "  https://example.com/gasho-mock-login?agent=agy\n"));
    try testing.expectEqual(1, std.mem.count(u8, short.out, "Paste the authorization code"));
    try testing.expect(try f.account.identity(a, io) == null);
    try testing.expectEqual(0, (try f.login_("4/0AbCdEfGh\n")).code);
    const said = try agy.loginStatus(a, io, f.account);
    try testing.expectEqual(0, said.code);
    try testing.expectEqualStrings("Signed in as agy-1@example.com (Google OAuth).", said.text);
    // Where agy keeps its login under HOME, the only thing gasho-daemon keeps of what it wrote.
    try testing.expect(fs.exists(io, try std.fmt.allocPrint(a, "{s}/{s}", .{ f.own, login.AGY_TOKEN })));
    var why: Why = .{};
    try f.account.logOut(a, io, &why);
    try testing.expectEqual(1, (try agy.loginStatus(a, io, f.account)).code);
    // "home" is signed in as the mocks' own.
    const home = try agy.loginStatus(a, io, try login.Account.of(a, io, .agy, f.mocks, null));
    try testing.expect(contains(home.text, login.HOME_EMAIL));
}

test "usage_tells_each_account_s_limits_as_agy_does_and_nothing_without_a_login" {
    var f: Accounts = undefined;
    try f.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const before = try agy.usage(a, io, f.account, 0);
    try testing.expectEqual(1, before.code);
    try testing.expectEqual(0, (try agy_usage.usageOf(a, before.text, 0)).groups.len);
    try testing.expectEqual(0, (try f.login_("4/0AbCdEfGh\n")).code);
    const said = try agy.usage(a, io, f.account, 0);
    try testing.expectEqual(0, said.code);
    const read = try agy_usage.usageOf(a, said.text, 0);
    const five, const week = (try f.account.identity(a, io)).?.used();
    const gemini = read.groups[0];
    try testing.expectEqual(1, gemini.models.len);
    try testing.expectEqualStrings("Gemini 4 (mock)", gemini.models[0]);
    try testing.expectApproxEqAbs(@as(f64, @floatFromInt(five)), gemini.five_hour.?.percent, 1e-9);
    try testing.expectApproxEqAbs(@as(f64, @floatFromInt(week)), gemini.weekly.?.percent, 1e-9);
    try testing.expectEqual(2 * 3_600_000, gemini.five_hour.?.resets_at.?);
    try testing.expect(read.groups[1].weekly.?.resets_at == null);
}

const Said = struct { method: []const u8, params: Value };

const Respond = *const fn (ctx: *anyopaque, a: Allocator, method: []const u8, params: Value) Value;

fn pipe() ![2]Io.File {
    var fds: [2]std.c.fd_t = undefined;
    if (std.c.pipe2(&fds, .{ .CLOEXEC = true }) != 0) return error.Pipe;
    return .{
        .{ .handle = fds[0], .flags = .{ .nonblocking = false } },
        .{ .handle = fds[1], .flags = .{ .nonblocking = false } },
    };
}

fn serveTask(input: Io.File, output: Io.File, store: scenario.Store, qwen: bool) void {
    agy.serve(testing.allocator, io, input, output, store, qwen) catch {};
    input.close(io);
    output.close(io);
}

/// The mock on a pair of pipes, and gasho-daemon's connection to it, which allows every command (or none).
const Connected = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    thread: std.Thread,
    group: Io.Group = .init,
    rpc: *acp_rpc.AcpRpc,
    mutex: Io.Mutex = .init,
    heard_arena: std.heap.ArenaAllocator,
    log: std.ArrayList(Said) = .empty,
    allow: bool,
    respond: ?Respond = null,
    respond_ctx: *anyopaque = undefined,

    fn start(qwen: bool, allow: bool) !*Connected {
        const c = try testing.allocator.create(Connected);
        c.* = .{
            .arena = .init(testing.allocator),
            .heard_arena = .init(testing.allocator),
            .dir = try .init(io, testing.allocator, "ga"),
            .thread = undefined,
            .rpc = undefined,
            .allow = allow,
        };
        const a = c.arena.allocator();
        const to = try pipe();
        const from = try pipe();
        c.thread = try std.Thread.spawn(.{}, serveTask, .{ to[0], from[1], try agy.storeIn(a, try c.dir.join(a, "agy")), qwen });
        c.rpc = try acp_rpc.AcpRpc.over(testing.allocator, io, &c.group, "agy", .{ .read = from[0], .write = .{ .file = to[1], .socket = false } }, .{ .ctx = c, .call = handle });
        return c;
    }

    fn deinit(c: *Connected) void {
        c.rpc.close();
        c.thread.join();
        c.group.await(io) catch {};
        c.rpc.unref();
        c.dir.deinit();
        c.heard_arena.deinit();
        c.arena.deinit();
        testing.allocator.destroy(c);
    }

    fn handle(ctx: *anyopaque, rpc: *acp_rpc.AcpRpc, incoming: acp_rpc.Incoming) void {
        const c: *Connected = @ptrCast(@alignCast(ctx));
        switch (incoming) {
            .notification => |n| c.keep(n.method, n.params),
            .request => |r| {
                var arena: std.heap.ArenaAllocator = .init(testing.allocator);
                defer arena.deinit();
                const a = arena.allocator();
                const answer = if (c.respond) |respond|
                    respond(c.respond_ctx, a, r.method, r.params)
                else
                    json.parse(a, if (c.allow)
                        "{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"allow\"}}"
                    else
                        "{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"deny\"}}") catch return;
                c.keep(r.method, r.params);
                rpc.respond(r.id, answer);
            },
            .closed => {},
        }
    }

    fn keep(c: *Connected, method: []const u8, params: Value) void {
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        const a = c.heard_arena.allocator();
        const text = a.dupe(u8, json.stringifyAlloc(a, params) catch return) catch return;
        c.log.append(a, .{
            .method = a.dupe(u8, method) catch return,
            .params = json.parse(a, text) catch return,
        }) catch return;
    }

    fn heard(c: *Connected) ![]const Said {
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        return c.arena.allocator().dupe(Said, c.log.items);
    }

    fn clear(c: *Connected) void {
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        c.log.clearRetainingCapacity();
    }

    fn call(c: *Connected, method: []const u8, params: Value) !acp_rpc.Answer {
        return c.rpc.request(c.arena.allocator(), method, params, .fromSeconds(5));
    }

    /// A request, with the params as JSON text; its result.
    fn request(c: *Connected, method: []const u8, params: []const u8) !Value {
        const a = c.arena.allocator();
        return switch (try c.call(method, try json.parse(a, params))) {
            .ok => |v| try json.parse(a, try json.stringifyAlloc(a, v)),
            .err => error.Refused,
        };
    }

    fn requestValue(c: *Connected, method: []const u8, params: anytype) !Value {
        const a = c.arena.allocator();
        return c.request(method, try json.stringifyAlloc(a, try json.from(a, params)));
    }

    fn newSession(c: *Connected, cwd: []const u8) ![]const u8 {
        return str(try c.requestValue("session/new", .{ .cwd = cwd }), "sessionId");
    }

    fn prompt(c: *Connected, id: []const u8, text: []const u8) !acp_rpc.Answer {
        const a = c.arena.allocator();
        return c.call("session/prompt", try json.from(a, .{ .sessionId = id, .prompt = .{.{ .type = "text", .text = text }} }));
    }

    /// The kinds of the session updates heard.
    fn kinds(c: *Connected) ![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (try c.heard()) |s| if (std.mem.eql(u8, s.method, "session/update")) try out.append(c.arena.allocator(), str(at(s.params, &.{"update"}), "sessionUpdate"));
        return out.items;
    }

    fn count(c: *Connected, kind: []const u8) !usize {
        var n: usize = 0;
        for (try c.kinds()) |k| {
            if (std.mem.eql(u8, k, kind)) n += 1;
        }
        return n;
    }

    /// The text it wrote.
    fn written(c: *Connected) ![]const u8 {
        var out: std.ArrayList(u8) = .empty;
        for (try c.heard()) |s| {
            const update = at(s.params, &.{"update"});
            if (std.mem.eql(u8, str(update, "sessionUpdate"), "agent_message_chunk")) try out.appendSlice(c.arena.allocator(), str(at(update, &.{"content"}), "text"));
        }
        return out.items;
    }

    /// A session of the mock, and a prompt of `text` in it, to its end; the session's id.
    fn prompted(c: *Connected, text: []const u8) ![]const u8 {
        const id = try c.newSession("/w");
        const r = try c.prompt(id, text);
        try testing.expectEqualStrings("end_turn", str(r.ok, "stopReason"));
        return id;
    }
};

test "a_prompt_streams_its_answer_runs_a_command_reports_the_context_and_ends_its_turn" {
    const c = try Connected.start(false, true);
    defer c.deinit();
    const init_ = try c.request("initialize", "{\"protocolVersion\":1}");
    try testing.expect(at(init_, &.{ "agentCapabilities", "loadSession" }).bool);
    const s = try c.request("session/new", "{\"cwd\":\"/w\",\"mcpServers\":[]}");
    const id = str(s, "sessionId");
    var level = false;
    for (Value.asArray(s.get("configOptions")).?) |o| {
        if (std.mem.eql(u8, str(o, "category"), "thought_level")) level = true;
    }
    try testing.expect(level);
    const r = try c.prompt(id, "こんにちは");
    try testing.expectEqualStrings("end_turn", str(r.ok, "stopReason"));
    for ([_][]const u8{ "session_info_update", "agent_message_chunk", "tool_call", "tool_call_update", "usage_update" }) |want| {
        try testing.expect(try c.count(want) > 0);
    }
}

test "a_refused_command_is_not_run_and_an_error_fails_the_prompt" {
    const c = try Connected.start(false, false);
    defer c.deinit();
    const id = try c.newSession("/w");
    const r = try c.prompt(id, "許可して");
    try testing.expectEqualStrings("end_turn", str(r.ok, "stopReason"));
    var asked: ?Value = null;
    var failed = false;
    for (try c.heard()) |s| {
        if (asked == null and std.mem.eql(u8, s.method, "session/request_permission")) asked = s.params;
        if (std.mem.eql(u8, str(at(s.params, &.{"update"}), "status"), "failed")) failed = true;
    }
    try testing.expectEqualStrings(t_.askedCommand(), str(at(asked.?, &.{ "toolCall", "rawInput" }), "CommandLine"));
    try testing.expect(failed);
    const e = try c.prompt(id, "エラー");
    try testing.expect(contains(e.err.message(), t_.failMessage()));
}

// 4rtofl/Gasho.Daemon#563: agy ends a turn at a limit without an error.
test "as_qwen_code_it_ends_a_turn_with_an_error_that_tells_a_usage_limit_from_another_failure" {
    const c = try Connected.start(true, true);
    defer c.deinit();
    const id = try c.newSession("/w");
    for ([_]struct { []const u8, bool }{ .{ "エラー", false }, .{ "上限", true } }) |case| {
        const e = (try c.prompt(id, case[0])).err.failed;
        try testing.expectEqual(-32603, e.code.?);
        // As the real one's are told.
        const hit = orchestration_limits.qwenHit(e.message, e.data);
        try testing.expectEqual(case[1], hit != null);
        if (!case[1]) {
            try testing.expectEqualStrings("Internal error", e.message);
            try testing.expectEqualStrings(t_.failMessage(), str(e.data.?, "details"));
        }
    }
    // What it said until then stays.
    try testing.expect(try c.count("agent_message_chunk") > 0);
}

fn readLine(a: Allocator, reader: *Io.Reader) ![]const u8 {
    var out: Io.Writer.Allocating = .init(a);
    _ = try reader.streamDelimiter(&out.writer, '\n');
    reader.toss(1);
    return out.written();
}

test "it_ends_when_its_input_closes_also_while_it_waits_for_an_answer" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "ga");
    defer dir.deinit();
    const to = try pipe();
    const from = try pipe();
    const thread = try std.Thread.spawn(.{}, serveTask, .{ to[0], from[1], try agy.storeIn(a, dir.path), false });
    var buf: [8192]u8 = undefined;
    var reader = from[0].readerStreaming(io, &buf);
    try to[1].writeStreamingAll(io, "{\"id\":1,\"method\":\"session/new\",\"params\":{\"cwd\":\"/w\"}}\n");
    const answer = try json.parse(a, try readLine(a, &reader.interface));
    const id = str(at(answer, &.{"result"}), "sessionId");
    try to[1].writeStreamingAll(io, try std.fmt.allocPrint(a, "{{\"id\":2,\"method\":\"session/prompt\",\"params\":{{\"sessionId\":\"{s}\",\"prompt\":[{{\"type\":\"text\",\"text\":\"許可\"}}]}}}}\n", .{id}));
    // Until it asks; the question is never answered.
    while (!contains(try readLine(a, &reader.interface), "session/request_permission")) {}
    to[1].close(io);
    from[0].close(io);
    thread.join();
}

test "the_sample_conversation_is_listed_and_played_back_by_session_load" {
    const c = try Connected.start(false, true);
    defer c.deinit();
    const a = c.arena.allocator();
    var why: Why = .{};
    const store = try agy.storeIn(a, try c.dir.join(a, "agy"));
    try store.save(a, io, try scenario.sampleConversation(a, "sample-agy", "/w", util.nowMs(), .antigravity), &why);
    const list = try c.request("session/list", "{}");
    const one = Value.asArray(list.get("sessions")).?[0];
    try testing.expectEqualStrings("sample-agy", str(one, "sessionId"));
    try testing.expectEqualStrings(scenario.SAMPLE_TITLE, str(one, "title"));
    _ = try c.request("session/load", "{\"sessionId\":\"sample-agy\",\"cwd\":\"/w\",\"mcpServers\":[]}");
    try testing.expectEqual(5, try c.count("user_message_chunk"));
    try testing.expect(try c.count("tool_call_update") > 0);
    const missing = try c.call("session/load", try json.parse(a, "{\"sessionId\":\"nope\",\"cwd\":\"/w\"}"));
    try testing.expectEqual(-32002, missing.err.failed.code.?);
}

// The script of the steps: set_steps as a tool call that gasho-daemon names mcp_gasho_set_steps, with the list as its
// input.
test "set_steps_is_a_tool_call_named_as_agy_names_the_tools_of_an_mcp_server" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const input = t_.setStepsInput(1);
    const block = agy_pure.toolUse(a, try agy.mcpCall(a, "c1", "set_steps", input, null)).?;
    try testing.expectEqualStrings("mcp_gasho_set_steps", block.tool_use.name);
    try testing.expectEqualStrings("set_steps", block.tool_use.summary.?);
    try testing.expect((try json.parse(a, block.tool_use.input)).eql(input));
    const done = try agy.mcpCall(a, "c1", "set_steps", input, "工程を受けました");
    try testing.expectEqualStrings("tool_call_update", str(done, "sessionUpdate"));
    try testing.expectEqualStrings("completed", str(done, "status"));
}

// "/" lists the scenarios that Antigravity offers after a session starts, as gasho-daemon reads them, and the one
// chosen, sent as its text, runs. A file added to the scenarios is listed where it is offered only.
test "the_slash_lists_the_scenarios_of_antigravity_and_one_chosen_runs" {
    const c = try Connected.start(false, true);
    defer c.deinit();
    const a = c.arena.allocator();
    const id = try c.newSession("/w");
    var update: ?Value = null;
    for (0..100) |_| {
        for (try c.heard()) |s| {
            const u = at(s.params, &.{"update"});
            if (std.mem.eql(u8, str(u, "sessionUpdate"), "available_commands_update")) update = u;
        }
        if (update != null) break;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    const got = agy_pure.commandsOf(a, update.?);
    const offered = try scenario.all().offered(a, .antigravity);
    try testing.expectEqualStrings("help", got[0].name);
    try testing.expectEqual(offered.len, got.len - 1);
    for (offered, got[1..]) |want, have| {
        try testing.expectEqualStrings(try want.command(a), have.name);
        try testing.expectEqualStrings(try want.listed(a), have.description.?);
    }
    var named = false;
    for (got) |x| {
        if (std.mem.eql(u8, x.name, "mock:error")) named = std.mem.eql(u8, x.description.?, "エラー：ターンをエラーで止める");
    }
    try testing.expect(named);
    // What the box has once one is chosen (Gasho.Web's prompt-input.tsx), sent as its text (antigravity.rs).
    const e = try c.prompt(id, "/mock:error ");
    try testing.expect(contains(e.err.message(), t_.failMessage()));
    const added = try t_.with(a, &.{t_.ADDED});
    const names = agy_pure.commandsOf(a, try agy.commandsUpdate(a, added));
    for (names) |x| try testing.expect(!std.mem.eql(u8, x.name, "mock:hello"));
    try testing.expectEqual(1 + 33, names.len);
}

// 4rtofl/Gasho.Daemon#585
test "plan_and_a_goal_are_switched_as_agys_and_qwen_codes_and_told_and_plan_is_left_by_itself" {
    for ([_]bool{ false, true }) |qwen| {
        const c = try Connected.start(qwen, true);
        defer c.deinit();
        const a = c.arena.allocator();
        const id = try c.prompted("/mock:switches");
        try testing.expect(contains(try c.written(), "- Plan：オフ\n- ゴール：なし\n- オーケストレーションの道具：なし"));
        const r = try c.requestValue("session/set_config_option", .{ .sessionId = id, .configId = "mode", .value = "plan" });
        for (Value.asArray(r.get("configOptions")).?) |o| {
            if (std.mem.eql(u8, str(o, "id"), "mode")) {
                try testing.expectEqualStrings("plan", str(o, "currentValue"));
                break;
            }
        } else return error.TestUnexpectedResult;
        const next = struct {
            fn f(cn: *Connected, al: Allocator, session: []const u8, text: []const u8) !struct { []const u8, []const []const u8 } {
                cn.clear();
                const answer = try cn.call("session/prompt", try json.from(al, .{ .sessionId = session, .prompt = .{ .{ .type = "text", .text = text }, .{ .type = "text", .text = "<規則>" } } }));
                try testing.expect(answer == .ok);
                var left: std.ArrayList([]const u8) = .empty;
                for (try cn.heard()) |s| {
                    const u = at(s.params, &.{"update"});
                    if (std.mem.eql(u8, str(u, "sessionUpdate"), "current_mode_update")) try left.append(al, str(u, "currentModeId"));
                }
                return .{ try cn.written(), left.items };
            }
        }.f;
        _ = try next(c, a, id, "/goal 試験をすべて通す");
        const then = try next(c, a, id, "/mock:switches");
        try testing.expect(contains(then[0], "- Plan：オン\n- ゴール：試験をすべて通す\n"));
        try testing.expectEqual(0, then[1].len);
        const left = try next(c, a, id, "/mock:leave-plan");
        try testing.expect(contains(left[0], "- Plan：オフ"));
        try testing.expectEqual(1, left[1].len);
        try testing.expectEqualStrings("default", left[1][0]);
    }
}

const Cards = struct {
    arena: std.heap.ArenaAllocator,
    decision: p.PermissionDecision,
    first: ?p.PermissionRequestInfo = null,

    fn respond(ctx: *anyopaque, a: Allocator, method: []const u8, params: Value) Value {
        const cards: *Cards = @ptrCast(@alignCast(ctx));
        const kept = cards.arena.allocator();
        std.debug.assert(std.mem.eql(u8, method, "elicitation/create"));
        const copy = json.parse(kept, kept.dupe(u8, json.stringifyAlloc(kept, params) catch @panic("oom")) catch @panic("oom")) catch @panic("json");
        const asked = agy_pure.questionOf(kept, io, copy) orelse @panic("not a question Gasho shows");
        if (cards.first == null) cards.first = asked.info;
        const picked = [_]p.Int{0};
        const answers = [_]p.QuestionAnswer{.{ .picked = &picked, .text = "急ぎで" }};
        const reply = agy_pure.replyOf(a, asked.ask, cards.decision, &answers);
        return reply.ok;
    }
};

// The question is ask_question and its form (elicitation/create): gasho-daemon shows it as Gasho's card of a question,
// and its answer (as gasho-daemon gives it) is what the prompt goes on with; declined, it ends there.
test "the_question_is_asked_as_a_form_shown_as_gashos_card_and_its_answer_is_quoted_after_it" {
    for ([_]p.PermissionDecision{ .allow, .deny }) |decision| {
        const c = try Connected.start(false, true);
        defer c.deinit();
        var cards: Cards = .{ .arena = .init(testing.allocator), .decision = decision };
        defer cards.arena.deinit();
        c.respond_ctx = &cards;
        c.respond = Cards.respond;
        _ = try c.prompted("/mock:question ");
        const card = cards.first.?;
        try testing.expectEqualStrings("AskUserQuestion", card.tool_name);
        const q = card.questions.?[0];
        try testing.expectEqualStrings("調べたことを、どの形でまとめますか？", q.question);
        for (q.options, [_][]const u8{ "表", "箇条書き", "文章" }) |o, label| try testing.expectEqualStrings(label, o.label);
        // The form is asked of the call of ask_question that gasho-daemon finds running.
        var call: ?Value = null;
        var form: ?Value = null;
        var done = false;
        for (try c.heard()) |s| {
            const u = at(s.params, &.{"update"});
            if (std.mem.eql(u8, str(u, "name"), "ask_question")) {
                if (call == null) call = u;
                if (std.mem.eql(u8, str(u, "status"), "completed")) done = true;
            }
            if (std.mem.eql(u8, s.method, "elicitation/create")) form = s.params;
        }
        try testing.expectEqualStrings(str(call.?, "toolCallId"), str(form.?, "toolCallId"));
        try testing.expect(done);
        const written = try c.written();
        if (decision == .allow) {
            try testing.expect(contains(written, "「表、急ぎで」でまとめます。"));
        } else {
            try testing.expect(std.mem.endsWith(u8, written, scenario.UNANSWERED_TEXT));
            try testing.expect(!contains(written, "でまとめます"));
        }
    }
}

// The images: the PNG written in the session's folder before the text that shows it, and nothing shown of it.
test "agy_the_images_write_the_png_in_the_folder_of_the_session_before_the_text" {
    const c = try Connected.start(false, true);
    defer c.deinit();
    const a = c.arena.allocator();
    const work = try c.dir.join(a, "work");
    try fs.makeDirs(io, work, 0o777);
    const id = try c.newSession(work);
    const r = try c.prompt(id, "画像を見せて");
    try testing.expectEqualStrings("end_turn", str(r.ok, "stopReason"));
    try testing.expectEqualStrings(scenario.IMAGE, try fs.readFile(a, io, try c.dir.join(a, "work/gasho-mock/mock-image.png")));
    try testing.expectEqual(0, try c.count("tool_call"));
    try testing.expect(contains(try c.written(), "![無い画像](gasho-mock/missing-image.png)"));
}

// The wait is run_command of `gasho-daemon session wait`, which gasho-daemon reads as the command's line
// (antigravity.rs) and takes as what the session waits for (daemon/awaiting.rs); then the long text.
test "agy_the_wait_is_a_command_that_gasho_daemon_reads_as_session_wait" {
    const c = try Connected.start(false, true);
    defer c.deinit();
    const a = c.arena.allocator();
    _ = try c.prompted("/mock:wait ");
    var waits: std.ArrayList(awaiting.Wait) = .empty;
    for (try c.heard()) |s| {
        const u = at(s.params, &.{"update"});
        if (!std.mem.eql(u8, str(u, "sessionUpdate"), "tool_call")) continue;
        if (agy_pure.commandLine(u)) |command| if (try awaiting.waitOfCommand(a, command)) |w| try waits.append(a, w);
    }
    try testing.expectEqual(1, waits.items.len);
    try testing.expectEqualStrings("CI（ci.yml）の結果", waits.items[0].waits_for);
    try testing.expectEqualStrings("落ちたら直して push し直す", waits.items[0].then);
    var listed: usize = 0;
    var lines = std.mem.splitScalar(u8, try c.written(), '\n');
    while (lines.next()) |l| {
        if (std.mem.startsWith(u8, l, "- ")) listed += 1;
    }
    try testing.expect(listed >= 3);
}

// A question answered is played back by session/load with its answer as the result of ask_question.
test "a_question_played_back_says_its_answer" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var done = try agy.questionCall(a, "c1", .{ .header = "h", .question = "どれ？", .options = &.{} });
    try agy.questionDone(a, &done, "「どれ？」→「A」");
    try testing.expectEqualStrings("completed", str(done, "status"));
    try testing.expectEqualStrings("「どれ？」→「A」", str(at(Value.asArray(done.get("content")).?[0], &.{"content"}), "text"));
}

// The screens: a session given the screen tools in mcpServers (session/new) asks for each call as agy does for an MCP
// server's tool, which gasho-daemon allows for Gasho's (antigravity.rs, gasho_tool_allowed), then calls it over the
// control socket with its key. A refusal fails the call and ends the turn, except where the scenario goes on.
test "the_screen_tools_are_allowed_as_gashos_and_go_to_the_control_socket" {
    var answers: std.heap.ArenaAllocator = .init(testing.allocator);
    defer answers.deinit();
    const ans = answers.allocator();
    const Fake = screen.FakeDaemon;
    const d = try Fake.start(testing.allocator, io, &.{
        try json.parse(ans, "{\"content\":[{\"type\":\"text\",\"text\":\"一覧\"}],\"isError\":false}"),
        try Fake.shotAnswer(ans),
        try Fake.shotAnswer(ans),
        try Fake.refusedAnswer(ans, "止まっています。"),
        try Fake.refusedAnswer(ans, "人の操作を待っています。"),
    });
    defer d.deinit(testing.allocator, io);
    var tools = mcp.Tools.ALL;
    tools.screen = true;
    const server = (session_args.GashoMcp{ .program = "/g/gasho-daemon", .tools = tools }).withScreen(d.env.key, d.env.socket);
    const c = try Connected.start(false, true);
    defer c.deinit();
    const a = c.arena.allocator();
    c.respond_ctx = c;
    c.respond = struct {
        fn f(_: *anyopaque, al: Allocator, method: []const u8, params: Value) Value {
            if (!std.mem.eql(u8, method, "session/request_permission")) return json.empty_object;
            const option = agy_pure.gashoToolAllowed("ServerName", params) orelse "deny";
            return json.from(al, .{ .outcome = .{ .outcome = "selected", .optionId = option } }) catch @panic("oom");
        }
    }.f;
    const s = try c.requestValue("session/new", .{ .cwd = "/w", .mcpServers = .{try server.acp(a)} });
    const id = str(s, "sessionId");
    for ([_][]const u8{ "/mock:screen", "/mock:screen-refused" }) |text| {
        const r = try c.prompt(id, text);
        try testing.expectEqualStrings("end_turn", str(r.ok, "stopReason"));
    }
    const want = [_][]const u8{ "screen_devices", "screen_screenshot", "screen_zoom", "screen_screenshot", "screen_screenshot" };
    try testing.expectEqual(want.len, d.asked.items.len);
    for (d.asked.items, want) |asked, tool| try testing.expectEqualStrings(tool, str(asked, "tool"));
    var permissions: usize = 0;
    var failed: std.ArrayList(Value) = .empty;
    for (try c.heard()) |x| {
        if (std.mem.eql(u8, x.method, "session/request_permission")) permissions += 1;
        const u = at(x.params, &.{"update"});
        if (std.mem.eql(u8, str(u, "sessionUpdate"), "tool_call_update") and std.mem.eql(u8, str(u, "status"), "failed")) try failed.append(a, u);
    }
    try testing.expectEqual(5, permissions);
    try testing.expectEqual(2, failed.items.len);
    try testing.expectEqualStrings("mcp_gasho_screen_screenshot", str(failed.items[0], "name"));
    try testing.expect(std.mem.endsWith(u8, try c.written(), "利用者に伝えます（モック）。"));

    // A session given none says so.
    const other = try Connected.start(false, true);
    defer other.deinit();
    _ = try other.prompted("/mock:screen");
    try testing.expect(contains(try other.written(), "Gasho の画面の道具がありません"));
    try testing.expectEqual(5, d.asked.items.len);
}
