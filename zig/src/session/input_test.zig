// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of launch.rs about typing into a session (launch/tests.rs), with its fake Claude Code.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const protocol = @import("../proto/protocol.zig");
const Screen = @import("../visual/screen.zig").Screen;
const readScreen = @import("../visual/screen.zig").readScreen;
const input = @import("input.zig");
const launch = @import("launch.zig");
const launched = @import("launched.zig");
const managed = @import("managed.zig");
const terminal = @import("terminal.zig");
const Test = @import("daemon_test.zig").Test;

const io = testing.io;
const gpa = testing.allocator;

pub const SID = "11111111-2222-3333-4444-666666666666";
fn repeat(comptime s: []const u8, comptime n: usize) []const u8 {
    return comptime blk: {
        @setEvalBranchQuota(1_000_000);
        var out: []const u8 = "";
        for (0..n) |_| out = out ++ s;
        const done = out[0..out.len].*;
        break :blk &done;
    };
}
const RULE = repeat("─", 50);

// ---- the fake Claude Code --------------------------------------------------------------------------------------------

const TypedKey = union(enum) { key: []const u8, paste: []const u8 };

pub const Question = struct {
    /// "dismiss" when asked of a running session, "resume" when asked as it is resumed.
    esc: []const u8,
    on_resume: bool,
};

const Opens = union(enum) { panel: u32, permission, work, resume_question };

const Open = struct { opens: Opens, command: []const u8, escs: u32 };

const Command = struct { command: []const u8, opens: Opens };

/// The lines of the prompt box that `text` folds into in a 50-column terminal: 48 columns, a character outside ASCII
/// taking two.
fn boxRows(a: Allocator, text: []const u8) ![]const []const u8 {
    var rows: std.ArrayList([]const u8) = .empty;
    var lines = std.mem.splitScalar(u8, text, '\n');
    while (lines.next()) |line| {
        var from: usize = 0;
        var at: usize = 0;
        var width: usize = 0;
        var it = std.unicode.Utf8View.initUnchecked(line).iterator();
        while (it.nextCodepointSlice()) |c| {
            const w: usize = if (c.len == 1) 1 else 2;
            if (width + w > 48) {
                try rows.append(a, line[from..at]);
                from = at;
                width = 0;
            }
            at += c.len;
            width += w;
        }
        try rows.append(a, line[from..]);
    }
    return rows.items;
}

const BOX_ROWS = 20;

