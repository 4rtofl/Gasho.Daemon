// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Stopping Claude and work in the background (daemon/busy/tests.rs), with a fake of Claude Code's prompt box, its
//! footer and its list of background tasks.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const protocol = @import("../proto/protocol.zig");
const at = @import("answer_test.zig");
const Fixture = at.Fixture;
const SID = at.SID;
const df = @import("dialog_fixtures.zig");
const stopping = @import("stopping.zig");
const input = @import("input.zig");

const RULE50 = @import("../visual/screen_fixtures.zig").rep("▔", 50);

const io = testing.io;
const gpa = testing.allocator;

comptime {
    _ = &stopping.stopHandedOn;
    _ = &stopping.closeTasks;
}

const Kind = protocol.BackgroundTaskKind;
const FakeTask = struct { id: []const u8, kind: Kind, label: []const u8, running: bool = true };

fn shell(id: []const u8, label: []const u8) FakeTask {
    return .{ .id = id, .kind = .shell, .label = label };
}

fn agent(id: []const u8, label: []const u8) FakeTask {
    return .{ .id = id, .kind = .agent, .label = label };
}

const Mode = enum { prompt, list, details };
const Focus = enum { box, item, agents };

/// As 2.1.325 draws the list, or as 2.1.331 does.
const Background = struct {
    v331: bool = false,
    tasks: []FakeTask,
    /// Claude's turn runs (the footer then says "esc to interrupt").
    turn: bool = false,
    box_text: []const u8 = "",
    mode: Mode = .prompt,
    focus: Focus = .box,
    cursor: usize = 0,
    /// Once x has stopped a task in the list, the next x goes to that task (and does nothing) until the cursor moves.
    stale: bool = false,
    details_of: usize = 0,
    /// The next call that presses this key fails, and the key does not reach the pane.
    lost_key: ?[]const u8 = null,
    /// What would have done harm: keys that reached the prompt box when they were not meant for it.
    harm: std.ArrayList([]const u8) = .empty,
    submitted: std.ArrayList([]const u8) = .empty,
    stopped: std.ArrayList([]const u8) = .empty,
    /// What the prompt box held after each paste.
    pasted: std.ArrayList([]u8) = .empty,

    fn deinit(b: *Background) void {
        b.harm.deinit(gpa);
        b.submitted.deinit(gpa);
        b.stopped.deinit(gpa);
        for (b.pasted.items) |x| gpa.free(x);
        b.pasted.deinit(gpa);
    }

    fn count(b: *const Background, kind: Kind) usize {
        var n: usize = 0;
        for (b.tasks) |t| n += @intFromBool(t.running and t.kind == kind);
        return n;
    }

    /// The tasks that run in the list's order: the shells, then the agents.
    fn nth(b: *const Background, n: usize) ?*FakeTask {
        var k: usize = 0;
        for ([_]Kind{ .shell, .agent }) |kind| for (b.tasks) |*t| {
            if (!t.running or t.kind != kind) continue;
            if (k == n) return t;
            k += 1;
        };
        return null;
    }

    fn activeLen(b: *const Background) usize {
        return b.count(.shell) + b.count(.agent);
    }

    /// The n-th task that runs, in the order they were given.
    fn active(b: *const Background, n: usize) ?*FakeTask {
        var k: usize = 0;
        for (b.tasks) |*t| {
            if (!t.running) continue;
            if (k == n) return t;
            k += 1;
        }
        return null;
    }

    fn stop(b: *Background, t: *FakeTask, close: bool) void {
        t.running = false;
        b.stopped.append(gpa, t.id) catch {};
        if (close) b.mode = .prompt;
        b.cursor = @min(b.cursor, b.activeLen());
    }

    fn openTasks(b: *Background) void {
        b.focus = .box;
        b.stale = false;
        b.mode = if (b.activeLen() == 1) .details else .list;
        b.cursor = 0;
        b.details_of = 0;
    }

    fn harmed(b: *Background, what: []const u8) void {
        b.harm.append(gpa, what) catch {};
    }

    fn promptKey(b: *Background, k: []const u8) void {
        if (eql(k, "Enter")) {
            if (b.focus == .item) return b.openTasks();
            if (b.focus == .agents) return b.harmed("Enter on the row of subagents");
            if (eql(b.box_text, "/tasks")) {
                b.box_text = "";
                if (b.turn) return b.harmed("/tasks while the turn runs");
                return b.openTasks();
            }
            if (b.box_text.len == 0) {
                b.harmed("Enter on the prompt box");
            } else {
                b.submitted.append(gpa, b.box_text) catch {};
                b.box_text = "";
            }
        } else if (eql(k, "Down")) {
            if (b.box_text.len > 0) return;
            if (b.count(.shell) > 0) {
                b.focus = .item;
            } else if (b.count(.agent) > 0) b.focus = .agents;
        } else if (eql(k, "Up")) {
            if (b.focus != .box) b.focus = .box else b.harmed("↑ on the prompt box");
        } else if (eql(k, "Esc")) {
            b.harmed("Esc on the prompt box");
        } else if (eql(k, "Ctrl u") or eql(k, "Backspace")) {
            b.box_text = "";
        } else b.harmed("a key typed into the prompt box");
    }

    fn eql(x: []const u8, y: []const u8) bool {
        return std.mem.eql(u8, x, y);
    }

    fn key(ctx: *anyopaque, k: []const u8) void {
        const b: *Background = @ptrCast(@alignCast(ctx));
        switch (b.mode) {
            .prompt => b.promptKey(k),
            .details => {
                if (eql(k, "Left")) {
                    b.mode = .list;
                    b.cursor = b.details_of;
                } else if (eql(k, "x")) {
                    if (b.active(b.details_of)) |t| b.stop(t, true);
                } else if (eql(k, "Esc") or eql(k, "Enter") or eql(k, " ")) b.mode = .prompt;
            },
            .list => {
                const rows = b.activeLen() + 1;
                if (eql(k, "Up") or eql(k, "Down")) b.stale = false;
                if (eql(k, "Up")) {
                    b.cursor -|= 1;
                } else if (eql(k, "Down")) {
                    b.cursor = @min(b.cursor + 1, rows - 1);
                } else if (eql(k, "Esc")) {
                    b.mode = .prompt;
                } else if (eql(k, "x")) {
                    if (b.nth(b.cursor)) |t| if (!b.stale) {
                        b.stop(t, false);
                        b.stale = true;
                    };
                } else if (eql(k, "Enter") and b.cursor < b.activeLen()) {
                    b.mode = .details;
                    b.details_of = b.cursor;
                }
            },
        }
    }

    fn paste(ctx: *anyopaque, text: []const u8) void {
        const b: *Background = @ptrCast(@alignCast(ctx));
        if (b.mode != .prompt) return b.harmed("paste into the list");
        const all = std.mem.concat(gpa, u8, &.{ b.box_text, text }) catch return;
        b.pasted.append(gpa, all) catch return gpa.free(all);
        b.box_text = all;
    }

    fn keysFail(ctx: *anyopaque, list: []const []const u8) bool {
        const b: *Background = @ptrCast(@alignCast(ctx));
        const lost = b.lost_key orelse return false;
        for (list) |k| if (eql(k, lost)) {
            b.lost_key = null;
            return true;
        };
        return false;
    }

    fn print(a: Allocator, comptime fmt: []const u8, args: anytype) ![]const u8 {
        return std.fmt.allocPrint(a, fmt, args);
    }

    fn mark(b: *const Background, n: usize) []const u8 {
        return if (n == b.cursor) "❯" else " ";
    }

    fn drawList(b: *const Background, a: Allocator, lines: *std.ArrayList([]const u8)) !void {
        const shells = b.count(.shell);
        const agents = b.count(.agent);
        const total = shells + agents;
        const groups = [_]struct { kind: Kind, name: []const u8, len: usize }{
            .{ .kind = .shell, .name = "Shells", .len = shells },
            .{ .kind = .agent, .name = if (b.v331) "Background agents" else "Local agents", .len = agents },
        };
        const both = shells > 0 and agents > 0;
        var summary: std.ArrayList([]const u8) = .empty;
        if (!b.v331) {
            if (shells > 0) try summary.append(a, try print(a, "{d} active shell{s}", .{ shells, if (shells > 1) "s" else "" }));
            if (agents > 0) try summary.append(a, try print(a, "{d} active agent{s}", .{ agents, if (agents > 1) "s" else "" }));
            const said = if (total == 0) "No tasks currently running" else try std.mem.join(a, " · ", summary.items);
            try lines.appendSlice(a, &.{ df.rule, "  Background", try print(a, "  {s}", .{said}) });
            var n: usize = 0;
            for (groups) |g| {
                if (g.len == 0) continue;
                if (both) try lines.append(a, try print(a, "    {s} ({d})", .{ g.name, g.len }));
                for (b.tasks) |t| {
                    if (!t.running or t.kind != g.kind) continue;
                    try lines.append(a, try print(a, "  {s} ● {s:<16}   running", .{ b.mark(n), t.label }));
                    n += 1;
                }
            }
            try lines.append(a, try print(a, "  {s}   Earlier in this session (0)", .{b.mark(total)}));
            try lines.appendSlice(a, &.{ "  ↑/↓ to select · Enter to view · x to stop ·", "  Esc to close" });
            return;
        }
        var ended: usize = 0;
        for (b.tasks) |t| ended += @intFromBool(!t.running);
        if (shells > 0) try summary.append(a, try print(a, "{d} shell{s}", .{ shells, if (shells > 1) "s" else "" }));
        if (agents > 0) try summary.append(a, try print(a, "{d} background agent{s}", .{ agents, if (agents > 1) "s" else "" }));
        const said = try std.mem.join(a, " · ", summary.items);
        try lines.appendSlice(a, &.{ RULE50, "  Background", if (said.len == 0) "" else try print(a, "  {s}", .{said}), "" });
        if (said.len == 0 and ended == 0) try lines.appendSlice(a, &.{ "  No tasks currently running", "" });
        var n: usize = 0;
        for (groups) |g| {
            if (g.len == 0) continue;
            if (both or ended > 0) try lines.append(a, try print(a, "    {s}", .{g.name}));
            for (b.tasks) |t| {
                if (!t.running or t.kind != g.kind) continue;
                try lines.append(a, try print(a, "  {s} ● {s}   running", .{ b.mark(n), t.label }));
                n += 1;
            }
            try lines.append(a, "");
        }
        if (ended > 0) {
            try lines.append(a, "    Completed");
            for (b.tasks) |t| {
                if (t.running) continue;
                try lines.append(a, try print(a, "    ✔ {s}   {s}", .{ t.label, if (t.kind == .agent) "done" else "killed" }));
            }
            try lines.append(a, "");
        }
        const away = b.cursor == total;
        try lines.appendSlice(a, &.{ try print(a, "  {s}   Earlier in this session (0)", .{b.mark(total)}), "" });
        try lines.append(a, if (!away) "  x to stop · Enter to view · Esc to close" else if (total == 0) "  Esc to close" else "  ↑/↓ to navigate · Esc to close");
    }

    fn prompt(b: *const Background, a: Allocator, lines: *std.ArrayList([]const u8)) !void {
        const shells = b.count(.shell);
        var footer: std.ArrayList([]const u8) = .empty;
        try footer.append(a, "  ⏵⏵ auto mode on");
        if (shells > 0) {
            const item = try print(a, "{d} shell{s}", .{ shells, if (shells > 1) "s" else "" });
            try footer.append(a, if (b.focus == .item) try print(a, "\x1b[7m{s}\x1b[27m", .{item}) else item);
        }
        try footer.append(a, if (b.turn) "esc to interrupt" else if (b.focus == .item) "Enter to view tasks" else "↓ to manage");
        try lines.appendSlice(a, &.{
            df.rule,
            if (b.box_text.len == 0) "❯ \x1b[2mstop the polling loop\x1b[22m" else try print(a, "❯ {s}", .{b.box_text}),
            df.rule,
            try std.mem.join(a, " · ", footer.items),
        });
        if (b.count(.agent) == 0) return;
        try lines.append(a, if (b.focus == .agents) "❯ ● main" else "  ● main");
        for (b.tasks) |t| {
            if (t.running and t.kind == .agent) try lines.append(a, try print(a, "  ◯ general-purpose  {s}… 7s", .{t.label[0..6]}));
        }
    }

    fn ansi(ctx: *anyopaque, a: Allocator) anyerror![]const u8 {
        const b: *Background = @ptrCast(@alignCast(ctx));
        var lines: std.ArrayList([]const u8) = .empty;
        try lines.append(a, "● launched");
        try lines.append(a, if (b.turn) "✻ Working… (5s · ↓ 1.2k tokens)" else if (b.count(.agent) > 0) "✻ Waiting for 1 background agent to finish" else "✻ Baked for 2s · done 4:11 PM");
        switch (b.mode) {
            .details => {
                const label = if (b.active(b.details_of)) |t| t.label else "";
                try lines.appendSlice(a, &.{ df.rule, "  Shell details", "  Status:   running", try print(a, "  Command:  {s}", .{label}), "  ← to go back · Esc/Enter/Space to close · x to", "  stop" });
            },
            .list => try b.drawList(a, &lines),
            .prompt => try b.prompt(a, &lines),
        }
        return std.mem.join(a, "\n", lines.items);
    }

    fn fake(b: *Background) at.Fake {
        return .{ .ctx = b, .key = key, .paste = paste, .keys_fail = keysFail, .ansi = ansi };
    }
};

