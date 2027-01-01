// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of visuals/tests.rs: visual_check against the prototype's results (tests/fixtures/visuals/check.json),
//! each error and warning, and visual_guide.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Value = json.Value;
const fs = @import("../../base/fs.zig");
const visuals = @import("../visuals.zig");
const check_mod = @import("check.zig");
const CheckResult = check_mod.CheckResult;
const checkVisual = check_mod.checkVisual;
const testing = std.testing;

fn fixtures(a: Allocator) ![]const Value {
    var up: []const u8 = "";
    for (0..6) |_| {
        const file = try std.fmt.allocPrint(a, "{s}daemon/tests/fixtures/visuals/check.json", .{up});
        if (fs.exists(testing.io, file)) return (try json.parse(a, try fs.readFile(a, testing.io, file))).array.items;
        up = try std.fmt.allocPrint(a, "../{s}", .{up});
    }
    return error.FileNotFound;
}

/// The texts of `key` of the issues, as a sorted set.
fn set(a: Allocator, items: []const []const u8) ![]const []const u8 {
    var seen: std.array_hash_map.String(void) = .empty;
    for (items) |x| try seen.put(a, x, {});
    const out = try a.dupe([]const u8, seen.keys());
    std.mem.sort([]const u8, out, {}, struct {
        fn lessThan(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.lessThan);
    return out;
}

fn expectSet(a: Allocator, want: []const []const u8, got: []const []const u8) !void {
    const x = try std.mem.join(a, " | ", try set(a, want));
    const y = try std.mem.join(a, " | ", try set(a, got));
    try testing.expectEqualStrings(x, y);
}

fn paths(a: Allocator, list: []const check_mod.Issue) ![]const []const u8 {
    const out = try a.alloc([]const u8, list.len);
    for (list, out) |i, *o| o.* = i.path;
    return out;
}

fn messages(a: Allocator, list: []const check_mod.Issue) ![]const []const u8 {
    const out = try a.alloc([]const u8, list.len);
    for (list, out) |i, *o| o.* = i.message;
    return out;
}

fn fieldOf(a: Allocator, f: Value, key: []const u8, field: []const u8) ![]const []const u8 {
    const list = f.get(key).?.array.items;
    const out = try a.alloc([]const u8, list.len);
    for (list, out) |i, *o| o.* = i.get(field).?.string;
    return out;
}

fn check(a: Allocator, text: []const u8) !CheckResult {
    return checkVisual(a, text, true);
}

fn erred(a: Allocator, r: CheckResult, want: []const []const u8) !void {
    try expectSet(a, want, try paths(a, r.errors));
}

fn warned(a: Allocator, r: CheckResult, want: []const []const u8) !void {
    try expectSet(a, want, try paths(a, r.warnings));
}

test "visual check gives what the prototype gives for each of its fixtures" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const all = try fixtures(a);
    try testing.expectEqual(62, all.len);
    for (all) |f| {
        const name = f.get("name").?.string;
        errdefer std.debug.print("fixture: {s}\n", .{name});
        // A fixture checked for a session without the tables of a reply says so ("tables": false); the others are
        // checked for one with them.
        const table = Value.asBool(f.get("tables")) != false;
        const r = try checkVisual(a, f.get("json").?.string, table);
        try testing.expectEqual(f.get("ok").?.bool, r.ok);
        try expectSet(a, try fieldOf(a, f, "errors", "path"), try paths(a, r.errors));
        try expectSet(a, try fieldOf(a, f, "warnings", "path"), try paths(a, r.warnings));
        const component = Value.asString(f.get("component"));
        try testing.expectEqual(component == null, r.component == null);
        if (component) |c| try testing.expectEqualStrings(c, r.component.?);
        // The same messages, but where JSON.parse's words are quoted.
        const errors = f.get("errors").?.array.items;
        const quoted = errors.len > 0 and quoted: {
            const m = errors[0].get("message").?.string;
            break :quoted std.mem.find(u8, m, "：") != null and std.mem.startsWith(u8, m, "JSON として読めません");
        };
        if (!quoted) {
            try expectSet(a, try fieldOf(a, f, "errors", "message"), try messages(a, r.errors));
            try expectSet(a, try fieldOf(a, f, "warnings", "message"), try messages(a, r.warnings));
        }
        // The tidied block, as JSON.stringify writes it.
        const block = Value.asString(f.get("block"));
        try testing.expectEqual(block == null, r.block == null);
        if (block) |b| try testing.expectEqualStrings(b, r.block.?);
    }
}

test "visual check takes the block with its fence too" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const block = "{ \"component\": \"stat-card\", \"source\": \"gh\", \"stats\": [{ \"label\": \"PR\", \"value\": 3 }] }";
    try testing.expectEqualStrings(block, visuals.unfence(block));
    try testing.expectEqualStrings(block, visuals.unfence("```gasho-ui\n" ++ block ++ "\n```"));
    try testing.expectEqualStrings(block, visuals.unfence("\n```gasho-ui\n" ++ block ++ "\n```\n\n"));
    try testing.expectEqualStrings(block, visuals.unfence("```json\n" ++ block ++ "\n"));
    const r = try check(a, visuals.unfence("```gasho-ui\n" ++ block ++ "\n```"));
    try testing.expect(r.ok);
    try testing.expectEqualStrings(
        "```gasho-ui\n{\n  \"v\": 1,\n  \"component\": \"stat-card\",\n  \"source\": \"gh\",\n  \"stats\": [\n    { \"label\": \"PR\", \"value\": 3 }\n  ]\n}\n```",
        r.block.?,
    );
}

