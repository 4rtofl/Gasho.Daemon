// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/src/wasm_plugins/tests/{github_2,operations_2,sessions_2}.rs: what a component of plugin API 2.2 changes, what
//! the operations log is told of it, and the sessions and worktrees. The names are the Rust tests'.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const log_mod = @import("../../base/log.zig");
const protocol = @import("../../proto/protocol.zig");
const state = @import("../../session/state.zig");
const cache = @import("../wasm/cache.zig");
const values = @import("../wasm/values.zig");
const wp = @import("wasm_plugins.zig");
const imports = @import("imports.zig");
const glue = @import("glue.zig");
const t = @import("wasm_tests_harness.zig");

const H = t.H;
const testing = t.testing;
const io = t.io;
const str = t.str;
const Value = t.Value;
const expectEqual = testing.expectEqual;
const expectEqualStrings = testing.expectEqualStrings;

// ---- what is written to GitHub from the screens (github_2.rs) ----

const writes = [_][]const u8{"github.write"};

fn runningWrites(which: t.Which, api: []const u8, permissions: []const []const u8) !*H {
    const h = (try H.open(which)) orelse return error.SkipZigTest;
    errdefer h.deinit();
    try h.start(.{ .api = api, .permissions = permissions });
    // The github.write of its lifecycle.run, which is refused.
    _ = try wrote(h, 1);
    return h;
}

/// The github.write called outside a method, once there are `count`.
fn wrote(h: *H, count: usize) ![]const Value {
    for (0..200) |_| {
        const all = Value.asArray(try h.call("wrote", "{}")).?;
        if (all.len >= count) return all;
        try t.sleep(50);
    }
    return error.TooFewWrites;
}

fn act(h: *H, request: []const u8, action: []const u8) !void {
    const r = try h.eventAt(request, "v1", null, try std.fmt.allocPrint(h.arena, "{{\"action\":\"{s}\",\"value\":{{\"tag\":\"none\"}}}}", .{action}));
    _ = try h.actions(r);
}

fn eventInPlace(h: *H, request: []const u8) !void {
    _ = try h.actions(try h.eventAt(request, null, "session-header", "{\"action\":\"write\",\"value\":{\"tag\":\"none\"}}"));
}

const Op = struct { summary: []const u8, request: ?[]const u8 };

/// The plugin.operation sent so far.
fn operations(h: *H, out: *std.ArrayList(Op)) !void {
    while (try h.recv(0)) |m| {
        if (!std.mem.eql(u8, str(m.get("type")), "plugin.operation")) continue;
        try expectEqualStrings("probe", str(m.get("plugin")));
        try out.append(h.arena, .{ .summary = str(m.get("summary")), .request = Value.asString(m.get("requestId")) });
    }
}

fn told(h: *H) ![]const Op {
    var out: std.ArrayList(Op) = .empty;
    try operations(h, &out);
    return out.items;
}

/// The same, once there are `count` more.
fn toldAtLeast(h: *H, count: usize) ![]const Op {
    var out: std.ArrayList(Op) = .empty;
    for (0..200) |_| {
        try operations(h, &out);
        if (out.items.len >= count) return out.items;
        try t.sleep(50);
    }
    return error.TooFewOperations;
}

fn expectOps(want: []const Op, got: []const Op) !void {
    try expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try expectEqualStrings(w.summary, g.summary);
        if (w.request) |r| try expectEqualStrings(r, g.request orelse "") else try testing.expect(g.request == null);
    }
}

fn contribute(h: *H, place: []const u8) !void {
    try testing.expect(try h.w.contributions(h.arena, "probe", place, null, null, H.app("web", 2)) == .ok);
}

