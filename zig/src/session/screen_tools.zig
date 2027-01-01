// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The screen tools of the sessions (daemon/screen.rs, 4rtofl/Gasho.Epic#782): what gasho-daemon does with them.
//! `gasho-daemon mcp` passes each call over the control socket (op screen.call), naming its session by the key it was
//! started with: a key is made at each start of an agent and bound to the session once its id is known. The call is
//! decided (visual/senju.zig: Access.decide), sent to the Gasho server (screen.request) and answered with what
//! gasho-senju answers (screen.result). The Gasho server tells the Senjus (senju) and relays the person's operations:
//! answers to the questions asked here (permission.answer), screen.grant and screen.revoke. Every call is recorded as
//! an operation (a hook event Gasho:screen.<command>), which Gasho shows with the others.
//!
//! The control socket only calls the tools: nothing there makes a grant or changes a Senju's policy.
//!
//! What it asks of the rest of the daemon goes through `Host`.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const hubs = @import("../core/hub.zig");
const control = @import("../core/control.zig");
const orchestration = @import("../system/orchestration.zig");
const senju = @import("../visual/senju.zig");
const tools = senju.tools;
const session_args = @import("session_args.zig");
const permissions = @import("permissions.zig");

/// The keys of the sessions, kept in the state folder: a restart of gasho-daemon (an update) leaves the sessions'
/// servers with the keys they were started with.
pub const KEYS_FILE = "screen-keys.json";

const ORCHESTRATION_NAMES = [3][]const u8{ "orchestration_roster", orchestration.DELEGATE, orchestration.COLLECT };

/// What the rest of the daemon does for the screen tools.
pub const Host = struct {
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// The current id of the session Gasho started that had the id `id` (managed().find).
        managedSessionId: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?[]const u8,
        /// Whether the id is a session's of Codex or of an ACP agent.
        codexOrAcpHas: *const fn (ctx: *anyopaque, id: []const u8) bool,
        emitSessions: *const fn (ctx: *anyopaque) void,
        /// Puts `line` into the session, as the control socket's input. Null, or why it could not.
        tell: *const fn (ctx: *anyopaque, arena: Allocator, request_id: []const u8, session_id: []const u8, line: []const u8) Allocator.Error!?[]const u8,
    };
};

/// A call waiting for screen.result.
const Slot = struct {
    done: Io.Event = .unset,
    arena: std.heap.ArenaAllocator,
    result: ?protocol.ScreenResult = null,
};

