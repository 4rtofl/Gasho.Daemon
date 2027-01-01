// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Sessions over ACP with the orchestration tools (daemon/antigravity/tests.rs from 4rtofl/Gasho.Daemon#500 on), with
//! the stand-ins of daemon_tests.zig.

const std = @import("std");
const testing = std.testing;
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const protocol = @import("../proto/protocol.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const session_input = @import("../session/input.zig");
const managed = @import("../session/managed.zig");
const reading = @import("../session/reading.zig");
const state_zig = @import("../session/state.zig");
const history = @import("../session/history.zig");
const fake_agy = @import("../codex/fake_agy.zig");
const orchestration = @import("../system/orchestration.zig");
const handoff_zig = @import("../system/orchestration_handoff.zig");
const known = @import("../system/orchestration_known.zig");
const reroute = @import("../system/orchestration_reroute.zig");
const access_zig = @import("../system/orchestration_access.zig");
const agents = @import("daemon.zig");
const agy = @import("agy.zig");
const t_ = @import("daemon_tests.zig");

const io = testing.io;
const gpa = testing.allocator;
const Value = json.Value;
const Fixture = t_.Fixture;
const str = t_.str;
const ok = t_.ok;
const contains = t_.expectContains;

const MCP = "/opt/gasho/current/gasho-daemon";
const CARBON = "gemini-4-carbon";
const NEON = "gemini-4-neon";
const HYDROGEN = "gemini-4-hydrogen";
const NEON_NAME = "Gemini 4 Neon";
const CARBON_NAME = "Gemini 4 Carbon";
/// How agy 1.6.4 ends a turn at a usage limit.
const QUOTA = "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h20m47s.\n";
const AGY_A = "0f8fad5b-d9cb-469f-a165-70867728950e";
const AGY_B = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

fn lacks(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) != null) {
        std.debug.print("{s} holds {s}\n", .{ text, part });
        return error.TestUnexpectedResult;
    }
}

fn fmt(f: *Fixture, comptime format: []const u8, args: anytype) []const u8 {
    return std.fmt.allocPrint(f.a(), format, args) catch @panic("OOM");
}

fn parse(f: *Fixture, text: []const u8) !Value {
    return json.parse(f.a(), try f.a().dupe(u8, text));
}

fn quoted(f: *Fixture, text: []const u8) []const u8 {
    return json.stringifyAlloc(f.a(), .{ .string = text }) catch @panic("OOM");
}

fn arr(v: Value, key: []const u8) []const Value {
    const x = v.get(key) orelse return &.{};
    return Value.asArray(x) orelse &.{};
}

fn isNull(v: ?Value) bool {
    return v == null or v.? == .null;
}

/// A fixture with Gasho's MCP server, whose daemon runs.
fn start(f: *Fixture) !void {
    try f.init();
    f.mcp_program = MCP;
}

// ---- the control socket's tools ----------------------------------------------------------------------------------

fn control(f: *Fixture, request: []const u8) !Value {
    return Daemon.onControl(@ptrCast(f.d), f.a(), try parse(f, request));
}

const Answer = struct { text: []const u8, failed: bool };

fn call(f: *Fixture, key: []const u8, tool: []const u8, arguments: []const u8) !Answer {
    const r = try control(f, fmt(f, "{{\"op\":\"orchestration.call\",\"key\":{s},\"tool\":\"{s}\",\"arguments\":{s}}}", .{ quoted(f, key), tool, arguments }));
    const result = r.get("result") orelse {
        std.debug.print("{s}\n", .{try json.stringifyAlloc(f.a(), r)});
        return error.TestNoResult;
    };
    return .{ .text = str(arr(result, "content")[0], "text"), .failed = result.get("isError").?.bool };
}

fn answered(f: *Fixture, key: []const u8, tool: []const u8, arguments: []const u8) !Value {
    const r = try call(f, key, tool, arguments);
    if (r.failed) {
        std.debug.print("{s}\n", .{r.text});
        return error.TestToolFailed;
    }
    return parse(f, r.text);
}

/// The answer to orchestration_delegate with `tasks` (a JSON array): one for each, in their order.
fn delegated(f: *Fixture, key: []const u8, tasks: []const u8) ![]const Value {
    const r = try answered(f, key, "orchestration_delegate", fmt(f, "{{\"tasks\":{s}}}", .{tasks}));
    return arr(r, "tasks");
}

fn one(f: *Fixture, key: []const u8, task: []const u8) !Value {
    return (try delegated(f, key, fmt(f, "[{s}]", .{task})))[0];
}

/// orchestration_collect with `arguments`: its answer.
fn collected(f: *Fixture, key: []const u8, arguments: []const u8) !Value {
    return answered(f, key, "orchestration_collect", arguments);
}

fn subtasks(f: *Fixture, key: []const u8, arguments: []const u8) ![]const Value {
    return arr(try collected(f, key, arguments), "subtasks");
}

/// The only subtask of the session of `key`, as orchestration_collect tells it once it has ended.
fn told(f: *Fixture, key: []const u8) !Value {
    const all = try subtasks(f, key, "{}");
    try testing.expectEqual(1, all.len);
    return all[0];
}

fn sessionsArg(f: *Fixture, id: []const u8) []const u8 {
    return fmt(f, "{{\"sessions\":[{s}]}}", .{quoted(f, id)});
}

fn subtaskOf(all: []const Value, session: []const u8) !Value {
    for (all) |s| if (std.mem.eql(u8, str(s, "session"), session)) return s;
    return error.TestNoSubtask;
}

// ---- sessions ----------------------------------------------------------------------------------------------------

const Giver = struct { id: []const u8, key: []const u8 };

fn requestId(f: *Fixture) []const u8 {
    f.requests += 1;
    return fmt(f, "q{d}", .{f.requests});
}

/// session.launch of Antigravity from Gasho's screen, with the fields of `more` (JSON, without braces).
fn launchFrom(f: *Fixture, more: []const u8) !Value {
    return askText(f, "\"type\":\"session.launch\",\"cwd\":{s},\"agent\":\"antigravity\"{s}", .{ quoted(f, f.folder), more });
}

fn onHubText(f: *Fixture, text: []const u8) !void {
    try f.onHub(try parse(f, text));
}

fn askText(f: *Fixture, comptime format: []const u8, args: anytype) !Value {
    const rid = requestId(f);
    const body = fmt(f, format, args);
    const text = fmt(f, "{{\"requestId\":\"{s}\",{s}}}", .{ rid, body });
    try onHubText(f, text);
    return (try f.message("command.result", "requestId", rid)).get("result").?;
}

/// A session of Antigravity with the orchestration tools: its id, and their server's key.
fn giver(f: *Fixture) !Giver {
    const r = try launchFrom(f, ",\"orchestration\":true");
    try ok(r);
    const new = f.stand.received(f.a(), "session/new");
    const env = new[0].get("params").?.get("mcpServers").?.array.items[0].get("env").?.array.items[0];
    return .{ .id = str(r, "sessionId"), .key = str(env, "value") };
}

/// The key of the orchestration tools of the session started last.
fn lastKey(f: *Fixture) ![]const u8 {
    const new = f.stand.received(f.a(), "session/new");
    const server = new[new.len - 1].get("params").?.get("mcpServers").?.array.items[0];
    try f_expect(f, "[\"mcp\",\"--tools\",\"visuals,steps,orchestration\"]", server.get("args"));
    return str(server.get("env").?.array.items[0], "value");
}

fn f_expect(f: *Fixture, want: []const u8, got: ?Value) !void {
    try t_.expectJson(f, want, got);
}

/// A session of Claude Code with the orchestration tools, so that none of agy has run: their server's key.
fn claudeGiver(f: *Fixture) ![]const u8 {
    const l = f.d.session.launched.?;
    var m = managed.ManagedSession.init("claude-1", "t-1", 1, f.folder, "作業");
    m.orchestration = true;
    {
        l.lock();
        defer l.unlock();
        try l.managed.add(m);
    }
    try l.screens.?.bindKey("claude-key", "claude-1");
    return "claude-key";
}

fn agySessions(f: *Fixture) *agy.AgySessions {
    return f.d.agents.antigravity.?;
}

fn sessionsOfAgy(f: *Fixture) []const protocol.SessionInfo {
    return agySessions(f).sessions(f.a());
}

/// The sessions that `parent` started.
fn startedBy(f: *Fixture, parent: []const u8) ![]const protocol.SessionInfo {
    var out: std.ArrayList(protocol.SessionInfo) = .empty;
    for (sessionsOfAgy(f)) |s| if (s.launched_by) |p| if (std.mem.eql(u8, p.session_id, parent)) try out.append(f.a(), s);
    return out.items;
}

fn newest(f: *Fixture, parent: []const u8, first: []const u8) ![]const u8 {
    for (try startedBy(f, parent)) |s| if (!std.mem.eql(u8, s.session_id, first)) return s.session_id;
    return error.TestNoSession;
}

fn conv(f: *Fixture, id: []const u8) !fake_agy.FakeConversation {
    return f.conversation(id) orelse error.TestNoConversation;
}

fn longWait() Fixture.Wait {
    return .{ .left = 12000 };
}

fn untilSaid(f: *Fixture, id: []const u8, n: usize) !void {
    var w = longWait();
    while ((if (f.conversation(id)) |c| c.said.items.len else 0) < n) try w.tick("said");
}

fn untilStarted(f: *Fixture, parent: []const u8, n: usize) !void {
    var w = longWait();
    while ((try startedBy(f, parent)).len != n) try w.tick("the sessions started");
}

fn untilNewCount(f: *Fixture, method: []const u8, n: usize) !void {
    var w = longWait();
    while (f.stand.received(f.a(), method).len <= n) try w.tick(method);
}

fn hold(f: *Fixture, method: []const u8) !*fake_agy.Notify {
    const gate = try f.a().create(fake_agy.Notify);
    gate.* = .{};
    f.stand.lock();
    defer f.stand.unlock();
    try f.stand.world.hold.put(f.stand.arena.allocator(), method, gate);
    return gate;
}

fn spend(f: *Fixture, model: []const u8, text: []const u8) !void {
    f.stand.lock();
    defer f.stand.unlock();
    try f.stand.world.spent.put(f.stand.arena.allocator(), model, text);
}

fn unspend(f: *Fixture) void {
    f.stand.lock();
    defer f.stand.unlock();
    f.stand.world.spent.clearRetainingCapacity();
}

fn failWith(f: *Fixture, model: []const u8, err: []const u8) !void {
    const v = try parse(f, err);
    f.stand.lock();
    defer f.stand.unlock();
    try f.stand.world.fails.put(f.stand.arena.allocator(), model, v);
}

fn unfail(f: *Fixture) void {
    f.stand.lock();
    defer f.stand.unlock();
    f.stand.world.fails.clearRetainingCapacity();
}

fn logIn(f: *Fixture, logged_in: bool) void {
    f.stand.lock();
    defer f.stand.unlock();
    f.stand.world.logged_in = logged_in;
}

fn setAgyStatus(f: *Fixture, status: ?protocol.AgentStatus) void {
    agents.setFound(f.d, &agy.ANTIGRAVITY, if (status) |s| .{ .status = s, .version = "1.5.25" } else null);
}

// ---- what the screens are told -----------------------------------------------------------------------------------

/// All the sessions as the screens are told them now.
fn screens(f: *Fixture) ![]const Value {
    f.d.session.central.?.emitSessions();
    try f.sentNow();
    return f.lastSessions();
}

fn screen(f: *Fixture, id: []const u8) !Value {
    for (try screens(f)) |s| if (std.mem.eql(u8, str(s, "sessionId"), id)) return s;
    return error.TestNotListed;
}

/// Its SessionInfo.subtask; null without one.
fn mark(f: *Fixture, id: []const u8) !Value {
    return (try screen(f, id)).get("subtask") orelse .null;
}

fn outcomeOf(f: *Fixture, id: []const u8) ![]const u8 {
    return str(try mark(f, id), "outcome");
}

fn ended(f: *Fixture, id: []const u8, outcome: []const u8) !void {
    var w = longWait();
    while (!std.mem.eql(u8, outcomeOf(f, id) catch "", outcome)) try w.tick(outcome);
}

fn expectMark(f: *Fixture, want: []const u8, id: []const u8) !void {
    try f_expect(f, want, try mark(f, id));
}

/// What the session `id` is writing, not an entry yet.
fn beingWritten(f: *Fixture, id: []const u8) ?[]const u8 {
    const s = agents.of(f.d, id) orelse return null;
    s.lock();
    defer s.unlock();
    const x = s.get(id) orelse return null;
    if (x.chunk == null) return null;
    return f.a().dupe(u8, x.chunk_text.items) catch @panic("OOM");
}

/// Waits until the subtask `id` has begun to write its reply ("区切り" and "長く" have it stay there).
fn writing(f: *Fixture, id: []const u8) !void {
    var w = longWait();
    while (!std.mem.eql(u8, beingWritten(f, id) orelse "", "書きはじめ。")) try w.tick("writing");
}

fn asks(f: *Fixture, id: []const u8) !?[]const u8 {
    const all = arr(screen(f, id) catch return null, "permissionRequests");
    return if (all.len > 0) str(all[0], "id") else null;
}

fn untilAsks(f: *Fixture, id: []const u8) ![]const u8 {
    var w = longWait();
    while (true) {
        if (try asks(f, id)) |x| return x;
        try w.tick("asked");
    }
}

/// Refuses, on the screen, what the subtask `id` asks the person for.
fn refuse(f: *Fixture, id: []const u8) !void {
    const permission = try untilAsks(f, id);
    try ok(try askText(f, "\"type\":\"permission.answer\",\"sessionId\":{s},\"permissionId\":{s},\"decision\":\"deny\"", .{ quoted(f, id), quoted(f, permission) }));
}

fn allow(f: *Fixture, id: []const u8, permission: []const u8) !void {
    try testing.expectEqual(null, agySessions(f).answer(f.a(), id, permission, .allow, null));
}

fn assertRefused(f: *Fixture, t: Value, until_then: []const u8) !void {
    try testing.expectEqualStrings("failed", str(t, "status"));
    try f_expect(f, until_then, t.get("reply") orelse .null);
    try contains(str(t, "error"), "断り");
}

fn assertCut(t: Value) !void {
    try testing.expectEqualStrings("failed", str(t, "status"));
    try testing.expectEqualStrings("書きはじめ。", str(t, "reply"));
    try contains(str(t, "error"), "途中で中断");
}

// ---- input to the mock and the stand-in --------------------------------------------------------------------------

/// The last text of the session `id`.
fn lastText(f: *Fixture, id: []const u8) ![]const u8 {
    const page = try f.entriesOfPage(id);
    if (page.len == 0) return "";
    const blocks = arr(page[page.len - 1], "blocks");
    return if (blocks.len == 0) "" else str(blocks[blocks.len - 1], "text");
}

/// Sends `text` to the session `id`, and waits for the end of its turn: the last text of it.
fn saidToMock(f: *Fixture, id: []const u8, text: []const u8) ![]const u8 {
    try f.sentNow();
    const from = f.seen.items.len;
    try ok(try askText(f, "\"type\":\"session.input\",\"sessionId\":{s},\"text\":{s}", .{ quoted(f, id), quoted(f, text) }));
    var w = longWait();
    while (true) {
        try f.sentNow();
        for (f.seen.items[from..]) |m| {
            if (!std.mem.eql(u8, str(m, "type"), "hook")) continue;
            const event = m.get("event") orelse continue;
            if (std.mem.eql(u8, str(event, "event"), "Stop") and std.mem.eql(u8, str(event, "sessionId"), id)) return lastText(f, id);
        }
        try w.tick("the turn ends");
    }
}

// ---- git ---------------------------------------------------------------------------------------------------------

/// git in `folder`, as someone who can commit: what it printed.
fn git(f: *Fixture, folder: []const u8, args: []const []const u8) ![]const u8 {
    var all: std.ArrayList([]const u8) = .empty;
    try all.appendSlice(f.a(), &.{ "-c", "user.name=t", "-c", "user.email=t@example.com" });
    try all.appendSlice(f.a(), args);
    var why: util.RunError = .{};
    return util.run(f.a(), io, "git", all.items, .{ .cwd = folder }, &why) catch |e| {
        std.debug.print("git {s}: {s}\n", .{ args[0], why.stderr });
        return e;
    };
}

fn gitOut(f: *Fixture, folder: []const u8, args: []const []const u8) ![]const u8 {
    return std.mem.trimEnd(u8, try git(f, folder, args), "\r\n \t");
}

fn repositoryIn(f: *Fixture, folder: []const u8) !void {
    _ = try git(f, folder, &.{ "init", "--quiet", "--initial-branch=main" });
    _ = try git(f, folder, &.{ "commit", "--quiet", "--allow-empty", "-m", "first" });
}

fn repository(f: *Fixture) !void {
    try repositoryIn(f, f.folder);
}

/// The folders of the worktrees of the repository `folder`, itself first.
fn worktreesIn(f: *Fixture, folder: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var lines = std.mem.splitScalar(u8, try git(f, folder, &.{ "worktree", "list", "--porcelain" }), '\n');
    while (lines.next()) |l| if (std.mem.startsWith(u8, l, "worktree ")) try out.append(f.a(), l["worktree ".len..]);
    return out.items;
}

fn worktrees(f: *Fixture) ![]const []const u8 {
    return worktreesIn(f, f.folder);
}

fn write(f: *Fixture, folder: []const u8, name: []const u8, text: []const u8) !void {
    const file = fmt(f, "{s}/{s}", .{ folder, name });
    try fs.makeDirs(io, std.fs.path.dirname(file).?, 0o755);
    try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = text });
}

fn read(f: *Fixture, folder: []const u8, name: []const u8) ?[]const u8 {
    return fs.readFile(f.a(), io, fmt(f, "{s}/{s}", .{ folder, name })) catch null;
}

fn exists(path: []const u8) bool {
    _ = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    return true;
}

fn realpath(f: *Fixture, path: []const u8) ![]const u8 {
    var buffer: [std.fs.max_path_bytes]u8 = undefined;
    const n = try Io.Dir.cwd().realPathFile(io, path, &buffer);
    return f.a().dupe(u8, buffer[0..n]);
}

