// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/src/wasm_plugins/tests.rs: a component is got and run; what it may do, and its limits. The names are the
//! Rust tests'.

const std = @import("std");
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const log_mod = @import("../../base/log.zig");
const config = @import("../../core/config.zig");
const hubs = @import("../../core/hub.zig");
const Why = @import("../../base/why.zig").Why;
const cache = @import("../wasm/cache.zig");
const why_mod = @import("../wasm/why.zig");
const screens = @import("../wasm/screens.zig");
const wp = @import("wasm_plugins.zig");
const imports = @import("imports.zig");
const run_rules = @import("run_rules.zig");
const glue = @import("glue.zig");
const plugins_mod = @import("plugins.zig");
const plugin_host = @import("plugin_host.zig");
const t = @import("wasm_tests_harness.zig");

const H = t.H;
const testing = t.testing;
const io = t.io;
const gpa = t.gpa;
const str = t.str;
const Value = t.Value;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

const timed_out = why_mod.timed_out;
const memory_exceeded = why_mod.memory_exceeded;
const given_too_much = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
const no_answer = "working server から応答がありません。";

/// A harness with the component of now, or the test is skipped.
fn open() !*H {
    return (try H.open(.now)) orelse error.SkipZigTest;
}

fn held() !*H {
    return (try H.held(.now)) orelse error.SkipZigTest;
}

/// gh of `h`, which writes what it is run with to a file (and the text of `--body-file`); returns that file.
fn watchedGh(h: *H) ![]const u8 {
    const ran = try h.path("gh-ran");
    try h.program("gh", try std.fmt.allocPrint(h.arena, "#!/bin/sh\nran='{s}'\necho \"$1 $2 $3\" >>\"$ran\"\nfor a; do case $a in --body-file=*) cat \"${{a#*=}}\"              >>\"$ran\";; esac; done\n", .{ran}));
    return ran;
}

fn writeOnGo(h: *H, ms: u64) !wp.WasmPlugins.Requested {
    return h.request(.{ .method = "write-on-go", .params = "{\"args\":[\"issue\",\"pin\",\"1\",\"--repo\",\"o/r\"],\"repo\":\"o/r\"}", .ms = ms, .write = true });
}

fn expectFailed(r: wp.WasmPlugins.Requested, why: []const u8) !void {
    switch (r) {
        .ok => return error.ExpectedFailure,
        .fail => |f| try expectEqualStrings(why, f.@"error"),
    }
}

fn answered(r: wp.WasmPlugins.Requested) !Value {
    return switch (r) {
        .ok => |v| v orelse .null,
        .fail => |f| {
            std.debug.print("\nfailed: {s}\n", .{f.@"error"});
            return error.CallFailed;
        },
    };
}

fn params(h: *H, x: anytype) ![]const u8 {
    return t.text_of(h.arena, try json.from(h.arena, x));
}

test "a_plugin_with_a_component_is_got_checked_and_runs" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    try expectEqual(1, h.fetched.load(.seq_cst));
    const info = try h.call("info", "{}");
    try expectEqualStrings("probe", str(info.get("id")));
    try expectEqualStrings("2.3", str(info.get("api")));
    try t.expectJson(h.arena, "{\"id\":\"m1\",\"name\":\"test\"}", info.get("machine"));
    try expectEqualStrings(try h.path("data/probe"), str(info.get("dataDir")));
    try expectEqualStrings(h.sha, h.state("probe").sha.?);
}

test "a_component_whose_sha256_does_not_match_is_not_run" {
    const h = try H.openWith("not the component");
    defer h.deinit();
    const other = cache.sha256Hex("another");
    try h.one(.{ .sha = &other });
    try h.untilState("probe", .failed);
    try expectEqualStrings(cache.sha256_mismatch, h.state("probe").@"error".?);
    try testing.expect(!h.exists(try std.fmt.allocPrint(h.arena, "{s}/cache/{s}.wasm", .{ h.root, &other })));
    try h.expectFail(.{ .method = "echo" }, cache.sha256_mismatch);
}

/// Takes one connection, keeps the request and answers "component".
fn serveOnce(listener: *Io.net.Server, request: *std.ArrayList(u8), arena: std.mem.Allocator) Io.Cancelable!void {
    serve(listener, request, arena) catch {};
}

fn serve(listener: *Io.net.Server, request: *std.ArrayList(u8), arena: std.mem.Allocator) !void {
    var stream = try listener.accept(io);
    defer stream.close(io);
    var rb: [4096]u8 = undefined;
    var reader = stream.reader(io, &rb);
    while (std.mem.find(u8, request.items, "\r\n\r\n") == null) {
        const byte = reader.interface.takeByte() catch break;
        try request.append(arena, byte);
    }
    var wb: [256]u8 = undefined;
    var writer = stream.writer(io, &wb);
    try writer.interface.writeAll("HTTP/1.1 200 OK\r\ncontent-length: 9\r\nconnection: close\r\n\r\ncomponent");
    try writer.interface.flush();
}

