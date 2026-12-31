// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A view's tree (interface parts, revision 1; parts-2, revision 2): the checks a host makes before it sends one, its
//! JSON (the protocol's PluginTree and PluginTree2: the WIT's JSON with the fields in camelCase and the absent ones
//! left out), and the events the screens send back (wasm-host's tree.rs and tree_2.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Why = @import("../../base/why.zig").Why;
const runtime = @import("runtime.zig");

/// The most nodes a tree may have.
pub const max_nodes = 10_000;
/// The most nodes that may be inside one another.
pub const max_depth = 64;
/// The most a tree may be as JSON, in bytes.
pub const max_json = 4 << 20;

pub const empty_tree = "画面の木に node がありません。";

pub const Error = error{ Failed, OutOfMemory };

fn member(v: json.Value, key: []const u8) json.Value {
    return v.get(key) orelse .null;
}

fn items(v: json.Value) []const json.Value {
    return json.Value.asArray(v) orelse &.{};
}

/// The names of the fields of `val` in the part `tag` that hold nodes: every field of the WITs that names one.
fn children(arena: Allocator, part: json.Value) Allocator.Error![]const u64 {
    var out: std.ArrayList(u64) = .empty;
    const tag = json.Value.asString(member(part, "tag")) orelse "";
    const val = member(part, "val");
    const Push = struct {
        fn list(a: Allocator, o: *std.ArrayList(u64), v: json.Value) Allocator.Error!void {
            for (items(v)) |i| if (json.Value.asU64(i)) |n| try o.append(a, n);
        }
        fn one(a: Allocator, o: *std.ArrayList(u64), v: json.Value) Allocator.Error!void {
            if (json.Value.asU64(v)) |n| try o.append(a, n);
        }
    };
    const is = struct {
        fn f(t: []const u8, name: []const u8) bool {
            return std.mem.eql(u8, t, name);
        }
    }.f;
    if (is(tag, "stack") or is(tag, "group") or is(tag, "popover")) {
        try Push.list(arena, &out, member(val, "children"));
    } else if (is(tag, "split")) {
        try Push.one(arena, &out, member(val, "main"));
        try Push.one(arena, &out, member(val, "side"));
    } else if (is(tag, "scroll")) {
        try Push.one(arena, &out, member(val, "child"));
    } else if (is(tag, "section") or is(tag, "disclosure")) {
        try Push.list(arena, &out, member(val, "trailing"));
        try Push.list(arena, &out, member(val, "children"));
    } else if (is(tag, "card")) {
        try Push.one(arena, &out, member(val, "menu"));
        try Push.list(arena, &out, member(val, "children"));
    } else if (is(tag, "empty")) {
        // Revision 1 has one `action`, revision 2 `actions`.
        try Push.one(arena, &out, member(val, "action"));
        try Push.list(arena, &out, member(val, "actions"));
    } else if (is(tag, "callout")) {
        try Push.list(arena, &out, member(val, "children"));
        try Push.list(arena, &out, member(val, "actions"));
    } else if (is(tag, "tabs")) {
        for (items(member(val, "tabs"))) |t| try Push.one(arena, &out, member(t, "child"));
    } else if (is(tag, "dialog")) {
        try Push.list(arena, &out, member(val, "children"));
        try Push.list(arena, &out, member(val, "actions"));
    } else if (is(tag, "form")) {
        try Push.list(arena, &out, member(val, "children"));
        try Push.list(arena, &out, member(val, "trailing"));
    } else if (is(tag, "rows")) {
        try Push.list(arena, &out, val);
    } else if (is(tag, "row")) {
        try Push.list(arena, &out, member(val, "meta"));
        try Push.list(arena, &out, member(val, "trailing"));
        try Push.list(arena, &out, member(val, "children"));
        try Push.one(arena, &out, member(val, "menu"));
    } else if (is(tag, "table")) {
        for (items(member(val, "rows"))) |r| try Push.list(arena, &out, r);
    } else if (is(tag, "board")) {
        for (items(member(val, "columns"))) |col| {
            try Push.list(arena, &out, member(col, "trailing"));
            try Push.list(arena, &out, member(col, "cards"));
        }
    }
    return out.items;
}

/// The node a press on the part opens (card.menu, row.menu).
fn menuOf(part: json.Value) ?u64 {
    const tag = json.Value.asString(member(part, "tag")) orelse "";
    if (!std.mem.eql(u8, tag, "card") and !std.mem.eql(u8, tag, "row")) return null;
    return json.Value.asU64(member(member(part, "val"), "menu"));
}

