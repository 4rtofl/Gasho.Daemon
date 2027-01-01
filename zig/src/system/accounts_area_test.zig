// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the Gasho server is told of the accounts and asks of them (the tests of daemon/accounts.rs), with a daemon
//! that has no connection.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const logging = @import("../base/log.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const daemon_test = @import("../session/daemon_test.zig");
const accounts = @import("accounts.zig");
const accounts_area = @import("accounts_area.zig");
const parts_host = @import("../plugins/daemon/parts_host.zig");
const launched = @import("../session/launched.zig");
const managed = @import("../session/managed.zig");

const io = testing.io;
const gpa = testing.allocator;

const SECRET = "sk-ant-oat01-GashoTestSecretToken";
const ID = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// A daemon with the accounts of its folder, never the person's: `claude_json` is in it, and the CLIs are `claude` (or
/// there are none).
fn load(t: *daemon_test.Test, claude: []const u8) !*accounts.Accounts {
    const x = try accounts.Accounts.load(t.d.gpa, io, .{
        .state_dir = t.dir,
        .claude_home = try t.path("claude", .{}),
        .claude_json = try t.path(".claude.json", .{}),
        .codex_home = try t.path("codex-home", .{}),
        .agy_home = try t.path("agy-home", .{}),
        .claude_bin = claude,
        .codex_bin = "/nonexistent/gasho-test-codex",
        .agy_bin = "/nonexistent/gasho-test-agy",
        .codex_acp = null,
    });
    t.d.system.accounts.accounts = x;
    return x;
}

fn foundClaude(t: *daemon_test.Test) void {
    t.d.mutex.lockUncancelable(io);
    defer t.d.mutex.unlock(io);
    t.d.claude = .{ .status = .available, .subscription_type = null, .version = null };
}

/// The capabilities sent last since the last look.
fn capabilities(t: *daemon_test.Test) !json.Value {
    t.d.emitCapabilities();
    const sent = try t.sentOf(&.{"capabilities"});
    return sent[sent.len - 1];
}

fn result(t: *daemon_test.Test, request_id: []const u8) !json.Value {
    while (true) {
        const m = try t.next("command.result");
        if (std.mem.eql(u8, json.Value.asString(m.get("requestId")).?, request_id)) return m.get("result").?;
    }
}

fn text(t: *daemon_test.Test, v: json.Value) ![]const u8 {
    return json.stringifyAlloc(t.alloc(), v);
}

fn lacks(haystack: []const u8, needle: []const u8) !void {
    try testing.expect(std.mem.find(u8, haystack, needle) == null);
}

test "the capabilities and a commands result hold neither a login file nor the code sent" {
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const account = try t.path("accounts/claude/" ++ ID, .{});
    try fs.makeDirs(io, account, 0o700);
    try fs.makeDirs(io, try t.path("claude", .{}), 0o700);
    const login = "{\"accessToken\":\"" ++ SECRET ++ "\"}";
    try t.write(try t.path("accounts/claude/" ++ ID ++ "/.credentials.json", .{}), login);
    try t.write(try t.path("claude/.credentials.json", .{}), login);
    try t.write(try t.path("accounts.json", .{}), "{\"claude\":{\"default\":\"" ++ ID ++ "\",\"accounts\":[\"" ++ ID ++ "\"]}}");
    _ = try load(&t, "/nonexistent/gasho-test-claude");
    foundClaude(&t);
    const told = try text(&t, try capabilities(&t));
    try testing.expect(std.mem.find(u8, told, ID) != null);
    try lacks(told, SECRET);
    _ = a;

    try t.fromHub(.{ .type = "account.login.code", .requestId = "r", .loginId = "gone", .code = "c0de-typed-by-the-person" });
    const answered = try text(&t, try result(&t, "r"));
    try testing.expect(std.mem.find(u8, answered, "\"ok\":false") != null);
    try lacks(answered, "c0de");
    try lacks(answered, SECRET);
}

