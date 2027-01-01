// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Starting a Claude Code, renaming, ending and removing sessions, and what a refresh does for them (launch.rs).
//! Typing into them is input.zig, hibernation and resuming asleep.zig.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const visual = @import("../visual/area.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const protocol = @import("../proto/protocol.zig");
const screen = @import("../visual/screen.zig");
const system_accounts = @import("../system/accounts.zig");
const accounts_area = @import("../system/accounts_area.zig");
const Central = @import("state.zig").Central;
const launched = @import("launched.zig");
const Launched = launched.Launched;
const CommandResult = launched.CommandResult;
const managed_zig = @import("managed.zig");
const ManagedSession = managed_zig.ManagedSession;
const StartOptions = managed_zig.StartOptions;
const sessions = @import("sessions.zig");
const terminal_mod = @import("terminal.zig");
const terminal_env = @import("terminal_env.zig");
const session_args = @import("session_args.zig");
const chat = @import("chat.zig");
const claude_tmp = @import("claude_tmp.zig");
const reading = @import("reading.zig");
const transcript = @import("transcript.zig");
const asleep = @import("asleep.zig");
const input = @import("input.zig");
const codex = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");

const result = launched.result;
const failed = launched.failed;

const LAUNCH_TIMEOUT_MS: i64 = 30_000;
const LAUNCH_FAST_STEP_MS: i64 = 100;
const LAUNCH_FAST_FOR_MS: i64 = 2000;
const LAUNCH_STEP_MS: i64 = 500;
/// The list of `claude agents` is read once the file has had no id this long.
const LAUNCH_LIST_AFTER_MS: i64 = 1000;
const CLAUDE_END_WAIT_MS: i64 = 2000;

pub const NO_TERMINAL = "この working server では、セッションの端末を用意できないので、セッションを起動できません。gasho-daemon の doctor で確かめてください。";
pub const MCP_DECLINED = "このフォルダーの .mcp.json にある MCP サーバーは、使わない設定にして起動しました（Claude Code の確認に「使わない」と答えました）。使うときは、端末で claude を起動して /mcp から有効にしてください。";
pub const ENDED_WITH_INPUTS = "再開したあと、発言を入力する前に Claude Code が終了しました。";
pub const CHAT_NO_ORCHESTRATION = "チャットのセッションでは、オーケストレーションを使えません。";
const CODEX_NO_CHROME = "Claude in Chrome（--chrome）は、Claude Code のセッションでだけ使えます。";
const UNKNOWN_PROFILE = "この gasho-daemon は、その起動の設定を知りません。gasho-daemon を更新してください。";

fn sleepMs(io: Io, ms: i64) Io.Cancelable!void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

fn nowAwake(io: Io) i64 {
    return @intCast(@divTrunc(Io.Clock.awake.now(io).nanoseconds, std.time.ns_per_ms));
}

const start_types = @import("start_types.zig");
pub const Accept = start_types.Accept;
pub const ClaudeStart = start_types.ClaudeStart;
pub const ClaudeStarted = start_types.ClaudeStarted;
pub const Started = start_types.StartResult;

fn startFailed(text: []const u8) Started {
    return .{ .failed = .{ .@"error" = text } };
}

const E = error{ OutOfMemory, Canceled };

/// The screen's plain text, "" when it cannot be read.
fn plainScreen(l: *Launched, a: Allocator, terminal: []const u8) E![]const u8 {
    var why: Why = .{};
    const s = l.terminals.screen(a, terminal, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return "",
    };
    return s.plain;
}

fn kill(l: *Launched, a: Allocator, terminal: []const u8) E!void {
    l.terminals.kill(a, terminal) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => {},
    };
}

/// Sends a key to the terminal; false when that did not work.
fn key(l: *Launched, a: Allocator, terminal: []const u8, name: []const u8) E!bool {
    var why: Why = .{};
    return keyWhy(l, a, terminal, name, &why);
}

fn keyWhy(l: *Launched, a: Allocator, terminal: []const u8, name: []const u8, why: *Why) E!bool {
    l.terminals.keys(a, terminal, &.{name}, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return false,
    };
    return true;
}

/// Waits until `pred(a, screen)` holds (polling every `step_ms`, up to `ms`); the screen then, or null.
fn waitScreen(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    comptime pred: fn (Allocator, []const u8) screen.Error!bool,
    ms: i64,
    step_ms: i64,
) E!?[]const u8 {
    var waited: i64 = 0;
    while (waited < ms) {
        try sleepMs(l.io, step_ms);
        waited += step_ms;
        var why: Why = .{};
        const s = l.terminals.screen(a, terminal, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => continue,
        };
        if (try holds(a, pred, s.plain)) return s.plain;
    }
    return null;
}

fn holds(a: Allocator, comptime pred: fn (Allocator, []const u8) screen.Error!bool, s: []const u8) E!bool {
    return pred(a, s) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
    };
}

fn noTrustQuestion(a: Allocator, s: []const u8) screen.Error!bool {
    return try screen.trustQuestion(a, s) == null;
}
fn trustOnYes(a: Allocator, s: []const u8) screen.Error!bool {
    return if (try screen.trustQuestion(a, s)) |q| q.on_yes else false;
}
fn noMcpQuestion(a: Allocator, s: []const u8) screen.Error!bool {
    return !try screen.mcpQuestionOpen(a, s);
}
fn noChromeOnboarding(a: Allocator, s: []const u8) screen.Error!bool {
    return !try screen.chromeOnboardingOpen(a, s);
}
fn noResumeOpen(a: Allocator, s: []const u8) screen.Error!bool {
    return !try screen.resumeQuestionOpen(a, s);
}
fn noResumeShown(a: Allocator, s: []const u8) screen.Error!bool {
    return !try screen.resumeQuestionShown(a, s);
}
fn noIdleOrOnResume(a: Allocator, s: []const u8) screen.Error!bool {
    return if (try screen.idleResumeQuestion(a, s)) |q| q.on_resume else true;
}

/// `key` to what Claude Code shows while it starts until `closed`. False when it does not close (`why` says which).
pub fn closeWith(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    name: []const u8,
    comptime closed: fn (Allocator, []const u8) screen.Error!bool,
    why: *Why,
) E!bool {
    for (0..3) |_| {
        if (!try keyWhy(l, a, terminal, name, why)) return false;
        if (try waitScreen(l, a, terminal, closed, 3000, 200) != null) return true;
    }
    why.text = try std.fmt.allocPrint(a, "{s} did not close what Claude Code showed", .{name});
    return false;
}

/// Answers Claude Code's question whether to trust the folder with "Yes, I trust this folder" (and its repository, for
/// a folder in a git repository) or "Yes, I trust this repository" (from 2.1.358): the cursor is moved there one key at
/// a time, reading the screen after each, and Enter is pressed only once it is there, and only once. False when the
/// question does not take the answer.
fn answerTrust(l: *Launched, a: Allocator, terminal: []const u8) E!bool {
    for (0..6) |_| {
        const q = try screen.trustQuestion(a, try plainScreen(l, a, terminal)) orelse return false;
        if (q.on_yes) {
            if (!try key(l, a, terminal, "Enter")) return false;
            return try waitScreen(l, a, terminal, noTrustQuestion, 5000, 200) != null;
        }
        if (!try key(l, a, terminal, if (q.yes_below) "Down" else "Up")) return false;
        _ = try waitScreen(l, a, terminal, trustOnYes, 1500, 200);
    }
    return false;
}

pub const Resume = enum { answered, none, failed };

