// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A session of an agent over ACP (antigravity.rs's Saved, Session, Child and RelayKept) and what of it asks nothing of
//! the agent.
//!
//! All the strings of a session are in its arena: one is replaced by another put there, and `compact` moves what is
//! still used to a new arena. Nothing of a session may be kept once the lock of the sessions is let go of: what is handed
//! out is copied.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const clone = @import("../base/clone.zig").clone;
const p = @import("../proto/protocol.zig");
const int = @import("../proto/int.zig");
const pure = @import("agy_pure.zig");
const limits = @import("../system/orchestration_limits.zig");
const map = @import("../codex/map.zig");
const acp = @import("../codex/acp_rpc.zig");
const kept = @import("../codex/sessions_kept.zig");
const thread = @import("../codex/sessions_thread.zig");
const cards_of = @import("../visual/cards.zig");
const simplify = @import("../visual/simplify.zig");
const mcp = @import("../visual/mcp.zig");
const chat = @import("../session/chat.zig");
const permissions = @import("../session/permissions.zig");
const turns_mod = @import("../session/turns.zig");
const orchestration = @import("../system/orchestration.zig");

const Value = json.Value;
const AcpRpc = acp.AcpRpc;
const Entry = p.TranscriptEntry;
const Block = p.TranscriptBlock;
const oom = pure.oom;
const eq = pure.eq;
const strAt = pure.strAt;

pub const Tools = mcp.Tools;
pub const Gate = thread.Gate;
pub const OrderBox = thread.OrderBox;

/// What is kept of each of the images of an input.
pub const AgyImage = struct {
    mime_type: []const u8 = "",
    /// The file it was read from, as the conversation names it.
    path: []const u8 = "",
    /// Not saved.
    data: []const u8 = "",
};

/// An input to a session: its text, the images it sends (their data), and the files it names (their paths).
pub const AgyInput = struct {
    /// The request that asked for it (session.input): what session.cancelInput takes. null for one an older version
    /// saved.
    id: ?[]const u8 = null,
    text: []const u8 = "",
    images: []const AgyImage = &.{},
    files: []const []const u8 = &.{},
    /// Typed in Gasho's screen: a text after "!" is a command for gasho-daemon to run, for a flavor with `shell`.
    shell: bool = false,
    /// 「回答を簡略化」 from this input on (session.input's `simplify`): the session's own takes it when it is sent.
    simplify: ?bool = null,
};

/// What an input switches the session to first: one of agy's models (its id), and a thinking level, either one of agy's
/// (`agent_effort`: one the model has) or an effort level of Claude Code's (`effort`: the nearest level the model has).
pub const AgySwitch = struct {
    model: ?[]const u8 = null,
    agent_effort: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    /// Its Plan (session.input's `plan`), and whether the orchestration tools answer (`orchestration`).
    plan: ?bool = null,
    orchestration: ?bool = null,

    /// Whether it switches the model or the thinking level.
    pub fn ofModel(s: AgySwitch) bool {
        return s.model != null or s.agent_effort != null or s.effort != null;
    }
};

/// A session's relay, and what the session knows of what agy said that a gasho-daemon attaching to the relay again
/// needs: agy does not say it again.
pub const RelayKept = struct {
    name: []const u8,
    config: []const Value = &.{},
    commands: []const p.SkillInfo = &.{},
    context: ?p.ContextWindow = null,
    last_said: ?[]const u8 = null,
    asking: []const []const u8 = &.{},
    answers: []const Answer = &.{},
    /// The last of the entries was still being written, and which message it was (its messageId, if it had one): it is
    /// gone on with. A gasho-daemon that does not know this (up to 1.132) has the entry as it is.
    writing: bool = false,
    message: ?[]const u8 = null,

    pub const Answer = struct { call: []const u8, said: []const u8 };
};

/// A session as antigravity-sessions.json keeps it.
pub const Saved = struct {
    session_id: []const u8 = "",
    cwd: []const u8 = "",
    name: ?[]const u8 = null,
    title: ?[]const u8 = null,
    auto_name: bool = false,
    launched_at: i64 = 0,
    last_activity_at: i64 = 0,
    launched_by: ?p.SessionParent = null,
    /// The thinking level Gasho chose, set again after agy forgets it (session/resume and session/load).
    level: ?[]const u8 = null,
    /// The model agy last said the session runs on (its id), set again after agy forgets it as the level is.
    model: ?[]const u8 = null,
    /// The profile it was started with (chat.zig), as saved: agy is started as a chat each time it starts again.
    profile: ?[]const u8 = null,
    /// 「回答を簡略化」 is on (g2/simplify.rs): told with each message.
    simplify: bool = false,
    /// In gpa; what they hold is in the session's arena.
    entries: std.ArrayList(Entry) = .empty,
    /// The G2RUSL texts it passed through g2_check (g2.rs): what `entries` keeps of a call is cut.
    cards: cards_of.Cards = .{},
    /// Inputs not sent yet (in gpa).
    queue: std.ArrayList(AgyInput) = .empty,
    /// The tools of Gasho's MCP server it was started with (AgyOptions' mcpTools).
    tools: Tools = .{},
    /// How the person has switched its orchestration tools, while it has them (`tools`).
    switched: orchestration.Switched = .{},
    /// It was started without them (Flavor.prompt_in_meta): agy, which keeps the rule of a conversation's start, is
    /// given theirs each time it opens the conversation.
    orchestration_late: bool = false,
    /// It is in Plan, and the mode it was in before: agy opens it again in neither.
    plan: bool = false,
    before_plan: ?[]const u8 = null,
    /// It is a subtask that another session gave: what it is kept to, its mode for one.
    subtask: ?orchestration.Subtask = null,
    /// The account of Antigravity it runs with (4rtofl/Gasho.Daemon#231), while accounts of Antigravity are managed:
    /// that of its start, kept while it hibernates and wakes.
    account: ?[]const u8 = null,
    /// The relay its agent runs in (acp_relay.zig), while it runs there.
    relay: ?RelayKept = null,
    /// A turn was under way (Session.turn): a gasho-daemon that starts again tells it was cut, unless a relay goes on
    /// with it (tellCut).
    turn: bool = false,
    /// The commands run after "!" since the last message, with what they printed: sent before the next one (in gpa).
    shell_said: std.ArrayList([]const u8) = .empty,
    /// The entries of the conversation no longer kept (the oldest, past MAX_ENTRIES), and the person's messages among
    /// them (saidByPerson): what the agent gives again is laid after what Gasho kept by them (mergeReplayed), and its
    /// older pages are read from the agent (readPage).
    dropped: usize = 0,
    dropped_said: usize = 0,
    /// The session cursor at the end of its last turn that ended (codex-acp's `after:<turn>`, session-cursors.md), and
    /// how many entries the conversation had then (counting those dropped): a fork is made there.
    end_cursor: ?[]const u8 = null,
    end_at: ?usize = null,
};