/// "session-id" → "sessionId".
fn camel(arena: Allocator, key: []const u8) Allocator.Error![]const u8 {
    if (std.mem.indexOfScalar(u8, key, '-') == null) return key;
    var out: std.ArrayList(u8) = .empty;
    var up = false;
    for (key) |ch| {
        if (ch == '-') {
            up = true;
        } else {
            try out.append(arena, if (up) std.ascii.toUpper(ch) else ch);
            up = false;
        }
    }
    return out.items;
}

/// The WIT's JSON as the protocol's: the keys in camelCase, the absent fields (null) left out.
pub fn toProtocol(arena: Allocator, v: json.Value) Allocator.Error!json.Value {
    switch (v) {
        .array => |a| {
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(arena, a.items.len);
            for (a.items) |i| out.appendAssumeCapacity(try toProtocol(arena, i));
            return .{ .array = out };
        },
        .object => |o| {
            var out: json.Object = .empty;
            for (o.keys(), o.values()) |k, x| {
                if (x == .null) continue;
                // A node's hints are named by none most of the time.
                if (std.mem.eql(u8, k, "hints") and x == .array and x.array.items.len == 0) continue;
                try out.put(arena, try camel(arena, k), try toProtocol(arena, x));
            }
            return .{ .object = out };
        },
        else => return v,
    }
}

fn tooMany(arena: Allocator, nodes: usize, why: *Why) Error!void {
    if (nodes > max_nodes) return why.fail(arena, "画面の木の node が多すぎます（{d} 個。{d} 個まで）。", .{ nodes, max_nodes });
}

fn tooDeep(arena: Allocator, depth: usize, why: *Why) Error!usize {
    if (depth > max_depth) return why.fail(arena, "画面の木の入れ子が深すぎます（{d} 段。{d} 段まで）。", .{ depth, max_depth });
    return depth;
}

fn inSize(arena: Allocator, tree: json.Value, why: *Why) Error!json.Value {
    const size = (try json.stringifyAlloc(arena, tree)).len;
    if (size > max_json) return why.fail(arena, "画面の木が大きすぎます（{d} バイト。{d} バイトまで）。", .{ size, max_json });
    return tree;
}

/// The tree of revision 1 as the protocol's JSON, once checked: each part holds only nodes before it, a node is held
/// at most once, and it is no larger than the limits. A tree with no nodes only where `empty` may be (contributions
/// where the plugin adds nothing). `tree` is the WIT's JSON.
pub fn check1(arena: Allocator, tree: json.Value, empty: bool, why: *Why) Error!json.Value {
    const nodes = items(member(tree, "nodes"));
    if (nodes.len == 0 and !empty) {
        why.text = empty_tree;
        return error.Failed;
    }
    try tooMany(arena, nodes.len, why);
    const held = try arena.alloc(bool, nodes.len);
    @memset(held, false);
    // How many nodes are inside one another in each, itself among them: those it holds are before it.
    const depth = try arena.alloc(usize, nodes.len);
    @memset(depth, 1);
    for (nodes, 0..) |node, i| {
        for (try children(arena, member(node, "part"))) |child| {
            if (child >= i) return why.fail(arena, "画面の木の node {d} が、前でない node {d} を指しています。", .{ i, child });
            const n: usize = @intCast(child);
            if (held[n]) return why.fail(arena, "画面の木の node {d} が、2 か所に入っています。", .{n});
            held[n] = true;
            depth[i] = try tooDeep(arena, @max(depth[i], depth[n] + 1), why);
        }
    }
    return inSize(arena, try toProtocol(arena, tree), why);
}

/// The tree of revision 2, checked: as `check1`, the head of the tree holding some too, and what a card or a row opens
/// being a menu or a popover. A tree with no node says that there is nothing to show.
pub fn check2(arena: Allocator, tree: json.Value, why: *Why) Error!json.Value {
    const nodes = items(member(tree, "nodes"));
    const n = nodes.len;
    try tooMany(arena, n, why);
    const held = try arena.alloc(bool, n);
    @memset(held, false);
    const depth = try arena.alloc(usize, n);
    @memset(depth, 1);
    const Hold = struct {
        fn hold(a: Allocator, h: []bool, c: usize, w: *Why) Error!void {
            if (h[c]) return w.fail(a, "画面の木の node {d} が、2 か所に入っています。", .{c});
            h[c] = true;
        }
    };
    for (items(member(member(tree, "header"), "actions"))) |x| {
        const c = json.Value.asU64(x) orelse continue;
        if (c >= n) return why.fail(arena, "画面の木の header が、無い node {d} を指しています。", .{c});
        try Hold.hold(arena, held, @intCast(c), why);
    }
    for (nodes, 0..) |node, i| {
        const part = member(node, "part");
        for (try children(arena, part)) |c| {
            if (c >= i) return why.fail(arena, "画面の木の node {d} が、前でない node {d} を指しています。", .{ i, c });
            const child: usize = @intCast(c);
            try Hold.hold(arena, held, child, why);
            depth[i] = try tooDeep(arena, @max(depth[i], depth[child] + 1), why);
        }
        if (menuOf(part)) |m| {
            const tag = json.Value.asString(member(member(nodes[@intCast(m)], "part"), "tag")) orelse "";
            if (!std.mem.eql(u8, tag, "menu") and !std.mem.eql(u8, tag, "popover")) {
                return why.fail(arena, "画面の木の node {d} の menu が、menu か popover でない node {d} を指しています。", .{ i, m });
            }
        }
    }
    return inSize(arena, try toProtocol(arena, tree), why);
}

