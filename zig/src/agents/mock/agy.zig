// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The mock of Antigravity's CLI (`gasho-daemon mock-agent agy …`, mock_agents/agy.rs): `agy --version`, `agy models`,
//! and `agy acp`, which speaks the Agent Client Protocol on its standard input and output as agy does (codex/acp_rpc.zig,
//! agents/agy.zig). Its conversations are files of its own (scenario.Store) in agy/ of the mocks' folder, which
//! session/load plays back, for every account; it reads nothing of a real agy. Also `agy login --no-browser`,
//! `login --status` and `logout`, for the account of its HOME (login.zig). The same mock stands for Qwen Code
//! (`gasho-daemon mock-agent qwen …`: `qwen --version` and `qwen --acp`), with Qwen Code's configOptions
//! (reasoning_effort, with "none") and its conversations in qwen/.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const File = std.Io.File;
const json = @import("../../base/json.zig");
const util = @import("../../base/util.zig");
const proc = @import("../../base/proc.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const permissions = @import("../../session/permissions.zig");
const mcp = @import("../../visual/mcp.zig");
const mock = @import("mock.zig");
const login_mod = @import("login.zig");
const limits = @import("limits.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const orchestration = @import("orchestration.zig");
const Value = json.Value;
const NULL: Value = .null;
const Conversation = scenario.Conversation;
const Turn = scenario.Turn;
const Store = scenario.Store;
const Switches = scenario.Switches;
const Account = login_mod.Account;
const OutOfMemory = Allocator.Error;

pub const VERSION = "1.5.26";
const MODEL = "gemini-4-mock";
const LEVELS = [_][]const u8{ "low", "medium", "high" };
const Mode = struct { []const u8, []const u8 };
/// agy's modes (configOptions' "mode"), as agy 1.5.32 offers them.
const MODES = [_]Mode{ .{ "default", "Default" }, .{ "accept-edits", "Accept Edits" }, .{ "auto", "Auto" }, .{ "plan", "Plan" } };
pub const QWEN_VERSION = "0.30.0";
const QWEN_MODEL = "qwen4-mock";
/// Qwen Code's reasoning_effort, as a model configured with these efforts offers them ("none" turns thinking off).
const QWEN_LEVELS = [_][]const u8{ "none", "low", "high", "xhigh" };
/// Qwen Code's modes, as 0.30.0 offers them.
const QWEN_MODES = [_]Mode{ .{ "plan", "Plan" }, .{ "default", "Default" }, .{ "auto-edit", "Auto Edit" }, .{ "auto", "Auto" }, .{ "yolo", "YOLO" } };

/// The key of the question in agy's form, and of its free answer.
const QUESTION_KEY = "q1";
const OTHER_KEY = "q1_other";

/// Where the mock keeps its conversations.
pub fn storeOf(a: Allocator) OutOfMemory!?Store {
    const h = mock.mockHome() orelse return null;
    return try storeIn(a, try mock.join(a, h, "agy"));
}

pub fn storeIn(a: Allocator, dir: []const u8) OutOfMemory!Store {
    return .{ .dir = try mock.join(a, dir, "sessions") };
}

/// `gasho-daemon mock-agent qwen …`: the mock as Qwen Code.
pub fn qwenMain(gpa: Allocator, io: Io, args: []const []const u8) i32 {
    return qwenFallible(gpa, io, args) catch |e| {
        mock.eprint(io, "{s}\n", .{@errorName(e)});
        return 1;
    };
}

fn qwenFallible(gpa: Allocator, io: Io, args: []const []const u8) !i32 {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const first: []const u8 = if (args.len > 0) args[0] else "";
    if (std.mem.eql(u8, first, "--version") or std.mem.eql(u8, first, "-v")) {
        mock.print(io, "{s}\n", .{QWEN_VERSION});
        return 0;
    }
    if (std.mem.eql(u8, first, "--acp")) {
        const h = mock.mockHome() orelse {
            mock.eprint(io, "the mock of qwen has no folder (GASHO_MOCK_HOME)\n", .{});
            return 1;
        };
        return runStdio(gpa, io, try storeIn(a, try mock.join(a, h, "qwen")), true);
    }
    mock.eprint(io, "the mock of qwen does not know: {s}\n", .{try std.mem.join(a, " ", args)});
    return 2;
}

/// Speaks ACP on the standard input and output until the input closes.
fn runStdio(gpa: Allocator, io: Io, store: Store, qwen: bool) !i32 {
    try speak(gpa, io, File.stdin(), File.stdout(), store, qwen, true);
    return 0;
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
    const eq = std.mem.eql;
    const first: []const u8 = if (args.len > 0) args[0] else "";
    const second: []const u8 = if (args.len > 1) args[1] else "";
    if (eq(u8, first, "--version") or eq(u8, first, "-v")) {
        mock.print(io, "agy {s} (mock)\n", .{VERSION});
        return 0;
    }
    if (eq(u8, first, "models")) {
        mock.print(io, "{s}\n", .{MODEL});
        return 0;
    }
    const status = eq(u8, first, "login") and eq(u8, second, "--status");
    if (status or (eq(u8, first, "usage") and eq(u8, second, "--json"))) {
        const account = try current(a, io) orelse return noFolder(io);
        const said = if (status) try loginStatus(a, io, account) else try usage(a, io, account, util.nowMs());
        if (said.code == 0) {
            mock.print(io, "{s}\n", .{said.text});
        } else mock.eprint(io, "{s}\n", .{said.text});
        return said.code;
    }
    if (eq(u8, first, "login")) {
        const account = try current(a, io) orelse return noFolder(io);
        var in_buf: [4096]u8 = undefined;
        var reader = File.stdin().readerStreaming(io, &in_buf);
        var out_buf: [1024]u8 = undefined;
        var writer = File.stdout().writerStreaming(io, &out_buf);
        return login(a, io, account, &reader.interface, &writer.interface);
    }
    if (eq(u8, first, "logout")) {
        const account = try current(a, io) orelse return noFolder(io);
        var why: Why = .{};
        account.logOut(a, io, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => {
                mock.eprint(io, "Error: failed to remove saved credentials: {s}\n", .{why.text});
                return 1;
            },
        };
        mock.print(io, "Signed out.\n", .{});
        return 0;
    }
    if (eq(u8, first, "acp")) {
        const store = try storeOf(a) orelse {
            mock.eprint(io, "the mock of agy has no folder (GASHO_MOCK_HOME)\n", .{});
            return 1;
        };
        return runStdio(gpa, io, store, false);
    }
    mock.eprint(io, "the mock of agy does not know: {s}\n", .{try std.mem.join(a, " ", args)});
    return 2;
}

/// The account of the mock's HOME (login.zig): one of the mocks' accounts, else "home" (agy-home/ in the mocks'
/// folder). A real ~/.gemini is never read nor written.
fn current(a: Allocator, io: Io) OutOfMemory!?Account {
    return Account.current(a, io, .agy);
}

fn noFolder(io: Io) i32 {
    mock.eprint(io, "the mock of agy has no folder (GASHO_MOCK_HOME)\n", .{});
    return 1;
}

pub const Said = struct { text: []const u8, code: i32 };

/// What `agy login --status` says, with its exit code: 1 when not signed in.
pub fn loginStatus(a: Allocator, io: Io, account: Account) OutOfMemory!Said {
    if (try account.identity(a, io)) |me| return .{ .text = try std.fmt.allocPrint(a, "Signed in as {s} (Google OAuth).", .{me.email}), .code = 0 };
    return .{ .text = "Error: not signed in; run 'agy login' to sign in", .code = 1 };
}

const Bucket = struct { window: []const u8, used: u64, resets: ?i64 };

fn bucket(a: Allocator, b: Bucket) OutOfMemory!Value {
    var v = try json.from(a, .{ .window = b.window, .remaining_fraction = 1.0 - @as(f64, @floatFromInt(b.used)) / 100.0 });
    if (b.resets) |ms| {
        var buf: [32]u8 = undefined;
        const at = util.isoTime(&buf, @divTrunc(ms, 1000) * 1000);
        try json.put(a, &v, "reset_time", .{ .string = try std.mem.replaceOwned(u8, a, at, ".000Z", "Z") });
    }
    return v;
}

/// `agy usage --json`, as agy's: the 5 hours' and the week's limits of two groups of models, the shares remaining made
/// up from the account's number. The mock's model is in the first group; the second one's limits have no reset time, as
/// agy tells those nothing has been used of. Not logged in: an error, and 1.
pub fn usage(a: Allocator, io: Io, account: Account, now: i64) OutOfMemory!Said {
    const me = try account.identity(a, io) orelse return .{
        .text = "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.",
        .code = 1,
    };
    const five, const week = me.used();
    const marked = if (mock.mockHome()) |h| try limits.used(a, io, h, limits.AGY, now) else null;
    const HOUR: i64 = 3_600_000;
    const weekly = try bucket(a, .{ .window = "weekly", .used = week, .resets = now + 43 * HOUR });
    const hours = if (marked) |m|
        try bucket(a, .{ .window = "5h", .used = m.percent, .resets = m.resets_at })
    else
        try bucket(a, .{ .window = "5h", .used = five, .resets = now + 2 * HOUR });
    const other_weekly = try bucket(a, .{ .window = "weekly", .used = 0, .resets = null });
    const other_hours = try bucket(a, .{ .window = "5h", .used = 0, .resets = null });
    const out = try json.from(a, .{
        .status = "SUCCESS",
        .command = .{ .name = "usage", .data = .{ .groups = .{
            .{
                .name = "Gemini Models",
                .description = "Models within this group: Gemini 4 (mock)",
                .buckets = .{ weekly, hours },
            },
            .{
                .name = "Claude and GPT models",
                .description = "Models within this group: Claude (mock)",
                .buckets = .{ other_weekly, other_hours },
            },
        } } },
    });
    return .{ .text = try json.stringifyAlloc(a, out), .code = 0 };
}

/// `agy login [--no-browser]` on its terminal, as agy's: the URL to open, then the code its page shows. A wrong one
/// (shorter than a page's) ends the login, as agy does not ask again.
pub fn login(a: Allocator, io: Io, account: Account, input: *Io.Reader, out: *Io.Writer) OutOfMemory!i32 {
    out.print("Open this URL in a browser to sign in with Google:\n\n  {s}\n\nPaste the authorization code (or full callback URL) and press Enter:\n", .{try login_mod.loginPage(a, .agy)}) catch {};
    out.flush() catch {};
    const code = try loginSaid(a, io, account, input, out);
    out.flush() catch {};
    return code;
}

fn loginSaid(a: Allocator, io: Io, account: Account, input: *Io.Reader, out: *Io.Writer) OutOfMemory!i32 {
    const line = input.takeDelimiter('\n') catch null;
    if (line == null or !std.unicode.utf8ValidateSlice(line.?)) {
        out.writeAll("Error: login cancelled: no authorization code was entered\n") catch {};
        return 1;
    }
    if (!login_mod.codeTaken(line.?)) {
        out.writeAll("Error: token exchange failed: oauth2: \"invalid_grant\" \"Bad Request\"\n") catch {};
        return 1;
    }
    var why: Why = .{};
    const me = account.logIn(a, io, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => {
            out.print("Error: {s}\n", .{why.text}) catch {};
            return 1;
        },
    };
    out.print("Signed in as {s} (Google OAuth).\n", .{me.email}) catch {};
    return 0;
}

// ---- ACP ----

/// What a prompt that runs is told: go on, stop (session/cancel), or stop because another prompt came.
const Run = enum(u8) { run, cancelled, overtaken };

const Session = struct {
    model: []const u8,
    level: []const u8,
    /// Its mode: "default" each time the conversation opens, as agy's (not kept with it).
    mode: []const u8,
    /// The goal /goal gave it last, while the agent runs.
    goal: ?[]const u8 = null,
    running: ?*std.atomic.Value(Run) = null,
    /// What gasho-daemon gave it for the screen tools (mcpServers of session/new, load, resume), when it did.
    screen: ?screen.ScreenEnv = null,
};

const Slot = struct {
    done: Io.Event = .unset,
    /// The result as JSON text, in the agent's gpa.
    text: ?[]u8 = null,
};

const Refusal = struct { code: i64, message: []const u8 };
const Answer = union(enum) { ok: Value, err: Refusal };

/// A prompt whose turn is to run.
const Prompt = struct {
    id_text: []const u8,
    session: []const u8,
    prompt: []const u8,
    run: *std.atomic.Value(Run),
};

const Agent = struct {
    gpa: Allocator,
    io: Io,
    /// What lives as long as the agent.
    arena: std.heap.ArenaAllocator,
    out: File,
    out_mutex: Io.Mutex = .init,
    waiting_mutex: Io.Mutex = .init,
    waiting: std.StringHashMapUnmanaged(*Slot) = .empty,
    next: std.atomic.Value(u64) = .init(1),
    sessions_mutex: Io.Mutex = .init,
    sessions: std.array_hash_map.String(Session) = .empty,
    store: Store,
    writing: Io.Mutex = .init,
    /// It stands for Qwen Code.
    qwen: bool,
    group: Io.Group = .init,
    /// The tasks running apart (a prompt's turn, the commands said after session/new).
    busy: std.atomic.Value(u32) = .init(0),

    fn send(g: *Agent, a: Allocator, v: Value) OutOfMemory!void {
        const text = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, v)});
        g.out_mutex.lockUncancelable(g.io);
        defer g.out_mutex.unlock(g.io);
        g.out.writeStreamingAll(g.io, text) catch {};
    }

    /// Qwen Code 0.30.0 says why a turn failed in `details` only, but for a quota used up.
    fn errorValue(g: *Agent, a: Allocator, e: Refusal) OutOfMemory!Value {
        if (!g.qwen or e.code != -32603) return json.from(a, .{ .code = e.code, .message = e.message });
        const told: []const u8 = if (std.mem.eql(u8, e.message, limits.QWEN_TEXT)) e.message else "Internal error";
        return json.from(a, .{ .code = e.code, .message = told, .data = .{ .details = e.message } });
    }

    fn reply(g: *Agent, a: Allocator, id: Value, answer: Answer) OutOfMemory!void {
        try g.send(a, switch (answer) {
            .ok => |result| try json.from(a, .{ .jsonrpc = "2.0", .id = id, .result = result }),
            .err => |e| try json.from(a, .{ .jsonrpc = "2.0", .id = id, .@"error" = try g.errorValue(a, e) }),
        });
    }

    fn update(g: *Agent, a: Allocator, session: []const u8, what: anytype) OutOfMemory!void {
        try g.send(a, try json.from(a, .{
            .jsonrpc = "2.0",
            .method = "session/update",
            .params = .{ .sessionId = session, .update = try json.from(a, what) },
        }));
    }

    /// Asks the client, and gives its result in `a`.
    fn ask(g: *Agent, a: Allocator, method: []const u8, params: Value) !?Value {
        const io = g.io;
        const id = try std.fmt.allocPrint(a, "{d}", .{g.next.fetchAdd(1, .seq_cst)});
        var slot: Slot = .{};
        {
            g.waiting_mutex.lockUncancelable(io);
            defer g.waiting_mutex.unlock(io);
            try g.waiting.put(g.gpa, id, &slot);
        }
        defer {
            g.waiting_mutex.lockUncancelable(io);
            _ = g.waiting.remove(id);
            g.waiting_mutex.unlock(io);
            if (slot.text) |t| g.gpa.free(t);
        }
        try g.send(a, try json.from(a, .{ .jsonrpc = "2.0", .id = id, .method = method, .params = params }));
        try slot.done.wait(io);
        const text = slot.text orelse return null;
        return json.parse(a, try a.dupe(u8, text)) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => null,
        };
    }

    fn answered(g: *Agent, a: Allocator, id: Value, result: Value) OutOfMemory!void {
        const key = switch (id) {
            .string => |s| s,
            else => try json.stringifyAlloc(a, id),
        };
        const text = try g.gpa.dupe(u8, try json.stringifyAlloc(a, result));
        g.waiting_mutex.lockUncancelable(g.io);
        defer g.waiting_mutex.unlock(g.io);
        if (g.waiting.fetchRemove(key)) |kv| {
            kv.value.text = text;
            kv.value.done.set(g.io);
        } else g.gpa.free(text);
    }

    fn model(g: *const Agent) []const u8 {
        return if (g.qwen) QWEN_MODEL else MODEL;
    }

    fn modes(g: *const Agent) []const Mode {
        return if (g.qwen) &QWEN_MODES else &MODES;
    }

    fn defaultLevel(g: *const Agent) []const u8 {
        return if (g.qwen) "high" else "medium";
    }

    fn configOptions(g: *Agent, a: Allocator, session: []const u8) OutOfMemory!Value {
        var model_now: []const u8 = g.model();
        var level: []const u8 = g.defaultLevel();
        var mode: []const u8 = "default";
        {
            g.sessions_mutex.lockUncancelable(g.io);
            defer g.sessions_mutex.unlock(g.io);
            if (g.sessions.get(session)) |s| {
                model_now = s.model;
                level = s.level;
                mode = s.mode;
            }
        }
        var mode_options: json.Array = .empty;
        for (g.modes()) |m| try mode_options.append(a, try json.from(a, .{ .value = m[0], .name = m[1] }));
        const modes_value: Value = .{ .array = mode_options };
        var levels: json.Array = .empty;
        if (g.qwen) {
            for (QWEN_LEVELS) |l| try levels.append(a, try json.from(a, .{
                .value = l,
                .name = @as([]const u8, if (std.mem.eql(u8, l, "none")) "Thinking off" else l),
            }));
            return json.from(a, .{
                .{ .id = "mode", .name = "Mode", .category = "mode", .type = "select", .currentValue = mode, .options = modes_value },
                .{ .id = "model", .name = "Model", .category = "model", .type = "select", .currentValue = model_now, .options = .{.{ .value = QWEN_MODEL, .name = "Qwen4 (mock)" }} },
                .{ .id = "reasoning_effort", .name = "Reasoning effort", .category = "thought_level", .type = "select", .currentValue = level, .options = Value{ .array = levels } },
            });
        }
        for (LEVELS) |l| {
            const name = try a.dupe(u8, l);
            name[0] = std.ascii.toUpper(name[0]);
            try levels.append(a, try json.from(a, .{ .value = l, .name = name }));
        }
        return json.from(a, .{
            .{ .id = "model", .name = "Model", .category = "model", .type = "select", .currentValue = model_now, .options = .{.{ .value = MODEL, .name = "Gemini 4 (mock)" }} },
            .{ .id = "mode", .name = "Mode", .category = "mode", .type = "select", .currentValue = mode, .options = modes_value },
            .{ .id = "thought_level", .name = "Thinking Level", .category = "thought_level", .type = "select", .currentValue = level, .options = Value{ .array = levels } },
        });
    }

    /// Opens the conversation `c` with the params of session/new, load or resume (`params`).
    fn open(g: *Agent, c: *const Conversation, params: Value) OutOfMemory!void {
        g.sessions_mutex.lockUncancelable(g.io);
        defer g.sessions_mutex.unlock(g.io);
        const kept = g.arena.allocator();
        var session: Session = .{
            .model = try kept.dupe(u8, c.model orelse g.model()),
            .level = try kept.dupe(u8, c.effort orelse g.defaultLevel()),
            .mode = "default",
        };
        if (screen.ofAcp(params)) |env| session.screen = .{
            .key = try kept.dupe(u8, env.key),
            .socket = try kept.dupe(u8, env.socket),
            .screen = env.screen,
            .orchestration = env.orchestration,
        };
        try g.sessions.put(kept, try kept.dupe(u8, c.id), session);
    }

    /// What is switched on in the session.
    fn switches(g: *Agent, session: []const u8) Switches {
        g.sessions_mutex.lockUncancelable(g.io);
        defer g.sessions_mutex.unlock(g.io);
        const s = g.sessions.get(session) orelse return .{};
        return .{
            .plan = std.mem.eql(u8, s.mode, "plan"),
            .goal = s.goal,
            .orchestration = if (s.screen) |e| e.orchestration else false,
        };
    }

    fn commands(g: *Agent, session: []const u8) Io.Cancelable!void {
        defer _ = g.busy.fetchSub(1, .seq_cst);
        try g.io.sleep(.fromMilliseconds(20), .awake);
        var arena: std.heap.ArenaAllocator = .init(g.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const what = commandsUpdate(a, scenario.all()) catch return;
        g.update(a, session, what) catch {};
    }

    fn saveStore(g: *Agent, a: Allocator, c: Conversation, why: *Why) OutOfMemory!bool {
        g.store.save(a, g.io, c, why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return false,
        };
        return true;
    }

    fn saveTurn(g: *Agent, session: []const u8, turn: *const Turn) OutOfMemory!void {
        var arena: std.heap.ArenaAllocator = .init(g.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        g.writing.lockUncancelable(g.io);
        defer g.writing.unlock(g.io);
        var c = try g.store.load(a, g.io, session) orelse return;
        for (c.turns.items) |*t| {
            if (std.mem.eql(u8, t.id, turn.id)) {
                t.* = turn.*;
                break;
            }
        } else try c.turns.append(a, turn.*);
        c.updated_ms = util.nowMs();
        if (c.name == null) c.name = try scenario.clip(a, turn.prompt, 40);
        var why: Why = .{};
        _ = try g.saveStore(a, c, &why);
    }

    /// Handles a request; a prompt's turn runs apart.
    fn request(g: *Agent, a: Allocator, id: Value, method: []const u8, params: Value) !void {
        const str = struct {
            fn f(v: Value, k: []const u8) ?[]const u8 {
                return Value.asString(v.get(k));
            }
        }.f;
        const eq = struct {
            fn f(x: []const u8, y: []const u8) bool {
                return std.mem.eql(u8, x, y);
            }
        }.f;
        const no_session_id: Answer = .{ .err = .{ .code = -32602, .message = "no sessionId" } };
        const no_such_session: Answer = .{ .err = .{ .code = -32002, .message = "no such session" } };
        const io = g.io;
        if (eq(method, "initialize")) {
            const info = if (g.qwen)
                try json.from(a, .{ .name = "qwen-code-mock", .title = "Qwen Code (mock)", .version = QWEN_VERSION })
            else
                try json.from(a, .{ .name = "agy-mock", .title = "Antigravity (mock)", .version = VERSION });
            return g.reply(a, id, .{ .ok = try json.from(a, .{
                .protocolVersion = @as(i64, 1),
                .agentCapabilities = .{
                    .loadSession = true,
                    .sessionCapabilities = .{ .@"resume" = json.empty_object, .list = json.empty_object },
                    .promptCapabilities = .{ .image = true, .embeddedContext = false },
                },
                .authMethods = .{},
                .agentInfo = info,
            }) });
        }
        if (eq(method, "session/new")) {
            const c: Conversation = .new(try permissions.randomUuid(a, io), str(params, "cwd") orelse "/", util.nowMs());
            var why: Why = .{};
            if (!try g.saveStore(a, c, &why)) return g.reply(a, id, .{ .err = .{ .code = -32603, .message = why.text } });
            try g.open(&c, params);
            const kept = try g.arena.allocator().dupe(u8, c.id);
            try g.reply(a, id, .{ .ok = try json.from(a, .{ .sessionId = c.id, .configOptions = try g.configOptions(a, c.id) }) });
            // After the answer, as agy says it.
            _ = g.busy.fetchAdd(1, .seq_cst);
            g.group.concurrent(io, commands, .{ g, kept }) catch {
                _ = g.busy.fetchSub(1, .seq_cst);
            };
            return;
        }
        if (eq(method, "session/resume") or eq(method, "session/load")) {
            const session = str(params, "sessionId") orelse return g.reply(a, id, no_session_id);
            const load = eq(method, "session/load");
            const c = try g.store.load(a, io, session) orelse c: {
                if (load) return g.reply(a, id, .{ .err = .{ .code = -32002, .message = try std.fmt.allocPrint(a, "Session not found: {s}", .{session}) } });
                // gasho-daemon has the conversation, the mock lost it: it goes on with an empty one.
                const c: Conversation = .new(session, str(params, "cwd") orelse "/", util.nowMs());
                var why: Why = .{};
                if (!try g.saveStore(a, c, &why)) return g.reply(a, id, .{ .err = .{ .code = -32603, .message = why.text } });
                break :c c;
            };
            try g.open(&c, params);
            if (load) try g.replay(a, &c);
            return g.reply(a, id, .{ .ok = try json.from(a, .{ .configOptions = try g.configOptions(a, session) }) });
        }
        if (eq(method, "session/set_config_option")) {
            const session = str(params, "sessionId") orelse return g.reply(a, id, no_session_id);
            const value = str(params, "value") orelse "";
            const option = str(params, "configId") orelse "";
            var model_now: []const u8 = undefined;
            var level: []const u8 = undefined;
            {
                g.sessions_mutex.lockUncancelable(io);
                const s = g.sessions.getPtr(session) orelse {
                    g.sessions_mutex.unlock(io);
                    return g.reply(a, id, no_such_session);
                };
                var ok = true;
                const kept = g.arena.allocator();
                if (eq(option, "model")) {
                    s.model = try kept.dupe(u8, value);
                } else if (eq(option, "thought_level") or eq(option, "reasoning_effort")) {
                    s.level = try kept.dupe(u8, value);
                } else if (eq(option, "mode")) {
                    for (g.modes()) |m| {
                        if (eq(m[0], value)) {
                            s.mode = m[0];
                            break;
                        }
                    } else ok = false;
                } else ok = false;
                model_now = s.model;
                level = s.level;
                g.sessions_mutex.unlock(io);
                if (!ok) return g.reply(a, id, .{ .err = .{ .code = -32602, .message = "no such option" } });
            }
            {
                g.writing.lockUncancelable(io);
                defer g.writing.unlock(io);
                if (try g.store.load(a, io, session)) |loaded| {
                    var c = loaded;
                    c.model = model_now;
                    c.effort = level;
                    var why: Why = .{};
                    _ = try g.saveStore(a, c, &why);
                }
            }
            return g.reply(a, id, .{ .ok = try json.from(a, .{ .configOptions = try g.configOptions(a, session) }) });
        }
        if (eq(method, "session/list")) {
            const cwd = str(params, "cwd");
            var list: json.Array = .empty;
            for (try g.store.all(a, io)) |c| {
                if (cwd != null and !eq(c.cwd, cwd.?)) continue;
                var buf: [32]u8 = undefined;
                try list.append(a, try json.from(a, .{
                    .sessionId = c.id,
                    .cwd = c.cwd,
                    .title = c.name orelse try c.preview(a),
                    .updatedAt = try a.dupe(u8, util.isoTime(&buf, c.updated_ms)),
                }));
            }
            return g.reply(a, id, .{ .ok = try json.from(a, .{ .sessions = Value{ .array = list } }) });
        }
        if (eq(method, "session/close")) {
            if (str(params, "sessionId")) |session| {
                g.sessions_mutex.lockUncancelable(io);
                defer g.sessions_mutex.unlock(io);
                _ = g.sessions.swapRemove(session);
            }
            return g.reply(a, id, .{ .ok = json.empty_object });
        }
        if (eq(method, "session/prompt")) {
            const session = str(params, "sessionId") orelse return g.reply(a, id, no_session_id);
            var texts: std.ArrayList([]const u8) = .empty;
            for (Value.asArray(params.get("prompt")) orelse &.{}) |b| if (str(b, "text")) |t| try texts.append(a, t);
            const kept = g.arena.allocator();
            const flag = try kept.create(std.atomic.Value(Run));
            flag.* = .init(.run);
            {
                g.sessions_mutex.lockUncancelable(io);
                defer g.sessions_mutex.unlock(io);
                const s = g.sessions.getPtr(session) orelse null;
                if (s) |sess| {
                    // The first block is what the person wrote: what gasho-daemon tells with it comes after.
                    if (texts.items.len > 0) if (scenario.goalOf(texts.items[0])) |goal| {
                        sess.goal = try kept.dupe(u8, goal);
                    };
                    if (sess.running) |before| before.store(.overtaken, .seq_cst);
                    sess.running = flag;
                } else {
                    return g.reply(a, id, no_such_session);
                }
            }
            const prompt: Prompt = .{
                .id_text = try kept.dupe(u8, try json.stringifyAlloc(a, id)),
                .session = try kept.dupe(u8, session),
                .prompt = try kept.dupe(u8, try std.mem.join(a, "\n", texts.items)),
                .run = flag,
            };
            _ = g.busy.fetchAdd(1, .seq_cst);
            g.group.concurrent(io, runPrompt, .{ g, prompt }) catch {
                _ = g.busy.fetchSub(1, .seq_cst);
            };
            return;
        }
        return g.reply(a, id, .{ .err = .{ .code = -32601, .message = "Method not found" } });
    }

    fn replay(g: *Agent, a: Allocator, c: *const Conversation) OutOfMemory!void {
        for (c.turns.items) |t| {
            try g.update(a, c.id, .{ .sessionUpdate = "user_message_chunk", .content = .{ .type = "text", .text = t.prompt } });
            for (t.events.items) |e| switch (e) {
                .text => |x| try g.update(a, c.id, .{ .sessionUpdate = "agent_message_chunk", .content = .{ .type = "text", .text = x.text } }),
                .command => |x| {
                    try g.update(a, c.id, try toolCall(a, x.id, x.command, "pending"));
                    try g.update(a, c.id, try toolDone(a, x.id, x.command, x.output, std.mem.eql(u8, x.status, "completed")));
                },
                .tool => |x| {
                    try g.update(a, c.id, try mcpCall(a, x.id, x.name, x.input, null));
                    var done = try mcpCall(a, x.id, x.name, x.input, x.output);
                    if (x.failed) try json.put(a, &done, "status", .{ .string = "failed" });
                    try g.update(a, c.id, done);
                },
                .question => |x| {
                    var call = try questionCall(a, x.id, x.question);
                    try g.update(a, c.id, call);
                    const said = try std.fmt.allocPrint(a, "「{s}」→「{s}」", .{ x.question.question, x.answer orelse "答えませんでした" });
                    try questionDone(a, &call, said);
                    try g.update(a, c.id, call);
                },
            };
            if (t.@"error") |e| try g.update(a, c.id, .{
                .sessionUpdate = "agent_message_chunk",
                .content = .{ .type = "text", .text = try std.fmt.allocPrint(a, "（エラーで止まりました：{s}）", .{e}) },
            });
        }
    }

    fn runPrompt(g: *Agent, prompt: Prompt) Io.Cancelable!void {
        defer _ = g.busy.fetchSub(1, .seq_cst);
        var arena: std.heap.ArenaAllocator = .init(g.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const answer = g.run(a, prompt) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return,
        };
        {
            g.sessions_mutex.lockUncancelable(g.io);
            defer g.sessions_mutex.unlock(g.io);
            if (g.sessions.getPtr(prompt.session)) |s| {
                if (s.running == prompt.run) s.running = null;
            }
        }
        const id = json.parse(a, prompt.id_text) catch return;
        g.reply(a, id, answer) catch {};
    }

    const TurnState = struct {
        g: *Agent,
        a: Allocator,
        session: []const u8,
        turn: Turn,

        fn nextId(w: *TurnState) OutOfMemory![]const u8 {
            return std.fmt.allocPrint(w.a, "{s}-{d}", .{ w.turn.id, w.turn.events.items.len });
        }

        /// A text that ends the turn's work.
        fn declined(w: *TurnState, text: []const u8) OutOfMemory!void {
            const id = try w.nextId();
            try w.g.update(w.a, w.session, .{ .sessionUpdate = "agent_message_chunk", .content = .{ .type = "text", .text = text } });
            try w.turn.events.append(w.a, .{ .text = .{ .id = id, .text = text } });
        }
    };

    fn cwdOf(g: *Agent, a: Allocator, session: []const u8) OutOfMemory![]const u8 {
        return if (try g.store.load(a, g.io, session)) |c| c.cwd else "";
    }

    fn permissionOptions(a: Allocator, session: []const u8, call: Value) OutOfMemory!Value {
        return json.from(a, .{
            .sessionId = session,
            .toolCall = call,
            .options = .{
                .{ .optionId = "allow", .name = "Allow", .kind = "allow_once" },
                .{ .optionId = "deny", .name = "Deny", .kind = "reject_once" },
            },
        });
    }

    fn allowedBy(answer: ?Value) bool {
        const outcome = (answer orelse return false).get("outcome") orelse return false;
        return std.mem.eql(u8, Value.asString(outcome.get("optionId")) orelse "", "allow");
    }

    /// A prompt's turn; its answer is the prompt's result.
    fn run(g: *Agent, a: Allocator, p: Prompt) !Answer {
        const io = g.io;
        const session = p.session;
        const n = if (try g.store.load(a, io, session)) |c| c.turns.items.len else 0;
        const reply_to = try scenario.replyTo(a, p.prompt, null, n, .antigravity);
        const usage_now = reply_to.usage;
        const uuid = try permissions.randomUuid(a, io);
        var w: TurnState = .{ .g = g, .a = a, .session = session, .turn = .{
            .id = try std.fmt.allocPrint(a, "turn-{s}", .{uuid[0..8]}),
            .prompt = p.prompt,
            .outcome = .inProgress,
            .usage = usage_now,
            .started_ms = util.nowMs(),
        } };
        try g.saveTurn(session, &w.turn);
        if (n == 0) try g.update(a, session, .{ .sessionUpdate = "session_info_update", .title = try scenario.clip(a, p.prompt, 40) });
        const pace = scenario.pace();
        var failure: ?[]const u8 = null;
        var answer: ?[]const u8 = null;
        var giving: orchestration.Giving = .init(a);
        steps: for (reply_to.steps) |step| {
            try scenario.timerSleep(io, pace);
            if (p.run.load(.seq_cst) != .run) break;
            const id = try w.nextId();
            switch (step) {
                .text => |raw| {
                    const told = try giving.told(a, try scenario.answered(a, raw, answer));
                    const text = try g.switches(session).told(a, told);
                    for (try scenario.pieces(a, text)) |piece| {
                        try g.update(a, session, .{ .sessionUpdate = "agent_message_chunk", .content = .{ .type = "text", .text = piece } });
                        try scenario.timerSleep(io, .fromNanoseconds(@divTrunc(pace.nanoseconds, 3)));
                    }
                    try w.turn.events.append(a, .{ .text = .{ .id = id, .text = text } });
                },
                .command => |x| {
                    try g.update(a, session, try toolCall(a, id, x.command, "pending"));
                    var allowed = true;
                    if (x.ask) {
                        const call = try toolCall(a, id, x.command, "pending");
                        const given = try g.ask(a, "session/request_permission", try permissionOptions(a, session, call));
                        allowed = allowedBy(given);
                    }
                    const shown: []const u8 = if (allowed) x.output else "";
                    try g.update(a, session, try toolDone(a, id, x.command, shown, allowed));
                    try w.turn.events.append(a, .{ .command = .{ .id = id, .command = x.command, .output = shown, .status = if (allowed) "completed" else "failed" } });
                    if (!allowed) {
                        try w.declined(scenario.DECLINED_TEXT);
                        break;
                    }
                },
                .wait => |x| {
                    // Run as any command: gasho-daemon reads what the session waits for from the command itself
                    // (daemon/awaiting.rs), as agy gives its commands no id of the conversation.
                    const command = try scenario.waitCommand(a, x.waits_for, x.then);
                    const output = try scenario.waitOutput(a, session, x.waits_for, x.then);
                    try g.update(a, session, try toolCall(a, id, command, "pending"));
                    try g.update(a, session, try toolDone(a, id, command, output, true));
                    try w.turn.events.append(a, .{ .command = .{ .id = id, .command = command, .output = output, .status = "completed" } });
                },
                .question => |q| {
                    var call = try questionCall(a, id, q);
                    try g.update(a, session, call);
                    const replied = try g.ask(a, "elicitation/create", try questionForm(a, session, id, q));
                    // agy ends ask_question with nothing in its result (antigravity.rs records the answer in it).
                    try questionDone(a, &call, null);
                    try g.update(a, session, call);
                    const given: ?[]const u8 = if (replied) |r| try answerOf(a, r, q) else null;
                    try w.turn.events.append(a, .{ .question = .{ .id = id, .question = q, .answer = given } });
                    answer = given orelse {
                        try w.declined(scenario.UNANSWERED_TEXT);
                        break;
                    };
                },
                // Only Claude Code's and Codex's scenarios (scenario.zig): Antigravity's agy shows none of these.
                .plan, .send_file, .background, .subagent, .automation, .older_page_error => {},
                .image => |rel| {
                    var why: Why = .{};
                    scenario.writeImage(a, io, try g.cwdOf(a, session), rel, &why) catch |e| if (e == error.OutOfMemory) return error.OutOfMemory;
                },
                .tool => |x| {
                    try g.update(a, session, try mcpCall(a, id, x.name, x.input, null));
                    try g.update(a, session, try mcpCall(a, id, x.name, x.input, x.output));
                    try w.turn.events.append(a, .{ .tool = .{ .id = id, .name = x.name, .input = x.input, .output = x.output } });
                },
                .call => |x| {
                    const input = try giving.input(x.tool, x.input);
                    const refused = screen.refusedText(x.tool);
                    const env = env: {
                        g.sessions_mutex.lockUncancelable(io);
                        defer g.sessions_mutex.unlock(io);
                        const s = g.sessions.get(session) orelse break :env null;
                        break :env s.screen;
                    };
                    if (env == null or !env.?.has(x.tool)) {
                        // agy has no such tool: the session was not given it.
                        try w.declined(try screen.noToolsText(a, io, x.tool, mock.mockHome()));
                        break;
                    }
                    const call = try screenCall(a, id, x.tool, input, null);
                    try g.update(a, session, call);
                    // agy asks for every call of a tool of an MCP server: gasho-daemon allows those of Gasho's
                    // (antigravity.rs, gasho_tool_allowed), and the person is asked by gasho-daemon's own question.
                    if (!allowedBy(try g.ask(a, "session/request_permission", try permissionOptions(a, session, call)))) {
                        const said = "The user denied this tool call.";
                        var done = try screenCall(a, id, x.tool, input, said);
                        try json.put(a, &done, "status", .{ .string = "failed" });
                        try g.update(a, session, done);
                        try w.turn.events.append(a, .{ .tool = .{ .id = id, .name = x.tool, .input = input, .output = said, .failed = true } });
                        try w.declined(refused);
                        break;
                    }
                    const called = try screen.call(a, io, env, x.tool, input) orelse break :steps;
                    try giving.heard(x.tool, called);
                    const text = try called.text(a);
                    var done = try screenCall(a, id, x.tool, input, text);
                    if (called.isError()) try json.put(a, &done, "status", .{ .string = "failed" });
                    try g.update(a, session, done);
                    try w.turn.events.append(a, .{ .tool = .{ .id = id, .name = x.tool, .input = input, .output = text, .failed = called.isError() } });
                    if (called.isError() and !x.may_refuse) {
                        try w.declined(refused);
                        break;
                    }
                },
                .plan_mode => |on| {
                    const mode: []const u8 = if (on) "plan" else "default";
                    {
                        g.sessions_mutex.lockUncancelable(io);
                        defer g.sessions_mutex.unlock(io);
                        if (g.sessions.getPtr(session)) |s| s.mode = mode;
                    }
                    try g.update(a, session, .{ .sessionUpdate = "current_mode_update", .currentModeId = mode });
                },
                .limit => |l| {
                    // The mocks' folder: the store is <home>/agy/sessions (storeIn).
                    const home: ?[]const u8 = if (std.fs.path.dirname(g.store.dir)) |d| std.fs.path.dirname(d) else null;
                    const who: []const u8 = if (g.qwen) limits.QWEN else limits.AGY;
                    if (home) |h| if (try limits.step(a, io, h, who, l, util.nowMs()) != null) {
                        if (g.qwen) {
                            failure = limits.QWEN_TEXT;
                            break;
                        }
                        try w.declined(try limits.agyText(a, limits.RESETS_MS));
                        break;
                    };
                },
                .fail => |m| {
                    failure = m;
                    break;
                },
            }
            try g.saveTurn(session, &w.turn);
        }
        const context = if (try g.store.load(a, io, session)) |c| c.context() else 0;
        try g.update(a, session, .{ .sessionUpdate = "usage_update", .used = @max(context, usage_now.total()), .size = scenario.CONTEXT_WINDOW });
        w.turn.completed_ms = util.nowMs();
        const state = p.run.load(.seq_cst);
        w.turn.outcome = if (failure != null) .failed else if (state == .cancelled) .interrupted else .completed;
        w.turn.@"error" = failure;
        try g.saveTurn(session, &w.turn);
        if (failure) |m| return .{ .err = .{ .code = -32603, .message = m } };
        const reason: []const u8 = if (state == .cancelled) "cancelled" else "end_turn";
        return .{ .ok = try json.from(a, .{
            .stopReason = reason,
            .usage = .{
                .inputTokens = usage_now.input,
                .outputTokens = usage_now.output,
                .cachedReadTokens = usage_now.cache_read,
                .totalTokens = usage_now.total(),
            },
        }) };
    }

    fn line(g: *Agent, a: Allocator, text: []const u8) !void {
        const v = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return,
        };
        const method = Value.asString(v.get("method"));
        const params = v.get("params") orelse NULL;
        if (v.get("id")) |id| {
            if (method) |m| return g.request(a, id, m, params);
            return g.answered(a, id, v.get("result") orelse NULL);
        }
        if (method) |m| if (std.mem.eql(u8, m, "session/cancel")) {
            const session = Value.asString(params.get("sessionId")) orelse return;
            g.sessions_mutex.lockUncancelable(g.io);
            defer g.sessions_mutex.unlock(g.io);
            if (g.sessions.get(session)) |s| if (s.running) |running| running.store(.cancelled, .seq_cst);
        };
    }
};

