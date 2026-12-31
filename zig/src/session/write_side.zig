// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! unported: the sessions Gasho starts and types into (launch.rs, managed.rs, asleep.rs, stopping.rs, answering.rs).
//! The read side calls these where the Rust version reads what that side keeps. Until that side is ported this daemon
//! starts no session, so there is nothing kept and each function answers as the Rust one does with an empty list.
//! The work that ports them replaces the bodies (the names are those of the Rust functions). A managed.json left by the
//! Rust daemon is not read: its sessions are listed as ones opened outside Gasho, and `init` says so.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const sessions = @import("sessions.zig");
const transcript = @import("transcript.zig");
const Central = @import("state.zig").Central;

/// Says so once when managed.json has sessions that are not taken.
pub fn warnOfKept(gpa: Allocator, io: Io, state_dir: []const u8) void {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const file = std.fs.path.join(a, &.{ state_dir, "managed.json" }) catch return;
    const text = (fs.readFileIfExists(a, io, file) catch return) orelse return;
    const v = json.parse(a, text) catch return;
    const n = if (json.Value.asArray(v)) |l| l.len else if (json.Value.asArray(v.get("sessions"))) |l| l.len else 0;
    if (n > 0) log("unported: {s} keeps {d} sessions started from Gasho, which are listed as ones opened outside it", .{ file, n });
}

/// ManagedSessions::has.
pub fn has(c: *Central, id: []const u8) bool {
    _ = c;
    _ = id;
    return false;
}

/// The name Gasho gave a managed session, in `arena`.
pub fn nameOf(c: *Central, arena: Allocator, id: []const u8) ?[]const u8 {
    _ = c;
    _ = arena;
    _ = id;
    return null;
}

/// launched_view: those Gasho is starting or removing are left out, and those it started carry what it keeps.
pub fn view(c: *Central, arena: Allocator, list: []protocol.SessionInfo) []protocol.SessionInfo {
    _ = c;
    _ = arena;
    return list;
}

pub const Counted = struct { id: []const u8, forked_at: ?i64 };

/// The sessions whose tokens are counted: those started from Gasho.
pub fn countedSessions(c: *Central, arena: Allocator) []const Counted {
    _ = c;
    _ = arena;
    return &.{};
}

/// Whether the session is hibernated (asleep.rs).
pub fn sleeping(c: *Central, id: []const u8) bool {
    _ = c;
    _ = id;
    return false;
}

pub fn hibernatedRow(c: *Central, row: sessions.AgentRow) bool {
    _ = c;
    _ = row;
    return false;
}

pub fn hibernatedIds(c: *Central, arena: Allocator) []const []const u8 {
    _ = c;
    _ = arena;
    return &.{};
}

/// The account a session was started with; null: the default one.
pub fn claudeAccountOf(c: *Central, id: []const u8) ?[]const u8 {
    _ = c;
    _ = id;
    return null;
}

/// Whether launch is following sessions that changed ids (following_new_ids).
pub fn followingNewIds(c: *Central) bool {
    _ = c;
    return false;
}

pub fn followNewIds(c: *Central, rows: []const sessions.AgentRow) void {
    _ = c;
    _ = rows;
}

pub fn afterRefresh(c: *Central, rows: []const sessions.AgentRow) void {
    _ = c;
    _ = rows;
}

/// read_managed_screens_of.
pub fn readScreens(c: *Central, only: ?[]const []const u8) void {
    _ = c;
    _ = only;
}

pub fn flushWaitingInputs(c: *Central) void {
    _ = c;
}

pub fn sawWork(c: *Central, id: []const u8) void {
    _ = c;
    _ = id;
}

/// remember (asleep.rs): the effort level and the time of scheduled work, kept for a managed session.
pub fn remember(c: *Central, id: []const u8, effort: ?protocol.EffortLevel, scheduled_at: ?i64) void {
    _ = c;
    _ = id;
    _ = effort;
    _ = scheduled_at;
}

