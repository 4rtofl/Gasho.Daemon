// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// G2RUSL in a session (g2/tests.rs), with G2RUSL's own fixtures (g2rusl/fixtures, read at run time from zig/).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const g = @import("g2rusl/root.zig");
const Cards = @import("cards.zig").Cards;
const cards_of_mod = @import("cards.zig");
const check_of = @import("check.zig");
const guide_of = @import("guide.zig");
const mcp = @import("mcp.zig");

fn fixture(a: Allocator, name: []const u8) ![]const u8 {
    const path = try std.fmt.allocPrint(a, "../g2rusl/fixtures/{s}", .{name});
    return std.Io.Dir.cwd().readFileAlloc(testing.io, path, a, .unlimited);
}

fn lineOf(a: Allocator, source: []const u8) ![]const u8 {
    const t = g.ticket(source);
    return std.fmt.allocPrint(a, "[g2:{s}]", .{&t});
}

/// What the agent says when it places the card of `source`.
fn reply(a: Allocator, source: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "結論です。\n\n{s}\n\n以上です。", .{try lineOf(a, source)});
}

fn assistant(a: Allocator, said: []const u8) !p.TranscriptEntry {
    const blocks = try a.alloc(p.TranscriptBlock, 1);
    blocks[0] = .{ .text = .{ .text = said } };
    return .{ .blocks = blocks, .role = .assistant, .uuid = "u" };
}

const Pair = struct { source: []const u8, words: []const u8 };

fn cardsOf(a: Allocator, e: p.TranscriptEntry) ![]const Pair {
    var out: std.ArrayList(Pair) = .empty;
    for (e.blocks) |b| if (b == .text) {
        for (b.text.cards orelse &.{}) |c| try out.append(a, .{ .source = c.source, .words = c.words });
        break;
    };
    return out.items;
}

fn attached(a: Allocator, c: *const Cards, said: []const u8) ![]const Pair {
    const entries = try a.alloc(p.TranscriptEntry, 1);
    entries[0] = try assistant(a, said);
    try c.attach(a, entries);
    return cardsOf(a, entries[0]);
}

fn has(hay: []const u8, needle: []const u8) bool {
    return std.mem.find(u8, hay, needle) != null;
}

fn expectHas(hay: []const u8, needle: []const u8) !void {
    if (!has(hay, needle)) {
        std.debug.print("missing: {s}\nin: {s}\n", .{ needle, hay[0..@min(hay.len, 2000)] });
        return error.Missing;
    }
}

fn lineWith(text: []const u8, parts: []const []const u8) ?[]const u8 {
    var it = std.mem.splitScalar(u8, text, '\n');
    while (it.next()) |l| {
        const all = for (parts) |x| {
            if (!has(l, x)) break false;
        } else true;
        if (all) return l;
    }
    return null;
}

fn lineStarting(text: []const u8, start: []const u8) ?[]const u8 {
    var it = std.mem.splitScalar(u8, text, '\n');
    while (it.next()) |l| if (std.mem.startsWith(u8, l, start)) return l;
    return null;
}

fn passes(a: Allocator, source: []const u8) !check_of.Passed {
    switch (try check_of.check(a, source)) {
        .passed => |x| return x,
        .wrong => |w| {
            for (w) |d| std.debug.print("{s}\n", .{try d.report(a)});
            std.debug.print("{s}\n", .{source});
            return error.DidNotPass;
        },
    }
}

fn wrongOf(a: Allocator, source: []const u8) ![]const g.Diagnostic {
    switch (try check_of.check(a, source)) {
        .passed => {
            std.debug.print("passed: {s}\n", .{source});
            return error.Passed;
        },
        .wrong => |w| return w,
    }
}

fn programOf(a: Allocator, source: []const u8) !g.Program {
    return (try g.check(a, source)).program orelse error.NoProgram;
}

fn treeOf(a: Allocator, source: []const u8) !g.Tree {
    const program = try programOf(a, source);
    var state = try program.start(a);
    const now: g.Now = .{};
    return switch (try program.run(a, &state, &now)) {
        .ok => |t| t,
        .stopped => error.Stopped,
    };
}

// ---- g2_guide ----

test "the guide has every part, attribute, function and limit of G2RUSL and its examples pass" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const guide = try guide_of.guide(a);
    const common = lineStartingAll(a, guide, "- 共通の属性：");
    for (g.catalog.PARTS) |*part| {
        const line = lineStarting(guide, try std.fmt.allocPrint(a, "- <{s}> ", .{part.name})) orelse return error.NoPart;
        var it = part.attributes();
        while (it.next()) |x| {
            const plain = try std.fmt.allocPrint(a, "{s}: ", .{x.name});
            const required = try std.fmt.allocPrint(a, "{s}*: ", .{x.name});
            var shared = false;
            for (try common) |l| if (has(l, plain)) {
                shared = true;
            };
            try testing.expect(has(line, plain) or has(line, required) or shared);
        }
    }
    for (g.catalog.Function.NAMES) |f| try expectHas(guide, try std.fmt.allocPrint(a, "{s}(", .{f}));
    for (g.catalog.GITHUB) |f| try expectHas(guide, try std.fmt.allocPrint(a, "{s}（", .{f.name}));
    for (g.catalog.SESSION) |f| try expectHas(guide, try std.fmt.allocPrint(a, "{s}（", .{f.name}));
    for ([_]usize{ g.limits.SOURCE / 1024, g.limits.NODES, g.limits.SENDS, g.limits.NOTES }) |n| {
        try expectHas(guide, try std.fmt.allocPrint(a, "{d}", .{n}));
    }
    // The figures' shapes are visual_guide's.
    for (g.catalog.PARTS) |*part| if (part.group == .figure) {
        const e = try guide_of.figureOf(a, part.name) orelse return error.NoFigure;
        try expectHas(guide, e.shape);
    };
    for (guide_of.EXAMPLES) |example| {
        try expectHas(guide, @import("screen.zig").trimEndWhite(example));
        _ = try passes(a, example);
    }
}