/// A request of agy waiting for the person's answer.
pub const Pending = struct {
    id: Value,
    info: p.PermissionRequestInfo,
    ask: pure.Ask,
    /// The tool call it asks for (ask_question), whose result is to say the answer.
    tool: ?[]const u8,
    /// What a permission asks when it is a question of Qwen Code's (pure.questionsIn).
    questions: ?[]const p.AskedQuestion,
};

/// A tool whose start was told as a hook (as_codex): its name and what it is about, for its end.
pub const Told = struct { name: []const u8, summary: []const u8 };

/// A subagent of a session (codex-acp's subagent_update): a session of its own, whose updates come over the parent's
/// process. It shows in the parent's conversation as a call of Agent, its result what it said last.
pub const Child = struct {
    title: ?[]const u8 = null,
    /// What it was asked (the parent's first message to it).
    prompt: ?[]const u8 = null,
    /// What it said since it last started working (in the session's arena).
    said: std.ArrayList(u8) = .empty,
    /// Its call of Agent is recorded; its result is.
    called: bool = false,
    running: bool = false,
    started_at: ?i64 = null,
    /// Its tools whose start was told, and those whose end was.
    told: std.array_hash_map.String(Told) = .empty,
    ended: std.array_hash_map.String(void) = .empty,
    /// Its result is recorded (once, as it first stops working).
    resulted: bool = false,
};

/// Entries and events that a change of a session gives, to be told without the lock.
pub const Out = struct {
    entries: std.ArrayList(Entry) = .empty,
    events: std.ArrayList(p.HookEvent) = .empty,

    /// Adds a copy of an entry just recorded.
    pub fn add(o: *Out, a: Allocator, e: ?Entry) void {
        if (e) |x| o.entries.append(a, clone(a, x) catch oom()) catch oom();
    }

    pub fn event(o: *Out, a: Allocator, e: p.HookEvent) void {
        o.events.append(a, clone(a, e) catch oom()) catch oom();
    }
};

