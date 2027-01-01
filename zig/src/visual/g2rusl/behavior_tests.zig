// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a text does as its values change, and the rules of use that an agent is told of (g2rusl/tests/behavior.rs).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const g = @import("root.zig");
const t = @import("testing.zig");
const Value = g.Value;
const Tree = g.Tree;

const ESTIMATE = "good/estimate";
const SEQ = "good/seq";
const SUN = "good/sun";

fn fixture(a: Allocator, name: []const u8) ![]u8 {
    const fs = @import("../../base/fs.zig");
    return fs.readFile(a, testing.io, try std.fmt.allocPrint(a, "../g2rusl/fixtures/{s}.g2", .{name}));
}

fn fmt(a: Allocator, comptime f: []const u8, args: anytype) ![]const u8 {
    return std.fmt.allocPrint(a, f, args);
}

fn number(state: *const g.State, name: []const u8) ?f64 {
    return if (state.get(name)) |v| v.asNumber() else null;
}

fn text(state: *const g.State, name: []const u8) ?[]const u8 {
    return if (state.get(name)) |v| v.asText() else null;
}

fn num(n: f64) Value {
    return Value.num(n);
}

fn str(s: []const u8) Value {
    return Value.str(s);
}

const yes: Value = .{ .flag = true };
const no: Value = .{ .flag = false };

fn list(a: Allocator, values: []const []const u8) !Value {
    const out = try a.alloc(Value, values.len);
    for (values, out) |v, *o| o.* = str(v);
    return (try Value.listOf(a, out)).?;
}

fn saved(a: Allocator, state: *const g.State) ![]const u8 {
    return json.stringifyAlloc(a, try state.toJson(a));
}

fn words(a: Allocator, tree: Tree) ![]const u8 {
    return g.describe(a, tree);
}

fn endsWith(s: []const u8, end: []const u8) !void {
    if (std.mem.endsWith(u8, s, end)) return;
    std.debug.print("{s}\ndoes not end with\n{s}\n", .{ s, end });
    return error.TestExpectedEqual;
}

fn contains(s: []const u8, part: []const u8) !void {
    if (t.contains(s, part)) return;
    std.debug.print("{s}\ndoes not contain\n{s}\n", .{ s, part });
    return error.TestExpectedEqual;
}

fn expectTree(a: Allocator, x: Tree, y: Tree) !void {
    try testing.expectEqualStrings(try json.stringifyAlloc(a, try x.toJson(a)), try json.stringifyAlloc(a, try y.toJson(a)));
}

const none: []const []const u8 = &.{};

test "several errors are told at once" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = "const runs = 3\nstate plan = \"\"\n<Card title=\"x\">\n  <Buton>a</Buton>\n  <Choice bind={pln} label=\"案\"><Option value=\"a\" /><Option value=\"b\" /></Choice>\n  <Send text=\"はい\" color=\"red\">送る</Send>\n</Card>";
    const found = try t.errors(a, source);
    for ([_][]const u8{ "S06", "T08", "T10", "T09" }) |code| try testing.expect(t.has(found, code));
    const report = try (try g.check(a, source)).report(a);
    try contains(report, "誤り T10 5:17 「pln」という state がありません。");
    try contains(report, "plan のことですか");
}

test "a value reaches what is calculated and the words" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const program = try t.program(a, try fixture(a, ESTIMATE));
    var state = try program.start(a);
    const before = try t.run(a, program, &state);
    try testing.expectEqualStrings("17 時間 30 分", (try t.shown(before, "今")).text);
    try state.set("prs", num(60.0));
    try state.set("drafts", num(100.0));
    const after = try t.run(a, program, &state);
    const now = try t.shown(after, "今");
    try testing.expectEqualStrings("35 時間", now.text);
    try testing.expectEqual(@as(?f64, 126_000.0), now.number);
    // The words say what the parts do.
    const said = try words(a, after);
    for (after.nodes) |part| {
        if (part.part == .value) try contains(said, try fmt(a, "{s}：{s}", .{ part.part.value.label, part.part.value.text }));
    }
    try contains(said, "1 日の PR の実行：60 回\n");
    state.reset();
    try expectTree(a, before, try t.run(a, program, &state));
}

/// The Choice of `options`, a text of `state n`.
fn choice(a: Allocator, options: []const []const u8, rest: []const u8) ![]const u8 {
    var made: std.ArrayList(u8) = .empty;
    for (options) |o| try made.print(a, "<Option value=\"{s}\" />", .{o});
    return t.card(a, "state n = \"\"", try fmt(a, "<Choice bind={{n}} label=\"n\">{s}</Choice>{s}<Text>{{n}}</Text>", .{ made.items, rest }));
}

fn replaced(a: Allocator, s: []const u8, from: []const u8, to: []const u8) ![]const u8 {
    return std.mem.replaceOwned(u8, a, s, from, to);
}

test "a ternary that forgets the other choice is warned of" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const says = struct {
        fn f(al: Allocator, rest: []const u8) ![]const []const u8 {
            return t.warnings(al, try choice(al, &.{ "a", "b", "c" }, try fmt(al, "<Text>{{{s}}}</Text>", .{rest})));
        }
    }.f;
    try t.expectCodes(&.{"D19"}, try says(a, "n == \"a\" ? \"1\" : n == \"b\" ? \"2\" : \"3\""));
    try t.expectCodes(&.{"D19"}, try says(a, "\"a\" == n ? \"1\" : n == \"c\" ? \"2\" : \"3\""));
    // Each is asked for, and what is none of them is said.
    try t.expectCodes(none, try says(a, "n == \"a\" ? \"1\" : n == \"b\" ? \"2\" : n == \"c\" ? \"3\" : \"ほか\""));
    // Only one is told apart from the others.
    try t.expectCodes(none, try says(a, "n == \"a\" ? \"1\" : \"2\""));
    // How the chosen one looks: "その他" looks as one that is not chosen.
    const tone = "<Badge tone={n == \"a\" ? \"success\" : n == \"b\" ? \"warning\" : \"danger\"}>x</Badge>";
    try t.expectCodes(none, try t.warnings(a, try choice(a, &.{ "a", "b", "c" }, tone)));
    // A Select has no "その他".
    const select = try replaced(a, try choice(a, &.{ "a", "b" }, "<Text>{n == \"a\" ? \"1\" : \"2\"}</Text>"), "Choice", "Select");
    try t.expectCodes(none, try t.warnings(a, select));
}

test "what is written for other is the value" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const program = try t.program(a, try choice(a, &.{ "a", "b" }, ""));
    var state = try program.start(a);
    try state.setOther("n", "別の案");
    const tree = try t.run(a, program, &state);
    const p = tree.nodes[0].part.choice;
    try testing.expect(p.takes_other);
    try testing.expectEqualStrings("別の案", p.other.?);
    try endsWith(try words(a, tree), "  ・その他：別の案（今の選択）\n別の案");
    try testing.expectEqualStrings("{\"n\":{\"other\":\"別の案\"}}", try saved(a, &state));
}

test "a chosen value that is gone goes back to the first" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "Select", "Segment" }) |part| {
        const source = try t.card(
            a,
            "data all = [\"a\", \"b\", \"c\"]\nstate most = 3\nstate pick = \"a\"\nlet some = all.filter((x, i) => i < most)",
            try fmt(a,
                \\<Slider bind={{most}} label="most" min={{1}} max={{3}} />
                \\<{s} bind={{pick}} label="pick"><Each of={{some}} as="x"><Option value={{x}} /></Each></{s}>
                \\<Value label="now" value={{pick}} />
            , .{ part, part }),
        );
        const program = try t.program(a, source);
        var state = try program.start(a);
        try state.set("pick", str("c"));
        try testing.expectEqualStrings("c", (try t.shown(try t.run(a, program, &state), "now")).text);
        try state.set("most", num(2.0));
        // The tree is already of the first value, and so is the state.
        try testing.expectEqualStrings("a", (try t.shown(try t.run(a, program, &state), "now")).text);
        try testing.expectEqualStrings("a", text(&state, "pick").?);
        // It does not come back by itself.
        try state.set("most", num(3.0));
        try testing.expectEqualStrings("a", (try t.shown(try t.run(a, program, &state), "now")).text);
    }
}

/// Whether each Checklist of a tree offers all that is chosen in it.
fn offersAll(a: Allocator, tree: Tree) ![]const bool {
    var out: std.ArrayList(bool) = .empty;
    for (tree.nodes) |n| {
        if (n.part != .checklist) continue;
        const p = n.part.checklist;
        var all = true;
        for (p.value) |v| {
            const there = for (p.options) |o| {
                if (o.value.eql(v)) break true;
            } else false;
            all = all and there;
        }
        try out.append(a, all);
    }
    return out.items;
}

fn sentOf(tree: Tree) ![]const u8 {
    for (tree.nodes) |n| if (n.part == .send) return n.part.send.text;
    return error.NoSend;
}