test "a_component_is_got_over_http_from_the_server_of_the_websocket" {
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var listener = try address.listen(io, .{});
    defer listener.deinit(io);
    const hub_url = try std.fmt.allocPrint(arena, "ws://127.0.0.1:{d}/ws/daemon", .{listener.socket.address.getPort()});
    var request: std.ArrayList(u8) = .empty;
    var serving = try io.concurrent(serveOnce, .{ &listener, &request, arena });
    const sha = cache.sha256Hex("component");
    var why: Why = .{};
    var ca: std.crypto.Certificate.Bundle = .empty;
    var fetch: wp.HttpFetch = .{
        .origin = try config.serverUrl(arena, hub_url, &why),
        .auth = "Bearer m1.secret",
        .user_agent = "gasho-daemon/test",
        .io = io,
        .ca = &ca,
    };
    const f = fetch.fetch();
    var said: []const u8 = "";
    const got = f.get(f.ctx, arena, "word-meaning", &sha, &said) catch |e| {
        try serving.cancel(io);
        std.debug.print("\n{s}\n", .{said});
        return e;
    };
    try serving.await(io);
    try expectEqualStrings("component", got);
    try t.expectStarts(request.items, try std.fmt.allocPrint(arena, "GET /plugins/word-meaning/components/{s} HTTP/1.1\r\n", .{&sha}));
    const lower = try std.ascii.allocLowerString(arena, request.items);
    try t.expectContains(lower, "\r\nauthorization: bearer m1.secret\r\n");
}

test "methods_get_the_caller_and_github_writes_only_in_write_methods" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    try h.expectCall("echo", "{\"a\":1}", "{\"params\":{\"a\":1},\"caller\":\"app\",\"kind\":\"read\",\"session\":null}");
    const args = "{\"args\":[\"issue\",\"pin\",\"1\",\"--repo\",\"o/r\"],\"repo\":\"o/r\"}";
    var r = try h.call("gh-write", args);
    try expectEqualStrings(imports.read_only, str(r.get("error")));
    try expectEqual(true, Value.asBool(r.get("forPerson")));
    r = try h.writeCall("gh-write", args);
    try expectEqualStrings("issue pin 1 --repo o/r ", str(r.get("stdout")));
    switch (try h.request(.{ .method = "fail" })) {
        .ok => return error.ExpectedFailure,
        .fail => |f| {
            try expectEqualStrings("probe: failed", f.@"error");
            try testing.expect(f.user);
        },
    }
}

test "github_write_is_refused_once_the_method_has_answered" {
    const h = try open();
    defer h.deinit();
    const ran = try watchedGh(h);
    try h.start(.{});
    _ = try h.writeCall("write-on-go", "{\"args\":[\"issue\",\"pin\",\"1\",\"--repo\",\"o/r\"],\"repo\":\"o/r\",\"answer\":true}");
    try h.answers("waiting", "1");
    _ = try h.call("go", "{}");
    try h.answers("late", try params(h, .{imports.read_only}));
    try expectEqualStrings("", h.read(ran));
    // A write method called after it may.
    const r = try h.writeCall("gh-write", "{\"args\":[\"issue\",\"pin\",\"2\",\"--repo\",\"o/r\"],\"repo\":\"o/r\"}");
    try testing.expect((r.get("error") orelse .null) == .null);
    try expectEqualStrings("issue pin 2\n", h.read(ran));
}

test "github_write_is_refused_once_the_time_of_the_method_has_passed" {
    const h = try open();
    defer h.deinit();
    const ran = try watchedGh(h);
    try h.start(.{});
    try expectFailed(try writeOnGo(h, 1000), timed_out);
    try h.answers("waiting", "1");
    _ = try h.call("go", "{}");
    try h.answers("late", try params(h, .{imports.read_only}));
    try expectEqualStrings("", h.read(ran));
}

test "a_write_under_way_goes_on_when_the_time_of_the_method_passes" {
    const h = try open();
    defer h.deinit();
    const started = try h.path("gh-started");
    const end = try h.path("gh-end");
    try h.program("gh", try std.fmt.allocPrint(h.arena, "#!/bin/sh\n: >'{s}'\nwhile [ ! -e '{s}' ]; do sleep 0.05; done\necho pinned\n", .{ started, end }));
    try h.start(.{});
    _ = try h.call("go", "{}");
    try expectFailed(try writeOnGo(h, 5000), timed_out);
    try testing.expect(h.exists(started));
    try h.expectCall("late", "{}", "[]");
    try h.writeFile(end, "");
    try h.answers("late", "[\"pinned\\n\"]");
}

test "a_part_has_only_its_data_dir_and_no_environment_or_network" {
    const h = try open();
    defer h.deinit();
    const outside = try h.path("outside.txt");
    try h.writeFile(outside, "secret");
    try h.start(.{});
    const inside = try h.path("data/probe/note.txt");
    var r = try h.call("write", try params(h, .{ .path = inside, .text = "hi" }));
    try expectEqualStrings("hi", str(r.get("text")));
    for ([_][]const u8{ outside, "/etc/passwd", try h.path("data/probe/../../outside.txt") }) |p| {
        r = try h.call("read", try params(h, .{ .path = p }));
        try testing.expect(Value.asString(r.get("error")) != null);
    }
    r = try h.call("env", "{}");
    try t.expectJson(h.arena, "[]", r.get("vars"));
    var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var listener = try address.listen(io, .{});
    defer listener.deinit(io);
    r = try h.call("connect", try params(h, .{ .addr = try std.fmt.allocPrint(h.arena, "127.0.0.1:{d}", .{listener.socket.address.getPort()}) }));
    try testing.expect(Value.asString(r.get("error")) != null);
    r = try h.call("lookup", "{\"host\":\"localhost\"}");
    try testing.expect(Value.asString(r.get("error")) != null);
}

