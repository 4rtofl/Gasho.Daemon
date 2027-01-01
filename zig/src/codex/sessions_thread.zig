// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The state of the Codex sessions (codex_sessions.rs's Thread, Server, Agent and Inner) and the parts of it that ask
//! nothing of the app-server. The strings of a thread are `gpa`'s; what is handed out is copied into a caller's arena.

const std = @import("std");
const isWhitespace = @import("../system/automations.zig").isWhitespace;
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const clone = @import("../base/clone.zig").clone;
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const int = @import("../proto/int.zig");
const map = @import("map.zig");
const rpc_mod = @import("rpc.zig");
const tokens = @import("tokens.zig");
const kept = @import("sessions_kept.zig");
const cards_of = @import("../visual/cards.zig");
const mcp = @import("../visual/mcp.zig");
const orchestration = @import("../system/orchestration.zig");
const dialogs = @import("../session/dialogs.zig");
const transcript = @import("../session/transcript_background.zig");

const Value = json.Value;
const Rpc = rpc_mod.Rpc;
const Entry = p.TranscriptEntry;

pub const RETRY_MIN: u64 = 1000;
pub const RETRY_MAX: u64 = 30_000;

pub fn oom() noreturn {
    @panic("oom");
}

pub fn dupe(gpa: Allocator, s: []const u8) []u8 {
    return gpa.dupe(u8, s) catch oom();
}

/// `field` takes a copy of `v` (which may be what it has).
pub fn setStr(gpa: Allocator, field: *?[]u8, v: ?[]const u8) void {
    const new = if (v) |x| dupe(gpa, x) else null;
    if (field.*) |old| gpa.free(old);
    field.* = new;
}

// ---- sets and maps with owned keys ----------------------------------------------------------------------------------

pub const Set = std.array_hash_map.String(void);

/// Whether it is new to the set.
pub fn setAdd(gpa: Allocator, set: *Set, key: []const u8) bool {
    if (set.contains(key)) return false;
    const owned = dupe(gpa, key);
    set.put(gpa, owned, {}) catch oom();
    return true;
}

pub fn setRemove(gpa: Allocator, set: *Set, key: []const u8) bool {
    if (set.fetchOrderedRemove(key)) |kv| {
        gpa.free(kv.key);
        return true;
    }
    return false;
}

pub fn setClear(gpa: Allocator, set: *Set) void {
    for (set.keys()) |k| gpa.free(k);
    set.clearRetainingCapacity();
}

pub fn setDeinit(gpa: Allocator, set: *Set) void {
    setClear(gpa, set);
    set.deinit(gpa);
}

// ---- waiting for something that one task does for all (Rust's shared futures) ----------------------------------------

/// What is done once for all that wait for it: an opening, a reading, a listing, a stopping.
pub const Gate = struct {
    gpa: Allocator,
    refs: std.atomic.Value(u32) = .init(1),
    done: Io.Event = .unset,
    arena: std.heap.ArenaAllocator,
    /// Why it failed, in `arena`.
    err: ?[]const u8 = null,
    rpc: ?*Rpc = null,
    /// The threads listed, in `arena`.
    list: ?[]const Value = null,

    pub fn create(gpa: Allocator) *Gate {
        const g = gpa.create(Gate) catch oom();
        g.* = .{ .gpa = gpa, .arena = .init(gpa) };
        return g;
    }

    pub fn ref(g: *Gate) *Gate {
        _ = g.refs.fetchAdd(1, .seq_cst);
        return g;
    }

    pub fn release(g: *Gate) void {
        if (g.refs.fetchSub(1, .seq_cst) != 1) return;
        if (g.rpc) |r| r.unref();
        g.arena.deinit();
        g.gpa.destroy(g);
    }

    pub fn fail(g: *Gate, why: []const u8) void {
        g.err = g.arena.allocator().dupe(u8, why) catch oom();
    }
};

// ---- the inputs waiting ---------------------------------------------------------------------------------------------

/// An input waiting for a thread, as codex-threads.json saves it (CodexInput): its text, the images Codex is to see
/// with it (their paths on this machine, sent as localImage), and what to switch first.
pub const Input = struct {
    /// The request that asked for it (session.input): what session.cancelInput takes. Null for one from the control
    /// socket that names none, and for one an older version saved.
    id: ?[]const u8 = null,
    text: []const u8 = "",
    images: []const []const u8 = &.{},
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    /// When sending it began (ms), saved before turn/start: only such an input may have been taken by Codex.
    typing_at: ?i64 = null,
    /// Codex may have taken it without Gasho knowing (see `typing_at`): the thread's turns tell.
    recheck: bool = false,
    /// Typed in Gasho's screen: a text that starts with "!" runs in the shell.
    shell: bool = false,
    simplify: ?bool = null,
    fast: ?bool = null,
    plan: ?bool = null,
    goal: bool = false,
    orchestration: ?bool = null,
};

pub const Queued = struct {
    arena: std.heap.ArenaAllocator,
    v: Input,

    pub fn create(gpa: Allocator, v: Input) *Queued {
        const q = gpa.create(Queued) catch oom();
        q.* = .{ .arena = .init(gpa), .v = undefined };
        q.v = clone(q.arena.allocator(), v) catch oom();
        return q;
    }

    pub fn destroy(q: *Queued, gpa: Allocator) void {
        q.arena.deinit();
        gpa.destroy(q);
    }
};

// ---- the things of a thread -----------------------------------------------------------------------------------------

/// A tool under way, as its start was told; a command's input, to list it once it runs in the background.
pub const Called = struct {
    tool: []u8,
    summary: []u8,
    command: ?[]u8,
    at: i64,

    pub fn destroy(c: *Called, gpa: Allocator) void {
        gpa.free(c.tool);
        gpa.free(c.summary);
        if (c.command) |x| gpa.free(x);
        gpa.destroy(c);
    }
};

pub const Calls = std.array_hash_map.String(*Called);

pub fn callsClear(gpa: Allocator, calls: *Calls) void {
    for (calls.keys(), calls.values()) |k, v| {
        gpa.free(k);
        v.destroy(gpa);
    }
    calls.clearRetainingCapacity();
}

