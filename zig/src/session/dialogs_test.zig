// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// dialogs/tests.rs: the screens of background.test.ts, permission-dialog.test.ts and managed.test.ts (4rtofl/Gasho.Legacy
// 91a86d8) that dialogs.rs reads.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const d = @import("dialogs.zig");
const df = @import("dialog_fixtures.zig");
const sc = @import("../visual/screen.zig");
const fx = @import("../visual/screen_fixtures.zig");
const model_catalog = @import("model_catalog.zig");
const p = @import("../proto/protocol.zig");

const rule = df.rule;
const dialog = df.dialog;
const FIRST = df.FIRST;
const join = fx.join;
const replaced = fx.replaced;

fn arenaNew() std.heap.ArenaAllocator {
    return .init(testing.allocator);
}

test "the dialogs choices are read from the bottom of the screen whatever the tool" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const options = (try d.permissionDialog(a, try dialog(a, 0, FIRST))).?;
    const want = [_]d.DialogOption{
        .{ .n = 1, .label = "Yes", .selected = true },
        .{ .n = 2, .label = "Yes, and always allow access to", .selected = false },
        .{ .n = 3, .label = "Yes, and switch to auto mode · auto mode", .selected = false },
        .{ .n = 4, .label = "No", .selected = false },
    };
    try testing.expectEqualDeep(@as([]const d.DialogOption, &want), options);
    try testing.expect((try d.permissionDialog(a, try dialog(a, 3, FIRST))).?[3].selected);
    const edit = try replaced(a, try dialog(a, 0, FIRST), " Do you want to proceed?", " Do you want to make this edit to managed.ts?");
    try testing.expect(try d.permissionDialog(a, edit) != null);
    // An edit's dialog keeps typed input away like a command's.
    try testing.expect(try sc.dialogOpen(a, try replaced(a, edit, "Bash", "Edit")));
    // A list in Claude's reply, above the prompt box, is no dialog.
    const reply = try join(a, &.{ " ▐▛███▛█   Claude Code v2.1.325", "● 1. Yes", "  2. No", rule, "❯ ", rule, "  ⏵⏵ auto mode on", "" });
    try testing.expectEqual(null, try d.permissionDialog(a, reply));
    // Nor a question whose first choice is not "Yes".
    try testing.expectEqual(null, try d.permissionDialog(a, try replaced(a, try dialog(a, 0, FIRST), "1. Yes", "1. Opus")));
}

test "the dialogs text is what is drawn below the rule above it down to the question" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const t = (try d.permissionDialogText(a, try dialog(a, 0, FIRST))).?;
    try testing.expect(t.top);
    try testing.expectEqualStrings(" Bash command", t.lines[0]);
    try testing.expectEqualStrings(" Do you want to proceed?", t.lines[t.lines.len - 1]);
    var has = false;
    for (t.lines) |l| has = has or std.mem.eql(u8, l, " " ++ FIRST);
    try testing.expect(has);
    try testing.expectEqual(null, try d.permissionDialogText(a, try join(a, &.{ rule, "❯ ", rule, "  ⏵⏵ auto mode on" })));
}

// ---- the list of background tasks (background.test.ts) ----

const LIST_TWO_GROUPS = [_][]const u8{
    "● launched",
    "✻ Waiting for 1 background agent to finish",
    rule,
    "  Background",
    "  1 active shell · 1 active agent",
    "    Shells (1)",
    "  ❯ ● sleep 900          running",
    "    Local agents (1)",
    "    ● copyright reader   running · Haiku 5.5",
    "      Earlier in this session (2)",
    "  ↑/↓ to select · Enter to view · x to stop ·",
    "  Esc to close",
};

fn row(label: []const u8, state: []const u8, selected: bool, group: []const u8) d.TaskRow {
    return .{ .label = label, .state = state, .selected = selected, .group = group };
}

const List = @FieldType(d.TasksDialog, "list");

fn list(a: Allocator, screen: []const u8) !List {
    const t = try d.tasksDialog(a, screen) orelse return error.NoList;
    return switch (t) {
        .list => |l| l,
        .details => error.NoList,
    };
}

fn expectRows(want: []const d.TaskRow, got: []const d.TaskRow) !void {
    try testing.expectEqualDeep(want, got);
}