/// The rows of the /model picker, and the efforts it goes through.
const MODELS = [_][]const u8{ "Default (recommended)  Sonnet 5.5 · Efficient", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5" };
const EFFORTS = [_][]const u8{ "Low", "Medium", "High", "xHigh", "Max" };

/// Claude Code 2.1.322's prompt box, as far as the daemon sees and drives it.
pub const Fake = struct {
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    box: std.ArrayList(u8) = .empty,
    shell: bool = false,
    shell_on_paste: bool = false,
    ran: std.ArrayList([]const u8) = .empty,
    conversation: std.ArrayList([]const u8) = .empty,
    enter_delay_ms: i64 = 0,
    lose_enter: bool = false,
    submitted: std.ArrayList([]const u8) = .empty,
    queue: std.ArrayList(TypedKey) = .empty,
    busy_until: i64 = 0,
    pending: ?[]const u8 = null,
    enter_fails: bool = false,
    screen_fails_after: ?usize = null,
    above: std.ArrayList([]const u8) = .empty,
    question: ?Question = null,
    question_on_enter: ?Question = null,
    question_keys: std.ArrayList([]const u8) = .empty,
    /// Claude Code's file, written as the question opens and closes.
    registry: ?[]const u8 = null,
    opens: []const Command = &.{},
    open: ?Open = null,
    /// Claude Code's file of the session, written as a panel opens and closes.
    file: ?[]const u8 = null,
    pressed: std.ArrayList([]const u8) = .empty,
    reads: usize = 0,
    unreadable_on_enter: bool = false,
    unreadable: bool = false,
    /// Read into `read_then` as each text is pasted (managed.json, say).
    read_at_paste: ?[]const u8 = null,
    read_then: std.ArrayList([]const u8) = .empty,
    /// The next paste goes in, and the terminal says it failed.
    paste_fails: bool = false,
    /// The /model picker: open, the row of its cursor, and what it has chosen.
    picker: bool = false,
    cursor: usize = 3,
    model: usize = 3,
    effort: usize = 1,
    picker_effort: usize = 1,
    fast: bool = false,
    /// The permission mode under the box, and those Shift+Tab goes round.
    mode: []const u8 = "auto",
    modes: []const []const u8 = &.{ "auto", "manual", "acceptEdits", "plan" },
    /// The terminal's host is one from before Shift+Tab: it refuses the key.
    old_host: bool = false,
    /// Runs as a text is pasted (a tool call that starts meanwhile, say), and what Enter saw of it.
    on_paste: ?*const fn (ctx: *anyopaque) void = null,
    on_paste_ctx: *anyopaque = undefined,

    pub fn a(f: *Fake) Allocator {
        return f.arena.allocator();
    }

    pub fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    pub fn lock(f: *Fake) void {
        f.mutex.lockUncancelable(io);
    }

    pub fn unlock(f: *Fake) void {
        f.mutex.unlock(io);
    }

    pub fn dupe(f: *Fake, s: []const u8) []const u8 {
        return f.a().dupe(u8, s) catch unreachable;
    }

    pub fn add(f: *Fake, list: *std.ArrayList([]const u8), s: []const u8) void {
        list.append(f.a(), f.dupe(s)) catch unreachable;
    }

    pub fn setBox(f: *Fake, s: []const u8) void {
        f.box.clearRetainingCapacity();
        f.box.appendSlice(f.a(), s) catch unreachable;
    }

    pub fn pump(f: *Fake) void {
        while (true) {
            if (util.nowMs() < f.busy_until) return;
            if (f.pending) |text| {
                f.pending = null;
                f.box.clearRetainingCapacity();
                if (std.mem.eql(u8, text, "/model")) {
                    f.picker = true;
                    f.cursor = f.model;
                    f.picker_effort = f.effort;
                    continue;
                }
                f.add(&f.conversation, std.fmt.allocPrint(f.a(), "❯ {s}", .{text}) catch unreachable);
                if (std.mem.startsWith(u8, text, "/fast ")) {
                    f.fast = std.mem.eql(u8, text["/fast ".len..], "on");
                    f.add(&f.conversation, if (f.fast) "  ⎿  Fast mode ON" else "  ⎿  Fast mode OFF");
                } else if (std.mem.eql(u8, text, "/plan")) {
                    f.mode = "plan";
                    f.add(&f.conversation, "  ⎿  Enabled plan mode");
                } else f.add(&f.submitted, text);
                continue;
            }
            if (f.queue.items.len == 0) return;
            switch (f.queue.orderedRemove(0)) {
                .paste => |t| if (f.shell_on_paste and f.box.items.len == 0) {
                    f.shell = true;
                    f.setBox(t);
                } else if (std.mem.startsWith(u8, t, "!") and f.box.items.len == 0 and !f.shell and f.question == null) {
                    f.shell = true;
                    f.box.appendSlice(f.a(), t[1..]) catch unreachable;
                } else f.box.appendSlice(f.a(), t) catch unreachable,
                .key => |k| if (f.question != null) f.questionKey(k) else if (f.picker) f.pickerKey(k) else f.key(k),
            }
        }
    }

    pub fn writeState(f: *Fake, file: ?[]const u8, status: []const u8, waiting_for: ?[]const u8) void {
        const path = file orelse return;
        const w = if (waiting_for) |x| std.fmt.allocPrint(f.a(), "\"{s}\"", .{x}) catch unreachable else "null";
        const text = std.fmt.allocPrint(f.a(), "{{\"pid\":{d},\"sessionId\":\"{s}\",\"status\":\"{s}\",\"waitingFor\":{s}}}", .{ std.c.getpid(), SID, status, w }) catch unreachable;
        fs.write(io, path, text, .{}) catch unreachable;
    }

    pub fn openPanel(f: *Fake, opens: Opens, command: []const u8) void {
        const escs: u32 = if (opens == .panel) opens.panel else 1;
        f.writeState(f.file, "waiting", if (opens == .permission) "permission prompt" else "dialog open");
        f.open = .{ .opens = opens, .command = f.dupe(command), .escs = escs };
    }

    pub fn key(f: *Fake, k: []const u8) void {
        f.add(&f.pressed, k);
        if (f.open) |*o| {
            if (std.mem.eql(u8, k, "Esc")) {
                o.escs -= 1;
                if (o.escs == 0) {
                    f.open = null;
                    f.add(&f.conversation, "  ⎿  Closed");
                    f.writeState(f.file, "idle", null);
                }
            }
            return;
        }
        var words = std.mem.tokenizeAny(u8, f.box.items, " \n");
        const command = f.dupe(words.next() orelse "");
        if (std.mem.eql(u8, k, "Enter")) {
            for (f.opens) |o| {
                if (!std.mem.eql(u8, o.command, command)) continue;
                if (o.opens == .work) {
                    f.writeState(f.file, "busy", null);
                } else {
                    f.add(&f.conversation, std.fmt.allocPrint(f.a(), "❯ {s}", .{f.box.items}) catch unreachable);
                    f.add(&f.submitted, f.box.items);
                    f.box.clearRetainingCapacity();
                    f.openPanel(o.opens, command);
                    return;
                }
                break;
            }
        }
        if (std.mem.eql(u8, k, "Ctrl u")) {
            const line_at = if (std.mem.lastIndexOfScalar(u8, f.box.items, '\n')) |i| i + 1 else 0;
            const rows = boxRows(f.a(), f.box.items[line_at..]) catch unreachable;
            var keep: usize = 0;
            for (rows[0 .. rows.len - 1]) |r| keep += r.len;
            f.box.shrinkRetainingCapacity(line_at + keep);
        } else if (std.mem.eql(u8, k, "Backspace")) {
            if (f.box.items.len == 0) {
                f.shell = false;
            } else {
                var n = f.box.items.len - 1;
                while (n > 0 and (f.box.items[n] & 0xc0) == 0x80) n -= 1;
                f.box.shrinkRetainingCapacity(n);
            }
        } else if (std.mem.eql(u8, k, "Enter")) {
            if (f.box.items.len == 0) return;
            if (f.shell) {
                f.shell = false;
                f.add(&f.conversation, std.fmt.allocPrint(f.a(), "! {s}", .{f.box.items}) catch unreachable);
                f.add(&f.ran, f.box.items);
                f.box.clearRetainingCapacity();
                return;
            }
            if (f.lose_enter) {
                f.lose_enter = false;
                return;
            }
            if (f.unreadable_on_enter) {
                f.unreadable_on_enter = false;
                f.unreadable = true;
                return;
            }
            if (f.question_on_enter) |q| {
                f.question_on_enter = null;
                f.openQuestion(q);
                return;
            }
            f.busy_until = util.nowMs() + f.enter_delay_ms;
            f.pending = f.dupe(f.box.items);
        } else if (std.mem.eql(u8, k, "Esc")) {
            var i: usize = 0;
            while (i < f.above.items.len) {
                const line = f.above.items[i];
                if (std.mem.indexOf(u8, line, "Teach auto mode") != null or std.mem.indexOf(u8, line, "Esc to cancel") != null) {
                    _ = f.above.orderedRemove(i);
                } else i += 1;
            }
        } else if (std.mem.eql(u8, k, "Shift Tab")) {
            for (f.modes, 0..) |m, i| {
                if (std.mem.eql(u8, m, f.mode)) {
                    f.mode = f.modes[(i + 1) % f.modes.len];
                    break;
                }
            }
        } else if (std.mem.eql(u8, k, "0") and f.hasAbove("Dismiss")) {
            f.above.clearRetainingCapacity();
        } else if (k.len == 1) {
            f.box.appendSlice(f.a(), k) catch unreachable;
        }
    }

    pub fn pickerKey(f: *Fake, k: []const u8) void {
        f.add(&f.pressed, k);
        if (std.mem.eql(u8, k, "s")) {
            f.model = f.cursor;
            f.effort = f.picker_effort;
            f.picker = false;
            f.add(&f.conversation, "❯ /model");
            const effort = std.ascii.allocLowerString(f.a(), EFFORTS[f.effort]) catch unreachable;
            var name = std.mem.splitSequence(u8, MODELS[f.model], "  ");
            f.add(&f.conversation, std.fmt.allocPrint(f.a(), "  ⎿  Set model to {s} for this session only with {s} effort", .{ name.first(), effort }) catch unreachable);
        } else if (std.mem.eql(u8, k, "Esc")) {
            f.picker = false;
            f.add(&f.conversation, "❯ /model");
            f.add(&f.conversation, "  ⎿  Kept model as X");
        } else if (std.mem.eql(u8, k, "Up")) {
            f.cursor -|= 1;
        } else if (std.mem.eql(u8, k, "Down")) {
            f.cursor = @min(f.cursor + 1, MODELS.len - 1);
        } else if (std.mem.eql(u8, k, "Right")) {
            f.picker_effort = @min(f.picker_effort + 1, EFFORTS.len - 1);
        } else if (std.mem.eql(u8, k, "Left")) {
            f.picker_effort -|= 1;
        }
    }

    pub fn pickerScreen(f: *Fake, al: Allocator, lines: *std.ArrayList([]const u8)) !void {
        try lines.appendSlice(al, &.{ repeat("▔", 50), "   Select model" });
        for (MODELS, 0..) |m, i| {
            try lines.append(al, try std.fmt.allocPrint(al, "   {s} {d}.  {s}{s}", .{
                @as([]const u8, if (i == f.cursor) "❯" else " "),
                i + 1,
                m,
                @as([]const u8, if (i == f.model) " ✔" else ""),
            }));
        }
        try lines.appendSlice(al, &.{
            "       ▸   More models",
            try std.fmt.allocPrint(al, "   ◐ {s} effort ←/→ to adjust", .{EFFORTS[f.picker_effort]}),
            "   Enter to set as default · s to use this",
            "   session only · Esc to cancel",
        });
    }

    pub fn footer(f: *Fake) []const u8 {
        if (f.fast) return "  ↯ ? for shortcuts";
        if (std.mem.eql(u8, f.mode, "manual")) return "  ⏸ manual mode on · ? for shortcuts";
        if (std.mem.eql(u8, f.mode, "acceptEdits")) return "  ⏵⏵ accept edits on (shift+tab to cycle)";
        if (std.mem.eql(u8, f.mode, "plan")) return "  ⏸ plan mode on (shift+tab to cycle)";
        if (std.mem.eql(u8, f.mode, "bypassPermissions")) return "  ⏵⏵ bypass permissions on (shift+tab to cycle)";
        return "  ⏵⏵ auto mode on (shift+tab to cycle)";
    }

    pub fn hasAbove(f: *Fake, needle: []const u8) bool {
        for (f.above.items) |l| if (std.mem.indexOf(u8, l, needle) != null) return true;
        return false;
    }

    pub fn openQuestion(f: *Fake, q: Question) void {
        f.question = q;
        f.writeState(f.registry, "waiting", "dialog open");
    }

    pub fn questionKey(f: *Fake, k: []const u8) void {
        f.add(&f.question_keys, k);
        const q = &(f.question orelse return);
        const enter = std.mem.eql(u8, k, "Enter");
        const esc = std.mem.eql(u8, k, "Esc");
        if (std.mem.eql(u8, k, "Up")) {
            q.on_resume = true;
        } else if (std.mem.eql(u8, k, "Down")) {
            q.on_resume = false;
        } else if (esc and (std.mem.eql(u8, q.esc, "dismiss") or std.mem.eql(u8, q.esc, "resume"))) {} else if (enter and !q.on_resume) {
            f.conversation.clearRetainingCapacity();
            f.add(&f.conversation, "（新しい会話）");
        } else if (!enter) return;
        if (enter or esc) {
            f.question = null;
            f.writeState(f.registry, "idle", "dialog open");
        }
    }

    /// screen::tests::resume_screen.
    pub fn resumeScreen(al: Allocator, on_resume: bool, numbered: bool, esc: []const u8) ![]const u8 {
        const x = if (on_resume) "❯" else " ";
        const y = if (on_resume) " " else "❯";
        const one = if (numbered) "1. " else "";
        const two = if (numbered) "2. " else "";
        return std.fmt.allocPrint(al, "{s}\n" ++
            " Resume this conversation?\n\n" ++
            " This conversation has been inactive for 4h 0m and is 219.1k tokens long.\n\n" ++
            " Resuming re-reads the full conversation with your next message, which uses extra tokens.\n" ++
            " Starting a new conversation now is much faster and uses a lot less of your limit.\n" ++
            " This conversation stays available in /resume.\n\n" ++
            " {s} {s}Resume\n" ++
            " {s} {s}Start a new conversation\n\n" ++
            " Enter to confirm · Esc to {s}\n", .{ repeat("▔", 50), x, one, y, two, esc });
    }

    pub fn ansi(f: *Fake, al: Allocator) ![]const u8 {
        f.pump();
        if (f.question) |q| return resumeScreen(al, q.on_resume, !std.mem.eql(u8, q.esc, "dismiss"), q.esc);
        var lines: std.ArrayList([]const u8) = .empty;
        try lines.appendSlice(al, &.{ " ▐▛███▛█   Claude Code v2.1.322", "❯ 前の指示", "● はい" });
        try lines.appendSlice(al, f.conversation.items);
        if (f.open) |o| {
            switch (o.opens) {
                .panel => try lines.appendSlice(al, &.{
                    repeat("▔", 50),
                    try std.fmt.allocPrint(al, "  The panel of {s}", .{o.command}),
                    "  ❯ First",
                    "  ↑/↓ to navigate · Esc to close",
                    "",
                }),
                .resume_question => try lines.appendSlice(al, &.{
                    repeat("▔", 50),
                    "  Resume this conversation?",
                    "  This conversation has been inactive for 8h 32m and is 585.7k tokens long.",
                    "  ❯ Resume",
                    "    Start a new conversation",
                    "  Enter to confirm · Esc to dismiss",
                    "",
                }),
                else => try lines.appendSlice(al, &.{
                    RULE,
                    try std.fmt.allocPrint(al, " Bash command {s}", .{o.command}),
                    " Do you want to proceed?",
                    " ❯ 1. Yes",
                    "   2. No",
                    "",
                    " Esc to cancel · Tab to amend",
                }),
            }
            return std.mem.join(al, "\n", lines.items);
        }
        if (f.picker) {
            try f.pickerScreen(al, &lines);
            return std.mem.join(al, "\n", lines.items);
        }
        try lines.appendSlice(al, f.above.items);
        const mark = if (f.shell) "!" else "❯";
        var rows: std.ArrayList([]const u8) = .empty;
        if (f.box.items.len == 0) {
            try rows.append(al, if (f.shell) "! " else "❯ \x1b[2m前の指示をもう一度\x1b[22m");
        } else {
            for (try boxRows(al, f.box.items), 0..) |r, i| {
                try rows.append(al, try std.fmt.allocPrint(al, "{s} {s}", .{ if (i == 0) mark else " ", r }));
            }
        }
        const hidden = rows.items.len -| BOX_ROWS;
        if (!f.unreadable) {
            if (hidden > 0) {
                const rule = try std.fmt.allocPrint(al, "─── ↑ {d} more ", .{hidden});
                const chars = std.unicode.utf8CountCodepoints(rule) catch unreachable;
                var full: std.ArrayList(u8) = .empty;
                try full.appendSlice(al, rule);
                for (0..50 - chars) |_| try full.appendSlice(al, "─");
                try lines.append(al, full.items);
            } else try lines.append(al, RULE);
        }
        try lines.appendSlice(al, rows.items[hidden..]);
        try lines.appendSlice(al, &.{ RULE, f.footer(), "" });
        return std.mem.join(al, "\n", lines.items);
    }

    // The terminal.

    pub fn start(_: *anyopaque, _: Allocator, _: terminal.TerminalStart, why: *Why) terminal.Error!i64 {
        return why.fail(gpa, "no", .{});
    }
    pub fn screenOf(ctx: *anyopaque, al: Allocator, _: []const u8, why: *Why) terminal.Error!Screen {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        f.reads += 1;
        if (f.screen_fails_after) |n| {
            if (n == 0) return why.fail(al, "dump-screen failed", .{});
            f.screen_fails_after = n - 1;
        }
        return readScreen(al, try f.ansi(al));
    }
    pub fn keys(ctx: *anyopaque, al: Allocator, _: []const u8, list: []const []const u8, why: *Why) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        var entered = false;
        for (list) |k| {
            if (f.old_host and std.mem.eql(u8, k, "Shift Tab")) return why.fail(al, "unknown key", .{});
            f.queue.append(f.a(), .{ .key = f.dupe(k) }) catch unreachable;
            entered = entered or std.mem.eql(u8, k, "Enter");
        }
        f.pump();
        if (f.enter_fails and entered) return why.fail(al, "send-keys timed out", .{});
    }
    pub fn paste(ctx: *anyopaque, al: Allocator, _: []const u8, text: []const u8, why: *Why) terminal.Error!void {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        if (f.read_at_paste) |file| f.add(&f.read_then, fs.readFile(f.a(), io, file) catch unreachable);
        if (f.paste_fails) {
            f.paste_fails = false;
            return why.fail(al, "paste timed out", .{});
        }
        f.queue.append(f.a(), .{ .paste = f.dupe(text) }) catch unreachable;
        f.pump();
        if (f.on_paste) |hook| hook(f.on_paste_ctx);
    }
    pub fn kill(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!void {}
    pub fn live(_: *anyopaque, _: Allocator) terminal.Error![]const terminal.Named {
        return &.{};
    }
    pub fn hello(_: *anyopaque, _: Allocator, _: []const u8) terminal.Error!?terminal.HostHello {
        return null;
    }
    pub fn zellij(_: *anyopaque, _: Allocator) terminal.Error![]const []const u8 {
        return &.{};
    }
    pub fn useZellij(_: *anyopaque, _: []const u8) terminal.Error!void {}
    pub fn inOwnScope(_: *anyopaque, _: Allocator, _: []const u8, command: []const []const u8) terminal.Error![]const []const u8 {
        return command;
    }

    const vtable: terminal.SessionTerminal.VTable = .{
        .start = start,
        .screen = screenOf,
        .keys = keys,
        .paste = paste,
        .kill = kill,
        .live = live,
        .hello = hello,
        .zellijSessions = zellij,
        .useZellij = useZellij,
        .inOwnScope = inOwnScope,
    };
};

/// A daemon whose terminal is the fake Claude Code and whose session is idle (its Claude Code is this process).
pub const World = struct {
    t: Test,
    f: Fake,
    l: *launched.Launched,

    pub fn init(w: *World) !void {
        try w.t.init(.{});
        w.f = .{ .arena = .init(gpa) };
        const script = try w.t.path("claude-bin", .{});
        try util.writeProgram(io, script, "#!/bin/sh\necho '[]'\n");
        w.t.d.cfg.claude_bin = script;
        w.t.d.can_launch = true;
        w.l = try launched.Launched.create(w.t.c, .{ .context = &w.f, .vtable = &Fake.vtable }, "native");
        w.l.enter_wait_ms = 400;
        try fs.makeDirs(io, try w.t.path("claude/sessions", .{}), 0o700);
        try w.status("idle");
        var m = managed.ManagedSession.init(SID, "z", std.c.getpid(), w.t.dir, "fake");
        m.launched_at = 1;
        w.l.lock();
        defer w.l.unlock();
        try w.l.managed.add(m);
    }

    pub fn deinit(w: *World) void {
        w.t.d.tasks.cancel(io);
        w.l.destroy();
        w.t.deinit();
        w.f.arena.deinit();
    }

    pub fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    pub fn registryFile(w: *World) ![]const u8 {
        return w.t.path("claude/sessions/{d}.json", .{std.c.getpid()});
    }

    pub fn registry(w: *World, status_: []const u8, waiting_for: ?[]const u8) !void {
        w.f.writeState(try w.registryFile(), status_, waiting_for);
    }

    pub fn status(w: *World, s: []const u8) !void {
        try w.registry(s, null);
    }

    pub fn send(w: *World, request: []const u8, text: []const u8) !protocol.CommandResult {
        return input.input(w.l, w.al(), request, SID, text, .{}, &.{});
    }

    pub fn flush(w: *World) !void {
        _ = try input.flushInput(w.l, w.al(), SID);
    }

    pub fn typeIn(w: *World, text: []const u8, entered: bool, keep: bool) !input.TypeResult {
        var why: Why = .{};
        return input.typeInput(w.l, w.al(), "z", text, entered, keep, null, &why);
    }

    pub fn settled(w: *World) void {
        w.l.lock();
        defer w.l.unlock();
        _ = w.l.settle_until.remove(gpa, SID);
    }

    pub fn pending(w: *World) usize {
        w.l.lock();
        defer w.l.unlock();
        return w.l.managed.pending(SID);
    }

    pub fn submitted(w: *World) []const []const u8 {
        w.f.lock();
        defer w.f.unlock();
        w.f.pump();
        return w.f.submitted.items;
    }

    pub fn ran(w: *World) []const []const u8 {
        w.f.lock();
        defer w.f.unlock();
        w.f.pump();
        return w.f.ran.items;
    }

    pub fn escs(w: *World) usize {
        var n: usize = 0;
        for (w.f.pressed.items) |k| n += @intFromBool(std.mem.eql(u8, k, "Esc"));
        return n;
    }
};

fn expectTexts(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn has(text: ?[]const u8, needle: []const u8) !void {
    if (text == null or std.mem.indexOf(u8, text.?, needle) == null) {
        std.debug.print("{?s} does not have {s}\n", .{ text, needle });
        return error.TestUnexpectedResult;
    }
}

fn sleep(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

test "the dim suggestion in an empty box is not typed text the input goes in once and is sent" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try testing.expectEqual(.sent, try w.typeIn("テストを直して", false, false));
    try expectTexts(&.{"テストを直して"}, w.submitted());
}

test "an input into a box that can take it reads the screen three times without waiting before the first" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const at = util.nowMs();
    try testing.expectEqual(.sent, try w.typeIn("すぐ送って", false, false));
    // At once, then 50 ms after the paste and after the Enter; waiting 150 ms before each read took 450 ms.
    try testing.expect(util.nowMs() - at < 300);
    try testing.expectEqual(3, w.f.reads);
    try expectTexts(&.{"すぐ送って"}, w.submitted());
}

test "a long paragraph whose prompt box collapses once pasted is entered and sent" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const paragraph = repeat("長い段落の指示を送ります。", 40);
    try testing.expectEqual(.sent, try w.typeIn(paragraph, false, false));
    try expectTexts(&.{paragraph}, w.submitted());
}