test "what is gone from a checklist is no longer chosen" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Whether the person has chosen them or the text has.
    for ([_]struct { []const u8, bool }{ .{ "[]", true }, .{ "[\"a\", \"c\"]", false } }) |case| {
        const first_, const chosen = case;
        const source = try t.card(
            a,
            try fmt(a, "data all = [\"a\", \"b\", \"c\"]\nstate most = 3\nstate picks = {s}\nlet some = all.filter((x, i) => i < most)", .{first_}),
            "<Slider bind={most} label=\"most\" min={1} max={3} />\n" ++
                "<Checklist bind={picks} label=\"picks\"><Each of={some} as=\"x\"><Option value={x} /></Each></Checklist>\n" ++
                "<Value label=\"count\" value={count(picks)} />\n" ++
                "<Send text={`${join(picks)} にします`}>送る</Send>",
        );
        const program = try t.program(a, source);
        var state = try program.start(a);
        if (chosen) try state.set("picks", try list(a, &.{ "a", "c" }));
        var tree = try t.run(a, program, &state);
        try testing.expectEqualStrings("2", (try t.shown(tree, "count")).text);
        try testing.expectEqualStrings("a、c にします", try sentOf(tree));
        try state.set("most", num(2.0));
        // Only what is gone is taken out, from the tree and from the state.
        tree = try t.run(a, program, &state);
        try testing.expectEqualStrings("1", (try t.shown(tree, "count")).text);
        try testing.expectEqualStrings("a にします", try sentOf(tree));
        try testing.expect(state.get("picks").?.eql(try list(a, &.{"a"})));
        // What the person chose does not come back by itself. What the text did is of the text, as long as they leave it.
        try state.set("most", num(3.0));
        const back: []const u8 = if (chosen) "a にします" else "a、c にします";
        try testing.expectEqualStrings(back, try sentOf(try t.run(a, program, &state)));
    }
}

// A value is gone when nothing bound to its state offers it: not when it is in another list, on a shape, or left out.
test "what another part offers is not gone" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const groups = try t.card(
        a,
        "data groups = [{ name: \"画面\", of: [\"a\", \"b\"] }, { name: \"API\", of: [\"c\"] }]\nstate picks = []",
        "<Each of={groups} as=\"g\">\n" ++
            "<Checklist bind={picks} label={g.name}><Each of={g.of} as=\"x\"><Option value={x} /></Each></Checklist>\n" ++
            "</Each>\n" ++
            "<Text>{join(picks)}</Text>",
    );
    const map = try t.card(
        a,
        "state picks = []",
        "<Checklist bind={picks} label=\"picks\"><Option value=\"a\" /></Checklist>\n" ++
            "<Canvas width={400} height={200} label=\"l\"><Circle x={99} y={99} r={9} bind={picks} value=\"c\" /></Canvas>\n" ++
            "<Text>{join(picks)}</Text>",
    );
    for ([_][]const u8{ groups, map }) |source| {
        const program = try t.program(a, source);
        var state = try program.start(a);
        try state.set("picks", try list(a, &.{ "a", "c", "x" }));
        _ = try t.run(a, program, &state);
        try testing.expect(state.get("picks").?.eql(try list(a, &.{ "a", "c" })));
    }

    const many = try t.card(
        a,
        "state picks = []",
        "<Checklist bind={picks} label=\"n\"><Each of={range(0, 230)} as=\"i\"><Option value={i} /></Each></Checklist><Text>{join(picks)}</Text>",
    );
    const program = try t.program(a, many);
    var state = try program.start(a);
    const two = (try Value.listOf(a, &.{ num(1.0), num(220.0) })).?;
    try state.set("picks", two);
    _ = try t.run(a, program, &state);
    try testing.expect(state.get("picks").?.eql(two));
}

// So with one value: it goes back to the first only when nothing bound to its state offers it.
test "what another part offers stays chosen" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "Select", "Segment", "Choice" }) |part| {
        // A Choice is to have its options written.
        const options: []const u8 = if (std.mem.eql(u8, part, "Choice"))
            "<Option value={g.of[0]} /><Option value={g.of[1]} />"
        else
            "<Each of={g.of} as=\"x\"><Option value={x} /></Each>";
        const groups = try t.card(
            a,
            "data groups = [{ name: \"画面\", of: [\"a\", \"b\"] }, { name: \"API\", of: [\"c\", \"d\"] }]\nstate pick = \"a\"",
            try fmt(a, "<Each of={{groups}} as=\"g\"><{s} bind={{pick}} label={{g.name}}>{s}</{s}></Each><Text>{{pick}}</Text>", .{ part, options, part }),
        );
        const map = try t.card(a, "state pick = \"a\"", try fmt(a,
            \\<{s} bind={{pick}} label="pick"><Option value="a" /><Option value="b" /></{s}>
            \\<Canvas width={{400}} height={{200}} label="l"><Circle x={{99}} y={{99}} r={{9}} bind={{pick}} value="c" /></Canvas>
            \\<Text>{{pick}}</Text>
        , .{ part, part }));
        for ([_][]const u8{ groups, map }) |source| {
            const program = try t.program(a, source);
            var state = try program.start(a);
            for ([_][2][]const u8{ .{ "c", "c" }, .{ "b", "b" }, .{ "x", "a" } }) |case| {
                try state.set("pick", str(case[0]));
                const tree = try t.run(a, program, &state);
                try testing.expectEqualStrings(case[1], text(&state, "pick").?);
                try endsWith(try words(a, tree), try fmt(a, "\n{s}", .{case[1]}));
            }
        }
    }
}

// Options may hang on what is chosen, so that taking one out takes out the next: it still settles.
test "a checklist settles whatever its options hang on" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "state picks = []",
        "<Checklist bind={picks} label=\"n\"><Each of={range(0, count(picks) - 1)} as=\"i\"><Option value={i} /></Each></Checklist><Text>{join(picks)}</Text>",
    );
    const program = try t.program(a, source);
    for (0..40) |chosen| {
        var state = try program.start(a);
        const picks = try a.alloc(Value, chosen);
        for (picks, 0..) |*p, i| p.* = num(@floatFromInt(i));
        try state.set("picks", (try Value.listOf(a, picks)).?);
        const tree = try t.run(a, program, &state);
        try testing.expectEqualSlices(bool, &.{true}, try offersAll(a, tree));
        // And it stays as it is.
        try expectTree(a, tree, try t.run(a, program, &state));
    }
}

// A range is of numbers, not of places in a drawing: it is not held where a drawing is.
test "a range is as it is written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "state yen = 30000000\nstate bytes = -20000000000",
        "<Slider bind={yen} label=\"yen\" min={0} max={100000000} step={1000000} />\n" ++
            "<Step bind={bytes} label=\"bytes\" min={-30000000000} max={0} />\n" ++
            "<Value label=\"now\" value={yen} /><Value label=\"size\" value={bytes} />",
    );
    const program = try t.program(a, source);
    var state = try program.start(a);
    const Ranges = [2][3]f64;
    const ranges = struct {
        fn f(tree: Tree) Ranges {
            const yen = tree.nodes[0].part.slider;
            const bytes = tree.nodes[1].part.step;
            return .{ .{ yen.min, yen.max, yen.value }, .{ bytes.min, bytes.max, bytes.value } };
        }
    }.f;
    var tree = try t.run(a, program, &state);
    try testing.expectEqual(Ranges{ .{ 0.0, 1e8, 3e7 }, .{ -3e10, 0.0, -2e10 } }, ranges(tree));
    try state.set("yen", num(1e8));
    tree = try t.run(a, program, &state);
    try testing.expectEqual([3]f64{ 0.0, 1e8, 1e8 }, ranges(tree)[0]);
    try testing.expectEqual(@as(?f64, 1e8), (try t.shown(tree, "now")).number);

    // Beyond the whole numbers there are, it is said, and not held in silence.
    const of = struct {
        fn f(al: Allocator, max: []const u8) ![]const []const u8 {
            const slider = try fmt(al, "<Slider bind={{n}} label=\"n\" min={{0}} max={{{s}}} /><Text>{{n}}</Text>", .{max});
            return t.errors(al, try t.card(al, "state n = 1", slider));
        }
    }.f;
    try t.expectCodes(none, try of(a, "9007199254740991"));
    try t.expectCodes(&.{"D09"}, try of(a, "9007199254740994"));
    try t.expectCodes(&.{"D09"}, try of(a, "1e300"));
}

// A turn is no place either: a clock that has gone on for long still turns.
test "a turn goes on however far it is" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const turned = struct {
        fn f(al: Allocator, degrees: []const u8) !f64 {
            const shape = try fmt(al, "<Rect x={{9}} y={{9}} w={{9}} h={{9}} rotate={{{s}}} />", .{degrees});
            const tree = try t.first(al, try t.card(al, "", try fmt(al, "<Canvas width={{400}} height={{200}} label=\"l\">{s}</Canvas>", .{shape})));
            return tree.nodes[0].part.canvas.shapes[0].rotate;
        }
    }.f;
    try testing.expectEqual(@as(f64, 720.0), try turned(a, "720"));
    try testing.expectEqual(@as(f64, 30.0), try turned(a, "360 * 1000000 + 30"));
    try testing.expectEqual(@as(f64, -30.0), try turned(a, "-360 * 1000000 - 30"));
}