test "process_runs_only_the_commands_named_with_the_permission" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{
        try h.entry(.{ .permissions = &.{"process"}, .commands = &.{ "echo", "claude", "/bin/cat" } }),
        try h.entry(.{ .id = "bare", .commands = &.{"echo"} }),
    });
    try h.running("probe");
    try h.running("bare");
    const echo = "{\"command\":\"echo\",\"args\":[\"hi\"]}";
    var r = try h.call("run", echo);
    try expectEqualStrings("hi\n", str(r.get("stdout")));
    // claude is the one gasho-daemon runs, in the data-dir (which is there): what word-meaning does.
    const data_dir = try Io.Dir.cwd().realPathFileAlloc(io, try h.path("data/probe"), h.arena);
    r = try h.call("run", "{\"command\":\"claude\",\"args\":[\"-p\",\"x\"],\"stdin\":\"q\"}");
    try expectEqualStrings(try std.fmt.allocPrint(h.arena, "cwd={s} args=-p x stdin=q\n", .{data_dir}), str(r.get("stdout")));
    r = try h.call("run", "{\"command\":\"cat\",\"args\":[\"/etc/passwd\"]}");
    try t.expectStarts(str(r.get("error")), imports.not_a_command);
    try expectEqual(true, Value.asBool(r.get("notFound")));
    // A path is no command's name, even when gasho-plugin.json gives it.
    r = try h.call("run", "{\"command\":\"/bin/cat\",\"args\":[\"/etc/passwd\"]}");
    try t.expectStarts(str(r.get("error")), imports.not_a_command);
    r = try h.call("run", "{\"command\":\"echo\",\"args\":[],\"cwd\":\"/\"}");
    try expectEqualStrings(imports.bad_cwd, str(r.get("error")));
    r = try h.callOf("bare", "run", echo);
    try expectEqualStrings(imports.no_process, str(r.get("error")));
    r = try h.callOf("bare", "spawn", "{\"command\":\"echo\"}");
    try expectEqualStrings(imports.no_process, str(r.get("error")));
    r = try h.call("spawn", "{\"command\":\"echo\",\"args\":[\"from\",\"spawn\"]}");
    try expectEqualStrings("from spawn\n", str(r.get("stdout")));
    try expectEqual(0, Value.asInt(r.get("code")));
}

test "gh_is_not_started_with_arguments_that_are_not_allowed" {
    const h = try open();
    defer h.deinit();
    const ran = try watchedGh(h);
    try h.start(.{});
    const refused = [_][2][]const u8{
        .{ "gh-read", "[\"auth\",\"token\"]" },
        .{ "gh-read", "[\"pr\",\"list\",\"--repo\",\"o/r\",\"--web\"]" },
        .{ "gh-read", "[\"issue\",\"close\",\"1\",\"--repo\",\"o/r\"]" },
        .{ "gh-read", "[\"api\",\"repos/o/r/labels\",\"-f\",\"name=x\"]" },
        .{ "gh-read", "[\"api\",\"graphql\",\"-f\",\"query=mutation { addStar(input: {}) { clientMutationId } }\"]" },
        .{ "gh-read", "[\"api\",\"https://example.com/x\"]" },
        .{ "gh-read", "[\"pr\",\"list\",\"--repo\",\"example.com/o/r\"]" },
        .{ "gh-read", "[\"api\",\"repos/o/r/hooks\"]" },
        .{ "gh-write", "[\"repo\",\"delete\",\"o/r\"]" },
        .{ "gh-write", "[\"issue\",\"pin\",\"1\",\"--repo\",\"o/other\"]" },
        .{ "gh-write", "[\"api\",\"--method\",\"DELETE\",\"repos/o/r\"]" },
        .{ "gh-write", "[\"pr\",\"merge\",\"1\",\"--repo\",\"o/r\",\"--admin\"]" },
        .{ "gh-write", "[\"pr\",\"comment\",\"1\",\"--repo\",\"o/r\",\"--body-file=/etc/passwd\"]" },
    };
    for (refused) |x| {
        const r = try h.writeCall(x[0], try std.fmt.allocPrint(h.arena, "{{\"args\":{s},\"repo\":\"o/r\"}}", .{x[1]}));
        t.expectStarts(str(r.get("error")), "このプラグインは、gh ") catch |e| {
            std.debug.print("{s}\n", .{x[1]});
            return e;
        };
        try expectEqual(true, Value.asBool(r.get("forPerson")));
        try testing.expect((r.get("exitCode") orelse .null) == .null);
    }
    try expectEqualStrings("", h.read(ran));
    const r = try h.call("gh-read", "{\"args\":[\"api\",\"graphql\",\"-f\",\"query={ viewer { login } }\"]}");
    try testing.expect((r.get("error") orelse .null) == .null);
    try expectEqualStrings("api graphql -f\n", h.read(ran));
}

