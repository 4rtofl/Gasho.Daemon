// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon/orchestration/tests.rs and daemon/orchestration/handoff/tests.rs: what a daemon does with the orchestration
//! tools.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const testing = std.testing;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const codec = @import("../proto/codec.zig");
const p = @import("../proto/protocol.zig");
const settings = @import("../core/settings.zig");
const Test = @import("../session/daemon_test.zig").Test;
const launched = @import("../session/launched.zig");
const managed = @import("../session/managed.zig");
const model_catalog = @import("../session/model_catalog.zig");
const state_zig = @import("../session/state.zig");
const wiring = @import("../session/wiring.zig");
const Message = @import("../plugins/messages.zig").Message;
const accounts_zig = @import("accounts.zig");
const accounts_area = @import("accounts_area.zig");
const own = @import("orchestration.zig");
const profiles = @import("orchestration_profiles.zig");
const tools = @import("orchestration_tools.zig");
const limits = @import("orchestration_limits.zig");
const state = @import("orchestration_state.zig");
const known = @import("orchestration_known.zig");
const call = @import("orchestration_call.zig");
const delegate = @import("orchestration_delegate.zig");
const collect = @import("orchestration_collect.zig");
const reroute = @import("orchestration_reroute.zig");
const handoff = @import("orchestration_handoff.zig");

const io = testing.io;
const Offer = call.Offer;
const SID = "s-1";
/// A subtask of the session SID, on Claude Code.
const CHILD = "s-2";
/// Another one.
const OTHER = "s-3";

fn parse(a: Allocator, text: []const u8) !json.Value {
    return json.parse(a, text);
}

fn has(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) == null) {
        std.debug.print("\"{s}\" is not in:\n{s}\n", .{ part, text });
        return error.TestExpectedContains;
    }
}

fn expectJson(a: Allocator, expected: []const u8, got: json.Value) !void {
    if (!json.Value.eql(try parse(a, expected), got)) {
        std.debug.print("expected {s}\ngot {f}\n", .{ expected, got });
        return error.TestExpectedEqual;
    }
}

fn offer(a: Allocator, agent: p.AgentKind, model: []const u8, efforts: []const []const u8) !Offer {
    return .{ .agent = agent, .model = model, .name = try std.fmt.allocPrint(a, "The {s}", .{model}), .efforts = try a.dupe([]const u8, efforts) };
}

/// An API connection of Claude Code's that runs `model`.
fn api(a: Allocator, model: []const u8) !Offer {
    var o = try offer(a, .claude, model, &.{});
    o.account = "api-1";
    return o;
}

/// What the tools go by with these orchestration.settings.
fn guideOf(a: Allocator, source: []const u8) !profiles.Guide {
    return profiles.Guide.init(a, try codec.fromJson(p.OrchestrationSettings, a, try parse(a, source)));
}

fn taskOf(a: Allocator, source: []const u8) !tools.Task {
    var v = try parse(a, "{\"prompt\":\"x\",\"isolation\":\"read\"}");
    const more = try parse(a, source);
    for (more.object.keys(), more.object.values()) |k, x| try json.put(a, &v, k, x);
    var why: Why = .{};
    return tools.Task.read(a, v, &why);
}

/// pick, with no usage limit against any model.
fn pick(a: Allocator, task: []const u8, guide: *const profiles.Guide, offered: []const Offer, why: *Why) !delegate.Pick {
    return delegate.pick(a, try taskOf(a, task), guide, offered, &.{}, .free, why);
}

fn refused(a: Allocator, task: []const u8, guide: *const profiles.Guide, offered: []const Offer) ![]const u8 {
    var why: Why = .{};
    _ = pick(a, task, guide, offered, &why) catch |e| switch (e) {
        error.Failed => return why.text,
        else => return e,
    };
    std.debug.print("picked a model for {s}\n", .{task});
    return error.TestExpectedError;
}

fn modelsOfRole(a: Allocator, guide: *const profiles.Guide, role: []const u8, offered: []const Offer) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (try call.candidates(a, guide.role(role).?, offered, .free)) |c| try out.append(a, c.offer.model);
    return out.items;
}

fn expectStrings(expected: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(expected.len, got.len);
    for (expected, got) |x, y| try testing.expectEqualStrings(x, y);
}

test "a_role_is_given_to_its_first_model_that_can_be_used_now" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .antigravity, "gemini-4-carbon", &.{ "low", "high" }),
        try offer(a, .claude, "opus", &.{"high"}),
        // Its model has the name of a candidate, but it is another's API.
        try api(a, "fable"),
    };
    const mine = try profiles.Guide.init(a, .{});
    try expectStrings(&.{ "gemini-4-carbon", "opus" }, try modelsOfRole(a, &mine, "設計", &offered));
    try expectStrings(&.{ "opus", "gemini-4-carbon" }, try modelsOfRole(a, &mine, "実装", &offered));
    try expectStrings(&.{}, try modelsOfRole(a, &mine, "軽量作業", &offered));

    // In the order the person set: past an agent not logged in and an account that is gone, and an API connection only
    // by its account and the model it runs.
    const set = try guideOf(a,
        \\{"roles":[{"name":"実装","candidates":[{"agent":"codex","model":"gpt-6.3-astra"},
        \\{"agent":"claude","account":"gone","model":"fable"},{"agent":"claude","model":"fable"},
        \\{"agent":"claude","account":"api-1","model":"fable"},{"agent":"antigravity","model":"gemini-4-carbon"}]}]}
    );
    const first = try call.candidates(a, set.role("実装").?, &offered, .free);
    try testing.expectEqual(2, first.len);
    try testing.expect(first[0].offer.eql(offered[2]) and first[1].offer.eql(offered[0]));
    try expectStrings(try modelsOfRole(a, &mine, "設計", &offered), try modelsOfRole(a, &set, "設計", &offered));
}

fn roleOf(r: json.Value, name: []const u8) json.Value {
    for (r.get("roles").?.array.items) |x| if (std.mem.eql(u8, x.get("role").?.string, name)) return x;
    unreachable;
}

test "the_roster_has_the_offered_models_with_what_they_are_good_at_their_effort_levels_and_roles" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .claude, "haiku", &.{}),
        try offer(a, .codex, "gpt-6.2-sol", &.{ "low", "high" }),
        try offer(a, .qwen, "qwen4-coder", &.{"low"}),
        try api(a, "haiku"),
    };
    const guide = try profiles.Guide.init(a, .{});
    const r = try call.roster(a, &guide, &offered, .free);
    const models = r.get("models").?.array.items;
    try testing.expectEqual(4, models.len);
    try testing.expectEqualStrings("claude", models[0].get("agent").?.string);
    try testing.expectEqualStrings("haiku", models[0].get("model").?.string);
    try testing.expectEqualStrings("The haiku", models[0].get("name").?.string);
    try expectJson(a, "[]", models[0].get("efforts").?);
    try expectJson(a, "[\"軽量作業\"]", models[0].get("roles").?);
    try has(models[0].get("note").?.string, "安い");
    try expectJson(a, "[\"low\",\"high\"]", models[1].get("efforts").?);
    try expectJson(a, "[\"コード調査\",\"設計\",\"設計レビュー\",\"実装\",\"コードレビュー\",\"軽量作業\"]", models[1].get("roles").?);
    // A model Gasho knows nothing of: listed, with no guess about it.
    try expectJson(a, "{\"agent\":\"qwen\",\"model\":\"qwen4-coder\",\"name\":\"The qwen4-coder\",\"efforts\":[\"low\"],\"roles\":[]}", models[2]);
    // An API connection is named by its account; the model behind it is not taken for the maker's.
    try testing.expectEqualStrings("api-1", models[3].get("account").?.string);
    try testing.expect(models[3].get("note") == null);
    try expectJson(a, "[]", models[3].get("roles").?);

    try expectJson(a, "[{\"agent\":\"claude\",\"model\":\"haiku\"},{\"agent\":\"codex\",\"model\":\"gpt-6.2-sol\"}]", roleOf(r, "軽量作業").get("candidates").?);
    // With nothing to use for a role, it says so with an empty list.
    try expectJson(a, "[]", roleOf(r, "UI・フロントエンド").get("candidates").?);
    // Until the person fixes one, the effort level is the session's to choose.
    const roles = r.get("roles").?.array.items;
    try testing.expectEqual(7, roles.len);
    for (roles) |x| try testing.expectEqualStrings("recommended", x.get("effort").?.string);
    try expectJson(a, "{\"effort\":\"low\"}", roles[0].get("recommended").?);
    try expectJson(a, "{\"effort\":\"medium\",\"hard\":\"xhigh\"}", roles[3].get("recommended").?);
    try testing.expect(roles[5].get("recommended") == null and roles[6].get("recommended") == null);
}

