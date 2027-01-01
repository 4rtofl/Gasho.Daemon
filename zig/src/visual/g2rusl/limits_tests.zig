// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The limits (`g2rusl::limits`, g2rusl/tests/limits.rs): whatever a text is, it ends within them, and says which it
//! meets.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const g = @import("root.zig");
const t = @import("testing.zig");
const limits = g.limits;
const txt = @import("text.zig");
const Value = g.Value;
const none: []const []const u8 = &.{};

fn fmt(a: Allocator, comptime f: []const u8, args: anytype) ![]const u8 {
    return std.fmt.allocPrint(a, f, args);
}

fn cat(a: Allocator, parts: []const []const u8) ![]const u8 {
    return std.mem.concat(a, u8, parts);
}

/// `count` times `of`, each "#" of it the number.
fn many(a: Allocator, count: usize, of: []const u8) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (0..count) |i| {
        for (of) |c| {
            if (c == '#') try out.print(a, "{d}", .{i}) else try out.append(a, c);
        }
    }
    return out.items;
}

/// Far more than it takes, for a debug build on a busy machine; what does not end takes longer than any.
fn checkSoon(a: Allocator, name: []const u8, source: []const u8) !g.Checked {
    const io = testing.io;
    const start = std.Io.Clock.awake.now(io);
    const checked = try g.check(a, source);
    const took = start.durationTo(std.Io.Clock.awake.now(io));
    if (took.toSeconds() >= 10) {
        std.debug.print("{s} took {d} s\n", .{ name, took.toSeconds() });
        return error.TooSlow;
    }
    return checked;
}

/// Checks a text that goes over a limit: it is D09, and soon.
fn over(a: Allocator, name: []const u8, source: []const u8) !void {
    const checked = try checkSoon(a, name, source);
    errdefer std.debug.print("{s}\n", .{name});
    try testing.expect(checked.program == null);
    for (checked.diagnostics) |d| if (std.mem.eql(u8, d.code, "D09")) return;
    std.debug.print("{s}\n", .{try checked.report(a)});
    return error.NoD09;
}

fn drawing(a: Allocator, shapes: []const u8) ![]const u8 {
    return fmt(a, "<Canvas width={{400}} height={{200}} label=\"l\">{s}</Canvas>", .{shapes});
}

test "a text over 32 kb is not read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const whole = struct {
        fn f(al: Allocator, length: usize) ![]const u8 {
            const empty = (try t.card(al, "", "<Text></Text>")).len;
            return t.card(al, "", try fmt(al, "<Text>{s}</Text>", .{try t.repeat(al, "a", length - empty)}));
        }
    }.f;
    try t.expectCodes(none, try t.errors(a, try whole(a, limits.SOURCE)));
    try t.expectCodes(&.{"D09"}, try t.errors(a, try whole(a, limits.SOURCE + 1)));
}

test "deep nesting ends in an error" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const deep = struct {
        fn f(al: Allocator, open: []const u8, inner: []const u8, close: []const u8, times: usize) ![]const u8 {
            const value = try cat(al, &.{ try t.repeat(al, open, times), inner, try t.repeat(al, close, times) });
            return t.card(al, try fmt(al, "data a = {s}", .{value}), "<Text>{a}</Text>");
        }
    }.f;
    try over(a, "( )", try deep(a, "(", "1", ")", 10_000));
    try over(a, "[ ]", try deep(a, "[", "1", "]", 10_000));
    try over(a, "{ }", try deep(a, "{a:", "1", "}", 5_000));
    try over(a, "`${ }`", try deep(a, "`${", "1", "}`", 5_000));
    try over(a, "!", try deep(a, "!", "1", "", 20_000));
    try over(a, "-", try deep(a, "- ", "1", "", 10_000));
    try over(a, "+", try t.card(a, try fmt(a, "data a = 1{s}", .{try t.repeat(a, " + 1", 5_000)}), "<Text>{a}</Text>"));
    try over(a, "? :", try deep(a, "1 ? 1 : ", "1", "", 3_000));
    try over(a, ".", try t.card(a, try fmt(a, "data a = 1{s}", .{try t.repeat(a, ".a", 10_000)}), "<Text>{a}</Text>"));
    try over(a, "tags", try t.card(a, "", try cat(a, &.{ try t.repeat(a, "<Stack>", 2_000), "<Text>a</Text>", try t.repeat(a, "</Stack>", 2_000) })));
    const stacks = limits.DEPTH;
    try over(a, "parts", try t.card(a, "", try cat(a, &.{ try t.repeat(a, "<Stack>", stacks), "<Text>a</Text>", try t.repeat(a, "</Stack>", stacks) })));
}