fn lineStartingAll(a: Allocator, text: []const u8, start: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, text, '\n');
    while (it.next()) |l| if (std.mem.startsWith(u8, l, start)) try out.append(a, l);
    return out.items;
}

test "the guide says what cannot be sent, how far a range goes and what a checklist keeps" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const guide = try guide_of.guide(a);
    try testing.expect(lineWith(guide, &.{ "Send", "「!」か「/」で始まる文は送れない", "/clear", "/home/" }) != null);
    try testing.expect(lineWith(guide, &.{ "Send", "「@」で始まる言葉", "@src/main.rs" }) != null);
    const cases = [_]struct { []const u8, bool }{
        .{ "!ls", true },
        .{ "/clear", true },
        .{ "/home/me/a.txt を読む", false },
        .{ "案は @src/main.rs", true },
        .{ "案は src/main.rs", false },
    };
    for (cases) |c| try testing.expectEqual(c[1], g.refusedSend(c[0]) != null);
    try testing.expect(lineWith(guide, &.{ "Slider", "Step", "9,007,199,254,740,991" }) != null);
    try testing.expectEqual(@as(f64, 9_007_199_254_740_991.0), g.limits.RANGE);
    try testing.expect(lineWith(guide, &.{ "Checklist", "消えた項目だけ" }) != null);
    const sizes = lineStarting(guide, "文 ") orelse return error.NoSizes;
    try expectHas(sizes, try std.fmt.allocPrint(a, "くり返しと、1 つの部品の選択肢と、Plot の線はそれぞれ {d}", .{g.limits.ITEMS}));
    try expectHas(sizes, try std.fmt.allocPrint(a, "関数の引数 {d} 個", .{g.limits.PARAMETERS}));
    try expectHas(sizes, try std.fmt.allocPrint(a, "絵と立体の高さは幅の {d} 倍", .{g.limits.TALL}));
    const inners = [_]struct { []const u8, []const u8 }{
        .{ "<Select bind={n} label=\"番号\">@</Select>", "<Option value={i} />" },
        .{ "<Plot label=\"線\">@</Plot>", "<Series points={[{ x: 1, y: 2 }]} />" },
    };
    for (inners) |case| {
        const inner, const more = case;
        var got: [2]usize = undefined;
        for ([_]usize{ 1, 2 }, 0..) |second, k| {
            // Two repetitions, neither of them too long by itself.
            const first_count = g.limits.ITEMS - 1;
            const both = try std.fmt.allocPrint(
                a,
                "<Each of={{range(0, {d})}} as=\"i\">{s}</Each><Each of={{range({d}, {d})}} as=\"i\">{s}</Each>",
                .{ first_count, more, first_count, first_count + second, more },
            );
            const filled = try std.mem.replaceOwned(u8, a, inner, "@", both);
            const source = try std.fmt.allocPrint(a, "state n = 0\n<Card title=\"t\">{s}<Text>{{n}}</Text></Card>", .{filled});
            const tree = try treeOf(a, source);
            var omitted: ?usize = null;
            for (tree.nodes) |node| switch (node.part) {
                .select => |x| {
                    omitted = x.omitted;
                    break;
                },
                .plot => |x| {
                    omitted = x.omitted;
                    break;
                },
                else => {},
            };
            got[k] = omitted orelse return error.NoOmitted;
        }
        try testing.expectEqual([2]usize{ 0, 1 }, got);
    }
}

/// `inner` in the part `name`, that part where it may be. What else the parts need is left out.
fn inside(a: Allocator, name: []const u8, inner: []const u8) Allocator.Error![]const u8 {
    const own = try std.fmt.allocPrint(a, "<{s}>{s}</{s}>", .{ name, inner, name });
    return switch (g.catalog.find(name).?.within) {
        .root => own,
        .canvas => inside(a, "Canvas", own),
        .scene => inside(a, "Scene", own),
        .only => |of| inside(a, of[0], own),
        else => inside(a, "Card", own),
    };
}

test "the guide says where a repetition and a condition may be as the check has it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const guide = try guide_of.guide(a);
    var holders: std.ArrayList([]const u8) = .empty;
    for (g.catalog.PARTS) |*part| {
        if (part.within != .anywhere and part.holds != .nothing and part.holds != .words) try holders.append(a, part.name);
    }
    try testing.expect(holders.items.len > 10);
    for ([_][2][]const u8{ .{ "Each", "<Each of={[1]} as=\"p\" />" }, .{ "If", "<If test={true} />" } }) |case| {
        const name, const tag = case;
        const line = lineStarting(guide, try std.fmt.allocPrint(a, "- <{s}> を置ける所：", .{name})) orelse return error.NoLine;
        var except: std.ArrayList([]const u8) = .empty;
        if (std.mem.find(u8, line, "（")) |open| {
            const rest = line[open + "（".len ..];
            if (std.mem.find(u8, rest, " の中には置けない")) |end| {
                var it = std.mem.splitSequence(u8, rest[0..end], "・");
                while (it.next()) |x| try except.append(a, x);
            }
        }
        for (holders.items) |holder| {
            const refused = try std.fmt.allocPrint(a, "<{s}> の中に <{s}> は置けません", .{ holder, name });
            const found = (try g.check(a, try inside(a, holder, tag))).diagnostics;
            var told = false;
            for (found) |d| if (has(d.message, refused)) {
                told = true;
            };
            var excepted = false;
            for (except.items) |x| if (std.mem.eql(u8, x, holder)) {
                excepted = true;
            };
            try testing.expectEqual(excepted, told);
        }
    }
}

