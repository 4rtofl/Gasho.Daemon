// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Ties the parts of the write side together: what asleep.zig asks of the parts that start, type and keep accounts, and
//! what the screen tools ask of the daemon.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const accounts_area = @import("../system/accounts_area.zig");
const protocol = @import("../proto/protocol.zig");
const launched = @import("launched.zig");
const Launched = launched.Launched;
const CommandResult = launched.CommandResult;
const launch = @import("launch.zig");
const input = @import("input.zig");
const asleep = @import("asleep.zig");
const switching = @import("switching.zig");
const start_types = @import("start_types.zig");
const stopping = @import("stopping.zig");
const managed = @import("managed.zig");
const screen_tools = @import("screen_tools.zig");

pub const Wiring = struct {
    l: *Launched,
    host: switching.Host,

    pub fn create(l: *Launched) !*Wiring {
        const w = try l.gpa.create(Wiring);
        w.* = .{ .l = l, .host = input.switchHost(l) };
        l.asleep.host = .{ .ctx = w, .vtable = &asleep_vtable };
        return w;
    }

    /// The keys of the screen tools and the questions they ask; after the hub exists.
    pub fn startScreens(w: *Wiring) !void {
        const l = w.l;
        const d = l.d;
        const s = try screen_tools.ScreenTools.create(l.gpa, l.io, d.hub, &d.tasks, .{ .ctx = w, .vtable = &screen_vtable }, d.cfg.state_dir, d.cfg.machine_id);
        l.screens = s;
        l.screen_keys = s.screenKeys();
        l.screen_ready.store(s.ready(), .seq_cst);
    }

    pub fn destroy(w: *Wiring) void {
        if (w.l.screens) |s| s.destroy();
        w.l.screens = null;
        w.l.gpa.destroy(w);
    }
};

fn of(ctx: *anyopaque) *Wiring {
    return @ptrCast(@alignCast(ctx));
}

fn startClaude(ctx: *anyopaque, a: Allocator, dir: []const u8, rc_name: []const u8, o: start_types.ClaudeStart, terminal: ?[]const u8) anyerror!start_types.StartResult {
    return launch.startClaude(of(ctx).l, a, dir, rc_name, o, terminal);
}

fn claudeListed(ctx: *anyopaque, a: Allocator, terminal: []const u8, pid: i64, dir: []const u8, rc_name: []const u8, o: start_types.ClaudeStart) anyerror!start_types.StartResult {
    return launch.claudeListed(of(ctx).l, a, terminal, pid, dir, rc_name, &o);
}

fn endClaude(ctx: *anyopaque, a: Allocator, m: *const managed.ManagedSession, session_id: []const u8) anyerror!void {
    try launch.endClaude(of(ctx).l, a, m, session_id);
}

fn answerResumeQuestion(ctx: *anyopaque, a: Allocator, terminal: []const u8, why: *Why) anyerror!bool {
    return switch (try launch.answerResumeQuestion(of(ctx).l, a, terminal)) {
        .answered => true,
        .none => false,
        .failed => why.fail(a, "the question about resuming did not take the answer", .{}),
    };
}

fn typeInput(ctx: *anyopaque, a: Allocator, terminal: []const u8, text: []const u8, why: *Why) anyerror!switching.TypeResult {
    return input.typeInput(of(ctx).l, a, terminal, text, false, false, null, why);
}

fn flushWaitingInputs(ctx: *anyopaque) void {
    input.flushWaitingInputs(of(ctx).l);
}

fn currentStatus(ctx: *anyopaque, a: Allocator, pid: i64) anyerror!?protocol.SessionStatus {
    return stopping.currentStatus(of(ctx).l, a, pid);
}

fn switchingOf(ctx: *anyopaque) *const switching.Host {
    return &of(ctx).host;
}

fn accountToStart(ctx: *anyopaque, a: Allocator, kind: protocol.AgentKind, asked: ?[]const u8, had: ?[]const u8, why: *Why) anyerror![]const u8 {
    return accounts_area.accountToStart(of(ctx).l.d, a, kind, asked, had, why);
}

fn hasAccount(ctx: *anyopaque, id: []const u8) bool {
    const x = accounts_area.of(of(ctx).l.d) orelse return std.mem.eql(u8, id, "home");
    return x.has(.claude, id);
}

fn isApi(ctx: *anyopaque, id: []const u8) bool {
    const x = accounts_area.of(of(ctx).l.d) orelse return false;
    return x.isApi(id);
}

fn loggedIn(ctx: *anyopaque, id: []const u8) anyerror!bool {
    const d = of(ctx).l.d;
    const x = accounts_area.of(d) orelse return true;
    var arena: std.heap.ArenaAllocator = .init(d.gpa);
    defer arena.deinit();
    return x.loggedIn(arena.allocator(), .claude, id);
}

fn reactionThatStarted(ctx: *anyopaque, a: Allocator, id: []const u8) anyerror!?[]const u8 {
    const w: *Wiring = @ptrCast(@alignCast(ctx));
    return @import("../system/automations_run.zig").reactionThatStarted(w.l.d, a, id);
}

/// Codex's sessions are not ported: there is no Codex to have the conversation (daemon/codex.rs without one).
fn resumeCodex(ctx: *anyopaque, a: Allocator, id: []const u8, account: ?[]const u8) anyerror!CommandResult {
    _ = .{ ctx, a, id, account };
    return .{ .ok = false, .@"error" = @import("history.zig").NO_RECORD };
}

const asleep_vtable: asleep.Host.VTable = .{
    .startClaude = startClaude,
    .claudeListed = claudeListed,
    .endClaude = endClaude,
    .answerResumeQuestion = answerResumeQuestion,
    .typeInput = typeInput,
    .flushWaitingInputs = flushWaitingInputs,
    .currentStatus = currentStatus,
    .switching = switchingOf,
    .accountToStart = accountToStart,
    .hasAccount = hasAccount,
    .isApi = isApi,
    .loggedIn = loggedIn,
    .reactionThatStarted = reactionThatStarted,
    .resumeCodex = resumeCodex,
};

fn managedSessionId(ctx: *anyopaque, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    const m = try of(ctx).l.found(a, id) orelse return null;
    return m.session_id;
}

/// No session of Codex's or of an ACP agent exists until they are ported.
fn codexOrAcpHas(ctx: *anyopaque, id: []const u8) bool {
    _ = .{ ctx, id };
    return false;
}

fn emitSessions(ctx: *anyopaque) void {
    of(ctx).l.c.emitSessions();
}

fn tell(ctx: *anyopaque, a: Allocator, request_id: []const u8, session_id: []const u8, line: []const u8) Allocator.Error!?[]const u8 {
    const r = input.inputFrom(of(ctx).l, a, request_id, session_id, line, .{}, &.{}, .control) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return "could not type it into the session",
    };
    return r.@"error";
}

const screen_vtable: screen_tools.Host.VTable = .{
    .managedSessionId = managedSessionId,
    .codexOrAcpHas = codexOrAcpHas,
    .emitSessions = emitSessions,
    .tell = tell,
};