// Where a `{ }` that cannot be read ends is not always where its reading stopped: what is between is not read again,
// or each part in another would double the work.
test "a text is not read over and over" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var each: std.heap.ArenaAllocator = .init(testing.allocator);
    defer each.deinit();
    const ends = struct {
        fn f(al: Allocator, name: []const u8, source: []const u8) !void {
            const checked = try checkSoon(al, name, source);
            errdefer std.debug.print("{s}: {d}\n", .{ name, checked.diagnostics.len });
            try testing.expect(checked.program == null);
            try testing.expect(checked.diagnostics.len <= 40);
        }
    }.f;
    for ([_][]const u8{
        // A brace in a comment, in words, and in strings.
        "<A x={/*}*/()=>",
        "<A x={//}\n()=>",
        "<A x={()=><B>}>",
        "<A x={()=><B>'}'>",
        "<A x={()=><B>`}>",
        "<A x={()=><B y=\"}\">}>",
        "<A x={()=>(<B>/*}*/}>",
        "<A x={f(`${/*`}*/()=>",
        "<A>{/*}*/f(()=><B>}",
        "{()=><A>}",
    }) |piece| {
        for ([_]usize{ 1, 2, 13, 20, 25, 39, 60, 1_000 }) |times| {
            _ = each.reset(.retain_capacity);
            const b = each.allocator();
            const text = try t.repeat(b, piece, times);
            try ends(b, piece, try fmt(b, "{s}<A>", .{text}));
            try ends(b, piece, try t.card(b, "", text));
            try ends(b, piece, try fmt(b, "let f = {s}\n<Card title=\"t\"><Text>a</Text></Card>", .{text}));
        }
    }

    // Each `{ }` is wrong at its end, and is gone over to there: many times the text, together.
    var nested = try fmt(a, "<Text>{s}</Text>", .{try t.repeat(a, "a", 30_000)});
    for (0..35) |_| nested = try fmt(a, "<A x={{()=>{s} b}}/>", .{nested});
    try over(a, "wrong at each end", try t.card(a, "", nested));
    // One is only a wrong text, as any.
    const one = try t.card(a, "", try fmt(a, "<Text x={{()=><Text>{s}</Text> b}}/>", .{try t.repeat(a, "a", 30_000)}));
    try testing.expect(!t.has(try t.errors(a, one), "D09"));
}

// What is not a calculation of its own takes steps too, however often a text has it done: looking for a name among
// many, comparing attributes, and following what is given.
test "a text is checked soon whatever it repeats" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const ends = struct {
        fn f(al: Allocator, name: []const u8, source: []const u8) !g.Checked {
            errdefer std.debug.print("{s}: {d}\n", .{ name, source.len });
            try testing.expect(source.len <= limits.SOURCE);
            return checkSoon(al, name, source);
        }
    }.f;
    // 2^16 calls of the last one, in what is checked and what is calculated.
    const twice = struct {
        fn f(al: Allocator, first_: []const u8) ![]const u8 {
            var out: std.ArrayList(u8) = .empty;
            try out.print(al, "let f0 = {s}\n", .{first_});
            for (1..17) |i| try out.print(al, "let f{d} = x => f{d}(x) + f{d}(x)\n", .{ i, i - 1, i - 1 });
            return out.items;
        }
    }.f;
    const calls = struct {
        fn f(al: Allocator, body: []const u8, declarations: []const u8) ![]const u8 {
            return t.card(al, try fmt(al, "{s}let part = () => <Stack>{s}</Stack>", .{ declarations, body }), try t.repeat(al, "{part()}", 200));
        }
    }.f;

    const functions = try many(a, 1_200, "let abcdefg# = x => 1\n");
    var source = try t.card(a, try cat(a, &.{ functions, try twice(a, "x => abcdefh(x)") }), "<Text>{f16(1)}</Text>");
    try testing.expect((try ends(a, "a function there is not", source)).program == null);
    const long = try t.repeat(a, "a", 20_000);
    source = try t.card(a, try twice(a, try fmt(a, "x => {s}(x)", .{long})), "<Text>{f16(1)}</Text>");
    try testing.expect((try ends(a, "a long name there is not", source)).program == null);

    source = try t.card(a, try many(a, 1_300, "let abcd# = 1\n"), try fmt(a, "<Text>{s}</Text>", .{try many(a, 1_000, "{abce#}")}));
    try testing.expect((try ends(a, "names there are not", source)).program == null);

    source = try calls(a, try t.repeat(a, "<Text abc=\"1\">a</Text>", 500), "");
    try testing.expect((try ends(a, "attributes there are not", source)).program == null);
    source = try calls(a, try fmt(a, "<Text {s}>a</Text>", .{try t.repeat(a, "a ", 12_000)}), "");
    try testing.expect((try ends(a, "an attribute many times", source)).program == null);
    source = try calls(a, try t.repeat(a, "<Slidr />", 2_000), "");
    try testing.expect((try ends(a, "parts there are not", source)).program == null);
    source = try calls(a, try t.repeat(a, "<Slider bind={n} label=\"n\" min={0} max={9} />", 400), "state n = 1\n");
    try testing.expect((try ends(a, "inputs of one state", source)).program == null);
    source = try calls(a, try t.repeat(a, "<Send text={long}>a</Send>", 300), try fmt(a, "data long = \"{s}\"\n", .{long}));
    try testing.expect((try ends(a, "a long text to send", source)).program == null);

    // Many given at once: each of them is looked for among all.
    var names_: std.ArrayList([]const u8) = .empty;
    for (0..1_500) |i| try names_.append(a, try fmt(a, "p{d}", .{i}));
    const given = try std.mem.join(a, ",", blk: {
        const ones = try a.alloc([]const u8, names_.items.len);
        @memset(ones, "1");
        break :blk ones;
    });
    var last: std.ArrayList([]const u8) = .empty;
    for (0..1_000) |i| try last.append(a, names_.items[names_.items.len - 1 - i]);
    source = try t.card(
        a,
        try fmt(a, "let f = ({s}) => count([{s}])\n", .{ try std.mem.join(a, ",", names_.items), try std.mem.join(a, ",", last.items) }),
        try fmt(a, "<Text>{s}</Text>", .{try t.repeat(a, try fmt(a, "{{f({s})}}", .{given}), 3)}),
    );
    _ = try ends(a, "many names in a function", source);
    _ = try ends(a, "states", try t.card(a, try many(a, 1_500, "state a# = 1\n"), "<Text>a</Text>"));
    _ = try ends(a, "data", try t.card(a, try many(a, 1_500, "data a# = [1]\n"), "<Text>a</Text>"));

    // Each value sent hangs on the one before it, twice.
    var texts: std.ArrayList(u8) = .empty;
    try texts.appendSlice(a, "let t0 = \"\"\n");
    for (1..701) |i| try texts.print(a, "let t{d} = 1 > 2 ? `${{t{d}}}${{t{d}}}` : \"a\"\n", .{ i, i - 1, i - 1 });
    const checked = try ends(a, "a text that may be empty", try t.card(a, texts.items, "<Send text={t700}>a</Send>"));
    if (checked.program == null) std.debug.print("{s}\n", .{try checked.report(a)});
    try testing.expect(checked.program != null);
}

