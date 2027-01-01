// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The accounts with fakes of Claude Code's, Codex's and Antigravity's CLIs (accounts/tests.rs): never the real ones,
//! whose login is the person's.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const fs = @import("../base/fs.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const model_catalog = @import("../session/model_catalog.zig");
const accounts = @import("accounts.zig");
const fakes = @import("accounts_test_fakes.zig");
const Accounts = accounts.Accounts;
const Agent = accounts.Agent;
const ApiConn = accounts.ApiConn;
const HOME = accounts.HOME;
const api = accounts.api;

const io = testing.io;
const gpa = testing.allocator;

/// What `claude auth login` wrote to its terminal (Claude Code 2.1.339), with another URL.
const CLAUDE_LOGIN_OUTPUT = "Opening browser to sign in\u{2026}\r\nIf the browser didn't open, visit:\r\n\x1b]8;;https://claude.ai/oauth/authorize?code=true&state=abc\x07\x1b[94mhttps://claude.ai/oauth/authorize?code=true&state=abc\x1b[39m\x1b]8;;\x07\r\nPaste code here if prompted > ";
/// What `agy login --no-browser` wrote to its terminal (agy 1.5.30), with a shorter URL.
const AGY_LOGIN_OUTPUT = "Open this URL in a browser to sign in with Google:\r\n\r\n  https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge=abc&state=def\r\n\r\nPaste the authorization code (or full callback URL) and press Enter:\r\n";
/// What the fakes' login files hold besides the email address: a token, which nothing Gasho tells may hold.
pub const SECRET = "sk-ant-oat01-GashoTestSecretToken";
const ID = "0f8fad5b-d9cb-469f-a165-70867728950e";
/// A key made up for the tests: no real one is ever used.
const API_KEY = "sk-gasho-test-api-key-not-real";
const API_URL = "https://api.example.com/anthropic";

/// `text` `n` times.
fn rep(comptime text: []const u8, comptime n: usize) []const u8 {
    comptime var out: []const u8 = "";
    inline for (0..n) |_| out = out ++ text;
    return out;
}

fn replaced(a: Allocator, text: []const u8, pairs: []const [2][]const u8) ![]const u8 {
    var out = text;
    for (pairs) |x| out = try std.mem.replaceOwned(u8, a, out, x[0], x[1]);
    return out;
}

/// Writes the three fakes into `bin` and gives their paths.
fn writeFakes(a: Allocator, root: []const u8) !struct { claude: []const u8, codex: []const u8, agy: []const u8 } {
    const bin = try std.fmt.allocPrint(a, "{s}/bin", .{root});
    const claude = try std.fmt.allocPrint(a, "{s}/claude", .{bin});
    const codex = try std.fmt.allocPrint(a, "{s}/codex", .{bin});
    const agy = try std.fmt.allocPrint(a, "{s}/agy", .{bin});
    // The login's prompt as printf takes it, without the "Paste code" the fake prints on its own.
    const prompt = try replaced(a, CLAUDE_LOGIN_OUTPUT, &.{
        .{ "\x1b", "\\033" },                      .{ "\x07", "\\007" },
        .{ "\r\n", "\\r\\n" },                     .{ "\u{2026}", "..." },
        .{ "Paste code here if prompted > ", "" }, .{ "'", "'\"'\"'" },
    });
    try util.writeProgram(io, claude, try replaced(a, fakes.claude, &.{
        .{ "@@home@@", try std.fmt.allocPrint(a, "{s}/claude-home", .{root}) },
        .{ "@@dir@@", bin },
        .{ "@@log@@", try std.fmt.allocPrint(a, "{s}/claude-calls.log", .{bin}) },
        .{ "@@prompt@@", prompt },
        .{ "@@secret@@", SECRET },
    }));
    try util.writeProgram(io, codex, try replaced(a, fakes.codex, &.{
        .{ "@@home@@", try std.fmt.allocPrint(a, "{s}/codex-home", .{root}) },
        .{ "@@dir@@", bin },
        .{ "@@secret@@", SECRET },
    }));
    try util.writeProgram(io, agy, try replaced(a, fakes.agy, &.{
        .{ "@@accounts@@", try std.fmt.allocPrint(a, "{s}/state/accounts/antigravity", .{root}) },
        .{ "@@home@@", try std.fmt.allocPrint(a, "{s}/agy-home", .{root}) },
        .{ "@@log@@", try std.fmt.allocPrint(a, "{s}/agy-calls.log", .{bin}) },
        .{ "@@prompt@@", AGY_LOGIN_OUTPUT },
        .{ "@@secret@@", SECRET },
    }));
    return .{ .claude = claude, .codex = codex, .agy = agy };
}

pub const Setup = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    x: *Accounts,
    /// Every one loaded, to be freed.
    loaded: std.ArrayList(*Accounts) = .empty,
    changes: *std.atomic.Value(usize),
    why: Why = .{},

    pub fn init(t: *Setup) !void {
        t.* = .{ .arena = .init(gpa), .tmp = try .init(io, gpa, "gasho-acc-"), .x = undefined, .changes = try gpa.create(std.atomic.Value(usize)) };
        t.changes.* = .init(0);
        for ([_][]const u8{ "state", "claude-home", "codex-home", "agy-home/.gemini/antigravity-cli/conversations", "bin" }) |d| {
            try fs.makeDirs(io, try t.path(d), 0o755);
        }
        // "home" of each is logged in, with the person's settings.
        try t.write("claude-home/.credentials.json", "{\"email\":\"home@example.com\",\"accessToken\":\"" ++ SECRET ++ "\"}");
        try t.write("claude-home/settings.json", "{}");
        try fs.makeDirs(io, try t.path("claude-home/projects"), 0o755);
        try t.write("codex-home/auth.json", "{\"access_token\":\"" ++ SECRET ++ "\"}");
        try t.write("codex-home/config.toml", "");
        // agy's "home" is the home folder: its login, its conversations, its settings, and the person's files.
        try t.write("agy-home/.gemini/antigravity-cli/antigravity-oauth-token", "{\"email\":\"agy-home@example.com\",\"token\":\"" ++ SECRET ++ "\"}");
        try fs.makeDirs(io, try t.path("agy-home/.gemini/antigravity-cli/cache"), 0o755);
        try fs.makeDirs(io, try t.path("agy-home/.gemini/config/skills"), 0o755);
        try t.write("agy-home/.gitconfig", "[user]\n");
        const bins = try writeFakes(t.a(), t.tmp.path);
        _ = bins;
        t.x = try t.load(true);
    }

    pub fn options(t: *Setup, counted: bool) !accounts.Options {
        return .{
            .state_dir = try t.path("state"),
            .claude_home = try t.path("claude-home"),
            .claude_json = try t.path(".claude.json"),
            .codex_home = try t.path("codex-home"),
            .agy_home = try t.path("agy-home"),
            .claude_bin = try t.path("bin/claude"),
            .codex_bin = try t.path("bin/codex"),
            .agy_bin = try t.path("bin/agy"),
            .changed = if (counted) count else null,
            .changed_ctx = t.changes,
        };
    }

    fn count(ctx: ?*anyopaque) void {
        const n: *std.atomic.Value(usize) = @ptrCast(@alignCast(ctx.?));
        _ = n.fetchAdd(1, .seq_cst);
    }

    fn load(t: *Setup, counted: bool) !*Accounts {
        const x = try Accounts.load(gpa, io, try t.options(counted));
        try t.loaded.append(t.a(), x);
        return x;
    }

    /// The accounts as another start of gasho-daemon reads them.
    pub fn reload(t: *Setup) !*Accounts {
        return t.load(false);
    }

    pub fn deinit(t: *Setup) void {
        for (t.loaded.items) |x| x.deinit();
        gpa.destroy(t.changes);
        t.tmp.deinit();
        t.arena.deinit();
    }

    pub fn a(t: *Setup) Allocator {
        return t.arena.allocator();
    }

    pub fn path(t: *Setup, rel: []const u8) ![]const u8 {
        return std.fmt.allocPrint(t.a(), "{s}/{s}", .{ t.tmp.path, rel });
    }

    pub fn join(t: *Setup, parts: []const []const u8) ![]const u8 {
        return std.fs.path.join(t.a(), parts);
    }

    pub fn write(t: *Setup, rel: []const u8, text: []const u8) !void {
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = try t.path(rel), .data = text });
    }

    pub fn writeAt(_: *Setup, file: []const u8, text: []const u8) !void {
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = text });
    }

    pub fn read(t: *Setup, rel: []const u8) ![]const u8 {
        return fs.readFile(t.a(), io, try t.path(rel));
    }

    pub fn readAt(t: *Setup, file: []const u8) ![]const u8 {
        return fs.readFile(t.a(), io, file);
    }

    pub fn jsonOf(t: *Setup, file: []const u8) !json.Value {
        return json.parse(t.a(), try t.readAt(file));
    }

    pub fn exists(t: *Setup, rel: []const u8) !bool {
        return there(try t.path(rel));
    }

    pub fn listed(t: *Setup, agent: Agent) !p.AgentAccounts {
        const m = try t.x.machine(t.a(), true, true, true);
        return switch (agent) {
            .claude => m.claude.?,
            .codex => m.codex.?,
            .antigravity => m.antigravity.?,
        };
    }

    pub fn start(t: *Setup, agent: Agent) !p.AccountLogin {
        return t.x.loginStart(t.a(), agent, &t.why);
    }

    pub fn code(t: *Setup, login_id: []const u8, c: []const u8) !Agent {
        t.why = .{};
        return t.x.loginCode(t.a(), login_id, c, &t.why);
    }

    pub fn codeFails(t: *Setup, login_id: []const u8, c: []const u8) ![]const u8 {
        try testing.expectError(error.Failed, t.code(login_id, c));
        return t.why.text;
    }

    pub fn calls(t: *Setup, name: []const u8) ![]const []const u8 {
        const text = t.read(try std.fmt.allocPrint(t.a(), "bin/{s}-calls.log", .{name})) catch "";
        var out: std.ArrayList([]const u8) = .empty;
        var it = std.mem.tokenizeScalar(u8, text, '\n');
        while (it.next()) |l| try out.append(t.a(), l);
        return out.items;
    }

    /// The default id of `agent`.
    pub fn default(t: *Setup, agent: Agent) ![]const u8 {
        return t.x.defaultId(t.a(), agent);
    }

    /// The id of the account added last to `agent`.
    pub fn last(t: *Setup, agent: Agent) ![]const u8 {
        const l = (try t.listed(agent)).accounts;
        return l[l.len - 1].id;
    }
};