test "a collapsed prompt box left holding text is emptied of its hidden lines too before the input goes in" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // A stopped prompt that Claude Code put back: 26 lines, of which the box shows 20.
    for (1..27) |i| {
        if (i > 1) try w.f.box.append(w.f.a(), '\n');
        try w.f.box.appendSlice(w.f.a(), try std.fmt.allocPrint(w.al(), "止めた指示の {d} 行目", .{i}));
    }
    try has(try w.f.ansi(w.al()), "─── ↑ 6 more ─");
    try testing.expectEqual(.sent, try w.typeIn("続けて", false, false));
    try expectTexts(&.{"続けて"}, w.submitted());
}

test "after enter a screen whose prompt box cannot be read is not taken for a sent input" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.unreadable_on_enter = true;
    try testing.expectEqual(.unsure, try w.typeIn("読めない入力欄", false, false));
    try testing.expectEqual(0, w.submitted().len);
    try testing.expectEqualStrings("読めない入力欄", w.f.box.items);
}

test "an enter taken late is never pressed again the next look finds the box empty and types nothing" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.enter_delay_ms = 900;
    try testing.expectEqual(.unsure, try w.typeIn("長い作業をお願いします", false, false));
    try sleep(700);
    try testing.expectEqual(.sent, try w.typeIn("長い作業をお願いします", true, false));
    try expectTexts(&.{"長い作業をお願いします"}, w.submitted());
}

