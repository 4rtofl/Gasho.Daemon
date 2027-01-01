// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a session is told first when it goes on with the work of another one with the orchestration tools
//! (orchestration/handoff.rs; 4rtofl/Gasho.Daemon#512). One that stopped at its usage limit can write no summary any
//! more: this is made of what gasho-daemon has of it, its conversation and its subtasks.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const limits = @import("orchestration_limits.zig");
const steps_check = @import("../session/steps.zig");
const Message = @import("../plugins/messages.zig").Message;

/// How much is told of each part, in UTF-16 units: with what Gasho says around them, less than an input may have.
const GOAL = 5_000;
const STEPS = 2_500;
const SUBTASKS = 3_000;
const SAID = 7_500;
/// …and of one of the messages said last.
const MESSAGE = 2_000;

/// A subtask, as the new session is told of it.
pub const Given = struct {
    id: []const u8,
    name: []const u8,
    /// Its agent and model.
    on: []const u8,
    state: []const u8,
    branch: ?[]const u8 = null,
};

/// What is known of the work of the session `name`.
pub const Story = struct {
    name: []const u8,
    /// Why another goes on with it.
    limit: p.OrchestrationLimit,
    /// The person's first message.
    goal: ?[]const u8 = null,
    /// The input of its last set_steps.
    steps: ?json.Value = null,
    subtasks: []const Given = &.{},
    /// What was said last, the oldest first.
    said: []const Message = &.{},

    /// The message. It starts with neither "!" nor "/", which an agent may take for a command.
    pub fn told(s: Story, arena: Allocator) Allocator.Error![]const u8 {
        const no_record = "（記録がありません）";
        const goal = if (s.goal) |g| try head(arena, g, GOAL) else no_record;
        return std.fmt.allocPrint(arena, "Gasho からの引き継ぎです。このフォルダーで作業していたセッション「{s}」は、利用枠のために交代し（{s}）、利用者が、あなたを新しい司令塔に選びました。下の記録を読んで、残りの作業を続けてください。\n\n記録は、前のセッションの会話から Gasho が作ったもので、長い所は省いてあります。前のセッションの変更は、このフォルダーに残っています。今の状態（git status・git log など）と合わせて確かめ、終わっている作業はやり直さないでください。前のセッションが利用者の答えを待っていたときは、その問いを利用者に伝えてください。\n\n## 当初の目的（利用者のはじめの指示）\n\n{s}\n\n## 工程\n\n{s}\n\n## 任せてあるサブタスク\n\n{s}\n\n## 直近のやりとり（古い順）\n\n{s}", .{
            s.name,
            try limits.reasonOf(arena, s.limit),
            goal,
            try s.stepsTold(arena) orelse no_record,
            try s.subtasksTold(arena) orelse "（ありません）",
            try s.saidTold(arena) orelse no_record,
        });
    }

    fn stepsTold(s: Story, arena: Allocator) Allocator.Error!?[]const u8 {
        const input = s.steps orelse return null;
        const list = input.get("steps") orelse return null;
        if (list != .array) return null;
        var lines: std.ArrayList([]const u8) = .empty;
        for (list.array.items) |step| {
            const status = util.strOf(step.get("status")) orelse "";
            const state = if (std.mem.eql(u8, status, "completed"))
                "終わった"
            else if (std.mem.eql(u8, status, "in_progress"))
                "作業中"
            else
                "これから";
            const title = @import("../base/js.zig").trim(util.strOf(step.get("title")) orelse "");
            try lines.append(arena, try std.fmt.allocPrint(arena, "- {s}：{s}", .{ state, title }));
        }
        return try head(arena, try std.mem.join(arena, "\n", lines.items), STEPS);
    }

    fn subtasksTold(s: Story, arena: Allocator) Allocator.Error!?[]const u8 {
        if (s.subtasks.len == 0) return null;
        // The newest are told first of all, and those that do not fit are the oldest.
        var lines: std.ArrayList([]const u8) = .empty;
        var units: usize = 0;
        var i = s.subtasks.len;
        while (i > 0) {
            i -= 1;
            const t = s.subtasks[i];
            const branch = if (t.branch) |b| try std.fmt.allocPrint(arena, "。ブランチ {s}", .{b}) else "";
            const line = try std.fmt.allocPrint(arena, "- 「{s}」（{s}）：{s}{s}。ID {s}", .{ t.name, t.on, t.state, branch, t.id });
            units += util.jsLen(line) + 1;
            if (units > SUBTASKS and lines.items.len > 0) break;
            try lines.append(arena, try head(arena, line, SUBTASKS));
        }
        const left = s.subtasks.len - lines.items.len;
        if (left > 0) try lines.append(arena, try std.fmt.allocPrint(arena, "- ほか {d} 件", .{left}));
        return try std.fmt.allocPrint(arena, "{s}\n\nこれらは、あなたが任せたものとして引き継いであります。結果は orchestration_collect で受け取り、同じ作業を任せ直さないでください。", .{try std.mem.join(arena, "\n", lines.items)});
    }

    fn saidTold(s: Story, arena: Allocator) Allocator.Error!?[]const u8 {
        var parts: std.ArrayList([]const u8) = .empty;
        var units: usize = 0;
        var i = s.said.len;
        while (i > 0) {
            i -= 1;
            const m = s.said[i];
            // What a reply comes to is at its end.
            const part = if (std.mem.eql(u8, m.role, "user"))
                try std.fmt.allocPrint(arena, "### 利用者\n\n{s}", .{try head(arena, m.text, MESSAGE)})
            else
                try std.fmt.allocPrint(arena, "### 前のセッション\n\n{s}", .{try tail(arena, m.text, MESSAGE)});
            units += util.jsLen(part) + 2;
            if (units > SAID) break;
            try parts.append(arena, part);
        }
        std.mem.reverse([]const u8, parts.items);
        if (parts.items.len == 0) return null;
        return try std.mem.join(arena, "\n\n", parts.items);
    }
};