pub fn there(file: []const u8) bool {
    _ = Io.Dir.cwd().statFile(io, file, .{ .follow_symlinks = false }) catch return false;
    return true;
}

pub fn kindOf(file: []const u8) !Io.File.Kind {
    return (try Io.Dir.cwd().statFile(io, file, .{ .follow_symlinks = false })).kind;
}

pub fn mode(file: []const u8) !u32 {
    const s = try Io.Dir.cwd().statFile(io, file, .{ .follow_symlinks = false });
    return @intCast(@backingInt(s.permissions) & 0o777);
}

pub fn linkOf(a: Allocator, file: []const u8) ![]const u8 {
    var buf: [std.c.PATH_MAX]u8 = undefined;
    const n = try Io.Dir.cwd().readLink(io, file, &buf);
    return a.dupe(u8, buf[0..n]);
}

pub fn expectHas(list: []const []const u8, want: []const u8) !void {
    for (list) |x| if (std.mem.eql(u8, x, want)) return;
    return error.TestExpectedCall;
}

pub fn expectContains(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) == null) {
        std.debug.print("{s} is not in {s}\n", .{ part, text });
        return error.TestExpectedContains;
    }
}

pub fn expectLacks(text: []const u8, part: []const u8) !void {
    if (std.mem.find(u8, text, part) != null) {
        std.debug.print("{s} is in {s}\n", .{ part, text });
        return error.TestExpectedMissing;
    }
}

pub fn envValue(env: []const util.EnvVar, name: []const u8) ?[]const u8 {
    for (env) |e| if (std.mem.eql(u8, e[0], name)) return e[1];
    return null;
}

pub fn expectEnv(env: []const util.EnvVar, want: []const util.EnvVar) !void {
    try testing.expectEqual(want.len, env.len);
    for (env, want) |x, y| {
        try testing.expectEqualStrings(y[0], x[0]);
        try testing.expectEqualStrings(y[1], x[1]);
    }
}

pub fn until(comptime f: anytype, ctx: anytype, ms: i64) !void {
    const end = util.nowMs() + ms;
    while (!try f(ctx)) {
        try testing.expect(util.nowMs() < end);
        try io.sleep(.fromMilliseconds(20), .awake);
    }
}

fn stringify(a: Allocator, x: anytype) ![]const u8 {
    return json.stringifyAlloc(a, try json.from(a, x));
}

// ---- tests ------------------------------------------------------------------------------------------------------

test "the url is read from what claude auth login writes without its escape sequences" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("https://claude.ai/oauth/authorize?code=true&state=abc", (try accounts.urlIn(a, CLAUDE_LOGIN_OUTPUT)).?);
    try testing.expectEqual(null, try accounts.urlIn(a, "Opening browser to sign in…\r\n"));
    try testing.expectEqual(null, try accounts.urlIn(a, "visit: https://\r\n"));
    try testing.expectEqualStrings("bold x\n", try accounts.withoutEscapes(a, "\x1b[1mbold\x1b[0m \x1b]0;title\x1b\\x\r\n"));
}

test "what the clis say of an account keeps only its login email address and plan" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const claude = try accounts.claudeStateOf(a, "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"a@example.com\",\"orgName\":\"x\",\"subscriptionType\":\"max\"}");
    try testing.expect(claude.eql(.{ .status = .available, .email = "a@example.com", .plan = "max" }));
    try testing.expectEqual(.loginRequired, (try accounts.claudeStateOf(a, "{\"loggedIn\":false,\"email\":\"a@example.com\"}")).status);
    try testing.expectEqual(.unknown, (try accounts.claudeStateOf(a, "oops")).status);
    // What the Gasho server would not take is left out.
    const odd = try accounts.claudeStateOf(a, "{\"loggedIn\":true,\"email\":\"not an address\",\"subscriptionType\":\"Max Plan\"}");
    try testing.expect(odd.email == null and odd.plan == null);

    const codex = struct {
        fn of(al: Allocator, text: []const u8) !accounts.AccountState {
            return accounts.codexStateOf(try json.parse(al, text));
        }
    }.of;
    try testing.expect((try codex(a, "{\"account\":{\"type\":\"chatgpt\",\"email\":\"c@example.com\",\"planType\":\"plus\",\"workspaceName\":null}}")).eql(.{ .status = .available, .email = "c@example.com", .plan = "plus" }));
    try testing.expect((try codex(a, "{\"account\":{\"type\":\"apiKey\"}}")).eql(.{ .status = .available }));
    try testing.expectEqual(.loginRequired, (try codex(a, "{\"account\":null,\"requiresOpenaiAuth\":true}")).status);
    try testing.expectEqual(.unknown, (try codex(a, "{}")).status);
    try testing.expectEqualStrings("team_2", accounts.planOf("team_2").?);
    try testing.expectEqual(null, accounts.planOf("2x"));
    try testing.expectEqual(null, accounts.planOf(&@as([33]u8, @splat('a'))));
}

test "a file read keeps only ids of folders each once and a default among them" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const saved = try accounts.parseSaved(a, "{\"claude\":{\"default\":\"../etc\",\"accounts\":[\"" ++ ID ++ "\",\"" ++ ID ++ "\",\"../etc\",\"home\"]},\"codex\":{\"default\":\"" ++ ID ++ "\",\"accounts\":[]}}");
    const s = try saved.cleaned(a);
    try testing.expectEqual(1, s.claude.accounts.len);
    try testing.expectEqualStrings(ID, s.claude.accounts[0]);
    try testing.expectEqualStrings(HOME, s.claude.default);
    try testing.expectEqualStrings(HOME, s.codex.default);
    try testing.expectEqualStrings(try json.stringifyAlloc(a, try accounts.savedJson(a, .{})), try json.stringifyAlloc(a, try accounts.savedJson(a, try accounts.parseSaved(a, "{}"))));
}

test "an accounts folder links to every entry of home but its own login" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "gasho-link-");
    defer tmp.deinit();
    const home = try tmp.join(a, "home");
    const acc = try tmp.join(a, "acc");
    const at = struct {
        fn f(al: Allocator, d: []const u8, n: []const u8) ![]const u8 {
            return std.fs.path.join(al, &.{ d, n });
        }
    }.f;
    try fs.makeDirs(io, try at(a, home, "projects"), 0o700);
    try fs.write(io, try at(a, home, "settings.json"), "{}", .{});
    try fs.write(io, try at(a, home, ".credentials.json"), "home's", .{});
    try fs.makeDirs(io, acc, 0o700);
    try fs.write(io, try at(a, acc, ".credentials.json"), "its own", .{});
    // Written by the CLI while logging in: it would hide home's.
    try fs.makeDirs(io, try at(a, acc, "projects/x"), 0o700);
    try fs.write(io, try at(a, acc, ".claude.json"), "{}", .{});

    try accounts.keepOnly(a, io, acc, &accounts.CLAUDE_OWN);
    try accounts.linkShared(a, io, home, acc, &accounts.CLAUDE_OWN);
    try testing.expectEqualStrings(try at(a, home, "projects"), try linkOf(a, try at(a, acc, "projects")));
    try testing.expectEqualStrings(try at(a, home, "settings.json"), try linkOf(a, try at(a, acc, "settings.json")));
    try testing.expectEqualStrings("its own", try fs.readFile(a, io, try at(a, acc, ".credentials.json")));
    try testing.expectEqual(.file, try kindOf(try at(a, acc, ".claude.json")));

    // An entry home gains is linked the next time; one it loses is unlinked.
    try fs.makeDirs(io, try at(a, home, "skills"), 0o700);
    try Io.Dir.cwd().deleteFile(io, try at(a, home, "settings.json"));
    try accounts.linkShared(a, io, home, acc, &accounts.CLAUDE_OWN);
    try testing.expectEqualStrings(try at(a, home, "skills"), try linkOf(a, try at(a, acc, "skills")));
    try testing.expect(!there(try at(a, acc, "settings.json")));
    // home's own files are untouched.
    try testing.expectEqualStrings("home's", try fs.readFile(a, io, try at(a, home, ".credentials.json")));
}

test "home is the login there was before and starts without a folder of its own" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try testing.expectEqualStrings(HOME, try t.default(.claude));
    // Claude Code's "home" is given no CLAUDE_CONFIG_DIR; Codex's keeps the CODEX_HOME gasho-daemon had.
    try testing.expectEqual(0, (try t.x.prepare(a, .claude, HOME)).len);
    try expectEnv(try t.x.prepare(a, .codex, HOME), &.{.{ "CODEX_HOME", try t.path("codex-home") }});
    try testing.expect(try t.x.refresh(.claude));
    try testing.expect(try t.x.refresh(.codex));
    const claude = try t.listed(.claude);
    try testing.expectEqual(1, claude.accounts.len);
    const home = claude.accounts[0];
    try testing.expect(home.api == null and home.cvp.? == false and home.default and home.model_catalog == null);
    try testing.expectEqualStrings("home@example.com", home.email.?);
    try testing.expectEqualStrings(HOME, home.id);
    try testing.expectEqualStrings("max", home.plan.?);
    try testing.expectEqual(.available, home.status);
    try testing.expectEqual(null, claude.login);
    try testing.expectEqualStrings("codex@example.com", (try t.listed(.codex)).accounts[0].email.?);
    // Nothing changed: a refresh says so.
    try testing.expect(!try t.x.refresh(.claude));
}

