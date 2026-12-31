// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The trees of revision 2, held against parts-2.wit itself: a part added there and forgotten here fails
//! (wasm-host/src/tree_2/tests.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const Why = @import("../../base/why.zig").Why;
const protocol = @import("../../proto/protocol.zig");
const tree = @import("tree.zig");

const testing = std.testing;

fn wit(arena: Allocator) ![]const u8 {
    return fs.readFile(arena, testing.io, "../wasm-host/wit/parts-2.wit");
}

const Body = struct { kind: []const u8, name: []const u8, lines: []const []const u8 };

/// Each record, variant and enum of the WIT: its name, and its lines without the comments.
fn bodies(arena: Allocator) ![]const Body {
    var out: std.ArrayList(Body) = .empty;
    var lines: std.ArrayList([]const u8) = .empty;
    var head: ?struct { []const u8, []const u8 } = null;
    var all = std.mem.splitScalar(u8, try wit(arena), '\n');
    while (all.next()) |raw| {
        const line = std.mem.trim(u8, raw, " \t\r");
        if (line.len == 0 or std.mem.startsWith(u8, line, "//") or std.mem.startsWith(u8, line, "@")) continue;
        if (head) |h| {
            if (std.mem.eql(u8, line, "}")) {
                try out.append(arena, .{ .kind = h[0], .name = h[1], .lines = try lines.toOwnedSlice(arena) });
                head = null;
            } else try lines.append(arena, std.mem.trimEnd(u8, line, ","));
            continue;
        }
        for ([_][]const u8{ "record", "variant", "enum" }) |kind| {
            if (std.mem.startsWith(u8, line, kind) and line.len > kind.len and line[kind.len] == ' ' and
                std.mem.endsWith(u8, line, " {"))
            {
                head = .{ kind, line[kind.len + 1 .. line.len - 2] };
            }
        }
    }
    try testing.expect(out.items.len > 0);
    return out.items;
}

fn find(all: []const Body, name: []const u8) ?Body {
    for (all) |b| if (std.mem.eql(u8, b.name, name)) return b;
    return null;
}

