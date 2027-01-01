// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Starting, opening again and switching the sessions over ACP, and what is said to them (agy.zig's AgySessions; the
//! parts of antigravity.rs from load to turn_ended).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const proc = @import("../base/proc.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const clone = @import("../base/clone.zig").clone;
const p = @import("../proto/protocol.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const access_zig = @import("../system/orchestration_access.zig");
const limits = @import("../system/orchestration_limits.zig");
const agy = @import("agy.zig");
const acp = @import("../codex/acp_rpc.zig");
const acp_relay = @import("../codex/acp_relay.zig");
const thread = @import("../codex/sessions_thread.zig");
const managed = @import("../session/managed.zig");
const launched = @import("../session/launched.zig");
const history_mod = @import("../session/history.zig");
const dialogs = @import("../session/dialogs.zig");
const terminal_env = @import("../session/terminal_env.zig");
const session_args = @import("../session/session_args.zig");
const chat_mod = @import("../session/chat.zig");
const mcp = @import("../visual/mcp.zig");
const simplify = @import("../visual/simplify.zig");

const Value = json.Value;
const AgySessions = agy.AgySessions;
const AcpRpc = acp.AcpRpc;
const Session = session_mod.Session;
const AgyInput = session_mod.AgyInput;
const AgySwitch = session_mod.AgySwitch;
const Out = session_mod.Out;
const Gate = thread.Gate;
const Entry = p.TranscriptEntry;
const Error = agy.Error;
const oom = pure.oom;
const eq = pure.eq;
const strAt = pure.strAt;

// ---- load -----------------------------------------------------------------------------------------------------------

const Loaded = struct { id: []const u8, serial: u64 };

fn readModelsFile(s: *AgySessions, a: Allocator) Io.Cancelable!void {
    const path = s.modelsFile(a);
    const text = fs.readText(a, s.io, path) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return,
    };
    const parsed: ?[]const pure.KnownModel = parsed: {
        const v = json.parse(a, text) catch break :parsed null;
        const list = Value.asArray(v) orelse break :parsed null;
        const out = a.alloc(pure.KnownModel, list.len) catch oom();
        for (list, out) |x, *o| o.* = knownFromJson(a, x) orelse break :parsed null;
        break :parsed out;
    };
    const models = parsed orelse return log("could not read {s} it is not a list of models", .{path});
    if (models.len == 0) return;
    {
        s.lock();
        defer s.unlock();
        s.known = clone(s.models_arena.allocator(), models) catch oom();
    }
    s.o.vtable.modelsChanged(s.o.ctx);
}

fn knownFromJson(a: Allocator, v: Value) ?pure.KnownModel {
    var out: pure.KnownModel = .{ .id = strAt(v, "id") orelse return null, .name = strAt(v, "name") orelse return null };
    if (v.get("levels")) |l| if (l != .null) {
        const list = Value.asArray(l) orelse return null;
        const levels = a.alloc([]const u8, list.len) catch oom();
        for (list, levels) |x, *o| o.* = Value.asString(x) orelse return null;
        out.levels = levels;
    };
    if (v.get("defaultLevel")) |l| if (l != .null) {
        out.default_level = Value.asString(l) orelse return null;
    };
    return out;
}

/// The sessions the file keeps, read as serde reads them: all or none.
fn readSessions(s: *AgySessions, a: Allocator) Io.Cancelable![]const *Session {
    const text = fs.readText(a, s.io, s.o.file) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.FileNotFound => return &.{},
        else => {
            log("could not read {s} {s}", .{ s.o.file, osError(a, e) catch oom() });
            return &.{};
        },
    };
    const v = json.parse(a, text) catch {
        log("could not read {s} it is not JSON", .{s.o.file});
        return &.{};
    };
    const list = Value.asArray(v) orelse {
        log("could not read {s} it is not a list of sessions", .{s.o.file});
        return &.{};
    };
    var out: std.ArrayList(*Session) = .empty;
    for (list) |x| {
        const one = Session.create(s.gpa, s.io, 0);
        session_mod.savedFromJson(one, x) catch {
            one.destroy();
            for (out.items) |o| o.destroy();
            log("could not read {s} a session in it does not read", .{s.o.file});
            return &.{};
        };
        out.append(a, one) catch oom();
    }
    return out.items;
}

/// Loads the sessions kept: none of them runs the agent until it is used.
pub fn load(s: *AgySessions) Io.Cancelable!void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    try readModelsFile(s, a);
    const saved = try readSessions(s, a);
    var ids: std.ArrayList(Loaded) = .empty;
    {
        s.lock();
        defer s.unlock();
        for (saved) |one| {
            one.serial = s.nextSerial();
            one.begin(s.o.flavor.kind);
            // A model without thinking levels shows none (the level is kept for when it switches back).
            for (s.known) |m| if (pure.eqOpt(one.saved.model, m.id)) if (m.levels) |l| if (l.len == 0) {
                one.info.agent_effort = null;
                one.info.effort = null;
            };
            ids.append(a, .{ .id = a.dupe(u8, one.saved.session_id) catch oom(), .serial = one.serial }) catch oom();
            s.insert(one);
        }
    }
    try attachRelays(s, a, ids.items);
    try tellCut(s, a, ids.items);
    for (ids.items) |x| _ = try s.describe(x.id, x.serial);
    if (ids.items.len > 0) {
        log("loaded {d} sessions of {s}", .{ ids.items.len, s.o.flavor.name });
        s.changed();
    }
    // Inputs kept from before are sent once their sessions start again.
    for (ids.items) |x| {
        const waiting = waiting: {
            s.lock();
            defer s.unlock();
            const one = s.get(x.id) orelse break :waiting false;
            break :waiting one.saved.queue.items.len > 0;
        };
        if (waiting) s.wake(x.id);
    }
}

/// Says that their turn was cut, in the sessions loaded whose turn was under way as gasho-daemon ended and that no relay
/// goes on with. It is kept before it is told, so that it is told once.
fn tellCut(s: *AgySessions, a: Allocator, ids: []const Loaded) Io.Cancelable!void {
    const why = pure.turnCut(a, s.o.flavor);
    const Cut = struct { id: []const u8, out: Out };
    var cut: std.ArrayList(Cut) = .empty;
    {
        s.lock();
        defer s.unlock();
        for (ids) |x| {
            const one = s.session(x.id, x.serial) orelse continue;
            const turn = one.saved.turn;
            one.saved.turn = false;
            if (!turn or one.rpc != null) continue;
            var out: Out = .{};
            // Marked as interrupted: Gasho shows no other word of a turn's end in its conversation.
            out.add(a, one.recordText(.system, why, true));
            out.event(a, pure.hookEvent(x.id, one.info.cwd, "StopFailure", why, null));
            cut.append(a, .{ .id = x.id, .out = out }) catch oom();
        }
    }
    if (cut.items.len == 0) return;
    try s.save();
    for (cut.items) |c| {
        log("the turn of {s}'s session {s} was cut", .{ s.o.flavor.name, c.id });
        s.appended(c.id, c.out.entries.items);
        for (c.out.events.items) |e| s.o.vtable.event(s.o.ctx, e);
    }
}

/// Attaches again to the relays the sessions loaded ran in, and stops those no session of these runs in. A session whose
/// relay is gone, or speaks a protocol this gasho-daemon does not, hibernates (that relay is stopped).
fn attachRelays(s: *AgySessions, a: Allocator, ids: []const Loaded) Io.Cancelable!void {
    var by_relay: std.array_hash_map.String(std.ArrayList(Loaded)) = .empty;
    {
        s.lock();
        defer s.unlock();
        for (ids) |x| {
            const one = s.get(x.id) orelse continue;
            const r = one.saved.relay orelse continue;
            const gop = by_relay.getOrPut(a, a.dupe(u8, r.name) catch oom()) catch oom();
            if (!gop.found_existing) gop.value_ptr.* = .empty;
            gop.value_ptr.append(a, x) catch oom();
        }
    }
    const relay = s.o.relay orelse {
        for (by_relay.values()) |of| relayGone(s, a, of.items);
        return;
    };
    const names = relay.relays.names(a) catch oom();
    for (names) |name| {
        if (by_relay.contains(name)) continue;
        log("stopping the relay {s} of {s}: no session runs in it", .{ name, s.o.flavor.name });
        try stopRelay(s, a, name);
    }
    for (by_relay.keys(), by_relay.values()) |name, list| {
        const result = relay.relays.attach(a, s.o.flavor.name, name, s.handler()) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
        };
        switch (result) {
            .ok => |attached_| {
                var got = attached_;
                attached(s, a, name, &got, list.items);
            },
            .gone => {
                log("the relay {s} of {s} has ended", .{ name, s.o.flavor.name });
                relayGone(s, a, list.items);
            },
            .unsupported => |hello| {
                log("stopping the relay {s} of {s}: it speaks the protocol {d} of gasho-daemon {s}", .{
                    name, s.o.flavor.name, hello.protocol, hello.version,
                });
                try stopRelay(s, a, name);
                relayGone(s, a, list.items);
            },
            .failed => |why| {
                log("stopping the relay {s} of {s}: {s}", .{ name, s.o.flavor.name, why });
                try stopRelay(s, a, name);
                relayGone(s, a, list.items);
            },
        }
    }
}

