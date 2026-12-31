// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/src/wasm_plugins/tests.rs, the rest: what is declared anew, the calls that wait while a part is made ready,
//! a new version beside the one before, hub.call, the commands when gasho-daemon ends, and plugin API 2.1. The names
//! are the Rust tests'.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const proc = @import("../../base/proc.zig");
const cache = @import("../wasm/cache.zig");
const runtime = @import("../wasm/runtime.zig");
const why_mod = @import("../wasm/why.zig");
const screens = @import("../wasm/screens.zig");
const wp = @import("wasm_plugins.zig");
const imports = @import("imports.zig");
const commands_mod = @import("commands.zig");
const attachments_mod = @import("attachments.zig");
const files = @import("files.zig");
const t = @import("wasm_tests_harness.zig");

const H = t.H;
const testing = t.testing;
const io = t.io;
const gpa = t.gpa;
const str = t.str;
const Value = t.Value;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

const given_too_much = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
const no_answer = "working server から応答がありません。";

fn open() !*H {
    return (try H.open(.now)) orelse error.SkipZigTest;
}

fn held() !*H {
    return (try H.held(.now)) orelse error.SkipZigTest;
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

fn expectFailed(r: wp.WasmPlugins.Requested, why: []const u8) !void {
    switch (r) {
        .ok => return error.ExpectedFailure,
        .fail => |f| try expectEqualStrings(why, f.@"error"),
    }
}

fn params(h: *H, x: anytype) ![]const u8 {
    return t.text_of(h.arena, try json.from(h.arena, x));
}

/// Starts `was` and, while it is starting, gives `new` in its place; then lets it run.
fn changeWhileStarting(h: *H, was: H.Declared, new: H.Declared) !void {
    try h.one(was);
    // Its component is asked for once the entry it starts with has been taken.
    try h.untilFetched(1);
    try h.one(new);
    h.gate.set(io);
    try h.running(was.id);
}

fn expectTold(h: *H, d: H.Declared, want: []const []const u8) !void {
    const told = try h.told(try h.entry(d));
    try expectEqual(want.len, told.len);
    for (want, told) |w, got| try t.expectJson(h.arena, w, got);
}

const told_settings = "{\"what\":\"settings\",\"key\":null}";
const told_k = "{\"what\":\"shared\",\"key\":\"k\"}";

test "settings_changed_while_a_part_starts_reach_it" {
    const h = try held();
    defer h.deinit();
    try changeWhileStarting(h, .{ .settings = "{\"mode\":\"a\"}" }, .{ .settings = "{\"mode\":\"b\"}" });
    try t.expectJson(h.arena, "{\"mode\":\"b\"}", (try h.call("info", "{}")).get("settings"));
    try expectTold(h, .{ .settings = "{\"mode\":\"b\"}" }, &.{told_settings});
}

test "shared_values_changed_while_a_part_starts_reach_it" {
    const h = try held();
    defer h.deinit();
    const now: H.Declared = .{ .shared = "{\"kept\":1,\"changed\":2,\"added\":3}" };
    try changeWhileStarting(h, .{ .shared = "{\"kept\":1,\"changed\":1,\"removed\":1}" }, now);
    for ([_][2][]const u8{ .{ "kept", "1" }, .{ "changed", "2" }, .{ "added", "3" }, .{ "removed", "null" } }) |x| {
        const r = try h.call("shared-get", try params(h, .{ .key = x[0] }));
        try t.expectJson(h.arena, x[1], r.get("value"));
    }
    const got = try h.told(try h.entry(now));
    var told: std.ArrayList([]const u8) = .empty;
    for (got) |x| try told.append(h.arena, try std.fmt.allocPrint(h.arena, "{s} {s}", .{ str(x.get("what")), str(x.get("key")) }));
    std.mem.sort([]const u8, told.items, {}, struct {
        fn less(_: void, a: []const u8, b: []const u8) bool {
            return std.mem.lessThan(u8, a, b);
        }
    }.less);
    try expectEqual(3, told.items.len);
    for ([_][]const u8{ "shared added", "shared changed", "shared removed" }, told.items) |w, g| try expectEqualStrings(w, g);
}

test "a_part_is_told_nothing_when_nothing_changed_while_it_started" {
    const h = try held();
    defer h.deinit();
    const d: H.Declared = .{ .settings = "{\"mode\":\"a\"}", .shared = "{\"k\":1}" };
    try changeWhileStarting(h, d, d);
    try expectTold(h, d, &.{});
}

test "what_is_declared_anew_with_the_same_component_is_what_runs" {
    const h = try open();
    defer h.deinit();
    try h.start(.{ .commands = &.{"echo"}, .session_stop = false });
    try expectEqualStrings(imports.no_process, try h.run("echo", &.{"a"}));

    try h.start(.{ .permissions = &.{"process"}, .commands = &.{"echo"}, .session_stop = false });
    try expectEqualStrings("a\n", try h.run("echo", &.{"a"}));
    try t.expectStarts(try h.run("printf", &.{"a"}), imports.not_a_command);

    try h.start(.{ .permissions = &.{"process"}, .commands = &.{ "echo", "printf" }, .session_stop = false });
    try expectEqualStrings("a", try h.run("printf", &.{"a"}));
    try testing.expect(!h.w.hearsSessionStop());

    try h.start(.{ .permissions = &.{"process"}, .commands = &.{ "echo", "printf" }, .session_stop = true });
    try testing.expect(h.w.hearsSessionStop());
}

test "what_is_declared_anew_while_a_part_starts_is_what_runs" {
    const h = try held();
    defer h.deinit();
    try changeWhileStarting(h, .{ .permissions = &.{"process"}, .commands = &.{"printf"} }, .{ .permissions = &.{"process"}, .commands = &.{"echo"} });
    try expectEqualStrings("a\n", try h.run("echo", &.{"a"}));
    try t.expectStarts(try h.run("printf", &.{"a"}), imports.not_a_command);
}

test "a_part_that_failed_is_started_again_when_it_is_declared_anew" {
    const h = try H.openWith("not the component");
    defer h.deinit();
    const other = cache.sha256Hex("another");
    try h.one(.{ .sha = &other });
    try h.untilState("probe", .failed);
    try h.one(.{ .sha = &other });
    try expectEqual(.failed, h.state("probe").state);
    try expectEqual(1, h.fetched.load(.seq_cst));
    try h.one(.{ .sha = &other, .commands = &.{"echo"} });
    try h.untilFetched(2);
}

test "settings_and_shared_values_alone_are_told_to_the_part_that_runs" {
    const h = try open();
    defer h.deinit();
    var d: H.Declared = .{ .permissions = &.{"process"}, .commands = &.{"echo"} };
    try h.start(d);
    d.settings = "{\"mode\":\"b\"}";
    d.shared = "{\"k\":1}";
    try h.one(d);
    try expectEqual(.running, h.state("probe").state);
    try t.expectJson(h.arena, "{\"mode\":\"b\"}", (try h.call("info", "{}")).get("settings"));
    try expectTold(h, d, &.{ told_settings, told_k });
}

test "a_replaced_version_that_fails_late_leaves_the_new_one_running" {
    const h = try held();
    defer h.deinit();
    const old = cache.sha256Hex("old");
    try h.one(.{ .sha = &old });
    try h.untilFetched(1);
    try h.one(.{});
    try h.untilFetched(2);
    h.other_gate.set(io);
    // Time for its start to end: it says nothing of the new one.
    try t.sleep(1000);
    try h.expectState("probe", .stopped, null);
    h.gate.set(io);
    try h.running("probe");
    try expectEqualStrings(h.sha, try h.version());
}

// ---- while a component is made ready ----

test "a_call_waits_until_the_part_is_ready_for_as_long_as_it_may_take" {
    const h = try held();
    defer h.deinit();
    try h.one(.{});
    const file = try h.path("data/probe/late");
    try expectFailed(try h.request(.{ .method = "write", .params = try params(h, .{ .path = file, .text = "x" }), .ms = 50, .write = true }), no_answer);
    const call = try h.calling(.{ .method = "echo", .params = "{\"a\":1}" });
    try h.untilWaiting(1);
    try testing.expect(!call.finished());
    h.gate.set(io);
    try t.expectJson(h.arena, "{\"a\":1}", (try answered(try call.wait())).get("params"));
    try testing.expect(!h.exists(file));
}

test "the_calls_that_wait_say_why_the_part_could_not_be_made_ready" {
    const h = try H.heldWith("not the component");
    defer h.deinit();
    const other = cache.sha256Hex("another");
    try h.one(.{ .sha = &other });
    const calls = [_]*t.Bg(wp.WasmPlugins.Requested){ try h.calling(.{ .method = "echo" }), try h.calling(.{ .method = "info" }) };
    try h.untilWaiting(2);
    h.other_gate.set(io);
    for (calls) |c| try expectFailed(try c.wait(), cache.sha256_mismatch);
}

test "a_component_that_waits_to_be_compiled_is_not_once_its_plugin_is_removed" {
    const h = try open();
    defer h.deinit();
    try h.w.turns.acquire(gpa, io, 0);
    var holding = true;
    defer if (holding) h.w.turns.release(io);
    // Not compiled by another test before.
    try Io.Dir.cwd().deleteTree(io, try h.path("cache"));
    try h.one(.{});
    try t.until(h, struct {
        fn done(x: *H) bool {
            return x.w.turns.waitingCount(io) == 1;
        }
    }.done);
    try expectEqual(.stopped, h.state("probe").state);
    try h.update(&.{});
    h.w.turns.release(io);
    holding = false;
    try h.w.turns.acquire(gpa, io, 0);
    h.w.turns.release(io);
    const c: cache.Cache = .{ .dir = try h.path("cache") };
    const rt = h.w.rt orelse return error.NoRuntime;
    try testing.expect(!try c.hasCompiled(h.arena, io, rt, h.sha));
    try h.start(.{});
    try testing.expect(try c.hasCompiled(h.arena, io, rt, h.sha));
}

test "renders_events_and_contributions_wait_until_the_part_is_ready_in_their_order" {
    const h = try held();
    defer h.deinit();
    // Compiled before: that is not in the time they have.
    {
        var said: []const u8 = "";
        const rt = try runtime.Runtime.create(gpa, io, &said);
        h.w.rt = rt;
        const c: cache.Cache = .{ .dir = try h.path("cache") };
        try fs.makeDirs(io, c.dir, 0o700);
        const loaded = try c.compileAndKeep(h.arena, io, rt, h.sha, h.bytes, &said);
        rt.freeComponent(loaded.component);
    }
    try h.one(.{});
    const drawing = try h.drawing("v1", h.view("ok"));
    try h.untilWaiting(1);
    const other = try h.drawing("v2", h.view("ok"));
    try h.untilWaiting(2);
    const pressing = try h.event("v1", "toast");
    try h.untilWaiting(3);
    const Listing = struct {
        arena: std.heap.ArenaAllocator,
        result: Io.Cancelable!wp.Drawn = error.Canceled,

        fn run(l: *@This(), x: *H) void {
            l.result = x.w.contributions(l.arena.allocator(), "probe", "worktree-tabs", null, null, H.app("web", 2));
        }
    };
    var listed: Listing = .{ .arena = .init(gpa) };
    defer listed.arena.deinit();
    var listing = try io.concurrent(Listing.run, .{ &listed, h });
    defer listing.await(io);
    try h.untilWaiting(4);
    h.w.close("probe", "v1");
    // The close of a view the part does not have yet does not wait.
    try expectEqual(4, h.waiting("probe"));
    h.gate.set(io);
    switch (try drawing.wait()) {
        .ok => return error.ExpectedFailure,
        .fail => |f| try expectEqualStrings(screens.view_closed, f),
    }
    const drawn = switch (try other.wait()) {
        .ok => |x| x,
        .fail => return error.NotDrawn,
    };
    const second = Value.asArray(drawn.tree.get("nodes")).?[1];
    try expectEqualStrings("instance v2", str(second.get("part").?.get("val").?.get("text")));
    try h.expectEventFail(try pressing.wait(), wp.no_view);
    listing.await(io);
    const tabs = switch (try listed.result) {
        .ok => |x| x,
        .fail => return error.NotListed,
    };
    try expectEqualStrings("pr", str(Value.asArray(tabs.tree.get("nodes")).?[0].get("part").?.get("val").?.get("view")));
    h.w.close("probe", "v2");
    try h.answers("dropped", "[\"v2\"]");
}

fn waitFile(h: *H, file: []const u8, then: ?[]const u8) !*t.Bg(wp.WasmPlugins.Requested) {
    const p = if (then) |run_params|
        try std.fmt.allocPrint(h.arena, "{{\"path\":{s},\"then\":{{\"method\":\"run\",\"params\":{s}}}}}", .{ try t.quoted(h.arena, file), run_params })
    else
        try params(h, .{ .path = file });
    return h.calling(.{ .method = "wait-file", .params = p });
}

test "the_version_before_answers_until_the_new_one_is_ready_and_ends_the_calls_it_took" {
    const h = try held();
    defer h.deinit();
    h.gate.set(io);
    try h.start(.{});
    const go = try h.path("data/probe/go");
    const stopped = try h.path("data/probe/stopped");
    const taken = try waitFile(h, go, null);
    try h.answers("waiting-calls", "1");

    try h.one(.{ .sha = h.next });
    try h.untilFetched(2);
    try expectEqualStrings(h.sha, try h.version());
    const st = h.state("probe");
    try expectEqual(.running, st.state);
    try expectEqualStrings(h.sha, st.sha.?);
    try testing.expect(!h.exists(stopped));

    h.other_gate.set(io);
    try h.running("probe");
    try expectEqualStrings(h.next, try h.version());
    for (0..1200) |_| {
        if (h.exists(stopped)) break;
        try t.sleep(50);
    }
    try testing.expect(h.exists(stopped));
    try expectEqualStrings(h.next, try h.version());
    try testing.expect(!taken.finished());
    try h.writeFile(go, "");
    try t.expectJson(h.arena, try params(h, .{ .version = h.sha, .stopped = true }), try answered(try taken.wait()));
}

test "the_rules_and_the_limits_hold_for_the_calls_that_waited_and_for_those_a_replaced_part_goes_on_with" {
    const h = try held();
    defer h.deinit();
    const large = try h.arena.alloc(u8, 5 << 20);
    @memset(large, 'x');
    const refused = [_][2][]const u8{
        .{ "{\"command\":\"sh\",\"args\":[]}", imports.not_a_command },
        .{ "{\"command\":\"claude\",\"args\":[],\"cwd\":\"/\"}", imports.bad_cwd },
        .{ "{\"command\":\"claude\",\"args\":[],\"env\":{\"LD_PRELOAD\":\"x\"}}", "コマンドに渡せる環境変数は、" },
        .{ try params(h, .{ .command = "claude", .args = [_][]const u8{}, .stdin = large }), given_too_much },
    };
    const Said = struct {
        fn check(x: *H, call: *t.Bg(wp.WasmPlugins.Requested), why: []const u8) !void {
            _ = x;
            const r = try answered(try call.wait());
            try t.expectStarts(str(r.get("error")), why);
        }
    };
    try h.one(.{ .permissions = &.{"process"}, .commands = &.{"claude"} });
    var waited: [refused.len]*t.Bg(wp.WasmPlugins.Requested) = undefined;
    for (refused, &waited) |x, *c| c.* = try h.calling(.{ .method = "run", .params = x[0] });
    try h.untilWaiting(refused.len);
    h.gate.set(io);
    for (refused, waited) |x, c| try Said.check(h, c, x[1]);

    try h.running("probe");
    const go = try h.path("data/probe/go");
    var taken: [refused.len]*t.Bg(wp.WasmPlugins.Requested) = undefined;
    for (refused, &taken) |x, *c| c.* = try waitFile(h, go, x[0]);
    const runs = try waitFile(h, go, "{\"command\":\"claude\",\"args\":[\"-p\"],\"stdin\":\"q\"}");
    try h.answers("waiting-calls", "5");
    // The new version may run sh, and not claude: what the one before may run is its own.
    h.other_gate.set(io);
    try h.start(.{ .sha = h.next, .permissions = &.{"process"}, .commands = &.{"sh"} });
    try expectEqualStrings(h.next, try h.version());
    try h.writeFile(go, "");
    for (refused, taken) |x, c| try Said.check(h, c, x[1]);
    const ran = try answered(try runs.wait());
    try t.expectContains(str(ran.get("stdout")), "args=-p stdin=q");
}

test "the_views_of_a_part_replaced_by_the_same_component_are_asked_to_be_drawn_again" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    _ = try h.drawn("v1", h.view("ok"));
    try h.start(.{ .permissions = &.{"process"}, .commands = &.{"echo"} });
    const wants = try t.parse(h.arena, "{\"type\":\"plugin.view.invalidate\",\"plugin\":\"probe\",\"instance\":\"v1\"}");
    while (try h.recv(30_000)) |m| {
        if (m.eql(wants)) break;
    } else return error.NotAsked;
    _ = try h.drawn("v1", h.view("ok"));
}