test "github_is_written_to_only_from_what_the_person_did_in_a_screen" {
    const h = try runningWrites(.now, "2.2", &writes);
    defer h.deinit();
    _ = try h.drawn("v1", h.view("writes"));
    _ = try wrote(h, 2);
    try contribute(h, "writes");
    _ = try wrote(h, 3);
    _ = try h.w.sessionStop(h.arena, h.host.sessions[0]);
    try act(h, "e1", "write");
    try eventInPlace(h, "e2");
    try act(h, "e3", "write-later");
    _ = try h.call("go", "{}");
    const all = try wrote(h, 7);
    const want = [_]struct { from: []const u8, done: bool }{
        .{ .from = "run", .done = false },
        .{ .from = "render", .done = false },
        .{ .from = "contributions", .done = false },
        .{ .from = "session-stopped", .done = false },
        .{ .from = "handle", .done = true },
        .{ .from = "contribution-event", .done = true },
        .{ .from = "later", .done = false },
    };
    try expectEqual(want.len, all.len);
    for (want, all) |w, got| {
        try expectEqualStrings(w.from, str(got.get("from")));
        const said = if (w.done) try std.fmt.allocPrint(h.arena, "issue edit 1 --repo o/r --title {s} ", .{w.from}) else imports.read_only_2;
        try expectEqualStrings(said, str(got.get("said")));
    }
    const args = "{\"args\":[\"issue\",\"pin\",\"1\",\"--repo\",\"o/r\"],\"repo\":\"o/r\",\"summary\":\"変える\"}";
    for ([_][]const u8{ "gh-write", "gh-write-noted" }) |method| {
        const r = try h.call(method, args);
        try expectEqualStrings(imports.read_only_2, str(r.get("error") orelse r.get("user")));
    }
}

test "a_screen_needs_the_permission_to_write_to_github" {
    const h = try runningWrites(.now, "2.2", &.{"github.read"});
    defer h.deinit();
    _ = try h.drawn("v1", h.view("ok"));
    try act(h, "e1", "write");
    try act(h, "e2", "write-noted");
    for (try wrote(h, 3)) |w| try expectEqualStrings("このプラグインには、GitHub を変える権限（github.write）がありません。", str(w.get("said")));
    try expectEqual(0, (try told(h)).len);
}

test "the_screens_of_an_older_part_do_not_write_to_github" {
    for ([_]t.Which{ .v2_1, .now }) |which| {
        const h = try runningWrites(which, "2.1", &writes);
        defer h.deinit();
        _ = try h.drawn("v1", h.view("ok"));
        try act(h, "e1", "write");
        try eventInPlace(h, "e2");
        for (try wrote(h, 3)) |w| try expectEqualStrings(imports.read_only, str(w.get("said")));
        try expectEqual(0, (try told(h)).len);
    }
}

test "what_a_screen_wrote_to_github_is_told_for_the_operations_log" {
    const h = try runningWrites(.now, "2.2", &writes);
    defer h.deinit();
    try h.program("gh", "#!/bin/sh\nif [ \"$2\" = close ]; then echo bad >&2; exit 4; fi\n");
    _ = try h.drawn("v1", h.view("ok"));
    try act(h, "e1", "write");
    try act(h, "e2", "write-noted");
    try act(h, "e3", "write-fails");
    try expectOps(&.{
        .{ .summary = "gh issue edit 1 --repo o/r --title handle", .request = "e1" },
        .{ .summary = "#17 のラベルを変える", .request = "e2" },
        .{ .summary = "失敗する", .request = "e3" },
    }, try told(h));
    const all = try wrote(h, 4);
    try expectEqualStrings("handle", str(all[2].get("from")));
    try expectEqualStrings("", str(all[2].get("said")));
    try t.expectContains(str(all[3].get("said")), "bad");
    try act(h, "e4", "toast");
    try expectEqual(0, (try told(h)).len);
}

fn inLog(line: []const u8, whole: bool) bool {
    for (log_mod.captured.items) |l| {
        if (if (whole) std.mem.eql(u8, l, line) else std.mem.find(u8, l, line) != null) return true;
    }
    return false;
}

