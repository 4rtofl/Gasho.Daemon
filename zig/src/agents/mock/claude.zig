// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The mock of Claude Code's CLI (`gasho-daemon mock-agent claude …`, mock_agents/claude.rs). In a session's terminal it
//! draws what gasho-daemon reads of Claude Code's screen (the banner, the prompt box, the permission mode under it, the
//! permission dialog; screen.zig, dialogs.zig), and keeps what it reads in Claude Code's folder: sessions/<pid>.json and
//! the transcript projects/<folder>/<session>.jsonl (sessions.zig, transcript.zig). It runs the hooks of its settings
//! and the status line of --settings as Claude Code does, so the permission it asks for reaches Gasho through
//! `hooks relay`. Its folder is the mocks' own (claude/): it reads and writes nothing of a real Claude Code. Also
//! `claude --version`, `auth status`, `auth login` and `auth logout` for the account of CLAUDE_CONFIG_DIR (login.zig),
//! `agents --json`, and the `-p` that gasho-daemon runs.

const std = @import("std");
const builtin = @import("builtin");
const termios = @import("../../base/termios.zig");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const proc = @import("../../base/proc.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const control = @import("../../core/control.zig");
const permissions = @import("../../session/permissions.zig");
const history = @import("../../session/history.zig");
const model_catalog = @import("../../session/model_catalog.zig");
const regex = @import("../../visual/regex.zig");
const unix = @import("../../terminal_host/unix.zig");
const mcp = @import("../../visual/mcp.zig");
const automations_cli = @import("../../system/automations_cli.zig");
const mock = @import("mock.zig");
const login = @import("login.zig");
const limits = @import("limits.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const orchestration = @import("orchestration.zig");
const Value = json.Value;
const NULL: Value = .null;
const Step = scenario.Step;
const Usage = scenario.Usage;
const Question = scenario.Question;
const Account = login.Account;

pub const VERSION = "2.1.345";

/// The tool Claude sends files with (media.rs).
const SEND_FILE_TOOL = "SendUserFile";

/// Claude Code's tools that ask the person for more than a yes (permissions.rs).
pub const ASK_USER_QUESTION = "AskUserQuestion";
pub const EXIT_PLAN_MODE = "ExitPlanMode";

/// Claude Code's tool that starts a subagent.
pub const AGENT = "Agent";

/// What Claude is told of a tool refused without a message.
const REFUSED = "The user doesn't want to proceed with this tool use. The tool use was rejected.";

/// Claude Code's folder for the mock: claude/ in the mocks' folder, always. CLAUDE_CONFIG_DIR is followed only for the
/// login (login.zig): the account's folder links to this one's entries, and its sessions are kept here as "home"'s.
pub fn configDir(arena: Allocator) Allocator.Error!?[]const u8 {
    const home = mock.mockHome() orelse return null;
    return try mock.join(arena, home, "claude");
}

pub fn main(gpa: Allocator, io: Io, args: []const []const u8) i32 {
    return mainFallible(gpa, io, args) catch |e| {
        mock.eprint(io, "{s}\n", .{@errorName(e)});
        return 1;
    };
}

fn mainFallible(gpa: Allocator, io: Io, args: []const []const u8) !i32 {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const first: ?[]const u8 = if (args.len > 0) args[0] else null;
    const eq = std.mem.eql;
    if (first) |f| if (eq(u8, f, "--version") or eq(u8, f, "-v")) {
        mock.print(io, "{s} (Claude Code)\n", .{VERSION});
        return 0;
    };
    const dir = try configDir(a) orelse {
        mock.eprint(io, "the mock of claude has no folder (GASHO_MOCK_HOME)\n", .{});
        return 1;
    };
    if (first) |f| {
        if (eq(u8, f, "auth")) return auth(a, io, if (args.len > 1) args[1] else null);
        if (eq(u8, f, "agents")) {
            var out: json.Array = .empty;
            try out.appendSlice(a, try agents(a, io, dir));
            mock.print(io, "{s}\n", .{try json.stringifyAlloc(a, .{ .array = out })});
            return 0;
        }
    }
    for (args) |x| if (eq(u8, x, "-p") or eq(u8, x, "--print")) return printMode(gpa, io, args);
    var why: Why = .{};
    interactive(gpa, io, dir, try Args.of(a, args), &why) catch |e| {
        mock.eprint(io, "{s}\n", .{if (e == error.Failed) why.text else @errorName(e)});
        return 1;
    };
    return 0;
}

/// `claude auth status|login|logout`, for the account of CLAUDE_CONFIG_DIR.
fn auth(a: Allocator, io: Io, what: ?[]const u8) !i32 {
    const account = try Account.current(a, io, .claude) orelse {
        mock.eprint(io, "the mock of claude has no folder (GASHO_MOCK_HOME)\n", .{});
        return 1;
    };
    const eq = std.mem.eql;
    const w = what orelse "";
    if (eq(u8, w, "status")) {
        const status = try authStatus(a, io, account);
        mock.print(io, "{s}\n", .{try json.stringifyAlloc(a, status.said)});
        return status.code;
    }
    if (eq(u8, w, "login")) {
        var in_buf: [4096]u8 = undefined;
        var reader = Io.File.stdin().readerStreaming(io, &in_buf);
        var out_buf: [1024]u8 = undefined;
        var writer = Io.File.stdout().writerStreaming(io, &out_buf);
        return authLogin(a, io, account, &reader.interface, &writer.interface);
    }
    if (eq(u8, w, "logout")) {
        var why: Why = .{};
        account.logOut(a, io, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => {
                mock.eprint(io, "{s}\n", .{why.text});
                return 1;
            },
        };
        mock.print(io, "Successfully logged out from your Anthropic account.\n", .{});
        return 0;
    }
    mock.eprint(io, "the mock of claude does not know this auth command\n", .{});
    return 2;
}

/// `claude auth status --json`, with its exit code: 1 when not logged in.
pub fn authStatus(a: Allocator, io: Io, account: Account) !struct { said: Value, code: i32 } {
    if (try account.identity(a, io)) |me| return .{ .said = try json.from(a, .{
        .loggedIn = true,
        .authMethod = "claude.ai",
        .apiProvider = "firstParty",
        .email = me.email,
        .subscriptionType = me.plan,
    }), .code = 0 };
    return .{ .said = try json.from(a, .{ .loggedIn = false, .authMethod = "none", .apiProvider = "firstParty" }), .code = 1 };
}

/// `claude auth login` on its terminal, as Claude Code's: the URL to open, then the code its page shows, asked again
/// while it is wrong (shorter than a page's).
pub fn authLogin(a: Allocator, io: Io, account: Account, input: *Io.Reader, out: *Io.Writer) !i32 {
    const url = try login.loginPage(a, .claude);
    out.print("Opening browser to sign in\u{2026}\nIf the browser didn't open, visit:\n\x1b]8;;{s}\x07{s}\x1b]8;;\x07\n", .{ url, url }) catch {};
    while (true) {
        out.writeAll("Paste code here if prompted > ") catch {};
        out.flush() catch {};
        const line = input.takeDelimiter('\n') catch return 1;
        const code = std.mem.trimEnd(u8, line orelse return 1, "\r");
        if (!std.unicode.utf8ValidateSlice(code)) return 1;
        if (!login.codeTaken(code)) {
            out.writeAll("Invalid code. Please make sure the full code was copied\n") catch {};
            continue;
        }
        var why: Why = .{};
        const code_out: i32 = if (account.logIn(a, io, &why)) |_| ok: {
            out.writeAll("Login successful.\n") catch {};
            break :ok 0;
        } else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => failed: {
                out.print("Login failed: {s}\n", .{why.text}) catch {};
                break :failed 1;
            },
        };
        out.flush() catch {};
        return code_out;
    }
}

fn alive(pid: i64) bool {
    if (pid <= 0 or pid > std.math.maxInt(i32)) return false;
    return proc.alive(@intCast(pid));
}

fn startedAt(v: Value) i64 {
    return Value.asInt(v.get("startedAt")) orelse 0;
}

fn earlier(_: void, a: Value, b: Value) bool {
    return startedAt(a) < startedAt(b);
}

/// `claude agents --json`: the sessions whose process runs.
pub fn agents(a: Allocator, io: Io, dir: []const u8) Allocator.Error![]const Value {
    var out: std.ArrayList(Value) = .empty;
    const sessions = try mock.join(a, dir, "sessions");
    var d = Io.Dir.cwd().openDir(io, sessions, .{ .iterate = true }) catch return &.{};
    defer d.close(io);
    var it = d.iterate();
    while (it.next(io) catch null) |e| {
        const text = fs.readText(a, io, try mock.join(a, sessions, e.name)) catch |err| switch (err) {
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        const v = json.parse(a, text) catch |err| switch (err) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        if (!alive(Value.asInt(v.get("pid")) orelse continue)) continue;
        var row = json.empty_object;
        for ([_][]const u8{ "pid", "cwd", "kind", "startedAt", "sessionId", "name", "status", "waitingFor" }) |k| {
            if (v.get(k)) |x| if (x != .null) try json.put(a, &row, k, x);
        }
        const status = Value.asString(v.get("status")) orelse "";
        const state: []const u8 = if (std.mem.eql(u8, status, "busy"))
            "working"
        else if (std.mem.eql(u8, status, "waiting"))
            "blocked"
        else
            "done";
        try json.put(a, &row, "state", .{ .string = state });
        try out.append(a, row);
    }
    std.mem.sort(Value, out.items, {}, earlier);
    return out.items;
}

fn at(a: Allocator, ms: i64) Allocator.Error![]const u8 {
    var buf: [32]u8 = undefined;
    return a.dupe(u8, util.isoTime(&buf, ms));
}

/// The plan's usage window of `who`: what a step Limit marked (limits.zig), else what is made up.
fn usageWindow(a: Allocator, io: Io, who: []const u8, percent: u64, hours: i64) !Value {
    if (mock.mockHome()) |h| if (try limits.used(a, io, h, who, util.nowMs())) |u|
        return json.from(a, .{ .utilization = u.percent, .resets_at = try at(a, u.resets_at) });
    return json.from(a, .{ .utilization = percent, .resets_at = try at(a, util.nowMs() + hours * 3_600_000) });
}

/// The answer to a control request of `claude -p` (stream-json): the plan's usage, or the models offered.
pub fn controlAnswer(a: Allocator, io: Io, request: Value) !Value {
    const subtype = Value.asString((request.get("request") orelse NULL).get("subtype")) orelse "";
    var response = json.empty_object;
    if (std.mem.eql(u8, subtype, "get_usage")) {
        const account = try Account.current(a, io, .claude);
        const me = if (account) |x| try x.identity(a, io) else null;
        // Each account's usage is its own (login.zig).
        if (me) |who| {
            const five_hour, const week = who.used();
            var opus = try usageWindow(a, io, "claude-opus", 21, 72);
            try json.put(a, &opus, "display_name", .{ .string = "Opus" });
            const five = try usageWindow(a, io, "claude", five_hour, 3);
            const seven = try json.from(a, .{ .utilization = week, .resets_at = try at(a, util.nowMs() + 72 * 3_600_000) });
            const sonnet = try usageWindow(a, io, "claude-sonnet", 8, 72);
            response = try json.from(a, .{ .subscription_type = who.plan, .rate_limits = .{
                .five_hour = five,
                .seven_day = seven,
                .seven_day_sonnet = sonnet,
                .model_scoped = .{opus},
            } });
        }
    } else if (std.mem.eql(u8, subtype, "initialize")) {
        var models: json.Array = .empty;
        for (model_catalog.ALIASES) |alias| {
            const id, const name = try modelOf(a, alias);
            const is_default = std.mem.eql(u8, alias, "default");
            var model = try json.from(a, .{
                .value = alias,
                .resolvedModel = id,
                .displayName = @as([]const u8, if (is_default) "Default (recommended)" else name),
                .description = if (is_default) try std.fmt.allocPrint(a, "{s} · モックのモデル", .{name}) else @as([]const u8, "モックのモデル"),
                .supportsEffort = true,
                .supportedEffortLevels = [_][]const u8{ "low", "medium", "high", "xhigh", "max" },
            });
            // Claude Code leaves it out of a model without fast mode.
            if (!try withoutFast(a, name)) try json.put(a, &model, "supportsFastMode", .{ .bool = true });
            try models.append(a, model);
        }
        response = try json.from(a, .{ .commands = .{}, .models = Value{ .array = models } });
    }
    const id = request.get("request_id") orelse NULL;
    return json.from(a, .{
        .type = "control_response",
        .response = .{ .subtype = "success", .request_id = id, .response = response },
    });
}

/// `claude -p …`: the answers to control requests (stream-json) or a turn's title.
fn printMode(gpa: Allocator, io: Io, args: []const []const u8) !i32 {
    var streams = false;
    for (args) |x| if (std.mem.eql(u8, x, "stream-json")) {
        streams = true;
    };
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    if (streams) {
        var lines: proc.LineReader = undefined;
        lines.init(gpa, io, Io.File.stdin());
        defer lines.deinit();
        while (lines.next() catch null) |line| {
            _ = arena.reset(.retain_capacity);
            if (!std.unicode.utf8ValidateSlice(line)) break;
            const v = json.parse(a, line) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Syntax => continue,
            };
            if (!std.mem.eql(u8, Value.asString(v.get("type")) orelse "", "control_request")) continue;
            const text = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, try controlAnswer(a, io, v))});
            Io.File.stdout().writeStreamingAll(io, text) catch break;
        }
        return 0;
    }
    var buf: [4096]u8 = undefined;
    var reader = Io.File.stdin().readerStreaming(io, &buf);
    _ = reader.interface.discardRemaining() catch {};
    const result = try json.stringifyAlloc(a, try json.from(a, .{ .title = "モックのターン", .state = "done" }));
    const said = try json.from(a, .{ .type = "result", .subtype = "success", .is_error = false, .result = result });
    mock.print(io, "{s}\n", .{try json.stringifyAlloc(a, said)});
    return 0;
}

/// What interactive Claude Code is started with, of what the mock uses.
pub const Args = struct {
    resume_id: ?[]const u8 = null,
    /// The id of the new session.
    session_id: ?[]const u8 = null,
    fork: bool = false,
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    permission_mode: ?[]const u8 = null,
    settings: ?Value = null,
    /// The screen tools of Gasho's MCP server in --mcp-config (screen.zig).
    screen: ?screen.ScreenEnv = null,

    pub fn of(a: Allocator, args: []const []const u8) Allocator.Error!Args {
        var out: Args = .{};
        var i: usize = 0;
        while (i < args.len) : (i += 1) {
            var flag = args[i];
            var inline_value: ?[]const u8 = null;
            if (std.mem.findScalar(u8, args[i], '=')) |p| if (std.mem.startsWith(u8, args[i][0..p], "--")) {
                flag = args[i][0..p];
                inline_value = args[i][p + 1 ..];
            };
            const takes = struct {
                fn value(all: []const []const u8, index: *usize, given: ?[]const u8) ?[]const u8 {
                    if (given) |v| return v;
                    index.* += 1;
                    return if (index.* < all.len) all[index.*] else null;
                }
            }.value;
            const eq = std.mem.eql;
            if (eq(u8, flag, "--resume") or eq(u8, flag, "-r")) {
                out.resume_id = takes(args, &i, inline_value);
            } else if (eq(u8, flag, "--session-id")) {
                out.session_id = takes(args, &i, inline_value);
            } else if (eq(u8, flag, "--fork-session")) {
                out.fork = true;
            } else if (eq(u8, flag, "--model")) {
                out.model = takes(args, &i, inline_value);
            } else if (eq(u8, flag, "--effort")) {
                out.effort = takes(args, &i, inline_value);
            } else if (eq(u8, flag, "--permission-mode")) {
                out.permission_mode = takes(args, &i, inline_value);
            } else if (eq(u8, flag, "--settings")) {
                out.settings = null;
                if (takes(args, &i, inline_value)) |s| out.settings = json.parse(a, s) catch |e| switch (e) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Syntax => null,
                };
            }
        }
        out.screen = try screen.ofClaudeArgs(a, args);
        return out;
    }
};

