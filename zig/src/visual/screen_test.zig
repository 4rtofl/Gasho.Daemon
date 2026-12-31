// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// screen/tests.rs: the screens of managed.test.ts and launch.test.ts (4rtofl/Gasho.Legacy 91a86d8), for what is read
// of them.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const sc = @import("screen.zig");
const fx = @import("screen_fixtures.zig");

const RULE = fx.RULE;
const join = fx.join;
const replaced = fx.replaced;
const screenWith = fx.screenWith;
const plain = sc.plainScreen;

/// An arena of the test's own: what the readers return lives in it until it ends.
const Arena = struct {
    state: std.heap.ArenaAllocator,
    fn init() Arena {
        return .{ .state = .init(testing.allocator) };
    }
};

fn expectStrings(want: []const []const u8, got: ?[]const []const u8) !void {
    const g = got orelse return error.TestExpectedSome;
    try testing.expectEqual(want.len, g.len);
    for (want, g) |w, x| try testing.expectEqualStrings(w, x);
}

fn expectText(want: ?[]const u8, got: ?[]const u8) !void {
    if (want) |w| {
        try testing.expectEqualStrings(w, got orelse return error.TestExpectedSome);
    } else try testing.expectEqual(null, got);
}

test "prompt box lines reads the prompt box at the bottom of the screen" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    try expectStrings(&.{"❯"}, try sc.promptBoxLines(a, try screenWith(a, &.{"❯ "})));
    try expectStrings(
        &.{ "❯ 停止の実験 その2。", "  二行目です。", "  三行目は折り返される" },
        try sc.promptBoxLines(a, try screenWith(a, &.{ "❯ 停止の実験 その2。", "  二行目です。", "  三行目は折り返される" })),
    );
    try expectStrings(&.{"❯ [Pasted text #2 +40 lines]"}, try sc.promptBoxLines(a, try screenWith(a, &.{"❯ [Pasted text #2 +40 lines]"})));
    try testing.expectEqual(null, try sc.promptBoxLines(a, try screenWith(a, &.{ " Do you want to proceed?", " ❯ 1. Yes" })));
    try testing.expectEqual(null, try sc.promptBoxLines(a, "no prompt here"));
}

fn named(a: Allocator, rule: []const u8, boxed: []const []const u8) ![]const u8 {
    return fx.lines(a, &.{
        &.{ "❯ /rename Gasho iPhone用クライアントアプリ のフォーク", "  ⎿  Session renamed to: Gasho", rule },
        boxed,
        &.{ RULE, "  ⏵⏵ auto mode on" },
    });
}

test "the rule above the prompt box can carry a name that leaves few rules before it or none" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // As Claude Code draws it after /rename, in a 50-column terminal: a fork's name left only four "─".
    const fork = "──── Gasho iPhone用クライアントアプリ のフォーク ─";
    const empty = try named(a, fork, &.{"❯ "});
    try expectStrings(&.{"❯"}, try sc.promptBoxLines(a, empty));
    try expectText("", try sc.typedInBox(a, plain(empty)));
    try testing.expect(!try sc.dialogOpen(a, empty));
    try testing.expect(try sc.promptHolds(
        a,
        plain(try named(a, fork, &.{"❯ npx でのdaemonパッケージのセットアップをしたい"})),
        "npx でのdaemonパッケージのセットアップをしたい",
    ));
    // Should a name fill the whole rule, only the "─" at its end may be left.
    try expectStrings(&.{"❯"}, try sc.promptBoxLines(a, try named(a, " Gasho iPhone用クライアントアプリ のフォーク のフ… ─", &.{"❯ "})));
    // A dialog's options are indented: still no prompt box, whatever the rule above them carries.
    try testing.expectEqual(null, try sc.promptBoxLines(a, try named(a, fork, &.{ " Do you want to proceed?", " ❯ 1. Yes" })));
}

test "clear prompt keys sends one ctrl u and backspace pair per line plus one" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    try expectStrings(&.{ "Ctrl u", "Backspace", "Ctrl u", "Backspace" }, try sc.clearPromptKeys(a, 1));
    try testing.expectEqual(8, (try sc.clearPromptKeys(a, 3)).len);
    try testing.expectEqual(4, (try sc.clearPromptKeys(a, 0)).len);
    for (try sc.clearPromptKeys(a, 5)) |k| try testing.expect(!std.mem.eql(u8, k, "Ctrl c"));
}

/// The last 20 of the 22 lines that PARAGRAPH folds into in Claude Code 2.1.353's prompt box.
const COLLAPSED = [_][]const u8{
    "  に入り、`cd infra/install && npm install &&",
    "  npx wrangler deploy`",
    "  を流してもらえますか。終わったら、出てきた URL",
    "  と、ブラウザーで開いたときに表示される版の番",
    "  号を教えてください。AWS と Cloudflare の両方の",
    "  アカウントで、それぞれのリポジトリのフォルダー",
    "  infra/install に入り、`cd infra/install &&",
    "  npm install && npx wrangler deploy`",
    "  を流してもらえますか。終わったら、出てきた URL",
    "  と、ブラウザーで開いたときに表示される版の番",
    "  号を教えてください。AWS と Cloudflare の両方の",
    "  アカウントで、それぞれのリポジトリのフォルダー",
    "  infra/install に入り、`cd infra/install &&",
    "  npm install && npx wrangler deploy`",
    "  を流してもらえますか。終わったら、出てきた URL",
    "  と、ブラウザーで開いたときに表示される版の番",
    "  号を教えてください。AWS と Cloudflare の両方の",
    "  アカウントで、それぞれのリポジトリのフォルダー",
    "  infra/install",
    "  に入り、`cdを返せばデプロイは済んでいます。",
};