pub fn callsDeinit(gpa: Allocator, calls: *Calls) void {
    callsClear(gpa, calls);
    calls.deinit(gpa);
}

fn callsRemove(gpa: Allocator, calls: *Calls, key: []const u8) ?*Called {
    const kv = calls.fetchOrderedRemove(key) orelse return null;
    gpa.free(kv.key);
    return kv.value;
}

/// Work running in the background; its strings are gpa's.
pub const Task = p.BackgroundTask;
pub const Tasks = std.array_hash_map.String(*Task);

fn taskDestroy(gpa: Allocator, t: *Task) void {
    if (t.command) |c| gpa.free(c);
    gpa.free(t.id);
    gpa.free(t.title);
    gpa.destroy(t);
}

pub fn taskPut(gpa: Allocator, tasks: *Tasks, id: []const u8, task: Task) void {
    const t = gpa.create(Task) catch oom();
    t.* = .{
        .command = if (task.command) |c| dupe(gpa, c) else null,
        .id = dupe(gpa, task.id),
        .kind = task.kind,
        .started_at = task.started_at,
        .title = dupe(gpa, task.title),
    };
    if (tasks.getPtr(id)) |slot| {
        taskDestroy(gpa, slot.*);
        slot.* = t;
    } else {
        tasks.put(gpa, dupe(gpa, id), t) catch oom();
    }
}

pub fn taskRemove(gpa: Allocator, tasks: *Tasks, id: []const u8) void {
    const kv = tasks.fetchOrderedRemove(id) orelse return;
    gpa.free(kv.key);
    taskDestroy(gpa, kv.value);
}

pub fn tasksClear(gpa: Allocator, tasks: *Tasks) void {
    for (tasks.keys(), tasks.values()) |k, v| {
        gpa.free(k);
        taskDestroy(gpa, v);
    }
    tasks.clearRetainingCapacity();
}

/// An approval or a question waiting for an answer.
pub const Pending = struct {
    arena: std.heap.ArenaAllocator,
    req: map.CodexRequest,

    pub fn destroy(x: *Pending, gpa: Allocator) void {
        x.arena.deinit();
        gpa.destroy(x);
    }
};

/// A command or a file change under way.
pub const Item = struct {
    arena: std.heap.ArenaAllocator,
    value: Value,
};

/// A conversation read, and the ids of its entries.
pub const Known = struct {
    arena: std.heap.ArenaAllocator,
    entries: std.ArrayList(Entry) = .empty,
    ids: std.array_hash_map.String(void) = .empty,

    pub fn create(gpa: Allocator, entries: []const Entry) *Known {
        const k = gpa.create(Known) catch oom();
        k.* = .{ .arena = .init(gpa) };
        const a = k.arena.allocator();
        for (entries) |e| k.append(a, e);
        return k;
    }

    pub fn append(k: *Known, a: Allocator, e: Entry) void {
        const copy = clone(a, e) catch oom();
        k.entries.append(a, copy) catch oom();
        k.ids.put(a, copy.uuid, {}) catch oom();
    }

    pub fn destroy(k: *Known, gpa: Allocator) void {
        k.arena.deinit();
        gpa.destroy(k);
    }
};

/// What came in while the conversation was read.
pub const Buffered = struct {
    arena: std.heap.ArenaAllocator,
    list: std.ArrayList(Entry) = .empty,
};

/// The order in which what is appended is sent; it outlives a thread forgotten while one appends.
pub const OrderBox = struct {
    refs: std.atomic.Value(u32) = .init(1),
    order: cards_of.Order = .{},

    pub fn create(gpa: Allocator) *OrderBox {
        const b = gpa.create(OrderBox) catch oom();
        b.* = .{};
        return b;
    }

    pub fn ref(b: *OrderBox) *OrderBox {
        _ = b.refs.fetchAdd(1, .seq_cst);
        return b;
    }

    pub fn release(b: *OrderBox, gpa: Allocator) void {
        if (b.refs.fetchSub(1, .seq_cst) == 1) gpa.destroy(b);
    }
};

/// What is known of a folder: its repository, the repositories inside it, its worktree and branch.
pub const Folder = struct {
    github: ?p.GitHubRepo = null,
    repos: ?[]const p.SessionRepo = null,
    worktree: ?p.SessionWorktree = null,
    git_branch: ?[]const u8 = null,
};

/// What the hooks of a tool's start or end say: the hook, its summary, the tool (in the caller's arena).
pub const Told = struct {
    event: []const u8,
    summary: ?[]const u8 = null,
    tool: ?[]const u8 = null,
};

/// What a turn's end or an item gave: entries for the browsers, and events for the Gasho server. All in one arena.
pub const Said = struct {
    appended: []const Entry = &.{},
    events: std.ArrayList(Told) = .empty,
    /// The commands the agent began to run.
    commands: std.ArrayList([]const u8) = .empty,
    /// The turn ended as completed: what the agent said last, to title it.
    ended: ?[]const u8 = null,
};