test "the_roster_has_what_the_person_changed_and_the_rest_as_gasho_has_it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .claude, "haiku", &.{}),
        try offer(a, .claude, "opus", &.{ "low", "high" }),
        try offer(a, .codex, "gpt-6.2-sol", &.{ "low", "high" }),
        try api(a, "qwen"),
    };
    const base = try profiles.Guide.init(a, .{});
    const mine = try call.roster(a, &base, &offered, .free);
    const changed = try guideOf(a,
        \\{"models":[{"agent":"claude","model":"haiku","tags":["下調べ"],"note":"うちでは下調べに使う"},
        \\{"agent":"claude","account":"api-1","model":"qwen","tags":["社内"],"note":"社内のモデル"}],
        \\"roles":[{"name":"軽量作業","candidates":[{"agent":"claude","account":"api-1","model":"qwen"},
        \\{"agent":"codex","model":"gpt-6.2-sol","effort":"low"}]},
        \\{"name":"実装","effort":"xhigh"},
        \\{"name":"コード調査","candidates":[{"agent":"claude","model":"haiku"}]},
        \\{"name":"翻訳","effort":"high","candidates":[{"agent":"antigravity","model":"gemini-4-carbon"},
        \\{"agent":"claude","model":"opus","effort":"recommended"}]}]}
    );
    const set = try call.roster(a, &changed, &offered, .free);
    try expectJson(a,
        \\{"role":"軽量作業","effort":"recommended","candidates":[{"agent":"claude","account":"api-1","model":"qwen"},
        \\{"agent":"codex","model":"gpt-6.2-sol","effort":"low"}]}
    , roleOf(set, "軽量作業"));
    // Only its effort level was changed: its models are Gasho's.
    try testing.expectEqualStrings("xhigh", roleOf(set, "実装").get("effort").?.string);
    try testing.expect(json.Value.eql(roleOf(set, "実装").get("candidates").?, roleOf(mine, "実装").get("candidates").?));
    // Only its models were changed: the effort level recommended for the work stays.
    try expectJson(a,
        \\{"role":"コード調査","effort":"recommended","recommended":{"effort":"low"},"candidates":[{"agent":"claude","model":"haiku"}]}
    , roleOf(set, "コード調査"));
    // One of the person's own.
    try expectJson(a,
        \\{"role":"翻訳","effort":"high","candidates":[{"agent":"claude","model":"opus","effort":"recommended"}]}
    , roleOf(set, "翻訳"));
    for ([_][]const u8{ "設計", "設計レビュー", "コードレビュー", "UI・フロントエンド" }) |name| {
        try testing.expect(json.Value.eql(roleOf(set, name), roleOf(mine, name)));
    }

    const before = mine.get("models").?.array.items;
    const after = set.get("models").?.array.items;
    try expectJson(a, "[\"下調べ\"]", after[0].get("tags").?);
    try testing.expectEqualStrings("うちでは下調べに使う", after[0].get("note").?.string);
    for ([_]usize{ 1, 2 }) |i| {
        try testing.expect(json.Value.eql(after[i].get("tags").?, before[i].get("tags").?));
        try testing.expect(json.Value.eql(after[i].get("note").?, before[i].get("note").?));
    }
    try testing.expectEqualStrings("api-1", after[3].get("account").?.string);
    try testing.expectEqualStrings("社内のモデル", after[3].get("note").?.string);
    try expectJson(a, "[\"軽量作業\"]", after[3].get("roles").?);
}

// ---- a daemon ------------------------------------------------------------------------------------------------------

const World = struct {
    t: Test,
    l: *launched.Launched,

    fn init(w: *World, claude_bin: []const u8) !void {
        try w.t.init(.{ .claude_bin = claude_bin });
        errdefer w.t.deinit();
        // What Daemon.start sets up for these parts; destroy takes it down.
        try accounts_area.init(w.t.d);
        try @import("orchestration_area.zig").init(w.t.d);
        w.l = try launched.Launched.create(w.t.c, null, "/nonexistent/gasho-terminal-host");
        w.t.d.session.launched = w.l;
        w.t.c.launched = w.l;
        w.t.d.session.wiring = try wiring.Wiring.create(w.l);
        try w.t.d.session.wiring.?.startScreens();
        w.t.setRefreshed();
    }

    fn deinit(w: *World) void {
        w.t.deinit();
    }

    fn al(w: *World) Allocator {
        return w.t.alloc();
    }

    /// The session SID of Claude Code with the key "k", started with the orchestration tools or not.
    fn session(w: *World, orchestration: bool) !void {
        var m: managed.ManagedSession = .init(SID, "gasho-t-0001", 1, "/work", "作業");
        m.orchestration = orchestration;
        {
            w.l.lock();
            defer w.l.unlock();
            try w.l.managed.add(m);
        }
        try w.l.screens.?.bindKey("k", SID);
    }

    fn set(w: *World, id: []const u8, comptime field: []const u8, value: @FieldType(managed.ManagedSession, field)) void {
        w.l.lock();
        defer w.l.unlock();
        @field(w.l.managed.getPtr(id).?, field) = value;
    }

    /// The answer to a call of `tool` with the key "k": its text, and whether it is an error.
    fn callTool(w: *World, tool: []const u8) !struct { []const u8, bool } {
        const a = w.al();
        var req = try parse(a, "{\"op\":\"orchestration.call\",\"key\":\"k\",\"arguments\":{}}");
        try json.put(a, &req, "tool", .{ .string = tool });
        const r = try call.orchestrationCall(w.t.d, a, req);
        try testing.expect(r.get("ok").?.bool);
        const result = r.get("result").?;
        return .{ result.get("content").?.array.items[0].get("text").?.string, result.get("isError").?.bool };
    }

    /// The models the roster gives, as "agent/model".
    fn rostered(w: *World) ![]const []const u8 {
        const answer = try w.callTool(tools.ROSTER);
        if (answer[1]) {
            std.debug.print("{s}\n", .{answer[0]});
            return error.TestRosterFailed;
        }
        const r = try parse(w.al(), answer[0]);
        var out: std.ArrayList([]const u8) = .empty;
        for (r.get("models").?.array.items) |m| {
            try out.append(w.al(), try std.fmt.allocPrint(w.al(), "{s}/{s}", .{ m.get("agent").?.string, m.get("model").?.string }));
        }
        return out.items;
    }

    fn claude(w: *World, status: p.AgentStatus, plan: []const u8) void {
        w.t.d.can_launch = true;
        w.t.d.claude = .{ .status = status, .subscription_type = plan, .version = "2.1.358" };
    }

    fn accounts(w: *World) *accounts_zig.Accounts {
        return accounts_area.of(w.t.d).?;
    }

    /// The subtask `id` of the session SID, on Claude Code, is in this status.
    fn childIs(w: *World, id: []const u8, status: p.SessionStatus) !void {
        var m: managed.ManagedSession = .init(id, try std.fmt.allocPrint(w.al(), "gasho-t-{s}", .{id}), 2, "/work", "調査");
        m.launched_by = .{ .session_id = SID, .cwd = "/work" };
        m.subtask = .{ .access = .ask, .isolation = .read };
        {
            w.l.lock();
            defer w.l.unlock();
            try w.l.managed.add(m);
        }
        var info = state_zig.newSession(.{ .session_id = id, .cwd = "/work" });
        info.status = status;
        try w.t.trackInfo(info);
    }

    /// The transcript of the session `id`, in the folder of the project /work.
    fn transcript(w: *World, id: []const u8) ![]const u8 {
        try fs.makeDirs(io, try w.t.path("claude/projects/-work", .{}), 0o700);
        return w.t.path("claude/projects/-work/{s}.jsonl", .{id});
    }

    /// Has CHILD end its turn with these lines in its transcript.
    fn childSaid(w: *World, lines: []const []const u8) !void {
        try w.t.write(try w.transcript(CHILD), try joinLines(w.al(), lines));
        try w.childIs(CHILD, .idle);
    }

    fn collected(w: *World, a: Allocator, arguments: []const u8, why: *Why) !json.Value {
        var bad: Why = .{};
        const q = try tools.Collect.read(a, try parse(a, arguments), &bad);
        return collect.collect(w.t.d, a, SID, q, why);
    }

    /// The same, on CHILD alone: what is told of it.
    fn toldOfChild(w: *World, arguments: []const u8) !json.Value {
        var why: Why = .{};
        const r = try w.collected(w.al(), arguments, &why);
        const list = r.get("subtasks").?.array.items;
        try testing.expectEqual(1, list.len);
        return list[0];
    }
};

fn joinLines(a: Allocator, lines: []const []const u8) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (lines) |l| {
        try out.appendSlice(a, l);
        try out.append(a, '\n');
    }
    return out.items;
}

test "only_a_session_started_with_the_orchestration_tools_is_answered" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    // A key that names no session.
    try testing.expect((try w.callTool(tools.ROSTER))[1]);
    // The key of a session without them, which it has for the screen tools: its agent can read it and call the socket.
    try w.session(false);
    const answer = try w.callTool(tools.ROSTER);
    try testing.expect(answer[1]);
    try has(answer[0], "オーケストレーションを使う設定で始まっていません");
    w.set(SID, "orchestration", true);
    try testing.expect(!(try w.callTool(tools.ROSTER))[1]);
}

test "while_the_person_has_switched_orchestration_off_every_call_is_refused_with_that" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    try w.session(true);
    var switched: own.Switched = .{};
    switched.switchOff();
    w.set(SID, "switched", switched);
    for (tools.NAMES) |tool| {
        const answer = try w.callTool(tool);
        try testing.expect(answer[1]);
        try has(answer[0], "オーケストレーションをオフにしました");
        try has(answer[0], "繰り返さず");
    }
    switched.switchOn();
    w.set(SID, "switched", switched);
    try testing.expect(!(try w.callTool(tools.ROSTER))[1]);
}