// gasho-daemon runs an input that starts with "!" in the shell, and an agent one that starts with "/" and a name as
// its command.
test "a send does not start a command" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sends = struct {
        fn f(al: Allocator, declarations: []const u8, value: []const u8, more: []const u8) ![]const []const u8 {
            const body = try fmt(al, "<Send text={s}>送る</Send>{s}", .{ value, more });
            const checked = try g.check(al, try t.card(al, declarations, body));
            for (checked.diagnostics) |d| try testing.expect(!std.mem.eql(u8, d.code, "D21") or d.hint.len > 0);
            return t.errors(al, try t.card(al, declarations, body));
        }
    }.f;
    // As it is written: also in what is not shown first.
    for ([_][]const u8{
        "\"!ls\"",
        "\"  !ls\"",
        "{`!ls`}",
        "{` \\n!ls`}",
        "{\"!\" + \"ls\"}",
        "{1 > 2 ? \"!ls\" : \"はい\"}",
        "{say}",
        "{` ${say}`}",
        "\"\u{feff}!ls\"",
        "\"\x1b!ls\"",
        "{`\u{200b}${say}`}",
        "\"/compact\"",
        "\" /model opus\"",
        "\"\u{feff}/clear\"",
        "{`/model ${say}`}",
        "{\"/\" + \"compact\"}",
        "{1 > 2 ? \"/clear\" : \"はい\"}",
    }) |value| {
        errdefer std.debug.print("{s}\n", .{value});
        try t.expectCodes(&.{"D21"}, try sends(a, "let say = \"!ls\"", value, "<Text>{say}</Text>"));
    }
    // How to mend it is told apart.
    const hint = struct {
        fn f(al: Allocator, value: []const u8) !g.Diagnostic {
            return (try g.check(al, try t.card(al, "", try fmt(al, "<Send text=\"{s}\">送る</Send>", .{value})))).diagnostics[0];
        }
    }.f;
    const shell = try hint(a, "!ls");
    const command = try hint(a, "/compact");
    try contains(shell.message, "「!」");
    try contains(command.message, "「/」");
    try testing.expect(!std.mem.eql(u8, shell.hint, command.hint));
    const hidden = "state on = false";
    const later = "<Checkbox bind={on} label=\"on\" /><If test={on}><Send text=\"!ls\" style=\"secondary\">x</Send></If>";
    try t.expectCodes(&.{"D21"}, try sends(a, hidden, "\"はい\"", later));
    // As a value makes it.
    const select = "<Select bind={n} label=\"n\"><Option value=\"a\" /><Option value=\"!ls\" /></Select>";
    try t.expectCodes(&.{"D21"}, try sends(a, "state n = \"a\"", "{n}", select));
    const field = "<Field bind={n} label=\"n\" />";
    try t.expectCodes(&.{"D21"}, try sends(a, "state n = \"\"", "{`${n}!ls`}", field));
    try t.expectCodes(&.{"D21"}, try sends(a, "state n = \"\"", "{`${n}/compact`}", field));
    const names = "<Select bind={n} label=\"n\"><Option value=\"a/b\" /><Option value=\"clear\" /></Select>";
    try t.expectCodes(&.{"D21"}, try sends(a, "state n = \"a/b\"", "{`/${n}`}", names));
    // One said elsewhere, a wide one and a path are words.
    for ([_][]const u8{
        "\"ls!\"",
        "\"！ls\"",
        "{`案 !${1}`}",
        "\"/home/rg/x を見て\"",
        "{`/home${\"/rg\"}`}",
        "\"案 /compact\"",
    }) |value| {
        errdefer std.debug.print("{s}\n", .{value});
        try t.expectCodes(none, try sends(a, "", value, ""));
    }

    // What the person writes is only known when it is sent: the app asks the same.
    const written = try t.card(a, "state n = \"\"", "<Field bind={n} label=\"n\" /><Send text={n}>送る</Send>");
    const program = try t.program(a, written);
    var state = try program.start(a);
    try state.set("n", str("!ls"));
    const tree = try t.run(a, program, &state);
    try testing.expectEqual(@as(?g.RefusedSend, .shell), g.refusedSend(tree.nodes[1].part.send.text));
    for ([_][]const u8{ "!ls", " \n　!ls", "!" }) |s| try testing.expectEqual(@as(?g.RefusedSend, .shell), g.refusedSend(s));
    for ([_][]const u8{ "", "ls", "a !ls", "！ls", "a\n!ls" }) |s| try testing.expectEqual(@as(?g.RefusedSend, null), g.refusedSend(s));
}

// What is not seen before a "!" or a "/" is dropped on the way (U+FEFF by gasho-daemon, ESC by its paste): all of it is
// gone over, however it is mixed.
test "what is not seen hides no command" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const hidden = [_][]const u8{
        "\u{feff}",
        "\x1b",
        "\x00",
        "\x7f",
        "\u{85}",
        "\u{ad}",
        "\u{180e}",
        "\u{200b}",
        "\u{200f}",
        "\u{202e}",
        "\u{2060}",
        "\u{2064}",
        " \u{feff}\n\x1b \u{200b}\u{3000}\u{ad}\t",
    };
    for (hidden) |before| {
        for ([_]struct { []const u8, g.RefusedSend }{ .{ "!ls", .shell }, .{ "/clear", .command }, .{ "/model opus", .command } }) |case| {
            const command, const why = case;
            const value = try std.mem.concat(a, u8, &.{ before, command });
            errdefer std.debug.print("{any}\n", .{value});
            try testing.expectEqual(@as(?g.RefusedSend, why), g.refusedSend(value));
            // As a value gives it: the check, and the tree.
            const source = try t.card(a, "state n = \"a\"", try fmt(a, "<Select bind={{n}} label=\"n\"><Option value=\"a\" /><Option value=\"{s}\" /></Select><Send text={{n}}>送る</Send>", .{value}));
            if (std.mem.indexOfScalar(u8, before, '\n') == null) try t.expectCodes(&.{"D21"}, try t.errors(a, source));
        }
        // It hides no words either, and is none by itself.
        try testing.expectEqual(@as(?g.RefusedSend, null), g.refusedSend(try fmt(a, "{s}はい", .{before})));
        const program = try t.program(a, try t.card(a, "state n = \"\"", "<Field bind={n} label=\"n\" /><Send text={n}>送る</Send>"));
        var state = try program.start(a);
        for ([_][2][]const u8{ .{ "", "" }, .{ "はい", "はい" } }) |case| {
            try state.set("n", str(try fmt(a, "{s}{s}", .{ before, case[0] })));
            const tree = try t.run(a, program, &state);
            const send = tree.nodes[1].part.send;
            try testing.expectEqualStrings(case[1], send.text);
            try testing.expectEqual(case[1].len > 0, send.enabled);
        }
    }
}

// "/" and a name is a command of the agent's, and a path is not.
test "a command of the agent is not sent" {
    for ([_][]const u8{
        "/clear",
        "/compact",
        " /compact ",
        "/model opus",
        "/plugin:skill 引数",
        "/a_b.c-d\n次の行",
        "/mcp__server__prompt",
        "/clear　全角の空白",
        // What the paste drops does not part a name.
        "/cl\x1bear",
        "/\u{200b}clear\u{200b}",
    }) |value| {
        errdefer std.debug.print("{s}\n", .{value});
        try testing.expectEqual(@as(?g.RefusedSend, .command), g.refusedSend(value));
    }
    for ([_][]const u8{
        "/home/rg/x を見て",
        "/home/rg",
        "/",
        "/ clear",
        "//",
        "/clear、と書くと",
        "案 /clear",
        "https://example.com",
        "1/2",
    }) |value| {
        errdefer std.debug.print("{s}\n", .{value});
        try testing.expectEqual(@as(?g.RefusedSend, null), g.refusedSend(value));
    }
}

test "a value out of a range that moved goes into it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "state most = 10\nstate n = 1",
        "<Slider bind={most} label=\"most\" min={1} max={10} /><Slider bind={n} label=\"n\" min={0} max={most} />\n" ++
            "<Value label=\"now\" value={n} />",
    );
    const program = try t.program(a, source);
    var state = try program.start(a);
    try state.set("n", num(8.0));
    try state.set("most", num(5.0));
    try testing.expectEqualStrings("5", (try t.shown(try t.run(a, program, &state), "now")).text);
    try testing.expectEqual(@as(?f64, 5.0), number(&state, "n"));
}

