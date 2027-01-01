// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The conversations of the sessions (daemon/conversation.rs): each session's transcript is followed, what it says goes
//! into the session (title, branch, PRs, model, effort, background work, …), what is appended is sent as
//! transcript.append, and the Gasho screen reads it a page at a time (transcript.get). The tokens of the sessions
//! started from Gasho are counted from their transcripts, and the tokens per day kept and told (token.days).
//!
//! Locks: `Reading.mutex` guards the maps only; each `Conv` has its own lock, held while its transcript is read. The
//! sessions' lock (`Central.mutex`) may be taken while a `Conv`'s is held, never the other way round.

const std = @import("std");
const accounts_area = @import("../system/accounts_area.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const transcript = @import("transcript.zig");
const tokens_mod = @import("tokens.zig");
const token_days_mod = @import("token_days.zig");
const history = @import("history.zig");
const claude_tmp = @import("claude_tmp.zig");
const turn_titles = @import("turn_titles.zig");
const sessions = @import("sessions.zig");
const write_side = @import("write_side.zig");
const state = @import("state.zig");
const Central = state.Central;

/// How long after a hook its session's transcript is read.
const read_after_hook_delay: Io.Duration = .fromMilliseconds(200);
/// A read after a hook that finds another read running tries again this soon, this many times at most (a second).
const poll_retry: Io.Duration = .fromMilliseconds(50);
const poll_tries = 20;
/// An idle session's tokens are counted again after this long (ms).
const tokens_idle_ms: i64 = 30_000;
/// The tokens per day are told to the Gasho server and saved at most this often (ms).
const token_days_every_ms: i64 = 60_000;
/// A session without a transcript has every folder of ~/.claude/projects looked in for it at most this often.
const search_every: Io.Duration = .fromSeconds(30);

/// What the daemon keeps of a session's conversation (the transcript fields of Tracked in daemon.ts). Counted: the map
/// holds one reference.
pub const Conv = struct {
    gpa: Allocator,
    refs: std.atomic.Value(u32) = .init(1),
    mutex: Io.Mutex = .init,
    /// The transcript is being read for the first time, without the lock (see follow); `ended` is set when it is done.
    first_reading: std.atomic.Value(bool) = .init(false),
    ended: Io.Event = .unset,

    transcript: ?[]const u8 = null,
    /// How often the transcript was opened (for the tests).
    opened: u32 = 0,
    tail: ?transcript.TranscriptTail = null,
    meta: transcript.TranscriptMeta,
    saw_without_transcript: bool = false,
    searched_at: ?Io.Timestamp = null,
    read_asleep: bool = false,
    counted_asleep: bool = false,
    /// Claude Code's own state of the session; `claude_status` is in `gpa`.
    claude_status: ?[]const u8 = null,
    claude_at: ?f64 = null,
    tokens: ?tokens_mod.TokenCounter = null,
    tokens_at: ?i64 = null,
    tokens_due: bool = false,
    status: ?protocol.SessionStatus = null,
    banner_model: ?[]const u8 = null,
    shown_effort: ?protocol.EffortLevel = null,
    shown_ultracode: ?bool = null,
    launch_effort: ?protocol.EffortLevel = null,
    fast_applied: i64 = 0,
    ultracode_applied: i64 = 0,

    fn create(gpa: Allocator) Allocator.Error!*Conv {
        const c = try gpa.create(Conv);
        c.* = .{ .gpa = gpa, .meta = .init(gpa) };
        return c;
    }

    pub fn release(c: *Conv) void {
        if (c.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = c.gpa;
        if (c.transcript) |t| gpa.free(t);
        if (c.tail) |*t| t.deinit();
        c.meta.deinit();
        if (c.claude_status) |s| gpa.free(s);
        if (c.tokens) |*t| t.deinit();
        if (c.banner_model) |s| gpa.free(s);
        gpa.destroy(c);
    }

    fn setClaude(c: *Conv, claude: transcript.ClaudeState) void {
        const status = if (claude.status) |s| c.gpa.dupe(u8, s) catch return else null;
        if (c.claude_status) |old| c.gpa.free(old);
        c.claude_status = status;
        c.claude_at = claude.at;
    }

    fn claudeState(c: *const Conv) transcript.ClaudeState {
        return .{ .status = c.claude_status, .at = c.claude_at };
    }
};

/// What the daemon keeps for the conversations and the tokens.
pub const Reading = struct {
    gpa: Allocator,
    mutex: Io.Mutex = .init,
    conversations: std.array_hash_map.String(*Conv) = .empty,
    /// Guards `token_days` and `token_days_at`.
    days_mutex: Io.Mutex = .init,
    token_days: token_days_mod.TokenDays,
    token_days_at: i64 = 0,
    titles: turn_titles.TurnTitles,
    /// Held while a turn is told, from reading its title.
    telling: Io.Mutex = .init,
    polling: std.atomic.Value(bool) = .init(false),
    /// The sessions whose transcript is to be read soon after a hook, with when their last hook came (under `mutex`).
    read_due: std.array_hash_map.String(Io.Timestamp) = .empty,
    /// The transcripts that the hooks of the sessions not yet following one name (under `mutex`).
    named: std.array_hash_map.String([]const u8) = .empty,
    /// The permission mode that the hooks of each session named last (under `mutex`).
    modes: std.array_hash_map.String([]const u8) = .empty,

    pub fn init(gpa: Allocator, io: Io, state_dir: []const u8, claude_bin: []const u8, plugin_data_dir: []const u8) !Reading {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var days = try token_days_mod.TokenDays.init(gpa, try std.fs.path.join(a, &.{ state_dir, "token-days.json" }));
        errdefer days.deinit();
        try days.load(io);
        return .{
            .gpa = gpa,
            .token_days = days,
            .titles = try .init(
                gpa,
                claude_bin,
                try std.fs.path.join(a, &.{ state_dir, "turn-titles" }),
                try std.fs.path.join(a, &.{ plugin_data_dir, "_titles" }),
            ),
        };
    }

    pub fn deinit(r: *Reading, io: Io) void {
        const gpa = r.gpa;
        for (r.conversations.keys(), r.conversations.values()) |k, v| {
            gpa.free(k);
            v.release();
        }
        r.conversations.deinit(gpa);
        freeKeys(gpa, &r.read_due);
        freeMap(gpa, &r.named);
        freeMap(gpa, &r.modes);
        r.token_days.deinit();
        r.titles.deinit(io);
    }

    fn freeKeys(gpa: Allocator, m: anytype) void {
        for (m.keys()) |k| gpa.free(k);
        m.deinit(gpa);
    }

    fn freeMap(gpa: Allocator, m: *std.array_hash_map.String([]const u8)) void {
        for (m.keys(), m.values()) |k, v| {
            gpa.free(k);
            gpa.free(v);
        }
        m.deinit(gpa);
    }

    /// A counted reference; `release` it.
    pub fn get(r: *Reading, io: Io, id: []const u8) ?*Conv {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        const c = r.conversations.get(id) orelse return null;
        _ = c.refs.fetchAdd(1, .acq_rel);
        return c;
    }

    /// As get, making the conversation when there is none.
    fn conversation(r: *Reading, io: Io, id: []const u8) Allocator.Error!*Conv {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        const c = r.conversations.get(id) orelse c: {
            const made = try Conv.create(r.gpa);
            errdefer made.release();
            const key = try r.gpa.dupe(u8, id);
            errdefer r.gpa.free(key);
            try r.conversations.put(r.gpa, key, made);
            break :c made;
        };
        _ = c.refs.fetchAdd(1, .acq_rel);
        return c;
    }

    pub fn firstReading(r: *Reading, io: Io, id: []const u8) bool {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        const c = r.conversations.get(id) orelse return false;
        return c.first_reading.load(.acquire);
    }

    fn put(r: *Reading, io: Io, m: *std.array_hash_map.String([]const u8), id: []const u8, value: []const u8) void {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        const v = r.gpa.dupe(u8, value) catch return;
        const found = m.getOrPut(r.gpa, id) catch return r.gpa.free(v);
        if (found.found_existing) {
            r.gpa.free(found.value_ptr.*);
        } else {
            found.key_ptr.* = r.gpa.dupe(u8, id) catch {
                _ = m.swapRemove(id);
                return r.gpa.free(v);
            };
        }
        found.value_ptr.* = v;
    }

    fn removeFrom(r: *Reading, io: Io, m: *std.array_hash_map.String([]const u8), id: []const u8) void {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        const e = m.fetchSwapRemove(id) orelse return;
        r.gpa.free(e.key);
        r.gpa.free(e.value);
    }
};

/// A conversation's lock, taken once the first read of its transcript, if one runs, has ended.
pub fn readConversation(io: Io, c: *Conv) Io.Cancelable!void {
    while (true) {
        try c.mutex.lock(io);
        // Looked at with the conversation's lock: a read begins and ends with it.
        if (!c.first_reading.load(.acquire)) return;
        c.mutex.unlock(io);
        try c.ended.wait(io);
    }
}

/// The state of a session as the registry has it, else as its list does.
pub fn claudeStateOf(arena: Allocator, row: sessions.AgentRow, reg: ?sessions.RegistryInfo) Allocator.Error!transcript.ClaudeState {
    if (reg) |r| if (registryState(r)) |s| return s;
    _ = arena;
    return .{ .status = @tagName(sessions.mapStatus(row)), .at = null };
}

/// Claude Code's own state of a session as its registry has it, if it has one.
pub fn registryState(reg: sessions.RegistryInfo) ?transcript.ClaudeState {
    const status = reg.status orelse return null;
    if (status.len == 0) return null;
    return .{ .status = status, .at = reg.status_at };
}

/// What the transcript says of the session (applyMeta), with what the screen of a session started from Gasho showed
/// where the transcript says nothing yet. Borrows from `c`.
fn applyMeta(info: *protocol.SessionInfo, c: *Conv) void {
    const meta = &c.meta;
    info.title = meta.title;
    info.git_branch = meta.git_branch;
    info.pr_links = meta.pr_links.items;
    info.cost_usd = meta.cost_usd;
    info.last_activity_at = meta.last_activity_at;
    info.model = meta.model orelse c.banner_model;
    info.effort = meta.effort orelse c.shown_effort orelse c.launch_effort;
    // The transcript's ultracode only once it records a switch not yet applied (4rtofl/Gasho.Epic#639).
    if (meta.ultracode_records != c.ultracode_applied or info.ultracode == null) {
        c.ultracode_applied = meta.ultracode_records;
        info.ultracode = meta.ultracode orelse c.shown_ultracode;
    }
    if (meta.fast_records != c.fast_applied) {
        c.fast_applied = meta.fast_records;
        if (meta.fast != null) info.fast = meta.fast;
    }
}

/// The background work still running (applyTasks); returns whether that changed.
fn applyTasks(arena: Allocator, info: *protocol.SessionInfo, c: *Conv) Allocator.Error!bool {
    const list = try c.meta.background.list(arena);
    const running = try transcript.runningTasks(arena, list, c.claudeState(), info.started_at);
    const before = info.background;
    info.background = if (running.len > 0) running else null;
    return !try state.same(arena, before, info.background);
}

// ---- following --------------------------------------------------------------------------------------------------

/// A hook names the session's transcript (`transcript_path`): looked at first while the session follows none. Only one
/// in ~/.claude/projects, named after the session.
pub fn noteTranscriptPath(c: *Central, arena: Allocator, payload: json.Value) void {
    const id = util.nonEmpty(payload, "session_id") orelse return;
    const path = util.nonEmpty(payload, "transcript_path") orelse return;
    const projects = std.fs.path.join(arena, &.{ c.d.cfg.claude_dir, "projects" }) catch return;
    const name = std.fmt.allocPrint(arena, "{s}.jsonl", .{id}) catch return;
    if (!std.mem.eql(u8, std.fs.path.basename(path), name)) return;
    const parent = std.fs.path.dirname(std.fs.path.dirname(path) orelse return) orelse return;
    if (!std.mem.eql(u8, parent, projects)) return;
    if (c.reading.firstReading(c.io, id)) return;
    if (c.reading.get(c.io, id)) |conv| {
        defer conv.release();
        if (conv.mutex.tryLock()) {
            defer conv.mutex.unlock(c.io);
            if (conv.transcript != null) return;
        }
    }
    c.reading.put(c.io, &c.reading.named, id, path);
}

/// A hook names the session's permission mode (`permission_mode`). One that fires in a subagent (`agent_id`) names
/// that of the subagent.
pub fn notePermissionMode(c: *Central, arena: Allocator, payload: json.Value) void {
    const id = util.nonEmpty(payload, "session_id") orelse return;
    const mode = util.nonEmpty(payload, "permission_mode") orelse return;
    if (util.nonEmpty(payload, "agent_id") != null) return;
    const before = modeInHooks(c, arena, id);
    c.reading.put(c.io, &c.reading.modes, id, mode);
    write_side.notePlan(c, id, mode, before);
}

/// The permission mode that the hooks of the session named last, since gasho-daemon started.
pub fn modeInHooks(c: *Central, arena: Allocator, id: []const u8) ?[]const u8 {
    c.reading.mutex.lockUncancelable(c.io);
    defer c.reading.mutex.unlock(c.io);
    const m = c.reading.modes.get(id) orelse return null;
    return arena.dupe(u8, m) catch null;
}

/// Where the transcript of a session that follows none is now (in `arena`): the file its hooks named, that of the folder
/// Claude Code makes of the session's folder, and, at most every `search_every`, any folder of ~/.claude/projects.
/// `conv` is locked.
fn lookForTranscript(c: *Central, arena: Allocator, id: []const u8, conv: *Conv) !?[]const u8 {
    const io = c.io;
    var candidates: [2]?[]const u8 = .{ null, null };
    {
        c.reading.mutex.lockUncancelable(io);
        defer c.reading.mutex.unlock(io);
        if (c.reading.named.get(id)) |p| candidates[0] = try arena.dupe(u8, p);
    }
    if (try c.cwdOf(arena, id)) |cwd| if (cwd.len > 0) {
        candidates[1] = try std.fs.path.join(arena, &.{
            c.d.cfg.claude_dir,
            "projects",
            try history.projectDirName(arena, cwd),
            try std.fmt.allocPrint(arena, "{s}.jsonl", .{id}),
        });
    };
    for (candidates) |file| if (file) |f| {
        const stat = Io.Dir.cwd().statFile(io, f, .{}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => continue,
        };
        if (stat.kind == .file) return f;
    };
    const now = Io.Clock.awake.now(io);
    if (conv.searched_at) |at| if (at.durationTo(now).nanoseconds < search_every.nanoseconds) return null;
    conv.searched_at = now;
    return transcript.findTranscript(arena, io, c.d.cfg.claude_dir, id);
}

/// The transcript of a session of Claude Code, once there is one (in `arena`).
pub fn transcriptFile(c: *Central, arena: Allocator, id: []const u8) !?[]const u8 {
    const conv = try c.reading.conversation(c.io, id);
    defer conv.release();
    try readConversation(c.io, conv);
    defer conv.mutex.unlock(c.io);
    if (conv.transcript) |t| return try arena.dupe(u8, t);
    return lookForTranscript(c, arena, id, conv);
}

/// Follows a session's transcript, once there is one, and takes what it says. Returns once it is read.
pub fn follow(c: *Central, id: []const u8, claude: transcript.ClaudeState) !void {
    return followWith(c, id, claude, true);
}

/// As follow. The first read of a transcript is made without the conversation's lock: what else reads the conversation
/// meanwhile does not wait for it, or waits for its end (a page, a follow that `wait`s). A follow that does not `wait`
/// gives that read its state and returns, and one that would begin it has it made beside it.
pub fn followWith(c: *Central, id: []const u8, claude: transcript.ClaudeState, wait: bool) !void {
    const io = c.io;
    const conv = try c.reading.conversation(io, id);
    defer conv.release();
    if (wait) try readConversation(io, conv) else try conv.mutex.lock(io);
    conv.setClaude(claude);
    if (conv.first_reading.load(.acquire)) {
        // The read takes this state when it is done.
        conv.mutex.unlock(io);
        return;
    }
    if (conv.transcript == null) {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        const found = lookForTranscript(c, arena.allocator(), id, conv) catch |e| {
            conv.mutex.unlock(io);
            return e;
        };
        if (found != null) c.reading.removeFrom(io, &c.reading.named, id);
        if (found) |file| {
            if (conv.saw_without_transcript) {
                // Written after it was first seen: streamed from the start, so that browsers that loaded the (then empty)
                // conversation receive the first messages too.
                conv.transcript = try c.gpa.dupe(u8, file);
                conv.meta.deinit();
                conv.tail = try .init(c.gpa, file);
                conv.opened += 1;
            } else {
                const owned = try c.gpa.dupe(u8, file);
                conv.first_reading.store(true, .release);
                conv.mutex.unlock(io);
                _ = conv.refs.fetchAdd(1, .acq_rel);
                const key = c.gpa.dupe(u8, id) catch |e| {
                    finishFirstRead(c, conv);
                    conv.release();
                    c.gpa.free(owned);
                    return e;
                };
                if (wait) {
                    try firstRead(c, key, conv, owned);
                } else {
                    c.d.tasks.concurrent(io, firstReadBeside, .{ c, key, conv, owned }) catch {
                        try firstRead(c, key, conv, owned);
                    };
                }
                return;
            }
        } else {
            conv.saw_without_transcript = true;
        }
    }
    takeConversation(c, id, conv);
}

fn finishFirstRead(c: *Central, conv: *Conv) void {
    conv.first_reading.store(false, .release);
    conv.ended.set(c.io);
}

fn firstReadBeside(c: *Central, id: []u8, conv: *Conv, file: []u8) Io.Cancelable!void {
    firstRead(c, id, conv, file) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
    // A session first seen is sent once it is read (emit_sessions).
    c.emitSessions();
}

/// The first read of a session's transcript (see followWith): the conversation is locked only to take what it says.
/// Takes `id` and `file` (in gpa) and one reference of `conv`.
fn firstRead(c: *Central, id: []u8, conv: *Conv, file: []u8) !void {
    const io = c.io;
    defer conv.release();
    defer c.gpa.free(id);
    const tail, const meta = transcript.followTranscript(c.gpa, io, file) catch |e| {
        c.gpa.free(file);
        finishFirstRead(c, conv);
        return e;
    };
    conv.mutex.lockUncancelable(io);
    conv.transcript = file;
    conv.meta.deinit();
    conv.meta = meta;
    conv.tail = tail;
    conv.opened += 1;
    // A hook may have named it meanwhile.
    c.reading.removeFrom(io, &c.reading.named, id);
    const remembered = applyConversation(c, id, conv);
    // With the conversation's lock: what waited for the read finds it taken.
    finishFirstRead(c, conv);
    conv.mutex.unlock(io);
    if (remembered) |r| write_side.remember(c, id, r.effort, r.scheduled_at);
}

/// What the conversation says goes into the session; `conv` is locked and is unlocked here.
fn takeConversation(c: *Central, id: []const u8, conv: *Conv) void {
    const remembered = applyConversation(c, id, conv);
    conv.mutex.unlock(c.io);
    if (remembered) |r| write_side.remember(c, id, r.effort, r.scheduled_at);
}

const Remembered = struct { effort: ?protocol.EffortLevel, scheduled_at: ?i64 };

/// Puts what the conversation says into the session; returns what is to be remembered of it (null: the session is not
/// tracked). `conv` is locked.
fn applyConversation(c: *Central, id: []const u8, conv: *Conv) ?Remembered {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const remembered: Remembered = .{ .effort = conv.meta.effort, .scheduled_at = conv.meta.scheduled_at };
    {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        const t = c.tracked.get(id) orelse return null;
        var info = t.info;
        if (info.bridge_session_id == null) info.bridge_session_id = conv.meta.bridge_session_id;
        applyMeta(&info, conv);
        // What Claude Code's state, as just read, says has ended is forgotten for good.
        const started_at = info.started_at;
        const claude = conv.claudeState();
        if (claude.at != null) {
            const Ctx = struct {
                claude: transcript.ClaudeState,
                started_at: ?i64,
                fn keep(x: @This(), task: protocol.BackgroundTask) bool {
                    return transcript.mayRun(task, x.claude, x.started_at);
                }
            };
            conv.meta.background.settle(c.gpa, Ctx{ .claude = claude, .started_at = started_at }, Ctx.keep) catch {};
        }
        _ = applyTasks(a, &info, conv) catch {};
        t.set(info) catch {};
    }
    c.noteAsked(id, &conv.meta);
    return remembered;
}

/// The sessions that ended: their conversations are dropped, and what they wrote since they were last counted is
/// counted.
pub fn forgetConversations(c: *Central) !void {
    const io = c.io;
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const tracked = try c.trackedIds(a);
    // `claude agents` may leave out one that runs on. Without its hooks' mode, only what its transcript noted would tell
    // how far a subtask of it may go, which may be further.
    var with_mode: std.ArrayList([]const u8) = .empty;
    try with_mode.appendSlice(a, tracked);
    {
        var noted: std.ArrayList([]const u8) = .empty;
        {
            c.reading.mutex.lockUncancelable(io);
            defer c.reading.mutex.unlock(io);
            for (c.reading.modes.keys()) |id| try noted.append(a, try a.dupe(u8, id));
        }
        if (c.launched) |l| {
            l.lock();
            defer l.unlock();
            for (noted.items) |id| if (l.managed.has(id)) try with_mode.append(a, id);
        }
    }
    var gone: std.ArrayList(struct { id: []const u8, conv: *Conv }) = .empty;
    {
        c.reading.mutex.lockUncancelable(io);
        defer c.reading.mutex.unlock(io);
        const r = &c.reading;
        dropNot(r.gpa, &r.modes, with_mode.items);
        var i: usize = 0;
        while (i < r.conversations.count()) {
            const id = r.conversations.keys()[i];
            if (contains(tracked, id)) {
                i += 1;
                continue;
            }
            const conv = r.conversations.values()[i];
            try gone.append(a, .{ .id = try a.dupe(u8, id), .conv = conv });
            r.conversations.orderedRemoveAt(i);
            r.gpa.free(id);
        }
        dropNot(r.gpa, &r.named, tracked);
    }
    for (gone.items) |g| {
        defer g.conv.release();
        try g.conv.mutex.lock(io);
        defer g.conv.mutex.unlock(io);
        if (g.conv.tokens) |*counter| try countLastTokens(c, g.id, counter);
    }
}

fn contains(list: []const []const u8, id: []const u8) bool {
    for (list) |x| if (std.mem.eql(u8, x, id)) return true;
    return false;
}

fn dropNot(gpa: Allocator, m: *std.array_hash_map.String([]const u8), keep: []const []const u8) void {
    var i: usize = 0;
    while (i < m.count()) {
        const key = m.keys()[i];
        if (contains(keep, key)) {
            i += 1;
            continue;
        }
        const value = m.values()[i];
        m.orderedRemoveAt(i);
        gpa.free(key);
        gpa.free(value);
    }
}

/// After a hook that Claude Code follows with a write to the session's transcript, what was appended is sent
/// `read_after_hook_delay` later instead of at the next second.
pub fn readAfterHook(c: *Central, event: []const u8, session_id: []const u8) void {
    const wanted = for ([_][]const u8{ "UserPromptSubmit", "PostToolUse", "PostToolUseFailure", "Stop" }) |e| {
        if (std.mem.eql(u8, e, event)) break true;
    } else false;
    if (!wanted) return;
    const io = c.io;
    const now = Io.Clock.awake.now(io);
    const id = id: {
        c.reading.mutex.lockUncancelable(io);
        defer c.reading.mutex.unlock(io);
        const found = c.reading.read_due.getOrPut(c.gpa, session_id) catch return;
        if (found.found_existing) {
            found.value_ptr.* = now;
            return;
        }
        found.key_ptr.* = c.gpa.dupe(u8, session_id) catch {
            _ = c.reading.read_due.swapRemove(session_id);
            return;
        };
        found.value_ptr.* = now;
        break :id c.gpa.dupe(u8, session_id) catch return;
    };
    c.d.tasks.concurrent(io, readDue, .{ c, id, now }) catch c.gpa.free(id);
}

fn readDue(c: *Central, id: []u8, first: Io.Timestamp) Io.Cancelable!void {
    const io = c.io;
    defer c.gpa.free(id);
    var read_for = first;
    while (true) {
        const left = Io.Clock.awake.now(io).durationTo(read_for.addDuration(read_after_hook_delay));
        if (left.nanoseconds > 0) try io.sleep(left, .awake);
        // Only this session's: while another read runs, it is read once that has ended.
        const only: []const []const u8 = &.{id};
        for (0..poll_tries) |_| {
            if (try pollTailsOf(c, only)) break;
            try io.sleep(poll_retry, .awake);
        }
        c.reading.mutex.lockUncancelable(io);
        defer c.reading.mutex.unlock(io);
        const last = c.reading.read_due.get(id) orelse return;
        if (last.nanoseconds > read_for.nanoseconds) {
            read_for = last;
            continue;
        }
        const e = c.reading.read_due.fetchSwapRemove(id).?;
        c.gpa.free(e.key);
        return;
    }
}

const Appending = struct {
    c: *Central,
    id: []const u8,
    appended: bool = false,

    fn each(x: *Appending, a: Allocator, meta: *transcript.TranscriptMeta, entries: []protocol.TranscriptEntry) Allocator.Error!void {
        x.c.notePrompts(x.id, entries);
        try meta.cards.attach(a, entries);
        for (try transcript.appendBatches(a, entries, null)) |batch| {
            x.c.d.hub.send(.{ .@"transcript.append" = .{ .session_id = x.id, .entries = batch } });
        }
        x.appended = true;
    }
};

/// Sends what was appended to the transcripts (every second, and after some hooks), and what that says of the sessions.
pub fn pollTails(c: *Central) Io.Cancelable!void {
    _ = try pollTailsOf(c, null);
}

const Naming = struct { id: []const u8, named: bool, custom_title: ?[]const u8, title: ?[]const u8 };

/// As pollTails, of `only`'s sessions (null: all of them). A hibernated session's transcript is read once its Claude
/// Code has ended, and not again until it comes back. Returns whether it read them: not while another read runs.
pub fn pollTailsOf(c: *Central, only: ?[]const []const u8) Io.Cancelable!bool {
    if (c.reading.polling.swap(true, .seq_cst)) return false;
    defer c.reading.polling.store(false, .seq_cst);
    pollAll(c, only) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
    return true;
}

fn pollAll(c: *Central, only: ?[]const []const u8) !void {
    const io = c.io;
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var all: std.ArrayList(struct { id: []const u8, conv: *Conv }) = .empty;
    defer for (all.items) |x| x.conv.release();
    {
        c.reading.mutex.lockUncancelable(io);
        defer c.reading.mutex.unlock(io);
        for (c.reading.conversations.keys(), c.reading.conversations.values()) |k, v| {
            if (only) |o| if (!contains(o, k)) continue;
            const key = try a.dupe(u8, k);
            try all.append(a, .{ .id = key, .conv = v });
            _ = v.refs.fetchAdd(1, .acq_rel);
        }
    }
    var changed = false;
    var remembered: std.ArrayList(struct { id: []const u8, r: Remembered }) = .empty;
    // What each transcript read says of the session's name (see after_tail).
    var naming: std.ArrayList(Naming) = .empty;
    for (all.items) |one| {
        const conv = one.conv;
        // One being opened (or read for a page) is looked at the next time.
        if (conv.first_reading.load(.acquire)) continue;
        if (!conv.mutex.tryLock()) continue;
        defer conv.mutex.unlock(io);
        const asleep = write_side.sleeping(c, one.id);
        if (asleep and conv.read_asleep) continue;
        conv.read_asleep = asleep;
        const tail = if (conv.tail) |*t| t else continue;
        var appending: Appending = .{ .c = c, .id = one.id };
        const named = if (conv.meta.custom_title) |t| try a.dupe(u8, t) else null;
        const turns_before = tail.turns().len;
        try tail.read(io, &conv.meta, &appending, Appending.each);
        // A turn that began is told after the entries it begins with.
        const turns = tail.turns();
        const began = turns[@min(turns_before, turns.len)..];
        if (began.len > 0) {
            for (try titled(c, a, one.id, began)) |turn| {
                c.d.hub.send(.{ .@"transcript.turn" = .{ .session_id = one.id, .turn = turn } });
            }
        }
        const now_named = conv.meta.custom_title;
        const differs = if (now_named) |n| (if (named) |o| !std.mem.eql(u8, n, o) else true) else named != null;
        try naming.append(a, .{
            .id = one.id,
            .named = differs,
            .custom_title = if (now_named) |t| try a.dupe(u8, t) else null,
            .title = if (conv.meta.title) |t| try a.dupe(u8, t) else null,
        });
        if (appending.appended) c.noteAsked(one.id, &conv.meta);
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        const t = c.tracked.get(one.id) orelse continue;
        var info = t.info;
        // Background work can start or end without an entry to show.
        const tasks_changed = try applyTasks(a, &info, conv);
        if (tasks_changed) changed = true;
        if (appending.appended) {
            applyMeta(&info, conv);
            try remembered.append(a, .{ .id = one.id, .r = .{ .effort = conv.meta.effort, .scheduled_at = conv.meta.scheduled_at } });
            changed = true;
        }
        if (tasks_changed or appending.appended) try t.set(info);
    }
    for (remembered.items) |x| write_side.remember(c, x.id, x.r.effort, x.r.scheduled_at);
    for (naming.items) |n| {
        if (write_side.afterTail(c, n.id, n.named, n.custom_title, n.title)) changed = true;
    }
    if (changed) c.emitSessions();
}

// ---- pages and turns ----------------------------------------------------------------------------------------------

/// The turns with the titles made of them, in `arena`.
pub fn titled(c: *Central, arena: Allocator, session_id: []const u8, turns: []const protocol.TranscriptTurn) ![]const protocol.TranscriptTurn {
    var titles = try c.reading.titles.of(arena, c.io, session_id);
    const out = try arena.dupe(protocol.TranscriptTurn, turns);
    for (out) |*t| t.title = titles.get(t.uuid);
    return out;
}

/// Tells of a turn (transcript.turn) that was titled, or that began in a session of Codex or Antigravity. One at a
/// time, from reading the title: of a turn told twice at once, the last one told has the title kept last.
pub fn tellTurn(c: *Central, session_id: []const u8, turn: protocol.TranscriptTurn) void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    c.reading.telling.lockUncancelable(c.io);
    defer c.reading.telling.unlock(c.io);
    const list = titled(c, arena.allocator(), session_id, &.{turn}) catch return;
    for (list) |t| c.d.hub.sendGained(.{ .@"transcript.turn" = .{ .session_id = session_id, .turn = t } });
}

/// A turn of a session started from Gasho ended (its Stop hook, with Claude's reply): its title is made, kept and told.
pub fn titleTurn(c: *Central, session_id: []const u8, payload: json.Value) void {
    if (!write_side.has(c, session_id)) return;
    const reply = js.trim(util.strOf(payload.get("last_assistant_message")) orelse "");
    if (reply.len == 0) return;
    spawnTitle(c, session_id, reply, true);
}

/// A turn of a session of Codex or Antigravity ended as completed, with the agent's last message: its title is made as a
/// turn of Claude Code's is. Without Claude Code, only a reply with a mark is titled.
pub fn titleAgentTurn(c: *Central, session_id: []const u8, text: []const u8) void {
    const reply = js.trim(text);
    if (reply.len == 0) return;
    const claude = claude: {
        c.d.mutex.lockUncancelable(c.io);
        defer c.d.mutex.unlock(c.io);
        break :claude if (c.d.claude) |x| x.status == .available else false;
    };
    if (!claude) {
        var arena: std.heap.ArenaAllocator = .init(c.gpa);
        defer arena.deinit();
        if ((turn_titles.byMark(arena.allocator(), reply) catch return) == null) return;
    }
    spawnTitle(c, session_id, reply, false);
}

fn spawnTitle(c: *Central, session_id: []const u8, reply: []const u8, poll: bool) void {
    const id = c.gpa.dupe(u8, session_id) catch return;
    const text = c.gpa.dupe(u8, reply) catch return c.gpa.free(id);
    c.d.tasks.concurrent(c.io, titleTask, .{ c, id, text, poll }) catch {
        c.gpa.free(id);
        c.gpa.free(text);
    };
}

fn titleTask(c: *Central, id: []u8, reply: []u8, poll: bool) Io.Cancelable!void {
    defer c.gpa.free(id);
    defer c.gpa.free(reply);
    makeTitleOf(c, id, reply, poll) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
}

/// Makes the title of the last turn, that ended with `reply`, keeps it and tells it.
fn makeTitleOf(c: *Central, id: []const u8, reply: []const u8, poll: bool) !void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    // The turn's instruction was read before; it is its last one unless the transcript was not read since.
    if (poll) _ = try pollTailsOf(c, &.{id});
    const turns = try turnsNow(c, a, id) orelse return;
    if (turns.len == 0) return;
    const turn = turns[turns.len - 1];
    // A turn of Claude Code's (`poll`) is titled with the session's account; Codex's and Antigravity's, whose ids say
    // nothing of Claude Code's accounts, with the default's.
    const env = if (accounts_area.of(c.d)) |x|
        if (poll)
            try x.prepare(a, .claude, try accounts_area.claudeAccountOf(c.d, a, id))
        else
            try x.env(a, .claude, try x.defaultId(a, .claude))
    else
        try c.defaultClaudeEnv(a);
    try makeTitle(c, id, turn, reply, env);
}