// The comments and strings in a `{ }` that cannot be read are not where it ends: what is after it is read as it is.
test "what is after a wrong value is still checked" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "1 + /*}*/", "1 + // }\n", "\"}\" +", "`}` +", "f(/* \" */ 1 +" }) |wrong| {
        errdefer std.debug.print("{s}\n", .{wrong});
        const text = try t.card(a, "", try fmt(a, "<Text>{{{s}}}</Text><Buton>a</Buton>", .{wrong}));
        try t.expectCodes(&.{ "S03", "T08" }, try t.errors(a, text));
    }
}

// A text wrong all over keeps no more problems than it can say, and an error is not lost among warnings.
test "a text wrong all over is told soon" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const wrong = try t.repeat(a, "<A b c=1 />", 2_900);
    const checked = try g.check(a, try t.card(a, "", wrong));
    try testing.expect(checked.program == null);
    try testing.expectEqual(@as(usize, 40), checked.diagnostics.len);

    // Each data is not used (D11); the last line is wrong.
    const unused = try many(a, 1_500, "data a# = 1\n");
    try t.expectCodes(&.{"T09"}, try t.errors(a, try t.card(a, unused, "<Text color=\"red\">a</Text>")));
}

test "calculations that would not end do" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Each calls the one before it twice: 2^40 calls.
    var doubling: std.ArrayList(u8) = .empty;
    try doubling.appendSlice(a, "let f0 = x => x + 1\n");
    for (1..41) |i| try doubling.print(a, "let f{d} = x => f{d}(x) + f{d}(x)\n", .{ i, i - 1, i - 1 });
    try over(a, "functions", try t.card(a, doubling.items, "<Text>{f40(1)}</Text>"));

    const nested = "count(range(0, 1000).map(a => count(range(0, 1000).map(b => count(range(0, 1000).map(c => a + b + c))))))";
    try over(a, "lists of lists", try t.card(a, "", "<Text>{" ++ nested ++ "}</Text>"));

    var text: std.ArrayList(u8) = .empty;
    var list: std.ArrayList(u8) = .empty;
    var other: std.ArrayList(u8) = .empty;
    try text.appendSlice(a, "data t0 = \"0123456789\"\n");
    try list.appendSlice(a, "data l0 = [1]\n");
    try other.appendSlice(a, "data m0 = [1]\n");
    for (1..41) |i| try text.print(a, "let t{d} = `${{t{d}}}${{t{d}}}`\n", .{ i, i - 1, i - 1 });
    for (1..15) |i| {
        for ([_]struct { *std.ArrayList(u8), []const u8 }{ .{ &list, "l" }, .{ &other, "m" } }) |each| {
            const out, const name = each;
            var inner: std.ArrayList([]const u8) = .empty;
            for (0..12) |_| try inner.append(a, try fmt(a, "{s}{d}", .{ name, i - 1 }));
            try out.print(a, "let {s}{d} = [{s}]\n", .{ name, i, try std.mem.join(a, ", ", inner.items) });
        }
    }
    try over(a, "a text that doubles", try t.card(a, text.items, "<Text>{t40}</Text>"));
    try over(a, "a list in words", try t.card(a, list.items, "<Text>{join(l14)}</Text>"));
    try over(a, "lists compared", try t.card(a, try cat(a, &.{ list.items, other.items }), "<If test={l14 == m14}><Text>a</Text></If>"));
    try over(a, "a list as JSON", try t.card(a, list.items, "<DataTable source=\"s\" columns={l14} rows={[]} />"));

    try over(a, "range", try t.card(a, "", "<Text>{count(range(0, 1e9))}</Text>"));
    try over(a, "a small step", try t.card(a, "", "<Text>{count(range(0, 1, 1e-300))}</Text>"));
    try over(a, "values in values", try t.card(a, "let l = range(0, 40).scan([], (a, i) => [a])", "<Text>{count(l)}</Text>"));
}

