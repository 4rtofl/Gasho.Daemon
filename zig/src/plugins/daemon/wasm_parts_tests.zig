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
