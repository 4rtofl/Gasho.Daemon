// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the agent says to the sessions over ACP, and what the person does to them (agy.zig's AgySessions; the parts of
//! antigravity.rs from appended to skills).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const p = @import("../proto/protocol.zig");
const pure = @import("agy_pure.zig");
const session_mod = @import("agy_session.zig");
const agy = @import("agy.zig");
const acp = @import("../codex/acp_rpc.zig");
const codex_acp = @import("../codex/codex_acp.zig");
const thread = @import("../codex/sessions_thread.zig");
const cards_of = @import("../visual/cards.zig");
const turns_mod = @import("../session/turns.zig");
const launched = @import("../session/launched.zig");
const orchestration = @import("../system/orchestration.zig");

const Value = json.Value;
const AgySessions = agy.AgySessions;
const AcpRpc = acp.AcpRpc;
const Incoming = agy.Incoming;
const Session = session_mod.Session;
const Out = session_mod.Out;
const Told = session_mod.Told;
const Entry = p.TranscriptEntry;
const oom = pure.oom;
const eq = pure.eq;
const eqOpt = pure.eqOpt;
const strAt = pure.strAt;

/// Tells the browsers of the entries appended to a session's conversation, and of the turns they began (after them).
pub fn appended(s: *AgySessions, id: []const u8, given: []const Entry) void {
    if (given.len == 0) return;
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const entries = a.dupe(Entry, clone(a, given) catch oom()) catch oom();
    // Checked without the lock (Cards.placed), and sent in the order they came here: what the agent says, the answers
    // to its prompts and the commands for the shell are on tasks of their own.
    var placed: cards_of.Placed = .{};
    var box: ?*session_mod.OrderBox = null;
    var in_order: ?cards_of.InOrder = null;
    {
        s.lock();
        defer s.unlock();
        if (s.get(id)) |one| {
            placed = one.saved.cards.placed(a, entries) catch oom();
            box = one.order.ref();
            in_order = one.order.order.place();
        }
    }
    defer if (box) |b| b.release(s.gpa);
    placed.attach(a, entries) catch oom();
    if (in_order) |o| o.wait(s.io);
    defer if (in_order) |o| o.release(s.io);
    var began: []const p.TranscriptTurn = &.{};
    const from_person = for (entries) |e| {
        if (e.role == .user) break true;
    } else false;
    if (from_person) {
        s.lock();
        defer s.unlock();
        if (s.get(id)) |one| {
            const all = turns_mod.turnsOf(a, one.whole(a)) catch oom();
            began = clone(a, turns_mod.begunBy(a, all, entries) catch oom()) catch oom();
        }
    }
    s.o.vtable.append(s.o.ctx, id, entries);
    for (began) |turn| s.o.vtable.turn(s.o.ctx, id, turn);
}

// ---- what the agent says --------------------------------------------------------------------------------------------

/// A message of the connection `rpc`. What it holds is valid during the call.
pub fn onIncoming(s: *AgySessions, rpc: *AcpRpc, m: Incoming) void {
    if (m == .closed) return onClosed(s, rpc);
    const about = agy.sessionOf(m);
    // What codex-acp tells of the account (as_codex): no session's.
    if (s.o.flavor.as_codex and m == .notification) {
        const n = m.notification;
        if (eq(n.method, "quota/status_update")) return s.takeQuota(rpc, n.params, false);
        if (eq(n.method, "auth/status_update")) return s.takeAuth(rpc, n.params);
    }
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const Found = struct { id: []const u8, serial: u64, child: ?[]const u8 };
    const found: ?Found = found: {
        s.lock();
        defer s.unlock();
        if (about) |id| {
            if (s.get(id)) |one| if (one.rpcIs(rpc)) {
                break :found .{ .id = a.dupe(u8, one.info.session_id) catch oom(), .serial = one.serial, .child = null };
            };
            // A subagent's: told as its parent's, whose process it runs in.
            for (s.sessions_.values()) |one| if (one.rpcIs(rpc) and one.children.contains(id)) {
                break :found .{ .id = a.dupe(u8, one.info.session_id) catch oom(), .serial = one.serial, .child = id };
            };
        }
        if (s.earlyOf(rpc)) |e| {
            s.hearEarly(e, m);
            return;
        }
        break :found null;
    };
    const f = found orelse {
        if (m == .request) rpc.respondError(m.request.id, -32601, "Method not found");
        return;
    };
    switch (m) {
        .notification => |n| if (eq(n.method, "session/update")) {
            const update = n.params.get("update") orelse return;
            if (f.child) |c| onChildUpdate(s, f.id, f.serial, c, update) else onUpdate(s, f.id, f.serial, update);
        },
        .request => |r| onRequest(s, rpc, f.id, f.serial, r.id, r.method, r.params),
        .closed => {},
    }
}