test "the_models_of_claude_code_are_offered_while_it_is_logged_in_here" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    // Nothing found yet.
    try expectStrings(&.{}, try w.rostered());

    // Its account's list not read yet: the /model picker's names, without Fable on the plan that has not it.
    w.claude(.available, "pro");
    w.t.d.models = .{ .at = 1, .options = &.{ .{ .id = "fable", .name = "fable" }, .{ .id = "opus", .name = "opus" } } };
    // Nothing reads the list: the one asked for says none.
    const picker = try offeredNames(&w);
    try expectStrings(&.{"claude/opus"}, picker);

    // Read: its account's models, but the one that stands for another of them.
    const catalog = try model_catalog.catalog_2_1_353(a);
    var mine: std.ArrayList([]const u8) = .empty;
    for (catalog) |m| if (!std.mem.eql(u8, m.value, "default")) try mine.append(a, try std.fmt.allocPrint(a, "claude/{s}", .{m.value}));
    try w.accounts().setCatalogForTests(accounts_zig.HOME, catalog);
    try expectStrings(mine.items, try w.rostered());

    // An API connection runs with a key of its own: also while Claude Code is logged out.
    var why: Why = .{};
    const conn = try accounts_zig.ApiConn.checked(a, "Local", "https://api.example.com/anthropic", "qwen", null, &why);
    _ = try w.accounts().addApi(a, conn, "sk-gasho-test-key-not-real", &why);
    w.claude(.loginRequired, "pro");
    try expectStrings(&.{"claude/qwen"}, try w.rostered());
    // Not installed: nothing of it.
    w.t.d.claude = null;
    try expectStrings(&.{}, try w.rostered());
}

fn offeredNames(w: *World) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (try call.offered(w.t.d, w.al())) |o| try out.append(w.al(), try std.fmt.allocPrint(w.al(), "{t}/{s}", .{ o.agent, o.model }));
    return out.items;
}

test "the_models_of_claude_code_are_read_for_the_roster_when_they_are_not_known_yet" {
    var tmp: fs.TempDir = try .init(io, testing.allocator, "gasho-roster-");
    defer tmp.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const b = arena.allocator();
    const bin = try std.fs.path.join(b, &.{ tmp.path, "claude" });
    const answer = try std.fs.path.join(b, &.{ tmp.path, "models.jsonl" });
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = answer, .data = try std.fmt.allocPrint(b, "{s}\n", .{try model_catalog.reply(b, model_catalog.MODELS_2_1_353)}) });
    try util.writeProgram(io, bin, try std.fmt.allocPrint(b, "#!/bin/sh\ncase \"$1 $2\" in\n\"auth status\") echo '{{\"loggedIn\":true,\"email\":\"a@example.com\",\"subscriptionType\":\"max\"}}';;\n\"-p --input-format\") read -r line; cat '{s}';;\nesac\n", .{answer}));
    var w: World = undefined;
    try w.init(bin);
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    _ = try w.accounts().refresh(.claude);
    w.claude(.available, "max");
    try testing.expect(try w.accounts().catalog(a, accounts_zig.HOME) == null);
    var mine: std.ArrayList([]const u8) = .empty;
    for (try model_catalog.catalog_2_1_353(a)) |m| if (!std.mem.eql(u8, m.value, "default")) try mine.append(a, try std.fmt.allocPrint(a, "claude/{s}", .{m.value}));
    try expectStrings(mine.items, try w.rostered());
}

test "a_subtask_runs_on_the_first_model_of_its_role_or_on_the_one_it_names_at_the_nearest_effort_level" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .antigravity, "gemini-4-carbon", &.{ "low", "medium", "high" }),
        try offer(a, .claude, "opus", &.{ "low", "medium", "high", "xhigh", "max" }),
        try offer(a, .claude, "haiku", &.{}),
        try offer(a, .codex, "gpt-6.2-sol", &.{ "minimal", "medium", "xhigh", "ultra" }),
        try api(a, "qwen"),
    };
    const guide = try profiles.Guide.init(a, .{});
    // What is asked; the model and the effort level it starts at.
    for ([_]struct { []const u8, []const u8, ?[]const u8 }{
        // A role alone: its first candidate that can be used now.
        .{ "{\"role\":\"UI・フロントエンド\"}", "opus", null },
        .{ "{\"role\":\"UI・フロントエンド\",\"agent\":\"antigravity\",\"effort\":\"high\"}", "gemini-4-carbon", "high" },
        // An agent and a model: that one, whatever the role says of it. It has no effort levels: none is set.
        .{ "{\"agent\":\"claude\",\"model\":\"haiku\",\"role\":\"設計\",\"effort\":\"max\"}", "haiku", null },
        // The nearest level below the one asked for, else the lowest.
        .{ "{\"agent\":\"antigravity\",\"model\":\"gemini-4-carbon\",\"effort\":\"max\"}", "gemini-4-carbon", "high" },
        .{ "{\"agent\":\"antigravity\",\"model\":\"gemini-4-carbon\",\"effort\":\"xhigh\"}", "gemini-4-carbon", "high" },
        .{ "{\"agent\":\"antigravity\",\"model\":\"gemini-4-carbon\",\"effort\":\"low\"}", "gemini-4-carbon", "low" },
        .{ "{\"agent\":\"codex\",\"model\":\"gpt-6.2-sol\",\"effort\":\"max\"}", "gpt-6.2-sol", "xhigh" },
        .{ "{\"agent\":\"codex\",\"model\":\"gpt-6.2-sol\",\"effort\":\"high\"}", "gpt-6.2-sol", "medium" },
        .{ "{\"agent\":\"codex\",\"model\":\"gpt-6.2-sol\",\"effort\":\"low\"}", "gpt-6.2-sol", "minimal" },
        // An API connection, by its account.
        .{ "{\"account\":\"api-1\",\"effort\":\"high\"}", "qwen", null },
    }) |x| {
        var why: Why = .{};
        const got = try pick(a, x[0], &guide, &offered, &why);
        try testing.expect(got.fixed == null);
        try testing.expectEqualStrings(x[1], got.offer.model);
        try testing.expectEqualDeep(x[2], got.effort);
    }
    for ([_]struct { []const u8, []const u8 }{
        .{ "{}", "role か" },
        .{ "{\"agent\":\"claude\"}", "role か" },
        .{ "{\"model\":\"opus\"}", "agent と一緒に" },
        .{ "{\"agent\":\"codex\",\"model\":\"opus\"}", "opus" },
        // Its API's model is not Claude Code's own.
        .{ "{\"agent\":\"claude\",\"model\":\"qwen\"}", "qwen" },
        .{ "{\"account\":\"api-2\"}", "api-2" },
        .{ "{\"agent\":\"codex\",\"account\":\"api-1\"}", "api-1" },
        .{ "{\"role\":\"作文\"}", "この役割はありません：作文" },
        // Also when it names its model: the role can fix its effort level.
        .{ "{\"role\":\"作文\",\"agent\":\"claude\",\"model\":\"opus\"}", "作文" },
        .{ "{\"role\":\"軽量作業\",\"agent\":\"qwen\"}", "軽量作業" },
        .{ "{\"role\":\"実装\",\"effort\":\"ultra\"}", "ultra" },
    }) |x| try has(try refused(a, x[0], &guide, &offered), x[1]);
}

test "without_an_effort_level_asked_for_or_fixed_a_model_is_given_the_one_known_as_its_own" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var opus = try offer(a, .claude, "opus", &.{ "low", "medium", "high" });
    opus.default_effort = "medium";
    const guide = try guideOf(a, "{\"roles\":[{\"name\":\"実装\",\"effort\":\"high\"}]}");
    for ([_]struct { []const u8, []const u8 }{
        .{ "{\"agent\":\"claude\",\"model\":\"opus\"}", "medium" },
        .{ "{\"role\":\"UI・フロントエンド\"}", "medium" },
        .{ "{\"role\":\"UI・フロントエンド\",\"effort\":\"low\"}", "low" },
        // The one recommended for the work goes before it.
        .{ "{\"role\":\"コード調査\"}", "low" },
        .{ "{\"role\":\"実装\"}", "high" },
    }) |x| {
        var why: Why = .{};
        try testing.expectEqualStrings(x[1], (try pick(a, x[0], &guide, &.{opus}, &why)).effort.?);
    }
}

test "a_subtask_starts_at_the_effort_level_recommended_for_its_role_unless_another_is_asked_for_or_fixed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const all: []const []const u8 = &.{ "low", "medium", "high", "xhigh", "max" };
    const offered = [_]Offer{
        try offer(a, .claude, "opus", all),
        try offer(a, .codex, "gpt-6.3-astra", all),
        try offer(a, .codex, "gpt-6.2-sol", &.{ "low", "high" }),
        try offer(a, .antigravity, "gemini-4-neon", &.{ "low", "medium", "high", "xhigh" }),
    };
    const base = try profiles.Guide.init(a, .{});
    // Its models alone changed, its level fixed, and a role of the person's own.
    const set = try guideOf(a,
        \\{"roles":[{"name":"実装","candidates":[{"agent":"codex","model":"gpt-6.2-sol"}]},{"name":"設計","effort":"low"},
        \\{"name":"翻訳","candidates":[{"agent":"claude","model":"opus"}]}]}
    );
    for ([_]struct { *const profiles.Guide, []const u8, []const u8, ?[]const u8 }{
        .{ &base, "{\"role\":\"コード調査\"}", "opus", "low" },
        .{ &base, "{\"role\":\"設計\"}", "gemini-4-neon", "high" },
        .{ &base, "{\"role\":\"設計レビュー\"}", "gpt-6.3-astra", "medium" },
        .{ &base, "{\"role\":\"実装\"}", "opus", "medium" },
        .{ &base, "{\"role\":\"コードレビュー\"}", "gpt-6.3-astra", "medium" },
        .{ &base, "{\"role\":\"実装\",\"effort\":\"xhigh\"}", "opus", "xhigh" },
        // The nearest its model has.
        .{ &set, "{\"role\":\"実装\"}", "gpt-6.2-sol", "low" },
        .{ &set, "{\"role\":\"設計\"}", "gemini-4-neon", "low" },
        .{ &set, "{\"role\":\"翻訳\"}", "opus", null },
    }) |x| {
        var why: Why = .{};
        const got = try pick(a, x[1], x[0], &offered, &why);
        try testing.expectEqualStrings(x[2], got.offer.model);
        try testing.expectEqualDeep(x[3], got.effort);
    }
}

