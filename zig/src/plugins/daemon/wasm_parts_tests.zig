// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/src/daemon/wasm_parts/tests.rs: the views' messages of the Gasho server, answered with the tests' component by
//! a whole Daemon (the rest of it is in wasm_tests_screens.zig). The names are the Rust tests'.

const std = @import("std");
const json = @import("../../base/json.zig");
const state = @import("../../session/state.zig");
const daemon_test = @import("../../session/daemon_test.zig");
const repo_area = @import("../../repo/area.zig");
const plugins_area = @import("../area.zig");
const cache = @import("../wasm/cache.zig");
const screens = @import("../wasm/screens.zig");
const views = @import("../wasm/views.zig");
const wp = @import("wasm_plugins.zig");
const t = @import("wasm_tests_harness.zig");

const testing = t.testing;
const io = t.io;
const gpa = t.gpa;
const str = t.str;
const Value = t.Value;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

/// A gasho-daemon with the session s1, that runs the tests' component as "probe".
const Fixture = struct {
    d: daemon_test.Test,
    /// The answers that came while another one was waited for.
    kept: std.ArrayList(Value) = .empty,
    asked: usize = 0,

    fn init(f: *Fixture) !void {
        var probe_arena: std.heap.ArenaAllocator = .init(gpa);
        defer probe_arena.deinit();
        const bytes = (try t.built(probe_arena.allocator(), "GASHO_WASM_PROBE")) orelse return error.SkipZigTest;
        f.* = .{ .d = undefined };
        try f.d.init(.{});
        errdefer f.d.deinit();
        const d = f.d.d;
        const a = f.d.alloc();
        d.cfg.run_plugins = true;
        try repo_area.init(d);
        try plugins_area.init(d);
        try f.d.trackInfo(state.newSession(.{ .session_id = "s1", .cwd = f.d.dir }));
        const sha = cache.sha256Hex(bytes);
        const components: cache.Cache = .{ .dir = try std.fmt.allocPrint(a, "{s}/_components", .{d.cfg.plugin_cache_dir}) };
        t.copyCompiled(t.compiled_dir, components.dir);
        try @import("../../base/fs.zig").makeDirs(io, components.dir, 0o700);
        // As if it was got before.
        var why: []const u8 = "";
        try components.keep(a, io, &sha, bytes, &why);
        try f.d.fromHub(.{ .type = "plugins", .plugins = .{.{
            .hash = "0123456789abcdef",
            .id = "probe",
            .run = true,
            .sessionStop = true,
            .settings = try json.parse(a, "{}"),
            .wasm = .{
                .api = "2.2",
                .commands = [_][]const u8{},
                .components = .{.{ .part = "daemon", .sha256 = @as([]const u8, &sha), .size = 1 }},
                .permissions = [_][]const u8{},
            },
        }} });
        const w = d.plugins.live.?.wasm;
        // Compiling may take a while.
        for (0..4800) |_| {
            for (try w.status(a)) |s| if (s.state == .running) return;
            try t.sleep(50);
        }
        return error.NeverRan;
    }

    fn deinit(f: *Fixture) void {
        plugins_area.stop(f.d.d);
        t.copyCompiled(std.fmt.allocPrint(f.d.alloc(), "{s}/_components", .{f.d.d.cfg.plugin_cache_dir}) catch "", t.compiled_dir);
        f.d.deinit();
    }

    fn nextId(f: *Fixture) ![]const u8 {
        f.asked += 1;
        return std.fmt.allocPrint(f.d.alloc(), "r{d}", .{f.asked});
    }

    fn render(f: *Fixture, instance: []const u8) ![]const u8 {
        const id = try f.nextId();
        try f.d.fromHub(.{
            .type = "plugin.view.render",
            .plugin = "probe",
            .requestId = id,
            .instance = instance,
            .view = .{
                .slot = "session-panel",
                .id = "ok",
                .sessionId = "s1",
                .app = .{ .kind = "web", .revision = 2, .narrow = false, .settings = try json.parse(f.d.alloc(), "{}") },
            },
        });
        return id;
    }

    fn close(f: *Fixture, instance: []const u8) !void {
        try f.d.fromHub(.{ .type = "plugin.view.close", .plugin = "probe", .instance = instance });
    }

    fn answer(f: *Fixture, id: []const u8) !Value {
        for (f.kept.items, 0..) |m, i| if (std.mem.eql(u8, str(m.get("requestId")), id)) return f.kept.orderedRemove(i);
        const from = t.now();
        while (t.elapsedMs(from) < 30_000) {
            try f.d.drain();
            while (f.d.inbox.items.len > 0) {
                const m = f.d.inbox.orderedRemove(0);
                if (std.mem.eql(u8, str(m.get("requestId")), id)) return m;
                try f.kept.append(f.d.alloc(), m);
            }
            try t.sleep(10);
        }
        return error.NoAnswer;
    }

    fn shows(f: *Fixture, instance: []const u8) !bool {
        const id = try f.nextId();
        try f.d.fromHub(.{
            .type = "plugin.view.event",
            .plugin = "probe",
            .requestId = id,
            .instance = instance,
            .event = .{ .action = "toast", .key = "k", .value = .{ .tag = "none" } },
        });
        const m = try f.answer(id);
        const e = m.get("error") orelse return true;
        if (e == .null) return true;
        try expectEqualStrings(wp.no_view, str(e));
        return false;
    }

    fn drawn(f: *Fixture, id: []const u8) !void {
        const m = try f.answer(id);
        try testing.expect((m.get("tree") orelse .null) == .object);
    }
};