pub const Thread = struct {
    /// Tells this thread from one added later under the same id.
    serial: u64,
    id: []u8,
    cwd: []u8,
    /// Its name, which is its title too.
    name: ?[]u8 = null,
    started_at: ?i64,
    last_activity_at: ?i64,
    status: p.SessionStatus = .unknown,
    launched_by: ?p.SessionParent = null,
    profile: ?p.SessionProfile = null,
    simplify: ?bool = null,
    fast: ?bool = null,
    plan: ?bool = null,
    model: ?[]u8 = null,
    agent_effort: ?[]u8 = null,
    context: ?p.ContextWindow = null,
    folder_arena: std.heap.ArenaAllocator,
    folder: Folder = .{},
    launched_at: i64,
    /// The account of Codex it runs with: it is a thread of that account's app-server.
    account: []u8,
    /// None for a thread kept by a gasho-daemon that did not count its tokens, until Codex reports them.
    usage: ?tokens.ThreadUsage = null,
    /// Inputs waiting for the thread to become idle, the next one first.
    queue: std.ArrayList(*Queued) = .empty,
    sending: bool = false,
    /// Started without a name: it is named after its first message, as Codex names no thread itself.
    auto_name: bool = false,
    /// The tools of Gasho's MCP server it was started with.
    tools: mcp.Tools = .{},
    /// How the person has switched its orchestration tools, while it has them (`tools`).
    orchestration: orchestration.Switched = .{},
    /// It is a subtask that another session gave: what it is kept to, given again as its tools are.
    subtask: ?orchestration.Subtask = null,
    /// How far it goes without asking the person, as Codex last told.
    access: orchestration.Access = .read,
    /// Codex keeps a conversation for it (it has had a message).
    materialized: bool = false,
    /// Hibernated (when, in ms).
    hibernated: ?i64 = null,
    /// Leaving the thread to hibernate it, not answered yet.
    leaving: bool = false,
    /// Being loaded again after it hibernated.
    waking: bool = false,
    /// Why it could not be loaded again after it hibernated.
    resume_error: ?[]u8 = null,
    /// The turn going on, and the last one that ended.
    turn_id: ?[]u8 = null,
    last_turn_ended: ?[]u8 = null,
    /// The last turn stopped at a usage limit.
    spent: bool = false,
    /// How many turns have started.
    turns_started: u64 = 0,
    /// The input that started the turn going on.
    sent_text: ?[]u8 = null,
    said: ?[]u8 = null,
    pending: std.array_hash_map.String(*Pending) = .empty,
    /// The requests already notified.
    notified: Set = .empty,
    /// Commands and file changes under way.
    items: std.array_hash_map.String(*Item) = .empty,
    /// The tools of this turn under way, by their item's id, in the order they started.
    calls: Calls = .empty,
    /// What runs in the background.
    background: Tasks = .empty,
    /// It was working when the connection ended, or when the gasho-daemon before did.
    was_active: bool = false,
    /// The entries of this turn that the browsers were told, by uuid.
    told: Set = .empty,
    /// Loading it failed: which timer tries it again, and how long the next wait is.
    resume_timer: ?u64 = null,
    resume_retry_ms: u64 = RETRY_MIN,
    transcript: ?*Known = null,
    /// The G2RUSL texts the thread passed through g2_check.
    cards: cards_of.Cards = .{},
    order: *OrderBox,
    loading: ?*Gate = null,
    buffered: Buffered,

    pub fn create(gpa: Allocator, serial: u64, id: []const u8, cwd: []const u8, at: i64, account: []const u8) *Thread {
        const t = gpa.create(Thread) catch oom();
        t.* = .{
            .serial = serial,
            .id = dupe(gpa, id),
            .cwd = dupe(gpa, cwd),
            .started_at = at,
            .last_activity_at = at,
            .folder_arena = .init(gpa),
            .launched_at = at,
            .account = dupe(gpa, account),
            .order = OrderBox.create(gpa),
            .buffered = .{ .arena = .init(gpa) },
        };
        return t;
    }

    pub fn destroy(t: *Thread, gpa: Allocator) void {
        gpa.free(t.id);
        gpa.free(t.cwd);
        gpa.free(t.account);
        for ([_]?[]u8{ t.name, t.model, t.agent_effort, t.resume_error, t.turn_id, t.last_turn_ended, t.sent_text, t.said }) |s| {
            if (s) |x| gpa.free(x);
        }
        if (t.launched_by) |l| {
            gpa.free(l.cwd);
            gpa.free(l.session_id);
        }
        t.folder_arena.deinit();
        if (t.usage) |*u| u.deinit(gpa);
        for (t.queue.items) |q| q.destroy(gpa);
        t.queue.deinit(gpa);
        if (t.subtask) |s| if (s.base) |b| gpa.free(b);
        t.pendingClear(gpa);
        t.pending.deinit(gpa);
        setDeinit(gpa, &t.notified);
        t.itemsClear(gpa);
        t.items.deinit(gpa);
        callsDeinit(gpa, &t.calls);
        tasksClear(gpa, &t.background);
        t.background.deinit(gpa);
        setDeinit(gpa, &t.told);
        if (t.transcript) |k| k.destroy(gpa);
        t.cards.deinit(gpa);
        t.order.release(gpa);
        if (t.loading) |g| g.release();
        t.buffered.arena.deinit();
        gpa.destroy(t);
    }

    pub fn pendingClear(t: *Thread, gpa: Allocator) void {
        for (t.pending.keys(), t.pending.values()) |k, v| {
            gpa.free(k);
            v.destroy(gpa);
        }
        t.pending.clearRetainingCapacity();
    }

    pub fn pendingRemove(t: *Thread, gpa: Allocator, key: []const u8) bool {
        const kv = t.pending.fetchOrderedRemove(key) orelse return false;
        gpa.free(kv.key);
        kv.value.destroy(gpa);
        return true;
    }

    pub fn itemsClear(t: *Thread, gpa: Allocator) void {
        for (t.items.keys(), t.items.values()) |k, v| {
            gpa.free(k);
            v.arena.deinit();
            gpa.destroy(v);
        }
        t.items.clearRetainingCapacity();
    }

    pub fn itemPut(t: *Thread, gpa: Allocator, id: []const u8, value: Value) void {
        const item = gpa.create(Item) catch oom();
        item.* = .{ .arena = .init(gpa), .value = .null };
        item.value = clone(item.arena.allocator(), value) catch oom();
        if (t.items.getPtr(id)) |slot| {
            slot.*.arena.deinit();
            gpa.destroy(slot.*);
            slot.* = item;
        } else {
            t.items.put(gpa, dupe(gpa, id), item) catch oom();
        }
    }

    pub fn itemRemove(t: *Thread, gpa: Allocator, id: []const u8) void {
        const kv = t.items.fetchOrderedRemove(id) orelse return;
        gpa.free(kv.key);
        kv.value.arena.deinit();
        gpa.destroy(kv.value);
    }

    pub fn setName(t: *Thread, gpa: Allocator, name: ?[]const u8) void {
        setStr(gpa, &t.name, name);
    }

    pub fn setLaunchedBy(t: *Thread, gpa: Allocator, parent: ?p.SessionParent) void {
        const new: ?p.SessionParent = if (parent) |x| .{ .cwd = dupe(gpa, x.cwd), .session_id = dupe(gpa, x.session_id) } else null;
        if (t.launched_by) |old| {
            gpa.free(old.cwd);
            gpa.free(old.session_id);
        }
        t.launched_by = new;
    }

    pub fn setSubtask(t: *Thread, gpa: Allocator, subtask: ?orchestration.Subtask) void {
        var new = subtask;
        if (new) |*s| {
            if (s.base) |b| s.base = dupe(gpa, b);
        }
        if (t.subtask) |old| if (old.base) |b| gpa.free(b);
        t.subtask = new;
    }

    pub fn setQueue(t: *Thread, gpa: Allocator, inputs: []const Input) void {
        for (t.queue.items) |q| q.destroy(gpa);
        t.queue.clearRetainingCapacity();
        for (inputs) |i| t.queue.append(gpa, Queued.create(gpa, i)) catch oom();
    }

    pub fn popFront(t: *Thread, gpa: Allocator) void {
        if (t.queue.items.len > 0) t.queue.orderedRemove(0).destroy(gpa);
    }

    pub fn front(t: *Thread) ?*Queued {
        return if (t.queue.items.len > 0) t.queue.items[0] else null;
    }

    pub fn active(t: *const Thread) bool {
        return t.status == .busy or t.status == .waiting;
    }

    /// Whether the connection has anything to do for it: a hibernated thread needs one only to come back.
    pub fn needsConnection(t: *const Thread) bool {
        return t.hibernated == null or t.waking or t.queue.items.len > 0;
    }

    /// Whether it has been left alone long enough, with nothing under way, to be hibernated.
    pub fn mayHibernate(t: *const Thread, now: i64, after_ms: i64) bool {
        if (t.hibernated != null or !t.materialized or t.status != .idle) return false;
        if (t.queue.items.len > 0 or t.sending or t.turn_id != null) return false;
        if (t.pending.count() > 0 or t.items.count() > 0) return false;
        const last = @max(t.last_activity_at orelse 0, t.launched_at);
        return now - last >= after_ms;
    }

    /// Names a thread started without a name after its first message that says something; returns the name to tell
    /// Codex (in `arena`).
    pub fn nameAfter(t: *Thread, gpa: Allocator, arena: Allocator, text: []const u8) ?[]const u8 {
        if (!t.auto_name) return null;
        if (t.name) |n| if (n.len > 0) {
            t.auto_name = false;
            return null;
        };
        const line = nameLine(text) orelse return null;
        const name = (dialogs.titleName(arena, line) catch oom()) orelse return null;
        t.auto_name = false;
        t.setName(gpa, name);
        return name;
    }

    /// Adds entries to the conversation read; returns those new to it, for the browsers (the entries given, in
    /// `arena`).
    pub fn addEntries(t: *Thread, gpa: Allocator, arena: Allocator, entries: []const Entry) []const Entry {
        if (entries.len == 0) return entries;
        if (t.loading != null) {
            const a = t.buffered.arena.allocator();
            for (entries) |e| t.buffered.list.append(a, clone(a, e) catch oom()) catch oom();
        }
        var added: std.ArrayList(Entry) = .empty;
        for (entries) |e| {
            const known = if (t.transcript) |k| k.ids.contains(e.uuid) else t.told.contains(e.uuid);
            if (!known) added.append(arena, e) catch oom();
        }
        for (added.items) |e| _ = setAdd(gpa, &t.told, e.uuid);
        if (t.transcript) |k| {
            const a = k.arena.allocator();
            for (added.items) |e| k.append(a, e);
        }
        return added.items;
    }

    /// Whether its orchestration tools answer; null without them.
    pub fn orchestrationOn(t: *const Thread) ?bool {
        return if (t.tools.orchestration) !t.orchestration.off else null;
    }

    /// Whether it runs with Fast and in Plan, where `settings` (the answer to thread/start or thread/resume, or
    /// thread/settings/updated's) says so.
    pub fn noteSwitches(t: *Thread, settings: Value) void {
        if (settings.get("serviceTier")) |tier| {
            t.fast = if (tier == .string and std.mem.eql(u8, tier.string, map.FAST_TIER)) true else null;
        }
        if (settings.get("collaborationMode")) |m| {
            if (Value.asString(m.get("mode"))) |mode| t.plan = if (std.mem.eql(u8, mode, "plan")) true else null;
        }
    }

    /// What thread/start and thread/resume say of the thread (`r`: their answer).
    pub fn applyThread(t: *Thread, gpa: Allocator, thread: Value, r: Value) void {
        if (strAt(thread, "cwd")) |cwd| {
            const new = dupe(gpa, cwd);
            gpa.free(t.cwd);
            t.cwd = new;
        }
        if (strAt(thread, "name")) |name| if (name.len > 0) t.setName(gpa, name);
        if (strAt(thread, "preview")) |x| if (x.len > 0) {
            t.materialized = true;
        };
        if (Value.asFloat(thread.get("createdAt"))) |at| t.started_at = int.fromF64(at * 1000.0);
        if (Value.asFloat(thread.get("updatedAt"))) |a| if (int.fromF64(a * 1000.0)) |at| {
            t.last_activity_at = @max(t.last_activity_at orelse 0, at);
        };
        if (strAt(r, "model")) |m| if (m.len > 0) setStr(gpa, &t.model, m);
        if (strAt(r, "reasoningEffort")) |e| if (e.len > 0) setStr(gpa, &t.agent_effort, e);
        t.noteSwitches(r);
        t.access = kept.accessOfCodex(r);
        t.status = map.sessionStatusOf(thread.get("status"));
    }
};