/// Speaks ACP on `input` and `output` until `input` ends.
pub fn serve(gpa: Allocator, io: Io, input: File, output: File, store: Store, qwen: bool) !void {
    return speak(gpa, io, input, output, store, qwen, false);
}

fn speak(gpa: Allocator, io: Io, input: File, output: File, store: Store, qwen: bool, ends_process: bool) !void {
    var agent: Agent = .{ .gpa = gpa, .io = io, .arena = .init(gpa), .out = output, .store = store, .qwen = qwen };
    defer agent.arena.deinit();
    defer agent.waiting.deinit(gpa);
    // The input closed: agy ends then, also with a prompt still running.
    defer agent.group.cancel(io);
    var lines: proc.LineReader = undefined;
    lines.init(gpa, io, input);
    defer lines.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    while (true) {
        const text = lines.next() catch break orelse break;
        _ = arena.reset(.retain_capacity);
        const a = arena.allocator();
        try agent.line(a, try a.dupe(u8, text));
    }
    // What runs has 500 ms to end; the process then ends with it still running (a cancel would be lost in a write
    // that fails quietly, and the turn would run to its end).
    var waited: u32 = 0;
    while (agent.busy.load(.seq_cst) > 0 and waited < 100) : (waited += 1) io.sleep(.fromMilliseconds(5), .awake) catch break;
    if (ends_process) std.process.exit(0);
}