test "a lost enter is pressed once more when the next look finds the text still in the box" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.lose_enter = true;
    try testing.expectEqual(.unsure, try w.typeIn("消えた Enter", false, false));
    try testing.expectEqual(.sent, try w.typeIn("消えた Enter", true, false));
    try expectTexts(&.{"消えた Enter"}, w.submitted());
}

test "a box someone types in is left alone by gasho daemons own inputs and emptied for the others" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.setBox("途中まで");
    try testing.expectEqual(.not_typed, try w.typeIn("/rename x", false, true));
    try testing.expectEqualStrings("途中まで", w.f.box.items);
    try testing.expectEqual(.sent, try w.typeIn("続けて", false, false));
    try expectTexts(&.{"続けて"}, w.submitted());
}

test "a notice above the prompt box is closed first" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.add(&w.f.above, "● How is Claude doing this session? (optional)");
    w.f.add(&w.f.above, "  1: Bad    2: Fine   3: Good   0: Dismiss");
    try testing.expectEqual(.sent, try w.typeIn("はい", false, false));
    try expectTexts(&.{"はい"}, w.submitted());
}

/// The fake Claude Code asks about resuming, and the session waits on it.
fn asking(w: *World, q: Question) !void {
    w.f.registry = try w.registryFile();
    w.f.openQuestion(q);
}