/// A part for each field of the WIT that names nodes, which holds `@` there ("~" is the node before it).
/// "view-header.actions" is the tree's own.
const holders = [_][2][]const u8{
    .{ "stack.children", "{\"tag\":\"stack\",\"val\":{\"direction\":\"column\",\"gap\":\"medium\",\"align\":\"stretch\",\"spread\":false,\"children\":[@]}}" },
    .{ "split.main", "{\"tag\":\"split\",\"val\":{\"main\":@,\"side\":~,\"side-first\":true,\"narrow\":\"side-above\"}}" },
    .{ "split.side", "{\"tag\":\"split\",\"val\":{\"main\":~,\"side\":@,\"side-first\":true,\"narrow\":\"side-above\"}}" },
    .{ "scroll-area.child", "{\"tag\":\"scroll\",\"val\":{\"follow-end\":true,\"child\":@}}" },
    .{ "section.trailing", "{\"tag\":\"section\",\"val\":{\"title\":\"s\",\"trailing\":[@],\"children\":[]}}" },
    .{ "section.children", "{\"tag\":\"section\",\"val\":{\"title\":\"s\",\"trailing\":[],\"children\":[@]}}" },
    .{ "card.menu", "{\"tag\":\"card\",\"val\":{\"tone\":\"merged\",\"menu\":@,\"selected\":true,\"children\":[]}}" },
    .{ "card.children", "{\"tag\":\"card\",\"val\":{\"tone\":\"merged\",\"selected\":true,\"children\":[@]}}" },
    .{ "empty.actions", "{\"tag\":\"empty\",\"val\":{\"title\":\"e\",\"actions\":[@]}}" },
    .{ "callout.children", "{\"tag\":\"callout\",\"val\":{\"tone\":\"warning\",\"children\":[@],\"actions\":[]}}" },
    .{ "callout.actions", "{\"tag\":\"callout\",\"val\":{\"tone\":\"warning\",\"children\":[],\"actions\":[@]}}" },
    .{ "popover.children", "{\"tag\":\"popover\",\"val\":{\"label\":\"p\",\"style\":\"secondary\",\"disabled\":true,\"stay-open\":true,\"children\":[@]}}" },
    .{ "tab.child", "{\"tag\":\"tabs\",\"val\":{\"tabs\":[{\"id\":\"a\",\"label\":\"A\",\"child\":@}],\"selected\":\"a\"}}" },
    .{ "disclosure.trailing", "{\"tag\":\"disclosure\",\"val\":{\"summary\":\"s\",\"trailing\":[@],\"open\":true,\"children\":[]}}" },
    .{ "disclosure.children", "{\"tag\":\"disclosure\",\"val\":{\"summary\":\"s\",\"trailing\":[],\"open\":true,\"children\":[@]}}" },
    .{ "dialog.children", "{\"tag\":\"dialog\",\"val\":{\"title\":\"d\",\"wide\":true,\"children\":[@],\"actions\":[]}}" },
    .{ "dialog.actions", "{\"tag\":\"dialog\",\"val\":{\"title\":\"d\",\"wide\":true,\"children\":[],\"actions\":[@]}}" },
    .{ "form.children", "{\"tag\":\"form\",\"val\":{\"children\":[@],\"submits\":[],\"trailing\":[],\"submit-on\":\"mod-enter\",\"disabled\":false,\"busy\":true,\"reset\":true}}" },
    .{ "form.trailing", "{\"tag\":\"form\",\"val\":{\"children\":[],\"submits\":[],\"trailing\":[@],\"submit-on\":\"mod-enter\",\"disabled\":false,\"busy\":true,\"reset\":true}}" },
    .{ "part.rows", "{\"tag\":\"rows\",\"val\":[@]}" },
    .{ "row.meta", "{\"tag\":\"row\",\"val\":{\"title\":\"r\",\"wrap\":true,\"meta\":[@],\"trailing\":[],\"children\":[],\"selected\":false}}" },
    .{ "row.trailing", "{\"tag\":\"row\",\"val\":{\"title\":\"r\",\"wrap\":true,\"meta\":[],\"trailing\":[@],\"children\":[],\"selected\":false}}" },
    .{ "row.children", "{\"tag\":\"row\",\"val\":{\"title\":\"r\",\"wrap\":true,\"meta\":[],\"trailing\":[],\"children\":[@],\"selected\":false}}" },
    .{ "row.menu", "{\"tag\":\"row\",\"val\":{\"title\":\"r\",\"wrap\":true,\"meta\":[],\"trailing\":[],\"children\":[],\"menu\":@,\"selected\":false}}" },
    .{ "table.rows", "{\"tag\":\"table\",\"val\":{\"columns\":[{\"label\":\"c\",\"numeric\":true}],\"rows\":[[@]]}}" },
    .{ "board-column.trailing", "{\"tag\":\"board\",\"val\":{\"columns\":[{\"id\":\"t\",\"title\":\"T\",\"trailing\":[@],\"cards\":[]}]}}" },
    .{ "board-column.cards", "{\"tag\":\"board\",\"val\":{\"columns\":[{\"id\":\"t\",\"title\":\"T\",\"trailing\":[],\"cards\":[@]}]}}" },
    .{ "group.children", "{\"tag\":\"group\",\"val\":{\"id\":\"g\",\"title\":\"G\",\"collapsed\":true,\"children\":[@]}}" },
};

const menu =
    "{\"part\":{\"tag\":\"menu\",\"val\":{\"label\":\"m\",\"style\":\"ghost\",\"disabled\":false,\"entries\":[{\"tag\":\"divider\"}]}},\"hints\":[]}";
const plain_text =
    "{\"part\":{\"tag\":\"text\",\"val\":{\"text\":\"a\",\"style\":\"normal\",\"tone\":\"neutral\",\"selectable\":true}},\"hints\":[]}";

fn holder(arena: Allocator, template: []const u8, at: u32) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (template) |ch| switch (ch) {
        '@' => try out.print(arena, "{d}", .{at}),
        '~' => try out.print(arena, "{d}", .{at -% 1}),
        else => try out.append(arena, ch),
    };
    return out.items;
}