test "what the guide writes in its sentences passes as it is" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const With = struct { []const u8, []const u8 };
    const Case = struct { []const u8, []const With, []const u8 };
    const cases = [_]Case{
        .{ "<Text>合わせて {count(slow)} 本です。</Text>", &.{}, "data slow = [1, 2]\n<Card title=\"t\">@</Card>" },
        .{ "<Each of={並び} as=\"p\">…</Each>", &.{ .{ "並び", "[1, 2]" }, .{ "…", "<Text>{p_index} {p}</Text>" } }, "<Card title=\"t\">@</Card>" },
        .{ "<If test={条件}>…</If>", &.{ .{ "条件", "n > 1" }, .{ "…", "<Text>多い</Text>" } }, "data n = 2\n<Card title=\"t\">@</Card>" },
        .{ "`文 ${式}`", &.{.{ "式", "n" }}, "data n = 2\n<Card title=\"t\"><Text>{@}</Text></Card>" },
        .{ ".filter(x => 条件)", &.{.{ "条件", "x > 1" }}, "data all = [1, 2]\n<Card title=\"t\"><Text>{count(all@)}</Text></Card>" },
        .{ ".map((x, i) => 値)", &.{.{ "値", "x + i" }}, "data all = [1, 2]\n<Card title=\"t\"><Text>{sum(all@)}</Text></Card>" },
        .{ "let gear = (x, n) => <Group x={x}>…</Group>", &.{.{ "…", "<Label x={0} y={20}>{n}</Label>" }}, "@\n<Card title=\"t\"><Canvas width={400} height={100} label=\"l\">{gear(100, 12)}</Canvas></Card>" },
        .{ "{gear(100, 12)}", &.{}, "let gear = (x, n) => <Label x={x} y={20}>{n}</Label>\n<Card title=\"t\"><Canvas width={400} height={100} label=\"l\">@</Canvas></Card>" },
        .{ "range(0, 回数).scan(初めの値, (前, i) => 次の値)", &.{ .{ "回数", "3" }, .{ "初めの値", "1" }, .{ "前", "p" }, .{ "次の値", "p * 2 + i" } }, "<Card title=\"t\"><Text>{sum(@)}</Text></Card>" },
        .{ "live t = clock(moving ? 1 : 0)", &.{}, "state moving = false\n@\n<Card title=\"t\"><Play bind={moving} label=\"動かす\" /><Canvas width={400} height={100} label=\"l\"><Circle x={100 + t} y={50} r={10} /></Canvas></Card>" },
        .{ "<Each of={groups} as=\"g\"><Checklist bind={picks} label={g.name}>…</Checklist></Each>", &.{.{ "…", "<Each of={g.items} as=\"x\"><Option value={x} /></Each>" }}, "data groups = [{ name: \"画面\", items: [\"a\", \"b\"] }, { name: \"API\", items: [\"c\", \"d\"] }]\nstate picks = []\n<Card title=\"t\">@<Send text={`直すもの：${join(picks)}`}>送る</Send></Card>" },
        .{ "stats={[ … ]}", &.{.{ "…", "{ label: \"件\", value: 3 }" }}, "<Card title=\"t\" source=\"見本\"><StatCard @ /></Card>" },
        .{ "<Text style=\"small\">", &.{}, "<Card title=\"t\">@合計 = 1 + 2</Text></Card>" },
        .{ "state port = \"8080\"", &.{}, "@\n<Card title=\"t\"><Field bind={port} label=\"ポート\" kind=\"text\" /><Send text={`ポートは ${port}`}>送る</Send></Card>" },
        .{ "<Field bind={port} label=\"ポート\" kind=\"text\" />", &.{}, "state port = \"8080\"\n<Card title=\"t\">@<Send text={`ポートは ${port}`}>送る</Send></Card>" },
    };
    const guide = try guide_of.guide(a);
    for (cases) |case| {
        const written, const with, const around = case;
        try expectHas(guide, written);
        var snippet: []const u8 = written;
        for (with) |w| snippet = try std.mem.replaceOwned(u8, a, snippet, w[0], w[1]);
        _ = try passes(a, try std.mem.replaceOwned(u8, a, around, "@", snippet));
    }
}

