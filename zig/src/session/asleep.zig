// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sessions that sleep and come back (asleep.rs, asleep/switch.rs, asleep/orchestrate.rs): sessions started from
//! Gasho that nobody uses are hibernated and brought back with `claude --resume`, sessions are forked, conversations of
//! a folder are listed and opened again, and a session goes on with another account or with the orchestration tools.
//! hibernate.zig decides. (The folder and repository messages are the repo area's.)
//!
//! What starting, typing and the other areas do is asked through `Host`, which launch.zig gives (`Asleep.host`).
//! Antigravity's and Qwen Code's areas have no session yet, so those branches of asleep.rs are not here.

const std = @import("std");
const accounts_area = @import("../system/accounts_area.zig");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const clone = @import("../base/clone.zig").clone;
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const protocol = @import("../proto/protocol.zig");
const screen = @import("../visual/screen.zig");
const launched = @import("launched.zig");
const Launched = launched.Launched;
const CommandResult = protocol.CommandResult;
const answering = @import("answering.zig");
const managed = @import("managed.zig");
const ManagedSession = managed.ManagedSession;
const hibernate_zig = @import("hibernate.zig");
const HibernateFacts = hibernate_zig.HibernateFacts;
const history_zig = @import("history.zig");
const reading = @import("reading.zig");
const sessions = @import("sessions.zig");
const state = @import("state.zig");
const terminal = @import("terminal.zig");
const transcript = @import("transcript.zig");
const dialogs = @import("dialogs.zig");
const switching = @import("switching.zig");
const orchestration = @import("../system/orchestration.zig");
const starting_zig = @import("starting.zig");
const st = @import("start_types.zig");

pub const ClaudeStart = st.ClaudeStart;
pub const ClaudeStarted = st.ClaudeStarted;
pub const StartResult = st.StartResult;

/// How often the sessions are looked at for one to hibernate (see hibernateIdle).
pub const HIBERNATE_CHECK_MS: i64 = 60_000;
/// A hibernated session whose account was logged out (with force) meanwhile.
const ACCOUNT_GONE = "このセッションのアカウントは、ログアウトされて、もう保存されていません。アカウントを選んで再開するか、フォークしてください。";
/// A fork: how long Claude Code may take to show its prompt box once it runs, and then to write the copy's transcript.
const FORK_READY_MS: i64 = 15_000;
const FORK_TRANSCRIPT_MS: i64 = 5_000;
/// Why a hibernated session is not brought back while its conversation is open elsewhere (see hibernatedRow).
pub const OPEN_OUTSIDE = "この会話は Gasho の外の Claude Code で開かれています。そちらを終了してから、もう一度再開してください。";
const RESUME_ASKED = "前の発言から時間がたっていて会話も長いため、Claude Code が再開のしかたを尋ねました。会話はそのまま引き継いでいます。次の返答では、会話をすべて読み直します（時間とトークンが多くかかります）。";
const FORK_RESUME_ASKED = "前の発言から時間がたっていて会話も長いため、Claude Code が再開のしかたを尋ねました。フォークなので、会話はそのまま引き継いでいます。次の返答では、会話をすべて読み直します（時間とトークンが多くかかります）。";
const NO_TERMINAL = "この working server では、セッションの端末を用意できないので、セッションを起動できません。gasho-daemon の doctor で確かめてください。";
const MCP_DECLINED = "このフォルダーの .mcp.json にある MCP サーバーは、使わない設定にして起動しました（Claude Code の確認に「使わない」と答えました）。使うときは、端末で claude を起動して /mcp から有効にしてください。";
const NOTHING_SAID = "このセッションには、まだ会話がありません。最初の発言のあとでフォークしてください。";
const RESUME_FAILED = "Claude Code を再開できませんでした。";

pub const NOT_GASHOS = "アカウントを切り替えられるのは、Gasho から起動したセッションだけです。";
pub const NOT_CLAUDE = "アカウントを切り替えられるのは、Claude Code のセッションだけです。";
pub const SAME_ACCOUNT = "このセッションは、すでにそのアカウントで動いています。";
/// The rule of claudeAccountOf: what runs for a conversation of an API connection never sends it elsewhere.
pub const API_STAYS = "API 接続で動いている会話は、ほかのアカウントへ切り替えられません（会話の中身を、別の接続先へ送らないため）。";
pub const NOT_LOGGED_IN = "そのアカウントはログインしていません。ログインしてから切り替えてください。";
pub const NOT_HIBERNATED = "セッションを休止できなかったため、アカウントを切り替えていません。";
pub const NOT_SWITCHED = "アカウントを切り替えられなかったため、元のアカウントで再開しました。";
const NOT_REOPENED = "セッションを休止できなかったため、開き直していません。";
/// The default account of Claude Code (accounts.rs).
const HOME = "home";

/// The work asked of the parts that start, type and keep accounts.
pub const Host = struct {
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// launch.rs start_claude: starts it in a new terminal (`terminal` names it, else a new name).
        startClaude: *const fn (*anyopaque, Allocator, []const u8, []const u8, ClaudeStart, ?[]const u8) anyerror!StartResult,
        /// launch.rs claude_listed: goes on waiting for a Claude Code a restart left starting.
        claudeListed: *const fn (*anyopaque, Allocator, []const u8, i64, []const u8, []const u8, ClaudeStart) anyerror!StartResult,
        /// launch.rs end_claude.
        endClaude: *const fn (*anyopaque, Allocator, *const ManagedSession, []const u8) anyerror!void,
        /// launch.rs answer_resume_question.
        answerResumeQuestion: *const fn (*anyopaque, Allocator, []const u8, *Why) anyerror!bool,
        /// launch.rs type_input (no flags, not while busy).
        typeInput: *const fn (*anyopaque, Allocator, []const u8, []const u8, *Why) anyerror!switching.TypeResult,
        /// launch.rs flush_waiting_inputs.
        flushWaitingInputs: *const fn (*anyopaque) void,
        /// launch.rs current_status.
        currentStatus: *const fn (*anyopaque, Allocator, i64) anyerror!?protocol.SessionStatus,
        /// The switches (busy.rs), for ultracode and fast mode after a resume.
        switching: *const fn (*anyopaque) *const switching.Host,
        /// daemon/accounts.rs account_to_start. Fails with why.
        accountToStart: *const fn (*anyopaque, Allocator, protocol.AgentKind, ?[]const u8, ?[]const u8, *Why) anyerror![]const u8,
        hasAccount: *const fn (*anyopaque, []const u8) bool,
        isApi: *const fn (*anyopaque, []const u8) bool,
        loggedIn: *const fn (*anyopaque, []const u8) anyerror!bool,
        /// daemon/automations.rs reaction_that_started.
        reactionThatStarted: *const fn (*anyopaque, Allocator, []const u8) anyerror!?[]const u8,
        /// launch.rs resume_codex: a conversation that Claude Code has no transcript for.
        resumeCodex: *const fn (*anyopaque, Allocator, []const u8, ?[]const u8) anyerror!CommandResult,
    };
};

/// `claude agents`: null rows when it failed, and why.
pub const Listed = struct { rows: ?[]const sessions.AgentRow, why: []const u8 = "" };

/// A hibernated session being brought back: counted, as the ones that wait for it hold it too.
pub const Waking = struct {
    refs: std.atomic.Value(u32) = .init(1),
    done: Io.Event = .unset,
    arena: std.heap.ArenaAllocator,
    result: CommandResult = .{ .ok = false },

    pub fn release(w: *Waking, gpa: Allocator) void {
        if (w.refs.fetchSub(1, .acq_rel) != 1) return;
        w.arena.deinit();
        gpa.destroy(w);
    }
};

const Ending = struct {
    refs: std.atomic.Value(u32) = .init(1),
    done: Io.Event = .unset,

    fn release(e: *Ending, gpa: Allocator) void {
        if (e.refs.fetchSub(1, .acq_rel) != 1) return;
        gpa.destroy(e);
    }
};

const Interrupted = struct { terminal: []const u8, pid: i64 };