fn expectDetails(a: Allocator, screen: []const u8) !void {
    const t = (try d.tasksDialog(a, screen)).?;
    try testing.expect(t == .details);
}

test "the list of background tasks rows groups the cursor and the view of one task" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    var got = try list(a, try join(a, &LIST_TWO_GROUPS));
    try testing.expectEqualStrings("1 active shell · 1 active agent", got.summary);
    try expectRows(&.{ row("sleep 900", "running", true, "Shells"), row("copyright reader", "running", false, "Local agents") }, got.rows);
    try testing.expectEqual(p.BackgroundTaskKind.shell, d.taskRowKind(got.rows[0]).?);
    try testing.expectEqual(p.BackgroundTaskKind.agent, d.taskRowKind(got.rows[1]).?);
    try testing.expect(!got.cursor_away);

    got = try list(a, try join(a, &.{
        rule,
        "  Background",
        "  1 active shell",
        "    ● until [ -f /nonexistent/flag ];…   running",
        "  ❯   Earlier in this session (4)",
        "  ↑/↓ to select · Enter to show · Esc to close",
    }));
    try testing.expect(got.cursor_away);
    try testing.expectEqual(p.BackgroundTaskKind.shell, d.taskRowKind(got.rows[0]).?);
    try testing.expect(try d.taskRowShows(a, got.rows[0], &.{"until [ -f /nonexistent/flag ]; do\n  sleep 30; done; echo never"}));
    try testing.expect(!try d.taskRowShows(a, got.rows[0], &.{"until [ -f /other ]"}));

    got = try list(a, try join(a, &.{
        rule,
        "  Background",
        "  No tasks currently running",
        "    Completed (1)",
        "  ❯ ✔ slow helper   done · Haiku 5.5",
        "      Earlier in this session (0)",
        "  ↑/↓ to select · Enter to view · x to stop ·",
        "  Esc to close",
    }));
    for (got.rows) |r| try testing.expect(!d.taskRowActive(r));

    try expectDetails(a, try join(a, &.{
        "  Shell details",
        "  Status:   running",
        "  Command:  sleep 240; echo finished",
        "  ← to go back · Esc/Enter/Space to close · x to",
        "  stop",
    }));
    // A conversation that quotes the hints is no list: only the bottom counts.
    const quoted = try join(a, &.{ try join(a, &LIST_TWO_GROUPS), rule, "❯ ", rule, "  ⏵⏵ auto mode on" });
    try testing.expectEqual(null, try d.tasksDialog(a, quoted));
}

const panel = fx.rep("▔", 50);

