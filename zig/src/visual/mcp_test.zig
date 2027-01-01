// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Gasho's MCP server as an agent speaks to it (mcp/tests.rs): initialize, the notification after it, tools/list and
// tools/call.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const g = @import("g2rusl/root.zig");
const mcp = @import("mcp.zig");
const guide_of = @import("guide.zig");
const visuals = @import("visuals.zig");
const steps = @import("../session/steps.zig");
const orchestration = @import("../system/orchestration.zig");
const Tools = mcp.Tools;

/// The server as the sessions started before `--tools` run it: the figures' tools alone.
const VISUALS: Tools = .{ .visuals = true };

const Server = struct {
    arena: std.heap.ArenaAllocator = .init(testing.allocator),

    fn deinit(s: *Server) void {
        s.arena.deinit();
    }

    fn a(s: *Server) Allocator {
        return s.arena.allocator();
    }

    fn line(s: *Server, on: Tools, text: []const u8) !?json.Value {
        return mcp.answerLine(s.a(), testing.io, on, text);
    }

    fn ask(s: *Server, on: Tools, text: []const u8) !json.Value {
        return (try s.line(on, text)) orelse error.NoAnswer;
    }

    fn call(s: *Server, on: Tools, name: []const u8, arguments: []const u8) !json.Value {
        return s.ask(on, try std.fmt.allocPrint(s.a(), "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"{s}\",\"arguments\":{s}}}}}", .{ name, arguments }));
    }

    fn result(s: *Server, on: Tools, name: []const u8, arguments: []const u8) !json.Value {
        return (try s.call(on, name, arguments)).get("result") orelse error.NoResult;
    }

    fn names(s: *Server, on: Tools) ![]const []const u8 {
        const got = try s.ask(on, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}");
        var out: std.ArrayList([]const u8) = .empty;
        for (got.get("result").?.get("tools").?.array.items) |t| try out.append(s.a(), t.get("name").?.string);
        return out.items;
    }

    fn expectNames(s: *Server, on: Tools, want: []const []const u8) !void {
        const got = try s.names(on);
        try testing.expectEqual(want.len, got.len);
        for (want, got) |w, g_| try testing.expectEqualStrings(w, g_);
    }

    fn expectJson(s: *Server, want: []const u8, got: json.Value) !void {
        try testing.expectEqualStrings(want, try json.stringifyAlloc(s.a(), got));
    }

    fn textOf(r: json.Value) []const u8 {
        return r.get("content").?.array.items[0].get("text").?.string;
    }
};

test "it says its tools and answers in the version of MCP the client asks for" {
    var s: Server = .{};
    defer s.deinit();
    var a = try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"claude-code\",\"version\":\"2.1.345\"}}}");
    try testing.expectEqualStrings("2.0", a.get("jsonrpc").?.string);
    try testing.expectEqual(@as(i64, 1), a.get("id").?.int);
    const r = a.get("result").?;
    try testing.expectEqualStrings("2025-06-18", r.get("protocolVersion").?.string);
    try s.expectJson("{\"tools\":{}}", r.get("capabilities").?);
    try testing.expectEqualStrings("gasho", r.get("serverInfo").?.get("name").?.string);
    try testing.expectEqualStrings(visuals.RULE_TEXT, r.get("instructions").?.string);
    // A version it does not know: its newest.
    a = try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":\"x\",\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"1999-01-01\"}}");
    try testing.expectEqualStrings("x", a.get("id").?.string);
    try testing.expectEqualStrings("2025-11-25", a.get("result").?.get("protocolVersion").?.string);
    // Notifications get no answer.
    try testing.expect(try s.line(VISUALS, "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}") == null);
    try testing.expect(try s.line(VISUALS, "  ") == null);
    try s.expectJson("{}", (try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}")).get("result").?);

    const tools = (try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}")).get("result").?.get("tools").?.array.items;
    try s.expectNames(VISUALS, &.{ "visual_guide", "visual_check" });
    try s.expectJson("[\"block\"]", tools[1].get("inputSchema").?.get("required").?);
    try testing.expectEqualStrings("string", tools[0].get("inputSchema").?.get("properties").?.get("about").?.get("type").?.string);
    for (tools) |t| try testing.expect(t.get("annotations").?.get("readOnlyHint").?.bool);
}