/// What a subtask is told with of the uncommitted changes that are not in its worktree: the warning, and the changes.
const NotIncluded = struct { warning: ?[]const u8, files: ?Value };

fn notIncluded(t: Value) !NotIncluded {
    try testing.expectEqualStrings("started", str(t, "status"));
    return .{ .warning = if (t.get("warning")) |w| Value.asString(w) else null, .files = t.get("notIncluded") };
}

fn expectIncluded(t: Value) !void {
    const n = try notIncluded(t);
    try testing.expectEqual(null, n.warning);
    try testing.expect(n.files == null);
}

// ---- accounts (4rtofl/Gasho.Daemon#231) --------------------------------------------------------------------------

/// A daemon whose accounts of Antigravity are "home" (in agy-home) and the two saved, each with a login of its own.
fn withAgyAccounts(f: *Fixture) !void {
    const home = try f.path("agy-home");
    try fs.makeDirs(io, fmt(f, "{s}/.gemini/antigravity-cli/conversations", .{home}), 0o700);
    try write(f, home, ".gemini/antigravity-cli/antigravity-oauth-token", "home's");
    for ([_][]const u8{ AGY_A, AGY_B }) |id| {
        try write(f, try f.path(fmt(f, "accounts/antigravity/{s}", .{id})), ".gemini/antigravity-cli/antigravity-oauth-token", id);
    }
    try write(f, f.dir, "accounts.json", "{\"antigravity\":{\"default\":\"home\",\"accounts\":[\"" ++ AGY_A ++ "\",\"" ++ AGY_B ++ "\"]}}");
    try f.daemon(.available);
}

/// The HOME the stand-in's last start was given: null for "home" (gasho-daemon's own).
fn lastHome(f: *Fixture) ?[]const u8 {
    f.stand.lock();
    defer f.stand.unlock();
    const args = f.stand.world.starts.items[f.stand.world.starts.items.len - 1].args;
    for (args) |x| if (std.mem.startsWith(u8, x, "HOME=")) return f.a().dupe(u8, x["HOME=".len..]) catch @panic("OOM");
    return null;
}

test "a_new_session_of_antigravity_starts_with_the_default_account_and_keeps_it" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try withAgyAccounts(&f);
    f.d.emitCapabilities();
    try f.sentNow();
    var i = f.seen.items.len;
    const caps = while (i > 0) {
        i -= 1;
        if (std.mem.eql(u8, str(f.seen.items[i], "type"), "capabilities")) break f.seen.items[i];
    } else return error.TestNoCapabilities;
    for ([_][]const u8{ "canManageAntigravityAccounts", "canPickAntigravityAccount", "canAddApiAccount" }) |k| {
        try f_expect(&f, "true", caps.get(k));
    }
    const listed = arr(caps.get("accounts").?.get("antigravity").?, "accounts");
    try testing.expectEqual(3, listed.len);
    for (listed, [_][]const u8{ "home", AGY_A, AGY_B }) |x, id| try testing.expectEqualStrings(id, str(x, "id"));

    var r = try launchFrom(&f, "");
    try ok(r);
    try testing.expectEqual(null, lastHome(&f));
    const first = str(r, "sessionId");

    // The default switches to AGY_B: the next session starts in its HOME, linked to home's conversations.
    var why: @import("../base/why.zig").Why = .{};
    const accounts = @import("../system/accounts_area.zig").of(f.d).?;
    try testing.expect(try accounts.setDefault(f.a(), .antigravity, AGY_B, &why));
    r = try launchFrom(&f, "");
    try ok(r);
    const b = try f.path("accounts/antigravity/" ++ AGY_B);
    try testing.expectEqualStrings(b, lastHome(&f).?);
    var link: [std.fs.max_path_bytes]u8 = undefined;
    const n = try Io.Dir.cwd().readLink(io, fmt(&f, "{s}/.gemini/antigravity-cli/conversations", .{b}), &link);
    try testing.expectEqualStrings(try f.path("agy-home/.gemini/antigravity-cli/conversations"), link[0..n]);
    const second = str(r, "sessionId");
    // …and one asked for starts with it.
    r = try launchFrom(&f, ",\"account\":\"" ++ AGY_A ++ "\"");
    try ok(r);
    try testing.expectEqualStrings(try f.path("accounts/antigravity/" ++ AGY_A), lastHome(&f).?);

    // Each session says its account, and keeps it.
    for (sessionsOfAgy(&f)) |s| {
        if (std.mem.eql(u8, s.session_id, first)) try testing.expectEqualStrings("home", s.account.?);
        if (std.mem.eql(u8, s.session_id, second)) try testing.expectEqualStrings(AGY_B, s.account.?);
    }
    try testing.expectEqual(1, agySessions(&f).sessionsWithAccount(f.a(), AGY_A).len);

    // One that runs with an account is not logged out without `force`.
    r = try askText(&f, "\"type\":\"account.logout\",\"agent\":\"antigravity\",\"account\":\"" ++ AGY_B ++ "\"", .{});
    try testing.expect(!r.get("ok").?.bool);
    try testing.expectEqual(1, arr(r, "inUse").len);
    try testing.expectEqualStrings(second, arr(r, "inUse")[0].string);
}

// ---- orchestration (4rtofl/Gasho.Daemon#500) ---------------------------------------------------------------------

test "a_session_of_antigravity_started_with_orchestration_is_told_its_models_while_it_is_logged_in_here" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    try ok(try launchFrom(&f, ""));
    try ok(try launchFrom(&f, ",\"orchestration\":true"));
    const new = f.stand.received(f.a(), "session/new");
    const server = struct {
        fn of(all: []const Value, i: usize) Value {
            return all[i].get("params").?.get("mcpServers").?.array.items[0];
        }
    }.of;
    const rule = struct {
        fn of(all: []const Value, i: usize) []const u8 {
            return str(all[i].get("params").?.get("_meta").?.get("antigravity").?.get("systemPrompt").?, "append");
        }
    }.of;
    try f_expect(&f, "[\"mcp\",\"--tools\",\"visuals,steps\"]", server(new, 0).get("args"));
    try f_expect(&f, "[]", server(new, 0).get("env"));
    try f_expect(&f, "[\"mcp\",\"--tools\",\"visuals,steps,orchestration\"]", server(new, 1).get("args"));
    try testing.expectEqualStrings(fmt(&f, "{s}{s}", .{ rule(new, 0), @import("../visual/mcp.zig").ORCHESTRATION_RULE_TEXT }), rule(new, 1));

    const key = str(server(new, 1).get("env").?.array.items[0], "value");
    const models = struct {
        fn of(x: *Fixture, k: []const u8) ![]const Value {
            return arr(try answered(x, k, "orchestration_roster", "{}"), "models");
        }
    }.of;
    const listed = try models(&f, key);
    try testing.expectEqual(fake_agy.MODELS.len, listed.len);
    for (listed, fake_agy.MODELS) |m, want| {
        try testing.expectEqualStrings("antigravity", str(m, "agent"));
        try testing.expectEqualStrings(want.id, str(m, "model"));
    }
    try testing.expect(str(listed[0], "note").len > 0);
    // Logged out, or gone: none of it is offered.
    for ([_]protocol.AgentStatus{ .loginRequired, .unknown }) |s| {
        setAgyStatus(&f, s);
        try testing.expectEqual(0, (try models(&f, key)).len);
    }
    setAgyStatus(&f, null);
    try testing.expectEqual(0, (try models(&f, key)).len);
}

test "the_models_of_antigravity_and_qwen_code_are_read_for_the_roster_before_any_session_of_theirs_has_run" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    try f.daemon(.available);
    try agents.refreshQwen(f.d);
    const key = try claudeGiver(&f);
    const modelsOf = struct {
        fn check(x: *Fixture, answer: Value, want: []const []const u8) !void {
            const models = arr(answer, "models");
            try testing.expectEqual(want.len * fake_agy.MODELS.len, models.len);
            var i: usize = 0;
            for (want) |agent| for (fake_agy.MODELS) |m| {
                try testing.expectEqualStrings(agent, str(models[i], "agent"));
                try testing.expectEqualStrings(m.id, str(models[i], "model"));
                i += 1;
            };
            _ = x;
        }
    }.check;
    // Neither says its models: the answers say which could not be read, and why.
    logIn(&f, false);
    var answer = try answered(&f, key, "orchestration_roster", "{}");
    try testing.expectEqual(0, arr(answer, "models").len);
    const unread = arr(answer, "unread");
    try testing.expectEqual(2, unread.len);
    for (unread, [_][]const u8{ "antigravity", "qwen" }, [_][]const u8{ "agy", "Qwen" }) |u, agent, why| {
        try testing.expectEqualStrings(agent, str(u, "agent"));
        try contains(str(u, "reason"), why);
    }
    try agents.refreshQwen(f.d);
    answer = try answered(&f, key, "orchestration_delegate", "{\"tasks\":[{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}]}");
    try testing.expectEqualStrings("failed", str(arr(answer, "tasks")[0], "status"));
    try testing.expectEqualStrings("qwen", str(arr(answer, "unread")[0], "agent"));
    logIn(&f, true);
    setAgyStatus(&f, .available);
    try agents.refreshQwen(f.d);

    const asked = f.stand.received(f.a(), "session/new").len;
    answer = try answered(&f, key, "orchestration_roster", "{}");
    try modelsOf(&f, answer, &.{ "antigravity", "qwen" });
    try testing.expect(isNull(answer.get("unread")));
    // Each opened a conversation to say them, which is closed, and no session of Gasho's. It is not among the past
    // conversations of the folder worked in.
    try testing.expectEqual(asked + 2, f.stand.received(f.a(), "session/new").len);
    try testing.expectEqual(0, (try agySessions(&f).history(f.a(), f.folder, true)).len);
    try testing.expectEqual(2, f.stand.received(f.a(), "session/close").len);
    try testing.expectEqual(0, sessionsOfAgy(&f).len);
    try testing.expectEqual(0, f.d.agents.qwen.?.sessions(f.a()).len);
    try f.untilNoneRunning();
    // Known now: not asked again.
    try modelsOf(&f, try answered(&f, key, "orchestration_roster", "{}"), &.{ "antigravity", "qwen" });
    try testing.expectEqual(asked + 2, f.stand.received(f.a(), "session/new").len);
}

test "a_subtask_is_given_to_a_role_before_any_session_of_its_models_agent_has_run" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const key = try claudeGiver(&f);
    const t = try one(&f, key, "{\"prompt\":\"入口を調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}");
    try testing.expectEqualStrings("started", str(t, "status"));
    try testing.expectEqualStrings("antigravity", str(t, "agent"));
    try testing.expectEqualStrings(CARBON, str(t, "model"));
    // At the effort level recommended for the work.
    try testing.expectEqualStrings("low", str(t, "effort"));
    try testing.expectEqualStrings("low", (try conv(&f, str(t, "session"))).level);
}

// 4rtofl/Gasho.Daemon#507
test "a_subtask_starts_at_the_level_the_person_fixed_else_at_the_one_asked_for_else_at_its_models_own" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.daemon(.available);
    const key = try claudeGiver(&f);
    // What the person's own sessions start with is not a subtask's.
    try onHubText(&f, "{\"type\":\"agent.defaults\",\"defaults\":{\"antigravity\":{\"model\":\"claude-sonnet-5-5\",\"effort\":\"low\"}}}");
    // Codex is not here, and the agent does not list the second: each role goes on to the third.
    const candidates = "[{\"agent\":\"codex\",\"model\":\"gpt-6.3-astra\"},{\"agent\":\"antigravity\",\"model\":\"gemini-gone\"},{\"agent\":\"antigravity\",\"model\":\"gemini-4-carbon\"}]";
    try onHubText(&f, fmt(&f, "{{\"type\":\"orchestration.settings\",\"settings\":{{\"roles\":[{{\"name\":\"下読み\",\"candidates\":{s}}},{{\"name\":\"読み合わせ\",\"effort\":\"xhigh\",\"candidates\":{s}}}]}}}}", .{ candidates, candidates }));
    const t = try delegated(&f, key,
        \\[{"prompt":"調べる","isolation":"read","role":"下読み","effort":"medium"},
        \\ {"prompt":"調べる","isolation":"read","role":"下読み","effort":"max"},
        \\ {"prompt":"調べる","isolation":"read","role":"下読み"},
        \\ {"prompt":"調べる","isolation":"read","role":"読み合わせ","effort":"low"}]
    );
    const Want = struct { level: []const u8, effort: ?[]const u8, fixed: ?[]const u8 };
    for (t, [_]Want{
        .{ .level = "medium", .effort = "medium", .fixed = null },
        // Carbon has no "xhigh" nor "max": its highest.
        .{ .level = "high", .effort = "high", .fixed = null },
        .{ .level = "high", .effort = null, .fixed = null },
        .{ .level = "high", .effort = "high", .fixed = "xhigh" },
    }) |x, w| {
        try testing.expectEqualStrings("started", str(x, "status"));
        try testing.expectEqualStrings(CARBON, str(x, "model"));
        const effort = if (x.get("effort")) |e| Value.asString(e) else null;
        const fixed = if (x.get("fixedEffort")) |e| Value.asString(e) else null;
        try testing.expectEqualDeep(w.effort, effort);
        try testing.expectEqualDeep(w.fixed, fixed);
        try testing.expect(isNull(x.get("warning")));
        const c = try conv(&f, str(x, "session"));
        try testing.expectEqualStrings(CARBON, c.model);
        try testing.expectEqualStrings(w.level, c.level);
    }
}

test "subtasks_that_change_nothing_run_side_by_side_in_the_folder_of_the_session_that_gives_them" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    // Neither ends its turn before it is let: both run at once.
    const started = try delegated(&f, g.key,
        \\[{"prompt":"区切り：入口を調べる","isolation":"read","name":"調査A","agent":"antigravity","model":"gemini-4-carbon","effort":"max"},
        \\ {"prompt":"区切り：出口を調べる\n詳しく","isolation":"read","role":"コード調査"}]
    );
    try testing.expectEqual(2, started.len);
    for (started, [_][]const u8{ "調査A", "区切り：出口を調べる" }, [_][]const u8{ "high", "low" }) |t, name, effort| {
        try testing.expectEqualStrings("started", str(t, "status"));
        try testing.expectEqualStrings(name, str(t, "name"));
        try testing.expectEqualStrings("antigravity", str(t, "agent"));
        try testing.expectEqualStrings(CARBON, str(t, "model"));
        // The nearest level the model has to the one asked for.
        try testing.expectEqualStrings(effort, str(t, "effort"));
        try testing.expect(isNull(t.get("branch")) and isNull(t.get("folder")));
        const id = str(t, "session");
        const c = try conv(&f, id);
        try testing.expectEqualStrings(f.folder, c.cwd);
        try testing.expectEqualStrings(CARBON, c.model);
        // The giver runs commands without asking (agy's "auto"); one that is to change nothing asks about each.
        try testing.expectEqualStrings("default", c.mode);
        const listed = struct {
            fn of(x: *Fixture, s: []const u8) !protocol.SessionInfo {
                for (sessionsOfAgy(x)) |i| if (std.mem.eql(u8, i.session_id, s)) return i;
                return error.TestNotListed;
            }
        }.of;
        try testing.expectEqualStrings(g.id, (try listed(&f, id)).launched_by.?.session_id);
        try untilSaid(&f, id, 1);
        const said = (try conv(&f, id)).said.items[0].text;
        try contains(said, "ファイルは変えないでください");
        try contains(said, "区切り：");
        try testing.expectEqual(.busy, (try listed(&f, id)).status);
    }
    // No subtask can give subtasks of its own.
    for (f.stand.received(f.a(), "session/new")[1..]) |n| {
        try f_expect(&f, "[\"mcp\",\"--tools\",\"visuals,steps\"]", n.get("params").?.get("mcpServers").?.array.items[0].get("args"));
    }
    try testing.expectEqual(1, (try worktrees(&f)).len);
}

fn has(list: []const []const u8, item: []const u8) bool {
    for (list) |x| if (std.mem.eql(u8, x, item)) return true;
    return false;
}

test "each_subtask_that_changes_files_has_a_worktree_and_a_branch_of_its_own" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    const started = try delegated(&f, g.key,
        \\[{"prompt":"直す","isolation":"worktree","name":"Fix parser","role":"実装"},
        \\ {"prompt":"直す","isolation":"worktree","name":"画面","role":"実装"}]
    );
    const made = try worktrees(&f);
    try testing.expectEqual(3, made.len);
    const beside = fmt(&f, "{s}/work-worktrees", .{try realpath(&f, f.dir)});
    for (started, [_][]const u8{ "fix-parser-", "subtask-" }) |t, prefix| {
        try testing.expectEqualStrings("started", str(t, "status"));
        const folder = str(t, "folder");
        const branch = str(t, "branch");
        try testing.expect(std.mem.startsWith(u8, branch, prefix));
        try testing.expectEqualStrings(fmt(&f, "{s}/{s}", .{ beside, branch }), folder);
        try testing.expect(has(made, folder));
        const id = str(t, "session");
        const c = try conv(&f, id);
        try testing.expectEqualStrings(folder, c.cwd);
        try testing.expectEqualStrings("auto", c.mode);
        try untilSaid(&f, id, 1);
        const said = (try conv(&f, id)).said.items[0].text;
        try contains(said, fmt(&f, "ブランチ {s}", .{branch}));
        // Its sandbox does not reach the git folder of a worktree, not in its auto mode either.
        try contains(said, "コミットはしないでください");
    }
    try testing.expect(!std.mem.eql(u8, str(started[0], "folder"), str(started[1], "folder")));
}