/// A call of a screen tool, as mcpCall, with what agy puts in the rawInput of a call of an MCP server's tool (seen in
/// the spike of 4rtofl/Gasho.Epic#782): the server's name (ServerName), which gasho-daemon allows without asking, and
/// the tool's (ToolName).
fn screenCall(a: Allocator, id: []const u8, tool: []const u8, input: Value, output: ?[]const u8) OutOfMemory!Value {
    var raw: Value = if (input == .object) .{ .object = try input.object.clone(a) } else json.empty_object;
    try json.put(a, &raw, "ServerName", .{ .string = mcp.SERVER_NAME });
    try json.put(a, &raw, "ToolName", .{ .string = tool });
    var call = try mcpCall(a, id, tool, input, output);
    try json.put(a, &call, "rawInput", raw);
    return call;
}

/// A call of a tool of Gasho's MCP server, pending until it has `output`. It is named as agy's binary names MCP tools
/// (mcp_<server>_<tool>), with the tool's name as its title. agy 1.6.2 gives what a tool was given within what its own
/// tool for MCP was: only g2_check's is written so here, as gasho-daemon reads it (antigravity::checked_card).
pub fn mcpCall(a: Allocator, id: []const u8, tool: []const u8, input: Value, output: ?[]const u8) OutOfMemory!Value {
    const raw = if (std.mem.eql(u8, tool, mcp.G2_CHECK))
        try json.from(a, .{ .ServerName = mcp.SERVER_NAME, .ToolName = tool, .Arguments = input })
    else
        input;
    var call = try json.from(a, .{
        .sessionUpdate = @as([]const u8, if (output != null) "tool_call_update" else "tool_call"),
        .toolCallId = id,
        .name = try std.fmt.allocPrint(a, "mcp_{s}_{s}", .{ mcp.SERVER_NAME, tool }),
        .title = tool,
        .kind = "other",
        .status = @as([]const u8, if (output != null) "completed" else "pending"),
        .rawInput = raw,
    });
    if (output) |o| try putContent(a, &call, o);
    return call;
}