/// Answers Claude Code's question about resuming an old, long conversation so that the conversation goes on as it was.
/// Asked as it is resumed, Esc does that ("Esc to resume"). Asked of a running session that has sat idle, the answer is
/// "Resume", with Enter: the cursor is moved there first, reading the screen after each key, and Enter is pressed only
/// with the cursor seen on it. `none` when no question it can answer is open; `why` says what failed.
pub fn answerResumeQuestion(l: *Launched, a: Allocator, terminal: []const u8, why: *Why) E!Resume {
    for (0..4) |_| {
        const s = l.terminals.screen(a, terminal, why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return .failed,
        };
        if (try screen.resumeQuestionOpen(a, s.plain)) {
            return if (try closeWith(l, a, terminal, "Esc", noResumeOpen, why)) .answered else .failed;
        }
        const q = try screen.idleResumeQuestion(a, s.plain) orelse return .none;
        if (q.on_resume) {
            if (!try keyWhy(l, a, terminal, "Enter", why)) return .failed;
            if (try waitScreen(l, a, terminal, noResumeShown, 5000, 200) != null) return .answered;
            why.text = "the question about resuming did not close";
            return .failed;
        }
        if (!try keyWhy(l, a, terminal, "Up", why)) return .failed;
        _ = try waitScreen(l, a, terminal, noIdleOrOnResume, 1500, 200);
    }
    why.text = "the cursor did not reach \"Resume\"";
    return .failed;
}

/// Shared by claudeListed and the list of `claude agents` it reads on the side.
const Listing = struct {
    l: *Launched,
    account: ?[]const u8,
    rc_name: []const u8,
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator,
    rows: []const sessions.AgentRow = &.{},
    busy: std.atomic.Value(bool) = .init(false),
    failed_once: bool = false,

    fn run(s: *Listing) Io.Cancelable!void {
        const l = s.l;
        var scratch: std.heap.ArenaAllocator = .init(l.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        defer s.busy.store(false, .seq_cst);
        var why: Why = .{};
        const env = accounts_area.claudeListEnv(l.d, a, s.account) catch return;
        const rows = sessions.listAgents(a, l.io, l.d.cfg.claude_bin, env, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => {
                if (!s.failed_once) {
                    s.failed_once = true;
                    log("\"{s}\": could not read Claude Code's list of sessions, reading its file only {s}", .{ s.rc_name, why.text });
                }
                return;
            },
            else => return,
        };
        s.mutex.lockUncancelable(l.io);
        defer s.mutex.unlock(l.io);
        const clone = @import("../base/clone.zig").clone;
        _ = s.arena.reset(.retain_capacity);
        s.rows = clone(s.arena.allocator(), rows) catch &.{};
    }

    fn find(s: *Listing, pid: i64, accept: Accept, a: Allocator) Allocator.Error!?[]const u8 {
        s.mutex.lockUncancelable(s.l.io);
        defer s.mutex.unlock(s.l.io);
        for (s.rows) |r| {
            const id = r.session_id orelse continue;
            // The first row of the process with an id: taken only if that one is accepted.
            if (r.pid == pid and id.len > 0) return if (accept.takes(id)) try a.dupe(u8, id) else null;
        }
        return null;
    }
};

/// Answers what a Claude Code asks while it starts, until its file (or `claude agents`) has its session id.
pub fn claudeListed(
    l: *Launched,
    a: Allocator,
    terminal: []const u8,
    pid: i64,
    dir: []const u8,
    rc_name: []const u8,
    o: *const ClaudeStart,
) E!Started {
    const io = l.io;
    const begun = nowAwake(io);
    const deadline = begun + LAUNCH_TIMEOUT_MS;
    var mcp_declined = false;
    var resume_asked = false;
    // Claude Code's file has the session id as soon as its list does. The list, read on the side, took 20 s and more on
    // a busy machine.
    var listing: Listing = .{ .l = l, .account = o.account, .rc_name = rc_name, .arena = .init(l.gpa) };
    var group: Io.Group = .init;
    defer {
        group.cancel(io);
        listing.arena.deinit();
    }
    var list_started: ?i64 = null;
    // Claude Code's file can have the session id before its state, while a dialog may still be drawn: the screen is
    // then looked at every LAUNCH_STEP until it has its state too.
    var id_without_status = false;
    var tick: std.heap.ArenaAllocator = .init(l.gpa);
    defer tick.deinit();
    while (nowAwake(io) < deadline) {
        _ = tick.reset(.retain_capacity);
        const t = tick.allocator();
        const step: i64 = if (id_without_status or nowAwake(io) - begun >= LAUNCH_FAST_FOR_MS) LAUNCH_STEP_MS else LAUNCH_FAST_STEP_MS;
        try sleepMs(io, step);
        // The dialogs are drawn at the bottom, in place of the prompt box. A conversation being resumed can quote their
        // words above it, so only a dialog that has the keys counts.
        const s = try plainScreen(l, t, terminal);
        const question = try screen.trustQuestion(t, s);
        // Its "Yes, …" trusts more than the folder asked about.
        const home = if (question == null) try screen.homeTrustQuestion(t, s) else null;
        if (question != null or home != null or
            (try screen.dialogOpen(t, s) and try screen.atBottom(t, s, screen.trustPromptRe(), 15)))
        {
            if (!o.trust) {
                try kill(l, t, terminal);
                const warnings = if (question) |q| q.warnings else if (home) |h| h.warnings else &.{};
                var copy = try a.alloc([]const u8, warnings.len);
                for (warnings, 0..) |w, i| copy[i] = try a.dupe(u8, w);
                return .{ .failed = .{
                    .@"error" = "このフォルダーは、まだ Claude Code に信頼されていません。",
                    .needs_trust = true,
                    .warnings = copy,
                } };
            }
            if (home != null) {
                try kill(l, t, terminal);
                log("\"{s}\": did not trust {s}, as Claude Code asked to trust the home folder with it", .{ rc_name, dir });
                return startFailed("Claude Code が、このリポジトリと一緒にホームのフォルダーも信頼するかを尋ねました。頼まれたフォルダーより広く信頼することになるので、答えずに終わりました。端末で一度 claude を起動し、自分で答えてから、もう一度試してください。");
            }
            if (question == null or !try answerTrust(l, t, terminal)) {
                try kill(l, t, terminal);
                return startFailed("Claude Code の「このフォルダーを信頼するか」の確認に答えられませんでした。端末で一度 claude を起動して信頼してから、もう一度試してください。");
            }
            log("\"{s}\": trusted {s} in Claude Code, as asked from Gasho", .{ rc_name, dir });
            continue;
        }
        if (try screen.mcpQuestionOpen(t, s)) {
            var why: Why = .{};
            if (!try closeWith(l, t, terminal, "Esc", noMcpQuestion, &why)) {
                try kill(l, t, terminal);
                return startFailed("Claude Code が、このフォルダーの MCP サーバーを使うかを尋ねたまま、答えを受け付けませんでした。");
            }
            mcp_declined = true;
            log("\"{s}\": started without the new MCP servers of {s}", .{ rc_name, dir });
            continue;
        }
        if (o.chrome and try screen.chromeOnboardingOpen(t, s)) {
            var why: Why = .{};
            if (!try closeWith(l, t, terminal, "Enter", noChromeOnboarding, &why)) {
                try kill(l, t, terminal);
                return startFailed("Claude Code が Claude in Chrome の説明を出したまま、Enter を受け付けませんでした。");
            }
            log("\"{s}\": closed the explanation of Claude in Chrome", .{rc_name});
            continue;
        }
        if (o.resuming and try screen.resumeQuestionShown(t, s)) {
            var why: Why = .{};
            switch (try answerResumeQuestion(l, t, terminal, &why)) {
                .answered => {
                    resume_asked = true;
                    continue;
                },
                .none => {},
                .failed => {
                    try kill(l, t, terminal);
                    return startFailed("Claude Code が会話の再開のしかたを尋ねたまま、答えを受け付けませんでした。");
                },
            }
        }
        const reg = try sessions.readRegistry(t, io, l.d.cfg.claude_dir, pid);
        // Its state is written once its prompt box is up.
        const has_status = if (reg) |r| (r.status != null and r.status.?.len > 0) else false;
        var from_file: ?[]const u8 = null;
        if (reg) |r| if (r.session_id) |id| if (id.len > 0 and o.accept.takes(id)) {
            from_file = id;
        };
        id_without_status = from_file != null and !has_status;
        const in_file = from_file != null;
        const id: ?[]const u8 = if (from_file) |f|
            // Without its state, the id is taken only after a whole LAUNCH_STEP, as it was before.
            (if (has_status or step == LAUNCH_STEP_MS) try a.dupe(u8, f) else null)
        else
            try listing.find(pid, o.accept, a);
        if (id) |session_id| {
            return .{ .ok = .{
                .session_id = session_id,
                .terminal = try a.dupe(u8, terminal),
                .pid = pid,
                .resume_asked = resume_asked,
                .mcp_declined = mcp_declined,
            } };
        }
        if (!managed_zig.isAlive(pid)) break;
        // The list only while the file has no id, and not as often as the screen is looked at.
        const now = nowAwake(io);
        if (!in_file and now - begun >= LAUNCH_LIST_AFTER_MS and
            (list_started == null or now - list_started.? >= LAUNCH_STEP_MS) and
            !listing.busy.swap(true, .seq_cst))
        {
            list_started = now;
            group.concurrent(io, Listing.run, .{&listing}) catch listing.busy.store(false, .seq_cst);
        }
    }
    var last_why: Why = .{};
    const shown: ?[]const u8 = if (l.terminals.screen(a, terminal, &last_why)) |s| s.plain else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => null,
    };
    if (shown) |last| {
        const lines = try screen.bottomLines(a, last, 8);
        log("\"{s}\" did not start; the end of its screen:\n{s}", .{ rc_name, try std.mem.join(a, "\n", lines) });
    }
    try kill(l, a, terminal);
    return startFailed("Claude Code を起動できませんでした（時間内にセッションを確認できませんでした）。");
}