test "what the guide says cannot be written is an error" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const TWO = "<Option value=\"a\" /><Option value=\"b\" />";
    const S = struct {
        fn choice(al: Allocator, options: []const u8, after: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "state n = \"\"\n<Card title=\"t\"><Choice bind={{n}} label=\"案\">{s}</Choice>{s}</Card>", .{ options, after });
        }
        fn card(al: Allocator, inner: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "<Card title=\"t\">{s}</Card>", .{inner});
        }
        fn bound(al: Allocator, first: []const u8, input: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "state n = {s}\n<Card title=\"t\">{s}<Send text={{`値は ${{n}}`}}>送る</Send></Card>", .{ first, input });
        }
    };
    const slider = "<Slider bind={n} label=\"量\" min={0} max={9} />";
    const step = "<Step bind={n} label=\"番号\" min={0} max={9} />";
    const select = try std.fmt.allocPrint(a, "<Select bind={{n}} label=\"案\">{s}</Select>", .{TWO});
    var names: std.ArrayList([]const u8) = .empty;
    var ones: std.ArrayList([]const u8) = .empty;
    for (0..g.limits.PARAMETERS + 1) |i| {
        try names.append(a, try std.fmt.allocPrint(a, "p{d}", .{i}));
        try ones.append(a, "1");
    }
    const Case = struct { []const u8, []const u8, []const u8 };
    const cases = [_]Case{
        .{ "Choice は 2〜5 個", try S.choice(a, "<Option value=\"a\" />", "<Send text={n}>送る</Send>"), "D03" },
        .{ "描いたあとの数", try S.choice(a, "<Each of={range(0, 6)} as=\"i\"><Option value={`案 ${i}`} /></Each>", "<Send text={n}>送る</Send>"), "D03" },
        .{ "つなぐ state には値が要る", try S.bound(a, "null", select), "T10" },
        .{ "初めの値は、選択肢か範囲の中にする", try S.bound(a, "\"c\"", select), "D03" },
        .{ "初めの値は、選択肢か範囲の中にする", try S.bound(a, "20", slider), "D02" },
        .{ "同じ state につなげる入力は 1 つ", try S.bound(a, "1", slider ++ step), "T10" },
        .{ "同じ state につなげる入力は 1 つ", try S.bound(a, "1", "<Each of={[1, 2]} as=\"i\">" ++ slider ++ "</Each>"), "T10" },
        .{ "関数の引数", try std.fmt.allocPrint(a, "let f = ({s}) => p0\n<Card title=\"t\"><Text>{{f({s})}}</Text></Card>", .{ try std.mem.join(a, ", ", names.items), try std.mem.join(a, ", ", ones.items) }), "D09" },
        .{ "絵と立体の高さ", try S.card(a, "<Canvas width={100} height={501} label=\"絵\"><Circle x={9} y={9} r={9} /></Canvas>"), "D02" },
        .{ "「@」で始まる言葉", try S.card(a, "<Send text=\"案は @src/main.rs\">送る</Send>"), "D21" },
        .{ "主の Send は 1 つ", try S.card(a, "<Send text=\"はい\">はい</Send><Send text=\"いいえ\">いいえ</Send>"), "D04" },
        .{ "引いて送る形になる。1 枚に 1 つ", try S.card(a, "<Send text=\"はい\" starts>はい</Send><Send text=\"いいえ\" style=\"secondary\" starts>いいえ</Send>"), "D04" },
        .{ "どちらも無いと誤りになる", try S.choice(a, TWO, ""), "D10" },
        .{ "Link は https だけ", try S.card(a, "<Link href=\"http://a.b\">x</Link>"), "D05" },
        .{ "Sound の bind は false から始まる state", "state p = true\n<Card title=\"t\"><Sound bind={p} label=\"音\"><Note pitch=\"C4\" length={1} /></Sound></Card>", "D17" },
        .{ "className は書けない", try S.card(a, "<Text className=\"a\">x</Text>"), "T09" },
        .{ "イベント（onClick など）", try S.card(a, "<Text onClick=\"a\">x</Text>"), "T09" },
        .{ "「!」か「/」で始まる文は送れない", try S.card(a, "<Send text=\"!ls\">送る</Send>"), "D21" },
        .{ "「!」か「/」で始まる文は送れない", try S.card(a, "<Send text=\"/clear\">送る</Send>"), "D21" },
    };
    const guide = try guide_of.guide(a);
    for (cases) |case| {
        const said, const source, const code = case;
        try expectHas(guide, said);
        const found = try wrongOf(a, source);
        var got = false;
        for (found) |d| if (d.level == .@"error" and std.mem.eql(u8, d.code, code)) {
            got = true;
        };
        if (!got) {
            std.debug.print("{s}: no {s}\n", .{ source, code });
            return error.NoCode;
        }
    }
}

test "the guide says how a number is written in a text and what keeps its digits" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const guide = try guide_of.guide(a);
    const source = "state port = \"8080\"\ndata many = 1234567\ndata fine = 3.14159\n<Card title=\"t\"><Field bind={port} label=\"ポート\" kind=\"text\" /><Send text={`${many}・${fine}・${port}`}>送る</Send></Card>";
    const tree = try treeOf(a, source);
    var sent: std.ArrayList([]const u8) = .empty;
    for (tree.nodes) |node| if (node.part == .send) try sent.append(a, node.part.send.text);
    try testing.expectEqual(@as(usize, 1), sent.items.len);
    try testing.expectEqualStrings("1,234,567・3.14・8080", sent.items[0]);
    const line = lineWith(guide, &.{ "桁区切り", "Send" }) orelse return error.NoLine;
    for ([_][]const u8{ "1234567 は 1,234,567", "3.14159 は 3.14", "ID", "ポート番号", "文字列の state" }) |said| try expectHas(line, said);
}

test "the rule says when and in what order and leaves the language to the guide" {
    for ([_][]const u8{ mcp.G2_GUIDE, mcp.G2_CHECK, "[g2:", "ToolSearch", "1 枚だけ" }) |said| try expectHas(mcp.G2_RULE_TEXT, said);
    try testing.expect(try std.unicode.utf8CountCodepoints(mcp.G2_RULE_TEXT) < 700);
    try testing.expect(!has(mcp.G2_RULE_TEXT, "<Card"));
}

// ---- g2_check ----

test "every right text of G2RUSL gets its ticket and its words" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try std.Io.Dir.cwd().openDir(testing.io, "../g2rusl/fixtures/good", .{ .iterate = true });
    defer dir.close(testing.io);
    var it = dir.iterate();
    var n: usize = 0;
    while (try it.next(testing.io)) |entry| {
        if (!std.mem.endsWith(u8, entry.name, ".g2")) continue;
        const source = try fixture(a, try std.fmt.allocPrint(a, "good/{s}", .{entry.name}));
        const got = try check_of.answer(a, source);
        try testing.expect(got.told.get("ok").?.bool);
        const t = g.ticket(source);
        const ticket = got.told.get("ticket").?.string;
        try testing.expectEqualStrings(&t, ticket);
        try expectHas(got.text, try lineOf(a, source));
        const words = got.told.get("words").?.string;
        try testing.expect(@import("screen.zig").trimWhite(words).len != 0 and try std.unicode.utf8CountCodepoints(words) <= check_of.MAX_WORDS + 20);
        try expectHas(got.text, words);
        n += 1;
    }
    try testing.expect(n >= 10);
}