// 4rtofl/Gasho.Epic#1122
test "a claude accounts plan is the name its claude json shows and pro is pro whatever it shows" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    // An account added from Gasho, logged in, whose .claude.json shows Ultra: `claude auth status` says "max" of it.
    const dir = try t.path("state/accounts/claude/" ++ ID);
    try fs.makeDirs(io, dir, 0o700);
    try t.writeAt(try t.join(&.{ dir, ".credentials.json" }), "{\"email\":\"ultra@example.com\"}");
    const shows = struct {
        fn f(s: *Setup, file: []const u8, name: []const u8) !void {
            try s.writeAt(file, try std.fmt.allocPrint(s.a(), "{{\"oauthAccount\":{{\"planDisplayName\":\"{s}\"}}}}", .{name}));
        }
    }.f;
    try shows(&t, try t.join(&.{ dir, ".claude.json" }), "Ultra");
    try t.write("state/accounts.json", "{\"claude\":{\"default\":\"home\",\"accounts\":[\"" ++ ID ++ "\"]}}");
    const x = try t.reload();
    const plan = struct {
        fn f(s: *Setup, acc: *Accounts, id: []const u8) !?[]const u8 {
            _ = try acc.refresh(.claude);
            const listed = (try acc.machine(s.a(), true, false, false)).claude.?.accounts;
            for (listed) |l| if (std.mem.eql(u8, l.id, id)) return l.plan;
            return null;
        }
    }.f;
    _ = a;
    try testing.expectEqualStrings("ultra", (try plan(&t, x, ID)).?);
    // "home" has no .claude.json: its plan is what `claude auth status` says.
    try testing.expectEqualStrings("max", (try plan(&t, x, HOME)).?);
    // A name that is not a plan as the Gasho server takes it leaves that too.
    try shows(&t, try t.path(".claude.json"), "Max 20x");
    try testing.expectEqualStrings("max", (try plan(&t, x, HOME)).?);
    // Pro is "pro" whatever .claude.json shows, and only Pro is: Fable is offered by it.
    try t.writeAt(try t.join(&.{ dir, "plan" }), "pro");
    try testing.expectEqualStrings("pro", (try plan(&t, x, ID)).?);
    try shows(&t, try t.path(".claude.json"), "Pro");
    try testing.expectEqualStrings("max", (try plan(&t, x, HOME)).?);
}

test "a claude login relays the url and the code saves the account and switching changes only new sessions" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const login = try t.start(.claude);
    try testing.expectEqualStrings("https://claude.ai/oauth/authorize?code=true&state=abc", login.url);
    try testing.expect(login.needs_code);
    try testing.expectEqual(null, login.user_code);
    try testing.expectEqualStrings(try stringify(a, login), try stringify(a, (try t.listed(.claude)).login.?));
    try testing.expectEqual(1, (try t.listed(.claude)).accounts.len);

    // A code it does not take: it asks again, and the login goes on.
    try expectContains(try t.codeFails(login.login_id, "wrong"), "コードが通りませんでした");
    try testing.expect((try t.listed(.claude)).login.?.@"error" != null);

    _ = try t.code(login.login_id, "good1");
    const listed = try t.listed(.claude);
    try testing.expectEqual(null, listed.login);
    try testing.expectEqual(2, listed.accounts.len);
    const added = listed.accounts[1];
    try testing.expect(accounts.isAccountId(added.id));
    try testing.expectEqualStrings("good1@example.com", added.email.?);
    try testing.expectEqual(.available, added.status);
    try testing.expect(!added.default);

    // Its folder holds its own login, and links to the rest of home's.
    const dir = try t.join(&.{ try t.path("state/accounts/claude"), added.id });
    try testing.expectEqual(.file, try kindOf(try t.join(&.{ dir, ".credentials.json" })));
    try testing.expectEqualStrings(try t.path("claude-home/projects"), try linkOf(a, try t.join(&.{ dir, "projects" })));
    try testing.expect(!there(try t.join(&.{ dir, "backups" })));
    // Its folder, those above it and the state folder are the owner's alone; accounts.json is read and written by them.
    for ([_][]const u8{ dir, try t.path("state/accounts/claude"), try t.path("state/accounts"), try t.path("state") }) |d| {
        // The state folder was made wider by the test, and narrowed at the start.
        try testing.expectEqual(0o700, try mode(d));
    }
    // home's login is as it was.
    try testing.expectEqualStrings("{\"email\":\"home@example.com\",\"accessToken\":\"" ++ SECRET ++ "\"}", try t.read("claude-home/.credentials.json"));
    // Logging in and reading its state name the same CLAUDE_CONFIG_DIR, written the same way.
    const calls = try t.calls("claude");
    try expectHas(calls, try std.fmt.allocPrint(a, "auth login|{s}", .{dir}));
    try expectHas(calls, try std.fmt.allocPrint(a, "auth status|{s}", .{dir}));

    try testing.expect(try t.x.setDefault(a, .claude, added.id, &t.why));
    try testing.expectEqual(0o600, try mode(try t.path("state/accounts.json")));
    try testing.expect(!try t.x.setDefault(a, .claude, added.id, &t.why));
    try expectEnv(try t.x.prepare(a, .claude, added.id), &.{.{ "CLAUDE_CONFIG_DIR", dir }});
    // Kept for the next start of gasho-daemon.
    const again = try t.reload();
    try testing.expectEqualStrings(added.id, try again.defaultId(a, .claude));
    try testing.expect(there(dir));

    try testing.expectError(error.Failed, t.x.setDefault(a, .claude, "nope", &t.why));
}

test "logging out forgets an added account with its folder and home stays logged out" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const login = try t.start(.claude);
    _ = try t.code(login.login_id, "good2");
    const id = try t.last(.claude);
    _ = try t.x.setDefault(a, .claude, id, &t.why);

    // The default logged out: home becomes the default.
    try testing.expect(try t.x.logout(a, .claude, id, &t.why));
    try testing.expectEqualStrings(HOME, try t.default(.claude));
    try testing.expectEqual(1, (try t.listed(.claude)).accounts.len);
    const dir = try t.join(&.{ try t.path("state/accounts/claude"), id });
    try testing.expect(!there(dir));
    try testing.expectEqualStrings(HOME, try (try t.reload()).defaultId(a, .claude));
    // Its links went with it, not what they point to.
    try testing.expectEqual(.directory, try kindOf(try t.path("claude-home/projects")));
    // It was logged out with the CLAUDE_CONFIG_DIR it logged in with.
    try expectHas(try t.calls("claude"), try std.fmt.allocPrint(a, "auth logout|{s}", .{dir}));

    try testing.expect(!try t.x.logout(a, .claude, HOME, &t.why));
    // home is never given a CLAUDE_CONFIG_DIR, also to log out.
    const calls = try t.calls("claude");
    try testing.expectEqualStrings("auth logout|none", calls[calls.len - 1]);
    const home = (try t.listed(.claude)).accounts[0];
    try testing.expectEqualStrings(HOME, home.id);
    try testing.expectEqual(.loginRequired, home.status);
    try testing.expect(!try t.exists("claude-home/.credentials.json"));
    try testing.expectError(error.Failed, t.x.logout(a, .claude, "nope", &t.why));
}

fn emptyDir(a: Allocator, dir: []const u8) !usize {
    var d = try Io.Dir.cwd().openDir(io, dir, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    var n: usize = 0;
    while (try it.next(io)) |e| {
        _ = try a.dupe(u8, e.name);
        n += 1;
    }
    return n;
}

test "a claude login that fails or is given up saves nothing" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    var login = try t.start(.claude);
    try expectContains(try t.codeFails(login.login_id, "fail"), "もう一度ログインを始めて");
    // It stays listed with why, and takes no more codes.
    try testing.expect((try t.listed(.claude)).login.?.@"error" != null);
    _ = try t.codeFails(login.login_id, "good");
    try t.x.loginCancel(a, login.login_id, &t.why);
    try testing.expectEqual(null, (try t.listed(.claude)).login);

    login = try t.start(.claude);
    // Another login gives the one under way up.
    const next = try t.start(.claude);
    try testing.expect(!std.mem.eql(u8, login.login_id, next.login_id));
    _ = try t.codeFails(login.login_id, "good");
    try t.x.loginCancel(a, next.login_id, &t.why);
    try testing.expectError(error.Failed, t.x.loginCancel(a, next.login_id, &t.why));
    try testing.expectEqual(1, (try t.listed(.claude)).accounts.len);
    try testing.expectEqual(0, try emptyDir(a, try t.path("state/accounts/claude")));
}

fn codexSaved(t: *Setup) !bool {
    const l = try t.listed(.codex);
    return l.accounts.len == 2 and l.login == null;
}

test "a codex login gives the device code and saves the account once codex says it is done" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const login = try t.start(.codex);
    try testing.expectEqualStrings("https://auth.openai.com/codex/device", login.url);
    try testing.expectEqualStrings("ABCD-1234", login.user_code.?);
    try testing.expect(!login.needs_code);
    _ = try t.codeFails(login.login_id, "x");
    // The end of another login is not this one's.
    try io.sleep(.fromMilliseconds(200), .awake);
    try testing.expect((try t.listed(.codex)).login != null);

    try t.write("bin/approve", "");
    try until(codexSaved, &t, 10_000);
    const added = (try t.listed(.codex)).accounts[1];
    try testing.expectEqualStrings("codex@example.com", added.email.?);
    try testing.expectEqualStrings("plus", added.plan.?);
    const dir = try t.join(&.{ try t.path("state/accounts/codex"), added.id });
    try testing.expectEqual(.file, try kindOf(try t.join(&.{ dir, "auth.json" })));
    // What the app-server wrote besides the login is home's again.
    try testing.expect(!there(try t.join(&.{ dir, "state_5.sqlite" })));
    try testing.expectEqualStrings(try t.path("codex-home/config.toml"), try linkOf(a, try t.join(&.{ dir, "config.toml" })));

    _ = try t.x.setDefault(a, .codex, added.id, &t.why);
    try expectEnv(try t.x.defaultEnv(a, .codex), &.{.{ "CODEX_HOME", dir }});
    try testing.expect(try t.x.logout(a, .codex, added.id, &t.why));
    try testing.expect(!there(dir));
    try testing.expect(try t.exists("codex-home/auth.json"));
}

test "a codex login given up saves nothing" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const login = try t.start(.codex);
    try t.x.loginCancel(t.a(), login.login_id, &t.why);
    try testing.expectEqual(null, (try t.listed(.codex)).login);
    try t.write("bin/approve", "");
    try io.sleep(.fromMilliseconds(500), .awake);
    try testing.expectEqual(1, (try t.listed(.codex)).accounts.len);
    try testing.expect(t.changes.load(.seq_cst) >= 2);
}