// 4rtofl/Gasho.Daemon#569
test "a_subtask_in_a_worktree_is_told_with_the_uncommitted_changes_that_are_not_in_it" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try write(&f, f.folder, "a.txt", "a\n");
    _ = try git(&f, f.folder, &.{ "add", "a.txt" });
    _ = try git(&f, f.folder, &.{ "commit", "--quiet", "-m", "a" });
    try f.daemon(.available);
    const g = try giver(&f);
    const give = struct {
        fn of(x: *Fixture, key: []const u8, isolation: []const u8) !Value {
            return one(x, key, fmt(x, "{{\"prompt\":\"直す\",\"isolation\":\"{s}\",\"role\":\"実装\"}}", .{isolation}));
        }
    }.of;
    // Nothing is uncommitted.
    try expectIncluded(try give(&f, g.key, "worktree"));

    try write(&f, f.folder, "a.txt", "b\n");
    try write(&f, f.folder, "新しい/b.txt", "b\n");
    const t = try give(&f, g.key, "worktree");
    const n = try notIncluded(t);
    try contains(n.warning.?, "入っていません");
    try f_expect(&f, "[\" M a.txt\",\"?? 新しい/b.txt\"]", n.files);
    const made = str(t, "folder");
    try testing.expectEqualStrings("a\n", read(&f, made, "a.txt").?);
    try testing.expect(!exists(fmt(&f, "{s}/新しい", .{made})));

    // In the folder itself, it has them.
    try expectIncluded(try give(&f, g.key, "read"));
}

test "only_the_first_of_many_uncommitted_changes_are_told_with_how_many_more_there_are" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    for (0..25) |i| try write(&f, f.folder, fmt(&f, "{d:0>2}.txt", .{i}), "");
    try f.daemon(.available);
    const g = try giver(&f);
    const t = try one(&f, g.key, "{\"prompt\":\"直す\",\"isolation\":\"worktree\",\"role\":\"実装\"}");
    var listed: std.ArrayList(u8) = .empty;
    try listed.append(f.a(), '[');
    for (0..20) |i| try listed.appendSlice(f.a(), fmt(&f, "\"?? {d:0>2}.txt\",", .{i}));
    try listed.appendSlice(f.a(), "\"… ほか 5 件\"]");
    try f_expect(&f, listed.items, (try notIncluded(t)).files);
}

test "a_subtask_starts_also_when_the_uncommitted_changes_cannot_be_read_and_is_told_with_that" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    // `git status` fails with it, and `git worktree add` does not read it.
    try write(&f, f.folder, ".git/index", "broken");
    try f.daemon(.available);
    const g = try giver(&f);
    const t = try one(&f, g.key, "{\"prompt\":\"直す\",\"isolation\":\"worktree\",\"role\":\"実装\"}");
    const n = try notIncluded(t);
    try contains(n.warning.?, "調べられませんでした");
    try testing.expect(n.files == null);
}

test "a_subtask_that_cannot_start_is_told_with_why_and_the_others_run" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    const base = "\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"";
    const long = try f.a().alloc(u8, "あ".len * 20_000);
    for (long, 0..) |*b, i| b.* = "あ"[i % "あ".len];
    const tasks = fmt(&f, "[{{{s},\"agent\":\"codex\",\"model\":\"gpt-6.2-sol\"}},{{{s}}},{{\"prompt\":\"調べる\",\"isolation\":\"worktree\",\"role\":\"コード調査\"}},{{\"prompt\":\" \",\"isolation\":\"read\",\"role\":\"コード調査\"}},{{\"prompt\":\"{s}\",\"isolation\":\"read\",\"role\":\"コード調査\"}}]", .{ base, base, long });
    const t = try delegated(&f, g.key, tasks);
    for (t, [_][]const u8{ "failed", "started", "failed", "failed", "failed" }) |x, status| try testing.expectEqualStrings(status, str(x, "status"));
    // (The folder is no repository.)
    for ([_]usize{ 0, 2, 3, 4 }, [_][]const u8{ "gpt-6.2-sol", "git のリポジトリではない", "空です", "長すぎます" }) |i, why| {
        try contains(str(t[i], "error"), why);
        try testing.expect(isNull(t[i].get("session")));
    }
    // The giver and the one that started.
    try testing.expectEqual(2, f.stand.received(f.a(), "session/new").len);

    // More at once than may be, or none, starts nothing.
    for ([_]usize{ 0, orchestration.MAX_TASKS + 1 }) |n| {
        var list: std.ArrayList(u8) = .empty;
        for (0..n) |i| try list.appendSlice(f.a(), fmt(&f, "{s}{{{s}}}", .{ if (i > 0) "," else "", base }));
        const r = try call(&f, g.key, "orchestration_delegate", fmt(&f, "{{\"tasks\":[{s}]}}", .{list.items}));
        try testing.expect(r.failed);
    }
    try testing.expectEqual(2, f.stand.received(f.a(), "session/new").len);
}

test "a_subtask_goes_no_further_than_the_mode_the_session_that_gives_it_is_in" {
    const Case = struct { mode: []const u8, changes: ?[]const u8 };
    for ([_]Case{
        .{ .mode = "accept-edits", .changes = "accept-edits" },
        .{ .mode = "default", .changes = "default" },
        // One that changes nothing gives none that would.
        .{ .mode = "plan", .changes = null },
    }) |c| {
        var f: Fixture = undefined;
        try start(&f);
        defer f.deinit();
        try repository(&f);
        try f.daemon(.available);
        const g = try giver(&f);
        f.stand.switchMode(g.id, c.mode);
        var w = longWait();
        while (agySessions(&f).access(g.id) != access_zig.ofAcp(c.mode)) try w.tick("the mode");
        const t = try delegated(&f, g.key,
            \\[{"prompt":"直す","isolation":"worktree","role":"実装"},{"prompt":"調べる","isolation":"read","role":"コード調査"}]
        );
        if (c.changes) |m| {
            try testing.expectEqualStrings(m, (try conv(&f, str(t[0], "session"))).mode);
        } else {
            try contains(str(t[0], "error"), "ファイルを変えない設定");
            try testing.expectEqual(1, (try worktrees(&f)).len);
        }
        try testing.expectEqualStrings("default", (try conv(&f, str(t[1], "session"))).mode);
    }
}

test "the_replies_of_the_subtasks_that_ended_are_collected_with_what_their_worktrees_changed" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    try testing.expectEqual(0, (try subtasks(&f, g.key, "{}")).len);

    const started = try delegated(&f, g.key,
        \\[{"prompt":"入口を調べる","isolation":"read","name":"調査","role":"コード調査"},
        \\ {"prompt":"区切り：直す","isolation":"worktree","name":"fix","role":"実装"}]
    );
    // What the subtask changes in its worktree: a commit, and a file that is not committed.
    const folder = str(started[1], "folder");
    try write(&f, folder, "a.txt", "a\n");
    _ = try git(&f, folder, &.{ "add", "a.txt" });
    _ = try git(&f, folder, &.{ "commit", "--quiet", "-m", "a を足す" });
    try write(&f, folder, "b.txt", "b\n");

    // One still works when the time is up: it is told so, with what the other answered.
    var r = try subtasks(&f, g.key, "{\"waitSeconds\":1}");
    const first = str(started[0], "session");
    const second = str(started[1], "session");
    const read_one = try subtaskOf(r, first);
    try testing.expectEqualStrings("done", str(read_one, "status"));
    try testing.expectEqualStrings("調査", str(read_one, "name"));
    try contains(str(read_one, "reply"), "入口を調べる");
    try testing.expect(isNull(read_one.get("changes")));
    try testing.expectEqualStrings("working", str(try subtaskOf(r, second), "status"));

    // Called again, it waits for the rest and returns as it ends.
    f.stand.release();
    r = try subtasks(&f, g.key, sessionsArg(&f, second));
    try testing.expectEqual(1, r.len);
    const fix = try subtaskOf(r, second);
    try testing.expectEqualStrings("done", str(fix, "status"));
    try contains(str(fix, "reply"), "書きおわり。");
    const c = fix.get("changes").?;
    try testing.expectEqualStrings(str(started[1], "branch"), str(c, "branch"));
    try testing.expectEqual(1, arr(c, "commits").len);
    try testing.expect(std.mem.endsWith(u8, arr(c, "commits")[0].string, "a を足す"));
    try contains(arr(c, "diffStat")[0].string, "a.txt");
    try f_expect(&f, "[\"?? b.txt\"]", c.get("uncommitted"));

    // gasho-daemon starts again: they are found by the records of the sessions.
    try f.restart();
    r = try subtasks(&f, g.key, "{}");
    for ([_][]const u8{ first, second }) |id| try testing.expectEqualStrings("done", str(try subtaskOf(r, id), "status"));
}

// 4rtofl/Gasho.Daemon#511: what it had written until then was told as its answer.
test "a_subtask_that_the_person_stopped_is_told_as_failed_with_what_it_had_written_and_as_done_once_it_went_on" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    const id = str(try one(&f, g.key, "{\"prompt\":\"長く調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}"), "session");
    try writing(&f, id);
    try testing.expect(agySessions(&f).interrupt(f.a(), id).ok);
    try assertCut(try told(&f, g.key));

    _ = try saidToMock(&f, id, "続けて");
    const done = try told(&f, g.key);
    try testing.expectEqualStrings("done", str(done, "status"));
    try testing.expect(std.mem.startsWith(u8, str(done, "reply"), "応答：続けて"));
}

test "a_subtask_cut_with_gasho_daemon_is_told_as_failed_with_what_it_had_written_and_as_done_once_it_went_on" {
    var f: Fixture = undefined;
    // In a relay, as with nothing set: what is being written is kept as gasho-daemon ends.
    try f.nothingSet();
    defer f.deinit();
    f.mcp_program = MCP;
    try f.daemon(.available);
    const g = try giver(&f);
    const id = str(try one(&f, g.key, "{\"prompt\":\"区切り：調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}"), "session");
    try writing(&f, id);
    f.close();
    var w = longWait();
    while (try f.relays() != 0) {
        f.stand.end();
        try w.tick("the relays");
    }
    try f.daemon(.available);
    try agents.load(f.d);
    try assertCut(try told(&f, g.key));

    _ = try saidToMock(&f, id, "続けて");
    const done = try told(&f, g.key);
    try testing.expectEqualStrings("done", str(done, "status"));
    try testing.expect(std.mem.startsWith(u8, str(done, "reply"), "応答：続けて"));
}

// 4rtofl/Gasho.Daemon#542: it was told only that it had stopped without an answer.
test "a_subtask_that_ends_without_an_answer_as_the_person_refused_what_it_asked_for_is_told_with_that" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    try f.daemon(.available);
    try agents.refreshQwen(f.d);
    const key = try claudeGiver(&f);
    for ([_][]const u8{ "antigravity", "qwen" }) |agent| {
        const t = try one(&f, key, fmt(&f, "{{\"prompt\":\"権限が要ること\",\"isolation\":\"read\",\"agent\":\"{s}\",\"model\":\"" ++ CARBON ++ "\"}}", .{agent}));
        try testing.expectEqualStrings("started", str(t, "status"));
        const id = str(t, "session");
        try refuse(&f, id);
        const r = try subtasks(&f, key, sessionsArg(&f, id));
        try assertRefused(&f, r[0], "null");
    }
}

test "what_a_subtask_wrote_before_it_was_refused_is_not_its_answer_also_after_gasho_daemon_starts_again" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    const id = str(try one(&f, g.key, "{\"prompt\":\"区切り：権限が要ること\",\"isolation\":\"read\",\"role\":\"コード調査\"}"), "session");
    try writing(&f, id);
    f.stand.release();
    try refuse(&f, id);
    const until_then = "\"書きはじめ。書きおわり。\"";
    try assertRefused(&f, try told(&f, g.key), until_then);

    try f.restart();
    try assertRefused(&f, try told(&f, g.key), until_then);

    _ = try saidToMock(&f, id, "続けて");
    const done = try told(&f, g.key);
    try testing.expectEqualStrings("done", str(done, "status"));
    try testing.expect(std.mem.startsWith(u8, str(done, "reply"), "応答：続けて"));
}

test "a_subtask_that_answers_after_the_person_refused_what_it_asked_for_is_done_with_its_answer" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    const t = try one(&f, g.key, "{\"prompt\":\"権限が要ること。断られたら答える\",\"isolation\":\"read\",\"role\":\"コード調査\"}");
    try refuse(&f, str(t, "session"));
    const done = try told(&f, g.key);
    try testing.expectEqualStrings("done", str(done, "status"));
    try testing.expectEqualStrings("やめておきます。", str(done, "reply"));
}

// 4rtofl/Gasho.Daemon#571: what it had said on the way was told with it.
test "the_reply_of_a_subtask_is_what_it_said_last_without_what_it_said_before_it_used_a_tool" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    try f.daemon(.available);
    try agents.refreshQwen(f.d);
    const key = try claudeGiver(&f);
    for ([_][]const u8{ "antigravity", "qwen" }) |agent| {
        const t = try one(&f, key, fmt(&f, "{{\"prompt\":\"区切り：工程を書いてから答える\",\"isolation\":\"read\",\"agent\":\"{s}\",\"model\":\"" ++ CARBON ++ "\"}}", .{agent}));
        try testing.expectEqualStrings("started", str(t, "status"));
        const id = str(t, "session");
        try writing(&f, id);
        f.stand.release();
        const r = try subtasks(&f, key, sessionsArg(&f, id));
        try testing.expectEqualStrings("done", str(r[0], "status"));
        try testing.expect(std.mem.startsWith(u8, str(r[0], "reply"), "応答："));
    }
}

// ---- the usage limits (4rtofl/Gasho.Daemon#511) ------------------------------------------------------------------

const Used = struct { name: []const u8, percent: f64, hours: i64 };

/// The limits of agy's models as usage.get has read them just now.
fn agyUsed(f: *Fixture, models: []const Used) !void {
    const now = util.nowMs();
    var groups: std.ArrayList(u8) = .empty;
    for (models, 0..) |m, i| try groups.appendSlice(f.a(), fmt(f, "{s}{{\"name\":\"{s}\",\"models\":[\"{s}\"],\"fiveHour\":{{\"percent\":{d},\"resetsAt\":{d}}}}}", .{ if (i > 0) "," else "", m.name, m.name, m.percent, now + m.hours * 3_600_000 }));
    const usage = try protocol.AntigravityUsage.parse(f.a(), try parse(f, fmt(f, "{{\"at\":{d},\"groups\":[{s}]}}", .{ now, groups.items })));
    try known.antigravityUsageRead(f.d, "home", usage);
}

const ROLE = "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"実装\"}";

test "a_subtask_is_given_past_a_model_nearly_used_up_from_the_share_the_person_set" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    // Its limits cannot be read here: it is used.
    try testing.expectEqualStrings(CARBON, str(try one(&f, g.key, ROLE), "model"));

    const usedShare = struct {
        fn of(x: *Fixture, percent: f64) !void {
            try agyUsed(x, &.{ .{ .name = CARBON_NAME, .percent = percent, .hours = 2 }, .{ .name = NEON_NAME, .percent = 10, .hours = 2 } });
        }
    }.of;
    try usedShare(&f, 89);
    try testing.expectEqualStrings(CARBON, str(try one(&f, g.key, ROLE), "model"));
    try usedShare(&f, 90);
    var t = try one(&f, g.key, ROLE);
    try testing.expectEqualStrings("started", str(t, "status"));
    try testing.expectEqualStrings(NEON, str(t, "model"));
    try f_expect(&f, "{\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"}", arr(t, "rerouted")[0].get("from"));
    try contains(str(arr(t, "rerouted")[0], "reason"), "Gemini 4 Carbon の 5 時間の利用枠を 90% まで使っています");
    // The screen is told it with the session.
    const rerouted = arr(try screen(&f, str(t, "session")), "rerouted")[0];
    try testing.expectEqualStrings(CARBON, str(rerouted.get("from").?, "model"));
    try testing.expectEqualStrings("near", str(rerouted.get("limit").?, "kind"));
    try f_expect(&f, "90.0", rerouted.get("limit").?.get("percent"));

    // One that names its model is not given to another: it is told that it is near.
    const named = "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"}";
    t = try one(&f, g.key, named);
    try testing.expectEqualStrings(CARBON, str(t, "model"));
    try testing.expect(isNull(t.get("rerouted")));
    try contains(str(t, "limit"), "90%");

    // Used up, it could not do the work.
    try usedShare(&f, 100);
    t = try one(&f, g.key, named);
    try testing.expectEqualStrings("failed", str(t, "status"));
    try contains(str(t, "error"), "上限に達しています");
    try usedShare(&f, 90);

    // The share is the person's to set, for the next call.
    try onHubText(&f, "{\"type\":\"orchestration.settings\",\"settings\":{\"limits\":{\"worker\":91}}}");
    t = try one(&f, g.key, ROLE);
    try testing.expectEqualStrings(CARBON, str(t, "model"));
    try testing.expect(isNull(t.get("rerouted")));

    // None is left: nothing starts, and the one reset first is told.
    const before = f.stand.received(f.a(), "session/new").len;
    try agyUsed(&f, &.{ .{ .name = CARBON_NAME, .percent = 95, .hours = 3 }, .{ .name = NEON_NAME, .percent = 99, .hours = 1 } });
    t = try one(&f, g.key, ROLE);
    try testing.expectEqualStrings("failed", str(t, "status"));
    try contains(str(t, "error"), "いちばん早くリセットされるのは Antigravity の " ++ NEON);
    try testing.expectEqual(before, f.stand.received(f.a(), "session/new").len);
}

test "the_limits_are_read_when_work_is_given_and_a_model_nearly_used_up_is_passed_over" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    // agy itself, as far as it tells its usage.
    const program = try f.path("agy");
    const asked = try f.path("asked");
    const usage = "{\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"description\":\"Models within this group: Gemini 4 Carbon\",\"buckets\":[{\"window\":\"weekly\",\"remaining_fraction\":0.0625,\"reset_time\":\"2099-01-01T00:00:00Z\"},{\"window\":\"5h\",\"remaining_fraction\":1}]}]}}}";
    try util.writeProgram(io, program, fmt(&f, "#!/bin/sh\necho \"$*\" >> '{s}'\necho '{s}'\n", .{ asked, usage }));
    f.agy_bin = program;
    try f.daemon(.available);
    const g = try giver(&f);
    for (0..2) |_| {
        const t = try one(&f, g.key, ROLE);
        try testing.expectEqualStrings(NEON, str(t, "model"));
        try contains(str(arr(t, "rerouted")[0], "reason"), "Gemini Models の週の利用枠を 93% まで使っています");
    }
    var lines = std.mem.splitScalar(u8, try fs.readFile(f.a(), io, asked), '\n');
    var usages: usize = 0;
    while (lines.next()) |l| usages += @intFromBool(std.mem.eql(u8, l, "usage --json"));
    try testing.expectEqual(1, usages);
}