/// Starts `claude --remote-control=<rc_name> [claude_args…]` in `dir` in a new terminal, and waits until Claude Code's
/// file (or `claude agents`) has it with a session id. On failure, the terminal is closed.
pub fn startClaude(
    l: *Launched,
    a: Allocator,
    dir: []const u8,
    rc_name: []const u8,
    o: ClaudeStart,
    terminal_: ?[]const u8,
) !Started {
    const io = l.io;
    const cfg = &l.d.cfg;
    const terminal = terminal_ orelse try managed_zig.terminalName(a, io, rc_name, null);
    var claude_args: std.ArrayList([]const u8) = .empty;
    try claude_args.appendSlice(a, o.claude_args);
    if (o.chrome) try claude_args.append(a, "--chrome");
    // A subtask goes no further than the session that gave it, whatever mode it was last in (resume_args).
    if (o.options.subtask) |sub| {
        var kept: std.ArrayList([]const u8) = .empty;
        try kept.appendSlice(a, try sub.claudeArgs(a));
        for (claude_args.items, 0..) |x, at| {
            if (!std.mem.eql(u8, x, "--permission-mode")) continue;
            const n = @min(at + 2, claude_args.items.len) - at;
            const last = try a.dupe([]const u8, claude_args.items[at .. at + n]);
            for (0..n) |_| _ = claude_args.orderedRemove(at);
            // One that gives subtasks itself is the person's to let go further: opened again as they left it.
            if (sub.commander) try kept.replaceRange(a, 0, 2, last);
            break;
        }
        try claude_args.appendSlice(a, kept.items);
    }
    // Until `claude agents` lists it, nothing says that the folder of a conversation being opened again is in use.
    for (claude_args.items, 0..) |x, at| {
        if (std.mem.eql(u8, x, "--resume") and at + 1 < claude_args.items.len) {
            l.lock();
            defer l.unlock();
            try l.claude_tmp_opening.put(l.gpa, claude_args.items[at + 1], nowAwake(io) + LAUNCH_TIMEOUT_MS);
            break;
        }
    }
    var env: std.array_hash_map.String([]const u8) = .empty;
    for (try terminal_env.ownCleanEnv(a)) |e| try env.put(a, e[0], e[1]);
    // Its account (its CLAUDE_CONFIG_DIR, none for "home"): a switch of the default changes only the sessions started
    // from now on.
    const accounts = accounts_area.of(l.d);
    const account: []const u8 = o.account orelse if (accounts) |x| try x.defaultId(a, .claude) else "home";
    if (accounts) |x| for (try x.prepare(a, .claude, account)) |e| try env.put(a, e[0], e[1]);
    // Claude Code does not start with a folder it cannot use: it then uses its default one.
    if (claude_tmp.prepareClaudeTmp(a, io, cfg.claude_tmp_dir, claude_tmp.uid())) |_| {
        try env.put(a, "CLAUDE_CODE_TMPDIR", cfg.claude_tmp_dir);
    } else |e| {
        log("cannot use {s} for Claude Code's temporary files; starting it with its default folder {s}", .{ cfg.claude_tmp_dir, try osError(a, e) });
    }
    const commands = try l.sessionCommands();
    // A subtask of another agent's session runs none of the folder's commands.
    const foreign = if (o.options.subtask) |s| s.foreign else false;
    const user = if (foreign) null else try session_args.userStatusLine(a, io, dir, cfg.claude_dir);
    var more = json.empty_object;
    // A chat reads the files attached to it, which its hook alone holds it to.
    const reads = o.chat;
    // Work in a worktree goes to a session of its own there; Claude's questions are answered in Gasho.
    var hooks = if (reads) hooks: {
        try json.put(a, &more, "disableAllHooks", .{ .bool = false });
        break :hooks try session_args.chatReadHooks(a, commands.chat_read, cfg.attachments_dir);
    } else try session_args.guardHooks(a, commands.guard);
    const hook_socket = try @import("../core/hooks.zig").hookSocketOf(a, cfg.state_dir, cfg.hook_port);
    for ([_]json.Value{ try session_args.questionHooks(a, commands.question, hook_socket), try session_args.promptHooks(a, commands.prompt, hook_socket) }) |part| {
        for (part.object.keys(), part.object.values()) |k, v| try json.put(a, &hooks, k, v);
    }
    try json.put(a, &more, "hooks", hooks);
    // Fast mode is this session's own: it starts off, and Gasho turns it on for this session only.
    try json.put(a, &more, "fastModePerSessionOptIn", .{ .bool = true });
    // It would go on by itself once its usage limit is reset, beside the session that went on with its work.
    if (o.options.subtask) |s| if (!s.commander) try json.put(a, &more, "autoContinueAtUsageLimit", .{ .bool = false });
    // An account's session writes its memory in "home"'s folder itself: through its own, Claude Code asks each time. A
    // confined subtask goes on being asked, as the session that gave it could not write there.
    const confined = if (o.options.subtask) |s| s.confined() else false;
    if (!confined) if (accounts) |x| if (try x.claudeMemoryDir(a, account, dir, &env)) |memory| {
        try json.put(a, &more, system_accounts.MEMORY_SETTING, .{ .string = memory });
    };
    const status = try session_args.statusLineLaunch(a, hook_socket, cfg.hook_secret, user, commands.status_line, more);
    for (status.env) |e| try env.put(a, e[0], e[1]);
    // One argument: a name starting with "-" given on its own would be read as Claude Code's options.
    var args: std.ArrayList([]const u8) = .empty;
    try args.append(a, try std.fmt.allocPrint(a, "--remote-control={s}", .{rc_name}));
    try args.appendSlice(a, claude_args.items);
    try args.appendSlice(a, status.args);
    // Gasho's MCP server and the rule on its tools. The screen tools are given as they are now (unless it was started
    // without them), and neither they nor the orchestration tools to a chat; their key is made for this start.
    // A Reaction's conversation (in its folder, also opened again or woken): told which automation it changes.
    const reaction: ?[]const u8 = if (o.chat) null else try @import("../system/reactions.zig").reactionRule(l.d, a, dir);
    var tools = mcpTools(l).asked(o.options);
    if (o.chat or reaction != null) {
        tools = tools.withoutScreen();
        tools.orchestration = false;
    }
    const mcp = if (gashoMcp(l)) |m| try m.forStart(a, tools, l.screen_keys, null) else null;
    const screen_key: ?[]const u8 = if (mcp) |m| m.key() else null;
    if (o.chat) {
        // A chat has no tool to work in a worktree with, nor the Skill tool.
        try args.appendSlice(a, try chat.claudeChatArgs(a, mcp, reads));
    } else if (reaction) |r| {
        try args.appendSlice(a, try session_args.reactionArgs(a, l.plugin_dir, mcp, r));
    } else {
        try args.appendSlice(a, try session_args.agentWorktreeArgs(a, l.plugin_dir, mcp));
    }
    var env_list = try a.alloc(terminal_env.EnvVar, env.count());
    for (env.keys(), env.values(), 0..) |k, v, i| env_list[i] = .{ k, v };
    var why: Why = .{};
    const pid = l.terminals.start(a, .{
        .name = terminal,
        .cwd = dir,
        .file = cfg.claude_bin,
        .args = args.items,
        .env = env_list,
    }, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {
            log("could not start a terminal for \"{s}\" {s}", .{ rc_name, why.text });
            return startFailed("Claude Code を起動できませんでした（端末を用意できませんでした）。");
        },
    };
    {
        l.lock();
        defer l.unlock();
        try l.own_pids.put(l.gpa, pid, {});
    }
    {
        const tail = if (claude_args.items.len == 0) "" else try std.fmt.allocPrint(a, " with {s}", .{try std.mem.join(a, " ", claude_args.items)});
        log("launching \"{s}\" in {s} (terminal {s}){s}{s}", .{ rc_name, dir, terminal, if (o.chat) " as a chat" else "", tail });
    }
    var started = try claudeListed(l, a, terminal, pid, dir, rc_name, &o);
    switch (started) {
        .ok => |*s| {
            s.reads_attachments = reads;
            if (screen_key) |k| if (l.screen_keys) |keys| keys.bind(k, s.session_id);
        },
        .failed => {},
    }
    return started;
}