test "what_was_written_to_github_is_in_the_log_too_without_the_texts_it_wrote" {
    const h = try runningWrites(.now, "2.2", &writes);
    defer h.deinit();
    _ = try h.drawn("v1", h.view("ok"));
    const before = log_mod.captured.items.len;
    try act(h, "e1", "write");
    try act(h, "e2", "write-noted");
    try act(h, "e3", "write-fails");
    const noted = "切断中の書き込み（4rtofl/Gasho.Daemon#476）";
    const title = "a title of the log's test";
    _ = try h.writeCall("gh-write-noted", try t.text_of(h.arena, try json.from(h.arena, .{
        .args = [_][]const u8{ "issue", "edit", "1", "--repo", "o/r", "--title", title },
        .repo = "o/r",
        .summary = noted,
    })));
    for ([_][]const u8{ "gh issue edit（o/r）", "#17 のラベルを変える", "失敗する", noted }) |line| {
        try testing.expect(inLog(try std.fmt.allocPrint(h.arena, "plugin probe: {s}", .{line}), true));
    }
    for (log_mod.captured.items[before..]) |l| {
        try testing.expect(std.mem.find(u8, l, "--title handle") == null);
        try testing.expect(std.mem.find(u8, l, title) == null);
    }
}

test "a_write_method_adds_to_the_operations_log_only_what_it_notes" {
    const h = try runningWrites(.now, "2.2", &writes);
    defer h.deinit();
    const args = "{\"args\":[\"issue\",\"pin\",\"1\",\"--repo\",\"o/r\"],\"repo\":\"o/r\",\"summary\":\"#1 を変える\"}";
    var r = try h.writeCall("gh-write", args);
    try expectEqualStrings("issue pin 1 --repo o/r ", str(r.get("stdout")));
    try expectEqual(0, (try told(h)).len);
    r = try h.writeCall("gh-write-noted", args);
    try expectEqualStrings("issue pin 1 --repo o/r ", str(r.get("stdout")));
    try expectOps(&.{.{ .summary = "#1 を変える", .request = "r1" }}, try told(h));
    // What gh may not be asked is refused as from github.write, and not told of.
    for ([_][]const u8{ "[\"auth\",\"token\"]", "[\"issue\",\"pin\",\"1\",\"--repo\",\"o/other\"]" }) |a| {
        r = try h.writeCall("gh-write-noted", try std.fmt.allocPrint(h.arena, "{{\"args\":{s},\"repo\":\"o/r\",\"summary\":\"#1 を変える\"}}", .{a}));
        try testing.expect(Value.asString(r.get("error")) != null);
    }
    try expectEqual(0, (try told(h)).len);
}

test "the_src_of_an_attachment_names_an_image_that_this_working_server_gives" {
    const url = "https://github.com/user-attachments/assets/6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e";
    const h = try runningWrites(.now, "2.2", &.{"github.read"});
    defer h.deinit();
    const image = "\x89PNG\r\n\x1a\n image";
    try h.attachments.knownImage(url, "image/png", image);
    const sha = cache.sha256Hex(image);
    const src = try h.call("attachment-src", "{\"url\":\"" ++ url ++ "\"}");
    try expectEqualStrings(try std.fmt.allocPrint(h.arena, "gasho-asset:m1/{s}", .{&sha}), str(src));
    var m = try protocol.toJson(h.arena, try glue.assetMessage(h.w, h.arena, "a1", "probe", &sha, 0, 1000));
    try expectEqualStrings("image/png", str(m.get("media").?.get("mime")));
    try expectEqual(@as(i64, image.len), Value.asInt(m.get("media").?.get("size")).?);
    try h.update(&.{});
    m = try protocol.toJson(h.arena, try glue.assetMessage(h.w, h.arena, "a2", "probe", &sha, 0, 1000));
    try expectEqual(true, Value.asBool(m.get("notFound")));
}