/// [a menu, a menu, the part], with a head that holds `header`.
fn inTree(arena: Allocator, template: []const u8, at: u32, header: ?u32) !json.Value {
    const part = try holder(arena, template, at);
    const head = if (header) |h|
        try std.fmt.allocPrint(arena, ",\"header\":{{\"title\":\"t\",\"actions\":[{d}]}}", .{h})
    else
        "";
    return json.parse(arena, try std.fmt.allocPrint(
        arena,
        "{{\"nodes\":[{s},{s},{{\"part\":{s},\"hints\":[]}}]{s},\"fill\":false}}",
        .{ menu, menu, part, head },
    ));
}

fn failsWith(arena: Allocator, t: json.Value, needle: []const u8) !void {
    var why: Why = .{};
    try testing.expectError(error.Failed, tree.check2(arena, t, &why));
    errdefer std.debug.print("{s}\n", .{why.text});
    try testing.expect(std.mem.indexOf(u8, why.text, needle) != null);
}

test "every place that holds nodes is counted" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    // The fields of the WIT that name nodes.
    var in_wit: std.StringHashMapUnmanaged(void) = .empty;
    for (try bodies(arena)) |b| {
        if (std.mem.eql(u8, b.kind, "enum")) continue;
        for (b.lines) |f| {
            if (std.mem.indexOf(u8, f, "node-id") == null) continue;
            const field = f[0..std.mem.indexOfAny(u8, f, ":(").?];
            try in_wit.put(arena, try std.fmt.allocPrint(arena, "{s}.{s}", .{ b.name, field }), {});
        }
    }
    try testing.expect(in_wit.remove("view-header.actions"));
    try testing.expectEqual(holders.len, in_wit.count());
    var why: Why = .{};
    for (holders) |h| {
        errdefer std.debug.print("{s}\n", .{h[0]});
        try testing.expect(in_wit.contains(h[0]));
        _ = try tree.check2(arena, try inTree(arena, h[1], 1, null), &why);
        try failsWith(arena, try inTree(arena, h[1], 1, 1), "2 か所");
        for ([_]u32{ 2, 3, std.math.maxInt(u32) }) |ahead| {
            try failsWith(arena, try inTree(arena, h[1], ahead, null), "前でない");
        }
    }
}

test "a bad tree is an error" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    const column = "{\"part\":{\"tag\":\"stack\",\"val\":{\"children\":[0]}},\"hints\":[]}";
    const column2 = "{\"part\":{\"tag\":\"stack\",\"val\":{\"children\":[0,1]}},\"hints\":[]}";
    const Of = struct {
        fn of(a: Allocator, nodes: []const u8, header: []const u8) !json.Value {
            return json.parse(a, try std.fmt.allocPrint(a, "{{\"nodes\":[{s}]{s},\"fill\":false}}", .{ nodes, header }));
        }
    };
    const two = plain_text ++ "," ++ column;
    try failsWith(arena, try Of.of(arena, two, ",\"header\":{\"actions\":[2]}"), "無い node 2");
    try failsWith(arena, try Of.of(arena, two, ",\"header\":{\"actions\":[0]}"), "2 か所");
    try failsWith(arena, try Of.of(arena, two ++ "," ++ column2, ""), "2 か所");

    var why: Why = .{};
    for (holders) |h| {
        if (!std.mem.endsWith(u8, h[0], ".menu")) continue;
        const part = try std.fmt.allocPrint(arena, "{{\"part\":{s},\"hints\":[]}}", .{try holder(arena, h[1], 0)});
        try failsWith(arena, try Of.of(arena, try std.fmt.allocPrint(arena, "{s},{s}", .{ plain_text, part }), ""), "menu か popover");
        const popover = "{\"part\":{\"tag\":\"popover\",\"val\":{\"children\":[]}},\"hints\":[]}";
        for ([_][]const u8{ menu, popover }) |opens| {
            const last = try std.fmt.allocPrint(arena, "{{\"part\":{s},\"hints\":[]}}", .{try holder(arena, h[1], 1)});
            const empty_column = "{\"part\":{\"tag\":\"stack\",\"val\":{\"children\":[]}},\"hints\":[]}";
            const all = try std.fmt.allocPrint(arena, "{s},{s},{s}", .{ empty_column, opens, last });
            _ = try tree.check2(arena, try Of.of(arena, all, ""), &why);
        }
    }

    const divider = "{\"part\":{\"tag\":\"divider\"},\"hints\":[]}";
    const list = try arena.alloc([]const u8, tree.max_nodes + 1);
    for (list) |*n| n.* = divider;
    _ = try tree.check2(arena, try Of.of(arena, try std.mem.join(arena, ",", list[0..tree.max_nodes]), ""), &why);
    try failsWith(arena, try Of.of(arena, try std.mem.join(arena, ",", list), ""), "多すぎ");
    try testing.expectEqual(@as(usize, 4 << 20), tree.max_json);
    const long = try arena.alloc(u8, tree.max_json);
    @memset(long, 'a');
    const Text = struct {
        fn of(a: Allocator, s: []const u8) !json.Value {
            return json.parse(a, try std.fmt.allocPrint(a, "{{\"nodes\":[{{\"part\":{{\"tag\":\"text\",\"val\":{{\"text\":\"{s}\"}}}}}}]}}", .{s}));
        }
    };
    try failsWith(arena, try Text.of(arena, long), "大きすぎ");
    _ = try tree.check2(arena, try Text.of(arena, long[0 .. tree.max_json - 1000]), &why);
}

