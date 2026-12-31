// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// control/tests.rs: the socket, and `gasho-daemon session` and `worktree` against a fake daemon. The requests through
// the socket to the daemon's own commands are tested with the daemon (ops tests).
const std = @import("std");
const t = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const control = @import("../control.zig");
const json = @import("../../base/json.zig");
const Value = json.Value;
const Why = @import("../../base/why.zig").Why;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");

const sid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

const Arena = std.heap.ArenaAllocator;

fn parse(a: Allocator, text: []const u8) !Value {
    return json.parse(a, try a.dupe(u8, text));
}

fn str(v: Value, k: []const u8) []const u8 {
    return Value.asString(v.get(k)) orelse "";
}

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn expectValue(a: Allocator, expected: []const u8, actual: Value) !void {
    const want = try parse(a, expected);
    if (!want.eql(actual)) {
        std.debug.print("\nexpected {f}\n     got {f}\n", .{ want, actual });
        return error.TestExpectedEqual;
    }
}

fn expectContains(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) == null) {
        std.debug.print("\n\"{s}\" is not in \"{s}\"\n", .{ part, text });
        return error.TestExpectedContains;
    }
}

/// The message of a result that is to have failed.
fn failureOf(why: *Why, result: anytype) ![]const u8 {
    if (result) |_| return error.TestExpectedError else |e| {
        if (e != error.Failed) return e;
        return why.text;
    }
}

// ---- the socket -----------------------------------------------------------------------------------------------------

const Seen = struct {
    arena: Allocator,
    requests: std.ArrayList([]const u8) = .empty,
    reply: []const u8,

    fn handle(context: *anyopaque, arena: Allocator, req: Value) error{ OutOfMemory, Canceled }!Value {
        const s: *Seen = @ptrCast(@alignCast(context));
        try s.requests.append(s.arena, try json.stringifyAlloc(s.arena, req));
        return json.parse(arena, s.reply) catch error.OutOfMemory;
    }

    fn handler(s: *Seen) control.Handler {
        return .{ .context = s, .handle = handle };
    }
};

const Socket = struct {
    arena: Arena,
    dir: fs.TempDir,
    file: []const u8,

    fn init(s: *Socket) !void {
        s.arena = .init(t.allocator);
        s.dir = try fs.TempDir.init(t.io, t.allocator, "gc-");
        s.file = try control.controlSocketOf(s.arena.allocator(), s.dir.path);
    }

    fn deinit(s: *Socket) void {
        s.dir.deinit();
        s.arena.deinit();
    }

    fn request(s: *Socket, text: []const u8, why: *Why) !Value {
        const a = s.arena.allocator();
        return control.controlRequest(a, t.io, s.file, try parse(a, text), control.request_wait, why);
    }
};

test "the control socket answers one JSON line per request only for its owner and checks what it is sent" {
    var s: Socket = undefined;
    try s.init();
    defer s.deinit();
    const a = s.arena.allocator();
    var why: Why = .{};
    var seen: Seen = .{ .arena = a, .reply = "{\"ok\":true,\"sessionId\":\"s1\"}" };
    const server = try control.startControlServer(t.allocator, t.io, a, s.file, seen.handler(), &why);
    defer server.stop();
    const stat = try Io.Dir.cwd().statFile(t.io, s.file, .{});
    try t.expectEqual(@as(u32, 0o600), @as(u32, @intCast(@backingInt(stat.permissions))) & 0o777);
    const req = "{\"op\":\"session.launch\",\"cwd\":\"/x\",\"name\":\"n\",\"trust\":true}";
    try expectValue(a, "{\"ok\":true,\"sessionId\":\"s1\"}", try s.request(req, &why));
    try t.expectEqual(1, seen.requests.items.len);
    try expectValue(a, req, try parse(a, seen.requests.items[0]));
    const bad = try s.request("{\"op\":\"session.input\",\"sessionId\":\"s\"}", &why);
    try t.expectEqual(false, Value.asBool(bad.get("ok")).?);
    try expectContains(str(bad, "error"), "text must be a string");
    const unknown = try s.request("{\"op\":\"nope\"}", &why);
    try t.expectEqual(false, Value.asBool(unknown.get("ok")).?);
    try t.expectEqual(1, seen.requests.items.len);
    // Another daemon with the same state folder does not take the socket over.
    var other: Seen = .{ .arena = a, .reply = "{\"ok\":true}" };
    try expectContains(
        try failureOf(&why, control.startControlServer(t.allocator, t.io, a, s.file, other.handler(), &why)),
        "another gasho-daemon answers",
    );
}

test "a socket left behind by a daemon that ended is replaced" {
    var s: Socket = undefined;
    try s.init();
    defer s.deinit();
    const a = s.arena.allocator();
    var why: Why = .{};
    // A daemon killed while it listened leaves its socket file, which nobody answers on.
    const address = try Io.net.UnixAddress.init(s.file);
    var left = try address.listen(t.io, .{});
    left.deinit(t.io);
    try t.expect(fs.exists(t.io, s.file));
    var seen: Seen = .{ .arena = a, .reply = "{\"ok\":true,\"sessions\":[]}" };
    const server = try control.startControlServer(t.allocator, t.io, a, s.file, seen.handler(), &why);
    defer server.stop();
    try expectValue(a, "{\"ok\":true,\"sessions\":[]}", try s.request("{\"op\":\"session.list\"}", &why));
}

// ---- the fake daemon of `gasho-daemon session` ----------------------------------------------------------------------

/// A daemon as the CLI sees it: `answer` answers each request; what was asked and printed is kept.
const Fake = struct {
    arena: Allocator,
    answer: *const fn (f: *Fake, req: Value) anyerror!Value,
    calls: std.ArrayList(Value) = .empty,
    printed: std.ArrayList([]const u8) = .empty,
    notes: std.ArrayList([]const u8) = .empty,
    caller: ?[]const u8 = null,
    rename_wait: Io.Duration = .fromSeconds(60),
    /// The answers of a test's own.
    listed_as: []const u8 = "",
    rename_shows: bool = true,
    session: ?Value = null,
    data: []const u8 = "",
    socket: []const u8 = "",
    lists: usize = 0,

    fn request(context: *anyopaque, arena: Allocator, req: Value, why: *Why) control.Error!Value {
        _ = arena;
        _ = why;
        const f: *Fake = @ptrCast(@alignCast(context));
        f.calls.append(f.arena, req) catch return error.OutOfMemory;
        return f.answer(f, req) catch |e| {
            std.debug.print("fake: {t}\n", .{e});
            return error.OutOfMemory;
        };
    }

    fn overSocket(context: *anyopaque, arena: Allocator, req: Value, why: *Why) control.Error!Value {
        const f: *Fake = @ptrCast(@alignCast(context));
        return control.controlRequest(arena, t.io, f.socket, req, control.request_wait, why);
    }

    fn readFile(context: *anyopaque, arena: Allocator, path: []const u8, why: *Why) control.Error![]const u8 {
        _ = context;
        _ = why;
        return std.fmt.allocPrint(arena, "file:{s}", .{path});
    }

    fn readStdin(context: *anyopaque, arena: Allocator, why: *Why) control.Error![]const u8 {
        _ = context;
        _ = arena;
        _ = why;
        return "from stdin";
    }

    fn out(context: *anyopaque, text: []const u8) void {
        const f: *Fake = @ptrCast(@alignCast(context));
        f.printed.append(f.arena, f.arena.dupe(u8, text) catch unreachable) catch unreachable;
    }

    fn note(context: *anyopaque, text: []const u8) void {
        const f: *Fake = @ptrCast(@alignCast(context));
        f.notes.append(f.arena, f.arena.dupe(u8, text) catch unreachable) catch unreachable;
    }

    fn sleep(context: *anyopaque, duration: Io.Duration) Io.Cancelable!void {
        _ = context;
        _ = duration;
    }

    fn io(f: *Fake) control.SessionCliIo {
        return .{
            .context = f,
            .request = if (f.socket.len > 0) overSocket else request,
            .read_file = readFile,
            .read_stdin = readStdin,
            .out = out,
            .note = note,
            .sleep = sleep,
            .caller_session_id = f.caller,
            .rename_wait = f.rename_wait,
            .poll = .fromNanoseconds(0),
        };
    }

    fn run(f: *Fake, args: []const []const u8, why: *Why) control.Error!void {
        const cli = f.io();
        return control.sessionCommand(f.arena, t.io, args, &cli, why);
    }

    fn fails(f: *Fake, args: []const []const u8) ![]const u8 {
        var why: Why = .{};
        return failureOf(&why, f.run(args, &why));
    }

    fn ok(f: *Fake, args: []const []const u8) !void {
        var why: Why = .{};
        f.run(args, &why) catch |e| {
            std.debug.print("{s}\n", .{why.text});
            return e;
        };
    }

    fn outJson(f: *Fake, i: usize) !Value {
        return parse(f.arena, f.printed.items[i]);
    }

    fn expectOps(f: *Fake, ops: []const []const u8) !void {
        try t.expectEqual(ops.len, f.calls.items.len);
        for (ops, f.calls.items) |op, c| try t.expectEqualStrings(op, str(c, "op"));
    }

    fn expectCall(f: *Fake, i: usize, expected: []const u8) !void {
        try expectValue(f.arena, expected, f.calls.items[i]);
    }
};

