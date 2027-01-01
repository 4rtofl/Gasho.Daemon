// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Logging in to an account that is listed already (accounts/tests/again.rs, 4rtofl/Gasho.Epic#1446): its row's login
//! is renewed, and no row is added.

const std = @import("std");
const Io = std.Io;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const model_catalog = @import("../session/model_catalog.zig");
const accounts = @import("accounts.zig");
const base = @import("accounts_test.zig");
const Accounts = accounts.Accounts;
const Agent = accounts.Agent;
const HOME = accounts.HOME;
const Setup = base.Setup;

const io = testing.io;

/// The accounts of `agent` listed besides "home", in order.
fn added(t: *Setup, agent: Agent) ![]const []const u8 {
    const listed = (try t.listed(agent)).accounts;
    try testing.expectEqualStrings(HOME, listed[0].id);
    const out = try t.a().alloc([]const u8, listed.len - 1);
    for (listed[1..], out) |l, *o| o.* = l.id;
    return out;
}

fn expectRows(t: *Setup, agent: Agent, rows: []const []const u8) !void {
    const now = try added(t, agent);
    try testing.expectEqual(rows.len, now.len);
    for (rows, now) |x, y| try testing.expectEqualStrings(x, y);
}

fn status(t: *Setup, agent: Agent, id: []const u8) !@TypeOf(@as(@import("../proto/protocol.zig").AgentStatus, .unknown)) {
    for ((try t.listed(agent)).accounts) |x| if (std.mem.eql(u8, x.id, id)) return x.status;
    return error.TestExpectedAccount;
}