/// The input of the last set_steps in `entries` that was taken. The entries have an input as the screen shows it: one
/// too long for that is cut, and left out here.
pub fn lastSteps(arena: Allocator, entries: []const p.TranscriptEntry) Allocator.Error!?json.Value {
    var i = entries.len;
    while (i > 0) {
        i -= 1;
        const blocks = entries[i].blocks;
        var j = blocks.len;
        while (j > 0) {
            j -= 1;
            const use = switch (blocks[j]) {
                .tool_use => |u| u,
                else => continue,
            };
            if (!std.mem.eql(u8, use.name, "mcp__gasho__set_steps") and !std.mem.eql(u8, use.name, "mcp_gasho_set_steps")) continue;
            const input = json.parse(arena, use.input) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Syntax => continue,
            };
            if (try steps_check.check(arena, input) == .ok) return input;
        }
    }
    return null;
}

/// The bytes of the characters at the start of `text` that fit in `max` UTF-16 units.
fn fitting(text: []const u8, max: usize) usize {
    var units: usize = 0;
    var i: usize = 0;
    while (i < text.len) {
        const len = std.unicode.utf8ByteSequenceLength(text[i]) catch 1;
        units += if (len == 4) 2 else 1;
        if (units > max) break;
        i += @min(len, text.len - i);
    }
    return i;
}

/// The start of `text` that fits in `max` UTF-16 units.
fn head(arena: Allocator, text: []const u8, max: usize) Allocator.Error![]const u8 {
    if (util.jsLen(text) <= max) return text;
    return std.fmt.allocPrint(arena, "{s}…（長いので、ここから先は省いています）", .{text[0..fitting(text, max)]});
}

/// The end of `text` that fits in `max` UTF-16 units.
fn tail(arena: Allocator, text: []const u8, max: usize) Allocator.Error![]const u8 {
    if (util.jsLen(text) <= max) return text;
    var units: usize = 0;
    var start = text.len;
    while (start > 0) {
        var at = start - 1;
        while (at > 0 and text[at] & 0xc0 == 0x80) at -= 1;
        units += if (start - at == 4) 2 else 1;
        if (units > max) break;
        start = at;
    }
    return std.fmt.allocPrint(arena, "（長いので、前を省いています）…{s}", .{text[start..]});
}