/// The screen of Claude Code 2.1.353 in a 50-column, 50-line terminal whose prompt box holds more lines than it shows.
fn collapsedScreen(a: Allocator, rule: []const u8, rows: []const []const u8) ![]const u8 {
    var all: std.ArrayList([]const u8) = .empty;
    try all.appendSlice(a, &.{
        "",
        " ▐▛███▛█   Claude Code v2.1.353",
        "▝▜██████▀  Opus 5.5 · API Usage Billing",
        " ▝▝   ▝▝   /home/u/repos/Gasho.Epic",
        "",
        "  Fable 5.2 is here for your longest and toughest",
        "  coding tasks. It draws down usage faster than",
        "  Opus 5.5. Switch with /model.",
    });
    while (all.items.len < 27) try all.append(a, "");
    try all.append(a, rule);
    try all.appendSlice(a, rows);
    try all.appendSlice(a, &.{ RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)", "" });
    return join(a, all.items);
}

/// The rules above a collapsed prompt box that Claude Code 2.1.353 drew, with the number of lines each says are hidden.
const COLLAPSED_RULES = [_]struct { []const u8, usize }{
    .{ "─── ↑ 2 more ─────────────────────────────────────", 2 },
    .{ "─── ↑ 1 more ────────────────── Gasho.Epic-gasho ─", 1 },
    .{ "─── ↑ 1 more  gasho-daemon-363-collapsed-prompt… ─", 1 },
    .{ "─── ↑ 6 more ─────────────────────────────────────", 6 },
};

test "a collapsed prompt box is read with the text it shows and the number of lines it hides" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    var shown: std.ArrayList(u8) = .empty;
    for (COLLAPSED) |l| for (l) |c| if (c != ' ') try shown.append(a, c);
    for (COLLAPSED_RULES) |r| {
        const screen = try collapsedScreen(a, r[0], &COLLAPSED);
        try expectStrings(&COLLAPSED, try sc.promptBoxLines(a, screen));
        try testing.expectEqual(r[1], try sc.promptBoxHidden(a, screen));
        try testing.expect(sc.promptBoxAtBottom(try sc.screenLines(a, screen)));
        try testing.expect(!try sc.dialogOpen(a, screen));
        const typed = try sc.typedInBox(a, plain(screen));
        try expectText(shown.items, typed);
        try testing.expect(std.mem.find(u8, typed.?, "more") == null);
    }
    // A box that is not collapsed hides nothing; without a box, nothing is known.
    try testing.expectEqual(0, try sc.promptBoxHidden(a, try screenWith(a, &.{ "❯ 二行の", "  指示" })));
    try testing.expectEqual(null, try sc.promptBoxHidden(a, "no prompt here"));
    // Without "↑ N more" in the rule, indented lines under a rule are still no prompt box (a dialog's options).
    const dialog = try collapsedScreen(a, RULE, &.{ "  Do you want to proceed?", "  ❯ 1. Yes" });
    try testing.expectEqual(null, try sc.promptBoxLines(a, dialog));
    try testing.expectEqual(null, try sc.promptBoxHidden(a, dialog));
}

test "a collapsed prompt box holds the text whose end it shows" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    for (COLLAPSED_RULES) |r| {
        const s = plain(try collapsedScreen(a, r[0], &COLLAPSED));
        try testing.expect(try sc.promptHolds(a, s, fx.PARAGRAPH));
        // Another text, even one that starts the same way.
        try testing.expect(!try sc.promptHolds(a, s, "AWS と Cloudflare の両方のアカウントで、確かめるだけにしてください。"));
        try testing.expect(!try sc.promptHolds(a, s, "テストを直して"));
    }
}

test "the keys that empty a collapsed prompt box reach its hidden lines too" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // 20 lines shown and 6 hidden: one pair of Ctrl+U and Backspace for each of the 26, and one more.
    const screen = try collapsedScreen(a, "─── ↑ 6 more ─────────────────────────────────────", &COLLAPSED);
    try testing.expectEqual(26, try sc.promptBoxHeight(a, screen));
    try testing.expectEqual(2 * 27, (try sc.clearPromptKeys(a, (try sc.promptBoxHeight(a, screen)).?)).len);
    try testing.expectEqual(2, try sc.promptBoxHeight(a, try screenWith(a, &.{ "❯ 二行の", "  指示" })));
    try testing.expectEqual(null, try sc.promptBoxHeight(a, "no prompt here"));
}

fn labels(a: Allocator, options: []const sc.PickerOption) ![]const []const u8 {
    const out = try a.alloc([]const u8, options.len);
    for (options, out) |o, *l| l.* = o.label;
    return out;
}

fn marks(options: []const sc.PickerOption, want: []const [2]bool) !void {
    try testing.expectEqual(want.len, options.len);
    for (options, want) |o, w| try testing.expectEqual(w, [2]bool{ o.cursor, o.current });
}

const FIVE = [_][]const u8{ "Default (recommended)", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5" };
const no = [2]bool{ false, false };
const both = [2]bool{ true, true };

test "model picker options reads the model picker its cursor and the current model" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const options = try sc.modelPickerOptions(a, fx.PICKER);
    try expectStrings(&FIVE, try labels(a, options));
    try marks(options, &.{ no, no, no, both, no });
    try testing.expectEqual(0, (try sc.modelPickerOptions(a, "❯ 1. something\n❯ /model")).len);
    try testing.expect(try sc.dialogOpen(a, fx.PICKER));
}

test "prompt holds tells whether the box holds the text folded or collapsed into pasted text" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    try testing.expect(try sc.promptHolds(a, plain(try screenWith(a, &.{ "❯ これは停止の実験です。「はい」とだけ返してくだ", "  さい。" })), "これは停止の実験です。「はい」とだけ返してください。"));
    try testing.expect(try sc.promptHolds(a, plain(try screenWith(a, &.{"❯ [Pasted text #2 +40 lines]"})), "長い\n指示"));
    try testing.expect(!try sc.promptHolds(a, plain(try screenWith(a, &.{"❯ "})), "これは"));
    try testing.expect(!try sc.promptHolds(a, plain(try screenWith(a, &.{"❯ Try \"edit hub.test.ts to...\""})), "これは"));
    try testing.expect(!try sc.promptHolds(a, plain("no prompt box"), "これは"));
}