fn putContent(a: Allocator, call: *Value, text: []const u8) OutOfMemory!void {
    try json.put(a, call, "content", try json.from(a, .{.{ .type = "content", .content = .{ .type = "text", .text = text } }}));
}

/// agy's ask_question, as it calls it (one question, its options' labels), still running.
pub fn questionCall(a: Allocator, id: []const u8, q: scenario.Question) OutOfMemory!Value {
    var labels: json.Array = .empty;
    for (q.options) |o| try labels.append(a, .{ .string = o.label });
    const asked = try json.from(a, .{ .questions = .{.{ .is_multi_select = false, .options = Value{ .array = labels }, .question = q.question }} });
    return json.from(a, .{
        .sessionUpdate = "tool_call",
        .toolCallId = id,
        .name = "ask_question",
        .status = "in_progress",
        .kind = "other",
        .title = "Run ask_question",
        .rawInput = asked,
        .args = asked,
    });
}

/// ask_question ended; agy says nothing in its result, a conversation played back says the answer (`said`).
pub fn questionDone(a: Allocator, call: *Value, said: ?[]const u8) OutOfMemory!void {
    try json.put(a, call, "sessionUpdate", .{ .string = "tool_call_update" });
    try json.put(a, call, "status", .{ .string = "completed" });
    if (said) |t| try putContent(a, call, t);
}

