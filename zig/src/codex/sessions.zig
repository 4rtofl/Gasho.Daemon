// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sessions of Codex that Gasho started (codex_sessions.rs). Each is a thread of Codex's own app-server, which runs
//! apart from gasho-daemon: gasho-daemon connects to it, keeps the ids of its threads in codex-threads.json (in the
//! same form as the TypeScript version), and loads them again each time it connects, so a turn goes on while
//! gasho-daemon restarts. Each thread runs with an account of Codex, and each account in use has an app-server of its
//! own, with its connection and its usage limits (4rtofl/Gasho.Epic#499).
//!
//! What a function gives back is in the arena passed to it. The lock is never held while something is waited for, nor
//! while a callback of the VTable is called. Work in the background runs in the group given to `create`, which must be
//! canceled or awaited before `destroy`. The caller's calls must have returned by then too.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const clone = @import("../base/clone.zig").clone;
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const p = @import("../proto/protocol.zig");
const int = @import("../proto/int.zig");
const map = @import("map.zig");
const rpc_mod = @import("rpc.zig");
const limits = @import("limits.zig");
const tokens = @import("tokens.zig");
const server_mod = @import("server.zig");
const state = @import("sessions_thread.zig");
const kept = @import("sessions_kept.zig");
const cards_of = @import("../visual/cards.zig");
const simplify = @import("../visual/simplify.zig");
const launched = @import("../session/launched.zig");
const input_words = @import("../session/input.zig");
const session_args = @import("../session/session_args.zig");
const chat = @import("../session/chat.zig");
const history_mod = @import("../session/history.zig");
const dialogs = @import("../session/dialogs.zig");
const turns_mod = @import("../session/turns.zig");
const managed = @import("../session/managed.zig");
const orchestration_mod = @import("../system/orchestration.zig");

const Value = json.Value;
const Rpc = rpc_mod.Rpc;
const Failure = rpc_mod.Failure;
const Entry = p.TranscriptEntry;
const CommandResult = p.CommandResult;
const Thread = state.Thread;
const Gate = state.Gate;
const ThreadUsage = tokens.ThreadUsage;
const DayTokens = @import("../session/token_days.zig").DayTokens;
const Subtask = orchestration_mod.Subtask;
const Switched = orchestration_mod.Switched;
const Access = orchestration_mod.Access;
const oom = state.oom;
const dupe = state.dupe;

pub const Input = state.Input;
pub const Folder = state.Folder;
pub const Tools = session_args.Tools;
pub const GashoMcp = session_args.GashoMcp;
pub const ScreenKeys = session_args.ScreenKeys;
pub const StartOptions = managed.StartOptions;
pub const CodexServer = server_mod.CodexServer;
pub const commandOf = state.commandOf;
pub const nameLine = state.nameLine;
pub const modelProblem = state.modelProblem;

const TURNS_PAGE: i64 = 100;
const ITEMS_PAGE: i64 = 200;
/// A listing of the threads: how many one page asks for, and how many it reads at most.
const THREADS_PAGE: usize = 50;
const MAX_THREADS_READ: usize = 200;
/// How long the app-server of an account other than the default runs on once no thread runs with it (see stopIdle).
const IDLE_STOP_MS: i64 = if (builtin.is_test) 0 else 5 * 60_000;
/// How long a failure to start or reach the app-server for a folder's past threads keeps them from trying it again.
const LIST_RETRY_AFTER: i64 = 5 * 60_000;
/// JSON-RPC's "method not found", for a request of the app-server that Gasho cannot answer.
const NOT_SUPPORTED: i64 = -32601;
const NO_SESSION = "このセッションは見つかりません。";
const TASK_ENDED = "このタスクは、もう終わっています。";
const NO_STOP_SHELL = "Codex のバックグラウンドのシェルは、Gasho からは止められません。";
/// Why a session with no message yet cannot be forked: Claude Code has no transcript for it, Codex no rollout.
pub const NOTHING_SAID = "このセッションには、まだ会話がありません。最初の発言のあとでフォークしてください。";
/// model/list: the most pages read.
const MODEL_PAGES: usize = 10;
const NOT_WORKING = "作業中ではありません。";
const NOT_CONNECTED = "Codex とつながっていません。";
/// How long a command for the shell or a compaction that Codex took may go without its turn starting before the
/// thread's status is read again.
const UNTOLD_CHECK_MS: i64 = if (builtin.is_test) 300 else 10_000;
/// What is told of a command for the shell or a compaction that Codex may have taken without Gasho knowing.
const MAY_HAVE_RUN = "Codex との接続が切れたため、実行されたかどうか分かりません。もう一度送るかは、会話を見て決めてください。";
/// What a thread whose turn stopped as the app-server started again with another account is told.
pub const STOPPED_BY_SWITCH = "Codex のアカウントを切り替えたため、作業中のターンが止まりました。続けるには、もう一度送ってください。";
/// What a thread whose turn the app-server did not go on with is told, once it is loaded again.
pub const TURN_CUT = "Codex が止まったため、作業中のターンが中断しました。続けるには、もう一度送ってください。";
/// Sets what a thread runs with from its next turn on, without starting one.
const SETTINGS_UPDATE = "thread/settings/update";

/// What the daemon does for these sessions. What is passed is valid during the call only. Called without the lock, so
/// any of them may ask the sessions back.
pub const VTable = struct {
    /// The rule a thread is started with (session_args.codexInstructions), after the person's own, as it is when the
    /// thread starts: it depends on the tools of Gasho's MCP server it is given. In `arena`.
    instructions: *const fn (ctx: *anyopaque, arena: Allocator, tools: Tools) []const u8,
    /// The tools of Gasho's MCP server that a thread started now is given.
    mcpTools: *const fn (ctx: *anyopaque) Tools,
    /// Starts the app-server of an account if it does not run; gives its socket (in `arena`), and whether it was
    /// started then. On error.Failed, `why` says why.
    startServer: *const fn (
        ctx: *anyopaque,
        arena: Allocator,
        account: []const u8,
        why: *Why,
    ) error{ Failed, OutOfMemory, Canceled }!CodexServer,
    /// Stops the app-server that startServer started for an account, in this gasho-daemon or an earlier one.
    stopServer: *const fn (ctx: *anyopaque, account: []const u8) Io.Cancelable!void,
    /// The default account of Codex now. In `arena`.
    defaultAccount: *const fn (ctx: *anyopaque, arena: Allocator) []const u8,
    /// What is known of a folder (in `arena`); null: nothing is changed.
    describe: *const fn (ctx: *anyopaque, arena: Allocator, cwd: []const u8) Io.Cancelable!?Folder,
    changed: *const fn (ctx: *anyopaque) void,
    event: *const fn (ctx: *anyopaque, event: p.HookEvent) void,
    append: *const fn (ctx: *anyopaque, id: []const u8, entries: []const Entry) void,
    /// A turn that the entries just appended began (transcript.turn).
    turn: *const fn (ctx: *anyopaque, id: []const u8, turn: p.TranscriptTurn) void,
    /// A turn that ended as completed, with the agent's last message, to title the turn.
    turnEnded: *const fn (ctx: *anyopaque, id: []const u8, reply: []const u8) void,
    /// A command that a thread's agent began to run (not one typed after "!"), as the agent wrote it.
    command: *const fn (ctx: *anyopaque, id: []const u8, command: []const u8) void,
    /// The models Codex offers changed (see models).
    modelsChanged: *const fn (ctx: *anyopaque) void,
    /// What a thread has used per day, for the home screen's heatmap (TokenDays).
    tokens: *const fn (ctx: *anyopaque, id: []const u8, days: []const DayTokens) void,
    /// What TokenDays has counted for a thread per day (in `arena`): a thread opened again adds to it.
    countedDays: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) []const DayTokens,
};

pub const Options = struct {
    /// Where the threads are kept (codex-threads.json).
    file: []const u8,
    /// gasho-daemon's version, told to the app-server.
    version: []const u8,
    /// Gasho's MCP server (`gasho-daemon mcp`), when the program that runs it is known.
    mcp: ?GashoMcp = null,
    /// The keys of the screen tools: without them, no thread is given the screen tools.
    screen_keys: ?ScreenKeys = null,
    /// The accounts whose app-server an earlier gasho-daemon started: it may run still.
    started_before: []const []const u8 = &.{},
    ctx: *anyopaque,
    vtable: *const VTable,
};

/// A thread just started, and why it does not start with a default of agent.defaults it was given.
pub const ThreadStarted = struct { thread_id: []const u8, warning: ?[]const u8 };

pub const Launch = struct {
    cwd: []const u8,
    name: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    model: ?[]const u8 = null,
    defaults: ?p.AgentDefault = null,
    launched_by: ?p.SessionParent = null,
    chat: bool = false,
    options: StartOptions = .{},
    account: ?[]const u8 = null,
};

/// Whether a folder is a chat's (chat.rs).
pub const ChatFolder = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, cwd: []const u8) bool,
};

pub const Page = struct { entries: []const Entry, start: i64, total: i64, why: ?[]const u8 };

pub const WholeText = struct { id: []const u8, text: []const u8 };

pub const Error = error{ Failed, Canceled };

/// The connection a handler hears; kept until `destroy`.
const Link = struct {
    sessions: *CodexSessions,
    connection: u64,
    connected: std.atomic.Value(bool) = .init(false),
};

const Left = std.ArrayList(launched.Left);

/// What became of the next input to a thread: why Codex did not take it, and what it asked to switch that was not.
const Sent = struct {
    refused: ?[]const u8 = null,
    left: Left = .empty,
};

/// What the app-server answered to an input: turn/start, with the turn it started (if it said one), or a command for
/// the shell or a compaction, whose turn only turn/started tells.
const Started = union(enum) { turn: ?[]const u8, untold };

const Leaving = struct { rpc: ?*Rpc, stopping: ?*Gate, active: usize };

const Ready = struct { id: []const u8, serial: u64, rpc: ?*Rpc = null };

const ConversationRead = union(enum) {
    ok: struct { entries: []const Entry, cards: cards_of.Cards },
    err: Failure,
};

const ItemsRead = union(enum) { ok: []const map.TurnItem, err: Failure };
const ModelsRead = union(enum) { ok: []const map.CodexModel, err: Failure };
const ValuesRead = union(enum) { ok: []const Value, err: []const u8 };
const ConfigRead = union(enum) { ok: Value, err: []const u8 };

fn str(s: []const u8) Value {
    return .{ .string = s };
}

/// An object of the fields of `fields`, in their order, as `json!` writes them (a null stays).
fn obj(a: Allocator, fields: anytype) Value {
    return json.from(a, fields) catch oom();
}

fn put(a: Allocator, o: *Value, key: []const u8, v: Value) void {
    json.put(a, o, key, v) catch oom();
}

fn strAt(v: Value, key: []const u8) ?[]const u8 {
    return Value.asString(v.get(key));
}

fn isFailure(f: Failure, text: []const u8) bool {
    return f == .failed and std.mem.find(u8, f.failed.message, text) != null;
}

fn summaryOf(a: Allocator, text: ?[]const u8) ?[]const u8 {
    return map.eventSummary(a, text) catch oom();
}

fn ioText(a: Allocator, e: anyerror) []const u8 {
    return why_mod.osError(a, e) catch oom();
}

fn arrayAt(v: Value, key: []const u8) []const Value {
    return Value.asArray(v.get(key)) orelse &.{};
}

/// A request of the app-server; what it answers is in `arena`.
fn request(rpc: *Rpc, arena: Allocator, method: []const u8, params: Value) Io.Cancelable!rpc_mod.Answer {
    return rpc.request(arena, method, params) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => error.Canceled,
    };
}

/// The person's config of Codex for a thread in `cwd` (config/read).
fn readConfig(rpc: *Rpc, a: Allocator, cwd: []const u8) Io.Cancelable!ConfigRead {
    return switch (try request(rpc, a, "config/read", obj(a, .{ .cwd = cwd }))) {
        .ok => |v| .{ .ok = v },
        .err => |f| .{ .err = f.message() },
    };
}

/// The models Codex offers (model/list, as its own picker lists them), up to MODEL_PAGES pages.
pub fn listModels(rpc: *Rpc, a: Allocator) Io.Cancelable!ModelsRead {
    return listModelsAfter(rpc, a, null);
}

fn listModelsAfter(rpc: *Rpc, a: Allocator, first: ?*rpc_mod.Pending) Io.Cancelable!ModelsRead {
    var models: std.ArrayList(map.CodexModel) = .empty;
    var cursor: ?[]const u8 = null;
    var pending = first;
    for (0..MODEL_PAGES) |_| {
        const answer = if (pending) |prepared| rpc.take(a, prepared) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
        } else try request(rpc, a, "model/list", obj(a, .{ .cursor = cursor }));
        pending = null;
        const r = switch (answer) {
            .ok => |v| v,
            .err => |f| return .{ .err = f },
        };
        models.appendSlice(a, map.modelsOf(a, r) catch oom()) catch oom();
        cursor = state.nextCursor(r);
        if (cursor == null) break;
    }
    return .{ .ok = models.items };
}

/// Tells the thread `text` as the developer's, which the conversation does not list.
fn tell(rpc: *Rpc, a: Allocator, id: []const u8, text: []const u8) Io.Cancelable!?Failure {
    const content = [_]Value{obj(a, .{ .type = "input_text", .text = text })};
    const told = [_]Value{obj(a, .{ .type = "message", .role = "developer", .content = @as([]const Value, &content) })};
    return switch (try request(rpc, a, "thread/inject_items", obj(a, .{ .threadId = id, .items = @as([]const Value, &told) }))) {
        .ok => null,
        .err => |f| f,
    };
}

/// Tells the thread of 「回答を簡略化」 before a message. Whether Codex took it.
fn tellSimplify(rpc: *Rpc, a: Allocator, id: []const u8) Io.Cancelable!bool {
    const f = try tell(rpc, a, id, simplify.TOLD) orelse return true;
    log("could not tell Codex's thread {s} to simplify its replies {s}", .{ id, f.message() });
    return false;
}

/// What turn/start takes for a message: with the skill it names after "/", when Codex has one by that name for the
/// folder.
fn messageInput(rpc: *Rpc, a: Allocator, cwd: []const u8, input: Input) Io.Cancelable!Value {
    if (map.slashName(input.text)) |name| {
        const cwds = [_][]const u8{cwd};
        switch (try request(rpc, a, "skills/list", obj(a, .{ .cwds = @as([]const []const u8, &cwds) }))) {
            .ok => |listed| {
                if (map.skillPath(listed, name)) |path| {
                    return map.skillInput(a, input.text, input.images, name, path) catch oom();
                }
            },
            .err => |f| log("could not list Codex's skills for {s} {s}", .{ cwd, f.message() }),
        }
    }
    return map.userInput(a, input.text, input.images) catch oom();
}

/// The id of a turn that has not ended.
fn goingOn(turn: Value) ?[]const u8 {
    const status = strAt(turn, "status") orelse return null;
    if (!std.mem.eql(u8, status, "inProgress")) return null;
    return strAt(turn, "id");
}

const TurnRead = union(enum) { ok: ?Value, err: Failure };

/// The thread's last turn, without its items.
fn lastTurn(rpc: *Rpc, a: Allocator, id: []const u8) Io.Cancelable!TurnRead {
    const params = obj(a, .{ .threadId = id, .limit = @as(i64, 1), .sortDirection = "desc", .itemsView = "notLoaded" });
    return switch (try request(rpc, a, "thread/turns/list", params)) {
        .ok => |r| {
            const data = arrayAt(r, "data");
            return .{ .ok = if (data.len > 0) data[0] else null };
        },
        // A thread has no turns to list until its first message: a command for the shell may have run in it.
        .err => |f| if (isFailure(f, "not materialized")) .{ .ok = null } else .{ .err = f },
    };
}

/// The turn going on in a thread, if one is.
fn activeTurn(rpc: *Rpc, a: Allocator, id: []const u8) Io.Cancelable!union(enum) { ok: ?[]const u8, err: Failure } {
    return switch (try lastTurn(rpc, a, id)) {
        .ok => |turn| .{ .ok = if (turn) |t| goingOn(t) else null },
        .err => |f| .{ .err = f },
    };
}

fn hookEvent(id: []const u8, cwd: []const u8, event: []const u8, summary: ?[]const u8, tool: ?[]const u8) p.HookEvent {
    return .{
        .at = util.nowMs(),
        .cwd = cwd,
        .event = event,
        .notification_type = if (std.mem.eql(u8, event, "Notification")) "permission_prompt" else null,
        .session_id = id,
        .summary = summary,
        .tool_name = tool,
    };
}

fn jsonText(a: Allocator, x: anytype) []const u8 {
    const v = p.toJson(a, x) catch oom();
    return json.stringifyAlloc(a, v) catch oom();
}