pub const Session = struct {
    gpa: Allocator,
    io: Io,
    arena: *std.heap.ArenaAllocator,
    /// What the arena held after it was last compacted.
    live: usize = 0,
    serial: u64,
    saved: Saved = .{},
    info: p.SessionInfo = .{ .cwd = "", .pr_links = &.{}, .rc_mode = .none, .session_id = "", .status = .idle },
    /// A reference is held.
    rpc: ?*AcpRpc = null,
    /// A reference is held.
    opening: ?*Gate = null,
    /// The text being written, not recorded yet: its role and text, and the message it is of (messageId), when told.
    chunk: ?p.TranscriptEntryRole = null,
    chunk_text: std.ArrayList(u8) = .empty,
    chunk_id: ?[]const u8 = null,
    /// The entries Gasho let go of (Saved.dropped), as the agent gave them again (readPage): until then, null.
    older: ?std.ArrayList(Entry) = null,
    /// The order in which what is appended is sent (`appended`).
    order: *OrderBox,
    /// A session/load gave the end of the session (its end cursor): it is where the conversation ends once merged.
    end_replayed: bool = false,
    /// Only a conversation being read (entriesOf), not a session: what it says is told to no one.
    reading: bool = false,
    /// While session/load gives the conversation again: what it gave, merged with what Gasho kept once it is answered
    /// (mergeReplayed).
    replay: ?std.ArrayList(Entry) = null,
    /// The prompts sent, and the last one: the turn goes on until it is answered (an earlier one is answered at once
    /// when another is sent while it runs).
    prompts: u64 = 0,
    turn: ?u64 = null,
    /// What the turn said last, for its Stop.
    last_said: ?[]const u8 = null,
    /// The usage limit that the last turn stopped at, as codex-acp and Qwen Code say with an error.
    spent: ?limits.Hit = null,
    pending: std.array_hash_map.String(Pending) = .empty,
    /// ask_question's calls not ended yet, and the answers given to them: agy ends the call with nothing in its
    /// result, so the result recorded says the question and its answer (as Claude Code's AskUserQuestion does).
    asking: std.ArrayList([]const u8) = .empty,
    answers: std.array_hash_map.String([]const u8) = .empty,
    /// The tools already recorded as used, and those whose result is recorded.
    tools: std.array_hash_map.String(void) = .empty,
    results: std.array_hash_map.String(void) = .empty,
    /// configOptions as agy last told them.
    config: []const Value = &.{},
    commands: []const p.SkillInfo = &.{},
    hibernated: bool = true,
    resume_error: ?[]const u8 = null,
    /// Sending what waits in `queue` (one at a time).
    sending: bool = false,
    /// Inputs switching the thinking level first: what waits is not sent until they have.
    holding: usize = 0,
    /// The subagents it started (as_codex), by their sessions' ids, in the order they started.
    children: std.array_hash_map.String(*Child) = .empty,
    /// The command after "!" running (its process group), if any.
    shell: ?i32 = null,
    /// The tools whose start was told as a hook (as_codex).
    told: std.array_hash_map.String(Told) = .empty,
    /// Codex's web searches under way (as_codex): what was told of each so far. One shows once it has ended, with what
    /// it searched for, as the app-server's session shows one.
    searching: std.array_hash_map.String(Value) = .empty,

    /// A session with nothing in it: its `saved` is to be filled (strings with `dupe`), then `begin` called.
    pub fn create(gpa: Allocator, io: Io, serial: u64) *Session {
        const s = gpa.create(Session) catch oom();
        const arena = gpa.create(std.heap.ArenaAllocator) catch oom();
        arena.* = .init(gpa);
        s.* = .{ .gpa = gpa, .io = io, .arena = arena, .serial = serial, .order = OrderBox.create(gpa) };
        return s;
    }

    pub fn a(s: *const Session) Allocator {
        return s.arena.allocator();
    }

    pub fn dupe(s: *const Session, x: []const u8) []const u8 {
        return s.a().dupe(u8, x) catch oom();
    }

    pub fn dupeOpt(s: *const Session, x: ?[]const u8) ?[]const u8 {
        return if (x) |v| s.dupe(v) else null;
    }

    pub fn copy(s: *const Session, x: anytype) @TypeOf(x) {
        return clone(s.a(), x) catch oom();
    }

    pub fn destroy(s: *Session) void {
        const gpa = s.gpa;
        s.setRpc(null);
        s.setOpening(null);
        s.saved.entries.deinit(gpa);
        s.saved.cards.deinit(gpa);
        s.saved.queue.deinit(gpa);
        s.saved.shell_said.deinit(gpa);
        s.chunk_text.deinit(gpa);
        if (s.older) |*o| o.deinit(gpa);
        if (s.replay) |*r| r.deinit(gpa);
        s.order.release(gpa);
        s.pending.deinit(gpa);
        s.asking.deinit(gpa);
        s.answers.deinit(gpa);
        s.tools.deinit(gpa);
        s.results.deinit(gpa);
        for (s.children.values()) |c| s.destroyChild(c);
        s.children.deinit(gpa);
        s.told.deinit(gpa);
        s.searching.deinit(gpa);
        s.arena.deinit();
        gpa.destroy(s.arena);
        gpa.destroy(s);
    }

    fn destroyChild(s: *Session, c: *Child) void {
        c.told.deinit(s.gpa);
        c.ended.deinit(s.gpa);
        s.gpa.destroy(c);
    }

    /// The connection it has from now on (a reference of it is taken).
    pub fn setRpc(s: *Session, rpc: ?*AcpRpc) void {
        const new: ?*AcpRpc = if (rpc) |r| r.ref() else null;
        if (s.rpc) |old| old.unref();
        s.rpc = new;
    }

    /// Takes the connection from it: the reference is the caller's.
    pub fn takeRpc(s: *Session) ?*AcpRpc {
        const r = s.rpc;
        s.rpc = null;
        return r;
    }

    pub fn setOpening(s: *Session, gate: ?*Gate) void {
        const new: ?*Gate = if (gate) |g| g.ref() else null;
        if (s.opening) |old| old.release();
        s.opening = new;
    }

    /// What is shown of it, from what is saved of it.
    pub fn begin(s: *Session, kind: p.AgentKind) void {
        const saved = &s.saved;
        s.info = .{
            .session_id = saved.session_id,
            .agent = kind,
            .cwd = saved.cwd,
            .status = .idle,
            .rc_mode = .none,
            .pr_links = &.{},
            .managed = true,
            .started_at = saved.launched_at,
            .last_activity_at = @max(saved.last_activity_at, saved.launched_at),
        };
        s.info.name = saved.name;
        s.info.title = saved.title orelse saved.name;
        s.info.launched_by = saved.launched_by;
        s.info.account = saved.account;
        s.info.profile = chat.profileOf(saved.profile);
        // Until agy says its configOptions (when the session starts again), the model and level kept stand for them.
        s.info.simplify = if (saved.simplify) true else null;
        s.info.plan = if (saved.plan) true else null;
        s.info.model = saved.model;
        s.info.agent_effort = saved.level;
        s.info.effort = effortLevel(saved.level);
        for (saved.entries.items) |e| {
            for (e.blocks) |b| if (b == .tool_use) {
                if (b.tool_use.id) |id| s.tools.put(s.gpa, id, {}) catch oom();
            };
        }
    }

    /// agy runs and goes on with the conversation: not while it starts again (session/resume or session/load not
    /// answered yet), when what is sent would come before the conversation.
    pub fn connected(s: *const Session) bool {
        return !s.hibernated and s.opening == null and if (s.rpc) |r| r.open() else false;
    }

    /// Whether its orchestration tools answer; null without them.
    pub fn orchestrationOn(s: *const Session) ?bool {
        return if (s.saved.tools.orchestration) !s.saved.switched.off else null;
    }

    pub fn rpcIs(s: *const Session, rpc: *AcpRpc) bool {
        return s.rpc == rpc;
    }

    pub fn status(s: *Session) void {
        s.info.status = if (s.pending.count() > 0)
            .waiting
        else if (s.turn != null or s.shell != null)
            .busy
        else
            .idle;
        s.info.waiting_for = if (s.pending.count() > 0) "permission prompt" else null;
    }

    pub fn touch(s: *Session) void {
        const now = util.nowMs();
        s.saved.last_activity_at = now;
        s.info.last_activity_at = now;
    }

    /// An entry of a conversation, made now, its strings in the session's arena (`blocks` is copied).
    pub fn entryNow(s: *Session, role: p.TranscriptEntryRole, blocks: []const Block, interrupted: bool) Entry {
        var buf: [32]u8 = undefined;
        return .{
            .blocks = s.copy(blocks),
            .interrupted = if (interrupted) true else null,
            .role = role,
            .ts = s.dupe(util.isoTime(&buf, util.nowMs())),
            .uuid = permissions.randomUuid(s.a(), s.io) catch oom(),
        };
    }

    /// Records an entry; returns it when the browsers are to be told of it.
    pub fn record(s: *Session, role: p.TranscriptEntryRole, blocks: []const Block, interrupted: bool) ?Entry {
        return s.put(s.entryNow(role, blocks, interrupted));
    }

    pub fn recordText(s: *Session, role: p.TranscriptEntryRole, text: []const u8, interrupted: bool) ?Entry {
        return s.record(role, &.{.{ .text = .{ .text = text } }}, interrupted);
    }

    /// Records the error that a turn ended with, as record does.
    pub fn recordError(s: *Session, text: []const u8) ?Entry {
        var entry = s.entryNow(.system, &.{.{ .text = .{ .text = text } }}, false);
        entry.uuid = std.mem.concat(s.a(), u8, &.{ entry.uuid, map.TURN_ERROR }) catch oom();
        return s.put(entry);
    }

    /// An entry whose strings are in the session's arena.
    pub fn put(s: *Session, entry: Entry) ?Entry {
        if (s.replay) |*replayed| {
            replayed.append(s.gpa, entry) catch oom();
            return null;
        }
        s.keep(entry);
        return entry;
    }

    /// Keeps an entry of the conversation: the latest MAX_ENTRIES are kept, from a message of the person's on (whole
    /// turns go), so that what was let go of is counted by the person's messages (Saved.dropped_said).
    pub fn keep(s: *Session, entry: Entry) void {
        const entries = &s.saved.entries;
        entries.append(s.gpa, entry) catch oom();
        const over = entries.items.len -| pure.MAX_ENTRIES;
        if (over == 0) return;
        var cut = over;
        for (entries.items[over..], over..) |e, i| if (pure.saidByPerson(e)) {
            cut = i;
            break;
        };
        const gone = entries.items[0..cut];
        s.saved.dropped += gone.len;
        for (gone) |e| {
            if (pure.saidByPerson(e)) s.saved.dropped_said += 1;
        }
        if (s.older) |*o| o.appendSlice(s.gpa, gone) catch oom();
        entries.replaceRange(s.gpa, 0, cut, &.{}) catch oom();
    }

    /// The whole conversation as the pages count it: what was let go of and read again (older), then what is kept. In
    /// `arena` when it is not what is kept.
    pub fn whole(s: *const Session, arena: Allocator) []const Entry {
        if (s.older) |o| if (o.items.len > 0) return std.mem.concat(arena, Entry, &.{ o.items, s.saved.entries.items }) catch oom();
        return s.saved.entries.items;
    }

    /// Records the text being written.
    pub fn flush(s: *Session) ?Entry {
        s.chunk_id = null;
        const role = s.chunk orelse return null;
        s.chunk = null;
        defer s.chunk_text.clearRetainingCapacity();
        var text: []const u8 = s.dupe(s.chunk_text.items);
        if (role == .user) {
            const said = simplify.withoutNote(s.a(), text) catch oom();
            // What was told with a message may be a message of its own in the agent's record.
            if (!eq(said, text)) {
                if (said.len == 0) return null;
                text = said;
            }
        }
        if (role == .assistant) s.last_said = text;
        return s.recordText(role, text, false);
    }

    /// The text being written goes on with `t`, of the message `message`.
    pub fn write(s: *Session, role: p.TranscriptEntryRole, message: ?[]const u8, t: []const u8) void {
        if (s.chunk == null) {
            s.chunk_id = s.dupeOpt(message);
            s.chunk = role;
        }
        s.chunk_text.appendSlice(s.gpa, t) catch oom();
    }

    /// Takes configOptions: the model (its id), and the thinking level, also as Gasho's effort level. `remember`: the
    /// model is kept as the session's, to be set again; not what agy goes back to on session/resume and session/load.
    pub fn applyConfig(s: *Session, options: Value, remember: bool) void {
        if (options != .array) return;
        var scratch: std.heap.ArenaAllocator = .init(s.gpa);
        defer scratch.deinit();
        const was = s.mode(scratch.allocator());
        s.config = s.copy(@as([]const Value, options.array.items));
        s.noteMode(was);
        s.info.model = if (s.select(scratch.allocator(), "model")) |m| s.dupe(m.current) else null;
        if (remember) s.saved.model = s.info.model;
        var level: ?[]const u8 = null;
        if (s.select(scratch.allocator(), "thought_level")) |l| {
            if (!eq(l.current, pure.DEFAULT_LEVEL)) level = s.dupe(l.current);
        }
        s.info.effort = effortLevel(level);
        s.info.agent_effort = level;
    }

    /// The mode the agent has it in (in the session's arena or in `config`).
    pub fn mode(s: *const Session, scratch: Allocator) ?[]const u8 {
        return if (s.select(scratch, "mode")) |m| m.current else null;
    }

    /// Takes whether it is in Plan now, and what it was in `before`, to go back to. Not while the conversation is opened
    /// again: agy opens it in its default mode, and it is put in Plan again then.
    pub fn noteMode(s: *Session, before: ?[]const u8) void {
        if (s.opening != null) return;
        var scratch: std.heap.ArenaAllocator = .init(s.gpa);
        defer scratch.deinit();
        const now = s.mode(scratch.allocator()) orelse return;
        const plan = eq(now, pure.PLAN);
        if (!plan) {
            s.saved.before_plan = null;
        } else if (!s.saved.plan) {
            s.saved.before_plan = s.dupeOpt(before);
        }
        s.saved.plan = plan;
        s.info.plan = if (plan) true else null;
    }

    /// A select of configOptions by its category: its current value, and its choices (value, name).
    pub fn select(s: *const Session, scratch: Allocator, category: []const u8) ?pure.Select {
        return pure.selectOf(scratch, s.config, category);
    }

    pub fn configId(s: *const Session, category: []const u8) ?[]const u8 {
        for (s.config) |o| if (pure.eqOpt(strAt(o, "category"), category)) return strAt(o, "id");
        return null;
    }

    /// Sets the currentValue of the option of the category "mode" (current_mode_update).
    pub fn setModeValue(s: *Session, value: []const u8) void {
        const config = s.a().dupe(Value, s.config) catch oom();
        for (config) |*o| {
            if (o.* != .object or !pure.eqOpt(strAt(o.*, "category"), "mode")) continue;
            var changed = s.copy(o.*);
            json.put(s.a(), &changed, "currentValue", .{ .string = s.dupe(value) }) catch oom();
            o.* = changed;
            break;
        }
        s.config = config;
    }

    /// Records the compaction of the conversation, as a session of Codex marks it.
    pub fn markCompacted(s: *Session, arena: Allocator, out: *Out) void {
        out.add(arena, s.flush());
        var e = s.record(.system, &.{.{ .text = .{ .text = "Conversation compacted" } }}, false) orelse return;
        e.compaction = .mark;
        const entries = s.saved.entries.items;
        if (entries.len > 0 and eq(entries[entries.len - 1].uuid, e.uuid)) entries[entries.len - 1].compaction = .mark;
        out.add(arena, e);
    }

    pub fn child(s: *Session, id: []const u8) *Child {
        if (s.children.get(id)) |c| return c;
        const c = s.gpa.create(Child) catch oom();
        c.* = .{};
        s.children.put(s.gpa, s.dupe(id), c) catch oom();
        return c;
    }

    /// Records the call of Agent that started the subagent `id` (once), with what it was asked; and its start told.
    pub fn callChild(s: *Session, arena: Allocator, id: []const u8, out: *Out) void {
        const c = s.children.get(id) orelse return;
        if (c.called) return;
        c.called = true;
        const prompt = c.prompt orelse c.title orelse "";
        const summary = c.title orelse (turns_mod.head(arena, prompt, pure.MAX_SUMMARY) catch oom());
        const block: Block = .{ .tool_use = .{
            .id = id,
            .input = pure.prettyClip(arena, pure.obj(arena, .{ .prompt = prompt }), pure.MAX_TOOL),
            .name = "Agent",
            .sent = null,
            .summary = if (summary.len > 0) pure.clip(arena, summary, pure.MAX_SUMMARY) else null,
        } };
        out.add(arena, s.flush());
        out.add(arena, s.record(.assistant, &.{block}, false));
        out.event(arena, pure.toolEvent(arena, s.info.session_id, s.info.cwd, "PreToolUse", "Agent", summary));
    }

    /// The subagent `id` stopped working: its result (what it said) is recorded the first time, after its call.
    pub fn endChild(s: *Session, arena: Allocator, id: []const u8, failed: bool, out: *Out) void {
        const c = s.children.get(id) orelse return;
        c.running = false;
        if (c.resulted) return;
        c.resulted = true;
        const said = arena.dupe(u8, c.said.items) catch oom();
        c.said.clearRetainingCapacity();
        const summary = arena.dupe(u8, c.title orelse "") catch oom();
        s.callChild(arena, id, out);
        const trimmed = js.trim(said);
        const content = if (trimmed.len == 0) "サブエージェントが終わりました。" else pure.clip(arena, trimmed, pure.MAX_TOOL);
        out.add(arena, s.flush());
        out.add(arena, s.record(.user, &.{.{ .tool_result = .{ .content = content, .is_error = failed, .tool_use_id = id } }}, false));
        const end = if (failed) "PostToolUseFailure" else "PostToolUse";
        out.event(arena, pure.toolEvent(arena, s.info.session_id, s.info.cwd, end, "Agent", summary));
    }

    /// Its subagents at work, as its work in the background.
    pub fn background(s: *Session) void {
        var running: std.ArrayList(p.BackgroundTask) = .empty;
        for (s.children.keys(), s.children.values()) |id, c| {
            if (!c.running) continue;
            const title: []const u8 = title: {
                if (c.prompt) |prompt| {
                    var lines = std.mem.splitScalar(u8, prompt, '\n');
                    while (lines.next()) |l| {
                        // Rust's str::trim.
                        const t = js.trim(l);
                        if (t.len > 0) break :title pure.clip(s.a(), t, pure.MAX_SUMMARY);
                    }
                }
                break :title c.title orelse "サブエージェント";
            };
            running.append(s.a(), .{ .id = id, .kind = .agent, .started_at = c.started_at, .title = title }) catch oom();
        }
        s.info.background = if (running.items.len > 0) running.items else null;
    }

    /// The inputs waiting, the next one first, as the screen lists them (SessionInfo.queuedInputs): those a request
    /// asked for. The first of them begins a turn of its own unless agy is working; the rest go into the turn it begins,
    /// as they are sent while agy works. In `arena`.
    pub fn waitingOf(s: *const Session, arena: Allocator) []const p.WaitingInput {
        const input_mod = @import("../session/input.zig");
        var out: std.ArrayList(p.WaitingInput) = .empty;
        for (s.saved.queue.items, 0..) |q, i| {
            const id = q.id orelse continue;
            var files: std.ArrayList([]const u8) = .empty;
            for (q.images) |image| files.append(arena, arena.dupe(u8, input_mod.attachmentName(image.path)) catch oom()) catch oom();
            for (q.files) |f| files.append(arena, arena.dupe(u8, input_mod.attachmentName(f)) catch oom()) catch oom();
            out.append(arena, .{
                .id = arena.dupe(u8, id) catch oom(),
                .text = turns_mod.head(arena, arena.dupe(u8, js.trim(q.text)) catch oom(), input_mod.WAITING_TEXT) catch oom(),
                .files = if (files.items.len > 0) files.items else null,
                .next = i == 0 and s.turn == null,
            }) catch oom();
        }
        return out.items;
    }

    // ---- taking what was kept ----

    /// Takes what was kept of what agy said, attached to its relay again.
    pub fn takeKept(s: *Session) void {
        const r = s.saved.relay orelse return;
        s.saved.relay = null;
        if (r.config.len > 0) {
            var list: json.Array = .empty;
            list.appendSlice(s.a(), r.config) catch oom();
            s.applyConfig(.{ .array = list }, false);
        }
        s.commands = r.commands;
        if (r.context) |c| s.info.context = c;
        s.last_said = r.last_said;
        s.asking.clearRetainingCapacity();
        s.asking.appendSlice(s.gpa, r.asking) catch oom();
        s.answers.clearRetainingCapacity();
        for (r.answers) |x| s.answers.put(s.gpa, x.call, x.said) catch oom();
        if (r.writing) if (s.saved.entries.pop()) |e| {
            s.chunk_text.clearRetainingCapacity();
            for (e.blocks) |b| if (b == .text) s.chunk_text.appendSlice(s.gpa, b.text.text) catch oom();
            s.chunk = e.role;
            s.chunk_id = r.message;
        };
        s.saved.relay = .{ .name = r.name };
    }

    // ---- the file ----

    /// What is kept of it: with what a gasho-daemon attaching to its relay again needs, and, as this one ends
    /// (`exiting`), what is being written. The strings are those of the session: write it at once.
    pub fn toJson(s: *Session, arena: Allocator, exiting: bool) Value {
        const saved = &s.saved;
        var o = json.empty_object;
        const set = struct {
            fn set(ar: Allocator, v: *Value, key: []const u8, x: Value) void {
                json.put(ar, v, key, x) catch oom();
            }
        }.set;
        const yes: Value = .{ .bool = true };
        const str = pure.str;
        var relay = saved.relay;
        // What is being written goes with the entries, so that the next one goes on with it.
        var written: ?Entry = null;
        if (relay) |*r| {
            r.config = s.config;
            r.commands = s.commands;
            r.context = s.info.context;
            r.last_said = s.last_said;
            r.asking = s.asking.items;
            const answers = arena.alloc(RelayKept.Answer, s.answers.count()) catch oom();
            for (s.answers.keys(), s.answers.values(), answers) |k, v, *x| x.* = .{ .call = k, .said = v };
            r.answers = answers;
            if (s.chunk) |role| if (exiting and s.replay == null) {
                const text = arena.dupe(u8, s.chunk_text.items) catch oom();
                if (role == .assistant) r.last_said = text;
                r.writing = true;
                r.message = s.chunk_id;
                var e = s.entryNow(role, &.{.{ .text = .{ .text = text } }}, false);
                e.uuid = arena.dupe(u8, e.uuid) catch oom();
                written = e;
            };
        }
        set(arena, &o, "sessionId", str(saved.session_id));
        set(arena, &o, "cwd", str(saved.cwd));
        if (saved.name) |x| set(arena, &o, "name", str(x));
        if (saved.title) |x| set(arena, &o, "title", str(x));
        if (saved.auto_name) set(arena, &o, "autoName", yes);
        set(arena, &o, "launchedAt", .{ .int = saved.launched_at });
        set(arena, &o, "lastActivityAt", .{ .int = saved.last_activity_at });
        if (saved.launched_by) |x| set(arena, &o, "launchedBy", pure.obj(arena, .{ .cwd = x.cwd, .sessionId = x.session_id }));
        if (saved.level) |x| set(arena, &o, "level", str(x));
        if (saved.model) |x| set(arena, &o, "model", str(x));
        if (saved.profile) |x| set(arena, &o, "profile", str(x));
        if (saved.simplify) set(arena, &o, "simplify", yes);
        var entries: json.Array = .empty;
        entries.ensureTotalCapacity(arena, saved.entries.items.len + 1) catch oom();
        for (saved.entries.items) |e| entries.appendAssumeCapacity(p.toJson(arena, e) catch oom());
        if (written) |e| entries.appendAssumeCapacity(p.toJson(arena, e) catch oom());
        set(arena, &o, "entries", .{ .array = entries });
        if (!saved.cards.isEmpty()) set(arena, &o, "cards", saved.cards.toJson(arena) catch oom());
        if (saved.queue.items.len > 0) {
            var list: json.Array = .empty;
            for (saved.queue.items) |q| list.append(arena, inputToJson(arena, q)) catch oom();
            set(arena, &o, "queue", .{ .array = list });
        }
        if (saved.tools.visuals) set(arena, &o, "visuals", yes);
        if (saved.tools.steps) set(arena, &o, "steps", yes);
        if (saved.tools.table) set(arena, &o, "tables", yes);
        if (saved.tools.g2rusl) set(arena, &o, "g2rusl", yes);
        if (saved.tools.no_screen) set(arena, &o, "noScreen", yes);
        if (saved.tools.orchestration) set(arena, &o, "orchestration", yes);
        if (!saved.switched.isDefault()) set(arena, &o, "switched", kept.switchedToJson(arena, saved.switched));
        if (saved.orchestration_late) set(arena, &o, "orchestrationLate", yes);
        if (saved.plan) set(arena, &o, "plan", yes);
        if (saved.before_plan) |x| set(arena, &o, "beforePlan", str(x));
        if (saved.subtask) |x| set(arena, &o, "subtask", kept.subtaskToJson(arena, x));
        if (saved.account) |x| set(arena, &o, "account", str(x));
        if (relay) |r| set(arena, &o, "relay", relayToJson(arena, r));
        if (saved.turn or s.turn != null) set(arena, &o, "turn", yes);
        if (saved.shell_said.items.len > 0) set(arena, &o, "shellSaid", pure.obj(arena, saved.shell_said.items));
        if (saved.dropped != 0) set(arena, &o, "dropped", .{ .int = @intCast(saved.dropped) });
        if (saved.dropped_said != 0) set(arena, &o, "droppedSaid", .{ .int = @intCast(saved.dropped_said) });
        if (saved.end_cursor) |x| set(arena, &o, "endCursor", str(x));
        if (saved.end_at) |x| set(arena, &o, "endAt", .{ .int = @intCast(x) });
        return o;
    }

    // ---- memory ----

    /// Moves what is still used to a new arena, once much of the old one is not.
    pub fn compactIfGrown(s: *Session) void {
        const held = s.arena.queryCapacity();
        if (held < 4 * 1024 * 1024 or held < 3 * s.live) return;
        s.compact();
    }

    pub fn compact(s: *Session) void {
        var old = s.arena.*;
        s.arena.* = .init(s.gpa);
        const x = s.a();
        const Keys = struct {
            fn strings(ar: Allocator, list: [][]const u8) void {
                for (list) |*k| k.* = ar.dupe(u8, k.*) catch oom();
            }
        };
        const saved = &s.saved;
        inline for (@typeInfo(Saved).@"struct".field_names) |name| {
            if (comptime std.mem.eql(u8, name, "entries") or std.mem.eql(u8, name, "queue") or
                std.mem.eql(u8, name, "shell_said") or std.mem.eql(u8, name, "cards") or
                std.mem.eql(u8, name, "tools") or std.mem.eql(u8, name, "switched")) continue;
            @field(saved, name) = clone(x, @field(saved, name)) catch oom();
        }
        for (saved.entries.items) |*e| e.* = clone(x, e.*) catch oom();
        for (saved.queue.items) |*q| q.* = clone(x, q.*) catch oom();
        for (saved.shell_said.items) |*q| q.* = clone(x, q.*) catch oom();
        if (s.older) |o| for (o.items) |*e| {
            e.* = clone(x, e.*) catch oom();
        };
        if (s.replay) |r| for (r.items) |*e| {
            e.* = clone(x, e.*) catch oom();
        };
        s.info = clone(x, s.info) catch oom();
        s.chunk_id = clone(x, s.chunk_id) catch oom();
        s.last_said = clone(x, s.last_said) catch oom();
        s.resume_error = clone(x, s.resume_error) catch oom();
        Keys.strings(x, s.pending.keys());
        for (s.pending.values()) |*v| v.* = clone(x, v.*) catch oom();
        for (s.asking.items) |*k| k.* = x.dupe(u8, k.*) catch oom();
        Keys.strings(x, s.answers.keys());
        for (s.answers.values()) |*v| v.* = x.dupe(u8, v.*) catch oom();
        Keys.strings(x, s.tools.keys());
        Keys.strings(x, s.results.keys());
        s.config = clone(x, s.config) catch oom();
        s.commands = clone(x, s.commands) catch oom();
        Keys.strings(x, s.children.keys());
        for (s.children.values()) |c| {
            c.title = clone(x, c.title) catch oom();
            c.prompt = clone(x, c.prompt) catch oom();
            var said: std.ArrayList(u8) = .empty;
            said.appendSlice(x, c.said.items) catch oom();
            c.said = said;
            Keys.strings(x, c.told.keys());
            for (c.told.values()) |*v| v.* = clone(x, v.*) catch oom();
            Keys.strings(x, c.ended.keys());
        }
        Keys.strings(x, s.told.keys());
        for (s.told.values()) |*v| v.* = clone(x, v.*) catch oom();
        Keys.strings(x, s.searching.keys());
        for (s.searching.values()) |*v| v.* = clone(x, v.*) catch oom();
        old.deinit();
        s.live = s.arena.queryCapacity();
    }
};