fn unexpected(f: *Fake, req: Value) anyerror!Value {
    return json.from(f.arena, .{ .ok = false, .@"error" = str(req, "op") });
}

/// A daemon with sessions under the names Claude Code lists, and a launch.
fn daemon(f: *Fake, req: Value) anyerror!Value {
    const a = f.arena;
    const op = str(req, "op");
    if (eq(op, "session.launch")) {
        var s = try json.from(a, .{ .sessionId = sid, .name = f.listed_as, .cwd = req.get("cwd"), .terminal = "gasho-x-1234", .agent = "claude", .status = "idle" });
        if (req.get("name")) |n| try json.put(a, &s, "gashoName", n);
        if (req.get("launchedBy")) |l| try json.put(a, &s, "launchedBy", l);
        f.session = s;
        return json.from(a, .{ .ok = true, .sessionId = sid });
    }
    if (eq(op, "session.rename")) {
        if (f.rename_shows) if (f.session) |*s| {
            try json.put(a, s, "name", req.get("name").?);
            _ = s.object.orderedRemove("gashoName");
        };
        return parse(a, "{\"ok\":true,\"queued\":false}");
    }
    if (eq(op, "session.input")) {
        if (eq(str(req, "sessionId"), sid)) return parse(a, "{\"ok\":true,\"queued\":false}");
        return parse(a, "{\"ok\":false,\"error\":\"no such session\"}");
    }
    if (eq(op, "session.list")) {
        const sessions: []const Value = if (f.session) |s| &.{s} else &.{};
        return json.from(a, .{ .ok = true, .sessions = sessions });
    }
    if (eq(op, "daemon.status")) return parse(a, "{\"ok\":true,\"version\":\"1.12.0\",\"launchOptions\":[\"effort\"]}");
    if (eq(op, "session.wait")) {
        if (eq(str(req, "sessionId"), sid)) return parse(a, "{\"ok\":true}");
        return parse(a, "{\"ok\":false,\"error\":\"not a session that Gasho started\"}");
    }
    if (eq(op, "session.answer")) {
        if (req.get("answers") != null) return parse(a, "{\"ok\":true,\"id\":\"q1\"}");
        return parse(a, "{\"ok\":true,\"id\":\"q1\",\"questions\":[{\"question\":\"どの案？\"}]}");
    }
    return unexpected(f, req);
}

fn fakeDaemon(a: Allocator, listed_as: []const u8, rename_shows: bool) Fake {
    return .{ .arena = a, .answer = daemon, .listed_as = listed_as, .rename_shows = rename_shows };
}

test "when the daemon does not run the session commands say so and what to do" {
    var s: Socket = undefined;
    try s.init();
    defer s.deinit();
    const a = s.arena.allocator();
    var why: Why = .{};
    try expectContains(try failureOf(&why, s.request("{\"op\":\"session.list\"}", &why)), "gasho-daemon is not running");
    var f: Fake = .{ .arena = a, .answer = unexpected, .socket = s.file };
    for ([_][]const []const u8{
        &.{"list"},
        &.{ "launch", "--cwd", s.dir.path },
        &.{ "send", "x", "--text", "hi" },
        &.{ "remove", "x" },
    }) |args| {
        const e = try f.fails(args);
        var rest = e;
        for ([_][]const u8{ "not running: nothing answers on ", "control.sock", "gasho-daemon run" }) |part| {
            try expectContains(rest, part);
            rest = rest[std.mem.find(u8, rest, part).? + part.len ..];
        }
    }
    var w: Worktree = .{ .arena = a, .socket = s.file };
    try expectContains(try w.fails(&.{ "remove", s.dir.path }), "not running: nothing answers on");
}

test "the control socket neither grants screens nor sets a Senju's policy" {
    // Only the person's operations in Gasho, relayed by the Gasho server, grant a session a Senju's screens or change
    // what a Senju allows (4rtofl/Gasho.Epic#782): the control socket takes none of them.
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{
        "{\"op\":\"screen.grant\",\"sessionId\":\"s\",\"device\":\"d\",\"level\":\"operate\"}",
        "{\"op\":\"screen.revoke\",\"sessionId\":\"s\",\"device\":\"d\"}",
        "{\"op\":\"senju.policy.set\",\"device\":\"d\",\"policy\":\"operate\"}",
        "{\"op\":\"permission.answer\",\"sessionId\":\"s\",\"permissionId\":\"p\",\"decision\":\"always\"}",
    }) |op| {
        var why: Why = .{};
        try expectContains(try failureOf(&why, control.parseRequest(a, try parse(a, op), null, &why)), "unknown op");
    }
}

/// parseRequest of `input` gives `expected`.
fn keeps(a: Allocator, input: []const u8, expected: []const u8) !void {
    var why: Why = .{};
    const got = control.parseRequest(a, try parse(a, input), null, &why) catch |e| {
        std.debug.print("{s}: {s}\n", .{ input, why.text });
        return e;
    };
    try expectValue(a, expected, got);
}

fn refuses(a: Allocator, input: []const u8, message: []const u8) !void {
    var why: Why = .{};
    try expectContains(try failureOf(&why, control.parseRequest(a, try parse(a, input), null, &why)), message);
}

