// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests of daemon/trial.rs that ask what the daemon tells the Gasho server it can do, with every area started
// (areas' init, not start: nothing of theirs runs in the background).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const protocol = @import("../proto/protocol.zig");
const config = @import("../core/config.zig");
const hubs = @import("../core/hub.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const accounts_area = @import("accounts_area.zig");
const model_catalog = @import("../session/model_catalog.zig");
const launch = @import("../session/launch.zig");
const mcp = @import("../visual/mcp.zig");

const t = testing;
const io = testing.io;
const gpa = testing.allocator;

const areas = .{
    @import("area.zig"),
    @import("../session/area.zig"),
    @import("../repo/area.zig"),
    @import("../codex/area.zig"),
    @import("../agents/area.zig"),
    @import("../visual/area.zig"),
    @import("../plugins/area.zig"),
};

const Env = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    d: *Daemon,
    inbox: std.ArrayList(json.Value) = .empty,

    fn init(e: *Env, gh: []const u8) !void {
        e.arena = .init(gpa);
        e.tmp = try .init(io, gpa, "gasho-cap-");
        e.inbox = .empty;
        const a = e.arena.allocator();
        const dir = e.tmp.path;
        const P = struct {
            fn of(al: Allocator, d: []const u8, name: []const u8) ![]const u8 {
                return std.fmt.allocPrint(al, "{s}/{s}", .{ d, name });
            }
        };
        const cfg: config.DaemonConfig = .{
            .hub_url = "ws://127.0.0.1:1",
            .server = null,
            .machine_id = "m",
            .token = "t",
            .hook_port = 0,
            .hook_secret = null,
            .claude_dir = try P.of(a, dir, "claude"),
            .claude_bin = "/bin/false",
            .codex_bin = try P.of(a, dir, "no-codex"),
            .agy_bin = "/nonexistent/gasho-test-agy",
            .qwen_bin = "/nonexistent/gasho-test-qwen",
            .codex_acp_bin = "/nonexistent/gasho-test-codex-acp",
            .agy_hooks_file = try P.of(a, dir, "agy-hooks.json"),
            .agy_home = try P.of(a, dir, "agy-home"),
            .codex_home = null,
            .accounts_dir = null,
            .automations_dir = null,
            .reactions_dir = try P.of(a, dir, "reactions"),
            .poll_interval_ms = 60_000,
            .state_dir = dir,
            .plugin_data_dir = try P.of(a, dir, "plugin-data"),
            .plugin_cache_dir = try P.of(a, dir, "plugin-cache"),
            .run_plugins = false,
            .gh_bin = gh,
            .attachments_dir = try P.of(a, dir, "attachments"),
            .claude_tmp_dir = try P.of(a, dir, "claude-tmp"),
            .hibernate_after_ms = null,
            .mock_home = null,
        };
        e.d = try Daemon.create(gpa, io, cfg);
        inline for (areas) |area| try area.init(e.d);
        e.d.hub.ready.store(true, .seq_cst);
        e.d.hub.gained = null;
    }

    fn deinit(e: *Env) void {
        inline for (areas) |area| area.stop(e.d);
        e.d.tasks.cancel(io);
        e.d.destroy();
        e.tmp.deinit();
        e.arena.deinit();
    }

    fn drain(e: *Env) !void {
        const h = e.d.hub;
        h.mutex.lockUncancelable(io);
        defer h.mutex.unlock(io);
        const a = e.arena.allocator();
        for (h.out.items) |text| {
            defer gpa.free(text);
            try e.inbox.append(a, try json.parse(a, try a.dupe(u8, text)));
        }
        h.out.clearRetainingCapacity();
    }

    /// The last message of the type `kind` sent, and forgets all.
    fn lastOf(e: *Env, kind: []const u8) !?json.Value {
        try e.drain();
        var last: ?json.Value = null;
        for (e.inbox.items) |m| {
            if (std.mem.eql(u8, util.strOf(m.get("type")) orelse "", kind)) last = m;
        }
        e.inbox.clearRetainingCapacity();
        return last;
    }

    fn capabilities(e: *Env) !json.Value {
        e.d.emitCapabilities();
        return (try e.lastOf("capabilities")).?;
    }

    fn fromHub(e: *Env, value: anytype) !bool {
        const in = try gpa.create(hubs.Incoming);
        in.* = .{ .arena = .init(gpa), .msg = undefined };
        const al = in.arena.allocator();
        const text = try json.stringifyAlloc(al, try json.from(al, value));
        in.msg = hubs.messageOf(al, text) orelse {
            in.deinit();
            return false;
        };
        e.d.onHubMessage(in);
        return true;
    }

    fn wait(e: *Env, kind: []const u8) !json.Value {
        for (0..500) |_| {
            if (try e.lastOf(kind)) |m| return m;
            try io.sleep(.fromMilliseconds(10), .awake);
        }
        return error.TimedOut;
    }
};