pub const CodexSessions = struct {
    gpa: Allocator,
    io: Io,
    group: *Io.Group,
    o: Options,
    mutex: Io.Mutex = .init,
    inner: state.Inner = .{},
    /// One write of the file at a time.
    saving: Io.Mutex = .init,
    links: std.ArrayList(*Link) = .empty,

    /// `group` runs the work in the background. What `o` points to is the caller's and outlives the sessions.
    pub fn create(gpa: Allocator, io: Io, group: *Io.Group, o: Options) *CodexSessions {
        const s = gpa.create(CodexSessions) catch oom();
        s.* = .{ .gpa = gpa, .io = io, .group = group, .o = o };
        for (o.started_before) |account| s.inner.server(gpa, account).started_here = true;
        return s;
    }

    /// After the group is canceled or awaited.
    pub fn destroy(s: *CodexSessions) void {
        s.inner.deinit(s.gpa);
        for (s.links.items) |l| s.gpa.destroy(l);
        s.links.deinit(s.gpa);
        s.gpa.destroy(s);
    }

    fn lock(s: *CodexSessions) void {
        s.mutex.lockUncancelable(s.io);
    }

    fn unlock(s: *CodexSessions) void {
        s.mutex.unlock(s.io);
    }

    fn scratch(s: *CodexSessions) std.heap.ArenaAllocator {
        return .init(s.gpa);
    }

    fn spawn(s: *CodexSessions, function: anytype, args: std.meta.ArgsTuple(@TypeOf(function))) bool {
        s.group.concurrent(s.io, function, args) catch |e| {
            log("cannot start work of Codex's sessions {t}", .{e});
            return false;
        };
        return true;
    }

    fn changed(s: *CodexSessions) void {
        s.o.vtable.changed(s.o.ctx);
    }

    fn defaultAccount(s: *CodexSessions, a: Allocator) []const u8 {
        return s.o.vtable.defaultAccount(s.o.ctx, a);
    }

    fn mcpTools(s: *CodexSessions) Tools {
        return s.o.vtable.mcpTools(s.o.ctx);
    }

    /// The inputs still to be typed into the threads: an update waits for them. A hibernated thread's are saved with
    /// it, unless it is coming back and they are about to be sent.
    pub fn waitingInputs(s: *CodexSessions) usize {
        s.lock();
        defer s.unlock();
        var n: usize = 0;
        for (s.inner.threads.values()) |t| {
            if (t.hibernated == null or t.waking) n += t.queue.items.len;
        }
        return n;
    }

    /// For tests: an input waiting to be typed into the thread `id` (made in `cwd` when there is none), as `input`
    /// leaves it while the thread is busy.
    pub fn waitForTests(s: *CodexSessions, id: []const u8, cwd: []const u8, text: []const u8) void {
        var arena = s.scratch();
        defer arena.deinit();
        const account = s.defaultAccount(arena.allocator());
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(id) orelse state.add(&s.inner, s.gpa, id, cwd, null, null, account);
        t.queue.append(s.gpa, state.Queued.create(s.gpa, .{ .text = text, .shell = true })) catch oom();
    }

    /// Reads the threads kept, and connects to go on with them.
    pub fn load(s: *CodexSessions) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const file = s.o.file;
        const text = fs.readFile(a, s.io, file) catch |e| switch (e) {
            error.FileNotFound => return,
            error.Canceled => return error.Canceled,
            else => return log("cannot read {s}; starting without the Codex sessions it kept {s}", .{ file, ioText(a, e) }),
        };
        var diagnostic: json.Diagnostic = undefined;
        const parsed = json.parseWith(a, text, &diagnostic) catch |e| switch (e) {
            error.Syntax => return log("cannot read {s}; starting without the Codex sessions it kept {f}", .{ file, diagnostic }),
            error.OutOfMemory => oom(),
        };
        if (parsed != .array) return log("cannot read {s}; starting without the Codex sessions it kept (not a list)", .{file});
        const DaysOf = struct { id: []const u8, days: []const DayTokens };
        var days: std.ArrayList(DaysOf) = .empty;
        // One kept by a version without accounts ran with the default.
        const default = s.defaultAccount(a);
        var accounts: std.ArrayList([]const u8) = .empty;
        {
            s.lock();
            defer s.unlock();
            for (parsed.array.items) |v| {
                const id = strAt(v, "threadId") orelse continue;
                const cwd = strAt(v, "cwd") orelse continue;
                const at: ?i64 = if (v.get("launchedAt")) |x| int.fromJson(x) else null;
                const account = strAt(v, "account") orelse default;
                const t = state.add(&s.inner, s.gpa, id, cwd, strAt(v, "name"), at, account);
                if (v.get("launchedBy")) |x| {
                    const parent: ?p.SessionParent = p.fromJson(p.SessionParent, a, x) catch |e| switch (e) {
                        error.OutOfMemory => oom(),
                        else => null,
                    };
                    t.setLaunchedBy(s.gpa, parent);
                }
                t.profile = chat.profileOf(strAt(v, "profile"));
                const on = struct {
                    fn on(o: Value, key: []const u8) bool {
                        return Value.asBool(o.get(key)) == true;
                    }
                }.on;
                if (on(v, "simplify")) t.simplify = true;
                if (on(v, "fast")) t.fast = true;
                if (on(v, "plan")) t.plan = true;
                t.auto_name = on(v, "autoName");
                t.tools = .{
                    .visuals = on(v, "visuals"),
                    .steps = on(v, "steps"),
                    .no_screen = on(v, "noScreen"),
                    .table = on(v, "tables"),
                    .g2rusl = on(v, "g2rusl"),
                    .orchestration = on(v, "orchestration"),
                };
                t.orchestration = if (v.get("switched")) |x| kept.switchedFromJson(x) else .{};
                t.setSubtask(s.gpa, if (v.get("subtask")) |x| kept.subtaskFromJson(x) else null);
                if (v.get("hibernated")) |h| {
                    if (h.get("at")) |x| t.hibernated = int.fromJson(x);
                }
                t.was_active = on(v, "turn");
                if (v.get("told")) |x| {
                    for (kept.stringsFromJson(a, x) orelse &.{}) |uuid| _ = state.setAdd(s.gpa, &t.told, uuid);
                }
                // Only a thread with a conversation is hibernated.
                t.materialized = t.hibernated != null;
                if (v.get("inputs")) |x| t.setQueue(s.gpa, kept.inputsFromJson(a, x));
                for (t.queue.items) |q| q.v.recheck = q.v.recheck or q.v.typing_at != null;
                if (v.get("usage")) |x| {
                    if (ThreadUsage.fromJson(s.gpa, x) catch oom()) |usage| {
                        if (t.usage) |*old| old.deinit(s.gpa);
                        t.usage = usage;
                        const of = clone(a, t.usage.?.days(a) catch oom()) catch oom();
                        days.append(a, .{ .id = a.dupe(u8, id) catch oom(), .days = of }) catch oom();
                    }
                }
            }
            for (s.inner.threads.values()) |t| {
                if (!t.needsConnection()) continue;
                const listed = for (accounts.items) |x| {
                    if (std.mem.eql(u8, x, t.account)) break true;
                } else false;
                if (!listed) accounts.append(a, a.dupe(u8, t.account) catch oom()) catch oom();
            }
        }
        std.mem.sort([]const u8, accounts.items, {}, struct {
            fn less(_: void, x: []const u8, y: []const u8) bool {
                return std.mem.lessThan(u8, x, y);
            }
        }.less);
        // Told again: they replace what was recorded, so nothing counts twice.
        for (days.items) |d| s.o.vtable.tokens(s.o.ctx, d.id, d.days);
        for (accounts.items) |account| s.connectInBackground(account);
    }

    pub fn has(s: *CodexSessions, session_id: []const u8) bool {
        s.lock();
        defer s.unlock();
        return s.inner.threads.contains(session_id);
    }

    /// Whether the session is a chat.
    pub fn isChat(s: *CodexSessions, session_id: []const u8) bool {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return false;
        return t.profile != null;
    }

    /// The account of Codex a session runs with.
    pub fn accountOf(s: *CodexSessions, arena: Allocator, session_id: []const u8) ?[]const u8 {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return null;
        return arena.dupe(u8, t.account) catch oom();
    }

    /// The sessions that run with the account `account`.
    pub fn sessionsWithAccount(s: *CodexSessions, arena: Allocator, account: []const u8) []const []const u8 {
        s.lock();
        defer s.unlock();
        var out: std.ArrayList([]const u8) = .empty;
        for (s.inner.threads.values()) |t| {
            if (std.mem.eql(u8, t.account, account)) out.append(arena, arena.dupe(u8, t.id) catch oom()) catch oom();
        }
        return out.items;
    }

    /// The folder of a session of Codex.
    pub fn cwdOf(s: *CodexSessions, arena: Allocator, session_id: []const u8) ?[]const u8 {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return null;
        return arena.dupe(u8, t.cwd) catch oom();
    }

    /// Whether the orchestration tools of the thread answer, or the person has switched them off; null without them.
    pub fn orchestration(s: *CodexSessions, session_id: []const u8) ?bool {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return null;
        return t.orchestrationOn();
    }

    /// The tools of Gasho's MCP server the thread was started with.
    fn toolsOf(s: *CodexSessions, session_id: []const u8) Tools {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return .{};
        return t.tools;
    }

    /// Whether the thread was started with the tables of a reply.
    pub fn hasTables(s: *CodexSessions, session_id: []const u8) bool {
        return s.toolsOf(session_id).table;
    }

    /// Whether the thread was started with the interactive cards of a reply.
    pub fn hasG2rusl(s: *CodexSessions, session_id: []const u8) bool {
        return s.toolsOf(session_id).g2rusl;
    }

    /// Whether the thread was started without the screen tools.
    pub fn hasNoScreen(s: *CodexSessions, session_id: []const u8) bool {
        return s.toolsOf(session_id).no_screen;
    }

    /// Makes `parent` the session that started the threads among `ids`, for good.
    pub fn setParent(s: *CodexSessions, ids: []const []const u8, parent: p.SessionParent) Io.Cancelable!void {
        var any = false;
        {
            s.lock();
            defer s.unlock();
            for (ids) |id| {
                if (s.inner.threads.get(id)) |t| {
                    t.setLaunchedBy(s.gpa, parent);
                    any = true;
                }
            }
        }
        if (any) try s.save();
    }

    fn infoOf(s: *CodexSessions, a: Allocator, t: *const Thread, now: i64) p.SessionInfo {
        var info: p.SessionInfo = .{
            .account = t.account,
            .agent = .codex,
            .agent_effort = t.agent_effort,
            .context = t.context,
            .cwd = t.cwd,
            .fast = t.fast,
            .git_branch = t.folder.git_branch,
            .github = t.folder.github,
            .last_activity_at = t.last_activity_at,
            .launched_by = t.launched_by,
            .managed = true,
            .model = t.model,
            .name = t.name,
            .plan = t.plan,
            .pr_links = &.{},
            .profile = t.profile,
            .rc_mode = .none,
            .repos = t.folder.repos,
            .session_id = t.id,
            .simplify = t.simplify,
            .started_at = t.started_at,
            .status = t.status,
            .title = t.name,
            .worktree = t.folder.worktree,
        };
        if (t.orchestrationOn() == true) info.orchestration = true;
        if (s.inner.servers.get(t.account)) |server| info.codex_limits = server.limits;
        if (t.usage) |u| {
            info.tokens = u.tokens();
            if (u.hours(a, now) catch oom()) |hours| {
                const Hour = @typeInfo(@typeInfo(@TypeOf(info.token_hours)).optional.child).pointer.child;
                const wired = a.alloc(Hour, hours.len) catch oom();
                for (hours, wired) |h, *w| w.* = .{ h.hour, h.usage.wire() };
                info.token_hours = wired;
            }
        }
        if (t.queue.items.len > 0) info.pending_inputs = @intCast(t.queue.items.len);
        if (t.pending.count() > 0) {
            const list = a.alloc(p.PermissionRequestInfo, t.pending.count()) catch oom();
            for (t.pending.values(), list) |r, *o| o.* = r.req.info;
            info.permission_requests = list;
        }
        // Oldest first: a command is listed once its turn has ended, a subagent once it has started.
        if (t.background.count() > 0) {
            const list = a.alloc(p.BackgroundTask, t.background.count()) catch oom();
            for (t.background.values(), list) |x, *o| o.* = x.*;
            std.mem.sort(p.BackgroundTask, list, {}, struct {
                fn less(_: void, x: p.BackgroundTask, y: p.BackgroundTask) bool {
                    const m = std.math.minInt(i64);
                    return (x.started_at orelse m) < (y.started_at orelse m);
                }
            }.less);
            info.background = list;
        }
        if (t.hibernated != null) {
            info.status = .idle;
            info.hibernation = if (t.waking) .resuming else .hibernated;
            info.resume_error = t.resume_error;
        }
        return clone(a, info) catch oom();
    }

    pub fn sessions(s: *CodexSessions, arena: Allocator) []const p.SessionInfo {
        const now = util.nowMs();
        s.lock();
        defer s.unlock();
        const out = arena.alloc(p.SessionInfo, s.inner.threads.count()) catch oom();
        for (s.inner.threads.values(), out) |t, *o| o.* = s.infoOf(arena, t, now);
        return out;
    }

    /// Keeps the connection while a thread is being taken in (see leaveIfUnused).
    fn hold(s: *CodexSessions) void {
        s.lock();
        defer s.unlock();
        s.inner.holds += 1;
    }

    fn release(s: *CodexSessions) void {
        s.lock();
        defer s.unlock();
        s.inner.holds -= 1;
    }

    /// Starts a thread in `l.cwd`: at `effort` and on `model` if given (refused when the thread's model does not offer
    /// the one, or Codex the other), and with the defaults of agent.defaults that Codex offers there. The others are
    /// left out, and the warning says why. A chat has neither Gasho's rule nor the person's sandbox and approvals. It
    /// runs with `account`, else with the default. A subtask has none of the person's defaults.
    pub fn launch(s: *CodexSessions, arena: Allocator, l: Launch, why: *Why) Error!ThreadStarted {
        s.hold();
        defer s.release();
        const a = arena;
        const account = l.account orelse s.defaultAccount(a);
        const rpc = try s.ensure(a, account, why);
        defer rpc.unref();
        const defaults: ?p.AgentDefault = if (l.options.subtask == null) l.defaults else null;
        // A model and an effort level asked for go before the default ones.
        const asked = l.model;
        var model: ?[]const u8 = asked orelse if (defaults) |d| d.model else null;
        var default_effort: ?[]const u8 = null;
        if (l.effort == null) {
            if (defaults) |d| default_effort = d.effort;
        }
        var warning: ?[]const u8 = null;
        var own_effort: ?[]const u8 = null;
        // config/read is read once here; what else the thread starts with from the person's config takes this too.
        const config = try readConfig(rpc, a, l.cwd);
        if (l.effort != null or model != null or default_effort != null) {
            // Codex takes any word and fails the turn on one its model does not have: what it offers is read first.
            const Offer = union(enum) { ok: struct { config: Value, models: []const map.CodexModel }, err: []const u8 };
            const offer: Offer = switch (config) {
                .ok => |c| switch (try listModels(rpc, a)) {
                    .ok => |m| .{ .ok = .{ .config = c, .models = m } },
                    .err => |f| .{ .err = f.message() },
                },
                .err => |e| .{ .err = e },
            };
            switch (offer) {
                .ok => |x| {
                    if (asked) |m| {
                        const ids = a.alloc([]const u8, x.models.len) catch oom();
                        for (x.models, ids) |y, *o| o.* = y.id;
                        if (state.modelProblem(a, "Codex", m, ids)) |problem| return failWith(why, problem);
                    }
                    const configured: ?[]const u8 = if (x.config.get("config")) |c| strAt(c, "model") else null;
                    const usable = state.usable(a, x.models, configured, model, default_effort);
                    model = usable.model;
                    default_effort = usable.effort;
                    warning = usable.warning;
                    if (l.effort) |e| {
                        if (state.effortProblem(a, x.models, model orelse configured, e)) |problem| return failWith(why, problem);
                    }
                    // Without a level, Codex would take the one of the person's config.
                    if (l.options.subtask != null) {
                        if (model) |m| {
                            for (x.models) |y| if (std.mem.eql(u8, y.id, m)) {
                                own_effort = y.default_effort;
                                break;
                            };
                        }
                    }
                },
                .err => |e| {
                    if (l.effort != null or asked != null) {
                        return failWith(why, if (asked) |m|
                            std.fmt.allocPrint(a, "モデル「{s}」があるかを確かめられませんでした：{s}", .{ m, e }) catch oom()
                        else
                            e);
                    }
                    // The defaults go as they are, rather than a launch failing on them.
                    log("could not check the defaults of Codex {s}", .{e});
                },
            }
        }
        // The rule, and the model and effort level: approvals and the sandbox are as the person set them up for Codex.
        var params = obj(a, .{ .cwd = l.cwd });
        if (model) |m| put(a, &params, "model", str(m));
        if (l.effort orelse default_effort orelse own_effort) |e| put(a, &params, "config", obj(a, .{ .model_reasoning_effort = e }));
        // Gasho's MCP server and the rule on its tools: the thread keeps them. A chat has the web only.
        var tools = s.mcpTools().asked(l.options);
        if (l.chat) tools = tools.withoutScreen();
        const mcp = s.serverFor(a, tools, null);
        tools = if (mcp) |m| m.tools else .{};
        var rule: ?[]const u8 = null;
        if (l.chat) {
            chat.codexChatParams(a, &params) catch oom();
            if (tools.any()) rule = tools.rule(a) catch oom();
        } else {
            rule = s.o.vtable.instructions(s.o.ctx, a, tools);
        }
        if (l.options.subtask) |sub| {
            switch (config) {
                .ok => |c| kept.codexParams(a, sub, l.cwd, c, &params),
                .err => |e| return failWith(why, e),
            }
        }
        if (rule) |r| {
            if (developerInstructions(a, l.cwd, config, r)) |d| put(a, &params, "developerInstructions", str(d));
        }
        if (mcp) |m| m.addToCodex(a, &params) catch oom();
        const reply = switch (try request(rpc, a, "thread/start", params)) {
            .ok => |v| v,
            .err => |f| return failWith(why, f.message()),
        };
        var usage: ?ThreadUsage = .started();
        const id = try s.adoptKeyed(a, mcp, .{
            .rpc = rpc,
            .method = "thread/start",
            .answer = reply,
            .cwd = l.cwd,
            .name = l.name,
            .tell_codex = true,
            .usage = &usage,
            .launched_by = l.launched_by,
            .chat = l.chat,
            .tools = tools,
            .subtask = l.options.subtask,
            .account = account,
        }, why);
        return .{ .thread_id = id, .warning = warning };
    }

    fn failWith(why: *Why, text: []const u8) Error {
        why.text = text;
        return error.Failed;
    }

    /// Copies the session `source` (thread/fork): a new session in its folder, with its conversation so far, named
    /// `name`, running with `account`, else with the source's. The session itself goes on as it was.
    pub fn fork(
        s: *CodexSessions,
        arena: Allocator,
        source: []const u8,
        name: []const u8,
        account_given: ?[]const u8,
        why: *Why,
    ) Error![]const u8 {
        const a = arena;
        var cwd: []const u8 = undefined;
        var account: []const u8 = undefined;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(source) orelse return failWith(why, NO_SESSION);
            cwd = a.dupe(u8, t.cwd) catch oom();
            account = a.dupe(u8, t.account) catch oom();
        }
        if (account_given) |x| account = x;
        s.hold();
        defer s.release();
        const rpc = try s.ensure(a, account, why);
        defer rpc.unref();
        // What the source had used when it was forked is carried over in the fork's total, and is not the fork's own.
        var usage: ?ThreadUsage = blk: {
            {
                s.lock();
                defer s.unlock();
                if (s.inner.threads.get(source)) |t| {
                    if (t.usage) |u| if (u.seen()) |base| break :blk ThreadUsage.fromBase(base);
                }
            }
            break :blk ThreadUsage.awaiting(s.gpa, &.{}) catch oom();
        };
        defer if (usage) |*u| u.deinit(s.gpa);
        // A copy of a chat is a chat too; a copy of a thread with Gasho's MCP server has it too, as it has its rule.
        const is_chat = s.isChat(source);
        const tools = s.toolsAgain(source);
        var params = obj(a, .{ .threadId = source, .excludeTurns = true });
        if (is_chat) chat.codexChatParams(a, &params) catch oom();
        const kept_to = switch (try s.keepSubtask(a, source, rpc, &params)) {
            .ok => |x| x,
            .err => |e| return failWith(why, e),
        };
        const mcp = s.addMcp(a, tools, null, &params);
        const reply = switch (try request(rpc, a, "thread/fork", params)) {
            .ok => |v| v,
            .err => |f| return failWith(why, if (isFailure(f, "no rollout found")) NOTHING_SAID else f.message()),
        };
        if (reply.get("thread")) |t| {
            if (strAt(t, "cwd")) |x| cwd = x;
        }
        const id = try s.adoptKeyed(a, mcp, .{
            .rpc = rpc,
            .method = "thread/fork",
            .answer = reply,
            .cwd = cwd,
            .name = name,
            .tell_codex = true,
            .usage = &usage,
            .launched_by = null,
            .chat = is_chat,
            .tools = tools,
            .subtask = kept_to,
            .account = account,
        }, why);
        var switched: Switched = .{};
        {
            s.lock();
            defer s.unlock();
            if (s.inner.threads.get(source)) |t| switched = t.orchestration;
            if (s.inner.threads.get(id)) |t| t.orchestration = switched;
        }
        if (!switched.isDefault()) {
            try s.save();
            s.changed();
        }
        return id;
    }

    /// Opens a thread that no session of Gasho has open again (thread/resume), as a session of Gasho in the folder it
    /// ran in. It may be one started outside Gasho. One in a folder that `chat_folder` names is opened again as a chat.
    /// It runs with `account`, else with the default.
    pub fn reopen(
        s: *CodexSessions,
        arena: Allocator,
        thread_id: []const u8,
        chat_folder: ChatFolder,
        account_given: ?[]const u8,
        why: *Why,
    ) Error![]const u8 {
        const a = arena;
        if (s.has(thread_id)) return a.dupe(u8, thread_id) catch oom();
        s.hold();
        defer s.release();
        const account = account_given orelse s.defaultAccount(a);
        const rpc = try s.ensure(a, account, why);
        defer rpc.unref();
        const read = try request(rpc, a, "thread/read", obj(a, .{ .threadId = thread_id }));
        var is_chat = false;
        switch (read) {
            .ok => |r| {
                if (r.get("thread")) |t| if (strAt(t, "cwd")) |cwd| {
                    is_chat = chat_folder.call(chat_folder.ctx, cwd);
                };
            },
            .err => |f| log("could not read the folder of the thread {s} {s}", .{ thread_id, f.message() }),
        }
        var params = obj(a, .{ .threadId = thread_id, .excludeTurns = true });
        if (is_chat) chat.codexChatParams(a, &params) catch oom();
        const reply = switch (try request(rpc, a, "thread/resume", params)) {
            .ok => |v| v,
            .err => |f| return failWith(why, if (isFailure(f, "no rollout found")) history_mod.NO_RECORD else f.message()),
        };
        const thread = reply.get("thread") orelse .null;
        const cwd = strAt(thread, "cwd") orelse "";
        // A chat's thread whose folder could not be read first was opened with the person's settings: it is left.
        const unrestricted_chat = !is_chat and chat_folder.call(chat_folder.ctx, cwd);
        const is_dir = blk: {
            const stat = Io.Dir.cwd().statFile(s.io, cwd, .{}) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break :blk false,
            };
            break :blk stat.kind == .directory;
        };
        if (unrestricted_chat or !is_dir) {
            switch (try request(rpc, a, "thread/unsubscribe", obj(a, .{ .threadId = thread_id }))) {
                .ok => {},
                .err => |f| log("could not leave the thread {s} {s}", .{ thread_id, f.message() }),
            }
            if (unrestricted_chat) {
                return failWith(why, "チャットの会話を、チャットの設定で開けませんでした。もう一度試してください。");
            }
            return failWith(why, std.fmt.allocPrint(a, "会話のフォルダーがありません：{s}", .{cwd}) catch oom());
        }
        var name: ?[]const u8 = null;
        if (history_mod.codexConversation(a, thread) catch oom()) |c| {
            const title: ?[]const u8 = c.title;
            if (title) |t| name = dialogs.titleName(a, t) catch oom();
        }
        // What it used before it was opened again is in the days counted for it already, and in what it reports first.
        const counted = s.o.vtable.countedDays(s.o.ctx, a, thread_id);
        var usage: ?ThreadUsage = ThreadUsage.awaiting(s.gpa, counted) catch oom();
        defer if (usage) |*u| u.deinit(s.gpa);
        return s.adopt(a, .{
            .rpc = rpc,
            .method = "thread/resume",
            .answer = reply,
            .cwd = cwd,
            .name = name,
            .tell_codex = false,
            .usage = &usage,
            .launched_by = null,
            .chat = is_chat,
            .tools = .{},
            .subtask = null,
            .account = account,
        }, why);
    }

    /// A folder's past threads, connecting to the app-server first (for tests).
    pub fn pastThreads(
        s: *CodexSessions,
        arena: Allocator,
        folder: []const u8,
        subfolders: bool,
        limit: usize,
        why: *Why,
    ) Error![]const Value {
        const rpc = try s.ensure(arena, s.defaultAccount(arena), why);
        defer rpc.unref();
        return switch (try s.threadsListed(arena, rpc, folder, subfolders, limit)) {
            .ok => |x| x,
            .err => |e| failWith(why, e),
        };
    }

    /// A folder's past threads for its past conversations, which do not wait on Codex for them: with the app-server
    /// connected, those it lists within `wait`; else (or later), those listed the last time, while they are listed
    /// again in the background. They are the default account's app-server's.
    pub fn history(
        s: *CodexSessions,
        arena: Allocator,
        folder: []const u8,
        subfolders: bool,
        limit: usize,
        wait: Io.Duration,
    ) Io.Cancelable![]const Value {
        const key = std.fmt.allocPrint(arena, "{d}|{s}", .{ @intFromBool(subfolders), folder }) catch oom();
        const account = s.defaultAccount(arena);
        const connected = blk: {
            s.lock();
            defer s.unlock();
            const rpc = s.inner.rpcOf(account) orelse break :blk false;
            break :blk rpc.open();
        };
        const listing = s.listInBackground(key, limit);
        defer listing.release();
        if (connected) {
            const done = done: {
                listing.done.waitTimeout(s.io, .{ .duration = .{ .raw = wait, .clock = .awake } }) catch |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    error.Timeout => break :done listing.done.isSet(),
                };
                break :done true;
            };
            if (done) {
                if (listing.list) |threads| return s.notOpen(arena, threads, limit);
            }
        }
        var listed: []const Value = &.{};
        {
            s.lock();
            defer s.unlock();
            if (s.inner.listed.get(key)) |l| listed = clone(arena, l.threads) catch oom();
        }
        return s.notOpen(arena, listed, limit);
    }

    fn notOpen(s: *CodexSessions, a: Allocator, threads: []const Value, limit: usize) []const Value {
        var out: std.ArrayList(Value) = .empty;
        for (threads) |t| {
            if (out.items.len >= limit) break;
            const id = strAt(t, "id") orelse continue;
            if (!s.has(id)) out.append(a, clone(a, t) catch oom()) catch oom();
        }
        return out.items;
    }

    /// Lists a folder's past threads in a task of its own, unless that is under way: what it lists is kept for the
    /// next time. The caller releases what this returns.
    fn listInBackground(s: *CodexSessions, key: []const u8, limit: usize) *Gate {
        s.lock();
        if (s.inner.listing.get(key)) |g| {
            const out = g.ref();
            s.unlock();
            return out;
        }
        const gate = Gate.create(s.gpa);
        s.inner.listing.put(s.gpa, dupe(s.gpa, key), gate.ref()) catch oom();
        s.unlock();
        const task_key = dupe(s.gpa, key);
        const task_gate = gate.ref();
        if (!s.spawn(listTask, .{ s, task_gate, task_key, limit })) {
            s.gpa.free(task_key);
            s.dropListing(key);
            task_gate.release();
            gate.done.set(s.io);
        }
        return gate;
    }

    fn dropListing(s: *CodexSessions, key: []const u8) void {
        s.lock();
        defer s.unlock();
        if (s.inner.listing.fetchOrderedRemove(key)) |kv| {
            s.gpa.free(kv.key);
            kv.value.release();
        }
    }

    fn listTask(s: *CodexSessions, gate: *Gate, key: []u8, limit: usize) Io.Cancelable!void {
        defer {
            gate.done.set(s.io);
            gate.release();
            s.gpa.free(key);
        }
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const listed = try s.listNow(a, key[2..], key[0] == '1', limit);
        s.dropListing(key);
        if (listed) |threads| {
            const l = s.gpa.create(state.Listed) catch oom();
            l.* = .{ .arena = .init(s.gpa) };
            l.threads = clone(l.arena.allocator(), threads) catch oom();
            s.lock();
            defer s.unlock();
            if (s.inner.listed.getPtr(key)) |slot| {
                slot.*.destroy(s.gpa);
                slot.* = l;
            } else s.inner.listed.put(s.gpa, dupe(s.gpa, key), l) catch oom();
        }
        try s.leaveIfUnused();
        if (listed) |threads| gate.list = clone(gate.arena.allocator(), threads) catch oom();
    }

    fn listNow(
        s: *CodexSessions,
        a: Allocator,
        folder: []const u8,
        subfolders: bool,
        limit: usize,
    ) Io.Cancelable!?[]const Value {
        const account = s.defaultAccount(a);
        var connected: ?*Rpc = null;
        var failed: ?i64 = null;
        {
            s.lock();
            defer s.unlock();
            if (s.inner.rpcOf(account)) |rpc| {
                if (rpc.open()) connected = rpc.ref();
            }
            failed = s.inner.list_failed_at;
        }
        const rpc = connected orelse rpc: {
            if (failed) |at| {
                if (util.nowMs() - at < LIST_RETRY_AFTER) return null;
            }
            var why: Why = .{};
            break :rpc s.ensure(a, account, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => {
                    log("cannot reach Codex's app-server to list its threads {s}", .{why.text});
                    s.lock();
                    defer s.unlock();
                    s.inner.list_failed_at = util.nowMs();
                    return null;
                },
            };
        };
        defer rpc.unref();
        switch (try s.threadsListed(a, rpc, folder, subfolders, limit)) {
            .ok => |x| return x,
            .err => |e| {
                log("could not list Codex's threads in {s} {s}", .{ folder, e });
                return null;
            },
        }
    }

    /// Leaves the default account's app-server when no session of Codex uses it, and nothing else is under way that
    /// needs it; stops it too when gasho-daemon started it, as only Gasho would have.
    fn leaveIfUnused(s: *CodexSessions) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const account = s.defaultAccount(arena.allocator());
        const left = blk: {
            s.lock();
            defer s.unlock();
            const opening = if (s.inner.servers.get(account)) |x| x.opening != null else false;
            if (s.inner.uses(account) or s.inner.listing.count() > 0 or s.inner.holds > 0 or opening) return;
            if (s.inner.rpcOf(account) == null) return;
            break :blk s.leave(account);
        };
        try s.finishLeave(account, left.rpc, left.stopping, "which no session of Codex uses");
    }

    /// Stops the app-servers of the accounts other than the default that no session of Codex has run with for
    /// IDLE_STOP_MS (those gasho-daemon started; it leaves the others).
    pub fn stopIdle(s: *CodexSessions) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const default = s.defaultAccount(a);
        const now = util.nowMs();
        const One = struct { account: []const u8, left: Leaving };
        var left: std.ArrayList(One) = .empty;
        {
            s.lock();
            defer s.unlock();
            var accounts: std.ArrayList([]const u8) = .empty;
            for (s.inner.servers.keys()) |k| {
                if (!std.mem.eql(u8, k, default)) accounts.append(a, a.dupe(u8, k) catch oom()) catch oom();
            }
            for (accounts.items) |account| {
                const used = s.inner.uses(account) or s.inner.holds > 0;
                const server = s.inner.server(s.gpa, account);
                // One that an earlier gasho-daemon started has no connection until a thread needs it.
                if (used or server.opening != null or (server.rpc == null and !server.started_here)) {
                    server.unused_since = null;
                    continue;
                }
                if (server.unused_since == null) server.unused_since = now;
                if (now - server.unused_since.? < IDLE_STOP_MS) continue;
                server.unused_since = null;
                left.append(a, .{ .account = account, .left = s.leave(account) }) catch oom();
            }
        }
        for (left.items, 0..) |x, i| {
            s.finishLeave(x.account, x.left.rpc, x.left.stopping, "as no session of Codex runs with its account") catch |e| {
                for (left.items[i + 1 ..]) |y| {
                    if (y.left.rpc) |rpc| rpc.unref();
                    if (y.left.stopping) |g| {
                        g.done.set(s.io);
                        g.release();
                    }
                }
                return e;
            };
        }
    }

    /// Leaves the app-server of an account that is being logged out (stopping it when gasho-daemon started it), while
    /// its folder is there to stop it with. Its sessions stop as if the connection had ended; moveAccount moves them to
    /// another account. Gives how many of their turns were under way.
    pub fn stopAccount(s: *CodexSessions, account: []const u8) Io.Cancelable!usize {
        var opening: ?*Gate = null;
        {
            s.lock();
            defer s.unlock();
            if (s.inner.servers.get(account)) |x| {
                if (x.opening) |g| opening = g.ref();
            }
        }
        if (opening) |g| {
            defer g.release();
            try g.done.wait(s.io);
        }
        const left = blk: {
            s.lock();
            defer s.unlock();
            if (!s.inner.servers.contains(account)) return 0;
            break :blk s.leave(account);
        };
        try s.finishLeave(account, left.rpc, left.stopping, "as its account is logged out");
        s.changed();
        return left.active;
    }

    /// The sessions that ran with the account `from` run with `to` from now on: they are loaded into its app-server, as
    /// its connection opens or, when it is open already, here.
    pub fn moveAccount(s: *CodexSessions, from: []const u8, to: []const u8) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var moved = false;
        var threads: std.ArrayList(Ready) = .empty;
        var connected: ?*Rpc = null;
        defer if (connected) |rpc| rpc.unref();
        {
            s.lock();
            defer s.unlock();
            // `from` may be `to` (a logout that failed): a connection open by now has loaded them as it opened.
            if (!std.mem.eql(u8, from, to)) {
                if (s.inner.rpcOf(to)) |rpc| {
                    if (rpc.open()) connected = rpc.ref();
                }
            }
            for (s.inner.threads.values()) |t| {
                if (!std.mem.eql(u8, t.account, from)) continue;
                const new = dupe(s.gpa, to);
                s.gpa.free(t.account);
                t.account = new;
                moved = true;
                if (connected != null and t.needsConnection()) {
                    if (t.hibernated != null) t.waking = true;
                    threads.append(a, .{ .id = a.dupe(u8, t.id) catch oom(), .serial = t.serial }) catch oom();
                }
            }
        }
        if (!moved) return;
        try s.save();
        s.changed();
        if (connected) |rpc| {
            for (threads.items) |t| s.resumeInBackground(rpc, t.id, t.serial);
            return;
        }
        const needed = blk: {
            s.lock();
            defer s.unlock();
            for (s.inner.threads.values()) |t| {
                if (std.mem.eql(u8, t.account, to) and t.needsConnection()) break :blk true;
            }
            break :blk false;
        };
        if (needed) s.connectInBackground(to);
    }

    /// Leaves the app-servers as gasho-daemon ends: they run on, with their turns, for the gasho-daemon that starts
    /// next.
    pub fn detachAll(s: *CodexSessions) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var left: std.ArrayList(*Rpc) = .empty;
        var working = false;
        {
            s.lock();
            defer s.unlock();
            for (s.inner.servers.values()) |x| {
                if (x.rpc) |rpc| left.append(a, rpc) catch oom();
                x.rpc = null;
            }
            for (s.inner.threads.values()) |t| {
                if (t.active() or t.was_active) working = true;
            }
        }
        for (left.items) |rpc| {
            rpc.close();
            rpc.unref();
        }
        // What the browsers were told of the turns under way.
        if (working) try s.save();
    }

    /// Leaves the app-server of `account` (see left, which finishes it): the threads that run with it are as on a
    /// connection that ended, and one whose turn was under way is told, once loaded again, that it stopped for a
    /// switch. With the lock held.
    fn leave(s: *CodexSessions, account: []const u8) Leaving {
        var active: usize = 0;
        for (s.inner.threads.values()) |t| {
            if (!std.mem.eql(u8, t.account, account)) continue;
            if (t.hibernated != null) {
                t.waking = false;
                continue;
            }
            if (t.active()) {
                active += 1;
                _ = state.setAdd(s.gpa, &s.inner.switched, t.id);
            }
            t.was_active = t.was_active or t.active();
            t.status = .unknown;
            t.pendingClear(s.gpa);
            state.setStr(s.gpa, &t.turn_id, null);
            t.resume_timer = null;
        }
        const server = s.inner.server(s.gpa, account);
        const rpc = server.rpc;
        server.rpc = null;
        var stopping: ?*Gate = null;
        if (server.started_here) {
            server.started_here = false;
            const gate = Gate.create(s.gpa);
            if (server.stopping) |old| old.release();
            server.stopping = gate;
            stopping = gate.ref();
        }
        return .{ .rpc = rpc, .stopping = stopping, .active = active };
    }

    /// Closes the connection that `leave` took, and waits for the app-server to stop.
    fn finishLeave(s: *CodexSessions, account: []const u8, rpc: ?*Rpc, stopping: ?*Gate, why: []const u8) Io.Cancelable!void {
        if (rpc) |x| {
            x.close();
            x.unref();
        }
        const gate = stopping orelse return;
        defer {
            gate.done.set(s.io);
            {
                s.lock();
                defer s.unlock();
                const server = s.inner.server(s.gpa, account);
                if (server.stopping) |g| {
                    g.release();
                    server.stopping = null;
                }
            }
            gate.release();
        }
        log("stopping the app-server of Codex's account {s}, {s}", .{ account, why });
        try s.o.vtable.stopServer(s.o.ctx, account);
    }

    /// The threads Codex keeps in `folder` (with `subfolders`, also in the folders inside it) that no session of Gasho
    /// has open, the last used first: at most `limit`, out of the latest that thread/list gives.
    fn threadsListed(
        s: *CodexSessions,
        a: Allocator,
        rpc: *Rpc,
        folder: []const u8,
        subfolders: bool,
        limit: usize,
    ) Io.Cancelable!ValuesRead {
        var out: std.ArrayList(Value) = .empty;
        var read: usize = 0;
        var cursor: ?[]const u8 = null;
        while (out.items.len < limit and read < MAX_THREADS_READ) {
            var params = obj(a, .{ .sortKey = "updated_at", .limit = @as(i64, THREADS_PAGE) });
            if (!subfolders) put(a, &params, "cwd", str(folder));
            if (cursor) |c| put(a, &params, "cursor", str(c));
            const r = switch (try request(rpc, a, "thread/list", params)) {
                .ok => |v| v,
                .err => |f| return .{ .err = f.message() },
            };
            const page_ = arrayAt(r, "data");
            read += page_.len;
            for (page_) |thread| {
                const is_open = if (strAt(thread, "id")) |id| s.has(id) else true;
                const inside = if (strAt(thread, "cwd")) |cwd| history_mod.inFolder(cwd, folder, subfolders) else false;
                if (!is_open and inside and out.items.len < limit) out.append(a, thread) catch oom();
            }
            cursor = state.nextCursor(r);
            if (cursor == null) break;
        }
        return .{ .ok = out.items };
    }

    const Adopt = struct {
        rpc: *Rpc,
        method: []const u8,
        answer: Value,
        cwd: []const u8,
        name: ?[]const u8,
        /// Whether Codex is told the name.
        tell_codex: bool,
        /// Taken by the thread (set to null then).
        usage: *?ThreadUsage,
        launched_by: ?p.SessionParent,
        chat: bool,
        tools: Tools,
        subtask: ?Subtask,
        account: []const u8,
    };

    /// Adds the thread that `answer` (of `method`) gives to Gasho's sessions.
    fn adopt(s: *CodexSessions, a: Allocator, x: Adopt, why: *Why) Error![]const u8 {
        const thread = x.answer.get("thread") orelse .null;
        const thread_id = strAt(thread, "id") orelse {
            return failWith(why, std.fmt.allocPrint(a, "Codex が {s} に正しく答えませんでした。", .{x.method}) catch oom());
        };
        const id = a.dupe(u8, thread_id) catch oom();
        const serial = blk: {
            s.lock();
            defer s.unlock();
            const t = state.add(&s.inner, s.gpa, id, x.cwd, x.name, util.nowMs(), x.account);
            // Only a thread started here without a name is named after its first message.
            t.auto_name = std.mem.eql(u8, x.method, "thread/start") and (x.name == null or x.name.?.len == 0);
            t.applyThread(s.gpa, thread, x.answer);
            t.setLaunchedBy(s.gpa, x.launched_by);
            t.profile = if (x.chat) .chat else null;
            t.tools = x.tools;
            t.setSubtask(s.gpa, x.subtask);
            t.usage = x.usage.*;
            x.usage.* = null;
            break :blk t.serial;
        };
        if (x.tell_codex) {
            if (x.name) |name| {
                if (name.len > 0) {
                    switch (try request(x.rpc, a, "thread/name/set", obj(a, .{ .threadId = id, .name = name }))) {
                        .ok => {},
                        .err => |f| log("could not name the thread {s} {s}", .{ id, f.message() }),
                    }
                }
            }
        }
        _ = try s.describe(id, serial);
        try s.save();
        s.changed();
        return id;
    }

    /// The developer instructions a thread in `cwd` starts with: the person's own (`developer_instructions` of their
    /// config, which the thread's would replace) and then `rule`. Null when their config cannot be read: the thread
    /// then starts without the rule rather than without theirs.
    fn developerInstructions(a: Allocator, cwd: []const u8, config: ConfigRead, rule: []const u8) ?[]const u8 {
        const r = switch (config) {
            .ok => |v| v,
            .err => |e| {
                log("could not read Codex's config for {s}, so its thread starts without Gasho's rule {s}", .{ cwd, e });
                return null;
            },
        };
        if (r.get("config")) |c| if (strAt(c, "developer_instructions")) |own| {
            if (js.trim(own).len > 0) return std.fmt.allocPrint(a, "{s}\n\n{s}", .{ own, rule }) catch oom();
        };
        return rule;
    }

    /// adopt, then the key of the screen tools of `mcp` bound to the thread.
    fn adoptKeyed(s: *CodexSessions, a: Allocator, mcp: ?GashoMcp, x: Adopt, why: *Why) Error![]const u8 {
        const id = try s.adopt(a, x, why);
        if (mcp) |m| {
            if (m.key()) |key| {
                if (s.o.screen_keys) |keys| keys.bind(key, id);
            }
        }
        return id;
    }

    /// The tools a thread is given when it starts again (resumed, forked): its own, with the screen tools as a thread
    /// started now has them (unless it was started without them, or is a chat).
    fn toolsAgain(s: *CodexSessions, session_id: []const u8) Tools {
        const tools = s.toolsOf(session_id).again(s.mcpTools());
        return if (s.isChat(session_id)) tools.withoutScreen() else tools;
    }

    /// What the thread is kept to, as a subtask that another session gave. In `arena`.
    pub fn subtask(s: *CodexSessions, arena: Allocator, session_id: []const u8) ?Subtask {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return null;
        var out = t.subtask orelse return null;
        if (out.base) |b| out.base = arena.dupe(u8, b) catch oom();
        return out;
    }

    /// Whether the thread's last turn stopped at a usage limit.
    pub fn stoppedAtLimit(s: *CodexSessions, session_id: []const u8) bool {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return false;
        return t.spent;
    }

    /// How far the thread goes without asking the person, as Codex last told.
    pub fn access(s: *CodexSessions, session_id: []const u8) Access {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return .read;
        return t.access;
    }

    /// Gives the params of thread/resume or thread/fork what the thread `id` is kept to, if it is a subtask, which it
    /// would lose; that.
    fn keepSubtask(
        s: *CodexSessions,
        a: Allocator,
        id: []const u8,
        rpc: *Rpc,
        params: *Value,
    ) Io.Cancelable!union(enum) { ok: ?Subtask, err: []const u8 } {
        const sub = s.subtask(a, id) orelse return .{ .ok = null };
        const cwd = s.cwdOf(a, id) orelse return .{ .ok = null };
        switch (try readConfig(rpc, a, cwd)) {
            .ok => |config| kept.codexParams(a, sub, cwd, config, params),
            .err => |e| return .{ .err = e },
        }
        return .{ .ok = sub };
    }

    /// Gasho's MCP server for a start of a thread with `tools` (`session`: its id, when it is known).
    fn serverFor(s: *CodexSessions, a: Allocator, tools: Tools, session: ?[]const u8) ?GashoMcp {
        const mcp = s.o.mcp orelse return null;
        return mcp.forStart(a, tools, s.o.screen_keys, session) catch oom();
    }

    /// Gives the params of thread/resume or thread/fork Gasho's MCP server, with the tools of the thread; the server.
    fn addMcp(s: *CodexSessions, a: Allocator, tools: Tools, session: ?[]const u8, params: *Value) ?GashoMcp {
        const mcp = s.serverFor(a, tools, session) orelse return null;
        mcp.addToCodex(a, params) catch oom();
        return mcp;
    }

    /// An input, with its images, which switches the thread to its `model` and `effort` for its turn and the next ones.
    /// A text that starts with "!" is a command for the shell only when `shell` says it was typed in Gasho's screen. A
    /// chat runs no command for the shell. What else it switches and Codex refuses is left as it was, and said so: the
    /// text goes.
    pub fn input(s: *CodexSessions, arena: Allocator, session_id: []const u8, given: Input) Io.Cancelable!CommandResult {
        const a = arena;
        var in = given;
        var left_out: Left = .empty;
        var serial: u64 = 0;
        var first = false;
        var asleep = false;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return launched.failed(NO_SESSION);
            const offered: ?[]const p.AgentModel = if (s.inner.models) |m| m.list else null;
            if (state.switchProblem(offered, t, in.model, in.effort)) |e| return launched.failed(e);
            if (t.profile != null) in.shell = false;
            if (in.fast == true) {
                if (state.withoutFast(a, offered, t, in.model)) |why| {
                    in.fast = null;
                    left_out.append(a, .{ .field = .fast, .why = why }) catch oom();
                }
            }
            if (t.tools.orchestration) {
                // Whether its calls are answered is Gasho's to say, also in the turn going on.
                if (in.orchestration) |on| t.orchestration.set(on);
                in.orchestration = null;
            } else if (in.orchestration == false) {
                in.orchestration = null;
                for (t.queue.items) |q| q.v.orchestration = null;
            }
            t.queue.append(s.gpa, state.Queued.create(s.gpa, in)) catch oom();
            serial = t.serial;
            first = t.queue.items.len == 1;
            asleep = t.hibernated != null;
        }
        // Sending it can wait long (for the turn going on, or for the thread to be loaded again).
        try s.save();
        if (asleep) {
            s.wake(session_id);
            var r = launched.result(true);
            r.queued = true;
            return launched.without(a, r, left_out.items) catch oom();
        }
        if (first) {
            const sent = try s.flush(a, session_id, serial);
            if (sent.refused) |e| return launched.failed(e);
            left_out.appendSlice(a, sent.left.items) catch oom();
        } else {
            s.flushInBackground(session_id, serial);
        }
        s.changed();
        var r = launched.result(true);
        {
            s.lock();
            defer s.unlock();
            r.queued = if (s.inner.thread(session_id, serial)) |t| t.queue.items.len > 0 else false;
        }
        return launched.without(a, r, left_out.items) catch oom();
    }

    /// The models Codex offers to switch to, once read.
    pub fn models(s: *CodexSessions, arena: Allocator) ?[]const p.AgentModel {
        s.lock();
        defer s.unlock();
        const m = s.inner.models orelse return null;
        return clone(arena, m.list) catch oom();
    }

    const Of = struct { serial: u64, account: []const u8, cwd: []const u8 };

    fn lookup(s: *CodexSessions, a: Allocator, session_id: []const u8) ?Of {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return null;
        return .{
            .serial = t.serial,
            .account = a.dupe(u8, t.account) catch oom(),
            .cwd = a.dupe(u8, t.cwd) catch oom(),
        };
    }

    /// What "/" offers in a session (session.skills): compacting it, and Codex's skills for its folder.
    pub fn skills(s: *CodexSessions, arena: Allocator, session_id: []const u8) Io.Cancelable!CommandResult {
        const a = arena;
        const t = s.lookup(a, session_id) orelse return launched.failed(NO_SESSION);
        var why: Why = .{};
        const failed: []const u8 = failed: {
            const rpc = s.ensure(a, t.account, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => break :failed why.text,
            };
            defer rpc.unref();
            const cwds = [_][]const u8{t.cwd};
            switch (try request(rpc, a, "skills/list", obj(a, .{ .cwds = @as([]const []const u8, &cwds) }))) {
                .ok => |listed| {
                    var r = launched.result(true);
                    r.skills = map.skillsOf(a, listed) catch oom();
                    return r;
                },
                .err => |f| break :failed f.message(),
            }
        };
        log("could not list Codex's skills for {s} {s}", .{ session_id, failed });
        return launched.failed(failed);
    }

    pub fn interrupt(s: *CodexSessions, arena: Allocator, session_id: []const u8) Io.Cancelable!CommandResult {
        const a = arena;
        var serial: u64 = 0;
        var rpc_: ?*Rpc = null;
        var turn: ?[]const u8 = null;
        defer if (rpc_) |x| x.unref();
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return launched.failed(NO_SESSION);
            if (t.hibernated != null) return launched.failed(NOT_WORKING);
            serial = t.serial;
            if (s.inner.rpcOf(t.account)) |x| rpc_ = x.ref();
            if (t.turn_id) |x| turn = a.dupe(u8, x) catch oom();
        }
        const rpc = rpc_ orelse return launched.failed(NOT_CONNECTED);
        if (turn == null) {
            switch (try activeTurn(rpc, a, session_id)) {
                .ok => |x| {
                    s.lock();
                    defer s.unlock();
                    if (s.inner.thread(session_id, serial)) |t| state.setStr(s.gpa, &t.turn_id, x);
                    turn = x;
                },
                .err => |f| {
                    log("session.interrupt failed {s}", .{f.message()});
                    return launched.failed(f.message());
                },
            }
        }
        const id = turn orelse {
            // Busy with no turn: a command for the shell or a compaction that Codex took without starting one.
            try s.readStatus(rpc, session_id, serial);
            return launched.failed(NOT_WORKING);
        };
        switch (try request(rpc, a, "turn/interrupt", obj(a, .{ .threadId = session_id, .turnId = id }))) {
            .ok => return launched.result(true),
            .err => |f| {
                log("session.interrupt failed {s}", .{f.message()});
                return launched.failed(f.message());
            },
        }
    }

    /// Stops work running in the background (session.stopTask): the task `task_id`, or else all of it. A subagent's
    /// turn is interrupted. A command running in the background is left running, and said to be.
    pub fn stopTask(
        s: *CodexSessions,
        arena: Allocator,
        session_id: []const u8,
        task_id: ?[]const u8,
    ) Io.Cancelable!CommandResult {
        const a = arena;
        var rpc_: ?*Rpc = null;
        defer if (rpc_) |x| x.unref();
        var agents: std.ArrayList([]const u8) = .empty;
        var shells: usize = 0;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return launched.failed(NO_SESSION);
            if (task_id) |id| {
                const task = t.background.get(id) orelse return launched.failed(TASK_ENDED);
                if (task.kind == .agent) agents.append(a, a.dupe(u8, task.id) catch oom()) catch oom() else shells += 1;
            } else {
                for (t.background.values()) |task| {
                    if (task.kind == .agent) agents.append(a, a.dupe(u8, task.id) catch oom()) catch oom() else shells += 1;
                }
            }
            if (s.inner.rpcOf(t.account)) |x| rpc_ = x.ref();
        }
        if (agents.items.len == 0) {
            return if (shells == 0) launched.result(true) else launched.failed(NO_STOP_SHELL);
        }
        const rpc = rpc_ orelse return launched.failed(NOT_CONNECTED);
        for (agents.items) |agent| {
            var turn: ?[]const u8 = null;
            {
                s.lock();
                defer s.unlock();
                if (s.inner.agents.get(agent)) |x| {
                    if (x.turn) |v| turn = a.dupe(u8, v) catch oom();
                }
            }
            if (turn == null) {
                switch (try activeTurn(rpc, a, agent)) {
                    .ok => |x| turn = x,
                    .err => |f| return launched.failed(f.message()),
                }
            }
            const id = turn orelse {
                // It does not work: it ended while it was not heard.
                {
                    s.lock();
                    defer s.unlock();
                    if (s.inner.threads.get(session_id)) |t| state.taskRemove(s.gpa, &t.background, agent);
                }
                s.changed();
                continue;
            };
            switch (try request(rpc, a, "turn/interrupt", obj(a, .{ .threadId = agent, .turnId = id }))) {
                .ok => {},
                .err => |f| {
                    log("session.stopTask failed {s}", .{f.message()});
                    return launched.failed(f.message());
                },
            }
        }
        var r = launched.result(true);
        if (shells > 0) r.warning = NO_STOP_SHELL;
        return r;
    }

    pub fn rename(s: *CodexSessions, arena: Allocator, session_id: []const u8, name: []const u8) Io.Cancelable!CommandResult {
        const a = arena;
        const t = s.lookup(a, session_id) orelse return launched.failed(NO_SESSION);
        var why: Why = .{};
        const failed: ?[]const u8 = failed: {
            const rpc = s.ensure(a, t.account, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => break :failed why.text,
            };
            defer rpc.unref();
            break :failed switch (try request(rpc, a, "thread/name/set", obj(a, .{ .threadId = session_id, .name = name }))) {
                .ok => null,
                .err => |f| f.message(),
            };
        };
        if (failed) |e| {
            log("session.rename failed {s}", .{e});
            return launched.failed(e);
        }
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(session_id, t.serial)) |x| {
                x.setName(s.gpa, name);
                x.auto_name = false;
            }
        }
        try s.save();
        s.changed();
        return launched.result(true);
    }

    /// Takes a session away from Gasho. Its conversation stays with Codex (`codex resume` opens it).
    pub fn remove(s: *CodexSessions, arena: Allocator, session_id: []const u8) Io.Cancelable!CommandResult {
        const a = arena;
        var serial: u64 = 0;
        var rpc_: ?*Rpc = null;
        defer if (rpc_) |x| x.unref();
        var turn: ?[]const u8 = null;
        var active = false;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return launched.failed(NO_SESSION);
            serial = t.serial;
            if (s.inner.rpcOf(t.account)) |x| rpc_ = x.ref();
            if (t.turn_id) |x| turn = a.dupe(u8, x) catch oom();
            active = t.active();
        }
        if (rpc_) |rpc| {
            if (turn == null and active) {
                switch (try activeTurn(rpc, a, session_id)) {
                    .ok => |x| turn = x,
                    .err => {},
                }
            }
            if (turn) |id| {
                switch (try request(rpc, a, "turn/interrupt", obj(a, .{ .threadId = session_id, .turnId = id }))) {
                    .ok => {},
                    .err => |f| log("could not stop the turn of {s} {s}", .{ session_id, f.message() }),
                }
            }
            switch (try request(rpc, a, "thread/unsubscribe", obj(a, .{ .threadId = session_id }))) {
                .ok => {},
                .err => |f| log("could not leave the thread {s} {s}", .{ session_id, f.message() }),
            }
        }
        try s.forget(session_id, serial, "removed");
        return launched.result(true);
    }

    /// Answers a request of the session; returns why it cannot be answered (in `arena`).
    pub fn answer(
        s: *CodexSessions,
        arena: Allocator,
        session_id: []const u8,
        permission_id: []const u8,
        decision: p.PermissionDecision,
        answers: ?[]const p.QuestionAnswer,
    ) ?[]const u8 {
        const answered = "この確認は、すでに答えが出ています。";
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return answered;
            const r = t.pending.get(permission_id) orelse return answered;
            const rpc = s.inner.rpcOf(t.account) orelse return "Codex とつながっていません。つながり直してから、もう一度答えてください。";
            var why: Why = .{};
            const reply = map.replyOf(arena, r.req, decision, answers, &why) catch |e| switch (e) {
                error.Failed => return why.text,
                error.OutOfMemory => oom(),
            };
            rpc.respond(arena, r.req.id, reply);
            _ = t.pendingRemove(s.gpa, permission_id);
        }
        s.changed();
        return null;
    }

    /// A page of a session's conversation: its entries, where it starts, how many there are, and why it could not be
    /// read.
    pub fn page(
        s: *CodexSessions,
        arena: Allocator,
        session_id: []const u8,
        before: ?i64,
        limit: i64,
    ) Io.Cancelable!Page {
        const a = arena;
        const t0 = s.lookup(a, session_id) orelse return .{ .entries = &.{}, .start = 0, .total = 0, .why = "session not found" };
        var why: Why = .{};
        s.readFor(a, session_id, t0, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => return .{ .entries = &.{}, .start = 0, .total = 0, .why = why.text },
        };
        var out: []Entry = &.{};
        var start: i64 = 0;
        var total: i64 = 0;
        var placed: cards_of.Placed = .{};
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(session_id, t0.serial) orelse return .{ .entries = &.{}, .start = 0, .total = 0, .why = null };
            const entries: []const Entry = if (t.transcript) |k| k.entries.items else &.{};
            total = @intCast(entries.len);
            const end = std.math.clamp(before orelse total, 0, total);
            start = @max(end -| limit, 0);
            if (start <= end) {
                const found: []const Entry = entries[@intCast(start)..@intCast(end)];
                out = a.dupe(Entry, clone(a, found) catch oom()) catch oom();
            }
            placed = t.cards.placed(a, out) catch oom();
        }
        placed.attach(a, out) catch oom();
        return .{ .entries = out, .start = start, .total = total, .why = null };
    }

    fn readFor(s: *CodexSessions, a: Allocator, id: []const u8, t: Of, why: *Why) Error!void {
        const rpc = try s.ensure(a, t.account, why);
        rpc.unref();
        try s.readOnce(a, id, t.serial, why);
    }

    /// The turns of a thread's conversation (session-paging), read first if it has not been: null when it cannot be.
    pub fn turns(s: *CodexSessions, arena: Allocator, session_id: []const u8) Io.Cancelable!?[]const p.TranscriptTurn {
        const t = s.lookup(arena, session_id) orelse return null;
        var why: Why = .{};
        s.readFor(arena, session_id, t, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => return null,
        };
        return s.knownTurns(arena, session_id);
    }

    /// The turns of a thread's conversation as read so far (after a page): null until it has been read.
    pub fn knownTurns(s: *CodexSessions, arena: Allocator, session_id: []const u8) ?[]const p.TranscriptTurn {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return null;
        const k = t.transcript orelse return null;
        const found = turns_mod.turnsOf(arena, k.entries.items) catch oom();
        return clone(arena, found) catch oom();
    }

    /// The inputs waiting for a thread that may still be cancelled, the next one first: not one being sent, nor one
    /// that Codex may have taken (`recheck`).
    pub fn waiting(s: *CodexSessions, arena: Allocator, session_id: []const u8) []const Input {
        s.lock();
        defer s.unlock();
        const t = s.inner.threads.get(session_id) orelse return &.{};
        var out: std.ArrayList(Input) = .empty;
        for (t.queue.items, 0..) |q, i| {
            if ((i == 0 and t.sending) or q.v.typing_at != null or q.v.recheck) continue;
            out.append(arena, clone(arena, q.v) catch oom()) catch oom();
        }
        return out.items;
    }

    /// Takes an input waiting off a thread's queue (session.cancelInput); false when it is not waiting there, or no
    /// longer may be taken.
    pub fn cancelInput(s: *CodexSessions, session_id: []const u8, input_id: []const u8) Io.Cancelable!bool {
        var taken = false;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return false;
            for (t.queue.items, 0..) |q, i| {
                const id = q.v.id orelse continue;
                if (!std.mem.eql(u8, id, input_id) or (i == 0 and t.sending) or q.v.typing_at != null or q.v.recheck) continue;
                t.queue.orderedRemove(i).destroy(s.gpa);
                taken = true;
                break;
            }
        }
        if (taken) {
            try s.save();
            s.changed();
        }
        return taken;
    }

    /// Reads again what is known of the sessions' folders.
    pub fn refreshDetails(s: *CodexSessions) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var threads: std.ArrayList(Ready) = .empty;
        {
            s.lock();
            defer s.unlock();
            for (s.inner.threads.values()) |t| {
                threads.append(a, .{ .id = a.dupe(u8, t.id) catch oom(), .serial = t.serial }) catch oom();
            }
        }
        var any = false;
        for (threads.items) |t| {
            if (try s.describe(t.id, t.serial)) any = true;
        }
        if (any) s.changed();
    }

    // ---- hibernating ----

    /// Leaves the threads that nobody has used for `after_ms`, so that the app-server unloads them. Their conversations
    /// stay with Codex and can be read; an input loads them again (wake).
    pub fn hibernateIdle(s: *CodexSessions, after_ms: i64) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const now = util.nowMs();
        var ready: std.ArrayList(Ready) = .empty;
        defer for (ready.items) |x| x.rpc.?.unref();
        {
            s.lock();
            defer s.unlock();
            for (s.inner.threads.values()) |t| {
                if (!t.mayHibernate(now, after_ms)) continue;
                const rpc = s.inner.rpcOf(t.account) orelse continue;
                if (!rpc.open()) continue;
                t.hibernated = now;
                t.leaving = true;
                ready.append(a, .{ .id = a.dupe(u8, t.id) catch oom(), .serial = t.serial, .rpc = rpc.ref() }) catch oom();
            }
        }
        if (ready.items.len == 0) return;
        s.changed();
        for (ready.items) |x| {
            switch (try request(x.rpc.?, a, "thread/unsubscribe", obj(a, .{ .threadId = x.id }))) {
                .ok => {},
                .err => |f| log("could not leave the thread {s} {s}", .{ x.id, f.message() }),
            }
            log("hibernated Codex's thread {s}", .{x.id});
            // An input that came meanwhile waited for this.
            const wakes = blk: {
                s.lock();
                defer s.unlock();
                const t = s.inner.thread(x.id, x.serial) orelse break :blk false;
                t.leaving = false;
                break :blk t.waking or t.queue.items.len > 0;
            };
            if (wakes) s.wakeNow(x.id, x.serial);
        }
        try s.save();
        s.changed();
    }

    /// `session.wake`, or an input to a hibernated thread: loads it again, once however often it is asked for.
    pub fn wake(s: *CodexSessions, session_id: []const u8) void {
        var serial: u64 = 0;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.threads.get(session_id) orelse return;
            if (t.hibernated == null or t.waking) return;
            t.waking = true;
            state.setStr(s.gpa, &t.resume_error, null);
            // Once it has been left (hibernateIdle).
            if (t.leaving) return;
            serial = t.serial;
        }
        s.changed();
        s.wakeNow(session_id, serial);
    }

    fn wakeNow(s: *CodexSessions, id: []const u8, serial: u64) void {
        var account: []u8 = undefined;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            t.waking = true;
            account = dupe(s.gpa, t.account);
        }
        s.changed();
        const owned = dupe(s.gpa, id);
        if (!s.spawn(wakeTask, .{ s, owned, serial, account })) {
            s.gpa.free(owned);
            s.gpa.free(account);
        }
    }

    fn wakeTask(s: *CodexSessions, id: []u8, serial: u64, account: []u8) Io.Cancelable!void {
        defer s.gpa.free(id);
        defer s.gpa.free(account);
        var arena = s.scratch();
        defer arena.deinit();
        var why: Why = .{};
        const rpc = s.ensure(arena.allocator(), account, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("could not load the thread {s} {s}", .{ id, why.text });
                s.wakeFailed(id, serial, why.text);
                return;
            },
        };
        defer rpc.unref();
        // The connection opened just now may have loaded it already.
        const still = blk: {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse break :blk false;
            break :blk t.hibernated != null and t.waking;
        };
        if (still) try s.resumeThread(rpc, id, serial);
    }

    /// The thread stays hibernated and keeps the inputs sent to it; the screen says why, and can try again.
    fn wakeFailed(s: *CodexSessions, id: []const u8, serial: u64, e: []const u8) void {
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| {
                t.waking = false;
                const text = std.fmt.allocPrint(s.gpa, "Codex のスレッドを読み込み直せませんでした：{s}", .{e}) catch oom();
                if (t.resume_error) |old| s.gpa.free(old);
                t.resume_error = text;
            }
        }
        s.changed();
    }

    // ---- the connection ----

    /// The connection to the app-server of `account`, opened (and the app-server started) if need be. The caller
    /// `unref`s it. On error.Failed, `why` says why (in `a`).
    pub fn ensure(s: *CodexSessions, a: Allocator, account: []const u8, why: *Why) Error!*Rpc {
        var gate: *Gate = undefined;
        var start = false;
        {
            s.lock();
            defer s.unlock();
            const server = s.inner.server(s.gpa, account);
            if (server.rpc) |rpc| {
                if (rpc.open()) return rpc.ref();
            }
            if (server.opening) |g| {
                gate = g.ref();
            } else {
                gate = Gate.create(s.gpa);
                server.opening = gate.ref();
                start = true;
            }
        }
        defer gate.release();
        if (start) {
            const owned = dupe(s.gpa, account);
            const task_gate = gate.ref();
            if (!s.spawn(openTask, .{ s, task_gate, owned })) {
                s.openingDone(owned);
                s.gpa.free(owned);
                task_gate.release();
                gate.fail(NOT_CONNECTED);
                gate.done.set(s.io);
            }
        }
        try gate.done.wait(s.io);
        if (gate.rpc) |rpc| return rpc.ref();
        return failWith(why, a.dupe(u8, gate.err orelse NOT_CONNECTED) catch oom());
    }

    fn openingDone(s: *CodexSessions, account: []const u8) void {
        s.lock();
        defer s.unlock();
        const server = s.inner.server(s.gpa, account);
        if (server.opening) |g| {
            g.release();
            server.opening = null;
        }
    }

    fn openTask(s: *CodexSessions, gate: *Gate, account: []u8) Io.Cancelable!void {
        defer {
            gate.done.set(s.io);
            gate.release();
            s.gpa.free(account);
        }
        var arena = s.scratch();
        defer arena.deinit();
        var why: Why = .{};
        const opened = s.open(arena.allocator(), account, &why);
        s.openingDone(account);
        if (opened) |rpc| {
            gate.rpc = rpc;
        } else |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => gate.fail(why.text),
        }
    }

    fn open(s: *CodexSessions, a: Allocator, account: []const u8, why: *Why) Error!*Rpc {
        var stopping: ?*Gate = null;
        {
            s.lock();
            defer s.unlock();
            if (s.inner.server(s.gpa, account).stopping) |g| stopping = g.ref();
        }
        if (stopping) |g| {
            defer g.release();
            try g.done.wait(s.io);
        }
        var connection: u64 = 0;
        var had_limits = false;
        {
            s.lock();
            defer s.unlock();
            s.inner.connection += 1;
            connection = s.inner.connection;
            const server = s.inner.server(s.gpa, account);
            server.connection = connection;
            server.limits_updated = false;
            had_limits = server.limits != null;
            server.setLimits(s.gpa, null);
        }
        if (had_limits) s.changed();
        const server = s.o.vtable.startServer(s.o.ctx, a, account, why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => return error.Failed,
        };
        if (server.started) {
            s.lock();
            defer s.unlock();
            s.inner.server(s.gpa, account).started_here = true;
        }
        // Until it is connected there are no threads loaded in it for it to say anything about.
        const link = s.gpa.create(Link) catch oom();
        link.* = .{ .sessions = s, .connection = connection };
        {
            s.lock();
            defer s.unlock();
            s.links.append(s.gpa, link) catch oom();
        }
        const connected = Rpc.connect(s.gpa, s.io, s.group, a, server.socket, s.o.version, .{ .ctx = link, .call = heard }) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
        };
        const rpc = switch (connected) {
            .ok => |x| x,
            .err => |e| return failWith(why, e),
        };
        errdefer {
            rpc.close();
            rpc.unref();
        }
        link.connected.store(true, .seq_cst);
        if (!rpc.open()) return failWith(why, "Codex との接続が切れました。");
        // Codex reads them from OpenAI's servers: the threads load meanwhile.
        const limits_after = rpc.sent.load(.seq_cst) + 1;
        {
            const asked = rpc.follow("account/rateLimits/read", .null, limits_after) catch oom();
            const theirs = rpc.ref();
            if (!s.spawn(readLimits, .{ s, theirs, connection, asked })) {
                theirs.discard(asked);
                theirs.unref();
            }
        }
        // A hibernated thread stays unloaded, unless an input waits for it.
        const default = s.defaultAccount(a);
        var threads: std.ArrayList(Ready) = .empty;
        {
            s.lock();
            defer s.unlock();
            const x = s.inner.server(s.gpa, account);
            if (x.rpc) |old| old.unref();
            x.rpc = rpc.ref();
            x.retry_ms = state.RETRY_MIN;
            if (std.mem.eql(u8, account, default)) s.inner.list_failed_at = null;
            for (s.inner.threads.values()) |t| {
                if (!std.mem.eql(u8, t.account, account) or !t.needsConnection()) continue;
                if (t.hibernated != null) t.waking = true;
                threads.append(a, .{ .id = a.dupe(u8, t.id) catch oom(), .serial = t.serial }) catch oom();
            }
        }
        // After the read of the limits, which follows the first request made on the connection.
        const models_after = limits_after + @as(u32, @intCast(@max(threads.items.len, 1)));
        rpc.reads_queued.store(models_after + 1, .seq_cst);
        {
            var resumes: Io.Group = .init;
            defer resumes.cancel(s.io);
            for (threads.items) |t| {
                resumes.concurrent(s.io, resumeThread, .{ s, rpc, t.id, t.serial }) catch try s.resumeThread(rpc, t.id, t.serial);
            }
            try resumes.await(s.io);
        }
        // A retry that came while the threads were loading found this connection still opening, and left it at that.
        if (!rpc.open()) s.retryLater(account);
        s.changed();
        {
            // With no thread loaded, the models are asked after the caller's first request, behind the limits.
            const first = rpc.follow("model/list", obj(a, .{ .cursor = @as(?[]const u8, null) }), if (threads.items.len == 0) limits_after else 0) catch oom();
            const theirs = rpc.ref();
            if (!s.spawn(readModelsTask, .{ s, theirs, first })) {
                theirs.discard(first);
                theirs.unref();
            }
        }
        return rpc;
    }

    /// What the app-server says, on the connection it says it on.
    fn heard(ctx: *anyopaque, rpc: *Rpc, incoming: rpc_mod.Incoming) void {
        const link: *Link = @ptrCast(@alignCast(ctx));
        const s = link.sessions;
        switch (incoming) {
            .notification => |n| {
                if (std.mem.eql(u8, n.method, "account/rateLimits/updated")) {
                    s.takeUpdatedLimits(link.connection, n.params.get("rateLimits"));
                } else s.onNotification(rpc, n.method, n.params);
            },
            .request => |r| if (link.connected.load(.seq_cst)) s.onRequest(rpc, r.id, r.method, r.params),
            .closed => if (link.connected.load(.seq_cst)) s.onClosed(rpc),
        }
    }

    fn readModelsTask(s: *CodexSessions, rpc: *Rpc, first: *rpc_mod.Pending) Io.Cancelable!void {
        defer rpc.unref();
        try s.readModelsFrom(rpc, first);
    }

    /// Reads the models Codex offers (model/list), and tells when they changed. A Codex without model/list offers none.
    fn readModels(s: *CodexSessions, rpc: *Rpc) Io.Cancelable!void {
        return s.readModelsFrom(rpc, null);
    }

    /// `first`: the request for the first page, prepared when the connection was made.
    fn readModelsFrom(s: *CodexSessions, rpc: *Rpc, first: ?*rpc_mod.Pending) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const listed = switch (try listModelsAfter(rpc, a, first)) {
            .ok => |x| x,
            .err => |f| return log("could not read the models of Codex {s}", .{f.message()}),
        };
        var new: ?*state.Models = null;
        if (listed.len > 0) {
            const m = s.gpa.create(state.Models) catch oom();
            m.* = .{ .arena = .init(s.gpa), .list = &.{} };
            const into = m.arena.allocator();
            const out = into.alloc(p.AgentModel, listed.len) catch oom();
            for (listed, out) |x, *o| o.* = clone(into, x.agentModel()) catch oom();
            m.list = out;
            new = m;
        }
        var is_changed = false;
        {
            s.lock();
            defer s.unlock();
            const old = s.inner.models;
            const before: ?[]const u8 = if (old) |m| jsonText(a, m.list) else null;
            const after: ?[]const u8 = if (new) |m| jsonText(a, m.list) else null;
            is_changed = if (before != null and after != null) !std.mem.eql(u8, before.?, after.?) else (before == null) != (after == null);
            if (old) |m| m.destroy(s.gpa);
            s.inner.models = new;
        }
        if (is_changed) s.o.vtable.modelsChanged(s.o.ctx);
    }

    /// Reads the models Codex offers before any session of it has run, over the default account's app-server, which is
    /// left again.
    pub fn readModelsNow(s: *CodexSessions, arena: Allocator, why: *Why) Error!void {
        s.hold();
        var connected = true;
        {
            defer s.release();
            const rpc = s.ensure(arena, s.defaultAccount(arena), why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => null,
            };
            if (rpc) |x| {
                defer x.unref();
                try s.readModels(x);
            } else connected = false;
        }
        try s.leaveIfUnused();
        if (!connected) return error.Failed;
    }

    fn connectInBackground(s: *CodexSessions, account: []const u8) void {
        const owned = dupe(s.gpa, account);
        if (!s.spawn(connectTask, .{ s, owned })) s.gpa.free(owned);
    }

    fn connectTask(s: *CodexSessions, account: []u8) Io.Cancelable!void {
        defer s.gpa.free(account);
        var arena = s.scratch();
        defer arena.deinit();
        var why: Why = .{};
        const rpc = s.ensure(arena.allocator(), account, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("cannot connect to the app-server of Codex's account {s} {s}", .{ account, why.text });
                s.retryLater(account);
                return;
            },
        };
        rpc.unref();
    }

    fn retryLater(s: *CodexSessions, account: []const u8) void {
        var ms: u64 = 0;
        {
            s.lock();
            defer s.unlock();
            const needed = for (s.inner.threads.values()) |t| {
                if (std.mem.eql(u8, t.account, account) and t.needsConnection()) break true;
            } else false;
            const server = s.inner.server(s.gpa, account);
            if (server.retry_timer or !needed) return;
            ms = server.retry_ms;
            server.retry_ms = @min(ms * 2, state.RETRY_MAX);
            server.retry_timer = true;
        }
        const owned = dupe(s.gpa, account);
        if (!s.spawn(retryTask, .{ s, owned, ms })) s.gpa.free(owned);
    }

    fn retryTask(s: *CodexSessions, account: []u8, ms: u64) Io.Cancelable!void {
        defer s.gpa.free(account);
        try s.io.sleep(.fromMilliseconds(@intCast(ms)), .awake);
        {
            s.lock();
            defer s.unlock();
            s.inner.server(s.gpa, account).retry_timer = false;
        }
        s.connectInBackground(account);
    }

    fn onClosed(s: *CodexSessions, rpc: *Rpc) void {
        var arena = s.scratch();
        defer arena.deinit();
        var account: []const u8 = "";
        {
            s.lock();
            defer s.unlock();
            const found = for (s.inner.servers.keys(), s.inner.servers.values()) |k, x| {
                if (x.rpc == rpc) {
                    x.rpc = null;
                    rpc.unref();
                    break k;
                }
            } else return;
            account = arena.allocator().dupe(u8, found) catch oom();
            for (s.inner.threads.values()) |t| {
                if (!std.mem.eql(u8, t.account, account)) continue;
                // Loaded again with the connection when an input waits for it.
                if (t.hibernated != null) {
                    t.waking = false;
                    continue;
                }
                // Kept when the connection ends before the thread is loaded again.
                t.was_active = t.was_active or t.active();
                t.status = .unknown;
                t.pendingClear(s.gpa);
                state.setStr(s.gpa, &t.turn_id, null);
                t.resume_timer = null;
            }
        }
        log("the connection to the app-server of Codex's account {s} ended", .{account});
        s.changed();
        s.retryLater(account);
    }

    fn resumeInBackground(s: *CodexSessions, rpc: *Rpc, id: []const u8, serial: u64) void {
        const owned = dupe(s.gpa, id);
        const theirs = rpc.ref();
        if (!s.spawn(resumeTask, .{ s, theirs, owned, serial })) {
            theirs.unref();
            s.gpa.free(owned);
        }
    }

    fn resumeTask(s: *CodexSessions, rpc: *Rpc, id: []u8, serial: u64) Io.Cancelable!void {
        defer s.gpa.free(id);
        defer rpc.unref();
        try s.resumeThread(rpc, id, serial);
    }

    /// Loads a thread into this connection, and catches up with what happened while it was away.
    fn resumeThread(s: *CodexSessions, rpc: *Rpc, id: []const u8, serial: u64) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| t.resume_timer = null;
        }
        const f = try s.tryResume(arena.allocator(), rpc, id, serial) orelse return;
        if (isFailure(f, "no rollout found")) {
            log("Codex no longer has the thread {s}", .{id});
            try s.forget(id, serial, "gone");
            return;
        }
        log("could not load the thread {s} {s}", .{ id, f.message() });
        const asleep = blk: {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse break :blk false;
            break :blk t.hibernated != null;
        };
        if (asleep) s.wakeFailed(id, serial, f.message()) else s.retryResume(rpc, id, serial);
    }

    /// Null: it is loaded.
    fn tryResume(s: *CodexSessions, a: Allocator, rpc: *Rpc, id: []const u8, serial: u64) Io.Cancelable!?Failure {
        // A chat goes on with its settings: thread/resume would give it the person's. Gasho's MCP server is given
        // again to a thread started with it.
        var params = obj(a, .{ .threadId = id, .excludeTurns = true });
        if (s.isChat(id)) chat.codexChatParams(a, &params) catch oom();
        switch (try s.keepSubtask(a, id, rpc, &params)) {
            .ok => {},
            .err => |e| return .{ .other = e },
        }
        _ = s.addMcp(a, s.toolsAgain(id), id, &params);
        const r = switch (try request(rpc, a, "thread/resume", params)) {
            .ok => |v| v,
            .err => |f| return f,
        };
        const thread = r.get("thread") orelse .null;
        var active = false;
        var stopped = false;
        var named: ?[]const u8 = null;
        {
            s.lock();
            defer s.unlock();
            // What ran in the background is no longer known: the app-server may have started again without it.
            s.inner.removeAgentsOf(s.gpa, id);
            if (s.inner.thread(id, serial)) |t| {
                state.callsClear(s.gpa, &t.calls);
                state.tasksClear(s.gpa, &t.background);
                t.applyThread(s.gpa, thread, r);
                // Its first message went while gasho-daemon was away, or from another of Codex's clients.
                if (strAt(thread, "preview")) |preview| {
                    if (preview.len > 0) named = t.nameAfter(s.gpa, a, preview);
                }
                active = t.active();
                stopped = t.was_active and t.status == .idle;
            }
        }
        if (named) |name| s.tellName(rpc, id, name);
        // The turn it works in, or the one it was working in, with how that ended.
        var turn: ?Value = null;
        if (active or stopped) {
            switch (try lastTurn(rpc, a, id)) {
                .ok => |x| turn = x,
                .err => |f| return f,
            }
        }
        if (active) {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| state.setStr(s.gpa, &t.turn_id, if (turn) |x| goingOn(x) else null);
        }
        _ = try s.describe(id, serial);
        if (try s.catchUp(a, rpc, id, serial, turn)) |f| return f;
        if (try s.recheckSent(a, rpc, id, serial)) |f| return f;
        var said: ?[]const u8 = null;
        var woke = false;
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| {
                t.was_active = false;
                t.resume_retry_ms = state.RETRY_MIN;
                woke = t.hibernated != null;
                t.hibernated = null;
                // Counted as launched now, as Claude Code's sessions are once woken.
                if (woke) t.launched_at = util.nowMs();
                t.waking = false;
                state.setStr(s.gpa, &t.resume_error, null);
                if (t.said) |x| said = summaryOf(a, a.dupe(u8, x) catch oom());
            }
        }
        if (woke) log("Codex's thread {s} is loaded again", .{id});
        // The end of the turn is kept before it is told, so that it is told once.
        if (woke or stopped) try s.save();
        const switched = blk: {
            s.lock();
            defer s.unlock();
            break :blk state.setRemove(s.gpa, &s.inner.switched, id);
        };
        if (stopped) {
            const status: []const u8 = if (turn) |x| strAt(x, "status") orelse "" else "";
            var name: []const u8 = "StopFailure";
            var summary: ?[]const u8 = null;
            if (switched) {
                summary = summaryOf(a, STOPPED_BY_SWITCH);
            } else if (std.mem.eql(u8, status, "interrupted")) {
                summary = summaryOf(a, TURN_CUT);
            } else if (std.mem.eql(u8, status, "failed")) {
                summary = summaryOf(a, map.errorMessage(turn.?));
            } else {
                name = "Stop";
                summary = said;
            }
            s.event(id, serial, name, summary, null);
        }
        s.flushInBackground(id, serial);
        return null;
    }

    /// An input marked `recheck`: taken off the queue if a turn started with it once sending it began, so that it is
    /// not sent twice; sent as any other otherwise.
    fn recheckSent(s: *CodexSessions, a: Allocator, rpc: *Rpc, id: []const u8, serial: u64) Io.Cancelable!?Failure {
        var q: Input = .{};
        var at: i64 = 0;
        var once = false;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return null;
            const front = t.front() orelse return null;
            if (!front.v.recheck) return null;
            once = state.kindOf(front.v.text, front.v.shell) != .message;
            q = clone(a, front.v) catch oom();
            at = front.v.typing_at orelse 0;
        }
        // A command for the shell or a compaction leaves no message to look for, and may have run: not sent again.
        if (once) {
            const popped = blk: {
                s.lock();
                defer s.unlock();
                const t = s.inner.thread(id, serial) orelse break :blk false;
                const front = t.front() orelse break :blk false;
                if (!front.v.recheck) break :blk false;
                t.popFront(s.gpa);
                break :blk true;
            };
            if (popped) {
                log("the input to {s} may have run before gasho-daemon knew it; it is not sent again", .{id});
                s.event(id, serial, "StopFailure", summaryOf(a, MAY_HAVE_RUN), null);
                try s.save();
            }
            return null;
        }
        const params = obj(a, .{ .threadId = id, .limit = @as(i64, 5), .sortDirection = "desc", .itemsView = "summary" });
        const taken = switch (try request(rpc, a, "thread/turns/list", params)) {
            .ok => |r| state.sentSince(a, r, q, at),
            .err => |f| if (isFailure(f, "not materialized")) false else return f,
        };
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return null;
            const front = t.front() orelse return null;
            if (!front.v.recheck) return null;
            if (taken) {
                t.popFront(s.gpa);
            } else {
                front.v.recheck = false;
                front.v.typing_at = null;
            }
        }
        if (taken) log("Codex took the input for {s} before gasho-daemon knew it; it is not sent again", .{id});
        try s.save();
        return null;
    }

    /// Tells Codex the name a thread took from its first message, so that its own lists show it too.
    fn tellName(s: *CodexSessions, rpc: *Rpc, id: []const u8, name: []const u8) void {
        log("Codex's thread {s} is named \"{s}\" after its first message", .{ id, name });
        const owned_id = dupe(s.gpa, id);
        const owned_name = dupe(s.gpa, name);
        const theirs = rpc.ref();
        if (!s.spawn(tellNameTask, .{ s, theirs, owned_id, owned_name })) {
            theirs.unref();
            s.gpa.free(owned_id);
            s.gpa.free(owned_name);
        }
    }

    fn tellNameTask(s: *CodexSessions, rpc: *Rpc, id: []u8, name: []u8) Io.Cancelable!void {
        defer {
            rpc.unref();
            s.gpa.free(id);
            s.gpa.free(name);
        }
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        switch (try request(rpc, a, "thread/name/set", obj(a, .{ .threadId = @as([]const u8, id), .name = @as([]const u8, name) }))) {
            .ok => {},
            .err => |f| log("could not name the thread {s} {s}", .{ id, f.message() }),
        }
        try s.save();
        s.changed();
    }

    /// Loads a thread again after a while: the others on the connection work, so the connection stays.
    fn retryResume(s: *CodexSessions, rpc: *Rpc, id: []const u8, serial: u64) void {
        var ms: u64 = 0;
        var timer: u64 = 0;
        {
            s.lock();
            defer s.unlock();
            if (!s.inner.rpcIs(rpc)) return;
            const t = s.inner.thread(id, serial) orelse return;
            t.status = .unknown;
            state.setStr(s.gpa, &t.turn_id, null);
            ms = t.resume_retry_ms;
        }
        s.changed();
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            s.inner.timers += 1;
            timer = s.inner.timers;
            t.resume_timer = timer;
            t.resume_retry_ms = @min(t.resume_retry_ms * 2, state.RETRY_MAX);
        }
        const owned = dupe(s.gpa, id);
        const theirs = rpc.ref();
        if (!s.spawn(retryResumeTask, .{ s, theirs, owned, serial, timer, ms })) {
            theirs.unref();
            s.gpa.free(owned);
        }
    }

    fn retryResumeTask(s: *CodexSessions, rpc: *Rpc, id: []u8, serial: u64, timer: u64, ms: u64) Io.Cancelable!void {
        defer s.gpa.free(id);
        defer rpc.unref();
        try s.io.sleep(.fromMilliseconds(@intCast(ms)), .awake);
        const again = blk: {
            s.lock();
            defer s.unlock();
            const same = s.inner.rpcIs(rpc);
            const t = s.inner.thread(id, serial) orelse break :blk false;
            if (t.resume_timer != timer) break :blk false;
            t.resume_timer = null;
            break :blk same;
        };
        if (again) try s.resumeThread(rpc, id, serial);
    }

    // ---- what the app-server says ----

    fn onNotification(s: *CodexSessions, rpc: *Rpc, method: []const u8, params: Value) void {
        const id = strAt(params, "threadId") orelse return;
        {
            s.lock();
            const is_agent = s.inner.agents.contains(id);
            s.unlock();
            if (is_agent) return s.onAgent(id, method, params);
        }
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var said: state.Said = .{};
        var flush_ = false;
        var save_ = false;
        var resume_ = false;
        var days: ?[]const DayTokens = null;
        var serial: u64 = 0;
        {
            s.lock();
            defer s.unlock();
            const still = s.inner.rpcIs(rpc);
            const t = s.inner.threads.get(id) orelse return;
            var spawned_agents: []const state.Spawned = &.{};
            const eql = struct {
                fn eql(x: []const u8, y: []const u8) bool {
                    return std.mem.eql(u8, x, y);
                }
            }.eql;
            if (eql(method, "thread/status/changed")) {
                const active = t.active();
                t.status = map.sessionStatusOf(params.get("status"));
                // Decided now, with the status: an input that comes once it shows idle sends itself, and a task for
                // an empty queue, run late, would take that input from it (Rust's tests run one task at a time).
                flush_ = t.queue.items.len > 0;
                save_ = t.active() != active;
            } else if (eql(method, "thread/name/updated")) {
                const name = strAt(params, "threadName");
                if (name) |n| if (n.len > 0) {
                    t.auto_name = false;
                };
                t.setName(s.gpa, name);
                save_ = true;
            } else if (eql(method, "thread/settings/updated")) {
                const settings = params.get("threadSettings") orelse .null;
                t.access = kept.accessOfCodex(settings);
                const fast = t.fast;
                const plan = t.plan;
                t.noteSwitches(settings);
                save_ = t.fast != fast or t.plan != plan;
            } else if (eql(method, "thread/tokenUsage/updated")) {
                const usage = params.get("tokenUsage") orelse .null;
                const now = util.nowMs();
                if (tokens.contextOf(t.context, usage, now)) |c| t.context = c;
                const seen = tokens.usageOfBreakdown(usage.get("total") orelse .null);
                if (t.usage == null) t.usage = ThreadUsage.awaiting(s.gpa, &.{}) catch oom();
                const counted = &t.usage.?;
                if (counted.report(s.gpa, seen, now) catch oom()) {
                    days = clone(a, counted.days(a) catch oom()) catch oom();
                    save_ = true;
                }
            } else if (eql(method, "thread/closed")) {
                // Unloaded because Gasho left it to hibernate it: an input loads it again. Or giveOrchestration does.
                if (t.hibernated != null or t.leaving) return;
                if (!still) return;
                resume_ = true;
            } else if (eql(method, "turn/started")) {
                state.setClear(s.gpa, &t.told);
                t.turns_started += 1;
                t.spent = false;
                state.setStr(s.gpa, &t.turn_id, if (params.get("turn")) |x| strAt(x, "id") else null);
                state.setStr(s.gpa, &t.said, null);
                t.last_activity_at = util.nowMs();
                const text: ?[]const u8 = if (t.sent_text) |x| a.dupe(u8, x) catch oom() else null;
                state.setStr(s.gpa, &t.sent_text, null);
                said.events.append(a, .{ .event = "UserPromptSubmit", .summary = summaryOf(a, text) }) catch oom();
            } else if (eql(method, "turn/completed")) {
                said = state.onTurnEnd(s.gpa, a, t, params.get("turn") orelse .null);
            } else if (eql(method, "item/started")) {
                const item = clone(a, params.get("item") orelse .null) catch oom();
                if (strAt(item, "type")) |kind| {
                    if (eql(kind, "commandExecution") or eql(kind, "fileChange")) {
                        t.itemPut(s.gpa, map.textOf(a, item.get("id")) catch oom(), item);
                    }
                }
                said.appended = t.addEntries(s.gpa, a, map.entriesOfItem(a, item, true) catch oom());
                if (state.toolStarted(s.gpa, a, &t.calls, item)) |x| said.events.append(a, x) catch oom();
                if (state.commandOf(a, item)) |c| said.commands.append(a, c) catch oom();
            } else if (eql(method, "item/completed")) {
                const item = clone(a, params.get("item") orelse .null) catch oom();
                const item_id = map.textOf(a, item.get("id")) catch oom();
                t.itemRemove(s.gpa, item_id);
                state.taskRemove(s.gpa, &t.background, item_id);
                spawned_agents = state.spawned(s.gpa, a, item, id);
                for (spawned_agents) |x| state.taskPut(s.gpa, &t.background, x.id, x.agent.task(x.id));
                if (strAt(item, "type")) |kind| {
                    if (eql(kind, "agentMessage") or eql(kind, "plan")) {
                        if (strAt(item, "text")) |text| if (text.len > 0) state.setStr(s.gpa, &t.said, text);
                    }
                }
                t.last_activity_at = util.nowMs();
                if (state.checkedCard(a, item)) |source| t.cards.add(s.gpa, source) catch oom();
                said.appended = t.addEntries(s.gpa, a, map.entriesOfItem(a, item, false) catch oom());
                if (state.toolEnded(s.gpa, a, &t.calls, item, t.turn_id != null)) |x| said.events.append(a, x) catch oom();
            } else if (eql(method, "serverRequest/resolved")) {
                // Answered here, in a terminal, or by another client.
                const request_id = map.textOf(a, params.get("requestId")) catch oom();
                const key = std.fmt.allocPrint(a, "codex-{s}", .{request_id}) catch oom();
                if (!t.pendingRemove(s.gpa, key)) return;
            } else return;
            serial = t.serial;
            for (spawned_agents) |x| {
                if (s.inner.agents.getPtr(x.id)) |slot| {
                    slot.*.destroy(s.gpa);
                    slot.* = x.agent;
                } else s.inner.agents.put(s.gpa, dupe(s.gpa, x.id), x.agent) catch oom();
            }
        }
        if (resume_) return s.resumeInBackground(rpc, id, serial);
        s.tellSaid(a, id, serial, said);
        if (days) |d| s.o.vtable.tokens(s.o.ctx, id, d);
        if (flush_) s.flushInBackground(id, serial);
        if (save_) _ = s.spawn(save, .{s});
        s.changed();
    }

    fn readLimits(s: *CodexSessions, rpc: *Rpc, connection: u64, pending: *rpc_mod.Pending) Io.Cancelable!void {
        defer rpc.unref();
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const got: ?Value = switch (rpc.take(a, pending) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
        }) {
            .ok => |v| v,
            .err => |f| blk: {
                log("Codex did not tell the usage limits of its plan {s}", .{f.message()});
                break :blk null;
            },
        };
        s.takeReadLimits(connection, got);
    }

    /// account/rateLimits/read on the app-server of `account` the sessions are connected to (usage.get); null while
    /// there is no connection to it, which this does not open.
    pub fn readLimitsNow(s: *CodexSessions, arena: Allocator, account: []const u8) Io.Cancelable!?ConfigRead {
        const rpc = blk: {
            s.lock();
            defer s.unlock();
            const x = s.inner.rpcOf(account) orelse return null;
            if (!x.open()) return null;
            break :blk x.ref();
        };
        defer rpc.unref();
        return switch (try request(rpc, arena, "account/rateLimits/read", .null)) {
            .ok => |v| .{ .ok = v },
            .err => |f| .{ .err = f.message() },
        };
    }

    fn serverOfConnection(s: *CodexSessions, connection: u64) ?*state.Server {
        for (s.inner.servers.values()) |x| if (x.connection == connection) return x;
        return null;
    }

    /// The answer to account/rateLimits/read on the connection numbered `connection` (null when it failed). It is left
    /// out when it comes from an older connection, and gives only the plan once account/rateLimits/updated told the
    /// limits after it was sent; otherwise the limits are what it tells, none when it tells none.
    pub fn takeReadLimits(s: *CodexSessions, connection: u64, got: ?Value) void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        {
            s.lock();
            defer s.unlock();
            const server = s.serverOfConnection(connection) orelse return;
            const read: ?p.CodexLimits = if (got) |r| limits.limitsOf(limits.snapshotOfRead(r), null, util.nowMs()) else null;
            var new = read;
            if (server.limits_updated) {
                if (server.limits) |old| {
                    var updated = old;
                    if (updated.plan == null) updated.plan = if (read) |x| x.plan else null;
                    new = updated;
                }
            }
            if (std.mem.eql(u8, jsonText(a, server.limits), jsonText(a, new))) return;
            server.setLimits(s.gpa, new);
        }
        s.changed();
    }

    /// account/rateLimits/updated on the connection numbered `connection`: a snapshot of another limit, or one without
    /// windows, keeps the limits known before.
    pub fn takeUpdatedLimits(s: *CodexSessions, connection: u64, snapshot: ?Value) void {
        {
            s.lock();
            defer s.unlock();
            const server = s.serverOfConnection(connection) orelse return;
            const new = limits.limitsOf(snapshot, server.limits, util.nowMs()) orelse return;
            server.setLimits(s.gpa, new);
            server.limits_updated = true;
        }
        s.changed();
    }

    /// Sends what a thread said: its new entries, then its events.
    fn tellSaid(s: *CodexSessions, a: Allocator, id: []const u8, serial: u64, said: state.Said) void {
        s.appended(a, id, serial, said.appended);
        for (said.events.items) |e| s.event(id, serial, e.event, e.summary, e.tool);
        for (said.commands.items) |c| s.o.vtable.command(s.o.ctx, id, c);
        if (said.ended) |reply| s.o.vtable.turnEnded(s.o.ctx, id, reply);
    }

    /// Tells the browsers of the entries appended to a thread's conversation, and of the turns they began (after them).
    /// The turns are known only once the conversation has been read.
    pub fn appended(s: *CodexSessions, a: Allocator, id: []const u8, serial: u64, given: []const Entry) void {
        if (given.len == 0) return;
        const entries = clone(a, given) catch oom();
        const out = a.dupe(Entry, entries) catch oom();
        // Checked without the lock, and sent in the order they came here: what was said while the connection was gone
        // (catchUp) is read beside what comes on the new one.
        var placed: cards_of.Placed = .{};
        var in_order: ?cards_of.InOrder = null;
        var box: ?*state.OrderBox = null;
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| {
                placed = t.cards.placed(a, out) catch oom();
                box = t.order.ref();
                in_order = t.order.order.place();
            }
        }
        placed.attach(a, out) catch oom();
        if (in_order) |o| o.wait(s.io);
        var began: []const p.TranscriptTurn = &.{};
        const any = for (out) |e| {
            if (e.role != .assistant) break true;
        } else false;
        if (any) {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| {
                if (t.transcript) |k| {
                    const all = turns_mod.turnsOf(a, k.entries.items) catch oom();
                    began = clone(a, turns_mod.begunBy(a, all, out) catch oom()) catch oom();
                }
            }
        }
        s.o.vtable.append(s.o.ctx, id, out);
        for (began) |turn| s.o.vtable.turn(s.o.ctx, id, turn);
        if (in_order) |o| o.release(s.io);
        if (box) |b| b.release(s.gpa);
    }

    /// What a subagent says: its tools are told as those of the thread that started it; while it works, it is listed
    /// among that thread's work in the background.
    fn onAgent(s: *CodexSessions, id: []const u8, method: []const u8, params: Value) void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var parent: []const u8 = "";
        var serial: u64 = 0;
        var events: std.ArrayList(state.Told) = .empty;
        {
            s.lock();
            defer s.unlock();
            const agent = s.inner.agents.get(id) orelse return;
            const t = s.inner.threads.get(agent.parent) orelse return;
            const item = params.get("item") orelse .null;
            if (std.mem.eql(u8, method, "turn/started")) {
                state.setStr(s.gpa, &agent.turn, if (params.get("turn")) |x| strAt(x, "id") else null);
                if (!t.background.contains(id)) state.taskPut(s.gpa, &t.background, id, agent.task(id));
            } else if (std.mem.eql(u8, method, "turn/completed")) {
                state.setStr(s.gpa, &agent.turn, null);
                // The thread that started it may still be working: its tools end with its turn. An interrupted turn
                // completes none of them.
                var completed = false;
                if (params.get("turn")) |x| {
                    if (strAt(x, "status")) |v| completed = std.mem.eql(u8, v, "completed");
                }
                const ended: []const u8 = if (completed) "PostToolUse" else "PostToolUseFailure";
                for (agent.calls.values()) |c| {
                    events.append(a, .{
                        .event = ended,
                        .summary = a.dupe(u8, c.summary) catch oom(),
                        .tool = a.dupe(u8, c.tool) catch oom(),
                    }) catch oom();
                }
                state.callsClear(s.gpa, &agent.calls);
                state.taskRemove(s.gpa, &t.background, id);
            } else if (std.mem.eql(u8, method, "item/started")) {
                if (state.toolStarted(s.gpa, a, &agent.calls, item)) |x| events.append(a, x) catch oom();
            } else if (std.mem.eql(u8, method, "item/completed")) {
                if (state.toolEnded(s.gpa, a, &agent.calls, item, agent.turn != null)) |x| events.append(a, x) catch oom();
            } else return;
            parent = a.dupe(u8, agent.parent) catch oom();
            serial = t.serial;
        }
        for (events.items) |e| s.event(parent, serial, e.event, e.summary, e.tool);
        s.changed();
    }

    fn onRequest(s: *CodexSessions, rpc: *Rpc, id: Value, method: []const u8, params: Value) void {
        const thread_id = strAt(params, "threadId") orelse return;
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var answerable = false;
        const Notify = struct { serial: u64, tool: []const u8, summary: ?[]const u8 };
        var notify: ?Notify = null;
        {
            s.lock();
            defer s.unlock();
            // Another client's thread is that client's to answer.
            const t = s.inner.threads.get(thread_id) orelse return;
            var item: ?Value = null;
            if (strAt(params, "itemId")) |i| {
                if (t.items.get(i)) |x| item = x.value;
            }
            const pending = s.gpa.create(state.Pending) catch oom();
            pending.* = .{ .arena = .init(s.gpa), .req = undefined };
            const got = map.requestOf(pending.arena.allocator(), id, method, params, item, util.nowMs()) catch oom();
            if (got) |req| {
                pending.req = req;
                answerable = true;
                const key = req.info.id;
                if (state.setAdd(s.gpa, &t.notified, key)) {
                    notify = .{
                        .serial = t.serial,
                        .tool = a.dupe(u8, req.info.tool_name) catch oom(),
                        .summary = if (req.info.summary) |x| a.dupe(u8, x) catch oom() else null,
                    };
                }
                if (t.pending.getPtr(key)) |slot| {
                    slot.*.destroy(s.gpa);
                    slot.* = pending;
                } else t.pending.put(s.gpa, dupe(s.gpa, key), pending) catch oom();
            } else pending.destroy(s.gpa);
        }
        if (!answerable) {
            log("Codex asked {s}, which Gasho cannot answer", .{method});
            const message = std.fmt.allocPrint(a, "Gasho cannot answer {s}", .{method}) catch oom();
            rpc.respondError(a, id, NOT_SUPPORTED, message);
            return;
        }
        if (notify) |n| s.event(thread_id, n.serial, "Notification", n.summary, n.tool);
        s.changed();
    }

    // ---- sending ----

    /// Starts a turn with the next input, if the thread can take it.
    pub fn flush(s: *CodexSessions, a: Allocator, id: []const u8, serial: u64) Io.Cancelable!Sent {
        var out: Sent = .{};
        var rpc_: ?*Rpc = null;
        defer if (rpc_) |x| x.unref();
        var in: Input = .{};
        var gives = false;
        var cwd: []const u8 = "";
        var started: u64 = 0;
        var simplified = false;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return out;
            const rpc = s.inner.rpcOf(t.account) orelse return out;
            const front = t.front() orelse return out;
            if (t.sending or t.status != .idle or t.hibernated != null) return out;
            // Not until it is known whether Codex took it already.
            if (front.v.recheck) return out;
            rpc_ = rpc.ref();
            in = clone(a, front.v) catch oom();
            t.sending = true;
            state.setStr(s.gpa, &t.sent_text, in.text);
            front.v.typing_at = util.nowMs();
            if (in.simplify) |on| t.simplify = if (on) true else null;
            simplified = t.simplify == true;
            // Not again when an input before it, which waited too, was given them.
            gives = in.orchestration == true and !t.tools.orchestration;
            cwd = a.dupe(u8, t.cwd) catch oom();
            started = t.turns_started;
        }
        const rpc = rpc_.?;
        try s.save();
        if (gives) {
            if (try s.giveOrchestration(a, rpc, id, serial)) |why| {
                log("could not give Codex's thread {s} the orchestration tools {s}", .{ id, why });
                out.left.append(a, .{ .field = .orchestration, .why = input_words.notGiven(a, why) catch oom() }) catch oom();
                // Not even loaded again without them: the input waits until it is.
                const waits = blk: {
                    s.lock();
                    defer s.unlock();
                    const t = s.inner.thread(id, serial) orelse break :blk false;
                    const waits = t.hibernated != null;
                    if (waits) {
                        t.sending = false;
                        state.setStr(s.gpa, &t.sent_text, null);
                    }
                    if (t.front()) |q| {
                        q.v.orchestration = null;
                        if (waits) q.v.typing_at = null;
                    }
                    break :blk waits;
                };
                if (waits) {
                    try s.save();
                    return out;
                }
            }
        }
        try s.switchFor(a, rpc, id, serial, in, &out.left);
        const kind = state.kindOf(in.text, in.shell);
        const once = kind != .message;
        const Result = union(enum) { ok: Started, err: Failure };
        const r: Result = switch (kind) {
            .shell => |command| switch (try request(rpc, a, "thread/shellCommand", obj(a, .{ .threadId = id, .command = command }))) {
                .ok => .{ .ok = .untold },
                .err => |f| .{ .err = f },
            },
            .compact => switch (try request(rpc, a, "thread/compact/start", obj(a, .{ .threadId = id }))) {
                .ok => .{ .ok = .untold },
                .err => |f| .{ .err = f },
            },
            .message => blk: {
                if (simplified and !try tellSimplify(rpc, a, id)) {
                    // Not shown as on when the agent is not told.
                    s.lock();
                    defer s.unlock();
                    if (s.inner.thread(id, serial)) |t| t.simplify = null;
                }
                try s.tellOrchestration(a, rpc, id, serial);
                const sent = try messageInput(rpc, a, cwd, in);
                var params = obj(a, .{ .threadId = id, .input = sent });
                if (in.model) |m| put(a, &params, "model", str(m));
                if (in.effort) |e| put(a, &params, "effort", str(e));
                break :blk switch (try request(rpc, a, "turn/start", params)) {
                    .ok => |v| .{ .ok = .{ .turn = if (v.get("turn")) |t| strAt(t, "id") else null } },
                    .err => |f| .{ .err = f },
                };
            },
        };
        var refused: ?[]const u8 = null;
        var untold = false;
        var named: ?[]const u8 = null;
        var goal = false;
        var again = false;
        {
            s.lock();
            defer s.unlock();
            const same = s.inner.rpcIs(rpc);
            const t = s.inner.thread(id, serial) orelse return out;
            switch (r) {
                .ok => |x| switch (x) {
                    .turn => |turn_| if (turn_) |turn| {
                        t.popFront(s.gpa);
                        goal = in.goal;
                        t.materialized = true;
                        named = t.nameAfter(s.gpa, a, in.text);
                        // Codex keeps them for the next turns, and says nothing of them until the thread is loaded again.
                        if (in.model) |m| state.setStr(s.gpa, &t.model, m);
                        if (in.effort) |e| state.setStr(s.gpa, &t.agent_effort, e);
                        const ended = if (t.last_turn_ended) |last| std.mem.eql(u8, last, turn) else false;
                        if (!ended) {
                            state.setStr(s.gpa, &t.turn_id, turn);
                            if (t.status == .idle) t.status = .busy;
                        }
                    } else {
                        state.setStr(s.gpa, &t.sent_text, null);
                        t.popFront(s.gpa);
                        refused = "Codex が turn/start に正しく答えませんでした。";
                    },
                    .untold => {
                        t.popFront(s.gpa);
                        // Its turn may have started, and even ended, before the answer came.
                        if (t.turns_started == started and t.status == .idle) {
                            t.status = .busy;
                            untold = true;
                        }
                    },
                },
                .err => |f| {
                    state.setStr(s.gpa, &t.sent_text, null);
                    if (f == .closed and once) {
                        // A command for the shell or a compaction may have run: it is not run a second time.
                        t.popFront(s.gpa);
                        refused = MAY_HAVE_RUN;
                    } else if (f == .closed) {
                        // Looked for in the thread's turns once connected: sent again if the thread did not take it.
                        if (t.front()) |q| q.v.recheck = true;
                    } else {
                        t.popFront(s.gpa);
                        refused = f.message();
                    }
                },
            }
            t.sending = false;
            // Nothing else would send the next one: the thread stayed idle (the input failed), or became idle
            // meanwhile.
            again = t.queue.items.len > 0 and t.status == .idle and same;
        }
        try s.save();
        // After its turn has started, which Codex goes on from until the goal is reached; also when that has ended.
        if (goal) {
            const params = obj(a, .{ .threadId = id, .objective = in.text, .status = "active" });
            switch (try request(rpc, a, "thread/goal/set", params)) {
                .ok => {},
                .err => |f| {
                    log("could not set the goal of Codex's thread {s} {s}", .{ id, f.message() });
                    const why = std.fmt.allocPrint(a, "発言は送りましたが、ゴールにできませんでした：{s}", .{f.message()}) catch oom();
                    out.left.append(a, .{ .field = .goal, .why = why }) catch oom();
                },
            }
        }
        if (named) |name| s.tellName(rpc, id, name);
        if (again) s.flushInBackground(id, serial);
        if (untold) s.checkUntold(rpc, id, serial, started);
        if (refused) |e| {
            log("Codex did not take the input for {s} {s}", .{ id, e });
            out.refused = std.fmt.allocPrint(a, "Codex が発言を受け付けませんでした：{s}", .{e}) catch oom();
        }
        return out;
    }

    /// Switches the thread to the Fast and Plan of `in`, about to be sent; those Codex refused go to `left_out`, with
    /// why. They are set for the thread apart from turn/start, which would refuse the message with them.
    fn switchFor(
        s: *CodexSessions,
        a: Allocator,
        rpc: *Rpc,
        id: []const u8,
        serial: u64,
        in: Input,
        left_out: *Left,
    ) Io.Cancelable!void {
        var fast: ?bool = null;
        var plan: ?bool = null;
        var model: ?[]const u8 = null;
        var effort: ?[]const u8 = null;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            fast = t.fast;
            plan = t.plan;
            if (t.model) |x| model = a.dupe(u8, x) catch oom();
            if (t.agent_effort) |x| effort = a.dupe(u8, x) catch oom();
        }
        const first = left_out.items.len;
        if (in.fast) |on| {
            if (on != (fast == true)) {
                const tier: ?[]const u8 = if (on) map.FAST_TIER else null;
                switch (try request(rpc, a, SETTINGS_UPDATE, obj(a, .{ .threadId = id, .serviceTier = tier }))) {
                    .ok => {
                        s.lock();
                        defer s.unlock();
                        if (s.inner.thread(id, serial)) |t| t.fast = if (on) true else null;
                    },
                    .err => |f| left_out.append(a, .{
                        .field = .fast,
                        .why = std.fmt.allocPrint(a, "Fast を切り替えられませんでした：{s}", .{f.message()}) catch oom(),
                    }) catch oom(),
                }
            }
        }
        if (in.plan) |on| {
            if (on != (plan == true)) {
                // Codex sets the mode only together with the model and the effort level it runs with.
                const settings = obj(a, .{
                    .model = in.model orelse model,
                    .reasoning_effort = in.effort orelse effort,
                    .developer_instructions = @as(?[]const u8, null),
                });
                const mode = obj(a, .{ .mode = @as([]const u8, if (on) "plan" else "default"), .settings = settings });
                switch (try request(rpc, a, SETTINGS_UPDATE, obj(a, .{ .threadId = id, .collaborationMode = mode }))) {
                    .ok => {
                        s.lock();
                        defer s.unlock();
                        if (s.inner.thread(id, serial)) |t| t.plan = if (on) true else null;
                    },
                    .err => |f| left_out.append(a, .{
                        .field = .plan,
                        .why = std.fmt.allocPrint(a, "Plan を切り替えられませんでした：{s}", .{f.message()}) catch oom(),
                    }) catch oom(),
                }
            }
        }
        for (left_out.items[first..]) |l| log("Codex's thread {s} {s}", .{ id, l.why });
    }

    /// Gives the thread, started without them, the orchestration tools: Codex takes a thread's MCP servers only as it
    /// loads the thread, so it is left and loaded again. Why not (in `a`), with the thread as it was; it is left
    /// hibernated when it is not loaded again even so.
    fn giveOrchestration(
        s: *CodexSessions,
        a: Allocator,
        rpc: *Rpc,
        id: []const u8,
        serial: u64,
    ) Io.Cancelable!?[]const u8 {
        var works = false;
        var said = false;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return NO_SESSION;
            works = t.background.count() > 0;
            said = t.materialized;
        }
        if (works) return "バックグラウンドの作業が動いています。切り替えると止まるので、終わってからもう一度オンにしてください。";
        // Of a thread nothing was said in, Codex has nothing to load again until it is told something.
        if (!said) {
            if (try tell(rpc, a, id, input_words.tellText(a, .rule) catch oom())) |f| return f.message();
        }
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| {
                t.leaving = true;
                t.tools.orchestration = true;
                t.orchestration = if (said) Switched.given else .{};
            }
        }
        const failed: ?Failure = failed: {
            switch (try request(rpc, a, "thread/unsubscribe", obj(a, .{ .threadId = id }))) {
                .ok => {},
                .err => |f| break :failed f,
            }
            break :failed try s.tryResume(a, rpc, id, serial);
        };
        if (failed != null) {
            {
                s.lock();
                defer s.unlock();
                if (s.inner.thread(id, serial)) |t| {
                    t.tools.orchestration = false;
                    t.orchestration = .{};
                }
            }
            if (try s.tryResume(a, rpc, id, serial)) |f| {
                log("could not load the thread {s} {s}", .{ id, f.message() });
                {
                    s.lock();
                    defer s.unlock();
                    if (s.inner.thread(id, serial)) |t| t.hibernated = util.nowMs();
                }
                s.wakeFailed(id, serial, f.message());
            }
        }
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| t.leaving = false;
        }
        return if (failed) |f| f.message() else null;
    }

    /// Tells the thread, before a message, what is due of its orchestration tools. With the next one when Codex did not
    /// take it.
    fn tellOrchestration(s: *CodexSessions, a: Allocator, rpc: *Rpc, id: []const u8, serial: u64) Io.Cancelable!void {
        const due = blk: {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            break :blk t.orchestration.due() orelse return;
        };
        if (try tell(rpc, a, id, input_words.tellText(a, due) catch oom())) |f| {
            log("could not tell Codex's thread {s} of its orchestration tools {s}", .{ id, f.message() });
            return;
        }
        s.lock();
        defer s.unlock();
        if (s.inner.thread(id, serial)) |t| t.orchestration.tell = null;
    }

    /// Reads the thread's status again when the turn of a command for the shell or a compaction has not started a while
    /// after Codex took it.
    fn checkUntold(s: *CodexSessions, rpc: *Rpc, id: []const u8, serial: u64, started: u64) void {
        const owned = dupe(s.gpa, id);
        const theirs = rpc.ref();
        if (!s.spawn(checkUntoldTask, .{ s, theirs, owned, serial, started })) {
            theirs.unref();
            s.gpa.free(owned);
        }
    }

    fn checkUntoldTask(s: *CodexSessions, rpc: *Rpc, id: []u8, serial: u64, started: u64) Io.Cancelable!void {
        defer s.gpa.free(id);
        defer rpc.unref();
        try s.io.sleep(.fromMilliseconds(UNTOLD_CHECK_MS), .awake);
        const stuck = blk: {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse break :blk false;
            break :blk t.turns_started == started and t.turn_id == null and t.status == .busy and s.inner.rpcIs(rpc);
        };
        if (stuck) {
            log("no turn started for the input to {s}: reading its status again", .{id});
            try s.readStatus(rpc, id, serial);
        }
    }

    /// Takes the status Codex gives the thread now in place of a busy one with no turn going on, and sends what waits
    /// if it is idle.
    fn readStatus(s: *CodexSessions, rpc: *Rpc, id: []const u8, serial: u64) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        const read = switch (try request(rpc, a, "thread/read", obj(a, .{ .threadId = id }))) {
            .ok => |v| v,
            .err => |f| return log("could not read the status of {s} {s}", .{ id, f.message() }),
        };
        const status = map.sessionStatusOf(if (read.get("thread")) |t| t.get("status") else null);
        if (status == .unknown) return;
        var flush_ = false;
        {
            s.lock();
            defer s.unlock();
            const same = s.inner.rpcIs(rpc);
            const t = s.inner.thread(id, serial) orelse return;
            if (!same or t.turn_id != null or t.status != .busy or status == t.status) return;
            t.status = status;
            flush_ = status == .idle and t.queue.items.len > 0;
        }
        if (flush_) s.flushInBackground(id, serial);
        s.changed();
    }

    fn flushInBackground(s: *CodexSessions, id: []const u8, serial: u64) void {
        const owned = dupe(s.gpa, id);
        if (!s.spawn(flushTask, .{ s, owned, serial })) s.gpa.free(owned);
    }

    fn flushTask(s: *CodexSessions, id: []u8, serial: u64) Io.Cancelable!void {
        defer s.gpa.free(id);
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        if (s.connectionOf(id, serial)) |rpc| {
            defer rpc.unref();
            rpc.sendFollowers();
            try rpc.awaitSent(rpc.reads_queued.load(.seq_cst));
        }
        const sent = try s.flush(a, id, serial);
        if (sent.refused) |e| s.event(id, serial, "StopFailure", summaryOf(a, e), null);
        s.changed();
    }

    /// The connection the thread's inputs go out on, referenced.
    fn connectionOf(s: *CodexSessions, id: []const u8, serial: u64) ?*Rpc {
        s.lock();
        defer s.unlock();
        const t = s.inner.thread(id, serial) orelse return null;
        const rpc = s.inner.rpcOf(t.account) orelse return null;
        return rpc.ref();
    }

    // ---- the conversation ----

    fn readOnce(s: *CodexSessions, a: Allocator, id: []const u8, serial: u64, why: *Why) Error!void {
        var gate: *Gate = undefined;
        var account: ?[]u8 = null;
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            if (t.transcript != null) return;
            if (t.loading) |g| {
                gate = g.ref();
            } else {
                gate = Gate.create(s.gpa);
                t.loading = gate.ref();
                account = dupe(s.gpa, t.account);
            }
        }
        defer gate.release();
        if (account) |owned| {
            const owned_id = dupe(s.gpa, id);
            const task_gate = gate.ref();
            if (!s.spawn(loadTask, .{ s, task_gate, owned_id, serial, owned })) {
                s.gpa.free(owned_id);
                s.gpa.free(owned);
                s.loadDone(id, serial);
                task_gate.release();
                gate.fail(NOT_CONNECTED);
                gate.done.set(s.io);
            }
        }
        try gate.done.wait(s.io);
        if (gate.err) |e| return failWith(why, a.dupe(u8, e) catch oom());
    }

    fn loadDone(s: *CodexSessions, id: []const u8, serial: u64) void {
        s.lock();
        defer s.unlock();
        const t = s.inner.thread(id, serial) orelse return;
        t.buffered.list.clearRetainingCapacity();
        _ = t.buffered.arena.reset(.free_all);
        t.buffered.list = .empty;
        if (t.loading) |g| {
            g.release();
            t.loading = null;
        }
    }

    fn loadTask(s: *CodexSessions, gate: *Gate, id: []u8, serial: u64, account: []u8) Io.Cancelable!void {
        var done = false;
        defer {
            if (!done) gate.fail(NOT_CONNECTED);
            gate.done.set(s.io);
            gate.release();
            s.gpa.free(id);
            s.gpa.free(account);
        }
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        const got: union(enum) { ok: struct { entries: []const Entry, cards: cards_of.Cards }, err: []const u8 } = got: {
            const rpc = s.ensure(a, account, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => break :got .{ .err = why.text },
            };
            defer rpc.unref();
            break :got switch (try s.readThread(a, rpc, id)) {
                .ok => |x| .{ .ok = .{ .entries = x.entries, .cards = x.cards } },
                .err => |f| .{ .err = f.message() },
            };
        };
        var cards: cards_of.Cards = .{};
        defer cards.deinit(s.gpa);
        switch (got) {
            .ok => |x| cards = x.cards,
            .err => {},
        }
        {
            s.lock();
            defer s.unlock();
            if (s.inner.thread(id, serial)) |t| {
                if (got == .ok) {
                    t.cards.addOlder(s.gpa, &cards) catch oom();
                    cards = .{};
                    const k = state.Known.create(s.gpa, got.ok.entries);
                    const into = k.arena.allocator();
                    for (t.buffered.list.items) |e| {
                        if (!k.ids.contains(e.uuid)) k.append(into, e);
                    }
                    if (t.transcript) |old| old.destroy(s.gpa);
                    t.transcript = k;
                }
            }
        }
        s.loadDone(id, serial);
        done = true;
        switch (got) {
            .ok => {},
            .err => |e| gate.fail(e),
        }
    }

    /// The whole conversation of a thread, page by page, and the G2RUSL texts it passed through g2_check (the caller's
    /// to `deinit`).
    fn readThread(s: *CodexSessions, a: Allocator, rpc: *Rpc, id: []const u8) Io.Cancelable!ConversationRead {
        var all: std.ArrayList(Value) = .empty;
        var cursor: ?[]const u8 = null;
        const nothing: ConversationRead = .{ .ok = .{ .entries = &.{}, .cards = .{} } };
        while (true) {
            var params = obj(a, .{ .threadId = id, .sortDirection = "asc", .limit = TURNS_PAGE, .itemsView = "notLoaded" });
            if (cursor) |c| put(a, &params, "cursor", str(c));
            const r = switch (try request(rpc, a, "thread/turns/list", params)) {
                .ok => |v| v,
                // A thread has no conversation to list until its first message.
                .err => |f| return if (isFailure(f, "not materialized")) nothing else .{ .err = f },
            };
            all.appendSlice(a, arrayAt(r, "data")) catch oom();
            cursor = state.nextCursor(r);
            if (cursor == null) break;
        }
        if (all.items.len == 0) return nothing;
        const got = switch (try s.items(a, rpc, id)) {
            .ok => |x| x,
            .err => |f| return .{ .err = f },
        };
        return .{ .ok = .{
            .entries = map.transcriptOf(a, all.items, got) catch oom(),
            .cards = state.cardsIn(s.gpa, a, got),
        } };
    }

    /// The items of a thread, each with its turn, page by page.
    fn items(s: *CodexSessions, a: Allocator, rpc: *Rpc, id: []const u8) Io.Cancelable!ItemsRead {
        _ = s;
        var out: std.ArrayList(map.TurnItem) = .empty;
        var cursor: ?[]const u8 = null;
        while (true) {
            var params = obj(a, .{ .threadId = id, .limit = ITEMS_PAGE });
            if (cursor) |c| put(a, &params, "cursor", str(c));
            const r = switch (try request(rpc, a, "thread/items/list", params)) {
                .ok => |v| v,
                .err => |f| return .{ .err = f },
            };
            for (arrayAt(r, "data")) |d| {
                out.append(a, .{
                    .turn_id = map.textOf(a, d.get("turnId")) catch oom(),
                    .item = d.get("item") orelse .null,
                }) catch oom();
            }
            cursor = state.nextCursor(r);
            if (cursor == null) break;
        }
        return .{ .ok = out.items };
    }

    /// The whole texts of the messages `ids` (their entries' uuids) of a thread, read again: its conversation has those
    /// longer than a screen shows cut.
    pub fn wholeTexts(
        s: *CodexSessions,
        arena: Allocator,
        session_id: []const u8,
        ids: []const []const u8,
        why: *Why,
    ) Error![]const WholeText {
        const a = arena;
        const account = s.accountOf(a, session_id) orelse return failWith(why, "session not found");
        const rpc = try s.ensure(a, account, why);
        defer rpc.unref();
        const got = switch (try s.items(a, rpc, session_id)) {
            .ok => |x| x,
            .err => |f| return failWith(why, f.message()),
        };
        var out: std.ArrayList(WholeText) = .empty;
        next: for (got) |x| {
            const id = strAt(x.item, "id") orelse continue;
            for (ids) |i| {
                if (!std.mem.eql(u8, i, id)) continue;
                const text = (map.wholeText(a, x.item) catch oom()) orelse continue :next;
                for (out.items) |*o| if (std.mem.eql(u8, o.id, id)) {
                    o.text = text;
                    continue :next;
                };
                out.append(a, .{ .id = id, .text = text }) catch oom();
                continue :next;
            }
        }
        return out.items;
    }

    /// After a reconnection: what the conversation gained while the connection was gone reaches the browsers. One that
    /// this gasho-daemon has not read may be open in a browser since before it started: it is looked for in `turn`,
    /// the one the thread works in or was working in.
    fn catchUp(
        s: *CodexSessions,
        a: Allocator,
        rpc: *Rpc,
        id: []const u8,
        serial: u64,
        turn: ?Value,
    ) Io.Cancelable!?Failure {
        const was_read = blk: {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse break :blk false;
            break :blk t.transcript != null;
        };
        // On the connection being opened: asking for a connection here would wait for the opening, which waits for
        // this.
        var entries: []const Entry = &.{};
        var cards: cards_of.Cards = .{};
        defer cards.deinit(s.gpa);
        if (was_read) {
            switch (try s.readThread(a, rpc, id)) {
                .ok => |x| {
                    entries = x.entries;
                    cards = x.cards;
                },
                .err => |f| return f,
            }
        } else if (turn) |one| {
            const got = switch (try s.items(a, rpc, id)) {
                .ok => |x| x,
                .err => |f| return f,
            };
            const only = [_]Value{one};
            entries = map.transcriptOf(a, &only, got) catch oom();
            cards = state.cardsIn(s.gpa, a, got);
        } else return null;
        var added: []const Entry = &.{};
        {
            s.lock();
            defer s.unlock();
            if (!s.inner.rpcIs(rpc)) return null;
            const t = s.inner.thread(id, serial) orelse return null;
            added = t.addEntries(s.gpa, a, entries);
            var i = entries.len;
            while (i > 0) {
                i -= 1;
                const e = entries[i];
                if (e.role == .assistant and e.blocks.len > 0 and e.blocks[0] == .text) {
                    state.setStr(s.gpa, &t.said, e.blocks[0].text.text);
                    break;
                }
            }
            if (was_read) {
                const k = state.Known.create(s.gpa, entries);
                if (t.transcript) |old| old.destroy(s.gpa);
                t.transcript = k;
            }
            t.cards.addOlder(s.gpa, &cards) catch oom();
            cards = .{};
        }
        s.appended(a, id, serial, added);
        return null;
    }

    // ---- the sessions ----

    /// Returns whether what is known of the folder changed.
    fn describe(s: *CodexSessions, id: []const u8, serial: u64) Io.Cancelable!bool {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var cwd: []const u8 = "";
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return false;
            cwd = a.dupe(u8, t.cwd) catch oom();
        }
        const folder = try s.o.vtable.describe(s.o.ctx, a, cwd) orelse return false;
        s.lock();
        defer s.unlock();
        const t = s.inner.thread(id, serial) orelse return false;
        const before = folderText(a, t.folder);
        _ = t.folder_arena.reset(.free_all);
        t.folder = clone(t.folder_arena.allocator(), folder) catch oom();
        return !std.mem.eql(u8, before, folderText(a, t.folder));
    }

    fn folderText(a: Allocator, f: Folder) []const u8 {
        const info: p.SessionInfo = .{
            .cwd = "",
            .pr_links = &.{},
            .rc_mode = .none,
            .session_id = "",
            .status = .unknown,
            .github = f.github,
            .repos = f.repos,
            .worktree = f.worktree,
            .git_branch = f.git_branch,
        };
        return jsonText(a, info);
    }

    fn forget(s: *CodexSessions, id_given: []const u8, serial: u64, reason: []const u8) Io.Cancelable!void {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        // The id given may be the thread's own.
        const id = a.dupe(u8, id_given) catch oom();
        var cwd: []const u8 = "";
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            cwd = a.dupe(u8, t.cwd) catch oom();
            state.removeThread(&s.inner, s.gpa, id);
            s.inner.removeAgentsOf(s.gpa, id);
        }
        try s.save();
        s.o.vtable.event(s.o.ctx, hookEvent(id, cwd, "SessionEnd", reason, null));
        s.changed();
    }

    fn event(s: *CodexSessions, id: []const u8, serial: u64, name: []const u8, summary: ?[]const u8, tool: ?[]const u8) void {
        var arena = s.scratch();
        defer arena.deinit();
        var cwd: []const u8 = "";
        {
            s.lock();
            defer s.unlock();
            const t = s.inner.thread(id, serial) orelse return;
            cwd = arena.allocator().dupe(u8, t.cwd) catch oom();
        }
        s.o.vtable.event(s.o.ctx, hookEvent(id, cwd, name, summary, tool));
    }

    /// One write at a time, renamed over the file, so that an exit while writing leaves the last one.
    fn save(s: *CodexSessions) Io.Cancelable!void {
        try s.saving.lock(s.io);
        defer s.saving.unlock(s.io);
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var list: json.Array = .empty;
        {
            s.lock();
            defer s.unlock();
            for (s.inner.threads.values()) |t| list.append(a, kept.threadToJson(a, t)) catch oom();
        }
        const file = s.o.file;
        const tmp = std.fmt.allocPrint(a, "{s}.tmp", .{file}) catch oom();
        const pretty = map.stringifyPretty(a, .{ .array = list }) catch oom();
        const text = std.fmt.allocPrint(a, "{s}\n", .{pretty}) catch oom();
        fs.write(s.io, tmp, text, .{}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return log("could not save {s} {s}", .{ file, ioText(a, e) }),
        };
        fs.rename(s.io, tmp, file) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return log("could not save {s} {s}", .{ file, ioText(a, e) }),
        };
    }
};