test "the list of background tasks of claude code 2 1 331" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    var got = try list(a, try join(a, &.{
        "● started",
        "",
        panel,
        "  Background",
        "  1 shell",
        "",
        "  ❯ ● sleep 900   running",
        "",
        "      Earlier in this session (0)",
        "",
        "  x to stop · Enter to view · Esc to close",
    }));
    try testing.expectEqualStrings("1 shell", got.summary);
    try expectRows(&.{row("sleep 900", "running", true, "1 shell")}, got.rows);
    try testing.expectEqual(p.BackgroundTaskKind.shell, d.taskRowKind(got.rows[0]).?);

    got = try list(a, try join(a, &.{
        panel,
        "  Background",
        "  1 shell",
        "",
        "    ● sleep 900   running",
        "",
        "  ❯   Earlier in this session (0)",
        "",
        "  ↑/↓ to navigate · Esc to close",
    }));
    try testing.expect(got.cursor_away);
    try testing.expectEqual(1, got.rows.len);

    got = try list(a, try join(a, &.{
        "✻ Waiting for 1 background agent to finish",
        panel,
        "  Background",
        "  1 background agent",
        "",
        "    Background agents",
        "  ❯ ● slow helper   running · Haiku 5.5",
        "",
        "    Completed",
        "    ✔ slow helper   done · Haiku 5.5",
        "",
        "      Earlier in this session (0)",
        "",
        "  x to stop · f to foreground · Enter to view ·",
        "  Esc to close",
    }));
    try expectRows(&.{ row("slow helper", "running", true, "Background agents"), row("slow helper", "done", false, "Completed") }, got.rows);
    try testing.expectEqual(p.BackgroundTaskKind.agent, d.taskRowKind(got.rows[0]).?);
    try testing.expectEqual(null, d.taskRowKind(got.rows[1]));
    try testing.expect(d.taskRowActive(got.rows[0]) and !d.taskRowActive(got.rows[1]));

    // Once the agent is stopped: no summary, and Claude Code holds its notice back while the list is open.
    got = try list(a, try join(a, &.{
        "Background update waiting while this panel is open",
        panel,
        "  Background",
        "",
        "    Completed",
        "  ❯ ✔ slow helper   done · Haiku 5.5",
        "",
        "      Earlier in this session (0)",
        "",
        "  ↑/↓ to navigate · Enter to view · Esc to close",
    }));
    try testing.expectEqualStrings("", got.summary);
    for (got.rows) |r| try testing.expect(!d.taskRowActive(r));

    got = try list(a, try join(a, &.{
        panel,
        "  Background",
        "",
        "  No tasks currently running",
        "",
        "  ❯ Earlier in this session (0)",
        "",
        "  Esc to close",
    }));
    try testing.expectEqual(0, got.rows.len);
    try testing.expect(got.cursor_away);

    try expectDetails(a, try join(a, &.{
        panel,
        "  Sleep for 900 seconds in background",
        "  shell",
        "",
        "  Status:   running",
        "  Command:  sleep 900",
        "",
        "  ← to go back · x to stop · Enter/Space to",
        "  close · Esc to close",
    }));
    // Another screen that ends in "Esc to close" is no list of background tasks.
    try testing.expectEqual(null, try d.tasksDialog(a, try join(a, &.{
        "  Help",
        "",
        "  /tasks  List background tasks",
        "",
        "  Esc to close",
    })));
    try testing.expectEqual(null, try d.tasksDialog(a, try join(a, &.{
        "  Background",
        "",
        panel,
        "  Help",
        "  /tasks  List background tasks",
        "",
        "  Esc to close",
    })));
}

test "the list of background tasks of claude code 2 1 345 with its lowercase hints" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const got = try list(a, try join(a, &.{
        panel,
        "  Background",
        "  1 shell",
        "",
        "  ❯ ● sleep 300   running",
        "",
        "      Earlier in this session (0)",
        "",
        "  ↑/↓ to navigate · x to stop · enter to view · esc to close",
    }));
    try testing.expectEqualStrings("1 shell", got.summary);
    try expectRows(&.{row("sleep 300", "running", true, "1 shell")}, got.rows);
    try expectDetails(a, try join(a, &.{
        panel,
        "  Start a background sleep for 300 seconds",
        "  shell",
        "",
        "  Status:   running",
        "  Command:  sleep 300",
        "",
        "  ← to go back · x to stop · enter/space to close · esc to close",
    }));
}

fn prompt(a: Allocator, footer: []const u8, more: []const []const u8) !sc.Screen {
    var l: std.ArrayList([]const u8) = .empty;
    try l.appendSlice(a, &.{ rule, "❯ \x1b[2mstop the polling loop\x1b[22m", rule, footer });
    try l.appendSlice(a, more);
    return sc.readScreen(a, try join(a, l.items));
}

test "the item for the background tasks has the keys when it is reversed down can go to the row of subagents instead" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(!try d.tasksItemFocused(a, try prompt(a, "  ⏵⏵ auto mode on · 1 shell · ↓ to manage", &.{})));
    try testing.expect(try d.tasksItemFocused(a, try prompt(a, "  ⏵⏵ auto mode on · \x1b[7m1 shell\x1b[27m · Enter to view tas…", &.{})));
    // The cursor in the box is reversed too, but it is no item of the footer.
    const cursor = try join(a, &.{ rule, "❯ \x1b[7m \x1b[27m", rule, "  ⏵⏵ auto mode on" });
    try testing.expect(!try d.tasksItemFocused(a, try sc.readScreen(a, cursor)));
    const strip = try prompt(a, "  ↑/↓ to select", &.{ "❯ ● main", "  ◯ general-purpose  copyri… 6s · ↓ 47.1k tokens" });
    try testing.expect(try d.agentRowFocused(a, strip.plain));
    const other = try prompt(a, "  ⏵⏵ auto mode on · ↓ to m…", &.{ "  ● main", "  ◯ general-purpose  copyri… 5s" });
    try testing.expect(!try d.agentRowFocused(a, other.plain));
    try testing.expectEqualStrings("", (try sc.typedInBox(a, strip)).?);
}

