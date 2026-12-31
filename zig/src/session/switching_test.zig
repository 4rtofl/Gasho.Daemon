// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The switching tests of daemon/busy/tests.rs, run against switching.zig alone: the fake Claude Code there (its prompt
// box and /model picker), and a Host that keeps what the Daemon would.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const sw = @import("switching.zig");
const models = @import("models.zig");
const model_catalog = @import("model_catalog.zig");
const terminal_mod = @import("terminal.zig");
const sc = @import("../visual/screen.zig");
const fx = @import("../visual/screen_fixtures.zig");
const machine = @import("../core/machine.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const Why = @import("../base/why.zig").Why;

const io = testing.io;
const SID = "s1";

const MODELS = [_][]const u8{
    "Default (recommended)  Sonnet 5.5 · Efficient",
    "Opus 5.5",
    "Fable 5.2",
    "Sonnet 5.5",
    "Haiku 5.5",
};
const EFFORTS = [_][]const u8{ "Low", "Medium", "High", "xHigh", "Max" };

fn modelLabel(i: usize) []const u8 {
    var it = std.mem.splitSequence(u8, MODELS[i], "  ");
    return it.first();
}

/// The other models of an account of the Cyber Verification Program, as "More models" lists them in 2.1.353.
const OTHERS = [_][]const u8{ "Fable 5.1", "Haiku 4.5", "Sonnet 5", "Opus 5", "Fable 5", "Opus 4.8", "Opus 4.7", "Opus 4.6", "Mythos 5.2", "Mythos 5.1" };

/// The picker's row of "More models": the other models are on the rows after it.
const MORE = 5;

/// Claude Code 2.1.322's prompt box and /model picker, as far as the daemon sees and drives them, and what the daemon
/// keeps of the session.
const Fake = struct {
    /// Everything of the fake lives here.
    arena: std.heap.ArenaAllocator,
    picker: bool = false,
    box_text: []const u8 = "",
    conversation: std.ArrayList([]const u8) = .empty,
    cursor: usize = 0,
    model: usize = 3,
    effort: usize = 1,
    picker_effort: usize = 1,
    /// A model (picker row) that has no xHigh: ←/→ skip it.
    no_xhigh: ?usize = null,
    picker_2_1_345: bool = false,
    others: std.ArrayList([]const u8) = .empty,
    open: bool = false,
    submitted: std.ArrayList([]const u8) = .empty,
    events: std.ArrayList([]const u8) = .empty,
    /// Fast mode is on: `↯` under the box, and auto mode is left.
    fast: bool = false,
    mode: []const u8 = "auto",
    modes: []const []const u8 = &.{ "auto", "manual", "acceptEdits", "plan" },
    old_host: bool = false,
    fast_refusal: ?[]const u8 = null,
    /// The daemon follows the transcript, where /fast and its output are recorded.
    followed: bool = false,
    records: i64 = 0,
    record_state: ?bool = null,
    record_refused: ?[]const u8 = null,
    settings: ?[]const u8 = null,

    // What the daemon keeps.
    info: sw.Info = .{},
    names: models.Names,
    catalog: ?[]const p.CatalogModel = null,
    state_dir: []const u8 = "",
    before_plan: ?[]const u8 = null,
    plan: bool = false,
    busy_terminal: bool = false,
    status: p.SessionStatus = .idle,
    tmp: testing.TmpDir,
    tasks: Io.Group = .init,

    fn create() !*Fake {
        const f = try testing.allocator.create(Fake);
        f.* = .{ .arena = .init(testing.allocator), .names = .init(testing.allocator), .tmp = testing.tmpDir(.{}) };
        try f.conversation.appendSlice(f.a(), &.{ "❯ 前の指示", "● はい" });
        f.state_dir = try f.tmp.dir.realPathFileAlloc(io, ".", f.a());
        f.info = .{ .model = modelLabel(3), .effort = .medium, .ultracode = false };
        return f;
    }

    fn destroy(f: *Fake) void {
        f.tasks.cancel(io);
        f.names.deinit();
        f.tmp.cleanup();
        f.arena.deinit();
        testing.allocator.destroy(f);
    }

    fn a(f: *Fake) Allocator {
        return f.arena.allocator();
    }

    fn add(f: *Fake, list: *std.ArrayList([]const u8), line: []const u8) void {
        list.append(f.a(), f.a().dupe(u8, line) catch unreachable) catch unreachable;
    }

    fn print(f: *Fake, comptime fmt: []const u8, args: anytype) []const u8 {
        return std.fmt.allocPrint(f.a(), fmt, args) catch unreachable;
    }

    fn label(f: *const Fake, row: usize) []const u8 {
        if (row < MORE) return modelLabel(row);
        if (row == MORE) return "More models";
        return f.others.items[row - MORE - 1];
    }

    fn lastRow(f: *const Fake) usize {
        if (f.others.items.len == 0) return MODELS.len - 1;
        return if (f.open) MORE + f.others.items.len else MORE;
    }

    fn said(f: *const Fake, line: []const u8) ?usize {
        for (f.conversation.items, 0..) |l, i| {
            if (std.mem.eql(u8, l, line)) return i;
        }
        return null;
    }

    /// `/fast on|off`, as Claude Code 2.1.347 answers it.
    fn fastCommand(f: *Fake, on: bool) void {
        var printed: []const u8 = undefined;
        if (on and f.fast_refusal != null) {
            printed = f.fast_refusal.?;
            f.record_refused = printed;
        } else {
            f.fast = on;
            f.record_state = on;
            f.record_refused = null;
            if (f.settings) |file| {
                const text = std.Io.Dir.cwd().readFileAlloc(io, file, f.a(), .unlimited) catch "{}";
                var v = json.parse(f.a(), text) catch json.empty_object;
                if (on) {
                    json.put(f.a(), &v, "fastMode", .{ .bool = true }) catch unreachable;
                } else _ = v.object.orderedRemove("fastMode");
                std.Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = json.stringifyAlloc(f.a(), v) catch unreachable }) catch unreachable;
            }
            printed = if (on) "Fast mode ON" else "Fast mode OFF";
        }
        f.add(&f.conversation, f.print("  ⎿  {s}", .{printed}));
        if (f.followed) f.records += 1;
    }

    fn submit(f: *Fake, text: []const u8) void {
        f.box_text = "";
        if (std.mem.eql(u8, text, "/model")) {
            f.picker = true;
            f.cursor = f.model;
            // On one of the other models, the picker opens with them shown.
            f.open = f.model > MORE;
            f.picker_effort = f.effort;
            return;
        }
        f.add(&f.conversation, f.print("❯ {s}", .{text}));
        if (std.mem.startsWith(u8, text, "/effort ultracode ")) {
            f.add(&f.conversation, f.print("  ⎿  Ultracode {s} (this session only)", .{text["/effort ultracode ".len..]}));
        } else if (std.mem.startsWith(u8, text, "/fast ")) {
            f.fastCommand(std.mem.eql(u8, text["/fast ".len..], "on"));
        } else if (std.mem.eql(u8, text, "/plan")) {
            f.mode = "plan";
            f.add(&f.conversation, "  ⎿  Enabled plan mode");
        } else f.add(&f.submitted, text);
    }

    fn key(f: *Fake, k: []const u8) void {
        if (f.picker) return f.pickerKey(k);
        if (std.mem.eql(u8, k, "Enter")) {
            if (f.box_text.len > 0) f.submit(f.box_text);
        } else if (std.mem.eql(u8, k, "Esc")) {
            f.add(&f.events, "Esc at the prompt");
        } else if (std.mem.eql(u8, k, "Shift Tab")) {
            for (f.modes, 0..) |m, i| {
                if (std.mem.eql(u8, m, f.mode)) {
                    f.mode = f.modes[(i + 1) % f.modes.len];
                    break;
                }
            }
        }
    }

    fn pickerKey(f: *Fake, k: []const u8) void {
        const is = struct {
            fn eq(x: []const u8, y: []const u8) bool {
                return std.mem.eql(u8, x, y);
            }
        }.eq;
        if (is(k, "Enter")) {
            // On "More models", Enter opens (or closes) the other models; on a model, it saves the default.
            if (f.cursor == MORE and f.others.items.len > 0) {
                f.open = !f.open;
            } else {
                f.add(&f.events, "ENTER IN THE PICKER (saves the default for every session)");
                f.picker = false;
            }
        } else if (is(k, "s")) {
            if (f.cursor == MORE) return f.add(&f.events, "s on More models");
            f.model = f.cursor;
            f.effort = f.picker_effort;
            f.picker = false;
            f.add(&f.conversation, "❯ /model");
            const effort = std.ascii.allocLowerString(f.a(), EFFORTS[f.effort]) catch unreachable;
            f.add(&f.conversation, f.print("  ⎿  Set model to {s} for this session only with {s} effort", .{ f.label(f.model), effort }));
        } else if (is(k, "Esc")) {
            f.picker = false;
            f.add(&f.conversation, "❯ /model");
            f.add(&f.conversation, "  ⎿  Kept model as X");
        } else if (is(k, "Up")) {
            f.cursor -|= 1;
        } else if (is(k, "Down")) {
            f.cursor = @min(f.cursor + 1, f.lastRow());
        } else if (is(k, "Right") or is(k, "Left")) {
            const step: i64 = if (is(k, "Right")) 1 else -1;
            var e = @as(i64, @intCast(f.picker_effort)) + step;
            if (f.no_xhigh != null and f.cursor == f.no_xhigh.? and e == 3) e += step;
            f.picker_effort = @intCast(std.math.clamp(e, 0, 4));
        } else f.add(&f.events, f.print("key {s} in the picker", .{k}));
    }

    /// The /model picker under its rule, as Claude Code 2.1.345 draws it in a 50-column pane (4rtofl/Gasho.Daemon#195).
    fn picker345(f: *Fake, ar: Allocator, lines: *std.ArrayList([]const u8)) !void {
        const DETAILS = [_][]const []const u8{
            &.{"Sonnet 5.5"},
            &.{ "For complex work", "and everyday", "tasks" },
            &.{ "For your toughest", "challenges" },
            &.{ "Most efficient", "for simpler tasks" },
            &.{ "Fastest for quick", "answers" },
        };
        try lines.appendSlice(ar, &.{ "  Select model", "  Your pick is the default for new sessions. For", "  other models, use --model.", "" });
        for (DETAILS, 0..) |details, i| {
            const name = if (i == 0) "Default (recommend…" else modelLabel(i);
            const row = try std.fmt.allocPrint(ar, "  {s} {d}.  {s}{s}", .{
                @as([]const u8, if (i == f.cursor) "❯" else " "),
                i + 1,
                name,
                @as([]const u8, if (i == f.model) " ✔" else ""),
            });
            // Padded to 29 columns (characters).
            const width = std.unicode.utf8CountCodepoints(row) catch unreachable;
            const pad = try ar.alloc(u8, 29 -| width);
            @memset(pad, ' ');
            try lines.append(ar, try std.mem.concat(ar, u8, &.{ row, pad, details[0] }));
            for (details[1..]) |d| try lines.append(ar, try std.mem.concat(ar, u8, &.{ "                             ", d }));
        }
        try lines.appendSlice(ar, &.{
            "    ▸   More models",
            "",
            "  Best for everyday, complex tasks",
            "",
            try std.fmt.allocPrint(ar, "  ◐ {s} effort ←/→ to adjust", .{EFFORTS[f.picker_effort]}),
            "",
            "  s to use this session only · enter to save ·",
            "  esc to cancel",
        });
    }

    /// The screen, as a dump of the terminal gives it. An empty box shows a suggestion, drawn dim.
    fn ansi(f: *Fake, ar: Allocator) ![]const u8 {
        var lines: std.ArrayList([]const u8) = .empty;
        try lines.append(ar, " ▐▛███▛█   Claude Code v2.1.322");
        try lines.appendSlice(ar, f.conversation.items);
        if (!f.picker) {
            try lines.append(ar, fx.RULE);
            if (f.box_text.len == 0) {
                try lines.append(ar, "❯ \x1b[2m前の指示をもう一度\x1b[22m");
            } else try lines.append(ar, try std.fmt.allocPrint(ar, "❯ {s}", .{f.box_text}));
            try lines.append(ar, fx.RULE);
            const is = std.mem.eql;
            try lines.append(ar, if (f.fast)
                "  ↯ ? for shortcuts"
            else if (is(u8, f.mode, "manual"))
                "  ⏸ manual mode on · ? for shortcuts"
            else if (is(u8, f.mode, "acceptEdits"))
                "  ⏵⏵ accept edits on (shift+tab to cycle)"
            else if (is(u8, f.mode, "plan"))
                "  ⏸ plan mode on (shift+tab to cycle)"
            else if (is(u8, f.mode, "bypassPermissions"))
                "  ⏵⏵ bypass permissions on (shift+tab to cycle)"
            else
                "  ⏵⏵ auto mode on (shift+tab to cycle)");
            try lines.append(ar, "");
            return fx.join(ar, lines.items);
        }
        try lines.append(ar, fx.rep("▔", 50));
        if (f.picker_2_1_345) {
            try f.picker345(ar, &lines);
            return fx.join(ar, lines.items);
        }
        try lines.append(ar, "   Select model");
        for (MODELS, 0..) |m, i| {
            var parts = std.mem.splitSequence(u8, m, "  ");
            const name = parts.first();
            const detail = if (parts.next()) |d| try std.fmt.allocPrint(ar, "  {s}", .{d}) else "";
            try lines.append(ar, try std.fmt.allocPrint(ar, "   {s} {d}.  {s}{s}{s}", .{
                @as([]const u8, if (i == f.cursor) "❯" else " "),
                i + 1,
                name,
                @as([]const u8, if (i == f.model) " ✔" else ""),
                detail,
            }));
        }
        try lines.append(ar, try std.fmt.allocPrint(ar, "   {s} {s}   More models", .{
            @as([]const u8, if (f.cursor == MORE) "❯" else " "),
            @as([]const u8, if (f.open) "▾" else "▸"),
        }));
        if (f.open) {
            for (f.others.items, 0..) |name, i| {
                const row = MORE + 1 + i;
                try lines.append(ar, try std.fmt.allocPrint(ar, "   {s} {d}.  {s}{s}", .{
                    @as([]const u8, if (row == f.cursor) "❯" else " "),
                    row,
                    name,
                    @as([]const u8, if (row == f.model) " ✔" else ""),
                }));
            }
        }
        try lines.append(ar, try std.fmt.allocPrint(ar, "   ◐ {s} effort ←/→ to adjust", .{EFFORTS[f.picker_effort]}));
        try lines.append(ar, "   Enter to set as default · s to use this");
        try lines.append(ar, "   session only · Esc to cancel");
        return fx.join(ar, lines.items);
    }

    // ---- the terminal and the host ----

    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    fn screen(ctx: *anyopaque, ar: Allocator, _: []const u8, _: *Why) terminal_mod.Error!terminal_mod.Screen {
        return sc.readScreen(ar, try of(ctx).ansi(ar));
    }

    fn keys(ctx: *anyopaque, ar: Allocator, _: []const u8, list: []const []const u8, why: *Why) terminal_mod.Error!void {
        const f = of(ctx);
        for (list) |k| {
            if (f.old_host and std.mem.eql(u8, k, "Shift Tab")) return why.fail(ar, "an old host", .{});
        }
        for (list) |k| f.key(k);
    }

    fn typeInput(ctx: *anyopaque, _: Allocator, _: []const u8, text: []const u8, _: *Why) terminal_mod.Error!sw.TypeResult {
        const f = of(ctx);
        if (f.picker) {
            f.add(&f.events, "paste in the picker");
            return .not_typed;
        }
        f.box_text = f.a().dupe(u8, text) catch unreachable;
        f.key("Enter");
        return .sent;
    }

    fn infoOf(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?sw.Info {
        return of(ctx).info;
    }
    fn modelsOf(ctx: *anyopaque, ar: Allocator) Allocator.Error!?machine.Models {
        return of(ctx).names.current(io, ar);
    }
    fn catalogOf(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?[]const p.CatalogModel {
        return of(ctx).catalog;
    }
    fn runsOnApi(_: *anyopaque, _: []const u8) bool {
        return false;
    }
    fn rememberModels(ctx: *anyopaque, ar: Allocator, s: []const u8) (Allocator.Error || Io.Cancelable)!bool {
        const f = of(ctx);
        return f.names.remember(io, ar, f.state_dir, s, 1000);
    }
    fn followsTranscript(ctx: *anyopaque, _: []const u8) Io.Cancelable!bool {
        return of(ctx).followed;
    }
    fn readTailsNow(_: *anyopaque) (Allocator.Error || Io.Cancelable)!void {}
    fn sessionSwitches(ctx: *anyopaque, _: []const u8) Io.Cancelable!i64 {
        var n: i64 = 0;
        for (of(ctx).conversation.items) |l| {
            if (std.mem.find(u8, l, "for this session only") != null) n += 1;
        }
        return n;
    }
    fn fastRecord(ctx: *anyopaque, _: Allocator, _: []const u8) (Allocator.Error || Io.Cancelable)!sw.FastRecord {
        const f = of(ctx);
        return .{ .records = f.records, .state = f.record_state, .refused = f.record_refused };
    }
    fn fastSettings(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?[]const u8 {
        return of(ctx).settings;
    }
    fn setFastOf(ctx: *anyopaque, _: []const u8, on: bool) void {
        of(ctx).info.fast = on;
    }
    /// conversation.rs's note_plan.
    fn notePlan(ctx: *anyopaque, _: []const u8, mode: []const u8) void {
        const f = of(ctx);
        f.plan = std.mem.eql(u8, mode, "plan");
        if (!f.plan) f.before_plan = null;
    }
    fn beforePlan(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?[]const u8 {
        return of(ctx).before_plan;
    }
    fn keepBeforePlan(ctx: *anyopaque, _: []const u8, mode: []const u8) (Allocator.Error || Io.Cancelable)!void {
        const f = of(ctx);
        f.before_plan = f.a().dupe(u8, mode) catch unreachable;
    }

    const VTABLE: sw.Host.VTable = .{
        .typeInput = typeInput,
        .info = infoOf,
        .models = modelsOf,
        .catalog = catalogOf,
        .runsOnApi = runsOnApi,
        .rememberModels = rememberModels,
        .followsTranscript = followsTranscript,
        .readTailsNow = readTailsNow,
        .sessionSwitches = sessionSwitches,
        .fastRecord = fastRecord,
        .fastSettings = fastSettings,
        .setFast = setFastOf,
        .notePlan = notePlan,
        .beforePlan = beforePlan,
        .keepBeforePlan = keepBeforePlan,
    };

    var terminal_vtable: terminal_mod.SessionTerminal.VTable = undefined;

    fn host(f: *Fake) sw.Host {
        terminal_vtable.screen = screen;
        terminal_vtable.keys = keys;
        return .{
            .gpa = testing.allocator,
            .io = io,
            .tasks = &f.tasks,
            .terminals = .{ .context = f, .vtable = &terminal_vtable },
            .ctx = f,
            .vtable = &VTABLE,
        };
    }

    fn switchModel(f: *Fake, out: *sw.Outcome, model: ?[]const u8, effort: ?p.EffortLevel) !void {
        var fail: sw.Fail = .{};
        const h = f.host();
        try sw.switchModel(&h, f.a(), "z", SID, model, effort, out, &fail);
    }

    fn setFast(f: *Fake, out: *sw.Outcome, on: bool, switched: ?[]const u8) !void {
        var fail: sw.Fail = .{};
        const h = f.host();
        try sw.setFast(&h, f.a(), "z", SID, on, switched, out, &fail);
    }

    fn setPlan(f: *Fake, out: *sw.Outcome, on: bool) !void {
        var fail: sw.Fail = .{};
        const h = f.host();
        try sw.setPlan(&h, f.a(), "z", SID, on, out, &fail);
    }

    fn withOthers(f: *Fake) !void {
        try f.others.appendSlice(f.a(), &OTHERS);
    }
};

fn expectUnapplied(want: []const p.SwitchField, out: sw.Outcome) !void {
    try testing.expectEqualSlices(p.SwitchField, want, out.unapplied.items);
}

fn expectClean(out: sw.Outcome) !void {
    for (out.warnings.items) |w| std.debug.print("warning: {s}\n", .{w});
    try testing.expectEqual(0, out.warnings.items.len);
    try expectUnapplied(&.{}, out);
}

fn expectStarts(out: sw.Outcome, start: []const u8) !void {
    try testing.expect(out.warnings.items.len > 0);
    try testing.expect(std.mem.startsWith(u8, out.warnings.items[0], start));
}

test "the model and effort are switched in the picker of 2 1 345 with its lowercase key help" {
    const f = try Fake.create();
    defer f.destroy();
    f.picker_2_1_345 = true;
    var out: sw.Outcome = .{};
    try f.switchModel(&out, "haiku", .low);
    try expectClean(out);
    try testing.expectEqualStrings("Haiku 5.5", modelLabel(f.model));
    try testing.expectEqualStrings("Low", EFFORTS[f.effort]);
    try testing.expect(!f.picker);
    try testing.expectEqual(0, f.events.items.len);
}

test "an effort level the model lacks is put back and only the model is switched" {
    const f = try Fake.create();
    defer f.destroy();
    f.no_xhigh = 4;
    var out: sw.Outcome = .{};
    try f.switchModel(&out, "haiku", .xhigh);
    try testing.expectEqualStrings("Haiku 5.5", modelLabel(f.model));
    try testing.expectEqualStrings("Medium", EFFORTS[f.effort]);
    try expectUnapplied(&.{.effort}, out);
    try testing.expect(std.mem.find(u8, out.warnings.items[0], "xHigh にできませんでした（このモデルでは選べません）。モデルだけ切り替えます。") != null);
    try testing.expectEqual(0, f.events.items.len);
}

test "effort alone is switched on the model in use and a question quoted in the conversation changes nothing" {
    const f = try Fake.create();
    defer f.destroy();
    try f.conversation.appendSlice(f.a(), &.{ "● 確認はこう出ます:", "   ❯ 1. Yes, switch to Haiku 5.5", "     2. No, go back" });
    var out: sw.Outcome = .{};
    try f.switchModel(&out, null, .high);
    try testing.expectEqualStrings("Sonnet 5.5", modelLabel(f.model));
    try testing.expectEqualStrings("High", EFFORTS[f.effort]);
    try expectClean(out);
    try testing.expectEqual(0, f.events.items.len);
}

test "ultracode is turned on with the input for this session only" {
    const f = try Fake.create();
    defer f.destroy();
    var out: sw.Outcome = .{};
    var fail: sw.Fail = .{};
    const h = f.host();
    // The fake draws no "ultracode" in the rule: the switch cannot be seen, and it is said so.
    try sw.setUltracode(&h, f.a(), "z", true, &out, &fail);
    try expectUnapplied(&.{.ultracode}, out);
    try testing.expect(std.mem.find(u8, out.warnings.items[0], "Ultracode をオンにできませんでした") != null);
    try testing.expect(f.said("❯ /effort ultracode on") != null);
    try testing.expectEqual(0, f.submitted.items.len);
}

test "fast mode is turned on and off for this session only and the default claude code saved is put back" {
    const f = try Fake.create();
    defer f.destroy();
    const file = try std.fs.path.join(f.a(), &.{ f.state_dir, "settings.json" });
    try std.Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = "{\"theme\": \"dark\", \"hooks\": {}}" });
    f.model = 1;
    f.info.model = modelLabel(1);
    f.settings = file;
    var out: sw.Outcome = .{};
    // Not followed yet: the `↯` by the prompt tells.
    try f.setFast(&out, true, null);
    try expectUnapplied(&.{}, out);
    // In auto mode, turning fast mode on leaves it, which is said.
    try testing.expectEqual(1, out.warnings.items.len);
    try testing.expectEqualStrings(sw.AUTO_LEFT, out.warnings.items[0]);
    try testing.expectEqual(true, f.info.fast.?);
    try testing.expect(f.said("❯ /fast on") != null);
    try testing.expectEqual(0, f.submitted.items.len);
    // Claude Code saved fastMode for every session: it is put back as it was, and the rest kept.
    const want = try json.parse(f.a(), "{\"theme\":\"dark\",\"hooks\":{}}");
    for (0..50) |_| {
        const kept = try json.parse(f.a(), try std.Io.Dir.cwd().readFileAlloc(io, file, f.a(), .unlimited));
        if (kept.eql(want)) break;
        try io.sleep(.fromMilliseconds(100), .awake);
    }
    try testing.expect((try json.parse(f.a(), try std.Io.Dir.cwd().readFileAlloc(io, file, f.a(), .unlimited))).eql(want));
    var off: sw.Outcome = .{};
    try f.setFast(&off, false, null);
    try expectClean(off);
    try testing.expectEqual(false, f.info.fast.?);
    try testing.expect(f.said("❯ /fast off") != null);
}

test "fast mode refused by claude code is left with its reason as the transcript records it" {
    const f = try Fake.create();
    defer f.destroy();
    const why = "Fast mode unavailable: Fast mode requires usage credits · /usage-credits to turn them on";
    f.model = 1;
    f.info.model = modelLabel(1);
    f.fast_refusal = why;
    f.followed = true;
    var out: sw.Outcome = .{};
    try f.setFast(&out, true, null);
    try expectUnapplied(&.{.fast}, out);
    try testing.expectEqual(1, out.warnings.items.len);
    try testing.expectEqualStrings("Fast をオンにできませんでした。Claude Code：" ++ why, out.warnings.items[0]);
    try testing.expect(f.info.fast != true);
    // Allowed now: the transcript's "Fast mode ON" tells.
    f.fast_refusal = null;
    var again: sw.Outcome = .{};
    try f.setFast(&again, true, null);
    try expectUnapplied(&.{}, again);
    try testing.expectEqual(true, f.info.fast.?);
}

test "fast mode is not turned on with a model that has none and is after a switch to one that has" {
    const f = try Fake.create();
    defer f.destroy();
    // The fake's session uses Sonnet 5.5.
    var out: sw.Outcome = .{};
    try f.setFast(&out, true, null);
    try expectUnapplied(&.{.fast}, out);
    try expectStarts(out, "Sonnet 5.5 には Fast が無い");
    for (f.conversation.items) |l| try testing.expect(std.mem.find(u8, l, "/fast") == null);
    // Switched to Haiku with it: not typed either.
    var haiku: sw.Outcome = .{};
    try f.setFast(&haiku, true, "haiku");
    try expectUnapplied(&.{.fast}, haiku);
    // Switched to Opus with it: typed.
    var opus: sw.Outcome = .{};
    try f.setFast(&opus, true, "opus");
    try expectUnapplied(&.{}, opus);
    try testing.expectEqual(true, f.info.fast.?);
    // Off is typed whatever the model.
    var off: sw.Outcome = .{};
    try f.setFast(&off, false, null);
    try testing.expectEqual(false, f.info.fast.?);
}

// 4rtofl/Gasho.Epic#1159
test "another of claude codes models is switched to by opening more models and choosing its name for this session only" {
    const f = try Fake.create();
    defer f.destroy();
    try f.withOthers();
    f.catalog = try model_catalog.catalog_2_1_353(f.a());
    var out: sw.Outcome = .{};
    try f.switchModel(&out, "claude-mythos-5-2", .high);
    try expectClean(out);
    try testing.expectEqualStrings("Mythos 5.2", f.label(f.model));
    try testing.expectEqualStrings("High", EFFORTS[f.effort]);
    try testing.expect(!f.picker);
    // Enter was pressed only on "More models", never on a model (which would save the default).
    try testing.expectEqual(0, f.events.items.len);
    var said = false;
    for (f.conversation.items) |l| said = said or std.mem.find(u8, l, "Set model to Mythos 5.2 for this session only") != null;
    try testing.expect(said);
    // The session now on Mythos 5.2 (the picker opens with the others shown): back to Opus 5.5, then to a model of a
    // family Gasho does not know.
    f.info.model = "Mythos 5.2";
    var back: sw.Outcome = .{};
    try f.switchModel(&back, "opus", null);
    try expectClean(back);
    try testing.expectEqualStrings("Opus 5.5", f.label(f.model));
    try testing.expectEqual(0, f.events.items.len);
    try f.others.append(f.a(), "Zephyr 9.1");
    var catalog: std.ArrayList(p.CatalogModel) = .empty;
    try catalog.appendSlice(f.a(), f.catalog.?);
    try catalog.append(f.a(), .{ .display_name = "Zephyr 9.1", .overflow = true, .resolved_model = "claude-zephyr-9-1", .value = "claude-zephyr-9-1" });
    f.catalog = catalog.items;
    var zephyr: sw.Outcome = .{};
    try f.switchModel(&zephyr, "claude-zephyr-9-1", null);
    try expectClean(zephyr);
    try testing.expectEqualStrings("Zephyr 9.1", f.label(f.model));
    try testing.expectEqual(0, f.events.items.len);
}

// 4rtofl/Gasho.Epic#1159
test "a model the accounts list does not have or without the list is not switched to and nothing is saved" {
    const f = try Fake.create();
    defer f.destroy();
    // The list could not be read: only the five can be found.
    try f.withOthers();
    var out: sw.Outcome = .{};
    try f.switchModel(&out, "claude-mythos-5-2", null);
    try expectUnapplied(&.{.model}, out);
    try expectStarts(out, "claude-mythos-5-2 はこのセッションでは選べません。");
    try testing.expectEqualStrings("Sonnet 5.5", f.label(f.model));
    try testing.expect(!f.picker);
    try testing.expectEqual(0, f.events.items.len);
    // The five go on as before without it.
    var haiku: sw.Outcome = .{};
    try f.switchModel(&haiku, "haiku", null);
    try expectClean(haiku);
    try testing.expectEqualStrings("Haiku 5.5", f.label(f.model));
    // With the list, one it does not have (Mythos for an account without the program): named by its value.
    f.catalog = try model_catalog.catalog_2_1_353(f.a());
    var nine: sw.Outcome = .{};
    try f.switchModel(&nine, "claude-mythos-9", null);
    try expectUnapplied(&.{.model}, nine);
    try expectStarts(nine, "claude-mythos-9 はこのセッションでは選べません。");
    try testing.expectEqualStrings("Haiku 5.5", f.label(f.model));
    try testing.expectEqual(0, f.events.items.len);
}

// 4rtofl/Gasho.Epic#1159
test "fast mode follows the accounts list for another of claude codes models" {
    const f = try Fake.create();
    defer f.destroy();
    try f.withOthers();
    f.catalog = try model_catalog.catalog_2_1_353(f.a());
    // Mythos 5.1 has no fast mode in the list: not typed.
    var out: sw.Outcome = .{};
    try f.setFast(&out, true, "claude-mythos-5-1");
    try expectUnapplied(&.{.fast}, out);
    try expectStarts(out, "Mythos 5.1 には Fast が無い");
    // Mythos 5.2 has: typed.
    var two: sw.Outcome = .{};
    try f.setFast(&two, true, "claude-mythos-5-2");
    try expectUnapplied(&.{}, two);
    try testing.expectEqual(true, f.info.fast.?);
}

// The switching part of an_input_puts_claude_code_in_plan_mode_before_its_text_and_back_in_the_mode_it_was_in and of
// plan_mode_that_cannot_be_left_for_the_mode_before_it_stays_and_the_text_goes.
test "plan mode is entered and left for the mode before it" {
    for ([_][]const u8{ "acceptEdits", "manual", "auto" }) |mode| {
        const f = try Fake.create();
        defer f.destroy();
        f.mode = mode;
        var out: sw.Outcome = .{};
        try f.setPlan(&out, true);
        try expectClean(out);
        try testing.expectEqualStrings("plan", f.mode);
        try testing.expect(f.plan);
        try testing.expectEqualStrings(mode, f.before_plan.?);
        try f.setPlan(&out, false);
        try expectClean(out);
        try testing.expectEqualStrings(mode, f.mode);
        try testing.expect(!f.plan and f.before_plan == null);
    }
}

test "plan mode that cannot be left for the mode before it stays" {
    const f = try Fake.create();
    defer f.destroy();
    // Shift+Tab does not come by the mode before it, but by ones that ask the person about less.
    f.modes = &.{ "plan", "bypassPermissions", "acceptEdits" };
    f.mode = "plan";
    f.before_plan = "manual";
    var out: sw.Outcome = .{};
    try f.setPlan(&out, false);
    try expectUnapplied(&.{.plan}, out);
    try testing.expect(std.mem.find(u8, out.warnings.items[0], "前のモード") != null);
    try testing.expectEqualStrings("plan", f.mode);
    try testing.expect(f.plan);
    // A terminal started before gasho-daemon had Shift+Tab to press.
    f.old_host = true;
    var again: sw.Outcome = .{};
    try f.setPlan(&again, false);
    try expectUnapplied(&.{.plan}, again);
    try testing.expect(std.mem.find(u8, again.warnings.items[0], "端末") != null);
    try testing.expectEqualStrings("plan", f.mode);
}

test "the switches an input needs are those the session does not have" {
    const f = try Fake.create();
    defer f.destroy();
    const h = f.host();
    f.info.fast = true;
    const none = try sw.switchesNeeded(&h, f.a(), SID, .{ .fast = true, .effort = "medium", .ultracode = false, .model = "not a model!" });
    try testing.expectEqual(sw.Needed{}, none);
    const all = try sw.switchesNeeded(&h, f.a(), SID, .{ .fast = false, .effort = "high", .ultracode = true, .model = "opus" });
    try testing.expectEqual(false, all.fast.?);
    try testing.expectEqual(p.EffortLevel.high, all.effort.?);
    try testing.expectEqual(true, all.ultracode.?);
    try testing.expectEqualStrings("opus", all.model.?);
}

// ---- models.rs, against the fake ----

const Probes = struct {
    fn current(ctx: *anyopaque, _: i64) Io.Cancelable!?p.SessionStatus {
        return Fake.of(ctx).status;
    }
    fn take(ctx: *anyopaque, _: []const u8) bool {
        const f = Fake.of(ctx);
        if (f.busy_terminal) return false;
        f.busy_terminal = true;
        return true;
    }
    fn release(ctx: *anyopaque, _: []const u8) void {
        Fake.of(ctx).busy_terminal = false;
    }
    const VTABLE: models.Probes.VTable = .{ .currentStatus = current, .takeTerminal = take, .releaseTerminal = release };
};

test "when the model names are unknown an idle sessions picker is opened and closed again" {
    const f = try Fake.create();
    defer f.destroy();
    const h = f.host();
    const probes: models.Probes = .{ .ctx = f, .vtable = &Probes.VTABLE };
    const candidates = [_]models.Candidate{
        .{ .session_id = "old", .terminal = "a", .pid = 1, .name = "old", .launched_at = 1, .idle = true },
        .{ .session_id = SID, .terminal = "z", .pid = 1, .name = "fake", .launched_at = 2, .idle = true },
        .{ .session_id = "busy", .terminal = "b", .pid = 1, .name = "busy", .launched_at = 3, .idle = false },
    };
    try testing.expectEqualStrings(SID, models.probeCandidate(100_000, &candidates).?.session_id);
    try f.names.probeWhenStale(&h, probes, f.a(), &candidates, 100_000);
    try testing.expect(!f.picker and !f.busy_terminal);
    try testing.expectEqualStrings("Opus 5.5", (try f.names.current(io, f.a())).?.options[1].name);
    // Known and recent: not asked again.
    const said = f.conversation.items.len;
    try f.names.probeWhenStale(&h, probes, f.a(), &candidates, 100_000);
    try testing.expectEqual(said, f.conversation.items.len);
}

test "a picker that opens late after a look is closed while it is watched for" {
    const f = try Fake.create();
    defer f.destroy();
    const h = f.host();
    const probes: models.Probes = .{ .ctx = f, .vtable = &Probes.VTABLE };
    try f.names.late_picker.put(testing.allocator, try testing.allocator.dupe(u8, "before"), 5000);
    try f.names.moveLatePicker(io, "before", SID);
    try testing.expectEqual(null, f.names.latePickerUntil(io, "before"));
    f.submit("/model");
    var why: Why = .{};
    const screen = try Fake.screen(f, f.a(), "z", &why);
    try f.names.closeProbePicker(&h, probes, f.a(), SID, "z", screen.plain, 1000);
    try testing.expect(!f.picker);
    try testing.expectEqual(null, f.names.latePickerUntil(io, SID));
}

test "the model names read from the picker are kept in models json and a shorter list is not taken" {
    const f = try Fake.create();
    defer f.destroy();
    const Picker = struct {
        fn of(ar: Allocator, rows: []const []const u8) ![]const u8 {
            return fx.lines(ar, &.{ &.{ "", "   Select model" }, rows, &.{"   Enter to set as default · s to use this session only · Esc to cancel"} });
        }
    };
    const full = try Picker.of(f.a(), &.{
        " ❯ 1. Default (recommended) ✔  Sonnet 5.5 · Best for everyday tasks",
        "   2. Opus 5.5                 Most capable",
        "   3. Haiku 5.5                Fastest",
    });
    try testing.expect(try f.names.remember(io, f.a(), f.state_dir, full, 1234));
    const saved = try json.parse(f.a(), try f.tmp.dir.readFileAlloc(io, "models.json", f.a(), .unlimited));
    const want = try json.parse(f.a(), "{\"at\":1234,\"options\":[{\"id\":\"default\",\"name\":\"Sonnet 5.5\"},{\"id\":\"opus\",\"name\":\"Opus 5.5\"},{\"id\":\"haiku\",\"name\":\"Haiku 5.5\"}]}");
    try testing.expect(saved.eql(want));
    // Part of the picker cut off.
    try testing.expect(!try f.names.remember(io, f.a(), f.state_dir, try Picker.of(f.a(), &.{"   2. Opus 5.5"}), 1235));
    try testing.expect(!try f.names.remember(io, f.a(), f.state_dir, "no picker", 1236));
}

test "the users messages and commands tell whether an input was taken" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var prompts: sw.Prompts = .init(testing.allocator);
    defer prompts.deinit();
    const entry: p.TranscriptEntry = .{ .role = .user, .uuid = "u", .blocks = &.{.{ .text = .{ .text = "テストを 直して ください" } }} };
    for (0..25) |_| try prompts.note(SID, &.{entry}, 10);
    try testing.expect(try prompts.taken(a, SID, " テストを直してください", 10));
    try testing.expect(try prompts.taken(a, SID, "!テストを", 0));
    try testing.expect(!try prompts.taken(a, SID, "テストを直してください", 11));
    try testing.expect(!try prompts.taken(a, "other", "テストを", 0));
    prompts.forget(SID);
    try testing.expect(!try prompts.taken(a, SID, "テストを", 0));

    var tmp = testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(io, .{
        .sub_path = "s1.jsonl",
        .data = "{\"type\":\"user\",\"uuid\":\"u1\",\"timestamp\":\"2026-11-13T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"<bash-input>git  status</bash-input>\"}}\n" ++
            "{\"type\":\"user\",\"uuid\":\"u2\",\"timestamp\":\"2026-11-13T00:00:01.000Z\",\"message\":{\"role\":\"user\",\"content\":\"はい\"}}\n",
    });
    const file = try tmp.dir.realPathFileAlloc(io, "s1.jsonl", a);
    try testing.expect(try sw.typedBeforeRestart(a, testing.allocator, io, file, "はい", 0));
    try testing.expect(!try sw.typedBeforeRestart(a, testing.allocator, io, file, "はい", 4_000_000_000_000));
    try testing.expect(!try sw.typedBeforeRestart(a, testing.allocator, io, file, "いいえ", 0));
}