/// What the daemon keeps for the sessions that sleep and come back. The maps are guarded by Launched.mutex.
pub const Asleep = struct {
    gpa: Allocator,
    host: ?Host = null,
    /// The hibernated sessions being brought back (see wake).
    waking: std.array_hash_map.String(*Waking) = .empty,
    /// The sessions whose Claude Code is being ended to hibernate them.
    hibernating: std.array_hash_map.String(*Ending) = .empty,
    /// Terminals found still bringing a session back after a restart, to be taken over (their strings in gpa).
    interrupted: std.array_hash_map.String(Interrupted) = .empty,
    /// The sessions being given the orchestration tools.
    reopening: launched.Set = .{},
    sweeping_idle: std.atomic.Value(bool) = .init(false),

    pub fn init(gpa: Allocator) Asleep {
        return .{ .gpa = gpa };
    }

    pub fn deinit(a: *Asleep) void {
        const gpa = a.gpa;
        for (a.waking.keys(), a.waking.values()) |k, w| {
            gpa.free(k);
            w.release(gpa);
        }
        a.waking.deinit(gpa);
        for (a.hibernating.keys(), a.hibernating.values()) |k, e| {
            gpa.free(k);
            e.release(gpa);
        }
        a.hibernating.deinit(gpa);
        for (a.interrupted.keys(), a.interrupted.values()) |k, v| {
            gpa.free(k);
            gpa.free(v.terminal);
        }
        a.interrupted.deinit(gpa);
        a.reopening.deinit(gpa);
    }
};

fn host(l: *Launched) Host {
    // Wiring.create sets it before anything of the sessions runs.
    return l.asleep.host orelse @panic("the sessions' host is not set");
}

fn failed(text: []const u8) CommandResult {
    return .{ .ok = false, .@"error" = text };
}

fn asleepResult(a: Allocator, session_id: []const u8) Allocator.Error!CommandResult {
    return .{ .ok = true, .session_id = try a.dupe(u8, session_id) };
}

fn withWarnings(a: Allocator, r: CommandResult, warnings: []const []const u8) Allocator.Error!CommandResult {
    var out = r;
    out.warning = if (warnings.len == 0) null else try std.mem.join(a, " ", warnings);
    return out;
}

fn effortOf(word: []const u8) ?protocol.EffortLevel {
    const e = std.meta.stringToEnum(protocol.EffortLevel, word) orelse return null;
    return if (e == .unrecognized) null else e;
}

fn sleepMs(l: *Launched, ms: i64) Io.Cancelable!void {
    try l.io.sleep(.fromMilliseconds(ms), .awake);
}

fn canLaunch(l: *Launched) bool {
    l.d.mutex.lockUncancelable(l.io);
    defer l.d.mutex.unlock(l.io);
    return l.d.can_launch;
}

fn isDir(l: *Launched, path: []const u8) bool {
    const s = Io.Dir.cwd().statFile(l.io, path, .{}) catch return false;
    return s.kind == .directory;
}

/// The hibernated sessions whose Claude Code has ended (none writes their transcripts any more).
pub fn sleeping(l: *Launched, id: []const u8) bool {
    {
        l.lock();
        defer l.unlock();
        const m = l.managed.get(id) orelse return false;
        const h = m.hibernated orelse return false;
        if (h.resume_error) |e| if (std.mem.eql(u8, e, OPEN_OUTSIDE)) return false;
        if (l.asleep.hibernating.contains(id)) return false;
    }
    l.c.mutex.lockUncancelable(l.io);
    defer l.c.mutex.unlock(l.io);
    const t = l.c.tracked.get(id) orelse return true;
    return t.info.pid == null;
}

pub fn isWaking(l: *Launched, id: []const u8) bool {
    l.lock();
    defer l.unlock();
    return l.asleep.waking.contains(id);
}

pub fn hibernatedIds(l: *Launched, a: Allocator) Allocator.Error![]const []const u8 {
    return l.hibernatedIds(a);
}

/// The account a session was started with; null: the default one.
pub fn claudeAccountOf(l: *Launched, a: Allocator, session_id: []const u8) Allocator.Error!?[]const u8 {
    if (accounts_area.of(l.d) != null) return try accounts_area.claudeAccountOf(l.d, a, session_id);
    const m = try l.found(a, session_id) orelse return null;
    return m.account;
}

/// `claude agents --json` with the account `account` (while saved, else the default).
pub fn listClaude(l: *Launched, a: Allocator, account: ?[]const u8) !Listed {
    var why: Why = .{};
    const rows = sessions.listAgents(a, l.io, l.d.cfg.claude_bin, try accounts_area.claudeListEnv(l.d, a, account), &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => return .{ .rows = null, .why = why.text },
    };
    return .{ .rows = rows };
}

// ---- what is kept of the sessions while they run ----

/// Keeps what a running session goes on with after /clear: its effort level, and when Claude last scheduled work in its
/// process.
pub fn remember(l: *Launched, session_id: []const u8, effort: ?protocol.EffortLevel, scheduled_at: ?i64) void {
    if (effort) |e| rememberEffort(l, session_id, e);
    const at = scheduled_at orelse return;
    {
        l.lock();
        defer l.unlock();
        const m = l.managed.getPtr(session_id) orelse return;
        // From before this Claude Code started, its transcript can still say so: that work ended with the process.
        if (m.hibernated != null or at < m.launched_at or at <= (m.scheduledAt() orelse 0)) return;
        m.setScheduledAt(l.managed.allocatorOf(session_id).?, at) catch return;
    }
    l.save();
}

/// Keeps a running session's effort level, which it goes on with after /clear without anything saying so.
pub fn rememberEffort(l: *Launched, session_id: []const u8, effort: protocol.EffortLevel) void {
    if (effort == .unrecognized) return;
    const e = @tagName(effort);
    {
        l.lock();
        defer l.unlock();
        const m = l.managed.getPtr(session_id) orelse return;
        if (m.hibernated != null) return;
        if (m.effort()) |had| if (std.mem.eql(u8, had, e)) return;
        m.setEffort(l.managed.allocatorOf(session_id).?, e) catch return;
    }
    l.save();
}

/// gasho-daemon was not running when a session went on under a new id: what its earlier conversation says is read now.
pub fn readLeftBehind(l: *Launched, from: []const u8, name: []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const found = try transcript.findTranscript(a, l.io, l.d.cfg.claude_dir, from) orelse return;
    _ = Io.Dir.cwd().statFile(l.io, found, .{}) catch {
        log("{s}: cannot read {s}", .{ name, found });
        return;
    };
    var tail, var meta = try transcript.followTranscript(l.gpa, l.io, found);
    defer tail.deinit();
    defer meta.deinit();
    remember(l, from, meta.effort, meta.scheduled_at);
}

// ---- hibernated sessions ----

/// What a hibernated session shows, over what was last known of it while it ran. Strings are in `a`.
pub fn hibernatedInfo(l: *Launched, a: Allocator, id: []const u8, h: managed.Hibernated, info: *protocol.SessionInfo) Allocator.Error!void {
    info.status = .idle;
    info.waiting_for = null;
    info.pid = null;
    info.rc_mode = .none;
    if (h.model) |m| info.model = try a.dupe(u8, m);
    if (h.effort) |e| if (effortOf(e)) |x| {
        info.effort = x;
    };
    if (h.ultracode) |u| info.ultracode = u;
    if (h.fast) |f| info.fast = f;
    info.plan = if (h.permission_mode != null and std.mem.eql(u8, h.permission_mode.?, screen.PLAN)) true else null;
    info.hibernation = if (isWaking(l, id)) .resuming else .hibernated;
    if (h.resume_error) |e| info.resume_error = try a.dupe(u8, e);
}

fn refEnding(l: *Launched, id: []const u8) ?*Ending {
    l.lock();
    defer l.unlock();
    const e = l.asleep.hibernating.get(id) orelse return null;
    _ = e.refs.fetchAdd(1, .acq_rel);
    return e;
}

fn awaitEnding(l: *Launched, id: []const u8) Io.Cancelable!void {
    const e = refEnding(l, id) orelse return;
    defer e.release(l.gpa);
    try e.done.wait(l.io);
}

/// A session going to sleep or coming back has done so (remove waits for it).
pub fn settledAsleep(l: *Launched, session_id: []const u8) Io.Cancelable!void {
    try awaitEnding(l, session_id);
    const w = refWaking(l, session_id) orelse return;
    defer w.release(l.gpa);
    try w.done.wait(l.io);
}

/// After a restart: a session saved as hibernated may still have a Claude Code running. A terminal that was bringing it
/// back is taken over (wakeInterrupted). One that was being ended gets the time an end takes: if it goes on running,
/// the session simply is not hibernated.
pub fn settleHibernated(
    l: *Launched,
    id: []const u8,
    live: []const terminal.Named,
    listed: *?Listed,
    a: Allocator,
) !void {
    const m = try l.record(a, id) orelse return;
    const h = m.hibernated orelse return;
    if (h.resuming_in) |r| {
        for (live) |x| {
            if (std.mem.eql(u8, x.name, r) and x.hello.exited == null and managed.isAlive(x.hello.pid)) {
                l.lock();
                defer l.unlock();
                try l.own_pids.put(l.gpa, x.hello.pid, {});
                try putInterrupted(l, id, r, x.hello.pid);
                return;
            }
        }
        // Also one that was too slow to answer just now.
        killTerminal(l, a, r);
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(id)) |p| if (p.hibernated) |*ph| {
            ph.resuming_in = null;
        };
    }
    var there: ?terminal.HostHello = null;
    for (live) |x| if (std.mem.eql(u8, x.name, m.terminal)) {
        there = x.hello;
    };
    if (there == null or there.?.pid != m.pid) {
        if (listed.* == null) listed.* = try listClaude(l, a, try claudeAccountOf(l, a, id));
        const rows = if (listed.*) |x| x.rows orelse &.{} else &.{};
        if (!stillRuns(m.pid, id, rows)) return;
    }
    if (try endsInTime(l, m.pid, there)) {
        killTerminal(l, a, m.terminal);
        return;
    }
    log("{s} ({s}) still runs in {s}; it is not hibernated", .{ m.name, id, m.terminal });
    try stayAwake(l, id);
}