const FIX = "{\"prompt\":\"区切り：直す\",\"isolation\":\"worktree\",\"name\":\"fix\",\"role\":\"実装\"}";

test "a_subtask_that_stops_at_a_usage_limit_goes_on_in_its_worktree_on_the_next_model_of_its_role" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try spend(&f, CARBON, QUOTA);
    try f.daemon(.available);
    const g = try giver(&f);
    const first = try one(&f, g.key, FIX);
    try testing.expectEqualStrings(CARBON, str(first, "model"));
    // What it did until then: a file that is not committed.
    const folder = str(first, "folder");
    try write(&f, folder, "half.txt", "半分\n");
    f.stand.release();

    try untilStarted(&f, g.id, 2);
    const next = try newest(&f, g.id, str(first, "session"));
    try untilSaid(&f, next, 1);
    const c = try conv(&f, next);
    try testing.expectEqualStrings(folder, c.cwd);
    try testing.expectEqualStrings(NEON, c.model);
    const said = c.said.items[0].text;
    try contains(said, "途中まで進め");
    try contains(said, "コミットしていない変更");
    try testing.expect(std.mem.endsWith(u8, said, "区切り：直す"));
    try testing.expectEqual(2, (try worktrees(&f)).len);
    f.stand.release();

    // The new one is told alone, also by the id of the one that stopped, which stays.
    const done = try told(&f, g.key);
    try testing.expectEqualStrings(next, str(done, "session"));
    try testing.expectEqualStrings("done", str(done, "status"));
    try contains(str(done, "reply"), "書きおわり。");
    const changes = done.get("changes").?;
    try testing.expectEqualStrings(str(first, "branch"), str(changes, "branch"));
    try f_expect(&f, "[\"?? half.txt\"]", changes.get("uncommitted"));
    try testing.expectEqualStrings(CARBON, str(arr(done, "rerouted")[0].get("from").?, "model"));
    try contains(str(arr(done, "rerouted")[0], "reason"), "上限に達しています（リセット：");
    const by_first = try subtasks(&f, g.key, sessionsArg(&f, str(first, "session")));
    try testing.expectEqual(1, by_first.len);
    try testing.expectEqualStrings(str(done, "session"), str(by_first[0], "session"));
    try testing.expectEqual(2, (try startedBy(&f, g.id)).len);

    // Until it is reset, the next work of the role goes past it.
    const t = try one(&f, g.key, ROLE);
    try testing.expectEqualStrings(NEON, str(t, "model"));
    try testing.expectEqualStrings(CARBON, str(arr(t, "rerouted")[0].get("from").?, "model"));

    // gasho-daemon starts again: it still knows which went on with it, and gives it to no other.
    try f.restart();
    const again = try subtasks(&f, g.key, sessionsArg(&f, str(first, "session")));
    try testing.expectEqual(1, again.len);
    try testing.expectEqualStrings(next, str(again[0], "session"));
    try f_expect(&f, try json.stringifyAlloc(f.a(), done.get("rerouted").?), again[0].get("rerouted"));
}

fn inputFrom(f: *Fixture, id: []const u8, from: session_input.InputFrom) !bool {
    const r = try session_input.inputFrom(f.d.session.launched.?, f.a(), "late", id, "続けて", .{}, &.{}, from);
    return r.ok;
}

// The worktree is one session's at a time.
test "a_subtask_that_goes_on_by_itself_while_the_next_model_is_got_ready_is_not_given_on" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try spend(&f, CARBON, QUOTA);
    try f.daemon(.available);
    const g = try giver(&f);
    const first = try one(&f, g.key, FIX);
    const id = str(first, "session");

    const asked_so_far = f.stand.received(f.a(), "session/new").len;
    const gate = try hold(&f, "session/new");
    f.stand.release();
    try untilNewCount(&f, "session/new", asked_so_far);
    // Its limit was reset meanwhile, and the person has it go on.
    unspend(&f);
    _ = try saidToMock(&f, id, "続けて");
    const prompts = f.stand.received(f.a(), "session/prompt").len;
    gate.notifyOne(io);
    var w = longWait();
    while (f.stand.received(f.a(), "session/new").len != asked_so_far + 1 or (try startedBy(&f, g.id)).len != 1) try w.tick("settled");
    try io.sleep(.fromMilliseconds(500), .awake);
    try testing.expectEqual(1, (try startedBy(&f, g.id)).len);
    try testing.expectEqual(prompts, f.stand.received(f.a(), "session/prompt").len);
    var r = try subtasks(&f, g.key, "{}");
    try testing.expectEqualStrings(id, str(r[0], "session"));
    try testing.expectEqualStrings("done", str(r[0], "status"));

    // It stops once more: that is another stop, and it is given on.
    try spend(&f, CARBON, QUOTA);
    _ = try saidToMock(&f, id, "続けて");
    try untilStarted(&f, g.id, 2);
    f.stand.release();
    r = try subtasks(&f, g.key, "{}");
    try testing.expect(!std.mem.eql(u8, id, str(r[0], "session")));

    // Nothing but the person has the one before go on then: no automation, and no message sent at a time.
    try testing.expect(!try inputFrom(&f, id, .automation));
    try testing.expect(!try inputFrom(&f, id, .control));
    try testing.expect(try inputFrom(&f, id, .screen));
}

fn untilAllIdle(f: *Fixture) !void {
    var w = longWait();
    while (true) {
        for (sessionsOfAgy(f)) |s| {
            if (s.status != .idle) break;
        } else return;
        try w.tick("idle");
    }
}

// The mark of a turn cut before tells nothing of the one that stopped at a usage limit since.
test "a_subtask_that_went_on_after_a_cut_and_stops_at_a_usage_limit_is_working_until_the_next_model_goes_on" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    const id = str(try one(&f, g.key, "{\"prompt\":\"長く調べる\",\"isolation\":\"read\",\"role\":\"実装\"}"), "session");
    try writing(&f, id);
    try testing.expect(agySessions(&f).interrupt(f.a(), id).ok);
    try untilAllIdle(&f);

    const asked_so_far = f.stand.received(f.a(), "session/new").len;
    try spend(&f, CARBON, QUOTA);
    const gate = try hold(&f, "session/new");
    _ = try saidToMock(&f, id, "続けて");
    try untilNewCount(&f, "session/new", asked_so_far);
    var r = try subtasks(&f, g.key, "{\"waitSeconds\":0}");
    try testing.expectEqualStrings(id, str(r[0], "session"));
    try testing.expectEqualStrings("working", str(r[0], "status"));
    gate.notifyOne(io);
    // The next one is told to do the same, and stays writing until it is stopped.
    var w = longWait();
    while (try reroute.handedTo(f.d, f.a(), id) == null) try w.tick("handed on");
    r = try subtasks(&f, g.key, "{\"waitSeconds\":0}");
    try testing.expect(!std.mem.eql(u8, id, str(r[0], "session")));
    try testing.expectEqualStrings("working", str(r[0], "status"));
}

test "a_subtask_is_tried_once_on_each_model_and_then_told_as_stopped_with_when_one_is_reset" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try spend(&f, CARBON, QUOTA);
    try spend(&f, NEON, QUOTA);
    try f.daemon(.available);
    const g = try giver(&f);
    _ = try one(&f, g.key, ROLE);
    const all = try subtasks(&f, g.key, "{}");
    try testing.expectEqual(1, all.len);
    try testing.expectEqualStrings("failed", str(all[0], "status"));
    try contains(str(all[0], "error"), "上限に達しています");
    try contains(str(all[0], "error"), "いちばん早くリセットされるのは");
    try testing.expectEqual(1, arr(all[0], "rerouted").len);
    // Asked again, it starts nothing more.
    _ = try subtasks(&f, g.key, "{}");
    try testing.expectEqual(2, (try startedBy(&f, g.id)).len);
}

test "a_subtask_on_the_model_it_names_and_one_that_ends_for_another_reason_stay_where_they_are" {
    const BUSY = "Resource has been exhausted (e.g. check quota).";
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try spend(&f, CARBON, BUSY);
    try spend(&f, NEON, QUOTA);
    try f.daemon(.available);
    const g = try giver(&f);
    const named_task = "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"name\":\"指定\",\"agent\":\"antigravity\",\"model\":\"" ++ NEON ++ "\"}";
    _ = try delegated(&f, g.key, "[{\"prompt\":\"調べる\",\"isolation\":\"read\",\"name\":\"混雑\",\"role\":\"実装\"}," ++ named_task ++ "]");
    const all = try subtasks(&f, g.key, "{}");
    const of = struct {
        fn of(list: []const Value, name: []const u8) !Value {
            for (list) |s| if (std.mem.eql(u8, str(s, "name"), name)) return s;
            return error.TestNoSubtask;
        }
    }.of;
    // As without the limits: what it said last.
    try testing.expectEqualStrings("done", str(try of(all, "混雑"), "status"));
    try testing.expectEqualStrings(BUSY, str(try of(all, "混雑"), "reply"));
    const named = try of(all, "指定");
    try testing.expectEqualStrings("failed", str(named, "status"));
    try contains(str(named, "error"), "上限に達しています（リセット：");
    try contains(str(named, "error"), "ほかのモデルには替えていません");
    try testing.expectEqual(2, (try startedBy(&f, g.id)).len);
    // Named again, it is not started before its limit is reset.
    const t = try one(&f, g.key, named_task);
    try contains(str(t, "error"), "上限に達しています（リセット：");
    try testing.expectEqual(2, (try startedBy(&f, g.id)).len);
}

test "a_session_that_the_person_started_stops_at_a_usage_limit_as_it_did" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try spend(&f, NEON, QUOTA);
    try f.daemon(.available);
    // Its own model is nearly used up already.
    try agyUsed(&f, &.{.{ .name = NEON_NAME, .percent = 99, .hours = 1 }});
    const id = str(try launchFrom(&f, ""), "sessionId");
    try testing.expectEqualStrings(NEON, (try conv(&f, id)).model);
    const last = try saidToMock(&f, id, "調べて");
    try testing.expectEqualStrings(std.mem.trim(u8, QUOTA, "\n "), std.mem.trim(u8, last, "\n "));
    try io.sleep(.fromMilliseconds(300), .awake);
    const all = try screens(&f);
    try testing.expectEqual(1, all.len);
    try testing.expectEqualStrings(id, str(all[0], "sessionId"));
    try testing.expect(isNull(all[0].get("rerouted")));
    try testing.expect(!exists(try f.path("subtasks.json")));
}

test "a_subtask_that_asks_the_person_is_told_at_once_with_what_it_asks_and_ends_once_answered" {
    const Case = struct { prompt: []const u8, reason: []const u8, reply: []const u8 };
    for ([_]Case{
        .{ .prompt = "権限が要ること", .reason = "許可", .reply = "許可を受けました" },
        .{ .prompt = "質問がある", .reason = "A と B のどちらで進めますか？", .reply = "" },
    }) |c| {
        var f: Fixture = undefined;
        try start(&f);
        defer f.deinit();
        try f.daemon(.available);
        const g = try giver(&f);
        const started = try delegated(&f, g.key, fmt(&f, "[{{\"prompt\":\"{s}\",\"isolation\":\"read\",\"role\":\"コード調査\"}},{{\"prompt\":\"区切り\",\"isolation\":\"read\",\"role\":\"コード調査\"}}]", .{c.prompt}));
        const id = str(started[0], "session");
        // The other works on, and the wait is long: it does not go on until its end.
        const at = util.nowMs();
        const r = try collected(&f, g.key, "{}");
        try testing.expect(util.nowMs() - at < 20_000);
        const asking = try subtaskOf(arr(r, "subtasks"), id);
        try testing.expectEqualStrings("waiting", str(asking, "status"));
        try contains(str(asking, "reason"), c.reason);
        try contains(str(r, "note"), "利用者");
        if (c.reply.len == 0) continue;
        try allow(&f, id, try untilAsks(&f, id));
        const after = try subtasks(&f, g.key, sessionsArg(&f, id));
        try testing.expectEqualStrings("done", str(after[0], "status"));
        try contains(str(after[0], "reply"), c.reply);
    }
}

test "nothing_of_a_session_that_is_no_subtask_of_the_caller_is_collected" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const g = try giver(&f);
    // One that it started with `gasho-daemon session launch`, and one of the person's.
    var others: std.ArrayList([]const u8) = .empty;
    try others.append(f.a(), g.id);
    for ([_]?[]const u8{ g.id, null }) |by| {
        const more = if (by) |p| fmt(&f, ",\"launchedBy\":{s}", .{quoted(&f, p)}) else "";
        const r = try control(&f, fmt(&f, "{{\"op\":\"session.launch\",\"cwd\":{s},\"agent\":\"antigravity\"{s}}}", .{ quoted(&f, f.folder), more }));
        try others.append(f.a(), str(r, "sessionId"));
    }
    // A subtask of another session with the tools.
    try ok(try launchFrom(&f, ",\"orchestration\":true"));
    const new = f.stand.received(f.a(), "session/new");
    const second = str(new[3].get("params").?.get("mcpServers").?.array.items[0].get("env").?.array.items[0], "value");
    const theirs = try one(&f, second, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}");
    try others.append(f.a(), str(theirs, "session"));

    try testing.expectEqual(0, (try subtasks(&f, g.key, "{}")).len);
    try others.append(f.a(), "nobody");
    for (others.items) |id| {
        const r = try call(&f, g.key, "orchestration_collect", sessionsArg(&f, id));
        try testing.expect(r.failed);
        try contains(r.text, "このセッションが任せたサブタスクではありません");
    }
    try testing.expectEqual(1, (try subtasks(&f, second, "{}")).len);
}

// ---- the mock of Antigravity (mock/agy.zig) ----------------------------------------------------------------------

/// A session of the mock, started with the orchestration tools or without: it reaches the daemon over its control
/// socket, as it does with the mocks on. Its id.
fn mocked(f: *Fixture, orchestrating: bool) ![]const u8 {
    f.mcp_program = MCP;
    const dir = try f.path("mock-agy");
    f.stand.lock();
    f.stand.world.mock = dir;
    f.stand.unlock();
    try f.daemon(.available);
    try f.d.startControl();
    const r = try launchFrom(f, fmt(f, ",\"orchestration\":{}", .{orchestrating}));
    try ok(r);
    return str(r, "sessionId");
}

fn namedSession(all: []const protocol.SessionInfo, name: []const u8) !protocol.SessionInfo {
    for (all) |s| if (s.name) |n| if (std.mem.eql(u8, n, name)) return s;
    return error.TestNoSession;
}

// 4rtofl/Gasho.Daemon#501
test "the_mock_gives_work_to_sessions_of_their_own_and_sums_up_what_they_answered" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try repository(&f);
    const parent = try mocked(&f, true);
    var last = try saidToMock(&f, parent, "/mock:orchestrate-read");
    const given = try startedBy(&f, parent);
    try testing.expectEqual(3, given.len);
    for (given) |s| try testing.expectEqualStrings(f.folder, s.cwd);
    for ([_][]const u8{ "構成を調べる", "README を読む", "試験を調べる" }) |name| {
        try contains(last, fmt(&f, "- {s}（antigravity・gemini-4-mock）：完了「", .{name}));
    }
    try testing.expectEqual(1, (try worktrees(&f)).len);

    last = try saidToMock(&f, parent, "/mock:orchestrate-worktree");
    try testing.expectEqual(5, (try startedBy(&f, parent)).len);
    try testing.expectEqual(3, (try worktrees(&f)).len);
    for ([_][]const u8{ "add-icon", "add-banner" }) |name| {
        const prefix = fmt(&f, "- {s}（antigravity・gemini-4-mock）：完了「", .{name});
        var lines = std.mem.splitScalar(u8, last, '\n');
        const line = while (lines.next()) |l| {
            if (std.mem.startsWith(u8, l, prefix)) break l;
        } else {
            std.debug.print("{s}\n", .{last});
            return error.TestNoLine;
        };
        try contains(line, fmt(&f, "ブランチ `{s}-", .{name}));
        try testing.expect(std.mem.endsWith(u8, line, "コミットしていない変更 1 件"));
    }
}

test "the_mock_says_that_a_subtask_waits_for_the_person_and_it_goes_on_once_answered" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const parent = try mocked(&f, true);
    const last = try saidToMock(&f, parent, "/mock:orchestrate-ask");
    try contains(last, "- 許可の要る作業（antigravity・gemini-4-mock）：確認待ち（");
    const given = try startedBy(&f, parent);
    try testing.expectEqual(2, given.len);
    const asking = try namedSession(given, "許可の要る作業");
    try allow(&f, asking.session_id, asking.permission_requests.?[0].id);
    var w = longWait();
    while (!std.mem.startsWith(u8, try lastText(&f, asking.session_id), "gasho-mock.txt を作りました")) try w.tick("it goes on");
}

// 4rtofl/Gasho.Daemon#554: what the screens show of subtasks, all at once.
test "the_mock_gives_work_that_asks_the_person_that_fails_and_that_is_done" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const parent = try mocked(&f, true);
    const last = try saidToMock(&f, parent, "/mock:orchestrate-mixed");
    try contains(last, "- 許可の要る作業（antigravity・gemini-4-mock）：確認待ち（");
    const given = try startedBy(&f, parent);
    try testing.expectEqual(4, given.len);
    for ([_][]const u8{ "図をかく", "構成を調べる", "上限で止まる作業" }, [_][]const u8{ "done", "done", "failed" }) |name, outcome| {
        try ended(&f, (try namedSession(given, name)).session_id, outcome);
    }
    const asking = (try namedSession(given, "許可の要る作業")).session_id;
    _ = try untilAsks(&f, asking);
    try expectMark(&f, fmt(&f, "{{\"firstSessionId\":{s}}}", .{quoted(&f, asking)}), asking);
}