fn stopRelay(s: *AgySessions, a: Allocator, name: []const u8) Io.Cancelable!void {
    const relay = s.o.relay orelse return;
    relay.relays.stop(a, name) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
    };
}

/// No relay goes on with these sessions: what one was writing as the gasho-daemon before ended stays the entry it was
/// kept as, and is told now.
fn relayGone(s: *AgySessions, a: Allocator, sessions: []const Loaded) void {
    const Written = struct { id: []const u8, entry: Entry };
    var written: std.ArrayList(Written) = .empty;
    {
        s.lock();
        defer s.unlock();
        for (sessions) |x| {
            const one = s.session(x.id, x.serial) orelse continue;
            const relay = one.saved.relay orelse continue;
            one.saved.relay = null;
            if (!relay.writing) continue;
            const entries = one.saved.entries.items;
            if (entries.len == 0) continue;
            written.append(a, .{ .id = x.id, .entry = clone(a, entries[entries.len - 1]) catch oom() }) catch oom();
        }
    }
    for (written.items) |w| s.appended(w.id, &.{w.entry});
}

/// The sessions of a relay attached to again go on: with what was kept of them, the turn the prompt sent before goes on
/// in, and, when the relay could not keep all that the agent said meanwhile, a word of what is missing.
pub fn attached(s: *AgySessions, a: Allocator, name: []const u8, got: *acp_relay.Attached, sessions: []const Loaded) void {
    const rpc = got.rpc;
    const hello = got.hello;
    const Turn = struct { id: []const u8, serial: u64, prompt: u64, answer: acp.Pending };
    var turns: std.ArrayList(Turn) = .empty;
    const Gap = struct { id: []const u8, entries: []const Entry };
    var gaps: std.ArrayList(Gap) = .empty;
    // What could not be kept is read again from the agent, once its turn is over, where it can be read (codex-acp's
    // _session/read): else the conversation says something is missing.
    const reread = hello.lost and s.o.flavor.as_codex;
    var rereads: std.ArrayList(Loaded) = .empty;
    var quota: ?struct { account: ?[]const u8 } = null;
    const taken = a.alloc(bool, got.adopted.len) catch oom();
    @memset(taken, false);
    {
        s.lock();
        defer s.unlock();
        // A shared process (Flavor.shared) is the account's again: the sessions started from now on run in it.
        if (s.o.flavor.shared) {
            const key: ?struct { account: ?[]const u8, chat: bool } = for (sessions) |x| {
                if (s.session(x.id, x.serial)) |one| break .{ .account = one.saved.account, .chat = one.saved.profile != null };
            } else null;
            if (key) |k| {
                const caps = caps: {
                    const i = hello.initialize orelse break :caps json.empty_object;
                    break :caps i.get("agentCapabilities") orelse json.empty_object;
                };
                // codex-acp's usage limits of the account, read as when its process starts (process).
                if (s.o.flavor.as_codex) if (caps.get("quota")) |q| if (q == .object) {
                    quota = .{ .account = if (k.account) |n| a.dupe(u8, n) catch oom() else null };
                };
                const account: ?[]const u8 = if (k.account) |n| a.dupe(u8, n) catch oom() else null;
                if (s.putProc(account, k.chat, rpc, caps, name, 0)) |before| before.unref();
                s.pushEarly(rpc);
            }
        }
        for (sessions) |x| {
            const one = s.session(x.id, x.serial) orelse continue;
            one.setRpc(rpc);
            one.hibernated = false;
            one.resume_error = null;
            one.takeKept();
            for (hello.inflight) |m| {
                if (!pure.eqOpt(strAt(m, "method"), "session/prompt")) continue;
                const params = m.get("params") orelse continue;
                if (!pure.eqOpt(strAt(params, "sessionId"), x.id)) continue;
                const n = Value.asU64(m.get("id")) orelse continue;
                for (got.adopted, 0..) |pending, i| {
                    if (taken[i] or pending.id != n) continue;
                    taken[i] = true;
                    one.prompts += 1;
                    one.turn = one.prompts;
                    turns.append(a, .{ .id = x.id, .serial = x.serial, .prompt = one.prompts, .answer = pending }) catch oom();
                    break;
                }
            }
            if (reread) {
                // The turn under way is read again as it ends; one that has ended, at once.
                const under_way = for (turns.items) |t| {
                    if (eq(t.id, x.id)) break true;
                } else false;
                if (!under_way) rereads.append(a, x) catch oom();
            } else if (hello.lost) {
                var out: Out = .{};
                out.add(a, one.flush());
                out.add(a, one.recordText(.system, pure.RELAY_GAP, false));
                gaps.append(a, .{ .id = x.id, .entries = out.entries.items }) catch oom();
            }
            one.status();
        }
    }
    // What the relay gives again is heard by the sessions, now theirs.
    got.reading.go();
    for (turns.items) |t| {
        const id = s.gpa.dupe(u8, t.id) catch oom();
        if (!s.spawn(adoptedTask, .{ s, id, t.serial, t.prompt, t.answer, reread })) {
            s.gpa.free(id);
            var answer = t.answer;
            answer.deinit();
        }
    }
    for (rereads.items) |x| spawnReadAgain(s, x.id, x.serial);
    if (quota) |q| {
        const account: ?[]const u8 = if (q.account) |n| s.gpa.dupe(u8, n) catch oom() else null;
        if (!s.spawn(quotaTask, .{ s, rpc.ref(), account })) {
            rpc.unref();
            if (account) |n| s.gpa.free(n);
        }
    }
    for (gaps.items) |g| s.appended(g.id, g.entries);
    log("attached again to the relay {s} of {s} (gasho-daemon {s}): {d} sessions go on", .{
        name, s.o.flavor.name, hello.version, sessions.len,
    });
    // What was not adopted by a session is let go of.
    for (got.adopted, 0..) |*pending, i| if (!taken[i]) pending.deinit();
    rpc.unref();
}

fn quotaTask(s: *AgySessions, rpc: *AcpRpc, account: ?[]const u8) Io.Cancelable!void {
    defer rpc.unref();
    defer if (account) |n| s.gpa.free(n);
    try s.readAccount(rpc, account);
}

fn adoptedTask(s: *AgySessions, id: []const u8, serial: u64, prompt: u64, pending_: acp.Pending, reread: bool) Io.Cancelable!void {
    defer s.gpa.free(id);
    var pending = pending_;
    defer pending.deinit();
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const got = pending.wait(a, null) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
    };
    const answer: acp.Answer = got orelse .{ .err = .{ .closed = pure.disconnected(a, s.o.flavor) } };
    try turnEnded(s, id, serial, prompt, answer);
    if (reread) try readAgain(s, id, serial);
}

fn spawnReadAgain(s: *AgySessions, id: []const u8, serial: u64) void {
    const owned = s.gpa.dupe(u8, id) catch oom();
    if (!s.spawn(readAgainTask, .{ s, owned, serial })) s.gpa.free(owned);
}

fn readAgainTask(s: *AgySessions, id: []const u8, serial: u64) Io.Cancelable!void {
    defer s.gpa.free(id);
    try readAgain(s, id, serial);
}

/// What the agent said while gasho-daemon was away, past what its relay kept: the last turn Gasho has, as the agent
/// gives it when read again (readConversation), after a word of why it is there again. Else (it cannot be read) the
/// conversation says something is missing.
fn readAgain(s: *AgySessions, id: []const u8, serial: u64) Io.Cancelable!void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const read: ?[]const Entry = s.readConversation(a, id, &why) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
        error.Failed => null,
    };
    var out: Out = .{};
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return;
        out.add(a, one.flush());
        if (read) |replayed| {
            const again = pure.lastTurnAgain(one.saved.entries.items, one.saved.dropped_said, replayed);
            out.add(a, one.recordText(.system, pure.RELAY_READ_AGAIN, false));
            const at = util.nowMs();
            for (again, 0..) |e, i| {
                var copy = one.copy(e);
                copy.uuid = std.fmt.allocPrint(one.a(), "{s}:again:{d}:{d}", .{ id, at, i }) catch oom();
                one.keep(copy);
                out.add(a, copy);
            }
        } else {
            log("could not read {s}'s session {s} again after its relay: {s}", .{ s.o.flavor.name, id, why.text });
            out.add(a, one.recordText(.system, pure.RELAY_GAP, false));
        }
    }
    s.appended(id, out.entries.items);
    try s.save();
}

/// gasho-daemon ends (an update, or the service stopped): the relays go on, and keep what the agent says for the
/// gasho-daemon that starts next. The sessions are saved with their relays and what is being written, which the next one
/// goes on with: the browsers are told of it once it is whole, as they do not take an entry again.
pub fn detachAll(s: *AgySessions) Io.Cancelable!void {
    s.exiting.store(true, .seq_cst);
    var relayed: std.ArrayList(*AcpRpc) = .empty;
    defer {
        for (relayed.items) |r| r.unref();
        relayed.deinit(s.gpa);
    }
    {
        s.lock();
        defer s.unlock();
        for (s.sessions_.values()) |x| {
            const rpc = x.rpc orelse continue;
            if (!rpc.relayed()) continue;
            if (std.mem.findScalar(*AcpRpc, relayed.items, rpc) == null) relayed.append(s.gpa, rpc.ref()) catch oom();
        }
    }
    {
        var group: Io.Group = .init;
        defer group.cancel(s.io);
        for (relayed.items) |r| group.concurrent(s.io, AcpRpc.detach, .{r}) catch try r.detach();
        try group.await(s.io);
    }
    try s.save();
}