fn background(f: *Fixture, b: *Background, status: []const u8) !void {
    try f.init(b.fake(), status);
    errdefer f.deinit();
    const a = f.a_();
    const tasks = try a.alloc(protocol.BackgroundTask, b.tasks.len);
    for (tasks, b.tasks) |*o, t| o.* = .{
        .id = t.id,
        .kind = t.kind,
        .title = if (t.kind == .agent) t.label else try std.fmt.allocPrint(a, "run {s}", .{t.id}),
        .command = if (t.kind == .shell) t.label else null,
        .started_at = 2,
    };
    var info = try f.shown();
    info.background = tasks;
    try f.track(info);
}

fn expectOk(r: protocol.CommandResult) !void {
    try testing.expectEqual(null, r.@"error");
    try testing.expectEqual(null, r.warning);
    try testing.expect(r.ok);
}

fn expectList(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn stopOne(f: *Fixture, id: ?[]const u8) !protocol.CommandResult {
    return stopping.stopTasks(f.l, f.a_(), SID, id, null);
}

fn interrupt(f: *Fixture) !protocol.CommandResult {
    return stopping.interrupt(f.l, f.a_(), SID);
}

test "stopping one shell tasks once claudes turn has ended the cursor on its row x then esc closes the list" {
    var tasks = [_]FakeTask{ shell("b1", "npm run dev"), shell("b2", "until gh run list --workflow release.yml; do sleep 60; done") };
    var b: Background = .{ .tasks = &tasks };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "idle");
    defer f.deinit();
    try expectOk(try stopOne(&f, "b2"));
    try expectList(&.{"b2"}, b.stopped.items);
    try testing.expectEqual(.prompt, b.mode);
    try expectList(&.{}, b.harm.items);
    try testing.expectEqual(@as(usize, 0), b.submitted.items.len);
}