/// The model's id and its name, from what --model says.
pub fn modelOf(a: Allocator, arg: ?[]const u8) Allocator.Error!struct { []const u8, []const u8 } {
    const m: ?[]const u8 = if (arg) |x| try scenario.lower(a, x) else null;
    if (m) |x| {
        const eq = std.mem.eql;
        if (eq(u8, x, "sonnet")) return .{ "claude-sonnet-5-5", "Sonnet 5.5" };
        if (eq(u8, x, "haiku")) return .{ "claude-haiku-5-5", "Haiku 5.5" };
        if (eq(u8, x, "fable")) return .{ "claude-fable-5-2", "Fable 5.2" };
        if (std.mem.startsWith(u8, x, "claude-")) return .{ x, x };
    }
    return .{ "claude-opus-5-5", "Opus 5.5" };
}

/// A record of `a` appended to `file`, one line.
fn appendLine(a: Allocator, io: Io, file: []const u8, record: Value, create: bool) Allocator.Error!void {
    if (create) if (std.fs.path.dirname(file)) |d| fs.makeDirs(io, d, 0o777) catch {};
    const text = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, record)});
    const name = try a.dupeSentinel(u8, file, 0);
    const fd = std.c.open(name.ptr, .{ .ACCMODE = .WRONLY, .APPEND = true, .CREAT = create, .CLOEXEC = true }, @as(std.c.mode_t, 0o666));
    if (fd < 0) return;
    defer _ = std.c.close(fd);
    _ = unix.writeAll(fd, text);
}

fn newUuid(a: Allocator, io: Io) Allocator.Error![]const u8 {
    return permissions.randomUuid(a, io);
}

/// Writes a session's transcript, a record a line, each pointing to the one before it. Each record is made in an arena
/// of its own.
pub const Transcript = struct {
    gpa: Allocator,
    io: Io,
    file: []const u8,
    session_id: []const u8,
    cwd: []const u8,
    model: []const u8,
    /// The effort Claude Code writes with each answer.
    effort: ?[]const u8 = null,
    /// The subagent whose conversation this is (a sidechain, beside the session's), by its id.
    agent: ?[]const u8 = null,
    last: ?[36]u8 = null,

    pub fn init(gpa: Allocator, io: Io, file: []const u8, session_id: []const u8, cwd: []const u8, model: []const u8) Transcript {
        return .{ .gpa = gpa, .io = io, .file = file, .session_id = session_id, .cwd = cwd, .model = model };
    }

    /// The conversation of the subagent `agent_id` of this session, as Claude Code keeps it beside the session's:
    /// <project>/<session>/subagents/agent-<id>.jsonl (tokens.rs reads it). Its file is in `a`.
    pub fn sidechain(t: *const Transcript, a: Allocator, agent_id: []const u8) Allocator.Error!Transcript {
        const file = try std.fmt.allocPrint(a, "{s}/subagents/agent-{s}.jsonl", .{ stem(t.file), agent_id });
        var side = init(t.gpa, t.io, file, t.session_id, t.cwd, t.model);
        side.agent = agent_id;
        return side;
    }

    fn write(t: *Transcript, record: anytype, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const fields = try json.from(a, record);
        const uuid = try newUuid(a, t.io);
        var line = json.empty_object;
        try json.put(a, &line, "parentUuid", if (t.last) |*l| Value{ .string = l } else .null);
        try json.put(a, &line, "isSidechain", .{ .bool = t.agent != null });
        if (t.agent) |id| try json.put(a, &line, "agentId", .{ .string = id });
        try json.put(a, &line, "userType", .{ .string = "external" });
        try json.put(a, &line, "cwd", .{ .string = t.cwd });
        try json.put(a, &line, "sessionId", .{ .string = t.session_id });
        try json.put(a, &line, "version", .{ .string = VERSION });
        try json.put(a, &line, "gitBranch", .{ .string = "" });
        for (fields.object.keys(), fields.object.values()) |k, v| try json.put(a, &line, k, v);
        try json.put(a, &line, "uuid", .{ .string = uuid });
        try json.put(a, &line, "timestamp", .{ .string = try at(a, when) });
        try appendLine(a, t.io, t.file, line, true);
        t.last = uuid[0..36].*;
    }

    pub fn user(t: *Transcript, text: []const u8, when: i64) Allocator.Error!void {
        try t.write(.{ .type = "user", .message = .{ .role = "user", .content = text } }, when);
    }

    pub fn assistant(t: *Transcript, message_id: []const u8, content: anytype, usage: Usage, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const block = try json.from(a, content);
        var r = try json.from(a, .{ .type = "assistant", .message = .{
            .id = message_id,
            .type = "message",
            .role = "assistant",
            .model = t.model,
            .content = .{block},
            .stop_reason = @as(?[]const u8, null),
            .usage = try usageJson(a, usage),
        } });
        if (t.effort) |e| try json.put(a, &r, "effort", .{ .string = e });
        try t.write(r, when);
    }

    pub fn assistantText(t: *Transcript, message_id: []const u8, text: []const u8, usage: Usage, when: i64) Allocator.Error!void {
        try t.assistant(message_id, .{ .type = "text", .text = text }, usage, when);
    }

    /// Claude Code's notice to Claude that work in the background has ended, as a message to it.
    pub fn notice(t: *Transcript, text: []const u8, when: i64) Allocator.Error!void {
        try t.write(.{ .type = "user", .origin = .{ .kind = "task-notification" }, .message = .{ .role = "user", .content = text } }, when);
    }

    /// The turn stopped at the usage limit `kind`, which is reset at `resets_at` (ms): as Claude Code 2.1.354 writes it.
    pub fn limitError(t: *Transcript, text: []const u8, kind: []const u8, resets_at: i64, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        try t.write(.{
            .type = "assistant",
            .isApiErrorMessage = true,
            .@"error" = "rate_limit",
            .apiError = "usage_limit_reached",
            .apiErrorParams = .{
                .plan_limit_line = text,
                .rate_limit_info = .{ .status = "rejected", .resetsAt = @divTrunc(resets_at, 1000), .rateLimitType = kind },
            },
            .message = .{
                .id = try messageId(a, t.io, 8),
                .type = "message",
                .role = "assistant",
                .model = "<synthetic>",
                .content = .{.{ .type = "text", .text = text }},
                .usage = try usageJson(a, .{}),
            },
        }, when);
    }

    pub fn apiError(t: *Transcript, message: []const u8, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        try t.write(.{ .type = "assistant", .isApiErrorMessage = true, .message = .{
            .id = try messageId(a, t.io, 8),
            .type = "message",
            .role = "assistant",
            .model = "<synthetic>",
            .content = .{.{ .type = "text", .text = try std.fmt.allocPrint(a, "API Error: {s}", .{message}) }},
            .usage = try usageJson(a, .{}),
        } }, when);
    }

    pub fn toolResult(t: *Transcript, tool_id: []const u8, output: []const u8, is_error: bool, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const kept: Value = if (is_error)
            .{ .string = try std.fmt.allocPrint(a, "Error: {s}", .{output}) }
        else
            try json.from(a, .{ .stdout = output, .stderr = "", .interrupted = false, .isImage = false });
        try t.toolResultKept(tool_id, output, is_error, kept, when);
    }

    /// The result of a tool of an MCP server, as Claude Code keeps it: its content (texts and images), also as what it
    /// keeps of it.
    pub fn mcpResult(t: *Transcript, tool_id: []const u8, content: Value, is_error: bool, when: i64) Allocator.Error!void {
        try t.write(.{
            .type = "user",
            .message = .{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = tool_id, .content = content, .is_error = is_error }} },
            .toolUseResult = content,
        }, when);
    }

    /// A tool's result, with what Claude Code keeps of it (`toolUseResult`), which is the tool's own.
    pub fn toolResultKept(t: *Transcript, tool_id: []const u8, output: []const u8, is_error: bool, kept: Value, when: i64) Allocator.Error!void {
        try t.write(.{
            .type = "user",
            .message = .{ .role = "user", .content = .{.{ .type = "tool_result", .tool_use_id = tool_id, .content = output, .is_error = is_error }} },
            .toolUseResult = kept,
        }, when);
    }

    pub fn title(t: *Transcript, name: []const u8, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        // Claude Code writes these without the chain.
        const line = try json.from(a, .{ .type = "custom-title", .customTitle = name, .sessionId = t.session_id });
        try appendLine(a, t.io, t.file, line, true);
        _ = when;
    }

    /// A slash command run in the terminal and what it printed, as Claude Code 2.1.347 records them.
    pub fn command(t: *Transcript, name: []const u8, args: []const u8, printed: []const u8, when: i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const caveat = "<local-command-caveat>The command below was run directly in Claude Code, not sent to you as a request, and its output goes straight to the user. It's recorded here as context for later messages.</local-command-caveat>";
        try t.write(.{ .type = "user", .isMeta = true, .message = .{ .role = "user", .content = caveat } }, when);
        const named = try std.fmt.allocPrint(a, "<command-name>/{s}</command-name>\n            <command-message>{s}</command-message>\n            <command-args>{s}</command-args>", .{ name, name, args });
        try t.user(named, when);
        try t.user(try std.fmt.allocPrint(a, "<local-command-stdout>{s}</local-command-stdout>", .{printed}), when);
    }

    pub fn cost(t: *Transcript, usd: f64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const line = try json.from(a, .{ .type = "cost-state", .totalCostUSD = usd, .sessionId = t.session_id });
        try appendLine(a, t.io, t.file, line, false);
    }
};

/// `file` without its extension (Path::with_extension("")).
fn stem(file: []const u8) []const u8 {
    return file[0 .. file.len - std.fs.path.extension(file).len];
}

/// "msg_mock_" and the first `n` characters of a new uuid.
fn messageId(a: Allocator, io: Io, n: usize) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "msg_mock_{s}", .{(try newUuid(a, io))[0..n]});
}

fn usageJson(a: Allocator, u: Usage) Allocator.Error!Value {
    return json.from(a, .{
        .input_tokens = u.input,
        .output_tokens = u.output,
        .cache_read_input_tokens = u.cache_read,
        .cache_creation_input_tokens = u.cache_creation,
        .service_tier = "standard",
    });
}

/// What a turn costs, in dollars, as the mock counts it.
fn costOf(u: Usage) f64 {
    const f = struct {
        fn f(n: u64) f64 {
            return @floatFromInt(n);
        }
    }.f;
    return (f(u.input) * 5.0 + f(u.output) * 25.0 + f(u.cache_read) * 0.5 + f(u.cache_creation) * 6.25) / 1e6;
}

/// The transcript of a session in `cwd`, in Claude Code's folder `dir`.
pub fn transcriptFile(a: Allocator, dir: []const u8, cwd: []const u8, session_id: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "{s}/projects/{s}/{s}.jsonl", .{ dir, try history.projectDirName(a, cwd), session_id });
}

fn isFile(io: Io, path: []const u8) bool {
    const st = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    return st.kind == .file;
}

/// The transcript of `session_id` wherever it is in `dir`.
fn findTranscript(a: Allocator, io: Io, dir: []const u8, session_id: []const u8) Allocator.Error!?[]const u8 {
    const projects = try mock.join(a, dir, "projects");
    var d = Io.Dir.cwd().openDir(io, projects, .{ .iterate = true }) catch return null;
    defer d.close(io);
    var it = d.iterate();
    while (it.next(io) catch null) |e| {
        const f = try std.fmt.allocPrint(a, "{s}/{s}/{s}.jsonl", .{ projects, e.name, session_id });
        if (isFile(io, f)) return f;
    }
    return null;
}

/// Writes the sample conversation into `dir` for `cwd` as `session_id`, in place of the one there, as if it ended an
/// hour ago.
pub fn writeSample(a: Allocator, io: Io, dir: []const u8, cwd: []const u8, session_id: []const u8, why: *Why) mock.Error!void {
    const file = try transcriptFile(a, dir, cwd, session_id);
    if (std.fs.path.dirname(file)) |d| fs.makeDirs(io, d, 0o777) catch |e|
        return why.fail(a, "{s}: {s}", .{ d, try why_mod.osError(a, e) });
    fs.removeQuietly(io, file);
    const model, _ = try modelOf(a, null);
    var t: Transcript = .init(a, io, file, session_id, cwd, model);
    const c = try scenario.sampleConversation(a, session_id, cwd, util.nowMs(), .claude);
    try t.title(scenario.SAMPLE_TITLE, c.created_ms);
    var cost: f64 = 0;
    for (c.turns.items) |turn| {
        var when = turn.started_ms;
        try t.user(turn.prompt, when);
        const message_id = try messageId(a, io, 8);
        for (turn.events.items) |e| {
            when += 500;
            switch (e) {
                .text => |x| try t.assistantText(message_id, x.text, turn.usage, when),
                .command => |x| {
                    const tool = try mockToolId(a, x.id);
                    try t.assistant(message_id, try bashUse(a, tool, x.command), turn.usage, when);
                    try t.toolResult(tool, x.output, false, when + 200);
                },
                .tool => |x| {
                    const tool = try mockToolId(a, x.id);
                    try t.assistant(message_id, try mcpUse(a, tool, x.name, x.input), turn.usage, when);
                    try t.toolResult(tool, x.output, x.failed, when + 200);
                },
                // A sample has no question (scenario.zig).
                .question => {},
            }
        }
        if (turn.@"error") |e| try t.apiError(e, when + 500);
        cost += costOf(turn.usage);
    }
    try t.cost(cost);
    // Its time is the conversation's, for the list of past conversations.
    var f = Io.Dir.cwd().openFile(io, file, .{ .mode = .write_only }) catch return;
    defer f.close(io);
    f.setTimestamps(io, .{ .modify_timestamp = .{ .new = .fromNanoseconds(@as(i96, c.updated_ms) * std.time.ns_per_ms) } }) catch {};
}

fn mockToolId(a: Allocator, id: []const u8) Allocator.Error![]const u8 {
    const underscored = try a.dupe(u8, id);
    std.mem.replaceScalar(u8, underscored, '-', '_');
    return std.fmt.allocPrint(a, "toolu_mock_{s}", .{underscored});
}

/// The folder of the mock's commands of the scenarios, in Claude Code's folder `dir`: "/" lists mock/<id>.md as
/// /mock:<id> (skills.rs).
pub fn commandsDir(a: Allocator, dir: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "{s}/commands/{s}", .{ dir, std.mem.trimEnd(u8, scenario.PREFIX, ":") });
}

/// Writes a command file for each scenario that Claude Code offers into Claude Code's folder `dir`, in place of those
/// there, so that "/" lists them with their descriptions.
pub fn writeCommands(a: Allocator, io: Io, dir: []const u8, why: *Why) mock.Error!void {
    return writeCommandsOf(a, io, dir, scenario.all(), why);
}

pub fn writeCommandsOf(a: Allocator, io: Io, dir: []const u8, scenarios: scenario.Scenarios, why: *Why) mock.Error!void {
    const folder = try commandsDir(a, dir);
    if (fs.exists(io, folder)) Io.Dir.cwd().deleteTree(io, folder) catch |e|
        return why.fail(a, "{s}: {s}", .{ folder, try why_mod.osError(a, e) });
    fs.makeDirs(io, folder, 0o777) catch |e| return why.fail(a, "{s}: {s}", .{ folder, try why_mod.osError(a, e) });
    for (try scenarios.offered(a, .claude)) |s| {
        const file = try std.fmt.allocPrint(a, "{s}/{s}.md", .{ folder, s.id });
        const text = try std.fmt.allocPrint(a, "---\ndescription: {s}\n---\nモックのシナリオ「{s}」を動かします（gasho-daemon のモックのエージェント。起動のたびに書き直します）。\n", .{
            try json.stringifyAlloc(a, Value{ .string = try s.listed(a) }),
            s.name,
        });
        fs.write(io, file, text, .{ .mode = 0o666 }) catch |e|
            return why.fail(a, "{s}: {s}", .{ file, try why_mod.osError(a, e) });
    }
}