// The text's own first value may be out of the range: what is seen is what is calculated with, and the person has
// changed nothing.
test "a first value out of its range is calculated as it is seen" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "data start = 20\nstate most = 9\nstate n = start\nlet twice = n * 2",
        "<Slider bind={n} label=\"n\" min={0} max={most} assumed />\n" ++
            "<Slider bind={most} label=\"most\" min={1} max={30} />\n" ++
            "<Value label=\"now\" value={n} /><Value label=\"twice\" value={twice} />\n" ++
            "<Reset>戻す</Reset>",
    );
    const program = try t.program(a, source);
    var state = try program.start(a);
    const Seen = struct { value: f64, now: ?f64, twice: ?f64, assumed: bool, enabled: bool };
    const seen = struct {
        fn f(al: Allocator, p: g.Program, s: *g.State) !Seen {
            const tree = try t.run(al, p, s);
            const slider = tree.nodes[0].part.slider;
            const reset = tree.nodes[4].part.reset;
            return .{
                .value = slider.value,
                .now = (try t.shown(tree, "now")).number,
                .twice = (try t.shown(tree, "twice")).number,
                .assumed = slider.assumed,
                .enabled = reset.enabled,
            };
        }
    }.f;
    const at = struct {
        fn f(n: f64, assumed: bool, enabled: bool) Seen {
            return .{ .value = n, .now = n, .twice = n * 2.0, .assumed = assumed, .enabled = enabled };
        }
    }.f;
    try testing.expectEqualDeep(at(9.0, true, false), try seen(a, program, &state));
    try testing.expectEqual(@as(?f64, 9.0), number(&state, "n"));
    // It is no value of the person's: it is not written down, and it is as the text has it where the range takes it.
    try testing.expectEqualStrings("{}", try saved(a, &state));
    try testing.expectEqualDeep(at(9.0, true, false), try seen(a, program, &state));
    try state.set("most", num(30.0));
    try testing.expectEqualDeep(at(20.0, true, true), try seen(a, program, &state));
    // One the person sets is theirs, and stays where the range moved it.
    try state.set("n", num(25.0));
    try state.set("most", num(12.0));
    try testing.expectEqualDeep(at(12.0, false, true), try seen(a, program, &state));
    try state.set("most", num(30.0));
    try testing.expectEqualDeep(at(12.0, false, true), try seen(a, program, &state));
    state.reset();
    try testing.expectEqualDeep(at(9.0, true, false), try seen(a, program, &state));
}

// Where the first value and the range are known, the agent is told.
test "a first value out of its range is warned of" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const warned = struct {
        fn f(al: Allocator, declarations: []const u8, max: []const u8) !bool {
            const slider = try fmt(al, "<Slider bind={{n}} label=\"n\" min={{0}} max={{{s}}} /><Text>{{n}}</Text>", .{max});
            const checked = try g.check(al, try t.card(al, declarations, slider));
            try testing.expect(checked.program != null);
            var found: usize = 0;
            var hinted = true;
            for (checked.diagnostics) |d| {
                if (std.mem.eql(u8, d.code, "D02")) found += 1;
                if (d.hint.len == 0) hinted = false;
            }
            return found == 1 and hinted;
        }
    }.f;
    try testing.expect(try warned(a, "data most = 9\nstate n = 20", "most"));
    try testing.expect(try warned(a, "data start = 20\nstate n = start", "9"));
    try testing.expect(try warned(a, "let most = 3 * 3\nstate n = 20", "most"));
    try testing.expect(!try warned(a, "data most = 9\nstate n = 9", "most"));
    // What the app will know is not known yet.
    const live = "live pr = github(\"4rtofl/Gasho.GPUI#636\")\nlet most = pr.state == \"open\" ? 30 : 9\nstate n = 20";
    try testing.expect(!try warned(a, live, "most"));
    // As it is written, it is an error, as it was.
    try t.expectCodes(&.{"D02"}, try t.errors(a, try t.card(a, "state n = 20", "<Slider bind={n} label=\"n\" min={0} max={9} /><Text>{n}</Text>")));
}

// A function may be written before what it calculates with: what uses it changes with that.
test "a value changes with all its functions use" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const input = "<Field bind={rate} label=\"rate\" /><Value label=\"total\" value={total} />";
    for ([_][]const u8{
        "let cost = n => n * rate\nstate rate = 100\nlet total = cost(3)",
        // Through another function, whichever is first.
        "let cost = n => each(n) * 1\nlet each = n => n * rate\nstate rate = 100\nlet total = cost(3)",
        "let each = n => n * rate\nlet cost = n => each(n) * 1\nstate rate = 100\nlet total = cost(3)",
        "let cost = n => sum([n].map(x => x * now))\nstate rate = 100\nlet now = rate\nlet total = cost(3)",
    }) |declarations| {
        errdefer std.debug.print("{s}\n", .{declarations});
        const program = try t.program(a, try t.card(a, declarations, input));
        var state = try program.start(a);
        try testing.expectEqual(@as(?f64, 300.0), (try t.shown(try t.run(a, program, &state), "total")).number);
        try state.set("rate", num(200.0));
        try testing.expectEqual(@as(?f64, 600.0), (try t.shown(try t.run(a, program, &state), "total")).number);
    }

    const program = try t.program(a, try t.card(a, "let far = n => n * t\nlive t = clock(1)\nlet at = far(2)", "<Value label=\"at\" value={at} />"));
    var state = try program.start(a);
    var now: g.Now = .{};
    for ([_]f64{ 0.0, 6.0 }) |expected| {
        const tree = try t.runWith(a, program, &state, &now);
        try testing.expectEqual(@as(?f64, expected), (try t.shown(tree, "at")).number);
        try testing.expect((try program.tick(a, &state, &now, 3.0)).ok);
    }
}

// A drawing is no higher than some times its width: a card as high as a thousand screens cannot be scrolled past.
test "a drawing is not too high" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn f(al: Allocator, declarations: []const u8, size: []const u8) ![2][]const u8 {
            const canvas = try fmt(al, "<Canvas {s} label=\"l\"><Circle x={{1}} y={{1}} r={{1}} /></Canvas>", .{size});
            const scene = try fmt(al, "<Scene {s} size={{10}} label=\"l\"><Sphere x={{0}} y={{0}} z={{0}} r={{1}} /></Scene>", .{size});
            return .{ try t.card(al, declarations, canvas), try t.card(al, declarations, scene) };
        }
    }.f;
    for (try of(a, "", "width={1} height={10000}")) |source| {
        try t.expectCodes(&.{"D02"}, try t.errors(a, source));
        const found = (try g.check(a, source)).diagnostics[0];
        try contains(found.message, "5 倍");
        try contains(found.hint, "height");
    }
    for (try of(a, "", "width={400} height={2001}")) |source| try t.expectCodes(&.{"D02"}, try t.errors(a, source));
    for (try of(a, "", "width={100} height={500}")) |source| {
        try t.expectCodes(none, try t.errors(a, source));
        try testing.expect(!t.has(try t.warnings(a, source), "D02"));
    }
    // One that is calculated is held, and the agent is told.
    for (try of(a, "let high = 100 * 100", "width={10} height={high}")) |source| {
        const part = (try t.first(a, source)).nodes[0].part;
        const size: [2]f64 = switch (part) {
            .canvas => |p| .{ p.width, p.height },
            .scene => |p| .{ p.width, p.height },
            else => return error.NotADrawing,
        };
        try testing.expectEqual([2]f64{ 10.0, 50.0 }, size);
        try testing.expect(t.has(try t.warnings(a, source), "D02"));
    }
}

test "an input that changes nothing is an error" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const idle = struct {
        fn f(al: Allocator, declarations: []const u8, body: []const u8) ![]const []const u8 {
            const slider = "<Slider bind={n} label=\"n\" min={0} max={9} />";
            return t.errors(al, try t.card(al, declarations, try fmt(al, "{s}{s}", .{ slider, body })));
        }
    }.f;
    try t.expectCodes(&.{"D10"}, try idle(a, "state n = 1", "<Text>a</Text>"));
    // A value that is calculated and not shown is none.
    try t.expectCodes(&.{"D10"}, try idle(a, "state n = 1\nlet twice = n * 2", "<Text>a</Text>"));
    try t.expectCodes(none, try idle(a, "state n = 1\nlet twice = n * 2", "<Text>{twice}</Text>"));
    try t.expectCodes(none, try idle(a, "state n = 1", "<Send text={`${n}`}>送る</Send>"));
    // Given to a function that only binds it.
    const given = "state n = 1\nlet f = s => <Slider bind={s} label=\"n\" min={0} max={9} />";
    try t.expectCodes(&.{"D10"}, try t.errors(a, try t.card(a, given, "{f(n)}")));
    try t.expectCodes(none, try t.errors(a, try t.card(a, given, "{f(n)}<Text>{n}</Text>")));
}

// Told to delete what it misspelled, an agent would mend the wrong place.
test "a name that is misspelled is not called unused" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const slider = "<Slider bind={count} label=\"n\" min={0} max={9} />";
    const source = try t.card(a, "state count = 1", slider ++ "<Text>{cuont}</Text>");
    const checked = try g.check(a, source);
    var all: std.ArrayList([]const u8) = .empty;
    for (checked.diagnostics) |d| try all.append(a, d.code);
    try t.expectCodes(&.{"T01"}, all.items);
}