fn killTerminal(l: *Launched, a: Allocator, name: []const u8) void {
    l.terminals.kill(a, name) catch {};
}

/// Launched.mutex is held.
fn putInterrupted(l: *Launched, id: []const u8, t: []const u8, pid: i64) Allocator.Error!void {
    const gpa = l.gpa;
    const own = try gpa.dupe(u8, t);
    errdefer gpa.free(own);
    const found = try l.asleep.interrupted.getOrPut(gpa, id);
    if (found.found_existing) {
        gpa.free(found.value_ptr.terminal);
    } else {
        found.key_ptr.* = gpa.dupe(u8, id) catch |e| {
            _ = l.asleep.interrupted.swapRemove(id);
            return e;
        };
    }
    found.value_ptr.* = .{ .terminal = own, .pid = pid };
}

/// Gives a Claude Code that was being ended the time an end takes, and tells whether it has ended.
fn endsInTime(l: *Launched, pid: i64, there: ?terminal.HostHello) Io.Cancelable!bool {
    const exited = there != null and there.?.exited != null;
    var waited: i64 = 0;
    while (waited < l.end_wait_ms and !exited and managed.isAlive(pid)) {
        try sleepMs(l, 250);
        waited += 250;
    }
    return exited or !managed.isAlive(pid);
}

/// The session turns out not to be hibernated: its Claude Code runs on, and a new name given meanwhile is sent to it.
pub fn stayAwake(l: *Launched, id: []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    l.lock();
    defer l.unlock();
    const m = l.managed.getPtr(id) orelse return;
    const renamed = if (m.hibernated) |h| h.renamed == true else false;
    m.hibernated = null;
    if (renamed) {
        const text = try managed.renameCommand(arena.allocator(), m.name);
        try l.managed.unshift(id, .{ .text = text, .auto = true });
    }
}

fn isOwn(l: *Launched, pid: i64) bool {
    l.lock();
    defer l.unlock();
    return l.own_pids.contains(pid);
}

/// Whether a Claude Code that is not Gasho's has this hibernated session's conversation open. Fails, with `why`, when
/// `claude agents` does.
fn openOutside(l: *Launched, a: Allocator, id: []const u8, pid: i64, why: *Why) !bool {
    const listed = try listClaude(l, a, try claudeAccountOf(l, a, id));
    const rows = listed.rows orelse return why.fail(a, "{s}", .{listed.why});
    for (rows) |r| {
        const sid = r.session_id orelse continue;
        const p = r.pid orelse continue;
        if (std.mem.eql(u8, sid, id) and p != pid and !isOwn(l, p) and managed.isAlive(p)) return true;
    }
    return false;
}

/// A hibernated session is followed again, from its transcript (after a restart of gasho-daemon, or once it is
/// hibernated again).
pub fn trackHibernated(l: *Launched, id: []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const m = try l.record(a, id) orelse return;
    var info = state.newSession(.{ .session_id = id, .cwd = m.cwd });
    info.name = m.name;
    info.status = .idle;
    try l.c.putTracked(info);
    try reading.follow(l.c, id, .{});
    const details = try l.c.folderDetails(a, m.cwd);
    l.c.mutex.lockUncancelable(l.io);
    defer l.c.mutex.unlock(l.io);
    if (l.c.tracked.get(id)) |t| {
        var next = t.info;
        next.github = details.github;
        next.repos = details.repos;
        next.worktree = details.worktree;
        try t.set(next);
    }
}

/// A line of `claude agents` with the id of a hibernated session. The Claude Code that was ended may still be listed,
/// and one coming back is Gasho's own. Any other has the conversation open outside Gasho: Gasho lets go of the session
/// unless inputs wait for it. Returns whether the line is to be passed over.
pub fn hibernatedRow(l: *Launched, row: sessions.AgentRow) !bool {
    const id = row.session_id orelse "";
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const m = try l.record(a, id) orelse return false;
    const h = m.hibernated orelse return false;
    {
        l.lock();
        defer l.unlock();
        if (l.asleep.hibernating.contains(id)) return true;
    }
    if (row.pid) |p| if (p == m.pid) return true;
    if (isWaking(l, id)) return false;
    // One that failed to come back, or has ended since the list was read.
    const p = row.pid orelse return true;
    if (isOwn(l, p) or !managed.isAlive(p)) return true;
    const pending = pending: {
        l.lock();
        defer l.unlock();
        break :pending l.managed.pendingInputs(id);
    };
    if (pending > 0) {
        if (h.resume_error == null or !std.mem.eql(u8, h.resume_error.?, OPEN_OUTSIDE)) {
            log("hibernated session {s} ({s}) was opened outside Gasho; the inputs waiting for it are kept", .{ m.name, id });
            {
                l.lock();
                defer l.unlock();
                if (l.managed.getPtr(id)) |x| if (x.hibernated) |*xh| {
                    xh.resume_error = OPEN_OUTSIDE;
                };
            }
            l.save();
        }
        return true;
    }
    log("hibernated session {s} ({s}) was opened outside Gasho; it is no longer one of Gasho's sessions", .{ m.name, id });
    {
        l.lock();
        defer l.unlock();
        l.managed.remove(id);
    }
    l.save();
    return false;
}

// ---- hibernating ----

/// What a conversation says that hibernating a session needs (conversation_state).
pub const ConvState = struct {
    has_transcript: bool,
    claude_status: ?[]const u8,
    claude_at: ?f64,
    question: bool,
    scheduled_at: ?i64,
    named_model: ?[]const u8,
    banner_model: ?[]const u8,
};

pub fn conversationState(l: *Launched, a: Allocator, id: []const u8) !?ConvState {
    const conv = l.c.reading.get(l.io, id) orelse return null;
    defer conv.release();
    try reading.readConversation(l.io, conv);
    defer conv.mutex.unlock(l.io);
    const dupe = struct {
        fn f(al: Allocator, s: ?[]const u8) Allocator.Error!?[]const u8 {
            return if (s) |x| try al.dupe(u8, x) else null;
        }
    }.f;
    return .{
        .has_transcript = conv.transcript != null,
        .claude_status = try dupe(a, conv.claude_status),
        .claude_at = conv.claude_at,
        .question = conv.meta.question != null,
        .scheduled_at = conv.meta.scheduled_at,
        .named_model = try dupe(a, conv.meta.named_model),
        .banner_model = try dupe(a, conv.banner_model),
    };
}

/// What facts_base reads of a running session started from Gasho.
const FactsBase = struct {
    info: protocol.SessionInfo,
    conv: ConvState,
    zellij: bool,
    terminal: []const u8,
    pid: i64,
    cwd: []const u8,
    launched_at: i64,
    scheduled_at: i64,
    can_launch: bool,
};

fn factsBase(l: *Launched, a: Allocator, id: []const u8) !?FactsBase {
    const info = try l.c.info(a, id) orelse return null;
    const m = try l.record(a, id) orelse return null;
    if (m.hibernated != null) return null;
    if (isWaking(l, id)) return null;
    const conv = try conversationState(l, a, id) orelse return null;
    return .{
        .info = info,
        .conv = conv,
        .zellij = m.zellij,
        .terminal = m.terminal,
        .pid = m.pid,
        .cwd = m.cwd,
        .launched_at = m.launched_at,
        .scheduled_at = @max(conv.scheduled_at orelse 0, m.scheduledAt() orelse 0),
        .can_launch = canLaunch(l),
    };
}