// ---- starting -------------------------------------------------------------------------------------------------------

pub const Started = struct {
    session_id: []const u8,
    warning: ?[]const u8,
};

pub const Launch = struct {
    cwd: []const u8,
    name: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    model: ?[]const u8 = null,
    /// agent.defaults of the agent.
    defaults: ?p.AgentDefault = null,
    parent: ?p.SessionParent = null,
    chat: bool = false,
    options: managed.StartOptions = .{},
    /// The account it runs with, kept (null: the default, not kept).
    account: ?[]const u8 = null,
};

/// Starts a session in `cwd`: a process of the agent, and a new conversation of it, with the rule of the sessions Gasho
/// starts. It runs on `model` if given (when the agent does not offer it, or does not switch to it, no session starts),
/// else on the model of `defaults` when the agent offers it, at the thinking level nearest to `effort` (one of Claude
/// Code's), else to the default one. Returns the session's id, and a warning when a default was left out or the default
/// model or the thinking level could not be set. `chat`: a chat, which has the web only and is started without the rule
/// of the sessions Gasho starts. A subtask (options.subtask) has none of `defaults`, which are for the person's own
/// sessions.
pub fn start(s: *AgySessions, arena: Allocator, o: Launch, why: *Why) Error!Started {
    const flavor = s.o.flavor;
    const defaults: ?p.AgentDefault = if (o.options.subtask == null) o.defaults else null;
    // An effort level of Claude Code's, or a level of the agent's by its name ("none", Codex's "minimal").
    if (o.effort) |e| if (!session_mod.isEffortLevel(e) and !pure.contains(flavor.levels, e)) {
        return why.fail(arena, "この Effort は選べません：{s}（low・medium・high・xhigh・max のどれか）", .{e});
    };
    // Gasho's MCP server and the rule on its tools: the session keeps them. A chat has the web only, so it has neither.
    var tools: mcp.Tools = if (s.o.mcp != null and !o.chat) s.o.vtable.mcpTools(s.o.ctx).asked(o.options) else .{};
    // The key of this start, for the tools gasho-daemon answers: bound to the session once the agent names it.
    const server_ = try server(s, arena, tools, null);
    tools = if (server_) |m| m.tools else .{};
    const instructions: []const u8 = if (o.chat) "" else s.o.vtable.instructions(s.o.ctx, arena, tools);
    const given: []const u8 = if (flavor.prompt_in_meta or flavor.system_prompt) "" else instructions;
    const shared = flavor.shared;
    // A shared process (Flavor.shared) is the account's, initialized already; else the session's own.
    var starting: ?AgySessions.Starting = null;
    defer if (starting) |st| st.deinit();
    var relay: ?[]const u8 = null;
    var caps: ?Value = null;
    const rpc: *AcpRpc = rpc: {
        if (shared) {
            const running = try s.process(arena, o.account, o.chat, why);
            starting = running.starting;
            caps = running.caps;
            relay = s.relayOf(arena, running.starting.rpc);
            break :rpc running.starting.rpc.ref();
        }
        const spawned = try s.spawnAgent(arena, o.cwd, o.chat, o.account, given, why);
        relay = spawned.relay;
        // The agent says nothing before it is asked: what it says from initialize on is kept until the session is added.
        s.lock();
        defer s.unlock();
        s.pushEarly(spawned.rpc);
        break :rpc spawned.rpc;
    };
    defer rpc.unref();
    // A process of its own is closed unless the session is added (also when the launch is given up on).
    var added = false;
    defer if (!shared and !added) {
        {
            s.lock();
            defer s.unlock();
            s.forgetEarly(rpc);
        }
        rpc.close();
    };

    const capabilities = caps orelse capabilities: {
        const answer = try rpc.request(arena, "initialize", pure.hello(arena, flavor, s.o.version), pure.OPEN_TIMEOUT);
        switch (answer) {
            .ok => |v| break :capabilities v.get("agentCapabilities") orelse json.empty_object,
            .err => |e| return why.fail(arena, "{s}", .{pure.messageOf(arena, flavor, e)}),
        }
    };
    var params = pure.obj(arena, .{ .cwd = o.cwd });
    pure.put(arena, &params, "mcpServers", try serversOf(arena, server_));
    if (flavor.prompt_in_meta and instructions.len > 0) {
        pure.put(arena, &params, "_meta", pure.obj(arena, .{ .antigravity = .{ .systemPrompt = .{ .append = instructions } } }));
    }
    if (flavor.system_prompt and instructions.len > 0) {
        pure.put(arena, &params, "systemPrompt", pure.systemPrompt(arena, instructions));
    }
    if (flavor.options and pure.offers(capabilities, "options")) {
        const entries = try s.initialOptions(arena, rpc, o.cwd, o.effort, o.model, defaults, why);
        if (entries.len > 0) pure.put(arena, &params, "configOptions", pure.obj(arena, entries));
    }
    const answer = try rpc.request(arena, "session/new", params, pure.OPEN_TIMEOUT);
    const opened = switch (answer) {
        .ok => |v| v,
        .err => |e| {
            if (pure.isCode(e, -32000)) s.o.vtable.loggedOut(s.o.ctx, o.account);
            return why.fail(arena, "{s}", .{pure.messageOf(arena, flavor, e)});
        },
    };
    const id = id: {
        if (strAt(opened, "sessionId")) |x| if (x.len > 0) break :id x;
        return why.fail(arena, "{s} がセッションの ID を返しませんでした。", .{flavor.name});
    };
    // An agent without session/options says which models it offers only as a conversation opens: one opened in vain is
    // closed again.
    const config: Value = opened.get("configOptions") orelse .null;
    if (o.model) |m| if (s.modelProblem(arena, m, config)) |problem| {
        s.learnFrom(config, true);
        try s.letGo(id, rpc, true);
        return why.fail(arena, "{s}", .{problem});
    };
    if (server_) |m| if (m.key()) |key| if (s.o.screen_keys) |keys| keys.bind(key, id);

    // Under one lock: what the agent says meanwhile is either kept in `early` or heard by the session.
    var serial: u64 = 0;
    var heard: std.ArrayList(agy.Heard) = .empty;
    var learnt = false;
    var offered: []const []const u8 = &.{};
    {
        s.lock();
        defer s.unlock();
        heard = if (shared) s.takeEarly(rpc, id) else s.takeAllEarly(rpc);
        serial = s.nextSerial();
        const one = Session.create(s.gpa, s.io, serial);
        const now = util.nowMs();
        one.saved.session_id = one.dupe(id);
        one.saved.cwd = one.dupe(o.cwd);
        one.saved.name = one.dupeOpt(o.name);
        one.saved.auto_name = o.name == null;
        one.saved.launched_at = now;
        one.saved.last_activity_at = now;
        one.saved.launched_by = one.copy(o.parent);
        one.saved.profile = if (o.chat) chat_mod.wordOf(.chat) else null;
        one.saved.tools = tools;
        one.saved.subtask = one.copy(o.options.subtask);
        one.saved.account = one.dupeOpt(o.account);
        one.saved.relay = if (relay) |n| .{ .name = one.dupe(n) } else null;
        one.begin(flavor.kind);
        one.applyConfig(config, true);
        if (pure.selectOf(arena, one.config, "model")) |sel| offered = clone(arena, pure.values(arena, sel.choices)) catch oom();
        // The agent may have ended already: then the session is kept as hibernated, to start again when used.
        if (rpc.open()) {
            one.setRpc(rpc);
            one.hibernated = false;
        }
        s.insert(one);
        learnt = s.learnLocked(config, true);
    }
    added = true;
    // The session has the process now: the start is over.
    if (starting) |st| {
        starting = null;
        st.deinit();
    }
    if (learnt) s.modelsLearnt();
    s.hearKept(rpc, &heard);

    // The defaults the agent does not offer are left out, and the warning says why.
    var reasons: std.ArrayList([]const u8) = .empty;
    const asked = o.model;
    var model: ?[]const u8 = asked;
    if (model == null) if (defaults) |d| if (d.model) |m| {
        if (pure.contains(offered, m)) {
            model = m;
        } else {
            reasons.append(arena, pure.fmt(arena, "既定のモデル「{s}」は、この working server の {s} にないため、使わずに起動しました。", .{ m, flavor.name })) catch oom();
        }
    };
    // An effort level asked for goes before the default one.
    var level: ?[]const u8 = o.effort;
    if (level == null) if (defaults) |d| if (d.effort) |e| {
        if (pure.levelFor(flavor.levels, e, flavor.levels) != null) {
            level = e;
        } else {
            reasons.append(arena, pure.fmt(arena, "既定の Effort「{s}」は、{s} の思考レベルにないため、使わずに起動しました。", .{ e, flavor.name })) catch oom();
        }
    };
    const set = try switchTo(s, arena, id, serial, model, level, o.effort != null);
    if (set.model) |e| {
        log("could not set the model of {s}'s session {s} {s}", .{ flavor.name, id, e });
        if (asked) |m| {
            _ = try s.remove(arena, id);
            return why.fail(arena, "モデル「{s}」に切り替えられませんでした：{s}", .{ m, e });
        }
        reasons.append(arena, pure.fmt(arena, "モデルを設定できず、{s} の既定のモデルで起動しました：{s}", .{ flavor.name, e })) catch oom();
    }
    if (set.level) |e| {
        log("could not set the thinking level of {s}'s session {s} {s}", .{ flavor.name, id, e });
        reasons.append(arena, pure.fmt(arena, "思考レベルを設定できず、{s} の既定のまま起動しました：{s}", .{ flavor.name, e })) catch oom();
    }
    // Told at the start only: one opened again is put in it again without a word (see open).
    var mode_why: Why = .{};
    setMode(s, arena, id, serial, &mode_why) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
        error.Failed => {
            log("could not set the mode of {s}'s session {s} {s}", .{ flavor.name, id, mode_why.text });
            // A subtask is not left in a mode that may go further than the session that gave it.
            if (s.unkept(id)) {
                _ = try s.remove(arena, id);
                return why.fail(arena, "権限のモードを設定できませんでした：{s}", .{mode_why.text});
            }
            reasons.append(arena, pure.fmt(arena, "{s} を {s} のモードにできず、既定のモードのまま起動しました：{s}", .{
                flavor.name, flavor.mode orelse "", mode_why.text,
            })) catch oom();
        },
    };
    const warning: ?[]const u8 = if (reasons.items.len > 0) std.mem.join(arena, "\n", reasons.items) catch oom() else null;
    _ = try s.describe(id, serial);
    try s.save();
    s.changed();
    return .{ .session_id = arena.dupe(u8, id) catch oom(), .warning = warning };
}