/// Makes the title of a turn that ended with `reply` (with Claude Code's environment `env`), keeps it and tells it.
pub fn makeTitle(c: *Central, id: []const u8, turn: protocol.TranscriptTurn, reply: []const u8, env: []const util.EnvVar) !void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    if (try c.reading.titles.make(a, c.io, id, turn.uuid, turn.prompt, reply, env) == null) return;
    // As it is now: more of it may have been read meanwhile, and a later reply may have titled it.
    var now = turn;
    if (try turnsNow(c, a, id)) |later| for (later) |t| {
        if (std.mem.eql(u8, t.uuid, turn.uuid)) now = t;
    };
    tellTurn(c, id, now);
}

/// The turns of a session's conversation as they are now.
pub fn turnsNow(c: *Central, arena: Allocator, id: []const u8) !?[]const protocol.TranscriptTurn {
    if (c.d.codex.sessions) |s| if (s.has(id)) return s.turns(arena, id);
    if (@import("../agents/daemon.zig").of(c.d, id)) |acp| return acp.turns(arena, id);
    const conv = c.reading.get(c.io, id) orelse return null;
    defer conv.release();
    try readConversation(c.io, conv);
    defer conv.mutex.unlock(c.io);
    const tail = if (conv.tail) |*t| t else return null;
    return try @import("../base/clone.zig").clone(arena, tail.turns());
}