test "visual check says why json cannot be read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var r = try check(a, "{ \"component\": \"stat-card\", \"stats\": [1, 2,] }");
    try testing.expectEqualStrings("JSON として読めません（最後の要素の後ろの「,」を消します）", r.errors[0].message);
    r = try check(a, "{ // 題\n \"component\": \"stat-card\" }");
    try testing.expectEqualStrings("JSON として読めません（JSON にコメントは書けません）", r.errors[0].message);
    r = try check(a, "{ \"component\": ");
    try testing.expect(std.mem.startsWith(u8, r.errors[0].message, "JSON として読めません："));
    for ([_][]const u8{ "[1]", "\"stat-card\"", "3", "null" }) |not_object| {
        try testing.expectEqualStrings("JSON のオブジェクト（{ … }）で書きます", (try check(a, not_object)).errors[0].message);
    }
    const long = try a.alloc(u8, 64 * 1024);
    @memset(long, 'a');
    r = try check(a, try std.fmt.allocPrint(a, "{{\"component\":\"stat-card\",\"x\":\"{s}\"}}", .{long}));
    try testing.expectEqualStrings("JSON が 64 KB を超えています。点を減らすか、まとめます", r.errors[0].message);
}

test "visual check refuses components that are not there or not for replies" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var r = try check(a, "{\"component\":\"pie\"}");
    try erred(a, r, &.{"component"});
    try testing.expect(std.mem.startsWith(u8, r.errors[0].message, "「pie」という部品はありません（stat-card・bar-chart"));
    for ([_][]const u8{ "live-line-chart", "pull-to-refresh" }) |id| {
        r = try check(a, try std.fmt.allocPrint(a, "{{\"component\":\"{s}\"}}", .{id}));
        try testing.expect(!r.ok);
        try testing.expect(std.mem.startsWith(u8, r.errors[0].message, try std.fmt.allocPrint(a, "{s}：", .{id})));
    }
    r = try check(a, "{\"title\":\"x\"}");
    try testing.expect(std.mem.startsWith(u8, r.errors[0].message, "部品の名前が要ります"));
}