/// An update told to the session `id` as the agent sends it (tests).
pub fn onTestUpdate(s: *AgySessions, id: []const u8, update: Value) void {
    const serial = serial: {
        s.lock();
        defer s.unlock();
        break :serial s.get(id).?.serial;
    };
    onUpdate(s, id, serial, update);
}

fn nonBlank(t: ?[]const u8) ?[]const u8 {
    const x = t orelse return null;
    return if (js.trim(x).len > 0) x else null;
}

pub fn onUpdate(s: *AgySessions, id: []const u8, serial: u64, update: Value) void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var out: Out = .{};
    var commands: std.ArrayList([]const u8) = .empty;
    var changed = false;
    var learnt = false;
    var quiet = false;
    {
        s.lock();
        defer s.unlock();
        // A session, or a conversation being read (entriesOf).
        const one = s.session(id, serial) orelse s.reads.get(serial) orelse return;
        quiet = one.reading;
        const kind = strAt(update, "sessionUpdate") orelse "";
        const codex = s.o.flavor.as_codex;
        const said = eq(kind, "user_message_chunk");
        if (eq(kind, "agent_message_chunk") or said) {
            // What the person said is given back only by session/load.
            if (said and one.replay == null) return;
            const role: p.TranscriptEntryRole = if (said) .user else .assistant;
            const t = strAt(update.get("content") orelse return, "text") orelse return;
            // Another message (another messageId, as a replay tells each) is an entry of its own.
            const message = strAt(update, "messageId");
            const another = message != null and one.chunk_id != null and !eq(message.?, one.chunk_id.?);
            if (one.chunk) |r| if (r != role or another) out.add(a, one.flush());
            one.write(role, message, t);
        } else if (eq(kind, "tool_call") or eq(kind, "tool_call_update")) {
            onToolCall(s, a, one, id, update, &out, &commands) orelse return;
        } else if (eq(kind, "usage_update")) {
            const used = Value.asInt(update.get("used")) orelse 0;
            const size = Value.asInt(update.get("size")) orelse 0;
            if (size > 0) {
                const percent = @as(f64, @floatFromInt(used)) / @as(f64, @floatFromInt(size)) * 100.0;
                one.info.context = .{
                    .used = used,
                    .size = size,
                    .percent = std.math.clamp(@round(percent), 0.0, 100.0),
                    .at = util.nowMs(),
                };
                changed = true;
            }
        } else if (eq(kind, "session_info_update")) {
            if (nonBlank(strAt(update, "title"))) |t| {
                one.saved.title = one.dupe(t);
                one.info.title = one.saved.title;
                // Codex's title is the thread's name, as its app-server's thread/name/updated tells it.
                if (codex) {
                    one.saved.name = one.saved.title;
                    one.info.name = one.saved.title;
                    one.saved.auto_name = false;
                }
                changed = true;
            }
        } else if (codex and eq(kind, "cursor_update")) {
            // The end of the session (after:<turn>): a fork is made there (session-cursors.md). Those before a turn are
            // not used.
            const c = strAt(update, "cursorId") orelse "";
            if (std.mem.startsWith(u8, c, "after:")) {
                one.saved.end_cursor = one.dupe(c);
                if (one.replay != null) {
                    one.end_replayed = true;
                } else {
                    out.add(a, one.flush());
                    one.saved.end_at = one.saved.dropped + one.saved.entries.items.len;
                }
            }
        } else if (eq(kind, "available_commands_update")) {
            one.commands = one.copy(pure.commandsOf(a, update));
        } else if (codex and eq(kind, "compaction_update") and eqOpt(strAt(update, "status"), "completed")) {
            one.markCompacted(a, &out);
        } else if (codex and eq(kind, "subagent_update")) {
            const child_id = strAt(update, "sessionId") orelse return;
            const c = one.child(child_id);
            if (nonBlank(strAt(update, "title"))) |t| c.title = one.dupe(t);
            const state = update.get("state") orelse json.empty_object;
            const now = strAt(state, "state") orelse "";
            if ((eq(now, "running") or eq(now, "requires_action")) and !c.running) {
                c.running = true;
                c.said.clearRetainingCapacity();
                if (c.started_at == null) c.started_at = util.nowMs();
            } else if ((eq(now, "idle") or eq(now, "unknown")) and c.running) {
                const failed = if (strAt(state, "stopReason")) |r| !eq(r, "end_turn") else false;
                one.endChild(a, child_id, failed, &out);
            }
            one.background();
            changed = true;
        } else if (codex and eq(kind, "session_message")) {
            var parts: std.ArrayList([]const u8) = .empty;
            for (pure.arrayAt(update, "content")) |b| if (strAt(b, "text")) |t| parts.append(a, t) catch oom();
            const text = std.mem.join(a, "", parts.items) catch oom();
            const from = strAt(update, "senderSessionId") orelse "";
            const to = strAt(update, "recipientSessionId") orelse "";
            if (eq(from, id) and one.children.contains(to)) {
                // What it was first asked is what its call shows.
                const c = one.children.get(to).?;
                if (c.prompt == null) {
                    c.prompt = one.dupe(text);
                    one.callChild(a, to, &out);
                    one.background();
                    changed = true;
                }
            } else if (one.children.get(from)) |c| if (js.trim(text).len > 0) {
                c.said.clearRetainingCapacity();
                c.said.appendSlice(one.a(), text) catch oom();
            };
        } else if (eq(kind, "config_option_update")) {
            const config: Value = update.get("configOptions") orelse .null;
            const fresh = pure.withoutLevels(a, one.config);
            one.applyConfig(config, true);
            learnt = s.learnLocked(config, fresh);
            changed = true;
        } else if (eq(kind, "current_mode_update")) {
            const mode = strAt(update, "currentModeId") orelse return;
            const before: ?[]const u8 = if (one.mode(a)) |m| a.dupe(u8, m) catch oom() else null;
            one.setModeValue(mode);
            one.noteMode(before);
            changed = true;
        }
    }
    // A conversation being read is told to no one.
    if (quiet) return;
    if (out.entries.items.len > 0) appended(s, id, out.entries.items);
    for (commands.items) |c| s.o.vtable.command(s.o.ctx, id, c);
    for (out.events.items) |e| s.o.vtable.event(s.o.ctx, e);
    if (learnt) s.modelsLearnt();
    if (changed) s.changed();
}