// ---- what a part changes of the sessions and the worktrees (operations_2.rs) ----

const changes = [_][]const u8{ "session.launch", "session.input", "session.remove", "worktree.remove" };

/// What is told of the probe's change_all, in its order.
const told_changes = [_][]const u8{
    "セッションを起動：#7 をレビュー（/src/app）",
    "セッションを起動：/src/app",
    "セッションを開き直し：表を直す（/w）",
    "セッションを休止から復帰：表を直す（/w）",
    "セッションに送信：表を直す（/w）",
    "セッションを削除：表を直す（/w）",
    "worktree を削除：/w（feat/7-login）",
    "worktree を削除：/w（feat/7-login）",
};

fn expectChanges(got: []const Op, count: usize, request: ?[]const u8) !void {
    var want: [told_changes.len]Op = undefined;
    for (&want, told_changes) |*w, s| w.* = .{ .summary = s, .request = request };
    try expectOps(want[0..count], got);
}

/// The probe with `permissions`, where what it asks for is done.
fn runningChanges(api: []const u8, permissions: []const []const u8) !*H {
    const h = (try H.open(.now)) orelse return error.SkipZigTest;
    errdefer h.deinit();
    const a = h.host.arena.allocator();
    h.host.sessions = try a.dupe(values.Session, &.{.{ .id = "s1", .machine = "", .agent = "", .cwd = "/w", .title = "表を直す" }});
    h.host.worktrees = try a.dupe(values.Worktree, &.{.{ .machine = "", .path = "/w", .branch = "feat/7-login" }});
    h.host.answer = "{\"ok\":true,\"sessionId\":\"new\"}";
    try h.start(.{ .api = api, .permissions = permissions });
    _ = try h.drawn("v1", h.view("ok"));
    return h;
}

test "what_a_part_changes_outside_a_write_method_is_told_for_the_operations_log" {
    const h = try runningChanges("2.2", &changes);
    defer h.deinit();
    try act(h, "e1", "change-all");
    try expectChanges(try toldAtLeast(h, 8), 8, "e1");
    _ = try h.call("change-in-run", "{}");
    try expectChanges(try toldAtLeast(h, 8), 8, null);
    _ = try h.call("change-all", "{}");
    try expectChanges(try toldAtLeast(h, 8), 8, null);
    try act(h, "e2", "change-later");
    try expectEqual(0, (try told(h)).len);
    _ = try h.call("go", "{}");
    try expectChanges(try toldAtLeast(h, 8), 8, null);
}

test "what_a_write_method_or_an_older_part_changes_is_not_told" {
    for ([_]struct { api: []const u8, write: bool }{ .{ .api = "2.2", .write = true }, .{ .api = "2.1", .write = false } }) |x| {
        const h = try runningChanges(x.api, &changes);
        defer h.deinit();
        _ = if (x.write) try h.writeCall("change-all", "{}") else try h.call("change-all", "{}");
        try expectEqual(2, h.host.launched.items.len);
        try expectEqual(0, (try told(h)).len);
    }
}

test "what_was_refused_or_failed_is_not_told" {
    {
        const h = try runningChanges("2.2", &.{});
        defer h.deinit();
        try act(h, "e1", "change-all");
        try expectEqual(0, (try told(h)).len);
    }
    const h = try runningChanges("2.2", &changes);
    defer h.deinit();
    h.host.answer = "{\"ok\":false,\"error\":\"できません。\"}";
    try act(h, "e1", "change-all");
    h.host.answer = "{\"ok\":false,\"error\":\"変更があります。\",\"changes\":{\"uncommitted\":1,\"unpushed\":0}}";
    try act(h, "e2", "change-all");
    try expectEqual(0, (try told(h)).len);
    // Only the removal of a worktree in use fails.
    h.host.answer = "{\"ok\":true}";
    h.host.in_use = "セッションが作業中です。";
    try act(h, "e3", "change-all");
    try expectChanges(try told(h), 7, "e3");
}