test "claude waits for its subagents once its turn has ended" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(try d.waitingForBackground(a, try join(a, &.{ "● launched", "✻ Waiting for 1 background agent to finish", rule, "❯ ", rule, "  ⏵⏵ auto mode on" })));
    try testing.expect(!try d.waitingForBackground(a, try join(a, &.{ "✻ Architecting… (1m 22s · ↓ 7.5k tokens)", rule, "❯ ", rule, "  ⏵⏵ auto mode on · 1 shell · esc to interrupt …" })));
    try testing.expect(!try d.waitingForBackground(a, sc.plainScreen("✻ Waiting for 1 background agent to finish").plain));
}

fn resetScreen(a: Allocator, under: []const []const u8) ![]const u8 {
    var l: std.ArrayList([]const u8) = .empty;
    try l.appendSlice(a, &.{ "● Continuing automatically at 3:45pm · esc to cancel", rule, "❯ ", rule });
    try l.appendSlice(a, under);
    return join(a, l.items);
}

// 4rtofl/Gasho.Daemon#512: the lines as https://code.claude.com/docs/en/interactive-mode has them.
test "claude waits for its usage limit to be reset where esc cancels that" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const REACHED = "  Usage limit reached · limit resets 3:45pm";
    try testing.expect(try d.waitsForReset(a, try resetScreen(a, &.{ REACHED, "  Continuing automatically at 3:45pm · esc to cancel" })));
    // Wrapped in a narrow terminal, and once the limit is reset.
    try testing.expect(try d.waitsForReset(a, try resetScreen(a, &.{ REACHED, "  Continuing automatically at", "  3:45pm · esc to cancel" })));
    try testing.expect(try d.waitsForReset(a, try resetScreen(a, &.{"  Continuing shortly · esc to cancel"})));
    // Cancelled; what the conversation says is no wait.
    try testing.expect(!try d.waitsForReset(a, try resetScreen(a, &.{ REACHED, "  a", "  b", "  c", "  d", "  e" })));
}

// ---- the /model picker and its output (managed.test.ts) ----

const KEYS = "   Enter to set as default · s to use this\n   session only · Esc to cancel";

fn expectEffort(a: Allocator, screen: []const u8, want: ?p.EffortLevel) !void {
    try testing.expectEqual(want, try d.pickerEffort(a, screen));
}

fn at(labels: []const sc.PickerOption, model: []const u8) ?usize {
    for (labels, 0..) |o, i| {
        if (d.pickerMatches(o.label, model)) return i;
    }
    return null;
}

test "the model picker gives the effort level only from the picker at the bottom" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    try expectEffort(a, fx.PICKER_DEFAULT_SONNET, .xhigh);
    try expectEffort(a, "   Select model\n   ◐ Medium effort (default) ←/→ to adjust ·\n" ++ KEYS, .medium);
    // Only the picker counts, not the conversation above it.
    try expectEffort(a, "     session only with medium effort\n   Select model\n   ● High effort ←/→ to adjust\n" ++ KEYS, .high);
    try expectEffort(a, "     session only with medium effort", null);
    // 2.1.345 writes the key help in lowercase.
    try expectEffort(a, "  Select model\n  ◐ Medium effort (default) ←/→ to adjust\n\n  s to use this session only · enter to save ·\n  esc to cancel", .medium);
    // Without its key help at the bottom, it is not the picker.
    try expectEffort(a, "   Select model\n   ● High effort ←/→ to adjust", null);
    const words = [_][]const u8{ "low", "medium", "high", "xhigh", "max" };
    try testing.expectEqual(words.len, d.EFFORT_LEVELS.len);
    for (words, d.EFFORT_LEVELS) |w, e| try testing.expectEqualStrings(w, @tagName(e));
    const labels = try sc.modelPickerOptions(a, fx.PICKER_DEFAULT_SONNET);
    try testing.expectEqual(0, at(labels, "default").?);
    try testing.expectEqual(1, at(labels, "opus").?);
    try testing.expectEqual(2, at(labels, "fable").?);
    try testing.expectEqual(3, at(labels, "sonnet").?);
    try testing.expectEqual(4, at(labels, "haiku").?);
    try testing.expect(!d.pickerMatches("Opusx 5", "opus"));
    // Another of Claude Code's models is no alias: it is found by its name in the account's list (pickerOption).
    try testing.expectEqual(null, at(labels, "claude-opus-5-5"));
}