/// What gasho-daemon keeps of the screen tools: the Senjus and grants (in memory only), the sessions' keys, the calls
/// waiting for screen.result, and the questions whose calls stopped waiting.
pub const ScreenTools = struct {
    gpa: Allocator,
    io: Io,
    hub: *hubs.Hub,
    /// The daemon's background tasks.
    tasks: *Io.Group,
    host: Host,
    state_dir: []const u8,
    machine_id: []const u8,
    keys_file: []const u8,
    /// Guards what follows. Nothing is awaited while it is held.
    mutex: Io.Mutex = .init,
    access: senju.Access,
    /// How long a call waits for the person's answer (the tests shorten it).
    answer_wait: Io.Duration = tools.ANSWER_WAIT,
    keys: std.array_hash_map.String([]const u8) = .empty,
    results: std.array_hash_map.String(*Slot) = .empty,
    late: std.array_hash_map.String(void) = .empty,

    pub fn create(
        gpa: Allocator,
        io: Io,
        hub: *hubs.Hub,
        tasks: *Io.Group,
        host: Host,
        state_dir: []const u8,
        machine_id: []const u8,
    ) Allocator.Error!*ScreenTools {
        const s = try gpa.create(ScreenTools);
        errdefer gpa.destroy(s);
        s.* = .{
            .gpa = gpa,
            .io = io,
            .hub = hub,
            .tasks = tasks,
            .host = host,
            .state_dir = state_dir,
            .machine_id = machine_id,
            .keys_file = try std.fs.path.join(gpa, &.{ state_dir, KEYS_FILE }),
            .access = .init(gpa, io),
        };
        errdefer s.destroy();
        try s.load();
        return s;
    }

    pub fn destroy(s: *ScreenTools) void {
        const gpa = s.gpa;
        for (s.keys.keys(), s.keys.values()) |k, v| {
            gpa.free(k);
            gpa.free(v);
        }
        s.keys.deinit(gpa);
        s.results.deinit(gpa);
        for (s.late.keys()) |k| gpa.free(k);
        s.late.deinit(gpa);
        s.access.deinit(gpa);
        gpa.free(s.keys_file);
        gpa.destroy(s);
    }

    /// A file that cannot be read, or is not a map of strings, is no key.
    fn load(s: *ScreenTools) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = fs.readFile(a, s.io, s.keys_file) catch return;
        const v = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return,
        };
        if (v != .object) return;
        for (v.object.values()) |x| if (x != .string) return;
        for (v.object.keys(), v.object.values()) |k, x| try s.put(k, x.string);
    }

    fn put(s: *ScreenTools, key: []const u8, session_id: []const u8) Allocator.Error!void {
        const value = try s.gpa.dupe(u8, session_id);
        errdefer s.gpa.free(value);
        const got = try s.keys.getOrPut(s.gpa, key);
        if (got.found_existing) {
            s.gpa.free(got.value_ptr.*);
        } else {
            got.key_ptr.* = try s.gpa.dupe(u8, key);
        }
        got.value_ptr.* = value;
    }

    /// Under `mutex`.
    fn save(s: *ScreenTools) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var o: json.Object = .empty;
        for (s.keys.keys(), s.keys.values()) |k, v| try o.put(a, k, .{ .string = v });
        const text = try json.stringifyAlloc(a, .{ .object = o });
        const tmp = try fs.tmpWithExtension(a, s.keys_file, "json.tmp");
        fs.replace(s.io, s.keys_file, tmp, text, .{ .remove_on_error = false }) catch |e| {
            const why = @import("../base/why.zig").osError(a, e) catch @errorName(e);
            log("could not save {s} {s}", .{ s.keys_file, why });
        };
    }

    /// Whether the sessions started now are given the screen tools: while the Gasho server has told of a Senju.
    pub fn ready(s: *ScreenTools) bool {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        return s.access.devices().len > 0;
    }

    /// The session a key names, from now on.
    pub fn bindKey(s: *ScreenTools, key: []const u8, session_id: []const u8) Allocator.Error!void {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        if (s.keys.get(key)) |have| if (std.mem.eql(u8, have, session_id)) return;
        try s.put(key, session_id);
        try s.save();
    }

    /// A key for a start of an agent with the screen tools. In `arena`.
    pub fn makeKey(s: *ScreenTools, arena: Allocator, session_id: ?[]const u8) Allocator.Error!session_args.ScreenEnv {
        const key = try permissions.randomUuid(arena, s.io);
        if (session_id) |id| try s.bindKey(key, id);
        return .{ .key = key, .socket = try control.controlSocketOf(arena, s.state_dir) };
    }

    /// The keys, as the agents' sessions are given them.
    pub fn screenKeys(s: *ScreenTools) session_args.ScreenKeys {
        const F = struct {
            fn make(ctx: *anyopaque, arena: Allocator, session: ?[]const u8) Allocator.Error!?session_args.ScreenEnv {
                return try of(ctx).makeKey(arena, session);
            }
            fn bind(ctx: *anyopaque, key: []const u8, session: []const u8) void {
                of(ctx).bindKey(key, session) catch |e| log("could not bind the key of a session: {t}", .{e});
            }
            fn of(ctx: *anyopaque) *ScreenTools {
                return @ptrCast(@alignCast(ctx));
            }
        };
        return .{ .ctx = s, .makeFn = F.make, .bindFn = F.bind };
    }

    /// The session a key names now: by the id it was bound to, which a session of Claude Code may have had before
    /// /clear.
    pub fn sessionOfKey(s: *ScreenTools, arena: Allocator, key: []const u8) Allocator.Error!?[]const u8 {
        const id = id: {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            break :id try arena.dupe(u8, s.keys.get(key) orelse return null);
        };
        if (s.host.vtable.codexOrAcpHas(s.host.ctx, id)) return id;
        return s.host.vtable.managedSessionId(s.host.ctx, arena, id);
    }

    /// The questions and grants of the screen tools in the sessions sent, and the end of the sessions no longer there.
    /// What is added to them is in `arena`.
    pub fn withScreen(s: *ScreenTools, arena: Allocator, sessions: []protocol.SessionInfo) Allocator.Error!void {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        for (try s.access.sessions(arena)) |id| {
            for (sessions) |x| {
                if (std.mem.eql(u8, x.session_id, id)) break;
            } else _ = s.access.endSession(id);
        }
        for (sessions) |*x| {
            x.screen_grants = if (try s.access.grantsOf(arena, x.session_id)) |g| try clone(arena, g) else null;
            const asked = try s.access.questionsOf(arena, x.session_id);
            if (asked.len > 0) {
                x.permission_requests = try std.mem.concat(arena, protocol.PermissionRequestInfo, &.{
                    x.permission_requests orelse &.{},
                    try clone(arena, asked),
                });
            }
        }
    }

    /// The questions of the screen tools open for the session. In `arena`.
    pub fn questions(s: *ScreenTools, arena: Allocator, session_id: []const u8) Allocator.Error![]const protocol.PermissionRequestInfo {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        return clone(arena, try s.access.questionsOf(arena, session_id));
    }

    // ---- the messages of the Gasho server ----

    /// The Gasho server's messages of the screen tools: false for another, which is not touched. What `m` points to is
    /// not kept.
    pub fn onHubMessage(s: *ScreenTools, m: protocol.HubToDaemon) Allocator.Error!bool {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        switch (m) {
            .senju => |x| try s.onSenju(a, x.devices),
            .@"screen.result" => |x| try s.onResult(x.request_id, x.result),
            .@"screen.grant" => |x| {
                var r: protocol.CommandResult = .{ .ok = true };
                if (x.level == .unrecognized) {
                    r = .{ .ok = false, .@"error" = "この段は、この版の gasho-daemon には分かりません。" };
                } else {
                    {
                        s.mutex.lockUncancelable(s.io);
                        defer s.mutex.unlock(s.io);
                        try s.access.grant(x.session_id, x.device, x.level);
                    }
                    log("{s}: may {s} the screens of {s} (screen.grant)", .{ x.session_id, senju.levelWords(x.level), x.device });
                    s.host.vtable.emitSessions(s.host.ctx);
                }
                s.reply(x.request_id, r);
            },
            .@"screen.revoke" => |x| {
                {
                    s.mutex.lockUncancelable(s.io);
                    defer s.mutex.unlock(s.io);
                    _ = s.access.revoke(x.session_id, x.device);
                }
                log("{s}: may no longer use the screens of {s} (screen.revoke)", .{ x.session_id, x.device });
                s.host.vtable.emitSessions(s.host.ctx);
                s.reply(x.request_id, .{ .ok = true });
            },
            .@"permission.answer" => |x| {
                if (!std.mem.startsWith(u8, x.permission_id, senju.QUESTION_PREFIX)) return false;
                const r = try s.answerQuestion(a, x.session_id, x.permission_id, x.decision, x.message);
                s.reply(x.request_id, r);
            },
            else => return false,
        }
        return true;
    }

    fn reply(s: *ScreenTools, request_id: []const u8, r: protocol.CommandResult) void {
        s.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = r } });
    }

    fn onResult(s: *ScreenTools, request_id: []const u8, result: protocol.ScreenResult) Allocator.Error!void {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        const got = s.results.fetchSwapRemove(request_id) orelse return;
        got.value.result = try clone(got.value.arena.allocator(), result);
        got.value.done.set(s.io);
    }

    fn onSenju(s: *ScreenTools, arena: Allocator, devices: []const protocol.SenjuInfo) Allocator.Error!void {
        const changed = changed: {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            break :changed try s.access.setDevices(arena, devices, s.machine_id);
        };
        if (changed.sessions.len > 0)
            log("the grants of the screen tools of {s} changed with the Senjus", .{try std.mem.join(arena, ", ", changed.sessions)});
        s.host.vtable.emitSessions(s.host.ctx);
    }

    fn answerQuestion(
        s: *ScreenTools,
        arena: Allocator,
        session_id: []const u8,
        id: []const u8,
        decision: protocol.PermissionDecision,
        message: ?[]const u8,
    ) Allocator.Error!protocol.CommandResult {
        var why: Why = .{};
        const Asked = struct { name: []const u8, level: protocol.ScreenLevel };
        var asked: ?Asked = null;
        const waited = waited: {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            if (s.access.question(id)) |q| {
                const name = if (s.access.device(q.device)) |d| d.name else q.device;
                asked = .{ .name = try arena.dupe(u8, name), .level = q.level };
            }
            break :waited s.access.answer(arena, session_id, id, decision, message, &why) catch |e| switch (e) {
                error.Failed => return .{ .ok = false, .@"error" = why.text },
                error.OutOfMemory => return error.OutOfMemory,
            };
        };
        s.host.vtable.emitSessions(s.host.ctx);
        const late = late: {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            const got = s.late.fetchSwapRemove(id) orelse break :late false;
            s.gpa.free(got.key);
            break :late true;
        };
        if (asked) |q| if (!waited and late) {
            // The call stopped waiting: the session is told in a line.
            try s.tellLate(session_id, try lateLine(arena, q.name, q.level, decision, message));
        };
        return .{ .ok = true };
    }

    const Telling = struct {
        arena: std.heap.ArenaAllocator,
        tools: *ScreenTools,
        session_id: []const u8,
        line: []const u8,

        fn run(t: *Telling) Io.Cancelable!void {
            const s = t.tools;
            defer {
                var arena = t.arena;
                arena.deinit();
                s.gpa.destroy(t);
            }
            const a = t.arena.allocator();
            const id = std.fmt.allocPrint(a, "screen-late-{s}", .{permissions.randomUuid(a, s.io) catch return}) catch return;
            const failed = s.host.vtable.tell(s.host.ctx, a, id, t.session_id, t.line) catch return;
            if (failed) |e| log("could not tell {s} the answer about the screens: {s}", .{ t.session_id, e });
        }
    };

    fn tellLate(s: *ScreenTools, session_id: []const u8, line: []const u8) Allocator.Error!void {
        const t = try s.gpa.create(Telling);
        t.* = .{ .arena = .init(s.gpa), .tools = s, .session_id = "", .line = "" };
        errdefer {
            t.arena.deinit();
            s.gpa.destroy(t);
        }
        t.session_id = try t.arena.allocator().dupe(u8, session_id);
        t.line = try t.arena.allocator().dupe(u8, line);
        s.tasks.concurrent(s.io, Telling.run, .{t}) catch |e| {
            log("a task failed: {t}", .{e});
            t.arena.deinit();
            s.gpa.destroy(t);
        };
    }

    // ---- a call of a screen tool (the control socket's screen.call) ----

    /// A call of a screen tool from `gasho-daemon mcp`: the answer to tools/call, as `{ok: true, result}`. `req` is as
    /// `parseCall` gave it. In `arena`.
    pub fn call(s: *ScreenTools, arena: Allocator, req: json.Value) !json.Value {
        const tool = util.strOf(req.get("tool")) orelse "";
        const key = util.strOf(req.get("key")) orelse "";
        const args = req.get("arguments") orelse json.Value{ .object = .empty };
        const answer = if (try s.sessionOfKey(arena, key)) |session|
            try s.callTool(arena, session, tool, args)
        else
            try tools.textAnswer(arena, "Gasho が、このセッションを見分けられません（gasho-daemon がこのセッションを知らないか、セッションが終わりました）。Gasho からセッションを開き直すと使えます。", true);
        return json.from(arena, .{ .ok = true, .result = answer });
    }

    fn callTool(s: *ScreenTools, arena: Allocator, session: []const u8, tool: []const u8, args: json.Value) !json.Value {
        if (std.mem.eql(u8, tool, tools.DEVICES)) {
            try s.sendRecord(arena, session, tool, "端末の一覧");
            return tools.textAnswer(arena, try s.devicesText(arena, session), false);
        }
        if (std.mem.eql(u8, tool, tools.WAIT)) {
            const seconds = std.math.clamp(json.Value.asFloat(args.get("seconds")) orelse 2.0, 0.0, tools.MAX_WAIT_SECONDS);
            try s.sendRecord(arena, session, tool, try std.fmt.allocPrint(arena, "待つ {d} 秒", .{seconds}));
            try s.io.sleep(.fromNanoseconds(@intFromFloat(seconds * std.time.ns_per_s)), .awake);
            return tools.textAnswer(arena, try std.fmt.allocPrint(arena, "{d} 秒待ちました。画面は撮っていません（screen_screenshot で撮ります）。", .{seconds}), false);
        }
        var why: Why = .{};
        const parsed = tools.commandOf(arena, tool, args, &why) catch |e| switch (e) {
            error.Failed => return tools.textAnswer(arena, why.text, true),
            error.OutOfMemory => return error.OutOfMemory,
        };
        var device: []const u8 = undefined;
        var name: []const u8 = undefined;
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            const d = s.access.pick(arena, parsed.device, &why) catch |e| switch (e) {
                error.Failed => return tools.textAnswer(arena, why.text, true),
                error.OutOfMemory => return error.OutOfMemory,
            };
            device = try arena.dupe(u8, d.id);
            name = try arena.dupe(u8, d.name);
        }
        const r = try s.command(arena, session, device, parsed.command);
        const outcome = if (r.refused) |f|
            try std.fmt.allocPrint(arena, "断られた（{s}）", .{refusalWords(f.kind)})
        else
            "済み";
        try s.sendRecord(arena, session, tool, try std.fmt.allocPrint(arena, "{s}: {s} → {s}", .{
            name, try commandSummary(arena, parsed.command), outcome,
        }));
        return tools.answerOf(arena, parsed.command, name, r);
    }

    /// Decides the command, asks the person when it must, and sends it: its result, or why it was refused.
    fn command(s: *ScreenTools, arena: Allocator, session: []const u8, device: []const u8, cmd: protocol.ScreenCommand) !protocol.ScreenResult {
        const level = senju.levelOf(cmd);
        const me: protocol.ScreenSession = .{ .machine = s.machine_id, .session_id = session };
        // Once again after "notAllowed": the Gasho server has no record of the person's leave (it forgot it when
        // gasho-daemon connected again), so the person is asked again.
        for (0..2) |attempt| {
            const decided = decided: {
                s.mutex.lockUncancelable(s.io);
                defer s.mutex.unlock(s.io);
                break :decided try s.access.decide(arena, me, device, level, util.nowMs());
            };
            const permission_id: ?[]const u8 = switch (decided) {
                .refused => |r| return refused(r),
                .go => |p| p,
                .ask => |q| permission: {
                    if (q.new) {
                        log("{s}: asking whether it may {s} the screens of {s}", .{ session, senju.levelWords(level), device });
                        s.host.vtable.emitSessions(s.host.ctx);
                    }
                    defer q.answer.release();
                    const answer = q.answer.wait(s.io, arena, s.answer_wait) catch |e| switch (e) {
                        error.Timeout => {
                            var name = device;
                            {
                                s.mutex.lockUncancelable(s.io);
                                defer s.mutex.unlock(s.io);
                                const kept = try s.gpa.dupe(u8, q.id);
                                const got = try s.late.getOrPut(s.gpa, kept);
                                if (got.found_existing) s.gpa.free(kept);
                                if (s.access.device(device)) |d| name = try arena.dupe(u8, d.name);
                            }
                            return refused(senju.refusal(.failed, try senju.waitingReason(arena, name, level)));
                        },
                        error.Withdrawn => return refused(senju.refusal(.failed, "確認が取り下げられました。")),
                        error.Canceled => return error.Canceled,
                        error.OutOfMemory => return error.OutOfMemory,
                    };
                    switch (answer) {
                        .once => |p| break :permission p,
                        .always => break :permission null,
                        .denied => |m| return refused(senju.refusal(.denied, try deniedReason(arena, m))),
                        .gone => |r| return refused(r),
                    }
                },
            };
            const r = try s.sendRequest(arena, session, device, cmd, permission_id);
            if (attempt == 0) if (r.refused) |f| if (f.kind == .notAllowed) {
                log("{s}: the Gasho server has no leave for the screens of {s}; asking again", .{ session, device });
                {
                    s.mutex.lockUncancelable(s.io);
                    defer s.mutex.unlock(s.io);
                    s.access.forgetDevice(session, device);
                }
                s.host.vtable.emitSessions(s.host.ctx);
                continue;
            };
            return r;
        }
        return refused(senju.refusal(.notAllowed, "Gasho サーバーが、この呼び出しを許しませんでした。"));
    }

    fn sendRequest(
        s: *ScreenTools,
        arena: Allocator,
        session: []const u8,
        device: []const u8,
        cmd: protocol.ScreenCommand,
        permission_id: ?[]const u8,
    ) !protocol.ScreenResult {
        if (!s.hub.connected())
            return refused(senju.refusal(.offline, "gasho-daemon が Gasho サーバーにつながっていません。少し待ってから、もう一度呼びます。"));
        const request_id = try std.fmt.allocPrint(arena, "screen-{s}", .{try permissions.randomUuid(arena, s.io)});
        var slot: Slot = .{ .arena = .init(s.gpa) };
        defer slot.arena.deinit();
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            try s.results.put(s.gpa, request_id, &slot);
        }
        // Gone before `slot` is.
        defer {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            _ = s.results.swapRemove(request_id);
        }
        s.hub.send(.{ .@"screen.request" = .{
            .command = cmd,
            .device = device,
            .permission_id = permission_id,
            .request_id = request_id,
            .session_id = session,
        } });
        slot.done.waitTimeout(s.io, .{ .duration = .{ .raw = tools.RESULT_WAIT, .clock = .awake } }) catch |e| switch (e) {
            error.Timeout => {},
            error.Canceled => return error.Canceled,
        };
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            if (slot.result) |r| return try clone(arena, r);
        }
        return refused(senju.refusal(.failed, "Gasho サーバーから答えが来ませんでした。少し待ってから、もう一度呼びます。"));
    }

    fn sendRecord(s: *ScreenTools, arena: Allocator, session: []const u8, tool: []const u8, summary: []const u8) Allocator.Error!void {
        s.hub.send(.{ .hook = .{ .event = try record(arena, session, tool, summary) } });
    }

    /// screen_devices' answer: the Senjus, their screens, and what this session may do with each.
    fn devicesText(s: *ScreenTools, arena: Allocator, session: []const u8) Allocator.Error![]const u8 {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        return devicesTextOf(arena, &s.access, s.access.devices(), session);
    }
};

