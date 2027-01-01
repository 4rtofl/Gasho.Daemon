// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The messages of the Gasho server that the write side answers (launch.rs's on_launch_message and asleep.rs's
//! on_asleep_message): each runs in a task of its own and answers with command.result.

const std = @import("std");
const orchestration_state = @import("../system/orchestration_state.zig");
const util = @import("../base/util.zig");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const hub = @import("../core/hub.zig");
const launched = @import("launched.zig");
const Launched = launched.Launched;
const CommandResult = launched.CommandResult;
const launch = @import("launch.zig");
const input = @import("input.zig");
const asleep = @import("asleep.zig");
const answering = @import("answering.zig");
const stopping = @import("stopping.zig");
const scheduled_run = @import("scheduled_run.zig");
const Wiring = @import("wiring.zig").Wiring;

/// The work of one message; the answer is in `a`. Null: answered already.
fn work(w: *Wiring, a: Allocator, m: protocol.HubToDaemon) !?struct { request_id: []const u8, result: CommandResult } {
    const l = w.l;
    switch (m) {
        .@"session.launch" => |x| {
            // The screen's effort level is one of Claude Code's: Codex started from it goes on at its own default.
            const effort: ?[]const u8 = if (x.effort) |e| (if (e == .unrecognized or x.agent == .codex) null else @tagName(e)) else null;
            const model: ?[]const u8 = if (x.agent == null or x.agent == .claude)
                (if (x.model) |v| (if (!std.mem.eql(u8, v, "default") and @import("model_catalog.zig").isValue(v)) v else null) else null)
            else if (x.model) |v|
                (if (@import("model_catalog.zig").alias(v) == null) v else null)
            else
                null;
            const r = try launch.launch(l, a, .{
                .cwd = x.cwd,
                .name = x.name,
                .trust = x.trust == true,
                .agent = x.agent,
                .effort = effort,
                .model = model,
                .profile = x.profile,
                .account = x.account,
                .options = .{ .tables = x.tables == true, .g2rusl = x.g2rusl == true, .orchestration = x.orchestration == true },
            });
            return .{ .request_id = x.request_id, .result = r };
        },
        .@"session.input" => |x| {
            const r = try input.input(l, a, x.request_id, x.session_id, x.text, .{
                .model = x.model,
                .effort = x.effort,
                .ultracode = x.ultracode,
                .fast = x.fast,
                .agent_model = x.agent_model,
                .agent_effort = x.agent_effort,
                .simplify = x.simplify,
                .plan = x.plan,
                .goal = x.goal == true,
                .orchestration = x.orchestration,
            }, x.files orelse &.{});
            return .{ .request_id = x.request_id, .result = r };
        },
        .@"session.cancelInput" => |x| return .{ .request_id = x.request_id, .result = try input.cancelInput(l, a, x.session_id, x.input_id) },
        .@"session.rename" => |x| return .{ .request_id = x.request_id, .result = try launch.rename(l, a, x.session_id, x.name, x.request_id) },
        .@"session.end" => |x| return .{ .request_id = x.request_id, .result = try launch.end(l, a, x.session_ids) },
        .@"session.remove" => |x| return .{ .request_id = x.request_id, .result = try launch.remove(l, a, x.session_id) },
        .@"session.interrupt" => |x| return .{ .request_id = x.request_id, .result = try stopping.interrupt(l, a, x.session_id) },
        .@"session.stopTask" => |x| return .{ .request_id = x.request_id, .result = try stopping.stopTasks(l, a, x.session_id, x.task_id, null) },
        .@"permission.answer" => |x| {
            if (l.screens) |s| if (try s.onHubMessage(m)) return null;
            const at = util.nowMs();
            const r = try answering.answerPermission(l, a, x.request_id, x.session_id, x.permission_id, x.decision, x.answers, x.mode, x.message);
            // A subtask that was refused has not finished its work.
            if (r.ok and x.decision == .deny) if (orchestration_state.of(l.d)) |o| o.reroutes.refused(x.session_id, at);
            return .{ .request_id = x.request_id, .result = r };
        },
        .@"session.fork" => |x| return .{ .request_id = x.request_id, .result = try asleep.fork(l, a, x.session_id, x.name, null, x.account) },
        .@"session.history" => |x| return .{ .request_id = x.request_id, .result = try asleep.history(l, a, x.cwd, x.subfolders == true) },
        .@"session.resume" => |x| return .{ .request_id = x.request_id, .result = try asleep.@"resume"(l, a, x.session_id, x.account) },
        .@"session.switchAccount" => |x| return .{ .request_id = x.request_id, .result = try asleep.switchAccount(l, a, x.session_id, x.account) },
        .@"session.wake" => |x| return .{ .request_id = x.request_id, .result = try asleep.wakeAsked(l, a, x.session_id) },
        .@"schedule.create" => |x| return .{ .request_id = x.request_id, .result = try scheduled_run.scheduleCreate(l, a, x.session_id, x.text, x.send_at) },
        .@"schedule.edit" => |x| return .{ .request_id = x.request_id, .result = try scheduled_run.scheduleEdit(l, a, x.id, x.send_at) },
        .@"schedule.cancel" => |x| return .{ .request_id = x.request_id, .result = try scheduled_run.scheduleCancel(l, a, x.id) },
        else => return null,
    }
}

/// Runs the message's work and answers it. Takes `in`.
pub fn run(w: *Wiring, in: *hub.Incoming) Io.Cancelable!void {
    defer in.deinit();
    var arena: std.heap.ArenaAllocator = .init(w.l.gpa);
    defer arena.deinit();
    const done = work(w, arena.allocator(), in.msg) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return log("a task failed: {t}", .{e}),
    } orelse return;
    w.l.d.hub.send(.{ .@"command.result" = .{ .request_id = done.request_id, .result = done.result } });
}