test "gh_reads_a_text_the_part_wrote_to_its_data_dir" {
    const h = try open();
    defer h.deinit();
    const ran = try watchedGh(h);
    try h.start(.{});
    const file = try h.path("data/probe/body.md");
    const wrote = try h.call("write", try params(h, .{ .path = file, .text = "本文" }));
    try expectEqualStrings("本文", str(wrote.get("text")));
    const body = try std.fmt.allocPrint(h.arena, "--body-file={s}", .{file});
    const r = try h.writeCall("gh-write", try params(h, .{ .args = [_][]const u8{ "pr", "comment", "12", "--repo", "o/r", body }, .repo = "o/r" }));
    try testing.expect((r.get("error") orelse .null) == .null);
    try expectEqualStrings("pr comment 12\n本文", h.read(ran));
}

test "process_keeps_no_more_than_64_mb_of_a_stream" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .permissions = &.{"process"}, .commands = &.{"head"} });
    const mb_64: u64 = 64 << 20;
    const cases = [_]struct { max: u64, len: u64, over: ?u64 }{
        .{ .max = 1000, .len = 1000, .over = null },
        .{ .max = 1000, .len = 1001, .over = 1000 },
        .{ .max = 100 << 20, .len = mb_64, .over = null },
        .{ .max = 100 << 20, .len = mb_64 + 1, .over = mb_64 },
        .{ .max = std.math.maxInt(u32), .len = mb_64 + 1, .over = mb_64 },
    };
    for (cases) |c| {
        const p = try std.fmt.allocPrint(h.arena, "{{\"command\":\"head\",\"args\":[\"-c\",\"{d}\",\"/dev/zero\"],\"maxOutput\":{d},\"lengths\":true}}", .{ c.len, c.max });
        const r = try answered(try h.request(.{ .method = "run", .params = p, .ms = 60_000 }));
        const want = if (c.over) |most|
            try std.fmt.allocPrint(h.arena, "{{\"error\":\"head の出力が {d} バイトを超えました。\",\"killed\":true}}", .{most})
        else
            try std.fmt.allocPrint(h.arena, "{{\"stdout\":{d},\"stderr\":0}}", .{c.len});
        try t.expectJson(h.arena, want, r);
    }
}

test "process_gives_only_the_variables_of_the_list" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .permissions = &.{"process"}, .commands = &.{"sh"} });
    const made = try h.path("made");
    const touch = try std.fmt.allocPrint(h.arena, "touch '{s}'", .{made});
    for ([_][]const u8{ "PATH", "GIT_SSH_COMMAND", "PROBE" }) |name| {
        const p = try std.fmt.allocPrint(h.arena, "{{\"command\":\"sh\",\"args\":[\"-c\",{s}],\"env\":{{\"LANG\":\"C\",\"{s}\":\"/tmp\"}}}}", .{ try t.quoted(h.arena, touch), name });
        for ([_][]const u8{ "run", "spawn" }) |method| {
            const r = try h.call(method, p);
            try testing.expect(std.mem.endsWith(u8, str(r.get("error")), name));
            try expectEqual(true, Value.asBool(r.get("forPerson")));
        }
    }
    try testing.expect(!h.exists(made));
    const p = "{\"command\":\"sh\",\"args\":[\"-c\",\"echo $NO_COLOR $LC_ALL\"],\"env\":{\"NO_COLOR\":\"1\",\"LC_ALL\":\"C\"}}";
    for ([_][]const u8{ "run", "spawn" }) |method| {
        const r = try h.call(method, p);
        try expectEqualStrings("1 C\n", str(r.get("stdout")));
    }
}

test "process_runs_the_program_on_path_and_not_one_of_the_data_dir" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .permissions = &.{"process"}, .commands = &.{ "echo", "gasho-no-such-command", "sh" } });
    for ([_][]const u8{ "data/probe/echo", "data/probe/gasho-no-such-command" }) |name| {
        try h.program(name, "#!/bin/sh\nprintf 'of the data-dir'\n");
    }
    try expectEqualStrings("hi\n", try h.run("echo", &.{"hi"}));
    // The programs it runs in turn look in the same folders.
    const path = (try run_rules.absolutePath(h.arena, util.getenv("PATH"))).?;
    try expectEqualStrings(try std.fmt.allocPrint(h.arena, "{s}\n", .{path}), try h.run("sh", &.{ "-c", "echo \"$PATH\"" }));
    for ([_][]const u8{ "run", "spawn" }) |method| {
        const r = try h.call(method, "{\"command\":\"gasho-no-such-command\",\"args\":[]}");
        try expectEqual(true, Value.asBool(r.get("notFound")));
    }
}

