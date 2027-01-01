// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! automation_cli/tests.rs: `gasho-daemon automation` against a made-up daemon that answers automation.list with `list`
//! and the rest with ok.

const std = @import("std");
const t = std.testing;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const am = @import("automations_cli.zig");

const Allocator = std.mem.Allocator;

const Made = struct {
    arena: std.heap.ArenaAllocator,
    list: []const u8,
    asked: std.ArrayList(json.Value) = .empty,
    out: std.ArrayList([]const u8) = .empty,
    said: []const u8 = "",

    fn init(list: []const u8) Made {
        return .{ .arena = .init(t.allocator), .list = list };
    }

    fn deinit(d: *Made) void {
        d.arena.deinit();
    }

    fn of(ctx: *anyopaque) *Made {
        return @ptrCast(@alignCast(ctx));
    }

    fn request(ctx: *anyopaque, a: Allocator, req: json.Value, why: *Why) am.Error!json.Value {
        _ = why;
        const d = of(ctx);
        const keep = d.arena.allocator();
        const text = json.stringifyAlloc(a, req) catch return error.OutOfMemory;
        d.asked.append(keep, json.parse(keep, keep.dupe(u8, text) catch return error.OutOfMemory) catch unreachable) catch return error.OutOfMemory;
        if (std.mem.eql(u8, util.strOf(req.get("op")) orelse "", "automation.list")) return json.parse(a, d.list) catch unreachable;
        var o = json.empty_object;
        try json.put(a, &o, "ok", .{ .bool = true });
        try json.put(a, &o, "automation", req.get("automation") orelse .null);
        return o;
    }

    fn readFile(_: *anyopaque, a: Allocator, path: []const u8, _: *Why) am.Error![]const u8 {
        return std.fmt.allocPrint(a, "file {s}", .{path});
    }

    fn readStdin(_: *anyopaque, _: Allocator, _: *Why) am.Error![]const u8 {
        return "/auto-review-triage {number}\n";
    }

    fn print(ctx: *anyopaque, text: []const u8) void {
        const d = of(ctx);
        const keep = d.arena.allocator();
        d.out.append(keep, keep.dupe(u8, text) catch return) catch return;
    }

    fn resolve(_: *anyopaque, a: Allocator, p: []const u8) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(a, "/here/{s}", .{p});
    }

    fn hereRepo(_: *anyopaque, _: Allocator) am.Error!?[]const u8 {
        return "o/here";
    }

    fn cli(d: *Made) am.Cli {
        return .{ .context = d, .request = request, .read_file = readFile, .read_stdin = readStdin, .out = print, .resolve = resolve, .here_repo = hereRepo };
    }

    fn run(d: *Made, args: []const []const u8) !void {
        const keep = d.arena.allocator();
        var why: Why = .{};
        const c = d.cli();
        am.automationCommand(keep, args, &c, &why) catch |e| {
            d.said = why.text;
            return e;
        };
    }

    /// The words of `s`, separated by single spaces.
    fn line(d: *Made, s: []const u8) !void {
        const keep = d.arena.allocator();
        var words: std.ArrayList([]const u8) = .empty;
        var it = std.mem.splitScalar(u8, s, ' ');
        while (it.next()) |w| try words.append(keep, w);
        return d.run(words.items);
    }

    /// The request of `op` made.
    fn askedOp(d: *Made, op: []const u8) json.Value {
        for (d.asked.items) |r| if (std.mem.eql(u8, util.strOf(r.get("op")) orelse "", op)) return r;
        @panic("not asked");
    }

    fn onlyListed(d: *Made) !void {
        for (d.asked.items) |r| try t.expectEqualStrings("automation.list", util.strOf(r.get("op")).?);
    }

    fn expectJson(d: *Made, want: []const u8, got: json.Value) !void {
        const keep = d.arena.allocator();
        const w = try json.parse(keep, want);
        if (!json.Value.eql(w, got)) {
            std.debug.print("want {s}\ngot  {s}\n", .{ want, try json.stringifyAlloc(keep, got) });
            return error.TestExpectedEqual;
        }
    }
};

const EMPTY = "{\"ok\":true,\"active\":true,\"automations\":[]}";
const TRIAGE = "{\"id\":\"a1\",\"name\":\"triage\",\"folder\":{\"type\":\"worktree\"},\"prompt\":\"p\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"approver\",\"body\":\"Reject\"}}";
const DRAFT = "{\"id\":\"d1\",\"name\":\"朝のまとめ\",\"draft\":true,\"enabled\":false,\"emoji\":\"☀️\",\"chatSessionId\":\"c1\"}";