/// The tools of Gasho's MCP server that a session started now is given: the figures' and the steps', and the screen
/// tools while there is a Senju. Never the tables, the cards of a reply nor the orchestration tools.
pub fn mcpTools(l: *Launched) session_args.Tools {
    var t = session_args.Tools.ALL;
    t.screen = l.screen_ready.load(.seq_cst);
    return t;
}

/// Gasho's MCP server, for a session that starts now, when the program that runs it is known.
pub fn gashoMcp(l: *Launched) ?session_args.GashoMcp {
    const program = l.mcp_program orelse return null;
    return .{ .program = program, .tools = mcpTools(l), .screen = null };
}

/// The session `id` names (one Gasho started, also by an id it had before /clear, or another this daemon tracks), as a
/// parent remembers it. Null when it is not known.
pub fn parentAt(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!?protocol.SessionParent {
    if (try l.found(a, id)) |m| return .{ .session_id = m.session_id, .cwd = m.cwd };
    if (try l.c.info(a, id)) |i| {
        if (i.cwd.len > 0) return .{ .session_id = try a.dupe(u8, id), .cwd = i.cwd };
    }
    if (codex.cwdOf(l.d, a, id) orelse agents.cwdOf(l.d, a, id)) |cwd| return .{ .session_id = try a.dupe(u8, id), .cwd = cwd };
    log("a session was launched from {s}, which gasho-daemon does not know; it has no parent", .{id});
    return null;
}

fn isChatStart(l: *Launched, a: Allocator, profile: ?protocol.SessionProfile, cwd: []const u8) !bool {
    if (profile != null) return true;
    return l.chat_folders.contains(l.io, try util.resolve(a, cwd));
}

/// What a launch asks for (launch_with_profile's arguments).
pub const Launch = struct {
    cwd: []const u8,
    name: ?[]const u8 = null,
    trust: bool = false,
    agent: ?protocol.AgentKind = null,
    chrome: bool = false,
    effort: ?[]const u8 = null,
    model: ?[]const u8 = null,
    launched_by: ?[]const u8 = null,
    profile: ?protocol.SessionProfile = null,
    account: ?[]const u8 = null,
    options: StartOptions = .{},
    reaction: ?[]const u8 = null,
    /// What an agent starts with in place of the defaults picked in Gasho: a plugin's over them.
    defaults: ?protocol.AgentDefault = null,
};

/// launch_agent, for Codex.
fn launchCodex(l: *Launched, a: Allocator, q: Launch) !CommandResult {
    const defaults: ?protocol.AgentDefault = defaults: {
        if (q.defaults) |x| break :defaults x;
        l.lock();
        defer l.unlock();
        break :defaults if (l.agent_defaults.codex) |x| try @import("../base/clone.zig").clone(a, x) else null;
    };
    const here = l.starting.begin(l.io, q.cwd);
    defer @import("starting.zig").finish(here);
    var options = q.options;
    if (q.launched_by) |id| {
        if (try l.found(a, id)) |m| {
            options.tables = options.tables or m.tables;
            options.g2rusl = options.g2rusl or m.g2rusl;
        }
        if (l.d.codex.sessions) |s| {
            options.tables = options.tables or s.hasTables(id);
            options.g2rusl = options.g2rusl or s.hasG2rusl(id);
        }
        options.tables = options.tables or agents.hasTables(l.d, id);
        options.g2rusl = options.g2rusl or agents.hasG2rusl(l.d, id);
    }
    var why: Why = .{};
    const account = try asleep.accountToStart(l, a, .codex, q.account, null, &why) orelse return failed(why.text);
    const is_chat = try isChatStart(l, a, q.profile, q.cwd);
    if (options.orchestration and is_chat) return failed(CHAT_NO_ORCHESTRATION);
    return codex.launch(l.d, a, .{
        .cwd = q.cwd,
        .name = q.name,
        .effort = q.effort,
        .model = q.model,
        .defaults = defaults,
        .launched_by = q.launched_by,
        .chat = is_chat,
        .options = options,
        .account = account,
    });
}

const NO_PICK_HERE = "このエージェントのセッションでは、アカウントを選べません。";
const QWEN_NO_ORCHESTRATION = "Qwen Code のセッションでは、オーケストレーションを使えません。Claude Code・Codex・Antigravity のどれかで始めてください。";

/// launch_agent, for Antigravity and Qwen Code.
fn launchAcp(l: *Launched, a: Allocator, kind: protocol.AgentKind, q: Launch) !CommandResult {
    const defaults: ?protocol.AgentDefault = defaults: {
        if (q.defaults) |x| break :defaults x;
        l.lock();
        defer l.unlock();
        const picked = if (kind == .qwen) l.agent_defaults.qwen else l.agent_defaults.antigravity;
        break :defaults if (picked) |x| try @import("../base/clone.zig").clone(a, x) else null;
    };
    const here = l.starting.begin(l.io, q.cwd);
    defer @import("starting.zig").finish(here);
    var options = q.options;
    if (q.launched_by) |id| {
        if (try l.found(a, id)) |m| {
            options.tables = options.tables or m.tables;
            options.g2rusl = options.g2rusl or m.g2rusl;
        }
        if (l.d.codex.sessions) |s| {
            options.tables = options.tables or s.hasTables(id);
            options.g2rusl = options.g2rusl or s.hasG2rusl(id);
        }
        options.tables = options.tables or agents.hasTables(l.d, id);
        options.g2rusl = options.g2rusl or agents.hasG2rusl(l.d, id);
    }
    var why: Why = .{};
    // Qwen Code has no accounts.
    if (kind == .qwen and q.account != null) return failed(NO_PICK_HERE);
    const account: ?[]const u8 = if (kind == .qwen) null else (try asleep.accountToStart(l, a, .antigravity, q.account, null, &why) orelse return failed(why.text));
    const is_chat = try isChatStart(l, a, q.profile, q.cwd);
    if (options.orchestration and (is_chat or kind == .qwen)) return failed(if (is_chat) CHAT_NO_ORCHESTRATION else QWEN_NO_ORCHESTRATION);
    return agents.launch(l.d, a, if (kind == .qwen) &@import("../agents/agy.zig").QWEN else &@import("../agents/agy.zig").ANTIGRAVITY, .{
        .cwd = q.cwd,
        .name = q.name,
        .effort = q.effort,
        .model = q.model,
        .defaults = defaults,
        .launched_by = q.launched_by,
        .chat = is_chat,
        .options = options,
        .account = account,
    });
}

/// launch_with_profile.
pub fn launch(l: *Launched, a: Allocator, q: Launch) !CommandResult {
    // A profile this version does not know is not started as an ordinary session.
    if (q.profile == .unrecognized) return failed(UNKNOWN_PROFILE);
    if (q.agent) |kind| switch (kind) {
        .codex, .antigravity, .qwen => {
            if (q.chrome) {
                if (kind == .codex) return failed(CODEX_NO_CHROME);
                return failed(try std.fmt.allocPrint(a, "{s} のセッションは、Claude in Chrome つきでは起動できません。", .{if (kind == .qwen) "Qwen Code" else "Antigravity"}));
            }
            // Codex's checks follow the account, as launch_agent makes them (launchCodex).
            if (q.options.orchestration and kind != .codex) {
                if (try isChatStart(l, a, q.profile, q.cwd)) return failed(CHAT_NO_ORCHESTRATION);
                if (kind == .qwen) return failed("Qwen Code のセッションでは、オーケストレーションを使えません。Claude Code・Codex・Antigravity のどれかで始めてください。");
            }
            if (kind != .codex) return launchAcp(l, a, kind, q);
            return launchCodex(l, a, q);
        },
        else => {},
    };
    const here = l.starting.begin(l.io, q.cwd);
    defer @import("starting.zig").finish(here);
    var options = q.options;
    if (q.launched_by) |id| {
        if (try l.found(a, id)) |m| {
            options.tables = options.tables or m.tables;
            options.g2rusl = options.g2rusl or m.g2rusl;
        }
        if (l.d.codex.sessions) |s| {
            options.tables = options.tables or s.hasTables(id);
            options.g2rusl = options.g2rusl or s.hasG2rusl(id);
        }
        options.tables = options.tables or agents.hasTables(l.d, id);
        options.g2rusl = options.g2rusl or agents.hasG2rusl(l.d, id);
    }
    var account_why: Why = .{};
    const account = accounts_area.accountToStart(l.d, a, q.agent, q.account, null, &account_why) catch |e| switch (e) {
        error.Failed => return failed(account_why.text),
        else => return e,
    };
    const is_chat = try isChatStart(l, a, q.profile, q.cwd);
    if (is_chat and q.chrome) return failed("チャットのセッションは、Claude in Chrome つきでは起動できません。");
    if (options.orchestration and is_chat) return failed(CHAT_NO_ORCHESTRATION);
    // An agent this version does not know is not started as Claude Code.
    if (q.agent == .unrecognized) return failed("この gasho-daemon は、そのエージェントを起動できません。gasho-daemon を更新してください。");
    if (!l.d.can_launch) return failed(NO_TERMINAL);
    const dir = try util.resolve(a, q.cwd);
    const stat = Io.Dir.cwd().statFile(l.io, dir, .{}) catch null;
    if (stat == null or stat.?.kind != .directory) return failed(try std.fmt.allocPrint(a, "フォルダーがありません：{s}", .{dir}));
    // Without a name, "<folder>-gasho" until the first message names it (#15).
    const given: ?[]const u8 = if (q.name) |n| blk: {
        const t = screen.trimWhite(n);
        break :blk if (t.len == 0) null else t;
    } else null;
    const auto_name = given == null;
    const rc_name = given orelse try std.fmt.allocPrint(a, "{s}-gasho", .{std.fs.path.basename(dir)});
    var claude_args: std.ArrayList([]const u8) = .empty;
    if (q.model) |m| try claude_args.appendSlice(a, &.{ "--model", m });
    if (q.effort) |e| try claude_args.appendSlice(a, &.{ "--effort", e });
    const started = try startClaude(l, a, dir, rc_name, .{
        .claude_args = claude_args.items,
        .trust = q.trust,
        .chrome = q.chrome,
        .chat = is_chat,
        .account = account,
        .options = options,
    }, null);
    const s = switch (started) {
        .ok => |s| s,
        .failed => |f| return .{
            .ok = false,
            .needs_trust = if (f.needs_trust) true else null,
            .trust_warnings = if (f.needs_trust) f.warnings else null,
            .@"error" = f.@"error",
        },
    };
    const parent = if (q.launched_by) |id| try parentAt(l, a, id) else null;
    var m = ManagedSession.init(s.session_id, s.terminal, s.pid, dir, rc_name);
    m.auto_name = auto_name;
    m.chrome = q.chrome;
    m.launched_by = parent;
    m.account = account;
    m.setStartOptions(options);
    m.reaction_id = q.reaction;
    if (is_chat) {
        m.profile = "chat";
        m.reads_attachments = s.reads_attachments;
        try l.chat_folders.add(l.io, dir);
    }
    // Claude Code goes on with --effort after /clear too, which nothing says then.
    const effort: ?protocol.EffortLevel = if (q.effort) |e| std.meta.stringToEnum(protocol.EffortLevel, e) else null;
    if (effort) |e| {
        if (e != .unrecognized) try m.setEffort(a, @tagName(e));
    }
    {
        l.lock();
        defer l.unlock();
        try l.managed.add(m);
    }
    l.save();
    try l.c.refreshWait();
    // Until its transcript or its screen says one, its effort level is the one it was started with. Only once it is
    // tracked: a refresh that listed the sessions before it started would forget it again.
    if (try reading.startedWithEffort(l.c, s.session_id, effort)) l.c.emitSessions();
    // A folder trusted just now is one to offer from now on.
    refreshFolders(l);
    var r = result(true);
    r.session_id = s.session_id;
    r.warning = if (s.mcp_declined) MCP_DECLINED else null;
    return r;
}

/// The folders Gasho offers are read again (the repo area's).
pub fn refreshFolders(l: *Launched) void {
    if (l.d.repo.service) |service| service.refreshFoldersSoon();
}

pub fn rename(l: *Launched, a: Allocator, session_id: []const u8, name: []const u8, request_id: []const u8) !CommandResult {
    if (codex.has(l.d, session_id)) return codex.rename(l.d, a, session_id, name);
    if (agents.has(l.d, session_id)) return agents.rename(l.d, a, session_id, name);
    const found = try l.found(a, session_id) orelse
        return failed("このセッションの名前は変えられません。変えられるのは、Gasho が起動したセッションだけです。");
    var id = found.session_id;
    const terminal = found.terminal;
    var why: Why = .{};
    const checked = managed_zig.sessionName(a, name, &why) catch |e| switch (e) {
        error.Failed => return failed(why.text),
        else => return error.OutOfMemory,
    };
    if (found.hibernated != null) {
        // Told to Claude Code once it runs again (see wake); renaming is no reason to bring it back.
        {
            l.lock();
            defer l.unlock();
            _ = l.managed.named(id);
            _ = try l.managed.setName(id, checked);
            if (l.managed.getPtr(id)) |s| {
                if (s.hibernated) |*h| h.renamed = true;
            }
        }
        l.save();
        log("renaming hibernated {s} to \"{s}\"", .{ id, checked });
        l.c.emitSessions();
        var r = result(true);
        r.queued = false;
        return r;
    }
    // Also a name from the first message still waiting: the one asked for now wins.
    {
        l.lock();
        defer l.unlock();
        _ = l.managed.dropWhere(id, {}, isRenameInput);
        _ = l.managed.named(id);
        _ = try l.managed.setName(id, checked);
    }
    // /clear may have given the session its new id meanwhile: the /rename waits under that one.
    if (try l.found(a, id)) |m| id = m.session_id;
    // Other inputs waiting go first, and typing them can take long: the answer does not wait for them.
    var ahead = false;
    {
        l.lock();
        defer l.unlock();
        ahead = l.managed.pending(id) > 0;
        _ = try l.managed.enqueue(id, .{ .id = request_id, .text = try managed_zig.renameCommand(a, checked) });
    }
    // Saved with the name, before the /rename is typed.
    l.save();
    log("renaming {s} to \"{s}\"", .{ id, checked });
    l.c.emitSessions();
    const expired = try input.expiredWarning(l, a, id);
    var r = result(true);
    if (ahead) {
        r.queued = true;
        r.warning = expired;
        return r;
    }
    var warnings: std.ArrayList([]const u8) = .empty;
    if (expired) |e| try warnings.append(a, e);
    var flush_why: Why = .{};
    if (input.flushInputWhy(l, a, id, &flush_why)) |maybe| {
        // The queue may have held earlier inputs: what happened to those is not this request's to report.
        if (maybe) |o| if (o.id) |oid| if (std.mem.eql(u8, oid, request_id)) try warnings.appendSlice(a, o.warnings);
    } else |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {
            log("could not send /rename to {s} yet {s}", .{ id, flush_why.text });
            try warnings.append(a, "Claude Code の画面を操作できませんでした。名前の変更は待たせてあり、あとで送ります。");
        },
    }
    l.c.emitSessions();
    l.lock();
    defer l.unlock();
    const now = if (l.managed.byTerminal(terminal)) |m| m.session_id else id;
    r.queued = l.managed.pending(now) > 0;
    r.warning = if (warnings.items.len > 0) try std.mem.join(a, " ", warnings.items) else null;
    return r;
}