/// Whether a command typed after "/" is a turn of the mock: a scenario's (/mock:<id>), which runs as a message.
pub fn runsAScenario(name: []const u8) bool {
    return std.mem.startsWith(u8, name, scenario.PREFIX);
}

/// The name Claude Code gives a tool of Gasho's MCP server: mcp__gasho__<tool>.
fn mcpName(a: Allocator, tool: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "mcp__{s}__{s}", .{ mcp.SERVER_NAME, tool });
}

pub fn mcpUse(a: Allocator, tool_id: []const u8, tool: []const u8, input: Value) Allocator.Error!Value {
    return json.from(a, .{ .type = "tool_use", .id = tool_id, .name = try mcpName(a, tool), .input = input });
}

fn bashInput(a: Allocator, command: []const u8) Allocator.Error!Value {
    return json.from(a, .{ .command = command, .description = "モックのコマンド" });
}

fn bashUse(a: Allocator, tool_id: []const u8, command: []const u8) Allocator.Error!Value {
    return json.from(a, .{ .type = "tool_use", .id = tool_id, .name = "Bash", .input = try bashInput(a, command) });
}

/// AskUserQuestion's input for a question, as Claude writes it: one question, one option picked.
pub fn questionInput(a: Allocator, q: Question) Allocator.Error!Value {
    var options: json.Array = .empty;
    for (q.options) |o| try options.append(a, try json.from(a, .{ .label = o.label, .description = o.description }));
    return json.from(a, .{ .questions = .{.{
        .question = q.question,
        .header = q.header,
        .options = Value{ .array = options },
        .multiSelect = false,
    }} });
}

/// What answers the question of AskUserQuestion's `input` (with its answers, as the PermissionRequest hook gives it
/// back in updatedInput; permissions.rs).
pub fn answerOf(input: Value, q: Question) ?[]const u8 {
    const answers = input.get("answers") orelse return null;
    const text = mock.trim(Value.asString(answers.get(q.question)) orelse return null);
    return if (text.len > 0) text else null;
}

/// AskUserQuestion's input with `answer`, as Claude Code makes it when the question is answered in its dialog.
fn withAnswer(a: Allocator, q: Question, answer: []const u8) Allocator.Error!Value {
    var input = try questionInput(a, q);
    var answers = json.empty_object;
    try json.put(a, &answers, q.question, .{ .string = answer });
    try json.put(a, &input, "answers", answers);
    return input;
}

/// What Claude is told of its question answered (the tool's result), as Claude Code says it.
fn answeredText(a: Allocator, q: Question, answer: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "User has answered your questions: \"{s}\"=\"{s}\". You can now continue with the user's answers in mind.", .{ q.question, answer });
}

/// What Claude is told of its plan approved, as Claude Code says it.
fn approvedText(a: Allocator, plan: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "User has approved your plan. You can now start coding. Start with updating your todo list if applicable\n\n## Approved Plan:\n{s}", .{plan});
}

// ---- The hooks and the status line ----

pub const HookCommand = struct { command: []const u8, timeout_s: u64 };

/// The hooks of `event` that match `tool`, from Claude Code's settings and from --settings: their commands and
/// timeouts.
pub fn hooksFor(a: Allocator, settings: []const Value, event: []const u8, tool: ?[]const u8) Allocator.Error![]const HookCommand {
    var out: std.ArrayList(HookCommand) = .empty;
    for (settings) |s| {
        const groups = Value.asArray((s.get("hooks") orelse continue).get(event)) orelse continue;
        for (groups) |g| {
            const matcher = Value.asString(g.get("matcher")) orelse "";
            const matches = matcher.len == 0 or std.mem.eql(u8, matcher, "*") or blk: {
                const t = tool orelse break :blk false;
                const re = regex.compile(try std.fmt.allocPrint(a, "^(?:{s})$", .{matcher})) orelse break :blk false;
                defer regex.free(re);
                break :blk regex.matchWith(re, t, 0) != null;
            };
            if (!matches) continue;
            for (Value.asArray(g.get("hooks")) orelse continue) |h| {
                if (!std.mem.eql(u8, Value.asString(h.get("type")) orelse "", "command")) continue;
                const command = Value.asString(h.get("command")) orelse continue;
                try out.append(a, .{ .command = command, .timeout_s = Value.asU64(h.get("timeout")) orelse 60 });
            }
        }
    }
    return out.items;
}

/// Runs `command` with `input` on its standard input, and gives what it printed; null when it failed or took longer
/// than `timeout_s`. In `a`.
pub fn runCommand(a: Allocator, io: Io, command: []const u8, input: Value, timeout_s: u64) Allocator.Error!?[]const u8 {
    const text = try json.stringifyAlloc(a, input);
    var child = proc.spawn(a, io, .{
        .argv = &.{ "/bin/sh", "-c", command },
        .stdin = .pipe,
        .stdout = .pipe,
        .stderr = .ignore,
    }) catch return null;
    defer child.deinit(io);
    child.stdin.?.writeStreamingAll(io, text) catch {};
    child.closeStdin(io);
    const fd = child.stdout.?.handle;
    const deadline = Io.Clock.awake.now(io).nanoseconds + @as(i96, @min(timeout_s, 1 << 32)) * std.time.ns_per_s;
    var out: std.ArrayList(u8) = .empty;
    while (true) {
        const left = deadline - Io.Clock.awake.now(io).nanoseconds;
        // The defer stops one that took too long.
        if (left <= 0) return null;
        var fds = [1]std.posix.pollfd{.{ .fd = fd, .events = std.posix.POLL.IN, .revents = 0 }};
        const ready = std.posix.poll(&fds, @intCast(@min(@divFloor(left, std.time.ns_per_ms) + 1, 1000))) catch return null;
        if (ready == 0) continue;
        var buf: [4096]u8 = undefined;
        const n = std.c.read(fd, &buf, buf.len);
        if (n > 0) {
            try out.appendSlice(a, buf[0..@intCast(n)]);
        } else if (n == 0) {
            break;
        } else if (std.c._errno().* != @backingInt(std.c.E.INTR)) break;
    }
    const term = child.wait(io) catch return null;
    if (term != .exited or term.exited != 0) return null;
    // What is not UTF-8 is read as nothing (read_to_string).
    return if (std.unicode.utf8ValidateSlice(out.items)) out.items else "";
}

/// What a PermissionRequest hook decided; null when it said nothing.
pub fn decisionOf(a: Allocator, output: []const u8) Allocator.Error!?Answer {
    const v = json.parse(a, mock.trim(output)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const d = (v.get("hookSpecificOutput") orelse return null).get("decision") orelse return null;
    const behavior = Value.asString(d.get("behavior")) orelse return null;
    if (std.mem.eql(u8, behavior, "allow")) return .{ .allow = d.get("updatedInput") };
    if (std.mem.eql(u8, behavior, "deny")) return .{ .deny = .{
        .stop = Value.asBool(d.get("interrupt")) orelse false,
        .message = Value.asString(d.get("message")),
    } };
    return null;
}

// ---- The terminal ----

/// How many columns a character takes in a terminal.
pub fn widthOf(c: u21) usize {
    return switch (c) {
        0x1100...0x115f, 0x2e80...0x303e, 0x3041...0x33ff, 0x3400...0x4dbf, 0x4e00...0x9fff, 0xa000...0xa4cf, 0xac00...0xd7a3, 0xf900...0xfaff, 0xfe30...0xfe4f, 0xff00...0xff60, 0xffe0...0xffe6, 0x1f300...0x1f64f, 0x1f900...0x1f9ff, 0x20000...0x3fffd => 2,
        else => 1,
    };
}

/// The length in bytes of the character at `s[i]` (of text that is UTF-8).
fn charLen(s: []const u8, i: usize) usize {
    const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
    return @min(n, s.len - i);
}

fn charAt(s: []const u8, i: usize) u21 {
    return std.unicode.utf8Decode(s[i..][0..charLen(s, i)]) catch 0xfffd;
}

fn countChars(s: []const u8) usize {
    return std.unicode.utf8CountCodepoints(s) catch s.len;
}

/// `line` in lines of at most `width` columns, added to `out`.
fn wrap(a: Allocator, out: *std.ArrayList([]const u8), line: []const u8, width_given: usize) Allocator.Error!void {
    const width = @max(width_given, 4);
    var start: usize = 0;
    var i: usize = 0;
    var w: usize = 0;
    while (i < line.len) {
        const n = charLen(line, i);
        const cw = widthOf(charAt(line, i));
        if (w + cw > width) {
            try out.append(a, line[start..i]);
            start = i;
            w = 0;
        }
        i += n;
        w += cw;
    }
    try out.append(a, line[start..]);
}

fn wrapped(a: Allocator, line: []const u8, width: usize) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    try wrap(a, &out, line, width);
    return out.items;
}

/// `str::lines`.
const Lines = struct {
    rest: []const u8,

    fn next(l: *Lines) ?[]const u8 {
        if (l.rest.len == 0) return null;
        const end = std.mem.findScalar(u8, l.rest, '\n') orelse {
            defer l.rest = "";
            return l.rest;
        };
        var line = l.rest[0..end];
        l.rest = l.rest[end + 1 ..];
        if (std.mem.endsWith(u8, line, "\r")) line = line[0 .. line.len - 1];
        return line;
    }
};

fn repeated(a: Allocator, piece: []const u8, n: usize) Allocator.Error![]const u8 {
    const out = try a.alloc(u8, piece.len * n);
    for (0..n) |i| @memcpy(out[i * piece.len ..][0..piece.len], piece);
    return out;
}

const Size = struct { w: usize, h: usize };

fn size() Size {
    var ws: std.posix.winsize = undefined;
    const ok = std.c.ioctl(1, std.posix.T.IOCGWINSZ, &ws) == 0;
    if (ok and ws.col > 0 and ws.row > 0) return .{ .w = ws.col, .h = ws.row };
    return .{ .w = 50, .h = 50 };
}

/// Where a dialog's answer goes: the first one given is taken.
pub const Slot = struct {
    io: Io,
    mutex: Io.Mutex = .init,
    answer: ?Answer = null,

    fn send(s: *Slot, answer: Answer) void {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        if (s.answer == null) s.answer = answer;
    }

    pub fn take(s: *Slot) ?Answer {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        return s.answer;
    }
};

/// What a dialog asks.
pub const Asked = union(enum) {
    /// To run a command (the permission dialog).
    command: []const u8,
    /// Claude's question (AskUserQuestion).
    question: Question,
    /// To approve a plan (ExitPlanMode).
    plan: []const u8,
};

pub const Answer = union(enum) {
    /// Allowed, with the tool input to go on with when it is given back (AskUserQuestion's, with its answers).
    allow: ?Value,
    /// Refused: `stop` ends the turn; else Claude is told `message` and goes on.
    deny: struct { stop: bool, message: ?[]const u8 },
};

pub const STOP: Answer = .{ .deny = .{ .stop = true, .message = null } };

const CHOICES = [3][]const u8{
    "Yes",
    "Yes, and don't ask again for this command",
    "No, and tell Claude what to do differently (esc)",
};

const PLAN_CHOICES = [3][]const u8{
    "Yes, and auto-accept edits",
    "Yes, manually approve edits",
    "No, keep planning",
};

/// The most lines of a plan the dialog shows: its choices stay on the screen.
const PLAN_LINES = 12;

/// A dialog the screen shows: what it asks, the choice under the cursor, and where its answer goes.
pub const Dialog = struct {
    asked: Asked,
    selected: usize = 0,
    slot: *Slot,

    /// Its choices, in order.
    fn choices(d: Dialog, a: Allocator) Allocator.Error![]const []const u8 {
        switch (d.asked) {
            .command => return &CHOICES,
            .question => |q| {
                const out = try a.alloc([]const u8, q.options.len);
                for (q.options, out) |o, *to| to.* = o.label;
                return out;
            },
            .plan => return &PLAN_CHOICES,
        }
    }

    fn count(d: Dialog) usize {
        return switch (d.asked) {
            .command => CHOICES.len,
            .question => |q| q.options.len,
            .plan => PLAN_CHOICES.len,
        };
    }

    /// The answer of the `i`th choice (`a` holds what it carries).
    pub fn choose(d: Dialog, a: Allocator, i: usize) Allocator.Error!Answer {
        switch (d.asked) {
            .command, .plan => return if (i < 2) .{ .allow = null } else STOP,
            .question => |q| {
                if (i >= q.options.len) return STOP;
                return .{ .allow = try withAnswer(a, q, q.options[i].label) };
            },
        }
    }

    fn appendChoices(d: Dialog, a: Allocator, out: *std.ArrayList([]const u8), descriptions: []const scenario.Choice, w: usize) Allocator.Error!void {
        for (try d.choices(a), 0..) |c, i| {
            const mark: []const u8 = if (i == d.selected) "❯" else " ";
            try out.append(a, try std.fmt.allocPrint(a, " {s} {d}. {s}", .{ mark, i + 1, c }));
            if (i < descriptions.len and descriptions[i].description.len > 0) {
                for (try wrapped(a, descriptions[i].description, w -| 7)) |l|
                    try out.append(a, try std.fmt.allocPrint(a, "      {s}", .{l}));
            }
        }
    }

    /// Its lines at the bottom of a screen `w` columns wide.
    fn lines(d: Dialog, a: Allocator, out: *std.ArrayList([]const u8), w: usize) Allocator.Error!void {
        const rule = try repeated(a, "─", @max(w -| 1, 8));
        try out.append(a, rule);
        switch (d.asked) {
            .command => |command| {
                const dashes = try repeated(a, "╌", @max(w -| 1, 8));
                try out.append(a, " Bash command");
                try out.append(a, dashes);
                for (try wrapped(a, command, w -| 4)) |l| try out.append(a, try std.fmt.allocPrint(a, "   {s}", .{l}));
                try out.append(a, dashes);
                try out.append(a, " Do you want to proceed?");
                try d.appendChoices(a, out, &.{}, w);
                try out.append(a, "");
                try out.append(a, " Esc to cancel");
            },
            // As Claude Code 2.1.345 draws it (screen.rs, question_dialog): the heading, the question, the options.
            .question => |q| {
                try out.append(a, try std.fmt.allocPrint(a, " ☐ {s}", .{q.header}));
                try out.append(a, "");
                var question: Lines = .{ .rest = q.question };
                while (question.next()) |line| for (try wrapped(a, line, w -| 2)) |l|
                    try out.append(a, try std.fmt.allocPrint(a, " {s}", .{l}));
                try out.append(a, "");
                try d.appendChoices(a, out, q.options, w);
                try out.append(a, "");
                try out.append(a, " Enter to select · ↑/↓ to navigate · Esc to cancel");
            },
            .plan => |plan| {
                try out.append(a, " Ready to code?");
                try out.append(a, "");
                try out.append(a, " Here is Claude's plan:");
                var shown: std.ArrayList([]const u8) = .empty;
                var source: Lines = .{ .rest = plan };
                while (source.next()) |line| try wrap(a, &shown, line, w -| 4);
                for (shown.items[0..@min(shown.items.len, PLAN_LINES)]) |l|
                    try out.append(a, try std.fmt.allocPrint(a, "   {s}", .{l}));
                if (shown.items.len > PLAN_LINES) try out.append(a, "   …");
                try out.append(a, "");
                try out.append(a, " Would you like to proceed?");
                try d.appendChoices(a, out, &.{}, w);
                try out.append(a, "");
                try out.append(a, " Esc to cancel");
            },
        }
    }
};

