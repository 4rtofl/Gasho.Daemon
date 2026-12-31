// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/src/wasm_plugins/tests/{parts_2,asked_2,traps_2}.rs: the views of plugin API 2.2, the views no screen shows
//! any more, and a part that panics. The names are the Rust tests'.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const log_mod = @import("../../base/log.zig");
const protocol = @import("../../proto/protocol.zig");
const screens = @import("../wasm/screens.zig");
const views = @import("../wasm/views.zig");
const values = @import("../wasm/values.zig");
const wp = @import("wasm_plugins.zig");
const glue = @import("glue.zig");
const t = @import("wasm_tests_harness.zig");

const H = t.H;
const testing = t.testing;
const io = t.io;
const str = t.str;
const Value = t.Value;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

/// The tests' component of plugin API 2.2, running as "probe" with `permissions`.
fn running(permissions: []const []const u8) !*H {
    const h = (try H.open(.now)) orelse return error.SkipZigTest;
    errdefer h.deinit();
    try h.start(.{ .api = "2.2", .permissions = permissions });
    return h;
}

fn draw(h: *H, instance: []const u8, view: values.ViewContext) !Value {
    return (try h.drawn(instance, view)).tree;
}

fn expectNotDrawn(got: wp.Drawn, why: []const u8) !void {
    switch (got) {
        .ok => return error.ExpectedFailure,
        .fail => |f| try expectEqualStrings(why, f),
    }
}

fn viewIn(h: *H, kind: []const u8, revision: u32) values.ViewContext {
    var view = h.view("ok");
    view.app.kind = kind;
    view.app.revision = revision;
    return view;
}

fn contributions(h: *H, place: []const u8, worktree: ?values.Worktree, app: values.AppInfo) !wp.Drawn {
    return h.w.contributions(h.arena, "probe", place, null, worktree, app);
}

/// What was called of the views since the last time asked.
fn seen(h: *H, from: *usize) ![]const Value {
    const all = Value.asArray(try h.call("seen", "{}")).?;
    const new = all[from.*..];
    from.* = all.len;
    return new;
}

/// An event of "v1" with `value` (JSON text).
fn asked(h: *H, action: []const u8, value: []const u8) !wp.Screened {
    return h.eventAt("r1", "v1", null, try std.fmt.allocPrint(h.arena, "{{\"action\":\"{s}\",\"key\":\"k\",\"value\":{s}}}", .{ action, value }));
}

const Told = struct { instance: []const u8, actions: []const Value };

/// The plugin.view.screen sent so far.
fn screensSent(h: *H) ![]const Told {
    var out: std.ArrayList(Told) = .empty;
    while (try h.recv(0)) |m| {
        if (!std.mem.eql(u8, str(m.get("type")), "plugin.view.screen")) continue;
        try expectEqualStrings("probe", str(m.get("plugin")));
        try out.append(h.arena, .{ .instance = str(m.get("instance")), .actions = Value.asArray(m.get("actions")).? });
    }
    return out.items;
}

test "an_app_that_draws_only_the_first_parts_is_told_to_update_gasho" {
    const h = try running(&.{});
    defer h.deinit();
    const old = viewIn(h, "gpui", 1);
    try expectNotDrawn(try h.render("v1", old), views.old_app);
    try expectEqualStrings("このプラグインの画面を出すには、Gasho を新しいバージョンに更新してください。", views.old_app);
    try expectNotDrawn(try contributions(h, "none", null, old.app), views.old_app);
    var from: usize = 0;
    try expectEqual(0, (try seen(h, &from)).len);
    _ = try draw(h, "v1", h.view("ok"));
}

test "gasho_web_that_draws_only_the_first_parts_is_told_to_open_gasho_canary" {
    const h = try running(&.{});
    defer h.deinit();
    try expectEqualStrings("このプラグインの画面は、Gasho.Web では出せません。Gasho Canary で開いてください。", views.not_on_web);
    const web = viewIn(h, "web", 1);
    try expectNotDrawn(try h.render("v1", web), views.not_on_web);
    try expectNotDrawn(try contributions(h, "none", null, web.app), views.not_on_web);
    var from: usize = 0;
    try expectEqual(0, (try seen(h, &from)).len);
}

fn partText(tree: Value) []const u8 {
    const nodes = Value.asArray(tree.get("nodes")) orelse return "";
    const part = nodes[0].get("part") orelse return "";
    const val = part.get("val") orelse return "";
    return str(val.get("text"));
}