/// What is known of the session now, with what its terminal shows. Read again after each wait.
fn hibernateFacts(
    l: *Launched,
    a: Allocator,
    id: []const u8,
    b: *const FactsBase,
    typed: ?[]const u8,
    attached: bool,
    permission_mode: ?[]const u8,
) !HibernateFacts {
    const info = try l.c.info(a, id) orelse b.info;
    const now = util.nowMs();
    // What the screens are shown of it: also a question or permission that no hook holds.
    var shown = [_]protocol.SessionInfo{info};
    answering.withPermissionRequests(l, a, &shown);
    const permission_requests = if (shown[0].permission_requests) |x| x.len else 0;
    const late_picker = l.names.latePickerUntil(l.io, id) != null;
    var pending: usize = 0;
    var operating: bool = late_picker;
    {
        l.lock();
        defer l.unlock();
        pending = l.managed.pending(id);
        operating = operating or l.flushing.has(b.terminal) or
            (l.settle_until.get(id) orelse 0) > now;
    }
    const activity = try a.dupe(?i64, &.{
        info.last_activity_at,
        info.started_at,
        b.launched_at,
        if (b.conv.claude_at) |x| if (std.math.isNan(x)) 0 else std.math.lossyCast(i64, x) else null,
    });
    return .{
        .zellij = b.zellij,
        .resumable = b.can_launch and b.conv.has_transcript,
        .status = @tagName(info.status),
        .claude_status = b.conv.claude_status,
        .background = if (info.background) |x| x.len else 0,
        .pending_inputs = pending,
        .permission_requests = permission_requests,
        .question = b.conv.question,
        // settle_until keeps its time until the next input: only a time still to come means anything.
        .operating = operating,
        .scheduled = b.scheduled_at > 0 and b.scheduled_at >= (info.started_at orelse 0),
        .typed = typed,
        .attached = attached,
        .permission_mode = permission_mode,
        .activity = activity,
    };
}

fn screenOf(l: *Launched, a: Allocator, name: []const u8) !?screen.Screen {
    var why: Why = .{};
    return l.terminals.screen(a, name, &why) catch |e| switch (e) {
        error.Failed => null,
        else => |x| x,
    };
}

/// Whether a session started from Gasho has been left alone long enough, and can be stopped without losing anything:
/// the permission mode to bring it back in if so, and null if not. The mode is static.
pub fn readyToHibernate(l: *Launched, a: Allocator, id: []const u8, after_ms: i64) !?[]const u8 {
    const b = try factsBase(l, a, id) orelse return null;
    const now = util.nowMs();
    // The terminal is asked only about a session that all the rest allows.
    const first = try hibernateFacts(l, a, id, &b, "", false, "auto");
    if (!hibernate_zig.mayHibernate(&first, now, after_ms)) return null;
    if (!isDir(l, b.cwd)) return null;
    if (try host(l).vtable.currentStatus(host(l).ctx, a, b.pid) != .idle) return null;
    const s = try screenOf(l, a, b.terminal) orelse return null;
    const hello = l.terminals.hello(a, b.terminal) catch |e| switch (e) {
        error.Failed => null,
        else => |x| return x,
    } orelse return null;
    const mode = try screen.permissionModeShown(a, s.plain);
    const attached = (hello.viewers orelse 0) > 0;
    const second = try hibernateFacts(l, a, id, &b, try screen.typedInBox(a, s), attached, mode);
    if (!hibernate_zig.mayHibernate(&second, now, after_ms)) return null;
    return mode;
}

/// Hibernates the sessions that nobody uses, one at a time, Codex's too. (The other agents have no sessions until they
/// are ported.)
pub fn hibernateIdle(l: *Launched) !void {
    const after_ms = l.d.cfg.hibernate_after_ms orelse return;
    if (l.asleep.sweeping_idle.swap(true, .seq_cst)) return;
    defer l.asleep.sweeping_idle.store(false, .seq_cst);
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var ids: std.ArrayList([]const u8) = .empty;
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| try ids.append(a, m.session_id);
    }
    for (ids.items) |id| {
        if (try readyToHibernate(l, a, id, after_ms)) |mode| try hibernate(l, id, mode);
    }
    if (l.d.codex.sessions) |s| try s.hibernateIdle(after_ms);
    try agents.hibernateIdle(l.d, after_ms);
}

/// Ends a session's Claude Code and terminal as a removal does, and keeps the session: what it goes on with is saved
/// first. If that cannot be saved, it is not hibernated.
pub fn hibernate(l: *Launched, id: []const u8, permission_mode: []const u8) !void {
    return hibernateWith(l, id, permission_mode, null);
}

/// What orchestrate.rs gives a session as it is hibernated: the tools, and whether nothing was said in it.
const Give = struct { unused: bool };

fn hibernateWith(l: *Launched, id: []const u8, permission_mode: []const u8, give: ?Give) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const info = try l.c.info(a, id) orelse return;
    const c = try conversationState(l, a, id);
    const named = if (c) |x| x.named_model else null;
    const banner = if (c) |x| x.banner_model else null;
    // From here on inputs wait for it to come back, and nothing is typed into it.
    const model = hibernate_zig.resumeModel(info.model, &.{ named, banner });
    const saved: managed.Hibernated = saved: {
        l.lock();
        defer l.unlock();
        const m = l.managed.getPtr(id) orelse return;
        const own = l.managed.allocatorOf(id).?;
        var effort: ?[]const u8 = null;
        if (info.effort) |e| {
            if (e != .unrecognized) effort = @tagName(e);
        }
        if (effort == null) effort = if (m.effort()) |e| try own.dupe(u8, e) else null;
        m.hibernated = .{
            .at = util.nowMs(),
            .model = if (model) |x| try own.dupe(u8, x) else null,
            .effort = effort,
            .ultracode = if (info.ultracode == true) true else null,
            .fast = if (info.fast == true) true else null,
            .permission_mode = try own.dupe(u8, permission_mode),
        };
        if (give) |g| {
            m.hibernated.?.unused = if (g.unused) true else null;
            giveTools(m);
        }
        break :saved try clone(a, m.hibernated.?);
    };
    const ending = try l.gpa.create(Ending);
    ending.* = .{};
    {
        l.lock();
        defer l.unlock();
        const found = try l.asleep.hibernating.getOrPut(l.gpa, id);
        if (found.found_existing) {
            found.value_ptr.*.done.set(l.io);
            found.value_ptr.*.release(l.gpa);
        } else {
            found.key_ptr.* = try l.gpa.dupe(u8, id);
        }
        found.value_ptr.* = ending;
        _ = ending.refs.fetchAdd(1, .acq_rel);
    }
    defer ending.release(l.gpa);
    // Those that wait for it go on once it is all done, also when it failed.
    defer ending.done.set(l.io);
    const result = endToHibernate(l, a, id, saved);
    {
        l.lock();
        defer l.unlock();
        if (l.asleep.hibernating.fetchSwapRemove(id)) |e| {
            l.gpa.free(e.key);
            e.value.release(l.gpa);
        }
    }
    try result;
    l.c.emitSessions();
    // Inputs that came in meanwhile, if it went on running after all.
    const still = still: {
        l.lock();
        defer l.unlock();
        break :still if (l.managed.get(id)) |m| m.hibernated != null else false;
    };
    if (!still) host(l).vtable.flushWaitingInputs(host(l).ctx);
}

fn endToHibernate(l: *Launched, a: Allocator, id: []const u8, saved: managed.Hibernated) !void {
    const m = try l.record(a, id) orelse return;
    l.trySave() catch |e| {
        log("could not save that {s} ({s}) is hibernated; it goes on running {s}", .{ m.name, id, try osError(a, e) });
        // Only this hibernation is called off: what it saved meanwhile is the session's.
        const same = same: {
            l.lock();
            defer l.unlock();
            const now = l.managed.get(id) orelse break :same false;
            const h = now.hibernated orelse break :same false;
            break :same try managed.sameHibernated(a, h, saved);
        };
        if (same) try stayAwake(l, id);
        return;
    };
    l.c.emitSessions();
    try host(l).vtable.endClaude(host(l).ctx, a, &m, id);
    {
        l.lock();
        defer l.unlock();
        _ = l.settle_until.remove(l.gpa, id);
    }
    l.names.forgetLatePicker(l.io, id);
    {
        l.c.mutex.lockUncancelable(l.io);
        defer l.c.mutex.unlock(l.io);
        if (l.c.tracked.get(id)) |t| t.info.pid = null;
    }
    log("hibernated {s} ({s})", .{ m.name, id });
}

// ---- waking ----

/// `session.wake`: brings a hibernated session back; the screen follows how that goes with the session's state.
pub fn wakeAsked(l: *Launched, a: Allocator, session_id: []const u8) !CommandResult {
    // Also by an id it had before /clear.
    const m = try l.found(a, session_id) orelse return failed("このセッションは見つかりません。");
    if (m.hibernated != null) (try wake(l, m.session_id)).release(l.gpa);
    return asleepResult(a, m.session_id);
}

fn refWaking(l: *Launched, id: []const u8) ?*Waking {
    l.lock();
    defer l.unlock();
    const w = l.asleep.waking.get(id) orelse return null;
    _ = w.refs.fetchAdd(1, .acq_rel);
    return w;
}