/// A tool_call or tool_call_update (under the lock). Null: nothing of it, nor what follows, is told.
fn onToolCall(
    s: *AgySessions,
    a: Allocator,
    one: *Session,
    id: []const u8,
    given: Value,
    out: *Out,
    commands: *std.ArrayList([]const u8),
) ?void {
    const codex = s.o.flavor.as_codex;
    var update = given;
    const tool = strAt(update, "toolCallId") orelse return null;
    const status = strAt(update, "status");
    const failed = eqOpt(status, "failed");
    const ended = failed or eqOpt(status, "completed");
    // A web search shows once it has ended, with what its updates told so far: its start does not know yet what it
    // searches for.
    if (codex and (one.searching.contains(tool) or codex_acp.isWebSearch(update))) {
        const gop = one.searching.getOrPut(s.gpa, tool) catch oom();
        if (!gop.found_existing) {
            gop.key_ptr.* = one.dupe(tool);
            gop.value_ptr.* = json.empty_object;
        }
        if (update == .object) {
            for (update.object.keys(), update.object.values()) |k, v| {
                json.put(one.a(), gop.value_ptr, one.dupe(k), one.copy(v)) catch oom();
            }
        }
        if (!ended) {
            if (!one.told.contains(tool)) if (codex_acp.toolCall(a, gop.value_ptr.*) catch oom()) |call| {
                out.event(a, pure.toolEvent(a, id, one.info.cwd, "PreToolUse", call.name, call.summary));
                one.told.put(s.gpa, one.dupe(tool), .{ .name = one.dupe(call.name), .summary = one.dupe(call.summary) }) catch oom();
            };
            return {};
        }
        update = clone(a, gop.value_ptr.*) catch oom();
        _ = one.searching.swapRemove(tool);
    }
    if (pure.checkedCard(a, codex, update)) |input| one.saved.cards.called(s.gpa, tool, input) catch oom();
    if (ended) one.saved.cards.answered(s.gpa, tool, failed) catch oom();
    const block: ?p.TranscriptBlock = if (codex) codex_acp.toolUse(a, update) catch oom() else pure.toolUse(a, update);
    if (!one.tools.contains(tool) and !pure.preparing(update)) if (block) |b| {
        out.add(a, one.flush());
        one.tools.put(s.gpa, one.dupe(tool), {}) catch oom();
        if (codex) {
            if (!one.told.contains(tool)) if (codex_acp.toolCall(a, update) catch oom()) |call| {
                if (eq(call.name, "Bash") and eqOpt(strAt(update, "kind"), "execute")) {
                    if (strAt(call.input, "command")) |c| commands.append(a, c) catch oom();
                }
                out.event(a, pure.toolEvent(a, id, one.info.cwd, "PreToolUse", call.name, call.summary));
                one.told.put(s.gpa, one.dupe(tool), .{ .name = one.dupe(call.name), .summary = one.dupe(call.summary) }) catch oom();
            };
        } else if (pure.commandLine(update)) |c| commands.append(a, c) catch oom();
        out.add(a, one.record(.assistant, &.{b}, false));
    };
    if (ended) if (one.told.fetchSwapRemove(tool)) |was| {
        const end = if (failed) "PostToolUseFailure" else "PostToolUse";
        out.event(a, pure.toolEvent(a, id, one.info.cwd, end, was.value.name, was.value.summary));
    };
    const asking = for (one.asking.items) |c| {
        if (eq(c, tool)) break true;
    } else false;
    if (!ended and eqOpt(strAt(update, "name"), "ask_question") and !asking) {
        one.asking.append(s.gpa, one.dupe(tool)) catch oom();
    }
    if (ended and !one.results.contains(tool)) {
        one.results.put(s.gpa, one.dupe(tool), {}) catch oom();
        out.add(a, one.flush());
        var i: usize = 0;
        while (i < one.asking.items.len) {
            if (eq(one.asking.items[i], tool)) _ = one.asking.orderedRemove(i) else i += 1;
        }
        // The end of a call may not name its tool.
        const entries: []const Entry = if (one.replay) |r| r.items else one.saved.entries.items;
        const named: ?[]const u8 = named: {
            var n = entries.len;
            while (n > 0) {
                n -= 1;
                var k = entries[n].blocks.len;
                while (k > 0) {
                    k -= 1;
                    const b = entries[n].blocks[k];
                    if (b == .tool_use and eqOpt(b.tool_use.id, tool)) break :named b.tool_use.name;
                }
            }
            break :named null;
        };
        const whole = (if (named) |n| orchestration.isOnSubtasks(n) else false) or whole: {
            const input = update.get("rawInput") orelse break :whole false;
            const of = pure.gashoToolIn(input) orelse break :whole false;
            break :whole eq(of, orchestration.DELEGATE) or eq(of, orchestration.COLLECT);
        };
        var content = pure.resultText(a, update, if (whole) orchestration.MAX_ANSWER_SHOWN else pure.MAX_TOOL);
        if (one.answers.fetchSwapRemove(tool)) |kv| if (content.len == 0) {
            content = kv.value;
        };
        out.add(a, one.record(.user, &.{.{ .tool_result = .{ .content = content, .is_error = failed, .tool_use_id = tool } }}, false));
    }
    return {};
}