test "a wrong text gets the line and column of what is wrong, how to put it right and no ticket" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const bad = try json.parse(a, try fixture(a, "bad.json"));
    var n: usize = 0;
    for (bad.array.items) |case| {
        const source = case.get("source").?.string;
        var errors: std.ArrayList(g.Diagnostic) = .empty;
        for ((try g.check(a, source)).diagnostics) |d| if (d.level == .@"error") try errors.append(a, d);
        if (errors.items.len == 0) continue;
        n += 1;
        const got = try check_of.answer(a, source);
        try testing.expect(!got.told.get("ok").?.bool);
        try testing.expect(got.told.get("ticket") == null and !has(got.text, "[g2:"));
        for (errors.items) |d| {
            try expectHas(got.text, try d.report(a));
            try expectHas(got.text, try std.fmt.allocPrint(a, "{d}:{d}", .{ d.line, d.column }));
            try expectHas(got.text, d.hint);
        }
        try testing.expectEqual(@as(i64, errors.items[0].line), got.told.get("diagnostics").?.array.items[0].get("line").?.int);
    }
    try testing.expect(n >= 50);
}

// 4rtofl/Gasho.Epic#1460: what is sent goes to a session as the person's input, which runs one with "!" in the shell,
// and one with "/" as a command of the agent's.
test "a text that sends a command is told and gets no ticket" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "\"!ls\"", "{\"!\" + \"ls\"}", "\"/clear\"", "\"/model opus\"", "\"案は @src/main.rs\"" }) |sent| {
        const got = try check_of.answer(a, try std.fmt.allocPrint(a, "<Card title=\"t\">\n  <Send text={s}>送る</Send>\n</Card>\n", .{sent}));
        try testing.expect(!got.told.get("ok").?.bool);
        const first = got.told.get("diagnostics").?.array.items[0];
        try testing.expectEqualStrings("D21", first.get("code").?.string);
        try testing.expectEqual(@as(i64, 2), first.get("line").?.int);
        try testing.expect(!has(got.text, "[g2:"));
    }
    // A path is no command.
    const got = try check_of.answer(a, "<Card title=\"t\"><Send text=\"/home/me/a.txt の中身は？\">聞く</Send></Card>");
    try testing.expect(got.told.get("ok").?.bool);
}

test "a text that cannot be read to its end is told as an error and soon" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const start = std.Io.Clock.awake.now(testing.io);
    for ([_]usize{ 25, 39, 1000 }) |times| {
        var source: std.ArrayList(u8) = .empty;
        for (0..times) |_| try source.appendSlice(a, "<A x={/*}*/()=>");
        try source.appendSlice(a, "<A>");
        const got = try check_of.answer(a, source.items);
        try testing.expect(!got.told.get("ok").?.bool);
        try testing.expect(got.told.get("ticket") == null and !has(got.text, "[g2:"));
        try testing.expectEqualStrings("error", got.told.get("diagnostics").?.array.items[0].get("level").?.string);
    }
    // Each `{ }` is wrong at its end, and is gone over to there: more than is read (limits.READING).
    const long = try a.alloc(u8, 30_000);
    @memset(long, 'a');
    var nested: []const u8 = try std.fmt.allocPrint(a, "<Text>{s}</Text>", .{long});
    for (0..35) |_| nested = try std.fmt.allocPrint(a, "<A x={{()=>{s} b}}/>", .{nested});
    const got = try check_of.answer(a, try std.fmt.allocPrint(a, "<Card title=\"t\">{s}</Card>", .{nested}));
    try testing.expect(!got.told.get("ok").?.bool);
    var d09 = false;
    for (got.told.get("diagnostics").?.array.items) |d| if (std.mem.eql(u8, d.get("code").?.string, "D09")) {
        d09 = true;
    };
    try testing.expect(d09);
    try testing.expect(start.durationTo(std.Io.Clock.awake.now(testing.io)).toSeconds() < 60);
}

/// Four numbers with a source: enough for a figure without a warning.
const BARS = "[{ label: \"月\", n: 1 }, { label: \"火\", n: 2 }, { label: \"水\", n: 3 }, { label: \"木\", n: 4 }]";

fn lineAndColumn(source: []const u8, at: usize) struct { u32, u32 } {
    const line = 1 + std.mem.countScalar(u8, source[0..at], '\n');
    const from = if (std.mem.findScalarLast(u8, source[0..at], '\n')) |i| i + 1 else 0;
    const column = 1 + (std.unicode.utf8CountCodepoints(source[from..at]) catch 0);
    return .{ @intCast(line), @intCast(column) };
}

fn errorsOf(a: Allocator, found: []const g.Diagnostic) ![]const g.Diagnostic {
    var out: std.ArrayList(g.Diagnostic) = .empty;
    for (found) |d| if (d.level == .@"error") try out.append(a, d);
    return out.items;
}

test "what is wrong in a figure is told at its tag and attribute in the text" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const good = "<BarChart title=\"上\" series={[{ key: \"n\", label: \"件\" }]} data={" ++ BARS ++ "} />";
    const twice = "<BarChart title=\"下\" series={[{ key: \"n\", label: \"件\" }, { key: \"n\", label: \"本\" }]} data={" ++ BARS ++ "} />";
    const source = "<Card title=\"件数\" source=\"見本の数\">\n  " ++ good ++ "\n  " ++ twice ++ "\n</Card>\n";
    const wrong = try errorsOf(a, try wrongOf(a, source));
    try testing.expectEqual(@as(usize, 1), wrong.len);
    const column: u32 = @intCast(3 + (try std.unicode.utf8CountCodepoints(twice[0..std.mem.findScalar(u8, twice, 's').?])));
    try testing.expectEqualStrings("F01", wrong[0].code);
    try testing.expectEqual(@as(u32, 3), wrong[0].line);
    try testing.expectEqual(column, wrong[0].column);
    try expectHas(wrong[0].message, "series[1].key");
    try expectHas(wrong[0].hint, "\"series\"");
    const got = try check_of.answer(a, source);
    try testing.expect(!got.told.get("ok").?.bool);
    try expectHas(got.text, try std.fmt.allocPrint(a, "3:{d}", .{column}));

    // The card says the title and the source: a figure without its own is not warned of. A warning keeps the ticket.
    const untitled = try std.mem.replaceOwned(u8, a, good, "title=\"上\" ", "");
    const bare = try std.fmt.allocPrint(a, "<Card title=\"件数\" source=\"見本の数\">\n  {s}\n</Card>\n", .{untitled});
    try testing.expectEqual(@as(usize, 0), (try passes(a, bare)).found.len);
    // A figure alone has no card to say what it is.
    const alone = try std.mem.replaceOwned(u8, a, untitled, "<BarChart ", "<BarChart source=\"見本の数\" ");
    const alone_found = (try passes(a, alone)).found;
    try testing.expectEqual(@as(usize, 1), alone_found.len);
    try testing.expectEqualStrings("F02", alone_found[0].code);
    const negative = try std.mem.replaceOwned(u8, a, bare, "n: 4 }", "n: 4 }, { label: \"金\", n: 0 - 4 }");
    const negative_found = (try passes(a, negative)).found;
    try testing.expectEqual(@as(usize, 1), negative_found.len);
    try testing.expectEqualStrings("F02", negative_found[0].code);
}