/// What agy asks of the question of its call `call` (elicitation/create): a form, an option's value its number.
fn questionForm(a: Allocator, session: []const u8, call: []const u8, q: scenario.Question) OutOfMemory!Value {
    var one_of: json.Array = .empty;
    for (q.options, 0..) |o, i| try one_of.append(a, try json.from(a, .{ .@"const" = try std.fmt.allocPrint(a, "{d}", .{i + 1}), .title = o.label }));
    var properties = json.empty_object;
    try json.put(a, &properties, QUESTION_KEY, try json.from(a, .{ .type = "string", .title = q.question, .oneOf = Value{ .array = one_of } }));
    try json.put(a, &properties, OTHER_KEY, try json.from(a, .{
        .type = "string",
        .title = "Other",
        .description = try std.fmt.allocPrint(a, "Optional free-form answer to: {s}", .{q.question}),
    }));
    return json.from(a, .{
        .sessionId = session,
        .toolCallId = call,
        .mode = "form",
        .message = "The agent has a question.",
        .requestedSchema = .{ .type = "object", .properties = properties },
    });
}

/// What the reply to the form answers (antigravity.rs, reply_of): the option picked and what was written, joined; null
/// when it was declined or says nothing.
fn answerOf(a: Allocator, reply: Value, q: scenario.Question) OutOfMemory!?[]const u8 {
    if (!std.mem.eql(u8, Value.asString(reply.get("action")) orelse "", "accept")) return null;
    const content = reply.get("content") orelse return null;
    var said: std.ArrayList([]const u8) = .empty;
    if (Value.asString(content.get(QUESTION_KEY))) |v| {
        if (std.mem.findScalar(u8, v, '_') == null) {
            if (std.fmt.parseInt(usize, v, 10)) |n| {
                if (n >= 1 and n <= q.options.len) try said.append(a, q.options[n - 1].label);
            } else |_| {}
        }
    }
    if (Value.asString(content.get(OTHER_KEY))) |v| {
        const t = mock.trim(v);
        if (t.len > 0) try said.append(a, t);
    }
    return if (said.items.len > 0) try std.mem.join(a, "、", said.items) else null;
}