/// Brings a hibernated session back, once however often it is asked for. It goes on whether or not what is returned
/// is awaited. The caller releases it (awaitWake does).
pub fn wake(l: *Launched, session_id: []const u8) !*Waking {
    if (refWaking(l, session_id)) |w| return w;
    const w = try l.gpa.create(Waking);
    w.* = .{ .arena = .init(l.gpa) };
    {
        l.lock();
        defer l.unlock();
        if (l.asleep.waking.get(session_id)) |other| {
            w.arena.deinit();
            l.gpa.destroy(w);
            _ = other.refs.fetchAdd(1, .acq_rel);
            return other;
        }
        const key = try l.gpa.dupe(u8, session_id);
        errdefer l.gpa.free(key);
        try l.asleep.waking.put(l.gpa, key, w);
        // One for the task, one for the caller (the map's is the task's to take away).
        _ = w.refs.fetchAdd(2, .acq_rel);
    }
    l.c.emitSessions();
    const id = try l.gpa.dupe(u8, session_id);
    l.d.tasks.concurrent(l.io, wakeTask, .{ l, id, w }) catch {
        try wakeTask(l, id, w);
    };
    return w;
}

/// What a waking came to, in `a`; releases it.
pub fn awaitWake(l: *Launched, a: Allocator, w: *Waking) !CommandResult {
    defer w.release(l.gpa);
    try w.done.wait(l.io);
    return try clone(a, w.result);
}

/// Wakes and waits for it.
pub fn wakeAndWait(l: *Launched, a: Allocator, session_id: []const u8) !CommandResult {
    return awaitWake(l, a, try wake(l, session_id));
}

/// Takes `id` (gpa) and one reference of `w`.
fn wakeTask(l: *Launched, id: []u8, w: *Waking) Io.Cancelable!void {
    defer l.gpa.free(id);
    defer w.release(l.gpa);
    w.result = startHibernated(l, w.arena.allocator(), id) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => blk: {
            log("a task failed: {t}", .{e});
            break :blk failed(RESUME_FAILED);
        },
    };
    {
        l.lock();
        defer l.unlock();
        if (l.asleep.waking.fetchSwapRemove(id)) |x| {
            l.gpa.free(x.key);
            x.value.release(l.gpa);
        }
    }
    l.c.emitSessions();
    w.done.set(l.io);
}

/// The session stays hibernated and keeps the inputs sent to it; the screen says why, and can try again. The terminal
/// tried in is closed.
fn wakeFailed(l: *Launched, a: Allocator, session_id: []const u8, why_text: []const u8) !CommandResult {
    var hibernated = false;
    var resuming_in: ?[]const u8 = null;
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(session_id)) |m| if (m.hibernated) |*h| {
            hibernated = true;
            h.resume_error = try l.managed.allocatorOf(session_id).?.dupe(u8, why_text);
            if (h.resuming_in) |r| resuming_in = try a.dupe(u8, r);
            h.resuming_in = null;
        };
    }
    if (hibernated) {
        if (resuming_in) |t| killTerminal(l, a, t);
        l.trySave() catch |e| log("could not save why {s} did not come back {s}", .{ session_id, try osError(a, e) });
    }
    log("could not bring {s} back: {s}", .{ session_id, why_text });
    return failed(try a.dupe(u8, why_text));
}

/// The switches after a resume: what they warn and how they failed is only logged.
fn logSwitchFailure(name: []const u8, what: []const u8, e: switching.Error, fail: *const switching.Fail) !void {
    switch (e) {
        error.EnterNotTaken => log("{s}: could not turn {s} on again Claude Code did not take the Enter of {s} yet", .{ name, what, fail.command }),
        error.Failed => log("{s}: could not turn {s} on again {s}", .{ name, what, fail.why.text }),
        else => return e,
    }
}

/// `claude --remote-control=<name> --resume <id>` with the model and effort level the session had, in a new terminal.
/// Once its prompt box is shown, ultracode is turned on again and the session is Gasho's to type into. A terminal that
/// a restart of gasho-daemon left bringing it back is gone on with instead.
fn startHibernated(l: *Launched, a: Allocator, session_id: []const u8) !CommandResult {
    const m = try l.record(a, session_id) orelse return asleepResult(a, session_id);
    if (m.hibernated == null) return asleepResult(a, session_id);
    // Also from when it is no longer shown as coming back until it is listed.
    const starting = l.starting.begin(l.io, m.cwd);
    defer starting_zig.finish(starting);
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(session_id)) |x| if (x.hibernated) |*h| {
            h.resume_error = null;
        };
    }
    // An input can come in while its Claude Code is still ending: two must never have the conversation open.
    try awaitEnding(l, session_id);
    // Its hibernation was called off meanwhile: the Claude Code it has still runs.
    const now = try l.record(a, session_id) orelse return asleepResult(a, session_id);
    const h = now.hibernated orelse return asleepResult(a, session_id);
    const account = now.account;
    const hs = host(l);
    // The account it was started with.
    if (account) |x| {
        if (!hs.vtable.hasAccount(hs.ctx, x)) return wakeFailed(l, a, session_id, ACCOUNT_GONE);
    }
    const running: ?Interrupted = running: {
        l.lock();
        defer l.unlock();
        const e = l.asleep.interrupted.fetchSwapRemove(session_id) orelse break :running null;
        defer l.gpa.free(e.key);
        defer l.gpa.free(e.value.terminal);
        break :running .{ .terminal = try a.dupe(u8, e.value.terminal), .pid = e.value.pid };
    };
    const base: ClaudeStart = .{
        .resuming = true,
        .chrome = m.chrome,
        .chat = m.isChat(),
        .options = m.startOptions(),
        .account = account,
        .accept = .{ .only = session_id },
    };
    const started: StartResult = started: {
        if (running) |r| {
            log("going on with bringing {s} ({s}) back in {s}", .{ m.name, session_id, r.terminal });
            break :started try hs.vtable.claudeListed(hs.ctx, a, r.terminal, r.pid, m.cwd, m.name, base);
        }
        const listed = try listClaude(l, a, try claudeAccountOf(l, a, session_id));
        const rows = listed.rows orelse {
            log("could not bring {s} back {s}", .{ session_id, listed.why });
            return wakeFailed(l, a, session_id, RESUME_FAILED);
        };
        // A restart cut its end short, and it was not listed then: it goes on, and takes what waits for it.
        if (stillRuns(m.pid, session_id, rows) and !try endsInTime(l, m.pid, null)) {
            log("{s} ({s}) still runs in {s}; it is not hibernated", .{ m.name, session_id, m.terminal });
            try stayAwake(l, session_id);
            l.save();
            try l.c.refreshWait();
            hs.vtable.flushWaitingInputs(hs.ctx);
            return asleepResult(a, session_id);
        }
        if (!canLaunch(l)) return wakeFailed(l, a, session_id, NO_TERMINAL);
        if (!isDir(l, m.cwd)) return wakeFailed(l, a, session_id, try std.fmt.allocPrint(a, "会話のフォルダーがありません：{s}", .{m.cwd}));
        var outside: Why = .{};
        const open = openOutside(l, a, session_id, m.pid, &outside) catch |e| switch (e) {
            error.Failed => {
                log("could not bring {s} back {s}", .{ session_id, outside.text });
                return wakeFailed(l, a, session_id, RESUME_FAILED);
            },
            else => return e,
        };
        if (open) return wakeFailed(l, a, session_id, OPEN_OUTSIDE);
        const resuming_in = try managed.terminalName(a, l.io, m.name, null);
        {
            l.lock();
            defer l.unlock();
            if (l.managed.getPtr(session_id)) |x| if (x.hibernated) |*xh| {
                xh.resuming_in = try l.managed.allocatorOf(session_id).?.dupe(u8, resuming_in);
            };
        }
        l.save();
        const args = try a.dupe([]const u8, try hibernate_zig.resumeArgs(a, session_id, .{
            .model = h.model,
            .effort = h.effort,
            .permission_mode = h.permission_mode,
        }));
        if (h.unused == true) args[0] = "--session-id";
        var start = base;
        start.claude_args = args;
        break :started try hs.vtable.startClaude(hs.ctx, a, m.cwd, m.name, start, resuming_in);
    };
    const ok = switch (started) {
        .ok => |x| x,
        .failed => |f| return wakeFailed(l, a, session_id, if (f.needs_trust)
            "このフォルダーは、もう Claude Code に信頼されていません。「新しいセッション」でこのフォルダーを選んで信頼してから、もう一度再開してください。"
        else
            f.@"error"),
    };
    if (!try promptShown(l, a, ok.terminal)) return wakeFailed(l, a, session_id, "Claude Code を再開できませんでした（入力欄が時間内に出ませんでした）。");
    if (h.ultracode == true) {
        var out: switching.Outcome = .{};
        var fail: switching.Fail = .{};
        switching.setUltracode(hs.vtable.switching(hs.ctx), a, ok.terminal, true, &out, &fail) catch |e| try logSwitchFailure(m.name, "ultracode", e, &fail);
        for (out.warnings.items) |w| log("{s}: {s}", .{ m.name, w });
    }
    // Gasho's sessions start with fast mode off: one that slept with it on gets it back.
    if (h.fast == true) {
        var out: switching.Outcome = .{};
        var fail: switching.Fail = .{};
        switching.setFast(hs.vtable.switching(hs.ctx), a, ok.terminal, session_id, true, null, &out, &fail) catch |e| try logSwitchFailure(m.name, "fast mode", e, &fail);
        // The input that woke it has had its answer already: what came of this is only logged.
        for (out.warnings.items) |w| log("{s}: {s}", .{ m.name, w });
    }
    {
        l.lock();
        defer l.unlock();
        const kept = l.managed.keepWaiting(session_id);
        if (l.managed.getPtr(session_id)) |s| {
            const own = l.managed.allocatorOf(session_id).?;
            s.terminal = try own.dupe(u8, ok.terminal);
            s.pid = ok.pid;
            s.launched_at = util.nowMs();
            s.reads_attachments = ok.reads_attachments;
            s.prompt_hook = true;
            // What was scheduled ended with the Claude Code before this one.
            try s.setScheduledAt(own, null);
            s.hibernated = null;
            if (kept) {
                var woken = try clone(own, h);
                woken.resuming_in = null;
                woken.resume_error = null;
                s.woken_from = woken;
            }
        }
        if (h.renamed == true) {
            try l.managed.unshift(session_id, .{ .text = try managed.renameCommand(a, m.name), .auto = true });
        }
    }
    l.save();
    log("brought {s} ({s}) back", .{ m.name, session_id });
    // Brought back with --effort: after /clear, its transcript says no effort level, nor does the screen for long.
    _ = try reading.startedWithEffort(l.c, session_id, if (h.effort) |e| effortOf(e) else null);
    try l.c.refreshWait();
    hs.vtable.flushWaitingInputs(hs.ctx);
    return asleepResult(a, session_id);
}