// 4rtofl/Gasho.Daemon#511
test "the_mock_gives_work_that_stops_at_a_usage_limit_and_says_when_no_other_model_can_take_it" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const parent = try mocked(&f, true);
    try onHubText(&f, "{\"type\":\"orchestration.settings\",\"settings\":{\"roles\":[{\"name\":\"実装\",\"candidates\":[{\"agent\":\"antigravity\",\"model\":\"gemini-4-mock\"}]}]}}");
    const last = try saidToMock(&f, parent, "/mock:orchestrate-limit");
    try contains(last, "- 上限で止まる作業（antigravity・gemini-4-mock）：失敗（");
    try contains(last, "上限に達しています（リセット：");
    try contains(last, "いちばん早くリセットされるのは");
    try testing.expectEqual(1, (try startedBy(&f, parent)).len);
    // Until it is reset, a session on it is given nothing more.
    _ = try saidToMock(&f, parent, "/mock:orchestrate-limit");
    try testing.expectEqual(1, (try startedBy(&f, parent)).len);
}

fn handoffOf(f: *Fixture, id: []const u8) !?Value {
    const h = (try screen(f, id)).get("handoff") orelse return null;
    return if (h == .object) h else null;
}

fn untilHandoff(f: *Fixture, id: []const u8) !Value {
    var w = longWait();
    while (true) {
        if (try handoffOf(f, id)) |h| return h;
        try w.tick("the question");
    }
}

// 4rtofl/Gasho.Daemon#512
test "the_mock_that_gives_work_and_stops_at_its_own_limit_has_the_person_asked_to_hand_it_on" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const parent = try mocked(&f, true);
    _ = try saidToMock(&f, parent, "/mock:orchestrate-stop");
    const h = try untilHandoff(&f, parent);
    try testing.expectEqualStrings("antigravity", str(h.get("limit").?, "agent"));
    try testing.expectEqualStrings("reached", str(h.get("limit").?, "kind"));
    // The mock has one model, and no other agent is here.
    try testing.expectEqual(0, arr(h, "candidates").len);
    try testing.expectEqual(1, (try startedBy(&f, parent)).len);
}

test "the_mock_started_without_the_orchestration_tools_starts_no_session" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const id = try mocked(&f, false);
    for ([_][]const u8{ "orchestrate-read", "orchestrate-worktree", "orchestrate-ask", "orchestrate-mixed", "orchestrate-limit", "orchestrate-near", "orchestrate-stop", "handoff" }) |scenario| {
        const last = try saidToMock(&f, id, fmt(&f, "/mock:{s}", .{scenario}));
        try testing.expect(std.mem.endsWith(u8, last, @import("mock/orchestration.zig").NO_TOOLS_TEXT));
    }
    try testing.expectEqual(1, sessionsOfAgy(&f).len);
}

// ---- tests/carried.rs: worktrees made with the uncommitted changes (4rtofl/Gasho.Daemon#570) ----------------------

/// A repository with one file changed, one staged and then changed again, one deleted, a new one, an ignored one, and
/// something in its stash.
fn changed(f: *Fixture) !void {
    try repository(f);
    const work = f.folder;
    for ([_][]const u8{ "a.txt", "b.txt", "gone.txt", ".gitignore" }, [_][]const u8{ "a\n", "b\n", "", "ignored/\n" }) |name, text| try write(f, work, name, text);
    _ = try git(f, work, &.{ "add", "--all" });
    _ = try git(f, work, &.{ "commit", "--quiet", "-m", "files" });
    try write(f, work, "a.txt", "stashed\n");
    _ = try git(f, work, &.{ "stash", "--quiet" });
    try write(f, work, "b.txt", "staged\n");
    _ = try git(f, work, &.{ "add", "b.txt" });
    try write(f, work, "b.txt", "after\n");
    // As long as it was, and at about the time the index was written: only its text tells that it changed.
    try write(f, work, "a.txt", "A\n");
    try Io.Dir.cwd().deleteFile(io, fmt(f, "{s}/gone.txt", .{work}));
    try write(f, work, "新しい/c.txt", "c\n");
    try write(f, work, "ignored/d.txt", "d\n");
}

const FILES = [_][]const u8{ "a.txt", "b.txt", "gone.txt", "新しい/c.txt", "ignored/d.txt" };

/// What giving a subtask leaves as it is: the index, the branch, the stash and the files.
fn stateOf(f: *Fixture, folder: []const u8) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(f.a(), read(f, folder, ".git/index") orelse "none");
    const commands = [_][]const []const u8{
        &.{ "symbolic-ref", "HEAD" },
        &.{ "rev-parse", "HEAD" },
        &.{ "stash", "list", "--format=%H" },
        &.{ "--no-optional-locks", "status", "--porcelain", "--untracked-files=all" },
    };
    for (commands) |c| try out.appendSlice(f.a(), try gitOut(f, folder, c));
    for (FILES) |name| try out.appendSlice(f.a(), fmt(f, "|{s}", .{read(f, folder, name) orelse "(none)"}));
    return out.items;
}

/// Takes what the subtask `started` changed itself to the repository `into`, as the rule says to.
fn take(f: *Fixture, started: Value, into: []const u8) !void {
    const folder = str(started, "folder");
    const patch = try f.path(fmt(f, "patch{s}", .{requestId(f)}));
    _ = try git(f, folder, &.{ "add", "-A" });
    _ = try git(f, folder, &.{ "diff", "--cached", "--binary", fmt(f, "--output={s}", .{patch}), str(started, "base") });
    _ = try git(f, into, &.{ "apply", patch });
}

fn carriedTask(f: *Fixture, more: []const u8) []const u8 {
    // The fields of `more` go after, and win.
    return fmt(f, "{{\"prompt\":\"直す\",\"isolation\":\"worktree\",\"name\":\"fix\",\"role\":\"実装\",\"includeUncommitted\":true{s}}}", .{more});
}

fn carriedWith(f: *Fixture, fields: []const u8) []const u8 {
    return fmt(f, "{{{s}}}", .{fields});
}

test "a_subtask_asked_for_with_the_uncommitted_changes_has_them_and_they_stay_where_they_are" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try changed(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    const before = try stateOf(&f, f.folder);
    const t = try one(&f, g.key, carriedTask(&f, ""));
    try expectIncluded(t);
    try testing.expectEqualStrings(before, try stateOf(&f, f.folder));

    const folder = str(t, "folder");
    const want = [_]?[]const u8{ "A\n", "after\n", null, "c\n", null };
    for (FILES, want) |name, text| try testing.expectEqualDeep(text, read(&f, folder, name));
    // They are one commit on the one checked out where the work is given, from which the subtask starts.
    const base = str(t, "base");
    try testing.expectEqualStrings(base, try gitOut(&f, folder, &.{ "rev-parse", "HEAD" }));
    try testing.expectEqualStrings(try gitOut(&f, f.folder, &.{ "rev-parse", "HEAD" }), try gitOut(&f, folder, &.{ "rev-parse", "HEAD^" }));
    try testing.expectEqualStrings("", try gitOut(&f, folder, &.{ "status", "--porcelain" }));
}

test "a_subtask_starts_at_the_commit_checked_out_unless_there_are_changes_that_it_is_asked_for_with" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try changed(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    const head = try gitOut(&f, f.folder, &.{ "rev-parse", "HEAD" });
    const plain = carriedWith(&f, "\"prompt\":\"直す\",\"isolation\":\"worktree\",\"role\":\"実装\"");
    const off = carriedWith(&f, "\"prompt\":\"直す\",\"isolation\":\"worktree\",\"name\":\"fix\",\"role\":\"実装\",\"includeUncommitted\":false");
    for ([_][]const u8{ plain, off }) |asked| {
        const t = try one(&f, g.key, asked);
        const folder = str(t, "folder");
        try testing.expectEqualStrings(head, try gitOut(&f, folder, &.{ "rev-parse", "HEAD" }));
        try testing.expectEqualStrings("a\n", read(&f, folder, "a.txt").?);
        try testing.expect(isNull(t.get("base")));
    }
    // Asked for, with nothing to include.
    _ = try git(&f, f.folder, &.{ "add", "--all" });
    _ = try git(&f, f.folder, &.{ "commit", "--quiet", "-m", "all" });
    const t = try one(&f, g.key, carriedTask(&f, ""));
    try testing.expectEqualStrings(try gitOut(&f, f.folder, &.{ "rev-parse", "HEAD" }), str(t, "base"));
    try expectIncluded(t);
}

test "only_what_a_subtask_changed_itself_is_collected_and_can_be_taken_over_the_changes_it_was_given" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try changed(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    const started = try one(&f, g.key, carriedWith(&f, "\"prompt\":\"区切り：直す\",\"isolation\":\"worktree\",\"name\":\"fix\",\"role\":\"実装\",\"includeUncommitted\":true"));
    const folder = str(started, "folder");
    // One of the files that it was given changed.
    try write(&f, folder, "a.txt", "A\nmore\n");
    _ = try git(&f, folder, &.{ "commit", "--quiet", "--all", "-m", "a を直す" });
    try write(&f, folder, "e.txt", "e\n");
    f.stand.release();
    const t = try told(&f, g.key);
    try testing.expectEqualStrings("done", str(t, "status"));
    const c = t.get("changes").?;
    try testing.expectEqual(1, arr(c, "commits").len);
    try testing.expect(std.mem.endsWith(u8, arr(c, "commits")[0].string, "a を直す"));
    const diff = arr(c, "diffStat");
    try testing.expectEqual(2, diff.len);
    try contains(diff[0].string, "a.txt");
    try f_expect(&f, "[\"?? e.txt\"]", c.get("uncommitted"));

    try take(&f, started, f.folder);
    for ([_][]const u8{ "a.txt", "b.txt", "e.txt" }, [_][]const u8{ "A\nmore\n", "after\n", "e\n" }) |name, text| {
        try testing.expectEqualStrings(text, read(&f, f.folder, name).?);
    }
}

test "a_subtask_in_the_folder_itself_does_not_start_when_it_is_asked_for_with_the_uncommitted_changes" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try changed(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    const t = try one(&f, g.key, carriedWith(&f, "\"prompt\":\"直す\",\"isolation\":\"read\",\"name\":\"fix\",\"role\":\"実装\",\"includeUncommitted\":true"));
    try testing.expectEqualStrings("failed", str(t, "status"));
    try contains(str(t, "error"), "includeUncommitted");
    try testing.expectEqual(0, (try startedBy(&f, g.id)).len);
}

test "a_subtask_whose_uncommitted_changes_cannot_be_included_does_not_start_and_leaves_nothing" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    // git reads no change with it, and would make a worktree all the same.
    try write(&f, f.folder, ".git/index", "broken");
    try f.daemon(.available);
    const g = try giver(&f);
    const t = try one(&f, g.key, carriedTask(&f, ""));
    try testing.expectEqualStrings("failed", str(t, "status"));
    try contains(str(t, "error"), "持ち込めなかった");
    try contains(str(t, "error"), "index");
    try testing.expectEqual(0, (try startedBy(&f, g.id)).len);
    try testing.expectEqual(1, (try worktrees(&f)).len);
    try testing.expectEqualStrings("main", try gitOut(&f, f.folder, &.{ "branch", "--format=%(refname:short)" }));
}

test "the_changes_in_submodules_and_in_other_repositories_inside_are_told_as_not_included" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    const other = try f.path("other");
    try fs.makeDirs(io, other, 0o700);
    try repositoryIn(&f, other);
    try write(&f, other, "s.txt", "s\n");
    _ = try git(&f, other, &.{ "add", "s.txt" });
    _ = try git(&f, other, &.{ "commit", "--quiet", "-m", "s" });
    _ = try git(&f, f.folder, &.{ "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", other, "sub" });
    _ = try git(&f, f.folder, &.{ "commit", "--quiet", "-m", "sub" });
    try write(&f, f.folder, "sub/s.txt", "changed\n");
    const inner = fmt(&f, "{s}/inner", .{f.folder});
    try fs.makeDirs(io, inner, 0o700);
    try repositoryIn(&f, inner);
    try write(&f, f.folder, "a.txt", "a\n");

    try f.daemon(.available);
    const g = try giver(&f);
    const t = try one(&f, g.key, carriedTask(&f, ""));
    const n = try notIncluded(t);
    try contains(n.warning.?, "持ち込めませんでした");
    try f_expect(&f, "[\" M sub\",\"?? inner/\"]", n.files);
    try testing.expectEqualStrings("a\n", read(&f, str(t, "folder"), "a.txt").?);
}

test "a_subtask_given_the_uncommitted_changes_goes_on_from_the_same_commit_on_the_next_model_of_its_role" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try changed(&f);
    try spend(&f, CARBON, QUOTA);
    try f.daemon(.available);
    const g = try giver(&f);
    const first = try one(&f, g.key, carriedWith(&f, "\"prompt\":\"区切り：直す\",\"isolation\":\"worktree\",\"name\":\"fix\",\"role\":\"実装\",\"includeUncommitted\":true"));
    try testing.expectEqualStrings(CARBON, str(first, "model"));
    const folder = str(first, "folder");
    try write(&f, folder, "half.txt", "半分\n");
    f.stand.release();
    try untilStarted(&f, g.id, 2);
    const next = try newest(&f, g.id, str(first, "session"));
    try untilSaid(&f, next, 1);
    try testing.expectEqualStrings(folder, (try conv(&f, next)).cwd);
    try testing.expectEqualStrings(str(first, "base"), try gitOut(&f, folder, &.{ "rev-parse", "HEAD" }));
    f.stand.release();
    const t = try told(&f, g.key);
    try testing.expectEqualStrings(next, str(t, "session"));
    try testing.expectEqualStrings("done", str(t, "status"));
    // What it was given is no change of its own.
    const c = t.get("changes").?;
    try f_expect(&f, "[]", c.get("commits"));
    try f_expect(&f, "[]", c.get("diffStat"));
    try f_expect(&f, "[\"?? half.txt\"]", c.get("uncommitted"));
    try testing.expectEqual(2, (try worktrees(&f)).len);
}

// ---- tests/elsewhere.rs: another folder than the giver's (4rtofl/Gasho.Daemon#551) -------------------------------

/// A session of Claude Code in the repository `work`, and another repository beside it. The subtasks are Qwen Code's.
const Two = struct {
    f: Fixture,
    key: []const u8,
    other: []const u8,

    fn inMode(t: *Two, mode: []const u8) !void {
        try t.f.withQwen();
        errdefer t.f.deinit();
        const f = &t.f;
        try repository(f);
        const other = fmt(f, "{s}/other", .{try realpath(f, f.dir)});
        try fs.makeDirs(io, other, 0o700);
        try repositoryIn(f, other);
        t.other = other;
        try f.daemon(.available);
        try agents.refreshQwen(f.d);
        t.key = try claudeGiver(f);
        reading.notePermissionMode(f.d.session.central.?, f.a(), try parse(f, fmt(f, "{{\"session_id\":\"claude-1\",\"permission_mode\":\"{s}\"}}", .{mode})));
    }

    fn path(t: *Two, name: []const u8) []const u8 {
        return fmt(&t.f, "{s}/{s}", .{ t.f.dir, name });
    }

    fn give(t: *Two, tasks: []const []const u8) ![]const Value {
        return delegated(&t.f, t.key, fmt(&t.f, "[{s}]", .{try std.mem.join(t.f.a(), ",", tasks)}));
    }

    fn task(t: *Two, isolation: []const u8, more: []const u8) []const u8 {
        return fmt(&t.f, "{{\"prompt\":\"進める\",\"isolation\":\"{s}\",\"name\":\"fix\",\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\"{s}}}", .{ isolation, more });
    }

    fn folder(t: *Two, path_: []const u8) []const u8 {
        return fmt(&t.f, ",\"folder\":{s}", .{quoted(&t.f, path_)});
    }

    fn cwdOf(t: *Two, told_: Value) ![]const u8 {
        return (try conv(&t.f, str(told_, "session"))).cwd;
    }

    /// The first message of a subtask.
    fn first(t: *Two, told_: Value) ![]const u8 {
        const id = str(told_, "session");
        try untilSaid(&t.f, id, 1);
        return (try conv(&t.f, id)).said.items[0].text;
    }
};

test "a_subtask_that_changes_files_in_another_repository_has_its_worktree_and_branch_there" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    // Through ".." and a link: it is the folder they lead to.
    try Io.Dir.cwd().symLink(io, t.other, t.path("link"), .{});
    const told_ = (try t.give(&.{t.task("worktree", t.folder(t.path("work/../link")))}))[0];
    try testing.expectEqualStrings("started", str(told_, "status"));
    const folder = str(told_, "folder");
    const branch = str(told_, "branch");
    try testing.expectEqualStrings(fmt(&t.f, "{s}-worktrees/{s}", .{ t.other, branch }), folder);
    try testing.expectEqualStrings(folder, try t.cwdOf(told_));
    const made = try worktreesIn(&t.f, t.other);
    try testing.expectEqual(2, made.len);
    try testing.expectEqualStrings(t.other, made[0]);
    try testing.expectEqualStrings(folder, made[1]);
    try testing.expectEqual(1, (try worktrees(&t.f)).len);
    try contains(try t.first(told_), fmt(&t.f, "ブランチ {s}", .{branch}));
}

// 4rtofl/Gasho.Daemon#569
test "a_subtask_in_another_repository_is_told_with_the_uncommitted_changes_of_that_one" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    try write(&t.f, t.f.dir, "work/here.txt", "");
    const there = t.task("worktree", t.folder(t.other));
    try expectIncluded((try t.give(&.{there}))[0]);
    try write(&t.f, t.f.dir, "other/there.txt", "");
    const n = try notIncluded((try t.give(&.{there}))[0]);
    try contains(n.warning.?, "入っていません");
    try f_expect(&t.f, "[\"?? there.txt\"]", n.files);
}

// 4rtofl/Gasho.Daemon#570
test "what_a_subtask_changed_over_the_uncommitted_changes_of_another_repository_is_taken_there" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    const repositories = [_][]const u8{ t.f.folder, t.other };
    for (repositories, [_][]const u8{ "own\n", "other\n" }) |folder, text| {
        try write(&t.f, folder, "a.txt", "a\n");
        _ = try git(&t.f, folder, &.{ "add", "a.txt" });
        _ = try git(&t.f, folder, &.{ "commit", "--quiet", "-m", "a" });
        try write(&t.f, folder, "a.txt", text);
    }
    const more = fmt(&t.f, "{s},\"includeUncommitted\":true", .{t.folder(t.other)});
    const told_ = (try t.give(&.{t.task("worktree", more)}))[0];
    const made = str(told_, "folder");
    try testing.expectEqualStrings("other\n", read(&t.f, made, "a.txt").?);
    try write(&t.f, made, "a.txt", "other\nfixed\n");
    try write(&t.f, made, "new.txt", "");

    try take(&t.f, told_, t.other);
    for (repositories, [_][]const u8{ "own\n", "other\nfixed\n" }) |folder, text| try testing.expectEqualStrings(text, read(&t.f, folder, "a.txt").?);
    try testing.expect(!exists(fmt(&t.f, "{s}/new.txt", .{t.f.folder})));
    try testing.expect(exists(fmt(&t.f, "{s}/new.txt", .{t.other})));
}