pub fn toolCall(a: Allocator, id: []const u8, command: []const u8, status: []const u8) OutOfMemory!Value {
    return json.from(a, .{
        .sessionUpdate = "tool_call",
        .toolCallId = id,
        .name = "run_command",
        .title = command,
        .kind = "execute",
        .status = status,
        .rawInput = .{ .CommandLine = command },
    });
}

fn toolDone(a: Allocator, id: []const u8, command: []const u8, output: []const u8, ok: bool) OutOfMemory!Value {
    const text = if (ok) try std.fmt.allocPrint(a, "Command exited with code 0.\n{s}", .{output}) else "The user denied this command.";
    return json.from(a, .{
        .sessionUpdate = "tool_call_update",
        .toolCallId = id,
        .name = "run_command",
        .title = command,
        .kind = "execute",
        .status = @as([]const u8, if (ok) "completed" else "failed"),
        .rawInput = .{ .CommandLine = command },
        .content = .{.{ .type = "content", .content = .{ .type = "text", .text = mock.trimEnd(text) } }},
        .rawOutput = .{ .exit_code = @as(i64, if (ok) 0 else 1) },
    });
}

/// The commands "/" offers: agy's help, then the scenarios that Antigravity offers, named as "/" lists them.
pub fn commandsUpdate(a: Allocator, scenarios: scenario.Scenarios) OutOfMemory!Value {
    var list: json.Array = .empty;
    try list.append(a, try json.from(a, .{ .name = "help", .description = "Show help (mock)" }));
    for (try scenarios.offered(a, .antigravity)) |s| {
        try list.append(a, try json.from(a, .{ .name = try s.command(a), .description = try s.listed(a) }));
    }
    return json.from(a, .{ .sessionUpdate = "available_commands_update", .availableCommands = Value{ .array = list } });
}