fn serversOf(arena: Allocator, server_: ?session_args.GashoMcp) Error!Value {
    var list: json.Array = .empty;
    if (server_) |m| list.append(arena, try m.acp(arena)) catch oom();
    return .{ .array = list };
}

/// Gasho's MCP server for a start of a session with `tools` (`session_id`: its id, when it is known).
pub fn server(s: *AgySessions, arena: Allocator, tools: mcp.Tools, session_id: ?[]const u8) Error!?session_args.GashoMcp {
    const m = s.o.mcp orelse return null;
    return try m.forStart(arena, tools, s.o.screen_keys, session_id);
}

// ---- switching ------------------------------------------------------------------------------------------------------

const Target = struct { rpc: *AcpRpc, config_id: []const u8 };

/// The connection of the session to switch on, and the id of its option of `category` (under the lock). The reference is
/// the caller's.
fn targetOf(s: *AgySessions, arena: Allocator, one: *Session, category: []const u8, why: *Why) Error!Target {
    const rpc = if (one.rpc) |r| (if (r.open()) r else null) else null;
    const live = rpc orelse return why.fail(arena, "{s}", .{pure.disconnected(arena, s.o.flavor)});
    return .{ .rpc = live.ref(), .config_id = arena.dupe(u8, one.configId(category) orelse category) catch oom() };
}

fn setConfigOption(
    s: *AgySessions,
    arena: Allocator,
    target: Target,
    id: []const u8,
    value: []const u8,
    why: *Why,
) Error!Value {
    const answer = try target.rpc.request(arena, "session/set_config_option", pure.obj(arena, .{
        .sessionId = id,
        .configId = target.config_id,
        .value = value,
    }), pure.REQUEST_TIMEOUT);
    return switch (answer) {
        .ok => |v| v.get("configOptions") orelse .null,
        .err => |e| why.fail(arena, "{s}", .{pure.messageOf(arena, s.o.flavor, e)}),
    };
}

/// Sets the thinking level nearest to `effort`, and remembers it to set it again. A model without thinking levels is
/// left as it is: refused when the level is `asked` for, else (one set again) without a word, the level kept for a model
/// that has them.
pub fn setLevel(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, effort: []const u8, asked: bool, why: *Why) Error!void {
    var level: []const u8 = "";
    const target: Target = target: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        const sel = one.select(arena, "thought_level") orelse {
            if (asked) return why.fail(arena, "このモデルには、思考レベルがありません。", .{});
            return;
        };
        level = pure.levelFor(s.o.flavor.levels, effort, pure.values(arena, sel.choices)) orelse
            return why.fail(arena, "この思考レベルは選べません：{s}", .{effort});
        one.saved.level = one.dupe(level);
        if (eq(sel.current, level)) return;
        break :target try targetOf(s, arena, one, "thought_level", why);
    };
    defer target.rpc.unref();
    const config = try setConfigOption(s, arena, target, id, level, why);
    takeConfig(s, id, serial, config, true);
    s.changed();
}

/// Puts the session in the flavor's mode (agy's "auto"; a subtask, in the one it is kept to), unless it is a chat (which
/// keeps the web-only agent's) or is in it already. Refused when the agent offers no such mode, will not switch to it,
/// or says after the switch that it is in another one.
pub fn setMode(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, why: *Why) Error!void {
    const mode: []const u8 = mode: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        const kept: ?[]const u8 = if (one.saved.subtask) |t| access_zig.acpMode(t, s.o.flavor.kind) else null;
        const m = kept orelse s.o.flavor.mode orelse return;
        if (one.saved.profile != null) return;
        break :mode m;
    };
    try goToMode(s, arena, id, serial, mode, why);
}

/// Puts the session in Plan, or back in the mode it was in before.
pub fn setPlan(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, on: bool, why: *Why) Error!void {
    const mode: []const u8 = mode: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        if (on) break :mode pure.PLAN;
        if (!one.saved.plan) return;
        if (one.saved.subtask) |sub| break :mode access_zig.acpMode(sub, s.o.flavor.kind);
        // Not known of one that was in Plan already when Gasho first heard of its mode: one that asks.
        break :mode arena.dupe(u8, one.saved.before_plan orelse "default") catch oom();
    };
    try goToMode(s, arena, id, serial, mode, why);
}

/// Puts the session in the agent's `mode`, unless it is in it already; refused as setMode says.
pub fn goToMode(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, mode: []const u8, why: *Why) Error!void {
    const flavor = s.o.flavor;
    const target: Target = target: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        const sel = one.select(arena, "mode") orelse return why.fail(arena, "{s} にモードの設定がありません。", .{flavor.name});
        if (eq(sel.current, mode)) return;
        if (!pure.contains(pure.values(arena, sel.choices), mode)) {
            return why.fail(arena, "この {s} には {s} のモードがありません。", .{ flavor.name, mode });
        }
        break :target try targetOf(s, arena, one, "mode", why);
    };
    defer target.rpc.unref();
    const config = try setConfigOption(s, arena, target, id, mode, why);
    // The mode is no model: the one the session runs on is kept as it is.
    takeConfig(s, id, serial, config, false);
    s.changed();
    // An answer without an error does not say that it switched: the mode it is in now does.
    s.lock();
    defer s.unlock();
    const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
    const current = one.mode(arena) orelse return why.fail(arena, "{s} にモードの設定がありません。", .{flavor.name});
    if (!eq(current, mode)) {
        return why.fail(arena, "{s} が、切り替えのあとも {s} のモードのままです。", .{ flavor.name, current });
    }
}

/// Switches the session to the agent's `model`, and remembers it to set it again.
pub fn setModel(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, model: []const u8, why: *Why) Error!void {
    const flavor = s.o.flavor;
    const target: Target = target: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        const sel = one.select(arena, "model") orelse return why.fail(arena, "{s} にモデルの設定がありません。", .{flavor.name});
        if (!pure.contains(pure.values(arena, sel.choices), model)) {
            return why.fail(arena, "このモデルは、この {s} にありません：{s}", .{ flavor.name, model });
        }
        one.saved.model = one.dupe(model);
        if (eq(sel.current, model)) return;
        break :target try targetOf(s, arena, one, "model", why);
    };
    defer target.rpc.unref();
    const config = try setConfigOption(s, arena, target, id, model, why);
    takeConfig(s, id, serial, config, true);
    // The agent keeps the level, or takes the nearest below that the new model has: what it says stands.
    {
        s.lock();
        defer s.unlock();
        if (s.session(id, serial)) |one| if (one.select(arena, "thought_level")) |l| {
            one.saved.level = one.dupe(l.current);
        };
    }
    s.changed();
}

/// How each went: null when it did, else why not.
pub const Switched = struct { model: ?[]const u8 = null, level: ?[]const u8 = null };

/// Switches the session to `model`, then to the thinking level nearest to `level`; without a level, the agent's (it
/// keeps the one it had, or takes the nearest below). `asked`: the level was asked for (not one set again).
pub fn switchTo(
    s: *AgySessions,
    arena: Allocator,
    id: []const u8,
    serial: u64,
    model: ?[]const u8,
    level: ?[]const u8,
    asked: bool,
) Io.Cancelable!Switched {
    var out: Switched = .{};
    if (model) |m| {
        var why: Why = .{};
        setModel(s, arena, id, serial, m, &why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => out.model = why.text,
        };
    }
    if (level) |l| {
        var why: Why = .{};
        setLevel(s, arena, id, serial, l, asked, &why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => out.level = why.text,
        };
    }
    return out;
}