test "turned_off_or_removed_the_calls_that_wait_fail_and_nothing_is_made_ready_any_more" {
    {
        const h = try held();
        defer h.deinit();
        const off: H.Declared = .{ .run = false };
        for (0..2) |i| {
            try h.one(.{});
            const call = try h.calling(.{ .method = "echo" });
            try h.untilWaiting(1);
            try h.untilFetched(@intCast(i + 1));
            if (i == 0) try h.one(off) else try h.update(&.{});
            try expectFailed(try call.wait(), wp.not_running);
            try t.sleep(300);
            try h.expectState("probe", .off, null);
        }

        h.gate.set(io);
        try h.start(.{});
        const go = try h.path("data/probe/go");
        const taken = try waitFile(h, go, null);
        try h.answers("waiting-calls", "1");
        try h.one(off);
        try h.expectFail(.{ .method = "echo" }, wp.not_running);
        try h.writeFile(go, "");
        try expectEqualStrings(h.sha, str((try answered(try taken.wait())).get("version")));
    }
    const h = try H.heldWith("not got");
    defer h.deinit();
    try h.one(.{});
    const call = try h.calling(.{ .method = "echo" });
    try h.untilWaiting(1);
    h.w.stopAll();
    try expectFailed(try call.wait(), wp.not_running);
}