const RESUMED = "次の返答は会話をすべて読み直すので、時間とトークンが多くかかります。";
const UNANSWERED = "会話の再開の確認には Gasho から答えられません。ターミナルで Resume を選んでください。";

test "asked about resuming a session that sat idle gasho chooses resume with enter and types the waiting input" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // The cursor is on "Start a new conversation": it is moved to "Resume" before Enter, and Esc is not pressed.
    try asking(&w, .{ .esc = "dismiss", .on_resume = false });
    const r = try w.send("r", "続けて");
    try expectTexts(&.{ "Up", "Enter" }, w.f.question_keys.items);
    for (w.f.conversation.items) |line| try testing.expect(std.mem.indexOf(u8, line, "新しい会話") == null);
    try expectTexts(&.{"続けて"}, w.submitted());
    try testing.expectEqual(0, w.pending());
    try testing.expectEqualStrings(RESUMED, r.warning.?);
}

test "asked about resuming as it was resumed the question is answered with esc and the input follows" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try asking(&w, .{ .esc = "resume", .on_resume = true });
    _ = try w.send("r", "続けて");
    try expectTexts(&.{"Esc"}, w.f.question_keys.items);
    try expectTexts(&.{"続けて"}, w.submitted());
}

test "a question about resuming that gasho cannot answer gets no key and the input waits with why" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try asking(&w, .{ .esc = "go back", .on_resume = true });
    const r = try w.send("r", "続けて");
    try testing.expectEqual(0, w.f.question_keys.items.len);
    try testing.expectEqual(0, w.submitted().len);
    try testing.expectEqual(true, r.queued);
    try testing.expectEqualStrings(UNANSWERED, r.warning.?);
    // Answered in the terminal: the input follows.
    w.f.questionKey("Enter");
    w.settled();
    try w.flush();
    try expectTexts(&.{"続けて"}, w.submitted());
}

test "a waiting input held back by a question gasho cannot answer shows the session waiting on it until it is answered" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try asking(&w, .{ .esc = "go back", .on_resume = true });
    // Queued earlier, and tried by a refresh: no warning reaches Gasho from there.
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .text = "続けて" });
    }
    try w.flush();
    const view = struct {
        fn of(x: *World) protocol.SessionInfo {
            var list = [_]protocol.SessionInfo{@import("state.zig").newSession(.{ .session_id = SID, .cwd = x.t.dir })};
            return launch.view(x.l, x.al(), &list)[0];
        }
    }.of;
    const shown = view(&w);
    try testing.expectEqual(.waiting, shown.status);
    try has(shown.waiting_for, "gasho-daemon attach z");
    try testing.expect(std.mem.indexOf(u8, shown.waiting_for.?, "端末") == null);
    try testing.expectEqual(0, w.submitted().len);
    // Answered in the terminal: the next look sends the input at once, and the session is no longer shown waiting.
    w.f.questionKey("Enter");
    try w.flush();
    try expectTexts(&.{"続けて"}, w.submitted());
    const after = view(&w);
    try testing.expect(after.status != .waiting);
    try testing.expectEqual(null, after.waiting_for);
}

test "asked about resuming while claude codes file still says idle gasho answers and types the input" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try asking(&w, .{ .esc = "dismiss", .on_resume = true });
    try w.status("idle");
    const r = try w.send("r", "続けて");
    try expectTexts(&.{"Enter"}, w.f.question_keys.items);
    try expectTexts(&.{"続けて"}, w.submitted());
    try testing.expectEqualStrings(RESUMED, r.warning.?);
}

test "while the session waits for a permission request a question about resuming on the screen gets no key" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try asking(&w, .{ .esc = "resume", .on_resume = true });
    try w.registry("waiting", "permission prompt");
    const r = try w.send("r", "続けて");
    try testing.expectEqual(0, w.f.question_keys.items.len);
    try testing.expectEqual(0, w.submitted().len);
    try testing.expectEqual(true, r.queued);
}