/// The folders kept for the accounts of `agent`, links left out.
fn folders(t: *Setup, agent: Agent) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    var d = try Io.Dir.cwd().openDir(io, try t.join(&.{ try t.path("state/accounts"), agent.name() }), .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    while (try it.next(io)) |e| if (e.kind == .directory) try out.append(t.a(), try t.a().dupe(u8, e.name));
    std.mem.sort([]const u8, out.items, {}, struct {
        fn lt(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.lt);
    return out.items;
}

fn expectFolders(t: *Setup, agent: Agent, rows: []const []const u8) !void {
    const now = try folders(t, agent);
    try testing.expectEqual(rows.len, now.len);
    for (rows) |r| try base.expectHas(now, r);
}

/// Logs in to Claude Code's account `account` of the organization `org`, always with the same email address.
fn claudeIn(t: *Setup, account: []const u8, org: []const u8, token: []const u8) !Agent {
    const login = try t.start(.claude);
    return t.code(login.login_id, try std.fmt.allocPrint(t.a(), "id:{s}:{s}:{s}", .{ account, org, token }));
}

/// The login a session of Claude Code started now with the account `id` has, as its CLI finds it.
fn claudeLogin(t: *Setup, x: *Accounts, id: []const u8) ![]const u8 {
    var env: std.ArrayList(util.EnvVar) = .empty;
    try env.append(t.a(), .{ "PATH", util.getenv("PATH") orelse "/bin:/usr/bin" });
    try env.appendSlice(t.a(), try x.prepare(t.a(), .claude, id));
    var failure: util.RunError = .{};
    return util.run(t.a(), io, try t.path("bin/claude"), &.{ "auth", "token" }, .{ .env = env.items, .clear_env = true }, &failure) catch "";
}

fn expectLogin(t: *Setup, x: *Accounts, id: []const u8, token: []const u8) !void {
    try base.expectContains(try claudeLogin(t, x, id), token);
}

/// "home" of Claude Code, logged in to the account `account` of the organization `org`.
fn claudeHomeIs(t: *Setup, account: []const u8, org: []const u8) !void {
    try t.write(".claude.json", try std.fmt.allocPrint(t.a(), "{{\"oauthAccount\":{{\"emailAddress\":\"same@example.com\",\"accountUuid\":\"{s}\",\"organizationUuid\":\"{s}\"}}}}", .{ account, org }));
}

fn codexOver(t: *Setup) !bool {
    const l = (try t.listed(.codex)).login orelse return true;
    return l.@"error" != null;
}

/// Logs in to Codex with what `auth` holds, and waits until the login is over.
fn codexIn(t: *Setup, auth: []const u8) !void {
    Io.Dir.cwd().deleteFile(io, try t.path("bin/approve")) catch {};
    _ = try t.start(.codex);
    // In one step: the fake reads it as soon as it is there.
    try t.write("bin/approving", auth);
    try fs.rename(io, try t.path("bin/approving"), try t.path("bin/approve"));
    try base.until(codexOver, t, 15_000);
    try testing.expectEqual(null, (try t.listed(.codex)).login);
}

fn codexAuth(t: *Setup, user: []const u8, workspace: []const u8, token: []const u8) ![]const u8 {
    return std.fmt.allocPrint(t.a(), "{{\"token\":\"{s}\",\"user\":\"{s}\",\"workspace\":\"{s}\"}}", .{ token, user, workspace });
}

fn codexLogin(t: *Setup, id: []const u8) ![]const u8 {
    const env = try t.x.prepare(t.a(), .codex, id);
    return t.readAt(try t.join(&.{ env[0][1], "auth.json" }));
}

fn agyToken(t: *Setup, id: []const u8) ![]const u8 {
    return t.join(&.{ try t.x.dir(t.a(), .antigravity, id), ".gemini/antigravity-cli/antigravity-oauth-token" });
}

/// The CLIs were never asked to log out: that could end the login of the row kept.
fn nothingWasLoggedOut(t: *Setup) !void {
    for (try t.calls("claude")) |c| try testing.expect(!std.mem.startsWith(u8, c, "auth logout"));
    for (try t.calls("agy")) |c| try testing.expect(!std.mem.startsWith(u8, c, "logout"));
}

fn loggedIn(t: *Setup, x: *Accounts, agent: Agent, id: []const u8) !bool {
    return x.loggedIn(t.a(), agent, id);
}

test "logging in again to an added claude account renews its login and adds no row" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    _ = try claudeIn(&t, "acc-1", "org-1", "token-old");
    const rows = try added(&t, .claude);
    const id = rows[0];
    // What sessions running since before have for a folder.
    const before = try t.x.env(a, .claude, id);

    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    try expectRows(&t, .claude, rows);
    try testing.expectEqual(.available, try status(&t, .claude, id));
    try testing.expectEqual(null, (try t.listed(.claude)).login);
    try expectLogin(&t, t.x, id, "token-new");
    try testing.expect(try loggedIn(&t, t.x, .claude, id));
    // They have the new login too, and their folder is there.
    try base.expectContains(try t.readAt(try t.join(&.{ before[0][1], ".credentials.json" })), "token-new");
    try expectFolders(&t, .claude, rows);
    try nothingWasLoggedOut(&t);

    // So it is once gasho-daemon starts again.
    const again = try t.reload();
    try expectLogin(&t, again, id, "token-new");
    try testing.expect(try loggedIn(&t, again, .claude, id));
    try expectFolders(&t, .claude, rows);
}

test "logging in again keeps the default the cvp setting and the account of the sessions" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    _ = try claudeIn(&t, "acc-1", "org-1", "token-1");
    _ = try claudeIn(&t, "acc-2", "org-1", "token-2");
    const rows = try added(&t, .claude);
    const id = rows[0];
    _ = try t.x.setDefault(a, .claude, id, &t.why);
    var saved = try t.jsonOf(try t.path("state/accounts.json"));
    var claude = saved.get("claude").?;
    try json.put(a, &claude, "cvp", try json.parse(a, try std.fmt.allocPrint(a, "[\"{s}\"]", .{id})));
    try json.put(a, &saved, "claude", claude);
    try t.write("state/accounts.json", try json.stringifyAlloc(a, saved));
    t.x = try t.reload();

    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    for ([_]*Accounts{ t.x, try t.reload() }) |x| {
        try testing.expectEqualStrings(id, try x.defaultId(a, .claude));
        try testing.expect(x.cvp(id) and !x.cvp(rows[1]) and !x.cvp(HOME));
        // A session keeps its account by its id: the same one, still there, with a login that works.
        try testing.expect(x.has(.claude, id));
        try x.usable(a, .claude, id, &t.why);
        try expectLogin(&t, x, id, "token-new");
        try expectLogin(&t, x, rows[1], "token-2");
    }
    try expectRows(&t, .claude, rows);
}