test "a_close_that_comes_right_after_a_render_leaves_no_view" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const closed = try f.render("v1");
    try f.close("v1");
    const other = try f.render("v2");
    try expectEqualStrings(screens.view_closed, str((try f.answer(closed)).get("error")));
    try f.drawn(other);
    try testing.expect(!try f.shows("v1") and try f.shows("v2"));
    // Asked for after the close, it is made.
    try f.close("v2");
    const again = try f.render("v2");
    try f.drawn(again);
    try testing.expect(try f.shows("v2"));
}

test "an_app_that_draws_only_the_first_parts_is_told_what_to_open" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    for ([_][2][]const u8{ .{ "web", views.not_on_web }, .{ "gpui", views.old_app } }) |x| {
        const settings = try json.parse(f.d.alloc(), "{}");
        const app = .{ .kind = x[0], .revision = 1, .narrow = false, .settings = settings };
        const first = try f.nextId();
        try f.d.fromHub(.{
            .type = "plugin.view.render",
            .plugin = "probe",
            .requestId = first,
            .instance = "v1",
            .view = .{ .slot = "session-panel", .id = "ok", .app = app },
        });
        const second = try f.nextId();
        try f.d.fromHub(.{ .type = "plugin.view.contributions", .plugin = "probe", .requestId = second, .place = "session-header", .app = app });
        for ([_][]const u8{ first, second }) |id| {
            const m = try f.answer(id);
            try expectEqualStrings(x[1], str(m.get("error")));
            try testing.expect(m.get("tree") == null);
        }
    }
}

test "once_connected_again_the_views_not_asked_for_are_closed" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const d = f.d.d;
    // In place of a minute.
    const view_wait: u64 = 3000;
    d.plugins.live.?.wasm.view_wait_ms = view_wait;
    for ([_][]const u8{ "v1", "v2" }) |v| try f.drawn(try f.render(v));
    // Lost again before the time is over: nothing is closed.
    plugins_area.onReady(d);
    d.hub.ready.store(false, .seq_cst);
    try t.sleep(view_wait + 500);
    d.hub.ready.store(true, .seq_cst);
    try testing.expect(try f.shows("v1") and try f.shows("v2"));

    plugins_area.onReady(d);
    try f.drawn(try f.render("v1"));
    try t.sleep(view_wait + 500);
    const from = t.now();
    while (try f.shows("v2")) {
        if (t.elapsedMs(from) > 10_000) return error.NotClosed;
        try t.sleep(10);
    }
    try testing.expect(try f.shows("v1"));
}

// ---- sessions.ask-copy (daemon/src/daemon/ask_copy/tests.rs; without a component) ------------------------------------

const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const parts_host = @import("parts_host.zig");
const ask_mod = @import("ask.zig");
const imports = @import("imports.zig");

/// What the handle's task asks the copy with, as sessions.ask-copy does.
fn askThrough(ctx: *anyopaque, arena: std.mem.Allocator, _: std.Io, id: []const u8, prompt: []const u8, options: ask_mod.Options, stop: *const ask_mod.Stop) ask_mod.Result {
    const host: *wp.PartHost = @ptrCast(@alignCast(ctx));
    const got = host.vtable.ask_copy(host.ctx, arena, id, prompt, options, stop) catch |e| return .{ .internal = @errorName(e) };
    return switch (got) {
        .ok => |a| .{ .ok = a },
        .user => |w| .{ .user = w },
        .internal => |w| .{ .internal = w },
    };
}