/// The bottom of a screen dumped with `zellij action dump-screen --ansi` from Claude Code v2.1.322.
fn ansiBottom(a: Allocator) ![]const u8 {
    return join(a, &.{
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m\x1b[22m\x1b[23m❯ \x1b[38;2;255;255;255m\x1b[48;2;55;55;55m\x1b[22m「はい」とだけ返してください。\x1b[39m",
        "",
        "\x1b[38;2;255;255;255m\x1b[49m\x1b[22m\x1b[23m●\x1b[m はい",
        "",
        "\x1b[38;2;136;136;136m\x1b[49m\x1b[22m\x1b[24m\x1b[22m\x1b[23m" ++ fx.rep("─", 38) ++ "\x1b[m \x1b[38;2;175;135;255m\x1b[49m\x1b[22multracode\x1b[m \x1b[38;2;136;136;136m─",
        "\x1b[m❯\u{a0}\x1b[39m\x1b[49m\x1b[29m\x1b[28m\x1b[27m\x1b[25m\x1b[25m\x1b[22m\x1b[24m\x1b[2m\x1b[23m「はい」とだけ返してください。",
        "\x1b[38;2;136;136;136m\x1b[49m\x1b[22m\x1b[24m\x1b[22m\x1b[23m" ++ RULE,
        "\x1b[m  \x1b[38;2;255;193;7m\x1b[49m\x1b[22m⏵⏵ auto mode on\x1b[38;2;153;153;153m (shift+tab to cycle)\x1b[m",
        "",
    });
}

test "read screen leaves what is drawn dim out of the typed text and keeps every line" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const s = try sc.readScreen(a, try ansiBottom(a));
    try testing.expectEqual(std.mem.count(u8, s.plain, "\n"), std.mem.count(u8, s.typed, "\n"));
    try testing.expect(std.mem.findScalar(u8, s.plain, 0x1b) == null);
    // The suggestion in the box is on the screen, but nobody typed it.
    try expectStrings(&.{"❯\u{a0}「はい」とだけ返してください。"}, try sc.promptBoxLines(a, s.plain));
    try expectText("", try sc.typedInBox(a, s));
    try testing.expect(!try sc.promptHolds(a, s, "「はい」とだけ返してください。"));
    // Typed text in the same place counts.
    const typed = try sc.readScreen(a, try replaced(a, try ansiBottom(a), "\x1b[2m\x1b[23m「はい」", "\x1b[22m\x1b[23m「はい」"));
    try testing.expect(try sc.promptHolds(a, typed, "「はい」とだけ返してください。"));
    // Colours whose values contain a 2 ("38;2;…", "48;5;2") are not dim; SGR 0, an empty SGR and 22 end dim.
    try testing.expectEqualStrings("abdfh", (try sc.readScreen(a, "\x1b[38;2;2;2;2ma\x1b[48;5;2mb\x1b[2mc\x1b[0md\x1b[2me\x1b[mf\x1b[2;1mg\x1b[22mh")).typed);
    try testing.expectEqualStrings("link ok", (try sc.readScreen(a, "\x1b]8;;https://example.com\x07link\x1b]8;;\x07 \x1b(Bok")).plain);
    // A dim run that crosses a line break keeps the break.
    try testing.expectEqualStrings("\n three", (try sc.readScreen(a, "\x1b[2mone\ntwo\x1b[22m three")).typed);
}

fn expectSwitch(a: Allocator, screen: []const u8, on_yes: bool, about_cache: bool) !void {
    try testing.expectEqual(sc.SwitchQuestion{ .on_yes = on_yes, .about_cache = about_cache }, (try sc.switchQuestion(a, screen)).?);
}

test "the question before a model switch is recognised at the bottom only" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const question = try join(a, &.{
        "● はい",
        "   Your next response will be slower and use",
        "   more tokens",
        "   This conversation is cached for the current",
        "   model. Switching to Haiku 5.5 means the full",
        "   history gets re-read.",
        "   ❯ 1. Yes, switch to Haiku 5.5",
        "     2. No, go back",
    });
    try expectSwitch(a, question, true, true);
    try expectSwitch(a, try replaced(a, try replaced(a, question, "   ❯ 1.", "     1."), "     2.", "   ❯ 2."), false, true);
    try testing.expect(try sc.dialogOpen(a, question));
    // The same choices for a confirmation a hook asks for: not Gasho's to answer.
    const hook = try join(a, &.{
        "   Switch model?",
        "   A PreModelSwitch hook asked you to confirm",
        "   ❯ 1. Yes, switch to Fable 5.2",
        "     2. No, go back",
    });
    try expectSwitch(a, hook, true, false);
    // Quoted in the conversation, with the prompt box below it: not a question.
    const quoted = try replaced(a, try screenWith(a, &.{"❯ "}), "● はい", try std.fmt.allocPrint(a, "● はい\n{s}", .{question}));
    try testing.expectEqual(null, try sc.switchQuestion(a, quoted));
    try testing.expect(!try sc.dialogOpen(a, quoted));
    try expectText("", try sc.typedInBox(a, plain(quoted)));
}

test "more models tells where the line of the other models is whether the cursor is on it and whether it is open" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const closed: sc.MoreModels = .{ .after = 5, .cursor = false, .open = false };
    // Closed, under the five.
    try testing.expectEqual(closed, (try sc.moreModels(a, fx.PICKER)).?);
    try testing.expectEqual(closed, (try sc.moreModels(a, fx.PICKER_2_1_345)).?);
    // Open, with the cursor on it: the others are below it, numbered on.
    try testing.expectEqual(sc.MoreModels{ .after = 5, .cursor = true, .open = true }, (try sc.moreModels(a, fx.PICKER_OTHERS_2_1_353)).?);
    const options = try sc.modelPickerOptions(a, fx.PICKER_OTHERS_2_1_353);
    try testing.expectEqual(15, options.len);
    try testing.expectEqualStrings("Mythos 5.2", options[13].label);
    try testing.expectEqual(null, options[13].detail);
    try testing.expect(options[0].current);
    for (options) |o| try testing.expect(!o.cursor);
    // Not the picker: no such line.
    try testing.expectEqual(null, try sc.moreModels(a, "❯ 1. something\n    ▸   More models"));
}

test "model picker options reads the picker of 2 1 345 with its lowercase key help" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const options = try sc.modelPickerOptions(a, fx.PICKER_2_1_345);
    try expectStrings(&FIVE, try labels(a, options));
    try testing.expect(options[4].cursor and options[4].current);
    try testing.expect(try sc.dialogOpen(a, fx.PICKER_2_1_345));
}

test "model picker options reads the five models of the 2 1 345 picker with default cut short" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const options = try sc.modelPickerOptions(a, fx.PICKER_2_1_345_DEFAULT);
    try expectStrings(&.{ "Default (recommend…", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5" }, try labels(a, options));
    try testing.expect(options[0].cursor and options[0].current);
    try expectText("Opus 5.5", options[0].detail);
    try testing.expect(try sc.dialogOpen(a, fx.PICKER_2_1_345_DEFAULT));
}

test "model picker options reads the check of a wrapped label from the description column" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const screen = fx.PICKER_2_1_353_DEFAULT_WRAPPED;
    var options = try sc.modelPickerOptions(a, screen);
    try expectStrings(&.{ "Default", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5" }, try labels(a, options));
    try marks(options, &.{ both, no, no, no, no });
    // The model Default stands for, without the check (pickerCatalog names Default by it).
    try expectText("Opus 5.5", options[0].detail);
    try testing.expect(try sc.dialogOpen(a, screen));
    // The cursor moved down: the check stays on Default.
    const moved = try replaced(a, try replaced(a, screen, "  ❯ 1.  Default", "    1.  Default"), "    2.  Opus 5.5", "  ❯ 2.  Opus 5.5");
    options = try sc.modelPickerOptions(a, moved);
    try testing.expect(!options[0].cursor and options[0].current);
    try testing.expect(options[1].cursor and !options[1].current);
}

test "the model picker is read only at the bottom of the screen not where the conversation quotes one" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const options = try sc.modelPickerOptions(a, fx.PICKER_DEFAULT_SONNET);
    try testing.expectEqualStrings("Default (recommend…", options[0].label);
    try testing.expect(options[0].cursor and options[0].current);
    const quoted = try join(a, &.{
        "● The picker looked like this:",
        "   Select model",
        "   ❯ 1.  Default (recommended) ✔  Opus 5.5 · Best",
        "   ◐ High effort ←/→ to adjust",
        "   Enter to set as default · s to use this session only · Esc to cancel",
    });
    // A quote above the prompt box is not a picker.
    const with_box = try replaced(a, try screenWith(a, &.{"❯ "}), "● はい", quoted);
    try testing.expectEqual(0, (try sc.modelPickerOptions(a, with_box)).len);
    try testing.expect(!try sc.dialogOpen(a, with_box));
    // A quote above the real picker: the real one (the last) is read.
    const two = try join(a, &.{ quoted, fx.PICKER_DEFAULT_SONNET });
    try testing.expectEqual(5, (try sc.modelPickerOptions(a, two)).len);
    try testing.expect(try sc.dialogOpen(a, two));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(two)));
}

test "at bottom looks at the last lines only read as one text" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    var all: std.ArrayList([]const u8) = .empty;
    try all.append(a, "Do you want to proceed?");
    try all.appendNTimes(a, "● 作業中", 20);
    try all.appendSlice(a, &.{ " Do you trust the files in this", " folder?", "" });
    const screen = try join(a, all.items);
    const regex = @import("regex.zig");
    try testing.expect(!try sc.atBottom(a, screen, sc.permissionPromptRe(), 15));
    try testing.expect(try sc.atBottom(a, screen, regex.of("trust the files in this folder"), 15));
    try testing.expect(try sc.atBottom(a, screen, sc.permissionPromptRe(), 30));
}