/// What a subagent of the session `id` says (as_codex): what it writes is kept for its result, and its tools are told as
/// the session's, as a session of Codex tells its subagents'.
fn onChildUpdate(s: *AgySessions, id: []const u8, serial: u64, child: []const u8, update: Value) void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    var out: Out = .{};
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return;
        const cwd = one.info.cwd;
        const c = one.children.get(child) orelse return;
        const kind = strAt(update, "sessionUpdate") orelse "";
        if (eq(kind, "agent_message_chunk")) {
            if (update.get("content")) |content| if (strAt(content, "text")) |t| c.said.appendSlice(one.a(), t) catch oom();
        } else if (eq(kind, "tool_call") or eq(kind, "tool_call_update")) {
            const tool = strAt(update, "toolCallId") orelse return;
            if (!c.told.contains(tool)) if (codex_acp.toolCall(a, update) catch oom()) |call| {
                out.event(a, pure.toolEvent(a, id, cwd, "PreToolUse", call.name, call.summary));
                c.told.put(s.gpa, one.dupe(tool), .{ .name = one.dupe(call.name), .summary = one.dupe(call.summary) }) catch oom();
            };
            const status = strAt(update, "status");
            const failed = eqOpt(status, "failed");
            if ((failed or eqOpt(status, "completed")) and !c.ended.contains(tool)) {
                c.ended.put(s.gpa, one.dupe(tool), {}) catch oom();
                if (c.told.get(tool)) |was| {
                    const end = if (failed) "PostToolUseFailure" else "PostToolUse";
                    out.event(a, pure.toolEvent(a, id, cwd, end, was.name, was.summary));
                }
            }
        }
    }
    for (out.events.items) |e| s.o.vtable.event(s.o.ctx, e);
}