test "the folders of logins gasho daemon stopped during are taken away at its start" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const stray = try t.path("state/accounts/claude/" ++ ID);
    try fs.makeDirs(io, stray, 0o700);
    const other = try t.path("state/accounts/claude/keep-me");
    try fs.makeDirs(io, other, 0o700);
    _ = try t.reload();
    try testing.expect(!there(stray));
    try testing.expect(there(other));
}

test "what is told of the accounts never holds what their login files hold" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    var told: std.ArrayList([]const u8) = .empty;
    var login = try t.start(.claude);
    try told.append(a, try stringify(a, login));
    try told.append(a, try t.codeFails(login.login_id, "wrong"));
    _ = try t.code(login.login_id, "good3");
    login = try t.start(.codex);
    try told.append(a, try stringify(a, login));
    try t.write("bin/approve", "");
    try until(codexSaved, &t, 10_000);
    _ = try t.x.refresh(.claude);
    _ = try t.x.refresh(.codex);
    const machine = try t.x.machine(a, true, true, true);
    try told.append(a, try stringify(a, machine));
    const claude = machine.claude.?.accounts[1];
    const codex = machine.codex.?.accounts[1];
    t.why = .{};
    try testing.expectError(error.Failed, t.x.setDefault(a, .claude, "nope", &t.why));
    try told.append(a, t.why.text);
    try told.append(a, try t.read("state/accounts.json"));

    // The files hold it; what is told has their email addresses, not it.
    try expectContains(try t.readAt(try t.join(&.{ try t.path("state/accounts/claude"), claude.id, ".credentials.json" })), SECRET);
    try expectContains(try t.readAt(try t.join(&.{ try t.path("state/accounts/codex"), codex.id, "auth.json" })), SECRET);
    try expectContains(told.items[3], "good3@example.com");
    try expectContains(told.items[3], "codex@example.com");
    for (told.items) |said| {
        try expectLacks(said, SECRET);
        try expectLacks(said, "accessToken");
    }
}

test "what a logins cli said is logged without the code typed into it nor the urls query" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("Paste code here if prompted > …", try accounts.said(a, CLAUDE_LOGIN_OUTPUT ++ "s3cret-c0de#st4te\r\n", "s3cret-c0de#st4te"));
    // A short code, which does not look like one, all the same.
    try testing.expectEqualStrings("…", try accounts.said(a, "Paste code > abc\r\nabc", "abc"));
    try testing.expectEqualStrings("Paste code here if prompted >", try accounts.said(a, CLAUDE_LOGIN_OUTPUT, null));
    try testing.expectEqualStrings("visit https://claude.ai/oauth/authorize?…", try accounts.said(a, "visit https://claude.ai/oauth/authorize?code=true&state=abc\r\n", null));
}

test "the usage limits of a codex account are read with its own codex home" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const id = "00000000-0000-4000-8000-000000000001";
    try t.write("state/accounts.json", "{\"codex\":{\"default\":\"home\",\"accounts\":[\"" ++ id ++ "\"]}}");
    const other = try t.path("state/accounts/codex/" ++ id);
    try fs.makeDirs(io, other, 0o700);
    const x = try t.reload();
    try t.write("codex-home/used", "12");
    try t.writeAt(try t.join(&.{ other, "used" }), "34");

    const used = struct {
        fn f(s: *Setup, acc: *Accounts, of: []const u8) !json.Value {
            const r = try acc.readCodexLimits(s.a(), of, &s.why);
            return r.get("rateLimits").?.get("primary") orelse .null;
        }
    }.f;
    try testing.expectEqual(12, json.Value.asU64((try used(&t, x, HOME)).get("usedPercent")).?);
    try testing.expectEqual(34, json.Value.asU64((try used(&t, x, id)).get("usedPercent")).?);
    try Io.Dir.cwd().deleteFile(io, try t.join(&.{ other, "used" }));
    try testing.expect((try used(&t, x, id)) == .null);
    _ = a;
    try testing.expect(x.has(.codex, id));
    try testing.expect(!x.has(.claude, id));
}

fn apiConn(a: Allocator, tokens: ?u64) !ApiConn {
    var why: Why = .{};
    return ApiConn.checked(a, "Local Qwen", API_URL, "qwen3-coder", tokens, &why);
}

fn addApi(t: *Setup, tokens: ?u64) ![]const u8 {
    return t.x.addApi(t.a(), try apiConn(t.a(), tokens), API_KEY, &t.why);
}

/// What the person answered Claude Code at its first start with "home" (Claude Code 2.1.355).
const FIRST_START_ANSWERS =
    \\{"hasCompletedOnboarding":true,"lastOnboardingVersion":"2.1.330","hasCompletedClaudeInChromeOnboarding":true,"claudeInChromeDefaultEnabled":false,"hasSeenAutoModeEntryWarning":true,"hasSeenAutoModeOutsideReadPrompt":true,"hasSeenTasksHint":true,"lastReleaseNotesSeen":"2.1.355","lastClawdEntranceVersion":"2.1.355","autoUpdates":false,"autoUpdatesProtectedForNative":true,"installMethod":"native","officialMarketplaceAutoInstallAttempted":true,"officialMarketplaceAutoInstalled":true,"opusProMigrationComplete":true,"hasUsedRemoteControl":true}
;

/// `x` with the entries of `y`, which win.
fn with(a: Allocator, x: []const u8, y: []const u8) !json.Value {
    var all = try json.parse(a, x);
    const more = try json.parse(a, y);
    for (more.object.keys(), more.object.values()) |k, v| try json.put(a, &all, k, v);
    return all;
}

/// Equal whatever the order of the keys.
fn expectSameJson(a: Allocator, want: json.Value, got: json.Value) !void {
    try testing.expectEqual(want.object.count(), got.object.count());
    for (want.object.keys(), want.object.values()) |k, v| {
        try testing.expectEqualStrings(try json.stringifyAlloc(a, v), try json.stringifyAlloc(a, got.object.get(k).?));
    }
}

/// Writes the .claude.json of "home": `answers`, and what is home's account's alone. Gives its text.
fn writeHomeClaudeJson(t: *Setup, answers: []const u8) ![]const u8 {
    const all = try with(t.a(), answers, "{\"oauthAccount\":{\"emailAddress\":\"home@example.com\"},\"userID\":\"home's\",\"machineID\":\"home's\",\"projects\":{\"/home/me/x\":{\"hasTrustDialogAccepted\":true}},\"cachedGrowthBookFeatures\":{\"x\":true},\"numStartups\":12}");
    const text = try json.stringifyAlloc(t.a(), all);
    try t.write(".claude.json", text);
    return text;
}

/// An account of Claude Code saved before, whose .claude.json is `own`: the accounts read at the start, and the file.
fn accountSavedBefore(t: *Setup, own: []const u8) !struct { x: *Accounts, file: []const u8 } {
    const dir = try t.path("state/accounts/claude/" ++ ID);
    try fs.makeDirs(io, dir, 0o700);
    const file = try t.join(&.{ dir, ".claude.json" });
    try t.writeAt(file, own);
    try fs.setMode(io, file, 0o600);
    try t.write("state/accounts.json", "{\"claude\":{\"default\":\"" ++ ID ++ "\",\"accounts\":[\"" ++ ID ++ "\"]}}");
    return .{ .x = try t.reload(), .file = file };
}

// 4rtofl/Gasho.Epic#1325: without them, its sessions stop at the screens of Claude Code's first start.
test "an account logged in gets homes answers to the first start and keeps what its login wrote" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const home = try writeHomeClaudeJson(&t, FIRST_START_ANSWERS);
    const login = try t.start(.claude);
    _ = try t.code(login.login_id, "good3");
    const file = try t.x.claudeJson(a, try t.last(.claude));
    // What the login wrote (the fake) wins, also over an answer; nothing else of home's is there.
    const own = "{\"oauthAccount\":{\"emailAddress\":\"good3@example.com\"},\"userID\":\"its own\",\"hasSeenTasksHint\":false}";
    try expectSameJson(a, try with(a, FIRST_START_ANSWERS, own), try t.jsonOf(file));
    try testing.expectEqual(0o600, try mode(file));
    try testing.expectEqualStrings(home, try t.read(".claude.json"));
}

// 4rtofl/Gasho.Epic#1325
test "an api connection gets homes answers to the first start" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const home = try writeHomeClaudeJson(&t, FIRST_START_ANSWERS);
    const file = try t.x.claudeJson(a, try addApi(&t, null));
    try expectSameJson(a, try json.parse(a, FIRST_START_ANSWERS), try t.jsonOf(file));
    try testing.expectEqual(0o600, try mode(file));
    try testing.expectEqualStrings(home, try t.read(".claude.json"));
}

// 4rtofl/Gasho.Epic#1325
test "an account saved before gets homes answers before a session starts and keeps its own values" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const home = try writeHomeClaudeJson(&t, FIRST_START_ANSWERS);
    const own = "{\"oauthAccount\":{\"emailAddress\":\"its@example.com\"},\"userID\":\"its own\",\"projects\":{\"/home/me/y\":{\"hasTrustDialogAccepted\":true}},\"cachedGrowthBookFeatures\":{},\"claudeInChromeDefaultEnabled\":true,\"lastReleaseNotesSeen\":\"2.1.340\"}";
    const s = try accountSavedBefore(&t, own);

    // A start with "home" changes neither.
    _ = try s.x.prepare(a, .claude, HOME);
    try expectSameJson(a, try json.parse(a, own), try t.jsonOf(s.file));
    try testing.expectEqualStrings(home, try t.read(".claude.json"));

    _ = try s.x.prepare(a, .claude, ID);
    try expectSameJson(a, try with(a, FIRST_START_ANSWERS, own), try t.jsonOf(s.file));
    try testing.expectEqual(0o600, try mode(s.file));
    try testing.expectEqualStrings(home, try t.read(".claude.json"));
    // Nothing is left beside it.
    var d = try Io.Dir.cwd().openDir(io, std.fs.path.dirname(s.file).?, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    var left: usize = 0;
    while (try it.next(io)) |e| if (std.mem.startsWith(u8, e.name, ".claude.json")) {
        left += 1;
    };
    try testing.expectEqual(1, left);

    // With every answer there, the file is not written again: Claude Code may be running with it.
    const before = (try Io.Dir.cwd().statFile(io, s.file, .{})).inode;
    _ = try s.x.prepare(a, .claude, ID);
    try testing.expectEqual(before, (try Io.Dir.cwd().statFile(io, s.file, .{})).inode);
}