test "a_subtask_that_changes_nothing_works_in_the_other_folder_itself" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    const told_ = (try t.give(&.{t.task("read", t.folder(t.other))}))[0];
    try testing.expectEqualStrings("started", str(told_, "status"));
    try testing.expectEqualStrings(t.other, str(told_, "folder"));
    try testing.expect(isNull(told_.get("branch")));
    try testing.expectEqualStrings(t.other, try t.cwdOf(told_));
    try testing.expectEqual(1, (try worktreesIn(&t.f, t.other)).len);
    try testing.expectEqual(1, (try worktrees(&t.f)).len);
    const said = try t.first(told_);
    try contains(said, "ファイルは変えないでください");
    try lacks(said, "任せた側と同じフォルダー");
}

test "without_a_folder_or_with_the_givers_own_a_subtask_works_where_it_always_did" {
    var t: Two = undefined;
    // Also for one that may give no other folder.
    try t.inMode("acceptEdits");
    defer t.f.deinit();
    try Io.Dir.cwd().symLink(io, t.f.folder, t.path("link"), .{});
    for ([_][]const u8{ "", t.folder(t.path("link")) }) |more| {
        const r = try t.give(&.{ t.task("read", more), t.task("worktree", more) });
        try testing.expectEqualStrings(t.f.folder, try t.cwdOf(r[0]));
        try testing.expect(isNull(r[0].get("folder")));
        try contains(try t.first(r[0]), "任せた側と同じフォルダー");
        const folder = str(r[1], "folder");
        try contains(folder, "/work-worktrees/fix-");
        try testing.expectEqualStrings(folder, try t.cwdOf(r[1]));
    }
    try testing.expectEqual(3, (try worktrees(&t.f)).len);
    try testing.expectEqual(1, (try worktreesIn(&t.f, t.other)).len);
}

test "a_subtask_whose_folder_cannot_be_used_does_not_start_and_the_others_do" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    try fs.makeDirs(io, t.path("plain"), 0o700);
    try write(&t.f, t.f.dir, "file", "");
    const r = try t.give(&.{
        t.task("read", t.folder(t.path("gone"))),
        t.task("worktree", t.folder(t.path("plain"))),
        t.task("read", t.folder(t.path("file"))),
        t.task("read", t.folder("../other")),
        t.task("read", t.folder(t.path("plain"))),
        t.task("worktree", t.folder(t.other)),
    });
    for ([_][]const u8{ "フォルダーがありません", "git のリポジトリではない", "フォルダーがありません", "絶対パス" }, r[0..4]) |why, x| {
        try testing.expectEqualStrings("failed", str(x, "status"));
        try contains(str(x, "error"), why);
    }
    try testing.expectEqualStrings("started", str(r[4], "status"));
    try testing.expectEqualStrings("started", str(r[5], "status"));
    try testing.expectEqual(2, t.f.d.agents.qwen.?.sessions(t.f.a()).len);
}

test "a_session_that_asks_before_it_leaves_its_folder_gives_no_other_one" {
    for ([_][]const u8{ "acceptEdits", "default", "plan" }) |mode| {
        var t: Two = undefined;
        try t.inMode(mode);
        defer t.f.deinit();
        const r = try t.give(&.{
            t.task("worktree", t.folder(t.other)),
            t.task("read", t.folder(t.other)),
            // Inside of its own it is another one too, with settings of its own.
            t.task("read", t.folder(t.path("work/.git"))),
            t.task("read", ""),
        });
        for (r[0..3]) |refused| {
            try contains(str(refused, "error"), "フォルダーの外");
            try contains(str(refused, "error"), "利用者");
        }
        try testing.expectEqualStrings("started", str(r[3], "status"));
        try testing.expectEqual(1, (try worktreesIn(&t.f, t.other)).len);
    }

    // Antigravity asks before it writes outside of its folder in its auto mode too.
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    f.mcp_program = MCP;
    try f.daemon(.available);
    try agents.refreshQwen(f.d);
    const g = try giver(&f);
    const x = try one(&f, g.key, fmt(&f, "{{\"prompt\":\"進める\",\"isolation\":\"read\",\"name\":\"fix\",\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\",\"folder\":{s}}}", .{quoted(&f, f.dir)}));
    try contains(str(x, "error"), "フォルダーの外");
}

test "an_agent_that_may_go_by_the_settings_of_the_other_folder_is_not_given_it" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    // What agy does in a folder that the person has not trusted is not known.
    const agy_task = fmt(&t.f, "{{\"prompt\":\"進める\",\"isolation\":\"read\",\"name\":\"fix\",\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"{s}}}", .{t.folder(t.other)});
    var r = try t.give(&.{agy_task});
    try contains(str(r[0], "error"), "Antigravity");

    // A role goes on to its next candidate.
    try onHubText(&t.f, "{\"type\":\"orchestration.settings\",\"settings\":{\"roles\":[{\"name\":\"設計\",\"candidates\":[{\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"},{\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\"}]}]}}");
    const role = struct {
        fn of(x: *Two, more: []const u8) []const u8 {
            return fmt(&x.f, "{{\"prompt\":\"進める\",\"isolation\":\"read\",\"role\":\"設計\"{s}}}", .{more});
        }
    }.of;
    r = try t.give(&.{ role(&t, t.folder(t.other)), role(&t, "") });
    try testing.expectEqualStrings("qwen", str(r[0], "agent"));
    try testing.expectEqualStrings("antigravity", str(r[1], "agent"));

    try write(&t.f, t.other, ".qwen/settings.json", "{}");
    r = try t.give(&.{ t.task("read", t.folder(t.other)), role(&t, t.folder(t.other)) });
    for (r) |x| try contains(str(x, "error"), ".qwen/settings.json");
}

test "what_a_subtask_changed_in_another_repository_is_collected_with_its_reply" {
    var t: Two = undefined;
    try t.inMode("auto");
    defer t.f.deinit();
    const task = fmt(&t.f, "{{\"prompt\":\"区切り：直す\",\"isolation\":\"worktree\",\"name\":\"fix\",\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\"{s}}}", .{t.folder(t.other)});
    const started = (try t.give(&.{task}))[0];
    const folder = str(started, "folder");
    try write(&t.f, folder, "a.txt", "a\n");
    _ = try git(&t.f, folder, &.{ "add", "a.txt" });
    _ = try git(&t.f, folder, &.{ "commit", "--quiet", "-m", "a を足す" });
    try write(&t.f, folder, "b.txt", "b\n");
    t.f.stand.release();
    const done = try told(&t.f, t.key);
    try testing.expectEqualStrings("done", str(done, "status"));
    try contains(str(done, "reply"), "書きおわり。");
    const c = done.get("changes").?;
    try testing.expectEqualStrings(str(started, "branch"), str(c, "branch"));
    try testing.expect(std.mem.endsWith(u8, arr(c, "commits")[0].string, "a を足す"));
    try contains(arr(c, "diffStat")[0].string, "a.txt");
    try f_expect(&t.f, "[\"?? b.txt\"]", c.get("uncommitted"));
}

// ---- tests/failed.rs: a turn that ended with an error (4rtofl/Gasho.Daemon#563) ----------------------------------

const EXHAUSTED = "Quota exhausted: Your weekly quota has been exceeded. It will reset at 2026-12-30 09:00:00 UTC.";

/// The error that Qwen Code 0.30.0 ends a turn with: the reason is only in `details`.
fn internalError(f: *Fixture, details: []const u8) []const u8 {
    return fmt(f, "{{\"code\":-32603,\"message\":\"Internal error\",\"data\":{{\"details\":{s}}}}}", .{quoted(f, details)});
}

/// The errors that Qwen Code 0.30.0 ends a turn with at a usage limit.
const LIMIT_ERRORS = [_][]const u8{
    "{\"code\":-32603,\"message\":\"" ++ EXHAUSTED ++ "\",\"data\":{\"details\":\"" ++ EXHAUSTED ++ "\"}}",
    "{\"code\":-32603,\"message\":\"You've used up your weekly credits.\",\"data\":{\"details\":\"You've used up your weekly credits.\",\"subscriptionQuota\":{\"type\":\"subscription_quota\",\"memberType\":\"lite\",\"resetAt\":4070908800}}}",
};

/// A daemon with Antigravity and Qwen Code, and a session that gives them work: its key.
fn ready(f: *Fixture) ![]const u8 {
    try f.daemon(.available);
    try agents.load(f.d);
    try agents.refreshQwen(f.d);
    return claudeGiver(f);
}

fn qwenFixture(f: *Fixture) !void {
    try f.withQwen();
    f.mcp_program = MCP;
}

fn assertFailed(f: *Fixture, t: Value, why: []const u8, until_then: []const u8) !void {
    try testing.expectEqualStrings("failed", str(t, "status"));
    try f_expect(f, until_then, t.get("reply") orelse .null);
    try contains(str(t, "error"), "エラー");
    try contains(str(t, "error"), why);
}

test "a_subtask_whose_turn_ended_with_an_error_is_told_as_failed_with_why_and_as_done_once_it_went_on" {
    const WHY = "400 The model does not take this input.";
    for ([_][]const u8{ "antigravity", "qwen" }) |agent| {
        var f: Fixture = undefined;
        try qwenFixture(&f);
        defer f.deinit();
        var key = try ready(&f);
        try failWith(&f, CARBON, internalError(&f, WHY));
        const id = str(try one(&f, key, fmt(&f, "{{\"prompt\":\"区切り：調べる\",\"isolation\":\"read\",\"agent\":\"{s}\",\"model\":\"" ++ CARBON ++ "\"}}", .{agent})), "session");
        try writing(&f, id);
        f.stand.release();
        try ended(&f, id, "failed");
        const until_then = "\"書きはじめ。書きおわり。\"";
        try assertFailed(&f, try told(&f, key), WHY, until_then);

        // gasho-daemon starts again.
        f.close();
        key = try ready(&f);
        try assertFailed(&f, try told(&f, key), WHY, until_then);
        try testing.expectEqualStrings("failed", try outcomeOf(&f, id));

        unfail(&f);
        try f.send(id, "続けて");
        try ended(&f, id, "done");
        const done = try told(&f, key);
        try testing.expectEqualStrings("done", str(done, "status"));
        try testing.expect(std.mem.startsWith(u8, str(done, "reply"), "応答：続けて"));
    }
}

test "a_subtask_whose_agent_ended_during_its_turn_is_told_as_failed_with_that" {
    var f: Fixture = undefined;
    try qwenFixture(&f);
    defer f.deinit();
    const key = try ready(&f);
    const id = str(try one(&f, key, "{\"prompt\":\"区切り：調べる\",\"isolation\":\"read\",\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\"}"), "session");
    try writing(&f, id);
    f.stand.end();
    try ended(&f, id, "failed");
    try assertFailed(&f, try told(&f, key), "接続が切れました", "\"書きはじめ。\"");
}

/// Has the role "下読み" be done by Qwen Code, on CARBON and then on NEON.
fn qwenReads(f: *Fixture) !void {
    try onHubText(f, "{\"type\":\"orchestration.settings\",\"settings\":{\"roles\":[{\"name\":\"下読み\",\"candidates\":[{\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\"},{\"agent\":\"qwen\",\"model\":\"" ++ NEON ++ "\"}]}]}}");
}

const Read = struct { id: []const u8, told: Value };

/// Gives work to the role "下読み": what it is told as once it has ended, with the id of the session that began it.
fn readByQwen(f: *Fixture, key: []const u8) !Read {
    const started = try one(f, key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"下読み\"}");
    try testing.expectEqualStrings("qwen", str(started, "agent"));
    try testing.expectEqualStrings(CARBON, str(started, "model"));
    const id = str(started, "session");
    return .{ .id = id, .told = (try subtasks(f, key, sessionsArg(f, id)))[0] };
}

test "a_subtask_that_stops_at_a_usage_limit_of_qwen_code_goes_on_on_the_next_candidate_and_fails_without_one" {
    for (LIMIT_ERRORS) |err| {
        var f: Fixture = undefined;
        try qwenFixture(&f);
        defer f.deinit();
        const key = try ready(&f);
        try qwenReads(&f);
        try failWith(&f, CARBON, err);
        const done = try readByQwen(&f, key);
        try testing.expectEqualStrings("done", str(done.told, "status"));
        try testing.expectEqualStrings(NEON, str(done.told, "model"));
        try testing.expectEqualStrings(str(done.told, "session"), (try reroute.handedTo(f.d, f.a(), done.id)).?);
        const passed = arr(done.told, "rerouted")[0];
        try f_expect(&f, "{\"agent\":\"qwen\",\"model\":\"" ++ CARBON ++ "\"}", passed.get("from"));
        try contains(str(passed, "reason"), "Qwen Code");
        try contains(str(passed, "reason"), "上限に達しています");

        try failWith(&f, NEON, err);
        const failed = try readByQwen(&f, key);
        try testing.expectEqualStrings("failed", str(failed.told, "status"));
        try contains(str(failed.told, "error"), "上限に達しています");
        try ended(&f, str(failed.told, "session"), "failed");
    }
}

test "a_subtask_on_qwen_code_that_ends_for_another_reason_than_a_usage_limit_stays_where_it_is" {
    var f: Fixture = undefined;
    try qwenFixture(&f);
    defer f.deinit();
    const key = try ready(&f);
    try qwenReads(&f);
    const too_many = "Rate limit exceeded. Try again later.";
    const key_is_wrong = "401 Incorrect API key provided.";
    // The first is also what too many requests at a time come to.
    const errors = [_][]const u8{ "{\"code\":429,\"message\":\"" ++ too_many ++ "\"}", internalError(&f, key_is_wrong) };
    for (errors, [_][]const u8{ too_many, key_is_wrong }) |err, why| {
        try failWith(&f, CARBON, err);
        const r = try readByQwen(&f, key);
        try assertFailed(&f, r.told, why, "null");
        try testing.expect(isNull(r.told.get("rerouted")));
        try testing.expectEqual(null, try reroute.handedTo(f.d, f.a(), r.id));
    }

    // What the agent says itself is its answer.
    unfail(&f);
    try spend(&f, CARBON, EXHAUSTED);
    const r = try readByQwen(&f, key);
    try testing.expectEqualStrings("done", str(r.told, "status"));
    try testing.expectEqualStrings(EXHAUSTED, str(r.told, "reply"));
    try testing.expectEqual(null, try reroute.handedTo(f.d, f.a(), r.id));
}

// ---- tests/handoff.rs: the work goes on in a new session (4rtofl/Gasho.Daemon#512) -------------------------------

/// Longer than it takes to ask the person after a turn.
const QUIET = 300;

const Commander = struct { id: []const u8, key: []const u8 };

/// A daemon with Gasho's MCP server, and a session of agy with the orchestration tools.
fn commander(f: *Fixture) !Commander {
    f.mcp_program = MCP;
    try f.daemon(.available);
    const g = try giver(f);
    return .{ .id = g.id, .key = g.key };
}

fn quiet() !void {
    try io.sleep(.fromMilliseconds(QUIET), .awake);
}

/// Sends `text` to the session `id`: what the person is asked about it once the turn has ended.
fn askedAfter(f: *Fixture, id: []const u8, text: []const u8) !?Value {
    _ = try saidToMock(f, id, text);
    try quiet();
    return handoffOf(f, id);
}

/// session.handoff: the answer to `handoff` about the session `id`.
fn answerHandoff(f: *Fixture, id: []const u8, handoff: []const u8, to: ?Value) !Value {
    const more = if (to) |x| fmt(f, ",\"to\":{s}", .{try json.stringifyAlloc(f.a(), x)}) else "";
    return askText(f, "\"type\":\"session.handoff\",\"sessionId\":{s},\"handoff\":{s}{s}", .{ quoted(f, id), quoted(f, handoff), more });
}

fn first_(h: Value) Value {
    return arr(h, "candidates")[0];
}

const HandedOn = struct { new: []const u8, first: []const u8 };

/// …which hands its work on to the first of the models offered: the new session, once it has answered its first
/// message, and that message.
fn handedOn(f: *Fixture, id: []const u8, h: Value) !HandedOn {
    const r = try answerHandoff(f, id, str(h, "id"), first_(h));
    try ok(r);
    const new = str(r, "sessionId");
    try untilSaid(f, new, 2);
    return .{ .new = new, .first = (try conv(f, new)).said.items[0].text };
}

fn expectModels(h: Value, want: []const []const u8) !void {
    const c = arr(h, "candidates");
    try testing.expectEqual(want.len, c.len);
    for (c, want) |x, m| try testing.expectEqualStrings(m, str(x, "model"));
}

fn orchestrationSettings(f: *Fixture, text: []const u8) !void {
    try onHubText(f, fmt(f, "{{\"type\":\"orchestration.settings\",\"settings\":{s}}}", .{text}));
}

fn expectIds(f: *Fixture, want: []const []const u8, parent: []const u8) !void {
    const all = try startedBy(f, parent);
    try testing.expectEqual(want.len, all.len);
    for (all) |s| try testing.expect(has(want, s.session_id));
}

fn idsOf(f: *Fixture, parent: []const u8) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (try startedBy(f, parent)) |s| try out.append(f.a(), s.session_id);
    return out.items;
}

fn used(f: *Fixture, name: []const u8, percent: f64) !void {
    try agyUsed(f, &.{.{ .name = name, .percent = percent, .hours = 2 }});
}