// 4rtofl/Gasho.Epic#715
test "the capabilities tell an api connection by its name and model" {
    const KEY = "sk-gasho-test-key-not-real";
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const x = try load(&t, "/nonexistent/gasho-test-claude");
    foundClaude(&t);
    var why: Why = .{};
    const conn = try accounts.ApiConn.checked(a, "Local", "https://api.example.com", "qwen", 32768, &why);
    const id = try x.addApi(a, conn, KEY, &why);
    const list = (try capabilities(&t)).get("accounts").?.get("claude").?.get("accounts").?;
    try testing.expectEqualStrings("home", json.Value.asString(list.array.items[0].get("id")).?);
    const want = try std.fmt.allocPrint(a, "{{\"id\":\"{s}\",\"status\":\"available\",\"default\":false,\"api\":{{\"name\":\"Local\",\"model\":\"qwen\"}}}}", .{id});
    const got = list.array.items[1];
    const expected = try json.parse(a, want);
    try testing.expectEqual(expected.object.count(), got.object.count());
    for (expected.object.keys(), expected.object.values()) |k, v| {
        // "api" is compared whole below: serde_json's Value takes no notice of the order of keys.
        if (!std.mem.eql(u8, k, "api")) try testing.expectEqualStrings(try text(&t, v), try text(&t, got.get(k).?));
    }
    try testing.expectEqualStrings("{\"model\":\"qwen\",\"name\":\"Local\"}", try text(&t, got.get("api").?));
    const told = try text(&t, list);
    try lacks(told, KEY);
    try lacks(told, "api.example.com");
}

// 4rtofl/Gasho.Daemon#231
test "an api connection sent from gasho is added and its key is in neither a result the capabilities nor the log" {
    const KEY = "sk-gasho-from-the-screen-not-real-5d1f";
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    _ = try load(&t, "/nonexistent/gasho-test-claude");
    foundClaude(&t);
    const log_start = logging.captured.items.len;
    // With no Beta feature to enable (4rtofl/Gasho.Daemon#343). What `gasho-daemon account add-api` refuses is
    // refused, without saying the URL or the key.
    try t.fromHub(.{ .type = "account.api.add", .requestId = "bad", .name = "Local", .url = "http://api.example.com/v1", .model = "qwen", .contextTokens = 32768, .key = KEY });
    const bad = try result(&t, "bad");
    try testing.expectEqual(false, json.Value.asBool(bad.get("ok")).?);
    try t.fromHub(.{ .type = "account.api.add", .requestId = "ok", .name = "Local", .url = "https://api.example.com/v1", .model = "qwen", .contextTokens = 32768, .key = KEY });
    const ok = try result(&t, "ok");
    try testing.expectEqual(true, json.Value.asBool(ok.get("ok")).?);
    const id = json.Value.asString(ok.get("account")).?;
    try testing.expect(accounts.isAccountId(id));
    // The key is kept in its own file, readable by its owner only.
    const key_file = try t.path("accounts/api-keys/{s}", .{id});
    try testing.expectEqualStrings(KEY ++ "\n", try fs.readFile(a, io, key_file));
    const stat = try Io.Dir.cwd().statFile(io, key_file, .{});
    try testing.expectEqual(0o600, @backingInt(stat.permissions) & 0o777);

    const caps = try capabilities(&t);
    try testing.expectEqual(true, json.Value.asBool(caps.get("canAddApiAccount")).?);
    var added: ?json.Value = null;
    for (caps.get("accounts").?.get("claude").?.get("accounts").?.array.items) |v| {
        if (std.mem.eql(u8, json.Value.asString(v.get("id")).?, id)) added = v;
    }
    try testing.expectEqualStrings("{\"model\":\"qwen\",\"name\":\"Local\"}", try text(&t, added.?.get("api").?));
    for ([_]json.Value{ bad, ok, caps }) |v| {
        const told = try text(&t, v);
        try lacks(told, KEY);
        try lacks(told, "api.example.com");
    }
    var said = false;
    for (logging.captured.items[log_start..]) |line| {
        if (std.mem.find(u8, line, "account.api.add from the Gasho server") != null) said = true;
        try lacks(line, KEY);
    }
    try testing.expect(said);
}

// 4rtofl/Gasho.Epic#1122
test "the machines claude code plan is the name homes claude json shows and pro is pro whatever it shows" {
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    // Claude Code logged in to "home", on the plan in the file `plan`: "max", which it says of Ultra as well.
    const claude = try t.path("claude-cli", .{});
    try util.writeProgram(io, claude, try std.fmt.allocPrint(a,
        \\#!/bin/sh
        \\case "$1 $2" in
        \\"--version ") echo '2.1.353 (Claude Code)';;
        \\"auth status") printf '{{"loggedIn":true,"email":"home@example.com","subscriptionType":"%s"}}\n' "$(cat '{s}/plan')";;
        \\esac
        \\
    , .{t.dir}));
    try t.write(try t.path("plan", .{}), "max");
    try t.write(try t.path(".claude.json", .{}), "{\"oauthAccount\":{\"planDisplayName\":\"Ultra\"}}");
    t.d.cfg.claude_bin = claude;
    _ = try load(&t, claude);
    const plans = struct {
        fn f(x: *daemon_test.Test, want: []const u8) !void {
            try x.d.refreshClaude();
            const sent = try x.sentOf(&.{"capabilities"});
            const caps = sent[sent.len - 1];
            try testing.expectEqualStrings(want, json.Value.asString(caps.get("claudeSubscriptionType")).?);
            const first = caps.get("accounts").?.get("claude").?.get("accounts").?.array.items[0];
            try testing.expectEqualStrings(want, json.Value.asString(first.get("plan")).?);
        }
    }.f;
    try plans(&t, "ultra");
    // Pro is "pro" whatever .claude.json shows: Fable is offered by it.
    try t.write(try t.path("plan", .{}), "pro");
    try plans(&t, "pro");
}