test "claude codes cursor on the first character of a dim suggestion is not typed text" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // Without the terminal's own cursor, the first character is drawn reversed and the rest dim.
    const cases = [_][2][]const u8{
        .{ "\x1b[7m「\x1b[27m\x1b[2mはい」とだけ返してください。\x1b[22m", "" },
        .{ "\x1b[7mT\x1b[27m\x1b[2mry \"edit hub.test.ts to...\"\x1b[22m", "" },
        // A reversed character inside typed text (the cursor moved back) is typed text.
        .{ "ab\x1b[7mc\x1b[27md", "abcd" },
        .{ "abc\x1b[7m \x1b[27m", "abc" },
    };
    for (cases) |c| {
        const boxed = try join(a, &.{ RULE, try std.fmt.allocPrint(a, "❯ {s}", .{c[0]}), RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)" });
        try expectText(c[1], try sc.typedInBox(a, try sc.readScreen(a, boxed)));
    }
}

test "with the prompt box at the bottom words in the box or the conversation do not count as a dialog" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // The user's own message names a permission dialog; Claude's last reply asks the same.
    const own = try screenWith(a, &.{"❯ 「Do you want to proceed?」と聞かれたら 1 を選んで"});
    try testing.expect(!try sc.dialogOpen(a, own));
    try testing.expect(try sc.promptHolds(a, plain(own), "「Do you want to proceed?」と聞かれたら 1 を選んで"));
    const reply = try replaced(a, try screenWith(a, &.{"❯ "}), "● はい", "● Removing them is irreversible. Do you want to proceed?\n  Or trust this folder first.");
    try testing.expect(!try sc.dialogOpen(a, reply));
    try expectText("", try sc.typedInBox(a, plain(reply)));
    // A real permission dialog has no prompt box below it.
    const dialog = try join(a, &.{
        " ▐▛███▛█   Claude Code v2.1.322",
        "● Bash(rm -rf build)",
        " Do you want to proceed?",
        " ❯ 1. Yes",
        "   2. No",
        "",
    });
    try testing.expect(try sc.dialogOpen(a, dialog));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(dialog)));
}

test "a text starting with an exclamation mark puts the box in shell mode and the box is still read" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const shell = try screenWith(a, &.{"! git status"});
    try expectStrings(&.{"! git status"}, try sc.promptBoxLines(a, shell));
    try testing.expect(try sc.promptHolds(a, plain(shell), "!git status"));
    try testing.expect(try sc.promptHolds(a, plain(shell), "! git status"));
    // After a space (a chat's), the "!" stays in the box and is part of the text.
    const text = try screenWith(a, &.{"❯  !"});
    try testing.expect(try sc.promptHolds(a, plain(text), " !"));
    try testing.expect(!try sc.promptHolds(a, plain(try screenWith(a, &.{"❯ "})), " !"));
}

test "the box is in shell mode when its first line starts with an exclamation mark in place of the cursor" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    for ([_][]const u8{ "! ", "! git status", "↯ ! ls" }) |shell| {
        try testing.expect(try sc.promptInShellMode(a, try screenWith(a, &.{shell})));
    }
    try testing.expect(try sc.promptInShellMode(a, try screenWith(a, &.{ "! git status", "  --short" })));
    for ([_][]const u8{ "❯ ", "❯  !ls", "❯ !ls", "↯ ❯ 見て" }) |text| {
        try testing.expect(!try sc.promptInShellMode(a, try screenWith(a, &.{text})));
    }
    try testing.expect(!try sc.promptInShellMode(a, try screenWith(a, &.{ "❯ 見て", "  !ls" })));
    // No prompt box on the screen.
    try testing.expect(!try sc.promptInShellMode(a, "! ls"));
}