test "stopping all of it a shell and a subagent" {
    var tasks = [_]FakeTask{ shell("b1", "sleep 900"), agent("a1", "copyright reader") };
    var b: Background = .{ .tasks = &tasks };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    try expectOk(try stopOne(&f, null));
    try testing.expectEqual(@as(usize, 2), b.stopped.items.len);
    try testing.expect(!tasks[0].running and !tasks[1].running);
    try testing.expectEqual(.prompt, b.mode);
    try expectList(&.{}, b.harm.items);
}

test "one task alone opens in its own view x there stops it and closes it" {
    var tasks = [_]FakeTask{shell("b1", "sleep 900")};
    var b: Background = .{ .tasks = &tasks };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "idle");
    defer f.deinit();
    try expectOk(try stopOne(&f, "b1"));
    try expectList(&.{"b1"}, b.stopped.items);
    try testing.expectEqual(.prompt, b.mode);
    try expectList(&.{}, b.harm.items);
}

test "while claudes turn runs down and enter only once the item for the tasks has the keys" {
    var tasks = [_]FakeTask{ shell("b1", "sleep 900"), shell("b2", "npm run dev") };
    var b: Background = .{ .tasks = &tasks, .turn = true };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    try expectOk(try stopOne(&f, "b1"));
    try expectList(&.{"b1"}, b.stopped.items);
    try expectList(&.{}, b.harm.items);
}