/// The line under the prompt box that says the permission mode, as Claude Code 2.1.327 draws it (the forms
/// screen::permission_mode_shown reads). Without --permission-mode it starts in the manual mode, which it also takes as
/// "default". Null for a mode it does not know.
fn modeLine(mode: ?[]const u8) ?[]const u8 {
    const m = mode orelse "manual";
    const eq = std.mem.eql;
    if (eq(u8, m, "manual") or eq(u8, m, "default")) return "⏸ manual mode on · ? for shortcuts";
    if (eq(u8, m, "acceptEdits")) return "⏵⏵ accept edits on (shift+tab to cycle)";
    if (eq(u8, m, "plan")) return "⏸ plan mode on (shift+tab to cycle)";
    if (eq(u8, m, "auto")) return "⏵⏵ auto mode on (shift+tab to cycle)";
    if (eq(u8, m, "dontAsk")) return "⏵⏵ don't ask on (shift+tab to cycle)";
    if (eq(u8, m, "bypassPermissions")) return "⏵⏵ bypass permissions on (shift+tab to cycle)";
    return null;
}

/// What the screen shows. Its lines and its input are in `arena`, which lives as long as it.
pub const Tui = struct {
    arena: Allocator,
    banner: []const []const u8 = &.{},
    lines: std.ArrayList(std.ArrayList(u8)) = .empty,
    input: std.ArrayList(u8) = .empty,
    busy: bool = false,
    dialog: ?Dialog = null,
    /// Ultracode is on: " ultracode " in the rule above the prompt box, as Claude Code writes it.
    ultracode: bool = false,
    /// Fast mode is on: its `↯` by the prompt (the footer under the box here; Claude Code's documentation says only
    /// "next to the prompt").
    fast: bool = false,
    /// The permission mode, by the name --permission-mode takes; null (when that was not given) is the manual mode.
    permission_mode: ?[]const u8 = null,
    /// The mode it was in before plan mode, which it goes back to as it leaves that by itself.
    before_plan: ?[]const u8 = null,

    /// Puts it in plan mode, or back in the mode it was in.
    fn plan(t: *Tui, on: bool) void {
        if (on == std.mem.eql(u8, t.permission_mode orelse "", "plan")) return;
        if (on) {
            t.before_plan = t.permission_mode;
            t.permission_mode = "plan";
        } else {
            t.permission_mode = t.before_plan;
            t.before_plan = null;
        }
    }

    /// Shift+Tab: the next permission mode, as Claude Code 2.1.358 goes round them.
    fn nextMode(t: *Tui) void {
        const m = t.permission_mode orelse "manual";
        const eq = std.mem.eql;
        t.permission_mode = if (eq(u8, m, "manual") or eq(u8, m, "default"))
            "acceptEdits"
        else if (eq(u8, m, "acceptEdits"))
            "plan"
        else if (eq(u8, m, "plan"))
            "auto"
        else
            "manual";
    }

    pub fn addLine(t: *Tui, line: []const u8) Allocator.Error!void {
        var l: std.ArrayList(u8) = .empty;
        try l.appendSlice(t.arena, line);
        try t.lines.append(t.arena, l);
    }

    /// The screen's lines, `w` columns by `h` rows; the placeholder is drawn dim. In `a`.
    pub fn render(t: *const Tui, a: Allocator, w: usize, h: usize) Allocator.Error![]const []const u8 {
        const rule = try repeated(a, "─", @max(w -| 1, 8));
        var bottom: std.ArrayList([]const u8) = .empty;
        if (t.dialog) |d| {
            try d.lines(a, &bottom, w);
        } else {
            // Claude Code shows "<effort> · /effort" there only for a while after a change, which the mock makes none.
            try bottom.append(a, if (t.busy) "✻ Working… (esc to interrupt)" else "");
            try bottom.append(a, if (t.ultracode)
                try std.fmt.allocPrint(a, "{s} ultracode ─", .{try repeated(a, "─", @max(w -| 1, 20) - 12)})
            else
                rule);
            const input = t.input.items;
            var input_lines: usize = 0;
            var counting: Lines = .{ .rest = input };
            while (counting.next()) |_| input_lines += 1;
            const shown = if (countChars(input) > 400 or input_lines > 4)
                try std.fmt.allocPrint(a, "[Pasted text #1 +{d} lines]", .{input_lines})
            else
                try a.dupe(u8, input);
            if (shown.len == 0) {
                try bottom.append(a, "❯ \x1b[2mTry \"このフォルダーを見て\"\x1b[22m");
            } else {
                var first = true;
                var parts = std.mem.splitScalar(u8, shown, '\n');
                while (parts.next()) |l| {
                    for (try wrapped(a, l, w -| 3)) |part| {
                        try bottom.append(a, try std.fmt.allocPrint(a, "{s} {s}", .{ if (first) "❯" else " ", part }));
                        first = false;
                    }
                }
            }
            try bottom.append(a, rule);
            const mode = modeLine(t.permission_mode) orelse "? for shortcuts";
            try bottom.append(a, try std.fmt.allocPrint(a, "  {s}{s}", .{ mode, if (t.fast) " · ↯" else "" }));
        }
        var top: std.ArrayList([]const u8) = .empty;
        try top.appendSlice(a, t.banner);
        try top.append(a, "");
        var convo: std.ArrayList([]const u8) = .empty;
        for (t.lines.items) |l| try wrap(a, &convo, try a.dupe(u8, l.items), w -| 1);
        const room = h -| (bottom.items.len + top.items.len);
        var out: std.ArrayList([]const u8) = .empty;
        if (convo.items.len > room) {
            // A long conversation pushes the banner off the screen, as it scrolls away.
            const all_room = h -| bottom.items.len;
            try out.appendSlice(a, convo.items[convo.items.len -| all_room ..]);
        } else {
            try out.appendSlice(a, top.items);
            try out.appendSlice(a, convo.items);
        }
        const pad = h -| (out.items.len + bottom.items.len);
        try out.appendNTimes(a, "", pad);
        try out.appendSlice(a, bottom.items);
        return out.items[0..@min(out.items.len, h)];
    }
};

const Ui = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    tui: Tui,

    fn lock(u: *Ui) void {
        u.mutex.lockUncancelable(u.io);
    }

    fn unlock(u: *Ui) void {
        u.mutex.unlock(u.io);
    }

    fn draw(u: *Ui) void {
        // The tests' turns draw nowhere: the standard output is the test runner's.
        if (builtin.is_test) return;
        u.lock();
        defer u.unlock();
        var arena: std.heap.ArenaAllocator = .init(u.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const s = size();
        var out: std.ArrayList(u8) = .empty;
        out.appendSlice(a, "\x1b[?25l") catch return;
        const lines = u.tui.render(a, s.w, s.h) catch return;
        for (lines, 0..) |l, i| {
            const row = std.fmt.allocPrint(a, "\x1b[{d};1H{s}\x1b[K", .{ i + 1, l }) catch return;
            out.appendSlice(a, row) catch return;
        }
        Io.File.stdout().writeStreamingAll(u.io, out.items) catch {};
    }

    /// Adds the lines of `text`.
    fn say(u: *Ui, text: []const u8) Allocator.Error!void {
        {
            u.lock();
            defer u.unlock();
            var parts = std.mem.splitScalar(u8, text, '\n');
            while (parts.next()) |l| try u.tui.addLine(l);
        }
        u.draw();
    }

    fn sayFmt(u: *Ui, comptime fmt: []const u8, args: anytype) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(u.gpa);
        defer arena.deinit();
        try u.say(try std.fmt.allocPrint(arena.allocator(), fmt, args));
    }

    /// Writes `piece` at the end of the last line.
    fn add(u: *Ui, piece: []const u8) Allocator.Error!void {
        {
            u.lock();
            defer u.unlock();
            var parts = std.mem.splitScalar(u8, piece, '\n');
            if (parts.next()) |first| {
                if (u.tui.lines.items.len > 0) {
                    try u.tui.lines.items[u.tui.lines.items.len - 1].appendSlice(u.tui.arena, first);
                } else try u.tui.addLine(first);
            }
            while (parts.next()) |l| try u.tui.addLine(l);
        }
        u.draw();
    }

    fn setBusy(u: *Ui, busy: bool) void {
        {
            u.lock();
            defer u.unlock();
            u.tui.busy = busy;
        }
        u.draw();
    }

    fn setDialog(u: *Ui, dialog: ?Dialog) void {
        {
            u.lock();
            defer u.unlock();
            u.tui.dialog = dialog;
        }
        u.draw();
    }

    fn setPlan(u: *Ui, on: bool) void {
        {
            u.lock();
            defer u.unlock();
            u.tui.plan(on);
        }
        u.draw();
    }
};

/// A session's file in sessions/, which says its state. Its values are in the session's arena.
const Registry = struct {
    file: []const u8,
    base: Value,

    fn set(r: *Registry, gpa: Allocator, arena: Allocator, io: Io, status: []const u8, waiting_for: ?[]const u8) Allocator.Error!void {
        try json.put(arena, &r.base, "status", .{ .string = status });
        if (waiting_for) |w| {
            try json.put(arena, &r.base, "waitingFor", .{ .string = w });
        } else _ = r.base.object.swapRemove("waitingFor");
        try json.put(arena, &r.base, "statusUpdatedAt", .{ .int = util.nowMs() });
        var tmp_arena: std.heap.ArenaAllocator = .init(gpa);
        defer tmp_arena.deinit();
        const a = tmp_arena.allocator();
        const tmp = try std.fmt.allocPrint(a, "{s}.json.tmp", .{stem(r.file)});
        fs.write(io, tmp, try json.stringifyAlloc(a, r.base), .{ .mode = 0o666 }) catch return;
        fs.rename(io, tmp, r.file) catch {};
    }
};

var ending_process: std.atomic.Value(bool) = .init(false);

fn onSignal(_: std.posix.SIG) callconv(.c) void {
    ending_process.store(true, .seq_cst);
}

const Raw = struct {
    was: ?termios.Termios,

    fn on() Raw {
        var was: termios.Termios = undefined;
        if (termios.tcgetattr(0, &was) != 0) return .{ .was = null };
        var t = was;
        termios.cfmakeraw(&t);
        _ = termios.tcsetattr(0, termios.now, &t);
        return .{ .was = was };
    }

    fn restore(r: Raw) void {
        if (r.was) |t| _ = termios.tcsetattr(0, termios.now, &t);
    }
};

/// A key, as gasho-daemon's terminal host sends them.
pub const Key = union(enum) {
    text: []const u8,
    paste: []const u8,
    enter,
    esc,
    backspace,
    clear_line,
    up,
    down,
    shift_tab,
    other,
};

/// The keys in `bytes`, and what is left of them (a part of a key not yet read whole). The keys are in `a`.
pub fn keysOf(a: Allocator, bytes: []const u8) Allocator.Error!struct { keys: []const Key, rest: []const u8 } {
    var keys: std.ArrayList(Key) = .empty;
    var i: usize = 0;
    while (i < bytes.len) {
        const rest = bytes[i..];
        if (std.mem.startsWith(u8, rest, "\x1b[200~")) {
            const end = std.mem.find(u8, rest, "\x1b[201~") orelse return .{ .keys = keys.items, .rest = rest };
            const raw = try util.utf8Lossy(a, rest[6..end]);
            const crlf = try std.mem.replaceOwned(u8, a, raw, "\r\n", "\n");
            const text = try std.mem.replaceOwned(u8, a, crlf, "\r", "\n");
            try keys.append(a, .{ .paste = text });
            i += end + 6;
            continue;
        }
        switch (rest[0]) {
            0x1b => {
                const seq = struct {
                    fn f(r: []const u8, s: []const u8) bool {
                        return std.mem.startsWith(u8, r, s);
                    }
                }.f;
                var key: Key = .esc;
                var n: usize = 1;
                if (seq(rest, "\x1b[A") or seq(rest, "\x1bOA")) {
                    key = .up;
                    n = 3;
                } else if (seq(rest, "\x1b[B") or seq(rest, "\x1bOB")) {
                    key = .down;
                    n = 3;
                } else if (seq(rest, "\x1b[C") or seq(rest, "\x1b[D") or seq(rest, "\x1bOC") or seq(rest, "\x1bOD")) {
                    key = .other;
                    n = 3;
                } else if (seq(rest, "\x1b[Z")) {
                    key = .shift_tab;
                    n = 3;
                } else if (rest.len >= 2 and rest[1] == '[') {
                    // Another sequence: up to its final byte.
                    key = .other;
                    n = rest.len;
                    for (rest[2..], 0..) |b, p| if (b >= 0x40 and b <= 0x7e) {
                        n = p + 3;
                        break;
                    };
                }
                try keys.append(a, key);
                i += n;
            },
            '\r' => {
                try keys.append(a, .enter);
                i += 1;
            },
            0x7f, 0x08 => {
                try keys.append(a, .backspace);
                i += 1;
            },
            0x15, 0x03 => {
                try keys.append(a, .clear_line);
                i += 1;
            },
            '\n' => {
                try keys.append(a, .{ .text = "\n" });
                i += 1;
            },
            else => |b| {
                if (b < 0x20) {
                    try keys.append(a, .other);
                    i += 1;
                    continue;
                }
                // A character: as many bytes as UTF-8 gives it.
                const n: usize = if (b >= 0xf0) 4 else if (b >= 0xe0) 3 else if (b >= 0xc0) 2 else 1;
                if (rest.len < n) return .{ .keys = keys.items, .rest = rest };
                const s = try util.utf8Lossy(a, try a.dupe(u8, rest[0..n]));
                if (keys.items.len > 0 and keys.items[keys.items.len - 1] == .text) {
                    const last = &keys.items[keys.items.len - 1].text;
                    last.* = try std.mem.concat(a, u8, &.{ last.*, s });
                } else try keys.append(a, .{ .text = s });
                i += n;
            },
        }
    }
    return .{ .keys = keys.items, .rest = "" };
}

/// Work that a turn left running in the background: a command, or a subagent. Its strings are in the session's arena.
const Left = struct {
    id: []const u8,
    tool_id: []const u8,
    what: union(enum) {
        shell: scenario.Background,
        agent: scenario.Subagent,
    },
};

const Ended = union(enum) {
    done,
    failed: []const u8,
    interrupted,
    refused,
};

/// An id of `n` lowercase letters and digits after `head`, as Claude Code names work in the background (b…) and
/// subagents (a…).
fn taskId(a: Allocator, io: Io, head: []const u8, n: usize) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(a, head);
    for (try newUuid(a, io)) |c| {
        if (std.ascii.isAlphanumeric(c) and out.items.len < head.len + n) try out.append(a, c);
    }
    return out.items;
}

/// The control socket of the gasho-daemon whose mocks' folder is `home` (mock_agents.rs, prepare).
pub fn controlSocket(a: Allocator, home: []const u8) Allocator.Error!?[]const u8 {
    const parent = std.fs.path.dirname(home) orelse return null;
    return try control.controlSocketOf(a, parent);
}

/// `gasho-daemon automation` with `args`, its requests sent to the control socket `file`: what it prints. The mock
/// reads no file and no standard input, and is in no repository.
fn automationCommand(a: Allocator, io: Io, args: []const []const u8, file: []const u8, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
    var ran: AutomationRun = .{ .arena = a, .io = io, .file = file };
    automations_cli.automationCommand(a, args, &.{
        .context = &ran,
        .request = AutomationRun.request,
        .read_file = AutomationRun.readFile,
        .read_stdin = AutomationRun.readStdin,
        .out = AutomationRun.out,
        .resolve = AutomationRun.resolve,
        .here_repo = AutomationRun.hereRepo,
    }, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed, error.Canceled => return error.Failed,
    };
    if (ran.failed) return error.OutOfMemory;
    return ran.printed.items;
}