/// A stand-in for claude: it writes down how it was run in a folder of `dir`/ran, then does `body`.
fn claudeDoes(a: std.mem.Allocator, dir: []const u8, body: []const u8) !void {
    try util.writeProgram(io, try std.fmt.allocPrint(a, "{s}/claude-stand-in", .{dir}), try std.fmt.allocPrint(
        a,
        "#!/bin/sh\nn=\"{s}/ran/$$\"\nmkdir \"$n\"\nfor x in \"$@\"; do printf '%s\\0' \"$x\"; done > \"$n/args\"\necho $$ > \"$n/pid\"\n{s}\n",
        .{ dir, body },
    ));
}

fn entries(a: std.mem.Allocator, dir: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var d = std.Io.Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch return out.items;
    defer d.close(io);
    var it = d.iterate();
    while (try it.next(io)) |e| try out.append(a, try a.dupe(u8, e.name));
    return out.items;
}

test "a_plugins_component_asks_a_copy_and_letting_go_of_it_stops_the_copy" {
    var test_daemon: daemon_test.Test = undefined;
    try test_daemon.init(.{});
    defer test_daemon.deinit();
    const d = test_daemon.d;
    const a = test_daemon.alloc();
    const dir = test_daemon.dir;
    try fs.makeDirs(io, try test_daemon.path("ran", .{}), 0o700);
    try fs.makeDirs(io, try test_daemon.path("claude/projects/-work-app", .{}), 0o700);
    try fs.write(io, try test_daemon.path("claude/projects/-work-app/s1.jsonl", .{}),
        \\{"type":"user","message":{"role":"user","content":"ベンチを作って"}}
        \\{"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 25"}}]}}
        \\
    , .{});
    d.cfg.claude_bin = try test_daemon.path("claude-stand-in", .{});
    try claudeDoes(a, dir, "cat > \"$n/stdin\"\nprintf '%s' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\" いま: `sleep 25` を実行中\\n\"}'");
    try test_daemon.trackInfo(state.newSession(.{ .session_id = "s1", .cwd = "/work/app" }));

    var h = try parts_host.Host.init(d);
    defer h.deinit();
    var host = h.partHost();
    try testing.expect(try host.vtable.can_ask_copy(host.ctx, a, "s1") == null);
    try testing.expect(try host.vtable.can_ask_copy(host.ctx, a, "gone") != null);
    const options: ask_mod.Options = .{ .model = "haiku", .effort = "high", .timeout_ms = 20_000 };
    const asker: ask_mod.Asker = .{ .ctx = &host, .run = askThrough };
    var group: std.Io.Group = .init;
    defer group.cancel(io);

    const first = try ask_mod.ask(gpa, io, &group, asker, "s1", "いまの様子は？", options);
    defer first.drop();
    try expectEqualStrings("いま: `sleep 25` を実行中", (try first.answer(io)).ok);
    const ran = try entries(a, try test_daemon.path("ran", .{}));
    try expectEqual(1, ran.len);
    var args = std.mem.splitScalar(u8, try fs.readFile(a, io, try test_daemon.path("ran/{s}/args", .{ran[0]})), 0);
    for (0..8) |_| _ = args.next();
    for ([_][]const u8{ "--model", "haiku", "--effort", "high" }) |want| try expectEqualStrings(want, args.next() orelse "");

    try claudeDoes(a, dir, "sleep 120 & echo $! > \"$n/child\"; touch \"$n/hangs\"; wait");
    const second = try ask_mod.ask(gpa, io, &group, asker, "s1", "いまの様子は？", options);
    second.retain();
    defer second.release();
    var hung: []const u8 = "";
    for (0..1200) |_| {
        for (try entries(a, try test_daemon.path("ran", .{}))) |n| {
            if (fs.exists(io, try test_daemon.path("ran/{s}/hangs", .{n}))) hung = n;
        }
        if (hung.len > 0) break;
        try t.sleep(50);
    }
    try testing.expect(hung.len > 0);
    // The part lets go of what it asked.
    second.drop();
    try expectEqualStrings("覗くのを止めました。", (try second.answer(io)).user);

    // Nothing is left: neither the copy's folders nor its processes.
    try expectEqual(0, (try entries(a, try test_daemon.path("plugin-data/_copies", .{}))).len);
    const projects = try entries(a, try test_daemon.path("claude/projects", .{}));
    try expectEqual(1, projects.len);
    for ([_][]const u8{ "pid", "child" }) |file| {
        const text = try fs.readFile(a, io, try test_daemon.path("ran/{s}/{s}", .{ hung, file }));
        const pid = try std.fmt.parseInt(std.c.pid_t, std.mem.trim(u8, text, " \n"), 10);
        var gone = false;
        for (0..200) |_| {
            if (std.c.kill(pid, @fromBackingInt(0)) != 0) {
                gone = true;
                break;
            }
            try t.sleep(20);
        }
        try testing.expect(gone);
    }
}