test "visual_check answers the errors and warnings with their places and the block to place" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    const block = struct {
        fn of(al: Allocator, text: []const u8) ![]const u8 {
            var o = json.empty_object;
            try json.put(al, &o, "block", .{ .string = text });
            return json.stringifyAlloc(al, o);
        }
    };
    // A fixture with an error and a warning: the place of each.
    const broken = "{ \"component\": \"funnel-chart\", \"title\": \"流れ\", \"stages\": [{ \"label\": \"Issue\", \"value\": \"12\" }, { \"label\": \"PR\", \"value\": 5 }] }";
    var r = try s.result(VISUALS, "visual_check", try block.of(a, broken));
    try testing.expect(!r.get("isError").?.bool);
    var text = Server.textOf(r);
    try testing.expect(std.mem.startsWith(u8, text, "置けません。誤りが 1 件あります。"));
    try testing.expect(std.mem.find(u8, text, "誤り：\n- `stages[0].value`：数を文字列で書いています（引用符を外す）") != null);
    try testing.expect(std.mem.find(u8, text, "警告：\n- `source`：") != null);
    try testing.expect(std.mem.find(u8, text, "```gasho-ui") == null);
    var sc = r.get("structuredContent").?;
    try testing.expect(!sc.get("ok").?.bool);
    try testing.expectEqualStrings("stages[0].value", sc.get("errors").?.array.items[0].get("path").?.string);
    try testing.expect(sc.get("block") == null);

    // Fenced, and right: the block to place, with the warnings.
    const right = "```gasho-ui\n{ \"component\": \"funnel-chart\", \"title\": \"流れ\", \"stages\": [{ \"label\": \"Issue\", \"value\": 12 }, { \"label\": \"PR\", \"value\": 5 }] }\n```";
    r = try s.result(VISUALS, "visual_check", try block.of(a, right));
    text = Server.textOf(r);
    try testing.expect(std.mem.startsWith(u8, text, "置けますが、警告が 1 件あります。"));
    sc = r.get("structuredContent").?;
    const tidied = sc.get("block").?.string;
    try testing.expect(std.mem.startsWith(u8, tidied, "```gasho-ui\n{\n  \"v\": 1,"));
    try testing.expect(std.mem.endsWith(u8, text, try std.fmt.allocPrint(a, "返答には、次のブロックをそのまま置きます。\n\n{s}", .{tidied})));

    // Unreadable JSON: the whole block is the place.
    text = Server.textOf(try s.result(VISUALS, "visual_check", try block.of(a, "{ \"component\": ")));
    try testing.expect(std.mem.find(u8, text, "- （全体）：JSON として読めません：") != null);

    // No block: said, as an error of the call.
    r = try s.result(VISUALS, "visual_check", "{}");
    try testing.expect(r.get("isError").?.bool);
}

test "visual_guide answers with the catalog or one component" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    const all = try s.result(VISUALS, "visual_guide", "{}");
    try testing.expect(!all.get("isError").?.bool);
    try testing.expectEqualStrings(try visuals.guide(a, null, false), Server.textOf(all));
    const one = try s.result(VISUALS, "visual_guide", "{\"about\":\"funnel-chart\"}");
    try testing.expectEqualStrings(try visuals.guide(a, "funnel-chart", false), Server.textOf(one));
    // Without arguments at all.
    const none = try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"visual_guide\"}}");
    try testing.expectEqualStrings(try visuals.guide(a, null, false), Server.textOf(none.get("result").?));
}

test "what it does not know is an error of JSON-RPC" {
    var s: Server = .{};
    defer s.deinit();
    var a = try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"draw\"}}");
    try testing.expectEqual(@as(i64, -32602), a.get("error").?.get("code").?.int);
    a = try s.ask(VISUALS, "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"resources/list\"}");
    try testing.expectEqual(@as(i64, -32601), a.get("error").?.get("code").?.int);
    try s.expectJson("{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}", try s.ask(VISUALS, "{ not json"));
    // A batch: an answer for each request.
    a = try s.ask(VISUALS, "[{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"},{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}]");
    try s.expectJson("[{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}]", a);
}

test "it serves a line for each message until its input ends" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    const input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n" ++
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n" ++
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n" ++
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"visual_check\",\"arguments\":{\"block\":\"{}\"}}}";
    var reader: Io.Reader = .fixed(input);
    var out: Io.Writer.Allocating = .init(testing.allocator);
    defer out.deinit();
    try mcp.serve(testing.allocator, testing.io, VISUALS, &reader, &out.writer);
    var it = std.mem.tokenizeScalar(u8, out.written(), '\n');
    var lines: std.ArrayList(json.Value) = .empty;
    while (it.next()) |l| try lines.append(a, try json.parse(a, l));
    try testing.expectEqual(@as(usize, 3), lines.items.len);
    for (lines.items, 1..) |l, i| try testing.expectEqual(@as(i64, @intCast(i)), l.get("id").?.int);
    try testing.expectEqualStrings("component", lines.items[2].get("result").?.get("structuredContent").?.get("errors").?.array.items[0].get("path").?.string);
}