test "a_new_version_that_fails_leaves_the_one_before_answering_and_the_status_says_why" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    const other = cache.sha256Hex("another");
    try h.one(.{ .sha = &other });
    try h.untilState("probe", .failed);
    const st = h.state("probe");
    try expectEqualStrings(cache.sha256_mismatch, st.@"error".?);
    try expectEqualStrings(h.sha, st.sha.?);
    try expectEqualStrings(h.sha, try h.version());
    try testing.expect(!h.exists(try h.path("data/probe/stopped")));
    // Given back the version that runs, nothing has failed.
    try h.one(.{});
    try h.expectState("probe", .running, null);
}

test "the_version_before_is_told_of_settings_and_shared_values_while_a_new_one_does_not_run" {
    const h = try held();
    defer h.deinit();
    h.gate.set(io);
    try h.start(.{});
    const Has = struct {
        fn has(x: *H, mode: []const u8, k: i64) !void {
            const info = try x.call("info", "{}");
            try expectEqualStrings(x.sha, str(info.get("version")));
            try expectEqualStrings(mode, str(info.get("settings").?.get("mode")));
            const shared = try x.call("shared-get", "{\"key\":\"k\"}");
            try expectEqual(k, Value.asInt(shared.get("value")).?);
        }
    };
    const other = cache.sha256Hex("another");
    var d: H.Declared = .{ .sha = &other };
    try h.one(d);
    try h.untilFetched(2);
    d.settings = "{\"mode\":\"made ready\"}";
    d.shared = "{\"k\":1}";
    try h.one(d);
    try Has.has(h, "made ready", 1);

    h.other_gate.set(io);
    try h.untilState("probe", .failed);
    d.settings = "{\"mode\":\"failed\"}";
    d.shared = "{\"k\":2}";
    try h.one(d);
    try expectEqual(.failed, h.state("probe").state);
    try Has.has(h, "failed", 2);

    d.sha = null;
    try h.one(d);
    try h.expectState("probe", .running, null);
    try Has.has(h, "failed", 2);
    try expectTold(h, d, &.{ told_settings, told_k, told_settings, told_k });
}