// Whether a shape is the chosen one is asked as `==` is: step by step.
test "what a shape gives is compared within the steps" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var lists: std.ArrayList(u8) = .empty;
    try lists.appendSlice(a, "data l0 = [1]\ndata m0 = [1]\n");
    for (1..15) |i| {
        for ([_][]const u8{ "l", "m" }) |name| {
            var inner: std.ArrayList([]const u8) = .empty;
            for (0..12) |_| try inner.append(a, try fmt(a, "{s}{d}", .{ name, i - 1 }));
            try lists.print(a, "data {s}{d} = [{s}]\n", .{ name, i, try std.mem.join(a, ", ", inner.items) });
        }
    }
    const circle = try drawing(a, "<Circle x={9} y={9} r={1} bind={s} value={m13} />");
    const text = try t.card(a, try fmt(a, "{s}state s = l14", .{lists.items}), try fmt(a, "{s}<Text>{{count(s)}}</Text>", .{circle}));
    try over(a, "a list of lists that is pressed", text);
}

// A unit is copied for each number: only a short one is taken, wherever it is given.
test "a long unit is not copied for each number" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const long = try fmt(a, "data u = \"{s}\"", .{try t.repeat(a, "あ", 10_000)});
    const calls = "count(range(0, 1000).map(i => range(0, 60).map(j => format(j, u))))";
    try over(a, "format", try t.card(a, long, "<Text>{" ++ calls ++ "}</Text>"));
    const currency = try std.mem.replaceOwned(u8, a, calls, "format(j, u)", "format(j, { style: \"currency\", currency: u })");
    try over(a, "a currency", try t.card(a, long, try fmt(a, "<Text>{{{s}}}</Text>", .{currency})));
    try over(a, "a Value", try t.card(a, long, "<Value label=\"v\" value={1} format={u} />"));
    try over(a, "a Value's record", try t.card(a, long, "<Value label=\"v\" value={1} format={{ unit: u }} />"));
    const slider = "<Slider bind={n} label=\"n\" min={0} max={9} unit={u} /><Text>{n}</Text>";
    try over(a, "a Slider", try t.card(a, try fmt(a, "{s}\nstate n = 1", .{long}), slider));

    const unit = struct {
        fn f(al: Allocator, length: usize) ![]const []const u8 {
            return t.errors(al, try t.card(al, "", try fmt(al, "<Text>{{format(1, \"{s}\")}}</Text>", .{try t.repeat(al, "あ", length)})));
        }
    }.f;
    try t.expectCodes(none, try unit(a, limits.UNIT));
    try t.expectCodes(&.{"D09"}, try unit(a, limits.UNIT + 1));
}

// Texts are shared in a tree, but whoever shows it copies each: together they stay within TEXT.
test "a text shown over and over is an error" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const long = try fmt(a, "data t = \"{s}\"", .{try t.repeat(a, "あ", 9_000)});
    const each = struct {
        fn f(al: Allocator, inner: []const u8) ![]const u8 {
            return fmt(al, "<Each of={{range(0, 200)}} as=\"i\">{s}</Each>", .{inner});
        }
    }.f;
    try over(a, "texts", try t.card(a, long, try each(a, "<Text>{t}</Text>")));
    try over(a, "words side by side", try t.card(a, long, try fmt(a, "<Text>{s}</Text>", .{try t.repeat(a, "{t}", 200)})));
    try over(a, "a node of words", try t.card(a, long, try t.repeat(a, "{t}", 200)));
    try over(a, "labels", try t.card(a, long, try each(a, "<Badge>{t}</Badge>")));
    try over(a, "shapes", try t.card(a, long, try drawing(a, try each(a, "<Label x={9} y={9}>{t}</Label>"))));
    const table = "<DataTable source=\"s\" columns={[{ key: \"a\" }]} rows={range(0, 200).map(i => ({ a: t }))} />";
    try over(a, "a table", try t.card(a, long, table));
    const options = try each(a, "<Option value={i} label={`${i}`} note={t} />");
    const select = try fmt(a, "<Select bind={{n}} label=\"n\">{s}</Select><Text>{{n}}</Text>", .{options});
    try over(a, "options", try t.card(a, try fmt(a, "{s}\nstate n = 0", .{long}), select));
}