test "logging in again keeps what the rows claude json has and takes the plan it shows" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    _ = try claudeIn(&t, "acc-1", "org-1", "token-old");
    const id = (try added(&t, .claude))[0];
    const file = try t.x.claudeJson(a, id);
    var own = try t.jsonOf(file);
    try json.put(a, &own, "projects", try json.parse(a, "{\"/work\":{\"hasTrustDialogAccepted\":true}}"));
    var account = own.get("oauthAccount").?;
    try json.put(a, &account, "planDisplayName", .{ .string = "Max" });
    try json.put(a, &own, "oauthAccount", account);
    try t.writeAt(file, try json.stringifyAlloc(a, own));

    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    const now = try t.jsonOf(file);
    try testing.expectEqualStrings(try json.stringifyAlloc(a, own.get("projects").?), try json.stringifyAlloc(a, now.get("projects").?));
    try testing.expectEqualStrings("Ultra", json.Value.asString(now.get("oauthAccount").?.get("planDisplayName")).?);
    try testing.expectEqual(0o600, try base.mode(file));
}

test "logging in to the claude account of home adds no row and leaves home as it was" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    try claudeHomeIs(&t, "acc-1", "org-1");
    const login = try t.read("claude-home/.credentials.json");
    const own = try t.read(".claude.json");

    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    try testing.expectEqual(0, (try added(&t, .claude)).len);
    try testing.expectEqual(null, (try t.listed(.claude)).login);
    try testing.expectEqualStrings(login, try t.read("claude-home/.credentials.json"));
    try testing.expectEqualStrings(own, try t.read(".claude.json"));
    try testing.expect(try loggedIn(&t, t.x, .claude, HOME));
    try testing.expectEqual(0, (try folders(&t, .claude)).len);
    try nothingWasLoggedOut(&t);

    // Once home is logged out, the login is not thrown away: home is the person's, and is not written.
    try Io.Dir.cwd().deleteFile(io, try t.path("claude-home/.credentials.json"));
    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    const rows = try added(&t, .claude);
    try testing.expectEqual(1, rows.len);
    try expectLogin(&t, t.x, rows[0], "token-new");
    try testing.expect(!try t.exists("claude-home/.credentials.json"));
}

test "a claude account of another organization or person with the same email address is a row of its own" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    try claudeHomeIs(&t, "acc-1", "org-home");
    _ = try claudeIn(&t, "acc-1", "org-1", "token-1");
    _ = try claudeIn(&t, "acc-1", "org-2", "token-2");
    _ = try claudeIn(&t, "acc-2", "org-1", "token-3");
    const rows = try added(&t, .claude);
    try testing.expectEqual(3, rows.len);
    for ((try t.listed(.claude)).accounts[1..]) |x| try testing.expectEqualStrings("same@example.com", x.email.?);
    for (rows, [_][]const u8{ "token-1", "token-2", "token-3" }) |id, token| try expectLogin(&t, t.x, id, token);
}

test "a login whose account cannot be told is a row of its own" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    // Claude Code without the ids in its .claude.json, or with one of the two only.
    for ([_][]const u8{ "good1", "good1", "id:acc-1::token", "id:acc-1::token" }) |code| {
        const login = try t.start(.claude);
        _ = try t.code(login.login_id, code);
    }
    try testing.expectEqual(4, (try added(&t, .claude)).len);
    // A row whose own .claude.json cannot be read, and which was saved without the account's ids.
    try t.write(".claude.json", "not JSON");
    _ = try claudeIn(&t, "acc-1", "org-1", "token-1");
    try testing.expectEqual(5, (try added(&t, .claude)).len);
    // Codex before it told the ids.
    try codexIn(&t, "{\"token\":\"a\"}");
    try codexIn(&t, "{\"token\":\"b\"}");
    try testing.expectEqual(2, (try added(&t, .codex)).len);
}