const AutomationRun = struct {
    arena: Allocator,
    io: Io,
    file: []const u8,
    printed: std.ArrayList(u8) = .empty,
    failed: bool = false,

    fn of(ctx: *anyopaque) *AutomationRun {
        return @ptrCast(@alignCast(ctx));
    }

    fn request(ctx: *anyopaque, a: Allocator, req: Value, why: *Why) control.Error!Value {
        return controlRequest(a, of(ctx).io, of(ctx).file, req, why);
    }

    fn readFile(_: *anyopaque, a: Allocator, path: []const u8, why: *Why) control.Error![]const u8 {
        return why.fail(a, "{s}: the mock reads no file", .{path});
    }

    fn readStdin(_: *anyopaque, a: Allocator, why: *Why) control.Error![]const u8 {
        return why.fail(a, "the mock reads no standard input", .{});
    }

    fn out(ctx: *anyopaque, text: []const u8) void {
        const r = of(ctx);
        r.printed.appendSlice(r.arena, text) catch {
            r.failed = true;
        };
    }

    fn resolve(_: *anyopaque, a: Allocator, path: []const u8) Allocator.Error![]const u8 {
        return util.resolve(a, path);
    }

    fn hereRepo(_: *anyopaque, _: Allocator) control.Error!?[]const u8 {
        return null;
    }
};

/// Sends `req` to the control socket `file` as `gasho-daemon session …` does, and gives its answer.
fn controlRequest(a: Allocator, io: Io, file: []const u8, req: Value, why: *Why) error{ Failed, OutOfMemory }!Value {
    _ = io;
    var buf: [256]u8 = undefined;
    const fd = unix.connect(file, null) catch
        return why.fail(a, "gasho-daemon is not running: {s}: {s}", .{ file, unix.lastError(&buf) });
    defer unix.close(fd);
    unix.setTimeout(fd, .read, 10 * std.time.ns_per_s);
    unix.setTimeout(fd, .write, 10 * std.time.ns_per_s);
    const line = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, req)});
    if (!unix.writeAll(fd, line)) return why.fail(a, "{s}", .{unix.lastError(&buf)});
    var got: std.ArrayList(u8) = .empty;
    while (std.mem.findScalar(u8, got.items, '\n') == null) {
        var chunk: [4096]u8 = undefined;
        const n = unix.read(fd, &chunk) orelse return why.fail(a, "{s}", .{unix.lastError(&buf)});
        if (n == 0) break;
        try got.appendSlice(a, chunk[0..n]);
    }
    const first = got.items[0 .. std.mem.findScalar(u8, got.items, '\n') orelse got.items.len];
    return json.parse(a, first) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => why.fail(a, "a bad answer from {s}", .{file}),
    };
}