pub fn strAt(v: Value, key: []const u8) ?[]const u8 {
    return Value.asString(v.get(key));
}

// ---- the subagents ----------------------------------------------------------------------------------------------------

/// A subagent that a thread started: Codex runs it as a thread of its own.
pub const Agent = struct {
    parent: []u8,
    title: []u8,
    at: i64,
    /// The turn it works in.
    turn: ?[]u8 = null,
    calls: Calls = .empty,

    pub fn task(a: *const Agent, id: []const u8) Task {
        return .{ .id = id, .kind = .agent, .started_at = a.at, .title = a.title };
    }

    pub fn destroy(a: *Agent, gpa: Allocator) void {
        gpa.free(a.parent);
        gpa.free(a.title);
        if (a.turn) |t| gpa.free(t);
        callsDeinit(gpa, &a.calls);
        gpa.destroy(a);
    }
};

// ---- the app-servers ----------------------------------------------------------------------------------------------------

/// The plan's usage limits as Codex last told them; the plan is gpa's.
pub const Limits = p.CodexLimits;

/// The app-server of an account, and the connection to it.
pub const Server = struct {
    rpc: ?*Rpc = null,
    opening: ?*Gate = null,
    retry_timer: bool = false,
    retry_ms: u64 = RETRY_MIN,
    /// The app-server was started by gasho-daemon.
    started_here: bool = false,
    /// Stopping the app-server: it is started again only after that.
    stopping: ?*Gate = null,
    limits: ?Limits = null,
    /// The number of this connection.
    connection: u64 = 0,
    /// account/rateLimits/updated told the limits on this connection.
    limits_updated: bool = false,
    /// Since when no thread has run with its account.
    unused_since: ?i64 = null,

    /// `limits` takes a copy of `new`.
    pub fn setLimits(s: *Server, gpa: Allocator, new: ?Limits) void {
        var copy = new;
        if (copy) |*c| {
            if (c.plan) |plan| c.plan = dupe(gpa, plan);
        }
        if (s.limits) |old| if (old.plan) |plan| gpa.free(plan);
        s.limits = copy;
    }

    pub fn destroy(s: *Server, gpa: Allocator) void {
        s.setLimits(gpa, null);
        if (s.rpc) |r| {
            r.close();
            r.unref();
        }
        if (s.opening) |g| g.release();
        if (s.stopping) |g| g.release();
        gpa.destroy(s);
    }
};