/// A page of a followed session's conversation; null when it is not followed or has no transcript yet.
pub fn transcriptPage(c: *Central, a: Allocator, session_id: []const u8, before: ?i64, limit: i64) !?transcript.Page {
    const conv = c.reading.get(c.io, session_id) orelse return null;
    defer conv.release();
    try readConversation(c.io, conv);
    defer conv.mutex.unlock(c.io);
    const tail = if (conv.tail) |*t| t else return null;
    return try tail.page(c.io, a, before, limit);
}

/// Answers transcript.get with a page of the conversation.
pub fn sendTranscriptPage(c: *Central, request_id: []const u8, session_id: []const u8, before: ?i64, limit: i64, turns: bool) !void {
    const io = c.io;
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const reply = struct {
        fn of(req: []const u8, sid: []const u8, entries: []const protocol.TranscriptEntry, start: i64, total: i64, err: ?[]const u8, t: ?[]const protocol.TranscriptTurn) protocol.DaemonToHub {
            return .{ .@"transcript.page" = .{
                .request_id = req,
                .session_id = sid,
                .entries = entries,
                .start = start,
                .total = total,
                .@"error" = err,
                .turns = t,
            } };
        }
    }.of;
    // A conversation without a transcript yet has no turn: an empty list, which the screen pages and adds to.
    const empty = reply(request_id, session_id, &.{}, 0, 0, null, if (turns) &.{} else null);
    // A session whose conversation is not followed yet may be one the first refresh has not reached.
    if (c.reading.get(io, session_id)) |x| x.release() else try c.firstRefresh();
    if (!c.isTracked(session_id)) {
        c.d.hub.send(reply(request_id, session_id, &.{}, 0, 0, "session not found", null));
        return;
    }
    // With the mock agents on only: an older page that a mock made fail (mock_agents.rs).
    if (before != null) if (c.d.cfg.mock_home) |home| {
        if (try @import("../agents/mock/mock.zig").takeOlderPageError(a, io, home, session_id)) |e| {
            c.d.hub.send(reply(request_id, session_id, &.{}, 0, 0, e, null));
            return;
        }
    };
    const conv = c.reading.get(io, session_id) orelse return c.d.hub.send(empty);
    defer conv.release();
    // Waits for the first read of the transcript.
    try readConversation(io, conv);
    defer conv.mutex.unlock(io);
    const tail = if (conv.tail) |*t| t else return c.d.hub.send(empty);
    const page = tail.page(io, a, before, limit) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => {
            const text = try std.fmt.allocPrint(a, "Error: {s}", .{try @import("../base/why.zig").osError(a, e)});
            c.d.hub.send(reply(request_id, session_id, &.{}, 0, 0, text, null));
            return;
        },
    };
    try conv.meta.cards.attach(a, page.entries);
    const t = if (turns) try titled(c, a, session_id, tail.turns()) else null;
    c.d.hub.send(reply(request_id, session_id, page.entries, page.start, page.total, null, t));
}