test "visual check finds each error of the shape" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const stat = struct {
        fn of(al: Allocator, s: []const u8) !CheckResult {
            return check(al, try std.fmt.allocPrint(al, "{{\"component\":\"stat-card\",\"source\":\"s\",\"stats\":[{s}]}}", .{s}));
        }
    }.of;
    // A required item missing, a number written as a string, a string in place of a number.
    var r = try stat(a, "{\"value\":1}");
    try erred(a, r, &.{"stats[0].label"});
    try testing.expectEqualStrings("文字列が要ります", r.errors[0].message);
    r = try stat(a, "{\"label\":\"PR\",\"value\":\"12\"}");
    try testing.expectEqualStrings("数を文字列で書いています（引用符を外す）", r.errors[0].message);
    r = try stat(a, "{\"label\":\"PR\",\"value\":\"たくさん\"}");
    try testing.expectEqualStrings("数で書きます", r.errors[0].message);
    r = try stat(a, "{\"label\":\" \",\"value\":1}");
    try testing.expectEqualStrings("空でない文字列で書きます", r.errors[0].message);
    r = try stat(a, "{\"label\":\"PR\",\"value\":1,\"trend\":[1,\"2\"],\"goodWhen\":\"better\"}");
    try erred(a, r, &.{ "stats[0].trend", "stats[0].goodWhen" });
    r = try stat(a, "{\"label\":\"PR\",\"value\":1,\"format\":{\"style\":\"money\",\"unit\":\"とても長い単位の名前\",\"currency\":\"yen\",\"compact\":1}}");
    try erred(a, r, &.{ "stats[0].format.style", "stats[0].format.unit", "stats[0].format.currency", "stats[0].format.compact" });
    // The fixtures have more: 9 series and more, a key twice, a total of 0, negative values, the limits.
    const bar = try check(a, "{\"component\":\"bar-chart\",\"title\":\"t\",\"source\":\"s\",\"series\":\"feat\",\"data\":[]}");
    try erred(a, bar, &.{ "series", "data" });
    try testing.expectEqualStrings("配列で書きます", bar.errors[0].message);
    try testing.expectEqualStrings("1 個以上要ります", bar.errors[1].message);
    const funnel = try check(a, "{\"component\":\"funnel-chart\",\"title\":\"t\",\"source\":\"s\",\"stages\":[{\"label\":\"a\",\"value\":1}]}");
    try testing.expectEqualStrings("2 個以上要ります", funnel.errors[0].message);
    const candle = try check(a,
        \\{"component":"candlestick-chart","source":"s","symbol":"X","bars":[
        \\ {"time":"2026-12-01","open":10,"high":9,"low":8,"close":9},
        \\ {"time":"2026-12-02","open":10,"high":12,"low":11,"close":11},
        \\ {"time":"2026-12-03","open":10,"high":9,"low":8,"close":9},
        \\ {"time":"2026-12-04","open":10,"high":9,"low":8,"close":9},
        \\ {"time":"2026-12-05","open":10,"high":9,"low":8,"close":9},
        \\ {"time":"2026/12/06","open":10,"high":12,"low":8,"close":11}
        \\]}
    );
    try erred(a, candle, &.{ "bars[0]", "bars[1]", "bars[2]", "bars", "bars[5].time" });
    for (candle.errors) |e| {
        if (std.mem.eql(u8, e.message, "ほかにも 2 本、値の食い違う足があります")) break;
    } else return error.TestExpectedEqual;
}