/// The past threads of a folder as they were last read.
pub const Listed = struct {
    arena: std.heap.ArenaAllocator,
    threads: []const Value = &.{},

    pub fn destroy(l: *Listed, gpa: Allocator) void {
        l.arena.deinit();
        gpa.destroy(l);
    }
};

pub const Models = struct {
    arena: std.heap.ArenaAllocator,
    list: []const p.AgentModel,

    pub fn destroy(m: *Models, gpa: Allocator) void {
        m.arena.deinit();
        gpa.destroy(m);
    }
};

pub const Inner = struct {
    threads: std.array_hash_map.String(*Thread) = .empty,
    /// The subagents of the threads, by their own thread's id.
    agents: std.array_hash_map.String(*Agent) = .empty,
    /// The app-servers, by the account they run with.
    servers: std.array_hash_map.String(*Server) = .empty,
    serial: u64 = 0,
    /// The models Codex offers (model/list), once read; none when it offers none.
    models: ?*Models = null,
    /// Launches, forks and openings again under way, which need the connection.
    holds: usize = 0,
    /// By "0|folder" (the folder alone) or "1|folder" (with those inside it).
    listed: std.array_hash_map.String(*Listed) = .empty,
    listing: std.array_hash_map.String(*Gate) = .empty,
    /// When starting or reaching the app-server for a folder's past threads last failed.
    list_failed_at: ?i64 = null,
    /// Counts the connections opened.
    connection: u64 = 0,
    /// The threads whose turn was under way when the app-server of their account was left.
    switched: Set = .empty,
    /// Counts the timers that load a thread again.
    timers: u64 = 0,

    pub fn deinit(in: *Inner, gpa: Allocator) void {
        for (in.threads.values()) |t| t.destroy(gpa);
        in.threads.deinit(gpa);
        for (in.agents.keys(), in.agents.values()) |k, a| {
            gpa.free(k);
            a.destroy(gpa);
        }
        in.agents.deinit(gpa);
        for (in.servers.keys(), in.servers.values()) |k, s| {
            gpa.free(k);
            s.destroy(gpa);
        }
        in.servers.deinit(gpa);
        if (in.models) |m| m.destroy(gpa);
        for (in.listed.keys(), in.listed.values()) |k, l| {
            gpa.free(k);
            l.destroy(gpa);
        }
        in.listed.deinit(gpa);
        for (in.listing.keys(), in.listing.values()) |k, g| {
            gpa.free(k);
            g.release();
        }
        in.listing.deinit(gpa);
        setDeinit(gpa, &in.switched);
    }

    pub fn thread(in: *Inner, id: []const u8, serial: u64) ?*Thread {
        const t = in.threads.get(id) orelse return null;
        return if (t.serial == serial) t else null;
    }

    pub fn server(in: *Inner, gpa: Allocator, account: []const u8) *Server {
        if (in.servers.get(account)) |s| return s;
        const s = gpa.create(Server) catch oom();
        s.* = .{};
        in.servers.put(gpa, dupe(gpa, account), s) catch oom();
        return s;
    }

    /// The connection to the app-server of `account`, open or not.
    pub fn rpcOf(in: *Inner, account: []const u8) ?*Rpc {
        const s = in.servers.get(account) orelse return null;
        return s.rpc;
    }

    /// Whether `rpc` is the connection to an app-server still (not one left since).
    pub fn rpcIs(in: *Inner, rpc: *Rpc) bool {
        for (in.servers.values()) |s| {
            if (s.rpc == rpc) return true;
        }
        return false;
    }

    /// Whether a thread runs with `account`, or needs its app-server.
    pub fn uses(in: *Inner, account: []const u8) bool {
        for (in.threads.values()) |t| {
            if (std.mem.eql(u8, t.account, account)) return true;
        }
        return false;
    }

    pub fn removeAgentsOf(in: *Inner, gpa: Allocator, parent: []const u8) void {
        var i: usize = 0;
        while (i < in.agents.count()) {
            const a = in.agents.values()[i];
            if (std.mem.eql(u8, a.parent, parent)) {
                const key = in.agents.keys()[i];
                in.agents.orderedRemoveAt(i);
                gpa.free(key);
                a.destroy(gpa);
            } else i += 1;
        }
    }
};