fn isTrue(v: json.Value, key: []const u8) !void {
    const x = v.get(key) orelse return error.Missing;
    try t.expect(x == .bool and x.bool);
}

test "gasho-daemon says no beta feature and what was beta is there for all" {
    var e: Env = undefined;
    try e.init("gh");
    defer e.deinit();
    const c = try e.capabilities();
    try t.expect(c.get("betaFeatures") == null);
    // canPickCodexAccount and canPickAntigravityAccount are the Codex and Antigravity areas'.
    for ([_][]const u8{ "canPickAccount", "canReadAccountUsage", "canPinSessions", "canScheduleMessages", "canSwitchAccount", "canManageAntigravityAccounts", "canAddApiAccount", "canSenju", "canReadGitHubRefs", "canReactions" }) |k| try isTrue(c, k);
    // `beta` is a type this version does not know: taken as unrecognized, and nothing changes.
    _ = try e.fromHub(.{ .type = "beta", .enabled = [_][]const u8{"scheduled-messages"} });
    e.d.onReady();
    const again = (try e.lastOf("capabilities")).?;
    try t.expect(again.get("betaFeatures") == null);
    try isTrue(again, "canScheduleMessages");
}

test "the models the default account offers are told once read and not while none could be" {
    var e: Env = undefined;
    try e.init("gh");
    defer e.deinit();
    try t.expect((try e.capabilities()).get("modelCatalog") == null);
    const a = e.arena.allocator();
    const catalog = try model_catalog.catalog_2_1_353(a);
    const x = accounts_area.of(e.d).?;
    try x.setCatalogForTests("home", catalog);
    const told = try e.capabilities();
    const list = told.get("modelCatalog").?.array.items;
    try t.expectEqual(catalog.len, list.len);
    var mythos: ?json.Value = null;
    for (list) |m| {
        if (std.mem.eql(u8, util.strOf(m.get("value")) orelse "", "claude-mythos-5-2")) mythos = m;
    }
    try t.expectEqualStrings(
        "{\"displayName\":\"Mythos 5.2\",\"effortLevels\":[\"low\",\"medium\",\"high\",\"xhigh\",\"max\"],\"fast\":true,\"overflow\":true,\"resolvedModel\":\"claude-mythos-5-2\",\"value\":\"claude-mythos-5-2\"}",
        try json.stringifyAlloc(a, mythos.?),
    );
    try x.setCatalogForTests("home", null);
    try t.expect((try e.capabilities()).get("modelCatalog") == null);
}

test "the Gasho server is told that a launch takes a model of every agent" {
    var e: Env = undefined;
    try e.init("gh");
    defer e.deinit();
    try isTrue(try e.capabilities(), "canLaunchAgentModel");
}

test "the tables of a reply are given only to a session whose start asked for them" {
    var e: Env = undefined;
    try e.init("gh");
    defer e.deinit();
    const a = e.arena.allocator();
    try isTrue(try e.capabilities(), "canLaunchTables");
    const now = launch.mcpTools(e.d.session.launched.?);
    try t.expect(now.visuals and !now.table);
    try t.expect(std.mem.indexOf(u8, try now.rule(a), mcp.TABLE_RULE_TEXT) == null);
    var asked = now;
    asked.table = true;
    var words = std.mem.splitScalar(u8, try asked.words(a), ',');
    var has = false;
    while (words.next()) |w| has = has or std.mem.eql(u8, w, "table");
    try t.expect(has);
    try t.expect(std.mem.indexOf(u8, try asked.rule(a), mcp.TABLE_RULE_TEXT) != null);
    try t.expect(asked.again(launch.mcpTools(e.d.session.launched.?)).table);
    try t.expect(!now.again(asked).table);
}