test "a_role_without_candidates_is_told_as_one_that_no_model_can_be_used_for_and_the_others_go_on" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{try offer(a, .claude, "opus", &.{ "low", "high" })};
    const guide = try guideOf(a, "{\"roles\":[{\"name\":\"翻訳\",\"effort\":\"high\"},{\"name\":\"要約\",\"candidates\":[]},{\"name\":\"設計レビュー\",\"candidates\":[]}]}");
    const r = try call.roster(a, &guide, &offered, .free);
    for ([_][]const u8{ "翻訳", "要約", "設計レビュー" }) |name| {
        try expectJson(a, "[]", roleOf(r, name).get("candidates").?);
        const e = try refused(a, try std.fmt.allocPrint(a, "{{\"role\":\"{s}\"}}", .{name}), &guide, &offered);
        try has(e, name);
        try has(e, "いま使えるモデルがありません");
    }
    var why: Why = .{};
    try testing.expectEqualStrings("opus", (try pick(a, "{\"role\":\"実装\"}", &guide, &offered, &why)).offer.model);
    // The effort level of such a role holds for a model the call names itself.
    const named = try pick(a, "{\"role\":\"翻訳\",\"agent\":\"claude\",\"model\":\"opus\",\"effort\":\"low\"}", &guide, &offered, &why);
    try testing.expectEqualStrings("high", named.effort.?);
}

test "an_effort_level_the_person_fixed_goes_before_the_one_asked_for_and_recommended_leaves_it_to_the_call" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .claude, "opus", &.{ "low", "medium", "high", "xhigh", "max" }),
        try offer(a, .claude, "haiku", &.{}),
        try offer(a, .codex, "gpt-6.2-sol", &.{ "low", "medium", "high" }),
        try offer(a, .antigravity, "gemini-4-carbon", &.{ "low", "medium", "high" }),
        try offer(a, .qwen, "qwen4-coder", &.{ "none", "low", "high" }),
    };
    const guide = try guideOf(a,
        \\{"roles":[{"name":"実装","effort":"xhigh"},
        \\{"name":"コードレビュー","effort":"high","candidates":[{"agent":"claude","model":"opus","effort":"recommended"},
        \\{"agent":"codex","model":"gpt-6.2-sol","effort":"max"},{"agent":"antigravity","model":"gemini-4-carbon"}]},
        \\{"name":"軽量作業","effort":"none","candidates":[{"agent":"codex","model":"gpt-6.2-sol"},
        \\{"agent":"qwen","model":"qwen4-coder"},{"agent":"claude","model":"haiku"}]}]}
    );
    // What is asked for; the level it starts at, and the one the person fixed.
    for ([_]struct { []const u8, ?[]const u8, ?[]const u8 }{
        .{ "{\"role\":\"実装\"}", "xhigh", "xhigh" },
        .{ "{\"role\":\"実装\",\"effort\":\"low\"}", "xhigh", "xhigh" },
        // The nearest its model has.
        .{ "{\"role\":\"実装\",\"agent\":\"antigravity\",\"effort\":\"low\"}", "high", "xhigh" },
        // The role's also on a model the call names itself, and none without the role.
        .{ "{\"role\":\"実装\",\"agent\":\"claude\",\"model\":\"opus\",\"effort\":\"low\"}", "xhigh", "xhigh" },
        .{ "{\"agent\":\"claude\",\"model\":\"opus\",\"effort\":\"low\"}", "low", null },
        // The candidate's goes before the role's, "recommended" too.
        .{ "{\"role\":\"コードレビュー\",\"effort\":\"low\"}", "low", null },
        .{ "{\"role\":\"コードレビュー\"}", "medium", null },
        .{ "{\"role\":\"コードレビュー\",\"agent\":\"codex\",\"effort\":\"low\"}", "high", "max" },
        .{ "{\"role\":\"コードレビュー\",\"agent\":\"antigravity\",\"effort\":\"low\"}", "high", "high" },
        // Thinking off, on a model that has it, on one that can only think little, and on one without levels.
        .{ "{\"role\":\"軽量作業\",\"agent\":\"qwen\",\"effort\":\"max\"}", "none", "none" },
        .{ "{\"role\":\"軽量作業\",\"effort\":\"max\"}", "low", "none" },
        .{ "{\"role\":\"軽量作業\",\"agent\":\"claude\"}", null, "none" },
    }) |x| {
        var why: Why = .{};
        const got = try pick(a, x[0], &guide, &offered, &why);
        try testing.expectEqualDeep(x[1], got.effort);
        const fixed: ?[]const u8 = if (got.fixed) |e| @tagName(e) else null;
        try testing.expectEqualDeep(x[2], fixed);
    }
}

fn rosterRoles(w: *World) ![]const []const u8 {
    const answer = try w.callTool(tools.ROSTER);
    try testing.expect(!answer[1]);
    const r = try parse(w.al(), answer[0]);
    var out: std.ArrayList([]const u8) = .empty;
    for (r.get("roles").?.array.items) |x| try out.append(w.al(), x.get("role").?.string);
    return out.items;
}

test "the_roster_goes_by_the_settings_sent_last_until_the_gasho_server_connects_again" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    // None sent yet.
    const mine = try rosterRoles(&w);
    try testing.expectEqual(7, mine.len);
    const more = try parse(a, "{\"roles\":[{\"name\":\"翻訳\",\"candidates\":[{\"agent\":\"claude\",\"model\":\"opus\"}]}]}");
    try w.t.fromHub(.{ .type = "orchestration.settings", .settings = more });
    try expectStrings(try std.mem.concat(a, []const u8, &.{ mine, &.{"翻訳"} }), try rosterRoles(&w));
    try w.t.fromHub(.{ .type = "orchestration.settings", .settings = json.empty_object });
    try expectStrings(mine, try rosterRoles(&w));
    try w.t.fromHub(.{ .type = "orchestration.settings", .settings = more });
    w.t.d.onReady();
    try expectStrings(mine, try rosterRoles(&w));
}

test "a_subtasks_worktree_has_a_name_that_git_and_every_file_system_take_and_its_message_is_no_command" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_]struct { []const u8, []const u8 }{
        .{ "Fix the parser!", "fix-the-parser-" },
        .{ "../../etc/passwd", "etc-passwd-" },
        .{ "--force", "force-" },
        .{ "画面の部品", "subtask-" },
        .{ "", "subtask-" },
    }) |x| {
        const n = try delegate.folderName(a, io, x[0]);
        try testing.expect(std.mem.startsWith(u8, n, x[1]));
        for (n) |c| try testing.expect(std.ascii.isAlphanumeric(c) or c == '-');
        try testing.expect(!std.mem.eql(u8, n, try delegate.folderName(a, io, x[0])));
    }
    var longest: std.ArrayList(u8) = .empty;
    for (0..40) |_| try longest.appendSlice(a, "long ");
    try testing.expect((try delegate.folderName(a, io, longest.items)).len < 60);
    for ([_]struct { delegate.Place, []const u8 }{
        .{ .shared, "ファイルは変えないでください。ここは任せた側と同じフォルダーで" },
        .{ .other, "ファイルは変えないでください。ここは任せた側とは別のフォルダーで" },
        .{ .{ .worktree = .{ .branch = "fix-1", .commits = true } }, "ブランチ fix-1）。変更はこの中だけで行い、終わったらコミットしてください" },
        .{ .{ .worktree = .{ .branch = "fix-1", .commits = false } }, "ブランチ fix-1）。変更はこの中だけで行い、コミットはしないでください" },
    }) |x| {
        const m = try delegate.message(a, "!rm -rf .", x[0]);
        try testing.expect(std.mem.startsWith(u8, m, "Gasho の別のセッションから") and std.mem.endsWith(u8, m, "\n\n!rm -rf ."));
        try has(m, x[1]);
    }
}

test "only_a_session_that_leaves_its_folder_without_asking_gives_subtasks_in_another" {
    for ([_]p.AgentKind{ .claude, .codex, .antigravity }) |agent| {
        for ([_]own.Access{ .read, .ask, .edit, .auto }) |level| {
            var giver: delegate.Giver = .{ .at = .{ .session_id = SID, .cwd = "/w" }, .agent = agent, .access = level };
            try testing.expectEqual(level == .auto and agent != .antigravity, giver.leavesItsFolder());
            // One that went on with the work of another agent's.
            giver.foreign = true;
            try testing.expect(!giver.leavesItsFolder());
        }
    }
}

