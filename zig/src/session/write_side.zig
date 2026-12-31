// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the read side asks of the sessions Gasho starts (launch.rs, asleep.rs, input.zig, answering.zig). Each passes on
//! to them by Central.launched; with none (a test of the read side alone) it answers as for an empty list.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const sessions = @import("sessions.zig");
const Central = @import("state.zig").Central;
const launched = @import("launched.zig");
const launch = @import("launch.zig");
const input = @import("input.zig");
const asleep = @import("asleep.zig");
const stopped = @import("stopped.zig");
const scheduled_run = @import("scheduled_run.zig");
const answering = @import("answering.zig");
const control = @import("control_session.zig");

/// Reports an error of the write side that a read cannot take.
fn failed(e: anyerror) void {
    log("a task failed: {t}", .{e});
}

pub fn has(c: *Central, id: []const u8) bool {
    return if (c.launched) |l| l.has(id) else false;
}

pub fn nameOf(c: *Central, arena: Allocator, id: []const u8) ?[]const u8 {
    return if (c.launched) |l| input.nameOf(l, arena, id) else null;
}

pub fn view(c: *Central, arena: Allocator, list: []protocol.SessionInfo) []protocol.SessionInfo {
    return if (c.launched) |l| launch.view(l, arena, list) else list;
}

pub fn withPermissionRequests(c: *Central, arena: Allocator, list: []protocol.SessionInfo) void {
    if (c.launched) |l| answering.withPermissionRequests(l, arena, list) else c.busy.withPermissionRequests(c.io, arena, list);
}

/// The questions and grants of the screen tools.
pub fn withScreen(c: *Central, arena: Allocator, list: []protocol.SessionInfo) void {
    const l = c.launched orelse return;
    if (l.screens) |s| s.withScreen(arena, list) catch |e| failed(e);
}

pub const Counted = launch.Counted;

pub fn countedSessions(c: *Central, arena: Allocator) []const Counted {
    return if (c.launched) |l| launch.countedSessions(l, arena) else &.{};
}

pub fn sleeping(c: *Central, id: []const u8) bool {
    return if (c.launched) |l| asleep.sleeping(l, id) else false;
}

pub fn hibernatedRow(c: *Central, row: sessions.AgentRow) bool {
    const l = c.launched orelse return false;
    return asleep.hibernatedRow(l, row) catch |e| {
        failed(e);
        return false;
    };
}

pub fn hibernatedIds(c: *Central, arena: Allocator) []const []const u8 {
    const l = c.launched orelse return &.{};
    return l.hibernatedIds(arena) catch &.{};
}

pub fn claudeAccountOf(c: *Central, id: []const u8) ?[]const u8 {
    // Only the default account is used until accounts are ported.
    _ = .{ c, id };
    return null;
}

pub fn followingNewIds(c: *Central) bool {
    return if (c.launched) |l| l.following_new_ids.load(.seq_cst) else false;
}

pub fn followNewIds(c: *Central, rows: []const sessions.AgentRow) void {
    if (c.launched) |l| launch.followNewIds(l, rows) catch |e| failed(e);
}

pub fn afterRefresh(c: *Central, rows: []const sessions.AgentRow, seen: *const std.array_hash_map.String(void)) void {
    const l = c.launched orelse return;
    l.following_new_ids.store(false, .seq_cst);
    launch.afterRefresh(l, rows, seen) catch |e| failed(e);
}

pub fn readScreens(c: *Central, only: ?[]const []const u8) void {
    if (c.launched) |l| input.readManagedScreens(l, only);
}

pub fn flushWaitingInputs(c: *Central) void {
    if (c.launched) |l| input.flushWaitingInputs(l);
}

pub fn sawWork(c: *Central, id: []const u8) void {
    if (c.launched) |l| input.sawWork(l, id);
}

pub fn remember(c: *Central, id: []const u8, effort: ?protocol.EffortLevel, scheduled_at: ?i64) void {
    if (c.launched) |l| input.remember(l, id, effort, scheduled_at);
}