fn isRenameInput(_: void, q: managed_zig.QueuedInput) bool {
    return managed_zig.isRename(q.text);
}

/// Ends Claude Codes started outside Gasho (session.end), with SIGTERM to the process `claude agents` lists for each;
/// their conversations are kept.
pub fn end(l: *Launched, a: Allocator, session_ids: []const []const u8) !CommandResult {
    // A Claude Code that a plugin runs in its own folder is no session, and is never signalled.
    var why: Why = .{};
    const env = try accounts_area.claudeListEnv(l.d, a, null);
    const all = sessions.listAgents(a, l.io, l.d.cfg.claude_bin, env, &why) catch |e| switch (e) {
        error.Failed => return failed(why.text),
        else => return e,
    };
    var rows: std.ArrayList(sessions.AgentRow) = .empty;
    for (all) |r| {
        if (r.cwd) |c| if (try util.isInside(a, c, l.d.cfg.plugin_data_dir)) continue;
        try rows.append(a, r);
    }
    for (session_ids) |id| {
        var gashos = l.has(id);
        if (!gashos) {
            l.lock();
            defer l.unlock();
            for (rows.items) |r| {
                if (r.session_id != null and std.mem.eql(u8, r.session_id.?, id) and r.pid != null and l.own_pids.contains(r.pid.?)) gashos = true;
            }
        }
        if (gashos) return failed("Gasho が起動したセッションは、ここでは終了できません。終了するときは、セッションを削除してください。");
    }
    var ended: std.ArrayList([]const u8) = .empty;
    const Signalled = struct { id: []const u8, pid: i64 };
    var signalled: std.ArrayList(Signalled) = .empty;
    var no_process: std.ArrayList([]const u8) = .empty;
    for (session_ids) |id| {
        const row = for (rows.items) |r| {
            if (r.session_id != null and std.mem.eql(u8, r.session_id.?, id)) break r;
        } else {
            try ended.append(a, id);
            continue;
        };
        if (row.pid != null and row.pid.? != 0) {
            try signalled.append(a, .{ .id = id, .pid = row.pid.? });
        } else try no_process.append(a, id);
    }
    for (signalled.items) |s| managed_zig.signal(s.pid, .TERM);
    var waited: i64 = 0;
    while (waited < l.end_wait_ms) {
        const alive = for (signalled.items) |s| {
            if (managed_zig.isAlive(s.pid)) break true;
        } else false;
        if (!alive) break;
        try sleepMs(l.io, 250);
        waited += 250;
    }
    var running: std.ArrayList([]const u8) = .empty;
    for (signalled.items) |s| {
        if (managed_zig.isAlive(s.pid)) try running.append(a, s.id) else try ended.append(a, s.id);
    }
    if (ended.items.len > 0) log("ended Claude Code outside Gasho: {s}", .{try std.mem.join(a, ", ", try labels(l, a, ended.items))});
    var problems: std.ArrayList([]const u8) = .empty;
    if (running.items.len > 0) try problems.append(a, try std.fmt.allocPrint(a, "次の会話の Claude Code は終了しませんでした。元の端末で終了してください：{s}", .{try std.mem.join(a, "、", try labels(l, a, running.items))}));
    if (no_process.items.len > 0) try problems.append(a, try std.fmt.allocPrint(a, "次の会話はバックグラウンドで動いているため、終了できません：{s}", .{try std.mem.join(a, "、", try labels(l, a, no_process.items))}));
    try l.c.refreshWait();
    const warning: ?[]const u8 = if (problems.items.len > 0) try std.mem.join(a, " ", problems.items) else null;
    if (ended.items.len == 0) return failed(warning orelse "終了する会話がありません。");
    var r = result(true);
    r.ended = ended.items;
    r.warning = warning;
    return r;
}