// ---- events ---------------------------------------------------------------------------------------------------------

fn strOf(arena: Allocator, v: json.Value, key: []const u8, why: *Why) Error![]const u8 {
    return json.Value.asString(v.get(key)) orelse why.fail(arena, "{s} がありません。", .{key});
}

const Obj = struct { []const u8, json.Value };

fn object(arena: Allocator, fields: []const Obj) Allocator.Error!json.Value {
    var out: json.Object = .empty;
    try out.ensureTotalCapacity(arena, fields.len);
    for (fields) |f| out.putAssumeCapacity(f[0], f[1]);
    return .{ .object = out };
}

fn variant(arena: Allocator, tag: []const u8, val: ?json.Value) Allocator.Error!json.Value {
    if (val) |v| return object(arena, &.{ .{ "tag", .{ .string = tag } }, .{ "val", v } });
    return object(arena, &.{.{ "tag", .{ .string = tag } }});
}

fn sessionRef(arena: Allocator, v: json.Value, why: *Why) Error!json.Value {
    const machine = try strOf(arena, v, "machine", why);
    const id = try strOf(arena, v, "sessionId", why);
    return object(arena, &.{ .{ "machine", .{ .string = machine } }, .{ "session-id", .{ .string = id } } });
}

fn fieldValue(arena: Allocator, v: json.Value, why: *Why) Error!json.Value {
    const tag = json.Value.asString(v.get("tag")) orelse "";
    if (std.mem.eql(u8, tag, "text")) return variant(arena, "text", .{ .string = json.Value.asString(v.get("val")) orelse "" });
    if (std.mem.eql(u8, tag, "flag")) return variant(arena, "flag", .{ .bool = json.Value.asBool(v.get("val")) orelse false });
    why.text = "フォームの値の形が正しくありません。";
    return error.Failed;
}

fn index(v: json.Value, key: []const u8) ?u32 {
    const n = json.Value.asU64(v.get(key)) orelse return null;
    return std.math.cast(u32, n);
}

fn fail(why: *Why, text: []const u8) Error {
    why.text = text;
    return error.Failed;
}

/// The event's value of revision 1, as the WIT's event-value.
fn value1(arena: Allocator, v: json.Value, why: *Why) Error!json.Value {
    const value = v.get("value") orelse return fail(why, "value がありません。");
    const val = value.get("val");
    const tag = json.Value.asString(value.get("tag")) orelse "";
    const eql = std.mem.eql;
    if (eql(u8, tag, "none")) return variant(arena, "none", null);
    if (eql(u8, tag, "text")) return variant(arena, "text", .{ .string = json.Value.asString(val) orelse "" });
    if (eql(u8, tag, "flag")) return variant(arena, "flag", .{ .bool = json.Value.asBool(val) orelse false });
    if (eql(u8, tag, "form")) {
        const fields = json.Value.asArray(val) orelse return fail(why, "form の値がありません。");
        var out: json.Array = .empty;
        for (fields) |f| {
            const pair = json.Value.asArray(f) orelse return fail(why, "form の値の形が正しくありません。");
            if (pair.len != 2) return fail(why, "form の値の形が正しくありません。");
            const name = json.Value.asString(pair[0]) orelse return fail(why, "form の値の名前がありません。");
            var p: json.Array = .empty;
            try p.append(arena, .{ .string = name });
            try p.append(arena, try fieldValue(arena, pair[1], why));
            try out.append(arena, .{ .array = p });
        }
        return variant(arena, "form", .{ .array = out });
    }
    if (eql(u8, tag, "move")) {
        const m = val orelse return fail(why, "move の値がありません。");
        const card = try strOf(arena, m, "card", why);
        const from = try strOf(arena, m, "fromColumn", why);
        const to = try strOf(arena, m, "toColumn", why);
        const i = index(m, "index") orelse return fail(why, "index がありません。");
        return variant(arena, "move", try object(arena, &.{
            .{ "card", .{ .string = card } },
            .{ "from-column", .{ .string = from } },
            .{ "to-column", .{ .string = to } },
            .{ "index", .{ .int = i } },
        }));
    }
    if (eql(u8, tag, "drop")) {
        const d = val orelse return fail(why, "drop の値がありません。");
        const inner = d.get("val") orelse return fail(why, "drop の値がありません。");
        const what = json.Value.asString(d.get("tag")) orelse "";
        if (eql(u8, what, "session")) return variant(arena, "drop", try variant(arena, "session", try sessionRef(arena, inner, why)));
        if (eql(u8, what, "worktree")) {
            const machine = try strOf(arena, inner, "machine", why);
            const path = try strOf(arena, inner, "path", why);
            const ref = try object(arena, &.{ .{ "machine", .{ .string = machine } }, .{ "path", .{ .string = path } } });
            return variant(arena, "drop", try variant(arena, "worktree", ref));
        }
        return fail(why, "drop の値の形が正しくありません。");
    }
    return fail(why, "この形の値は受けられません。");
}