test "codex_is_given_another_folder_only_where_it_can_be_kept_from_the_settings_there" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    const sub: own.Subtask = .{ .access = .auto, .isolation = .read, .foreign = true, .elsewhere = true };
    for ([_]bool{ false, true }) |codex_acp| {
        var why: Why = .{};
        _ = try settings.set(a, io, w.t.dir, settings.codex_acp, codex_acp, &why);
        const kept = try delegate.keptFrom(w.t.d, a, sub, .codex, w.t.dir);
        try testing.expectEqual(codex_acp, if (kept) |x| std.mem.find(u8, x, "codex-acp") != null else false);
    }
}

test "how_a_subtask_goes_is_told_by_what_it_asks_its_status_and_what_was_said_last" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const Expected = struct { []const u8, ?std.meta.Tag(collect.State), []const u8 };
    const request = "{{\"status\":\"waiting\",\"permissionRequests\":[{{\"id\":\"p\",\"toolName\":\"Bash\",\"input\":\"{{}}\",\"at\":1,{s}}}]}}";
    for ([_]Expected{
        .{ "{}", null, "" },
        .{ "{\"status\":\"busy\"}", .working, "" },
        .{ "{\"status\":\"unknown\"}", .working, "" },
        // An input not typed yet, and a turn that goes on by itself.
        .{ "{\"pendingInputs\":1}", .working, "" },
        .{ "{\"awaiting\":{\"for\":\"CI\",\"then\":\"直す\",\"at\":1}}", .working, "" },
        .{ "{\"status\":\"waiting\",\"waitingFor\":\"input needed\"}", .waiting, "input needed" },
        .{ try std.fmt.allocPrint(a, request, .{"\"summary\":\"cargo test\""}), .waiting, "Bash を使う許可を求めています：cargo test" },
        .{ try std.fmt.allocPrint(a, request, .{"\"plan\":\"1. 直す\""}), .waiting, "計画の承認を求めています" },
        .{ try std.fmt.allocPrint(a, request, .{"\"questions\":[{\"question\":\"どちらにしますか？\",\"header\":\"h\",\"multiSelect\":false,\"options\":[]}]"}), .waiting, "質問：どちらにしますか？" },
    }) |x| {
        var v = try parse(a, "{\"sessionId\":\"c\",\"cwd\":\"/w\",\"status\":\"idle\",\"prLinks\":[],\"rcMode\":\"none\"}");
        const more = try parse(a, x[0]);
        for (more.object.keys(), more.object.values()) |k, val| try json.put(a, &v, k, val);
        const got = try collect.stateOfInfo(a, try codec.fromJson(p.SessionInfo, a, v));
        const tag: ?std.meta.Tag(collect.State) = if (got) |s| std.meta.activeTag(s) else null;
        try testing.expectEqual(x[1], tag);
        if (tag == .waiting) try testing.expectEqualStrings(x[2], got.?.waiting);
    }

    const roles = [_][]const u8{ "user", "assistant", "user" };
    var said: [3]Message = undefined;
    for (roles, &said) |r, *m| m.* = .{ .id = null, .role = r, .text = try std.fmt.allocPrint(a, "{s} の発言", .{r}), .at = null };
    const done = collect.stateBy(said[0..2], 0, 1_000_000);
    try testing.expectEqualStrings("assistant の発言", done.done);
    // Its turn may be about to start; after a while it has stopped.
    for ([_][]const Message{ &.{}, said[0..1], &said }) |list| {
        try testing.expect(collect.stateBy(list, 990_000, 1_000_000) == .working);
        try testing.expect(collect.stateBy(list, 900_000, 1_000_000) == .failed);
    }
}

test "a_subtask_that_failed_after_its_call_was_answered_is_told_once_by_the_next_collect" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    const subtasks = &state.of(w.t.d).?.subtasks;
    const number = try subtasks.begin(SID, "遅い起動");
    _ = try subtasks.begin("another", "ほかのセッションの");
    var why: Why = .{};
    try expectJson(a, "[{\"name\":\"遅い起動\",\"status\":\"working\"}]", (try w.collected(a, "{\"waitSeconds\":0}", &why)).get("subtasks").?);
    _ = try subtasks.end(a, number, "起動できませんでした。");
    try expectJson(a, "[{\"name\":\"遅い起動\",\"status\":\"failed\",\"error\":\"起動できませんでした。\"}]", (try w.collected(a, "{\"waitSeconds\":30}", &why)).get("subtasks").?);
    try expectJson(a, "[]", (try w.collected(a, "{\"waitSeconds\":30}", &why)).get("subtasks").?);
}

const MIN: i64 = 60_000;

/// The week of `models` (all of the plan's, or a family's), used to `percent` and reset at `resets_at`.
fn week(models: limits.Models, percent: f64, resets_at: i64) limits.Window {
    return .{
        .name = if (models == .family) models.family else null,
        .models = models,
        .minutes = 7 * 24 * 60,
        .percent = percent,
        .resets_at = resets_at,
    };
}

/// A limit of each model named: how it is under it, and when that is reset.
const Limited = struct {
    const Entry = struct { []const u8, p.OrchestrationLimitKind, ?i64 };
    of: []const Entry,

    fn on(s: *const Limited) call.LimitOn {
        return .{ .ctx = s, .at = at };
    }

    fn at(ctx: ?*const anyopaque, _: Allocator, o: Offer) Allocator.Error!?p.OrchestrationLimit {
        const s: *const Limited = @ptrCast(@alignCast(ctx.?));
        for (s.of) |e| {
            if (!std.mem.eql(u8, e[0], o.model)) continue;
            var w = week(.all, 93.0, 0);
            w.resets_at = e[2];
            return w.told(o.agent, accounts_zig.HOME, e[1]);
        }
        return null;
    }
};

test "a_role_passes_over_the_models_under_a_usage_limit_and_says_which_and_why" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .claude, "opus", &.{ "low", "medium", "high" }),
        try offer(a, .codex, "gpt-6.3-astra", &.{"medium"}),
        try offer(a, .antigravity, "gemini-4-carbon", &.{"low"}),
        try offer(a, .antigravity, "gemini-4-neon", &.{"high"}),
    };
    const guide = try profiles.Guide.init(a, .{});
    const near: Limited = .{ .of = &.{ .{ "opus", .near, 9_000 }, .{ "gpt-6.3-astra", .reached, 5_000 } } };
    const role = try taskOf(a, "{\"role\":\"実装\"}");
    var why: Why = .{};
    var got = try delegate.pick(a, role, &guide, &offered, &.{}, near.on(), &why);
    // At the effort level of its own nearest to the one recommended for the work.
    try testing.expectEqualStrings("gemini-4-carbon", got.offer.model);
    try testing.expectEqualStrings("low", got.effort.?);
    try testing.expectEqual(2, got.rerouted.len);
    try testing.expect(call.sameModel(got.rerouted[0].from, offered[0].modelOf()) and got.rerouted[0].limit.kind == .near);
    try testing.expect(call.sameModel(got.rerouted[1].from, offered[1].modelOf()) and got.rerouted[1].limit.kind == .reached);
    try testing.expect(got.limit == null);

    // The candidates of the agent that the call names, and the first free one: nothing was passed over.
    got = try delegate.pick(a, try taskOf(a, "{\"role\":\"実装\",\"agent\":\"antigravity\"}"), &guide, &offered, &.{}, near.on(), &why);
    try testing.expectEqualStrings("gemini-4-carbon", got.offer.model);
    try testing.expectEqual(0, got.rerouted.len);

    // Those it was given to already are not tried again.
    const tried = [_]p.OrchestrationModel{ offered[0].modelOf(), offered[2].modelOf() };
    got = try delegate.pick(a, role, &guide, &offered, &tried, near.on(), &why);
    try testing.expectEqualStrings("gemini-4-neon", got.offer.model);
    try testing.expectEqual(1, got.rerouted.len);
    try testing.expectEqualStrings("gpt-6.3-astra", got.rerouted[0].from.model);

    // The roster says it of each role's candidates.
    const r = try call.roster(a, &guide, &offered, near.on());
    const told = roleOf(r, "実装").get("candidates").?.array.items;
    try has(told[0].get("limit").?.string, "93%");
    try has(told[1].get("limit").?.string, "上限に達しています");
    try testing.expect(told[2].get("limit") == null);
}

test "with_every_model_of_a_role_under_a_limit_the_one_reset_first_is_told_with_when" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{
        try offer(a, .claude, "opus", &.{}),
        try offer(a, .antigravity, "gemini-4-carbon", &.{}),
        try offer(a, .antigravity, "gemini-4-neon", &.{}),
    };
    const guide = try profiles.Guide.init(a, .{});
    const role = try taskOf(a, "{\"role\":\"実装\"}");
    const first: i64 = 1_790_000_000_000;
    const later: i64 = 1_790_100_000_000;
    var why: Why = .{};
    const some: Limited = .{ .of = &.{ .{ "opus", .near, later }, .{ "gemini-4-carbon", .reached, null }, .{ "gemini-4-neon", .reached, first } } };
    try testing.expectError(error.Failed, delegate.pick(a, role, &guide, &offered, &.{}, some.on(), &why));
    const when = (try limits.localTime(a, first)).?;
    try has(why.text, try std.fmt.allocPrint(a, "いちばん早くリセットされるのは Antigravity の gemini-4-neon（{s}）", .{when}));
    // Why each is not used.
    try has(why.text, "93%");
    try has(why.text, "Claude Code の opus：");
    try has(why.text, "gemini-4-carbon：");
    const all: Limited = .{ .of = &.{ .{ "opus", .reached, null }, .{ "gemini-4-carbon", .reached, null }, .{ "gemini-4-neon", .reached, null } } };
    try testing.expectError(error.Failed, delegate.pick(a, role, &guide, &offered, &.{}, all.on(), &why));
    try has(why.text, "分かりません");
}