test "visual check warns of each use that is not advised" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Neither a title nor a source; an item the component does not use.
    var r = try check(a, "{\"component\":\"donut-chart\",\"data\":[{\"label\":\"a\",\"value\":1},{\"label\":\"b\",\"value\":2}],\"colors\":[\"red\"]}");
    try testing.expect(r.ok);
    try warned(a, r, &.{ "title", "source", "colors" });
    // A funnel that grows on the way.
    r = try check(a, "{\"component\":\"funnel-chart\",\"title\":\"t\",\"source\":\"s\",\"stages\":[{\"label\":\"Issue\",\"value\":10},{\"label\":\"PR\",\"value\":12}]}");
    try warned(a, r, &.{"stages[1]"});
    try testing.expect(std.mem.startsWith(u8, r.warnings[0].message, "前の段階（Issue）より多いので"));
    // A donut of 6 items and more.
    r = try check(a,
        \\{"component":"donut-chart","title":"t","source":"s","data":[
        \\ {"label":"項目1","value":1},{"label":"項目2","value":2},{"label":"項目3","value":3},
        \\ {"label":"項目4","value":4},{"label":"項目5","value":5},{"label":"項目6","value":6}]}
    );
    try warned(a, r, &.{"data"});
    // Negative bars.
    r = try check(a, "{\"component\":\"bar-chart\",\"title\":\"t\",\"source\":\"s\",\"series\":[{\"key\":\"d\",\"label\":\"差\"}],\"data\":[{\"label\":\"a\",\"d\":-1},{\"label\":\"b\"},{\"label\":\"c\",\"d\":1,\"e\":2}]}");
    try warned(a, r, &.{ "data", "data[1].d", "data[2].e" });
    // A number worse when it goes up, without goodWhen: in a stat, in the title of an area chart and of earnings.
    r = try check(a, "{\"component\":\"stat-card\",\"source\":\"s\",\"stats\":[{\"label\":\"API の COST\",\"value\":3,\"previous\":2}]}");
    try warned(a, r, &.{"stats[0].goodWhen"});
    r = try check(a, "{\"component\":\"stat-card\",\"source\":\"s\",\"stats\":[{\"label\":\"費用\",\"value\":3}]}");
    try testing.expectEqual(0, r.warnings.len);
    r = try check(a, "{\"component\":\"earnings\",\"title\":\"月の料金\",\"source\":\"s\",\"periods\":[{\"id\":\"m\",\"label\":\"今月\",\"trend\":[1,2],\"sources\":[{\"id\":\"a\",\"label\":\"A\",\"amount\":3}]}]}");
    try warned(a, r, &.{"goodWhen"});
    // Dates put in order, and the same date twice.
    r = try check(a,
        \\{"component":"interactive-area-chart","title":"PR","source":"s","ranges":{"7D":[
        \\ {"date":"2026-12-03","value":3},{"date":"2026-12-01","value":1},{"date":"2026-12-01","value":2}]}}
    );
    try testing.expectEqual(2, r.warnings.len);
    try testing.expectEqualStrings("日付の順に並べ替えました", r.warnings[0].message);
    try testing.expectEqualStrings("同じ日付が 1 個あったので、後のほうを残しました", r.warnings[1].message);
    try testing.expect(std.mem.find(u8, r.block.?, "{ \"date\": \"2026-12-01\", \"value\": 2 },") != null);
    // A heatmap without its unit and of a few days.
    r = try check(a, "{\"component\":\"activity-heatmap\",\"title\":\"t\",\"source\":\"s\",\"days\":[{\"date\":\"2026-12-01\",\"value\":1}]}");
    try warned(a, r, &.{ "unit", "days" });
}

test "the tidied block is written as javascript writes it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // Numbers as JSON.stringify writes them, keys of array indexes first, an empty object as the prototype writes it.
    const r = try check(a,
        \\{"component":"bar-chart","title":"年ごと","source":"s","format":{},
        \\ "series":[{"key":"b","label":"B"},{"key":"2026","label":"今年"}],
        \\ "data":[{"label":" 東京 ","b":1.50,"2026":1e21}]}
    );
    try testing.expect(r.ok);
    const block = r.block.?;
    try testing.expect(std.mem.find(u8, block, "\"format\": {  },") != null);
    try testing.expect(std.mem.find(u8, block, "{ \"2026\": 1e+21, \"label\": \"東京\", \"b\": 1.5 }") != null);
    try testing.expectEqualStrings("[]", try check_mod.stringify(a, try json.parse(a, "[]"), ""));
    // An empty array is no leaf, as in check.ts.
    try testing.expectEqualStrings("{\n  \"a\": []\n}", try check_mod.stringify(a, try json.parse(a, "{\"a\":[]}"), ""));
}