/// Takes configOptions the agent gave a session (see applyConfig), and learns its models from them.
pub fn takeConfig(s: *AgySessions, id: []const u8, serial: u64, options: Value, remember: bool) void {
    const learnt = learnt: {
        var arena = s.scratch();
        defer arena.deinit();
        s.lock();
        defer s.unlock();
        var fresh = false;
        if (s.session(id, serial)) |one| {
            fresh = pure.withoutLevels(arena.allocator(), one.config);
            one.applyConfig(options, remember);
        }
        break :learnt s.learnLocked(options, fresh);
    };
    if (learnt) s.modelsLearnt();
}

// ---- opening again --------------------------------------------------------------------------------------------------

/// Makes sure the session's agent runs: starts it and goes on with the conversation (session/resume, else
/// session/load), once however often it is asked for. Loading it again keeps what the agent replays when Gasho has none
/// of it (a past conversation opened again).
pub fn ensure(s: *AgySessions, arena: Allocator, id: []const u8, why: *Why) Error!void {
    var opener: ?u64 = null;
    const gate: *Gate = gate: {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        if (one.connected()) return;
        if (one.opening) |g| break :gate g.ref();
        const g = Gate.create(s.gpa);
        one.setOpening(g);
        opener = one.serial;
        break :gate g;
    };
    defer gate.release();
    if (opener) |serial| {
        const owned = s.gpa.dupe(u8, id) catch oom();
        if (!s.spawn(openTask, .{ s, owned, serial, gate.ref() })) {
            // Opened here then.
            try openTask(s, owned, serial, gate);
        }
    }
    s.changed();
    try gate.done.wait(s.io);
    // Only this start's mark: another may have begun since (after this one failed).
    {
        s.lock();
        defer s.unlock();
        if (s.get(id)) |one| if (one.opening == gate) one.setOpening(null);
    }
    s.changed();
    if (gate.err) |e| return why.fail(arena, "{s}", .{e});
}

fn openTask(s: *AgySessions, id: []const u8, serial: u64, gate: *Gate) Io.Cancelable!void {
    defer s.gpa.free(id);
    defer gate.release();
    defer gate.done.set(s.io);
    var arena = s.scratch();
    defer arena.deinit();
    var why: Why = .{};
    open(s, arena.allocator(), id, serial, &why) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => {
            gate.fail("canceled");
            return error.Canceled;
        },
        error.Failed => gate.fail(why.text),
    };
}

fn open(s: *AgySessions, a: Allocator, id: []const u8, serial: u64, why: *Why) Error!void {
    const flavor = s.o.flavor;
    var cwd: []const u8 = "";
    var fresh = false;
    var chat = false;
    var tools: mcp.Tools = .{};
    var late = false;
    var account: ?[]const u8 = null;
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(a, "{s}", .{pure.NO_SESSION});
        cwd = a.dupe(u8, one.info.cwd) catch oom();
        fresh = one.saved.entries.items.len == 0;
        chat = one.saved.profile != null;
        tools = one.saved.tools;
        late = one.saved.orchestration_late;
        account = if (one.saved.account) |n| a.dupe(u8, n) catch oom() else null;
    }
    const is_dir = if (Io.Dir.cwd().statFile(s.io, cwd, .{})) |st| st.kind == .directory else |_| false;
    if (!is_dir) return failedToOpen(s, a, id, serial, pure.fmt(a, "会話のフォルダーがありません：{s}", .{cwd}), why);
    // A chat starts again as a chat: with its agent and hook, written into its folder again.
    // Qwen Code is given the rule again each time it starts (it is an argument of its process); agy keeps it.
    const instructions: []const u8 = if (chat or flavor.prompt_in_meta) "" else s.o.vtable.instructions(s.o.ctx, a, tools);
    const shared = flavor.shared;
    // The account's shared process (initialized already), or one of the session's own, given the rule.
    var starting: ?AgySessions.Starting = null;
    defer if (starting) |st| st.deinit();
    var relay: ?[]const u8 = null;
    var caps: ?Value = null;
    var start_why: Why = .{};
    const rpc: *AcpRpc = rpc: {
        if (shared) {
            const running = s.process(a, account, chat, &start_why) catch |e| switch (e) {
                error.Failed => return failedToOpen(s, a, id, serial, start_why.text, why),
                else => return e,
            };
            starting = running.starting;
            caps = running.caps;
            relay = s.relayOf(a, running.starting.rpc);
            break :rpc running.starting.rpc.ref();
        }
        const spawned = s.spawnAgent(a, cwd, chat, account, instructions, &start_why) catch |e| switch (e) {
            error.Failed => return failedToOpen(s, a, id, serial, start_why.text, why),
            else => return e,
        };
        relay = spawned.relay;
        break :rpc spawned.rpc;
    };
    defer rpc.unref();
    var before: ?*AcpRpc = null;
    {
        s.lock();
        defer s.unlock();
        if (s.session(id, serial)) |one| {
            one.saved.relay = if (relay) |n| .{ .name = one.dupe(n) } else null;
            before = one.takeRpc();
            one.setRpc(rpc);
        }
    }
    // A process of the agent the session had (one that did not end) is not left running.
    if (before) |b| {
        if (b != rpc) {
            if (shared) s.release(b) else b.close();
        }
        b.unref();
    }

    var failed: ?[]const u8 = null;
    const opened: ?Value = opened: {
        const capabilities = caps orelse capabilities: {
            const answer = try rpc.request(a, "initialize", pure.hello(a, flavor, s.o.version), pure.OPEN_TIMEOUT);
            switch (answer) {
                .ok => |v| break :capabilities v.get("agentCapabilities") orelse json.empty_object,
                .err => |e| {
                    failed = pure.messageOf(a, flavor, e);
                    break :opened null;
                },
            }
        };
        const resume_ = pure.offers(capabilities, "resume") and !flavor.load;
        const load_ = Value.asBool(capabilities.get("loadSession")) == true;
        // A conversation Gasho has nothing of is loaded, so that it shows what was said.
        const method: []const u8 = if (resume_ and !fresh)
            "session/resume"
        else if (load_)
            "session/load"
        else {
            failed = pure.fmt(a, "この {s} は、会話を続けられません。新しいセッションを起動してください。", .{flavor.name});
            break :opened null;
        };
        if (eq(method, "session/load")) {
            s.lock();
            defer s.unlock();
            if (s.session(id, serial)) |one| {
                if (one.replay) |*r| r.deinit(s.gpa);
                one.replay = .empty;
            }
        }
        // The screen tools as a session started now has them (unless it was started without them, or is a chat).
        const now = if (chat) tools else tools.again(s.o.vtable.mcpTools(s.o.ctx));
        var params = pure.obj(a, .{ .sessionId = id, .cwd = cwd });
        pure.put(a, &params, "mcpServers", try serversOf(a, try server(s, a, now, id)));
        if (late) {
            pure.put(a, &params, "_meta", pure.obj(a, .{ .antigravity = .{ .systemPrompt = .{ .append = mcp.ORCHESTRATION_RULE_TEXT } } }));
        }
        // Given again: a process started anew has not kept it.
        if (flavor.system_prompt and instructions.len > 0) {
            pure.put(a, &params, "systemPrompt", pure.systemPrompt(a, instructions));
        }
        const answer = try rpc.request(a, method, params, pure.OPEN_TIMEOUT);
        switch (answer) {
            .ok => |v| break :opened v,
            .err => |e| {
                if (pure.isCode(e, -32000)) s.o.vtable.loggedOut(s.o.ctx, account);
                failed = pure.messageOf(a, flavor, e);
                break :opened null;
            },
        }
    };

    var out: Out = .{};
    var model: ?[]const u8 = null;
    var level: ?[]const u8 = null;
    var learnt = false;
    var gone = false;
    {
        s.lock();
        defer s.unlock();
        if (s.session(id, serial)) |one| {
            // What was written last is replayed too.
            _ = one.flush();
            var replayed = one.replay orelse std.ArrayList(Entry).empty;
            one.replay = null;
            defer replayed.deinit(s.gpa);
            // A load that failed leaves what Gasho kept as it was.
            if (opened != null) {
                const merged = a.dupe(Entry, pure.mergeReplayed(one.saved.entries.items, one.saved.dropped_said, replayed.items)) catch oom();
                for (merged) |e| {
                    one.keep(e);
                    out.add(a, e);
                }
                // The end cursor it gave is at the end of the conversation as merged.
                if (one.end_replayed) {
                    one.end_replayed = false;
                    one.saved.end_at = one.saved.dropped + one.saved.entries.items.len;
                }
            }
            if (opened) |o| {
                const config: Value = o.get("configOptions") orelse .null;
                // What the agent goes back to is not the session's model: the one kept is set again below.
                one.applyConfig(config, false);
                learnt = s.learnLocked(config, false);
                one.hibernated = false;
                one.resume_error = null;
                // Woken: idle from now on, not since it was last used.
                one.touch();
            }
            model = if (one.saved.model) |m| a.dupe(u8, m) catch oom() else null;
            level = if (one.saved.level) |l| a.dupe(u8, l) catch oom() else null;
        } else gone = true;
    }
    if (gone) {
        // A shared process ends with the start, if nothing else uses it.
        if (!shared) rpc.close();
        return why.fail(a, "{s}", .{pure.NO_SESSION});
    }
    if (learnt) s.modelsLearnt();
    if (failed) |e| {
        defer if (!shared) rpc.close();
        return failedToOpen(s, a, id, serial, e, why);
    }
    if (out.entries.items.len > 0) s.appended(id, out.entries.items);
    // The agent goes back to its default model and thinking level after session/resume as after session/load: the model
    // the session ran on and the level Gasho chose are set again, the model first.
    const set = try switchTo(s, a, id, serial, model, level, false);
    if (set.model) |e| log("could not set the model of {s}'s session {s} again {s}", .{ flavor.name, id, e });
    if (set.level) |e| log("could not set the thinking level of {s}'s session {s} again {s}", .{ flavor.name, id, e });
    // The agent opens it again in its default mode.
    var planning = planning: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse break :planning false;
        break :planning one.saved.plan;
    };
    if (planning) {
        var mode_why: Why = .{};
        goToMode(s, a, id, serial, pure.PLAN, &mode_why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("could not put {s}'s session {s} in Plan again {s}", .{ flavor.name, id, mode_why.text });
                planning = false;
                s.lock();
                defer s.unlock();
                if (s.session(id, serial)) |one| {
                    one.saved.plan = false;
                    one.saved.before_plan = null;
                    one.info.plan = null;
                }
            },
        };
    }
    // Not told again: its start told it when the mode could not be set.
    if (!planning) {
        var mode_why: Why = .{};
        setMode(s, a, id, serial, &mode_why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => {
                log("could not set the mode of {s}'s session {s} again {s}", .{ flavor.name, id, mode_why.text });
                // Nor is a subtask gone on with then (see start).
                if (s.unkept(id)) {
                    const text = pure.fmt(a, "権限のモードを設定できませんでした：{s}", .{mode_why.text});
                    markFailed(s, id, serial, text);
                    try s.letGo(id, rpc, true);
                    return why.fail(a, "{s}", .{text});
                }
            },
        };
    }
    log("{s}'s session {s} runs again", .{ flavor.name, id });
    try s.save();
}