test "logging in again to an added codex account renews its login and adds no row" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try codexIn(&t, try codexAuth(&t, "user-1", "ws-1", "token-old"));
    const rows = try added(&t, .codex);
    const id = rows[0];
    _ = try t.x.setDefault(a, .codex, id, &t.why);

    try codexIn(&t, try codexAuth(&t, "user-1", "ws-1", "token-new"));
    try expectRows(&t, .codex, rows);
    try testing.expectEqualStrings(id, try t.default(.codex));
    try testing.expectEqual(.available, try status(&t, .codex, id));
    try base.expectContains(try codexLogin(&t, id), "token-new");
    try expectFolders(&t, .codex, rows);

    // Codex tells nothing of a login it no longer takes: the row is known by what it was logged in to.
    try t.writeAt(try t.join(&.{ try t.x.dir(a, .codex, id), "auth.json" }), "{\"token\":\"expired\"}");
    try codexIn(&t, try codexAuth(&t, "user-1", "ws-1", "token-newer"));
    try expectRows(&t, .codex, rows);
    try base.expectContains(try codexLogin(&t, id), "token-newer");

    // Another workspace of the same person, and another person of the same workspace, with the same email address.
    try codexIn(&t, try codexAuth(&t, "user-1", "ws-2", "token-2"));
    try codexIn(&t, try codexAuth(&t, "user-2", "ws-1", "token-3"));
    try testing.expectEqual(3, (try added(&t, .codex)).len);
    try base.expectContains(try codexLogin(&t, id), "token-newer");
}

test "logging in to the codex account of home adds no row and leaves home as it was" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const home = try codexAuth(&t, "user-1", "ws-1", "token-home");
    try t.write("codex-home/auth.json", home);
    try codexIn(&t, try codexAuth(&t, "user-1", "ws-1", "token-new"));
    try testing.expectEqual(0, (try added(&t, .codex)).len);
    try testing.expectEqualStrings(home, try t.read("codex-home/auth.json"));
    try testing.expect(try loggedIn(&t, t.x, .codex, HOME));
    try testing.expectEqual(0, (try folders(&t, .codex)).len);
}

test "logging in again to an added antigravity account renews its login and adds no row" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const id = try base.logAgyIn(&t, "good-one");
    const rows = try added(&t, .antigravity);
    try t.writeAt(try agyToken(&t, id), "{\"email\":\"good-one@example.com\",\"token\":\"token-old\"}");

    try testing.expectEqualStrings(id, try base.logAgyIn(&t, "good-one"));
    try expectRows(&t, .antigravity, rows);
    try testing.expectEqual(.available, try status(&t, .antigravity, id));
    try base.expectContains(try t.readAt(try agyToken(&t, id)), base.SECRET);
    try expectFolders(&t, .antigravity, rows);

    // Its login gone, agy no longer tells whose it was.
    try Io.Dir.cwd().deleteFile(io, try agyToken(&t, id));
    try testing.expectEqualStrings(id, try base.logAgyIn(&t, "good-one"));
    try testing.expect(try loggedIn(&t, t.x, .antigravity, id));
    try nothingWasLoggedOut(&t);
    try testing.expect(!std.mem.eql(u8, id, try base.logAgyIn(&t, "good-two")));
}

test "logging in to the antigravity account of home adds no row and leaves home as it was" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const home = "{\"email\":\"good-home@example.com\",\"token\":\"token-home\"}";
    try t.writeAt(try agyToken(&t, HOME), home);
    // The account the login turns out to be is "home": none is added.
    const login = try t.start(.antigravity);
    _ = try t.code(login.login_id, "good-home");
    try testing.expectEqual(0, (try added(&t, .antigravity)).len);
    try testing.expectEqualStrings(home, try t.readAt(try agyToken(&t, HOME)));
    try testing.expect(try loggedIn(&t, t.x, .antigravity, HOME));
    try testing.expectEqual(0, (try folders(&t, .antigravity)).len);
    try nothingWasLoggedOut(&t);
}