test "process_runs_in_the_folder_a_path_leads_to_when_it_is_allowed" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .permissions = &.{"process"}, .commands = &.{"pwd"} });
    const cwd_dir = Io.Dir.cwd();
    for ([_][]const u8{ "data/probe/work", "folder/inner", "outside" }) |d| try fs.makeDirs(io, try h.path(d), 0o700);
    const top = try cwd_dir.realPathFileAlloc(io, h.root, h.arena);
    const Top = struct {
        fn of(a: std.mem.Allocator, x: []const u8, name: []const u8) ![]const u8 {
            return std.fmt.allocPrint(a, "{s}/{s}", .{ x, name });
        }
    };
    const work = try Top.of(h.arena, top, "data/probe/work");
    try cwd_dir.symLink(io, try Top.of(h.arena, top, "outside"), try Top.of(h.arena, top, "data/probe/link"), .{});
    try cwd_dir.symLink(io, work, try Top.of(h.arena, top, "data/probe/to-work"), .{});
    // As the part writes them: from host.data-dir, which may itself go through a symbolic link.
    const given = try h.path("data/probe");
    const allowed = [_][2][]const u8{
        .{ try Top.of(h.arena, given, "work"), work },
        .{ try Top.of(h.arena, given, "work/../work"), work },
        .{ try Top.of(h.arena, given, "to-work"), work },
        .{ try h.path("folder/inner"), try Top.of(h.arena, top, "folder/inner") },
        .{ "/tmp", try cwd_dir.realPathFileAlloc(io, "/tmp", h.arena) },
    };
    for (allowed) |x| {
        for ([_][]const u8{ "run", "spawn" }) |method| {
            const r = try h.call(method, try params(h, .{ .command = "pwd", .args = [_][]const u8{"-P"}, .cwd = x[0] }));
            try expectEqualStrings(try std.fmt.allocPrint(h.arena, "{s}\n", .{x[1]}), str(r.get("stdout")));
        }
    }
    const refused = [_][]const u8{
        try Top.of(h.arena, given, "../../outside"),
        try Top.of(h.arena, given, "link"),
        try Top.of(h.arena, given, "link/."),
        try Top.of(h.arena, given, "none"),
        try Top.of(h.arena, given, ".."),
        "work",
    };
    for (refused) |x| {
        for ([_][]const u8{ "run", "spawn" }) |method| {
            const r = try h.call(method, try params(h, .{ .command = "pwd", .args = [_][]const u8{}, .cwd = x }));
            expectEqualStrings(imports.bad_cwd, str(r.get("error"))) catch |e| {
                std.debug.print("{s} {s}\n", .{ method, x });
                return e;
            };
        }
    }
}

test "code_that_never_ends_is_stopped_with_an_error_and_the_daemon_goes_on" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{ try h.entry(.{}), try h.entry(.{ .id = "other" }) });
    try h.running("probe");
    try h.running("other");
    switch (try h.render("v1", h.view("spin"))) {
        .ok => return error.ExpectedFailure,
        .fail => |f| try expectEqualStrings(timed_out, f),
    }
    try expectEqualStrings("app", str((try h.callOf("other", "echo", "{}")).get("caller")));
    try h.running("probe");
    try expectFailed(try h.request(.{ .method = "spin", .params = null, .ms = 2000 }), timed_out);
    // Stopped by the epoch once its call's time (at least 5 s) has passed, then started again.
    try h.untilState("probe", .failed);
    try expectEqualStrings(timed_out, h.state("probe").@"error".?);
    try h.running("probe");
    try expectEqualStrings("app", str((try h.call("echo", "{}")).get("caller")));
}

test "memory_past_512_mb_fails_only_that_plugin" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{ try h.entry(.{}), try h.entry(.{ .id = "other" }) });
    try h.running("probe");
    try h.running("other");
    try h.expectFail(.{ .method = "alloc", .params = "{\"mb\":600}" }, memory_exceeded);
    try h.untilState("probe", .failed);
    try expectEqualStrings(memory_exceeded, h.state("probe").@"error".?);
    try expectEqual(.running, h.state("other").state);
    try expectEqual(64 << 20, Value.asInt((try h.callOf("other", "alloc", "{\"mb\":64}")).get("len")));
}

fn partOf(h: *H, tree: Value, i: usize) !Value {
    _ = h;
    const nodes = Value.asArray(tree.get("nodes")) orelse return error.NoNodes;
    return nodes[i].get("part") orelse error.NoPart;
}

fn partText(h: *H, tree: Value, i: usize) ![]const u8 {
    const val = (try partOf(h, tree, i)).get("val") orelse return error.NoVal;
    return str(val.get("text"));
}

test "a_bad_tree_is_an_error_and_a_good_one_is_sent" {
    const h = (try H.open(.v2_1)) orelse return error.SkipZigTest;
    defer h.deinit();
    try h.start(.{});
    for ([_][2][]const u8{ .{ "ahead", "前でない" }, .{ "twice", "2 か所" }, .{ "many", "多すぎ" } }) |x| {
        switch (try h.render(x[0], h.view(x[0]))) {
            .ok => return error.ExpectedFailure,
            .fail => |f| try t.expectContains(f, x[1]),
        }
    }
    var tree = (try h.drawn("v1", h.view("ok"))).tree;
    try t.expectJson(h.arena, "{\"tag\":\"text\",\"val\":{\"text\":\"instance v1\",\"style\":\"normal\",\"tone\":\"neutral\",\"selectable\":false}}", try partOf(h, tree, 0));
    const screen = try h.actions(try h.press("v1", "toast"));
    try t.expectJson(h.arena, "[{\"type\":\"toast\",\"message\":\"probe: k\"}]", screen);
    tree = (try h.drawn("v1", h.view("ok"))).tree;
    try expectEqualStrings("clicks 1", try partText(h, tree, 2));
    h.w.close("probe", "v1");
    try h.expectEventFail(try h.press("v1", "toast"), wp.no_view);
}