fn devicesTextOf(
    arena: Allocator,
    access: *const senju.Access,
    devices: []const protocol.SenjuInfo,
    session: []const u8,
) Allocator.Error![]const u8 {
    if (devices.len == 0) return "Gasho に登録された Senju（画面を見せる端末）はありません。";
    var lines: std.ArrayList([]const u8) = .empty;
    for (devices) |d| {
        const state = if (d.stopped == true)
            "止められている"
        else if (d.needs_human) |h|
            try std.fmt.allocPrint(arena, "人の操作を待っている（{s}）", .{h})
        else if (!d.connected)
            "つながっていない"
        else
            "使える";
        const policy = switch (d.policy) {
            .off => "使わせない",
            .ask => "毎回聞く",
            .view => "見るのは聞かない",
            .operate => "聞かずに操作させる",
            .unrecognized => "?",
        };
        const granted = if (access.granted(session, d.id)) |l|
            try std.fmt.allocPrint(arena, "、このセッションは{s}ことを許されている", .{senju.levelWords(l)})
        else
            "";
        try lines.append(arena, try std.fmt.allocPrint(arena, "- {s}（device: {s}）：{s}、設定は「{s}」{s}", .{ d.name, d.id, state, policy, granted }));
        for (d.screens) |x| {
            const name = if (x.name) |n| try std.fmt.allocPrint(arena, "（{s}）", .{n}) else "";
            try lines.append(arena, try std.fmt.allocPrint(arena, "  - 画面 {s}{s}：{d}x{d} 画素{s}", .{
                x.id, name, x.width, x.height,
                if (x.primary == true) "、主の画面" else "",
            }));
        }
    }
    return std.mem.join(arena, "\n", lines.items);
}