/// An event from a screen (the protocol's PluginUiEvent) as the WIT's ui-event, for the parts of `revision`.
pub fn event(arena: Allocator, revision: u32, v: json.Value, why: *Why) Error!json.Value {
    var value: ?json.Value = null;
    if (revision == 2) {
        const raw = v.get("value") orelse return fail(why, "value がありません。");
        const val = raw.get("val");
        const tag = json.Value.asString(raw.get("tag")) orelse "";
        if (std.mem.eql(u8, tag, "texts")) {
            const list = json.Value.asArray(val) orelse return fail(why, "texts の値の形が正しくありません。");
            var out: json.Array = .empty;
            for (list) |t| {
                const s = json.Value.asString(t) orelse return fail(why, "texts の値の形が正しくありません。");
                try out.append(arena, .{ .string = s });
            }
            value = try variant(arena, "texts", .{ .array = out });
        } else if (std.mem.eql(u8, tag, "task")) {
            const t = val orelse json.Value.null;
            const i = index(t, "index") orelse return fail(why, "index がありません。");
            const checked = json.Value.asBool(t.get("checked")) orelse return fail(why, "checked がありません。");
            value = try variant(arena, "task", try object(arena, &.{
                .{ "index", .{ .int = i } },
                .{ "checked", .{ .bool = checked } },
            }));
        }
    }
    // The others are those of revision 1.
    if (value == null) value = try value1(arena, v, why);
    const action = try strOf(arena, v, "action", why);
    const key: json.Value = if (json.Value.asString(v.get("key"))) |k| .{ .string = k } else .null;
    return object(arena, &.{ .{ "action", .{ .string = action } }, .{ "key", key }, .{ "value", value.? } });
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn text1(comptime s: []const u8) []const u8 {
    return "{\"part\":{\"tag\":\"text\",\"val\":{\"text\":\"" ++ s ++
        "\",\"style\":\"normal\",\"tone\":\"neutral\",\"max-lines\":null,\"selectable\":true}},\"key\":null}";
}

fn column(arena: Allocator, kids: []const u32) ![]const u8 {
    var list: std.Io.Writer.Allocating = .init(arena);
    for (kids, 0..) |k, i| try list.writer.print("{s}{d}", .{ if (i > 0) "," else "", k });
    return std.fmt.allocPrint(arena, "{{\"part\":{{\"tag\":\"stack\",\"val\":{{\"direction\":\"column\",\"gap\":\"medium\"," ++
        "\"align\":\"stretch\",\"spread\":false,\"children\":[{s}]}}}},\"key\":\"root\"}}", .{list.written()});
}

fn treeOf(arena: Allocator, nodes: []const []const u8) !json.Value {
    const all = try std.mem.join(arena, ",", nodes);
    return json.parse(arena, try std.fmt.allocPrint(arena, "{{\"nodes\":[{s}]}}", .{all}));
}

test "a tree is jco's JSON" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const t = try treeOf(a, &.{
        text1("意味"),
        "{\"part\":{\"tag\":\"divider\"},\"key\":null}",
        try column(a, &.{ 0, 1 }),
    });
    const got = try check1(a, t, false, &why);
    const want = try json.parse(a,
        \\{"nodes": [
        \\ {"part": {"tag": "text", "val": {"text": "意味", "style": "normal", "tone": "neutral", "selectable": true}}},
        \\ {"part": {"tag": "divider"}},
        \\ {"part": {"tag": "stack", "val": {"direction": "column", "gap": "medium", "align": "stretch", "spread": false, "children": [0, 1]}}, "key": "root"}
        \\]}
    );
    try testing.expect(want.eql(got));
}