// Comments, and strings in either quote, are gone over on the way to the attribute.
test "what is wrong in a figure is told at its attribute past comments and strings" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{
        "title={/* } \" */ \"下\"}",
        "title={// }\n    \"下\"}",
        "title='a > b'",
        "/* > series */ title=\"下\"",
        "title=\"下\" // > series\n   ",
    }) |before| {
        const source = try std.fmt.allocPrint(a, "<Card title=\"件数\" source=\"見本の数\">\n  <BarChart {s} series={{[{{ key: \"n\", label: \"件\" }}, {{ key: \"n\", label: \"本\" }}]}} data={{{s}}} />\n</Card>\n", .{ before, BARS });
        const at = std.mem.find(u8, source, "series={").?;
        const line, const column = lineAndColumn(source, at);
        const found = try wrongOf(a, source);
        try testing.expectEqual(@as(usize, 1), found.len);
        try testing.expectEqualStrings("F01", found[0].code);
        try testing.expectEqual(line, found[0].line);
        try testing.expectEqual(column, found[0].column);
    }
}

// A figure that is not there at first is checked as well, and what is wrong is told where that figure is written, not
// at another of the same name nor at one in a string.
test "what is wrong in a figure that shows later is told at that figure" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const good = "<BarChart title=\"上\" series={[{ key: \"n\", label: \"件\" }, { key: \"m\", label: \"本\" }]} data={rows} />";
    const wrong = "<BarChart title=\"下\" series={[{ key: \"n\", label: \"件\" }, { key: \"n\", label: \"本\" }]} data={rows} />";
    const rows = "data rows = [{ label: \"月\", n: 1, m: 1 }, { label: \"火\", n: 2, m: 2 }, { label: \"水\", n: 3, m: 3 }]";
    const cases = [_][2][]const u8{
        .{ "", good ++ "\n  " ++ wrong },
        .{ "", "<If test={false}>" ++ good ++ "</If>\n  " ++ wrong },
        .{ "", "<Text>{\"<BarChart />\"}</Text>\n  " ++ wrong },
        .{ "state on = false\n", "<Checkbox bind={on} label=\"出す\" />\n  " ++ good ++ "\n  <If test={on}>" ++ wrong ++ "</If>" },
        .{ "state kind = \"a\"\n", "<Segment bind={kind} label=\"種類\"><Option value=\"a\" /><Option value=\"b\" /></Segment>\n  <If test={kind == \"a\"}>" ++ good ++ "</If>\n  <If test={kind == \"b\"}>" ++ wrong ++ "</If>" },
    };
    for (cases) |case| {
        const source = try std.fmt.allocPrint(a, "{s}\n{s}<Card title=\"件数\" source=\"見本の数\">\n  {s}\n</Card>\n", .{ rows, case[0], case[1] });
        const at = std.mem.find(u8, source, wrong).? + std.mem.find(u8, wrong, "series={").?;
        const line, const column = lineAndColumn(source, at);
        const errors = try errorsOf(a, try wrongOf(a, source));
        try testing.expectEqual(@as(usize, 1), errors.len);
        try testing.expectEqualStrings("F01", errors[0].code);
        try testing.expectEqual(line, errors[0].line);
        try testing.expectEqual(column, errors[0].column);
    }
}

// What is told of the figures is cut, but never what is wrong for what could be better: a text with a wrong figure gets
// no ticket, however many warnings come before it. What is the same at many values is told once.
test "what is wrong in a figure is told before the warnings and once" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const chart = "<BarChart title=\"件\" series={[{ key: \"n\", label: \"件\" }, { key: \"n\", label: \"本\" }]} data={rows} />";
    const warned = "<BarChart title=\"負\" series={[{ key: \"n\", label: \"件\" }]} data={minus} />";
    const S = struct {
        fn of(al: Allocator, inner: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "data rows = [{{ label: \"月\", n: 1, m: 1 }}, {{ label: \"火\", n: 2, m: 2 }}, {{ label: \"水\", n: 3, m: 3 }}]\ndata minus = [{{ label: \"月\", n: 0 - 1 }}, {{ label: \"火\", n: 2 }}, {{ label: \"水\", n: 3 }}]\nstate n = 1\n<Card title=\"件数\" source=\"見本の数\">\n<Step bind={{n}} label=\"番号\" min={{1}} max={{9}} /><Text>{{n}}</Text>\n{s}\n</Card>\n", .{inner});
        }
    };
    var many: std.ArrayList(u8) = .empty;
    for (0..30) |_| try many.print(a, "{s}\n", .{warned});
    _ = try passes(a, try S.of(a, many.items));
    const with_wrong = try S.of(a, try std.mem.concat(a, u8, &.{ many.items, chart }));
    try testing.expectEqual(@as(usize, 1), (try errorsOf(a, try wrongOf(a, with_wrong))).len);
    // Another figure at each step, wrong in the same way at the same place.
    const moving = try std.mem.replaceOwned(u8, a, chart, "data={rows}", "data={rows.map(r => ({ label: r.label, n: r.n * n }))}");
    try testing.expectEqual(@as(usize, 1), (try errorsOf(a, try wrongOf(a, try S.of(a, moving)))).len);
}