/// What each session is called in the log and the messages: its title, its name, or the start of its id.
fn labels(l: *Launched, a: Allocator, ids: []const []const u8) ![]const []const u8 {
    const out = try a.alloc([]const u8, ids.len);
    for (ids, out) |id, *o| {
        const info = try l.c.info(a, id);
        o.* = blk: {
            if (info) |i| {
                if (i.title) |t| if (t.len > 0) break :blk t;
                if (i.name) |n| if (n.len > 0) break :blk n;
            }
            var n: usize = 0;
            var chars: usize = 0;
            while (n < id.len and chars < 8) : (chars += 1) n += std.unicode.utf8ByteSequenceLength(id[n]) catch 1;
            break :blk id[0..@min(n, id.len)];
        };
    }
    return out;
}

/// Removes a session started from Gasho. Claude Code is asked to end with SIGTERM; its conversation is kept. Then its
/// terminal is closed. Removed, its tab is no longer pinned.
pub fn remove(l: *Launched, a: Allocator, session_id: []const u8) !CommandResult {
    const r = try removeSession(l, a, session_id);
    if (r.ok) {
        l.c.pins.set(session_id, false);
        visual.removeSession(l.d, session_id);
    }
    return r;
}

fn removeSession(l: *Launched, a: Allocator, session_id: []const u8) !CommandResult {
    const not_ours = "このセッションは削除できません。削除できるのは、Gasho が起動したセッションだけです。";
    if (codex.has(l.d, session_id)) {
        log("removing Codex's session {s}; its conversation stays with Codex", .{session_id});
        const r = try l.d.codex.sessions.?.remove(a, session_id);
        Io.Dir.cwd().deleteTree(l.io, try l.attachmentsOf(a, session_id)) catch {};
        return r;
    }
    if (agents.of(l.d, session_id)) |acp| {
        log("removing {s}'s session {s}; its conversation stays with the agent", .{ acp.flavor().name, session_id });
        const r = try acp.remove(a, session_id);
        Io.Dir.cwd().deleteTree(l.io, try l.attachmentsOf(a, session_id)) catch {};
        return r;
    }
    if (!l.has(session_id)) return failed(not_ours);
    // One going to sleep or coming back is removed as what it turns out to be.
    try asleep.settledAsleep(l, session_id);
    const m = try l.record(a, session_id) orelse return failed(not_ours);
    // Its Claude Code and terminal have ended already; its PID may be another process's by now.
    const sleeping_ = m.hibernated != null;
    // From here on nothing is typed into it, and Gasho no longer shows it.
    {
        l.lock();
        defer l.unlock();
        if (!sleeping_) try l.own_pids.put(l.gpa, m.pid, {});
        l.managed.remove(session_id);
        _ = l.settle_until.remove(l.gpa, session_id);
    }
    if (sleeping_) l.c.forgetTracked(session_id);
    l.names.forgetLatePicker(l.io, session_id);
    l.save();
    l.c.emitSessions();
    if (!sleeping_) try endClaude(l, a, &m, session_id);
    for (try l.attachmentsOfSession(a, &m)) |dir| Io.Dir.cwd().deleteTree(l.io, dir) catch {};
    try reading.countRemoved(l.c, session_id);
    log("removed session {s} ({s}); closed its terminal {s}", .{ m.name, session_id, m.terminal });
    // Not waited for: a large folder takes a while, and the session is removed whether or not this works.
    const id = try l.gpa.dupe(u8, session_id);
    l.d.tasks.concurrent(l.io, removeClaudeTmp, .{ l, id, m.pid }) catch l.gpa.free(id);
    try l.c.refreshWait();
    return result(true);
}

