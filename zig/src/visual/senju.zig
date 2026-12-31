// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Whether a session's screen tool may use a Senju (senju.rs and senju/tools.rs): the visual area's to port. Here are
//! only what daemon/screen.rs (session/screen_tools.zig) calls. Nothing is ever known of a Senju yet (`setDevices`
//! takes none but an empty list), so what Rust answers from an empty `Access` is answered; the rest panics.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const protocol = @import("../proto/protocol.zig");

/// How the id of a question asked here starts: an answer to it (permission.answer) is senju's.
pub const QUESTION_PREFIX = "screen-";
/// The tool name the questions show.
pub const QUESTION_TOOL = "Gasho の画面の道具";

/// The level a command needs: screenshot and zoom view, the rest operate.
pub fn levelOf(c: protocol.ScreenCommand) protocol.ScreenLevel {
    return switch (c) {
        .screenshot, .zoom => .view,
        else => .operate,
    };
}

/// The level in Gasho's words: 見る, 操作する.
pub fn levelWords(level: protocol.ScreenLevel) []const u8 {
    return switch (level) {
        .view => "見る",
        .operate, .unrecognized => "操作する",
    };
}

pub fn refusal(kind: protocol.ScreenRefusalKind, reason: []const u8) protocol.ScreenRefusal {
    return .{ .kind = kind, .reason = reason };
}

/// What a call is told while the person has not answered yet.
pub fn waitingReason(arena: Allocator, device: []const u8, level: protocol.ScreenLevel) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(
        arena,
        "Gasho のアプリで、{s}の画面を{s}かを利用者に聞いています。まだ答えがありません。答えが来たら Gasho がこのセッションに知らせるので、それまでほかの作業を進めるか、待ってからもう一度呼んでください。",
        .{ device, levelWords(level) },
    );
}

/// How the person answered a question, as a call waiting on it is told.
pub const Answer = union(enum) {
    /// This call only: the question's id goes with it (screen.request's permissionId).
    once: []const u8,
    /// From now on in this session (the grant is made).
    always,
    /// Refused, with what the person wrote.
    denied: ?[]const u8,
    /// The question went without an answer (the session ended, the Senju stopped, …): why.
    gone: protocol.ScreenRefusal,
};

/// The receiver of an Answer (tokio's oneshot).
pub const Waiter = struct {
    /// error.Timeout: not answered yet. error.Withdrawn: the sender went without an answer.
    pub fn wait(w: *Waiter, io: Io, arena: Allocator, duration: Io.Duration) error{ Timeout, Withdrawn, Canceled, OutOfMemory }!Answer {
        _ = .{ w, io, arena, duration };
        @panic("unported: senju answer receiver");
    }

    /// The call stops waiting.
    pub fn release(w: *Waiter) void {
        _ = w;
        @panic("unported: senju answer receiver");
    }
};

/// What decide says of a call.
pub const Decision = union(enum) {
    refused: protocol.ScreenRefusal,
    /// It goes, with the id of a question answered "allow" for it, when it goes on that.
    go: ?[]const u8,
    /// The person is asked (question `id`; `new`: just now): the answer comes on `answer`.
    ask: struct { id: []const u8, new: bool, answer: *Waiter },
};

pub const Question = struct { session_id: []const u8, device: []const u8, level: protocol.ScreenLevel };

/// What a change of the Senjus took away: the sessions whose grants or questions changed.
pub const Changed = struct { sessions: []const []const u8 = &.{} };

