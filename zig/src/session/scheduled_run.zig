// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The daemon's side of the messages sent to a session at a time (daemon/scheduled.rs): schedule.create, edit and
//! cancel, telling the Gasho server the list, and sending each at its time. The list itself is scheduled.zig.

const std = @import("std");
const codex_daemon = @import("../codex/daemon.zig");
const agents = @import("../agents/daemon.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const screen = @import("../visual/screen.zig");
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const scheduled = @import("scheduled.zig");
const Launched = @import("launched.zig").Launched;
const input = @import("input.zig");

pub const CommandResult = protocol.CommandResult;
/// The most characters an input may have, and why one past it is refused (launch.rs).
const MAX_INPUT: usize = 20_000;
const TOO_LONG = "入力が長すぎます。20,000 文字までにしてください。";

fn failed(why: []const u8) CommandResult {
    return .{ .ok = false, .@"error" = why };
}

/// Whether a message can be typed into the session `id`: one Gasho started (also by an id it had before /clear). Its id
/// now, if so; or a session of Codex's, Antigravity's or Qwen Code's.
fn typable(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
    if (codex_daemon.has(l.d, id) or agents.has(l.d, id)) return id;
    const m = try l.found(a, id) orelse return null;
    return m.session_id;
}

/// schedule.create.
pub fn scheduleCreate(l: *Launched, a: Allocator, session_id: []const u8, text: []const u8, send_at: i64) Allocator.Error!CommandResult {
    const now = util.nowMs();
    if (send_at <= now) return failed(scheduled.PAST);
    // str::trim: Unicode white space, not JavaScript's.
    if (screen.trimWhite(text).len == 0) return failed("入力が空です。");
    if (util.jsLen(text) > MAX_INPUT) return failed(TOO_LONG);
    const sid = try typable(l, a, session_id) orelse
        return failed("このセッションには予約できません。予約できるのは、Gasho から入力できるセッションだけです。");
    const id = try @import("permissions.zig").randomUuid(a, l.io);
    try l.scheduled.add(.{
        .id = id,
        .session_id = sid,
        .text = text,
        .send_at = send_at,
        .created_at = now,
        .state = .waiting,
    });
    var t: [32]u8 = undefined;
    log("a message is scheduled for {s}", .{util.isoTime(&t, send_at)});
    try emitScheduled(l, a);
    return .{ .ok = true, .scheduled_id = id };
}

/// schedule.edit.
pub fn scheduleEdit(l: *Launched, a: Allocator, id: []const u8, send_at: i64) Allocator.Error!CommandResult {
    if (send_at <= util.nowMs()) return failed(scheduled.PAST);
    if (!l.scheduled.edit(id, send_at)) return failed(scheduled.UNKNOWN);
    try emitScheduled(l, a);
    return .{ .ok = true };
}

/// schedule.cancel.
pub fn scheduleCancel(l: *Launched, a: Allocator, id: []const u8) Allocator.Error!CommandResult {
    if (!l.scheduled.cancel(id)) return failed(scheduled.UNKNOWN);
    try emitScheduled(l, a);
    return .{ .ok = true };
}

/// The list (session.list's and schedule.list's), in `a`.
pub fn scheduledMessages(l: *Launched, a: Allocator) Allocator.Error![]const protocol.ScheduledMessage {
    return l.scheduled.list(a);
}

/// Whether a message waits to be sent to the session (by its id or one it had before).
pub fn hasScheduled(l: *Launched, info: protocol.SessionInfo) bool {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const list = l.scheduled.list(arena.allocator()) catch return false;
    for (list) |m| {
        if (m.state != .waiting) continue;
        if (std.mem.eql(u8, m.session_id, info.session_id)) return true;
        for (info.previous_session_ids orelse &.{}) |p| if (std.mem.eql(u8, m.session_id, p)) return true;
    }
    return false;
}

/// Tells the Gasho server the list when it changed since it was last told.
pub fn emitScheduled(l: *Launched, a: Allocator) Allocator.Error!void {
    if (!l.d.hub.connected()) return;
    const messages = try l.scheduled.changedList(a) orelse return;
    l.d.hub.send(.{ .scheduledMessages = .{ .messages = messages } });
}

/// Connected again: the Gasho server is told the list again.
pub fn onReady(l: *Launched) void {
    l.scheduled.forgetSent();
}

/// Sends each message at its time, for as long as gasho-daemon runs.
pub fn start(l: *Launched) !void {
    try l.d.tasks.concurrent(l.io, run, .{l});
}

fn run(l: *Launched) Io.Cancelable!void {
    while (true) {
        // Reset first: a change made while the list is read wakes the wait below.
        l.scheduled.changed.reset();
        const now = util.nowMs();
        var arena: std.heap.ArenaAllocator = .init(l.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const due = l.scheduled.takeDue(a, now) catch &.{};
        if (due.len > 0) emitScheduled(l, a) catch {};
        for (due) |m| {
            l.d.tasks.concurrent(l.io, sendScheduled, .{ l, m }) catch {
                l.scheduled.failed(m, "送れませんでした：could not start a task");
            };
        }
        var wait = scheduled.LOOK_AGAIN_MS;
        if (l.scheduled.nextAt()) |at| wait = @min(@max(at - now, 0), scheduled.LOOK_AGAIN_MS);
        l.scheduled.changed.waitTimeout(l.io, .{ .duration = .{ .raw = .fromMilliseconds(wait), .clock = .awake } }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => {},
        };
    }
}

/// Types `m` into its session as `gasho-daemon session send` does; kept as failed when it cannot be. Takes `m`.
pub fn sendScheduled(l: *Launched, m: *scheduled.Message) Io.Cancelable!void {
    sendOne(l, m) catch |e| switch (e) {
        error.Canceled => {
            m.destroy();
            return error.Canceled;
        },
        error.OutOfMemory => {
            log("a scheduled message was not sent: out of memory", .{});
            m.destroy();
        },
    };
}

fn sendOne(l: *Launched, m: *scheduled.Message) error{ OutOfMemory, Canceled }!void {
    var arena: std.heap.ArenaAllocator = .init(l.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const sid = try typable(l, a, m.m.session_id) orelse {
        log("a scheduled message was not sent: {s} is not there", .{m.m.session_id});
        l.scheduled.failed(m, scheduled.NO_SESSION);
        try emitScheduled(l, a);
        return;
    };
    const request_id = try std.fmt.allocPrint(a, "scheduled-{s}", .{m.m.id});
    const r = try input.inputFrom(l, a, request_id, sid, m.m.text, .{}, &.{}, .control);
    if (r.ok) {
        var t: [32]u8 = undefined;
        log("sent the message scheduled for {s} to {s}", .{ util.isoTime(&t, m.m.send_at), sid });
        m.destroy();
        return;
    }
    const why = try std.fmt.allocPrint(a, "送れませんでした：{s}", .{r.@"error" orelse ""});
    log("a scheduled message was not sent to {s}: {s}", .{ sid, why });
    l.scheduled.failed(m, why);
    try emitScheduled(l, a);
}