test "while claudes turn runs with only subagents down goes to their row up gives the keys back and nothing is pressed" {
    var tasks = [_]FakeTask{agent("a1", "copyright reader")};
    var b: Background = .{ .tasks = &tasks, .turn = true };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    const r = try stopOne(&f, "a1");
    try testing.expect(!r.ok);
    try testing.expect(std.mem.find(u8, r.@"error".?, "作業中") != null);
    try testing.expectEqual(.box, b.focus);
    try testing.expectEqual(@as(usize, 0), b.stopped.items.len);
    try expectList(&.{}, b.harm.items);
}

test "text in the prompt box is left alone nothing is stopped" {
    var tasks = [_]FakeTask{shell("b1", "sleep 900")};
    var b: Background = .{ .tasks = &tasks, .box_text = "書きかけ" };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "idle");
    defer f.deinit();
    try testing.expect(!(try stopOne(&f, "b1")).ok);
    try testing.expectEqualStrings("書きかけ", b.box_text);
    try testing.expectEqual(@as(usize, 0), b.stopped.items.len);
    try expectList(&.{}, b.harm.items);
}

test "a task the list does not show is not stopped in its place" {
    var tasks = [_]FakeTask{ shell("b1", "npm run dev"), shell("b2", "sleep 900") };
    var b: Background = .{ .tasks = &tasks };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "idle");
    defer f.deinit();
    var info = try f.shown();
    info.background = try std.mem.concat(f.a_(), protocol.BackgroundTask, &.{ info.background.?, &.{.{ .id = "b3", .kind = .shell, .title = "gone", .command = "pnpm exec wrangler tail", .started_at = 2 }} });
    try f.track(info);
    try testing.expect(!(try stopOne(&f, "b3")).ok);
    try testing.expectEqual(@as(usize, 0), b.stopped.items.len);
    try testing.expectEqual(.prompt, b.mode);
    try expectList(&.{}, b.harm.items);
}