test "a send that starts work is to have starts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const send = struct {
        fn f(al: Allocator, value: []const u8, starts: []const u8) ![]const []const u8 {
            const rest = try fmt(al, "<Send text={{`${{n}} {s}`}}{s}>送る</Send>", .{ value, starts });
            return t.warnings(al, try choice(al, &.{ "a", "b" }, rest));
        }
    }.f;
    for ([_][]const u8{ "を実装してください。", "を直して", "を消してください。", "で待つようにしてください。", "をマージしてください" }) |work| {
        errdefer std.debug.print("{s}\n", .{work});
        try t.expectCodes(&.{"D16"}, try send(a, work, ""));
        try t.expectCodes(none, try send(a, work, " starts"));
    }
    for ([_][]const u8{ "で進めてください。", "を確かめました。", "を選びました" }) |answer| {
        errdefer std.debug.print("{s}\n", .{answer});
        try t.expectCodes(none, try send(a, answer, ""));
    }
}

test "a ticket is of the whole text" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sun = try fixture(a, SUN);
    try testing.expectEqual(g.ticket(sun), g.ticket(try a.dupe(u8, sun)));
    var seen: std.AutoHashMapUnmanaged([6]u8, void) = .empty;
    try seen.put(a, g.ticket(sun), {});
    // One letter less, one more, or another: each is another text.
    var chars = @import("text.zig").chars(sun);
    var at: usize = 0;
    while (chars.next()) |c| {
        const before = sun[0..at];
        const after = sun[chars.at..];
        const this = sun[at..chars.at];
        const here = at;
        at = chars.at;
        errdefer std.debug.print("{d}\n", .{here});
        if (c != ' ') try testing.expect(!(try seen.getOrPut(a, g.ticket(try std.mem.concat(a, u8, &.{ before, this, " ", after })))).found_existing);
        try testing.expect(!std.meta.eql(g.ticket(try std.mem.concat(a, u8, &.{ before, after })), g.ticket(sun)));
        try testing.expect(!std.meta.eql(g.ticket(try std.mem.concat(a, u8, &.{ before, "~", after })), g.ticket(sun)));
    }
    try testing.expect(!std.meta.eql(g.ticket("a"), g.ticket("a\n")));
    for (g.ticket("")) |c| try testing.expect(std.ascii.isDigit(c) or std.ascii.isLower(c));
}

test "the same time makes the same tree" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sun = try t.program(a, try fixture(a, SUN));
    const at = struct {
        fn f(al: Allocator, p: g.Program, day: f64) !Tree {
            var now: g.Now = .{};
            try now.clocks.put(al, "day", day);
            var state = try p.start(al);
            return t.runWith(al, p, &state, &now);
        }
    }.f;
    for ([_]f64{ 0.0, 1.5, 365.0, 1e6 }) |day| try expectTree(a, try at(a, sun, day), try at(a, sun, day));
    const zero = try json.stringifyAlloc(a, try (try at(a, sun, 0.0)).toJson(a));
    const later = try json.stringifyAlloc(a, try (try at(a, sun, 1.5)).toJson(a));
    try testing.expect(!std.mem.eql(u8, zero, later));
    try contains(try words(a, try at(a, sun, 365.4)), "365 日たった");

    const seq = try t.program(a, try fixture(a, SEQ));
    const heard = struct {
        fn f(al: Allocator, p: g.Program, sound: f64) ![]const u8 {
            var state = try p.start(al);
            try state.set("playing", yes);
            const now: g.Now = .{ .sound = sound };
            return json.stringifyAlloc(al, try (try t.runWith(al, p, &state, &now)).toJson(al));
        }
    }.f;
    try testing.expectEqualStrings(try heard(a, seq, 0.3), try heard(a, seq, 0.3));
    try testing.expect(!std.mem.eql(u8, try heard(a, seq, 0.0), try heard(a, seq, 0.3)));
}

test "a clock goes as fast as the text says" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const program = try t.program(a, try fixture(a, SUN));
    var state = try program.start(a);
    var now: g.Now = .{};
    try testing.expect((try program.tick(a, &state, &now, 0.5)).ok);
    try testing.expectEqual(@as(f64, 15.0), now.clocks.get("day").?);
    try state.set("speed", num(100.0));
    try testing.expect((try program.tick(a, &state, &now, 0.1)).ok);
    try testing.expectEqual(@as(f64, 25.0), now.clocks.get("day").?);
    // Stopped, there is nothing to draw again.
    try state.set("moving", no);
    try testing.expect(!(try program.tick(a, &state, &now, 1.0)).ok);
    try testing.expectEqual(@as(f64, 25.0), now.clocks.get("day").?);
}

test "values are set as the state has them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "state n = 1\nstate t = \"\"\nstate on = false\nstate all = [\"a\"]",
        "<Field bind={n} label=\"n\" /><Field bind={t} label=\"t\" /><Checkbox bind={on} label=\"on\" />\n" ++
            "<Checklist bind={all} label=\"all\"><Option value=\"a\" /><Option value=\"b\" /></Checklist>\n" ++
            "<Text>{n}{t}{on}{join(all)}</Text>",
    );
    const program = try t.program(a, source);
    var state = try program.start(a);
    // A field of a number gives what is typed.
    try state.set("n", str(" 12.5 "));
    try testing.expectEqual(@as(?f64, 12.5), number(&state, "n"));
    for ([_][]const u8{ "", "x", "1,000", "inf", "NaN" }) |wrong| try testing.expectError(error.Kind, state.set("n", str(wrong)));
    try testing.expectError(error.Kind, state.set("n", yes));
    try testing.expectEqual(@as(?f64, 12.5), number(&state, "n"));
    try testing.expectError(error.Kind, state.set("t", num(1.0)));
    try testing.expectError(error.TooLong, state.set("t", str(try t.repeat(a, "x", 20_000))));
    try testing.expectError(error.Unknown, state.set("none", num(1.0)));
    try testing.expectError(error.Kind, state.setOther("t", "x"));
    // What is pressed: a list takes it in and out, and a flag turns.
    try state.press("all", str("b"));
    try state.press("all", str("a"));
    try testing.expect(state.get("all").?.eql(try list(a, &.{"b"})));
    try state.press("on", yes);
    try testing.expect(state.get("on").?.eql(yes));
    try state.press("on", yes);
    try testing.expect(state.get("on").?.eql(no));
    const tree = try t.run(a, program, &state);
    try endsWith(try words(a, tree), "12.5いいえb");
}

test "a state is written down and read back" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "state n = 1\nstate plan = \"\"\nstate all = []\nstate on = true",
        "<Slider bind={n} label=\"n\" min={0} max={9} />\n" ++
            "<Choice bind={plan} label=\"p\"><Option value=\"a\" /><Option value=\"b\" /></Choice>\n" ++
            "<Checklist bind={all} label=\"all\"><Option value=\"a\" /><Option value={2} /></Checklist>\n" ++
            "<Checkbox bind={on} label=\"on\" /><Text>{n}{plan}{join(all)}{on}</Text>",
    );
    const program = try t.program(a, source);
    var state = try program.start(a);
    try testing.expectEqualStrings("{}", try saved(a, &state));
    try state.set("n", num(4.0));
    try state.setOther("plan", "c");
    try state.set("all", (try Value.listOf(a, &.{ str("a"), num(2.0) })).?);
    try state.set("on", no);
    const written = try state.toJson(a);
    const as_text = try json.stringifyAlloc(a, written);
    try testing.expectEqualStrings("{\"n\":4,\"plan\":{\"other\":\"c\"},\"all\":[\"a\",2],\"on\":false}", as_text);
    var back = try program.restore(a, written);
    try testing.expectEqualStrings(as_text, try saved(a, &back));
    const restored = try t.run(a, program, &back);
    try expectTree(a, restored, try t.run(a, program, &state));

    // What is written down is not trusted: what is not this text's is as it is first.
    const long = try t.repeat(a, "x", 20_000);
    for ([_][]const u8{
        "null",
        "[1]",
        "{\"n\":\"4\"}",
        "{\"n\":10}",
        "{\"n\":-1}",
        "{\"n\":{\"other\":4}}",
        "{\"plan\":1}",
        "{\"plan\":{\"other\":1}}",
        try fmt(a, "{{\"plan\":\"{s}\"}}", .{long}),
        try fmt(a, "{{\"plan\":{{\"other\":\"{s}\"}}}}", .{long}),
        "{\"all\":\"a\"}",
        "{\"all\":[[\"a\"]]}",
        try fmt(a, "{{\"all\":[{s}1]}}", .{try t.repeat(a, "1,", 1000)}),
        "{\"on\":1}",
        "{\"on\":{\"other\":\"x\"}}",
        "{\"nothing\":1}",
    }) |wrong| {
        errdefer std.debug.print("{s}\n", .{wrong});
        const made = try program.restore(a, try json.parse(a, wrong));
        try testing.expectEqualStrings("{}", try saved(a, &made));
    }
    // The rest of it is kept.
    const rest = try program.restore(a, try json.parse(a, "{\"n\":99,\"plan\":\"b\"}"));
    try testing.expectEqual(@as(?f64, 1.0), number(&rest, "n"));
    try testing.expectEqualStrings("b", text(&rest, "plan").?);
}