/// Adds a thread (in place of one with the same id).
pub fn add(
    in: *Inner,
    gpa: Allocator,
    id: []const u8,
    cwd: []const u8,
    name: ?[]const u8,
    launched_at: ?i64,
    account: []const u8,
) *Thread {
    const at = launched_at orelse util.nowMs();
    in.serial += 1;
    const t = Thread.create(gpa, in.serial, id, cwd, at, account);
    t.setName(gpa, name);
    if (in.threads.getIndex(id)) |i| {
        const old = in.threads.values()[i];
        in.threads.keys()[i] = t.id;
        in.threads.values()[i] = t;
        old.destroy(gpa);
    } else {
        in.threads.put(gpa, t.id, t) catch oom();
    }
    return t;
}

pub fn removeThread(in: *Inner, gpa: Allocator, id: []const u8) void {
    const kv = in.threads.fetchOrderedRemove(id) orelse return;
    kv.value.destroy(gpa);
}

// ---- tools of a turn ----------------------------------------------------------------------------------------------------

/// A tool of the agent's: a command typed after "!" is none.
pub fn agentTool(arena: Allocator, item: Value) ?map.ToolCall {
    const call = (map.toolOf(arena, item) catch oom()) orelse return null;
    if (strAt(item, "source")) |s| if (std.mem.eql(u8, s, "userShell")) return null;
    return call;
}

/// The command an agent's commandExecution runs, as the agent wrote it (in `arena`).
pub fn commandOf(arena: Allocator, item: Value) ?[]const u8 {
    const kind = strAt(item, "type") orelse return null;
    if (!std.mem.eql(u8, kind, "commandExecution")) return null;
    if (strAt(item, "source")) |s| if (std.mem.eql(u8, s, "userShell")) return null;
    const command = strAt(item, "command") orelse return null;
    const unwrapped = map.unwrapped(arena, command) catch oom();
    return unwrapped orelse (arena.dupe(u8, command) catch oom());
}

/// A tool's start, told as Claude Code's PreToolUse; the tool is kept for its end.
pub fn toolStarted(gpa: Allocator, arena: Allocator, calls: *Calls, item: Value) ?Told {
    const call = agentTool(arena, item) orelse return null;
    const summary = call.hookSummary(arena) catch oom();
    var command: ?[]const u8 = null;
    if (call.input == .object) {
        if (strAt(item, "type")) |t| if (std.mem.eql(u8, t, "commandExecution")) {
            command = transcript.firstCommand(arena, call.input) catch oom();
        };
    }
    const id = map.textOf(arena, item.get("id")) catch oom();
    const c = gpa.create(Called) catch oom();
    c.* = .{
        .tool = dupe(gpa, call.name),
        .summary = dupe(gpa, summary),
        .command = if (command) |x| dupe(gpa, x) else null,
        .at = util.nowMs(),
    };
    if (calls.getPtr(id)) |slot| {
        slot.*.destroy(gpa);
        slot.* = c;
    } else calls.put(gpa, dupe(gpa, id), c) catch oom();
    return .{ .event = "PreToolUse", .summary = summary, .tool = arena.dupe(u8, call.name) catch oom() };
}

/// A tool's end, told as its start was: PostToolUse, or PostToolUseFailure when it failed.
pub fn toolEnded(gpa: Allocator, arena: Allocator, calls: *Calls, item: Value, in_turn: bool) ?Told {
    const call = agentTool(arena, item) orelse return null;
    const id = map.textOf(arena, item.get("id")) catch oom();
    var tool: []const u8 = undefined;
    var summary: []const u8 = undefined;
    if (callsRemove(gpa, calls, id)) |c| {
        defer c.destroy(gpa);
        tool = arena.dupe(u8, c.tool) catch oom();
        summary = arena.dupe(u8, c.summary) catch oom();
    } else if (in_turn) {
        tool = arena.dupe(u8, call.name) catch oom();
        summary = call.hookSummary(arena) catch oom();
    } else return null;
    const failed = map.toolFailed(arena, item) catch oom();
    return .{ .event = if (failed) "PostToolUseFailure" else "PostToolUse", .summary = summary, .tool = tool };
}

pub const Spawned = struct { id: []const u8, agent: *Agent };

/// The subagents a call started (in `arena`; the agents are gpa's).
pub fn spawned(gpa: Allocator, arena: Allocator, item: Value, parent: []const u8) []const Spawned {
    const kind = strAt(item, "type") orelse return &.{};
    const tool = strAt(item, "tool") orelse return &.{};
    if (!std.mem.eql(u8, kind, "collabAgentToolCall") or !std.mem.eql(u8, tool, "spawnAgent")) return &.{};
    const title = (transcript.firstLine(arena, item.get("prompt"), transcript.MAX_TASK_TITLE) catch oom()) orelse "Agent";
    const ids = map.agentsOf(arena, item) catch oom();
    const out = arena.alloc(Spawned, ids.len) catch oom();
    for (ids, out) |id, *o| {
        const a = gpa.create(Agent) catch oom();
        a.* = .{ .parent = dupe(gpa, parent), .title = dupe(gpa, title), .at = util.nowMs() };
        o.* = .{ .id = arena.dupe(u8, id) catch oom(), .agent = a };
    }
    return out;
}