// A figure of what is live is looked at with it, when it shows later as well.
test "a figure of what is live that shows later is looked at as it will be" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const S = struct {
        fn source(al: Allocator, second: []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, "live pr = github(\"4rtofl/Gasho.Daemon#421\")\nstate on = false\n<Card title=\"変更\" source=\"GitHub\">\n  <Checkbox bind={{on}} label=\"出す\" />\n  <If test={{on}}><BarChart title=\"行\" series={{[{{ key: \"n\", label: \"行\" }}, {{ key: \"{s}\", label: \"前\" }}]}} data={{[{{ label: \"足した\", n: pr.additions, m: 1 }}, {{ label: \"消した\", n: pr.deletions, m: 1 }}, {{ label: \"ファイル\", n: pr.changedFiles, m: 1 }}]}} /></If>\n</Card>\n", .{second});
        }
    };
    const good = try passes(a, try S.source(a, "m"));
    for (good.found) |d| try testing.expect(!std.mem.startsWith(u8, d.code, "F"));
    const errors = try errorsOf(a, try wrongOf(a, try S.source(a, "n")));
    try testing.expectEqual(@as(usize, 1), errors.len);
    try testing.expectEqualStrings("F01", errors[0].code);
    try testing.expectEqual(@as(u32, 5), errors[0].line);
}

// ---- the cards of a reply ----

test "a ticket is read from a line of its own, out of code" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const said = "前\n\n  [g2:abc123]  \n[g2:abc123]\n文の中の [g2:zzzzz1] は数えない\n```\n[g2:zzzzz2]\n```\n~~~~md\n```\n[g2:zzzzz3]\n~~~~\n[g2:ABC123]\n[g2:abc12]\n[g2:0a0a0a]";
    const tickets = cards_of_mod.tickets;
    const got = try tickets(a, said);
    try testing.expectEqual(@as(usize, 2), got.len);
    try testing.expectEqualStrings("abc123", got[0]);
    try testing.expectEqualStrings("0a0a0a", got[1]);
    try testing.expectEqual(@as(usize, 0), (try tickets(a, "札はありません")).len);
    // Code closed in its own line opens nothing; a fence of tildes may have a backtick after it.
    try testing.expectEqualStrings("abc123", (try tickets(a, "```foo``` を使います\n[g2:abc123]"))[0]);
    const after = try tickets(a, "```rust\n[g2:abc123]\n```\n[g2:0a0a0a]");
    try testing.expectEqual(@as(usize, 1), after.len);
    try testing.expectEqualStrings("0a0a0a", after[0]);
    try testing.expectEqual(@as(usize, 0), (try tickets(a, "~~~ `md`\n[g2:abc123]\n~~~")).len);
}

fn called(c: *Cards, a: Allocator, id: []const u8, source: []const u8) !void {
    var input = json.empty_object;
    try json.put(a, &input, "source", .{ .string = source });
    try c.called(testing.allocator, id, input);
}

// `str::trim`: U+0085 is a space (a line of a ticket may end with it), U+FEFF is not.
test "a line of a ticket is trimmed as a text of Rust is" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const tickets = cards_of_mod.tickets;
    const got = try tickets(a, "\u{85}[g2:abc123]\u{85}");
    try testing.expectEqual(@as(usize, 1), got.len);
    try testing.expectEqualStrings("abc123", got[0]);
    try testing.expectEqual(@as(usize, 0), (try tickets(a, "\u{feff}[g2:abc123]")).len);
}

test "a reply gets the whole text its session passed and nothing for another ticket" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const bike = try fixture(a, "good/bike.g2");
    const choose = try fixture(a, "good/choose.g2");
    var own: Cards = .{};
    defer own.deinit(testing.allocator);
    try called(&own, a, "c1", bike);
    // Not before the check has ended.
    try testing.expectEqual(@as(usize, 0), (try attached(a, &own, try reply(a, bike))).len);
    try own.answered(testing.allocator, "c1", false);
    const got = try attached(a, &own, try reply(a, bike));
    try testing.expect(try std.unicode.utf8CountCodepoints(bike) > 2000);
    try testing.expectEqual(@as(usize, 1), got.len);
    try testing.expectEqualStrings(bike, got[0].source);
    try testing.expectEqualStrings((try passes(a, bike)).words, got[0].words);

    // Another session's ticket, and one of no text.
    try testing.expectEqual(@as(usize, 0), (try attached(a, &own, try reply(a, choose))).len);
    var other: Cards = .{};
    defer other.deinit(testing.allocator);
    try testing.expectEqual(@as(usize, 0), (try attached(a, &other, try reply(a, bike))).len);
    try testing.expectEqual(@as(usize, 0), (try attached(a, &own, "[g2:zzzzzz]")).len);
    // A text that did not pass, and a call that failed.
    const wrong = "<Card title=\"t\">{none}</Card>";
    try own.add(testing.allocator, wrong);
    _ = try wrongOf(a, wrong);
    try testing.expectEqual(@as(usize, 0), (try attached(a, &own, try reply(a, wrong))).len);
    try called(&own, a, "c2", choose);
    try own.answered(testing.allocator, "c2", true);
    try testing.expectEqual(@as(usize, 0), (try attached(a, &own, try reply(a, choose))).len);
}