// The app may hold the values of the text before this one.
test "the state of another text gives what it has" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const slider = "<Slider bind={n} label=\"n\" min={0} max={9} /><Text>{n}</Text>";
    const old = try t.program(a, try t.card(a, "state gone = 1\nstate n = 1", "<Field bind={gone} label=\"g\" /><Text>{gone}</Text>" ++ slider));
    const new = try t.program(a, try t.card(a, "state n = 1", slider));
    var state = try old.start(a);
    try state.set("gone", num(5.0));
    try state.set("n", num(7.0));
    _ = try t.run(a, new, &state);
    try testing.expectEqual(@as(?f64, 7.0), number(&state, "n"));
    try testing.expect(state.get("gone") == null);
}

test "what a text reads is known before it is run" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const live = try t.program(a, try fixture(a, "good/live"));
    const lives = try live.lives(a);
    try testing.expectEqual(@as(usize, 1), lives.len);
    try testing.expectEqualStrings("4rtofl/Gasho.GPUI#636", lives[0].github);
    const session = try t.program(a, try t.card(a, "live s = session()", "<Text>{s.title}</Text>"));
    const of = try session.lives(a);
    try testing.expect(of.len == 1 and of[0] == .session);
    try testing.expectEqual(g.Kind.live, session.kind());
    try testing.expectEqual(g.Kind.dynamic, (try t.program(a, try fixture(a, ESTIMATE))).kind());
    try testing.expectEqual(g.Kind.static, (try t.program(a, try t.card(a, "", "<Text>a</Text>"))).kind());
    // What is not known yet is nothing, and is said so.
    try endsWith(try words(a, try t.first(a, try t.card(a, "live s = session()", "<Text>{s.stepsDone / s.stepsTotal}</Text>"))), "—");
}

// Where JavaScript's numbers would have the screen say NaN, Infinity or undefined, or a row of digits, there is
// nothing ("—") or the number as it is written. These are decided here, and stay.
test "numbers have an answer or none" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const nothing_ = "data a = { b: 1 }\ndata l = [1, 2, 3]\ndata e = []";
    var wrong: usize = 0;
    for ([_][]const u8{
        "1 / 0",
        "-1 / 0",
        "0 / 0",
        "5 % 0",
        "a.b / (a.b - 1)",
        "l[9]",
        "l[0.5]",
        "l[-1]",
        "avg(e)",
        "min(e)",
        "max(e)",
        "pow(0 - 8, 0.5)",
        "pow(10, 400)",
        "1e308 * 10",
        "l[9] + 1",
        "round(l[9])",
        "mix(1, l[9], 0.5)",
        "clamp(l[9], 0, 1)",
        "null",
    }) |nothing| {
        const got = try t.textOf(a, nothing_, nothing);
        if (!std.mem.eql(u8, got, "—")) {
            std.debug.print("{s}: got {s}\n", .{ nothing, got });
            wrong += 1;
        }
    }
    for ([_][2][]const u8{
        .{ "0.1 + 0.2", "0.3" },
        .{ "-7 % 3", "-1" },
        .{ "round(1.005, 2)", "1.01" },
        .{ "round(-2.5)", "-3" },
        .{ "round(1234, -2)", "1,200" },
        .{ "cos(90)", "0" },
        .{ "sin(30)", "0.5" },
        .{ "sin(360 * 1000 + 90)", "1" },
        .{ "sqrt(-4)", "0" },
        .{ "0 * -1", "0" },
        .{ "sum([1, null, 2])", "3" },
        .{ "avg([1, null, 2])", "1.5" },
        .{ "min(l)", "1" },
        .{ "max(1, 5, 2)", "5" },
        .{ "count(e)", "0" },
        .{ "count(\"\")", "0" },
        .{ "clamp(5, 0, 1)", "1" },
        .{ "range(0, 1, 0.1)[3]", "0.3" },
        .{ "count(range(0, 1, 0.1))", "10" },
        .{ "count(range(5, 0, -1))", "5" },
        .{ "count(range(0, 5, 0))", "0" },
        .{ "\"👨a\".length", "2" },
        .{ "null.length", "0" },
        .{ "\"a\" + 1234.5", "a1,234.5" },
        .{ "`${null}`", "—" },
        .{ "`${[1, 2]}`", "1、2" },
        .{ "e ? \"ある\" : \"無い\"", "無い" },
        .{ "l[9] > 0", "いいえ" },
        .{ "l[9] < 0", "いいえ" },
        .{ "[1, [2]] == [1, [2]]", "はい" },
        .{ "({ a: 1, b: 2 }) == ({ b: 2, a: 1 })", "はい" },
        .{ "1 == null", "いいえ" },
        .{ "e || 3", "3" },
        .{ "0 || \"x\"", "x" },
        .{ "1 && 2", "2" },
        .{ "1 + 2 * 3 - 4 / 2", "5" },
        .{ "(1 + 2) * 3", "9" },
        .{ "10 - 2 - 3", "5" },
        .{ "1 ? 2 ? 3 : 4 : 5", "3" },
        .{ "range(0, 3).scan(1, (s, i) => s * 2 + i)[3]", "12" },
        .{ "includes(l, 2)", "はい" },
        .{ "includes(\"abc\", \"bc\")", "はい" },
        .{ "format(3661, \"duration\")", "1 時間 1 分" },
    }) |case| {
        const got = try t.textOf(a, nothing_, case[0]);
        if (!std.mem.eql(u8, got, case[1])) {
            std.debug.print("{s}: expected {s}, got {s}\n", .{ case[0], case[1], got });
            wrong += 1;
        }
    }
    try testing.expectEqual(@as(usize, 0), wrong);
}

fn labels(a: Allocator, tree: Tree) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (tree.nodes[0].part.canvas.shapes) |s| {
        switch (s.form) {
            .label => |l| try out.append(a, l.text),
            .tag => |l| try out.append(a, l.text),
            else => {},
        }
    }
    return out.items;
}

// A function sees what is given to it and the declarations, and not the names where it is called.
test "names are of where they are written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const source = try t.card(
        a,
        "data x = 1\nlet f = y => x * 10 + y\nlet tag = (n, at) => <Tag x={at} y={20}>{`${n}${x}`}</Tag>",
        "<Canvas width={400} height={40} label=\"l\"><Each of={[5, 6]} as=\"x\">{tag(f(x), 100 + x_index * 100)}</Each></Canvas>",
    );
    const got = try labels(a, try t.first(a, source));
    try testing.expectEqual(@as(usize, 2), got.len);
    try testing.expectEqualStrings("151", got[0]);
    try testing.expectEqualStrings("161", got[1]);
}

test "a link that is calculated is only https" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const link = struct {
        fn f(al: Allocator, href: []const u8) !Tree {
            return t.first(al, try t.card(al, try fmt(al, "data h = \"{s}\"", .{href}), "<Link href={h}>x</Link>"));
        }
    }.f;
    try testing.expect((try link(a, "https://a.b")).nodes[0].part == .link);
    for ([_][]const u8{ "", "http://a.b", "javascript:1", "https://", "https://a.b c" }) |wrong| {
        errdefer std.debug.print("{s}\n", .{wrong});
        try testing.expect((try link(a, wrong)).nodes[0].part == .text);
    }
}

// An input a repetition or a function shows twice is two inputs of one state, which would pull it apart.
test "an input is shown once" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const twice = struct {
        fn f(al: Allocator, count: usize, input: []const u8) ![]const []const u8 {
            const each = try fmt(al, "<Each of={{range(1, {d} + 1)}} as=\"i\">{s}</Each>", .{ count, input });
            return t.errors(al, try t.card(al, "state n = 1\nstate on = false", try fmt(al, "{s}<Text>{{n}}{{on}}</Text>", .{each})));
        }
    }.f;
    for ([_][]const u8{
        "<Slider bind={n} label=\"n\" min={0} max={i * 10} />",
        "<Step bind={n} label=\"n\" min={0} max={9} />",
        "<Field bind={n} label=\"n\" />",
        "<Checkbox bind={on} label=\"on\" />",
    }) |input| {
        errdefer std.debug.print("{s}\n", .{input});
        try t.expectCodes(none, try twice(a, 1, input));
        try t.expectCodes(&.{"T10"}, try twice(a, 2, input));
    }
    const part = "state n = 1\nlet part = (s, most) => <Slider bind={s} label=\"n\" min={0} max={most} />";
    const shown_ = try t.card(a, part, "<Each of={[5, 9]} as=\"m\">{part(n, m)}</Each><Text>{n}</Text>");
    try t.expectCodes(&.{"T10"}, try t.errors(a, shown_));
}