test "a tree is 64 nodes deep at most under the head too" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    const Deep = struct {
        fn of(a: Allocator, n: u32, more: []const u8) !json.Value {
            var list: std.ArrayList(u8) = .empty;
            try list.appendSlice(a, plain_text);
            for (1..n) |i| try list.print(a, ",{{\"part\":{{\"tag\":\"stack\",\"val\":{{\"children\":[{d}]}}}},\"hints\":[]}}", .{i - 1});
            return json.parse(a, try std.fmt.allocPrint(a, "{{\"nodes\":[{s}{s}]}}", .{ list.items, more }));
        }
    };
    var why: Why = .{};
    _ = try tree.check2(arena, try Deep.of(arena, 64, ""), &why);
    const said = "画面の木の入れ子が深すぎます（65 段。64 段まで）。";
    try testing.expectError(error.Failed, tree.check2(arena, try Deep.of(arena, 65, ""), &why));
    try testing.expectEqualStrings(said, why.text);
    // What the head holds, beside a root that is not deep.
    var in_head = try Deep.of(arena, 65, "," ++ plain_text);
    try json.put(arena, &in_head, "header", try json.parse(arena, "{\"title\":\"t\",\"actions\":[64]}"));
    try testing.expectError(error.Failed, tree.check2(arena, in_head, &why));
    try testing.expectEqualStrings(said, why.text);
}

test "a tree with no node is sent" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    var why: Why = .{};
    const got = try tree.check2(arena, try json.parse(arena, "{\"nodes\":[],\"header\":null,\"fill\":false}"), &why);
    try testing.expect(got.eql(try json.parse(arena, "{\"nodes\":[],\"fill\":false}")));
    const headed = try tree.check2(arena, try json.parse(arena,
        \\{"nodes":[],"header":{"title":"t","subtitle":null,"icon":null,"back":null,"actions":[]},"fill":false}
    ), &why);
    try testing.expect(headed.eql(try json.parse(arena, "{\"nodes\":[],\"header\":{\"title\":\"t\",\"actions\":[]},\"fill\":false}")));
}