// ---- hub.call ----

test "hub_call_goes_through_the_gasho_server_to_the_hub_part" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    try expectEqualStrings(imports.not_relayed, str((try h.call("hub", "{}")).get("user")));

    h.w.relaysHubCalls(true);
    var call = try h.calling(.{ .method = "hub", .ms = 15_000 });
    var m = try h.recvOf("plugin.hub.call");
    try expectEqualStrings("probe", str(m.get("plugin")));
    try expectEqualStrings("x", str(m.get("method")));
    try t.expectJson(h.arena, "{}", m.get("params"));
    h.w.hubResult(str(m.get("requestId")), try t.parse(h.arena, "{\"from\":\"hub\"}"), null);
    var r = try answered(try call.wait());
    try expectEqualStrings("{\"from\":\"hub\"}", str(r.get("result")));

    // An error of the Gasho server (or of the hub part) is the part's user error.
    call = try h.calling(.{ .method = "hub" });
    m = try h.recvOf("plugin.hub.call");
    h.w.hubResult(str(m.get("requestId")), null, "hub の part が動いていません。");
    r = try answered(try call.wait());
    try expectEqualStrings("hub の part が動いていません。", str(r.get("user")));

    h.w.relaysHubCalls(false);
    try expectEqualStrings(imports.not_relayed, str((try h.call("hub", "{}")).get("user")));
}