test "parse request keeps only the fields of each op" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const launch = "{\"op\":\"session.launch\",\"cwd\":\"/a\"}";
    try keeps(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"trust\":\"yes\",\"extra\":1}", launch);
    // Only an automation's run marks the session it starts (SessionInfo.reactionId): not one launched from outside.
    try keeps(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"reactionId\":\"a1\"}", launch);
    // The interactive cards of a reply (4rtofl/Gasho.Daemon#410), only as true.
    const g2 = "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"g2rusl\":true}";
    try keeps(a, g2, g2);
    try keeps(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"g2rusl\":\"yes\"}", launch);
    // The tables of a reply (4rtofl/Gasho.Daemon#343), only as true.
    const tables = "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"tables\":true}";
    try keeps(a, tables, tables);
    try keeps(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"tables\":\"yes\"}", launch);
    // The orchestration tools are given from the person's screen alone (4rtofl/Gasho.Daemon#500).
    try keeps(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"orchestration\":true}", launch);
    try keeps(a, "{\"op\":\"session.list\",\"x\":1}", "{\"op\":\"session.list\"}");
    // One that is to wait for a refresh (`fresh`), only as true.
    try keeps(a, "{\"op\":\"session.list\",\"fresh\":true,\"x\":1}", "{\"op\":\"session.list\",\"fresh\":true}");
    try keeps(a, "{\"op\":\"session.list\",\"fresh\":\"yes\"}", "{\"op\":\"session.list\"}");
    try refuses(a, "{\"op\":\"session.rename\",\"sessionId\":\"s\"}", "name must be a string");
    try keeps(a, "{\"op\":\"session.wait\",\"sessionId\":\"s\",\"for\":\"CI\",\"then\":\"直す\",\"x\":1}", "{\"op\":\"session.wait\",\"sessionId\":\"s\",\"for\":\"CI\",\"then\":\"直す\"}");
    try refuses(a, "{\"op\":\"session.wait\",\"sessionId\":\"s\",\"for\":\"CI\"}", "then must be a string");
    // gasho-daemon session answer: read (no answers), or answered.
    try keeps(a, "{\"op\":\"session.answer\",\"sessionId\":\"s\",\"decision\":\"always\"}", "{\"op\":\"session.answer\",\"sessionId\":\"s\"}");
    const answered = "{\"op\":\"session.answer\",\"sessionId\":\"s\",\"id\":\"q1\",\"answers\":[\"A 案\",\"明日\"]}";
    try keeps(a, answered, answered);
    for ([_][]const u8{ "[]", "\"A 案\"", "[1]" }) |wrong| {
        try refuses(a, try std.fmt.allocPrint(a, "{{\"op\":\"session.answer\",\"sessionId\":\"s\",\"answers\":{s}}}", .{wrong}), "answers must be");
    }
    try refuses(a, "null", "unknown op");
    // gasho-daemon automation.
    try keeps(a, "{\"op\":\"automation.update\",\"id\":\"a1\",\"automation\":{\"name\":\"t\"},\"x\":1}", "{\"op\":\"automation.update\",\"id\":\"a1\",\"automation\":{\"name\":\"t\"}}");
    for ([_][]const u8{
        "{\"op\":\"automation.add\",\"automation\":\"t\"}",
        "{\"op\":\"automation.update\",\"automation\":{}}",
        "{\"op\":\"automation.set\",\"id\":\"a1\",\"enabled\":\"no\"}",
        "{\"op\":\"automation.runs\",\"limit\":-1}",
    }) |wrong| try refuses(a, wrong, "");
    // gasho-daemon update.
    try keeps(a, "{\"op\":\"daemon.status\",\"x\":1}", "{\"op\":\"daemon.status\"}");
    try keeps(a, "{\"op\":\"daemon.update\",\"version\":\"1.0.2\",\"x\":1}", "{\"op\":\"daemon.update\",\"version\":\"1.0.2\"}");
    try refuses(a, "{\"op\":\"daemon.update\"}", "version must be a string");
    try keeps(a, "{\"op\":\"session.remove\",\"sessionId\":\"s\",\"force\":true}", "{\"op\":\"session.remove\",\"sessionId\":\"s\"}");
    try refuses(a, "{\"op\":\"session.remove\"}", "sessionId must be a string");
    try keeps(a, "{\"op\":\"worktree.remove\",\"path\":\"/w\",\"force\":true,\"branch\":\"b\",\"pushed\":[\"x\"]}", "{\"op\":\"worktree.remove\",\"path\":\"/w\",\"force\":true}");
    try keeps(a, "{\"op\":\"worktree.remove\",\"path\":\"/w\",\"force\":\"yes\"}", "{\"op\":\"worktree.remove\",\"path\":\"/w\"}");
    try refuses(a, "{\"op\":\"worktree.remove\",\"path\":1}", "path must be a string");
    // An agent it knows, and no other; chrome only as true.
    const codex = "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"agent\":\"codex\"}";
    try keeps(a, codex, codex);
    try refuses(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"agent\":\"gemini\"}", "unknown agent");
    try keeps(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"chrome\":\"yes\"}", launch);
    // Claude Code's effort levels are known here; Codex's depend on its model, which the daemon checks against.
    const xhigh = "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"effort\":\"xhigh\"}";
    try keeps(a, xhigh, xhigh);
    const ultra = "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"agent\":\"codex\",\"effort\":\"ultra\"}";
    try keeps(a, ultra, ultra);
    for ([_][3][]const u8{
        .{ "claude", "\"ultra\"", "unknown effort level for Claude Code: ultra" },
        .{ "claude", "\"High\"", "unknown effort level for Claude Code: High" },
        .{ "antigravity", "\"ultra\"", "unknown effort level for Antigravity: ultra" },
        .{ "codex", "\"\"", "effort must not be empty" },
        .{ "codex", "3", "effort must be a string" },
    }) |c| {
        try refuses(a, try std.fmt.allocPrint(a, "{{\"op\":\"session.launch\",\"cwd\":\"/a\",\"agent\":\"{s}\",\"effort\":{s}}}", .{ c[0], c[1] }), c[2]);
    }
    // A model is one of the agent's (4rtofl/Gasho.Daemon#499), which the launch checks.
    for ([_][2][]const u8{
        .{ "claude", "claude-sonnet-5-5" },
        .{ "codex", "gpt-5.5" },
        .{ "antigravity", "gemini-4-neon" },
        .{ "qwen", "qwen3.5-plus(openai)" },
    }) |c| {
        const req = try std.fmt.allocPrint(a, "{{\"op\":\"session.launch\",\"cwd\":\"/a\",\"agent\":\"{s}\",\"model\":\"{s}\"}}", .{ c[0], c[1] });
        try keeps(a, req, req);
    }
    for ([_][2][]const u8{
        .{ "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"model\":\"\"}", "model must not be empty" },
        .{ "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"model\":3}", "model must be a string" },
        .{ "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"model\":\"\",\"agent\":\"codex\"}", "model must not be empty" },
    }) |c| try refuses(a, c[0], c[1]);
    try keeps(a, "{\"op\":\"session.fork\",\"sessionId\":\"s\",\"chrome\":true,\"name\":\"n\"}", "{\"op\":\"session.fork\",\"sessionId\":\"s\",\"name\":\"n\",\"chrome\":true}");
    try keeps(a, "{\"op\":\"worktree.name\",\"path\":\"/w\",\"name\":\"n\",\"force\":true}", "{\"op\":\"worktree.name\",\"path\":\"/w\",\"name\":\"n\"}");
    try refuses(a, "{\"op\":\"worktree.name\",\"path\":\"/w\",\"name\":1}", "name must be a string");
}

test "launch with a name renames the session first, waits until Claude Code lists it so, then types the prompt" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    var f = fakeDaemon(arena.allocator(), "worktree-ab", true);
    try f.ok(&.{ "launch", "--cwd", "/repo/wt", "--name", "impl-79", "--trust", "--prompt", "do #79" });
    try f.expectOps(&.{ "session.launch", "session.list", "session.rename", "session.list", "session.input" });
    try f.expectCall(0, "{\"op\":\"session.launch\",\"cwd\":\"/repo/wt\",\"name\":\"impl-79\",\"trust\":true}");
    try f.expectCall(4, "{\"op\":\"session.input\",\"sessionId\":\"" ++ sid ++ "\",\"text\":\"do #79\"}");
    try expectValue(f.arena, "{\"sessionId\":\"" ++ sid ++ "\",\"name\":\"impl-79\",\"cwd\":\"/repo/wt\",\"terminal\":\"gasho-x-1234\"}", try f.outJson(0));
    try t.expectEqual(1, f.notes.items.len);
    try t.expectEqualStrings("renaming the session to \"impl-79\"", f.notes.items[0]);
}

test "launch without a name gives the name Claude Code lists, and a prompt can come from a file or standard input" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    for ([_][3][]const u8{ .{ "--prompt-file", "p.md", "file:p.md" }, .{ "--prompt", "-", "from stdin" } }) |c| {
        var f = fakeDaemon(arena.allocator(), "wt-9f", true);
        try f.ok(&.{ "launch", "--cwd", "/repo/wt", c[0], c[1] });
        try f.expectOps(&.{ "session.launch", "session.list", "session.input" });
        try t.expectEqualStrings(c[2], str(f.calls.items[2], "text"));
        try t.expectEqualStrings("wt-9f", str(try f.outJson(0), "name"));
    }
}

test "a rename Claude Code does not show in time leaves a warning and the name it still lists" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    var f = fakeDaemon(arena.allocator(), "wt-9f", false);
    f.rename_wait = .fromNanoseconds(0);
    try f.ok(&.{ "launch", "--cwd", "/repo/wt", "--name", "impl" });
    const r = try f.outJson(0);
    try t.expectEqualStrings("wt-9f", str(r, "name"));
    try expectContains(str(r, "warning"), "does not list the session as \"impl\" yet");
}

const Env = []const [2][]const u8;