/// After a restart: goes on with the sessions that were coming back, and those with inputs not tried yet.
pub fn wakeInterrupted(l: *Launched) !void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var ids: std.ArrayList([]const u8) = .empty;
    {
        l.lock();
        defer l.unlock();
        for (try l.managed.all(a)) |m| {
            const h = m.hibernated orelse continue;
            if (l.asleep.interrupted.contains(m.session_id) or (h.resume_error == null and l.managed.pending(m.session_id) > 0)) {
                try ids.append(a, m.session_id);
            }
        }
    }
    for (ids.items) |id| (try wake(l, id)).release(l.gpa);
}

/// Waits for Claude Code's prompt box, answering the question about resuming an old, long session on the way.
fn promptShown(l: *Launched, a: Allocator, name: []const u8) !bool {
    var waited: i64 = 0;
    while (waited < FORK_READY_MS) {
        try sleepMs(l, 300);
        waited += 300;
        const s = try screenOf(l, a, name) orelse continue;
        if (try screen.resumeQuestionShown(a, s.plain)) {
            _ = try answerResume(l, a, name, name);
            continue;
        }
        if (try screen.typedInBox(a, s) != null) return true;
    }
    return false;
}

fn answerResume(l: *Launched, a: Allocator, name: []const u8, label: []const u8) !bool {
    const hs = host(l);
    var why: Why = .{};
    return hs.vtable.answerResumeQuestion(hs.ctx, a, name, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {
            log("{s}: could not answer the question about resuming {s}", .{ label, why.text });
            return false;
        },
    };
}

// ---- forks and conversations opened again ----

/// The account `asked`, else `otherwise`, else the default; or why not.
pub fn accountToStart(
    l: *Launched,
    a: Allocator,
    agent: protocol.AgentKind,
    asked: ?[]const u8,
    otherwise: ?[]const u8,
    why: *Why,
) !?[]const u8 {
    const hs = host(l);
    return hs.vtable.accountToStart(hs.ctx, a, agent, asked, otherwise, why) catch |e| switch (e) {
        error.Failed => null,
        else => return e,
    };
}

/// Forks a session started from Gasho: `claude … --resume <id> --fork-session` in its folder, in a new terminal. The
/// copy is named with /rename right away: Claude Code writes a fork's transcript only once something is recorded.
/// The copy has Claude in Chrome when the session has it, or when `chrome` asks for it.
pub fn fork(
    l: *Launched,
    a: Allocator,
    session_id: []const u8,
    name: ?[]const u8,
    chrome: ?bool,
    account: ?[]const u8,
) !CommandResult {
    if (codex_daemon.has(l.d, session_id)) {
        var why: Why = .{};
        const picked = try accountToStart(l, a, .codex, account, l.d.codex.sessions.?.accountOf(a, session_id), &why) orelse
            return failed(why.text);
        return codex_daemon.fork(l.d, a, session_id, name, chrome, picked);
    }
    if (l.d.agents.codex_acp) |s| if (s.has(session_id)) {
        var why: Why = .{};
        const picked = try accountToStart(l, a, .codex, account, s.accountOf(a, session_id), &why) orelse return failed(why.text);
        return codex_daemon.forkAcp(l.d, a, session_id, name, chrome, picked);
    };
    if (agents.has(l.d, session_id)) return agents.fork(l.d, a, session_id);
    const source = try l.record(a, session_id) orelse
        return failed("このセッションはフォークできません。フォークできるのは、Gasho が起動したセッションだけです。");
    const starting = l.starting.begin(l.io, source.cwd);
    defer starting_zig.finish(starting);
    if (!canLaunch(l)) return failed(NO_TERMINAL);
    const asked: []const u8 = if (name != null and js.trim(name.?).len > 0) name.? else try managed.forkName(a, source.name);
    var why: Why = .{};
    const checked = managed.sessionName(a, asked, &why) catch |e| switch (e) {
        error.Failed => return failed(why.text),
        else => return e,
    };
    // The source's account when none is asked for.
    const picked = try accountToStart(l, a, .claude, account, try claudeAccountOf(l, a, session_id), &why) orelse return failed(why.text);
    const followed = if (try conversationState(l, a, session_id)) |c| c.has_transcript else false;
    if (!followed and try transcript.findTranscript(a, l.io, l.d.cfg.claude_dir, session_id) == null) return failed(NOTHING_SAID);
    const forked_at = util.nowMs();
    const with_chrome = chrome orelse source.chrome;
    // A copy of a chat is a chat too.
    const chat = source.isChat();
    if (chat and with_chrome) return failed("チャットのセッションは、Claude in Chrome つきではフォークできません。");
    const hs = host(l);
    const result = try hs.vtable.startClaude(hs.ctx, a, source.cwd, checked, .{
        .claude_args = &.{ "--resume", session_id, "--fork-session" },
        .chrome = with_chrome,
        .chat = chat,
        // The copy gets its own id; never take the session it was forked from for it.
        .accept = .{ .other_than = session_id },
        .resuming = true,
        .account = picked,
        .options = source.startOptions(),
    }, null);
    const started = switch (result) {
        .ok => |x| x,
        // Only the launcher asks whether to trust a folder; a fork does not.
        .failed => |f| return failed(if (f.needs_trust)
            "このフォルダーは、もう Claude Code に信頼されていません。「新しいセッション」でこのフォルダーを選んで信頼してから、もう一度フォークしてください。"
        else
            f.@"error"),
    };
    const fork_id = started.session_id;
    reading.rememberFork(l.c, fork_id, forked_at);
    reading.saveTokenDays(l.c);
    var warnings: std.ArrayList([]const u8) = .empty;
    if (started.mcp_declined) try warnings.append(a, MCP_DECLINED);
    var resume_asked = started.resume_asked;
    // Claude Code shows the prompt box once it has loaded the conversation (the question about an old session may come
    // first). Nothing else types into the copy yet: Gasho takes it on only below.
    var ready = false;
    var waited: i64 = 0;
    while (waited < FORK_READY_MS and !ready) {
        try sleepMs(l, 300);
        waited += 300;
        const s = try screenOf(l, a, started.terminal) orelse continue;
        if (try screen.resumeQuestionShown(a, s.plain)) {
            resume_asked = try answerResume(l, a, started.terminal, checked) or resume_asked;
            continue;
        }
        ready = try screen.typedInBox(a, s) != null;
    }
    const rename = try managed.renameCommand(a, checked);
    var typed: switching.TypeResult = .not_typed;
    if (ready) {
        var w: Why = .{};
        typed = hs.vtable.typeInput(hs.ctx, a, started.terminal, rename, &w) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => .not_typed,
        };
    }
    if (typed == .sent) {
        var t: i64 = 0;
        while (t < FORK_TRANSCRIPT_MS) {
            if (try transcript.findTranscript(a, l.io, l.d.cfg.claude_dir, fork_id) != null) break;
            try sleepMs(l, 250);
            t += 250;
        }
        reading.readWholeWhenWritten(l.c, fork_id);
    }
    {
        var copy = ManagedSession.init(fork_id, started.terminal, started.pid, source.cwd, checked);
        copy.fork_of = session_id;
        try copy.rest.put(a, "forkedAt", .{ .int = forked_at });
        copy.chrome = with_chrome;
        copy.profile = source.profile;
        copy.reads_attachments = started.reads_attachments;
        copy.account = picked;
        copy.setStartOptions(source.startOptions());
        copy.switched = source.switched;
        l.lock();
        defer l.unlock();
        try l.managed.add(copy);
        if (typed != .sent) {
            // Until Claude Code records something, the copy shows no conversation in Gasho.
            const unsure = typed == .unsure;
            _ = try l.managed.enqueue(fork_id, .{
                .text = rename,
                .entered = unsure,
                .entered_at = if (unsure) util.nowMs() else null,
            });
            try warnings.append(a, "フォークした会話は、Claude Code が書き出すまで Gasho に出ません。書き出させるための /rename を待たせてあり、送れたら出ます。");
        }
    }
    l.save();
    log("forked {s} ({s}) as \"{s}\" ({s})", .{ source.name, session_id, checked, fork_id });
    if (resume_asked) try warnings.append(a, FORK_RESUME_ASKED);
    try l.c.refreshWait();
    return withWarnings(a, try asleepResult(a, fork_id), warnings.items);
}