/// What a turn's end adds: the mark of an interrupted turn or the error of a failed one, and its Stop.
pub fn onTurnEnd(gpa: Allocator, arena: Allocator, t: *Thread, turn: Value) Said {
    const id = strAt(turn, "id");
    if (t.turn_id) |cur| {
        if (id != null and std.mem.eql(u8, cur, id.?)) {
            gpa.free(cur);
            t.turn_id = null;
        }
    }
    setStr(gpa, &t.last_turn_ended, id);
    t.itemsClear(gpa);
    setClear(gpa, &t.notified);
    for (t.calls.keys(), t.calls.values()) |item_id, c| {
        if (c.command) |command| {
            const title = (transcript.firstLine(arena, .{ .string = command }, transcript.MAX_TASK_TITLE) catch oom()) orelse "";
            taskPut(gpa, &t.background, item_id, .{
                .command = command,
                .id = item_id,
                .kind = .shell,
                .started_at = c.at,
                .title = title,
            });
        }
    }
    callsClear(gpa, &t.calls);
    t.last_activity_at = util.nowMs();
    t.spent = kept.codexSpent(turn);
    var said: Said = .{};
    const entries = map.entriesOfTurnEnd(arena, turn) catch oom();
    said.appended = t.addEntries(gpa, arena, entries);
    const status = strAt(turn, "status") orelse return said;
    if (std.mem.eql(u8, status, "completed")) {
        var last: ?[]const u8 = if (t.said) |s| arena.dupe(u8, s) catch oom() else null;
        if (last == null) {
            if (map.lastAgentText(turn.get("items"))) |x| last = arena.dupe(u8, x) catch oom();
        }
        said.events.append(arena, .{ .event = "Stop", .summary = map.eventSummary(arena, last) catch oom() }) catch oom();
        if (last) |s| {
            if (js.trim(s).len > 0) said.ended = s;
        }
    } else if (std.mem.eql(u8, status, "failed")) {
        said.events.append(arena, .{ .event = "StopFailure", .summary = map.eventSummary(arena, map.errorMessage(turn)) catch oom() }) catch oom();
    }
    return said;
}

// ---- words ----------------------------------------------------------------------------------------------------------

/// The line of a message a thread is named after: its first one that says something, not a command (`/…`, `!…`) nor
/// only files attached (`@path`).
pub fn nameLine(text: []const u8) ?[]const u8 {
    var lines = std.mem.splitScalar(u8, text, '\n');
    // Blanks are Unicode's (str::trim and split_whitespace), as U+3000 typed between words is one.
    while (lines.next()) |raw| {
        var view: std.unicode.Utf8Iterator = .{ .bytes = if (std.unicode.utf8ValidateSlice(raw)) raw else "", .i = 0 };
        var start: ?usize = null;
        var end: usize = 0;
        var in_word = false;
        var all_files = true;
        while (true) {
            const at = view.i;
            const c = view.nextCodepoint() orelse break;
            if (isWhitespace(c)) {
                in_word = false;
                continue;
            }
            if (!in_word and c != '@') all_files = false;
            in_word = true;
            if (start == null) start = at;
            end = view.i;
        }
        const l = raw[start orelse continue .. end];
        if (l[0] == '/' or l[0] == '!' or all_files) continue;
        return l;
    }
    return null;
}

/// What an input waiting asks for: a text that starts with "!" is a command for the shell only from Gasho's screen.
pub fn kindOf(text: []const u8, shell: bool) map.InputKind {
    return switch (map.inputKind(text)) {
        .shell => |c| if (shell) .{ .shell = c } else .message,
        else => |k| k,
    };
}

/// Whether a turn of `turns` (thread/turns/list) started with `input` (its text and its images), sent at `at` (ms) or
/// after.
pub fn sentSince(arena: Allocator, turns: Value, input: Input, at: i64) bool {
    for (Value.asArray(turns.get("data")) orelse &.{}) |turn| {
        for (Value.asArray(turn.get("items")) orelse &.{}) |i| {
            const kind = strAt(i, "type") orelse continue;
            if (!std.mem.eql(u8, kind, "userMessage")) continue;
            const started = Value.asInt(i.get("startedAtMs")) orelse continue;
            if (started < at) continue;
            const content = Value.asArray(i.get("content")) orelse &.{};
            var text: std.ArrayList(u8) = .empty;
            var images: std.ArrayList([]const u8) = .empty;
            for (content) |c| {
                if (strAt(c, "text")) |x| text.appendSlice(arena, x) catch oom();
                if (strAt(c, "type")) |ct| if (std.mem.eql(u8, ct, "localImage")) {
                    if (strAt(c, "path")) |x| images.append(arena, x) catch oom();
                };
            }
            if (!std.mem.eql(u8, text.items, input.text) or images.items.len != input.images.len) continue;
            const same = for (images.items, input.images) |a, b| {
                if (!std.mem.eql(u8, a, b)) break false;
            } else true;
            if (same) return true;
        }
    }
    return false;
}

pub fn nextCursor(r: Value) ?[]const u8 {
    const c = Value.asString(r.get("nextCursor")) orelse return null;
    return if (c.len == 0) null else c;
}

/// The text a finished item passed through Gasho's g2_check.
pub fn checkedCard(arena: Allocator, item: Value) ?[]const u8 {
    const kind = strAt(item, "type") orelse return null;
    const server = strAt(item, "server") orelse return null;
    const tool = strAt(item, "tool") orelse return null;
    if (!std.mem.eql(u8, kind, "mcpToolCall") or !std.mem.eql(u8, server, mcp.SERVER_NAME) or !std.mem.eql(u8, tool, cards_of.CHECK)) return null;
    if (strAt(item, "status")) |s| if (std.mem.eql(u8, s, "inProgress")) return null;
    if (map.toolFailed(arena, item) catch oom()) return null;
    const arguments = item.get("arguments") orelse return null;
    return Value.asString(arguments.get("source"));
}

/// The G2RUSL texts that `items` of a thread passed through g2_check (the caller's to `deinit`).
pub fn cardsIn(gpa: Allocator, arena: Allocator, items: []const map.TurnItem) cards_of.Cards {
    var cards: cards_of.Cards = .{};
    for (items) |i| {
        if (checkedCard(arena, i.item)) |source| cards.add(gpa, source) catch oom();
    }
    return cards;
}

// ---- what is asked of Codex's models --------------------------------------------------------------------------------

fn listedModel(models: []const p.AgentModel, id: []const u8) ?p.AgentModel {
    for (models) |m| if (std.mem.eql(u8, m.id, id)) return m;
    return null;
}