/// The files Claude sent in a session's conversation that the screen may read (media.get): whether `path` is one; null
/// for a session this daemon does not follow (yet).
pub fn sentFile(c: *Central, session_id: []const u8, path: []const u8) !?bool {
    if (!c.isTracked(session_id)) return null;
    const conv = c.reading.get(c.io, session_id) orelse return false;
    defer conv.release();
    try readConversation(c.io, conv);
    defer conv.mutex.unlock(c.io);
    return if (conv.meta.sent_files) |f| f.contains(path) else false;
}

// ---- tokens ---------------------------------------------------------------------------------------------------------

/// Sessions started from Gasho: the tokens they have used, read from their transcripts and their subagents'. `only`:
/// these sessions only, else all of them.
pub fn countTokens(c: *Central, only: ?[]const []const u8) !void {
    const io = c.io;
    const now = util.nowMs();
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    for (write_side.countedSessions(c, a)) |s| {
        const id = s.id;
        if (only) |o| if (!contains(o, id)) continue;
        // One read for the first time is counted the next time, once it is read.
        if (c.reading.firstReading(io, id)) continue;
        const conv = c.reading.get(io, id) orelse continue;
        defer conv.release();
        try conv.mutex.lock(io);
        defer conv.mutex.unlock(io);
        const file = conv.transcript orelse continue;
        const status = c.statusOf(id) orelse continue;
        // Whether a counted session has stopped working since its tokens were last looked at.
        if (conv.status == .busy and status != .busy) conv.tokens_due = true;
        conv.status = status;
        // A fork's transcript starts with a copy of the conversation it was forked from: not this session's tokens.
        if (conv.tokens == null) {
            c.reading.days_mutex.lockUncancelable(io);
            const since = c.reading.token_days.forkedAt(id) orelse s.forked_at;
            c.reading.days_mutex.unlock(io);
            conv.tokens = try .init(c.gpa, file, since);
        }
        if (status != .busy and !conv.tokens_due) {
            if (conv.tokens_at) |at| if (now - at < tokens_idle_ms) continue;
        }
        conv.tokens_at = now;
        conv.tokens_due = false;
        const asleep = write_side.sleeping(c, id);
        const counted = asleep and conv.counted_asleep;
        const counter = &conv.tokens.?;
        if (!counted) _ = try counter.update(io);
        const totals = counter.totals();
        const hours = try counter.hours(a, now);
        const complete = counter.complete();
        if (complete and !counted) {
            const days = try counter.days(a);
            c.reading.days_mutex.lockUncancelable(io);
            defer c.reading.days_mutex.unlock(io);
            try c.reading.token_days.record(id, days, now);
        }
        conv.counted_asleep = asleep and complete;
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        const t = c.tracked.get(id) orelse continue;
        var info = t.info;
        info.tokens = totals.wire();
        const wired = try a.alloc(@typeInfo(@typeInfo(@TypeOf(info.token_hours)).optional.child).pointer.child, hours.len);
        for (hours, wired) |h, *w| w.* = .{ h.hour, h.usage.wire() };
        info.token_hours = wired;
        try t.set(info);
    }
    try emitTokenDays(c, now);
}