/// The conversations of a folder that no session has open now: Claude Code's, Codex's, and Antigravity's and Qwen
/// Code's.
pub fn history(l: *Launched, a: Allocator, cwd: []const u8, subfolders: bool) !CommandResult {
    var open: std.array_hash_map.String(void) = .empty;
    {
        l.c.mutex.lockUncancelable(l.io);
        defer l.c.mutex.unlock(l.io);
        for (l.c.tracked.keys()) |k| try open.put(a, try a.dupe(u8, k), {});
    }
    const folder = try util.resolve(a, cwd);
    const claude = try history_zig.pastConversations(a, l.io, l.d.cfg.claude_dir, folder, subfolders, &open, history_zig.HISTORY_LIMIT);
    const codex = try codex_daemon.pastConversations(l.d, a, folder, subfolders);
    const acp = try agents.pastConversations(l.d, a, folder, subfolders);
    const others = try std.mem.concat(a, @TypeOf(codex[0]), &.{ codex, acp });
    return .{ .ok = true, .history = try history_zig.merged(a, claude, others, history_zig.HISTORY_LIMIT) };
}

/// Opens a conversation that no Claude Code has open again, in its folder, as a session started from Gasho. Its name is
/// the conversation's; without one, it is named after its next message.
pub fn @"resume"(l: *Launched, a: Allocator, session_id: []const u8, account: ?[]const u8) !CommandResult {
    var why: Why = .{};
    // Not by an id it had before /clear: that is another conversation, which is opened here.
    if (try l.record(a, session_id)) |m| if (m.hibernated != null) {
        // With an account asked for, it wakes with that one.
        if (account != null) {
            const picked = try accountToStart(l, a, .claude, account, null, &why) orelse return failed(why.text);
            {
                l.lock();
                defer l.unlock();
                if (l.managed.getPtr(session_id)) |p| p.account = try l.managed.allocatorOf(session_id).?.dupe(u8, picked);
            }
            l.save();
        }
        return wakeAsked(l, a, session_id);
    };
    // A session of Codex goes on with its account; hibernated, it is loaded again, as Claude Code's is woken above.
    if (codex_daemon.has(l.d, session_id)) {
        _ = try accountToStart(l, a, .codex, account, null, &why) orelse return failed(why.text);
        l.d.codex.sessions.?.wake(session_id);
        var r = launched.result(true);
        r.session_id = session_id;
        return r;
    }
    if (agents.of(l.d, session_id)) |acp| {
        const kind = acp.flavor().kind;
        var picked: ?[]const u8 = null;
        if (kind == .antigravity or kind == .codex) picked = try accountToStart(l, a, kind, account, null, &why) orelse return failed(why.text);
        if (kind == .antigravity and account != null) {
            acp.setAccount(a, session_id, picked, &why) catch |e| switch (e) {
                error.Failed => return failed(why.text),
                else => return e,
            };
        }
        acp.wake(session_id);
        var r = launched.result(true);
        r.session_id = session_id;
        return r;
    }
    const hs = host(l);
    const open = l.c.isTracked(session_id);
    const file = try transcript.findTranscript(a, l.io, l.d.cfg.claude_dir, session_id);
    if (file == null and !open) {
        var picked: ?[]const u8 = null;
        if (account != null) picked = try accountToStart(l, a, .codex, account, null, &why) orelse return failed(why.text);
        // Antigravity's conversations are those agy listed last (session/list); the rest may be Codex's.
        if (try agents.resumeConversation(l.d, a, session_id, account)) |r| return r;
        return hs.vtable.resumeCodex(hs.ctx, a, session_id, picked);
    }
    if (!canLaunch(l)) return failed(NO_TERMINAL);
    // Open in two processes, the conversation would be written by both.
    if (open) return failed("この会話は、いま別の Claude Code が開いています。");
    var facts: ?history_zig.ConversationFacts = null;
    if (file) |f| facts = history_zig.conversationFacts(a, l.io, f) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => null,
    };
    const found = facts orelse return failed(history_zig.NO_RECORD);
    const starting = l.starting.begin(l.io, found.cwd);
    defer starting_zig.finish(starting);
    if (!isDir(l, found.cwd)) return failed(try std.fmt.allocPrint(a, "会話のフォルダーがありません：{s}", .{found.cwd}));
    const titled: ?[]const u8 = if (found.title) |t| try dialogs.titleName(a, t) else null;
    const name = titled orelse try std.fmt.allocPrint(a, "{s}-gasho", .{std.fs.path.basename(found.cwd)});
    // A chat's conversation is opened again as a chat, also once its record is gone.
    const chat = l.chat_folders.contains(l.io, found.cwd);
    // The account it last ran with, when a session of Gasho's had it.
    const picked = try accountToStart(l, a, .claude, account, try claudeAccountOf(l, a, session_id), &why) orelse return failed(why.text);
    const result = try hs.vtable.startClaude(hs.ctx, a, found.cwd, name, .{
        .claude_args = &.{ "--resume", session_id },
        .resuming = true,
        .chat = chat,
        .account = picked,
    }, null);
    const started = switch (result) {
        .ok => |x| x,
        // Only the launcher asks whether to trust a folder.
        .failed => |f| return failed(if (f.needs_trust)
            "このフォルダーは、もう Claude Code に信頼されていません。「新しいセッション」でこのフォルダーを選んで信頼してから、もう一度開いてください。"
        else
            f.@"error"),
    };
    const id = started.session_id;
    var m = ManagedSession.init(id, started.terminal, started.pid, found.cwd, name);
    m.auto_name = titled == null;
    m.account = picked;
    // A conversation a Reaction started stays its, opened again.
    m.reaction_id = try hs.vtable.reactionThatStarted(hs.ctx, a, session_id);
    if (chat) {
        m.profile = "chat";
        m.reads_attachments = started.reads_attachments;
    }
    {
        l.lock();
        defer l.unlock();
        try l.managed.add(m);
    }
    l.save();
    log("resumed {s} as \"{s}\" ({s})", .{ session_id, name, id });
    var warnings: std.ArrayList([]const u8) = .empty;
    if (started.mcp_declined) try warnings.append(a, MCP_DECLINED);
    if (started.resume_asked) try warnings.append(a, RESUME_ASKED);
    try l.c.refreshWait();
    // Also when that refresh failed: a session /clear took away from this conversation has it among its earlier ids no
    // longer, and a page still told it does goes on to that session instead.
    l.c.emitSessions();
    return withWarnings(a, try asleepResult(a, id), warnings.items);
}

/// Whether the Claude Code a hibernated session last ran in still has its conversation open. Its PID alone does not
/// tell: after a long sleep another process may have been given that number.
pub fn stillRuns(pid: i64, id: []const u8, rows: []const sessions.AgentRow) bool {
    if (!managed.isAlive(pid)) return false;
    for (rows) |r| {
        const p = r.pid orelse continue;
        const sid = r.session_id orelse continue;
        if (p == pid and std.mem.eql(u8, sid, id)) return true;
    }
    return false;
}