test "the survey counts only right above the prompt box and only with its choices" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const boxed = try screenWith(a, &.{"❯ "});
    const survey = try replaced(a, boxed, "● はい", "● はい\n● How is Claude doing this session? (optional)\n  1: Bad    2: Fine   3: Good   0: Dismiss");
    try testing.expect(try sc.surveyOpen(a, survey));
    try testing.expect(!try sc.dialogOpen(a, survey));
    // Quoted in the conversation, with more below it.
    const quoted = try replaced(a, boxed, "● はい", "● 「How is Claude doing this session?」と「1: Bad 2: Fine 3: Good 0: Dismiss」が出ます。\n✻ Churned for 1s");
    try testing.expect(!try sc.surveyOpen(a, quoted));
    try testing.expect(!try sc.surveyOpen(a, "● How is Claude doing this session? (optional)\n  1: Bad    2: Fine   3: Good   0: Dismiss"));
}

fn offerOf(a: Allocator, boxed: []const u8, help: []const u8) ![]const u8 {
    return replaced(a, boxed, "● はい", try join(a, &.{
        "● はい",
        RULE,
        "  Teach auto mode about your environment?",
        "",
        "  Auto mode works better when it knows your",
        "  environment. Takes about a minute.",
        "",
        "  ❯ 1. Yes",
        "    2. Not now",
        "    3. Don't show again",
        "",
        help,
    }));
}

test "the offer to set up auto mode above the prompt box is closed with esc and only when it is shown there" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // As Claude Code 2.1.325 draws it in a 50-column terminal: the box stays below it, holding a dim suggestion.
    const offer = try offerOf(a, try screenWith(a, &.{"❯ PATで進めて"}), "  Enter to confirm · Esc to cancel");
    try testing.expect(try sc.autoModeOfferOpen(a, offer));
    try expectText("Esc", try sc.noticeKey(a, offer));
    try testing.expect(!try sc.dialogOpen(a, offer));
    // Quoted in the conversation, with more below it.
    const boxed = try screenWith(a, &.{"❯ "});
    const quoted = try replaced(a, boxed, "● はい", "● 「Teach auto mode about your environment?」が出ます。\n  Enter to confirm · Esc to cancel と出ます。\n✻ Churned for 1s");
    try testing.expect(!try sc.autoModeOfferOpen(a, quoted));
    // Another question that ends the same way is not taken for it.
    const other = try replaced(a, boxed, "● はい", try join(a, &.{
        "● はい",
        RULE,
        "  Something else?",
        "  ❯ 1. Yes",
        "  Enter to confirm · Esc to cancel",
    }));
    try testing.expect(!try sc.autoModeOfferOpen(a, other));
    try expectText(null, try sc.noticeKey(a, other));
    try expectText(null, try sc.noticeKey(a, boxed));
}

test "the offer to set up auto mode is found with the lowercase key help of 2 1 345" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // As Claude Code 2.1.345 draws it (4rtofl/Gasho.Epic#590): the key help is in lowercase.
    const boxed = try screenWith(a, &.{"❯ "});
    const offer = try offerOf(a, boxed, "  enter to confirm · esc to cancel");
    try testing.expect(try sc.autoModeOfferOpen(a, offer));
    try expectText("Esc", try sc.noticeKey(a, offer));
    const quoted = try replaced(a, boxed, "● はい", "● 「Teach auto mode about your environment?」が出ます。\n  enter to confirm · esc to cancel と出ます。\n✻ Churned for 1s");
    try testing.expect(!try sc.autoModeOfferOpen(a, quoted));
    try expectText(null, try sc.noticeKey(a, quoted));
}

fn asked(a: Allocator, conversation: []const u8, subtitle: []const u8) ![]const u8 {
    return join(a, &.{
        conversation,
        "   Switch model?",
        try std.fmt.allocPrint(a, "   {s}", .{subtitle}),
        "   This conversation is cached for the current",
        "   model. Switching to Haiku 5.5 means the full",
        "   history gets re-read.",
        "   ❯ 1. Yes, switch to Haiku 5.5",
        "     2. No, go back",
    });
}

test "the question is judged by its own lines hook in the conversation above does not make it a hooks question" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    try expectSwitch(a, try asked(a, "● Stop の hook を settings.json に登録しました。", "Your next response will be slower and use more tokens"), true, true);
    try expectSwitch(a, try asked(a, "● はい", "A PreModelSwitch hook asked you to confirm"), true, false);
}

test "claude codes question when resuming an old long session is a dialog quoted in the conversation it is not" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const question = try join(a, &.{
        " ▐▛███▛█   Claude Code v2.1.323",
        "❯ 前の指示",
        "● はい",
        "",
        " This session is 3h 5m old and 142.3k tokens.",
        "",
        " Resuming the full session will consume a",
        " substantial portion of your usage limits. We",
        " recommend resuming from a summary.",
        "",
        " ❯ 1. Resume from summary (recommended)",
        "   2. Resume full session as-is",
        "   3. Don't ask me again",
        "",
        " Enter to confirm · Esc to cancel",
        "",
    });
    try testing.expect(try sc.resumeQuestionOpen(a, question));
    try testing.expect(try sc.dialogOpen(a, question));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(question)));
    // Answered: the prompt box is back, and the conversation above may still mention the question.
    const quoted = try replaced(a, try screenWith(a, &.{"❯ "}), "● はい", "● This session is 3h 5m old and 142.3k tokens. Resume full session as-is を選ぶと…");
    try testing.expect(!try sc.resumeQuestionOpen(a, quoted));
    try testing.expect(!try sc.dialogOpen(a, quoted));
    try expectText("", try sc.typedInBox(a, plain(quoted)));
}