/// Values of the WIT's types, every case of every variant and enum among them.
const Maker = struct {
    arena: Allocator,
    all: []const Body,

    /// How many values there are to make of `ty` so that each of its cases appears.
    fn cases(m: *Maker, ty: []const u8, depth: u32) usize {
        if (inner(ty, "option<")) |t| return m.cases(t, depth);
        if (inner(ty, "list<")) |t| return m.cases(t, depth);
        if (inner(ty, "tuple<")) |t| {
            const comma = std.mem.indexOf(u8, t, ", ").?;
            return @max(m.cases(t[0..comma], depth), m.cases(t[comma + 2 ..], depth));
        }
        const b = find(m.all, ty) orelse return 1;
        if (std.mem.eql(u8, b.kind, "enum")) return b.lines.len;
        var n: usize = 1;
        if (depth > 6) return n;
        if (std.mem.eql(u8, b.kind, "variant")) {
            n = 0;
            for (b.lines) |line| {
                const paren = std.mem.indexOfScalar(u8, line, '(') orelse {
                    n += 1;
                    continue;
                };
                n += m.cases(line[paren + 1 .. line.len - 1], depth + 1);
            }
        } else for (b.lines) |line| {
            n = @max(n, m.cases(line[std.mem.indexOf(u8, line, ": ").? + 2 ..], depth + 1));
        }
        return n;
    }

    fn inner(ty: []const u8, prefix: []const u8) ?[]const u8 {
        if (!std.mem.startsWith(u8, ty, prefix)) return null;
        return ty[prefix.len .. ty.len - 1];
    }

    /// The `k`th value of `ty`.
    fn make(m: *Maker, ty: []const u8, k: usize, depth: u32) !json.Value {
        const a = m.arena;
        if (inner(ty, "option<")) |t| return m.make(t, k, depth);
        if (inner(ty, "list<")) |t| {
            var out: json.Array = .empty;
            try out.append(a, try m.make(t, k, depth));
            return .{ .array = out };
        }
        if (inner(ty, "tuple<")) |t| {
            const comma = std.mem.indexOf(u8, t, ", ").?;
            var out: json.Array = .empty;
            try out.append(a, try m.make(t[0..comma], k, depth));
            try out.append(a, try m.make(t[comma + 2 ..], k, depth));
            return .{ .array = out };
        }
        if (std.mem.eql(u8, ty, "string")) return .{ .string = "s" };
        if (std.mem.eql(u8, ty, "bool")) return .{ .bool = true };
        if (std.mem.eql(u8, ty, "f32") or std.mem.eql(u8, ty, "f64")) return .{ .float = 0.5 };
        if (std.mem.eql(u8, ty, "u32") or std.mem.eql(u8, ty, "timestamp")) return .{ .int = 1 };
        if (std.mem.eql(u8, ty, "node-id")) return .{ .int = 0 };
        const b = find(m.all, ty) orelse return error.UnknownType;
        var out = json.empty_object;
        if (std.mem.eql(u8, b.kind, "enum")) return .{ .string = b.lines[k % b.lines.len] };
        if (std.mem.eql(u8, b.kind, "variant")) {
            var at = k % m.cases(ty, depth);
            for (b.lines) |line| {
                const paren = std.mem.indexOfScalar(u8, line, '(');
                const n = if (paren) |p| m.cases(line[p + 1 .. line.len - 1], depth + 1) else 1;
                if (at >= n) {
                    at -= n;
                    continue;
                }
                try json.put(a, &out, "tag", .{ .string = line[0 .. paren orelse line.len] });
                if (paren) |p| try json.put(a, &out, "val", try m.make(line[p + 1 .. line.len - 1], at, depth + 1));
                return out;
            }
            return error.NoCase;
        }
        for (b.lines) |line| {
            const colon = std.mem.indexOf(u8, line, ": ").?;
            try json.put(a, &out, line[0..colon], try m.make(line[colon + 2 ..], k, depth + 1));
        }
        return out;
    }
};

test "the JSON is that of the WIT and of the protocol" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    var m: Maker = .{ .arena = arena, .all = try bodies(arena) };
    const count = m.cases("part", 0);
    try testing.expect(count > 40);
    for (0..count) |k| {
        const part = try m.make("part", k, 0);
        var node = json.empty_object;
        try json.put(arena, &node, "part", part);
        try json.put(arena, &node, "key", .{ .string = "k" });
        try json.put(arena, &node, "hints", try json.parse(arena, "[[\"name\",\"value\"]]"));
        // What the part holds (node 0, or two of them) and opens is there before it.
        const tag = json.Value.asString(part.get("tag")).?;
        var nodes: json.Array = .empty;
        try nodes.append(arena, try json.parse(arena, menu));
        try nodes.append(arena, node);
        var t = json.empty_object;
        try json.put(arena, &t, "nodes", .{ .array = nodes });
        try json.put(arena, &t, "fill", .{ .bool = true });
        // Parts holding the same node twice are not a tree; the conversion is what is checked here.
        const made = try tree.toProtocol(arena, t);
        errdefer std.debug.print("{s}: {s}\n", .{ tag, json.stringifyAlloc(arena, made) catch "" });
        const read = try protocol.fromJson(protocol.PluginTree2, arena, made);
        try testing.expect((try protocol.toJson(arena, read)).eql(made));
    }
    // The head of a tree, each target it may go back to among them.
    for (0..m.cases("view-header", 0)) |k| {
        var t = try json.parse(arena, "{\"nodes\":[],\"fill\":false}");
        try json.put(arena, &t, "header", try m.make("view-header", k, 0));
        const made = try tree.toProtocol(arena, t);
        const read = try protocol.fromJson(protocol.PluginTree2, arena, made);
        try testing.expect((try protocol.toJson(arena, read)).eql(made));
    }
}