test "a question about resuming that opens as enter is pressed is not taken for sent the text follows once it is answered" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.registry = try w.registryFile();
    w.f.question_on_enter = .{ .esc = "dismiss", .on_resume = true };
    const r = try w.send("r", "続けて");
    try has(r.warning, "まだ残っていれば送ります");
    try testing.expectEqual(0, w.submitted().len);
    try testing.expectEqual(1, w.pending());
    w.settled();
    try w.flush();
    try expectTexts(&.{"Enter"}, w.f.question_keys.items);
    try expectTexts(&.{"続けて"}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "after a stop a text whose late enter was taken is not sent again when claude code puts it back in the box" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.f.enter_delay_ms = 900;
    const r = try w.send("r", "テストを流して");
    try has(r.warning, "まだ残っていれば送ります");
    try sleep(700);
    // Claude Code took the Enter late and works on it.
    try expectTexts(&.{"テストを流して"}, w.submitted());
    // The session is seen busy.
    try w.status("busy");
    w.settled();
    try w.flush();
    try w.status("idle");
    // Stopped before the reply: Claude Code puts the text back into the box.
    w.f.setBox("テストを流して");
    w.settled();
    try w.flush();
    try sleep(300);
    try expectTexts(&.{"テストを流して"}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

fn headEntered(w: *World) bool {
    w.l.lock();
    defer w.l.unlock();
    return w.l.managed.peekPtr(SID).?.entered;
}

test "a text whose enter may have been pressed is never pasted again even when a later try finds no prompt box" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // The Enter key fails after it reached the pane, and Claude Code takes it late.
    w.f.enter_delay_ms = 900;
    w.f.enter_fails = true;
    const r = try w.send("r", "一度だけ送って");
    try testing.expectEqual(true, r.queued);
    w.f.enter_fails = false;
    try testing.expect(headEntered(&w));
    // The next try finds no prompt box (the screen cannot be read): the text stays marked as entered.
    try sleep(700);
    w.f.screen_fails_after = 1;
    w.settled();
    w.flush() catch {};
    w.f.screen_fails_after = null;
    try testing.expect(headEntered(&w));
    w.settled();
    try w.flush();
    try sleep(300);
    try expectTexts(&.{"一度だけ送って"}, w.submitted());
    try testing.expectEqual(0, w.pending());
}

test "while claude works nothing is typed and an input reports only its own outcome" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    var r = try w.send("first", "あとで");
    try testing.expectEqual(true, r.queued);
    try testing.expectEqual(null, r.warning);
    try testing.expectEqual(0, w.submitted().len);
    try w.status("idle");
    // The earlier input goes first; this one waits, and says nothing of the earlier one's.
    r = try input.input(w.l, w.al(), "mine", SID, "後の指示", .{ .model = "opus" }, &.{});
    try testing.expectEqual(true, r.queued);
    try testing.expectEqual(null, r.unapplied);
    try testing.expectEqual(null, r.warning);
    try expectTexts(&.{"あとで"}, w.submitted());
}

test "inputs are checked before anything is typed and files are mentioned after the text" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try has((try w.send("r", "   ")).@"error", "入力が空です");
    try has((try w.send("r", "/model opus")).@"error", "入力欄のモデルの選択");
    try has((try w.send("r", "!")).@"error", "実行するコマンド");
    try testing.expectEqual(20_000, input.MAX_INPUT);
    try testing.expectEqualStrings(input.TOO_LONG, (try w.send("r", repeat("x", input.MAX_INPUT + 1))).@"error".?);
    try has((try input.input(w.l, w.al(), "r", "other", "x", .{}, &.{})).@"error", "Gasho が起動したセッションだけ");
    try testing.expectEqual(0, w.submitted().len);
    const png = "cG5n";
    var r = try input.input(w.l, w.al(), "r", SID, "見て", .{}, &.{.{ .name = "../画面 1.png", .data = png }});
    try testing.expect(r.ok);
    const first = w.submitted()[0];
    const at = std.mem.indexOf(u8, first, "\n\n").?;
    try testing.expectEqualStrings("見て", first[0..at]);
    // A space after the last @path, or Enter would take Claude Code's offer to complete it (#96).
    const mention = first[at + 2 ..];
    try testing.expect(mention[0] == '@' and mention[mention.len - 1] == ' ');
    const path = mention[1 .. mention.len - 1];
    try testing.expect(std.mem.startsWith(u8, path, try w.t.path("attachments/" ++ SID, .{})));
    try testing.expect(std.mem.endsWith(u8, path, "-1-画面_1.png"));
    try testing.expectEqualStrings("png", try fs.readFile(w.al(), io, path));
    // Files alone are mentioned alone, with the space; a text without files is typed as it is.
    r = try input.input(w.l, w.al(), "r", SID, "", .{}, &.{.{ .name = "b.png", .data = png }});
    try testing.expect(r.ok);
    try testing.expect((try w.send("r", "  ただの文  ")).ok);
    const sent = w.submitted();
    try testing.expect(sent[1][0] == '@' and std.mem.endsWith(u8, sent[1], "-1-b.png "));
    try testing.expect(std.mem.indexOfScalar(u8, sent[1], '\n') == null);
    try testing.expectEqualStrings("ただの文", sent[2]);
}

test "in a chat a text starting with an exclamation mark goes to the model as a message and runs nothing" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    w.l.managed.getPtr(SID).?.profile = "chat";
    for ([_][]const u8{ "!touch x", "  !ls -a\n!rm y", "!" }) |text| {
        try testing.expect((try w.send("r", text)).ok);
    }
    try testing.expectEqual(0, w.ran().len);
    try expectTexts(&.{ " !touch x", " !ls -a\n!rm y", " !" }, w.submitted());
    try testing.expect(!w.f.shell);
    const file: []const protocol.InputFile = &.{.{ .name = "a.png", .data = "cG5n" }};
    // A chat started without Read takes no files, and nothing of them is kept.
    var r = try input.input(w.l, w.al(), "r", SID, "見て", .{}, file);
    try testing.expectEqualStrings(@import("chat.zig").CANNOT_READ_FILES, r.@"error".?);
    try testing.expect(!fs.exists(io, try w.t.path("attachments", .{})));
    try testing.expectEqual(3, w.submitted().len);
    // With files, too: mentioned after the message, as for any other.
    w.l.managed.getPtr(SID).?.reads_attachments = true;
    r = try input.input(w.l, w.al(), "r", SID, "!見て", .{}, file);
    try testing.expect(r.ok);
    const sent = w.submitted()[3];
    try testing.expect(std.mem.startsWith(u8, sent, " !見て\n\n@") and std.mem.endsWith(u8, sent, "-1-a.png "));
    try testing.expectEqual(0, w.ran().len);
}

test "in an ordinary session a text starting with an exclamation mark still runs in the shell" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const r = try w.send("r", "  !git status");
    try testing.expect(r.ok);
    try expectTexts(&.{"git status"}, w.ran());
    try testing.expectEqual(0, w.submitted().len);
    try has((try w.send("r", "!")).@"error", "実行するコマンド");
}