/// gasho-plugin-host, started as gasho-hub starts it (its socket at fd 3), and spoken to in lines of JSON.
const PluginHost = struct {
    pid: std.c.pid_t,
    fd: c_int,
    buf: std.ArrayList(u8) = .empty,
    arena: Allocator,

    fn start(arena: Allocator, cache_dir: []const u8) !PluginHost {
        const bin = util.getenv("GASHO_TEST_PLUGIN_HOST") orelse @import("test_paths").plugin_host;
        var fds: [2]c_int = undefined;
        if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM, 0, &fds) != 0) return error.Failed;
        for (fds) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        const exe = try arena.dupeSentinel(u8, bin, 0);
        const argv = [_:null]?[*:0]const u8{ exe, "--cache-dir", try arena.dupeSentinel(u8, cache_dir, 0) };
        const null_fd = std.c.open("/dev/null", .{ .ACCMODE = .RDWR });
        const pid = std.c.fork();
        if (pid < 0) return error.Failed;
        if (pid == 0) {
            _ = std.c.dup2(null_fd, 0);
            _ = std.c.dup2(null_fd, 1);
            if (fds[1] == 3) {
                _ = std.c.fcntl(3, std.c.F.SETFD, @as(c_int, 0));
            } else _ = std.c.dup2(fds[1], 3);
            _ = std.c.execve(exe, &argv, @ptrCast(std.c.environ));
            std.c._exit(127);
        }
        _ = std.c.close(fds[1]);
        _ = std.c.close(null_fd);
        var host: PluginHost = .{ .pid = pid, .fd = fds[0], .arena = arena };
        errdefer host.deinit();
        _ = try host.until("hello", null, 10_000);
        return host;
    }

    fn deinit(p: *PluginHost) void {
        _ = std.c.close(p.fd);
        _ = std.c.kill(p.pid, .KILL);
        var status: c_int = 0;
        _ = std.c.waitpid(p.pid, &status, 0);
    }

    fn send(p: *PluginHost, x: anytype) !void {
        const line = try std.fmt.allocPrint(p.arena, "{s}\n", .{try t.text_of(p.arena, try json.from(p.arena, x))});
        var rest: []const u8 = line;
        while (rest.len > 0) {
            const n = std.c.write(p.fd, rest.ptr, rest.len);
            if (n <= 0) return error.Failed;
            rest = rest[@intCast(n)..];
        }
    }

    /// The first message of type `kind` (and, for plugin.status, with "probe" running) within `ms`.
    fn until(p: *PluginHost, kind: []const u8, request_id: ?[]const u8, ms: i64) !Value {
        const from = t.now();
        while (true) {
            while (std.mem.findScalar(u8, p.buf.items, '\n')) |end| {
                const m = try t.parse(p.arena, try p.arena.dupe(u8, p.buf.items[0..end]));
                p.buf.replaceRangeAssumeCapacity(0, end + 1, &.{});
                if (!std.mem.eql(u8, str(m.get("type")), kind)) continue;
                if (request_id) |id| if (!std.mem.eql(u8, str(m.get("requestId")), id)) continue;
                if (std.mem.eql(u8, kind, "plugin.status")) {
                    const all = Value.asArray(m.get("plugins")) orelse continue;
                    for (all) |s| {
                        if (std.mem.eql(u8, str(s.get("id")), "probe") and std.mem.eql(u8, str(s.get("state")), "running")) return m;
                    }
                    continue;
                }
                return m;
            }
            const left = ms - t.elapsedMs(from);
            if (left <= 0) return error.TimedOut;
            var fds = [_]std.c.pollfd{.{ .fd = p.fd, .events = std.c.POLL.IN, .revents = 0 }};
            if (std.c.poll(&fds, 1, @intCast(left)) <= 0) return error.TimedOut;
            var chunk: [4096]u8 = undefined;
            const n = std.c.read(p.fd, &chunk, chunk.len);
            if (n <= 0) return error.Closed;
            try p.buf.appendSlice(p.arena, chunk[0..@intCast(n)]);
        }
    }
};

test "hub_call_reaches_the_hub_part_that_gasho_plugin_host_runs" {
    var probe_arena: std.heap.ArenaAllocator = .init(gpa);
    defer probe_arena.deinit();
    const hub_bytes = (try t.built(probe_arena.allocator(), "GASHO_HUB_PROBE")) orelse return error.SkipZigTest;
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    h.w.relaysHubCalls(true);

    var hub = try PluginHost.start(h.arena, try h.path("hub-cache"));
    defer hub.deinit();
    const file = try h.path("hub.wasm");
    try h.writeFile(file, hub_bytes);
    try hub.send(.{
        .type = "daemons",
        .machines = [_]struct { id: []const u8, name: []const u8, online: bool, plugins: struct {} }{.{ .id = "m1", .name = "test", .online = true, .plugins = .{} }},
        .sessions = [_]u8{},
        .worktrees = [_]u8{},
    });
    const sha = cache.sha256Hex(hub_bytes);
    try hub.send(.{
        .type = "plugin.start",
        .plugin = "probe",
        .version = "1.0.0",
        .api = "2.0",
        .sha256 = @as([]const u8, &sha),
        .path = file,
        .dataDir = try h.path("hub-data/probe"),
        .settings = try t.parse(h.arena, "{}"),
        .shared = try t.parse(h.arena, "{}"),
    });
    _ = try hub.until("plugin.status", null, 240_000);

    const call = try h.calling(.{ .method = "hub", .params = "{\"method\":\"echo\",\"params\":{\"from\":\"daemon\"}}", .ms = 60_000 });
    // What gasho-hub does with it.
    const m = try h.recvOf("plugin.hub.call");
    try expectEqualStrings("probe", str(m.get("plugin")));
    try hub.send(.{
        .type = "plugin.request",
        .requestId = "h1",
        .plugin = "probe",
        .method = str(m.get("method")),
        .params = m.get("params"),
        .timeoutMs = 30_000,
        .caller = "daemon",
        .machine = "m1",
    });
    const r = try hub.until("plugin.response", "h1", 60_000);
    h.w.hubResult(str(m.get("requestId")), r.get("result"), Value.asString(r.get("error")));
    const got = try answered(try call.wait());
    const echo = try t.parse(h.arena, str(got.get("result")));
    try t.expectJson(h.arena, "{\"from\":\"daemon\"}", echo.get("params"));
    try expectEqualStrings("daemon", str(echo.get("caller")));
    try expectEqualStrings("m1", str(echo.get("machine")));
}