fn lookup(env: Env, name: [:0]const u8) ?[]const u8 {
    for (env) |v| if (eq(v[0], name)) return v[1];
    return null;
}

test "the caller is Claude Code's session, or else the thread of Codex that runs the command" {
    const caller = control.callerSessionId;
    try t.expectEqualStrings("thread-1", caller(@as(Env, &.{.{ "CODEX_THREAD_ID", "thread-1" }}), lookup).?);
    try t.expectEqualStrings("claude-1", caller(@as(Env, &.{ .{ "CLAUDE_CODE_SESSION_ID", "claude-1" }, .{ "CODEX_THREAD_ID", "thread-1" } }), lookup).?);
    try t.expectEqualStrings("thread-1", caller(@as(Env, &.{ .{ "CLAUDE_CODE_SESSION_ID", "" }, .{ "CODEX_THREAD_ID", "thread-1" } }), lookup).?);
    try t.expectEqual(null, caller(@as(Env, &.{}), lookup));
}

test "answer prints a session's question, or sends its answers in order" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f = fakeDaemon(a, "impl-79", true);
    f.session = try parse(a, "{\"sessionId\":\"" ++ sid ++ "\",\"name\":\"impl-79\"}");
    try f.ok(&.{ "answer", "impl-79" });
    try expectValue(a, "{\"sessionId\":\"" ++ sid ++ "\",\"name\":\"impl-79\",\"id\":\"q1\",\"questions\":[{\"question\":\"どの案？\"}]}", try f.outJson(0));
    try f.ok(&.{ "answer", sid, "--id", "q1", "--answer", "A 案", "--answer", "自由に書いた文" });
    try f.expectCall(f.calls.items.len - 1, "{\"op\":\"session.answer\",\"sessionId\":\"" ++ sid ++ "\",\"id\":\"q1\",\"answers\":[\"A 案\",\"自由に書いた文\"]}");
    try expectValue(a, "{\"sessionId\":\"" ++ sid ++ "\",\"name\":\"impl-79\",\"id\":\"q1\",\"answered\":true}", try f.outJson(1));

    // An answer that is not said to be one is not left out in silence.
    const asked = f.calls.items.len;
    const cases = [_]struct { []const []const u8, []const u8 }{
        .{ &.{"answer"}, "needs the session's name or id" },
        .{ &.{ "answer", "impl-79", "A 案" }, "does not take A 案" },
        .{ &.{ "answer", "impl-79", "--answers", "A 案" }, "does not take --answers" },
        .{ &.{ "answer", "impl-79", "--answer" }, "--answer needs a value" },
        .{ &.{ "answer", "impl-79", "--id", "--answer", "A 案" }, "--id needs a value" },
    };
    for (cases) |c| try expectContains(try f.fails(c[0]), c[1]);
    try t.expectEqual(asked, f.calls.items.len);
}

test "wait says for the session that runs it what it waits for and what it does then" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f = fakeDaemon(a, "wt-9f", true);
    f.caller = sid;
    try f.ok(&.{ "wait", "--for", "CI の結果", "--then", "落ちたら直す" });
    try t.expectEqual(1, f.calls.items.len);
    try f.expectCall(0, "{\"op\":\"session.wait\",\"sessionId\":\"" ++ sid ++ "\",\"for\":\"CI の結果\",\"then\":\"落ちたら直す\"}");
    try expectValue(a, "{\"sessionId\":\"" ++ sid ++ "\",\"for\":\"CI の結果\",\"then\":\"落ちたら直す\"}", try f.outJson(0));

    // Both are needed, and a session to say it for; the daemon's refusal is the error.
    const cases = [_]struct { ?[]const u8, []const []const u8, []const u8 }{
        .{ sid, &.{ "wait", "--for", "CI" }, "session wait needs --then TEXT" },
        .{ sid, &.{ "wait", "--then", "x" }, "session wait needs --for TEXT" },
        .{ null, &.{ "wait", "--for", "CI", "--then", "x" }, "neither CLAUDE_CODE_SESSION_ID nor CODEX_THREAD_ID" },
        .{ "other", &.{ "wait", "--for", "CI", "--then", "x" }, "not a session that Gasho started" },
    };
    for (cases) |c| {
        f.caller = c[0];
        try expectContains(try f.fails(c[1]), c[2]);
    }
}

test "launch from a session's Claude Code passes that session on as the parent" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    var f = fakeDaemon(arena.allocator(), "wt-9f", true);
    f.caller = "parent-id";
    try f.ok(&.{ "launch", "--cwd", "/repo/wt", "--chrome" });
    try f.expectCall(0, "{\"op\":\"session.launch\",\"cwd\":\"/repo/wt\",\"chrome\":true,\"launchedBy\":\"parent-id\"}");
    try t.expectEqualStrings("parent-id", str(try f.outJson(0), "launchedBy"));
}

test "launch with an effort level asks first whether the daemon knows it, and passes it on" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    var f = fakeDaemon(arena.allocator(), "wt-9f", true);
    try f.ok(&.{ "launch", "--cwd", "/repo/wt", "--agent", "codex", "--effort", "high" });
    try f.expectOps(&.{ "daemon.status", "session.launch", "session.list" });
    try f.expectCall(1, "{\"op\":\"session.launch\",\"cwd\":\"/repo/wt\",\"agent\":\"codex\",\"effort\":\"high\"}");
    try expectContains(try f.fails(&.{ "launch", "--cwd", "/repo/wt", "--effort" }), "--effort needs a value");
}

fn always(f: *Fake, req: Value) anyerror!Value {
    _ = req;
    return parse(f.arena, f.data);
}

test "a daemon that does not say it knows effort is not asked to launch" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    // As gasho-daemon 1.11.0 answers daemon.status, and as one without daemon.status answers.
    for ([_][2][]const u8{
        .{
            "{\"ok\":true,\"version\":\"1.11.0\",\"home\":\"/h\",\"update\":{\"canUpdate\":true}}",
            "gasho-daemon 1.11.0 does not know --effort and would start the session without it, so nothing was started",
        },
        .{
            "{\"ok\":false,\"error\":\"unknown op: daemon.status\"}",
            "cannot tell whether gasho-daemon knows --effort, so nothing was started: unknown op: daemon.status",
        },
    }) |c| {
        var f: Fake = .{ .arena = arena.allocator(), .answer = always, .data = c[0] };
        try expectContains(try f.fails(&.{ "launch", "--cwd", "/x", "--effort", "low", "--prompt", "hi" }), c[1]);
        try f.expectOps(&.{"daemon.status"});
    }
}

/// daemon.status is `data`; a launch gives a session of the agent `listed_as`.
fn statusOf(f: *Fake, req: Value) anyerror!Value {
    const op = str(req, "op");
    if (eq(op, "daemon.status")) return parse(f.arena, f.data);
    if (eq(op, "session.launch")) return json.from(f.arena, .{ .ok = true, .sessionId = sid });
    return json.from(f.arena, .{ .ok = true, .sessions = .{.{ .sessionId = sid, .name = "w", .cwd = "/x", .agent = f.listed_as }} });
}

/// One launch with `flags` against a daemon that says it takes `options`: refused with `said`, else sent as `sent`.
fn launchAgainst(a: Allocator, version: []const u8, options: []const u8, agent: []const u8, flags: []const []const u8, said: ?[]const []const u8, sent: []const u8) !Fake {
    var f: Fake = .{ .arena = a, .answer = statusOf, .listed_as = agent };
    f.data = try std.fmt.allocPrint(a, "{{\"ok\":true,\"version\":\"{s}\",\"launchOptions\":{s}}}", .{ version, options });
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(a, &.{ "launch", "--cwd", "/x" });
    try args.appendSlice(a, flags);
    if (said) |parts| {
        const e = try f.fails(args.items);
        for (parts) |p| try expectContains(e, p);
        try t.expectEqual(1, f.calls.items.len);
    } else {
        try f.ok(args.items);
        try f.expectCall(1, sent);
    }
    return f;
}

