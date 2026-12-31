// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Running the agent of a session for a plugin and for a copy of it (daemon/session_run.rs): the session's agent, with
//! the environment of the session's account and connection.
//!
//! What it asks of the codex, agents and system areas goes through `Host`, which the daemon gives.

const std = @import("std");
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const plugin_runs = @import("../plugins/plugin_runs.zig");
const terminal_env = @import("terminal_env.zig");

pub const RunSpec = plugin_runs.RunSpec;
/// accounts.rs `Agent`: claude, codex or antigravity.
pub const Agent = protocol.AgentKind;

const NOT_THIS_AGENT = "このエージェントのセッションでは、プラグインからエージェントを動かせません。";
pub const NO_SESSION = @import("../system/orchestration.zig").no_session;

/// A session of Codex's. `account`: the one it was started with.
pub const CodexSession = struct { account: ?[]const u8 };
/// A session of an ACP agent's. `saved`: the account its saved entry names.
pub const AcpSession = struct { antigravity: bool, saved: ?[]const u8 };

/// What the rest of the daemon answers. What is returned is in `arena`.
pub const Host = struct {
    ctx: *anyopaque,
    claude_bin: []const u8,
    codex_bin: []const u8,
    agy_bin: []const u8,
    vtable: *const VTable,

    pub const VTable = struct {
        /// Null when Codex does not have the session.
        codexSession: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?CodexSession,
        /// Null when no ACP agent has the session.
        acpSession: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?AcpSession,
        /// daemon/accounts.rs `agy_account`.
        agyAccount: *const fn (ctx: *anyopaque, arena: Allocator, saved: ?[]const u8) Allocator.Error![]const u8,
        isTracked: *const fn (ctx: *anyopaque, id: []const u8) bool,
        /// daemon/accounts.rs `claude_account_of`.
        claudeAccountOf: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?[]const u8,
        defaultAccount: *const fn (ctx: *anyopaque, arena: Allocator, agent: Agent) Allocator.Error![]const u8,
        /// accounts.rs `usable`.
        usable: *const fn (ctx: *anyopaque, arena: Allocator, agent: Agent, account: []const u8, why: *Why) error{ Failed, OutOfMemory }!void,
        /// accounts.rs `prepare`: what the account adds to the environment.
        prepare: *const fn (ctx: *anyopaque, arena: Allocator, agent: Agent, account: []const u8) Allocator.Error![]const util.EnvVar,
    };
};

pub const SessionAgent = struct { agent: Agent, account: []const u8 };

/// The agent of a session and the account it runs with.
fn sessionAgent(h: Host, arena: Allocator, id: []const u8, why: *Why) error{ Failed, OutOfMemory }!SessionAgent {
    const v = h.vtable;
    if (try v.codexSession(h.ctx, arena, id)) |c| {
        return .{ .agent = .codex, .account = c.account orelse try v.defaultAccount(h.ctx, arena, .codex) };
    }
    if (try v.acpSession(h.ctx, arena, id)) |s| {
        if (!s.antigravity) return why.fail(arena, NOT_THIS_AGENT, .{});
        return .{ .agent = .antigravity, .account = try v.agyAccount(h.ctx, arena, s.saved) };
    }
    if (!v.isTracked(h.ctx, id)) return why.fail(arena, "{s}", .{NO_SESSION});
    const account = try v.claudeAccountOf(h.ctx, arena, id) orelse try v.defaultAccount(h.ctx, arena, .claude);
    return .{ .agent = .claude, .account = account };
}

/// `session_agent`, and whether its account can run now.
pub fn sessionRunnable(h: Host, arena: Allocator, id: []const u8, why: *Why) error{ Failed, OutOfMemory }!SessionAgent {
    const s = try sessionAgent(h, arena, id, why);
    try h.vtable.usable(h.ctx, arena, s.agent, s.account, why);
    return s;
}

/// Whether the plugins may run the agent of the session, as they are told it (plugin_run_wire). Rust's is always Some.
pub fn pluginRunWire(h: Host, arena: Allocator, id: []const u8) Allocator.Error!protocol.SessionRunWire {
    var why: Why = .{};
    _ = sessionRunnable(h, arena, id, &why) catch |e| switch (e) {
        error.Failed => return .{ .ok = false, .reason = why.text },
        error.OutOfMemory => return error.OutOfMemory,
    };
    return .{ .ok = true };
}