test "a_call_from_the_hub_part_has_the_caller_hub" {
    const h = try open();
    defer h.deinit();
    try h.start(.{});
    const r = try answered(try h.request(.{ .method = "echo", .caller = "hub" }));
    try expectEqualStrings("hub", str(r.get("caller")));
}

// ---- the commands of the parts when gasho-daemon ends ----

/// Whether the process `pid` is there.
fn alive(pid: std.c.pid_t) bool {
    return std.c.kill(pid, @fromBackingInt(@intCast(0))) == 0;
}

/// Far less than a command is given after SIGTERM: what is still there after this was left behind.
fn goneAtOnce(pid: std.c.pid_t) !void {
    for (0..20) |_| {
        if (!alive(pid)) return;
        try t.sleep(50);
    }
    return error.StillThere;
}

/// A harness whose "probe" may run sh, once it runs.
fn withSh() !*H {
    const h = try open();
    errdefer h.deinit();
    try h.start(.{ .permissions = &.{"process"}, .commands = &.{"sh"} });
    return h;
}

/// Runs `script` with sh by `method` ("run" or "spawn"), answered in a task of its own.
fn sh(h: *H, method: []const u8, script: []const u8) !*t.Bg(wp.WasmPlugins.Requested) {
    return h.calling(.{ .method = method, .params = try params(h, .{ .command = "sh", .args = [_][]const u8{ "-c", script }, .stdin = "" }) });
}

/// The pid a script wrote to `name`, in the data-dir, once it is there.
fn pidOf(h: *H, name: []const u8) !std.c.pid_t {
    const file = try std.fmt.allocPrint(h.arena, "{s}/data/probe/{s}", .{ h.root, name });
    for (0..1200) |_| {
        const text = h.read(file);
        if (std.mem.endsWith(u8, text, "\n")) {
            return std.fmt.parseInt(std.c.pid_t, text[0 .. text.len - 1], 10);
        }
        try t.sleep(50);
    }
    return error.NoPid;
}

/// Goes on for a minute, whatever it is told but SIGKILL.
const stubborn = "trap '' TERM; i=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";

test "a_command_that_ignores_sigterm_does_not_outlive_gasho_daemon" {
    const h = try withSh();
    defer h.deinit();
    _ = try sh(h, "spawn", "trap '' TERM; echo $$ > spawned; " ++ stubborn);
    _ = try sh(h, "run", "trap '' TERM; (" ++ stubborn ++ ") & echo $! > child; echo $$ > ran; " ++ stubborn);
    const pids = [_]std.c.pid_t{ try pidOf(h, "spawned"), try pidOf(h, "ran"), try pidOf(h, "child") };
    const started = t.now();
    h.w.stopAll();
    for (pids) |pid| try goneAtOnce(pid);
    // A few seconds, so that an update's new version starts soon.
    try testing.expect(t.elapsedMs(started) < 10_000);
}

test "a_child_that_ignores_sigterm_does_not_outlive_gasho_daemon_when_its_command_was_stopped" {
    const h = try withSh();
    defer h.deinit();
    // The child holds none of the command's output open.
    const script = "(trap '' TERM; echo > ready; " ++ stubborn ++ ") </dev/null >/dev/null 2>&1 & until [ -e ready ]; do sleep 0.05; done; echo $! > child; echo $$ > command; wait";
    // Its time is up.
    const r = try h.call("run", try params(h, .{ .command = "sh", .args = [_][]const u8{ "-c", script }, .timeoutMs = 3000 }));
    try expectEqual(true, Value.asBool(r.get("killed")));
    const command = try pidOf(h, "command");
    const child = try pidOf(h, "child");
    for (0..200) |_| {
        if (!alive(command)) break;
        try t.sleep(50);
    }
    try testing.expect(!alive(command));
    try testing.expect(alive(child));
    h.w.stopAll();
    try goneAtOnce(child);
}

test "with_no_command_running_gasho_daemon_ends_without_a_wait" {
    const h = try withSh();
    defer h.deinit();
    const call = try sh(h, "run", "sleep 60 </dev/null >/dev/null 2>&1 & echo $! > left");
    _ = try answered(try call.wait());
    const left = try pidOf(h, "left");
    const started = t.now();
    h.w.stopAll();
    const took = t.elapsedMs(started);
    const stayed = alive(left);
    _ = std.c.kill(left, .KILL);
    try testing.expect(stayed);
    // Less than a command is given after SIGTERM.
    try testing.expect(took < 3000);
}