test "a daemon that does not say it knows Antigravity is not asked to launch it, and one that does is" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const flags = &.{ "--agent", "antigravity" };
    const sent = "{\"op\":\"session.launch\",\"cwd\":\"/x\",\"agent\":\"antigravity\"}";
    // gasho-daemon 1.22.0 knows --effort but not Antigravity: it would start Claude Code.
    _ = try launchAgainst(a, "1.22.0", "[\"effort\"]", "antigravity", flags, &.{"gasho-daemon 1.22.0 does not know --agent antigravity and would start the session without it, so nothing was started"}, sent);
    _ = try launchAgainst(a, "1.22.0", "[\"effort\",\"antigravity\"]", "antigravity", flags, null, sent);
}

test "a launch that fails says why and nothing is typed" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    var f: Fake = .{ .arena = arena.allocator(), .answer = always, .data = "{\"ok\":false,\"error\":\"このフォルダーは、まだ Claude Code に信頼されていません。\",\"needsTrust\":true}" };
    try expectContains(try f.fails(&.{ "launch", "--cwd", "/x", "--prompt", "hi" }), "信頼されていません");
    try f.expectOps(&.{"session.launch"});
    try expectContains(try f.fails(&.{"launch"}), "needs --cwd");
    try expectContains(try f.fails(&.{ "launch", "--cwd", "/x", "--prompt", "a", "--prompt-file", "b" }), "only once");
    try expectContains(try f.fails(&.{ "launch", "--cwd", "/x", "--agent", "gemini" }), "unknown agent: gemini");
}

/// Lists `session` (the sessions, as JSON); other requests are kept in `calls` too and answered by `data`.
fn listing(a: Allocator, sessions: []const u8, answer: *const fn (*Fake, Value) anyerror!Value) !Fake {
    return .{ .arena = a, .answer = answer, .session = try parse(a, sessions) };
}

fn listOr(f: *Fake, req: Value) ?Value {
    if (!eq(str(req, "op"), "session.list")) return null;
    return json.from(f.arena, .{ .ok = true, .sessions = f.session.? }) catch unreachable;
}

fn listedOk(f: *Fake, req: Value) anyerror!Value {
    return listOr(f, req) orelse parse(f.arena, "{\"ok\":true}");
}

fn listedQueued(f: *Fake, req: Value) anyerror!Value {
    return listOr(f, req) orelse json.from(f.arena, .{ .ok = true, .queued = eq(str(req, "sessionId"), "id-2") });
}

/// The requests other than session.list.
fn sentOf(f: *Fake) ![]const Value {
    var sent: std.ArrayList(Value) = .empty;
    for (f.calls.items) |c| if (!eq(str(c, "op"), "session.list")) try sent.append(f.arena, c);
    return sent.items;
}

const two_sessions =
    \\[{"sessionId":"id-1","name":"impl-79","cwd":"/a","terminal":"t1","agent":"claude","status":"idle"},
    \\ {"sessionId":"id-2","name":"wt-ab","gashoName":"review","cwd":"/b","terminal":"t2","agent":"claude","status":"busy"}]
;

test "send finds the session by the name Claude Code lists, its Gasho name or its id" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f = try listing(a, two_sessions, listedQueued);
    try f.ok(&.{ "send", "impl-79", "--text", "hello" });
    try f.ok(&.{ "send", "review", "--file", "msg.txt" });
    try f.ok(&.{ "send", "id-2", "-" });
    try expectValue(a,
        \\[{"op":"session.input","sessionId":"id-1","text":"hello"},
        \\ {"op":"session.input","sessionId":"id-2","text":"file:msg.txt"},
        \\ {"op":"session.input","sessionId":"id-2","text":"from stdin"}]
    , try json.from(a, try sentOf(&f)));
    try expectValue(a, "{\"sessionId\":\"id-2\",\"name\":\"wt-ab\",\"queued\":true}", try f.outJson(1));
    try expectContains(try f.fails(&.{ "send", "nobody", "--text", "x" }), "no session started by Gasho is named \"nobody\"");
    try expectContains(try f.fails(&.{ "send", "impl-79" }), "needs --text");
    const list = f.session.?.array.items;
    var third = try parse(a, try json.stringifyAlloc(a, list[0]));
    try json.put(a, &third, "sessionId", .{ .string = "id-3" });
    var why: Why = .{};
    try expectContains(try failureOf(&why, control.pick(a, &.{ list[0], list[1], third }, "impl-79", &why)), "2 sessions are named");
    // After /clear, the id from before still finds it.
    var cleared = try parse(a, try json.stringifyAlloc(a, list[1]));
    try json.put(a, &cleared, "sessionId", .{ .string = "id-3" });
    try json.put(a, &cleared, "previousSessionIds", try parse(a, "[\"id-2\"]"));
    try t.expectEqualStrings("id-3", str(try control.pick(a, &.{ list[0], cleared }, "id-2", &why), "sessionId"));
}

/// The list as it is (`session`), the list after a refresh (`data`).
fn refreshing(f: *Fake, req: Value) anyerror!Value {
    if (!eq(str(req, "op"), "session.list")) return parse(f.arena, "{\"ok\":true}");
    const sessions = if (req.get("fresh") == null) f.session.? else try parse(f.arena, f.data);
    return json.from(f.arena, .{ .ok = true, .sessions = sessions });
}

/// Runs the command: the lists it asked for (whether each was `fresh`), and the session it went to.
fn expectAsked(f: *Fake, args: []const []const u8, fails: ?[]const u8, lists: []const bool, to: ?[]const u8) !void {
    f.calls.clearRetainingCapacity();
    if (fails) |said| try expectContains(try f.fails(args), said) else try f.ok(args);
    var n: usize = 0;
    var went: ?[]const u8 = null;
    for (f.calls.items) |c| {
        if (eq(str(c, "op"), "session.list")) {
            try t.expectEqual(lists[n], Value.asBool(c.get("fresh")) orelse false);
            n += 1;
        } else if (went == null) went = str(c, "sessionId");
    }
    try t.expectEqual(lists.len, n);
    if (to) |x| try t.expectEqualStrings(x, went.?) else try t.expectEqual(null, went);
}

test "send and remove read the list again after a refresh only when it may not tell the session for sure" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const row = "{{\"sessionId\":\"{s}\",\"name\":\"{s}\",\"cwd\":\"/a\",\"terminal\":\"t\",\"agent\":\"claude\",\"status\":\"idle\"}}";
    const review = try std.fmt.allocPrint(a, row, .{ "id-2", "review" });
    // As the daemon has them now: Claude Code does not show the name "impl-79" was given yet, and "new" has just
    // started. A refresh (`fresh`) finds both.
    var renaming = try parse(a, try std.fmt.allocPrint(a, row, .{ "id-1", "wt-ab" }));
    try json.put(a, &renaming, "gashoName", .{ .string = "impl-79" });
    var f = try listing(a, try std.fmt.allocPrint(a, "[{f},{s}]", .{ renaming, review }), refreshing);
    f.data = try std.fmt.allocPrint(a, "[" ++ row ++ ",{s}," ++ row ++ "]", .{ "id-1", "impl-79", review, "id-3", "new" });
    try expectAsked(&f, &.{ "send", "review", "--text", "hi" }, null, &.{false}, "id-2");
    // By its id, also while it is to show another name.
    try expectAsked(&f, &.{ "send", "id-1", "--text", "hi" }, null, &.{false}, "id-1");
    // The name a row has as its gashoName, and one no session has yet, are looked for again, once.
    try expectAsked(&f, &.{ "send", "impl-79", "--text", "hi" }, null, &.{ false, true }, "id-1");
    try expectAsked(&f, &.{ "send", "new", "--text", "hi" }, null, &.{ false, true }, "id-3");
    try expectAsked(&f, &.{ "send", "nobody", "--text", "hi" }, "no session started by Gasho is named \"nobody\"", &.{ false, true }, null);
    try expectAsked(&f, &.{ "remove", "impl-79" }, null, &.{ false, true }, "id-1");
    // Two sessions with the name, in the list as it is: the one read again tells.
    const two = try parse(a, try std.fmt.allocPrint(a, "[" ++ row ++ "," ++ row ++ "]", .{ "id-1", "x", "id-2", "x" }));
    try t.expectEqual(null, control.pickedForSure(two.array.items, "x"));
    try t.expect(control.pickedForSure(two.array.items, "id-2") != null);
}