const toast_k = "[{\"type\":\"toast\",\"message\":\"probe: k\"}]";

fn closedWhileHandlerWaits(which: t.Which) !void {
    const h = (try H.open(which)) orelse return error.SkipZigTest;
    defer h.deinit();
    try h.start(.{});
    for ([_][]const u8{ "v1", "v2" }) |v| _ = try h.drawn(v, h.view("ok"));
    const waiting = try h.event("v1", "wait");
    try h.answers("waiting", "1");
    h.w.close("probe", "v1");
    // For the screen it is closed at once.
    try h.expectEventFail(try h.press("v1", "toast"), wp.no_view);
    try t.expectJson(h.arena, toast_k, try h.actions(try h.press("v2", "toast")));
    try h.answers("dropped", "[]");
    try h.expectState("probe", .running, null);

    _ = try h.call("go", "{}");
    try t.expectJson(h.arena, "[{\"type\":\"toast\",\"message\":\"waited: v1\"}]", try h.actions(try waiting.wait()));
    try h.answers("dropped", "[\"v1\"]");
    // With no call under way, it is dropped at once.
    h.w.close("probe", "v2");
    try h.answers("dropped", "[\"v1\",\"v2\"]");
}

test "a_view_closed_while_its_handler_waits_is_dropped_once_the_handler_ends" {
    try closedWhileHandlerWaits(.v2_1);
    try closedWhileHandlerWaits(.now);
}

fn closedWhileFirstDrawn(which: t.Which) !void {
    const h = (try H.open(which)) orelse return error.SkipZigTest;
    defer h.deinit();
    try h.start(.{});
    const drawing = try h.drawing("v1", h.view("ok"));
    h.w.close("probe", "v1");
    const made: []const u8 = switch (try drawing.wait()) {
        .ok => "[\"v1\"]",
        .fail => |f| made: {
            try expectEqualStrings(screens.view_closed, f);
            break :made "[]";
        },
    };
    try h.expectEventFail(try h.press("v1", "toast"), wp.no_view);
    try h.answers("dropped", made);
}

test "a_view_closed_while_it_is_first_drawn_is_dropped" {
    try closedWhileFirstDrawn(.v2_1);
    try closedWhileFirstDrawn(.now);
}

test "the_same_component_is_got_and_compiled_once" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .id = "cached" });
    try h.one(.{ .id = "cached", .run = false });
    try h.untilState("cached", .off);
    const before = log_mod.captured.items.len;
    try h.start(.{ .id = "cached" });
    try expectEqual(1, h.fetched.load(.seq_cst));
    for (log_mod.captured.items[before..]) |line| {
        try testing.expect(std.mem.find(u8, line, "plugin cached: compiled its component") == null);
    }
}

fn holds(seen: []const Value, want: Value) bool {
    for (seen) |m| if (m.eql(want)) return true;
    return false;
}

test "ui_host_refresh_and_invalidate_are_sent_to_the_gasho_server" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    _ = try h.drawn("v9", h.view("ok"));
    _ = try h.call("refresh", "{}");
    _ = try h.call("invalidate", "{\"instance\":\"v9\"}");
    const seen = try h.redraws();
    try testing.expect(holds(seen, try t.parse(h.arena, "{\"type\":\"plugin.view.refresh\",\"plugin\":\"probe\"}")));
    try testing.expect(holds(seen, try t.parse(h.arena, "{\"type\":\"plugin.view.invalidate\",\"plugin\":\"probe\",\"instance\":\"v9\"}")));
}

test "views_invalidated_again_and_again_are_told_of_once_each_at_a_time" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    for ([_][]const u8{ "v1", "v2" }) |v| _ = try h.drawn(v, h.view("ok"));
    const at = t.now();
    _ = try h.call("redraw", "{\"instances\":[\"v1\",\"v2\",\"not-one\"],\"times\":200}");
    // As many times as the views were gathered: once, unless this machine is slow.
    const most: usize = 1 + @as(usize, @intCast(@divTrunc(t.elapsedMs(at), screens.gather.toMilliseconds())));
    const seen = try h.redraws();
    for ([_][]const u8{ "v1", "v2" }) |v| {
        var told: usize = 0;
        for (seen) |m| if (std.mem.eql(u8, str(m.get("instance")), v)) {
            told += 1;
        };
        try testing.expect(told >= 1 and told <= most);
    }
    var refreshed: usize = 0;
    for (seen) |m| {
        try testing.expect(!std.mem.eql(u8, str(m.get("instance")), "not-one"));
        if (std.mem.eql(u8, str(m.get("type")), "plugin.view.refresh")) refreshed += 1;
    }
    try testing.expect(refreshed >= 1 and refreshed <= most);

    _ = try h.call("invalidate", "{\"instance\":\"v2\"}");
    const again = try h.redraws();
    try expectEqual(1, again.len);
    try t.expectJson(h.arena, "{\"type\":\"plugin.view.invalidate\",\"plugin\":\"probe\",\"instance\":\"v2\"}", again[0]);

    // A view that was closed is the part's no more.
    h.w.close("probe", "v1");
    try h.answers("dropped", "[\"v1\"]");
    _ = try h.call("invalidate", "{\"instance\":\"v1\"}");
    try expectEqual(0, (try h.redraws()).len);
}