test "no_command_starts_once_gasho_daemon_ends" {
    const h = try H.openWith("no component");
    defer h.deinit();
    h.w.stopAll();
    try testing.expectError(error.Stopped, h.w.commands.spawn(h.arena, .{ .argv = &.{"true"} }));
}

// ---- plugin API 2.1 ----

/// `error` of what the probe's method says.
fn errorOf(r: Value) []const u8 {
    // Of an exec-error, or of a plugin-error for the person.
    return str(r.get("error") orelse r.get("user"));
}

test "components_for_2_0_to_2_3_run_and_one_for_2_4_is_not_taken" {
    {
        const h = try H.openWith("x");
        defer h.deinit();
        for ([_][]const u8{ "2.0", "2.1", "2.2", "2.3" }) |api| {
            try testing.expect(wp.runsComponent(try h.entry(.{ .id = "p", .api = api, .sha = "00" })));
        }
        try testing.expect(!wp.runsComponent(try h.entry(.{ .id = "p", .api = "2.4", .sha = "00" })));
    }
    const built = [_]struct { api: []const u8, which: t.Which, revision: u32 }{
        .{ .api = "2.0", .which = .v2_0, .revision = 1 },
        .{ .api = "2.1", .which = .v2_1, .revision = 1 },
        .{ .api = "2.2", .which = .now, .revision = 2 },
        .{ .api = "2.3", .which = .now, .revision = 2 },
    };
    for (built) |b| {
        const h = (try H.open(b.which)) orelse return error.SkipZigTest;
        defer h.deinit();
        try h.start(.{ .api = b.api });
        try t.expectJson(h.arena, "{\"a\":1}", (try h.call("echo", "{\"a\":1}")).get("params"));
        try expectEqualStrings("2.3", str((try h.call("info", "{}")).get("api")));
        try expectEqual(b.revision, (try h.drawn("v", h.view("ok"))).revision);
        const list = switch (try h.w.contributions(h.arena, "probe", "none", null, null, H.app("web", 2))) {
            .ok => |x| x,
            .fail => return error.NotListed,
        };
        try expectEqual(b.revision, list.revision);
        try t.expectJson(h.arena, "[]", list.tree.get("nodes"));
    }
}

test "gh_needs_its_permissions_from_2_1_on" {
    const read = "{\"args\":[\"issue\",\"list\",\"--repo\",\"o/r\"],\"repo\":\"o/r\"}";
    const write = "{\"args\":[\"issue\",\"pin\",\"1\",\"--repo\",\"o/r\"],\"repo\":\"o/r\"}";
    const url = "{\"url\":\"https://github.com/user-attachments/assets/6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e\"}";
    {
        const h = try open();
        defer h.deinit();
        try h.update(&.{
            try h.entry(.{ .id = "none", .api = "2.1" }),
            try h.entry(.{ .id = "reads", .api = "2.1", .permissions = &.{"github.read"} }),
            try h.entry(.{ .id = "writes", .api = "2.1", .permissions = &.{"github.write"} }),
        });
        for ([_][]const u8{ "none", "reads", "writes" }) |id| try h.running(id);
        const no_read = "このプラグインには、GitHub を読む権限（github.read）がありません。";
        const no_write = "このプラグインには、GitHub を変える権限（github.write）がありません。";
        for ([_][]const u8{ "none", "writes" }) |id| {
            var r = try h.writeCallOf(id, "gh-read", read);
            try expectEqualStrings(no_read, errorOf(r));
            try expectEqual(true, Value.asBool(r.get("forPerson")));
            r = try h.writeCallOf(id, "attachment", url);
            try expectEqualStrings(no_read, errorOf(r));
        }
        for ([_][]const u8{ "none", "reads" }) |id| {
            try expectEqualStrings(no_write, errorOf(try h.writeCallOf(id, "gh-write", write)));
        }
        var r = try h.callOf("reads", "gh-read", read);
        try expectEqualStrings("issue list --repo o/r ", str(r.get("stdout")));
        // Past the permission: a URL that is not one of an attachment is refused, with nobody asked.
        r = try h.callOf("reads", "attachment", "{\"url\":\"https://example.com/a.png\"}");
        try expectEqualStrings(attachments_mod.NOT_AN_ATTACHMENT, errorOf(r));
        r = try h.callOf("writes", "gh-write", write);
        try expectEqualStrings(imports.read_only, errorOf(r));
        r = try h.writeCallOf("writes", "gh-write", write);
        try expectEqualStrings("issue pin 1 --repo o/r ", str(r.get("stdout")));
    }
    const h = (try H.open(.v2_0)) orelse return error.SkipZigTest;
    defer h.deinit();
    try h.start(.{});
    try expectEqualStrings("issue list --repo o/r ", str((try h.writeCall("gh-read", read)).get("stdout")));
    try expectEqualStrings("issue pin 1 --repo o/r ", str((try h.writeCall("gh-write", write)).get("stdout")));
}