fn automation(w: *World, text: []const u8) !protocol.CommandResult {
    return input.inputFrom(w.l, w.al(), "a", SID, text, .{}, &.{}, .automation);
}

test "an automations text goes to an ordinary session as a message and its skill as it is" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    for ([_][]const u8{ "!touch x", "  !ls -a\n!rm y", "!", "/epic-review 12", "PR #12 を見て" }) |text| {
        try testing.expect((try automation(&w, text)).ok);
    }
    try testing.expectEqual(0, w.ran().len);
    try expectTexts(&.{ " !touch x", " !ls -a\n!rm y", " !", "/epic-review 12", "PR #12 を見て" }, w.submitted());
}

test "an automations text is typed only into a box that takes messages" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // Left in shell mode, empty: the box is brought back to messages first.
    w.f.shell = true;
    var r = try automation(&w, "PR #12 を見て");
    try testing.expect(r.ok);
    try testing.expectEqual(false, r.queued);
    try expectTexts(&.{"PR #12 を見て"}, w.submitted());
    // In shell mode once the text is in: no Enter is pressed, the box is emptied, and the text waits.
    w.f.shell_on_paste = true;
    r = try automation(&w, "PR #13 を見て");
    try testing.expect(r.ok);
    try testing.expectEqual(true, r.queued);
    try testing.expectEqualStrings("", w.f.box.items);
    try testing.expect(!w.f.shell);
    // The next try looks at the box in the same way, and sends the text once the box takes it as a message.
    w.settled();
    try w.flush();
    try testing.expectEqual(1, w.pending());
    try expectTexts(&.{"PR #12 を見て"}, w.submitted());
    w.f.shell_on_paste = false;
    w.settled();
    try w.flush();
    try expectTexts(&.{ "PR #12 を見て", "PR #13 を見て" }, w.submitted());
    try testing.expectEqual(0, w.ran().len);
}

/// With a fake Claude Code in which the commands of `opens` open what they say, and which writes its file.
fn withPanels(w: *World, opens: []const Command) !void {
    w.f.file = try w.registryFile();
    w.f.opens = opens;
}

test "a panel that a command typed from gasho opens is closed with esc and the next input is typed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try withPanels(&w, &.{ .{ .command = "/tasks", .opens = .{ .panel = 1 } }, .{ .command = "/powerup", .opens = .{ .panel = 2 } } });
    // A command refused is not typed, and the input after it goes in.
    try has((try w.send("1", "/resume")).@"error", "過去の会話");
    try testing.expectEqual(false, (try w.send("2", "hello")).queued);
    var r = try w.send("3", "/tasks");
    try has(r.warning, "閉じました");
    try testing.expect(w.f.open == null);
    try testing.expectEqual(false, (try w.send("4", "続けて")).queued);
    // A panel that takes two Esc, as /config's.
    r = try w.send("5", "/powerup");
    try has(r.warning, "閉じました");
    try testing.expectEqual(false, (try w.send("6", "もう一度")).queued);
    try expectTexts(&.{ "hello", "/tasks", "続けて", "/powerup", "もう一度" }, w.submitted());
    try testing.expectEqual(3, w.escs());
    try testing.expectEqual(0, w.pending());
}

test "a command that opens no panel makes claude work or asks for a permission is left alone" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try withPanels(&w, &.{ .{ .command = "/review", .opens = .work }, .{ .command = "/deploy", .opens = .permission } });
    for ([_][]const u8{ "/clear", "/review" }) |text| {
        const r = try w.send(text, text);
        try testing.expectEqual(false, r.queued);
        try testing.expectEqual(null, r.warning);
        try w.status("idle");
    }
    try testing.expectEqual(null, (try w.send("d", "/deploy")).warning);
    // The permission request is the person's: it stays open, and the next input waits.
    try testing.expectEqual(true, (try w.send("h", "hello")).queued);
    try testing.expect(w.f.open != null);
    try testing.expectEqual(0, w.escs());
    try expectTexts(&.{ "/clear", "/review", "/deploy" }, w.submitted());
}

test "a panel that opens late is closed before the next input and one opened in the terminal after that is not" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try withPanels(&w, &.{});
    try testing.expectEqual(null, (try w.send("1", "/slow")).warning);
    // Its panel shows only after the command was answered.
    w.f.openPanel(.{ .panel = 1 }, "/slow");
    try testing.expectEqual(false, (try w.send("2", "hello")).queued);
    try testing.expectEqual(1, w.escs());
    // Someone opens one in the terminal: it is theirs, and the next input waits.
    w.f.openPanel(.{ .panel = 1 }, "/config");
    try testing.expectEqual(true, (try w.send("3", "あとで")).queued);
    try testing.expectEqual(1, w.escs());
    try expectTexts(&.{ "/slow", "hello" }, w.submitted());
}

test "a dialog that opens after claude worked on a command is not closed" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try withPanels(&w, &.{.{ .command = "/review", .opens = .work }});
    // Claude works on the command, and an MCP server's question opens as it does: Esc would decline it.
    try testing.expectEqual(null, (try w.send("1", "/review")).warning);
    w.f.openPanel(.{ .panel = 1 }, "an MCP server's question");
    try testing.expectEqual(true, (try w.send("2", "hello")).queued);
    try testing.expectEqual(0, w.escs());
    // The same when Claude is seen working only through its hooks, after the command was answered.
    w.f.key("Esc");
    try testing.expect(w.f.open == null);
    try w.status("idle");
    try w.flush();
    try testing.expectEqual(null, (try w.send("3", "/skill")).warning);
    input.sawWork(w.l, SID);
    w.f.openPanel(.{ .panel = 1 }, "an MCP server's question");
    try testing.expectEqual(true, (try w.send("4", "あとで")).queued);
    try testing.expectEqual(1, w.escs());
    try expectTexts(&.{ "/review", "hello", "/skill" }, w.submitted());
}

test "the question about resuming the conversation is not closed as a commands panel" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try withPanels(&w, &.{});
    try testing.expectEqual(null, (try w.send("1", "/slow")).warning);
    w.f.openPanel(.resume_question, "");
    try testing.expectEqual(true, (try w.send("2", "hello")).queued);
    try testing.expectEqual(0, w.escs());
    try expectTexts(&.{"/slow"}, w.submitted());
}