fn onRequest(
    s: *AgySessions,
    rpc: *AcpRpc,
    id: []const u8,
    serial: u64,
    rid: Value,
    method: []const u8,
    params: Value,
) void {
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    // Gasho's own tools are not asked for here, for a flavor whose permissions tell them (mcp_server_in): gasho-daemon
    // asks the person about the screen tools itself, the orchestration tools let a subtask do no more than the session,
    // and the others change nothing. Codex's sessions without the orchestration tools still ask the person.
    if (s.o.flavor.mcp_server_in) |server_in| {
        if (eq(method, "session/request_permission") and (s.o.flavor.kind != .codex or s.orchestration(id) != null)) {
            if (pure.gashoToolAllowed(server_in, params)) |option| {
                rpc.respond(rid, pure.obj(a, .{ .outcome = .{ .outcome = "selected", .optionId = option } }));
                return;
            }
        }
    }
    const asked: ?pure.Asked = if (eq(method, "session/request_permission"))
        pure.permissionOf(a, s.io, s.o.flavor, params)
    else if (eq(method, "elicitation/create"))
        pure.questionOf(a, s.io, params)
    else {
        rpc.respondError(rid, -32601, "Method not found");
        return;
    };
    const got = asked orelse {
        rpc.respondError(rid, -32602, "Invalid params");
        return;
    };
    var out: Out = .{};
    var cwd: []const u8 = "";
    const tool = got.info.tool_name;
    {
        s.lock();
        defer s.unlock();
        const one = s.session(id, serial) orelse return;
        out.add(a, one.flush());
        // The call it asks for: by its id, or else the one ask_question running not asked for yet.
        const call: ?[]const u8 = switch (got.ask) {
            .permission => null,
            .question => strAt(params, "toolCallId") orelse call: {
                var i = one.asking.items.len;
                while (i > 0) {
                    i -= 1;
                    const c = one.asking.items[i];
                    if (one.answers.contains(c)) continue;
                    const taken = for (one.pending.values()) |q| {
                        if (eqOpt(q.tool, c)) break true;
                    } else false;
                    if (!taken) break :call c;
                }
                break :call null;
            },
        };
        const pending: session_mod.Pending = one.copy(session_mod.Pending{
            .id = rid,
            .info = got.info,
            .ask = got.ask,
            .tool = call,
            .questions = pure.questionsIn(a, params),
        });
        one.pending.put(s.gpa, pending.info.id, pending) catch oom();
        one.touch();
        one.status();
        cwd = a.dupe(u8, one.info.cwd) catch oom();
    }
    if (out.entries.items.len > 0) appended(s, id, out.entries.items);
    s.o.vtable.event(s.o.ctx, pure.hookEvent(id, cwd, "Notification", tool, tool));
    s.changed();
}