fn refused(r: protocol.ScreenRefusal) protocol.ScreenResult {
    return .{ .refused = r };
}

fn deniedReason(arena: Allocator, message: ?[]const u8) Allocator.Error![]const u8 {
    if (message) |m| return std.fmt.allocPrint(arena, "利用者が断りました。利用者の言葉：「{s}」。このセッションでは、もう聞きません。画面を使わずに進めるか、利用者に頼みます。", .{m});
    return "利用者が断りました。このセッションでは、もう聞きません。画面を使わずに進めるか、利用者に頼みます。";
}

/// The line a session is told when the answer comes after its call stopped waiting.
fn lateLine(arena: Allocator, name: []const u8, level: protocol.ScreenLevel, decision: protocol.PermissionDecision, message: ?[]const u8) Allocator.Error![]const u8 {
    const words = senju.levelWords(level);
    const what = switch (decision) {
        .allow => try std.fmt.allocPrint(arena, "1 回だけ許しました。次の 1 回の呼び出しで{s}ことができます", .{words}),
        .always => try std.fmt.allocPrint(arena, "このセッションのあいだ許しました。もう一度呼べば{s}ことができます", .{words}),
        else => what: {
            const m = @import("../base/js.zig").trim(message orelse "");
            if (m.len == 0) break :what "断りました";
            break :what try std.fmt.allocPrint(arena, "断りました（「{s}」）", .{m});
        },
    };
    return std.fmt.allocPrint(arena, "（Gasho）利用者が、{s}の画面を{s}ことを{s}。", .{ name, words, what });
}