test "the_person_is_asked_with_the_models_that_can_go_on_and_no_session_is_started" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    const c = try commander(&f);
    try agents.refreshQwen(f.d);
    // Below the share it is asked from.
    try used(&f, NEON_NAME, 94);
    try testing.expectEqual(null, try askedAfter(&f, c.id, "続けて"));

    try agyUsed(&f, &.{ .{ .name = NEON_NAME, .percent = 96, .hours = 2 }, .{ .name = CARBON_NAME, .percent = 10, .hours = 2 } });
    const near = (try askedAfter(&f, c.id, "続けて")).?;
    const limit = near.get("limit").?;
    try testing.expectEqualStrings("antigravity", str(limit, "agent"));
    try testing.expectEqualStrings("near", str(limit, "kind"));
    try f_expect(&f, "96.0", limit.get("percent"));
    try f_expect(&f, "300", limit.get("window").?.get("minutes"));
    try testing.expect(limit.get("resetsAt").?.int > util.nowMs());
    // Of the roles' candidates, those that are here: not its own model again.
    try expectModels(near, &.{CARBON});

    // What the person starts such sessions with comes first. Qwen Code, which cannot be one, is no candidate.
    try orchestrationSettings(&f, "{\"commander\":{\"agent\":\"antigravity\",\"model\":\"" ++ HYDROGEN ++ "\"},\"roles\":[{\"name\":\"設計\",\"candidates\":[{\"agent\":\"qwen\",\"model\":\"" ++ HYDROGEN ++ "\"},{\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"}]}]}");
    const again = (try askedAfter(&f, c.id, "続けて")).?;
    try expectModels(again, &.{ HYDROGEN, CARBON });
    for (arr(again, "candidates")) |x| try testing.expectEqualStrings("antigravity", str(x, "agent"));
    // Still the same question.
    try testing.expectEqualStrings(str(near, "id"), str(again, "id"));

    // One that is near its own limit is none, and with none left the person is asked all the same.
    try agyUsed(&f, &.{
        .{ .name = NEON_NAME, .percent = 96, .hours = 2 },
        .{ .name = CARBON_NAME, .percent = 95, .hours = 2 },
        .{ .name = "Gemini 4 Hydrogen", .percent = 99, .hours = 2 },
    });
    const none = (try askedAfter(&f, c.id, "続けて")).?;
    try testing.expectEqual(0, arr(none, "candidates").len);

    // It stops at the limit.
    try used(&f, NEON_NAME, 96);
    try spend(&f, NEON, QUOTA);
    const reached = (try askedAfter(&f, c.id, "続けて")).?;
    try testing.expectEqualStrings("reached", str(reached.get("limit").?, "kind"));
    try testing.expect(!isNull(reached.get("limit").?.get("resetsAt")));
    try expectModels(reached, &.{ HYDROGEN, CARBON });
    try testing.expect(!std.mem.eql(u8, str(reached, "id"), str(near, "id")));
    try testing.expectEqual(1, (try screens(&f)).len);
}

test "once_the_person_answers_that_it_is_not_handed_on_they_are_not_asked_about_that_again" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    try used(&f, NEON_NAME, 96);
    const near = (try askedAfter(&f, c.id, "続けて")).?;
    var r = try answerHandoff(&f, c.id, str(near, "id"), null);
    try ok(r);
    try testing.expect(isNull(r.get("sessionId")));
    try testing.expectEqual(null, try handoffOf(&f, c.id));
    try testing.expectEqual(null, try askedAfter(&f, c.id, "続けて"));
    // The answer is to a question that is over.
    r = try answerHandoff(&f, c.id, str(near, "id"), first_(near));
    try contains(str(r, "error"), "もう終わっています");

    // Also when gasho-daemon has started again.
    try f.restart();
    try used(&f, NEON_NAME, 97);
    try testing.expectEqual(null, try askedAfter(&f, c.id, "続けて"));

    // That it stopped is another thing: asked once more, and no more after that.
    try spend(&f, NEON, QUOTA);
    const reached = (try askedAfter(&f, c.id, "続けて")).?;
    try ok(try answerHandoff(&f, c.id, str(reached, "id"), null));
    try testing.expectEqual(null, try askedAfter(&f, c.id, "続けて"));
    try testing.expectEqual(1, (try screens(&f)).len);
}

// Told as one that had answered, it would be taken for done.
test "the_new_session_is_told_that_a_subtask_was_cut_until_it_goes_on" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const id = str(try one(&f, c.key, "{\"prompt\":\"長く調べる\",\"isolation\":\"read\",\"name\":\"調査\",\"role\":\"実装\"}"), "session");
    try writing(&f, id);
    try testing.expect(agySessions(&f).interrupt(f.a(), id).ok);
    var w = longWait();
    while (!std.mem.eql(u8, str(try screen(&f, id), "status"), "idle")) try w.tick("idle");
    try used(&f, NEON_NAME, 96);
    var h = (try askedAfter(&f, c.id, "続けて")).?;
    var on = try handedOn(&f, c.id, h);
    const line = struct {
        fn of(x: *Fixture, state: []const u8, session: []const u8) []const u8 {
            return fmt(x, "「調査」（Antigravity の " ++ CARBON ++ "）：{s}。ID {s}", .{ state, session });
        }
    }.of;
    try contains(on.first, line(&f, "途中で中断している（作業は終わっていない）。利用者が止めた場合もあるので、やり直す前に、利用者に確かめてください", id));

    _ = try saidToMock(&f, id, "続けて");
    try used(&f, CARBON_NAME, 96);
    const new = on.new;
    h = (try askedAfter(&f, new, "続けて")).?;
    on = try handedOn(&f, new, h);
    try contains(on.first, line(&f, "返答を終えている", id));
}

// 4rtofl/Gasho.Daemon#563
test "the_new_session_is_told_that_a_subtask_stopped_with_an_error_and_with_which" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    try failWith(&f, CARBON, "{\"code\":-32603,\"message\":\"the model crashed\"}");
    const id = str(try one(&f, c.key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"name\":\"調査\",\"role\":\"実装\"}"), "session");
    try ended(&f, id, "failed");
    unfail(&f);
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, c.id, "続けて")).?;
    const on = try handedOn(&f, c.id, h);
    var lines = std.mem.splitScalar(u8, on.first, '\n');
    const line = while (lines.next()) |l| {
        if (std.mem.find(u8, l, id) != null) break l;
    } else return error.TestNoLine;
    try contains(line, "エラーで止まっている");
    try contains(line, "the model crashed");
}

// 4rtofl/Gasho.Daemon#546: it was told as one that had answered.
test "the_new_session_is_told_that_a_subtask_stopped_as_the_person_refused_what_it_asked_for_unless_it_answered" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const given = try delegated(&f, c.key,
        \\[{"prompt":"権限が要ること","isolation":"read","name":"止まる","role":"実装"},
        \\ {"prompt":"権限が要ること。断られたら答える","isolation":"read","name":"答える","role":"実装"}]
    );
    for (given) |t| try refuse(&f, str(t, "session"));
    _ = try subtasks(&f, c.key, "{}");
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, c.id, "続けて")).?;
    const r = try answerHandoff(&f, c.id, str(h, "id"), first_(h));
    try ok(r);
    const new = str(r, "sessionId");
    // Not its answer (handedOn): the message has "質問" in it, at which the stand-in asks a question.
    try untilSaid(&f, new, 1);
    const first = (try conv(&f, new)).said.items[0].text;
    const refused = "利用者が許可（または質問への答え）を断り、そのあとの返答がないまま止まっている（作業は終わっていない）。やり直す前に、利用者に確かめてください";
    for (given, [_][]const u8{ "止まる", "答える" }, [_][]const u8{ refused, "返答を終えている" }) |t, name, state| {
        try contains(first, fmt(&f, "「{s}」（Antigravity の " ++ CARBON ++ "）：{s}。ID {s}", .{ name, state, str(t, "session") }));
    }
}

test "the_work_goes_on_in_a_new_session_which_is_told_of_it_and_has_its_subtasks" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try repository(&f);
    const c = try commander(&f);
    const old = c.id;
    _ = try saidToMock(&f, old, "入口を直してほしい。工程を書いて");
    const given = try delegated(&f, c.key,
        \\[{"prompt":"入口を調べる","isolation":"read","name":"調査","role":"実装"},
        \\ {"prompt":"区切り：直す","isolation":"worktree","name":"fix","role":"実装"}]
    );
    const first = str(given[0], "session");
    const session = str(given[1], "session");
    const branch = str(given[1], "branch");
    try testing.expectEqualStrings("done", str((try subtasks(&f, c.key, sessionsArg(&f, first)))[0], "status"));
    try ended(&f, first, "done");
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, old, "続けて")).?;
    const before = (try conv(&f, old)).said.items;
    const on = try handedOn(&f, old, h);
    const new = on.new;

    const made = try conv(&f, new);
    try testing.expectEqualStrings(f.folder, made.cwd);
    try testing.expectEqualStrings(CARBON, made.model);
    for ([_][]const u8{
        "96% まで使っています",
        "入口を直してほしい。工程を書いて",
        "- 終わった：入口を調べる\n- 作業中：入口を直す",
        "「調査」（Antigravity の " ++ CARBON ++ "）：返答を終えている。ID ",
        fmt(&f, "「fix」（Antigravity の " ++ CARBON ++ "）：作業中。ブランチ {s}。ID {s}", .{ branch, session }),
        "### 利用者\n\n続けて",
    }) |part| try contains(on.first, part);
    const info = try screen(&f, new);
    try testing.expect(std.mem.endsWith(u8, str(info, "name"), " の引き継ぎ"));
    try testing.expect(isNull(info.get("launchedBy")));

    // Its subtasks are the new one's, the one that still works too.
    const new_key = try lastKey(&f);
    try expectIds(&f, &.{ first, session }, new);
    try testing.expectEqual(0, (try startedBy(&f, old)).len);
    try expectMark(&f, fmt(&f, "{{\"firstSessionId\":{s},\"outcome\":\"done\"}}", .{quoted(&f, first)}), first);
    try expectMark(&f, fmt(&f, "{{\"firstSessionId\":{s}}}", .{quoted(&f, session)}), session);
    const status = struct {
        fn of(x: *Fixture, key: []const u8, arguments: []const u8, ids: [2][]const u8, want: [2][]const u8) !void {
            const all = try subtasks(x, key, arguments);
            for (ids, want) |id, w| try testing.expectEqualStrings(w, str(try subtaskOf(all, id), "status"));
        }
    }.of;
    try status(&f, new_key, "{\"waitSeconds\":1}", .{ first, session }, .{ "done", "working" });
    try testing.expectEqual(0, (try subtasks(&f, c.key, "{}")).len);
    f.stand.release();
    try status(&f, new_key, "{}", .{ first, session }, .{ "done", "done" });

    // The one before stays, with its conversation, and nothing more is asked about it.
    const after = (try conv(&f, old)).said.items;
    try testing.expectEqual(before.len, after.len);
    for (before, after) |x, y| try testing.expectEqualStrings(x.text, y.text);
    try testing.expectEqual(null, try handoffOf(&f, old));
    try testing.expectEqual(null, try askedAfter(&f, old, "まだいる？"));

    // gasho-daemon starts again.
    try f.restart();
    try expectIds(&f, &.{ first, session }, new);
    try status(&f, new_key, "{}", .{ first, session }, .{ "done", "done" });
}

test "a_subtask_that_is_being_started_and_one_that_was_rerouted_are_the_new_sessions_too" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const old = c.id;
    // The first model of its role stops at its limit, and the session itself works on the next.
    try spend(&f, CARBON, QUOTA);
    _ = try one(&f, c.key, ROLE);
    try untilStarted(&f, old, 2);
    _ = try subtasks(&f, c.key, "{}");
    try orchestrationSettings(&f, "{\"commander\":{\"agent\":\"antigravity\",\"model\":\"" ++ HYDROGEN ++ "\"}}");
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, old, "続けて")).?;
    try expectModels(h, &.{HYDROGEN});

    const asked_so_far = f.stand.received(f.a(), "session/new").len;
    const gate = try hold(&f, "session/new");
    var starting = try io.concurrent(startNamed, .{ &f, c.key });
    try untilNewCount(&f, "session/new", asked_so_far);
    const on = try handedOn(&f, old, h);
    try testing.expectEqual(2, (try startedBy(&f, on.new)).len);
    gate.notifyOne(io);
    const given = try starting.await(io);
    try testing.expectEqualStrings("started", str(given, "status"));
    try untilStarted(&f, on.new, 3);
    try testing.expectEqual(0, (try startedBy(&f, old)).len);
}

/// orchestration_delegate of a subtask that names its model, off the test's thread: what it is told.
fn startNamed(f: *Fixture, key: []const u8) anyerror!Value {
    return one(f, key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"agent\":\"antigravity\",\"model\":\"" ++ HYDROGEN ++ "\"}");
}

// 4rtofl/Gasho.Daemon#410: what the replies of a session may hold is kept by what it gives and by what goes on with it.
test "a_subtask_and_the_session_the_work_is_handed_on_to_have_the_tables_and_the_cards_of_the_one_before" {
    const Case = struct { parts: []const u8, words: []const u8 };
    for ([_]Case{
        .{ .parts = ",\"g2rusl\":true", .words = "visuals,steps,g2rusl" },
        .{ .parts = ",\"g2rusl\":true,\"tables\":true", .words = "visuals,steps,table,g2rusl" },
        .{ .parts = "", .words = "visuals,steps" },
    }) |c| {
        var f: Fixture = undefined;
        try start(&f);
        defer f.deinit();
        try f.daemon(.available);
        const r = try launchFrom(&f, fmt(&f, ",\"orchestration\":true{s}", .{c.parts}));
        try ok(r);
        const old = str(r, "sessionId");
        const last = struct {
            fn of(x: *Fixture) Value {
                const new = x.stand.received(x.a(), "session/new");
                return new[new.len - 1].get("params").?.get("mcpServers").?.array.items[0];
            }
        }.of;
        const of_commander = fmt(&f, "[\"mcp\",\"--tools\",\"{s},orchestration\"]", .{c.words});
        try f_expect(&f, of_commander, last(&f).get("args"));

        const key = str(last(&f).get("env").?.array.items[0], "value");
        const given = try one(&f, key, ROLE);
        try testing.expectEqualStrings("started", str(given, "status"));
        try f_expect(&f, fmt(&f, "[\"mcp\",\"--tools\",\"{s}\"]", .{c.words}), last(&f).get("args"));
        try ended(&f, str(given, "session"), "done");

        try used(&f, NEON_NAME, 96);
        const h = (try askedAfter(&f, old, "続けて")).?;
        _ = try handedOn(&f, old, h);
        try f_expect(&f, of_commander, last(&f).get("args"));
    }
}

test "it_can_be_handed_on_again_with_what_the_work_was_for_at_first" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    _ = try saidToMock(&f, c.id, "入口を直してほしい");
    try used(&f, NEON_NAME, 96);
    var h = (try askedAfter(&f, c.id, "続けて")).?;
    const second = (try handedOn(&f, c.id, h)).new;

    try used(&f, CARBON_NAME, 96);
    h = (try askedAfter(&f, second, "次へ")).?;
    try expectModels(h, &.{NEON});
    const third = try handedOn(&f, second, h);
    try contains(third.first, "## 当初の目的（利用者のはじめの指示）\n\n入口を直してほしい\n\n");
    try testing.expectEqualStrings(str(try screen(&f, second), "name"), str(try screen(&f, third.new), "name"));
}

test "the_new_session_asks_the_person_about_all_that_the_one_before_asked_about" {
    for ([_][]const u8{ "auto", "accept-edits", "default", "plan" }, [_][]const u8{ "auto", "accept-edits", "default", "default" }) |mode, kept| {
        var f: Fixture = undefined;
        try f.init();
        defer f.deinit();
        const c = try commander(&f);
        f.stand.switchMode(c.id, mode);
        var w = longWait();
        while (agySessions(&f).access(c.id) != access_zig.ofAcp(mode)) try w.tick("the mode");
        try used(&f, NEON_NAME, 96);
        const h = (try askedAfter(&f, c.id, "続けて")).?;
        const on = try handedOn(&f, c.id, h);
        try testing.expectEqualStrings(kept, (try conv(&f, on.new)).mode);
        // What it gives goes no further either.
        const t = try one(&f, try lastKey(&f), "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}");
        try testing.expectEqualStrings("default", (try conv(&f, str(t, "session"))).mode);
    }
}

/// The session claude-1 (claudeGiver), near the 5 hours of its plan, with a conversation; no other model of Claude Code
/// is to be used either.
fn claudeCommander(f: *Fixture) !void {
    _ = try claudeGiver(f);
    const c = f.d.session.central.?;
    {
        var row = state_zig.newSession(.{ .session_id = "claude-1", .cwd = f.folder });
        row.model = "Opus 5.5";
        c.mutex.lockUncancelable(io);
        defer c.mutex.unlock(io);
        const entry = try gpa.create(state_zig.Tracked);
        entry.* = .{ .arena = .init(gpa), .info = undefined };
        try entry.set(row);
        try c.tracked.put(gpa, try gpa.dupe(u8, "claude-1"), entry);
    }
    const project = try f.path(fmt(f, "claude-dir/projects/{s}", .{try history.projectDirName(f.a(), f.folder)}));
    try fs.makeDirs(io, project, 0o700);
    try write(f, project, "claude-1.jsonl",
        \\{"type":"user","uuid":"u1","message":{"role":"user","content":"入口を直してほしい"}}
        \\{"type":"assistant","uuid":"a1","message":{"role":"assistant","model":"claude-opus-5-5","content":[{"type":"tool_use","id":"t1","name":"mcp__gasho__set_steps","input":{"steps":[{"title":"入口を調べる","status":"in_progress"}]}}]}}
        \\{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"工程を受けました"}]}}
        \\{"type":"assistant","uuid":"a2","message":{"role":"assistant","model":"claude-opus-5-5","content":[{"type":"text","text":"調べはじめました"}]}}
        \\
    );
    try reading.follow(c, "claude-1", .{ .status = "", .at = null });
    const now = util.nowMs();
    const usage = try protocol.PlanUsage.parse(f.a(), try parse(f, fmt(f, "{{\"at\":{d},\"available\":true,\"fiveHour\":{{\"percent\":96,\"resetsAt\":{d}}},\"models\":[]}}", .{ now, now + 3_600_000 })));
    try known.claudeUsageRead(f.d, "home", usage);
}