fn markFailed(s: *AgySessions, id: []const u8, serial: u64, e: []const u8) void {
    {
        s.lock();
        defer s.unlock();
        if (s.session(id, serial)) |one| {
            one.setRpc(null);
            one.saved.relay = null;
            one.hibernated = true;
            one.resume_error = one.dupe(e);
        }
    }
    log("could not start {s}'s session {s} again {s}", .{ s.o.flavor.name, id, e });
}

fn failedToOpen(s: *AgySessions, a: Allocator, id: []const u8, serial: u64, e: []const u8, why: *Why) error{ Failed, OutOfMemory } {
    markFailed(s, id, serial, e);
    return why.fail(a, "{s}", .{e});
}

/// Gives the session, started without them, the orchestration tools: agy takes a conversation's MCP servers only as it
/// opens the conversation, so it is ended and started again. Why not, with the session as it was, hibernated when agy
/// does not go on with it even so.
pub fn giveOrchestration(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, why: *Why) Error!void {
    if (!s.o.flavor.prompt_in_meta) {
        return why.fail(arena, "{s} のセッションには、途中から道具を渡せません。", .{s.o.flavor.name});
    }
    // The session's before anything is waited for: an input that comes in meanwhile does not open it once more for
    // them, and can switch them off.
    const waking = waking: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        if (one.saved.tools.orchestration) return;
        one.saved.tools.orchestration = true;
        one.saved.orchestration_late = true;
        break :waking one.opening != null;
    };
    reopen(s, arena, id, serial, waking, why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => {
            {
                s.lock();
                defer s.unlock();
                if (s.session(id, serial)) |one| {
                    one.saved.tools.orchestration = false;
                    one.saved.orchestration_late = false;
                    one.saved.switched = .{};
                }
            }
            // Its `resume_error` says why not, when it does not.
            var ignored: Why = .{};
            ensure(s, arena, id, &ignored) catch |again| switch (again) {
                error.Canceled => return error.Canceled,
                else => {},
            };
            return e;
        },
    };
}

fn reopen(s: *AgySessions, arena: Allocator, id: []const u8, serial: u64, waking: bool, why: *Why) Error!void {
    // Without them.
    if (waking) {
        var ignored: Why = .{};
        ensure(s, arena, id, &ignored) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }
    const rpc: ?*AcpRpc = rpc: {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return why.fail(arena, "{s}", .{pure.NO_SESSION});
        if (one.turn != null or one.pending.count() > 0 or one.sending or one.shell != null) {
            return why.fail(arena, "{s}", .{pure.WORKING});
        }
        one.hibernated = true;
        one.saved.relay = null;
        break :rpc one.takeRpc();
    };
    if (rpc) |r| {
        defer r.unref();
        try s.letGo(id, r, false);
    }
    try ensure(s, arena, id, why);
}

/// `session.wake`, or what waits to be sent: starts the session's agent again, then sends what waits.
pub fn wake(s: *AgySessions, id: []const u8) void {
    const owned = s.gpa.dupe(u8, id) catch oom();
    if (!s.spawn(wakeTask, .{ s, owned })) s.gpa.free(owned);
}

fn wakeTask(s: *AgySessions, id: []const u8) Io.Cancelable!void {
    defer s.gpa.free(id);
    var arena = s.scratch();
    defer arena.deinit();
    var why: Why = .{};
    ensure(s, arena.allocator(), id, &why) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
        error.Failed => return,
    };
    try sendWaiting(s, id);
}

// ---- what is said ---------------------------------------------------------------------------------------------------

/// An input: sent at once while the agent runs (also while it works: it reads it at its next step), else when it runs
/// again. `switch_`: what to switch to first, only while it does not work (but for switching the orchestration tools it
/// has, which is Gasho's to say). A model the agent does not offer, or a level of its the model does not have, is
/// refused, and nothing is sent; what else could not be switched is told, and the input sent. The result is in `arena`.
pub fn input(s: *AgySessions, arena: Allocator, id: []const u8, given: AgyInput, switch_: AgySwitch) Io.Cancelable!p.CommandResult {
    if (given.shell and s.o.flavor.shell and std.mem.startsWith(u8, given.text, "!")) {
        return runShell(s, arena, id, js.trim(given.text[1..]));
    }
    var busy = false;
    var holds = false;
    var give = false;
    var plan: ?bool = null;
    var serial: u64 = 0;
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return launched.failed(pure.NO_SESSION);
        if (switchProblem(s, arena, one, switch_)) |e| return launched.failed(e);
        busy = one.turn != null;
        give = switch_.orchestration == true and !one.saved.tools.orchestration;
        if (one.saved.tools.orchestration) if (switch_.orchestration) |on| {
            one.saved.switched.set(on);
        };
        plan = if (switch_.plan) |on| (if (on != one.saved.plan) on else null) else null;
        one.saved.queue.append(s.gpa, one.copy(given)) catch oom();
        // What waits (this input too) is sent once the session is switched.
        holds = !busy and (switch_.ofModel() or give or plan != null);
        if (holds) one.holding += 1;
        serial = one.serial;
    }
    var warning: ?[]const u8 = null;
    var left: std.ArrayList(launched.Left) = .empty;
    if (busy) {
        if (switch_.ofModel()) {
            warning = "作業中はモデルと思考レベルを切り替えられません。今のモデルと思考レベルのまま送りました。";
        }
        if (give) left.append(arena, .{ .field = .orchestration, .why = notGiven(arena, pure.WORKING) }) catch oom();
        if (plan != null) {
            left.append(arena, .{ .field = .plan, .why = pure.fmt(arena, "Plan を切り替えられませんでした：{s}", .{pure.WORKING}) }) catch oom();
        }
    } else if (holds) {
        defer {
            // The same session only: one removed and opened again under its id meanwhile was not held.
            s.lock();
            defer s.unlock();
            if (s.session(id, serial)) |one| one.holding -|= 1;
        }
        if (give) {
            var why: Why = .{};
            giveOrchestration(s, arena, id, serial, &why) catch |e| switch (e) {
                error.OutOfMemory => oom(),
                error.Canceled => return error.Canceled,
                error.Failed => left.append(arena, .{ .field = .orchestration, .why = notGiven(arena, why.text) }) catch oom(),
            };
        }
        if (switch_.ofModel() or plan != null) {
            // At once when it runs.
            var why: Why = .{};
            ensure(s, arena, id, &why) catch |e| switch (e) {
                error.OutOfMemory => oom(),
                error.Canceled => return error.Canceled,
                error.Failed => {},
            };
        }
        if (switch_.ofModel()) {
            const level = switch_.agent_effort orelse switch_.effort;
            const set = try switchTo(s, arena, id, serial, switch_.model, level, true);
            var reasons: std.ArrayList([]const u8) = .empty;
            if (set.model) |e| reasons.append(arena, pure.fmt(arena, "モデルを切り替えられませんでした：{s}", .{e})) catch oom();
            if (set.level) |e| reasons.append(arena, pure.fmt(arena, "思考レベルを切り替えられませんでした：{s}", .{e})) catch oom();
            warning = if (reasons.items.len > 0) std.mem.join(arena, "\n", reasons.items) catch oom() else null;
        }
        if (plan) |on| {
            var why: Why = .{};
            setPlan(s, arena, id, serial, on, &why) catch |e| switch (e) {
                error.OutOfMemory => oom(),
                error.Canceled => return error.Canceled,
                error.Failed => left.append(arena, .{ .field = .plan, .why = pure.fmt(arena, "Plan を切り替えられませんでした：{s}", .{why.text}) }) catch oom(),
            };
        }
    }
    try s.save();
    s.changed();
    const connected = connected: {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse break :connected false;
        break :connected one.connected();
    };
    var result = launched.result(true);
    result.warning = warning;
    if (connected) {
        try sendWaiting(s, id);
    } else {
        wake(s, id);
        result.queued = true;
    }
    return launched.without(arena, result, left.items) catch oom();
}