fn expectStopped(a: Allocator, p: g.Program, state: *g.State) !g.Stopped {
    return switch (try p.run(a, state, &.{})) {
        .ok => error.NotStopped,
        .stopped => |s| s,
    };
}

// What the person writes counts too, and leaves the values as they were.
test "what is written is not shown over and over" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const text = try t.card(a, "state t = \"\"", "<Field bind={t} label=\"t\" /><Each of={range(0, 100)} as=\"i\"><Text>{i}{t}</Text></Each>");
    const program = try t.program(a, text);
    var state = try program.start(a);
    try state.set("t", Value.str(try t.repeat(a, "a", limits.STATE_TEXT)));
    const stopped = try expectStopped(a, program, &state);
    try testing.expect(stopped.reason == .text and stopped.reason.text.most_kb == 256);
    try state.set("t", Value.str("a"));
    _ = try t.run(a, program, &state);
}

// Near the limit, the words are about as long as what the tree has.
test "the words of a tree are as short as its texts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const long = try fmt(a, "data t = \"{s}\"", .{try t.repeat(a, "あ", 9_000)});
    // Each of 1000 columns is the same one.
    const table = "<DataTable source=\"s\" columns={range(0, 1000).map(i => ({ key: \"a\" }))} rows={range(0, 5).map(i => ({ a: t }))} />";
    for ([_][]const u8{ table, "<Each of={range(0, 5)} as=\"i\"><Text>{t}</Text></Each>" }) |body| {
        const said = try t.words(a, try t.first(a, try t.card(a, long, body)));
        try testing.expect(said.len < 2 * limits.TEXT);
    }
}

// A warning says which words it is of, and not all of them.
test "a message does not repeat a long text" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const label = try fmt(a, "<Label x={{9}} y={{9}}>{s}</Label>", .{try t.repeat(a, "あ", 5_000)});
    const checked = try g.check(a, try t.card(a, "", try drawing(a, label)));
    try testing.expect(checked.program != null);
    try testing.expect(t.has(try t.codes(a, checked, .warning), "D13"));
    for (checked.diagnostics) |d| try testing.expect(txt.count(d.message) < 200);
}

// Records of many fields are compared as the checker reads them, too.
test "records of many fields are checked soon" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const record = struct {
        fn f(al: Allocator, name: []const u8) ![]const u8 {
            var fields: std.ArrayList([]const u8) = .empty;
            for (0..900) |i| try fields.append(al, try fmt(al, "{s}{d}:1", .{ name, i }));
            return fmt(al, "data {s} = {{ {s} }}", .{ name, try std.mem.join(al, ",", fields.items) });
        }
    }.f;
    const list = try t.repeat(a, "a,b,", 1_500);
    const source = try t.card(a, try fmt(a, "{s}\n{s}\ndata l = [{s}]", .{ try record(a, "a"), try record(a, "b"), list }), "<Text>{count(l)}</Text>");
    try over(a, "records", source);
}

test "a function cannot call itself" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const text = try t.card(a, "let f = x => x > 0 ? f(x - 1) : 0", "<Text>{f(3)}</Text>");
    try t.expectCodes(&.{"T04"}, try t.errors(a, text));
    const two = try t.card(a, "let f = x => g(x)\nlet g = x => f(x)", "<Text>{f(3)}</Text>");
    try testing.expect(t.has(try t.errors(a, two), "T04"));
}

test "trees over the limits are errors" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const each = struct {
        fn f(al: Allocator, count: usize, inner: []const u8) ![]const u8 {
            return fmt(al, "<Each of={{range(0, {d})}} as=\"i\">{s}</Each>", .{ count, inner });
        }
    }.f;
    try over(a, "parts", try t.card(a, "", try each(a, 200, "<Text>a</Text><Text>b</Text>")));
    try over(a, "shapes", try t.card(a, "", try drawing(a, try each(a, 200, try t.repeat(a, "<Circle x={9} y={9} r={1} />", 5)))));
    const dot = "let dot = i => <Text>a</Text>";
    try over(a, "functions in a repetition", try t.card(a, dot, try each(a, 150, "{dot(i)}{dot(i)}")));
    const sound = struct {
        fn f(al: Allocator, notes: []const u8) ![]const u8 {
            return t.card(al, "state p = false", try fmt(al, "<Sound bind={{p}} label=\"a\">{s}</Sound>", .{notes}));
        }
    }.f;
    try over(a, "a long sound", try sound(a, "<Note pitch=\"C4\" at={29} length={2} />"));
    try over(a, "many notes", try sound(a, try each(a, 200, try t.repeat(a, "<Note pitch=\"C4\" length={0.1} />", 3))));
    const sends = try t.card(a, "", try each(a, 3, "<Send text={`${i}`} style=\"secondary\">a</Send>"));
    try over(a, "buttons in a repetition", sends);
}