/// after_tail (busy.rs): a managed session takes the name Claude Code recorded, or one from its first message. Returns
/// whether the session changed.
pub fn afterTail(c: *Central, id: []const u8, named: bool, custom_title: ?[]const u8, title: ?[]const u8) bool {
    _ = c;
    _ = id;
    _ = named;
    _ = custom_title;
    _ = title;
    return false;
}

/// note_plan: a managed session is in the permission mode `mode`.
pub fn notePlan(c: *Central, id: []const u8, mode: []const u8, before: ?[]const u8) void {
    _ = c;
    _ = id;
    _ = mode;
    _ = before;
}

pub fn forgetStoppedTurn(c: *Central, id: []const u8) void {
    _ = c;
    _ = id;
}

pub fn subtaskStopped(c: *Central, id: []const u8) void {
    _ = c;
    _ = id;
}

pub fn commanderEnded(c: *Central, id: []const u8, failed: bool) void {
    _ = c;
    _ = id;
    _ = failed;
}

pub fn automationTurnEnded(c: *Central, id: []const u8, payload: json.Value) void {
    _ = c;
    _ = id;
    _ = payload;
}

pub fn noteEndedTurn(c: *Central, id: []const u8, payload: json.Value) void {
    _ = c;
    _ = id;
    _ = payload;
}

/// told_with_prompt: what is told Claude with a message of a session Gasho started.
pub fn toldWithPrompt(c: *Central, arena: Allocator, payload: json.Value) ?json.Value {
    _ = c;
    _ = arena;
    _ = payload;
    return null;
}

/// session.list: the sessions Gasho started, under the names `claude agents` shows.
pub fn controlSessions(c: *Central, arena: Allocator) Allocator.Error!json.Value {
    _ = c;
    _ = arena;
    return .{ .array = .empty };
}

/// The folder a session was started in, also by an id it had before /clear.
/// Whether a session's temporary folder is still needed by what gasho-daemon keeps of it (hibernated sessions).
pub fn claudeTmpNeeded(c: *Central, id: []const u8) bool {
    _ = c;
    _ = id;
    return false;
}

/// The attachment folders whose files the conversation of a session started from Gasho may show.
pub fn attachmentDirs(c: *Central, arena: Allocator, id: []const u8) Allocator.Error![]const []const u8 {
    _ = .{ c, arena, id };
    return &.{};
}

/// Whether a session is being started inside `top`.
pub fn startingInside(c: *Central, top: []const u8) bool {
    _ = .{ c, top };
    return false;
}

/// Whether a message is scheduled to be sent to the session.
pub fn hasScheduled(c: *Central, info: protocol.SessionInfo) bool {
    _ = .{ c, info };
    return false;
}

/// The name of a session Gasho started that runs in `top` and is not among `shown`.
pub fn startedRunningUnlisted(c: *Central, arena: Allocator, top: []const u8, shown: []const protocol.SessionInfo) ?[]const u8 {
    _ = .{ c, arena, top, shown };
    return null;
}

/// The sessions Gasho started inside `top`.
pub fn startedInside(c: *Central, arena: Allocator, top: []const u8) []const []const u8 {
    _ = .{ c, arena, top };
    return &.{};
}

/// Ends Claude Codes started outside Gasho (session.end).
pub fn endOutside(c: *Central, arena: Allocator, ids: []const []const u8) protocol.CommandResult {
    _ = .{ c, arena, ids };
    @panic("unported: session.end of sessions started outside Gasho");
}

pub fn removeStarted(c: *Central, arena: Allocator, id: []const u8) protocol.CommandResult {
    _ = .{ c, arena, id };
    @panic("unported: session.remove");
}

/// Asks the Gasho server to take the name of a removed worktree away (orchestration.rs's name_worktree).
pub fn forgetWorktreeName(c: *Central, top: []const u8) void {
    _ = c;
    log("unported: the name of the worktree {s} was not taken away", .{top});
}

pub fn folderOfStarted(c: *Central, arena: Allocator, id: []const u8) ?[]const u8 {
    _ = c;
    _ = arena;
    _ = id;
    return null;
}