/// What a session that has ended wrote since it was last counted: its days stay after it is gone. `conv` is locked.
fn countLastTokens(c: *Central, session_id: []const u8, counter: *tokens_mod.TokenCounter) !void {
    while (true) {
        _ = try counter.update(c.io);
        if (counter.complete()) break;
    }
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const days = try counter.days(arena.allocator());
    c.reading.days_mutex.lockUncancelable(c.io);
    defer c.reading.days_mutex.unlock(c.io);
    try c.reading.token_days.record(session_id, days, util.nowMs());
}

/// The days whose totals changed, at most once a minute; they are saved at the same pace.
fn emitTokenDays(c: *Central, now: i64) !void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const changed = changed: {
        c.reading.days_mutex.lockUncancelable(c.io);
        defer c.reading.days_mutex.unlock(c.io);
        if (now - c.reading.token_days_at < token_days_every_ms) return;
        c.reading.token_days_at = now;
        try c.reading.token_days.save(c.io, now);
        if (!c.d.hub.connected()) return;
        break :changed try c.reading.token_days.takeChanged(arena.allocator());
    };
    if (changed.len > 0) c.d.hub.send(.{ .@"token.days" = .{ .days = changed } });
}

/// The whole year, once connected: also what changed while the Gasho server could not be told.
pub fn emitAllTokenDays(c: *Central) void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const now = util.nowMs();
    c.reading.days_mutex.lockUncancelable(c.io);
    defer c.reading.days_mutex.unlock(c.io);
    c.reading.token_days_at = now;
    const days = c.reading.token_days.all(arena.allocator(), now) catch return;
    c.d.hub.send(.{ .@"token.days" = .{ .days = days } });
}