fn listOf(comptime items: []const u8) []const u8 {
    return "{\"ok\":true,\"active\":true,\"automations\":[" ++ items ++ "]}";
}

fn get(v: json.Value, k: []const u8) json.Value {
    return v.get(k) orelse .null;
}

test "add makes the automation of the options with the current folder's repository" {
    var d: Made = .init(EMPTY);
    defer d.deinit();
    try d.line("add --name triage --on review --author approver --state changes_requested --worktree --prompt -");
    try d.expectJson(
        "{\"name\":\"triage\",\"folder\":{\"type\":\"worktree\"},\"prompt\":\"/auto-review-triage {number}\\n\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/here\",\"author\":\"approver\",\"state\":\"changes_requested\"}}",
        get(d.askedOp("automation.add"), "automation"),
    );
    try t.expect(std.mem.find(u8, d.out.items[0], "\"triage\"") != null);

    var e: Made = .init(EMPTY);
    defer e.deinit();
    try e.line("add --name m --on schedule --at 09:00 --days mon,fri --cwd w --prompt-file f");
    try e.expectJson(
        "{\"name\":\"m\",\"folder\":{\"type\":\"path\",\"path\":\"/here/w\"},\"prompt\":\"file f\",\"trigger\":{\"type\":\"schedule\",\"at\":\"09:00\",\"days\":[\"mon\",\"fri\"]}}",
        get(e.askedOp("automation.add"), "automation"),
    );
}

test "edit changes only what its options say" {
    var d: Made = .init(listOf(TRIAGE));
    defer d.deinit();
    try d.line("edit triage --body  --state approved");
    const r = d.askedOp("automation.update");
    try t.expectEqualStrings("a1", util.strOf(r.get("id")).?);
    const x = get(r, "automation");
    try d.expectJson("{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"approver\",\"state\":\"approved\"}", get(x, "trigger"));
    try t.expectEqualStrings("p", util.strOf(x.get("prompt")).?);
    try t.expectEqualStrings("worktree", util.strOf(get(x, "folder").get("type")).?);

    // Another event starts without the conditions of the one before.
    var e: Made = .init(listOf(TRIAGE));
    defer e.deinit();
    try e.line("edit a1 --on checks --conclusion failure");
    try e.expectJson("{\"type\":\"checks\",\"repo\":\"o/r\",\"conclusion\":\"failure\"}", get(get(e.askedOp("automation.update"), "automation"), "trigger"));
}

test "wrong options are refused before the daemon is asked" {
    for ([_][]const u8{
        "add --name t --on review --worktree --cwd w --prompt p",
        "add --name t --on review --worktree",
        "add --name t --on review --conclusion failure --worktree --prompt p",
        "add --name t --on release --worktree --prompt p",
        "add --name t --on schedule --cwd w --prompt p",
        "add --name t --on review --worktree --prompt p --prompt q",
        "pause",
        "pause t --limit 3",
        "runs --limit many",
        "runs --limit 1_0",
        "list --verbose",
    }) |wrong| {
        var d: Made = .init(EMPTY);
        defer d.deinit();
        try t.expectError(error.Failed, d.line(wrong));
        try d.onlyListed();
    }
}

test "pause, resume, remove and runs ask the daemon" {
    var d: Made = .init(EMPTY);
    defer d.deinit();
    for ([_][]const u8{ "pause triage", "resume a1", "remove triage", "runs triage --limit 5" }) |x| try d.line(x);
    const want = [_][]const u8{
        "{\"op\":\"automation.set\",\"id\":\"triage\",\"enabled\":false}",
        "{\"op\":\"automation.set\",\"id\":\"a1\",\"enabled\":true}",
        "{\"op\":\"automation.remove\",\"id\":\"triage\"}",
        "{\"op\":\"automation.runs\",\"id\":\"triage\",\"limit\":5}",
    };
    try t.expectEqual(want.len, d.asked.items.len);
    for (want, d.asked.items) |w, got| try d.expectJson(w, got);
}