fn notGiven(a: Allocator, why: []const u8) []const u8 {
    return @import("../session/input.zig").notGiven(a, why) catch oom();
}

fn switchProblem(s: *AgySessions, a: Allocator, one: *Session, switch_: AgySwitch) ?[]const u8 {
    const flavor = s.o.flavor;
    if (switch_.model == null and switch_.agent_effort == null) return null;
    const listed: []const []const u8 = listed: {
        if (one.select(a, "model")) |sel| if (sel.choices.len > 0) break :listed pure.values(a, sel.choices);
        const out = a.alloc([]const u8, s.known.len) catch oom();
        for (s.known, out) |m, *o| o.* = a.dupe(u8, m.id) catch oom();
        break :listed out;
    };
    if (listed.len == 0) return pure.fmt(a, "{s} のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。", .{flavor.name});
    if (switch_.model) |m| if (!pure.contains(listed, m)) {
        return pure.fmt(a, "このモデルは、この working server の {s} にありません。", .{flavor.name});
    };
    const effort = switch_.agent_effort orelse return null;
    // The model the level is for: the one asked for, or the session's.
    const on: ?[]const u8 = switch_.model orelse one.info.model;
    const current: ?[]const u8 = if (one.select(a, "model")) |m| m.current else null;
    const levels: []const []const u8 = levels: {
        const m = on orelse break :levels flavor.levels;
        // The session's own, as the agent said them: none for a model without thought_level.
        if (pure.eqOpt(current, m)) {
            const sel = one.select(a, "thought_level") orelse break :levels &.{};
            break :levels pure.values(a, sel.choices);
        }
        for (s.known) |k| if (eq(k.id, m)) break :levels k.levels orelse flavor.levels;
        break :levels flavor.levels;
    };
    return if (pure.contains(levels, effort)) null else "この Effort は、このモデルでは選べません。";
}

// ---- "!" ------------------------------------------------------------------------------------------------------------

/// Runs a command typed after "!" (Flavor.shell) in the session's folder, with the person's shell, as Claude Code runs
/// one: the command and what it printed are shown in the conversation, and sent before the next message. The agent is
/// not started for it. "止める" ends it.
fn runShell(s: *AgySessions, arena: Allocator, id: []const u8, command: []const u8) Io.Cancelable!p.CommandResult {
    if (command.len == 0) return launched.failed("「!」のあとに、走らせるコマンドを書いてください。");
    var cwd: []const u8 = "";
    var serial: u64 = 0;
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return launched.failed(pure.NO_SESSION);
        if (one.turn != null or one.shell != null) {
            return launched.failed("作業中は「!」のコマンドを走らせられません。終わってから送ってください。");
        }
        cwd = arena.dupe(u8, one.info.cwd) catch oom();
        serial = one.serial;
    }
    const clean = terminal_env.ownCleanEnv(arena) catch oom();
    var shell: []const u8 = "/bin/sh";
    const env = arena.alloc(proc.EnvVar, clean.len) catch oom();
    for (clean, env) |v, *o| {
        o.* = .{ .name = v[0], .value = v[1] };
        if (eq(v[0], "SHELL") and v[1].len > 0) shell = v[1];
    }
    var child = proc.spawn(arena, s.io, .{
        .argv = &.{ shell, "-lc", command },
        .cwd = cwd,
        .env = env,
        .clear_env = true,
        // Its own group, ended whole by "止める" (with what it started).
        .own_group = true,
        .stdin = .ignore,
        .stdout = .pipe,
        .stderr = .pipe,
    }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => oom(),
        else => return launched.failed(pure.fmt(arena, "コマンドを走らせられませんでした：{s}", .{osError(arena, e) catch oom()})),
    };
    var out: Out = .{};
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse {
            child.signal(.KILL);
            child.deinit(s.io);
            return launched.failed(pure.NO_SESSION);
        };
        out.add(arena, one.flush());
        out.add(arena, one.recordText(.user, pure.fmt(arena, "<bash-input>{s}</bash-input>", .{command}), false));
        one.shell = child.pid;
        one.touch();
        one.status();
    }
    s.appended(id, out.entries.items);
    try s.save();
    s.changed();
    const owned_id = s.gpa.dupe(u8, id) catch oom();
    const owned_command = s.gpa.dupe(u8, command) catch oom();
    if (!s.spawn(shellTask, .{ s, owned_id, serial, owned_command, child })) {
        s.gpa.free(owned_id);
        s.gpa.free(owned_command);
        child.signal(.KILL);
        child.deinit(s.io);
    }
    return launched.result(true);
}

fn shellTask(s: *AgySessions, id: []const u8, serial: u64, command: []const u8, child_: proc.Child) Io.Cancelable!void {
    defer s.gpa.free(id);
    defer s.gpa.free(command);
    var child = child_;
    // Ended with the group when the task is canceled.
    errdefer child.signal(.KILL);
    defer child.deinit(s.io);
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();

    var buffer: Io.File.MultiReader.Buffer(2) = undefined;
    var multi: Io.File.MultiReader = undefined;
    multi.init(a, s.io, buffer.toStreams(), &.{ child.stdout.?, child.stderr.? });
    defer multi.batch.cancel(s.io);
    var stderr: ?[]const u8 = null;
    while (true) {
        multi.fill(4096, .none) catch |e| switch (e) {
            error.EndOfStream => break,
            error.Canceled => return error.Canceled,
            else => {
                stderr = @errorName(e);
                break;
            },
        };
    }
    const term = child.wait(s.io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => null,
    };
    const stopped = if (term) |t| t == .signal else false;
    const stdout = proc.utf8Lossy(a, multi.reader(0).buffered()) catch oom();
    const errors = stderr orelse proc.utf8Lossy(a, multi.reader(1).buffered()) catch oom();
    const said = pure.fmt(a, "<bash-stdout>{s}</bash-stdout><bash-stderr>{s}</bash-stderr>", .{
        pure.clip(a, stdout, pure.MAX_SHELL),
        pure.clip(a, errors, pure.MAX_SHELL),
    });
    var out: Out = .{};
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return;
        one.shell = null;
        out.add(a, one.recordText(.user, said, stopped));
        one.saved.shell_said.append(s.gpa, std.fmt.allocPrint(one.a(), "<bash-input>{s}</bash-input>\n{s}", .{ command, said }) catch oom()) catch oom();
        one.touch();
        one.status();
    }
    s.appended(id, out.entries.items);
    try s.save();
    s.changed();
}

// ---- sending --------------------------------------------------------------------------------------------------------

/// Sends what waits in the session's queue, one after the other.
pub fn sendWaiting(s: *AgySessions, id: []const u8) Io.Cancelable!void {
    while (true) {
        var arena = s.scratch();
        defer arena.deinit();
        const a = arena.allocator();
        var rpc: *AcpRpc = undefined;
        var given: AgyInput = undefined;
        var serial: u64 = 0;
        var prompt: u64 = 0;
        {
            s.lock();
            defer s.unlock();
            const one = s.get(id) orelse return;
            if (one.sending or one.holding > 0 or !one.connected() or one.saved.queue.items.len == 0) return;
            given = clone(a, one.saved.queue.orderedRemove(0)) catch oom();
            one.sending = true;
            one.prompts += 1;
            rpc = one.rpc.?.ref();
            serial = one.serial;
            prompt = one.prompts;
        }
        defer rpc.unref();
        // An input kept over a restart keeps its images' files, not their data.
        const images = a.dupe(session_mod.AgyImage, given.images) catch oom();
        given.images = images;
        if (try readImages(s, a, images)) |path| {
            notSent(s, a, id, serial, pure.fmt(a, "添付の画像を読めなかったため、この発言を送りませんでした：{s}", .{path}));
            {
                s.lock();
                defer s.unlock();
                if (s.session(id, serial)) |one| one.sending = false;
            }
            try s.save();
            continue;
        }
        const sent = sendPrompt(s, a, id, serial, rpc, given, prompt);
        {
            s.lock();
            defer s.unlock();
            if (s.session(id, serial)) |one| one.sending = false;
        }
        if (!sent) return;
        try s.save();
    }
}

/// Reads the data of the images that have none; the path of the one that cannot be read.
fn readImages(s: *AgySessions, a: Allocator, images: []session_mod.AgyImage) Io.Cancelable!?[]const u8 {
    for (images) |*image| {
        if (image.data.len > 0) continue;
        const bytes = fs.readText(a, s.io, image.path) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return image.path,
        };
        const encoder = std.base64.standard.Encoder;
        const out = a.alloc(u8, encoder.calcSize(bytes.len)) catch oom();
        image.data = encoder.encode(out, bytes);
    }
    return null;
}