test "the tools it serves are those --tools names, and the figures alone without it" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    try testing.expect(Tools.ofArgs(&.{}).eql(VISUALS));
    const only_steps: Tools = .{ .steps = true };
    const both: Tools = .{ .visuals = true, .steps = true };
    try testing.expect(Tools.ofArgs(&.{ "--tools", "steps" }).eql(only_steps));
    try testing.expect(Tools.ofArgs(&.{"--tools=visuals,steps"}).eql(both));
    try testing.expect(Tools.ofArgs(&.{ "--tools", "steps,later" }).eql(only_steps));
    try testing.expect(Tools.ofArgs(&.{ "--tools", "" }).eql(.{}));
    try testing.expectEqualStrings("visuals,steps", try both.words(a));
    try testing.expect(Tools.ofArgs(&.{ "--tools", try both.words(a) }).eql(both));

    try s.expectNames(only_steps, &.{"set_steps"});
    try s.expectNames(both, &.{ "visual_guide", "visual_check", "set_steps" });
    const init = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}";
    try testing.expectEqualStrings(steps.RULE_TEXT, (try s.ask(only_steps, init)).get("result").?.get("instructions").?.string);
    try testing.expectEqualStrings(
        try std.mem.concat(a, u8, &.{ visuals.RULE_TEXT, steps.RULE_TEXT }),
        (try s.ask(both, init)).get("result").?.get("instructions").?.string,
    );
    // A tool it does not serve is not known: set_steps without steps, the figures' without visuals.
    try testing.expectEqual(@as(i64, -32602), (try s.call(VISUALS, "set_steps", "{}")).get("error").?.get("code").?.int);
    try testing.expectEqual(@as(i64, -32602), (try s.call(only_steps, "visual_guide", "{}")).get("error").?.get("code").?.int);
}

test "set_steps takes a right list and refuses the others as an error of the tool" {
    var s: Server = .{};
    defer s.deinit();
    const on: Tools = .{ .steps = true };
    const r = try s.result(on, "set_steps", "{\"steps\":[{\"title\":\"読む\",\"status\":\"completed\"},{\"title\":\"書く\",\"status\":\"in_progress\"},{\"title\":\"確かめる\",\"status\":\"pending\"}]}");
    try testing.expect(!r.get("isError").?.bool);
    try testing.expectEqualStrings("工程を受けました（3 件中 1 件完了）。今の工程：書く。", Server.textOf(r));
    for ([_][2][]const u8{
        .{ "[{\"title\":\"読む\",\"status\":\"in_progress\"},{\"title\":\"書く\",\"status\":\"in_progress\"}]", "in_progress の工程が 2 つあります" },
        .{ "[{\"title\":\"\",\"status\":\"pending\"}]", "工程の名前が空です" },
        .{ "[{\"title\":\"読む\",\"status\":\"doing\"}]", "知らない状態です（doing）" },
    }) |case| {
        const got = try s.result(on, "set_steps", try std.fmt.allocPrint(s.a(), "{{\"steps\":{s}}}", .{case[0]}));
        try testing.expect(got.get("isError").?.bool);
        try testing.expect(std.mem.find(u8, Server.textOf(got), case[1]) != null);
    }
    const tools = (try s.ask(on, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}")).get("result").?.get("tools").?.array.items;
    try s.expectJson("[\"steps\"]", tools[0].get("inputSchema").?.get("required").?);
    try s.expectJson("[\"pending\",\"in_progress\",\"completed\"]", tools[0].get("inputSchema").?.get("properties").?.get("steps").?.get("items").?.get("properties").?.get("status").?.get("enum").?);
}

test "the cards' tools and the rule's paragraph are there with g2rusl alone" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    const on: Tools = .{ .visuals = true, .g2rusl = true };
    try testing.expectEqualStrings("visuals,g2rusl", try on.words(a));
    try testing.expect(Tools.ofArgs(&.{ "--tools", try on.words(a) }).eql(on));
    try s.expectNames(on, &.{ "visual_guide", "visual_check", "g2_guide", "g2_check" });
    try s.expectNames(VISUALS, &.{ "visual_guide", "visual_check" });
    try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ visuals.RULE_TEXT, mcp.G2_RULE_TEXT }), try on.rule(a));
    try testing.expectEqualStrings(visuals.RULE_TEXT, try VISUALS.rule(a));

    try testing.expectEqual(@as(i64, -32602), (try s.call(VISUALS, "g2_check", "{}")).get("error").?.get("code").?.int);
    try testing.expectEqual(@as(i64, -32602), (try s.call(VISUALS, "g2_guide", "{}")).get("error").?.get("code").?.int);
    const guide = try s.result(on, "g2_guide", "{}");
    try testing.expectEqualStrings(try guide_of.guide(a), Server.textOf(guide));

    const choose = guide_of.EXAMPLES[0];
    var args = json.empty_object;
    try json.put(a, &args, "source", .{ .string = choose });
    const right = try s.result(on, "g2_check", try json.stringifyAlloc(a, args));
    try testing.expect(!right.get("isError").?.bool);
    const ticket = right.get("structuredContent").?.get("ticket").?.string;
    const t = g.ticket(choose);
    try testing.expectEqualStrings(&t, ticket);
    try testing.expect(std.mem.find(u8, Server.textOf(right), try std.fmt.allocPrint(a, "[g2:{s}]", .{ticket})) != null);
    const wrong = try s.result(on, "g2_check", "{\"source\":\"<Card title=\\\"t\\\">\\n  {none}\\n</Card>\"}");
    try testing.expect(!wrong.get("structuredContent").?.get("ok").?.bool);
    try testing.expectEqual(@as(i64, 2), wrong.get("structuredContent").?.get("diagnostics").?.array.items[0].get("line").?.int);
    try testing.expect(std.mem.find(u8, Server.textOf(wrong), "[g2:") == null);
    try testing.expect((try s.result(on, "g2_check", "{}")).get("isError").?.bool);
}