test "what_the_part_no_longer_waits_for_is_told_once_it_is_done" {
    const h = try runningChanges("2.2", &changes);
    defer h.deinit();
    var held: Io.Semaphore = .{};
    h.host.held = &held;
    // Every one still held is let go before the harness ends.
    defer for (0..16) |_| held.post(io);
    _ = try h.call("change-in-run", "{}");
    try t.until(h, struct {
        fn done(x: *H) bool {
            return x.host.launched.items.len == 1;
        }
    }.done);
    h.w.stopAll();
    try expectEqual(0, (try told(h)).len);
    held.post(io);
    try expectChanges(try toldAtLeast(h, 1), 1, null);
}

test "the_working_server_goes_by_the_name_the_gasho_server_says" {
    const h = try runningChanges("2.2", &.{});
    defer h.deinit();
    try t.expectJson(h.arena, "{\"id\":\"m1\",\"name\":\"test\"}", (try h.call("info", "{}")).get("machine"));
    for ([_][]const u8{ "書斎の Mac", "居間の Mac" }) |said| {
        h.w.machineNamed(said);
        const want = try t.text_of(h.arena, try json.from(h.arena, .{ .id = "m1", .name = said }));
        try t.expectJson(h.arena, want, (try h.call("info", "{}")).get("machine"));
    }
}

// ---- the sessions and worktrees of plugin API 2.2 (sessions_2.rs) ----

fn runningSessions(permissions: []const []const u8) !*H {
    const h = (try H.open(.now)) orelse return error.SkipZigTest;
    errdefer h.deinit();
    try h.start(.{ .api = "2.2", .permissions = permissions });
    return h;
}

/// A session as the screens are told it, with all that plugin API 2.2 tells of one.
const info =
    \\{"sessionId":"s1","cwd":"/w","status":"busy","rcMode":"none","prLinks":[],"managed":true,
    \\"title":"表を直す","startedAt":1000,"lastActivityAt":2000,"pendingInputs":3,
    \\"background":[{"id":"b1","kind":"shell","title":"build"},{"id":"b2","kind":"agent","title":"look"}],
    \\"awaiting":{"for":"CI の結果","then":"落ちたら直す","at":1500},
    \\"previousSessionIds":["s-old","s-older"],"model":"Opus 5.5"}
;

fn shown(arena: Allocator) !values.Session {
    return glue.sessionOf(arena, "m1", try t.parse(arena, info));
}

test "a_session_says_what_the_screens_are_told_of_it" {
    var arena_state: std.heap.ArenaAllocator = .init(t.gpa);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const s = try shown(a);
    try expectEqual(1000, s.started_at.?);
    try expectEqual(2000, s.last_activity_at.?);
    try expectEqual(3, s.pending_inputs);
    try expectEqual(2, s.background);
    const bare = try glue.sessionOf(a, "m1", try protocol.toJson(a, state.newSession(.{ .session_id = "s2", .cwd = "/w" })));
    try testing.expect(bare.title == null and bare.started_at == null and bare.last_activity_at == null and bare.awaiting == null and bare.model == null);
    try expectEqual(0, bare.pending_inputs);
    try expectEqual(0, bare.background);
    try expectEqual(0, bare.previous_ids.len);

    const h = try runningSessions(&.{});
    defer h.deinit();
    const ha = h.host.arena.allocator();
    h.host.sessions = try ha.dupe(values.Session, &.{try shown(ha)});
    const want =
        \\{"id":"s1","status":"busy","title":"表を直す","startedAt":1000,"lastActivityAt":2000,
        \\"pendingInputs":3,"background":2,"awaiting":"CI の結果","previousIds":["s-old","s-older"],"model":"Opus 5.5"}
    ;
    try h.expectCall("session", "{\"id\":\"s1\"}", want);
    // So does the session of a call, which gasho-daemon knows less of (SessionWire).
    const of_call: values.Session = .{ .id = "s1", .machine = "m1", .agent = "", .cwd = "" };
    const r = try h.w.request(h.arena, "r1", "probe", of_call, "call-session", null, 15_000, false, "app");
    try t.expectJson(h.arena, want, r.ok);
}