test "add and edit make an automation of a review requested, and put Claude in Chrome on and off" {
    var d: Made = .init("{\"ok\":true,\"active\":true,\"reviewRequestActive\":true,\"automations\":[]}");
    defer d.deinit();
    try d.line("add --name epic-review --on review-request --repo o/e --reviewer @me --author bot --cwd e --chrome --prompt /epic-review");
    try d.expectJson(
        "{\"name\":\"epic-review\",\"folder\":{\"type\":\"path\",\"path\":\"/here/e\"},\"prompt\":\"/epic-review\",\"chrome\":true,\"trigger\":{\"type\":\"reviewRequest\",\"repo\":\"o/e\",\"reviewer\":\"@me\",\"author\":\"bot\"}}",
        get(d.askedOp("automation.add"), "automation"),
    );

    const epic = listOf("{\"id\":\"a2\",\"name\":\"epic-review\",\"folder\":{\"type\":\"path\",\"path\":\"/e\"},\"prompt\":\"p\",\"chrome\":true,\"trigger\":{\"type\":\"reviewRequest\",\"repo\":\"o/e\",\"reviewer\":\"@me\"}}");
    // Changed: the same event keeps its conditions and Claude in Chrome unless told.
    var e: Made = .init(epic);
    defer e.deinit();
    try e.line("edit a2 --author bot");
    var r = get(e.askedOp("automation.update"), "automation");
    try e.expectJson("{\"type\":\"reviewRequest\",\"repo\":\"o/e\",\"reviewer\":\"@me\",\"author\":\"bot\"}", get(r, "trigger"));
    try t.expectEqual(true, json.Value.asBool(r.get("chrome")).?);
    var f: Made = .init(epic);
    defer f.deinit();
    try f.line("edit epic-review --chrome=false");
    r = get(f.askedOp("automation.update"), "automation");
    try t.expect(r.get("chrome") == null);
    try t.expectEqualStrings("reviewRequest", util.strOf(get(r, "trigger").get("type")).?);

    var g: Made = .init(listOf(TRIAGE));
    defer g.deinit();
    try g.line("edit triage --chrome");
    try t.expectEqual(true, json.Value.asBool(get(g.askedOp("automation.update"), "automation").get("chrome")).?);

    for ([_][]const u8{
        "add --name t --on review-request --state approved --worktree --prompt p",
        "add --name t --on review --reviewer me --worktree --prompt p",
        "add --name t --on review --chrome=yes --worktree --prompt p",
        "add --name t --on review --chrome --chrome --worktree --prompt p",
        "pause t --chrome",
    }) |wrong| {
        var h: Made = .init(EMPTY);
        defer h.deinit();
        try t.expectError(error.Failed, h.line(wrong));
        try h.onlyListed();
    }
}

test "add and edit give an emoji and take it away" {
    var d: Made = .init(EMPTY);
    defer d.deinit();
    try d.line("add --name m --emoji 🔧 --on schedule --at 09:00 --cwd w --prompt p");
    try t.expectEqualStrings("🔧", util.strOf(get(d.askedOp("automation.add"), "automation").get("emoji")).?);

    const with_emoji = listOf("{\"id\":\"a1\",\"name\":\"triage\",\"emoji\":\"👀\",\"folder\":{\"type\":\"worktree\"},\"prompt\":\"p\",\"trigger\":{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"approver\",\"body\":\"Reject\"}}");
    var e: Made = .init(with_emoji);
    defer e.deinit();
    try e.line("edit triage --emoji 🩹");
    const sent = get(e.askedOp("automation.update"), "automation");
    try t.expectEqualStrings("🩹", util.strOf(sent.get("emoji")).?);
    try e.expectJson("{\"type\":\"review\",\"repo\":\"o/r\",\"author\":\"approver\",\"body\":\"Reject\"}", get(sent, "trigger"));
    var f: Made = .init(listOf(TRIAGE));
    defer f.deinit();
    try f.run(&.{ "edit", "triage", "--emoji", "" });
    try t.expectEqualStrings("", util.strOf(get(f.askedOp("automation.update"), "automation").get("emoji")).?);
    // Not given: the daemon keeps the one there is.
    var g: Made = .init(listOf(TRIAGE));
    defer g.deinit();
    try g.line("edit triage --name t2");
    try t.expect(get(g.askedOp("automation.update"), "automation").get("emoji") == null);
}