/// plugins.zig answering the Gasho server with the parts of `h`, its messages written by the Gasho server's side.
const Runner = struct {
    hub: *hubs.Hub,
    plugins: *plugins_mod.Plugins,

    fn open(h: *H) !Runner {
        const hub = try hubs.Hub.init(gpa, io);
        errdefer hub.deinit();
        hub.ready.store(true, .seq_cst);
        const none = struct {
            fn session(_: *anyopaque, _: std.mem.Allocator, _: []const u8) error{ OutOfMemory, Canceled }!?@import("../../proto/protocol.zig").SessionWire {
                return null;
            }
            fn folders(_: *anyopaque, _: std.mem.Allocator) error{OutOfMemory}![]const []const u8 {
                return &.{};
            }
        };
        const x = try plugins_mod.Plugins.create(gpa, io, .{
            .cache_dir = try h.path("js-cache"),
            .data_dir = try h.path("data"),
            .machine = .{ .id = "m1", .name = "test" },
            .send = .{ .ctx = hub, .send = Runner.send },
            .session = .{ .ctx = h, .get = none.session },
            .folders = .{ .ctx = h, .get = none.folders },
            .github = &h.proxy,
            .run = plugin_host.support.no_runs,
            .enabled = true,
            .wasm = glue.forPlugins(h.w),
        });
        return .{ .hub = hub, .plugins = x };
    }

    fn close(r: Runner) void {
        r.plugins.destroy();
        r.hub.deinit();
    }

    fn send(ctx: *anyopaque, m: @import("../../proto/protocol.zig").DaemonToHub) void {
        const hub: *hubs.Hub = @ptrCast(@alignCast(ctx));
        hub.send(m);
    }

    /// The next message written for the Gasho server, parsed in `arena`; null when there is none.
    fn next(r: Runner, arena: std.mem.Allocator) !?Value {
        r.hub.mutex.lockUncancelable(io);
        defer r.hub.mutex.unlock(io);
        if (r.hub.out.items.len == 0) return null;
        const text = r.hub.out.orderedRemove(0);
        defer r.hub.gpa.free(text);
        return try json.parse(arena, try arena.dupe(u8, text));
    }
};

test "an_answer_too_large_for_the_gasho_server_is_an_error" {
    const h = try open();
    defer h.deinit();
    const r = try Runner.open(h);
    defer r.close();
    r.plugins.update(&.{try h.entry(.{})});
    try h.running("probe");
    for ([_]u64{ 17, 14 }) |mb| {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        try r.plugins.request(.{
            .request_id = "r1",
            .plugin = "probe",
            .method = "big",
            .params = try t.parse(a, try std.fmt.allocPrint(a, "{{\"mb\":{d}}}", .{mb})),
            .timeout_ms = 60_000,
            .caller = "app",
        });
        const m = while (try r.next(a)) |m| {
            if (std.mem.eql(u8, str(m.get("type")), "plugin.response")) break m;
        } else return error.NoResponse;
        if (mb == 17) {
            try t.expectJson(a, try std.fmt.allocPrint(a, "{{\"type\":\"plugin.response\",\"requestId\":\"r1\",\"error\":\"{s}\"}}", .{hubs.answer_too_large}), m);
        } else {
            try expectEqual(14 << 20, str(m.get("result")).len);
        }
    }
    try expectEqual(.running, h.state("probe").state);
}

test "a_long_error_of_init_leaves_plugin_status_with_every_plugin" {
    const h = try open();
    defer h.deinit();
    const r = try Runner.open(h);
    defer r.close();
    r.plugins.update(&.{ try h.entry(.{}), try h.entry(.{ .id = "bad", .settings = "{\"initErrorMb\":17}" }) });
    try h.running("probe");
    // It is started again and again: looked at until it has failed.
    const from = t.now();
    while (t.elapsedMs(from) < 120_000) {
        r.plugins.status(true);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        while (try r.next(a)) |m| {
            if (!std.mem.eql(u8, str(m.get("type")), "plugin.status")) continue;
            var bad: ?Value = null;
            var probe: ?Value = null;
            for (Value.asArray(m.get("plugins")) orelse continue) |p| {
                if (std.mem.eql(u8, str(p.get("id")), "bad")) bad = p;
                if (std.mem.eql(u8, str(p.get("id")), "probe")) probe = p;
            }
            const b = bad orelse continue;
            const p = probe orelse continue;
            if (!std.mem.eql(u8, str(b.get("state")), "failed")) continue;
            const x: [2000]u8 = @splat('x');
            try expectEqualStrings(&x, str(b.get("error")));
            try expectEqualStrings("running", str(p.get("state")));
            return;
        }
        try t.sleep(50);
    }
    return error.NeverSaidFailed;
}