test "resume this conversation is the question when resuming asked of a running session it is not" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const question = try join(a, &.{
        "  Resume this conversation?",
        "",
        "  This conversation has been inactive for 1h 37m",
        "  and is 583.9k tokens long. Resuming it will",
        "  use about 12% of your 5-hour usage limit.",
        "",
        "  ❯ 1. Resume",
        "    2. Start a new conversation  Claude can look",
        "                                 this one up if",
        "                                 you refer to",
        "                                 it later",
        "",
        "  Enter to confirm · Esc to resume",
        "",
    });
    try testing.expect(try sc.resumeQuestionOpen(a, question));
    try testing.expect(try sc.dialogOpen(a, question));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(question)));
    // The key help in lowercase, as 2.1.345 writes other key help, is read the same.
    const lowercase = try replaced(a, question, "Enter to confirm · Esc to resume", "enter to confirm · esc to resume");
    try testing.expect(try sc.resumeQuestionOpen(a, lowercase));
    try testing.expect(!try sc.resumeQuestionOpen(a, try replaced(a, lowercase, "esc to resume", "esc to dismiss")));
    // Asked of a running session, Esc only dismisses it.
    try testing.expect(!try sc.resumeQuestionOpen(a, try replaced(a, question, "Esc to resume", "Esc to dismiss")));
    const quoted = try replaced(a, try screenWith(a, &.{"❯ "}), "● はい", try std.fmt.allocPrint(a, "● 画面にはこう出ます。\n{s}", .{question}));
    try testing.expect(!try sc.resumeQuestionOpen(a, quoted));
    try testing.expect(!try sc.dialogOpen(a, quoted));
    try expectText("", try sc.typedInBox(a, plain(quoted)));
}

fn expectIdle(a: Allocator, screen: []const u8, on_resume: ?bool) !void {
    const q = try sc.idleResumeQuestion(a, screen);
    try testing.expectEqual(on_resume, if (q) |x| @as(?bool, x.on_resume) else null);
}

test "asked of a running session the question is read with its cursor and asked when resuming it is answered with esc" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // As Claude Code 2.1.337 asks a session that has sat idle: no numbers on the choices, and Esc only dismisses it.
    const idle = try fx.resumeScreen(a, true, false, "dismiss");
    try expectIdle(a, try replaced(a, idle, "Enter to confirm · Esc to dismiss", "enter to confirm · esc to dismiss"), true);
    try expectIdle(a, idle, true);
    try testing.expect(!try sc.resumeQuestionOpen(a, idle));
    try testing.expect(try sc.resumeQuestionShown(a, idle));
    try testing.expect(try sc.dialogOpen(a, idle));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(idle)));
    try expectIdle(a, try fx.resumeScreen(a, false, false, "dismiss"), false);
    try expectIdle(a, try fx.resumeScreen(a, true, true, "dismiss"), true);
    // The screen of the Issue, asked while resuming: Esc answers it.
    const resuming = try fx.resumeScreen(a, true, true, "resume");
    try expectIdle(a, resuming, null);
    try testing.expect(try sc.resumeQuestionOpen(a, resuming));
    try testing.expect(try sc.resumeQuestionShown(a, resuming));
    // A form gasho-daemon cannot tell how to answer still has the keys.
    const other = try fx.resumeScreen(a, true, true, "go back");
    try expectIdle(a, other, null);
    try testing.expect(!try sc.resumeQuestionOpen(a, other));
    try testing.expect(try sc.resumeQuestionShown(a, other));
    try testing.expect(try sc.dialogOpen(a, other));
    // Quoted in the conversation, with the prompt box at the bottom.
    for ([_][]const u8{ idle, resuming, other }) |question| {
        const quoted = try replaced(a, try screenWith(a, &.{"❯ "}), "● はい", try std.fmt.allocPrint(a, "● 画面にはこう出ます。\n{s}", .{question}));
        try expectIdle(a, quoted, null);
        try testing.expect(!try sc.resumeQuestionShown(a, quoted));
        try testing.expect(!try sc.dialogOpen(a, quoted));
        try expectText("", try sc.typedInBox(a, plain(quoted)));
    }
}

fn expectTrust(a: Allocator, screen: []const u8, on_yes: bool, yes_below: bool, warnings: []const []const u8) !void {
    const q = try sc.trustQuestion(a, screen) orelse return error.TestExpectedSome;
    try testing.expectEqual(on_yes, q.on_yes);
    try testing.expectEqual(yes_below, q.yes_below);
    try expectStrings(warnings, q.warnings);
}

test "the trust question is found by its two choices at the bottom with where the cursor is" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const off = try fx.trustScreen(a, false, &.{});
    try expectTrust(a, off, false, true, &.{});
    try expectTrust(a, try fx.trustScreen(a, true, &.{}), true, true, &.{});
    try testing.expect(try sc.dialogOpen(a, off));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(off)));
    // Quoted in a conversation above the prompt box, the same words are not the question.
    const quoted = try fx.replScreen(a, &.{
        "● Claude Code asked:",
        " ❯ No, exit",
        "   Yes, I trust this folder",
        "  Enter to confirm · Esc to cancel",
    });
    try testing.expect(try sc.trustQuestion(a, quoted) == null);
}

const WARNED = "⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(ls:*) These will apply without asking. Only proceed if you trust this configuration.";

test "what claude code points out about the folders settings comes with the question one paragraph each" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const screen = try fx.trustScreen(a, false, &.{
        fx.PERMISSIONS_WARNING,
        " ⚠ This folder configures hooks that run commands,\n declared in .claude/settings.json.",
    });
    try expectTrust(a, screen, false, true, &.{ WARNED, "⚠ This folder configures hooks that run commands, declared in .claude/settings.json." });
}

test "the question about a folder in a git repository comes with the repository that saying yes trusts" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const repository = [_][]const u8{
        "/tmp/claude-1000/-home-rg-repos-Gasho/2591f41f",
        "-bad4-4ca0-8809-bfaab0522045/scratchpad/trust-p",
        "robe/repo",
    };
    try expectTrust(a, try fx.trustScreenIn(a, false, &.{fx.PERMISSIONS_WARNING}, &repository), false, true, &.{
        WARNED,
        "This folder is part of the repository at: /tmp/claude-1000/-home-rg-repos-Gasho/2591f41f-bad4-4ca0-8809-bfaab0522045/scratchpad/trust-probe/repo Saying yes trusts that whole repository, including anything added there later, and its settings can run commands.",
    });
    try testing.expect((try sc.trustQuestion(a, try fx.trustScreenIn(a, true, &.{}, &repository))).?.on_yes);
}