// At its limits a text is still shown.
test "trees at the limits are shown" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const shapes = try fmt(a, "<Each of={{range(0, 200)}} as=\"i\">{s}</Each>", .{try t.repeat(a, "<Circle x={9} y={9} r={1} />", 4)});
    var tree = try t.first(a, try t.card(a, "", try drawing(a, shapes)));
    try testing.expectEqual(@as(usize, limits.SHAPES), tree.nodes[0].part.canvas.shapes.len);
    // 399 and the card.
    const texts = "<Each of={range(0, 199)} as=\"i\"><Text>a</Text><Text>b</Text></Each><Text>c</Text>";
    tree = try t.first(a, try t.card(a, "", texts));
    try testing.expectEqual(@as(usize, limits.NODES), tree.nodes.len);
}

// A limit that only some value of the person's meets is found when the text is checked.
test "what a value makes too large is found by the check" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const path = try drawing(a, "<Path points={range(0, n * 2).map(i => ({ x: i, y: i }))} />");
    const slider = "<Slider bind={n} label=\"数\" min={1} max={900} />";
    const text = try t.card(a, "state n = 1", try cat(a, &.{ slider, path }));
    const checked = try g.check(a, text);
    try testing.expect(checked.program == null);
    const found = checked.diagnostics[0];
    try testing.expectEqualStrings("D09", found.code);
    try testing.expect(t.contains(found.message, "数が 900 のとき"));
}

test "what is left out of a repetition is said" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const list = try t.card(a, "data all = range(0, 250)", "<Each of={all} as=\"i\"><Text>{i}</Text></Each>");
    const checked = try g.check(a, list);
    const warned = for (checked.diagnostics) |d| {
        if (std.mem.eql(u8, d.code, "D18")) break d;
    } else return error.NoWarning;
    try testing.expect(t.contains(warned.message, "50 件"));
    var tree = try t.first(a, list);
    try testing.expectEqual(@as(usize, limits.ITEMS + 2), tree.nodes.len);
    const said = try t.words(a, tree);
    try testing.expect(std.mem.endsWith(u8, said, "199\nほか 50 件は省いています"));

    const shapes = try t.card(a, "", try drawing(a, "<Each of={range(0, 2)} as=\"a\"><Each of={range(0, 203)} as=\"i\"><Circle x={9} y={9} r={1} /></Each></Each>"));
    try t.expectCodes(&.{"D18"}, try t.warnings(a, shapes));
    tree = try t.first(a, shapes);
    const canvas = tree.nodes[0].part.canvas;
    try testing.expectEqual(@as(usize, 400), canvas.shapes.len);
    try testing.expectEqual(@as(usize, 6), canvas.omitted);
    try testing.expect(t.contains(try t.words(a, tree), "ほか 6 件は省いています"));

    const select = try t.card(a, "state n = 0", "<Select bind={n} label=\"n\"><Each of={range(0, 230)} as=\"i\"><Option value={i} /></Each></Select><Text>{n}</Text>");
    try t.expectCodes(&.{"D18"}, try t.warnings(a, select));
    const program = try t.program(a, select);
    var state = try program.start(a);
    // One that is left out is not gone.
    try state.set("n", Value.num(220.0));
    tree = try t.run(a, program, &state);
    const choices = tree.nodes[0].part.select;
    try testing.expectEqual(@as(usize, 200), choices.options.len);
    try testing.expectEqual(@as(usize, 30), choices.omitted);
    try testing.expectEqual(@as(?f64, 220.0), state.get("n").?.asNumber());
}

// Sizes and places an app would overflow on are held.
test "numbers of a drawing are finite and held" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const shape = "<Circle x={1e300} y={0 / 0} r={-5} opacity={9} />";
    const tree = try t.first(a, try t.card(a, "", try drawing(a, shape)));
    const first_ = tree.nodes[0].part.canvas.shapes[0];
    const c = first_.form.circle;
    try testing.expectEqual([4]f64{ 1e7, 0.0, 0.0, 1.0 }, [4]f64{ c.x, c.y, c.r, first_.opacity });
}