/// Ends a session's Claude Code with SIGTERM, which keeps its conversation, and closes its terminal. One that does not
/// end in time is killed with its terminal.
pub fn endClaude(l: *Launched, a: Allocator, m: *const ManagedSession, session_id: []const u8) !void {
    const listed = try asleep.listClaude(l, a, m.account);
    var ours = false;
    for (listed.rows orelse &.{}) |r| {
        if (r.pid == m.pid) {
            ours = r.session_id != null and std.mem.eql(u8, r.session_id.?, session_id);
            break;
        }
    }
    if (!ours) {
        l.lock();
        defer l.unlock();
        _ = l.own_pids.swapRemove(m.pid);
    } else {
        managed_zig.signal(m.pid, .TERM);
        var waited: i64 = 0;
        while (waited < launched.REMOVE_WAIT_MS and managed_zig.isAlive(m.pid)) {
            try sleepMs(l.io, 250);
            waited += 250;
        }
    }
    try kill(l, a, m.terminal);
    if (ours and managed_zig.isAlive(m.pid)) {
        log("{s} did not end; stopping it", .{m.name});
        managed_zig.signal(m.pid, .KILL);
    }
}

/// Removes the temporary folder of a session just removed, once its Claude Code has ended. If it has not, or if the
/// folder is still needed, it stays for the regular clean-up. Takes `id`.
pub fn removeClaudeTmp(l: *Launched, id: []u8, pid: i64) Io.Cancelable!void {
    defer l.gpa.free(id);
    var waited: i64 = 0;
    while (waited < CLAUDE_END_WAIT_MS and managed_zig.isAlive(pid)) {
        try sleepMs(l.io, 100);
        waited += 100;
    }
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const shown = reading.tmpShownByOthers(l.c, a, id) catch return;
    if (managed_zig.isAlive(pid) or claudeTmpNeeded(l, id) or shown.contains(id)) {
        log("the temporary folder of {s} is left for the regular clean-up", .{id});
        return;
    }
    if (claude_tmp.removeSessionTmp(a, l.io, l.d.cfg.claude_tmp_dir, id, claude_tmp.uid())) |_| {} else |e| {
        log("could not remove the temporary folder of {s} {s}", .{ id, osError(a, e) catch "" });
    }
}

/// Whether the temporary folder of `id` is needed by another session: one Gasho keeps that may write to it or was forked
/// from it, or a conversation being opened again.
pub fn claudeTmpNeeded(l: *Launched, id: []const u8) bool {
    l.lock();
    defer l.unlock();
    if (l.managed.needsTmpOf(id)) return true;
    // Whether a Claude Code is being started on this conversation, and may not be listed yet.
    if (l.claude_tmp_opening.get(id)) |until| {
        if (until > nowAwake(l.io)) return true;
        _ = l.claude_tmp_opening.remove(l.gpa, id);
    }
    return false;
}

// ---- what a refresh does for them ----

/// Sessions started from Gasho whose Claude Code `claude agents` lists under another id: /clear made it go on in the
/// same process with another conversation. The session stays Gasho's under the new id.
pub fn followNewIds(l: *Launched, rows: []const sessions.AgentRow) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const Move = struct { from: []const u8, to: []const u8, name: []const u8 };
    var moves: std.ArrayList(Move) = .empty;
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| {
            // A hibernated session's PID is that of a Claude Code that has ended.
            if (m.hibernated != null) continue;
            const row = for (rows) |r| {
                if (r.pid == m.pid and r.session_id != null and r.session_id.?.len > 0) break r;
            } else continue;
            const to = row.session_id.?;
            // A process that started after the session was recorded is another Claude Code that got the same PID.
            if (std.mem.eql(u8, to, m.session_id) or (row.started_at != null and row.started_at.? > m.launched_at)) continue;
            try moves.append(a, .{ .from = m.session_id, .to = to, .name = m.name });
        }
    }
    var changed = false;
    for (moves.items) |mv| {
        if (l.has(mv.to)) continue;
        // gasho-daemon was not running when it went on under a new id: what its earlier conversation says is read now.
        if (!l.c.isTracked(mv.from)) try asleep.readLeftBehind(l, mv.from, mv.name);
        {
            l.lock();
            defer l.unlock();
            if (!try l.managed.rekey(mv.from, mv.to)) continue;
            if (l.settle_until.remove(l.gpa, mv.from)) |v| try l.settle_until.put(l.gpa, mv.to, v);
        }
        l.c.pins.rekey(mv.from, mv.to);
        visual.rekey(l.d, mv.from, mv.to);
        l.scheduled.rekey(mv.from, mv.to);
        l.following_new_ids.store(true, .seq_cst);
        try l.names.moveLatePicker(l.io, mv.from, mv.to);
        log("{s}: Claude Code went on with another conversation ({s}) in place of {s}", .{ mv.name, mv.to, mv.from });
        changed = true;
    }
    if (changed) l.save();
}