fn untilClaudeAsked(f: *Fixture) !Value {
    return untilHandoff(f, "claude-1");
}

// Its screen does not say in which mode it is here: it is taken to change nothing without asking.
test "the_work_of_claude_code_goes_on_in_another_agent_that_is_kept_to_what_it_could_do" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    try claudeCommander(&f);
    handoff_zig.commanderEnded(f.d, "claude-1", false);
    const h = try untilClaudeAsked(&f);
    try expectModels(h, &.{ NEON, CARBON });
    const on = try handedOn(&f, "claude-1", h);
    for ([_][]const u8{
        "Claude Code の 5 時間の利用枠を 96% まで使っています",
        "## 当初の目的（利用者のはじめの指示）\n\n入口を直してほしい\n\n",
        "- 作業中：入口を調べる",
        "### 前のセッション\n\n調べはじめました",
    }) |part| try contains(on.first, part);
    var kept: orchestration.Subtask = .{ .access = .read, .isolation = .worktree, .foreign = true, .commander = true };
    try testing.expectEqualDeep(kept, agySessions(&f).subtask(f.a(), on.new).?);
    try testing.expectEqualStrings("default", (try conv(&f, on.new)).mode);

    // As when it is handed on to a session of the same agent.
    try used(&f, NEON_NAME, 96);
    const h2 = (try askedAfter(&f, on.new, "続けて")).?;
    const third = (try handedOn(&f, on.new, h2)).new;
    kept.access = .ask;
    try testing.expectEqualDeep(kept, agySessions(&f).subtask(f.a(), third).?);
    const t = try one(&f, try lastKey(&f), "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}");
    const sub = agySessions(&f).subtask(f.a(), str(t, "session")).?;
    try testing.expect(sub.foreign and !sub.commander);
}

test "an_agent_that_is_allowed_more_than_the_session_is_no_candidate" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const home = try f.path("agy-home/" ++ @import("../system/accounts.zig").AGY_DIR);
    try fs.makeDirs(io, home, 0o700);
    try write(&f, home, "settings.json", "{\"permissions\":{\"allow\":[\"command(git push)\"]}}");
    try f.daemon(.available);
    try claudeCommander(&f);
    handoff_zig.commanderEnded(f.d, "claude-1", false);
    const h = try untilClaudeAsked(&f);
    try testing.expectEqual(0, arr(h, "candidates").len);
}

test "when_no_session_can_go_on_it_is_said_why_and_all_stays_as_it_was" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    _ = try one(&f, c.key, ROLE);
    _ = try subtasks(&f, c.key, "{}");
    const given = try idsOf(&f, c.id);
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, c.id, "続けて")).?;

    // agy was logged out since.
    logIn(&f, false);
    var r = try answerHandoff(&f, c.id, str(h, "id"), first_(h));
    try testing.expect(!r.get("ok").?.bool);
    try testing.expect(str(r, "error").len > 0);
    try testing.expectEqualStrings(str(h, "id"), str((try handoffOf(&f, c.id)).?, "id"));
    try expectIds(&f, given, c.id);
    logIn(&f, true);
    setAgyStatus(&f, .available);

    // The model was used up since: what can go on now is shown.
    try agyUsed(&f, &.{ .{ .name = NEON_NAME, .percent = 96, .hours = 2 }, .{ .name = CARBON_NAME, .percent = 99, .hours = 2 } });
    r = try answerHandoff(&f, c.id, str(h, "id"), first_(h));
    try contains(str(r, "error"), "いまは引き継げません");
    const now = (try handoffOf(&f, c.id)).?;
    try testing.expectEqualStrings(str(h, "id"), str(now, "id"));
    try testing.expectEqual(0, arr(now, "candidates").len);
    try expectIds(&f, given, c.id);
    try testing.expectEqual(1 + given.len, (try screens(&f)).len);
}

fn untilSaidLast(f: *Fixture, id: []const u8, text: []const u8) !void {
    var w = longWait();
    while (true) {
        const said = (try conv(f, id)).said.items;
        if (said.len > 0 and std.mem.eql(u8, said[said.len - 1].text, text)) return;
        try w.tick(text);
    }
}

fn typed(f: *Fixture, id: []const u8, text: []const u8) !void {
    try ok(try askText(f, "\"type\":\"session.input\",\"sessionId\":{s},\"text\":{s}", .{ quoted(f, id), quoted(f, text) }));
}

test "the_session_before_no_longer_works_once_its_work_was_handed_on" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const old = c.id;
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, old, "続けて")).?;
    try typed(&f, old, "長く書いて");
    try untilSaidLast(&f, old, "長く書いて");
    try testing.expectEqual(0, f.stand.received(f.a(), "session/cancel").len);
    try ok(try answerHandoff(&f, old, str(h, "id"), first_(h)));
    const stopped = f.stand.received(f.a(), "session/cancel");
    try testing.expectEqual(1, stopped.len);
    try testing.expectEqualStrings(old, str(stopped[0].get("params").?, "sessionId"));
    try quiet();
    try testing.expectEqual(null, try handoffOf(&f, old));
    try testing.expectEqual(2, (try screens(&f)).len);

    // Nor does anything but the person have it go on, also when gasho-daemon has started again.
    try f.restart();
    try testing.expect(!try inputFrom(&f, old, .automation));
    try testing.expect(!try inputFrom(&f, old, .control));
    try testing.expect(try inputFrom(&f, old, .screen));
}

test "the_work_of_a_session_that_does_not_stop_is_not_handed_on" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const old = c.id;
    _ = try one(&f, c.key, ROLE);
    _ = try subtasks(&f, c.key, "{}");
    const given = try idsOf(&f, old);
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, old, "続けて")).?;
    try typed(&f, old, "区切り：直す");
    var w = longWait();
    while (!std.mem.eql(u8, str(try screen(&f, old), "status"), "busy")) try w.tick("busy");
    // agy does not take the stop.
    _ = try hold(&f, "session/cancel");
    const prompts = f.stand.received(f.a(), "session/prompt").len;
    const r = try answerHandoff(&f, old, str(h, "id"), first_(h));
    try testing.expect(!r.get("ok").?.bool);
    try contains(str(r, "error"), "止められなかった");
    // No other session works in its folder, its subtasks are its own, and it can be answered again.
    try testing.expectEqual(prompts, f.stand.received(f.a(), "session/prompt").len);
    try testing.expectEqual(1 + given.len, (try screens(&f)).len);
    try expectIds(&f, given, old);
    try testing.expectEqualStrings(str(h, "id"), str((try handoffOf(&f, old)).?, "id"));
}

fn startRunning(f: *Fixture, key: []const u8) anyerror!Value {
    return one(f, key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"name\":\"起動中\",\"role\":\"実装\"}");
}

fn handOver(f: *Fixture, id: []const u8, asked: []const u8, to: protocol.OrchestrationModel) anyerror!protocol.CommandResult {
    return handoff_zig.answerHandoff(f.d, f.a(), id, asked, to);
}

test "when_the_new_session_cannot_be_sent_its_first_message_every_subtask_stays_with_the_one_before" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const old = c.id;
    const given = try delegated(&f, c.key,
        \\[{"prompt":"調べる","isolation":"read","name":"終わった","role":"実装"},
        \\ {"prompt":"権限が要ること","isolation":"read","name":"確認待ち","role":"実装"},
        \\ {"prompt":"区切り：調べる","isolation":"read","name":"途中で終わる","role":"実装"}]
    );
    const session = [3][]const u8{ str(given[0], "session"), str(given[1], "session"), str(given[2], "session") };
    try testing.expectEqualStrings("done", str((try subtasks(&f, c.key, sessionsArg(&f, session[0])))[0], "status"));
    _ = try untilAsks(&f, session[1]);
    try writing(&f, session[2]);
    try used(&f, NEON_NAME, 96);
    const h = (try askedAfter(&f, old, "続けて")).?;

    const asked_so_far = f.stand.received(f.a(), "session/new").len;
    const start_gate = try hold(&f, "session/new");
    var starting = try io.concurrent(startRunning, .{ &f, c.key });
    try untilNewCount(&f, "session/new", asked_so_far);
    try typed(&f, old, "長く書いて");
    try writing(&f, old);

    // While the one before is being stopped, a subtask ends, and the person removes the new session.
    var before: std.ArrayList([]const u8) = .empty;
    for (try screens(&f)) |s| try before.append(f.a(), str(s, "sessionId"));
    const stop_gate = try hold(&f, "session/cancel");
    const to = try protocol.OrchestrationModel.parse(f.a(), first_(h));
    var handing = try io.concurrent(handOver, .{ &f, old, str(h, "id"), to });
    var w = longWait();
    while (f.stand.received(f.a(), "session/cancel").len == 0) try w.tick("the stop");
    f.stand.release();
    w = longWait();
    while (!std.mem.eql(u8, str(try screen(&f, session[2]), "status"), "idle")) try w.tick("idle");
    var new: std.ArrayList([]const u8) = .empty;
    for (try screens(&f)) |s| if (!has(before.items, str(s, "sessionId"))) try new.append(f.a(), str(s, "sessionId"));
    try testing.expectEqual(1, new.items.len);
    try ok(try f.control(.{ .op = "session.remove", .sessionId = new.items[0] }));
    stop_gate.notifyOne(io);
    const r = try handing.await(io);
    try testing.expect(!r.ok);
    try contains(r.@"error".?, "送れなかった");

    var all = [_][]const u8{ session[0], session[1], session[2], "" };
    try expectIds(&f, all[0..3], old);
    start_gate.notifyOne(io);
    const started = try starting.await(io);
    try testing.expectEqualStrings("started", str(started, "status"));
    all[3] = str(started, "session");
    try expectIds(&f, &all, old);
    const now = try subtasks(&f, c.key, "{\"waitSeconds\":0}");
    for (session, [_][]const u8{ "done", "waiting", "done" }) |id, want| try testing.expectEqualStrings(want, str(try subtaskOf(now, id), "status"));

    // The same question is still there to answer, and all of them go to the one that takes the work on.
    try testing.expectEqualStrings(str(h, "id"), str((try handoffOf(&f, old)).?, "id"));
    const again = try answerHandoff(&f, old, str(h, "id"), first_(h));
    try ok(again);
    try expectIds(&f, &all, str(again, "sessionId"));
    try testing.expectEqual(0, (try startedBy(&f, old)).len);
    _ = try untilAsks(&f, session[1]);
}

test "nothing_is_asked_about_a_session_without_the_orchestration_tools_nor_about_a_subtask" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const c = try commander(&f);
    const off = str(try launchFrom(&f, ""), "sessionId");
    const subtask = str(try one(&f, c.key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"agent\":\"antigravity\",\"model\":\"" ++ NEON ++ "\"}"), "session");
    try used(&f, NEON_NAME, 99);
    for ([_][]const u8{ off, subtask }) |id| try testing.expectEqual(null, try askedAfter(&f, id, "続けて"));
    try spend(&f, NEON, QUOTA);
    for ([_][]const u8{ off, subtask }) |id| {
        try testing.expectEqual(null, try askedAfter(&f, id, "続けて"));
        const to = try parse(&f, "{\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"}");
        const r = try answerHandoff(&f, id, "handoff-0", to);
        try contains(str(r, "error"), "もう終わっています");
    }
    try testing.expect(!exists(try f.path("handoffs.json")));
}

// ---- tests/subtask.rs: SessionInfo.subtask (4rtofl/Gasho.Daemon#554) ---------------------------------------------

/// Presses "止める" of the screen in the session `id`.
fn stopSession(f: *Fixture, id: []const u8) !void {
    try ok(try askText(f, "\"type\":\"session.interrupt\",\"sessionId\":{s}", .{quoted(f, id)}));
}

fn firstMark(f: *Fixture, first: []const u8, more: []const u8) []const u8 {
    return fmt(f, "{{\"firstSessionId\":{s}{s}}}", .{ quoted(f, first), more });
}

test "the_sessions_of_subtasks_are_marked_with_the_ids_given_for_them_and_no_other_session_is" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try repository(&f);
    try f.daemon(.available);
    const g = try giver(&f);
    const tasks = try delegated(&f, g.key,
        \\[{"prompt":"区切り：調べる","isolation":"read","role":"コード調査"},
        \\ {"prompt":"区切り：直す","isolation":"worktree","name":"fix","role":"実装"}]
    );
    for (tasks) |t| {
        const id = str(t, "session");
        try expectMark(&f, firstMark(&f, id, ""), id);
    }
    // One that it starts with `gasho-daemon session launch` is the work of a person's session, as it is itself.
    const r = try control(&f, fmt(&f, "{{\"op\":\"session.launch\",\"cwd\":{s},\"agent\":\"antigravity\",\"launchedBy\":{s}}}", .{ quoted(&f, f.folder), quoted(&f, g.id) }));
    const launched = str(r, "sessionId");
    try testing.expectEqual(3, (try startedBy(&f, g.id)).len);
    for ([_][]const u8{ g.id, launched }) |id| try expectMark(&f, "null", id);
}

fn collects(f: *Fixture, key: []const u8, id: []const u8, want: []const u8) !void {
    try testing.expectEqualStrings(want, str((try subtasks(f, key, sessionsArg(f, id)))[0], "status"));
}

test "a_subtask_is_marked_with_how_its_turn_ended_as_collect_tells_it_until_the_next_one_starts" {
    var f: Fixture = undefined;
    try f.withQwen();
    defer f.deinit();
    f.mcp_program = MCP;
    try f.daemon(.available);
    try agents.refreshQwen(f.d);
    const key = try claudeGiver(&f);
    for ([_][]const u8{ "antigravity", "qwen" }) |agent| {
        const given = struct {
            fn of(x: *Fixture, k: []const u8, a: []const u8, prompt: []const u8) ![]const u8 {
                const t = try one(x, k, fmt(x, "{{\"prompt\":\"{s}\",\"isolation\":\"read\",\"agent\":\"{s}\",\"model\":\"" ++ CARBON ++ "\"}}", .{ prompt, a }));
                try testing.expectEqualStrings("started", str(t, "status"));
                return str(t, "session");
            }
        }.of;

        // It ends its turn, and the next one.
        const done = try given(&f, key, agent, "区切り：調べる");
        for ([_]?[]const u8{ "区切り：続けて", null }) |next| {
            try writing(&f, done);
            try expectMark(&f, firstMark(&f, done, ""), done);
            f.stand.release();
            try ended(&f, done, "done");
            try collects(&f, key, done, "done");
            if (next) |x| try f.send(done, x);
        }

        // It waits for the person, who refuses.
        const refused = try given(&f, key, agent, "権限が要ること");
        _ = try untilAsks(&f, refused);
        try expectMark(&f, firstMark(&f, refused, ""), refused);
        try refuse(&f, refused);
        try ended(&f, refused, "failed");
        try collects(&f, key, refused, "failed");

        // The person stops it before it said a word, and one that had begun its answer.
        const silent = try given(&f, key, agent, "権限が要ること");
        _ = try untilAsks(&f, silent);
        try stopSession(&f, silent);
        try ended(&f, silent, "failed");
        try collects(&f, key, silent, "failed");
        const cut = try given(&f, key, agent, "長く調べる");
        try writing(&f, cut);
        try stopSession(&f, cut);
        try ended(&f, cut, "failed");
        try collects(&f, key, cut, "failed");
        // …and then has it go on.
        try f.send(cut, "区切り：続けて");
        try writing(&f, cut);
        try expectMark(&f, firstMark(&f, cut, ""), cut);
        f.stand.release();
        try ended(&f, cut, "done");
    }
}

test "the_sessions_a_subtask_went_through_are_marked_with_the_first_and_with_the_one_that_goes_on" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try spend(&f, CARBON, QUOTA);
    try spend(&f, NEON, QUOTA);
    try f.daemon(.available);
    try orchestrationSettings(&f, "{\"roles\":[{\"name\":\"下読み\",\"candidates\":[{\"agent\":\"antigravity\",\"model\":\"" ++ CARBON ++ "\"},{\"agent\":\"antigravity\",\"model\":\"" ++ NEON ++ "\"},{\"agent\":\"antigravity\",\"model\":\"" ++ HYDROGEN ++ "\"}]}]}");
    const g = try giver(&f);
    const first = str(try one(&f, g.key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"下読み\"}"), "session");
    try untilStarted(&f, g.id, 3);
    var w = longWait();
    while (true) {
        if (try reroute.handedTo(f.d, f.a(), first)) |now| if (std.mem.eql(u8, outcomeOf(&f, now) catch "", "done")) break;
        try w.tick("the last is done");
    }
    const last = (try reroute.handedTo(f.d, f.a(), first)).?;
    const marks = struct {
        fn of(x: *Fixture, parent: []const u8, first_id: []const u8, last_id: []const u8) !void {
            for (try startedBy(x, parent)) |s| {
                const more = if (std.mem.eql(u8, s.session_id, last_id)) ",\"outcome\":\"done\"" else fmt(x, ",\"replacedBy\":{s}", .{quoted(x, last_id)});
                try expectMark(x, firstMark(x, first_id, more), s.session_id);
            }
        }
    }.of;
    try marks(&f, g.id, first, last);

    // gasho-daemon starts again.
    try f.restart();
    try testing.expectEqual(3, (try startedBy(&f, g.id)).len);
    try marks(&f, g.id, first, last);
}

test "a_subtask_is_told_as_given_by_the_session_that_gave_it_once_that_has_another_id_after_clear" {
    var f: Fixture = undefined;
    try start(&f);
    defer f.deinit();
    try f.daemon(.available);
    const key = try claudeGiver(&f);
    const id = str(try one(&f, key, "{\"prompt\":\"調べる\",\"isolation\":\"read\",\"role\":\"コード調査\"}"), "session");
    try ended(&f, id, "done");
    {
        const l = f.d.session.launched.?;
        l.lock();
        defer l.unlock();
        try testing.expect(try l.managed.rekey("claude-1", "claude-2"));
    }
    try testing.expectEqualStrings("claude-2", str((try screen(&f, id)).get("launchedBy").?, "sessionId"));
    try expectMark(&f, firstMark(&f, id, ",\"outcome\":\"done\""), id);
}