pub fn afterTail(c: *Central, id: []const u8, named: bool, custom_title: ?[]const u8, title: ?[]const u8) bool {
    return if (c.launched) |l| input.afterTail(l, id, named, custom_title, title) else false;
}

pub fn notePlan(c: *Central, id: []const u8, mode: []const u8, before: ?[]const u8) void {
    if (c.launched) |l| input.notePlan(l, id, mode, before);
}

pub fn forgetStoppedTurn(c: *Central, id: []const u8) void {
    if (c.launched) |l| stopped.forgetStoppedTurn(l, id);
}

/// The next three are the orchestration's and the automations' (system area), which are not ported: nothing is kept.
pub fn subtaskStopped(c: *Central, id: []const u8) void {
    _ = .{ c, id };
}

pub fn commanderEnded(c: *Central, id: []const u8, failed_: bool) void {
    _ = .{ c, id, failed_ };
}

pub fn automationTurnEnded(c: *Central, id: []const u8, payload: json.Value) void {
    _ = .{ c, id, payload };
}

pub fn noteEndedTurn(c: *Central, id: []const u8, payload: json.Value) void {
    if (c.launched) |l| stopped.noteEndedTurn(l, id, payload);
}

pub fn toldWithPrompt(c: *Central, arena: Allocator, payload: json.Value) ?json.Value {
    return if (c.launched) |l| input.toldWithPrompt(l, arena, payload) else null;
}

pub fn controlSessions(c: *Central, arena: Allocator) !json.Value {
    const l = c.launched orelse return .{ .array = .empty };
    return control.sessions(l, arena);
}

pub fn claudeTmpNeeded(c: *Central, id: []const u8) bool {
    return if (c.launched) |l| launch.claudeTmpNeeded(l, id) else false;
}

pub fn attachmentDirs(c: *Central, arena: Allocator, id: []const u8) Allocator.Error![]const []const u8 {
    return if (c.launched) |l| l.attachmentDirs(arena, id) else &.{};
}

pub fn startingInside(c: *Central, top: []const u8) bool {
    return if (c.launched) |l| l.starting.inside(l.io, top) else false;
}

pub fn hasScheduled(c: *Central, info: protocol.SessionInfo) bool {
    return if (c.launched) |l| scheduled_run.hasScheduled(l, info) else false;
}

/// The name of a session Gasho started that runs in `top` and is not among `shown`.
pub fn startedRunningUnlisted(c: *Central, arena: Allocator, top: []const u8, shown: []const protocol.SessionInfo) ?[]const u8 {
    const l = c.launched orelse return null;
    return control.startedRunningUnlisted(l, arena, top, shown) catch null;
}

/// The sessions Gasho started inside `top`.
pub fn startedInside(c: *Central, arena: Allocator, top: []const u8) []const []const u8 {
    const l = c.launched orelse return &.{};
    return control.startedInside(l, arena, top) catch &.{};
}

pub fn endOutside(c: *Central, arena: Allocator, ids: []const []const u8) protocol.CommandResult {
    const l = c.launched orelse return .{ .ok = false, .@"error" = "no sessions" };
    return launch.end(l, arena, ids) catch |e| {
        failed(e);
        return .{ .ok = false, .@"error" = "could not end the sessions" };
    };
}

pub fn removeStarted(c: *Central, arena: Allocator, id: []const u8) protocol.CommandResult {
    const l = c.launched orelse return .{ .ok = false, .@"error" = "no sessions" };
    return launch.remove(l, arena, id) catch |e| {
        failed(e);
        return .{ .ok = false, .@"error" = "could not remove the session" };
    };
}

pub fn forgetWorktreeName(c: *Central, top: []const u8) void {
    if (c.launched) |l| control.forgetWorktreeName(l, top);
}

pub fn folderOfStarted(c: *Central, arena: Allocator, id: []const u8) ?[]const u8 {
    const l = c.launched orelse return null;
    const m = (l.found(arena, id) catch null) orelse return null;
    return m.cwd;
}