// 4rtofl/Gasho.Epic#1159
test "a model is found in the picker by its alias or by its name in the accounts list whatever its family" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const options = try sc.modelPickerOptions(a, fx.PICKER_OTHERS_2_1_353);
    var catalog: std.ArrayList(p.CatalogModel) = .empty;
    try catalog.appendSlice(a, try model_catalog.catalog_2_1_353(a));
    // The five by their alias, with or without the list.
    try testing.expectEqual(1, (try d.pickerOption(a, options, "opus", null)).?);
    try testing.expectEqual(4, (try d.pickerOption(a, options, "haiku", catalog.items)).?);
    // The others by the name the list gives their value.
    try testing.expectEqual(13, (try d.pickerOption(a, options, "claude-mythos-5-2", catalog.items)).?);
    try testing.expectEqual(14, (try d.pickerOption(a, options, "claude-mythos-5-1", catalog.items)).?);
    try testing.expectEqual(10, (try d.pickerOption(a, options, "claude-opus-4-8", catalog.items)).?);
    try testing.expectEqual(6, (try d.pickerOption(a, options, "claude-haiku-4-5-20251001", catalog.items)).?);
    // Not without the list, nor one the list does not have.
    try testing.expectEqual(null, try d.pickerOption(a, options, "claude-mythos-5-2", null));
    try testing.expectEqual(null, try d.pickerOption(a, options, "claude-mythos-9", catalog.items));
    // A family Gasho does not know, as the list names it.
    try catalog.append(a, .{ .display_name = "Zephyr 9.1", .overflow = true, .value = "claude-zephyr-9-1" });
    var screen: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, fx.PICKER_OTHERS_2_1_353, '\n');
    var added = false;
    while (it.next()) |l| {
        try screen.append(a, l);
        if (!added and std.mem.find(u8, l, "15.") != null) {
            try screen.append(a, "    16. Zephyr 9.1               New");
            added = true;
        }
    }
    const with = try sc.modelPickerOptions(a, try join(a, screen.items));
    try testing.expectEqual(15, (try d.pickerOption(a, with, "claude-zephyr-9-1", catalog.items)).?);
    // A label with what Claude Code adds after the name ("(1M context)") is its model when no line has the name alone.
    const long = try sc.modelPickerOptions(a, try replaced(a, fx.PICKER_OTHERS_2_1_353, "13. Opus 4.6   ", "13. Opus 4.6 (1M context)"));
    try testing.expectEqual(12, (try d.pickerOption(a, long, "claude-opus-4-6", catalog.items)).?);
}

test "only the latest model output counts as switched for this session" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const switched = try join(a, &.{
        "❯ /model",
        "  ⎿  Set model to Haiku 5.5 for this session only",
        "     with high effort",
        "❯ 「はい」",
        "● はい",
    });
    try testing.expect(!try d.switchedForSession(a, try join(a, &.{ switched, "❯ /model\n  ⎿  Kept model as Haiku 5.5" })));
    try testing.expect(try d.switchedForSession(a, switched));
}

fn expectName(a: Allocator, title: []const u8, want: ?[]const u8) !void {
    const got = try d.titleName(a, title);
    if (want) |w| try testing.expectEqualStrings(w, got.?) else try testing.expectEqual(null, got);
}

test "a name taken from claude codes title is one line clipped to 60 characters without cutting a character in half" {
    var arena = arenaNew();
    defer arena.deinit();
    const a = arena.allocator();
    const x = fx.rep("x", 59);
    try expectName(a, "セッション名の自動設定", "セッション名の自動設定");
    try expectName(a, "  一行目\n二行目\tと\x07  ", "一行目 二行目 と");
    try expectName(a, " \n ", null);
    try expectName(a, fx.rep("x", 80), fx.rep("x", d.MAX_SESSION_NAME));
    // An emoji is two UTF-16 units: one that would go past 60 is left out whole.
    try expectName(a, x ++ "😀", x);
    // A space left at the end by the clipping goes.
    try expectName(a, x ++ " yy", x);
}