test "list prints one line per session, or JSON" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sessions = "[{\"sessionId\":\"id-1\",\"name\":\"impl-79\",\"cwd\":\"/a\",\"terminal\":\"t1\",\"agent\":\"claude\",\"status\":\"idle\"}]";
    var f = try listing(a, sessions, listedOk);
    try f.ok(&.{"list"});
    try f.ok(&.{ "list", "--json" });
    try t.expectEqualStrings("impl-79\tidle\t/a\tid-1\tclaude", f.printed.items[0]);
    try expectValue(a, sessions, try f.outJson(1));
    var none = try listing(a, "[]", listedOk);
    try none.ok(&.{"list"});
    try expectContains(none.printed.items[0], "no sessions");
    // A session whose folder is gone says so.
    var gone = try listing(a, sessions, listedOk);
    try json.put(a, &gone.session.?.array.items[0], "cwdMissing", .{ .bool = true });
    try gone.ok(&.{"list"});
    try gone.ok(&.{ "list", "--json" });
    try t.expectEqualStrings("impl-79\tidle\t/a\tid-1\tclaude\t(folder missing)", gone.printed.items[0]);
    try t.expectEqual(true, Value.asBool((try gone.outJson(1)).array.items[0].get("cwdMissing")).?);
}

// 4rtofl/Gasho.Epic#2066
test "list marks a session that waits with whether it asks a question or for a permission" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const question = "{\"kind\":\"question\",\"summary\":\"どの案？\",\"questions\":[{\"question\":\"どの案？\",\"options\":[]}]}";
    const permission = "{\"kind\":\"permission\",\"summary\":\"rm a\",\"toolName\":\"Bash\"}";
    const plan = "{\"kind\":\"plan\",\"summary\":\"版を上げる\",\"toolName\":\"ExitPlanMode\"}";
    const row = "{{\"sessionId\":\"{s}\",\"name\":\"n\",\"cwd\":\"/a\",\"agent\":\"codex\",\"status\":\"{s}\"{s}}}";
    const asks = struct {
        fn of(al: Allocator, list: []const []const u8) ![]const u8 {
            return std.fmt.allocPrint(al, ",\"asks\":[{s}]", .{try std.mem.join(al, ",", list)});
        }
    }.of;
    var rows: std.ArrayList([]const u8) = .empty;
    const cases = [_][3][]const u8{
        .{ "id-1", "waiting", try asks(a, &.{question}) },
        .{ "id-2", "waiting", try asks(a, &.{ permission, permission }) },
        .{ "id-3", "waiting", try asks(a, &.{plan}) },
        .{ "id-4", "waiting", try asks(a, &.{ permission, question, permission }) },
        .{ "id-5", "waiting", try std.mem.concat(a, u8, &.{ try asks(a, &.{question}), ",\"cwdMissing\":true" }) },
        .{ "id-6", "busy", "" },
        .{ "id-7", "idle", "" },
    };
    for (cases) |c| try rows.append(a, try std.fmt.allocPrint(a, row, .{ c[0], c[1], c[2] }));
    const sessions = try std.fmt.allocPrint(a, "[{s}]", .{try std.mem.join(a, ",", rows.items)});
    var f = try listing(a, sessions, listedOk);
    try f.ok(&.{"list"});
    const lines = [_][]const u8{
        "n\twaiting\t/a\tid-1\tcodex\t(question)",
        "n\twaiting\t/a\tid-2\tcodex\t(permission)",
        "n\twaiting\t/a\tid-3\tcodex\t(plan)",
        "n\twaiting\t/a\tid-4\tcodex\t(permission, question)",
        "n\twaiting\t/a\tid-5\tcodex\t(folder missing)\t(question)",
        "n\tbusy\t/a\tid-6\tcodex",
        "n\tidle\t/a\tid-7\tcodex",
    };
    try t.expectEqual(lines.len, f.printed.items.len);
    for (lines, f.printed.items) |want, got| try t.expectEqualStrings(want, got);
    try f.ok(&.{ "list", "--json" });
    try expectValue(a, sessions, try f.outJson(7));
}

fn codexDaemon(f: *Fake, req: Value) anyerror!Value {
    if (eq(str(req, "op"), "session.launch")) return parse(f.arena, "{\"ok\":true,\"sessionId\":\"thread-1\"}");
    return parse(f.arena, "{\"ok\":true,\"sessions\":[{\"sessionId\":\"thread-1\",\"name\":\"調査\",\"cwd\":\"/a\",\"agent\":\"codex\",\"status\":\"idle\"}]}");
}

test "Codex has no terminal, and the list says which agent runs each session" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f: Fake = .{ .arena = a, .answer = codexDaemon };
    try f.ok(&.{ "launch", "--cwd", "/a", "--name", "調査", "--agent", "codex", "--prompt", "はじめて" });
    try f.expectCall(0, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"name\":\"調査\",\"agent\":\"codex\"}");
    try f.expectCall(f.calls.items.len - 1, "{\"op\":\"session.input\",\"sessionId\":\"thread-1\",\"text\":\"はじめて\"}");
    try expectValue(a, "{\"sessionId\":\"thread-1\",\"name\":\"調査\",\"cwd\":\"/a\",\"agent\":\"codex\"}", try f.outJson(0));
    try f.ok(&.{"list"});
    try t.expectEqualStrings("調査\tidle\t/a\tthread-1\tcodex", f.printed.items[1]);
}

fn refusesRemoval(f: *Fake, req: Value) anyerror!Value {
    if (listOr(f, req)) |r| return r;
    if (eq(str(req, "sessionId"), "id-2")) return parse(f.arena, "{\"ok\":false,\"error\":\"削除できません。\"}");
    return parse(f.arena, "{\"ok\":true}");
}

test "session remove finds the session as send does, removes it by its id, and says why when the daemon refuses" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f = try listing(a,
        \\[{"sessionId":"id-1","name":"impl-79","cwd":"/gone","terminal":"t1","agent":"claude","status":"idle","cwdMissing":true},
        \\ {"sessionId":"id-2","name":"wt-ab","gashoName":"review","cwd":"/b","terminal":"t2","agent":"claude","status":"busy"}]
    , refusesRemoval);
    try f.ok(&.{ "remove", "impl-79" });
    try expectValue(a, "[{\"op\":\"session.remove\",\"sessionId\":\"id-1\"}]", try json.from(a, try sentOf(&f)));
    try expectValue(a, "{\"sessionId\":\"id-1\",\"name\":\"impl-79\",\"cwd\":\"/gone\"}", try f.outJson(0));
    try expectContains(try f.fails(&.{ "remove", "review" }), "削除できません。");
    try expectContains(try f.fails(&.{ "remove", "nobody" }), "no session started by Gasho is named \"nobody\"");
    try expectContains(try f.fails(&.{"remove"}), "needs the session's name or id");
    try t.expectEqual(2, (try sentOf(&f)).len);
}

fn forking(f: *Fake, req: Value) anyerror!Value {
    const op = str(req, "op");
    if (eq(op, "session.fork")) return parse(f.arena, "{\"ok\":true,\"sessionId\":\"id-9\"}");
    if (eq(op, "session.list")) return parse(f.arena,
        \\{"ok":true,"sessions":[{"sessionId":"id-1","name":"impl-79","cwd":"/a","terminal":"t1","agent":"claude","status":"idle"},
        \\ {"sessionId":"id-9","name":"impl-79 のフォーク","cwd":"/a","terminal":"t9","agent":"claude","status":"idle","chrome":true}]}
    );
    return parse(f.arena, "{\"ok\":true}");
}

test "fork finds the session as send does, forks it by its id, then types the prompt into the copy" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f: Fake = .{ .arena = a, .answer = forking };
    try f.ok(&.{ "fork", "impl-79", "--chrome", "--prompt", "check it" });
    try f.expectCall(1, "{\"op\":\"session.fork\",\"sessionId\":\"id-1\",\"chrome\":true}");
    try f.expectCall(f.calls.items.len - 1, "{\"op\":\"session.input\",\"sessionId\":\"id-9\",\"text\":\"check it\"}");
    try expectValue(a, "{\"sessionId\":\"id-9\",\"name\":\"impl-79 のフォーク\",\"cwd\":\"/a\",\"terminal\":\"t9\",\"chrome\":true,\"forkOf\":\"id-1\"}", try f.outJson(0));
    try expectContains(try f.fails(&.{"fork"}), "needs the session's name or id");
}