// ---- how a plugin runs the agent of a session with its account (daemon/session_run/tests.rs) ----------------------------

/// A session s1 of Claude Code that gasho-daemon started with `account`.
fn withSession(t: *daemon_test.Test, account: []const u8) !void {
    // Its terminal is never asked for anything.
    const l = try launched.Launched.create(t.c, .{ .context = undefined, .vtable = undefined }, "native");
    t.d.session.launched = l;
    t.c.launched = l;
    try t.track("s1", "/work/app");
    var m = managed.ManagedSession.init("s1", "t", 1, "/work/app", "s1");
    m.account = account;
    l.lock();
    defer l.unlock();
    try l.managed.add(m);
}

fn envOf(env: []const util.EnvVar, name: []const u8) ?[]const u8 {
    var found: ?[]const u8 = null;
    for (env) |e| if (std.mem.eql(u8, e[0], name)) {
        found = e[1];
    };
    return found;
}

test "a session of an api connection runs with its url and key only" {
    const KEY = "sk-gasho-test-key-not-real";
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    const x = try load(&t, "/nonexistent/gasho-test-claude");
    var why: Why = .{};
    const conn = try accounts.ApiConn.checked(a, "Local", "https://api.example.com", "qwen", null, &why);
    const id = try x.addApi(a, conn, KEY, &why);
    try withSession(&t, id);
    var h: parts_host.Host = .{ .d = t.d };
    const run = h.runOf();
    const spec = try run.get(run.ctx, a, io, "s1", &why);
    try testing.expectEqualStrings("https://api.example.com", envOf(spec.env, "ANTHROPIC_BASE_URL").?);
    try testing.expectEqualStrings(KEY, envOf(spec.env, "ANTHROPIC_AUTH_TOKEN").?);
    const folder = envOf(spec.env, "CLAUDE_CONFIG_DIR").?;
    try testing.expect(std.mem.endsWith(u8, folder, id));
    // What the daemon part is told holds neither.
    const sessions = h.sessionsOf();
    const told = try json.stringifyAlloc(a, try json.from(a, (try sessions.get(sessions.ctx, a, "s1")).?));
    try lacks(told, KEY);
    try lacks(told, folder);
    try lacks(told, "example.com");

    // Without its key, it does not run with another login.
    try Io.Dir.cwd().deleteFile(io, try t.path("accounts/api-keys/{s}", .{id}));
    try testing.expectError(error.Failed, run.get(run.ctx, a, io, "s1", &why));
    try testing.expect(std.mem.find(u8, why.text, "API 接続のキー") != null);
    const after = (try sessions.get(sessions.ctx, a, "s1")).?;
    try testing.expect(!after.run.?.ok);
    try testing.expectEqualStrings(why.text, after.run.?.reason.?);
}

test "a session of an account logged out says why it does not run" {
    var t: daemon_test.Test = undefined;
    try t.init(.{});
    defer t.deinit();
    const a = t.alloc();
    try fs.makeDirs(io, try t.path("accounts/claude/" ++ ID, .{}), 0o700);
    try t.write(try t.path("accounts.json", .{}), "{\"claude\":{\"default\":\"home\",\"accounts\":[\"" ++ ID ++ "\"]}}");
    const x = try load(&t, "/nonexistent/gasho-test-claude");
    try withSession(&t, ID);
    var h: parts_host.Host = .{ .d = t.d };
    const run = h.runOf();
    var why: Why = .{};
    const spec = try run.get(run.ctx, a, io, "s1", &why);
    try testing.expect(std.mem.endsWith(u8, envOf(spec.env, "CLAUDE_CONFIG_DIR").?, ID));

    try x.setStatusForTests(.claude, ID, .loginRequired);
    try testing.expectError(error.Failed, run.get(run.ctx, a, io, "s1", &why));
    try testing.expect(std.mem.find(u8, why.text, "Claude Code にログインしていません") != null);
    try lacks(why.text, ID);
    const sessions = h.sessionsOf();
    const after = (try sessions.get(sessions.ctx, a, "s1")).?;
    try testing.expect(!after.run.?.ok);
    try testing.expectEqualStrings(why.text, after.run.?.reason.?);
}