// accounts.json of an older gasho-daemon, which added a row for each login: two rows of one account.
test "with two rows of an account the one logged out is renewed else the default" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const A = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const B = "6f9619ff-8b86-d011-b42d-00c04fc964ff";
    for ([_][]const u8{ A, B }) |id| {
        const dir = try t.join(&.{ try t.path("state/accounts/claude"), id });
        try fs.makeDirs(io, dir, 0o700);
        try t.writeAt(try t.join(&.{ dir, ".claude.json" }), "{\"oauthAccount\":{\"accountUuid\":\"acc-1\",\"organizationUuid\":\"org-1\"}}");
        try t.writeAt(try t.join(&.{ dir, ".credentials.json" }), try std.fmt.allocPrint(a, "{{\"email\":\"same@example.com\",\"accessToken\":\"token-{s}\"}}", .{id}));
    }
    try t.write("state/accounts.json", "{\"claude\":{\"default\":\"" ++ B ++ "\",\"accounts\":[\"" ++ A ++ "\",\"" ++ B ++ "\"]}}");
    t.x = try t.reload();

    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    try expectRows(&t, .claude, &.{ A, B });
    try expectLogin(&t, t.x, A, "token-" ++ A);
    try expectLogin(&t, t.x, B, "token-new");

    try Io.Dir.cwd().deleteFile(io, try t.path("state/accounts/claude/" ++ A ++ "/.credentials.json"));
    _ = try claudeIn(&t, "acc-1", "org-1", "token-newer");
    try expectRows(&t, .claude, &.{ A, B });
    try expectLogin(&t, t.x, A, "token-newer");
    try expectLogin(&t, t.x, B, "token-new\"");
}

fn items(t: *Setup) !usize {
    var d = try Io.Dir.cwd().openDir(io, try t.path("bin/keychain"), .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    var n: usize = 0;
    while (try it.next(io)) |_| n += 1;
    return n;
}

// macOS: Claude Code keeps an account's login in a Keychain item named after the text of CLAUDE_CONFIG_DIR.
test "a claude login kept out of its folder is renewed too and logging out takes all of it away" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try fs.makeDirs(io, try t.path("bin/keychain"), 0o700);
    _ = try claudeIn(&t, "acc-1", "org-1", "token-old");
    const rows = try added(&t, .claude);
    const id = rows[0];
    const file = try t.x.claudeJson(a, id);

    for ([_][]const u8{ "token-new", "token-newer" }) |token| {
        _ = try claudeIn(&t, "acc-1", "org-1", token);
        try expectRows(&t, .claude, rows);
        try testing.expectEqual(.available, try status(&t, .claude, id));
        try expectLogin(&t, t.x, id, token);
        try testing.expect(try loggedIn(&t, t.x, .claude, id));
        // The same folder, whatever it is called.
        const env = try t.x.prepare(a, .claude, id);
        try testing.expectEqualStrings(try fs.canonicalize(a, io, file), try fs.canonicalize(a, io, try t.join(&.{ env[0][1], ".claude.json" })));
        try expectFolders(&t, .claude, rows);
        try expectLogin(&t, try t.reload(), id, token);
    }
    try nothingWasLoggedOut(&t);

    // Logged out, no login of it is left, nor any name of its folder.
    try testing.expectEqual(3, try items(&t));
    _ = try t.x.logout(a, .claude, id, &t.why);
    try testing.expectEqual(0, try items(&t));
    var d = try Io.Dir.cwd().openDir(io, try t.path("state/accounts/claude"), .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    try testing.expect(try it.next(io) == null);
}

test "a renewal that cannot be saved leaves the row its login" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try fs.makeDirs(io, try t.path("bin/keychain"), 0o700);
    _ = try claudeIn(&t, "acc-1", "org-1", "token-old");
    const rows = try added(&t, .claude);
    const id = rows[0];
    // accounts.json cannot be written.
    try fs.makeDirs(io, try t.path("state/accounts.json.tmp"), 0o700);
    try testing.expectError(error.Failed, claudeIn(&t, "acc-1", "org-1", "token-new"));
    try expectRows(&t, .claude, rows);
    for ([_]*Accounts{ t.x, try t.reload() }) |x| {
        try expectLogin(&t, x, id, "token-old");
        try testing.expect(try loggedIn(&t, x, .claude, id));
    }
    const failed = (try t.listed(.claude)).login.?;
    try testing.expect(failed.@"error" != null);
    try t.x.loginCancel(a, failed.login_id, &t.why);
    try expectFolders(&t, .claude, rows);
    try expectLogin(&t, t.x, id, "token-old");
}