// 4rtofl/Gasho.Epic#1325
test "an answer home does not have is not added and a claude json that cannot be read stops no start" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const own = "{\"userID\":\"its own\"}";
    const s = try accountSavedBefore(&t, own);
    const env = [_]util.EnvVar{.{ "CLAUDE_CONFIG_DIR", std.fs.path.dirname(s.file).? }};
    // home's is not there, is not JSON, is not an object, cannot be read as a file.
    try expectEnv(try s.x.prepare(a, .claude, ID), &env);
    for ([_][]const u8{ "", "{\"hasCompletedOnboarding\":", "[true]" }) |text| {
        try t.write(".claude.json", text);
        try expectEnv(try s.x.prepare(a, .claude, ID), &env);
    }
    try Io.Dir.cwd().deleteFile(io, try t.path(".claude.json"));
    try fs.makeDirs(io, try t.path(".claude.json"), 0o700);
    try expectEnv(try s.x.prepare(a, .claude, ID), &env);
    try testing.expectEqualStrings(own, try t.readAt(s.file));
    try Io.Dir.cwd().deleteDir(io, try t.path(".claude.json"));

    // Only the answers it has are added.
    const done = "{\"hasCompletedOnboarding\":true}";
    _ = try writeHomeClaudeJson(&t, done);
    try expectEnv(try s.x.prepare(a, .claude, ID), &env);
    try expectSameJson(a, try with(a, done, own), try t.jsonOf(s.file));

    // The account's own, when it cannot be read, is left as it is; when it is not there, it is made.
    try t.writeAt(s.file, "{ broken");
    try expectEnv(try s.x.prepare(a, .claude, ID), &env);
    try testing.expectEqualStrings("{ broken", try t.readAt(s.file));
    try Io.Dir.cwd().deleteFile(io, s.file);
    try expectEnv(try s.x.prepare(a, .claude, ID), &env);
    try expectSameJson(a, try json.parse(a, done), try t.jsonOf(s.file));
    try testing.expectEqual(0o600, try mode(s.file));
}

/// Every file under `dir` (without following links) that holds `text`.
fn filesHolding(a: Allocator, dir: []const u8, text: []const u8) ![]const []const u8 {
    var found: std.ArrayList([]const u8) = .empty;
    var folders: std.ArrayList([]const u8) = .empty;
    try folders.append(a, dir);
    while (folders.pop()) |d| {
        var handle = Io.Dir.cwd().openDir(io, d, .{ .iterate = true }) catch continue;
        defer handle.close(io);
        var it = handle.iterate();
        while (try it.next(io)) |e| {
            const path = try std.fs.path.join(a, &.{ d, e.name });
            if (e.kind == .directory) try folders.append(a, path) else if (e.kind == .file) {
                const content = fs.readFile(a, io, path) catch continue;
                if (std.mem.find(u8, content, text) != null) try found.append(a, path);
            }
        }
    }
    return found.items;
}

test "an api connection is saved with its key readable by its owner only and runs with its url key and model" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    // Home's login, which the API connection's folder must never take.
    try t.write("claude-home/.credentials.json", "{\"accessToken\":\"" ++ SECRET ++ "\"}");
    const id = try addApi(&t, 32768);
    try testing.expect(accounts.isAccountId(id));
    try testing.expect(t.x.isApi(id));
    const dir = try t.join(&.{ try t.path("state/accounts/claude"), id });
    const key = try t.join(&.{ try t.path("state/accounts/api-keys"), id });

    // Its folder has a .claude.json of its own, past Claude Code's first start, and links to the rest of home's.
    try testing.expectEqual(0o700, try mode(dir));
    try testing.expect(!there(try t.join(&.{ dir, ".credentials.json" })));
    try expectSameJson(a, try json.parse(a, "{\"hasCompletedOnboarding\":true}"), try t.jsonOf(try t.join(&.{ dir, ".claude.json" })));
    try testing.expectEqualStrings(try t.path("claude-home/projects"), try linkOf(a, try t.join(&.{ dir, "projects" })));
    // Its key is in one file, which only its owner can read; accounts.json has its URL, not its key.
    try testing.expectEqual(0o600, try mode(key));
    try testing.expectEqual(0o700, try mode(try t.path("state/accounts/api-keys")));
    const holding = try filesHolding(a, try t.path("state"), API_KEY);
    try testing.expectEqual(1, holding.len);
    try testing.expectEqualStrings(key, holding[0]);
    try testing.expectEqual(0, (try accounts.tooWide(a, io, try t.path("state"))).len);

    // Its sessions run with its folder, URL, key and model for every model Claude Code picks by itself.
    const env = try t.x.prepare(a, .claude, id);
    const model: ?[]const u8 = "qwen3-coder";
    const want = [_]struct { []const u8, ?[]const u8 }{
        .{ "CLAUDE_CONFIG_DIR", dir },
        .{ "ANTHROPIC_BASE_URL", API_URL },
        .{ "ANTHROPIC_AUTH_TOKEN", API_KEY },
        .{ "ANTHROPIC_MODEL", model },
        .{ "ANTHROPIC_DEFAULT_OPUS_MODEL", model },
        .{ "ANTHROPIC_DEFAULT_SONNET_MODEL", model },
        .{ "ANTHROPIC_DEFAULT_HAIKU_MODEL", model },
        .{ "ANTHROPIC_DEFAULT_FABLE_MODEL", model },
        .{ "CLAUDE_CODE_MAX_CONTEXT_TOKENS", "32768" },
        .{ "CLAUDE_CODE_AUTO_COMPACT_WINDOW", "32768" },
        .{ "ANTHROPIC_API_KEY", null },
    };
    for (want) |w| {
        if (w[1]) |v| try testing.expectEqualStrings(v, envValue(env, w[0]).?) else try testing.expectEqual(null, envValue(env, w[0]));
    }
    // Without a context window, nothing says one.
    const other = try addApi(&t, null);
    for (try t.x.env(a, .claude, other)) |e| try testing.expect(!std.mem.startsWith(u8, e[0], "CLAUDE_CODE_"));
    // The other accounts get nothing of it.
    try testing.expectEqual(0, (try t.x.env(a, .claude, HOME)).len);

    // Told to the Gasho server by its name and model, never with its URL nor key; its login is not read with the CLI.
    try testing.expect(try t.x.refresh(.claude));
    for (try t.calls("claude")) |c| try expectLacks(c, id);
    const told = try stringify(a, try t.x.machine(a, true, true, true));
    try expectContains(told, id);
    try expectContains(told, "Local Qwen");
    try expectContains(told, "qwen3-coder");
    try expectLacks(told, API_KEY);
    try expectLacks(told, "api.example.com");
    var shown: ?p.AgentAccount = null;
    for ((try t.listed(.claude)).accounts) |x| if (std.mem.eql(u8, x.id, id)) {
        shown = x;
    };
    try testing.expect(shown.?.status == .available and !shown.?.default and shown.?.email == null and shown.?.plan == null);

    // Never the default, never logged out (only `gasho-daemon account remove` forgets it).
    t.why = .{};
    try testing.expectError(error.Failed, t.x.setDefault(a, .claude, id, &t.why));
    try expectContains(t.why.text, "既定");
    try testing.expectEqualStrings(HOME, try t.default(.claude));
    t.why = .{};
    try testing.expectError(error.Failed, t.x.logout(a, .claude, id, &t.why));
    try expectContains(t.why.text, "account remove");
    try testing.expect(t.x.isApi(id));

    // Kept across a restart.
    try t.x.noteConversations(&.{.{ .session_id = "a conversation", .account = id }});
    try testing.expectEqual(0o600, try mode(try t.path("state/accounts/api-conversations.json")));
    const again = try t.reload();
    try testing.expectEqualStrings(id, (try again.apiOfConversation(a, "a conversation")).?);
    try testing.expectEqualStrings(try stringify(a, (try apiConn(a, 32768)).name), try stringify(a, (try again.apiOf(a, id)).?.name));
    try testing.expectEqual(32768, (try again.apiOf(a, id)).?.context_tokens.?);
    try expectEnv(try again.env(a, .claude, id), try t.x.env(a, .claude, id));
}

test "an account shares its conversations also where claude code never ran with home" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try Io.Dir.cwd().deleteDir(io, try t.path("claude-home/projects"));
    const id = try addApi(&t, null);
    _ = try t.x.prepare(a, .claude, id);
    const dir = try t.join(&.{ try t.path("state/accounts/claude"), id });
    for ([_][]const u8{ "projects", "sessions" }) |name| {
        const home = try t.join(&.{ try t.path("claude-home"), name });
        try testing.expectEqual(0o700, try mode(home));
        try testing.expectEqualStrings(home, try linkOf(a, try t.join(&.{ dir, name })));
    }
}

test "removing an api connection leaves neither its folder nor its key" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const id = try addApi(&t, null);
    const before = t.changes.load(.seq_cst);
    try t.x.removeApi(a, id, &t.why);
    try testing.expect(t.changes.load(.seq_cst) > before);
    try testing.expect(!t.x.has(.claude, id));
    try testing.expect(!there(try t.join(&.{ try t.path("state/accounts/claude"), id })));
    try testing.expectEqual(0, (try filesHolding(a, try t.path("state"), API_KEY)).len);
    try testing.expectError(error.Failed, t.x.removeApi(a, id, &t.why));
    try testing.expectError(error.Failed, t.x.removeApi(a, HOME, &t.why));

    // A key whose connection is not saved (gasho-daemon stopped while saving it) is taken away at the start.
    const stray = try t.path("state/accounts/api-keys/" ++ ID);
    try t.writeAt(stray, API_KEY);
    _ = try t.reload();
    try testing.expect(!there(stray));
}