test "the cards of a reply are given only to a session whose start asked for them" {
    var e: Env = undefined;
    try e.init("gh");
    defer e.deinit();
    const a = e.arena.allocator();
    const told = try e.capabilities();
    try isTrue(told, "canLaunchG2rusl");
    try t.expect(std.mem.indexOf(u8, try json.stringifyAlloc(a, told), "\"simplify\"") != null);
    const now = launch.mcpTools(e.d.session.launched.?);
    try t.expect(!now.g2rusl and std.mem.indexOf(u8, try now.rule(a), mcp.G2_RULE_TEXT) == null);
    const asked = now.asked(.{ .no_screen = false, .tables = false, .g2rusl = true, .orchestration = false });
    try t.expect(std.mem.indexOf(u8, try asked.rule(a), mcp.G2_RULE_TEXT) != null);
    try t.expect(asked.again(launch.mcpTools(e.d.session.launched.?)).g2rusl);
    try t.expect(!now.again(asked).g2rusl);
}

test "the repositories gh can clone are listed" {
    var tmp: fs.TempDir = try .init(io, gpa, "gasho-cap-gh-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const gh = try std.fs.path.join(arena.allocator(), &.{ tmp.path, "gh" });
    try util.writeProgram(io, gh,
        \\#!/bin/sh
        \\echo '{"data":{"viewer":{"repositories":{"pageInfo":{"hasNextPage":false},"nodes":[{"name":"r","owner":{"login":"o"}}]}}}}'
        \\
    );
    var e: Env = undefined;
    try e.init(gh);
    defer e.deinit();
    try isTrue(try e.capabilities(), "canListCloneable");
    try t.expect(try e.fromHub(.{ .type = "repo.cloneable", .requestId = "r" }));
    const m = try e.wait("command.result");
    try t.expectEqualStrings("r", util.strOf(m.get("requestId")).?);
    const result = m.get("result").?;
    try isTrue(result, "ok");
    try t.expectEqualStrings("[{\"name\":\"r\",\"owner\":\"o\"}]", try json.stringifyAlloc(arena.allocator(), result.get("cloneable").?));
}

test "gasho-daemon tells it opens terminals where it has pseudo terminals and refuses one of no session" {
    var e: Env = undefined;
    try e.init("gh");
    defer e.deinit();
    e.d.can_launch = true;
    try isTrue(try e.capabilities(), "canTerminal");
    e.d.can_launch = false;
    const off = (try e.capabilities()).get("canTerminal").?;
    try t.expect(off == .bool and !off.bool);
    // Before the first refresh, a session not known yet is waited for.
    const central = e.d.session.central.?;
    central.first_refreshed.set(io);
    try t.expect(try e.fromHub(.{ .type = "terminal.open", .terminal = "t1", .sessionId = "no-such-session", .cols = 80, .rows = 24 }));
    const opened = try e.wait("terminal.opened");
    try t.expectEqualStrings("t1", util.strOf(opened.get("terminal")).?);
    try t.expectEqualStrings("セッションが見つかりません。", util.strOf(opened.get("error")).?);
    // One closed while its session is still looked for is not opened: nothing is answered (4rtofl/Gasho.Daemon#445).
    // The lookup waits for the first refresh: reset, so that the close comes while it is looked for.
    central.first_refreshed.reset();
    try t.expect(try e.fromHub(.{ .type = "terminal.open", .terminal = "t2", .sessionId = "no-such-session", .cols = 80, .rows = 24 }));
    try t.expect(try e.fromHub(.{ .type = "terminal.close", .terminal = "t2" }));
    central.first_refreshed.set(io);
    try io.sleep(.fromMilliseconds(300), .awake);
    try t.expect(try e.lastOf("terminal.opened") == null);
}