test "a_part_of_2_2_is_told_that_the_sessions_changed_once_a_second" {
    const h = (try H.open(.now)) orelse return error.SkipZigTest;
    defer h.deinit();
    try h.update(&.{ try h.entry(.{ .api = "2.2" }), try h.entry(.{ .id = "old", .api = "2.1" }) });
    try h.running("probe");
    try h.running("old");
    var i = try shown(h.arena);
    for (0..5) |n| {
        i.pending_inputs = @intCast(n);
        try h.w.sessionsNow(&.{i});
    }
    const Count = struct {
        fn of(x: *H, id: []const u8) !usize {
            var n: usize = 0;
            for (Value.asArray(try x.callOf(id, "changed", "{}")).?) |c| {
                if (std.mem.eql(u8, str(c.get("what")), "sessions")) n += 1;
            }
            return n;
        }
    };
    try t.sleep(1500);
    try expectEqual(1, try Count.of(h, "probe"));
    // The same sessions again are no change.
    try h.w.sessionsNow(&.{i});
    try t.sleep(1500);
    try expectEqual(1, try Count.of(h, "probe"));
    i.title = "別の題";
    try h.w.sessionsNow(&.{i});
    try t.sleep(1500);
    try expectEqual(2, try Count.of(h, "probe"));
    try expectEqual(0, try Count.of(h, "old"));
}

test "only_the_time_of_the_last_activity_is_told_less_often" {
    var arena_state: std.heap.ArenaAllocator = .init(t.gpa);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const Texts = struct {
        whole: []const []const u8,
        but: []const []const u8,
        fn of(al: Allocator, list: []const values.Session) !@This() {
            return .{ .whole = try t.WasmPlugins.sessionTexts(al, list, true), .but = try t.WasmPlugins.sessionTexts(al, list, false) };
        }
        fn after(was: @This(), now: @This()) ?u64 {
            return t.WasmPlugins.toldAfter(was.whole, was.but, now.whole, now.but);
        }
    };
    var s = try shown(a);
    const was = try Texts.of(a, &.{s});
    try testing.expect(was.after(was) == null);
    s.last_activity_at = 9000;
    try expectEqual(wp.activity_wait_ms, was.after(try Texts.of(a, &.{s})).?);
    s.status = "idle";
    try expectEqual(wp.sessions_wait_ms, was.after(try Texts.of(a, &.{s})).?);
    try expectEqual(wp.sessions_wait_ms, was.after(try Texts.of(a, &.{})).?);
}

test "start_gives_the_session_and_what_did_not_work_on_the_way" {
    const h = try runningSessions(&.{"session.launch"});
    defer h.deinit();
    h.host.answer = "{\"ok\":true,\"sessionId\":\"new\",\"warning\":\"モデルがありません。\"}";
    var r = try h.writeCall("start", "{\"cwd\":\"/w\",\"agent\":\"codex\",\"model\":\"gpt-x\",\"effort\":\"high\",\"tables\":true}");
    try t.expectJson(h.arena, "{\"id\":\"new\",\"warning\":\"モデルがありません。\"}", r);
    r = try h.writeCall("launch", "{\"cwd\":\"/w\"}");
    try t.expectJson(h.arena, "{\"id\":\"new\"}", r);
    const launched = h.host.launched.items;
    try expectEqualStrings("/w", launched[0].cwd);
    try expectEqualStrings("codex", launched[0].agent.?);
    try expectEqualStrings("gpt-x", launched[0].model.?);
    try expectEqualStrings("high", launched[0].effort.?);
    try testing.expect(launched[0].tables and !launched[1].tables);
    try testing.expect(launched[1].model == null and launched[1].effort == null);
    h.host.answer = "{\"ok\":false,\"needsTrust\":true,\"trustWarnings\":[\"hooks\"]}";
    r = try h.writeCall("start", "{\"cwd\":\"/w\"}");
    try t.expectJson(h.arena, "{\"needsTrust\":[\"hooks\"]}", r);

    const bare = try runningSessions(&.{});
    defer bare.deinit();
    r = try bare.writeCall("start", "{\"cwd\":\"/w\"}");
    try t.expectContains(str(r.get("error") orelse r.get("user")), "session.launch");
    try expectEqual(0, bare.host.launched.items.len);
}