// A calculation that a value makes too long stops, and leaves the values as they were.
test "a run that stops leaves the state as it was" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const text = try t.card(
        a,
        "state n = 1\nstate pick = \"a\"\nstate m = 1\nlet long = range(0, n).map(a => count(range(0, n)))",
        "<Field bind={n} label=\"n\" /><Field bind={m} label=\"m\" /><Text>{sum(long)}{m}{pick}</Text>\n" ++
            "<Select bind={pick} label=\"p\">\n" ++
            "<Option value=\"a\" /><Each of={m == 1 ? [\"b\"] : []} as=\"o\"><Option value={o} /></Each>\n" ++
            "</Select>",
    );
    const program = try t.program(a, text);
    var state = try program.start(a);
    try state.set("pick", Value.str("b"));
    _ = try t.run(a, program, &state);
    // Now "b" is gone, which the run would mend; but it stops.
    try state.set("m", Value.num(2.0));
    try state.set("n", Value.num(1000.0));
    const before = try json.stringifyAlloc(a, try state.toJson(a));
    const stopped = try expectStopped(a, program, &state);
    try testing.expect(stopped.reason == .steps and stopped.reason.steps.most == 200_000);
    try testing.expectEqualStrings(before, try json.stringifyAlloc(a, try state.toJson(a)));
    try testing.expectEqualStrings("b", state.get("pick").?.asText().?);
    // And with a value it can calculate with, it goes on.
    try state.set("n", Value.num(2.0));
    _ = try t.run(a, program, &state);
    try testing.expectEqualStrings("a", state.get("pick").?.asText().?);
}

// An app says why a card stands in the person's language: by its kind and what goes into the words. The agent is told
// the same in words.
test "why a run stops is told by its kind" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const stops = struct {
        fn f(al: Allocator, declarations: []const u8, body: []const u8, n: f64, reason: g.StopReason, code: []const u8, message: []const u8) !void {
            const text = try t.card(
                al,
                try fmt(al, "state n = 1\n{s}", .{declarations}),
                try fmt(al, "<Field bind={{n}} label=\"n\" />{s}", .{body}),
            );
            const program = try t.program(al, text);
            var state = try program.start(al);
            _ = try t.run(al, program, &state);
            try state.set("n", Value.num(n));
            const stopped = try expectStopped(al, program, &state);
            try testing.expectEqualDeep(reason, stopped.reason);
            try testing.expectEqualStrings(code, stopped.diagnostic.code);
            try testing.expectEqualStrings(message, stopped.diagnostic.message);
        }
    }.f;
    const count = struct {
        fn f(al: Allocator, list: []const u8) ![]const u8 {
            return fmt(al, "<Text>{{count({s})}}</Text>", .{list});
        }
    }.f;
    const each = struct {
        fn f(al: Allocator, inner: []const u8) ![]const u8 {
            return fmt(al, "<Each of={{range(0, n)}} as=\"i\">{s}</Each>", .{inner});
        }
    }.f;

    const squares = try count(a, "range(0, n).map(a => count(range(0, n)))");
    try stops(a, "", squares, 1000.0, .{ .steps = .{ .most = 200_000 } }, "D09", "計算が多すぎます（200,000 歩まで）。");

    // As deep as the check lets through: 128, two for each function.
    var deep: std.ArrayList(u8) = .empty;
    try deep.appendSlice(a, "let f0 = x => x\n");
    for (1..64) |i| try deep.print(a, "let f{d} = x => f{d}(x) + 0\n", .{ i, i - 1 });
    const call = "<Text>{n > 1 ? f63(1) : 0}</Text>";
    try stops(a, deep.items, call, 2.0, .calls, "D09", "式が込み入りすぎています。");

    try stops(a, "", try count(a, "range(0, n)"), 1001.0, .{ .range = .{ .most = 1000 } }, "D09", "range( ) で作れるのは 1000 個までです。");

    // The first gives one more than it goes over.
    const twice = try count(a, "range(0, n).scan(0, (a, i) => a + i).scan(0, (a, i) => a + i)");
    try stops(a, "", twice, 1000.0, .{ .scan = .{ .most = 1000 } }, "D09", ".scan( ) でくり返せるのは 1000 回までです。");

    const nested = try count(a, "range(0, n).scan([], (a, i) => [a])");
    try stops(a, "", nested, 40.0, .{ .nesting = .{ .most = 16 } }, "D09", "値の入れ子が深すぎます（16 段まで）。");

    const unit = "<Text>{format(1, join(range(0, n)))}</Text>";
    try stops(a, "", unit, 100.0, .{ .unit = .{ .most = 40 } }, "D09", "単位が長すぎます（40 字まで）。");

    const long = try fmt(a, "data t = \"{s}\"", .{try t.repeat(a, "a", 9_000)});
    try stops(a, long, try each(a, "<Text>{t}</Text>"), 100.0, .{ .text = .{ .most_kb = 256 } }, "D09", "画面に出す文字が多すぎます（合わせて 256 KB まで）。");

    try stops(a, "", try each(a, "<Text>a</Text><Text>b</Text>"), 200.0, .{ .parts = .{ .most = 400 } }, "D09", "部品が多すぎます（400 個まで）。");

    try stops(a, "let dot = i => <Text>a</Text>", try each(a, "{dot(i)}{dot(i)}"), 150.0, .{ .part_calls = .{ .most = 200 } }, "D09", "部品を返す関数を使いすぎています（200 回まで）。");

    try stops(a, "", try each(a, "<Send text={`${i}`} style=\"secondary\">a</Send>"), 3.0, .{ .sends = .{ .most = 2 } }, "D09", "会話に送るボタンは 2 つまでです。");

    const slider = "<Slider bind={m} label=\"m\" min={0} max={n} /><Text>{m}</Text>";
    try stops(a, "state m = 1", slider, 1e16, .{ .bounds = .{ .most = limits.RANGE } }, "D09", "範囲が大きすぎます（-9,007,199,254,740,991〜9,007,199,254,740,991 まで）。");

    const boxes = try fmt(a, "{s}<Text>{{on}}</Text>", .{try each(a, "<Checkbox bind={on} label=\"on\" />")});
    try stops(a, "state on = false", boxes, 2.0, .{ .shared_input = .{ .name = "on" } }, "T10", "「on」に 2 つの部品がつながっています。");

    const shapes = try drawing(a, try each(a, try t.repeat(a, "<Circle x={9} y={9} r={1} />", 5)));
    try stops(a, "", shapes, 200.0, .{ .shapes = .{ .most = 800 } }, "D09", "絵の形が多すぎます（800 個まで）。");

    const sound = "<Sound bind={p} label=\"a\"><Note pitch=\"C4\" at={n} length={2} /></Sound>";
    try stops(a, "state p = false", sound, 29.0, .{ .sound = .{ .notes = 400, .seconds = 30.0 } }, "D09", "音が長すぎます（400 音、30 秒まで）。");
}