fn has(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

test "visual guide gives a component or every one with the shape and the rules" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const all = try visuals.guide(a, null, true);
    for (visuals.CATALOG) |e| {
        try testing.expect(has(all, try std.fmt.allocPrint(a, "### {s}（{s}）", .{ e.id, e.name })));
        try testing.expect(has(all, e.shape));
        try testing.expect(has(all, e.when));
        try testing.expect(has(all, e.not));
    }
    for ([_][]const u8{
        "\"v\": 1",     "\"component\"", "title", "caption", "source", "format", "goodWhen",
        "64 KB",
        "2000 個",
        "8 個",
        "色は選べない",
        "確かめた値だけ",
        "visual_check",
    }) |common| try testing.expect(has(all, common));
    // One component, by its id or its name.
    for ([_][]const u8{ "bar-chart", "Bar Chart", " BAR-CHART " }) |about| {
        const one = try visuals.guide(a, about, true);
        try testing.expect(has(one, "### bar-chart（Bar Chart）"));
        try testing.expect(!has(one, "### donut-chart"));
        try testing.expect(has(one, "## 共通の形"));
    }
    // What is to be shown: every component, to choose from.
    const want = try visuals.guide(a, "リポジトリ別の内訳", true);
    try testing.expect(std.mem.startsWith(u8, want, "# 見せたいもの：リポジトリ別の内訳"));
    try testing.expect(has(want, "### donut-chart") and has(want, "### traffic-card"));
    // One that a reply cannot use: why, and those it can.
    const live = try visuals.guide(a, "live-line-chart", true);
    try testing.expect(has(live, "返答では使えません") and has(live, "interactive-area-chart"));
    try testing.expectEqualStrings(all, try visuals.guide(a, "  ", true));
    // The rule names the tools.
    try testing.expect(has(visuals.RULE_TEXT, "visual_guide") and has(visuals.RULE_TEXT, "visual_check") and has(visuals.RULE_TEXT, "gasho-ui"));
}

test "visual guide tells of data table only with the tables" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const on = try visuals.guide(a, null, true);
    const off = try visuals.guide(a, null, false);
    try testing.expect(has(on, "### data-table（Data Table）"));
    try testing.expect(has(on, "列 8 つ・行 500・セル（行 × 列）2000"));
    try testing.expect(has(on, "行が少なくても data-table で書く"));
    try testing.expect(!has(off, "data-table"));
    for (visuals.CATALOG) |e| {
        if (std.mem.eql(u8, e.id, "data-table")) continue;
        try testing.expect(has(off, try std.fmt.allocPrint(a, "### {s}（{s}）", .{ e.id, e.name })));
    }
    // Asked for by name without them: every component there is, to choose from.
    const asked = try visuals.guide(a, "data-table", false);
    try testing.expect(std.mem.startsWith(u8, asked, "# 見せたいもの：data-table") and !has(asked, "### data-table"));
    try testing.expect(has(try visuals.guide(a, "表", false), "文か Markdown の表で書く"));
    try testing.expect(has(try visuals.guide(a, "表", true), "表にするものは data-table で書く"));
    try testing.expect(has(visuals.TABLE_RULE_TEXT, "data-table") and has(visuals.TABLE_RULE_TEXT, "Markdown"));
    try testing.expect(!has(visuals.RULE_TEXT, "data-table"));

    // visual_check: a component that is not there.
    const table = "{\"component\":\"data-table\",\"columns\":[{\"key\":\"a\",\"label\":\"A\",\"type\":\"text\"}],\"rows\":[{\"a\":1}]}";
    const r = try checkVisual(a, table, false);
    try testing.expect(!r.ok);
    try erred(a, r, &.{"component"});
    try testing.expect(!has(r.errors[0].message, "・data-table"));
    try testing.expect((try check(a, table)).ok);
}