test "files_of_a_repository_are_read_only_with_files_read" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{
        try h.entry(.{ .id = "none", .api = "2.1", .permissions = &.{ "github.read", "session.read", "session.ask" } }),
        try h.entry(.{ .id = "reads", .api = "2.1", .permissions = &.{"files.read"} }),
    });
    try h.running("none");
    try h.running("reads");
    const root = try Io.Dir.cwd().realPathFileAlloc(io, h.root, h.arena);
    const At = struct {
        fn of(x: *H, base: []const u8, name: []const u8) ![]const u8 {
            return std.fmt.allocPrint(x.arena, "{s}/{s}", .{ base, name });
        }
    };
    try fs.makeDirs(io, try At.of(h, root, "repo/.git/objects"), 0o700);
    try h.writeFile(try At.of(h, root, "repo/.git/HEAD"), "ref: refs/heads/main\n");
    try h.writeFile(try At.of(h, root, "repo/a.txt"), "中身");
    try h.writeFile(try At.of(h, root, "secret.txt"), "secret");
    const Path = struct {
        fn of(x: *H, base: []const u8, name: []const u8) ![]const u8 {
            return params(x, .{ .path = try At.of(x, base, name) });
        }
    };
    for ([_][]const u8{ "stat", "read-folder", "read-text", "real-path" }) |method| {
        var r = try h.callOf("none", method, try Path.of(h, root, "repo/a.txt"));
        try expectEqualStrings("このプラグインには、リポジトリのファイルを読む権限（files.read）がありません。", errorOf(r));
        r = try h.callOf("reads", method, try Path.of(h, root, "secret.txt"));
        try expectEqualStrings(files.OUTSIDE, errorOf(r));
    }
    var r = try h.callOf("reads", "read-text", try Path.of(h, root, "repo/a.txt"));
    try t.expectJson(h.arena, "{\"text\":\"中身\"}", r);
    r = try h.callOf("reads", "stat", try Path.of(h, root, "repo/a.txt"));
    try expectEqualStrings("file", str(r.get("kind")));
    try expectEqual(6, Value.asInt(r.get("size")));
    r = try h.callOf("reads", "stat", try Path.of(h, root, "none"));
    try testing.expect(r == .null);
    r = try h.callOf("reads", "read-folder", try Path.of(h, root, "repo"));
    try t.expectJson(h.arena, "[[\".git\",\"folder\"],[\"a.txt\",\"file\"]]", r);
    r = try h.callOf("reads", "real-path", try Path.of(h, root, "repo/.git/../a.txt"));
    try t.expectJson(h.arena, try Path.of(h, root, "repo/a.txt"), r);
}

test "messages_are_given_only_with_session_read_and_50_at_most" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{
        try h.entry(.{ .id = "none", .api = "2.1", .permissions = &.{ "session.input", "files.read" } }),
        try h.entry(.{ .id = "reads", .api = "2.1", .permissions = &.{"session.read"} }),
    });
    try h.running("none");
    try h.running("reads");
    var r = try h.callOf("none", "messages", "{\"id\":\"s1\"}");
    try expectEqualStrings("このプラグインには、セッションの会話を読む権限（session.read）がありません。", errorOf(r));
    r = try h.callOf("reads", "messages", "{\"id\":\"s1\",\"max\":2}");
    try t.expectJson(h.arena,
        \\[{"id":"m58","role":"user","text":"発言 58","at":1058},{"id":"m59","role":"assistant","text":"発言 59","at":1059}]
    , r);
    r = try h.callOf("reads", "messages", "{\"id\":\"s1\",\"max\":1000}");
    try expectEqual(50, Value.asArray(r).?.len);
    r = try h.callOf("reads", "messages", "{\"id\":\"gone\"}");
    try expectEqualStrings(wp.no_session, errorOf(r));
}

test "a_copy_is_asked_only_with_session_ask_and_stopped_once_let_go" {
    const h = try open();
    defer h.deinit();
    try h.update(&.{
        try h.entry(.{ .id = "none", .api = "2.1", .permissions = &.{"session.read"} }),
        try h.entry(.{ .id = "asks", .api = "2.1", .permissions = &.{"session.ask"} }),
    });
    try h.running("none");
    try h.running("asks");
    const no_ask = "このプラグインには、セッションの写しに聞く権限（session.ask）がありません。";
    const ask = "{\"id\":\"s1\",\"prompt\":\"何をしている？\",\"model\":\"haiku\",\"timeoutMs\":20000}";
    var r = try h.callOf("none", "ask", ask);
    try expectEqualStrings(no_ask, errorOf(r));
    r = try h.callOf("none", "can-ask", "{\"id\":\"s1\"}");
    try t.expectJson(h.arena, try params(h, .{ .ok = false, .why = no_ask }), r);
    try expectEqual(0, h.host.asked.items.len);

    r = try h.callOf("asks", "can-ask", "{\"id\":\"s1\"}");
    try t.expectJson(h.arena, "{\"ok\":true}", r);
    r = try h.callOf("asks", "can-ask", "{\"id\":\"gone\"}");
    try t.expectJson(h.arena, try params(h, .{ .ok = false, .why = wp.no_session }), r);
    r = try h.callOf("asks", "ask", ask);
    try t.expectJson(h.arena, "{\"answer\":\"答え：何をしている？\"}", r);
    try expectEqual(1, h.host.asked.items.len);
    const asked = h.host.asked.items[0];
    try expectEqualStrings("何をしている？", asked.prompt);
    try expectEqualStrings("haiku", asked.options.model.?);
    try testing.expect(asked.options.effort == null);
    try expectEqual(20_000, asked.options.timeout_ms);
    try expectEqual(0, h.host.stopped.load(.seq_cst));
    r = try h.callOf("asks", "ask-drop", "{\"id\":\"s1\",\"prompt\":\"待つ\"}");
    try t.expectJson(h.arena, "{}", r);
    try t.until(h, struct {
        fn done(x: *H) bool {
            return x.host.stopped.load(.seq_cst) == 1;
        }
    }.done);
}