fn effortLevel(level: ?[]const u8) ?p.EffortLevel {
    const l = level orelse return null;
    const e = std.meta.stringToEnum(p.EffortLevel, l) orelse return null;
    return if (e == .unrecognized) null else e;
}

/// Whether `e` is a level of Claude Code's.
pub fn isEffortLevel(e: []const u8) bool {
    return effortLevel(e) != null;
}

pub fn inputToJson(a: Allocator, i: AgyInput) Value {
    var o = json.empty_object;
    if (i.id) |x| pure.put(a, &o, "id", pure.str(x));
    pure.put(a, &o, "text", pure.str(i.text));
    if (i.images.len > 0) {
        var list: json.Array = .empty;
        for (i.images) |image| list.append(a, pure.obj(a, .{ .mimeType = image.mime_type, .path = image.path })) catch oom();
        pure.put(a, &o, "images", .{ .array = list });
    }
    if (i.files.len > 0) pure.put(a, &o, "files", pure.obj(a, i.files));
    if (i.shell) pure.put(a, &o, "shell", .{ .bool = true });
    if (i.simplify) |x| pure.put(a, &o, "simplify", .{ .bool = x });
    return o;
}

fn relayToJson(a: Allocator, r: RelayKept) Value {
    var o = json.empty_object;
    pure.put(a, &o, "name", pure.str(r.name));
    if (r.config.len > 0) pure.put(a, &o, "config", pure.obj(a, r.config));
    if (r.commands.len > 0) pure.put(a, &o, "commands", p.toJson(a, r.commands) catch oom());
    if (r.context) |c| pure.put(a, &o, "context", p.toJson(a, c) catch oom());
    if (r.last_said) |x| pure.put(a, &o, "lastSaid", pure.str(x));
    if (r.asking.len > 0) pure.put(a, &o, "asking", pure.obj(a, r.asking));
    if (r.answers.len > 0) {
        var answers = json.empty_object;
        for (r.answers) |x| pure.put(a, &answers, x.call, pure.str(x.said));
        pure.put(a, &o, "answers", answers);
    }
    if (r.writing) pure.put(a, &o, "writing", .{ .bool = true });
    if (r.message) |x| pure.put(a, &o, "message", pure.str(x));
    return o;
}