test "the tables are in visual_guide, visual_check and the rule with table alone" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    const on: Tools = .{ .visuals = true, .table = true };
    try testing.expectEqualStrings("visuals,table", try on.words(a));
    try testing.expect(Tools.ofArgs(&.{ "--tools", "visuals,table" }).eql(on));
    // Without the figures' tools, "table" is not said.
    try testing.expectEqualStrings("", try (Tools{ .table = true }).words(a));
    try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ visuals.RULE_TEXT, visuals.TABLE_RULE_TEXT }), try on.rule(a));
    try testing.expectEqualStrings(visuals.RULE_TEXT, try VISUALS.rule(a));

    const has = struct {
        fn f(hay: []const u8, needle: []const u8) bool {
            return std.mem.find(u8, hay, needle) != null;
        }
    }.f;
    try testing.expect(has(Server.textOf(try s.result(on, "visual_guide", "{}")), "### data-table（Data Table）"));
    try testing.expect(std.mem.startsWith(u8, Server.textOf(try s.result(on, "visual_guide", "{\"about\":\"data-table\"}")), "# 部品 data-table"));
    try testing.expect(!has(Server.textOf(try s.result(VISUALS, "visual_guide", "{}")), "data-table"));
    try testing.expect(!has(Server.textOf(try s.result(VISUALS, "visual_guide", "{\"about\":\"data-table\"}")), "### data-table"));

    const table = "{\"block\":\"{ \\\"component\\\": \\\"data-table\\\", \\\"title\\\": \\\"表\\\", \\\"source\\\": \\\"見本\\\", \\\"columns\\\": [{ \\\"key\\\": \\\"a\\\", \\\"label\\\": \\\"A\\\", \\\"type\\\": \\\"text\\\" }], \\\"rows\\\": [{ \\\"a\\\": \\\"x\\\" }] }\"}";
    const with = (try s.result(on, "visual_check", table)).get("structuredContent").?;
    try testing.expect(with.get("ok").?.bool);
    const off = (try s.result(VISUALS, "visual_check", table)).get("structuredContent").?;
    try testing.expect(!off.get("ok").?.bool);
    try testing.expectEqualStrings("component", off.get("errors").?.array.items[0].get("path").?.string);
}

// 4rtofl/Gasho.Daemon#500: the orchestration tools and their paragraph of the rule, with "orchestration" alone: a
// session whose start did not ask for them is given what it was given before.
test "the orchestration tools and their rule are there with orchestration alone" {
    var s: Server = .{};
    defer s.deinit();
    const a = s.a();
    var now: Tools = Tools.ALL;
    now.screen = true;
    const Start = struct { no_screen: bool = false, tables: bool = false, g2rusl: bool = false, orchestration: bool = false };
    const on = now.asked(Start{ .orchestration = true });
    const off = now.asked(Start{});
    try testing.expect(off.eql(now));
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s},orchestration", .{try off.words(a)}), try on.words(a));
    try testing.expect(Tools.ofArgs(&.{ "--tools", try on.words(a) }).eql(on));
    for (try s.names(off)) |n| try testing.expect(!std.mem.startsWith(u8, n, "orchestration"));
    var with: std.ArrayList([]const u8) = .empty;
    try with.appendSlice(a, try s.names(off));
    try with.appendSlice(a, &orchestration.NAMES);
    try s.expectNames(on, with.items);
    try testing.expect(std.mem.find(u8, try off.rule(a), "orchestration") == null);
    try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ try off.rule(a), mcp.ORCHESTRATION_RULE_TEXT }), try on.rule(a));
    try testing.expectEqual(@as(i64, -32602), (try s.call(off, "orchestration_roster", "{}")).get("error").?.get("code").?.int);

    // A session that starts again keeps its own, whatever a session started now is given.
    try testing.expect(on.again(now).eql(on));
    try testing.expect(off.again(on).eql(off));
}