test "gasho_web_draws_the_parts_of_2_0_and_2_1_as_before" {
    for ([_]struct { api: []const u8, which: t.Which }{ .{ .api = "2.0", .which = .v2_0 }, .{ .api = "2.1", .which = .v2_1 } }) |b| {
        const h = (try H.open(b.which)) orelse return error.SkipZigTest;
        defer h.deinit();
        try h.start(.{ .api = b.api });
        var trees: [2][2]Value = undefined;
        for ([_]struct { kind: []const u8, revision: u32 }{ .{ .kind = "web", .revision = 1 }, .{ .kind = "gpui", .revision = 2 } }, &trees) |a, *out| {
            const view = viewIn(h, a.kind, a.revision);
            const drawn = try h.drawn("v1", view);
            try expectEqual(1, drawn.revision);
            try expectEqualStrings("instance v1", partText(drawn.tree));
            const added = switch (try contributions(h, "session-header", null, view.app)) {
                .ok => |x| x,
                .fail => return error.NotListed,
            };
            try expectEqual(1, added.revision);
            try expectEqualStrings("header ", partText(added.tree));
            out.* = .{ drawn.tree, added.tree };
        }
        try testing.expect(trees[0][0].eql(trees[1][0]));
        try testing.expect(trees[0][1].eql(trees[1][1]));
    }
}

test "a_bad_tree_of_the_second_parts_is_an_error_and_an_empty_one_is_sent" {
    const h = try running(&.{});
    defer h.deinit();
    for ([_][2][]const u8{
        .{ "ahead", "前でない" },
        .{ "twice", "2 か所" },
        .{ "header-twice", "2 か所" },
        .{ "wrong-menu", "menu か popover" },
        .{ "many", "多すぎ" },
        .{ "large", "大きすぎ" },
    }) |x| {
        switch (try h.render(x[0], h.view(x[0]))) {
            .ok => return error.ExpectedFailure,
            .fail => |f| try t.expectContains(f, x[1]),
        }
    }
    try t.expectJson(h.arena, "{\"nodes\":[],\"fill\":false}", try draw(h, "none", h.view("none")));
    // Past the 1 MiB that a tree could be before.
    _ = try draw(h, "large-ok", h.view("large-ok"));
    const tree = try draw(h, "v1", h.view("ok"));
    try t.expectJson(h.arena, "{\"title\":\"probe\",\"actions\":[0]}", tree.get("header"));
    const second = Value.asArray(tree.get("nodes")).?[1];
    try t.expectJson(h.arena, "{\"text\":\"instance v1\",\"style\":\"mono\",\"tone\":\"merged\",\"selectable\":false}", second.get("part").?.get("val"));
}

test "what_a_plugin_puts_in_a_list_is_of_the_second_parts" {
    const h = try running(&.{});
    defer h.deinit();
    const tree = switch (try contributions(h, "worktree-tabs", .{ .machine = "", .path = "/w" }, H.app("web", 2))) {
        .ok => |x| x.tree,
        .fail => return error.NotListed,
    };
    try t.expectJson(h.arena, "{\"tag\":\"worktree-tab\",\"val\":{\"view\":\"pr\",\"params\":[[\"n\",\"17\"]],\"label\":\"/w\"}}", Value.asArray(tree.get("nodes")).?[0].get("part"));
}