test "a rename is typed as rename and one still waiting is replaced" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.status("busy");
    try testing.expectEqual(true, (try launch.rename(w.l, w.al(), SID, "a", "r1")).queued);
    try testing.expectEqual(true, (try launch.rename(w.l, w.al(), SID, "  新しい名前  ", "r2")).queued);
    try testing.expectEqualStrings("新しい名前", w.l.managed.get(SID).?.name);
    const waiting = try w.l.managed.waiting(w.al(), SID);
    try testing.expectEqual(1, waiting.len);
    try testing.expectEqualStrings("/rename 新しい名前", waiting[0].text);
    try testing.expect((try launch.rename(w.l, w.al(), SID, "一行目\n二行目", "r3")).@"error" != null);
    try w.status("idle");
    try w.flush();
    try expectTexts(&.{"/rename 新しい名前"}, w.submitted());
    const saved = try json.parse(w.al(), try fs.readFile(w.al(), io, w.l.managed.file));
    try testing.expectEqualStrings("新しい名前", util.strOf(saved.array.items[0].get("name")).?);
}

test "the sessions list the inputs waiting one can be cancelled and the first is typed next" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    // Claude asks for a permission: what is sent waits.
    try w.registry("waiting", "permission prompt");
    const sends = [_]struct { id: []const u8, text: []const u8, files: []const protocol.InputFile }{
        .{ .id = "a", .text = "続けて", .files = &.{} },
        .{ .id = "b", .text = "!git status", .files = &.{} },
        .{ .id = "c", .text = "見て", .files = &.{.{ .name = "画面.png", .data = "cG5n" }} },
    };
    for (sends) |s| {
        const r = try input.input(w.l, w.al(), s.id, SID, s.text, .{}, s.files);
        try testing.expectEqual(true, r.queued);
    }
    try testing.expectEqual(0, w.submitted().len);
    const shown = struct {
        fn of(x: *World) ![]const protocol.WaitingInput {
            var out: std.ArrayList(protocol.WaitingInput) = .empty;
            const dir = try x.l.attachmentsOf(x.al(), SID);
            for (try x.l.managed.waiting(x.al(), SID)) |q| {
                if (try input.waitingInput(x.al(), &q, dir)) |i| try out.append(x.al(), i);
            }
            return out.items;
        }
    }.of;
    var list = try shown(&w);
    // A shell command waits for the work to end; the files are named apart from the text.
    try testing.expectEqual(3, list.len);
    try testing.expectEqualStrings("続けて", list[0].text);
    try testing.expect(!list[0].next and list[0].files == null);
    try testing.expectEqualStrings("!git status", list[1].text);
    try testing.expect(list[1].next);
    try testing.expectEqualStrings("見て", list[2].text);
    try expectTexts(&.{"画面.png"}, list[2].files.?);
    try testing.expect((try input.cancelInput(w.l, w.al(), SID, "b")).ok);
    list = try shown(&w);
    try testing.expectEqual(2, list.len);
    try has((try input.cancelInput(w.l, w.al(), SID, "b")).@"error", "取り消せません");
    // The permission is refused: Claude stops, and the first one sent is its next instruction.
    try w.status("idle");
    try w.flush();
    try expectTexts(&.{"続けて"}, w.submitted());
    list = try shown(&w);
    try testing.expectEqual(1, list.len);
    try testing.expectEqualStrings("見て", list[0].text);
}

test "while replies are to be simple the hook of a message tells claude so and what is typed is the message" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    const told = struct {
        fn of(x: *World, session: []const u8) !?[]const u8 {
            const payload = try json.from(x.al(), .{ .hook_event_name = "UserPromptSubmit", .session_id = session });
            const v = input.toldWithPrompt(x.l, x.al(), payload) orelse return null;
            const out = v.get("hookSpecificOutput").?;
            try testing.expectEqualStrings("UserPromptSubmit", util.strOf(out.get("hookEventName")).?);
            return util.strOf(out.get("additionalContext")).?;
        }
    }.of;
    try testing.expectEqual(null, try told(&w, SID));
    var r = try input.input(w.l, w.al(), "r1", SID, "一つめ", .{ .simplify = true }, &.{});
    try testing.expect(r.ok and r.warning == null);
    try testing.expectEqualStrings(input.SIMPLIFY_TOLD, (try told(&w, SID)).?);
    try testing.expect(w.l.managed.get(SID).?.simplify);
    try testing.expectEqual(null, try told(&w, "another"));
    // On until it is turned off.
    _ = try w.send("r2", "二つめ");
    try testing.expect(try told(&w, SID) != null);
    _ = try input.input(w.l, w.al(), "r3", SID, "三つめ", .{ .simplify = false }, &.{});
    try testing.expectEqual(null, try told(&w, SID));
    try expectTexts(&.{ "一つめ", "二つめ", "三つめ" }, w.submitted());
    // A Claude Code an older gasho-daemon started has no such hook: the screen is told.
    w.l.managed.getPtr(SID).?.prompt_hook = false;
    r = try input.input(w.l, w.al(), "r4", SID, "四つめ", .{ .simplify = true }, &.{});
    try testing.expect(r.ok);
    try has(r.warning, "回答を簡略化");
}

test "the base64 of a file is read as leniently as the screens write it" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    for ([_][]const u8{ "cG5n", "cG4=", "cG4", "cG5=" }) |text| _ = try input.decodeBase64(a, text, &why);
    try testing.expectError(error.Failed, input.decodeBase64(a, "cG!n", &why));
    try testing.expectEqualStrings("Invalid symbol 33, offset 2.", why.text);
    try testing.expectError(error.Failed, input.decodeBase64(a, "cG5nc", &why));
    try testing.expectEqualStrings("Invalid input length: 5", why.text);
}

test "what gasho-daemon does with a session on its own waits for its turn and reads its screen" {
    var w: World = undefined;
    try w.init();
    defer w.deinit();
    try w.t.track(SID, w.t.dir);
    try testing.expect(input.has(w.l, SID));
    try testing.expectEqualStrings("fake", input.nameOf(w.l, w.al(), SID).?);
    input.remember(w.l, SID, .high, 5);
    try testing.expectEqualStrings("high", w.l.managed.get(SID).?.effort().?);
    try testing.expectEqual(5, w.l.managed.get(SID).?.scheduledAt().?);
    // Named after its first message: the /rename is typed at once.
    w.l.managed.getPtr(SID).?.auto_name = true;
    try testing.expect(input.afterTail(w.l, SID, false, null, "テストを直す"));
    var tries: u32 = 0;
    while (w.submitted().len == 0 and tries < 100) : (tries += 1) try sleep(20);
    try has(w.submitted()[0], "/rename ");
    {
        w.l.lock();
        defer w.l.unlock();
        _ = try w.l.managed.enqueue(SID, .{ .text = "続けて" });
    }
    try sleep(100);
    input.flushWaitingInputs(w.l);
    tries = 0;
    while (w.submitted().len < 2 and tries < 100) : (tries += 1) try sleep(20);
    try testing.expectEqualStrings("続けて", w.submitted()[1]);
    input.readManagedScreens(w.l, null);
    input.readManagedScreens(w.l, &.{SID});
}