test "a_model_the_call_names_is_not_changed_for_another_and_its_limit_is_told" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const offered = [_]Offer{ try offer(a, .claude, "opus", &.{}), try offer(a, .antigravity, "gemini-4-carbon", &.{}) };
    const guide = try profiles.Guide.init(a, .{});
    for ([_][]const u8{
        "{\"agent\":\"claude\",\"model\":\"opus\"}",
        "{\"agent\":\"claude\",\"model\":\"opus\",\"role\":\"実装\"}",
    }) |more| {
        const asked = try taskOf(a, more);
        var why: Why = .{};
        // Near it, it can still do the work.
        const near: Limited = .{ .of = &.{.{ "opus", .near, 1_790_000_000_000 }} };
        const got = try delegate.pick(a, asked, &guide, &offered, &.{}, near.on(), &why);
        try testing.expectEqualStrings("opus", got.offer.model);
        try testing.expectEqual(0, got.rerouted.len);
        try testing.expectEqual(p.OrchestrationLimitKind.near, got.limit.?.kind);
        const reached: Limited = .{ .of = &.{.{ "opus", .reached, 1_790_000_000_000 }} };
        try testing.expectError(error.Failed, delegate.pick(a, asked, &guide, &offered, &.{}, reached.on(), &why));
        try has(why.text, "上限に達しています（リセット：");
        try has(why.text, "ほかのモデルには替えていません");
    }
}

const PLAN: known.Plan = .{ .agent = .claude, .account = accounts_zig.HOME };

const Held = struct { p.OrchestrationLimitKind, ?f64 };

fn heldBy(k: *known.Known, a: Allocator, model: []const u8, from: i64, now: i64) !?Held {
    const l = try k.on(a, PLAN, model, model, from, now) orelse return null;
    return .{ l.kind, l.percent };
}

test "what_is_known_of_a_plan_holds_until_it_is_reset_or_old_and_nothing_known_is_nothing_against_it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var k: known.Known = .{ .gpa = testing.allocator, .io = io };
    defer k.deinit();
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "opus", 90, 0));

    const opus: limits.Models = .{ .family = "Opus" };
    try k.told(PLAN, &.{week(opus, 93.0, 1000 * MIN)}, 0);
    const near: ?Held = .{ .near, 93.0 };
    try testing.expectEqualDeep(near, try heldBy(&k, a, "opus", 90, MIN));
    // By the share the person set, of another model, and of another account.
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "opus", 94, MIN));
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "sonnet", 90, MIN));
    try testing.expect(try k.on(a, .{ .agent = .claude, .account = "acc-2" }, "opus", "opus", 90, MIN) == null);
    // Read too long ago to go by; and reset since.
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "opus", 90, 6 * MIN));
    try k.told(PLAN, &.{week(opus, 93.0, 2 * MIN)}, 0);
    try testing.expectEqualDeep(near, try heldBy(&k, a, "opus", 90, MIN));
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "opus", 90, 2 * MIN));

    // One that a session stopped at: whatever was read since, until it is reset.
    try k.stoppedAt(PLAN, week(opus, 100.0, 60 * MIN), 0);
    try k.told(PLAN, &.{}, 58 * MIN);
    try testing.expectEqual(p.OrchestrationLimitKind.reached, (try heldBy(&k, a, "opus", 90, 59 * MIN)).?[0]);
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "opus", 90, 60 * MIN));
    // For an hour when nothing tells when that is.
    var untold = week(opus, 100.0, 0);
    untold.resets_at = null;
    try k.stoppedAt(PLAN, untold, 100 * MIN);
    try testing.expect(try heldBy(&k, a, "opus", 90, 159 * MIN) != null);
    try testing.expectEqual(@as(?Held, null), try heldBy(&k, a, "opus", 90, 160 * MIN));
}

test "a_window_read_as_used_up_is_one_that_is_reached_and_goes_before_those_that_are_near" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var k: known.Known = .{ .gpa = testing.allocator, .io = io };
    defer k.deinit();
    const spent = week(.all, 100.0, 60 * MIN);
    for ([_]struct { []const limits.Window, p.OrchestrationLimitKind, i64 }{
        .{ &.{week(.all, 99.9, 60 * MIN)}, .near, 60 * MIN },
        .{ &.{spent}, .reached, 60 * MIN },
        // Though the one that is near is reset later; and of two that are reached, the one reset last.
        .{ &.{ spent, week(.all, 95.0, 900 * MIN) }, .reached, 60 * MIN },
        .{ &.{ spent, week(.all, 100.0, 900 * MIN) }, .reached, 900 * MIN },
    }) |x| {
        try k.told(PLAN, x[0], 0);
        const l = (try k.on(a, PLAN, "opus", "opus", 90, MIN)).?;
        try testing.expectEqual(x[1], l.kind);
        try testing.expectEqual(@as(?i64, x[2]), l.resets_at);
    }
}

test "a_plan_is_read_again_only_after_a_while_also_when_it_did_not_answer" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var k: known.Known = .{ .gpa = testing.allocator, .io = io };
    defer k.deinit();
    const agy: known.Plan = .{ .agent = .antigravity, .account = accounts_zig.HOME };
    const asked = [_]known.Plan{ PLAN, agy, PLAN };
    const start: i64 = 1_790_000_000_000;
    const first = try k.due(a, &asked, start);
    try testing.expectEqual(2, first.len);
    try testing.expect(first[0].eql(PLAN) and first[1].eql(agy));
    try testing.expectEqual(0, (try k.due(a, &asked, start + MIN)).len);
    // The screen read one of them meanwhile.
    try k.told(PLAN, &.{}, start + 4 * MIN);
    const second = try k.due(a, &asked, start + 5 * MIN);
    try testing.expectEqual(1, second.len);
    try testing.expect(second[0].eql(agy));
    const third = try k.due(a, &asked, start + 9 * MIN);
    try testing.expectEqual(1, third.len);
    try testing.expect(third[0].eql(PLAN));
}

// ---- what is read from the transcripts -------------------------------------------------------------------------------

const USER = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"調べて\"}}";

const Looked = struct {
    hit: ?limits.Hit = null,
    failed: bool = false,

    fn run(l: *Looked, d: *@import("../core/daemon.zig").Daemon, a: Allocator) Io.Cancelable!void {
        l.hit = reroute.limitHit(d, a, SID, true) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {
                l.failed = true;
                return;
            },
        };
    }
};

test "what_a_turn_of_claude_code_stopped_at_is_read_from_its_transcript_also_when_that_is_written_late" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    try w.t.track(SID, "/work");
    const file = try w.transcript(SID);
    try w.t.write(file, USER ++ "\n");
    try testing.expect(try reroute.limitHit(w.t.d, a, SID, false) == null);

    const head = "{\"type\":\"assistant\",\"isApiErrorMessage\":true,\"error\":\"rate_limit\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"API Error: Request rejected (429)\"}]}";
    // The hook is run before the line is there.
    var looked: Looked = .{};
    var reads: Io.Group = .init;
    defer reads.cancel(io);
    var inner: std.heap.ArenaAllocator = .init(testing.allocator);
    defer inner.deinit();
    try reads.concurrent(io, Looked.run, .{ &looked, w.t.d, inner.allocator() });
    try io.sleep(.fromMilliseconds(100), .awake);
    try w.t.write(file, USER ++ "\n" ++ head ++ ",\"apiError\":\"usage_limit_reached\",\"apiErrorParams\":{\"rate_limit_info\":{\"status\":\"rejected\",\"resetsAt\":1790000000,\"rateLimitType\":\"five_hour\"}}}\n");
    try reads.await(io);
    try testing.expect(!looked.failed);
    try testing.expectEqual(@as(?i64, 1_790_000_000_000), looked.hit.?.resets_at);

    // Too many requests at a time: a failure like any other.
    try w.t.write(file, USER ++ "\n" ++ head ++ "}\n");
    try testing.expect(try reroute.limitHit(w.t.d, a, SID, true) == null);
}

fn textLine(a: Allocator, role: []const u8, text: []const u8) ![]const u8 {
    return blockLine(a, role, try json.from(a, .{ .type = @as([]const u8, "text"), .text = text }));
}

fn blockLine(a: Allocator, role: []const u8, block: json.Value) ![]const u8 {
    var content: json.Array = .empty;
    try content.append(a, block);
    var message: json.Value = json.empty_object;
    try json.put(a, &message, "role", .{ .string = role });
    try json.put(a, &message, "content", .{ .array = content });
    var out: json.Value = json.empty_object;
    try json.put(a, &out, "type", .{ .string = role });
    try json.put(a, &out, "message", message);
    return json.stringifyAlloc(a, out);
}

fn errorLine(a: Allocator) ![]const u8 {
    var v = try parse(a, try textLine(a, "assistant", "API Error: 529 Overloaded"));
    try json.put(a, &v, "isApiErrorMessage", .{ .bool = true });
    return json.stringifyAlloc(a, v);
}