test "a key file others can read is narrowed at the start" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const id = try addApi(&t, null);
    const key = try t.join(&.{ try t.path("state/accounts/api-keys"), id });
    try fs.setMode(io, key, 0o644);
    try testing.expectEqualStrings(key, (try accounts.tooWide(a, io, try t.path("state")))[0].path);
    _ = try t.reload();
    try testing.expectEqual(0o600, try mode(key));
}

test "a file read keeps only api connections that are listed valid and not the default" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const gone = "1f8fad5b-d9cb-469f-a165-70867728950e";
    const bad = "2f8fad5b-d9cb-469f-a165-70867728950e";
    const conn = "{\"name\":\"L\",\"url\":\"" ++ API_URL ++ "\",\"model\":\"m\"}";
    const saved = try accounts.parseSaved(a, "{\"claude\":{\"default\":\"" ++ ID ++ "\",\"accounts\":[\"" ++ ID ++ "\",\"" ++ bad ++ "\"],\"api\":{\"" ++ ID ++ "\":" ++ conn ++ ",\"" ++ gone ++ "\":" ++ conn ++ ",\"" ++ bad ++ "\":{\"name\":\"L\",\"url\":\"ftp://example.com\",\"model\":\"m\"}}},\"codex\":{\"default\":\"home\",\"api\":{\"" ++ ID ++ "\":" ++ conn ++ "}}}");
    const s = try saved.cleaned(a);
    try testing.expectEqual(1, s.claude.api.count());
    try testing.expectEqualStrings(ID, s.claude.api.keys()[0]);
    try testing.expectEqualStrings(HOME, s.claude.default);
    try testing.expectEqual(0, s.codex.api.count());
    // Without API connections, accounts.json is written as before.
    const written = try accounts.savedJson(a, .{});
    try testing.expectEqualStrings("{\"default\":\"home\",\"accounts\":[]}", try json.stringifyAlloc(a, written.get("claude").?));
}

test "an api connections url is https or http to a near address without a user and its texts are short" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    for ([_][]const u8{
        "https://api.example.com",         "https://api.example.com:8443/v1?x=1",
        "http://localhost:8080",           "http://127.0.0.1:11434",
        "http://[::1]:8080/",              "http://10.1.2.3",
        "http://172.16.0.9",               "http://192.168.1.20:8000/anthropic",
        "http://100.101.102.103:8080",     "http://[fd7a:115c:a1e0::1]:8080",
        "http://gpu.tail1234.ts.net:8080",
    }) |ok| try testing.expectEqualStrings(ok, try api.urlOf(a, ok, &why));
    for ([_][]const u8{
        "http://api.example.com",            "http://8.8.8.8",
        "http://100.128.0.1",                "http://172.32.0.1",
        "https://user:pass@api.example.com", "https://user@api.example.com",
        "http://user:pass@localhost:8080",   "ftp://api.example.com",
        "api.example.com",                   "https://",
        "https://api.example.com:port",      "https://api.example.com/a b",
        "https://bad_host!/",
    }) |bad| try testing.expectError(error.Failed, api.urlOf(a, bad, &why));
    // A refusal never shows a password.
    for ([_][]const u8{ "ftp://u:secret-pass@x", "https://u:secret-pass@x y", "https://u:secret-pass@x" }) |bad| {
        why = .{};
        try testing.expectError(error.Failed, api.urlOf(a, bad, &why));
        try expectLacks(why.text, "secret-pass");
    }

    const ok = struct {
        fn f(al: Allocator, name: []const u8, model: []const u8, tokens: ?u64) !bool {
            var w: Why = .{};
            _ = ApiConn.checked(al, name, API_URL, model, tokens, &w) catch |e| switch (e) {
                error.Failed => return false,
                else => return e,
            };
            return true;
        }
    }.f;
    try testing.expect(try ok(a, rep("名", 64), rep("m", 200), 1));
    try testing.expect(!try ok(a, rep("名", 65), "m", null));
    try testing.expect(!try ok(a, "", "m", null));
    try testing.expect(!try ok(a, "L", rep("m", 201), null));
    try testing.expect(!try ok(a, "L\x07", "m", null));
    try testing.expect(!try ok(a, "L", "m", 0));
    try testing.expect(!try ok(a, "L", "m", api.MAX_CONTEXT_TOKENS + 1));

    try testing.expectEqualStrings("sk-abc", try accounts.keyOf(a, "  sk-abc\n", &why));
    try testing.expectError(error.Failed, accounts.keyOf(a, "\n", &why));
    try testing.expectError(error.Failed, accounts.keyOf(a, "sk a", &why));
    try testing.expectError(error.Failed, accounts.keyOf(a, "sk\x1ba", &why));
}

// ---- Antigravity (4rtofl/Gasho.Daemon#231) ----

test "what agy login status says keeps only its login and email address" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(accounts.agyStateOf("Signed in as a@example.com (Google OAuth).\n", 0).eql(.{ .status = .available, .email = "a@example.com" }));
    try testing.expectEqual(.loginRequired, accounts.agyStateOf("", 1).status);
    try testing.expectEqual(.unknown, accounts.agyStateOf("", null).status);
    try testing.expectEqual(null, accounts.agyStateOf("Signed in.\n", 0).email);
    try testing.expectEqualStrings("https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge=abc&state=def", (try accounts.urlIn(a, AGY_LOGIN_OUTPUT)).?);
}

/// Logs a new account of Antigravity in with the code `c`; its id.
pub fn logAgyIn(t: *Setup, c: []const u8) ![]const u8 {
    const login = try t.start(.antigravity);
    try testing.expect(login.needs_code and login.user_code == null);
    try testing.expect(std.mem.startsWith(u8, login.url, "https://accounts.google.com/o/oauth2/auth?"));
    try testing.expectEqual(Agent.antigravity, try t.code(login.login_id, c));
    return t.last(.antigravity);
}

test "an antigravity login saves an account whose home links to everything of home but its login" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    // "home" runs with the HOME gasho-daemon has, without anything of Gasho's.
    try testing.expectEqual(0, (try t.x.prepare(a, .antigravity, HOME)).len);
    const id = try logAgyIn(&t, "good-one");
    const dir = try t.join(&.{ try t.path("state/accounts/antigravity"), id });
    try expectEnv(try t.x.prepare(a, .antigravity, id), &.{ .{ "HOME", dir }, .{ "AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1" } });
    const cli = try t.join(&.{ dir, ".gemini/antigravity-cli" });
    // Its own: the login and cache/; what agy wrote besides them while logging in is gone, linked to home's instead.
    try testing.expectEqual(.file, try kindOf(try t.join(&.{ cli, "antigravity-oauth-token" })));
    try testing.expectEqual(.directory, try kindOf(try t.join(&.{ cli, "cache" })));
    try testing.expect(!there(try t.join(&.{ cli, "log" })));
    try testing.expect(!there(try t.join(&.{ cli, "installation_id" })));
    const home = try t.path("agy-home");
    try testing.expectEqualStrings(try t.join(&.{ home, ".gemini/antigravity-cli/conversations" }), try linkOf(a, try t.join(&.{ cli, "conversations" })));
    try testing.expectEqualStrings(try t.join(&.{ home, ".gemini/config" }), try linkOf(a, try t.join(&.{ dir, ".gemini/config" })));
    try testing.expectEqualStrings(try t.join(&.{ home, ".gitconfig" }), try linkOf(a, try t.join(&.{ dir, ".gitconfig" })));
    // home's login is untouched.
    try expectContains(try t.read("agy-home/.gemini/antigravity-cli/antigravity-oauth-token"), "agy-home@");

    try testing.expect(try t.x.refresh(.antigravity));
    const listed = (try t.listed(.antigravity)).accounts;
    try testing.expectEqual(2, listed.len);
    try testing.expectEqualStrings(HOME, listed[0].id);
    try testing.expectEqualStrings("agy-home@example.com", listed[0].email.?);
    try testing.expect(listed[0].default);
    try testing.expectEqualStrings(id, listed[1].id);
    try testing.expectEqualStrings("good-one@example.com", listed[1].email.?);
    try testing.expect(!listed[1].default);
    // The login was asked in the account's own HOME, with its login kept in the file.
    try expectHas(try t.calls("agy"), try std.fmt.allocPrint(a, "login --no-browser|{s}|1", .{dir}));

    // A second account; the default switches to it, and the new agy start with it.
    const other = try logAgyIn(&t, "good-two");
    try testing.expect(!std.mem.eql(u8, other, id));
    try testing.expect(try t.x.setDefault(a, .antigravity, other, &t.why));
    try testing.expectEqualStrings(other, try t.default(.antigravity));
    try testing.expectEqualStrings(try t.join(&.{ try t.path("state/accounts/antigravity"), other }), (try t.x.defaultEnv(a, .antigravity))[0][1]);
    try expectContains(try t.read("state/accounts.json"), "\"antigravity\"");
    // Nothing told holds a login.
    try expectLacks(try stringify(a, try t.x.machine(a, true, true, true)), SECRET);
}

test "an antigravity code agy does not take ends the login and saves nothing" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const login = try t.start(.antigravity);
    _ = try t.codeFails(login.login_id, "bad-code-4/0AbCdEf");
    // agy does not ask again: the login has ended, and stays listed with why.
    const listed = try t.listed(.antigravity);
    try testing.expectEqual(1, listed.accounts.len);
    try testing.expect(listed.login.?.@"error" != null);
    _ = try t.codeFails(login.login_id, "good");
    try t.x.loginCancel(a, login.login_id, &t.why);
    try testing.expectEqual(0, try emptyDir(a, try t.path("state/accounts/antigravity")));
}

test "logging antigravity out forgets an added account and logs home out of its file" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const id = try logAgyIn(&t, "good-one");
    _ = try t.x.setDefault(a, .antigravity, id, &t.why);
    try testing.expect(try t.x.logout(a, .antigravity, id, &t.why));
    try testing.expect(!there(try t.join(&.{ try t.path("state/accounts/antigravity"), id })));
    try testing.expectEqualStrings(HOME, try t.default(.antigravity));

    // agy fails to log "home" out of a keyring there is not: it is logged out of its file then.
    try testing.expect(!try t.x.logout(a, .antigravity, HOME, &t.why));
    try testing.expect(!try t.exists("agy-home/.gemini/antigravity-cli/antigravity-oauth-token"));
    const home = try t.path("agy-home");
    const calls = try t.calls("agy");
    try expectHas(calls, try std.fmt.allocPrint(a, "logout |{s}|none", .{home}));
    try expectHas(calls, try std.fmt.allocPrint(a, "logout |{s}|1", .{home}));
    try testing.expectEqual(.loginRequired, (try t.listed(.antigravity)).accounts[0].status);
}