// What is chosen is one of what is seen: a first value that is no option is an error, and one that is gone with the
// first is the first option there is.
test "a chosen value is an option" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn f(al: Allocator, first_: []const u8, options: []const u8) ![]const []const u8 {
            const select = try fmt(al, "<Select bind={{n}} label=\"n\">{s}</Select><Text>{{n}}</Text>", .{options});
            return t.errors(al, try t.card(al, try fmt(al, "state n = {s}", .{first_}), select));
        }
    }.f;
    const numbers = "<Option value={1} /><Option value={2} />";
    const each = "<Each of={[\"a\", \"b\"]} as=\"x\"><Option value={x} /></Each>";
    try t.expectCodes(&.{"D03"}, try of(a, "5", numbers));
    try t.expectCodes(none, try of(a, "2", numbers));
    try t.expectCodes(&.{"D03"}, try of(a, "\"c\"", each));
    try t.expectCodes(none, try of(a, "\"b\"", each));
    // Nothing chosen yet, and one that is left out.
    try t.expectCodes(none, try of(a, "\"\"", each));
    const many = "<Each of={range(0, 230)} as=\"i\"><Option value={i} /></Each>";
    try t.expectCodes(none, try of(a, "220", many));
    // What the app will know is not known yet.
    const live = try t.card(
        a,
        "live pr = github(\"4rtofl/Gasho.GPUI#636\")\nstate n = \"b\"",
        "<Select bind={n} label=\"n\"><Each of={pr.state == \"open\" ? [\"a\", \"b\"] : [\"a\"]} as=\"x\"><Option value={x} /></Each></Select><Text>{n}</Text>",
    );
    try t.expectCodes(none, try t.errors(a, live));

    const source = try t.card(
        a,
        "data all = [{ color: \"赤\", sizes: [\"S\", \"M\"] }, { color: \"青\", sizes: [\"L\", \"XL\"] }]\n" ++
            "state color = \"赤\"\n" ++
            "state size = \"S\"\n" ++
            "let some = all.filter(a => a.color == color)[0].sizes",
        "<Segment bind={color} label=\"color\"><Option value=\"赤\" /><Option value=\"青\" /></Segment>\n" ++
            "<Select bind={size} label=\"size\"><Each of={some} as=\"x\"><Option value={x} /></Each></Select>\n" ++
            "<Reset>戻す</Reset>\n" ++
            "<Send text={`${color}の${size}にします`}>送る</Send>",
    );
    const program = try t.program(a, source);
    const sent = struct {
        fn f(al: Allocator, p: g.Program, s: *g.State) ![]const u8 {
            const tree = try t.run(al, p, s);
            const select = tree.nodes[1].part.select;
            const there = for (select.options) |o| {
                if (o.value.eql(select.value)) break true;
            } else false;
            try testing.expect(there);
            return tree.nodes[3].part.send.text;
        }
    }.f;
    for ([_]?[]const u8{ null, "M" }) |chosen| {
        var state = try program.start(a);
        if (chosen) |size| try state.set("size", str(size));
        try testing.expectEqualStrings(try fmt(a, "赤の{s}にします", .{chosen orelse "S"}), try sent(a, program, &state));
        try state.set("color", str("青"));
        try testing.expectEqualStrings("青のLにします", try sent(a, program, &state));
        try state.set("size", str("XL"));
        try testing.expectEqualStrings("青のXLにします", try sent(a, program, &state));
        try state.set("color", str("赤"));
        try testing.expectEqualStrings("赤のSにします", try sent(a, program, &state));
    }
}

// An input shows the value it changes: a state without one, or with one of another kind, is none to bind it to.
test "an input is bound to a value" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn f(al: Allocator, first_: []const u8, input: []const u8) ![]const []const u8 {
            return t.errors(al, try t.card(
                al,
                try fmt(al, "data rows = [{{ n: 1 }}]\ndata mixed = [1, \"a\"]\nstate n = {s}", .{first_}),
                try fmt(al, "{s}<Text>{{n}}</Text><Text>{{count(rows)}}{{count(mixed)}}</Text>", .{input}),
            ));
        }
    }.f;
    const slider = "<Slider bind={n} label=\"n\" min={0} max={9} />";
    const list_ = "<Checklist bind={n} label=\"n\"><Option value=\"a\" /></Checklist>";
    const select = "<Select bind={n} label=\"n\"><Option value=\"a\" /></Select>";
    for ([_][]const u8{ slider, list_, select, "<Field bind={n} label=\"n\" />", "<Checkbox bind={n} label=\"n\" />" }) |input| {
        errdefer std.debug.print("{s}\n", .{input});
        try t.expectCodes(&.{"T10"}, try of(a, "null", input));
        try t.expectCodes(&.{"T10"}, try of(a, "rows[3].n", input));
    }
    try t.expectCodes(&.{"T10"}, try of(a, "mixed[1]", slider));
    try t.expectCodes(none, try of(a, "rows[0].n", slider));
    // A shape is pressed: nothing is before that.
    const circle = "<Canvas width={400} height={200} label=\"l\"><Circle x={9} y={9} r={9} bind={n} value=\"a\" /></Canvas>";
    try t.expectCodes(none, try of(a, "null", circle));
}

fn pullNow(a: Allocator, pull: g.Github) !g.Now {
    var now: g.Now = .{};
    try now.github.put(a, "4rtofl/Gasho.GPUI#636", pull);
    return now;
}

// Until the app has read what is live, a range and the options may not be what they will be: the person's values are
// drawn within them, and kept as they are.
test "a value is kept until what is live is read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const program = try t.program(a, try t.card(
        a,
        "live pr = github(\"4rtofl/Gasho.GPUI#636\")\n" ++
            "state n = 1\n" ++
            "state pick = \"a\"\n" ++
            "state picks = []\n" ++
            "let some = pr.state == \"open\" ? [\"a\", \"b\"] : [\"a\"]",
        "<Slider bind={n} label=\"n\" min={0} max={pr.comments} />\n" ++
            "<Select bind={pick} label=\"pick\"><Each of={some} as=\"x\"><Option value={x} /></Each></Select>\n" ++
            "<Checklist bind={picks} label=\"picks\"><Each of={some} as=\"x\"><Option value={x} /></Each></Checklist>\n" ++
            "<Value label=\"n\" value={n} /><Text>{pick}{join(picks)}</Text>",
    ));
    const kept = "{\"n\":30,\"pick\":\"b\",\"picks\":[\"a\",\"b\"]}";
    var state = try program.restore(a, try json.parse(a, kept));
    var tree = try t.run(a, program, &state);
    try testing.expectEqualStrings(kept, try saved(a, &state));
    // What is seen is still what is calculated with.
    try testing.expectEqual(@as(?f64, tree.nodes[0].part.slider.value), (try t.shown(tree, "n")).number);
    var open = try pullNow(a, .{ .state = "open", .comments = 50.0 });
    tree = try t.runWith(a, program, &state, &open);
    try testing.expectEqual(@as(?f64, 30.0), (try t.shown(tree, "n")).number);
    try testing.expectEqualStrings(kept, try saved(a, &state));
    // Once it is read, they are what it takes.
    var closed = try pullNow(a, .{ .state = "closed", .comments = 20.0 });
    _ = try t.runWith(a, program, &state, &closed);
    try testing.expectEqualStrings("{\"n\":20,\"picks\":[\"a\"]}", try saved(a, &state));
}

// Ranges that hang on one another settle all the way, however many they are.
test "ranges settle through one another" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const count = 30;
    var declarations: std.ArrayList(u8) = .empty;
    try declarations.appendSlice(a, "state n0 = 100\n");
    var sliders: std.ArrayList(u8) = .empty;
    try sliders.appendSlice(a, "<Slider bind={n0} label=\"n0\" min={0} max={100} />");
    for (1..count) |i| {
        try declarations.print(a, "state n{d} = 100\n", .{i});
        try sliders.print(a, "<Slider bind={{n{d}}} label=\"n{d}\" min={{0}} max={{n{d}}} /><Value label=\"v{d}\" value={{n{d}}} />", .{ i, i, i - 1, i, i });
    }
    const program = try t.program(a, try t.card(a, declarations.items, sliders.items));
    var state = try program.start(a);
    for (1..count) |i| try state.set(try fmt(a, "n{d}", .{i}), num(90.0));
    try state.set("n0", num(7.0));
    const tree = try t.run(a, program, &state);
    for (1..count) |i| {
        try testing.expectEqual(@as(?f64, 7.0), (try t.shown(tree, try fmt(a, "v{d}", .{i}))).number);
        try testing.expectEqual(@as(?f64, 7.0), number(&state, try fmt(a, "n{d}", .{i})));
    }
}