test "a_turn_of_claude_code_that_ended_with_an_error_has_failed_with_what_it_had_said_until_the_next_one_ends" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    try w.t.track(SID, "/work");
    const file = try w.transcript(SID);
    const info = try w.t.infoOf(SID);
    const user = try textLine(a, "user", "調べて");
    const begun = try textLine(a, "assistant", "途中まで調べました。");
    const failed = try errorLine(a);
    for ([_]struct { []const []const u8, ?[]const u8 }{
        .{ &.{ user, failed }, null },
        .{ &.{ user, begun, failed }, "途中まで調べました。" },
    }) |x| {
        try w.t.write(file, try joinLines(a, x[0]));
        const got = try collect.stateAtEnd(w.t.d, a, info);
        try testing.expect(got == .cut);
        try has(got.cut.why, "API Error: 529 Overloaded");
        try testing.expectEqualDeep(x[1], got.cut.until_then);
    }
    const next = try textLine(a, "user", "続けて");
    const end = try textLine(a, "assistant", "調べおわりました。");
    try w.t.write(file, try joinLines(a, &.{ user, begun, failed, next, end }));
    try testing.expectEqualStrings("調べおわりました。", (try collect.stateAtEnd(w.t.d, a, info)).done);
}

/// A turn of Claude Code that says something, uses a tool, and then says `last`.
fn turnEndingWith(a: Allocator, last: []const u8) ![]const []const u8 {
    return a.dupe([]const u8, &.{
        try textLine(a, "user", "調べて"),
        try textLine(a, "assistant", "入口から読みます。"),
        try blockLine(a, "assistant", try parse(a, "{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Read\",\"input\":{}}")),
        try blockLine(a, "user", try parse(a, "{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"content\":\"fn main() {}\"}")),
        try textLine(a, "assistant", last),
    });
}

/// The byte where the character `n` of `s` starts.
fn charAt(s: []const u8, n: usize) usize {
    var end: usize = 0;
    var left = n;
    while (end < s.len and left > 0) : (left -= 1) {
        end += 1;
        while (end < s.len and s[end] & 0xc0 == 0x80) end += 1;
    }
    return end;
}

fn chars(s: []const u8) usize {
    return std.unicode.utf8CountCodepoints(s) catch unreachable;
}

/// A text of `n` characters, no part of which is in it twice.
fn long(a: Allocator, n: usize) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i * 6 < n) : (i += 1) try out.appendSlice(a, try std.fmt.allocPrint(a, "{d:0>5}、", .{i}));
    return out.items[0..charAt(out.items, n)];
}

/// The arguments that what is told of a subtask says to read its reply on with; none once it was read to its end.
fn readsOn(t: json.Value) ?[]const u8 {
    const said = (t.get("replyCut") orelse return null).string;
    const from = std.mem.findScalar(u8, said, '{').?;
    const to = std.mem.findScalarLast(u8, said, '}').?;
    return said[from .. to + 1];
}

/// The whole reply of CHILD, of which `first` was told, by the calls that each answer says.
fn readWhole(w: *World, first: json.Value) ![]const u8 {
    const a = w.al();
    var next = readsOn(first);
    const until: usize = @intCast((try parse(a, next.?)).get("replyFrom").?.int);
    const reply = first.get("reply").?.string;
    var whole: std.ArrayList(u8) = .empty;
    try whole.appendSlice(a, reply[0..charAt(reply, until)]);
    while (next) |arguments| {
        try expectJson(a, "[\"" ++ CHILD ++ "\"]", (try parse(a, arguments)).get("sessions").?);
        const t = try w.toldOfChild(arguments);
        try testing.expectEqualStrings(first.get("status").?.string, t.get("status").?.string);
        const more = t.get("reply").?.string;
        try testing.expect(more.len > 0);
        try whole.appendSlice(a, more);
        next = readsOn(t);
    }
    return whole.items;
}

test "a_long_reply_is_told_with_its_beginning_and_its_end_and_is_read_whole_by_the_calls_the_answers_say" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    const whole = try long(a, 30_000);
    try w.childSaid(try turnEndingWith(a, whole));

    const first = try w.toldOfChild("{\"sessions\":[\"s-2\"]}");
    try testing.expectEqualStrings("done", first.get("status").?.string);
    const reply = first.get("reply").?.string;
    try testing.expect(std.mem.startsWith(u8, reply, whole[0..charAt(whole, 1_000)]));
    try testing.expect(std.mem.endsWith(u8, reply, whole[charAt(whole, 29_000)..]));
    try has(reply, "18000 文字を省いています");
    try testing.expect(std.mem.find(u8, first.get("replyCut").?.string, "長く読めます") == null);
    try testing.expectEqualStrings(whole, try readWhole(&w, first));
}

test "a_reply_no_longer_than_an_answer_has_room_for_is_told_as_it_is_without_what_was_said_on_the_way" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    for ([_][]const u8{ "入口は main.rs です。\n\n- 1 つめ\n- 2 つめ", try long(a, 12_000) }) |reply| {
        try w.childSaid(try turnEndingWith(a, reply));
        const t = try w.toldOfChild("{}");
        try testing.expectEqualStrings("done", t.get("status").?.string);
        try testing.expect(t.get("replyCut") == null);
        try testing.expectEqualStrings(reply, t.get("reply").?.string);
    }
}

test "a_turn_that_ended_with_an_error_is_told_with_all_that_was_said_in_it_and_that_is_read_whole_too" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    for ([_][]const u8{ "途中まで調べました。", try long(a, 20_000) }) |last| {
        try w.childSaid(try std.mem.concat(a, []const u8, &.{ try turnEndingWith(a, last), &.{try errorLine(a)} }));
        const t = try w.toldOfChild("{}");
        try testing.expectEqualStrings("failed", t.get("status").?.string);
        try has(t.get("error").?.string, "529 Overloaded");
        const until_then = try std.fmt.allocPrint(a, "入口から読みます。\n\n{s}", .{last});
        if (chars(last) < 12_000) {
            try testing.expectEqualStrings(until_then, t.get("reply").?.string);
            try testing.expect(t.get("replyCut") == null);
        } else try testing.expectEqualStrings(until_then, try readWhole(&w, t));
    }
}

test "a_reply_is_read_on_of_one_subtask_at_a_time" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    try w.childSaid(try turnEndingWith(a, "調べました。"));
    for ([_][]const u8{
        "{\"replyFrom\":1}",
        "{\"replyFrom\":1,\"sessions\":[]}",
        "{\"replyFrom\":1,\"sessions\":[\"s-2\",\"s-3\"]}",
    }) |arguments| {
        var why: Why = .{};
        try testing.expectError(error.Failed, w.collected(a, arguments, &why));
        try has(why.text, "1 つだけ");
    }
}

/// How CHILD and OTHER go, and what CHILD answered, as orchestration_collect tells them; and whether that took as long
/// as the 2 seconds that `arguments` have it wait.
fn bothTold(w: *World, a: Allocator, arguments: []const u8) !struct { json.Value, bool } {
    const began = Io.Clock.awake.now(io);
    var why: Why = .{};
    const r = try w.collected(a, arguments, &why);
    const waited = began.durationTo(Io.Clock.awake.now(io)).toMilliseconds() >= 2000;
    var child: ?json.Value = null;
    var other: ?json.Value = null;
    for (r.get("subtasks").?.array.items) |t| {
        const id = t.get("session").?.string;
        if (std.mem.eql(u8, id, CHILD)) child = t;
        if (std.mem.eql(u8, id, OTHER)) other = t;
    }
    var out: json.Array = .empty;
    try out.append(a, child.?.get("status").?);
    try out.append(a, child.?.get("reply") orelse .null);
    try out.append(a, other.?.get("status").?);
    return .{ .{ .array = out }, waited };
}

const Waiting = struct {
    told: ?json.Value = null,
    done: Io.Event = .unset,

    fn run(s: *Waiting, w: *World, a: Allocator) Io.Cancelable!void {
        defer s.done.set(io);
        const got = bothTold(w, a, "{\"waitFor\":\"any\",\"sessions\":[\"s-2\",\"s-3\"]}") catch return;
        s.told = got[0];
    }
};

test "waiting_for_any_the_answer_comes_as_one_ends_with_its_reply_while_the_other_still_works" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    try w.childIs(CHILD, .busy);
    try w.childIs(OTHER, .busy);
    var inner: std.heap.ArenaAllocator = .init(testing.allocator);
    defer inner.deinit();
    var waiting: Waiting = .{};
    var group: Io.Group = .init;
    defer group.cancel(io);
    try group.concurrent(io, Waiting.run, .{ &waiting, &w, inner.allocator() });
    try io.sleep(.fromMilliseconds(100), .awake);
    try testing.expect(!waiting.done.isSet());
    try w.childSaid(try turnEndingWith(a, "調べました。"));
    // Long before the time that it waits at most is up.
    try waiting.done.waitTimeout(io, .{ .duration = .{ .raw = .fromSeconds(30), .clock = .awake } });
    try expectJson(a, "[\"done\",\"調べました。\",\"working\"]", waiting.told.?);
}

test "with_one_that_has_ended_only_a_call_that_waits_for_any_is_answered_at_once" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    try w.childSaid(try turnEndingWith(a, "調べました。"));
    try w.childIs(OTHER, .busy);
    for ([_]struct { []const u8, bool }{
        .{ "{\"waitSeconds\":2,\"waitFor\":\"any\"}", false },
        .{ "{\"waitSeconds\":2,\"waitFor\":\"all\"}", true },
        .{ "{\"waitSeconds\":2}", true },
    }) |x| {
        const got = try bothTold(&w, a, x[0]);
        try expectJson(a, "[\"done\",\"調べました。\",\"working\"]", got[0]);
        try testing.expectEqual(x[1], got[1]);
    }
}