/// How to run the agent of the session for a plugin, or why it cannot run.
pub fn pluginRun(h: Host, arena: Allocator, id: []const u8, why: *Why) error{ Failed, OutOfMemory }!RunSpec {
    const s = try sessionRunnable(h, arena, id, why);
    return runSpec(h, arena, s.agent, s.account);
}

/// The program and environment of `agent` with `account`.
pub fn runSpec(h: Host, arena: Allocator, agent: Agent, account: []const u8) Allocator.Error!RunSpec {
    const program = switch (agent) {
        .claude => h.claude_bin,
        .codex => h.codex_bin,
        else => h.agy_bin,
    };
    var env: std.ArrayList(util.EnvVar) = .empty;
    try env.appendSlice(arena, try terminal_env.ownCleanEnv(arena));
    try env.append(arena, .{ "NO_COLOR", "1" });
    try env.appendSlice(arena, try h.vtable.prepare(h.ctx, arena, agent, account));
    return .{ .program = program, .env = env.items };
}

const testing = std.testing;

/// Claude Code's session s1, with what the accounts say set by the test.
const Fake = struct {
    refuses: ?[]const u8 = null,

    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }
    fn codexSession(_: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?CodexSession {
        return if (std.mem.eql(u8, id, "c1")) .{ .account = null } else null;
    }
    fn acpSession(_: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?AcpSession {
        if (std.mem.eql(u8, id, "a1")) return .{ .antigravity = true, .saved = "saved" };
        return if (std.mem.eql(u8, id, "q1")) .{ .antigravity = false, .saved = null } else null;
    }
    fn agyAccount(_: *anyopaque, _: Allocator, saved: ?[]const u8) Allocator.Error![]const u8 {
        return saved orelse "home";
    }
    fn isTracked(_: *anyopaque, id: []const u8) bool {
        return std.mem.eql(u8, id, "s1");
    }
    fn claudeAccountOf(_: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?[]const u8 {
        return null;
    }
    fn defaultAccount(_: *anyopaque, _: Allocator, _: Agent) Allocator.Error![]const u8 {
        return "home";
    }
    fn usable(ctx: *anyopaque, arena: Allocator, _: Agent, _: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
        if (of(ctx).refuses) |r| return why.fail(arena, "{s}", .{r});
    }
    fn prepare(_: *anyopaque, _: Allocator, _: Agent, _: []const u8) Allocator.Error![]const util.EnvVar {
        return &.{};
    }

    const vtable: Host.VTable = .{
        .codexSession = codexSession,
        .acpSession = acpSession,
        .agyAccount = agyAccount,
        .isTracked = isTracked,
        .claudeAccountOf = claudeAccountOf,
        .defaultAccount = defaultAccount,
        .usable = usable,
        .prepare = prepare,
    };

    fn host(f: *Fake) Host {
        return .{ .ctx = f, .claude_bin = "claude", .codex_bin = "codex", .agy_bin = "agy", .vtable = &vtable };
    }
};

test "a session of home runs claude code with gasho-daemon's environment cleaned" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var fake: Fake = .{};
    const h = fake.host();
    try testing.expectEqualDeep(protocol.SessionRunWire{ .ok = true }, try pluginRunWire(h, a, "s1"));
    var why: Why = .{};
    const spec = try pluginRun(h, a, "s1", &why);
    try testing.expectEqualStrings("claude", spec.program);
    try testing.expectEqualStrings("1", terminal_env.lookup(spec.env, "NO_COLOR").?);
    for ([_][]const u8{ "CLAUDE_CONFIG_DIR", "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_BASE_URL" }) |k|
        try testing.expect(terminal_env.lookup(spec.env, k) == null);
    try testing.expectError(error.Failed, pluginRun(h, a, "gone", &why));
    try testing.expectEqualStrings(NO_SESSION, why.text);
    try testing.expectEqualDeep(protocol.SessionRunWire{ .ok = false, .reason = NO_SESSION }, try pluginRunWire(h, a, "gone"));
}

test "codex and antigravity run their own programs; other acp agents run none" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var fake: Fake = .{};
    const h = fake.host();
    var why: Why = .{};
    try testing.expectEqualStrings("codex", (try pluginRun(h, a, "c1", &why)).program);
    try testing.expectEqualStrings("saved", (try sessionRunnable(h, a, "a1", &why)).account);
    try testing.expectError(error.Failed, pluginRun(h, a, "q1", &why));
    try testing.expectEqualStrings(NOT_THIS_AGENT, why.text);
    fake.refuses = "no";
    try testing.expectEqualDeep(protocol.SessionRunWire{ .ok = false, .reason = "no" }, try pluginRunWire(h, a, "s1"));
}