/// The Senjus as the Gasho server last told, the sessions' grants, what the person refused, and the questions open.
/// What it returns is in `arena`, or lives until the next change.
pub const Access = struct {
    pub fn deinit(a: *Access, gpa: Allocator) void {
        _ = .{ a, gpa };
    }

    pub fn devices(a: *const Access) []const protocol.SenjuInfo {
        _ = a;
        return &.{};
    }

    pub fn device(a: *const Access, id: []const u8) ?*const protocol.SenjuInfo {
        for (a.devices()) |*d| if (std.mem.eql(u8, d.id, id)) return d;
        return null;
    }

    /// The Senju a call names, or the only one there is. error.Failed: why, in `why`.
    pub fn pick(a: *const Access, arena: Allocator, id: ?[]const u8, why: *@import("../base/why.zig").Why) error{ Failed, OutOfMemory }!*const protocol.SenjuInfo {
        _ = .{ a, arena, id, why };
        @panic("unported: senju Access::pick");
    }

    pub fn granted(a: *const Access, session_id: []const u8, device_id: []const u8) ?protocol.ScreenLevel {
        _ = .{ a, session_id, device_id };
        return null;
    }

    pub fn grantsOf(a: *const Access, arena: Allocator, session_id: []const u8) Allocator.Error!?[]const protocol.ScreenGrant {
        _ = .{ a, arena, session_id };
        return null;
    }

    pub fn questionsOf(a: *const Access, arena: Allocator, session_id: []const u8) Allocator.Error![]const protocol.PermissionRequestInfo {
        _ = .{ a, arena, session_id };
        return &.{};
    }

    /// The sessions with grants or questions.
    pub fn sessions(a: *const Access, arena: Allocator) Allocator.Error![]const []const u8 {
        _ = .{ a, arena };
        return &.{};
    }

    pub fn decide(a: *Access, me: protocol.ScreenSession, device_id: []const u8, level: protocol.ScreenLevel, now: i64) Allocator.Error!Decision {
        _ = .{ a, me, device_id, level, now };
        @panic("unported: senju Access::decide");
    }

    pub fn question(a: *const Access, id: []const u8) ?Question {
        _ = .{ a, id };
        return null;
    }

    /// The person's answer to a question. error.Failed: why it cannot be taken. Else whether a call still waited on it.
    pub fn answer(
        a: *Access,
        arena: Allocator,
        session_id: []const u8,
        id: []const u8,
        decision: protocol.PermissionDecision,
        message: ?[]const u8,
        why: *@import("../base/why.zig").Why,
    ) error{ Failed, OutOfMemory }!bool {
        _ = .{ session_id, decision, message };
        if (a.question(id) == null) return why.fail(arena, "この確認には、すでに答えられています。", .{});
        @panic("unported: senju Access::answer");
    }

    pub fn grant(a: *Access, session_id: []const u8, device_id: []const u8, level: protocol.ScreenLevel) Allocator.Error!void {
        _ = .{ a, session_id, device_id, level };
        @panic("unported: senju Access::grant");
    }

    pub fn revoke(a: *Access, session_id: []const u8, device_id: []const u8) bool {
        _ = .{ a, session_id, device_id };
        return false;
    }

    pub fn forgetDevice(a: *Access, session_id: []const u8, device_id: []const u8) void {
        _ = a.revoke(session_id, device_id);
    }

    pub fn endSession(a: *Access, session_id: []const u8) bool {
        _ = .{ a, session_id };
        return false;
    }

    /// The Senjus as the Gasho server tells them now (senju). `machine`: this gasho-daemon's id.
    pub fn setDevices(a: *Access, arena: Allocator, new_devices: []const protocol.SenjuInfo, machine: []const u8) Allocator.Error!Changed {
        _ = .{ a, arena, machine };
        if (new_devices.len == 0) return .{};
        @panic("unported: senju Access::set_devices");
    }
};

pub const tools = struct {
    /// The control socket's op that calls a screen tool.
    pub const CALL_OP = "screen.call";
    /// How long a call waits for the person's answer to a question before it says it waits.
    pub const ANSWER_WAIT: Io.Duration = .fromSeconds(60);
    /// How long gasho-daemon waits for screen.result.
    pub const RESULT_WAIT: Io.Duration = .fromSeconds(35);
    /// wait waits at most this long.
    pub const MAX_WAIT_SECONDS: f64 = 30.0;
    pub const DEVICES = "screen_devices";
    pub const WAIT = "screen_wait";
    /// The tools, by the commands they send (ScreenAction), then those that need no leave.
    pub const NAMES = [10][]const u8{
        "screen_screenshot",
        "screen_zoom",
        "screen_click",
        "screen_type_text",
        "screen_key",
        "screen_scroll",
        "screen_move",
        "screen_drag",
        DEVICES,
        WAIT,
    };

    /// A tool's answer: text, an error.
    pub fn textAnswer(arena: Allocator, text: []const u8, is_error: bool) Allocator.Error!json.Value {
        return json.from(arena, .{ .content = .{.{ .type = @as([]const u8, "text"), .text = text }}, .isError = is_error });
    }

    pub const Call = struct { device: ?[]const u8, command: protocol.ScreenCommand };

    /// The command of a call of the tool `name`, and the Senju it names. error.Failed: what is wrong with the
    /// arguments, for the agent.
    pub fn commandOf(arena: Allocator, name: []const u8, args: json.Value, why: *@import("../base/why.zig").Why) error{ Failed, OutOfMemory }!Call {
        _ = .{ arena, name, args, why };
        @panic("unported: senju::tools::command_of");
    }

    /// The answer to a command that went.
    pub fn answerOf(arena: Allocator, command: protocol.ScreenCommand, device_name: []const u8, r: protocol.ScreenResult) Allocator.Error!json.Value {
        _ = .{ arena, command, device_name, r };
        @panic("unported: senju::tools::answer_of");
    }
};