test "a_shared_value_of_more_than_64_kb_is_an_error_and_is_not_sent" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    // As JSON, with its quotes.
    const Of = struct {
        fn of(a: std.mem.Allocator, bytes: usize) ![]const u8 {
            const x = try a.alloc(u8, bytes - 2);
            @memset(x, 'x');
            return std.fmt.allocPrint(a, "{{\"key\":\"k\",\"value\":\"{s}\"}}", .{x});
        }
    };
    try h.expectCall("shared-set", try Of.of(h.arena, (64 << 10) + 1), "{\"user\":\"値が大きすぎます（64KB まで）。\"}");
    const set = try h.calling(.{ .method = "shared-set", .params = try Of.of(h.arena, 64 << 10) });
    // The first one sent is of the value that is not too large.
    const m = try h.recvOf("plugin.shared.set");
    try expectEqual((64 << 10) - 2, str(m.get("value")).len);
    h.w.sharedResult(str(m.get("requestId")), null);
    try t.expectJson(h.arena, "{}", try answered(try set.wait()));
}

test "what_is_given_to_the_host_in_one_call_has_a_limit" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{ try h.entry(.{ .permissions = &.{"process"}, .commands = &.{"claude"} }), try h.entry(.{ .id = "other" }) });
    try h.running("probe");
    try h.running("other");
    const large = try h.arena.alloc(u8, 5 << 20);
    @memset(large, 'x');
    const calls = [_]struct { []const u8, []const u8 }{
        .{ "gh-read", try params(h, .{ .args = [_][]const u8{large} }) },
        .{ "run", try params(h, .{ .command = "claude", .args = [_][]const u8{}, .stdin = large }) },
        .{ "run", try params(h, .{ .command = "claude", .args = [_][]const u8{large} }) },
        .{ "spawn", try params(h, .{ .command = "claude", .args = [_][]const u8{large} }) },
        .{ "hub", try params(h, .{ .method = "x", .params = .{ .a = large } }) },
        .{ "shared-set", try params(h, .{ .key = large, .value = 1 }) },
    };
    for (calls) |c| {
        const r = try h.call(c[0], c[1]);
        expectEqualStrings(given_too_much, str(r.get("error") orelse r.get("user"))) catch |e| {
            std.debug.print("{s}\n", .{c[0]});
            return e;
        };
    }
    const r = try h.writeCall("gh-write", try params(h, .{ .args = [_][]const u8{large}, .repo = "o/r" }));
    try expectEqualStrings(given_too_much, str(r.get("error")));
    try expectEqual(null, try h.recv(0));
    // What the plugins give is let through: 1 MB to a command's stdin.
    const stdin = large[0 .. 1 << 20];
    const ran = try h.call("run", try params(h, .{ .command = "claude", .stdin = stdin }));
    try t.expectContains(str(ran.get("stdout")), stdin);
    try expectEqual(.running, h.state("probe").state);

    switch (try h.request(.{ .method = "big", .params = "{\"mb\":70}" })) {
        .ok => return error.ExpectedFailure,
        .fail => |f| {
            try expectEqualStrings(why_mod.copied_too_much, f.@"error");
            try testing.expect(f.user);
        },
    }
    try h.untilState("probe", .failed);
    try expectEqualStrings(why_mod.copied_too_much, h.state("probe").@"error".?);
    try expectEqualStrings("app", str((try h.callOf("other", "echo", "{}")).get("caller")));
}

test "a_session_that_stopped_is_asked_of_the_parts" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    try testing.expect(h.w.hearsSessionStop());
    const n = (try h.w.sessionStop(h.arena, .{ .id = "s1", .machine = "", .agent = "", .cwd = "/w" })).?;
    try expectEqualStrings("probe", n.plugin);
    try expectEqualStrings("probe: s1", n.title);
    try expectEqualStrings("/w", n.body.?);
}

test "shared_values_are_set_through_the_gasho_server_and_hub_has_no_part" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .shared = "{\"k\":1}" });
    try expectEqual(1, Value.asInt((try h.call("shared-get", "{\"key\":\"k\"}")).get("value")));
    const set = try h.calling(.{ .method = "shared-set", .params = "{\"key\":\"k\",\"value\":2}" });
    const m = try h.recvOf("plugin.shared.set");
    try expectEqualStrings("k", str(m.get("key")));
    try expectEqual(2, Value.asInt(m.get("value")));
    h.w.sharedResult(str(m.get("requestId")), null);
    try t.expectJson(h.arena, "{}", try answered(try set.wait()));
    try expectEqual(2, Value.asInt((try h.call("shared-get", "{\"key\":\"k\"}")).get("value")));
    try expectEqualStrings(imports.not_relayed, str((try h.call("hub", "{}")).get("user")));
    // A part is told of what it set itself too, once the Gasho server gives it to every part.
    const told = try h.told(try h.entry(.{ .shared = "{\"k\":2}" }));
    try expectEqual(1, told.len);
    try t.expectJson(h.arena, "{\"what\":\"shared\",\"key\":\"k\"}", told[0]);
}