test "the trust question of claude code 2 1 358 is found with the folder and what its files can do" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const yes = "Yes, I trust this repository";
    const warnings = [_][]const u8{ "/home/u/src/Foo", "Opened from /home/u/src/Foo-worktrees/79-x", "Files here can run code without asking." };
    const screen = try fx.trustScreen2_1_358(a, false, yes);
    try expectTrust(a, screen, false, true, &warnings);
    try expectTrust(a, try fx.trustScreen2_1_358(a, true, yes), true, true, &warnings);
    try testing.expect(try sc.dialogOpen(a, screen));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(screen)));
    // Without the empty lines, and with the heading scrolled away, as in the log of the Issue.
    var logged: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, screen, '\n');
    var i: usize = 0;
    while (it.next()) |l| : (i += 1) if (i >= 3 and l.len > 0) try logged.append(a, l);
    try expectTrust(a, try join(a, logged.items), false, true, &warnings);
    // Quoted in a conversation above the prompt box, it is not the question.
    var quoted: std.ArrayList([]const u8) = .empty;
    var all = std.mem.splitScalar(u8, screen, '\n');
    while (all.next()) |l| try quoted.append(a, l);
    try testing.expect(try sc.trustQuestion(a, try fx.replScreen(a, quoted.items)) == null);
}

test "a choice that also trusts the home folder is never taken for the yes of the trust question" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    for ([_][]const u8{
        fx.YES_AND_HOME,
        // Wrapped, its first line can read like the choice that trusts the repository only.
        "Yes, I trust this repository and my home\n   folder",
        "Yes, I trust this repository\n   and my home folder",
    }) |yes| {
        for ([_]bool{ false, true }) |on_yes| {
            const screen = try fx.trustScreen2_1_358(a, on_yes, yes);
            try testing.expect(try sc.trustQuestion(a, screen) == null);
            try testing.expect(try sc.dialogOpen(a, screen));
        }
    }
    // Beside it, the narrower choice is the one that counts.
    const two = try fx.trustScreen2_1_358(a, false, "Yes, I trust this repository\n   Yes, I trust this repository and my home folder");
    const q = (try sc.trustQuestion(a, two)).?;
    try testing.expect(!q.on_yes and q.yes_below);
    const on_wider = try replaced(a, try replaced(a, two, " ❯ No", "   No"), "   Yes, I trust this repository and", " ❯ Yes, I trust this repository and");
    try testing.expect(!(try sc.trustQuestion(a, on_wider)).?.on_yes);
}

test "the explanation of claude in chrome is open only while it has the keys" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const screen = try fx.chromeScreen(a);
    try testing.expect(try sc.chromeOnboardingOpen(a, screen));
    try testing.expect(try sc.dialogOpen(a, screen));
    try testing.expectEqual(null, try sc.typedInBox(a, plain(screen)));
    try testing.expect(!try sc.chromeOnboardingOpen(a, try fx.replScreen(a, &.{})));
    try testing.expect(!try sc.chromeOnboardingOpen(a, try fx.replScreen(a, &.{"● It said: Claude can use Chrome through its extension: open sites"})));
    try testing.expect(!try sc.chromeOnboardingOpen(a, try fx.mcpScreen(a)));
}

test "the question about a folders new mcp servers is open only while it has the keys" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const screen = try fx.mcpScreen(a);
    try testing.expect(try sc.mcpQuestionOpen(a, screen));
    try testing.expect(try sc.dialogOpen(a, screen));
    try testing.expect(try sc.mcpQuestionOpen(a, try replaced(a, screen, "New MCP server found in this project: demo", "2 new MCP servers found in this project")));
    try testing.expect(!try sc.mcpQuestionOpen(a, try fx.replScreen(a, &.{})));
    try testing.expect(!try sc.mcpQuestionOpen(a, try fx.replScreen(a, &.{"● It said: New MCP server found in this project: demo"})));
    try testing.expect(!try sc.mcpQuestionOpen(a, try fx.trustScreen(a, false, &.{})));
}

test "the list of background tasks is open only at the bottom of the screen" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // As Claude Code 2.1.331 draws it (background.test.ts).
    const list = try join(a, &.{
        fx.rep("▔", 50),
        "  Background",
        "  1 active shell",
        "",
        "  ❯ ● sleep 900                        running",
        "",
        "  ↑/↓ to navigate · Esc to close",
        "",
    });
    try testing.expect(try sc.tasksDialogOpen(a, list));
    try testing.expect(try sc.tasksDialogOpen(a, "  ● sleep 900\n\n  ← to go back · x to stop · Esc to close\n"));
    try testing.expect(!try sc.tasksDialogOpen(a, try screenWith(a, &.{"❯ "})));
    // The hint quoted without the panel above it.
    try testing.expect(!try sc.tasksDialogOpen(a, "  Background\n  Esc to close"));
}

test "status line reads the effort level and ultracode shown above the prompt box" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const cases = [_]struct { []const u8, sc.StatusLine }{
        .{ "◐ medium · ultracode · /effort", .{ .effort = .medium, .ultracode = true } },
        .{ "● high · /effort", .{ .effort = .high, .ultracode = false } },
        .{ "◈ max · /effort", .{ .effort = .max, .ultracode = false } },
    };
    for (cases) |c| {
        const screen = try join(a, &.{ "● はい", try std.fmt.allocPrint(a, "                  {s}", .{c[0]}), RULE, "❯ ", RULE });
        try testing.expectEqual(c[1], (try sc.statusLine(a, screen)).?);
    }
    try testing.expectEqual(null, try sc.statusLine(a, "no status here"));
    // A status line left from an earlier frame higher up does not count.
    try testing.expectEqual(null, try sc.statusLine(a, try join(a, &.{ "   ◐ medium · ultracode · /effort", "● はい", RULE, "❯ ", RULE })));
    // The picker's own effort line ("Ultracode on (/effort)") is not the status line.
    try testing.expectEqual(null, try sc.statusLine(a, "   ◐ Medium effort (default) ←/→ to adjust ·\n   Ultracode on (/effort)"));
}

test "prompt rule ultracode reads the ultracode mark in the rule above the prompt box" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    try testing.expectEqual(true, try sc.promptRuleUltracode(a, try join(a, &.{ "● はい", fx.rep("─", 38) ++ " ultracode ─", "❯ ", RULE })));
    try testing.expectEqual(false, try sc.promptRuleUltracode(a, try screenWith(a, &.{"❯ "})));
    try testing.expectEqual(null, try sc.promptRuleUltracode(a, "no prompt box"));
    // As the ANSI dump of v2.1.322 has it.
    try testing.expectEqual(true, try sc.promptRuleUltracode(a, (try sc.readScreen(a, try ansiBottom(a))).plain));
}