/// An operation's record, as the Gasho server keeps the hooks.
fn record(arena: Allocator, session_id: []const u8, tool: []const u8, summary: []const u8) Allocator.Error!protocol.HookEvent {
    const short = if (std.mem.startsWith(u8, tool, "screen_")) tool["screen_".len..] else tool;
    return .{
        .session_id = session_id,
        .event = try std.fmt.allocPrint(arena, "Gasho:screen.{s}", .{short}),
        .at = util.nowMs(),
        .tool_name = tool,
        .summary = try util.clip(arena, summary, 300),
    };
}

/// What a command does, for its record.
pub fn commandSummary(arena: Allocator, c: protocol.ScreenCommand) Allocator.Error![]const u8 {
    return switch (c) {
        .screenshot => "撮る",
        .zoom => |x| std.fmt.allocPrint(arena, "拡大 ({d}, {d}) {d}x{d}", .{ x.x, x.y, x.width, x.height }),
        .click => |x| if (x.count != null and x.count.? > 1)
            std.fmt.allocPrint(arena, "押す ({d}, {d}) ×{d}", .{ x.x, x.y, x.count.? })
        else
            std.fmt.allocPrint(arena, "押す ({d}, {d})", .{ x.x, x.y }),
        .type_text => |x| std.fmt.allocPrint(arena, "打つ「{s}」", .{try util.clip(arena, x.text, 80)}),
        .key => |x| std.fmt.allocPrint(arena, "キー {s}", .{x.keys}),
        .scroll => |x| std.fmt.allocPrint(arena, "スクロール ({d}, {d}) {d}, {d}", .{ x.x, x.y, x.dx, x.dy }),
        .move => |x| std.fmt.allocPrint(arena, "動かす ({d}, {d})", .{ x.x, x.y }),
        .drag => |x| std.fmt.allocPrint(arena, "ドラッグ ({d}, {d}) → ({d}, {d})", .{ x.x, x.y, x.to_x, x.to_y }),
        .unrecognized => "?",
    };
}