test "a_view_is_told_once_when_what_it_shows_for_changed" {
    const h = try running(&.{});
    defer h.deinit();
    var from: usize = 0;
    var first = h.view("ok");
    first.params = &.{ .{ "a", "1" }, .{ "b", "2" } };
    first.app.settings = "{\"x\":1,\"y\":2}";
    const render = try t.parse(h.arena, "{\"render\":\"v1\"}");
    _ = try draw(h, "v1", first);
    var got = try seen(h, &from);
    try expectEqual(2, got.len);
    try t.expectJson(h.arena, "{\"a\":\"1\",\"b\":\"2\"}", got[0].get("new").?.get("params"));
    try testing.expect(got[1].eql(render));

    // The same, also in another order.
    _ = try draw(h, "v1", first);
    var same = first;
    same.params = &.{ .{ "b", "2" }, .{ "a", "1" } };
    same.app.settings = "{\"y\":2,\"x\":1}";
    _ = try draw(h, "v1", same);
    got = try seen(h, &from);
    try expectEqual(2, got.len);
    for (got) |g| try testing.expect(g.eql(render));

    const Change = struct { what: []const u8, want: []const u8, change: *const fn (v: *values.ViewContext) void };
    const C = struct {
        fn params(v: *values.ViewContext) void {
            v.params = &.{.{ "a", "3" }};
        }
        fn session(v: *values.ViewContext) void {
            v.session = .{ .id = "s1", .machine = "", .agent = "", .cwd = "" };
        }
        fn worktree(v: *values.ViewContext) void {
            v.worktree = .{ .machine = "", .path = "/w" };
        }
        fn drafts(v: *values.ViewContext) void {
            v.drafts = &.{ "k2", "k1" };
        }
        fn narrow(v: *values.ViewContext) void {
            v.app.narrow = true;
        }
        fn utc(v: *values.ViewContext) void {
            v.app.utc_offset = -300;
        }
        fn visible(v: *values.ViewContext) void {
            v.app.hidden = true;
        }
        fn kept(v: *values.ViewContext) void {
            v.app.kept = &.{.{ "sort", "new" }};
        }
        fn unkept(v: *values.ViewContext) void {
            v.app.kept = &.{};
        }
    };
    const changes = [_]Change{
        .{ .what = "params", .want = "{\"a\":\"3\"}", .change = C.params },
        .{ .what = "session", .want = "\"s1\"", .change = C.session },
        .{ .what = "worktree", .want = "\"/w\"", .change = C.worktree },
        .{ .what = "drafts", .want = "[\"k2\",\"k1\"]", .change = C.drafts },
        .{ .what = "narrow", .want = "true", .change = C.narrow },
        .{ .what = "utcOffset", .want = "-300", .change = C.utc },
        .{ .what = "visible", .want = "false", .change = C.visible },
        .{ .what = "kept", .want = "\"new\"", .change = C.kept },
        .{ .what = "kept", .want = "null", .change = C.unkept },
    };
    var view = first;
    for (changes) |c| {
        c.change(&view);
        _ = try draw(h, "v1", view);
        got = try seen(h, &from);
        try expectEqual(2, got.len);
        t.expectJson(h.arena, c.want, got[0].get("update").?.get(c.what)) catch |e| {
            std.debug.print("{s}\n", .{c.what});
            return e;
        };
        try testing.expect(got[1].eql(render));
        _ = try draw(h, "v1", view);
        got = try seen(h, &from);
        try expectEqual(1, got.len);
        try testing.expect(got[0].eql(render));
    }
    // Another view starts with its own.
    _ = try draw(h, "v2", view);
    got = try seen(h, &from);
    try expectEqual(2, got.len);
    try testing.expect(got[0].get("new") != null);
}