// ---- the models and the Cyber Verification Program (4rtofl/Gasho.Epic#1159, #1442) ----

/// The models of an account outside the Cyber Verification Program: no Mythos.
pub const WITHOUT_MYTHOS =
    \\[{"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"}, {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"}]
;
/// A time to read the models at, and an hour.
pub const NOW: i64 = 1_766_000_000_000;
pub const AN_HOUR: i64 = 3_600_000;

fn modelsLine(t: *Setup, models: []const u8) ![]const u8 {
    return std.fmt.allocPrint(t.a(), "{s}\n", .{try model_catalog.reply(t.a(), models)});
}

/// "home" of the fake `claude` is offered `models` from now on (null: it does not answer).
fn homeIsOffered(t: *Setup, models: ?[]const u8) !void {
    const file = try t.path("claude-home/models-claude-home.jsonl");
    if (models) |m| try t.writeAt(file, try modelsLine(t, m)) else Io.Dir.cwd().deleteFile(io, file) catch {};
}

fn homeIsLoggedInAs(t: *Setup, email: []const u8) !void {
    try t.write("claude-home/.credentials.json", try std.fmt.allocPrint(t.a(), "{{\"email\":\"{s}\"}}", .{email}));
}

/// AgentAccount.cvp of Claude Code's account `id`, as told to the Gasho server.
pub fn toldCvp(t: *Setup, x: *Accounts, id: []const u8) !?bool {
    for ((try x.machine(t.a(), true, true, true)).claude.?.accounts) |acc| {
        if (std.mem.eql(u8, acc.id, id)) return acc.cvp;
    }
    return error.TestExpectedAccount;
}

/// `claude.cvp` of accounts.json, as JSON.
pub fn savedCvp(t: *Setup) ![]const u8 {
    const v = try t.jsonOf(try t.path("state/accounts.json"));
    return json.stringifyAlloc(t.a(), v.get("claude").?.get("cvp") orelse .null);
}

/// Reads the logins, then the models, at `now`; tells whether what is told of the models or the program changed.
pub fn readModels(x: *Accounts, now: i64) !bool {
    _ = try x.refresh(.claude);
    return x.refreshCatalogs(now);
}

fn catalogTold(t: *Setup, x: *Accounts, id: []const u8) !?[]const p.CatalogModel {
    for ((try x.machine(t.a(), true, false, false)).claude.?.accounts) |acc| {
        if (std.mem.eql(u8, acc.id, id)) return acc.model_catalog;
    }
    return error.TestExpectedAccount;
}

fn reads(t: *Setup) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (try t.calls("claude")) |c| if (std.mem.startsWith(u8, c, "-p --input-format|")) try out.append(t.a(), c);
    return out.items;
}

fn expectModels(t: *Setup, want: ?[]const p.CatalogModel, got: ?[]const p.CatalogModel) !void {
    try testing.expectEqualStrings(try stringify(t.a(), want), try stringify(t.a(), got));
}

// 4rtofl/Gasho.Epic#1159
test "the models claude code offers each account are read from its initialize reply and read again a day later" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    // "home" answers with the models of Claude Code 2.1.353; the account added from Gasho cannot answer yet.
    try t.write("claude-home/models-claude-home.jsonl", try modelsLine(&t, model_catalog.MODELS_2_1_353));
    const dir = try t.path("state/accounts/claude/" ++ ID);
    try fs.makeDirs(io, dir, 0o700);
    try t.writeAt(try t.join(&.{ dir, ".credentials.json" }), "{\"email\":\"other@example.com\"}");
    try t.write("state/accounts.json", "{\"claude\":{\"default\":\"home\",\"accounts\":[\"" ++ ID ++ "\"]}}");
    const x = try t.reload();
    _ = try x.refresh(.claude);
    const expected = try model_catalog.catalog_2_1_353(a);
    // Nothing is read until asked for.
    try testing.expectEqual(null, try catalogTold(&t, x, HOME));
    try testing.expectEqual(0, (try reads(&t)).len);

    const now = NOW;
    try testing.expect(try x.refreshCatalogs(now));
    const home = (try catalogTold(&t, x, HOME)).?;
    try expectModels(&t, expected, home);
    var mythos = false;
    for (home) |m| {
        if (std.mem.eql(u8, m.value, "claude-mythos-5-2") and std.mem.eql(u8, m.display_name, "Mythos 5.2")) mythos = true;
    }
    try testing.expect(mythos);
    try expectModels(&t, home, try x.catalog(a, HOME));
    // The one that could not answer has none.
    try testing.expectEqual(null, try catalogTold(&t, x, ID));
    try testing.expectEqual(null, try x.catalog(a, ID));
    // Each was asked with its own CLAUDE_CONFIG_DIR ("home" with none), in an empty folder of gasho-daemon's own.
    const asked = try reads(&t);
    try testing.expectEqual(2, asked.len);
    try testing.expectEqualStrings("-p --input-format|none", asked[0]);
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "-p --input-format|{s}", .{dir}), asked[1]);
    const cwd = std.mem.trim(u8, try t.read("claude-home/models-cwd-claude-home"), " \n");
    try testing.expectEqualStrings(try fs.canonicalize(a, io, try t.path("state/model-catalog")), try fs.canonicalize(a, io, cwd));

    // Half an hour later, nothing is asked again; an hour later, only the one that could not answer.
    try testing.expect(!try x.refreshCatalogs(now + AN_HOUR / 2));
    try testing.expectEqual(2, (try reads(&t)).len);
    try t.writeAt(try t.join(&.{ dir, "models-" ++ ID ++ ".jsonl" }), try modelsLine(&t, model_catalog.MODELS_2_1_353));
    try testing.expect(try x.refreshCatalogs(now + AN_HOUR + 1));
    try testing.expectEqual(3, (try reads(&t)).len);
    try expectModels(&t, expected, try catalogTold(&t, x, ID));

    // A day later, each is asked again; the same models are no change.
    try testing.expect(!try x.refreshCatalogs(now + 26 * AN_HOUR));
    try testing.expectEqual(5, (try reads(&t)).len);

    // Logged in with another claude.ai account: asked again at once, and what it offers now is told.
    try homeIsLoggedInAs(&t, "cvp-off@example.com");
    try homeIsOffered(&t, "[{\"value\": \"default\", \"displayName\": \"Default (recommended)\"}, {\"value\": \"opus\", \"displayName\": \"Opus 5.5\"}]");
    _ = try x.refresh(.claude);
    try testing.expect(try x.refreshCatalogs(now + 26 * AN_HOUR + 1));
    try testing.expectEqual(6, (try reads(&t)).len);
    const after = (try catalogTold(&t, x, HOME)).?;
    for (after) |m| try testing.expect(!std.mem.startsWith(u8, m.display_name, "Mythos"));
    try testing.expectEqual(2, after.len);

    // Logged out: forgotten.
    try Io.Dir.cwd().deleteFile(io, try t.path("claude-home/.credentials.json"));
    _ = try x.refresh(.claude);
    try testing.expect(try x.refreshCatalogs(now + 26 * AN_HOUR + 2));
    try testing.expectEqual(null, try catalogTold(&t, x, HOME));
}

// 4rtofl/Gasho.Epic#1159
test "an api connection is never asked for claude codes models" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const id = try addApi(&t, null);
    _ = try t.x.refresh(.claude);
    _ = try t.x.refreshCatalogs(1);
    for (try reads(&t)) |c| try expectLacks(c, id);
    try testing.expectEqual(null, try t.x.catalog(a, id));
}

test "an account offered mythos is in the cvp without being set and still is when gasho daemon starts again" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try testing.expectEqual(false, try toldCvp(&t, t.x, HOME));
    try homeIsOffered(&t, model_catalog.MODELS_2_1_353);
    try testing.expect(try readModels(t.x, NOW));
    try testing.expect(t.x.cvp(HOME));
    try testing.expectEqual(true, try toldCvp(&t, t.x, HOME));
    try testing.expectEqualStrings("[\"home\"]", try savedCvp(&t));

    // Started again, it tells so before it reads the models.
    const again = try t.reload();
    try testing.expectEqual(null, try again.catalog(a, HOME));
    try testing.expectEqual(true, try toldCvp(&t, again, HOME));

    // Judged the same again, accounts.json is not written.
    try Io.Dir.cwd().deleteFile(io, try t.path("state/accounts.json"));
    try testing.expect(!try readModels(t.x, NOW + 25 * AN_HOUR));
    try testing.expect(!try t.exists("state/accounts.json"));
}

test "an alias that resolves to mythos counts as mythos" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    try homeIsOffered(&t, "[{\"value\": \"mythos\", \"resolvedModel\": \"claude-mythos-5-2\", \"displayName\": \"Mythos 5.2\"}]");
    _ = try readModels(t.x, NOW);
    try testing.expectEqual(true, try toldCvp(&t, t.x, HOME));
}

const SAID_IN = "{\"claude\":{\"default\":\"home\",\"cvp\":[\"home\"]}}";

test "an account offered no mythos is out of the cvp once read though accounts json said it was in" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    try t.write("state/accounts.json", SAID_IN);
    const x = try t.reload();
    try testing.expectEqual(true, try toldCvp(&t, x, HOME));
    try homeIsOffered(&t, WITHOUT_MYTHOS);
    try testing.expect(try readModels(x, NOW));
    try testing.expect(!x.cvp(HOME));
    try testing.expectEqual(false, try toldCvp(&t, x, HOME));
    try testing.expectEqualStrings("null", try savedCvp(&t));
    try testing.expectEqual(false, try toldCvp(&t, try t.reload(), HOME));
}