test "remove_unused_says_what_a_worktree_is_used_by" {
    const h = try runningSessions(&.{"worktree.remove"});
    defer h.deinit();
    const p = "{\"path\":\"/w\",\"branch\":\"b\",\"pushed\":[\"c0\"],\"unusedForMs\":60000}";
    h.host.in_use = "セッションが作業中です。";
    try t.expectJson(h.arena, "{\"inUse\":\"セッションが作業中です。\"}", try h.writeCall("remove-unused", p));
    h.host.in_use = null;
    h.host.answer = "{\"ok\":true,\"ended\":[\"s1\"]}";
    try t.expectJson(h.arena, "{\"sessions\":[\"s1\"],\"warning\":null}", try h.writeCall("remove-unused", p));
    h.host.answer = "{\"ok\":false,\"error\":\"変更があります。\",\"changes\":{\"uncommitted\":1,\"unpushed\":2}}";
    try t.expectJson(h.arena, "{\"uncommitted\":1,\"unpushed\":2}", try h.writeCall("remove-unused", p));
    const o = h.host.removed.items[0];
    try expectEqualStrings("/w", o.path);
    try expectEqualStrings("b", o.branch.?);
    try testing.expect(!o.force);
    try expectEqual(1, o.pushed.len);
    try expectEqualStrings("c0", o.pushed[0]);
    try expectEqual(60_000, o.unused_for_ms);

    const bare = try runningSessions(&.{});
    defer bare.deinit();
    const r = try bare.writeCall("remove-unused", p);
    try t.expectContains(str(r.get("error") orelse r.get("user")), "worktree.remove");
    try expectEqual(0, bare.host.removed.items.len);
}

/// How many options of calls the host holds for the running part "probe".
fn held_options(h: *H) !usize {
    h.w.mutex.lockUncancelable(io);
    defer h.w.mutex.unlock(io);
    const part = h.w.slots.get("probe").?.part.?;
    return part.resources.launches.count() + part.resources.inputs.count();
}

test "the_options_a_part_gives_a_call_do_not_stay_in_the_hosts_table" {
    for ([_]bool{ true, false }) |permitted| {
        const h = try runningChanges("2.2", if (permitted) &.{ "session.launch", "session.input" } else &.{});
        defer h.deinit();
        h.host.answer = "{\"ok\":true,\"sessionId\":\"s9\"}";
        for ([_][]const u8{ "start", "launch" }) |method| {
            const r = try h.writeCall(method, "{\"cwd\":\"/src/app\"}");
            try testing.expectEqual(permitted, r.get("id") != null);
            try expectEqual(0, try held_options(h));
        }
        // Both send input, and are refused or answered.
        _ = try h.writeCall("change-all", "{}");
        try expectEqual(0, try held_options(h));
        // Refused for what it is given.
        const large = try h.arena.alloc(u8, 5 << 20);
        @memset(large, 'n');
        const r = try h.writeCall("start", try t.text_of(h.arena, try json.from(h.arena, .{ .cwd = large })));
        try testing.expect(r.get("id") == null);
        try expectEqual(0, try held_options(h));
    }
}