test "a_views_context_is_what_the_screen_says" {
    var arena: std.heap.ArenaAllocator = .init(t.gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var host: t.FakeHost = .{ .arena = .init(t.gpa) };
    defer host.arena.deinit();
    const Of = struct {
        fn of(al: Allocator, f: *t.FakeHost, app: []const u8) !values.ViewContext {
            const text = try std.fmt.allocPrint(al, "{{\"slot\":\"page\",\"id\":\"x\",\"drafts\":[\"k\"],\"app\":{s}}}", .{app});
            return glue.viewOf(al, f.partHost(), try protocol.PluginViewContext.parse(al, try t.parse(al, text)), null);
        }
    };
    var v = try Of.of(a, &host, "{\"kind\":\"web\",\"revision\":2,\"narrow\":false,\"settings\":{},\"utcOffset\":540,\"visible\":false,\"kept\":{\"sort\":\"new\"}}");
    try expectEqual(1, v.drafts.len);
    try expectEqualStrings("k", v.drafts[0]);
    try expectEqual(540, v.app.utc_offset);
    try testing.expect(v.app.hidden);
    try expectEqual(1, v.app.kept.len);
    try expectEqualStrings("sort", v.app.kept[0][0]);
    try expectEqualStrings("new", v.app.kept[0][1]);
    // An app that says nothing of them is seen.
    v = try Of.of(a, &host, "{\"kind\":\"web\",\"revision\":1,\"narrow\":false,\"settings\":{}}");
    try expectEqual(0, v.app.utc_offset);
    try testing.expect(!v.app.hidden);
    try expectEqual(0, v.app.kept.len);
}

test "texts_and_tasks_reach_the_handler" {
    const h = try running(&.{});
    defer h.deinit();
    _ = try draw(h, "v1", h.view("ok"));
    for ([_][2][]const u8{
        .{ "{\"tag\":\"texts\",\"val\":[\"bug\",\"\",\"bug\"]}", "{\"texts\":[\"bug\",\"\",\"bug\"]}" },
        .{ "{\"tag\":\"texts\",\"val\":[]}", "{\"texts\":[]}" },
        .{ "{\"tag\":\"task\",\"val\":{\"index\":3,\"checked\":true}}", "{\"task\":[3,true]}" },
        .{ "{\"tag\":\"text\",\"val\":\"a\"}", "{\"text\":\"a\"}" },
    }) |x| {
        const r = try h.actions(try asked(h, "echo", x[0]));
        try t.expectJson(h.arena, x[1], try t.parse(h.arena, str(Value.asArray(r).?[0].get("message"))));
    }
    const old = (try H.open(.v2_1)) orelse return error.SkipZigTest;
    defer old.deinit();
    try old.start(.{ .api = "2.1" });
    _ = try draw(old, "v1", old.view("ok"));
    switch (try asked(old, "toast", "{\"tag\":\"texts\",\"val\":[]}")) {
        .ok => return error.ExpectedFailure,
        .fail => {},
    }
}

test "what_a_handler_asks_of_the_screen_is_answered_in_order" {
    const h = try running(&.{ "terminal", "session.input" });
    defer h.deinit();
    _ = try draw(h, "v1", h.view("ok"));
    const got = try h.actions(try asked(h, "asks", "{\"tag\":\"none\"}"));
    try t.expectJson(h.arena,
        \\[{"type":"open-session-panel","machine":"m1","sessionId":"s1","panel":"panel","params":{"a":"b"}},
        \\{"type":"replace-page","page":"page","params":{"a":"b"}},
        \\{"type":"replace-worktree-view","machine":"m1","path":"/w","view":"view","params":{"a":"b"}},
        \\{"type":"open-gasho","name":"home"},
        \\{"type":"keep","name":"sort","value":"new"},
        \\{"type":"keep","name":"sort"},
        \\{"type":"notify","message":"message","tone":"error","detail":"detail","action":{"label":"元に戻す","action":"undo"}},
        \\{"type":"notify","message":"plain","tone":"info"},
        \\{"type":"end-terminal","machine":"m1","sessionId":"s1"},
        \\{"type":"send-input","machine":"m1","sessionId":"s1","text":"text"}]
    , got);
    for (Value.asArray(got).?) |x| _ = try protocol.PluginScreenAction.parse(h.arena, x);
}

test "ending_a_terminal_and_sending_a_message_need_their_permissions" {
    for ([_][3][]const u8{ .{ "session.input", "end-terminal", "terminal" }, .{ "terminal", "send-input", "session.input" } }) |x| {
        const h = try running(&.{x[0]});
        defer h.deinit();
        _ = try draw(h, "v1", h.view("ok"));
        switch (try asked(h, x[1], "{\"tag\":\"none\"}")) {
            .ok => return error.ExpectedFailure,
            .fail => |f| {
                try t.expectContains(f, "権限");
                try testing.expect(std.mem.endsWith(u8, f, x[2]));
            },
        }
    }
}

test "what_is_asked_of_a_screen_after_the_handler_answered_is_told_once" {
    const h = try running(&.{});
    defer h.deinit();
    for ([_][]const u8{ "v1", "v2" }) |v| {
        _ = try draw(h, v, h.view("ok"));
        const r = try h.eventAt("r1", v, null, "{\"action\":\"later\",\"value\":{\"tag\":\"none\"}}");
        try expectEqual(0, Value.asArray(try h.actions(r)).?.len);
    }
    try h.answers("waiting", "2");
    h.w.close("probe", "v2");
    try expectEqual(0, (try screensSent(h)).len);
    _ = try h.call("go", "{}");
    try h.answers("waiting", "0");
    try t.sleep(300);
    var told = try screensSent(h);
    try expectEqual(1, told.len);
    try expectEqualStrings("v1", told[0].instance);
    try expectEqual(1, told[0].actions.len);
    try t.expectJson(h.arena, "{\"type\":\"toast\",\"message\":\"later: v1\"}", told[0].actions[0]);
    var from: usize = 0;
    const all = try seen(h, &from);
    const gone = try t.parse(h.arena, "{\"gone\":\"v2\"}");
    for (all) |x| {
        if (x.eql(gone)) break;
    } else return error.NotGone;
    // The view went while what its handler left goes on: the part, and its other view, go on.
    try h.answers("dropped", "[\"v2\"]");
    _ = try draw(h, "v1", h.view("ok"));

    // From outside of a handler too, and no more than an answer of a handler may hold.
    h.w.slots.get("probe").?.part.?.later.gather = .fromMilliseconds(2000);
    for ([_]struct { instance: []const u8, there: []const u8 }{
        .{ .instance = "v1", .there = "true" },
        .{ .instance = "v2", .there = "false" },
        .{ .instance = "never", .there = "false" },
    }) |x| {
        try h.expectCall("screen-of", try std.fmt.allocPrint(h.arena, "{{\"instance\":\"{s}\",\"times\":150}}", .{x.instance}), x.there);
    }
    try t.sleep(2500);
    told = try screensSent(h);
    try expectEqual(1, told.len);
    try expectEqualStrings("v1", told[0].instance);
    try expectEqual(100, told[0].actions.len);
    try expectEqualStrings("99", str(told[0].actions[99].get("message")));
}

// ---- the views no screen shows any more (asked_2.rs) ----

/// view_wait in these tests, in place of a minute.
const view_wait: u64 = 3000;

/// The component of one kind of views, running as "probe" with the views v1 and v2.
fn withViews(which: t.Which) !*H {
    const h = (try H.open(which)) orelse return error.SkipZigTest;
    errdefer h.deinit();
    h.w.view_wait_ms = view_wait;
    try h.start(.{});
    for ([_][]const u8{ "v1", "v2" }) |v| _ = try draw(h, v, h.view("ok"));
    return h;
}

const both_kinds = [_]t.Which{ .v2_1, .now };

/// Whether there is a view `instance`.
fn shows(h: *H, instance: []const u8) !bool {
    return switch (try h.press(instance, "toast")) {
        .ok => true,
        .fail => |f| {
            try expectEqualStrings(wp.no_view, f);
            return false;
        },
    };
}

fn lasted(_: *anyopaque, _: u64) bool {
    return true;
}

fn lost(_: *anyopaque, _: u64) bool {
    return false;
}

fn connected(h: *H, still: *const fn (*anyopaque, u64) bool) void {
    h.w.connected(h, still, 0);
}

test "a_view_not_asked_for_again_after_a_new_connection_is_closed" {
    for (both_kinds) |which| {
        const h = try withViews(which);
        defer h.deinit();
        // What came in the connection before does not count.
        _ = try draw(h, "v2", h.view("ok"));
        connected(h, lasted);
        _ = try draw(h, "v1", h.view("ok"));
        try t.sleep(view_wait / 3);
        try testing.expect(try shows(h, "v1") and try shows(h, "v2"));
        try h.answers("dropped", "[]");
        try t.sleep(view_wait);
        try h.answers("dropped", "[\"v2\"]");
        try testing.expect(try shows(h, "v1") and !try shows(h, "v2"));
        // Nor later.
        try t.sleep(view_wait * 2);
        try testing.expect(try shows(h, "v1"));
        // It is made anew when it is asked for after all.
        _ = try draw(h, "v2", h.view("ok"));
        try testing.expect(try shows(h, "v2"));
        try h.answers("dropped", "[\"v2\"]");
    }
}

test "the_wait_for_the_views_starts_anew_with_each_connection" {
    for (both_kinds) |which| {
        const h = try withViews(which);
        defer h.deinit();
        // Lost, and not back when the time is over.
        connected(h, lost);
        try t.sleep(view_wait + 500);
        try testing.expect(try shows(h, "v1") and try shows(h, "v2"));
        // Lost, and back before that.
        connected(h, lasted);
        try t.sleep(view_wait * 2 / 3);
        connected(h, lasted);
        _ = try draw(h, "v1", h.view("ok"));
        try t.sleep(view_wait * 2 / 3);
        // The first wait is over, but not the one of this connection.
        try testing.expect(try shows(h, "v1") and try shows(h, "v2"));
        try t.sleep(view_wait);
        try h.answers("dropped", "[\"v2\"]");
        try testing.expect(try shows(h, "v1"));
    }
}

test "a_view_closed_before_it_is_drawn_is_not_made" {
    for (both_kinds) |which| {
        const h = try withViews(which);
        defer h.deinit();
        const first = try h.w.askedView("probe", "v3");
        h.w.close("probe", "v3");
        try expectNotDrawn(try h.w.draw(h.arena, first, h.view("ok")), screens.view_closed);
        try testing.expect(!try shows(h, "v3"));

        // Also when the view is asked for again before the first one gets there.
        const before = try h.w.askedView("probe", "v3");
        h.w.close("probe", "v3");
        const after = try h.w.askedView("probe", "v3");
        try testing.expect(try h.w.draw(h.arena, after, h.view("ok")) == .ok);
        try expectNotDrawn(try h.w.draw(h.arena, before, h.view("ok")), screens.view_closed);
        try testing.expect(try shows(h, "v3"));
        try h.answers("dropped", "[]");
        h.w.close("probe", "v3");
        try h.answers("dropped", "[\"v3\"]");
    }
}

test "a_view_asked_for_before_a_new_connection_and_not_after_is_not_made_later" {
    for (both_kinds) |which| {
        const h = try withViews(which);
        defer h.deinit();
        const late = try h.w.askedView("probe", "v3");
        var owned = true;
        defer if (owned) late.deinit(h.w.gpa);
        connected(h, lasted);
        try t.sleep(view_wait + 500);
        for (0..1000) |_| {
            if (late.closed()) break;
            try t.sleep(10);
        }
        try testing.expect(late.closed());
        owned = false;
        try expectNotDrawn(try h.w.draw(h.arena, late, h.view("ok")), screens.view_closed);
        try testing.expect(!try shows(h, "v3"));
    }
}

// ---- a part that panics (traps_2.rs) ----

const trapped = "プラグインの中でエラーが起きたので、止まりました（wasm trap: wasm `unreachable` instruction executed）。";

/// Waits until the plugin `id` failed, and gives why.
fn failed(h: *H, id: []const u8) ![]const u8 {
    try h.untilState(id, .failed);
    return h.state(id).@"error" orelse "";
}

/// Whether the log has `said` of the plugin `id`, with where in the part it was.
fn logged(h: *H, id: []const u8, said: []const u8) !bool {
    const start = try std.fmt.allocPrint(h.arena, "plugin {s}: {s}: error while executing at wasm backtrace:\n", .{ id, said });
    for (log_mod.captured.items) |l| if (std.mem.find(u8, l, start) != null) return true;
    return false;
}

test "a_part_that_panics_is_told_of_in_one_line" {
    for ([_]struct { id: []const u8, which: t.Which }{
        .{ .id = "panics-2-0", .which = .v2_0 },
        .{ .id = "panics-2-1", .which = .v2_1 },
        .{ .id = "panics", .which = .now },
    }) |x| {
        const h = (try H.open(x.which)) orelse return error.SkipZigTest;
        defer h.deinit();
        // In a view's handler: beside the button that was pressed.
        try h.start(.{ .id = x.id });
        const first = try h.w.askedView(x.id, "v1");
        try testing.expect(try h.w.draw(h.arena, first, h.view("ok")) == .ok);
        const event = try t.parse(h.arena, "{\"action\":\"panic\",\"key\":\"k\",\"value\":{\"tag\":\"none\"}}");
        try h.expectEventFail(try h.w.event(h.arena, "r1", x.id, "v1", null, event), trapped);
        try expectEqualStrings(trapped, try failed(h, x.id));
        try testing.expect(try logged(h, x.id, "its component stopped"));
        // In a method.
        try h.running(x.id);
        switch (try h.request(.{ .id = x.id, .method = "panic" })) {
            .ok => return error.ExpectedFailure,
            .fail => |f| {
                try expectEqualStrings(trapped, f.@"error");
                try testing.expect(f.user);
            },
        }
        try expectEqualStrings(trapped, try failed(h, x.id));
    }
}

test "a_part_that_panics_in_init_is_told_of_in_one_line" {
    const h = (try H.open(.now)) orelse return error.SkipZigTest;
    defer h.deinit();
    // The component is compiled once for both, which may take longer than `failed` waits.
    try h.start(.{});
    try h.update(&.{ try h.entry(.{}), try h.entry(.{ .id = "panics-in-init", .settings = "{\"initPanic\":true}" }) });
    try expectEqualStrings(trapped, try failed(h, "panics-in-init"));
    try testing.expect(try logged(h, "panics-in-init", "its component does not run"));
}