pub fn refusalWords(kind: protocol.ScreenRefusalKind) []const u8 {
    return switch (kind) {
        .stopped => "止まっている",
        .offline => "つながっていない",
        .policy => "使わせない設定",
        .denied => "断られた",
        .held => "ほかのセッションが操作中",
        .needsHuman => "人の操作を待っている",
        .unsupported => "できない命令",
        .notAllowed => "許可が無い",
        .failed, .unrecognized => "失敗",
    };
}

/// An op of the control socket that calls a tool (screen.call, or orchestration.call): its fields checked (it comes
/// from another process). For core/control.zig's `Handler.parse_screen`.
pub fn parseCall(arena: Allocator, op: []const u8, fields: json.Object, why: *Why) error{ Failed, OutOfMemory }!json.Value {
    const key = util.strOf(fields.get("key")) orelse return why.fail(arena, "key must be a string", .{});
    const tool = util.strOf(fields.get("tool")) orelse return why.fail(arena, "tool must be a string", .{});
    const names: []const []const u8 = if (std.mem.eql(u8, op, tools.CALL_OP)) &tools.NAMES else &ORCHESTRATION_NAMES;
    for (names) |n| {
        if (std.mem.eql(u8, n, tool)) break;
    } else return why.fail(arena, "unknown tool of {s}: {s}", .{ op, tool });
    var arguments: json.Value = .{ .object = .empty };
    if (fields.get("arguments")) |v| switch (v) {
        .null => {},
        .object => arguments = v,
        else => return why.fail(arena, "arguments must be an object", .{}),
    };
    var out: json.Object = .empty;
    try out.put(arena, "op", .{ .string = op });
    try out.put(arena, "key", .{ .string = key });
    try out.put(arena, "tool", .{ .string = tool });
    try out.put(arena, "arguments", arguments);
    return .{ .object = out };
}

test {
    _ = @import("screen_tools_tests.zig");
}