/// The process ended: what was under way ends with it; the next input starts it again.
fn onClosed(s: *AgySessions, rpc: *AcpRpc) void {
    // Detached from its relay as gasho-daemon ends: the relay goes on.
    if (s.exiting.load(.seq_cst)) return;
    var arena = s.scratch();
    defer arena.deinit();
    const a = arena.allocator();
    const Ended = struct { id: []const u8, out: Out };
    var ended: std.ArrayList(Ended) = .empty;
    var dropped: usize = 0;
    {
        s.lock();
        defer s.unlock();
        s.forgetEarly(rpc);
        var i: usize = 0;
        while (i < s.procs.items.len) {
            if (s.procs.items[i].rpc == rpc) {
                const x = s.procs.orderedRemove(i);
                if (x.account) |n| s.gpa.free(n);
                x.arena.deinit();
                s.gpa.destroy(x.arena);
                dropped += 1;
            } else i += 1;
        }
        // A shared process ran every session of its account.
        for (s.sessions_.values()) |one| {
            if (!one.rpcIs(rpc)) continue;
            // The connection's reference is let go of once the lock is: this runs on it.
            _ = one.takeRpc();
            dropped += 1;
            one.saved.relay = null;
            for (one.children.values()) |c| c.running = false;
            one.background();
            one.hibernated = true;
            one.pending.clearRetainingCapacity();
            var out: Out = .{};
            out.add(a, one.flush());
            const working = one.turn != null;
            one.turn = null;
            if (working) out.add(a, one.recordError(pure.disconnected(a, s.o.flavor)));
            one.status();
            if (working) out.event(a, pure.hookEvent(one.info.session_id, one.info.cwd, "StopFailure", pure.disconnected(a, s.o.flavor), null));
            ended.append(a, .{ .id = a.dupe(u8, one.info.session_id) catch oom(), .out = out }) catch oom();
        }
    }
    // The task that reads the connection still holds its own reference.
    while (dropped > 0) : (dropped -= 1) rpc.unref();
    if (ended.items.len == 0) return;
    for (ended.items) |e| {
        log("{s}'s process of the session {s} ended", .{ s.o.flavor.name, e.id });
        if (e.out.entries.items.len > 0) appended(s, e.id, e.out.entries.items);
        for (e.out.events.items) |ev| s.o.vtable.event(s.o.ctx, ev);
    }
    _ = s.spawn(saveTask, .{s});
    s.changed();
}

fn saveTask(s: *AgySessions) Io.Cancelable!void {
    try s.save();
}

// ---- what the person does -------------------------------------------------------------------------------------------

/// Answers a request of the agent; returns why it cannot be answered (in `arena`).
pub fn answer(
    s: *AgySessions,
    arena: Allocator,
    id: []const u8,
    permission_id: []const u8,
    decision: p.PermissionDecision,
    answers: ?[]const p.QuestionAnswer,
) ?[]const u8 {
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return pure.ANSWERED;
        const q = one.pending.getPtr(permission_id) orelse return pure.ANSWERED;
        const rpc = if (one.rpc) |r| (if (r.open()) r else null) else null;
        const open = rpc orelse return pure.disconnected(arena, s.o.flavor);
        const reply = switch (pure.replyOf(arena, q.ask, decision, answers)) {
            .ok => |v| v,
            .err => |e| return if (eq(e, pure.NO_ALWAYS)) pure.noAlways(arena, s.o.flavor) else e,
        };
        open.respond(q.id, reply);
        if (q.tool) |call| {
            const said = pure.answerText(arena, q.info, decision, answers);
            one.answers.put(s.gpa, call, one.dupe(said)) catch oom();
        }
        _ = one.pending.orderedRemove(permission_id);
        one.touch();
        one.status();
    }
    s.changed();
    return null;
}

/// Stops the turn (session/cancel); what the agent asks meanwhile is answered as cancelled.
pub fn interrupt(s: *AgySessions, arena: Allocator, id: []const u8) p.CommandResult {
    {
        var shell: ?i32 = null;
        {
            s.lock();
            defer s.unlock();
            const one = s.get(id) orelse return launched.failed(pure.NO_SESSION);
            // A command after "!": its process group is ended (the agent runs nothing meanwhile).
            shell = one.shell;
            if (shell == null) {
                const rpc = one.rpc orelse return launched.failed(pure.NOT_WORKING);
                if (!rpc.open() or one.turn == null) return launched.failed(pure.NOT_WORKING);
                rpc.notify("session/cancel", pure.obj(arena, .{ .sessionId = id }));
                for (one.pending.values()) |q| {
                    rpc.respond(q.id, pure.cancelled(arena, q.ask));
                    if (q.tool) |call| one.answers.put(s.gpa, call, pure.NOT_ANSWERED) catch oom();
                }
                one.pending.clearRetainingCapacity();
                one.status();
            }
        }
        if (shell) |group| killShell(group);
    }
    s.changed();
    return launched.result(true);
}

