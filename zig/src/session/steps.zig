// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The steps of a piece of work (steps.rs, 4rtofl/Gasho.Epic#702): the sessions Gasho starts write them with
//! set_steps, a tool of Gasho's MCP server, and the screen builds its stepper from the calls' inputs in the
//! conversation. gasho-daemon keeps nothing of them: set_steps checks the list it is given, and answers.
//!
//! What is returned is in `arena`.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");

const Value = json.Value;

/// The paragraph of the rule on the steps, for a session given set_steps.
pub const RULE_TEXT = "段階が 3 つ以上ある作業では、取りかかる前に、MCP の set_steps で作業の工程（各工程の title と status）を書く。工程を始めるときと終えるときに、工程の一覧をまるごと set_steps で送り直す。今の工程（in_progress）は 1 つだけにする。Gasho の画面は、その工程を利用者に見せる。工程はこの道具にだけ書き、Codex の update_plan や Claude Code の TaskCreate・TodoWrite には書かない。";

/// The statuses a step can have.
pub const STATUSES = [3][]const u8{ "pending", "in_progress", "completed" };

/// A list of steps that set_steps takes: how many, how many done, and the one at work.
pub const Steps = struct {
    count: usize,
    completed: usize,
    current: ?[]const u8,
};

pub const Checked = union(enum) {
    ok: Steps,
    /// The reasons it is refused, each with the place of the item.
    refused: []const []const u8,
};

/// Rust's str::trim (Unicode White_Space).
fn trim(s: []const u8) []const u8 {
    var start: usize = 0;
    while (start < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[start]) catch break;
        if (start + n > s.len or !isSpace(std.unicode.utf8Decode(s[start..][0..n]) catch break)) break;
        start += n;
    }
    var end = s.len;
    while (end > start) {
        var at = end - 1;
        while (at > start and end - at < 4 and s[at] & 0xc0 == 0x80) at -= 1;
        if (!isSpace(std.unicode.utf8Decode(s[at..end]) catch break)) break;
        end = at;
    }
    return s[start..end];
}

