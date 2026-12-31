// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the parts of this area need of the sessions, which the session, codex and agents areas keep. session.init sets
//! `d.repo.sessions` (before repo.init); until then, what needs them fails with "unported: …". What is returned lives
//! in the arena given.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");

pub const Error = error{ OutOfMemory, Canceled };

/// The sessions in a worktree: `own` were started from Gasho (managed, Codex's and the other agents'), `outside` were
/// not (tracked, neither in `own` nor managed).
pub const Inside = struct { own: []const []const u8 = &.{}, outside: []const []const u8 = &.{} };

pub const Named = struct { id: []const u8, name: []const u8 };

pub const Sessions = struct {
    ctx: *anyopaque,
    /// The folder of a session of any agent; waits for the first refresh if need be (daemon.rs's folder_of).
    folder_of: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Error!?[]const u8,
    /// As folder_of, without a wait; else, of a session started from Gasho, the folder it was started in (media_folder).
    media_folder: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Error!?[]const u8,
    /// The folders the user's attachments to the session are in (attachment_dirs).
    attachment_dirs: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Error![]const []const u8,
    /// Waits for the first refresh, unless the session's conversation is followed already.
    until_followed: *const fn (ctx: *anyopaque, id: []const u8) Error!void,
    /// Whether the session's conversation sent the file `path`; null when the conversation is not known.
    sent_file: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8, path: []const u8) Error!?bool,
    /// The folders of the sessions of every agent (refresh_folders).
    cwds: *const fn (ctx: *anyopaque, arena: Allocator) Error![]const []const u8,
    /// Waits for the list of sessions to be looked at again (refresh_wait).
    refresh_wait: *const fn (ctx: *anyopaque) Error!void,
    /// What uses the worktree `top`, unused for less than `unused_ms` (worktree_in_use); null when nothing does.
    in_use: *const fn (ctx: *anyopaque, arena: Allocator, top: []const u8, unused_ms: i64) Error!?[]const u8,
    inside: *const fn (ctx: *anyopaque, arena: Allocator, top: []const u8) Error!Inside,
    /// Ends sessions started outside Gasho (session.end).
    end: *const fn (ctx: *anyopaque, arena: Allocator, ids: []const []const u8) Error!p.CommandResult,
    /// Removes one started from Gasho (session.remove).
    remove: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Error!p.CommandResult,
    /// Whether a session is being started inside `top`.
    starting_inside: *const fn (ctx: *anyopaque, top: []const u8) bool,
    /// The names of the sessions that have one.
    names: *const fn (ctx: *anyopaque, arena: Allocator) Error![]const Named,
    /// Asks the Gasho server to take the name of the worktree `top` away (name_worktree with none). The implementation
    /// does not wait for the answer.
    forget_name: *const fn (ctx: *anyopaque, top: []const u8) void,
};