/// A session started from Gasho was removed (the write side): what it wrote since it was last counted is counted, and
/// the days saved.
pub fn countRemoved(c: *Central, session_id: []const u8) !void {
    if (c.reading.get(c.io, session_id)) |conv| {
        defer conv.release();
        try conv.mutex.lock(c.io);
        defer conv.mutex.unlock(c.io);
        if (conv.tokens) |*counter| try countLastTokens(c, session_id, counter);
    }
    saveTokenDays(c);
}

/// Saves the tokens per day now (when the daemon ends).
pub fn saveTokenDays(c: *Central) void {
    c.reading.days_mutex.lockUncancelable(c.io);
    defer c.reading.days_mutex.unlock(c.io);
    c.reading.token_days.saveNow(c.io) catch {};
}

/// The session is a fork made at `at`.
pub fn rememberFork(c: *Central, session_id: []const u8, at: i64) void {
    c.reading.days_mutex.lockUncancelable(c.io);
    defer c.reading.days_mutex.unlock(c.io);
    c.reading.token_days.rememberFork(session_id, at) catch {};
}

/// What a session of Codex has used per day: kept and told as Claude Code's sessions' days are.
pub fn recordTokenDays(c: *Central, session_id: []const u8, days: []const token_days_mod.DayTokens) void {
    c.reading.days_mutex.lockUncancelable(c.io);
    defer c.reading.days_mutex.unlock(c.io);
    c.reading.token_days.record(session_id, days, util.nowMs()) catch {};
}