// ---- reading the file, as serde does: what does not read is an error of the whole list -------------------------------

pub const ReadError = error{Invalid};

fn field(o: Value, key: []const u8) ?Value {
    const v = o.get(key) orelse return null;
    return if (v == .null) null else v;
}

fn optString(o: Value, key: []const u8) ReadError!?[]const u8 {
    const v = field(o, key) orelse return null;
    return if (v == .string) v.string else error.Invalid;
}

/// With `default`: absent is false, anything but a bool does not read.
fn flag(o: Value, key: []const u8) ReadError!bool {
    const v = o.get(key) orelse return false;
    return if (v == .bool) v.bool else error.Invalid;
}

fn number(v: Value) ReadError!i64 {
    return switch (v) {
        .int => |i| i,
        else => error.Invalid,
    };
}

fn count(o: Value, key: []const u8) ReadError!?usize {
    const v = field(o, key) orelse return null;
    const n = try number(v);
    return if (n >= 0) @intCast(n) else error.Invalid;
}

/// The strings of a list (absent: none). In `a`, the strings those of `v`.
fn stringList(a: Allocator, o: Value, key: []const u8) ReadError![]const []const u8 {
    const v = o.get(key) orelse return &.{};
    if (v != .array) return error.Invalid;
    const out = a.alloc([]const u8, v.array.items.len) catch oom();
    for (v.array.items, out) |x, *y| y.* = if (x == .string) x.string else return error.Invalid;
    return out;
}