test "stopping claude one esc and a second stop right after sends none" {
    var b: Background = .{ .tasks = &.{}, .turn = true };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    try expectOk(try interrupt(&f));
    try expectOk(try interrupt(&f));
    try io.sleep(.fromMilliseconds(50), .awake);
    try expectOk(try interrupt(&f));
    // The one Esc reached the prompt box, as it is meant to (the fake counts any Esc there).
    try expectList(&.{"Esc on the prompt box"}, b.harm.items);
}

// 4rtofl/Gasho.Daemon#445: a stop that failed is not one just made.
test "a stop refused for text in the prompt box stops the subagents when asked for again at once" {
    var tasks = [_]FakeTask{agent("a1", "copyright reader")};
    var b: Background = .{ .tasks = &tasks, .box_text = "書きかけ" };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    const r = try interrupt(&f);
    try testing.expect(!r.ok);
    try testing.expect(std.mem.find(u8, r.@"error".?, "書きかけ") != null);
    try testing.expectEqual(@as(usize, 0), b.stopped.items.len);
    b.box_text = "";
    try expectOk(try interrupt(&f));
    try expectList(&.{"a1"}, b.stopped.items);
    try expectList(&.{}, b.harm.items);
}

test "a stop that failed in the list of background tasks closes it and stops them when asked for again at once" {
    var tasks = [_]FakeTask{agent("a1", "copyright reader")};
    var b: Background = .{ .tasks = &tasks, .lost_key = "x" };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    try testing.expect(!(try interrupt(&f)).ok);
    try testing.expectEqual(@as(usize, 0), b.stopped.items.len);
    // Left open, the next stop would only close it.
    try testing.expectEqual(.prompt, b.mode);
    try expectOk(try interrupt(&f));
    try expectList(&.{"a1"}, b.stopped.items);
    try testing.expectEqual(.prompt, b.mode);
    try expectList(&.{}, b.harm.items);
}