// ---- for the hibernation and the launch of sessions (write_side) -----------------------------------------------

/// What the screen of a session started from Gasho shows: the effort level and ultracode on the line above the prompt
/// box, ultracode in the rule above it, the `↯` of fast mode, and the model in the welcome banner. Returns whether the
/// session changed.
pub fn screenShows(
    c: *Central,
    session_id: []const u8,
    status: ?struct { effort: protocol.EffortLevel, ultracode: bool },
    ultracode: ?bool,
    fast: bool,
    banner: ?[]const u8,
) !bool {
    const conv = try c.reading.conversation(c.io, session_id);
    defer conv.release();
    try readConversation(c.io, conv);
    defer conv.mutex.unlock(c.io);
    c.mutex.lockUncancelable(c.io);
    defer c.mutex.unlock(c.io);
    const t = c.tracked.get(session_id) orelse return false;
    var info = t.info;
    // Compared at the end: the line above the prompt box and the rule above it may say different things.
    const before = .{ info.effort, info.ultracode, info.fast };
    var named = false;
    if (status) |s| {
        info.effort = s.effort;
        conv.shown_effort = s.effort;
        conv.shown_ultracode = s.ultracode;
        info.ultracode = s.ultracode;
    }
    if (ultracode != null) {
        conv.shown_ultracode = ultracode;
        info.ultracode = ultracode;
    }
    if (fast) info.fast = true;
    if (conv.meta.model == null) if (banner) |b| {
        const own = try c.gpa.dupe(u8, b);
        if (conv.banner_model) |old| c.gpa.free(old);
        conv.banner_model = own;
        named = info.model == null or !std.mem.eql(u8, info.model.?, b);
        info.model = own;
    };
    const changed = named or before[0] != info.effort or before[1] != info.ultracode or before[2] != info.fast;
    try t.set(info);
    return changed;
}