fn protocol(comptime T: type, a: Allocator, v: Value) ReadError!T {
    return p.fromJson(T, a, v) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        else => error.Invalid,
    };
}

fn inputFromJson(a: Allocator, v: Value) ReadError!AgyInput {
    if (v != .object) return error.Invalid;
    var images: std.ArrayList(AgyImage) = .empty;
    if (v.get("images")) |list| {
        if (list != .array) return error.Invalid;
        for (list.array.items) |x| images.append(a, .{
            .mime_type = (try optString(x, "mimeType")) orelse return error.Invalid,
            .path = (try optString(x, "path")) orelse return error.Invalid,
        }) catch oom();
    }
    const simplify_: ?bool = if (field(v, "simplify")) |x| (if (x == .bool) x.bool else return error.Invalid) else null;
    return .{
        .id = try optString(v, "id"),
        .text = (try optString(v, "text")) orelse return error.Invalid,
        .images = images.items,
        .files = try stringList(a, v, "files"),
        .shell = try flag(v, "shell"),
        .simplify = simplify_,
    };
}

fn relayFromJson(a: Allocator, v: Value) ReadError!RelayKept {
    if (v != .object) return error.Invalid;
    var answers: std.ArrayList(RelayKept.Answer) = .empty;
    if (v.get("answers")) |m| {
        if (m != .object) return error.Invalid;
        for (m.object.keys(), m.object.values()) |k, x| {
            answers.append(a, .{ .call = k, .said = if (x == .string) x.string else return error.Invalid }) catch oom();
        }
    }
    const config: []const Value = if (v.get("config")) |c| (if (c == .array) c.array.items else return error.Invalid) else &.{};
    return .{
        .name = (try optString(v, "name")) orelse return error.Invalid,
        .config = config,
        .commands = if (v.get("commands")) |c| try protocol([]const p.SkillInfo, a, c) else &.{},
        .context = if (field(v, "context")) |c| try protocol(p.ContextWindow, a, c) else null,
        .last_said = try optString(v, "lastSaid"),
        .asking = try stringList(a, v, "asking"),
        .answers = answers.items,
        .writing = try flag(v, "writing"),
        .message = try optString(v, "message"),
    };
}