// A function takes a few names, each once.
test "a function takes a few names" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn f(al: Allocator, names_: []const []const u8) ![]const []const u8 {
            const ones = try al.alloc([]const u8, names_.len);
            @memset(ones, "1");
            const given = try std.mem.join(al, ", ", ones);
            const text = try t.card(
                al,
                try fmt(al, "let f = ({s}) => p0", .{try std.mem.join(al, ", ", names_)}),
                try fmt(al, "<Text>{{f({s})}}</Text>", .{given}),
            );
            return t.errors(al, text);
        }
    }.f;
    var names_: std.ArrayList([]const u8) = .empty;
    for (0..limits.PARAMETERS + 1) |i| try names_.append(a, try fmt(a, "p{d}", .{i}));
    try t.expectCodes(none, try of(a, names_.items[0..limits.PARAMETERS]));
    try testing.expect(t.has(try of(a, names_.items), "D09"));
    try t.expectCodes(&.{"T05"}, try of(a, &.{ "p0", "p0" }));
}

/// The first part of the tree a text starts with.
fn firstOf(a: Allocator, text: []const u8) !g.tree.Part {
    return (try t.first(a, text)).nodes[0].part;
}

// The options of an input and the series of a plot are no more than the items of a repetition, however they are
// repeated: the rest is counted.
test "a part holds no more than the items of a repetition" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const each = struct {
        fn f(al: Allocator, inner: []const u8) ![]const u8 {
            return fmt(al, "<Each of={{range(0, 50)}} as=\"i\"><Each of={{range(0, 50)}} as=\"j\">{s}</Each></Each>", .{inner});
        }
    }.f;
    const options = try each(a, "<Option value={i * 50 + j} />");
    for ([_][]const u8{ "Select", "Segment", "Checklist" }) |part| {
        errdefer std.debug.print("{s}\n", .{part});
        const first_: []const u8 = if (std.mem.eql(u8, part, "Checklist")) "[]" else "0";
        const text = try t.card(
            a,
            try fmt(a, "state n = {s}", .{first_}),
            try fmt(a, "<{s} bind={{n}} label=\"n\">{s}</{s}><Text>{{join([n])}}</Text>", .{ part, options, part }),
        );
        try testing.expect(t.has(try t.warnings(a, text), "D18"));
        const count: usize, const omitted: usize = switch (try firstOf(a, text)) {
            .select, .segment => |p| .{ p.options.len, p.omitted },
            .checklist => |p| .{ p.options.len, p.omitted },
            else => return error.NotAnInput,
        };
        try testing.expectEqual(@as(usize, limits.ITEMS), count);
        try testing.expectEqual(@as(usize, 2_500 - limits.ITEMS), omitted);
    }
    const series = try each(a, "<Series points={[{ x: 1, y: 2 }]} />");
    const plot = (try firstOf(a, try t.card(a, "", try fmt(a, "<Plot label=\"l\">{s}</Plot>", .{series})))).plot;
    try testing.expectEqual(@as(usize, limits.ITEMS), plot.series.len);
    try testing.expectEqual(@as(usize, 2_500 - limits.ITEMS), plot.omitted);
}