test "a group has its subtitle, its tooltip and where it starts a session" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    var why: Why = .{};
    const full = try tree.check2(arena, try json.parse(arena,
        \\{"nodes":[{"part":{"tag":"group","val":{"id":"g","title":"G","subtitle":"m","tooltip":"m:/w","icon":null,
        \\ "collapsed":false,"children":[],"launch":{"machine":"m","path":"/w"},"on-drop":null}},"key":null,"hints":[]}],
        \\ "header":null,"fill":false}
    ), &why);
    try testing.expect(full.get("nodes").?.array.items[0].get("part").?.get("val").?.eql(try json.parse(arena,
        \\{"id":"g","title":"G","subtitle":"m","tooltip":"m:/w","collapsed":false,"children":[],"launch":{"machine":"m","path":"/w"}}
    )));
    const bare = try tree.check2(arena, try json.parse(arena,
        \\{"nodes":[{"part":{"tag":"group","val":{"id":"g","title":"G","subtitle":null,"tooltip":null,"icon":null,
        \\ "collapsed":false,"children":[],"launch":null,"on-drop":null}},"key":null,"hints":[]}],"header":null,"fill":false}
    ), &why);
    try testing.expect(bare.get("nodes").?.array.items[0].get("part").?.get("val").?.eql(try json.parse(arena,
        \\{"id":"g","title":"G","collapsed":false,"children":[]}
    )));
}

test "events from the screens of revision 2" {
    var arena_: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_.deinit();
    const arena = arena_.allocator();
    var why: Why = .{};
    const Of = struct {
        fn of(a: Allocator, value: []const u8, w: *Why) !json.Value {
            const text = try std.fmt.allocPrint(a, "{{\"action\":\"a\",\"key\":\"k\",\"value\":{s}}}", .{value});
            return tree.event(a, 2, try json.parse(a, text), w);
        }
    };
    const texts = try Of.of(arena, "{\"tag\":\"texts\",\"val\":[\"x\",\"y\"]}", &why);
    try testing.expectEqualStrings("a", json.Value.asString(texts.get("action")).?);
    try testing.expectEqualStrings("k", json.Value.asString(texts.get("key")).?);
    try testing.expectEqual(@as(usize, 2), texts.get("value").?.get("val").?.array.items.len);
    const task = try Of.of(arena, "{\"tag\":\"task\",\"val\":{\"index\":2,\"checked\":true}}", &why);
    try testing.expectEqualStrings("task", json.Value.asString(task.get("value").?.get("tag")).?);
    _ = try Of.of(arena, "{\"tag\":\"none\"}", &why);
    _ = try Of.of(arena, "{\"tag\":\"form\",\"val\":[[\"q\",{\"tag\":\"text\",\"val\":\"x\"}],[\"on\",{\"tag\":\"flag\",\"val\":true}]]}", &why);
    const moved = try Of.of(arena, "{\"tag\":\"move\",\"val\":{\"card\":\"c\",\"fromColumn\":\"a\",\"toColumn\":\"b\",\"index\":1}}", &why);
    try testing.expectEqualStrings("b", json.Value.asString(moved.get("value").?.get("val").?.get("to-column")).?);
    const dropped = try Of.of(arena, "{\"tag\":\"drop\",\"val\":{\"tag\":\"worktree\",\"val\":{\"machine\":\"m\",\"path\":\"/w\"}}}", &why);
    try testing.expectEqualStrings("worktree", json.Value.asString(dropped.get("value").?.get("val").?.get("tag")).?);
    for ([_][]const u8{
        "{\"tag\":\"texts\",\"val\":[\"x\",1]}",
        "{\"tag\":\"texts\"}",
        "{\"tag\":\"task\",\"val\":{\"index\":-1,\"checked\":true}}",
        "{\"tag\":\"task\",\"val\":{\"index\":1}}",
        "{\"tag\":\"what\"}",
    }) |bad| {
        try testing.expectError(error.Failed, Of.of(arena, bad, &why));
    }
}