test "an esc that could not be pressed is pressed when asked for again at once and then no second one" {
    var b: Background = .{ .tasks = &.{}, .turn = true, .lost_key = "Esc" };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "busy");
    defer f.deinit();
    try testing.expect(!(try interrupt(&f)).ok);
    try expectList(&.{}, b.harm.items);
    try expectOk(try interrupt(&f));
    try expectOk(try interrupt(&f));
    try expectList(&.{"Esc on the prompt box"}, b.harm.items);
}

test "stopping claude while it only waits for its subagents stops them not the shells and presses no esc on the box" {
    for ([_]bool{ false, true }) |v331| {
        var tasks = [_]FakeTask{ shell("b1", "npm run dev"), agent("a1", "copyright reader") };
        var b: Background = .{ .tasks = &tasks, .v331 = v331 };
        defer b.deinit();
        var f: Fixture = undefined;
        try background(&f, &b, "busy");
        defer f.deinit();
        try expectOk(try interrupt(&f));
        try expectList(&.{"a1"}, b.stopped.items);
        try testing.expect(tasks[0].running);
        try testing.expectEqual(.prompt, b.mode);
        try expectList(&.{}, b.harm.items);
    }
}

test "stopping claude when its turn has ended and only shells run no esc and the shells are pointed to" {
    var tasks = [_]FakeTask{shell("b1", "npm run dev")};
    var b: Background = .{ .tasks = &tasks };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "idle");
    defer f.deinit();
    const r = try interrupt(&f);
    try testing.expect(!r.ok);
    try testing.expect(std.mem.find(u8, r.@"error".?, "バックグラウンド") != null);
    try expectList(&.{}, b.harm.items);
    try testing.expectEqual(@as(usize, 0), b.stopped.items.len);
}

test "claude code 2 1 331 stopping one of two shells and one alone from its own view" {
    {
        var tasks = [_]FakeTask{ shell("b1", "npm run dev"), shell("b2", "sleep 900") };
        var b: Background = .{ .tasks = &tasks, .v331 = true };
        defer b.deinit();
        var f: Fixture = undefined;
        try background(&f, &b, "idle");
        defer f.deinit();
        try expectOk(try stopOne(&f, "b2"));
        try expectList(&.{"b2"}, b.stopped.items);
        try testing.expectEqual(.prompt, b.mode);
        try expectList(&.{}, b.harm.items);
    }
    var tasks = [_]FakeTask{shell("b1", "sleep 900")};
    var b: Background = .{ .tasks = &tasks, .v331 = true };
    defer b.deinit();
    var f: Fixture = undefined;
    try background(&f, &b, "idle");
    defer f.deinit();
    // As by hand: the view of the only task, then ← back to the list.
    b.mode = .details;
    Background.key(&b, "Left");
    try testing.expectEqual(.list, b.mode);
    try expectOk(try stopOne(&f, "b1"));
    try expectList(&.{"b1"}, b.stopped.items);
    try testing.expectEqual(.prompt, b.mode);
    try expectList(&.{}, b.harm.items);
}

test "a message waiting while the list of background tasks is left open closes it first even while the session is busy" {
    for ([_][]const u8{ "idle", "busy" }) |status| {
        var tasks = [_]FakeTask{.{ .id = "a1", .kind = .agent, .label = "slow helper", .running = false }};
        var b: Background = .{ .tasks = &tasks, .v331 = true, .mode = .list };
        defer b.deinit();
        var f: Fixture = undefined;
        try background(&f, &b, status);
        defer f.deinit();
        const r = try input.inputFrom(f.l, f.a_(), "r", SID, "次へ進んで", .{}, &.{}, .control);
        try testing.expect(r.ok);
        _ = try input.flushInput(f.l, f.a_(), SID);
        try testing.expectEqual(.prompt, b.mode);
        try expectList(&.{}, b.harm.items);
        // Claude Code goes on with the notice it held back, and the message is typed once the session is idle.
        try f.setStatus("idle");
        {
            f.l.lock();
            defer f.l.unlock();
            _ = f.l.settle_until.remove(f.l.gpa, SID);
        }
        _ = try input.flushInput(f.l, f.a_(), SID);
        try expectList(&.{"次へ進んで"}, b.submitted.items);
    }
}
