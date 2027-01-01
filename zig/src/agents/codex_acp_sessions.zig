// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex over codex-acp: the sessions of AgySessions (antigravity.rs) of the flavor agy.CODEX, as codex/daemon.zig
//! asks them. Its AgySessions is agents.State.codex_acp, made by daemon.zig. Without it (the tests that do not start
//! this area) no session of codex-acp exists, so what asks about one answers none.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Daemon = @import("../core/daemon.zig").Daemon;
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const managed = @import("../session/managed.zig");
const agy = @import("agy.zig");
const reads = @import("agy_reads.zig");

const AgySessions = agy.AgySessions;

pub const Error = agy.Error;
pub const Started = agy.Started;
pub const ChatFolder = reads.ChatFolder;

const NOT_MADE = "Codex の codex-acp のセッションは用意されていません。";

fn made(d: *Daemon) ?*AgySessions {
    return d.agents.codex_acp;
}

pub fn has(d: *Daemon, id: []const u8) bool {
    return if (made(d)) |s| s.has(id) else false;
}

pub fn wake(d: *Daemon, id: []const u8) void {
    if (made(d)) |s| s.wake(id);
}

/// The models codex-acp offers, once read.
pub fn models(d: *Daemon, arena: Allocator) ?[]const p.AgentModel {
    return if (made(d)) |s| s.models(arena) else null;
}

pub fn sessions(d: *Daemon, arena: Allocator) []const p.SessionInfo {
    return if (made(d)) |s| s.sessions(arena) else &.{};
}

pub fn start(
    d: *Daemon,
    arena: Allocator,
    cwd: []const u8,
    name: ?[]const u8,
    effort: ?[]const u8,
    model: ?[]const u8,
    defaults: ?p.AgentDefault,
    parent: ?p.SessionParent,
    chat: bool,
    options: managed.StartOptions,
    account: ?[]const u8,
    why: *Why,
) Error!Started {
    const s = made(d) orelse return why.fail(arena, NOT_MADE, .{});
    return s.start(arena, .{
        .cwd = cwd,
        .name = name,
        .effort = effort,
        .model = model,
        .defaults = defaults,
        .parent = parent,
        .chat = chat,
        .options = options,
        .account = account,
    }, why);
}

pub fn fork(d: *Daemon, arena: Allocator, id: []const u8, name: []const u8, account: ?[]const u8, why: *Why) Error![]const u8 {
    const s = made(d) orelse return why.fail(arena, NOT_MADE, .{});
    return s.fork(arena, id, name, account, why);
}

pub fn reopen(d: *Daemon, arena: Allocator, id: []const u8, chat_folder: ChatFolder, account: ?[]const u8, why: *Why) Error![]const u8 {
    const s = made(d) orelse return why.fail(arena, NOT_MADE, .{});
    return s.reopen(arena, id, chat_folder, account, why);
}

pub fn historyAs(d: *Daemon, arena: Allocator, folder: []const u8, subfolders: bool, account: ?[]const u8) Error![]const p.PastConversation {
    const s = made(d) orelse return &.{};
    return s.historyAs(arena, folder, subfolders, account);
}

pub fn readModels(d: *Daemon, arena: Allocator, folder: []const u8, account: ?[]const u8, why: *Why) Error!void {
    const s = made(d) orelse return why.fail(arena, NOT_MADE, .{});
    return s.readModels(folder, account, arena, why);
}

/// What codex-acp told of an account's quota; `limits` null: it tells none.
pub const Quota = struct { limits: ?p.CodexLimits };

/// daemon.rs's quota of an account, read on codex-acp's process of it while one runs. Null: none does, and the usage
/// limits are read on Codex's app-server. (unported: accounts (Accounts::read_codex_quota reads them on a process of
/// codex-acp of the account's own first; that is the accounts' to start.))
pub fn readCodexQuota(d: *Daemon, arena: Allocator, account: []const u8, why: *Why) Error!?Quota {
    const s = made(d) orelse return null;
    const read = try s.readLimitsNow(arena, account, why) orelse return null;
    return .{ .limits = read.limits };
}