test "an account whose models cannot be read stays as it was last judged" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    try t.write("state/accounts.json", SAID_IN);
    // Never read since gasho-daemon started.
    const x = try t.reload();
    try homeIsOffered(&t, null);
    try testing.expect(!try readModels(x, NOW));
    try testing.expectEqual(null, try x.catalog(a, HOME));
    try testing.expectEqual(true, try toldCvp(&t, x, HOME));

    // Read once, then not a day later, nor after the same person's plan changed.
    try homeIsOffered(&t, model_catalog.MODELS_2_1_353);
    _ = try readModels(x, NOW + 2 * AN_HOUR);
    try homeIsOffered(&t, null);
    _ = try readModels(x, NOW + 27 * AN_HOUR);
    try testing.expectEqual(true, try toldCvp(&t, x, HOME));
    try t.write("claude-home/plan", "pro");
    _ = try readModels(x, NOW + 27 * AN_HOUR + 1);
    try testing.expectEqual(null, try x.catalog(a, HOME));
    try testing.expectEqual(true, try toldCvp(&t, x, HOME));
    try testing.expectEqualStrings("[\"home\"]", try savedCvp(&t));
}

test "an account logged in as another person does not keep the cvp of the one before" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    try homeIsOffered(&t, model_catalog.MODELS_2_1_353);
    _ = try readModels(t.x, NOW);
    try testing.expectEqual(true, try toldCvp(&t, t.x, HOME));

    // The CLI did not tell the login for a while: nothing is known to have changed.
    try t.x.setStatusForTests(.claude, HOME, .unknown);
    _ = try t.x.refreshCatalogs(NOW + 1);
    try testing.expectEqual(true, try toldCvp(&t, t.x, HOME));

    // Another person, whose models cannot be read.
    try homeIsLoggedInAs(&t, "other@example.com");
    try homeIsOffered(&t, null);
    try testing.expect(try readModels(t.x, NOW + 2));
    try testing.expectEqual(false, try toldCvp(&t, t.x, HOME));
    try testing.expectEqualStrings("null", try savedCvp(&t));
}

test "an account logged out is no longer in the cvp" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    const dir = try t.path("state/accounts/claude/" ++ ID);
    try fs.makeDirs(io, dir, 0o700);
    try t.writeAt(try t.join(&.{ dir, ".credentials.json" }), "{\"email\":\"other@example.com\"}");
    try t.write("state/accounts.json", "{\"claude\":{\"default\":\"home\",\"accounts\":[\"" ++ ID ++ "\"],\"cvp\":[\"" ++ ID ++ "\",\"home\"]}}");
    // Logged out outside Gasho: seen when the logins are read.
    const x = try t.reload();
    try Io.Dir.cwd().deleteFile(io, try t.path("claude-home/.credentials.json"));
    try testing.expect(try readModels(x, NOW));
    try testing.expectEqual(false, try toldCvp(&t, x, HOME));
    try testing.expectEqual(true, try toldCvp(&t, x, ID));
    try testing.expectEqualStrings("[\"" ++ ID ++ "\"]", try savedCvp(&t));
    // Logged out from Gasho: at once.
    _ = try x.logout(a, .claude, ID, &t.why);
    try testing.expectEqualStrings("null", try savedCvp(&t));
    try homeIsLoggedInAs(&t, "home@example.com");
    try homeIsOffered(&t, model_catalog.MODELS_2_1_353);
    _ = try readModels(x, NOW + 1);
    try testing.expectEqual(true, try toldCvp(&t, x, HOME));
    _ = try x.logout(a, .claude, HOME, &t.why);
    try testing.expectEqual(false, try toldCvp(&t, x, HOME));
    try testing.expectEqualStrings("null", try savedCvp(&t));
}

test "an api connection and the accounts of the other agents have no cvp" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const id = try addApi(&t, null);
    try homeIsOffered(&t, model_catalog.MODELS_2_1_353);
    _ = try readModels(t.x, NOW);
    try testing.expectEqual(null, try toldCvp(&t, t.x, id));
    try testing.expectEqualStrings("[\"home\"]", try savedCvp(&t));
    try testing.expectEqual(null, (try t.listed(.codex)).accounts[0].cvp);
    try testing.expectEqual(null, (try t.listed(.antigravity)).accounts[0].cvp);
}

test "a cvp setting read from accounts json keeps only claudes saved logins" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const conn_id = "11111111-1111-1111-1111-111111111111";
    const kept = "22222222-2222-2222-2222-222222222222";
    const saved = try accounts.parseSaved(a, "{\"claude\":{\"default\":\"home\",\"accounts\":[\"" ++ conn_id ++ "\",\"" ++ kept ++ "\"],\"api\":{\"" ++ conn_id ++ "\":{\"name\":\"Local Qwen\",\"url\":\"" ++ API_URL ++ "\",\"model\":\"qwen3-coder\"}},\"cvp\":[\"home\",\"" ++ conn_id ++ "\",\"" ++ kept ++ "\",\"33333333-3333-3333-3333-333333333333\"]},\"codex\":{\"default\":\"home\",\"cvp\":[\"home\"]}}");
    const s = try saved.cleaned(a);
    // Written in the order of a BTreeSet: the ids' own.
    const written = try accounts.savedJson(a, s);
    try testing.expectEqualStrings("[\"" ++ kept ++ "\",\"home\"]", try json.stringifyAlloc(a, written.get("claude").?.get("cvp").?));
    try testing.expectEqual(0, s.codex.cvp.count());
}

// ---- Over codex-acp (4rtofl/Gasho.Daemon#349) ----

test "what codex acp tells of its login is an accounts state with its email and plan" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn f(al: Allocator, text: []const u8) !?accounts.AccountState {
            return accounts.codex_acp.codexAcpStateOf(al, try json.parse(al, text));
        }
    }.f;
    try testing.expect((try of(a, "{\"state\":\"authenticated\",\"accounts\":[{\"label\":\"ChatGPT Plus\",\"active\":true,\"email\":\"c@example.com\",\"organization\":\"Work\"}]}")).?.eql(.{ .status = .available, .email = "c@example.com", .plan = "plus" }));
    // A plan Codex names in two words, as codex-acp capitalizes it.
    try testing.expectEqualStrings("self_serve", (try of(a, "{\"state\":\"authenticated\",\"accounts\":[{\"label\":\"ChatGPT Self_serve\",\"active\":true}]}")).?.plan.?);
    // A login with an API key, or a gateway: no email address, no plan.
    try testing.expect((try of(a, "{\"state\":\"authenticated\",\"accounts\":[{\"label\":\"OpenAI API key\",\"active\":true}]}")).?.eql(.{ .status = .available }));
    try testing.expectEqual(.available, (try of(a, "{\"state\":\"not_required\"}")).?.status);
    try testing.expectEqual(.loginRequired, (try of(a, "{\"state\":\"unauthenticated\"}")).?.status);
    // Not told yet: read as it is now.
    try testing.expectEqual(null, try of(a, "{\"state\":\"unknown\"}"));
    try testing.expectEqual(null, try of(a, "{}"));
}

/// A stand-in for codex-acp's connection (codex_acp/fake.rs): auth/status answers the account of `email`, or "unknown"
/// with no status update when `never_status`.
const FakeAcp = struct {
    email: []const u8,
    never_status: bool = false,
    status_asked: usize = 0,

    fn start(ctx: ?*anyopaque, _: Allocator, _: []const util.EnvVar, _: *Why) accounts.Error!?accounts.codex_acp.Rpc {
        return .{ .ptr = ctx.?, .vtable = &vtable };
    }

    const vtable: accounts.codex_acp.Rpc.VTable = .{
        .request = request,
        .begin = begin,
        .poll = poll,
        .cancelRequest = cancelRequest,
        .next = next,
        .respond = respond,
        .respondError = respondError,
        .close = close,
    };

    fn request(ctx: *anyopaque, a: Allocator, method: []const u8, _: json.Value, _: i64, _: *Why) accounts.Error!json.Value {
        const f: *FakeAcp = @ptrCast(@alignCast(ctx));
        if (!std.mem.eql(u8, method, "auth/status")) return json.empty_object;
        f.status_asked += 1;
        const text = if (f.never_status)
            "{\"state\":\"unknown\"}"
        else
            try std.fmt.allocPrint(a, "{{\"state\":\"authenticated\",\"accounts\":[{{\"label\":\"ChatGPT Plus\",\"active\":true,\"email\":\"{s}\"}}]}}", .{f.email});
        return json.parse(a, text) catch error.OutOfMemory;
    }
    fn begin(_: *anyopaque, _: Allocator, _: []const u8, _: json.Value, _: *Why) accounts.Error!u64 {
        return 1;
    }
    fn poll(_: *anyopaque, _: Allocator, _: u64, _: i64) accounts.Error!?accounts.codex_acp.Answer {
        return null;
    }
    fn cancelRequest(_: *anyopaque, _: u64) void {}
    fn next(_: *anyopaque, _: Allocator, wait_ms: i64) accounts.Error!?accounts.codex_acp.Heard {
        try io.sleep(.fromMilliseconds(wait_ms), .awake);
        return null;
    }
    fn respond(_: *anyopaque, _: json.Value, _: json.Value) void {}
    fn respondError(_: *anyopaque, _: json.Value, _: i64, _: []const u8) void {}
    fn close(_: *anyopaque) void {}
};

test "with codex acp the state of an account is read with auth status and as now when it tells none in time" {
    var t: Setup = undefined;
    try t.init();
    defer t.deinit();
    const a = t.a();
    var fake: FakeAcp = .{ .email = "acp@example.com" };
    var o = try t.options(false);
    o.codex_acp = .{ .ctx = &fake, .start = FakeAcp.start };
    const x = try Accounts.load(gpa, io, o);
    defer x.deinit();
    _ = try x.refresh(.codex);
    var home = (try x.machine(a, false, true, false)).codex.?.accounts[0];
    try testing.expectEqualStrings("acp@example.com", home.email.?);
    try testing.expectEqualStrings("plus", home.plan.?);
    try testing.expectEqual(1, fake.status_asked);

    // It says "unknown", and no auth/status_update comes in time: Codex's app-server is read as now.
    fake.never_status = true;
    _ = try x.refresh(.codex);
    home = (try x.machine(a, false, true, false)).codex.?.accounts[0];
    try testing.expectEqual(.available, home.status);
    try testing.expectEqualStrings("codex@example.com", home.email.?);
}