/// An input that is not sent: the conversation says why.
fn notSent(s: *AgySessions, a: Allocator, id: []const u8, serial: u64, why: []const u8) void {
    var out: Out = .{};
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return;
        out.add(a, one.flush());
        out.add(a, one.recordText(.system, why, false));
    }
    log("an input to {s}'s session {s} was not sent: {s}", .{ s.o.flavor.name, id, why });
    if (out.entries.items.len > 0) s.appended(id, out.entries.items);
    s.changed();
}

/// Sends an input taken from the queue; false (and it goes back to the queue) when the agent no longer runs.
pub fn sendPrompt(s: *AgySessions, a: Allocator, id: []const u8, serial: u64, rpc: *AcpRpc, given: AgyInput, prompt: u64) bool {
    var blocks: std.ArrayList(Value) = .empty;
    var shown: std.ArrayList(p.TranscriptBlock) = .empty;
    var mentions: std.ArrayList([]const u8) = .empty;
    shown.append(a, undefined) catch oom();
    for (given.images) |image| {
        blocks.append(a, pure.obj(a, .{ .type = "image", .mimeType = image.mime_type, .data = image.data })) catch oom();
        shown.append(a, .image) catch oom();
        mentions.append(a, pure.fmt(a, "@{s}", .{image.path})) catch oom();
    }
    for (given.files) |file| {
        const base = std.fs.path.basename(file);
        const name = if (base.len == 0 or eq(base, "..")) file else base;
        blocks.append(a, pure.obj(a, .{ .type = "resource_link", .uri = pure.fileUri(a, file), .name = name })) catch oom();
        mentions.append(a, pure.fmt(a, "@{s}", .{file})) catch oom();
    }
    // The text (with the commands run after "!" before it) is added once the input is sure to be sent.
    // The text first, then the files sent, as @path lines (as the screen shows the files of Claude Code's input).
    const joined = std.mem.join(a, "\n", mentions.items) catch oom();
    const text = join2(a, given.text, joined);
    shown.items[0] = .{ .text = .{ .text = text } };
    // The agent's own commands after "/" are read from the whole of what is sent: nothing is told with one.
    const command = std.mem.startsWith(u8, given.text, "/");
    var out: Out = .{};
    var cwd: []const u8 = "";
    var named = false;
    var ran: []const u8 = "";
    var simplified = false;
    var due: ?[]const u8 = null;
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return false;
        // The agent ended since it was taken (onClosed): it waits for the agent to run again.
        if (!one.rpcIs(rpc) or !rpc.open()) {
            one.saved.queue.insert(s.gpa, 0, one.copy(given)) catch oom();
            return false;
        }
        ran = std.mem.join(a, "\n\n", one.saved.shell_said.items) catch oom();
        one.saved.shell_said.clearRetainingCapacity();
        out.add(a, one.flush());
        var said = one.record(.user, shown.items, false);
        // Sent while the agent works: it takes it into the turn going on, which goes on until it is answered. It is more
        // of that turn, as a message Claude Code takes in during its work is (queued).
        if (one.turn != null) if (said) |*e| {
            e.queued = true;
            const entries = one.saved.entries.items;
            if (entries.len > 0 and eq(entries[entries.len - 1].uuid, e.uuid)) entries[entries.len - 1].queued = true;
        };
        out.add(a, said);
        if (given.simplify) |on| {
            one.saved.simplify = on;
            one.info.simplify = if (on) true else null;
        }
        one.turn = prompt;
        one.last_said = null;
        one.spent = null;
        one.touch();
        one.status();
        if (one.saved.auto_name and one.saved.name == null) {
            if (thread.nameLine(given.text)) |line| if (dialogs.titleName(a, line) catch oom()) |n| {
                one.saved.name = one.dupe(n);
                one.info.name = one.saved.name;
                one.saved.auto_name = false;
                named = true;
            };
        }
        if (!command) if (one.saved.switched.due()) |tell| {
            due = @import("../session/input.zig").tellText(a, tell) catch oom();
            one.saved.switched.tell = null;
        };
        cwd = a.dupe(u8, one.info.cwd) catch oom();
        simplified = one.saved.simplify;
    }
    const sent = join2(a, ran, given.text);
    if (sent.len > 0) blocks.append(a, pure.obj(a, .{ .type = "text", .text = sent })) catch oom();
    // Not shown (it is not in what was recorded above).
    if (simplified and !command) {
        blocks.append(a, pure.obj(a, .{ .type = "text", .text = simplify.note(a) catch oom() })) catch oom();
    }
    if (due) |t| {
        blocks.append(a, pure.obj(a, .{ .type = "text", .text = simplify.noteOf(a, "orchestration", t) catch oom() })) catch oom();
    }
    if (out.entries.items.len > 0) s.appended(id, out.entries.items);
    s.o.vtable.event(s.o.ctx, pure.hookEvent(id, cwd, "UserPromptSubmit", pure.clip(a, given.text, pure.MAX_SUMMARY), null));
    if (named) log("named {s}'s session {s} after its first message", .{ s.o.flavor.name, id });
    s.changed();

    var params = pure.obj(a, .{ .sessionId = id });
    pure.put(a, &params, "prompt", pure.obj(a, blocks.items));
    // Sent from here, so that what is sent goes in the order it was taken; the answer is waited for apart.
    var pending: ?acp.Pending = null;
    switch (rpc.begin(a, "session/prompt", params) catch oom()) {
        .ok => |x| pending = x,
        // Only a connection that has ended refuses.
        .err => {},
    }
    const owned = s.gpa.dupe(u8, id) catch oom();
    if (!s.spawn(promptTask, .{ s, owned, serial, prompt, pending })) {
        s.gpa.free(owned);
        if (pending) |*x| x.deinit();
    }
    return true;
}

fn join2(a: Allocator, first: []const u8, second: []const u8) []const u8 {
    if (first.len == 0) return second;
    if (second.len == 0) return first;
    return std.mem.concat(a, u8, &.{ first, "\n\n", second }) catch oom();
}

fn promptTask(s: *AgySessions, id: []const u8, serial: u64, prompt: u64, pending_: ?acp.Pending) Io.Cancelable!void {
    defer s.gpa.free(id);
    var pending = pending_;
    defer if (pending) |*x| x.deinit();
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const got: ?acp.Answer = if (pending) |*x| x.wait(a, null) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
    } else null;
    const answer: acp.Answer = got orelse .{ .err = .{ .closed = pure.disconnected(a, s.o.flavor) } };
    try turnEnded(s, id, serial, prompt, answer);
}

pub fn turnEnded(s: *AgySessions, id: []const u8, serial: u64, prompt: u64, answer: acp.Answer) Io.Cancelable!void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var out: Out = .{};
    var ended: ?[]const u8 = null;
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return;
        // Answered at once as another prompt was sent while it ran: the turn goes on. The process ended: its end ends
        // the turn (onClosed), unless it has already come; then it ends here, as failed.
        if (one.turn != prompt or (answer == .err and answer.err == .closed and one.rpc != null)) return;
        out.add(a, one.flush());
        const cwd = one.info.cwd;
        switch (answer) {
            .ok => |v| if (pure.eqOpt(strAt(v, "stopReason"), "cancelled")) {
                out.add(a, one.recordText(.system, "割り込まれました", true));
                out.event(a, pure.hookEvent(id, cwd, "Stop", "割り込まれました", null));
            } else {
                const summary: ?[]const u8 = if (one.last_said) |t| pure.clip(a, t, pure.MAX_SUMMARY) else null;
                out.event(a, pure.hookEvent(id, cwd, "Stop", summary, null));
                ended = if (one.last_said) |t| a.dupe(u8, t) catch oom() else null;
            },
            .err => |e| {
                one.spent = spentOf(s, e);
                const m = pure.messageOf(a, s.o.flavor, e);
                out.add(a, one.recordError(m));
                out.event(a, pure.hookEvent(id, cwd, "StopFailure", pure.clip(a, m, pure.MAX_SUMMARY), null));
            },
        }
        one.turn = null;
        // What the agent still asks belongs to the turn that ended.
        one.pending.clearRetainingCapacity();
        one.touch();
        one.status();
    }
    if (answer == .err and pure.isCode(answer.err, -32000)) {
        var account: ?[]const u8 = null;
        {
            s.lock();
            defer s.unlock();
            if (s.get(id)) |one| {
                account = if (one.saved.account) |n| a.dupe(u8, n) catch oom() else null;
            }
        }
        s.o.vtable.loggedOut(s.o.ctx, account);
    }
    if (out.entries.items.len > 0) s.appended(id, out.entries.items);
    for (out.events.items) |e| s.o.vtable.event(s.o.ctx, e);
    if (ended) |reply| if (js.trim(reply).len > 0) s.o.vtable.turnEnded(s.o.ctx, id, reply);
    try s.save();
    s.changed();
}

fn spentOf(s: *AgySessions, e: pure.Failure) ?limits.Hit {
    if (e != .failed) return null;
    const f = e.failed;
    return switch (s.o.flavor.kind) {
        .codex => if (f.code == limits.CODEX_ACP_SPENT) .{} else null,
        .qwen => limits.qwenHit(f.message, f.data),
        else => null,
    };
}
