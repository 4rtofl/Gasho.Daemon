// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex over codex-acp: the sessions of AgySessions (antigravity.rs), which is not ported. No session of it can exist,
//! so what asks about one answers none. What starts one or reads from codex-acp is reached only while the setting
//! codex-acp is on and codex-acp is found, and panics.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Daemon = @import("../core/daemon.zig").Daemon;
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const managed = @import("../session/managed.zig");

pub const Error = error{ Failed, OutOfMemory, Canceled };
pub const Started = struct { session_id: []const u8, warning: ?[]const u8 };
pub const ChatFolder = struct { ctx: *anyopaque, call: *const fn (*anyopaque, []const u8) bool };

pub fn has(_: *Daemon, _: []const u8) bool {
    return false;
}

pub fn wake(_: *Daemon, _: []const u8) void {}

/// None: no session of it has run, and its models are not read.
pub fn models(_: *Daemon, _: Allocator) ?[]const p.AgentModel {
    return null;
}

pub fn sessions(_: *Daemon, _: Allocator) []const p.SessionInfo {
    return &.{};
}

pub fn start(
    _: *Daemon,
    _: Allocator,
    _: []const u8,
    _: ?[]const u8,
    _: ?[]const u8,
    _: ?[]const u8,
    _: ?p.AgentDefault,
    _: ?p.SessionParent,
    _: bool,
    _: managed.StartOptions,
    _: ?[]const u8,
    _: *Why,
) Error!Started {
    @panic("unported: codex-acp (AgySessions::start)");
}

pub fn fork(_: *Daemon, _: Allocator, _: []const u8, _: []const u8, _: ?[]const u8, _: *Why) Error![]const u8 {
    @panic("unported: codex-acp (AgySessions::fork)");
}

pub fn reopen(_: *Daemon, _: Allocator, _: []const u8, _: ChatFolder, _: ?[]const u8, _: *Why) Error![]const u8 {
    @panic("unported: codex-acp (AgySessions::reopen)");
}

pub fn historyAs(_: *Daemon, _: Allocator, _: []const u8, _: bool, _: ?[]const u8) Error![]const p.PastConversation {
    @panic("unported: codex-acp (AgySessions::history_as)");
}

pub fn readModels(_: *Daemon, _: Allocator, _: []const u8, _: ?[]const u8, _: *Why) Error!void {
    @panic("unported: codex-acp (AgySessions::read_models)");
}

/// accounts.rs's read_codex_quota: the quota of the account, on a process of codex-acp.
pub fn readCodexQuota(_: *Daemon, _: Allocator, _: []const u8, _: *Why) Error!?p.CodexLimits {
    @panic("unported: codex-acp (Accounts::read_codex_quota)");
}