/// The model of the turn of an input that asks for `model`: that one, the last one an input waiting asks for, or the
/// thread's.
pub fn modelOfTurn(t: *const Thread, model: ?[]const u8) ?[]const u8 {
    if (model) |m| return m;
    var i = t.queue.items.len;
    while (i > 0) {
        i -= 1;
        if (t.queue.items[i].v.model) |m| return m;
    }
    return t.model;
}

/// Why an input cannot switch the thread to `model` and `effort`.
pub fn switchProblem(models: ?[]const p.AgentModel, t: *const Thread, model: ?[]const u8, effort: ?[]const u8) ?[]const u8 {
    if (model == null and effort == null) return null;
    const list = models orelse return "Codex のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。";
    if (model) |m| {
        if (listedModel(list, m) == null) return "このモデルは、この working server の Codex にありません。";
    }
    const e = effort orelse return null;
    const takes = blk: {
        const on = modelOfTurn(t, model) orelse break :blk false;
        const m = listedModel(list, on) orelse break :blk false;
        for (m.efforts) |x| if (std.mem.eql(u8, x, e)) break :blk true;
        break :blk false;
    };
    return if (takes) null else "この Effort は、このモデルでは選べません。";
}

/// Why the turn of an input that asks for `model` cannot run with Fast.
pub fn withoutFast(arena: Allocator, models: ?[]const p.AgentModel, t: *const Thread, model: ?[]const u8) ?[]const u8 {
    const on = modelOfTurn(t, model);
    var known: ?p.AgentModel = null;
    if (on) |id| known = listedModel(models orelse &.{}, id);
    if (known) |m| if (m.fast == true) return null;
    const name = if (known) |m| m.name else on orelse "このモデル";
    return std.fmt.allocPrint(arena, "{s} では Fast を使えないので、切り替えていません。", .{name}) catch oom();
}

// ---- what a thread is started on --------------------------------------------------------------------------------------

const Efforts = struct { shown: []const u8, offered: []const []const u8 };

/// The model a thread of `model` (null: Codex's default) runs on, for people, and the effort levels it offers, given
/// the `models` Codex offers. For a model they do not have, any level one of them offers will do.
fn effortsOn(arena: Allocator, models: []const map.CodexModel, model: ?[]const u8) Efforts {
    var chosen: ?map.CodexModel = null;
    for (models) |m| {
        const is_it = if (model) |id| std.mem.eql(u8, m.id, id) else m.is_default;
        if (is_it) {
            chosen = m;
            break;
        }
    }
    var offered: []const []const u8 = undefined;
    if (chosen) |m| {
        offered = m.efforts;
    } else {
        var all: std.ArrayList([]const u8) = .empty;
        for (models) |m| {
            for (m.efforts) |e| {
                const has = for (all.items) |x| {
                    if (std.mem.eql(u8, x, e)) break true;
                } else false;
                if (!has) all.append(arena, e) catch oom();
            }
        }
        offered = all.items;
    }
    return .{ .shown = model orelse if (chosen) |m| m.id else "既定のモデル", .offered = offered };
}

fn contains(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

/// Why a session of `agent` (its name) cannot start on `model`, given the ids of the models the agent `offered`.
pub fn modelProblem(arena: Allocator, agent: []const u8, model: []const u8, offered: []const []const u8) ?[]const u8 {
    if (contains(offered, model)) return null;
    return if (offered.len == 0)
        std.fmt.allocPrint(arena, "{s} がモデルの一覧を返さなかったので、モデル「{s}」があるか分かりません。", .{ agent, model }) catch oom()
    else
        std.fmt.allocPrint(arena, "モデル「{s}」は、この working server の {s} にありません。あるのは {s} です。", .{
            model,
            agent,
            std.mem.join(arena, "・", offered) catch oom(),
        }) catch oom();
}

/// Why a thread of `model` (null: Codex's default) cannot start at `effort`, given the `models` Codex offers.
pub fn effortProblem(arena: Allocator, models: []const map.CodexModel, model: ?[]const u8, effort: []const u8) ?[]const u8 {
    const x = effortsOn(arena, models, model);
    if (contains(x.offered, effort)) return null;
    return if (x.offered.len == 0)
        std.fmt.allocPrint(arena, "Codex がモデルの一覧を返さなかったので、Effort「{s}」を使えるか分かりません。", .{effort}) catch oom()
    else
        std.fmt.allocPrint(arena, "Codex（{s}）は Effort「{s}」を受け付けません。受け付けるのは {s} です。", .{
            x.shown,
            effort,
            std.mem.join(arena, "・", x.offered) catch oom(),
        }) catch oom();
}

pub const Usable = struct { model: ?[]const u8, effort: ?[]const u8, warning: ?[]const u8 };

/// The `model` and `effort` of agent.defaults that Codex offers a thread in a folder whose config names `configured`,
/// and why the others are left out. With no models listed nothing can be told, and they go as they are.
pub fn usable(
    arena: Allocator,
    models: []const map.CodexModel,
    configured: ?[]const u8,
    model_given: ?[]const u8,
    effort_given: ?[]const u8,
) Usable {
    if (models.len == 0) return .{ .model = model_given, .effort = effort_given, .warning = null };
    var why: std.ArrayList(u8) = .empty;
    var model = model_given;
    if (model) |m| {
        const listed = for (models) |x| {
            if (std.mem.eql(u8, x.id, m)) break true;
        } else false;
        if (!listed) {
            why.appendSlice(arena, std.fmt.allocPrint(arena, "既定のモデル「{s}」は、この working server の Codex にないため、使わずに起動しました。", .{m}) catch oom()) catch oom();
            model = null;
        }
    }
    const x = effortsOn(arena, models, model orelse configured);
    var effort = effort_given;
    if (effort) |e| {
        if (!contains(x.offered, e)) {
            why.appendSlice(arena, std.fmt.allocPrint(arena, "既定の Effort「{s}」は、Codex（{s}）では選べないため、使わずに起動しました。", .{ e, x.shown }) catch oom()) catch oom();
            effort = null;
        }
    }
    return .{ .model = model, .effort = effort, .warning = if (why.items.len == 0) null else why.items };
}