test "prompt fast reads the mark of fast mode by the prompt box and typed in box leaves it out" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // Next to the prompt, before or after the "❯", or in the footer under the box.
    const cases = [_][2][]const u8{
        .{ "❯ ↯ ", "  ? for shortcuts" },
        .{ "↯ ❯ ", "  ? for shortcuts" },
        .{ "❯                                               ↯", "  ? for shortcuts" },
        .{ "❯ ", "  ↯ ? for shortcuts" },
    };
    for (cases) |c| {
        const screen = try join(a, &.{ "● はい", RULE, c[0], RULE, c[1], "" });
        try testing.expect(try sc.promptFast(a, screen));
        try expectText("", try sc.typedInBox(a, try sc.readScreen(a, screen)));
        try testing.expect(try sc.promptBoxLines(a, screen) != null);
    }
    const s = try sc.readScreen(a, try join(a, &.{ "● はい", RULE, "↯ ❯ 次の指示", RULE, "  ? for shortcuts", "" }));
    try expectText("次の指示", try sc.typedInBox(a, s));
    try testing.expect(try sc.promptHolds(a, s, "次の指示"));
    // Without it, or with one up in the conversation (/fast's panel was closed): nothing is said.
    try testing.expect(!try sc.promptFast(a, try screenWith(a, &.{"❯ "})));
    try testing.expect(!try sc.promptFast(a, try join(a, &.{ "  ↯ Fast mode", "", "● はい", RULE, "❯ ", RULE, "  ? for shortcuts" })));
    try testing.expect(!try sc.promptFast(a, "no prompt box ↯"));
}

test "the model in claude codes welcome banner is read before the transcript has one" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const cases = [_]struct { []const u8, ?[]const u8 }{
        .{ "▝▜██████▀  Sonnet 5.5 · Claude Ultra", "Sonnet 5.5" },
        .{ "▝▜██████▀  Opus 4.6 (1M context) · API Usage Billing", "Opus 4.6 (1M context)" },
        // Started with --effort, Claude Code 2.1.328 adds the effort level to the name.
        .{ "▝▜██████▀  Haiku 5.5 with low effort · Claude Ultra", "Haiku 5.5" },
        .{ "▝▜██████▀  Opus 4.6 (1M context) with xhigh effort · API Usage Billing", "Opus 4.6 (1M context)" },
        // Not the banner's model line.
        .{ "▝▜██████▀  ~/repos/Bobert", null },
    };
    for (cases) |c| {
        const screen = try join(a, &.{ "", " ▐▛███▛█   Claude Code v2.1.322", c[0], " ▝▝   ▝▝   ~/repos/Bobert", "", "  /remote-control is active · Continue here, on" });
        try expectText(c[1], try sc.bannerModel(a, screen));
    }
    try expectText(null, try sc.bannerModel(a, try screenWith(a, &.{"❯ "})));
}

test "the model is read from the banner that a 50 column terminal splits from the plan" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    // As Claude Code 2.1.332 draws it: the logo starts on the model's line, and a long line is cut with "…".
    const cases = [_]struct { []const u8, ?[]const u8 }{
        .{ "Sonnet 5.5 with high effort", "Sonnet 5.5" },
        .{ "Sonnet 4.5 (1M context)", "Sonnet 4.5 (1M context)" },
        .{ "Opus 4.6 (1M context) with high ef…", "Opus 4.6 (1M context)" },
        .{ "Sonnet 4.6 (1M context) with max e…", "Sonnet 4.6 (1M context)" },
        .{ "Opus 4.5 (1M context) with medium …", "Opus 4.5 (1M context)" },
        // A working folder with a number in its path is not a model.
        .{ "", null },
    };
    for (cases) |c| {
        const screen = try join(a, &.{ "", "           Claude Code v2.1.332", try std.fmt.allocPrint(a, " ▐▛███▛█   {s}", .{c[0]}), "▝▜██████▀  Claude Pro", " ▝▝   ▝▝   ~/…/363-banner-model", "" });
        try expectText(c[1], try sc.bannerModel(a, screen));
    }
    // Nor is one on the line below the one-line banner's logo.
    try expectText(null, try sc.bannerModel(a, try join(a, &.{ " ▐▛███▛█   Claude Code v2.1.332", "▝▜██████▀  ~/repos/app-2", " ▝▝   ▝▝" })));
}

// Claude's question in Claude Code's own dialog: the screens of 2.1.325, 2.1.339 and 2.1.353.

test "question dialog finds claudes question under the row of tabs of 2 1 353" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    const want = "【No.51 判定基準の版】表1の値（…）は、20";
    try expectText(want, (try sc.questionDialog(a, fx.QUESTION_2_1_353)).?.question);
    // Without the bar, the question is the line under the row of tabs, not the row's second line.
    const unbarred = try replaced(a, try replaced(a, fx.QUESTION_2_1_353, "  │ 【No.51", "  【No.51"), "  │ 12年", "  12年");
    try expectText(want, (try sc.questionDialog(a, unbarred)).?.question);
}

test "question dialog finds claudes question on the screens of 2 1 325 and 2 1 339" {
    var arena = Arena.init();
    defer arena.state.deinit();
    const a = arena.state.allocator();
    try expectText("どちらの版にしますか？", (try sc.questionDialog(a, fx.QUESTION_2_1_325)).?.question);
    try expectText("好きな色は？", (try sc.questionDialog(a, fx.QUESTION_2_1_339)).?.question);
    // 2.1.345 writes the key help in lowercase.
    const lowercase = try replaced(a, fx.QUESTION_2_1_339, "  Enter to select · Esc to cancel", "  ↑/↓ to navigate · enter to select · esc to cancel");
    try expectText("好きな色は？", (try sc.questionDialog(a, lowercase)).?.question);
    // Without "Chat about this", the key help alone is not a question: a picker has it too.
    try testing.expect(try sc.questionDialog(a, "❯ /model\n  Select model\n  ❯ 1. Opus 5.5\n    2. Sonnet 5.5\n  Enter to select · Esc to cancel\n") == null);
    // Closed (Esc), it is no longer there.
    const closed = try join(a, &.{
        " ▐▛███▛█   Claude Code v2.1.339",
        "● Declined to answer Claude's questions:",
        "  ⎿  · 好きな色は？ (赤 / 青)",
        "───────────────────────────────────────── exp148 ─",
        "❯",
        "──────────────────────────────────────────────────",
        "  ⏵⏵ auto mode on (shift+tab to cycle)",
        "",
    });
    try testing.expect(try sc.questionDialog(a, closed) == null);
}