// The texts are looked for with the session at hand (its manager's lock is held), and checked without it: once for
// every session that places them.
test "a text is checked after it is looked for, and once for every session" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const choose = try fixture(a, "good/choose.g2");
    const source = try std.mem.replaceOwned(u8, a, choose, "この案で進める", "1 度だけ確かめる案で進める");
    var own: Cards = .{};
    defer own.deinit(testing.allocator);
    try own.add(testing.allocator, source);
    const entries = try a.alloc(p.TranscriptEntry, 1);
    entries[0] = try assistant(a, try reply(a, source));
    const placed = try own.placed(a, entries);
    try testing.expect(check_of.remembered(source) == null);
    try placed.attach(a, entries);
    const words = check_of.remembered(source).?.?;
    try testing.expectEqualStrings((try passes(a, source)).words, words);
    const got = try cardsOf(a, entries[0]);
    try testing.expectEqual(@as(usize, 1), got.len);
    try testing.expectEqualStrings(source, got[0].source);

    var fork: Cards = .{};
    defer fork.deinit(testing.allocator);
    try fork.add(testing.allocator, source);
    try testing.expectEqual(@as(usize, 1), (try attached(a, &fork, try reply(a, source))).len);
    try testing.expectEqual(words.ptr, check_of.remembered(source).?.?.ptr);
}

// A text takes a while to check the first time: what was appended after it waits for it, in the order of the places.
test "what was appended later is not sent before one whose cards are still checked" {
    const io = testing.io;
    var order: cards_of_mod.Order = .{};
    const Sent = struct {
        mutex: std.Io.Mutex = .init,
        list: [8]u8 = undefined,
        n: usize = 0,

        fn push(s: *@This(), v: u8) void {
            s.mutex.lockUncancelable(testing.io);
            defer s.mutex.unlock(testing.io);
            s.list[s.n] = v;
            s.n += 1;
        }
        fn run(s: *@This(), place: cards_of_mod.InOrder, v: u8) void {
            place.wait(testing.io);
            s.push(v);
            place.release(testing.io);
        }
        fn giveUp(place: cards_of_mod.InOrder) void {
            place.release(testing.io);
        }
    };
    var sent: Sent = .{};
    const first = order.place();
    const second = order.place();
    const given_up = order.place();
    const last = order.place();
    var later: std.Io.Group = .init;
    try later.concurrent(io, Sent.run, .{ &sent, last, 4 });
    try later.concurrent(io, Sent.run, .{ &sent, second, 2 });
    // One that sends nothing holds up nothing.
    try later.concurrent(io, Sent.giveUp, .{given_up});
    try std.Io.sleep(io, .fromMilliseconds(100), .awake);
    try testing.expectEqual(@as(usize, 0), sent.n);
    first.wait(io);
    sent.push(1);
    first.release(io);
    try later.await(io);
    try testing.expectEqualSlices(u8, &.{ 1, 2, 4 }, sent.list[0..sent.n]);
}

test "only the agent's own words get cards" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const choose = try fixture(a, "good/choose.g2");
    var own: Cards = .{};
    defer own.deinit(testing.allocator);
    try own.add(testing.allocator, choose);
    const said = try assistant(a, try reply(a, choose));
    var user = said;
    user.role = .user;
    var aside = said;
    aside.is_sidechain = true;
    var entries = [_]p.TranscriptEntry{ user, aside, said };
    try own.attach(a, &entries);
    for (entries, [_]usize{ 0, 0, 1 }) |e, n| try testing.expectEqual(n, (try cardsOf(a, e)).len);
}

test "a call may be told before its input, and the texts are kept with the session" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const choose = try fixture(a, "good/choose.g2");
    const bike = try fixture(a, "good/bike.g2");
    var own: Cards = .{};
    defer own.deinit(testing.allocator);
    try own.called(testing.allocator, "c1", null);
    try called(&own, a, "c1", choose);
    try own.called(testing.allocator, "c1", .null);
    try own.answered(testing.allocator, "c1", false);
    try called(&own, a, "c2", bike);
    var again = try Cards.fromJson(testing.allocator, try own.toJson(a));
    defer again.deinit(testing.allocator);
    try again.answered(testing.allocator, "c2", false);
    try testing.expectEqual(@as(usize, 1), (try attached(a, &again, try reply(a, choose))).len);
    try testing.expectEqual(@as(usize, 1), (try attached(a, &again, try reply(a, bike))).len);
    // The record read again gives the older ones.
    var later: Cards = .{};
    defer later.deinit(testing.allocator);
    try later.add(testing.allocator, bike);
    try later.addOlder(testing.allocator, &own);
    const both = try std.fmt.allocPrint(a, "{s}\n{s}", .{ try reply(a, bike), try reply(a, choose) });
    try testing.expectEqual(@as(usize, 2), (try attached(a, &later, both)).len);
}

test "a reply has four cards at most and a session its latest 200 texts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const choose = try fixture(a, "good/choose.g2");
    const S = struct {
        fn made(al: Allocator, base: []const u8, i: usize) ![]const u8 {
            return std.mem.replaceOwned(u8, al, base, "この案で進める", try std.fmt.allocPrint(al, "案 {d} で進める", .{i}));
        }
    };
    var own: Cards = .{};
    defer own.deinit(testing.allocator);
    for (0..201) |i| try own.add(testing.allocator, try S.made(a, choose, i));
    try testing.expectEqual(@as(usize, 0), (try attached(a, &own, try reply(a, try S.made(a, choose, 0)))).len);
    var six: std.ArrayList([]const u8) = .empty;
    for (1..7) |i| try six.append(a, try reply(a, try S.made(a, choose, i)));
    const got = try attached(a, &own, try std.mem.join(a, "\n", six.items));
    try testing.expectEqual(@as(usize, 4), got.len);
    for (got, 1..) |c, i| try testing.expectEqualStrings(try S.made(a, choose, i), c.source);
}

test "only Gasho's own check is one" {
    try testing.expect(cards_of_mod.isCheck("mcp__gasho__g2_check"));
    for ([_][]const u8{ "mcp__other__g2_check", "g2_check", "mcp__gasho__g2_guide", "mcp__gasho__g2_check2" }) |other| {
        try testing.expect(!cards_of_mod.isCheck(other));
    }
}