const Hook = struct {
    session: *Session,
    command: []const u8,
    input: []const u8,
    timeout_s: u64,
    /// Where a PermissionRequest hook's decision goes.
    slot: ?*Slot,

    fn run(h: Hook) void {
        h.runFallible() catch {};
    }

    fn runFallible(h: Hook) !void {
        var arena: std.heap.ArenaAllocator = .init(h.session.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const input = try json.parse(a, h.input);
        const out = try runCommand(a, h.session.io, h.command, input, h.timeout_s) orelse return;
        const slot = h.slot orelse return;
        // The first decision answers: the other hooks run on, and gasho-daemon answers them too (one card of a question
        // that reached it twice; permissions.rs).
        if (try decisionOf(a, out)) |decided| {
            const kept = h.session.arena.allocator();
            slot.send(switch (decided) {
                .allow => |v| .{ .allow = if (v) |x| try json.parse(kept, try json.stringifyAlloc(kept, x)) else null },
                .deny => |d| .{ .deny = .{ .stop = d.stop, .message = if (d.message) |m| try kept.dupe(u8, m) else null } },
            });
        }
    }
};

/// What a session shares between the keys and the turns.
pub const Session = struct {
    gpa: Allocator,
    io: Io,
    /// What lives as long as the session.
    arena: std.heap.ArenaAllocator,
    ui: Ui,
    registry_mutex: Io.Mutex = .init,
    registry: Registry,
    transcript_mutex: Io.Mutex = .init,
    transcript: Transcript,
    settings: []const Value = &.{},
    status_line: ?[]const u8 = null,
    session_id: []const u8,
    cwd: []const u8,
    model_name: []const u8,
    cancel: std.atomic.Value(bool) = .init(false),
    /// Held by a turn, and by Claude's answer to a notice that work in the background has ended: one at a time. It
    /// guards turns, cost and tokens.
    turn: Io.Mutex = .init,
    turns: usize = 0,
    cost: f64 = 0,
    tokens: Usage = .{},
    /// The control socket of the gasho-daemon that runs the mock (that of its state folder, which holds the mocks'
    /// folder), where `gasho-daemon session wait` says what the session waits for.
    control: ?[]const u8 = null,
    /// Where the sample files that Claude sends are put (files/ in the mocks' folder).
    files: ?[]const u8 = null,
    /// The folder of the Reactions' conversations (reactions/ in the mocks' folder; DaemonConfig::reactions_dir), and
    /// the sample folder, where a step Automation has a Reaction run.
    reactions: ?[]const u8 = null,
    /// The mocks' folder, where a step OlderPageError leaves its mark for gasho-daemon (mock_agents::fail_older_page).
    home: ?[]const u8 = null,
    sample_folder: []const u8,
    /// The work running in the background, in the order it started.
    left_mutex: Io.Mutex = .init,
    left: std.ArrayList(Left) = .empty,
    /// The threads that end the work turns left in the background (the tests wait for them), and the hooks that run on.
    threads_mutex: Io.Mutex = .init,
    ending: std.ArrayList(std.Thread) = .empty,
    hooks: std.ArrayList(std.Thread) = .empty,
    /// What gasho-daemon gave it for the screen tools (--mcp-config), when it did.
    screen: ?screen.ScreenEnv = null,
    /// The goal /goal gave it last.
    goal_mutex: Io.Mutex = .init,
    goal: ?[]const u8 = null,

    pub const Options = struct {
        file: []const u8,
        registry_file: []const u8,
        session_id: []const u8,
        cwd: []const u8,
        model: []const u8,
        model_name: []const u8,
        sample_folder: []const u8,
    };

    /// A session at its start, with an empty screen; the strings of `o` are copied.
    pub fn create(gpa: Allocator, io: Io, o: Options) Allocator.Error!*Session {
        const s = try gpa.create(Session);
        errdefer gpa.destroy(s);
        s.* = .{
            .gpa = gpa,
            .io = io,
            .arena = .init(gpa),
            .ui = .{ .gpa = gpa, .io = io, .tui = .{ .arena = undefined } },
            .registry = .{ .file = "", .base = json.empty_object },
            .transcript = undefined,
            .session_id = "",
            .cwd = "",
            .model_name = "",
            .sample_folder = "",
        };
        errdefer s.arena.deinit();
        const a = s.arena.allocator();
        s.ui.tui.arena = a;
        s.registry.file = try a.dupe(u8, o.registry_file);
        s.session_id = try a.dupe(u8, o.session_id);
        s.cwd = try a.dupe(u8, o.cwd);
        s.model_name = try a.dupe(u8, o.model_name);
        s.sample_folder = try a.dupe(u8, o.sample_folder);
        s.transcript = .init(gpa, io, try a.dupe(u8, o.file), s.session_id, s.cwd, try a.dupe(u8, o.model));
        return s;
    }

    /// Waits for the work the turns left in the background, and for the hooks that still run.
    pub fn finish(s: *Session) void {
        while (true) {
            s.threads_mutex.lockUncancelable(s.io);
            const t = s.ending.pop() orelse s.hooks.pop();
            s.threads_mutex.unlock(s.io);
            (t orelse return).join();
        }
    }

    pub fn destroy(s: *Session) void {
        s.finish();
        s.ending.deinit(s.gpa);
        s.hooks.deinit(s.gpa);
        const gpa = s.gpa;
        s.arena.deinit();
        gpa.destroy(s);
    }

    fn transcriptLock(s: *Session) *Transcript {
        s.transcript_mutex.lockUncancelable(s.io);
        return &s.transcript;
    }

    fn transcriptUnlock(s: *Session) void {
        s.transcript_mutex.unlock(s.io);
    }

    /// `gasho-daemon session wait --for … --then …`, as Claude Code runs it in the session: the control socket is told
    /// what it waits for, with the session's id (CLAUDE_CODE_SESSION_ID; control.rs). What the command prints, or why
    /// it failed.
    fn tellWait(s: *Session, a: Allocator, waits_for: []const u8, then: []const u8, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
        const file = s.control orelse return why.fail(a, "gasho-daemon is not running: no control socket", .{});
        const answer = try controlRequest(a, s.io, file, try control.waitRequest(a, s.session_id, waits_for, then), why);
        if (Value.asBool(answer.get("ok")) == true) return scenario.waitOutput(a, s.session_id, waits_for, then);
        return why.fail(a, "{s}", .{Value.asString(answer.get("error")) orelse "gasho-daemon refused session wait"});
    }

    /// The Reaction whose conversation this session is: that of its folder, reactions/<id>.
    fn reaction(s: *Session, a: Allocator) Allocator.Error!?[]const u8 {
        const id = std.fs.path.basename(s.cwd);
        if (id.len == 0) return null;
        const parent = std.fs.path.dirname(s.cwd) orelse return null;
        const reactions = s.reactions orelse return null;
        const real = struct {
            fn f(al: Allocator, io: Io, p: []const u8) []const u8 {
                return fs.canonicalize(al, io, p) catch p;
            }
        }.f;
        return if (std.mem.eql(u8, real(a, s.io, parent), real(a, s.io, reactions))) id else null;
    }

    fn hookInput(s: *Session, a: Allocator, event: []const u8) Allocator.Error!Value {
        var m = json.empty_object;
        try json.put(a, &m, "session_id", .{ .string = s.session_id });
        {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            try json.put(a, &m, "transcript_path", .{ .string = try a.dupe(u8, t.file) });
        }
        try json.put(a, &m, "cwd", .{ .string = s.cwd });
        // Its hooks call the manual mode "default".
        s.ui.lock();
        const mode = s.ui.tui.permission_mode;
        s.ui.unlock();
        const shown: []const u8 = if (mode) |x| (if (std.mem.eql(u8, x, "manual")) "default" else x) else "default";
        try json.put(a, &m, "permission_mode", .{ .string = shown });
        try json.put(a, &m, "hook_event_name", .{ .string = event });
        return m;
    }

    /// Starts the hooks of `event` all at once, as Claude Code runs the hooks that match.
    fn startHooks(s: *Session, event: []const u8, tool: ?[]const u8, more: Value, slot: ?*Slot) Allocator.Error![]const std.Thread {
        const a = s.arena.allocator();
        var scratch: std.heap.ArenaAllocator = .init(s.gpa);
        defer scratch.deinit();
        const t = scratch.allocator();
        var input = try s.hookInput(t, event);
        if (more == .object) for (more.object.keys(), more.object.values()) |k, v| try json.put(t, &input, k, v);
        const found = try hooksFor(t, s.settings, event, tool);
        if (found.len == 0) return &.{};
        const text = try a.dupe(u8, try json.stringifyAlloc(t, input));
        var out: std.ArrayList(std.Thread) = .empty;
        for (found) |h| {
            const thread = std.Thread.spawn(.{}, Hook.run, .{Hook{
                .session = s,
                .command = try a.dupe(u8, h.command),
                .input = text,
                .timeout_s = h.timeout_s,
                .slot = slot,
            }}) catch continue;
            try out.append(a, thread);
        }
        return out.items;
    }

    /// Runs the hooks of `event`, all at once, and waits until all have ended.
    fn hook(s: *Session, event: []const u8, tool: ?[]const u8, more: anytype) Allocator.Error!void {
        var scratch: std.heap.ArenaAllocator = .init(s.gpa);
        defer scratch.deinit();
        const v = try json.from(scratch.allocator(), more);
        for (try s.startHooks(event, tool, v, null)) |t| t.join();
    }

    fn status(s: *Session, state: []const u8, waiting_for: ?[]const u8) Allocator.Error!void {
        s.registry_mutex.lockUncancelable(s.io);
        defer s.registry_mutex.unlock(s.io);
        try s.registry.set(s.gpa, s.arena.allocator(), s.io, state, waiting_for);
    }

    /// A switch of this session's (/effort ultracode, /fast): the screen changes as `change` says, and the command and
    /// what it `printed` are recorded and shown.
    const Change = union(enum) { plan, ultracode: bool, fast: ?bool };

    fn switchTo(s: *Session, change: Change, name: []const u8, args: []const u8, printed: []const u8) Allocator.Error!void {
        {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            try t.command(name, args, printed, util.nowMs());
        }
        {
            s.ui.lock();
            defer s.ui.unlock();
            const a = s.arena.allocator();
            switch (change) {
                .plan => s.ui.tui.plan(true),
                .ultracode => |on| s.ui.tui.ultracode = on,
                .fast => |on| if (on) |v| {
                    s.ui.tui.fast = v;
                },
            }
            try s.ui.tui.addLine(try std.fmt.allocPrint(a, "❯ /{s} {s}", .{ name, args }));
            try s.ui.tui.addLine(try std.fmt.allocPrint(a, "  ⎿  {s}", .{printed}));
        }
        s.ui.draw();
    }

    /// What is switched on in the session.
    fn switches(s: *Session) scenario.Switches {
        s.ui.lock();
        const plan = std.mem.eql(u8, s.ui.tui.permission_mode orelse "", "plan");
        const fast = s.ui.tui.fast;
        s.ui.unlock();
        s.goal_mutex.lockUncancelable(s.io);
        defer s.goal_mutex.unlock(s.io);
        return .{
            .plan = plan,
            .fast = fast,
            .goal = s.goal,
            .orchestration = if (s.screen) |e| e.orchestration else false,
        };
    }

    /// Runs the status line of --settings, as Claude Code does after a turn.
    pub fn reportStatus(s: *Session) Allocator.Error!void {
        const command = s.status_line orelse return;
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const tokens = s.tokens;
        const now_s = @divTrunc(util.nowMs(), 1000);
        const model = model: {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            break :model try a.dupe(u8, t.model);
        };
        s.ui.lock();
        const fast = s.ui.tui.fast;
        s.ui.unlock();
        const input = try json.from(a, .{
            .session_id = s.session_id,
            .cwd = s.cwd,
            .version = VERSION,
            .model = .{ .id = model, .display_name = s.model_name },
            .workspace = .{ .current_dir = s.cwd },
            .cost = .{ .total_cost_usd = s.cost },
            .context_window = .{
                .context_window_size = scenario.CONTEXT_WINDOW,
                .current_usage = .{
                    .input_tokens = tokens.input,
                    .output_tokens = tokens.output,
                    .cache_creation_input_tokens = tokens.cache_creation,
                    .cache_read_input_tokens = tokens.cache_read,
                },
            },
            .rate_limits = .{
                .five_hour = .{ .used_percentage = @as(i64, 12), .resets_at = now_s + 3 * 3600 },
                .seven_day = .{ .used_percentage = @as(i64, 40), .resets_at = now_s + 3 * 86400 },
            },
            .fast_mode = fast,
        });
        _ = try runCommand(a, s.io, command, input, 10);
    }

    fn sleep(s: *Session, d: Io.Duration) void {
        s.io.sleep(d, .awake) catch {};
    }

    /// A text Claude says, on the screen and in the transcript.
    fn say(s: *Session, message_id: []const u8, text: []const u8, usage: Usage) Allocator.Error!void {
        try s.ui.sayFmt("⏺ {s}", .{text});
        const t = s.transcriptLock();
        defer s.transcriptUnlock();
        try t.assistantText(message_id, text, usage, util.nowMs());
    }

    fn assistant(s: *Session, message_id: []const u8, content: anytype, usage: Usage) Allocator.Error!void {
        const t = s.transcriptLock();
        defer s.transcriptUnlock();
        try t.assistant(message_id, content, usage, util.nowMs());
    }

    fn toolResult(s: *Session, tool_id: []const u8, output: []const u8, is_error: bool) Allocator.Error!void {
        const t = s.transcriptLock();
        defer s.transcriptUnlock();
        try t.toolResult(tool_id, output, is_error, util.nowMs());
    }

    fn toolResultKept(s: *Session, tool_id: []const u8, output: []const u8, kept: Value) Allocator.Error!void {
        const t = s.transcriptLock();
        defer s.transcriptUnlock();
        try t.toolResultKept(tool_id, output, false, kept, util.nowMs());
    }

    pub fn runTurn(s: *Session, prompt: []const u8) Allocator.Error!void {
        s.turn.lockUncancelable(s.io);
        defer s.turn.unlock(s.io);
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        s.cancel.store(false, .seq_cst);
        try s.status("busy", null);
        s.ui.setBusy(true);
        const n = s.turns;
        s.turns += 1;
        const reply = try scenario.replyTo(a, prompt, null, n, .claude);
        const usage = reply.usage;
        {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            try t.user(prompt, util.nowMs());
        }
        try s.ui.sayFmt("\n> {s}", .{try std.mem.replaceOwned(u8, a, prompt, "\n", "\n  ")});
        try s.hook("UserPromptSubmit", null, .{ .prompt = prompt });
        const message_id = try messageId(a, s.io, 12);
        const pace = scenario.pace();
        var last_text: []const u8 = "";
        var answer: ?[]const u8 = null;
        var giving: orchestration.Giving = .init(a);
        var ended: Ended = .done;
        // The work this turn leaves running in the background.
        var started: std.ArrayList(Left) = .empty;
        steps: for (reply.steps) |step| {
            s.sleep(pace);
            if (s.cancel.load(.seq_cst)) {
                ended = .interrupted;
                break;
            }
            const uuid = try newUuid(a, s.io);
            const tool_id = try std.fmt.allocPrint(a, "toolu_mock_{s}", .{try std.mem.replaceOwned(u8, a, uuid[0..12], "-", "")});
            switch (step) {
                .text => |raw| {
                    const told = try giving.told(a, try scenario.answered(a, raw, answer));
                    const text = try s.switches().told(a, told);
                    try s.ui.say("⏺ ");
                    for (try scenario.pieces(a, text)) |piece| {
                        try s.ui.add(piece);
                        s.sleep(.fromNanoseconds(@divTrunc(pace.nanoseconds, 3)));
                    }
                    const t = s.transcriptLock();
                    defer s.transcriptUnlock();
                    try t.assistantText(message_id, text, usage, util.nowMs());
                    last_text = text;
                },
                .command => |c| {
                    const input = try bashInput(a, c.command);
                    try s.assistant(message_id, try bashUse(a, tool_id, c.command), usage);
                    try s.ui.sayFmt("⏺ Bash({s})", .{c.command});
                    const call = try json.from(a, .{ .tool_name = "Bash", .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", "Bash", call);
                    if (c.ask) {
                        switch (try s.ask(.{ .command = c.command }, "Bash", call)) {
                            .allow => {},
                            .deny => |d| {
                                try s.toolResult(tool_id, REFUSED, true);
                                try s.ui.say("  ⎿  拒否されました");
                                if (d.stop) {
                                    ended = .refused;
                                    break :steps;
                                }
                                s.sleep(pace);
                                try s.say(message_id, scenario.DECLINED_TEXT, usage);
                                last_text = scenario.DECLINED_TEXT;
                                break :steps;
                            },
                        }
                    }
                    if (s.cancel.load(.seq_cst)) {
                        ended = .interrupted;
                        break :steps;
                    }
                    try s.toolResult(tool_id, c.output, false);
                    var lines: Lines = .{ .rest = c.output };
                    try s.ui.sayFmt("  ⎿  {s}", .{lines.next() orelse "(No content)"});
                    try s.hook("PostToolUse", "Bash", .{
                        .tool_name = "Bash",
                        .tool_input = input,
                        .tool_use_id = tool_id,
                        .tool_response = .{ .stdout = c.output, .stderr = "", .interrupted = false },
                    });
                },
                .wait => |w| {
                    const command = try scenario.waitCommand(a, w.waits_for, w.then);
                    try s.assistant(message_id, try bashUse(a, tool_id, command), usage);
                    try s.ui.sayFmt("⏺ Bash({s})", .{command});
                    var call = try json.from(a, .{ .tool_name = "Bash", .tool_input = try bashInput(a, command), .tool_use_id = tool_id });
                    try s.hook("PreToolUse", "Bash", call);
                    // The one command the mock runs as Claude Code would: it tells the daemon what the session waits for.
                    var why: Why = .{};
                    if (s.tellWait(a, w.waits_for, w.then, &why)) |output| {
                        try s.ranCommand(a, tool_id, &call, output);
                    } else |e| switch (e) {
                        error.OutOfMemory => return error.OutOfMemory,
                        error.Failed => try s.failedCommand(a, tool_id, &call, why.text),
                    }
                },
                .automation => |given| {
                    const id = try s.reaction(a) orelse {
                        try s.say(message_id, scenario.NOT_A_REACTION, usage);
                        last_text = scenario.NOT_A_REACTION;
                        break :steps;
                    };
                    const args = try scenario.automationArgs(a, id, given, s.sample_folder);
                    const command = try scenario.automationCommand(a, args);
                    const input = try json.from(a, .{ .command = command, .description = "Reaction を決める" });
                    try s.assistant(message_id, try bashUse(a, tool_id, command), usage);
                    try s.ui.sayFmt("⏺ Bash({s})", .{command});
                    var call = try json.from(a, .{ .tool_name = "Bash", .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", "Bash", call);
                    // Run as Claude Code runs it: allowed without asking in a Reaction's conversation (session_args.rs).
                    var why: Why = .{};
                    const run: error{ Failed, OutOfMemory }![]const u8 = if (s.control) |file|
                        automationCommand(a, s.io, args, file, &why)
                    else
                        why.fail(a, "gasho-daemon is not running: no control socket", .{});
                    if (run) |output| {
                        try s.ranCommand(a, tool_id, &call, output);
                    } else |e| switch (e) {
                        error.OutOfMemory => return error.OutOfMemory,
                        error.Failed => {
                            try s.failedCommand(a, tool_id, &call, why.text);
                            const said = try std.fmt.allocPrint(a, "Reaction を決められませんでした。\n\n{s}", .{why.text});
                            try s.say(message_id, said, usage);
                            last_text = said;
                            break :steps;
                        },
                    }
                },
                .question => |q| {
                    const input = try questionInput(a, q);
                    try s.assistant(message_id, .{ .type = "tool_use", .id = tool_id, .name = ASK_USER_QUESTION, .input = input }, usage);
                    try s.ui.sayFmt("⏺ {s}", .{q.question});
                    var call = try json.from(a, .{ .tool_name = ASK_USER_QUESTION, .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", ASK_USER_QUESTION, call);
                    var given: ?struct { Value, []const u8 } = null;
                    switch (try s.ask(.{ .question = q }, ASK_USER_QUESTION, call)) {
                        .allow => |updated| if (updated) |i| {
                            if (answerOf(i, q)) |text| given = .{ i, text };
                        },
                        .deny => |d| {
                            if (d.stop) {
                                try s.toolResult(tool_id, REFUSED, true);
                                ended = .refused;
                                break :steps;
                            }
                            try s.toolResult(tool_id, d.message orelse REFUSED, true);
                        },
                    }
                    const got, const text = given orelse {
                        s.sleep(pace);
                        try s.say(message_id, scenario.UNANSWERED_TEXT, usage);
                        last_text = scenario.UNANSWERED_TEXT;
                        break :steps;
                    };
                    const kept = try json.from(a, .{ .questions = input.get("questions") orelse NULL, .answers = got.get("answers") orelse NULL });
                    try s.toolResultKept(tool_id, try answeredText(a, q, text), kept);
                    try s.ui.sayFmt("  ⎿  · {s} → {s}", .{ q.question, text });
                    try json.put(a, &call, "tool_input", got);
                    try json.put(a, &call, "tool_response", kept);
                    try s.hook("PostToolUse", ASK_USER_QUESTION, call);
                    answer = text;
                },
                .image => |rel| {
                    var why: Why = .{};
                    scenario.writeImage(a, s.io, s.cwd, rel, &why) catch |e| if (e == error.OutOfMemory) return error.OutOfMemory;
                },
                .older_page_error => |message| if (s.home) |home| {
                    var why: Why = .{};
                    mock.failOlderPage(a, s.io, home, s.session_id, message, &why) catch |e| if (e == error.OutOfMemory) return error.OutOfMemory;
                },
                .plan => |plan| {
                    const input = try json.from(a, .{ .plan = plan });
                    try s.assistant(message_id, .{ .type = "tool_use", .id = tool_id, .name = EXIT_PLAN_MODE, .input = input }, usage);
                    try s.ui.say("⏺ 計画を書きました。承認を待ちます。");
                    const call = try json.from(a, .{ .tool_name = EXIT_PLAN_MODE, .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", EXIT_PLAN_MODE, call);
                    switch (try s.ask(.{ .plan = plan }, EXIT_PLAN_MODE, call)) {
                        .allow => {},
                        .deny => |d| {
                            const said = if (!d.stop) d.message orelse REFUSED else REFUSED;
                            try s.toolResult(tool_id, said, true);
                            try s.ui.say("  ⎿  計画は承認されませんでした");
                            if (d.stop) {
                                ended = .refused;
                            } else {
                                s.sleep(pace);
                                try s.say(message_id, scenario.PLAN_REFUSED_TEXT, usage);
                                last_text = scenario.PLAN_REFUSED_TEXT;
                            }
                            break :steps;
                        },
                    }
                    const kept = try json.from(a, .{ .plan = plan, .isAgent = false, .filePath = @as(?[]const u8, null) });
                    // json.from keeps a null of a struct.
                    try s.toolResultKept(tool_id, try approvedText(a, plan), kept);
                    try s.ui.say("  ⎿  計画が承認されました");
                    s.ui.setPlan(false);
                    // Claude Code's PostToolUse of ExitPlanMode carries no input (permissions.rs, call_key).
                    try s.hook("PostToolUse", EXIT_PLAN_MODE, .{
                        .tool_name = EXIT_PLAN_MODE,
                        .tool_input = json.empty_object,
                        .tool_use_id = tool_id,
                        .tool_response = kept,
                    });
                },
                .tool => |x| {
                    const tool_name = try mcpName(a, x.name);
                    try s.assistant(message_id, try mcpUse(a, tool_id, x.name, x.input), usage);
                    try s.ui.sayFmt("⏺ gasho - {s} (MCP)", .{x.name});
                    try s.hook("PreToolUse", tool_name, .{ .tool_name = tool_name, .tool_input = x.input, .tool_use_id = tool_id });
                    try s.toolResult(tool_id, x.output, false);
                    try s.ui.sayFmt("  ⎿  {s}", .{x.output});
                    try s.hook("PostToolUse", tool_name, .{
                        .tool_name = tool_name,
                        .tool_input = x.input,
                        .tool_use_id = tool_id,
                        .tool_response = .{.{ .type = "text", .text = x.output }},
                    });
                },
                .call => |x| {
                    const input = try giving.input(x.tool, x.input);
                    const refused = screen.refusedText(x.tool);
                    const tool_name = try mcpName(a, x.tool);
                    try s.assistant(message_id, try mcpUse(a, tool_id, x.tool, input), usage);
                    try s.ui.sayFmt("⏺ gasho - {s} (MCP)", .{x.tool});
                    try s.hook("PreToolUse", tool_name, .{ .tool_name = tool_name, .tool_input = input, .tool_use_id = tool_id });
                    // As Claude Code calls it: the session waits for its answer (the person's, too).
                    const called = screen.call(a, s.io, s.screen, x.tool, input) catch |e| switch (e) {
                        error.OutOfMemory => return error.OutOfMemory,
                        error.Canceled => null,
                    } orelse {
                        // Claude Code has no such tool: it was not given to the session.
                        const said = try std.fmt.allocPrint(a, "Error: No such tool available: {s}", .{tool_name});
                        try s.toolResult(tool_id, said, true);
                        try s.ui.sayFmt("  ⎿  {s}", .{said});
                        const none = try screen.noToolsText(a, s.io, x.tool, mock.mockHome());
                        try s.say(message_id, none, usage);
                        last_text = none;
                        break :steps;
                    };
                    try giving.heard(x.tool, called);
                    const content = try called.claudeContent(a);
                    {
                        const t = s.transcriptLock();
                        defer s.transcriptUnlock();
                        try t.mcpResult(tool_id, content, called.isError(), util.nowMs());
                    }
                    var shown: Lines = .{ .rest = try called.shown(a) };
                    while (shown.next()) |line| try s.ui.sayFmt("  ⎿  {s}", .{line});
                    if (called.isError()) {
                        try s.hook("PostToolUseFailure", tool_name, .{
                            .tool_name = tool_name,
                            .tool_input = input,
                            .tool_use_id = tool_id,
                            .@"error" = try called.text(a),
                        });
                        if (!x.may_refuse) {
                            try s.say(message_id, refused, usage);
                            last_text = refused;
                            break :steps;
                        }
                    } else {
                        try s.hook("PostToolUse", tool_name, .{
                            .tool_name = tool_name,
                            .tool_input = input,
                            .tool_use_id = tool_id,
                            .tool_response = content,
                        });
                    }
                },
                .send_file => |x| {
                    var why: Why = .{};
                    const paths: ?[]const []const u8 = s.putSamples(a, x.files, &why) catch |e| switch (e) {
                        error.OutOfMemory => return error.OutOfMemory,
                        error.Failed => null,
                    };
                    var input = try json.from(a, .{ .files = paths orelse x.files, .status = "normal" });
                    if (x.caption) |c| try json.put(a, &input, "caption", .{ .string = c });
                    try s.assistant(message_id, .{ .type = "tool_use", .id = tool_id, .name = SEND_FILE_TOOL, .input = input }, usage);
                    try s.ui.sayFmt("⏺ SendUserFile({s})", .{try std.mem.join(a, ", ", x.files)});
                    var call = try json.from(a, .{ .tool_name = SEND_FILE_TOOL, .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", SEND_FILE_TOOL, call);
                    if (paths) |p| {
                        const said = try std.fmt.allocPrint(a, "Sent {d} file(s) to the user.", .{p.len});
                        const kept = try json.from(a, .{ .files = p });
                        try s.toolResultKept(tool_id, said, kept);
                        try s.ui.sayFmt("  ⎿  {s}", .{said});
                        try json.put(a, &call, "tool_response", kept);
                        try s.hook("PostToolUse", SEND_FILE_TOOL, call);
                    } else {
                        try s.toolResult(tool_id, why.text, true);
                        try s.ui.sayFmt("  ⎿  Error: {s}", .{why.text});
                        try json.put(a, &call, "error", .{ .string = why.text });
                        try s.hook("PostToolUseFailure", SEND_FILE_TOOL, call);
                    }
                },
                .background => |b| {
                    const kept_arena = s.arena.allocator();
                    const id = try taskId(kept_arena, s.io, "b", 8);
                    var input = try json.from(a, .{ .command = b.command, .run_in_background = true });
                    if (b.description) |d| try json.put(a, &input, "description", .{ .string = d });
                    try s.assistant(message_id, .{ .type = "tool_use", .id = tool_id, .name = "Bash", .input = input }, usage);
                    try s.ui.sayFmt("⏺ Bash({s})", .{b.command});
                    var call = try json.from(a, .{ .tool_name = "Bash", .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", "Bash", call);
                    const said = try std.fmt.allocPrint(a, "Command running in background with ID: {s}. Output is being written to: {s}", .{ id, try s.outputFile(a, id) });
                    const kept = try json.from(a, .{ .stdout = "", .stderr = "", .interrupted = false, .isImage = false, .backgroundTaskId = id });
                    try s.toolResultKept(tool_id, said, kept);
                    try s.ui.sayFmt("  ⎿  Running in the background ({s})", .{id});
                    try json.put(a, &call, "tool_response", kept);
                    try s.hook("PostToolUse", "Bash", call);
                    const left: Left = .{ .id = id, .tool_id = try kept_arena.dupe(u8, tool_id), .what = .{ .shell = .{
                        .command = try kept_arena.dupe(u8, b.command),
                        .output = try kept_arena.dupe(u8, b.output),
                        .description = if (b.description) |d| try kept_arena.dupe(u8, d) else null,
                    } } };
                    try s.leave(left);
                    try started.append(a, left);
                },
                .subagent => |x| {
                    const kept_arena = s.arena.allocator();
                    const id = try taskId(kept_arena, s.io, "a", 16);
                    var input = try json.from(a, .{ .description = x.description, .prompt = x.prompt, .subagent_type = x.kind });
                    if (x.background) try json.put(a, &input, "run_in_background", .{ .bool = true });
                    try s.assistant(message_id, .{ .type = "tool_use", .id = tool_id, .name = AGENT, .input = input }, usage);
                    try s.ui.sayFmt("⏺ " ++ AGENT ++ "({s})", .{x.description});
                    var call = try json.from(a, .{ .tool_name = AGENT, .tool_input = input, .tool_use_id = tool_id });
                    try s.hook("PreToolUse", AGENT, call);
                    var said: []const u8 = x.result;
                    var kept: Value = undefined;
                    if (x.background) {
                        said = try std.fmt.allocPrint(a, "Async agent launched successfully.\nagentId: {s} (This is an internal ID for your use, do not mention it to user.)\nThe agent is working in the background. You will be notified automatically when it completes.", .{id});
                        kept = try json.from(a, .{ .isAsync = true, .status = "async_launched", .agentId = id, .description = x.description, .prompt = x.prompt });
                    } else {
                        // Its turn waits for it: the call is open while it works.
                        try s.runSubagent(id, x, usage);
                        kept = try json.from(a, .{
                            .status = "completed",
                            .prompt = x.prompt,
                            .agentId = id,
                            .content = .{.{ .type = "text", .text = x.result }},
                            .totalDurationMs = @as(i64, 4000),
                            .totalTokens = usage.total(),
                            .totalToolUseCount = @as(i64, 0),
                            .usage = try usageJson(a, usage),
                        });
                    }
                    try s.toolResultKept(tool_id, said, kept);
                    if (x.background) {
                        try s.ui.sayFmt("  ⎿  Running in the background ({s})", .{id});
                    } else try s.ui.say("  ⎿  Done");
                    try json.put(a, &call, "tool_response", kept);
                    try s.hook("PostToolUse", AGENT, call);
                    if (x.background) {
                        const left: Left = .{ .id = id, .tool_id = try kept_arena.dupe(u8, tool_id), .what = .{ .agent = .{
                            .description = try kept_arena.dupe(u8, x.description),
                            .kind = try kept_arena.dupe(u8, x.kind),
                            .prompt = try kept_arena.dupe(u8, x.prompt),
                            .result = try kept_arena.dupe(u8, x.result),
                            .background = true,
                        } } };
                        try s.leave(left);
                        try started.append(a, left);
                    }
                },
                .plan_mode => |on| s.ui.setPlan(on),
                .limit => |l| {
                    const limit = limit: {
                        const t = s.transcriptLock();
                        defer s.transcriptUnlock();
                        break :limit limits.Claude.of(t.model);
                    };
                    const home = s.home orelse continue;
                    if (try limits.step(a, s.io, home, limit.who, l, util.nowMs())) |resets_at| {
                        const resets = try localTime(a, resets_at) orelse "";
                        const text = try std.fmt.allocPrint(a, "You've hit your {s} limit · resets {s}", .{ limit.name, resets });
                        {
                            const t = s.transcriptLock();
                            defer s.transcriptUnlock();
                            try t.limitError(text, limit.kind, resets_at, util.nowMs());
                        }
                        try s.ui.sayFmt("⎿  {s}", .{text});
                        ended = .{ .failed = "rate_limit" };
                        break :steps;
                    }
                },
                .fail => |m| {
                    {
                        const t = s.transcriptLock();
                        defer s.transcriptUnlock();
                        try t.apiError(m, util.nowMs());
                    }
                    try s.ui.sayFmt("⎿  API Error: {s}", .{m});
                    ended = .{ .failed = m };
                    break :steps;
                },
            }
        }
        s.tokens = usage;
        s.cost += costOf(usage);
        {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            try t.cost(s.cost);
        }
        switch (ended) {
            .done => try s.hook("Stop", null, .{ .stop_hook_active = false, .last_assistant_message = last_text }),
            .failed => |m| try s.hook("StopFailure", null, .{ .@"error" = m }),
            .interrupted, .refused => {
                const said: []const u8 = if (ended == .refused)
                    "[Request interrupted by user for tool use]"
                else
                    "[Request interrupted by user]";
                {
                    const t = s.transcriptLock();
                    defer s.transcriptUnlock();
                    try t.user(said, util.nowMs());
                }
                try s.ui.say("  ⎿  Interrupted · What should Claude do instead?");
            },
        }
        try s.reportStatus();
        s.ui.setBusy(false);
        try s.status(s.restStatus(), null);
        if (started.items.len > 0) {
            const kept = try s.arena.allocator().dupe(Left, started.items);
            const thread = std.Thread.spawn(.{}, endAll, .{ s, kept }) catch return;
            s.threads_mutex.lockUncancelable(s.io);
            defer s.threads_mutex.unlock(s.io);
            try s.ending.append(s.gpa, thread);
        }
    }

    /// A command that ran: its result and the hook after it.
    fn ranCommand(s: *Session, a: Allocator, tool_id: []const u8, call: *Value, output: []const u8) Allocator.Error!void {
        try s.toolResult(tool_id, output, false);
        var lines: Lines = .{ .rest = output };
        try s.ui.sayFmt("  ⎿  {s}", .{lines.next() orelse ""});
        try json.put(a, call, "tool_response", try json.from(a, .{ .stdout = output, .stderr = "", .interrupted = false }));
        try s.hook("PostToolUse", "Bash", call.*);
    }

    fn failedCommand(s: *Session, a: Allocator, tool_id: []const u8, call: *Value, why: []const u8) Allocator.Error!void {
        const said = try std.fmt.allocPrint(a, "Exit code 1\n{s}", .{why});
        try s.toolResult(tool_id, said, true);
        try s.ui.sayFmt("  ⎿  Error: {s}", .{why});
        try json.put(a, call, "error", .{ .string = said });
        try s.hook("PostToolUseFailure", "Bash", call.*);
    }

    fn leave(s: *Session, left: Left) Allocator.Error!void {
        s.left_mutex.lockUncancelable(s.io);
        defer s.left_mutex.unlock(s.io);
        try s.left.append(s.arena.allocator(), left);
    }

    fn endAll(s: *Session, started: []const Left) void {
        for (started) |left| {
            s.sleep(scenario.backgroundTime());
            s.endLeft(left) catch {};
        }
    }

    /// Claude Code's state once a turn has ended: busy while subagents run on in the background, "shell" while only
    /// commands do (which Gasho shows as idle; sessions.rs), else idle.
    pub fn restStatus(s: *Session) []const u8 {
        s.left_mutex.lockUncancelable(s.io);
        defer s.left_mutex.unlock(s.io);
        for (s.left.items) |l| if (l.what == .agent) return "busy";
        return if (s.left.items.len == 0) "idle" else "shell";
    }

    /// Puts the sample files `names` (scenario::SAMPLES) where Claude sends them from, and gives their paths.
    fn putSamples(s: *Session, a: Allocator, names: []const []const u8, why: *Why) error{ Failed, OutOfMemory }![]const []const u8 {
        const dir = s.files orelse return why.fail(a, "the mock has no folder for its files", .{});
        fs.makeDirs(s.io, dir, 0o777) catch |e| return why.fail(a, "{s}: {s}", .{ dir, try why_mod.osError(a, e) });
        const out = try a.alloc([]const u8, names.len);
        for (names, out) |name, *to| {
            const bytes = scenario.sample(name) orelse return why.fail(a, "no sample file {s}", .{name});
            const file = try mock.join(a, dir, name);
            const had = fs.readFile(a, s.io, file) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                else => null,
            };
            if (had == null or !std.mem.eql(u8, had.?, bytes)) fs.write(s.io, file, bytes, .{ .mode = 0o666 }) catch |e|
                return why.fail(a, "{s}: {s}", .{ file, try why_mod.osError(a, e) });
            to.* = file;
        }
        return out;
    }

    /// The file a command in the background writes its output to, as Claude Code tells Claude.
    fn outputFile(s: *Session, a: Allocator, id: []const u8) Allocator.Error![]const u8 {
        const t = s.transcriptLock();
        defer s.transcriptUnlock();
        return std.fmt.allocPrint(a, "{s}/tasks/{s}.output", .{ stem(t.file), id });
    }

    /// Writes the conversation of the subagent `agent_id`, a piece at a time: it is given its prompt, works, and
    /// answers its result, which the SubagentStop hooks are told. `usage` is what each of its replies counts.
    fn runSubagent(s: *Session, agent_id: []const u8, x: scenario.Subagent, usage: Usage) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const pace = scenario.pace();
        const three: Io.Duration = .fromNanoseconds(pace.nanoseconds * 3);
        var side = side: {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            break :side try t.sidechain(a, agent_id);
        };
        try side.user(x.prompt, util.nowMs());
        const message_id = try messageId(a, s.io, 12);
        s.sleep(three);
        try side.assistantText(message_id, try std.fmt.allocPrint(a, "{s}を始めます。", .{x.description}), usage, util.nowMs());
        s.sleep(three);
        try side.assistantText(message_id, x.result, usage, util.nowMs());
        try s.hook("SubagentStop", null, .{
            .stop_hook_active = false,
            .agent_id = agent_id,
            .agent_type = x.kind,
            .agent_transcript_path = side.file,
            .last_assistant_message = x.result,
        });
    }

    /// Ends work that a turn left running in the background, as Claude Code does: its notice comes to Claude as a
    /// message (the subagent's conversation ends first), and Claude answers it.
    fn endLeft(s: *Session, left: Left) Allocator.Error!void {
        s.turn.lockUncancelable(s.io);
        defer s.turn.unlock(s.io);
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        try s.status("busy", null);
        s.ui.setBusy(true);
        const usage: Usage = .{ .input = 40, .output = 30, .cache_read = 12_000, .cache_creation = 0 };
        var title: []const u8 = undefined;
        var notice: []const u8 = undefined;
        switch (left.what) {
            .shell => |background| {
                title = background.title();
                notice = try std.fmt.allocPrint(a, "<task-notification>\n<task-id>{s}</task-id>\n<tool-use-id>{s}</tool-use-id>\n<output-file>{s}</output-file>\n<status>completed</status>\n<summary>Background command \"{s}\" completed (exit code 0)</summary>\n</task-notification>", .{ left.id, left.tool_id, try s.outputFile(a, left.id), title });
            },
            .agent => |subagent| {
                try s.runSubagent(left.id, subagent, usage);
                title = subagent.description;
                notice = try std.fmt.allocPrint(a, "<task-notification>\n<task-id>{s}</task-id>\n<tool-use-id>{s}</tool-use-id>\n<status>completed</status>\n<summary>Agent \"{s}\" completed</summary>\n<result>{s}</result>\n</task-notification>", .{ left.id, left.tool_id, title, subagent.result });
            },
        }
        {
            s.left_mutex.lockUncancelable(s.io);
            defer s.left_mutex.unlock(s.io);
            var i: usize = 0;
            while (i < s.left.items.len) {
                if (std.mem.eql(u8, s.left.items[i].id, left.id)) _ = s.left.orderedRemove(i) else i += 1;
            }
        }
        {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            try t.notice(notice, util.nowMs());
        }
        try s.ui.sayFmt("  ⎿  {s}: done", .{title});
        try s.hook("UserPromptSubmit", null, .{ .prompt = notice });
        s.sleep(scenario.pace());
        const text = try scenario.endedText(a, title);
        try s.ui.sayFmt("⏺ {s}", .{text});
        const message_id = try messageId(a, s.io, 12);
        {
            const t = s.transcriptLock();
            defer s.transcriptUnlock();
            try t.assistantText(message_id, text, usage, util.nowMs());
        }
        try s.hook("Stop", null, .{ .stop_hook_active = false, .last_assistant_message = text });
        s.ui.setBusy(false);
        try s.status(s.restStatus(), null);
    }

    /// Asks the person (`asked`, for the call of `tool`): the dialog on the screen and the PermissionRequest hooks,
    /// whichever answers first. A hook that says nothing leaves the dialog to the keys.
    fn ask(s: *Session, asked: Asked, tool: []const u8, call: Value) Allocator.Error!Answer {
        const a = s.arena.allocator();
        const slot = try a.create(Slot);
        slot.* = .{ .io = s.io };
        try s.status("waiting", "permission prompt");
        // The dialog outlives the turn's step, so what it shows is kept.
        const kept: Asked = switch (asked) {
            .command => |c| .{ .command = try a.dupe(u8, c) },
            .plan => |p| .{ .plan = try a.dupe(u8, p) },
            .question => |q| .{ .question = q },
        };
        s.ui.setDialog(.{ .asked = kept, .slot = slot });
        {
            var scratch: std.heap.ArenaAllocator = .init(s.gpa);
            defer scratch.deinit();
            const t = scratch.allocator();
            var more: Value = .{ .object = try call.object.clone(t) };
            if (asked == .command) {
                try json.put(t, &more, "permission_suggestions", try json.from(t, .{.{
                    .type = "addRules",
                    .rules = .{.{ .toolName = "Bash", .ruleContent = "touch:*" }},
                    .behavior = "allow",
                    .destination = "localSettings",
                }}));
            }
            const threads = try s.startHooks("PermissionRequest", tool, more, slot);
            s.threads_mutex.lockUncancelable(s.io);
            defer s.threads_mutex.unlock(s.io);
            try s.hooks.appendSlice(s.gpa, threads);
        }
        const answer = while (true) {
            if (slot.take()) |x| break x;
            if (s.cancel.load(.seq_cst)) break STOP;
            s.sleep(.fromMilliseconds(5));
        };
        s.ui.setDialog(null);
        try s.status("busy", null);
        return answer;
    }

    /// Handles a key; true to end.
    pub fn onKey(s: *Session, queue: *Queue, key: Key) Allocator.Error!bool {
        const a = s.arena.allocator();
        s.ui.lock();
        if (s.ui.tui.dialog) |*d| {
            const count = d.count();
            var answer: ?Answer = null;
            switch (key) {
                .up => d.selected -|= 1,
                .down => d.selected = @min(d.selected + 1, count -| 1),
                .enter => answer = try d.choose(a, d.selected),
                .esc => answer = STOP,
                .text => |t| if (std.fmt.parseInt(usize, t, 10)) |n| {
                    if (n >= 1 and n <= count) answer = try d.choose(a, n - 1);
                } else |_| {},
                else => {},
            }
            if (answer) |x| d.slot.send(x);
            s.ui.unlock();
            s.ui.draw();
            return false;
        }
        const tui = &s.ui.tui;
        switch (key) {
            .text, .paste => |t| tui.input.appendSlice(a, t) catch |e| {
                s.ui.unlock();
                return e;
            },
            .backspace => {
                while (tui.input.pop()) |c| if (c & 0xc0 != 0x80) break;
            },
            .clear_line => tui.input.clearRetainingCapacity(),
            .shift_tab => tui.nextMode(),
            .esc => if (tui.busy) s.cancel.store(true, .seq_cst),
            .enter => {
                const text = a.dupe(u8, mock.trim(tui.input.items)) catch |e| {
                    s.ui.unlock();
                    return e;
                };
                tui.input.clearRetainingCapacity();
                s.ui.unlock();
                s.ui.draw();
                return s.submit(queue, text);
            },
            else => {},
        }
        s.ui.unlock();
        s.ui.draw();
        return false;
    }

    /// What Enter does with the text in the box; true to end.
    pub fn submit(s: *Session, queue: *Queue, text: []const u8) Allocator.Error!bool {
        if (text.len == 0) return false;
        if (text[0] != '/') {
            try queue.push(text);
            return false;
        }
        const command = text[1..];
        var name: []const u8 = command;
        var arg: []const u8 = "";
        var i: usize = 0;
        while (i < command.len) : (i += charLen(command, i)) {
            if (mock.isSpace(charAt(command, i))) {
                name = command[0..i];
                arg = command[i + charLen(command, i) ..];
                break;
            }
        }
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var words: std.ArrayList([]const u8) = .empty;
        var it: scenario.Words = .{ .rest = arg };
        while (it.next()) |w| try words.append(a, w);
        const eq = std.mem.eql;
        const on_off = struct {
            fn f(w: []const u8) bool {
                return std.mem.eql(u8, w, "on") or std.mem.eql(u8, w, "off");
            }
        }.f;
        const trimmed = mock.trim(arg);
        if (runsAScenario(name)) {
            try queue.push(text);
        } else if (eq(u8, name, "exit") or eq(u8, name, "quit")) {
            return true;
        } else if ((eq(u8, name, "rename") or eq(u8, name, "name")) and trimmed.len > 0) {
            {
                const t = s.transcriptLock();
                defer s.transcriptUnlock();
                try t.title(trimmed, util.nowMs());
            }
            {
                s.registry_mutex.lockUncancelable(s.io);
                defer s.registry_mutex.unlock(s.io);
                const kept = s.arena.allocator();
                try json.put(kept, &s.registry.base, "name", .{ .string = try kept.dupe(u8, trimmed) });
                const state = try kept.dupe(u8, Value.asString(s.registry.base.get("status")) orelse "idle");
                try s.registry.set(s.gpa, kept, s.io, state, null);
            }
            try s.ui.sayFmt("  ⎿  Session renamed to: {s}", .{trimmed});
        } else if (eq(u8, name, "plan") and trimmed.len == 0) {
            try s.switchTo(.plan, "plan", "", "Enabled plan mode");
        } else if (eq(u8, name, "goal") and trimmed.len > 0) {
            // The turn that starts on the goal is its message.
            {
                s.goal_mutex.lockUncancelable(s.io);
                defer s.goal_mutex.unlock(s.io);
                s.goal = if (scenario.goalOf(text)) |g| try s.arena.allocator().dupe(u8, g) else null;
            }
            try queue.push(text);
        } else if (eq(u8, name, "effort") and words.items.len == 2 and eq(u8, words.items[0], "ultracode") and on_off(words.items[1])) {
            const on = eq(u8, words.items[1], "on");
            const effort = effort: {
                const t = s.transcriptLock();
                defer s.transcriptUnlock();
                break :effort try a.dupe(u8, t.effort orelse "high");
            };
            const printed = if (on)
                try std.fmt.allocPrint(a, "Ultracode on (this session only): dynamic workflows on every task. Effort stays {s}.", .{effort})
            else
                try std.fmt.allocPrint(a, "Ultracode off. Effort stays {s}.", .{effort});
            try s.switchTo(.{ .ultracode = on }, "effort", try std.fmt.allocPrint(a, "ultracode {s}", .{words.items[1]}), printed);
        } else if (eq(u8, name, "fast") and words.items.len == 1 and on_off(words.items[0])) {
            const on = eq(u8, words.items[0], "on");
            // Claude Code switches a session on a model without fast mode to Opus; the mock keeps its model and refuses,
            // as Claude Code refuses an account without usage credits.
            const refused = on and try withoutFast(a, s.model_name);
            const printed = if (refused)
                "Fast mode unavailable: this session's model has no fast mode"
            else if (on) "Fast mode ON" else "Fast mode OFF";
            try s.switchTo(.{ .fast = if (refused) null else on }, "fast", words.items[0], printed);
            try s.reportStatus();
        } else {
            try s.ui.sayFmt("  ⎿  /{s} はモックでは使えません（AI を呼ばないモックです）", .{name});
        }
        return false;
    }
};

/// The messages waiting for their turns, in order.
pub const Queue = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    ready: Io.Condition = .init,
    items: std.ArrayList([]const u8) = .empty,

    pub fn push(q: *Queue, text: []const u8) Allocator.Error!void {
        q.mutex.lockUncancelable(q.io);
        defer q.mutex.unlock(q.io);
        const copy = try q.gpa.dupe(u8, text);
        errdefer q.gpa.free(copy);
        try q.items.append(q.gpa, copy);
        q.ready.signal(q.io);
    }

    /// The next one, if any; it is the caller's to free.
    pub fn pop(q: *Queue) ?[]const u8 {
        q.mutex.lockUncancelable(q.io);
        defer q.mutex.unlock(q.io);
        return if (q.items.items.len > 0) q.items.orderedRemove(0) else null;
    }

    fn wait(q: *Queue) []const u8 {
        q.mutex.lockUncancelable(q.io);
        defer q.mutex.unlock(q.io);
        while (q.items.items.len == 0) q.ready.waitUncancelable(q.io, &q.mutex);
        return q.items.orderedRemove(0);
    }

    pub fn deinit(q: *Queue) void {
        while (q.pop()) |t| q.gpa.free(t);
        q.items.deinit(q.gpa);
    }
};

/// The turns, one after another.
fn work(s: *Session, queue: *Queue) void {
    while (true) {
        const prompt = queue.wait();
        defer queue.gpa.free(prompt);
        s.runTurn(prompt) catch {};
    }
}

/// "12/25 21:42", on the clock of the machine (orchestration/limits.rs).
fn localTime(a: Allocator, ms: i64) Allocator.Error!?[]const u8 {
    const secs: std.c.time_t = @intCast(@divFloor(ms, 1000));
    var tm: Tm = undefined;
    if (localtime_r(&secs, &tm) == null) return null;
    return try std.fmt.allocPrint(a, "{d}/{d} {d}:{d:0>2}", .{ tm.mon + 1, tm.mday, tm.hour, @as(u32, @intCast(tm.min)) });
}

const Tm = extern struct {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: ?[*:0]const u8,
};

extern "c" fn localtime_r(timep: *const std.c.time_t, result: *Tm) ?*Tm;

fn interactive(gpa: Allocator, io: Io, dir: []const u8, args: Args, why: *Why) !void {
    var start_arena: std.heap.ArenaAllocator = .init(gpa);
    defer start_arena.deinit();
    const a = start_arena.allocator();
    const cwd: []const u8 = std.process.currentPathAlloc(io, a) catch "/";
    const model, const model_name = try modelOf(a, args.model);
    var lines: []const []const u8 = &.{};
    var session_id: []const u8 = undefined;
    var file: []const u8 = undefined;
    if (args.resume_id) |id| {
        const from = try findTranscript(a, io, dir, id) orelse
            return why.fail(a, "No conversation found with session ID: {s}", .{id});
        lines = try shownLines(a, io, from);
        if (args.fork) {
            session_id = try newUuid(a, io);
            file = try transcriptFile(a, dir, cwd, session_id);
            if (std.fs.path.dirname(file)) |d| fs.makeDirs(io, d, 0o777) catch {};
            Io.Dir.copyFile(.cwd(), from, .cwd(), file, io, .{}) catch |e|
                return why.fail(a, "{s}", .{try why_mod.osError(a, e)});
        } else {
            session_id = id;
            file = from;
        }
    } else {
        session_id = args.session_id orelse try newUuid(a, io);
        file = try transcriptFile(a, dir, cwd, session_id);
    }
    const pid = std.c.getpid();
    const sessions = try mock.join(a, dir, "sessions");
    fs.makeDirs(io, sessions, 0o777) catch |e|
        return why.fail(a, "{s}: {s}", .{ sessions, try why_mod.osError(a, e) });
    const s = try Session.create(gpa, io, .{
        .file = file,
        .registry_file = try std.fmt.allocPrint(a, "{s}/{d}.json", .{ sessions, pid }),
        .session_id = session_id,
        .cwd = cwd,
        .model = model,
        .model_name = model_name,
        .sample_folder = mock.sampleFolder(),
    });
    // Its threads run until the process ends.
    const kept = s.arena.allocator();
    s.registry.base = try json.from(kept, .{
        .pid = pid,
        .sessionId = s.session_id,
        .cwd = s.cwd,
        .startedAt = util.nowMs(),
        .kind = "interactive",
        .entrypoint = "cli",
        .version = VERSION,
    });
    var settings: std.ArrayList(Value) = .empty;
    if (fs.readText(kept, io, try mock.join(a, dir, "settings.json"))) |text| {
        if (json.parse(kept, text)) |v| try settings.append(kept, v) else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
    } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
    if (args.settings) |v| {
        const command = (v.get("statusLine") orelse NULL).get("command");
        if (Value.asString(command)) |c| s.status_line = try kept.dupe(u8, c);
        try settings.append(kept, try json.parse(kept, try json.stringifyAlloc(kept, v)));
    }
    s.settings = settings.items;
    for (lines) |l| {
        if (std.mem.startsWith(u8, l, ">")) s.turns += 1;
        try s.ui.tui.addLine(l);
    }
    const banner = try kept.alloc([]const u8, 4);
    banner[0] = " ▐▛███▜▌   Claude Code v" ++ VERSION;
    banner[1] = try std.fmt.allocPrint(kept, "▝▜█████▛▘  {s} · Claude Max", .{s.model_name});
    banner[2] = try std.fmt.allocPrint(kept, "  ▘▘ ▝▝    {s}", .{try scenario.clip(kept, s.cwd, 36)});
    banner[3] = "           (mock: AI is not called)";
    s.ui.tui.banner = banner;
    if (args.permission_mode) |m| s.ui.tui.permission_mode = try kept.dupe(u8, m);
    s.transcript.effort = try kept.dupe(u8, args.effort orelse "high");
    if (mock.mockHome()) |h| {
        s.control = try controlSocket(kept, h);
        s.files = try mock.join(kept, h, "files");
        s.reactions = try mock.join(kept, h, "reactions");
        s.home = h;
    }
    if (args.screen) |e| s.screen = .{
        .key = try kept.dupe(u8, e.key),
        .socket = try kept.dupe(u8, e.socket),
        .screen = e.screen,
        .orchestration = e.orchestration,
    };

    const raw = Raw.on();
    defer raw.restore();
    const action: std.posix.Sigaction = .{ .handler = .{ .handler = onSignal }, .mask = std.posix.sigemptyset(), .flags = std.posix.SA.RESTART };
    for ([_]std.posix.SIG{ .TERM, .HUP, .INT }) |sig| std.posix.sigaction(sig, &action, null);
    // Bracketed paste, the whole screen.
    Io.File.stdout().writeStreamingAll(io, "\x1b[?2004h\x1b[2J") catch {};
    s.ui.draw();
    try s.status("idle", null);
    try s.reportStatus();

    var queue: Queue = .{ .gpa = gpa, .io = io };
    const worker = try std.Thread.spawn(.{}, work, .{ s, &queue });
    worker.detach();

    var pending: std.ArrayList(u8) = .empty;
    var ticks: u32 = 0;
    var keys_arena: std.heap.ArenaAllocator = .init(gpa);
    while (!ending_process.load(.seq_cst)) {
        var fds = [1]std.posix.pollfd{.{ .fd = 0, .events = std.posix.POLL.IN, .revents = 0 }};
        const ready = std.posix.poll(&fds, 100) catch break;
        if (ready == 0) {
            ticks += 1;
            // Now and then, for a terminal that was resized.
            if (ticks % 20 == 0) s.ui.draw();
            continue;
        }
        var buf: [4096]u8 = undefined;
        const n = std.c.read(0, &buf, buf.len);
        if (n < 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) continue;
        if (n <= 0) break;
        try pending.appendSlice(kept, buf[0..@intCast(n)]);
        _ = keys_arena.reset(.retain_capacity);
        const read = try keysOf(keys_arena.allocator(), pending.items);
        const rest = try keys_arena.allocator().dupe(u8, read.rest);
        pending.clearRetainingCapacity();
        try pending.appendSlice(kept, rest);
        for (read.keys) |key| if (try s.onKey(&queue, key)) ending_process.store(true, .seq_cst);
    }
    {
        s.registry_mutex.lockUncancelable(io);
        defer s.registry_mutex.unlock(io);
        fs.removeQuietly(io, s.registry.file);
    }
    Io.File.stdout().writeStreamingAll(io, "\x1b[?2004l\x1b[?25h\r\n") catch {};
    // A turn may still run: the process ends here, with its threads.
    raw.restore();
    std.process.exit(0);
}

/// Whether a model has no fast mode (Sonnet, Haiku), by its name.
fn withoutFast(a: Allocator, model: []const u8) Allocator.Error!bool {
    const m = try scenario.lower(a, model);
    return std.mem.find(u8, m, "sonnet") != null or std.mem.find(u8, m, "haiku") != null;
}

/// What the screen shows of a conversation opened again: what was said, in short.
fn shownLines(a: Allocator, io: Io, file: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    const text = fs.readText(a, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => "",
    };
    var lines: Lines = .{ .rest = text };
    while (lines.next()) |line| {
        const v = json.parse(a, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const content = (v.get("message") orelse NULL).get("content");
        const kind = Value.asString(v.get("type")) orelse "";
        if (std.mem.eql(u8, kind, "user")) {
            if (Value.asString(content)) |t| {
                try out.append(a, "");
                try out.append(a, try std.fmt.allocPrint(a, "> {s}", .{try scenario.clip(a, t, 200)}));
            }
        } else if (std.mem.eql(u8, kind, "assistant")) {
            for (Value.asArray(content) orelse &.{}) |b| {
                const block = Value.asString(b.get("type")) orelse "";
                if (std.mem.eql(u8, block, "text")) {
                    const said = try std.fmt.allocPrint(a, "⏺ {s}", .{Value.asString(b.get("text")) orelse ""});
                    var parts = std.mem.splitScalar(u8, said, '\n');
                    while (parts.next()) |p| try out.append(a, p);
                } else if (std.mem.eql(u8, block, "tool_use")) {
                    const name = Value.asString(b.get("name")) orelse "Bash";
                    if (std.mem.eql(u8, name, "Bash")) {
                        const c = Value.asString((b.get("input") orelse NULL).get("command")) orelse "";
                        try out.append(a, try std.fmt.allocPrint(a, "⏺ Bash({s})", .{c}));
                    } else try out.append(a, try std.fmt.allocPrint(a, "⏺ {s}", .{name}));
                }
            }
        }
    }
    return out.items;
}

/// The line an idle mock Claude Code started with `--permission-mode` (null: without it) draws under its prompt box, for
/// the tests.
pub fn footerForTests(a: Allocator, permission_mode: ?[]const u8) Allocator.Error![]const u8 {
    const tui: Tui = .{ .arena = a, .permission_mode = permission_mode };
    const lines = try tui.render(a, 50, 50);
    return if (lines.len > 0) lines[lines.len - 1] else "";
}

/// Runs the turn that answers `prompt` in a session `session_id` in `cwd`, with no hooks, whose transcript is
/// `transcript` and whose sample files go in `files` (files/ of the mocks' folder); then the work it left in the
/// background, to its end. For the tests.
pub fn runForTests(gpa: Allocator, io: Io, transcript: []const u8, session_id: []const u8, cwd: []const u8, files: []const u8, prompt: []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const s = try Session.create(gpa, io, .{
        .file = transcript,
        .registry_file = try std.fmt.allocPrint(a, "{s}/{s}.registry.json", .{ std.fs.path.dirname(transcript) orelse ".", session_id }),
        .session_id = session_id,
        .cwd = cwd,
        .model = "claude-opus-5-5",
        .model_name = "Opus 5.5",
        .sample_folder = cwd,
    });
    defer s.destroy();
    s.files = files;
    s.home = std.fs.path.dirname(files);
    try s.runTurn(prompt);
}