const copy_id = "ffffffff-0000-1111-2222-444444444444";

fn renamingCopy(f: *Fake, req: Value) anyerror!Value {
    if (eq(str(req, "op"), "session.fork")) return json.from(f.arena, .{ .ok = true, .sessionId = copy_id });
    f.lists += 1;
    // Until Claude Code shows the /rename, the copy is listed under the source's name.
    const renamed = f.rename_shows and f.lists >= 4;
    var copy = try json.from(f.arena, .{ .sessionId = copy_id, .name = @as([]const u8, if (renamed) "src-chrome" else "src"), .cwd = "/w", .agent = "claude", .status = "idle" });
    if (!renamed) try json.put(f.arena, &copy, "gashoName", .{ .string = "src-chrome" });
    return json.from(f.arena, .{ .ok = true, .sessions = .{ .{ .sessionId = sid, .name = "src", .cwd = "/w", .agent = "claude", .status = "idle" }, copy } });
}

// control.test.ts:529
test "fork waits until Claude Code lists the copy under its own name, and says so when it does not in time" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    for ([_]bool{ true, false }) |shows| {
        var f: Fake = .{ .arena = arena.allocator(), .answer = renamingCopy, .rename_shows = shows };
        f.rename_wait = if (shows) .fromSeconds(60) else .fromNanoseconds(0);
        try f.ok(&.{ "fork", sid, "--name", "src-chrome" });
        const r = try f.outJson(0);
        if (shows) {
            try t.expectEqualStrings("src-chrome", str(r, "name"));
            try t.expectEqual(null, r.get("warning"));
        } else {
            try t.expectEqualStrings("src", str(r, "name"));
            try expectContains(str(r, "warning"), "does not list the copy as \"src-chrome\" yet");
        }
    }
}

// ---- `gasho-daemon worktree` ----------------------------------------------------------------------------------------

const Worktree = struct {
    arena: Allocator,
    answer: []const u8 = "",
    socket: []const u8 = "",
    sent: std.ArrayList(Value) = .empty,
    waits: std.ArrayList(Io.Duration) = .empty,
    printed: std.ArrayList([]const u8) = .empty,

    fn request(context: *anyopaque, arena: Allocator, req: Value, timeout: Io.Duration, why: *Why) control.Error!Value {
        const w: *Worktree = @ptrCast(@alignCast(context));
        if (w.socket.len > 0) return control.controlRequest(arena, t.io, w.socket, req, timeout, why);
        try w.sent.append(w.arena, req);
        try w.waits.append(w.arena, timeout);
        return json.parse(arena, w.answer) catch error.OutOfMemory;
    }

    fn out(context: *anyopaque, text: []const u8) void {
        const w: *Worktree = @ptrCast(@alignCast(context));
        w.printed.append(w.arena, w.arena.dupe(u8, text) catch unreachable) catch unreachable;
    }

    fn resolve(context: *anyopaque, arena: Allocator, path: []const u8) Allocator.Error![]const u8 {
        _ = context;
        if (std.mem.startsWith(u8, path, "/")) return util.resolve(arena, path);
        return util.resolve(arena, try std.fmt.allocPrint(arena, "/here/{s}", .{path}));
    }

    fn run(w: *Worktree, args: []const []const u8, why: *Why) control.Error!void {
        const cli: control.WorktreeCliIo = .{ .context = w, .request = request, .out = out, .resolve = resolve };
        return control.worktreeCommand(w.arena, args, &cli, why);
    }

    fn ok(w: *Worktree, args: []const []const u8) !void {
        var why: Why = .{};
        w.run(args, &why) catch |e| {
            std.debug.print("{s}\n", .{why.text});
            return e;
        };
    }

    fn fails(w: *Worktree, args: []const []const u8) ![]const u8 {
        var why: Why = .{};
        return failureOf(&why, w.run(args, &why));
    }
};

test "worktree remove sends the folder as an absolute path, waits long enough, and prints what it removed, or why not" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var w: Worktree = .{ .arena = a, .answer =
        \\{"ok":true,"ended":["id-1"],"path":"/repo-wt/79","branch":"feat/79","endedSessions":[{"sessionId":"id-1","name":"impl-79"}]}
    };
    try w.ok(&.{ "remove", "79" });
    try w.ok(&.{ "remove", "--force", "/repo-wt/79" });
    try expectValue(a,
        \\[{"op":"worktree.remove","path":"/here/79"},{"op":"worktree.remove","path":"/repo-wt/79","force":true}]
    , try json.from(a, w.sent.items));
    try t.expect(w.waits.items[0].toSeconds() >= 160);
    try expectValue(a, "{\"path\":\"/repo-wt/79\",\"branch\":\"feat/79\",\"ended\":[{\"sessionId\":\"id-1\",\"name\":\"impl-79\"}]}", try parse(a, w.printed.items[0]));
    w.answer = "{\"ok\":false,\"error\":\"この worktree には未コミットの変更が 2 件あるため、削除していません。\",\"changes\":{\"uncommitted\":2,\"unpushed\":0}}";
    try expectContains(try w.fails(&.{ "remove", "/repo-wt/79" }), "未コミットの変更が 2 件");
    w.answer = "{\"ok\":false,\"error\":\"終了できないセッションがあるため、worktree は削除していません：id-2\",\"endedSessions\":[{\"sessionId\":\"id-1\",\"name\":\"impl-79\"}]}";
    const e = try w.fails(&.{ "remove", "/repo-wt/79" });
    try expectContains(e, "終了できないセッション");
    try expectContains(e[std.mem.find(u8, e, "終了できないセッション").?..], "ended meanwhile: impl-79");
    const before = w.sent.items.len;
    try expectContains(try w.fails(&.{"remove"}), "needs one folder");
    try expectContains(try w.fails(&.{ "remove", "a", "b" }), "needs one folder");
    try expectContains(try w.fails(&.{ "remove", "a", "--branch" }), "does not take --branch");
    const usage = try w.fails(&.{"list"});
    try expectContains(usage, "usage:");
    try expectContains(usage, "worktree remove");
    try t.expectEqual(before, w.sent.items.len);
}

test "worktree name sends the folder as an absolute path with one name or --clear, and prints the worktree's folder" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var w: Worktree = .{ .arena = a, .answer = "{\"ok\":true,\"path\":\"/repo-wt/255\",\"name\":\"#255 name\"}" };
    try w.ok(&.{ "name", "src", "#255 name" });
    w.answer = "{\"ok\":true,\"path\":\"/repo-wt/255\"}";
    try w.ok(&.{ "name", "--clear", "/repo-wt/255" });
    try expectValue(a,
        \\[{"op":"worktree.name","path":"/here/src","name":"#255 name"},{"op":"worktree.name","path":"/repo-wt/255"}]
    , try json.from(a, w.sent.items));
    try t.expectEqual(2, w.printed.items.len);
    try expectValue(a, "{\"path\":\"/repo-wt/255\",\"name\":\"#255 name\"}", try parse(a, w.printed.items[0]));
    try expectValue(a, "{\"path\":\"/repo-wt/255\"}", try parse(a, w.printed.items[1]));
    w.answer = "{\"ok\":false,\"error\":\"Gasho サーバーにつながっていません。\"}";
    try expectContains(try w.fails(&.{ "name", "/repo-wt/255", "x" }), "つながっていません");
    const before = w.sent.items.len;
    // Unquoted, "#255 name" would reach it as two words (or none, after a shell's "#").
    for ([_][]const []const u8{
        &.{ "name", "/repo-wt/255", "255", "name" },
        &.{ "name", "/repo-wt/255" },
        &.{ "name", "/repo-wt/255", "x", "--clear" },
    }) |args| try expectContains(try w.fails(args), "one name");
    try expectContains(try w.fails(&.{ "name", "/repo-wt/255", "--force" }), "does not take --force");
    try t.expectEqual(before, w.sent.items.len);
}

// ---- options a daemon must know -------------------------------------------------------------------------------------