/// After a refresh: the PIDs of Claude Codes that have ended are no longer Gasho's own, and the sessions whose Claude
/// Code has ended are forgotten.
pub fn afterRefresh(l: *Launched, rows: []const sessions.AgentRow, seen: *const std.array_hash_map.String(void)) !void {
    {
        l.lock();
        defer l.unlock();
        var i: usize = 0;
        while (i < l.own_pids.count()) {
            const pid = l.own_pids.keys()[i];
            // One that ended while `claude agents` was read is still in rows.
            const listed = for (rows) |r| {
                if (r.pid == pid) break true;
            } else false;
            if (managed_zig.isAlive(pid) or listed) i += 1 else _ = l.own_pids.swapRemoveAt(i);
        }
    }
    try forgetEndedSessions(l, seen);
}

/// Managed sessions whose Claude Code has exited: drop them and close their terminal.
fn forgetEndedSessions(l: *Launched, seen: *const std.array_hash_map.String(void)) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var ended: std.ArrayList(ManagedSession) = .empty;
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| {
            if (m.hibernated == null and !seen.contains(m.session_id) and !managed_zig.isAlive(m.pid)) try ended.append(a, m);
        }
    }
    var changed = false;
    for (ended.items) |m| {
        var flushing = false;
        var kept = false;
        {
            l.lock();
            defer l.unlock();
            flushing = l.flushing.has(m.terminal);
            kept = l.managed.hasKept(m.session_id);
        }
        if (m.woken_from != null and (flushing or kept)) {
            // Once typing has stopped, what it was typing is back on the queue.
            if (flushing) continue;
            try backToHibernation(l, a, &m);
            changed = true;
            continue;
        }
        {
            l.lock();
            defer l.unlock();
            l.managed.remove(m.session_id);
            _ = l.settle_until.remove(l.gpa, m.session_id);
        }
        l.names.forgetLatePicker(l.io, m.session_id);
        try kill(l, a, m.terminal);
        for (try l.attachmentsOfSession(a, &m)) |dir| Io.Dir.cwd().deleteTree(l.io, dir) catch {};
        log("session {s} ended; closed its terminal {s}", .{ m.name, m.terminal });
        changed = true;
    }
    if (changed) l.save();
}

/// The Claude Code of a session that had come back ended before the inputs kept for it were typed. They stay, and the
/// screen says so and can try again.
fn backToHibernation(l: *Launched, a: Allocator, m: *const ManagedSession) !void {
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(m.session_id)) |s| {
            var h = s.woken_from orelse managed_zig.Hibernated{};
            s.woken_from = null;
            h.resume_error = ENDED_WITH_INPUTS;
            s.hibernated = h;
        }
        l.managed.recheckTyped(m.session_id);
        _ = l.settle_until.remove(l.gpa, m.session_id);
    }
    l.names.forgetLatePicker(l.io, m.session_id);
    try kill(l, a, m.terminal);
    try asleep.trackHibernated(l, m.session_id);
    log("{s} ({s}) ended before the inputs kept for it were typed; it is hibernated again", .{ m.name, m.session_id });
}

/// The sessions as they are sent: those Gasho is starting or removing are left out, and those it started carry what
/// Gasho keeps of them. `list` is filtered in place; what is added is in `a`.
pub fn view(l: *Launched, a: Allocator, list: []protocol.SessionInfo) []protocol.SessionInfo {
    return viewFailing(l, a, list) catch list;
}

const Slept = struct { at: usize, h: managed_zig.Hibernated };

fn viewFailing(l: *Launched, a: Allocator, list: []protocol.SessionInfo) ![]protocol.SessionInfo {
    var slept: std.ArrayList(Slept) = .empty;
    // Before the sessions' lock: the automations' is never taken inside it the other way round.
    const ids = try @import("../system/reactions.zig").automationIds(l.d, a);
    const out = try viewLocked(l, a, list, &slept, ids);
    for (slept.items) |x| try asleep.hibernatedInfo(l, a, out[x.at].session_id, x.h, &out[x.at]);
    return out;
}

fn viewLocked(l: *Launched, a: Allocator, list: []protocol.SessionInfo, slept: *std.ArrayList(Slept), ids: []const []const u8) ![]protocol.SessionInfo {
    l.lock();
    defer l.unlock();
    var n: usize = 0;
    for (list) |item| {
        var i = item;
        if (!l.managed.has(i.session_id) and i.pid != null and l.own_pids.contains(i.pid.?)) continue;
        if (l.managed.get(i.session_id)) |m| {
            // A session started from Gasho keeps the name it was given (also its Remote Control name).
            i.name = try a.dupe(u8, m.name);
            i.managed = true;
            // For `gasho-daemon attach`: a hibernated session has no terminal until it is back.
            i.terminal = if (m.hibernated == null) try a.dupe(u8, m.terminal) else null;
            const pending = l.managed.pendingInputs(i.session_id);
            i.pending_inputs = if (pending > 0) @intCast(pending) else null;
            const attachments = try l.attachmentsOf(a, i.session_id);
            var queued: std.ArrayList(protocol.WaitingInput) = .empty;
            for (try l.managed.waiting(a, i.session_id)) |q| {
                if (try input.waitingInput(a, &q, attachments)) |w| try queued.append(a, w);
            }
            i.queued_inputs = queued.items;
            i.previous_session_ids = try dupeList(a, m.previous_ids);
            if (m.launched_by) |lb| {
                const parent = if (l.managed.find(lb.session_id)) |p| p.session_id else lb.session_id;
                i.launched_by = .{ .session_id = try a.dupe(u8, parent), .cwd = try a.dupe(u8, lb.cwd) };
            } else i.launched_by = null;
            i.profile = m.sessionProfile();
            i.simplify = if (m.simplify) true else null;
            i.orchestration = if (m.orchestration and !m.switched.off) true else null;
            i.account = if (m.account) |x| try a.dupe(u8, x) else null;
            i.cvp = accounts_area.sessionCvp(l.d, m.account);
            // A Reaction's conversation (reactions.zig): known by its folder.
            i.automation_id = try @import("../system/reactions.zig").conversationOf(l.d, a, ids, m.cwd);
            i.reaction_id = if (m.reaction_id) |x| try a.dupe(u8, x) else null;
            if (m.hibernated) |h| {
                try slept.append(a, .{ .at = n, .h = try @import("../base/clone.zig").clone(a, h) });
            } else if (pending > 0 and l.resume_blocked.has(m.terminal)) {
                // Claude Code's file may say idle meanwhile (see flush_in).
                i.status = .waiting;
                i.waiting_for = try input.resumeWaitingFor(a, m.terminal);
            }
        }
        list[n] = i;
        n += 1;
    }
    return list[0..n];
}

fn dupeList(a: Allocator, list: ?[]const []const u8) Allocator.Error!?[]const []const u8 {
    const x = list orelse return null;
    const out = try a.alloc([]const u8, x.len);
    for (x, out) |v, *o| o.* = try a.dupe(u8, v);
    return out;
}

/// The sessions whose tokens are counted: those started from Gasho.
pub fn countedSessions(l: *Launched, a: Allocator) []const Counted {
    l.lock();
    defer l.unlock();
    const all = l.managed.all(a) catch return &.{};
    const out = a.alloc(Counted, all.len) catch return &.{};
    for (all, out) |m, *o| o.* = .{ .id = m.session_id, .forked_at = m.forkedAt() };
    return out;
}

pub const Counted = struct { id: []const u8, forked_at: ?i64 };