// ---- session.switchAccount ----

/// What overrides the facts for the orchestration tools: a turn's end the list has not heard of, and inputs that wait.
const ForTools = struct { claude_status: ?[]const u8 };

fn refusal(f: HibernateFacts, tools: ?ForTools) ?[]const u8 {
    var g = f;
    if (tools) |t| {
        g.resumable = true;
        g.status = "idle";
        g.claude_status = t.claude_status;
        g.pending_inputs = 0;
    }
    return hibernate_zig.switchRefused(&g);
}

const Ready = union(enum) { mode: []const u8, refused: []const u8 };

/// The permission mode to bring the session back in, or why it cannot be hibernated now.
fn readyToSwitch(l: *Launched, a: Allocator, id: []const u8, tools: ?ForTools) !Ready {
    if (!canLaunch(l)) return .{ .refused = NO_TERMINAL };
    const b = try factsBase(l, a, id) orelse return .{ .refused = hibernate_zig.SWITCH_IN_TURN };
    // Checked before the terminal is asked, with a mode that passes: the terminal says the session's own.
    if (refusal(try hibernateFacts(l, a, id, &b, null, false, "auto"), tools)) |why| return .{ .refused = why };
    const hs = host(l);
    if (try hs.vtable.currentStatus(hs.ctx, a, b.pid) != .idle) return .{ .refused = hibernate_zig.SWITCH_IN_TURN };
    const s = try screenOf(l, a, b.terminal) orelse return .{ .refused = hibernate_zig.SWITCH_IN_TURN };
    // Read again: an input may have come in meanwhile.
    const mode = try screen.permissionModeShown(a, s.plain);
    if (refusal(try hibernateFacts(l, a, id, &b, null, false, mode), tools)) |why| return .{ .refused = why };
    return if (mode) |x| .{ .mode = x } else .{ .refused = hibernate_zig.SWITCH_NO_MODE };
}

/// The account a session runs with from now on, saved.
fn setAccount(l: *Launched, id: []const u8, account: ?[]const u8) !void {
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(id)) |m| m.account = if (account) |x| try l.managed.allocatorOf(id).?.dupe(u8, x) else null;
    }
    l.save();
    l.c.emitSessions();
}

/// session.switchAccount: what is refused is refused before the session is touched; once it is hibernated, it comes back
/// with `account`, or with the account it had if it cannot.
pub fn switchAccount(l: *Launched, a: Allocator, session_id: []const u8, account: []const u8) !CommandResult {
    if (codex_daemon.has(l.d, session_id) or agents.has(l.d, session_id)) return failed(NOT_CLAUDE);
    // Also by an id it had before /clear.
    const m = try l.found(a, session_id) orelse return failed(NOT_GASHOS);
    const id = m.session_id;
    const had = m.account;
    const from = try claudeAccountOf(l, a, id) orelse HOME;
    if (std.mem.eql(u8, from, account)) return failed(SAME_ACCOUNT);
    const hs = host(l);
    if (hs.vtable.isApi(hs.ctx, from)) return failed(API_STAYS);
    var why: Why = .{};
    _ = try accountToStart(l, a, .claude, account, null, &why) orelse return failed(why.text);
    if (!try hs.vtable.loggedIn(hs.ctx, account)) return failed(NOT_LOGGED_IN);
    const label = try std.fmt.allocPrint(a, "{s} ({s})", .{ m.name, id });
    // Coming back already, it comes back with the account it read.
    const busy_now = busy: {
        l.lock();
        defer l.unlock();
        break :busy l.asleep.waking.contains(id) or l.asleep.hibernating.contains(id);
    };
    if (busy_now) return failed(hibernate_zig.SWITCH_IN_TURN);
    // Hibernated, it takes the account, and wakes with it the next time.
    if (m.hibernated != null) {
        try setAccount(l, id, account);
        log("{s} goes on with another account when it wakes", .{label});
        return asleepResult(a, id);
    }
    const mode = switch (try readyToSwitch(l, a, id, null)) {
        .mode => |x| x,
        .refused => |w| return failed(w),
    };
    // Between the two, it would show as one that sleeps.
    const starting = l.starting.begin(l.io, m.cwd);
    defer starting_zig.finish(starting);
    try hibernate(l, id, mode);
    const slept = slept: {
        const now = try l.record(a, id) orelse break :slept false;
        break :slept now.hibernated != null;
    };
    if (!slept) return failed(NOT_HIBERNATED);
    try setAccount(l, id, account);
    const woken = try wakeAndWait(l, a, id);
    if (woken.ok) {
        log("{s} goes on with another account", .{label});
        return woken;
    }
    const why_not = woken.@"error" orelse "";
    log("{s} could not go on with another account: {s}", .{ label, why_not });
    try setAccount(l, id, had);
    const back = try wakeAndWait(l, a, id);
    if (back.ok) return failed(try std.fmt.allocPrint(a, "{s}{s}", .{ NOT_SWITCHED, why_not }));
    return failed(try std.fmt.allocPrint(a, "アカウントを切り替えられませんでした。{s} 元のアカウントでも再開できませんでした：{s}", .{ why_not, back.@"error" orelse "" }));
}

// ---- the orchestration tools (orchestrate.rs) ----

/// What switchRefused says of a switch of account, said of the tools.
fn toolsWhy(refused: []const u8) []const u8 {
    if (std.mem.eql(u8, refused, hibernate_zig.SWITCH_IN_TURN)) return "作業中か、確認を待っています。待ち状態になってから、もう一度オンにしてください。";
    if (std.mem.eql(u8, refused, hibernate_zig.SWITCH_OLD_TERMINAL)) return "古い gasho-daemon が zellij で起動したセッションは、開き直せません。";
    if (std.mem.eql(u8, refused, hibernate_zig.SWITCH_NO_MODE)) return "Claude Code の画面から許可のモードを読めないため、開き直せません。";
    return refused;
}

/// The session, hibernated, comes back with the orchestration tools. One gone on with keeps the instructions of its
/// start, so the rule on them is told with its next message; one started anew has it in them.
pub fn giveTools(m: *ManagedSession) void {
    const anew = if (m.hibernated) |h| h.unused == true else false;
    m.orchestration = true;
    m.switched = if (anew) .{} else orchestration.Switched.given;
}

/// Gives the session the orchestration tools that its next input asks for: why not, if it cannot be (null: given),
/// with the session as it was and nothing asking for them any more.
pub fn giveOrchestration(l: *Launched, a: Allocator, id: []const u8) !?[]const u8 {
    const why = try comeBackWithTools(l, a, id) orelse return null;
    const label = if (try l.record(a, id)) |m| try std.fmt.allocPrint(a, "{s} ({s})", .{ m.name, id }) else id;
    log("{s} goes on without the orchestration tools: {s}", .{ label, why });
    {
        l.lock();
        defer l.unlock();
        l.managed.askNoOrchestration(id);
    }
    l.save();
    return why;
}

fn comeBackWithTools(l: *Launched, a: Allocator, id: []const u8) !?[]const u8 {
    const m = try l.record(a, id) orelse return NOT_REOPENED;
    // Its own state is read now: the list may not have heard yet that its turn ended.
    const reg = try sessions.readRegistry(a, l.io, l.d.cfg.claude_dir, m.pid);
    const claude_status = if (reg) |r| r.status else null;
    const mode = switch (try readyToSwitch(l, a, id, .{ .claude_status = claude_status })) {
        .mode => |x| x,
        .refused => |w| return toolsWhy(w),
    };
    const followed = if (try conversationState(l, a, id)) |c| c.has_transcript else false;
    const unused = !followed and try transcript.findTranscript(a, l.io, l.d.cfg.claude_dir, id) == null;
    // Between the two, it would show as one that sleeps.
    const starting = l.starting.begin(l.io, m.cwd);
    defer starting_zig.finish(starting);
    try hibernateWith(l, id, mode, .{ .unused = unused });
    const slept = if (try l.record(a, id)) |x| x.hibernated != null else false;
    const woken: CommandResult = if (slept) try wakeAndWait(l, a, id) else failed(NOT_REOPENED);
    const label = try std.fmt.allocPrint(a, "{s} ({s})", .{ m.name, id });
    if (woken.ok) {
        log("{s} goes on with the orchestration tools", .{label});
        return null;
    }
    {
        l.lock();
        defer l.unlock();
        if (l.managed.getPtr(id)) |x| {
            x.orchestration = false;
            x.switched = .{};
        }
    }
    // Its `resumeError` says why not, when it does not.
    _ = try wakeAndWait(l, a, id);
    return woken.@"error" orelse "";
}

test {
    _ = @import("asleep_test.zig");
    _ = @import("asleep_run_test.zig");
}