test "launch with an account asks a daemon that knows it, and sends it" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const flags = &.{ "--account", "home" };
    const sent = "{\"op\":\"session.launch\",\"cwd\":\"/x\",\"account\":\"home\"}";
    _ = try launchAgainst(a, "1.52.0", "[\"effort\",\"antigravity\"]", "claude", flags, &.{"does not know --account and would start the session without it, so nothing was started"}, sent);
    _ = try launchAgainst(a, "1.52.0", "[\"effort\",\"antigravity\",\"account\"]", "claude", flags, null, sent);
    const req = "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"account\":\"home\"}";
    try keeps(a, req, req);
    try refuses(a, "{\"op\":\"session.launch\",\"cwd\":\"/a\",\"account\":1}", "");
}

// 4rtofl/Gasho.Epic#833
test "launch with a model asks a daemon that knows it, and sends it" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const flags = &.{ "--model", "claude-sonnet-5-5" };
    const sent = "{\"op\":\"session.launch\",\"cwd\":\"/x\",\"model\":\"claude-sonnet-5-5\"}";
    // gasho-daemon 1.90.0 knows the others but not --model: it would start Claude Code with the default model.
    _ = try launchAgainst(a, "1.90.0", "[\"effort\",\"antigravity\",\"account\",\"qwen\"]", "claude", flags, &.{"gasho-daemon 1.90.0 does not know --model and would start the session without it, so nothing was started"}, sent);
    var f = try launchAgainst(a, "1.90.0", "[\"effort\",\"antigravity\",\"account\",\"qwen\",\"model\"]", "claude", flags, null, sent);
    const before = f.calls.items.len;
    try expectContains(try f.fails(&.{ "launch", "--cwd", "/x", "--model", "--trust" }), "--model needs a value");
    try t.expectEqual(before, f.calls.items.len);
}

// 4rtofl/Gasho.Daemon#499: a gasho-daemon that knows --model for Claude Code only would refuse it, or start the session
// without it: one that does not say it takes it for the other agents is not asked.
test "launch of another agent with a model asks a daemon that takes it for every agent" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "codex", "antigravity", "qwen" }) |agent| {
        for ([_]bool{ false, true }) |known| {
            const options = try std.fmt.allocPrint(a, "[\"effort\",\"antigravity\",\"account\",\"qwen\",\"model\",\"noScreen\",\"tables\"{s}]", .{if (known) ",\"agentModel\"" else ""});
            const said = try std.fmt.allocPrint(a, "does not know --model with --agent {s}", .{agent});
            const sent = try std.fmt.allocPrint(a, "{{\"op\":\"session.launch\",\"cwd\":\"/x\",\"agent\":\"{s}\",\"model\":\"m-1\"}}", .{agent});
            _ = try launchAgainst(a, "1.120.0", options, agent, &.{ "--agent", agent, "--model", "m-1" }, if (known) null else &.{ said, "nothing was started" }, sent);
        }
    }
}

// 4rtofl/Gasho.Daemon#343: --tables asks for the tables of a reply; a daemon that does not know it is not asked.
test "launch with tables asks a daemon that knows it, and sends it" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sent = "{\"op\":\"session.launch\",\"cwd\":\"/x\",\"tables\":true}";
    _ = try launchAgainst(a, "1.110.0", "[\"effort\",\"antigravity\",\"account\",\"qwen\",\"model\",\"noScreen\"]", "claude", &.{"--tables"}, &.{"does not know --tables and would start the session without it, so nothing was started"}, sent);
    _ = try launchAgainst(a, "1.110.0", "[\"effort\",\"antigravity\",\"account\",\"qwen\",\"model\",\"noScreen\",\"tables\"]", "claude", &.{"--tables"}, null, sent);
}

// 4rtofl/Gasho.Daemon#410: --g2rusl asks for the interactive cards of a reply, likewise.
test "launch with g2rusl asks a daemon that knows it, and sends it" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const sent = "{\"op\":\"session.launch\",\"cwd\":\"/x\",\"g2rusl\":true}";
    _ = try launchAgainst(a, "1.110.0", "[\"effort\",\"tables\"]", "claude", &.{"--g2rusl"}, &.{"does not know --g2rusl"}, sent);
    _ = try launchAgainst(a, "1.110.0", "[\"effort\",\"tables\",\"g2rusl\"]", "claude", &.{"--g2rusl"}, null, sent);
}

// ---- scheduled messages ---------------------------------------------------------------------------------------------

fn scheduling(f: *Fake, req: Value) anyerror!Value {
    if (listOr(f, req)) |r| return r;
    const op = str(req, "op");
    if (eq(op, "schedule.create")) return parse(f.arena, "{\"ok\":true,\"scheduledId\":\"m1\"}");
    if (eq(op, "schedule.list")) return parse(f.arena,
        \\{"ok":true,"messages":[
        \\ {"id":"m1","sessionId":"id-1","text":"続けて\nください","sendAt":1797552000000,"createdAt":1,"state":"waiting"},
        \\ {"id":"m2","sessionId":"id-9","text":"x","sendAt":1797552000000,"createdAt":2,"state":"failed","error":"送る時刻に、送り先のセッションがありませんでした"}]}
    );
    if (eq(op, "schedule.cancel") and eq(str(req, "id"), "m1")) return parse(f.arena, "{\"ok\":true}");
    return parse(f.arena, "{\"ok\":false,\"error\":\"この予約はありません。\"}");
}

// 4rtofl/Gasho.Epic#849
test "send at a time keeps the message, and scheduled lists and unschedule takes back what is kept" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var f = try listing(a, "[{\"sessionId\":\"id-1\",\"name\":\"impl-79\",\"cwd\":\"/a\",\"terminal\":\"t1\",\"agent\":\"claude\",\"status\":\"idle\"}]", scheduling);
    try f.ok(&.{ "send", "impl-79", "--text", "続けて", "--at", "2026-12-18T09:00+09:00" });
    try expectValue(a, "{\"op\":\"schedule.create\",\"sessionId\":\"id-1\",\"text\":\"続けて\",\"sendAt\":1797552000000}", (try sentOf(&f))[0]);
    try expectValue(a, "{\"sessionId\":\"id-1\",\"name\":\"impl-79\",\"scheduledId\":\"m1\",\"sendAt\":\"2026-12-18T00:00:00.000Z\"}", try f.outJson(0));
    try expectContains(try f.fails(&.{ "send", "impl-79", "--text", "x", "--at", "tomorrow" }), "is not a time");

    try f.ok(&.{"scheduled"});
    try t.expectEqual(3, f.printed.items.len);
    try t.expectEqualStrings("m1\twaiting\t2026-12-18T00:00:00.000Z\tid-1\t続けて ください", f.printed.items[1]);
    try t.expectEqualStrings("m2\tfailed\t2026-12-18T00:00:00.000Z\tid-9\tx\t送る時刻に、送り先のセッションがありませんでした", f.printed.items[2]);
    try f.ok(&.{ "scheduled", "--json" });
    try t.expectEqualStrings("failed", str((try f.outJson(3)).array.items[1], "state"));

    try f.ok(&.{ "unschedule", "m1" });
    try expectValue(a, "{\"id\":\"m1\"}", try f.outJson(4));
    try expectContains(try f.fails(&.{ "unschedule", "m9" }), "この予約はありません");
    try expectContains(try f.fails(&.{"unschedule"}), "needs the id");
}

test "parse request keeps the fields of the scheduled messages" {
    var arena: Arena = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try keeps(a, "{\"op\":\"schedule.create\",\"sessionId\":\"s\",\"text\":\"t\",\"sendAt\":5,\"x\":1}", "{\"op\":\"schedule.create\",\"sessionId\":\"s\",\"text\":\"t\",\"sendAt\":5}");
    try refuses(a, "{\"op\":\"schedule.create\",\"sessionId\":\"s\",\"text\":\"t\",\"sendAt\":\"soon\"}", "sendAt");
    try keeps(a, "{\"op\":\"schedule.list\",\"x\":1}", "{\"op\":\"schedule.list\"}");
    try keeps(a, "{\"op\":\"schedule.cancel\",\"id\":\"m1\",\"x\":1}", "{\"op\":\"schedule.cancel\",\"id\":\"m1\"}");
}