fn killShell(group: i32) void {
    if (group > 0) proc.killGroup(group, .KILL);
}

/// Renames the session in Gasho: ACP has no name for a conversation (agy's title stays as it gives it).
pub fn rename(s: *AgySessions, arena: Allocator, id: []const u8, name: []const u8) Io.Cancelable!p.CommandResult {
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return launched.failed(pure.NO_SESSION);
        one.saved.name = one.dupe(name);
        one.saved.auto_name = false;
        one.info.name = one.saved.name;
    }
    try s.save();
    s.changed();
    if (s.o.flavor.as_codex) try setTitle(s, arena, id, name);
    return launched.result(true);
}

/// Names a conversation of Codex in Codex too (session/set_title), so that its past conversations have the name: over the
/// session's process, else over its account's (a saved session is renamed without being loaded). One that cannot be is
/// left named in Gasho only.
pub fn setTitle(s: *AgySessions, arena: Allocator, id: []const u8, name: []const u8) Io.Cancelable!void {
    var rpc: ?*AcpRpc = null;
    var account: ?[]const u8 = null;
    {
        s.lock();
        defer s.unlock();
        const one = s.get(id) orelse return;
        if (one.rpc) |r| if (r.open()) {
            rpc = r.ref();
        };
        account = if (one.saved.account) |n| arena.dupe(u8, n) catch oom() else null;
    }
    const params = pure.obj(arena, .{ .sessionId = id, .title = name });
    var why: @import("../base/why.zig").Why = .{};
    var starting: ?AgySessions.Starting = null;
    defer if (starting) |st| st.deinit();
    const over: *AcpRpc = rpc orelse over: {
        // The account's process for sessions: a chat's conversation is in the same CODEX_HOME.
        const running = s.process(arena, account, false, &why) catch |e| switch (e) {
            error.OutOfMemory => oom(),
            error.Canceled => return error.Canceled,
            error.Failed => return log("could not name {s}'s session {s} in it {s}", .{ s.o.flavor.name, id, why.text }),
        };
        starting = running.starting;
        break :over running.starting.rpc;
    };
    defer if (rpc) |r| r.unref();
    const answered = over.request(arena, "session/set_title", params, pure.REQUEST_TIMEOUT) catch |e| switch (e) {
        error.OutOfMemory => oom(),
        error.Canceled => return error.Canceled,
    };
    switch (answered) {
        // Listed again with the name.
        .ok => {
            s.lock();
            defer s.unlock();
            @import("agy_reads.zig").clearListed(s);
        },
        .err => |e| log("could not name {s}'s session {s} in it {s}", .{ s.o.flavor.name, id, e.message() }),
    }
}

/// Removes the session from Gasho: closes its conversation (session/close) and ends its agent. agy has no way to delete
/// a conversation (session/delete): it stays with agy, among the folder's past conversations.
pub fn remove(s: *AgySessions, arena: Allocator, id_: []const u8) Io.Cancelable!p.CommandResult {
    const one = one: {
        s.lock();
        defer s.unlock();
        break :one s.take(id_) orelse return launched.failed(pure.NO_SESSION);
    };
    defer one.destroy();
    const id = arena.dupe(u8, id_) catch oom();
    if (one.shell) |group| killShell(group);
    if (one.rpc) |rpc| if (rpc.open()) {
        for (one.pending.values()) |q| rpc.respond(q.id, pure.cancelled(arena, q.ask));
        try s.letGo(id, rpc, true);
    };
    try s.save();
    s.o.vtable.event(s.o.ctx, pure.hookEvent(id, one.info.cwd, "SessionEnd", "removed", null));
    s.changed();
    return launched.result(true);
}

/// What can be typed after "/": the commands the agent listed for the session. In `arena`.
pub fn skills(s: *AgySessions, arena: Allocator, id: []const u8) p.CommandResult {
    s.lock();
    defer s.unlock();
    const one = s.get(id) orelse return launched.failed(pure.NO_SESSION);
    var result = launched.result(true);
    result.skills = clone(arena, one.commands) catch oom();
    return result;
}
