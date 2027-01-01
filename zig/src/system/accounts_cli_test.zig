// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon account` against a made-up daemon that answers each request with `answer` (account_cli/tests.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const control = @import("../core/control.zig");
const cli = @import("accounts_cli.zig");

const KEY = "sk-gasho-test-not-a-real-key";
const URL = "https://api.example.com";

const Fake = struct {
    arena: std.heap.ArenaAllocator,
    answer: []const u8,
    asked: std.ArrayList(json.Value) = .empty,
    out: std.ArrayList([]const u8) = .empty,
    why: Why = .{},

    fn init(answer: []const u8) Fake {
        return .{ .arena = .init(testing.allocator), .answer = answer };
    }

    fn deinit(f: *Fake) void {
        f.arena.deinit();
    }

    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    fn request(ctx: *anyopaque, _: Allocator, req: json.Value, _: *Why) control.Error!json.Value {
        const f = of(ctx);
        try f.asked.append(f.arena.allocator(), req);
        return json.parse(f.arena.allocator(), f.answer) catch error.OutOfMemory;
    }

    fn readFile(ctx: *anyopaque, a: Allocator, file: []const u8, why: *Why) control.Error![]const u8 {
        _ = ctx;
        if (std.mem.eql(u8, file, "/keys/k")) return KEY ++ "\n";
        return why.fail(a, "{s}: No such file or directory", .{file});
    }

    fn readStdin(_: *anyopaque, _: Allocator, _: *Why) control.Error![]const u8 {
        return KEY ++ "\n";
    }

    fn print(ctx: *anyopaque, shown: []const u8) void {
        const f = of(ctx);
        const a = f.arena.allocator();
        f.out.append(a, a.dupe(u8, shown) catch return) catch {};
    }

    fn run(f: *Fake, line: []const u8) control.Error!void {
        const a = f.arena.allocator();
        var args: std.ArrayList([]const u8) = .empty;
        var it = std.mem.splitScalar(u8, line, ' ');
        while (it.next()) |x| try args.append(a, x);
        const io: cli.AccountCli = .{ .context = f, .request = request, .read_file = readFile, .read_stdin = readStdin, .out = print };
        try cli.accountCommand(a, args.items, &io, &f.why);
    }

    fn text(f: *Fake, v: json.Value) ![]const u8 {
        return json.stringifyAlloc(f.arena.allocator(), v);
    }

    fn parsed(f: *Fake, s: []const u8) ![]const u8 {
        const a = f.arena.allocator();
        return json.stringifyAlloc(a, try json.parse(a, s));
    }
};

const ACCOUNT = "{\"id\":\"a1\",\"api\":{\"name\":\"Local\",\"model\":\"qwen\"},\"active\":true}";
const ADDED = "{\"ok\":true,\"id\":\"a1\",\"active\":true,\"account\":" ++ ACCOUNT ++ "}";

test "add api sends the key read from a file or standard input and prints the account without it" {
    var d: Fake = .init(ADDED);
    defer d.deinit();
    try d.run("add-api --name Local --url " ++ URL ++ " --model qwen --context-tokens 32768 --key-file /keys/k");
    try testing.expectEqualStrings(
        try d.parsed("{\"op\":\"account.add-api\",\"name\":\"Local\",\"url\":\"" ++ URL ++ "\",\"model\":\"qwen\",\"key\":\"" ++ KEY ++ "\\n\",\"contextTokens\":32768}"),
        try d.text(d.asked.items[0]),
    );
    try testing.expectEqualStrings(try d.parsed(ACCOUNT), try d.parsed(d.out.items[0]));

    var e: Fake = .init(ADDED);
    defer e.deinit();
    try e.run("add-api --name=Local --url=http://localhost:8080 --model=qwen --key-stdin");
    try testing.expectEqualStrings(KEY ++ "\n", json.Value.asString(e.asked.items[0].get("key")).?);
}

test "add api never takes the key as an argument and needs exactly one way to read it" {
    for ([_][]const u8{
        "add-api --name L --url " ++ URL ++ " --model m --key " ++ KEY,
        "add-api --name L --url " ++ URL ++ " --model m --key=" ++ KEY,
        "add-api --name L --url " ++ URL ++ " --model m",
        "add-api --name L --url " ++ URL ++ " --model m --key-file /keys/k --key-stdin",
        "add-api --name L --url " ++ URL ++ " --model m --key-file /keys/none",
        "add-api --url " ++ URL ++ " --model m --key-stdin",
        "add-api --name L --url " ++ URL ++ " --model m --context-tokens many --key-stdin",
    }) |line| {
        var d: Fake = .init("{\"ok\":true}");
        defer d.deinit();
        try testing.expectError(error.Failed, d.run(line));
        try testing.expectEqual(0, d.asked.items.len);
        try testing.expect(std.mem.find(u8, d.why.text, KEY) == null);
    }
}

test "list prints the accounts" {
    const accounts = "[{\"id\":\"home\",\"default\":true,\"status\":\"available\"},{\"id\":\"a1\",\"default\":false,\"status\":\"available\",\"api\":{\"name\":\"Local\",\"model\":\"qwen\"},\"active\":true}]";
    var d: Fake = .init("{\"ok\":true,\"accounts\":" ++ accounts ++ "}");
    defer d.deinit();
    try d.run("list");
    try testing.expectEqualStrings("{\"op\":\"account.list\"}", try d.text(d.asked.items[0]));
    try testing.expectEqualStrings(try d.parsed(accounts), try d.parsed(d.out.items[0]));
}

test "remove names the api connection and passes on why the daemon refused" {
    var d: Fake = .init("{\"ok\":true,\"id\":\"a1\"}");
    defer d.deinit();
    try d.run("remove a1");
    try testing.expectEqualStrings("{\"op\":\"account.remove\",\"id\":\"a1\"}", try d.text(d.asked.items[0]));

    var e: Fake = .init("{\"ok\":false,\"error\":\"この API 接続を使っているセッションがあります\"}");
    defer e.deinit();
    try testing.expectError(error.Failed, e.run("remove a1"));
    try testing.expect(std.mem.find(u8, e.why.text, "セッション") != null);

    var g: Fake = .init("{\"ok\":true}");
    defer g.deinit();
    try testing.expectError(error.Failed, g.run("remove"));
    try testing.expectError(error.Failed, g.run("remove a1 --force"));
    try testing.expectEqual(0, g.asked.items.len);
}