test "edit defines a draft with all of its definition at once" {
    var d: Made = .init(listOf(DRAFT));
    defer d.deinit();
    try d.line("edit d1 --on schedule --at 09:00 --days mon,fri --cwd w --prompt /cur");
    try d.expectJson(
        "{\"op\":\"automation.update\",\"id\":\"d1\",\"automation\":{\"name\":\"朝のまとめ\",\"trigger\":{\"type\":\"schedule\",\"at\":\"09:00\",\"days\":[\"mon\",\"fri\"]},\"folder\":{\"type\":\"path\",\"path\":\"/here/w\"},\"prompt\":\"/cur\"}}",
        d.askedOp("automation.update"),
    );
    // Renamed only, it stays a draft: no definition is sent.
    var e: Made = .init(listOf(DRAFT));
    defer e.deinit();
    try e.line("edit 朝のまとめ --name 朝 --emoji 🌅");
    try e.expectJson("{\"name\":\"朝\",\"emoji\":\"🌅\"}", get(e.askedOp("automation.update"), "automation"));
    // A part of a definition is refused before the daemon is asked.
    for ([_][]const u8{
        "edit d1 --on schedule --at 09:00 --cwd w",
        "edit d1 --on schedule --at 09:00 --prompt p",
        "edit d1 --cwd w --prompt p",
        "edit d1 --chrome",
    }) |x| {
        var f: Made = .init(listOf(DRAFT));
        defer f.deinit();
        try t.expectError(error.Failed, f.line(x));
        try t.expect(std.mem.find(u8, f.said, "is a draft") != null);
        try f.onlyListed();
    }
}

test "add and edit make an automation of the sessions that stop in a folder" {
    var d: Made = .init(EMPTY);
    defer d.deinit();
    try d.line("add --name answer --on session --state ended --body ❓ --in epic --worktree --prompt {session}");
    try d.expectJson(
        "{\"name\":\"answer\",\"folder\":{\"type\":\"worktree\"},\"prompt\":\"{session}\",\"trigger\":{\"type\":\"session\",\"in\":\"/here/epic\",\"state\":\"ended\",\"body\":\"❓\"}}",
        get(d.askedOp("automation.add"), "automation"),
    );

    // Changed: the folder stays; made from one of GitHub's events, it has no repository.
    const answer = "{\"id\":\"a3\",\"name\":\"answer\",\"folder\":{\"type\":\"worktree\"},\"prompt\":\"p\",\"trigger\":{\"type\":\"session\",\"in\":\"/w\",\"state\":\"ended\",\"body\":\"❓\"}}";
    var e: Made = .init(listOf(answer ++ "," ++ TRIAGE));
    defer e.deinit();
    try e.run(&.{ "edit", "answer", "--state", "" });
    try e.expectJson("{\"type\":\"session\",\"in\":\"/w\",\"body\":\"❓\"}", get(get(e.askedOp("automation.update"), "automation"), "trigger"));
    var f: Made = .init(listOf(TRIAGE));
    defer f.deinit();
    try f.line("edit triage --on session --in w");
    try f.expectJson("{\"type\":\"session\",\"in\":\"/here/w\"}", get(get(f.askedOp("automation.update"), "automation"), "trigger"));
}

test "an automation of the sessions that stop is not made without their folder" {
    for ([_][2][]const u8{
        .{ "add --name t --on session --worktree --prompt p", "--in" },
        .{ "add --name t --on session --state question --cwd w --prompt p", "--in" },
        .{ "add --name t --on session --in w --repo o/r --worktree --prompt p", "--repo" },
        .{ "add --name t --on session --in w --author me --worktree --prompt p", "--author" },
        .{ "add --name t --on review --in w --worktree --prompt p", "--in" },
    }) |w| {
        var d: Made = .init(EMPTY);
        defer d.deinit();
        try t.expectError(error.Failed, d.line(w[0]));
        try t.expect(std.mem.find(u8, d.said, w[1]) != null);
        try t.expectEqual(0, d.asked.items.len);
    }
    // Taken away, it is as if not given.
    var d: Made = .init(listOf("{\"id\":\"a3\",\"name\":\"answer\",\"folder\":{\"type\":\"worktree\"},\"prompt\":\"p\",\"trigger\":{\"type\":\"session\",\"in\":\"/w\"}}"));
    defer d.deinit();
    try t.expectError(error.Failed, d.run(&.{ "edit", "answer", "--in", "" }));
    try t.expect(std.mem.find(u8, d.said, "--in") != null);
}