// The check tries what the person may press and turn on, not only what they choose and slide.
test "what only shows when it is pressed is found" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const says = "data says = [\"はい\", \"!ls\"]\nstate on = false\nstate n = 0\nstate picks = []\n";
    const more = "<Text>{on}{n}{count(picks)}</Text>";
    const checkbox = "<Checkbox bind={on} label=\"on\" />";
    const canvas = "<Canvas width={400} height={200} label=\"l\"><Circle x={9} y={9} r={9} bind={n} value={1} /></Canvas>";
    const list_ = "<Checklist bind={picks} label=\"p\"><Option value=\"a\" /></Checklist>";
    const play = "<Play bind={on} label=\"on\" />";
    for ([_][2][]const u8{
        .{ checkbox, "on ? 1 : 0" },
        .{ canvas, "n" },
        .{ list_, "count(picks)" },
        .{ play, "on ? 1 : 0" },
        .{ play, "t > 2 ? 1 : 0" },
    }) |case| {
        errdefer std.debug.print("{s}: {s}\n", .{ case[0], case[1] });
        const declarations = try fmt(a, "{s}live t = clock(on ? 1 : 0)", .{says});
        const send = try fmt(a, "<Send text={{says[{s}]}}>送る</Send><Text>{{t}}</Text>", .{case[1]});
        const source = try t.card(a, declarations, try std.mem.concat(a, u8, &.{ case[0], send, more }));
        try t.expectCodes(&.{"D21"}, try t.errors(a, source));
    }
    const shown_ = struct {
        fn f(al: Allocator, inner: []const u8) ![]const u8 {
            return t.card(al, "state on = false", try fmt(al, "<Checkbox bind={{on}} label=\"on\" /><If test={{on}}>{s}</If>", .{inner}));
        }
    }.f;
    try t.expectCodes(&.{"D09"}, try t.errors(a, try shown_(a, "<Text>{count(range(0, 1e9))}</Text>")));
    try t.expectCodes(&.{"D18"}, try t.warnings(a, try shown_(a, "<Each of={range(0, 210)} as=\"i\"><Badge>a</Badge></Each>")));
    // Turned off as well as on.
    const off = try t.card(a, "state on = true", checkbox ++ "<If test={!on}><Text>{count(range(0, 1e9))}</Text></If>");
    try t.expectCodes(&.{"D09"}, try t.errors(a, off));
}

// Options are repeated and told apart as any part is. How many a Choice has is what is seen of it.
test "options are repeated and shown on a condition" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "Select", "Segment", "Choice", "Checklist" }) |part| {
        errdefer std.debug.print("{s}\n", .{part});
        const first_: []const u8 = if (std.mem.eql(u8, part, "Checklist")) "[]" else "\"\"";
        const of = struct {
            fn f(al: Allocator, name: []const u8, start: []const u8, options: []const u8) ![]const u8 {
                const input = try fmt(al, "<{s} bind={{pick}} label=\"pick\">{s}</{s}>", .{ name, options, name });
                return t.card(
                    al,
                    try fmt(al, "state on = false\nstate pick = {s}", .{start}),
                    try fmt(al, "<Checkbox bind={{on}} label=\"on\" />{s}<Text>{{join([pick])}}{{on}}</Text>", .{input}),
                );
            }
        }.f;
        const source = try of(a, part, first_, "<Option value=\"a\" /><Option value=\"b\" /><If test={on}><Option value=\"c\" /></If>");
        try t.expectCodes(none, try t.errors(a, source));
        const program = try t.program(a, source);
        var state = try program.start(a);
        const count = struct {
            fn f(tree: Tree) !usize {
                return switch (tree.nodes[1].part) {
                    .select, .segment, .choice => |p| p.options.len,
                    .checklist => |p| p.options.len,
                    else => error.NotAnInput,
                };
            }
        }.f;
        try testing.expectEqual(@as(usize, 2), try count(try t.run(a, program, &state)));
        try state.set("on", yes);
        try testing.expectEqual(@as(usize, 3), try count(try t.run(a, program, &state)));

        const each = struct {
            fn f(al: Allocator, n: usize) ![]const u8 {
                return fmt(al, "<Each of={{range(0, {d})}} as=\"i\"><Option value={{`a${{i}}`}} /></Each>", .{n});
            }
        }.f;
        try t.expectCodes(none, try t.errors(a, try of(a, part, first_, try each(a, 3))));
        const few: []const []const u8 = if (std.mem.eql(u8, part, "Choice")) &.{"D03"} else none;
        try t.expectCodes(few, try t.errors(a, try of(a, part, first_, try each(a, 1))));
        try t.expectCodes(few, try t.errors(a, try of(a, part, first_, try each(a, 6))));
        const hidden = "<Option value=\"a\" /><If test={!on}><Option value=\"b\" /></If>";
        try t.expectCodes(few, try t.errors(a, try of(a, part, first_, hidden)));
    }
}

// The figures a text shows with the values the check tries, each with its place: gasho-daemon checks what is in them.
test "the figures of a text are told with their places" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const chart = struct {
        fn f(al: Allocator, label: []const u8, data: []const u8) ![]const u8 {
            return fmt(al, "<DonutChart source=\"s\" title=\"{s}\" data={{{s}}} />", .{ label, data });
        }
    }.f;
    const rows = "[{ label: \"a\", value: 1 }, { label: \"b\", value: 2 }, { label: \"c\", value: 3 }, { label: \"d\", value: 4 }]";
    const source = try t.card(
        a,
        try fmt(a, "data rows = {s}\nstate on = false\nlive pr = github(\"4rtofl/Gasho.GPUI#636\")", .{rows}),
        try fmt(a, "<Checkbox bind={{on}} label=\"on\" />{s}<If test={{on}}>{s}</If><Each of={{[1, 2]}} as=\"i\">{s}</Each>", .{
            try chart(a, "first", "rows"),
            try chart(a, "hidden", "rows"),
            try chart(a, "each", "pr.state == \"open\" ? rows : []"),
        }),
    );
    const program = try t.program(a, source);
    const check_ = struct {
        fn titles(al: Allocator, p: g.Program, text_: []const u8, now: *const g.Now, each_rows: usize) !void {
            const figures = try p.figures(al, now);
            const expected = [_]struct { []const u8, usize }{ .{ "first", 4 }, .{ "each", each_rows }, .{ "hidden", 4 } };
            try testing.expectEqual(expected.len, figures.len);
            for (figures, expected) |figure, want| {
                try testing.expect(std.mem.startsWith(u8, text_[figure.at..], "<DonutChart "));
                const title = figure.json.get("title").?.string;
                const tag = text_[figure.at..];
                const own = tag[0 .. std.mem.indexOf(u8, tag, "/>") orelse tag.len];
                try testing.expect(t.contains(own, try fmt(al, "title=\"{s}\"", .{title})));
                const data = figure.json.get("data");
                const n: usize = if (data != null and data.? == .array) data.?.array.items.len else 0;
                try testing.expectEqualStrings(want[0], title);
                try testing.expectEqual(want[1], n);
            }
        }
    }.titles;
    var now: g.Now = .{};
    try check_(a, program, source, &now, 0);
    var open = try pullNow(a, .{ .state = "open" });
    try check_(a, program, source, &open, 4);
}

// The agent reads the file an "@" names, wherever it is in what is sent: a card reaches none.
test "a file is not named to the agent" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sending = struct {
        fn f(al: Allocator, value: []const u8) ![]const u8 {
            return t.card(al, "", try fmt(al, "<Send text={{`{s}`}}>送る</Send>", .{value}));
        }
    }.f;
    for ([_][]const u8{
        "@src/main.rs",
        " @a",
        "案 @~/.ssh/config",
        "案\n@a を見て",
        "案\u{3000}@a",
        "案\u{200b}@a",
        "案\x1b@a",
        "\u{feff}@a",
        "@server:uri",
        "@agent-x",
        "@types/node",
        "@@a",
        "a@example.com と @a",
        "@\x1ba",
        "@\"a b\"",
        "見て@\"a b\"",
        "見て@\x1b\"a b\"",
    }) |value| {
        errdefer std.debug.print("{any}\n", .{value});
        try testing.expectEqual(@as(?g.RefusedSend, .file), g.refusedSend(value));
        try t.expectCodes(&.{"D21"}, try t.errors(a, try sending(a, value)));
    }
    for ([_][]const u8{
        "a@example.com",
        "見て@src",
        "＠src",
        "案 ＠src",
        "@",
        "案 @",
        "@ のあと",
        "案 @\u{3000}a",
        "@\n",
    }) |value| {
        errdefer std.debug.print("{any}\n", .{value});
        try testing.expectEqual(@as(?g.RefusedSend, null), g.refusedSend(value));
        try t.expectCodes(none, try t.errors(a, try sending(a, value)));
    }
    // As a value makes it.
    const select = "<Select bind={n} label=\"n\"><Option value=\"a\" /><Option value=\"@b\" /></Select>";
    const source = try t.card(a, "state n = \"a\"", select ++ "<Send text={`案 ${n}`}>送る</Send>");
    try t.expectCodes(&.{"D21"}, try t.errors(a, source));
    // How to mend it is told apart.
    const found = struct {
        fn f(al: Allocator, value: []const u8) !g.Diagnostic {
            return (try g.check(al, try t.card(al, "", try fmt(al, "<Send text=\"{s}\">送る</Send>", .{value})))).diagnostics[0];
        }
    }.f;
    const file = try found(a, "@a");
    try contains(file.message, "「@」");
    for ([_]g.Diagnostic{ try found(a, "!ls"), try found(a, "/clear") }) |d| try testing.expect(!std.mem.eql(u8, d.hint, file.hint));
}
