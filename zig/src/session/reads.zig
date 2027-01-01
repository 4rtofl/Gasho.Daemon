// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the Gasho screen reads of the sessions (daemon/reads.rs): a page of a conversation, the plan's usage limits and
//! the skills. The folders, the files, Git and GitHub are the repo area's (it asks `folderOf`, `knownFolder` and
//! `mediaFolder` here); Antigravity's usage is theirs.

const std = @import("std");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const hub = @import("../core/hub.zig");
const Why = @import("../base/why.zig").Why;
const skills = @import("skills.zig");
const reading = @import("reading.zig");
const write_side = @import("write_side.zig");
const Central = @import("state.zig").Central;

pub const no_session = "このセッションは見つかりません。";
/// The account of this machine's own login (accounts.rs's HOME).
const home_account = "home";

/// transcript.get, session.skills and usage.get of Claude's account. Takes `in` and returns once it is answered.
pub fn onMessage(c: *Central, in: *hub.Incoming) Io.Cancelable!void {
    defer in.deinit();
    answer(c, in) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => log("a task failed: {t}", .{e}),
    };
}

fn answer(c: *Central, in: *hub.Incoming) !void {
    switch (in.msg) {
        .@"transcript.get" => |m| try reading.sendTranscriptPage(c, m.request_id, m.session_id, m.before, m.limit, m.turns == true),
        .@"session.skills" => |m| try sendSkills(c, m.request_id, m.session_id),
        .@"usage.get" => |m| try sendUsage(c, m.agent, m.account),
        else => unreachable,
    }
}

fn sendSkills(c: *Central, request_id: []const u8, session_id: []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    // Codex's sessions have none (answered in codex.rs).
    const info = try c.trackedSession(a, session_id) orelse {
        return c.d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = .{ .ok = false, .@"error" = no_session } } });
    };
    // The claude.ai account of the session's account, while sessions pick theirs; else home's, as before.
    const claude_json = try c.d.cfg.homeClaudeJson(a);
    const list = try skills.listSkills(a, c.io, .{
        .claude_dir = c.d.cfg.claude_dir,
        .claude_json = claude_json,
        .cwd = info.cwd,
        .worktree = info.worktree,
    });
    c.d.hub.send(.{ .@"command.result" = .{ .request_id = request_id, .result = .{ .ok = true, .skills = list } } });
}

fn sendUsage(c: *Central, agent: ?protocol.UsageAgent, account: ?[]const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(c.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    var usage: ?protocol.PlanUsage = null;
    var failed: ?[]const u8 = null;
    var codex: ?protocol.CodexLimits = null;
    var antigravity: ?protocol.AntigravityUsage = null;
    if (agent != null and agent.? == .codex) {
        codex = codex_daemon.usageLimits(c.d, a, account orelse home_account, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => u: {
                failed = why.text;
                break :u null;
            },
        };
    } else if (agent != null and agent.? == .antigravity) {
        // The other accounts are not ported (system area).
        if (account != null and !std.mem.eql(u8, account.?, home_account)) {
            failed = "このアカウントは保存されていません。";
        } else {
            antigravity = try agents.usageLimits(c.d, a);
        }
    } else if (agent != null and agent.? != .claude) {
        failed = "この種類のエージェントの使用量は読めません。";
    } else if (account != null and !std.mem.eql(u8, account.?, home_account)) {
        failed = "このアカウントは保存されていません。";
    } else {
        usage = c.plan_usage.read(a, account orelse home_account, try c.defaultClaudeEnv(a), &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => u: {
                failed = if (e == error.Failed) why.text else @errorName(e);
                break :u null;
            },
        };
    }
    if (failed) |f| log("could not read the plan's usage limits {s}", .{f});
    c.d.hub.send(.{ .usage = .{ .agent = agent, .account = account, .usage = usage, .codex = codex, .antigravity = antigravity, .@"error" = failed } });
}

/// The folder a session is in, when it is known now (in `a`).
pub fn knownFolder(c: *Central, a: Allocator, session_id: []const u8) !?[]const u8 {
    if (codex_daemon.cwdOf(c.d, a, session_id) orelse agents.cwdOf(c.d, a, session_id)) |cwd| return cwd;
    return c.cwdOf(a, session_id);
}

/// As knownFolder, waiting for the first refresh when it is not.
pub fn folderOf(c: *Central, a: Allocator, session_id: []const u8) !?[]const u8 {
    if (try knownFolder(c, a, session_id)) |f| return f;
    const info = try c.trackedSession(a, session_id) orelse return null;
    return info.cwd;
}

/// The folder whose files a conversation may show: the session's, or that of a session started from Gasho.
pub fn mediaFolder(c: *Central, a: Allocator, session_id: []const u8) !?[]const u8 {
    if (try knownFolder(c, a, session_id)) |f| return f;
    return write_side.folderOfStarted(c, a, session_id);
}