/// Fills a session just made with what `v` keeps of it.
pub fn savedFromJson(s: *Session, v: Value) ReadError!void {
    if (v != .object) return error.Invalid;
    const a = s.a();
    // What is read points into the value: into a copy of it in the session's arena.
    const o = s.copy(v);
    const saved = &s.saved;
    saved.session_id = (try optString(o, "sessionId")) orelse return error.Invalid;
    saved.cwd = (try optString(o, "cwd")) orelse return error.Invalid;
    saved.name = try optString(o, "name");
    saved.title = try optString(o, "title");
    saved.auto_name = try flag(o, "autoName");
    saved.launched_at = try number(o.get("launchedAt") orelse return error.Invalid);
    saved.last_activity_at = if (o.get("lastActivityAt")) |x| try number(x) else 0;
    saved.launched_by = if (field(o, "launchedBy")) |x| try protocol(p.SessionParent, a, x) else null;
    saved.level = try optString(o, "level");
    saved.model = try optString(o, "model");
    saved.profile = try optString(o, "profile");
    saved.simplify = try flag(o, "simplify");
    if (o.get("entries")) |list| {
        if (list != .array) return error.Invalid;
        for (list.array.items) |x| saved.entries.append(s.gpa, try protocol(Entry, a, x)) catch oom();
    }
    if (o.get("cards")) |c| {
        saved.cards = cards_of.Cards.fromJson(s.gpa, c) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Invalid => return error.Invalid,
        };
    }
    if (o.get("queue")) |list| {
        if (list != .array) return error.Invalid;
        for (list.array.items) |x| saved.queue.append(s.gpa, try inputFromJson(a, x)) catch oom();
    }
    saved.tools = .{
        .visuals = try flag(o, "visuals"),
        .steps = try flag(o, "steps"),
        .table = try flag(o, "tables"),
        .g2rusl = try flag(o, "g2rusl"),
        .no_screen = try flag(o, "noScreen"),
        .orchestration = try flag(o, "orchestration"),
    };
    if (o.get("switched")) |x| saved.switched = kept.switchedFromJson(x);
    saved.orchestration_late = try flag(o, "orchestrationLate");
    saved.plan = try flag(o, "plan");
    saved.before_plan = try optString(o, "beforePlan");
    if (field(o, "subtask")) |x| saved.subtask = kept.subtaskFromJson(x) orelse return error.Invalid;
    saved.account = try optString(o, "account");
    if (field(o, "relay")) |x| saved.relay = try relayFromJson(a, x);
    saved.turn = try flag(o, "turn");
    for (try stringList(a, o, "shellSaid")) |x| saved.shell_said.append(s.gpa, x) catch oom();
    saved.dropped = (try count(o, "dropped")) orelse 0;
    saved.dropped_said = (try count(o, "droppedSaid")) orelse 0;
    saved.end_cursor = try optString(o, "endCursor");
    saved.end_at = try count(o, "endAt");
}