test "waiting_for_any_the_answer_comes_when_the_time_is_up_with_none_ended_and_at_once_when_one_waits" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    try w.childIs(CHILD, .busy);
    for ([_]struct { p.SessionStatus, []const u8, bool }{
        .{ .busy, "working", true },
        .{ .waiting, "waiting", false },
    }) |x| {
        try w.childIs(OTHER, x[0]);
        const got = try bothTold(&w, a, "{\"waitSeconds\":2,\"waitFor\":\"any\"}");
        try expectJson(a, try std.fmt.allocPrint(a, "[\"working\",null,\"{s}\"]", .{x[1]}), got[0]);
        try testing.expectEqual(x[2], got[1]);
    }
}

test "waiting_for_any_one_that_could_not_start_is_told_while_another_is_still_starting" {
    var w: World = undefined;
    try w.init("/bin/false");
    defer w.deinit();
    const a = w.al();
    try w.session(true);
    const subtasks = &state.of(w.t.d).?.subtasks;
    const number = try subtasks.begin(SID, "起動できない");
    _ = try subtasks.begin(SID, "遅い起動");
    _ = try subtasks.end(a, number, "起動できませんでした。");
    const began = Io.Clock.awake.now(io);
    var why: Why = .{};
    const r = try w.collected(a, "{\"waitFor\":\"any\"}", &why);
    try testing.expect(began.durationTo(Io.Clock.awake.now(io)).toMilliseconds() < 30_000);
    try expectJson(a, "[{\"name\":\"起動できない\",\"status\":\"failed\",\"error\":\"起動できませんでした。\"},{\"name\":\"遅い起動\",\"status\":\"working\"}]", r.get("subtasks").?);
}

// ---- what the person is asked (daemon/orchestration/handoff/tests.rs) ------------------------------------------------

fn askLimit(window: []const u8, kind: p.OrchestrationLimitKind, resets_at: ?i64) p.OrchestrationLimit {
    return .{ .agent = .claude, .account = "home", .window = .{ .name = window }, .kind = kind, .resets_at = resets_at };
}

const Asking = struct {
    h: *handoff.Handoffs,
    a: Allocator,

    fn ask(s: Asking, window: []const u8, kind: p.OrchestrationLimitKind, resets_at: ?i64, now: i64) !?[]const u8 {
        _ = try s.h.ask("s", .{ .limit = askLimit(window, kind, resets_at), .candidates = &.{} }, now);
        return if (try s.h.asked(s.a, "s", now)) |x| x.id else null;
    }
};

test "the_person_is_asked_once_for_each_limit_until_it_is_reset_and_once_more_when_it_is_reached" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp: fs.TempDir = try .init(io, testing.allocator, "gasho-handoff-");
    defer tmp.deinit();
    var h = try handoff.Handoffs.init(testing.allocator, io, tmp.path);
    defer h.deinit();
    const s: Asking = .{ .h = &h, .a = a };
    const first = (try s.ask("Opus", .near, 100 * MIN, 0)).?;
    // Asked again for the same: the same question, which is over once the limit is reset or nothing is near it.
    try testing.expectEqualStrings(first, (try s.ask("Opus", .near, 100 * MIN, MIN)).?);
    try testing.expect(try h.asked(a, "s", 100 * MIN) == null);
    try testing.expect(try h.ask("s", null, 2 * MIN));
    try testing.expect(try h.asked(a, "s", 2 * MIN) == null);
    try testing.expect(!std.mem.eql(u8, first, (try s.ask("Opus", .near, 100 * MIN, 3 * MIN)).?));

    try h.answer("s", 4 * MIN);
    try testing.expect(try s.ask("Opus", .near, 100 * MIN, 5 * MIN) == null);
    // Another limit, and the same one reached.
    try testing.expect(try s.ask("Sonnet", .near, 100 * MIN, 5 * MIN) != null);
    try testing.expect(try s.ask("Opus", .reached, 100 * MIN, 6 * MIN) != null);
    try h.answer("s", 7 * MIN);
    // Its files say so too, after a restart.
    var again = try handoff.Handoffs.init(testing.allocator, io, tmp.path);
    defer again.deinit();
    for ([_]p.OrchestrationLimitKind{ .reached, .near }) |kind| {
        try testing.expect(try s.ask("Opus", kind, 100 * MIN, 8 * MIN) == null);
        const other: Asking = .{ .h = &again, .a = a };
        try testing.expect(try other.ask("Opus", kind, 100 * MIN, 8 * MIN) == null);
    }
    // Its next period.
    try testing.expect(try s.ask("Opus", .near, 500 * MIN, 101 * MIN) != null);

    // For an hour when nothing tells when it is reset.
    try testing.expect(try s.ask("Haiku", .reached, null, 200 * MIN) != null);
    try h.answer("s", 200 * MIN);
    try testing.expect(try s.ask("Haiku", .reached, null, 259 * MIN) == null);
    try testing.expect(try s.ask("Haiku", .reached, null, 260 * MIN) != null);
}

// Two tests of daemon/trial.rs on what the orchestration tells in the capabilities.

fn capabilities(w: *World) !json.Value {
    w.t.d.emitCapabilities();
    const sent = try w.t.sentOf(&.{"capabilities"});
    return sent[sent.len - 1];
}

test "the gasho server is told that a launch takes orchestration and no session has it by itself" {
    var w: World = undefined;
    try w.init("/nonexistent/claude");
    defer w.deinit();
    const c = try capabilities(&w);
    try testing.expect(c.get("canLaunchOrchestration").?.bool);
    try testing.expect(!@import("../session/launch.zig").mcpTools(w.l).orchestration);
}

// 4rtofl/Gasho.Daemon#507: the screen shows them as what the person can change, and goes back to.
test "the gasho server is told the models and the roles gasho has whatever the person changed" {
    var w: World = undefined;
    try w.init("/nonexistent/claude");
    defer w.deinit();
    const a = w.al();
    try w.t.fromHub(try parse(a, "{\"type\":\"orchestration.settings\",\"settings\":{\"roles\":[{\"name\":\"実装\",\"candidates\":[]},{\"name\":\"翻訳\",\"candidates\":[]}]}}"));
    const told = (try capabilities(&w)).get("orchestrationDefaults").?;
    const roles = told.get("roles").?.array.items;
    const names = [_][]const u8{ "コード調査", "設計", "設計レビュー", "実装", "コードレビュー", "UI・フロントエンド", "軽量作業" };
    try testing.expectEqual(names.len, roles.len);
    for (names, roles) |n, r| try testing.expectEqualStrings(n, r.get("name").?.string);
    try testing.expectEqualStrings("{\"effort\":\"medium\",\"hard\":\"xhigh\"}", try json.stringifyAlloc(a, roles[3].get("recommended").?));
    // 4rtofl/Gasho.Daemon#511: also how the screen tells that gasho-daemon goes by the usage limits.
    const percent = told.get("limits").?;
    try testing.expectEqual(2, percent.object.count());
    try testing.expectEqualStrings("90", try json.stringifyAlloc(a, percent.get("worker").?));
    try testing.expectEqualStrings("95", try json.stringifyAlloc(a, percent.get("commander").?));
    const models = told.get("models").?.array.items;
    for (roles) |r| {
        const candidates = r.get("candidates").?.array.items;
        try testing.expect(candidates.len > 0);
        for (candidates) |c| {
            for (models) |m| {
                if (std.mem.eql(u8, m.get("agent").?.string, c.get("agent").?.string) and std.mem.eql(u8, m.get("model").?.string, c.get("model").?.string)) {
                    try testing.expect(m.get("tags").?.array.items.len > 0 and m.get("note").? == .string);
                    break;
                }
            } else return error.UnknownModel;
        }
    }
}

// A newer Gasho server may send an effort level this version does not know: the Rust keeps it, and the daemon does not
// end (it was copied by writing it, which cannot be done).
test "settings with an effort this version does not know are gone by" {
    var w: World = undefined;
    try w.init("/nonexistent/claude");
    defer w.deinit();
    const a = w.al();
    try w.t.fromHub(try parse(a, "{\"type\":\"orchestration.settings\",\"settings\":{\"roles\":[{\"name\":\"実装\",\"effort\":\"beyond\",\"candidates\":[]}]}}"));
    _ = try state.guide(w.t.d, a);
}

test "a kept handoff or reroute with a value this version cannot write is not read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const limit = "{\"agent\":\"claude\",\"kind\":\"beyond\",\"window\":{}}";
    const kept = try std.fmt.allocPrint(a, "{{\"asked\":{{\"s\":{{\"handoff\":{{\"candidates\":[],\"id\":\"h\",\"limit\":{s}}},\"until\":1}}}}}}", .{limit});
    try testing.expectError(error.Invalid, @import("orchestration_handoff.zig").Kept.fromJson(a, try parse(a, kept)));
    const given = try std.fmt.allocPrint(a, "{{\"task\":{{\"prompt\":\"x\",\"isolation\":\"read\"}},\"name\":\"n\",\"cwd\":\"/\",\"branch\":null,\"base\":null," ++
        "\"on\":{{\"agent\":\"claude\",\"model\":\"m\"}},\"tried\":[],\"rerouted\":[{{\"from\":{{\"agent\":\"claude\",\"model\":\"m\"}},\"limit\":{s}}}],\"before\":[],\"refusedAt\":null,\"outcome\":null}}", .{limit});
    try testing.expectError(error.Invalid, @import("orchestration_reroute.zig").Given.fromJson(a, try parse(a, given)));
}