/// The account `id` added from Gasho is offered `models` from now on (null: Claude Code does not answer).
fn rowIsOffered(t: *Setup, id: []const u8, models: ?[]const u8) !void {
    // The fake finds them by the name its folder is given by now (on macOS, another one after a renewal).
    const dir = (try t.x.env(t.a(), .claude, id))[0][1];
    const file = try t.join(&.{ dir, try std.fmt.allocPrint(t.a(), "models-{s}.jsonl", .{std.fs.path.basename(dir)}) });
    if (models) |m| {
        try t.writeAt(file, try std.fmt.allocPrint(t.a(), "{s}\n", .{try model_catalog.reply(t.a(), m)}));
    } else Io.Dir.cwd().deleteFile(io, file) catch {};
}

/// How many times Claude Code was asked for the models of an account added from Gasho.
fn readsOfRows(t: *Setup) !usize {
    var n: usize = 0;
    for (try t.calls("claude")) |c| {
        if (std.mem.startsWith(u8, c, "-p --input-format|") and !std.mem.endsWith(u8, c, "|none")) n += 1;
    }
    return n;
}

// 4rtofl/Gasho.Epic#1442
test "logging in again has the models read again at once and the cvp judged by them" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    _ = try claudeIn(&t, "acc-1", "org-1", "token-old");
    const id = (try added(&t, .claude))[0];
    try rowIsOffered(&t, id, base.WITHOUT_MYTHOS);
    _ = try base.readModels(t.x, base.NOW);
    try testing.expectEqual(false, try base.toldCvp(&t, t.x, id));

    // The same email address and plan, a moment later.
    _ = try claudeIn(&t, "acc-1", "org-1", "token-new");
    try rowIsOffered(&t, id, model_catalog.MODELS_2_1_353);
    try testing.expect(try base.readModels(t.x, base.NOW + 1));
    try testing.expectEqual(true, try base.toldCvp(&t, t.x, id));
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "[\"{s}\"]", .{id}), try base.savedCvp(&t));
    // Once: then a day later, as before.
    const reads = try readsOfRows(&t);
    try testing.expect(!try base.readModels(t.x, base.NOW + 2));
    try testing.expectEqual(reads, try readsOfRows(&t));

    // Its login over, it is out; logged in again, it is judged again.
    try Io.Dir.cwd().deleteFile(io, try t.join(&.{ try t.x.dir(a, .claude, id), ".credentials.json" }));
    try testing.expect(try base.readModels(t.x, base.NOW + 3));
    try testing.expectEqual(false, try base.toldCvp(&t, t.x, id));
    _ = try claudeIn(&t, "acc-1", "org-1", "token-newer");
    try rowIsOffered(&t, id, model_catalog.MODELS_2_1_353);
    try testing.expect(try base.readModels(t.x, base.NOW + 4));
    try testing.expectEqual(true, try base.toldCvp(&t, t.x, id));
}

// 4rtofl/Gasho.Epic#1442
test "logging in again keeps the cvp of the same person while the models cannot be read" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    _ = try claudeIn(&t, "acc-1", "org-1", "token-old");
    const id = (try added(&t, .claude))[0];
    // The email address the account had, which the person changed since.
    try t.writeAt(try t.join(&.{ try t.x.dir(a, .claude, id), ".credentials.json" }), "{\"email\":\"before@example.com\"}");
    try rowIsOffered(&t, id, model_catalog.MODELS_2_1_353);
    _ = try base.readModels(t.x, base.NOW);
    try testing.expectEqual(true, try base.toldCvp(&t, t.x, id));

    for ([_][]const u8{ "token-new", "token-newer" }, 0..) |token, n| {
        _ = try claudeIn(&t, "acc-1", "org-1", token);
        try rowIsOffered(&t, id, null);
        const reads = try readsOfRows(&t);
        _ = try base.readModels(t.x, base.NOW + 1 + @as(i64, @intCast(n)));
        try testing.expectEqual(reads + 1, try readsOfRows(&t));
        try testing.expectEqualStrings("same@example.com", (try t.listed(.claude)).accounts[1].email.?);
        try testing.expectEqual(true, try base.toldCvp(&t, t.x, id));
        try testing.expectEqualStrings(try std.fmt.allocPrint(a, "[\"{s}\"]", .{id}), try base.savedCvp(&t));
    }
}