fn isSpace(c: u21) bool {
    return switch (c) {
        0x09...0x0d, ' ', 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// Checks the input of set_steps.
pub fn check(arena: Allocator, args: Value) Allocator.Error!Checked {
    const steps = Value.asArray(args.get("steps")) orelse return refuse(arena, "`steps`：工程の一覧を、{ \"title\": 文字列, \"status\": \"pending\" | \"in_progress\" | \"completed\" } の配列で渡します。");
    if (steps.len == 0) return refuse(arena, "`steps`：工程が 1 つもありません。工程の一覧をまるごと渡します。");
    var reasons: std.ArrayList([]const u8) = .empty;
    const AtWork = struct { i: usize, title: []const u8 };
    var at_work: std.ArrayList(AtWork) = .empty;
    var completed: usize = 0;
    for (steps, 0..) |step, i| {
        if (step != .object) {
            try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps[{d}]`：工程は、title と status を持つオブジェクトで書きます。", .{i}));
            continue;
        }
        const title: ?[]const u8 = if (Value.asString(step.get("title"))) |t| trim(t) else null;
        if (step.get("title")) |t| {
            if (t != .string) {
                try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps[{d}].title`：工程の名前は文字列で書きます。", .{i}));
            } else if (title.?.len == 0) {
                try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps[{d}].title`：工程の名前が空です。", .{i}));
            }
        } else try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps[{d}].title`：工程の名前がありません。", .{i}));
        if (Value.asString(step.get("status"))) |status| {
            if (std.mem.eql(u8, status, "in_progress")) {
                try at_work.append(arena, .{ .i = i, .title = title orelse "" });
            } else if (std.mem.eql(u8, status, "completed")) {
                completed += 1;
            } else if (!std.mem.eql(u8, status, "pending")) {
                try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps[{d}].status`：知らない状態です（{s}）。pending・in_progress・completed のどれかにします。", .{ i, status }));
            }
        } else try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps[{d}].status`：状態がありません。pending・in_progress・completed のどれかにします。", .{i}));
    }
    if (at_work.items.len > 1) {
        const places = try arena.alloc([]const u8, at_work.items.len);
        for (at_work.items, places) |w, *place| place.* = try std.fmt.allocPrint(arena, "steps[{d}]", .{w.i});
        try reasons.append(arena, try std.fmt.allocPrint(arena, "`steps`：in_progress の工程が {d} つあります（{s}）。今の工程は 1 つだけにします。", .{ at_work.items.len, try std.mem.join(arena, "・", places) }));
    }
    if (reasons.items.len > 0) return .{ .refused = reasons.items };
    return .{ .ok = .{
        .count = steps.len,
        .completed = completed,
        .current = if (at_work.items.len > 0) at_work.items[at_work.items.len - 1].title else null,
    } };
}

fn refuse(arena: Allocator, reason: []const u8) Allocator.Error!Checked {
    const list = try arena.alloc([]const u8, 1);
    list[0] = reason;
    return .{ .refused = list };
}

pub const Answer = struct { text: []const u8, is_error: bool };

/// What set_steps answers: the steps taken, or why they are not.
pub fn answer(arena: Allocator, args: Value) Allocator.Error!Answer {
    switch (try check(arena, args)) {
        .ok => |s| {
            const now = if (s.current) |t|
                try std.fmt.allocPrint(arena, "今の工程：{s}。", .{t})
            else if (s.completed == s.count)
                "すべての工程が終わりました。"
            else
                "今の工程はありません。";
            return .{
                .text = try std.fmt.allocPrint(arena, "工程を受けました（{d} 件中 {d} 件完了）。{s}", .{ s.count, s.completed, now }),
                .is_error = false,
            };
        },
        .refused => |reasons| {
            const lines = try arena.alloc([]const u8, reasons.len);
            for (reasons, lines) |r, *line| line.* = try std.fmt.allocPrint(arena, "- {s}", .{r});
            return .{
                .text = try std.fmt.allocPrint(arena, "工程を受けられません。直して、一覧をまるごと送り直します。\n\n{s}", .{try std.mem.join(arena, "\n", lines)}),
                .is_error = true,
            };
        },
    }
}

const TOOL_REST =
    \\{"title":"作業の工程を書く","description":"作業の工程の一覧を書く。Gasho の画面が、工程ごとの進み具合として利用者に見せる。毎回、工程の一覧をまるごと渡す（変わった工程だけを渡さない）。段階が 3 つ以上ある作業では、取りかかる前に呼び、工程を始めるときと終えるときに呼び直す。in_progress は 1 つまで。","inputSchema":{"type":"object","properties":{"steps":{"type":"array","minItems":1,"description":"工程の一覧。作業の順に並べる","items":{"type":"object","properties":{"title":{"type":"string","minLength":1,"description":"工程の名前。利用者が読む短い文（「試験を書く」など）"},"status":{"type":"string","enum":["pending","in_progress","completed"],"description":"pending（これから）・in_progress（今）・completed（終わった）"}},"required":["title","status"]}}},"required":["steps"]},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}
;

/// set_steps, as tools/list says it.
pub fn tool(arena: Allocator, name: []const u8) Allocator.Error!Value {
    const rest = json.parse(arena, TOOL_REST) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => unreachable,
    };
    var out = json.empty_object;
    try json.put(arena, &out, "name", .{ .string = name });
    for (rest.object.keys(), rest.object.values()) |k, v| try json.put(arena, &out, k, v);
    return out;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn parse(a: Allocator, text: []const u8) !Value {
    return json.parse(a, text);
}

test "a right list of steps is taken" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const args = try parse(a,
        \\{"steps":[{"title":"今の Activity の作りを読む","status":"completed"},{"title":"試作を書く","status":"in_progress"},{"title":"画面で確かめて報告する","status":"pending"}]}
    );
    const s = (try check(a, args)).ok;
    try testing.expectEqual(@as(usize, 3), s.count);
    try testing.expectEqual(@as(usize, 1), s.completed);
    try testing.expectEqualStrings("試作を書く", s.current.?);
    const got = try answer(a, args);
    try testing.expect(!got.is_error);
    try testing.expectEqualStrings("工程を受けました（3 件中 1 件完了）。今の工程：試作を書く。", got.text);
    const done = try parse(a, "{\"steps\":[{\"title\":\"読む\",\"status\":\"completed\"}]}");
    try testing.expectEqualStrings("工程を受けました（1 件中 1 件完了）。すべての工程が終わりました。", (try answer(a, done)).text);
    const ahead = try parse(a, "{\"steps\":[{\"title\":\"読む\",\"status\":\"pending\"}]}");
    try testing.expectEqualStrings("工程を受けました（1 件中 0 件完了）。今の工程はありません。", (try answer(a, ahead)).text);
}

fn expectReasons(a: Allocator, text: []const u8, want: []const []const u8) !void {
    const got = (try check(a, try parse(a, text))).refused;
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

test "two steps at work, an empty title and an unknown status are refused with their reasons" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const two = "{\"steps\":[{\"title\":\"読む\",\"status\":\"in_progress\"},{\"title\":\"書く\",\"status\":\"in_progress\"}]}";
    try expectReasons(a, two, &.{"`steps`：in_progress の工程が 2 つあります（steps[0]・steps[1]）。今の工程は 1 つだけにします。"});
    const got = try answer(a, try parse(a, two));
    try testing.expect(got.is_error);
    try testing.expect(std.mem.startsWith(u8, got.text, "工程を受けられません。"));
    try testing.expect(std.mem.find(u8, got.text, "- `steps`：in_progress の工程が 2 つあります") != null);

    try expectReasons(a, "{\"steps\":[{\"title\":\"  \",\"status\":\"pending\"},{\"status\":\"pending\"}]}", &.{
        "`steps[0].title`：工程の名前が空です。",
        "`steps[1].title`：工程の名前がありません。",
    });
    try expectReasons(a, "{\"steps\":[{\"title\":\"読む\",\"status\":\"done\"},{\"title\":\"書く\"}]}", &.{
        "`steps[0].status`：知らない状態です（done）。pending・in_progress・completed のどれかにします。",
        "`steps[1].status`：状態がありません。pending・in_progress・completed のどれかにします。",
    });
    // Not a list, an empty one, a step that is not an object, a title that is not a text.
    for ([_][]const u8{
        "{}",
        "{\"steps\":\"読む\"}",
        "{\"steps\":[]}",
        "{\"steps\":[\"読む\"]}",
        "{\"steps\":[{\"title\":1,\"status\":\"pending\"}]}",
    }) |text| try testing.expect((try answer(a, try parse(a, text))).is_error);
}

test "set_steps is named as it is given" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const t = try tool(arena.allocator(), "set_steps");
    try testing.expectEqualStrings("set_steps", Value.asString(t.get("name")).?);
    try testing.expectEqualStrings("name", t.object.keys()[0]);
}