/// A session was started (or brought back) from Gasho with `--effort` (null: without it). Returns whether it changed.
pub fn startedWithEffort(c: *Central, session_id: []const u8, effort: ?protocol.EffortLevel) !bool {
    const conv = try c.reading.conversation(c.io, session_id);
    defer conv.release();
    try readConversation(c.io, conv);
    defer conv.mutex.unlock(c.io);
    conv.launch_effort = effort;
    c.mutex.lockUncancelable(c.io);
    defer c.mutex.unlock(c.io);
    const t = c.tracked.get(session_id) orelse return false;
    var info = t.info;
    const before = info.effort;
    info.effort = conv.meta.effort orelse conv.shown_effort orelse conv.launch_effort;
    try t.set(info);
    return before != info.effort;
}

/// A fork's copy seen by a refresh before its transcript was written is read as a whole.
pub fn readWholeWhenWritten(c: *Central, id: []const u8) void {
    const conv = c.reading.get(c.io, id) orelse return;
    defer conv.release();
    conv.mutex.lockUncancelable(c.io);
    defer conv.mutex.unlock(c.io);
    if (conv.transcript == null) conv.saw_without_transcript = false;
}

/// The temporary folders that files shown by the conversations of the sessions (but `except`'s) are in, and those of the
/// scratchpads their transcripts name, for the clean-up (claude_tmp).
pub fn tmpShownByOthers(c: *Central, arena: Allocator, except: ?[]const u8) !std.array_hash_map.String(void) {
    var shown: std.array_hash_map.String(void) = .empty;
    for (try c.trackedIds(arena)) |id| {
        if (except) |e| if (std.mem.eql(u8, e, id)) continue;
        const conv = c.reading.get(c.io, id) orelse continue;
        defer conv.release();
        try readConversation(c.io, conv);
        defer conv.mutex.unlock(c.io);
        if (conv.meta.sent_files) |files| for (files.keys()) |file| {
            if (claude_tmp.sessionOfTmpFile(file, claude_tmp.uid())) |of| try shown.put(arena, try arena.dupe(u8, of), {});
        };
    }
    return shown;
}

pub fn tmpOfTrackedScratchpads(c: *Central, arena: Allocator) !std.array_hash_map.String(void) {
    var named: std.array_hash_map.String(void) = .empty;
    for (try c.trackedIds(arena)) |id| {
        var dirs: std.ArrayList([]const u8) = .empty;
        var read = false;
        if (c.reading.get(c.io, id)) |conv| {
            defer conv.release();
            try readConversation(c.io, conv);
            defer conv.mutex.unlock(c.io);
            if (conv.transcript != null) {
                read = true;
                for (conv.meta.scratchpads.keys()) |d| try dirs.append(arena, try arena.dupe(u8, d));
            }
        }
        if (!read) {
            const file = try transcript.findTranscript(arena, c.io, c.d.cfg.claude_dir, id) orelse continue;
            var found = try transcript.scratchpadsIn(c.gpa, c.io, file);
            defer transcript.freeSet(c.gpa, &found);
            for (found.keys()) |d| try dirs.append(arena, try arena.dupe(u8, d));
        }
        for (dirs.items) |d| {
            if (claude_tmp.sessionOfTmpFile(d, claude_tmp.uid())) |of| try named.put(arena, try arena.dupe(u8, of), {});
        }
    }
    return named;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

test "a screen whose line and rule disagree leaves the session as it was" {
    const daemon_test = @import("daemon_test.zig");
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    try t.track("s1", t.dir);
    t.setRefreshed();
    try std.testing.expect(try screenShows(t.c, "s1", .{ .effort = .high, .ultracode = false }, null, false, null));
    // The line says ultracode, the rule that it is off: what the session had.
    try std.testing.expect(!try screenShows(t.c, "s1", .{ .effort = .high, .ultracode = true }, false, false, null));
}