test "a tree that names a later node, holds one twice or is too large is an error" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const ahead = try treeOf(a, &.{ try column(a, &.{1}), text1("a") });
    try testing.expectError(error.Failed, check1(a, ahead, false, &why));
    try testing.expect(std.mem.indexOf(u8, why.text, "前でない node 1") != null);
    const itself = try treeOf(a, &.{try column(a, &.{0})});
    try testing.expectError(error.Failed, check1(a, itself, false, &why));
    const twice = try treeOf(a, &.{ text1("a"), try column(a, &.{0}), try column(a, &.{ 0, 1 }) });
    try testing.expectError(error.Failed, check1(a, twice, false, &why));
    try testing.expect(std.mem.indexOf(u8, why.text, "2 か所") != null);
    const many = try a.alloc([]const u8, max_nodes + 1);
    for (many) |*n| n.* = text1("a");
    try testing.expectError(error.Failed, check1(a, try treeOf(a, many), false, &why));
    try testing.expect(std.mem.indexOf(u8, why.text, "多すぎ") != null);
    const long = try a.alloc(u8, max_json);
    @memset(long, 'x');
    const large = try std.fmt.allocPrint(a, "{{\"part\":{{\"tag\":\"markdown\",\"val\":\"{s}\"}},\"key\":null}}", .{long});
    try testing.expectError(error.Failed, check1(a, try treeOf(a, &.{large}), false, &why));
    try testing.expect(std.mem.indexOf(u8, why.text, "大きすぎ") != null);
    try testing.expectError(error.Failed, check1(a, try treeOf(a, &.{}), false, &why));
    try testing.expectEqualStrings(empty_tree, why.text);
    const none = try check1(a, try treeOf(a, &.{}), true, &why);
    try testing.expect(none.eql(try json.parse(a, "{\"nodes\":[]}")));
}

test "a tree is 64 nodes deep at most" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const Deep = struct {
        fn make(al: Allocator, n: u32) !json.Value {
            var nodes: std.ArrayList([]const u8) = .empty;
            try nodes.append(al, text1("a"));
            for (1..n) |i| try nodes.append(al, try column(al, &.{@intCast(i - 1)}));
            return treeOf(al, nodes.items);
        }
    };
    _ = try check1(a, try Deep.make(a, 64), false, &why);
    try testing.expectError(error.Failed, check1(a, try Deep.make(a, 65), false, &why));
    try testing.expectEqualStrings("画面の木の入れ子が深すぎます（65 段。64 段まで）。", why.text);
}

test "events from the screens" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const form = try event(a, 1, try json.parse(a,
        \\{"action":"send","key":"f","value":{"tag":"form","val":[["q",{"tag":"text","val":"x"}],["on",{"tag":"flag","val":true}]]}}
    ), &why);
    try testing.expectEqualStrings("send", json.Value.asString(form.get("action")).?);
    try testing.expectEqualStrings("f", json.Value.asString(form.get("key")).?);
    try testing.expectEqual(@as(usize, 2), form.get("value").?.get("val").?.array.items.len);
    const none = try event(a, 1, try json.parse(a, "{\"action\":\"retry\",\"value\":{\"tag\":\"none\"}}"), &why);
    try testing.expectEqualStrings("none", json.Value.asString(none.get("value").?.get("tag")).?);
    const drop = try event(a, 1, try json.parse(a,
        \\{"action":"drop","value":{"tag":"drop","val":{"tag":"session","val":{"machine":"m","sessionId":"s"}}}}
    ), &why);
    try testing.expectEqualStrings("s", json.Value.asString(drop.get("value").?.get("val").?.get("val").?.get("session-id")).?);
    try testing.expectError(error.Failed, event(a, 1, try json.parse(a, "{\"action\":\"x\",\"value\":{\"tag\":\"what\"}}"), &why));
    try testing.expectError(error.Failed, event(a, 1, try json.parse(a, "{\"action\":\"x\",\"value\":{\"tag\":\"texts\",\"val\":[]}}"), &why));
    const task = try event(a, 2, try json.parse(a, "{\"action\":\"x\",\"value\":{\"tag\":\"task\",\"val\":{\"index\":3,\"checked\":true}}}"), &why);
    try testing.expectEqual(@as(i64, 3), json.Value.asInt(task.get("value").?.get("val").?.get("index")).?);
}
