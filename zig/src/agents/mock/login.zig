// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The logins of the mock agents (mock_agents/login.rs): what the mocks of claude, codex and agy say of an account, and
//! how they log one in and out, as the real CLIs do, so that gasho-daemon's own code for accounts runs as with them.
//!
//! An account is a folder: the one gasho-daemon gives the CLI (CLAUDE_CONFIG_DIR, CODEX_HOME, agy's HOME) when it is
//! one of the mocks' own (under GASHO_MOCK_HOME, where gasho-daemon keeps the mocks' accounts), else the mocks' "home".
//! A folder elsewhere is never read nor written: it may be a real CLI's (~/.claude, ~/.codex, ~/.gemini).
//!
//! An account added from Gasho is logged in by a file the mock writes in its folder, where the real CLI keeps its login,
//! with a made-up email address (example.com) and plan; gasho-daemon keeps only that file of what the CLI wrote while
//! logging in. "home" is always logged in as mock@example.com, until it is logged out: that is kept beside, in
//! logged-out/, and forgotten at each start of gasho-daemon (mock.prepare).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const mock = @import("mock.zig");

/// The email address of "home".
pub const HOME_EMAIL = "mock@example.com";
/// The shortest code a page of the mocks' logins takes: a shorter one is wrong, as a code cut short is.
pub const MIN_CODE: usize = 6;
/// The page the mocks' logins give to open. It is no real page of a login: the mock takes any code of MIN_CODE or
/// more characters.
pub const LOGIN_PAGE = "https://example.com/gasho-mock-login";
/// Where the mocks' agy keeps its login under its HOME, as agy does.
pub const AGY_TOKEN = ".gemini/antigravity-cli/antigravity-oauth-token";
/// The folder of the mocks' folder that stands for agy's home folder ("home" of Antigravity).
pub const AGY_HOME = "agy-home";
/// Where the logouts of "home" are kept, in the mocks' folder.
pub const LOGGED_OUT = "logged-out";
/// The numbers given to the accounts logged in, in the mocks' folder.
const COUNTER = "logins.json";

pub const Cli = enum {
    claude,
    codex,
    agy,

    pub fn name(c: Cli) []const u8 {
        return @tagName(c);
    }

    /// The variable gasho-daemon gives an account's folder in.
    fn variable(c: Cli) [:0]const u8 {
        return switch (c) {
            .claude => "CLAUDE_CONFIG_DIR",
            .codex => "CODEX_HOME",
            .agy => "HOME",
        };
    }

    /// The folder of "home", in the mocks' folder `mocks`.
    fn homeOf(c: Cli, arena: Allocator, mocks: []const u8) Allocator.Error![]const u8 {
        return mock.join(arena, mocks, switch (c) {
            .claude => "claude",
            .codex => "codex",
            .agy => AGY_HOME,
        });
    }

    /// The file of a login, in an account's folder.
    pub fn loginFile(c: Cli) []const u8 {
        return switch (c) {
            .claude => ".credentials.json",
            .codex => "auth.json",
            .agy => AGY_TOKEN,
        };
    }

    /// The plans the accounts logged in get, in turn. agy tells none.
    fn plans(c: Cli) []const []const u8 {
        return switch (c) {
            .claude => &.{ "pro", "team", "max" },
            .codex => &.{ "pro", "team", "plus" },
            .agy => &.{},
        };
    }

    pub fn homePlan(c: Cli) ?[]const u8 {
        return switch (c) {
            .claude => "max",
            .codex => "plus",
            .agy => null,
        };
    }
};

/// Who an account is logged in as: what the mock's login file holds.
pub const Identity = struct {
    email: []const u8,
    plan: ?[]const u8 = null,
    /// Its number among the accounts logged in (0 for "home"), which its usage is made from.
    n: u64 = 0,

    /// The share (%) of the 5 hours' and the week's limits used, made up from its number.
    pub fn used(i: Identity) struct { u64, u64 } {
        return .{ (12 +% 29 *% i.n) % 95, (40 +% 17 *% i.n) % 95 };
    }

    fn parse(arena: Allocator, text: []const u8) Allocator.Error!?Identity {
        const v = json.parse(arena, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return null,
        };
        if (v != .object) return null;
        const email = json.Value.asString(v.get("email")) orelse return null;
        var id: Identity = .{ .email = email };
        if (v.get("plan")) |p| switch (p) {
            .null => {},
            .string => |s| id.plan = s,
            else => return null,
        };
        if (v.get("n")) |n| id.n = json.Value.asU64(n) orelse return null;
        return id;
    }
};

/// `Path::starts_with`: whether `base`'s components begin those of `path`. Also says whether they are the same.
fn under(path: []const u8, base: []const u8) enum { outside, same, inside } {
    if (std.fs.path.isAbsolute(path) != std.fs.path.isAbsolute(base)) return .outside;
    var p = std.mem.tokenizeScalar(u8, path, '/');
    var b = std.mem.tokenizeScalar(u8, base, '/');
    while (nextPart(&b)) |part| {
        const other = nextPart(&p) orelse return .outside;
        if (!std.mem.eql(u8, part, other)) return .outside;
    }
    return if (nextPart(&p) == null) .same else .inside;
}

fn nextPart(it: *std.mem.TokenIterator(u8, .scalar)) ?[]const u8 {
    while (it.next()) |part| if (!std.mem.eql(u8, part, ".")) return part;
    return null;
}

/// The account a mock runs for.
pub const Account = struct {
    cli: Cli,
    mocks: []const u8,
    /// Its folder: null for "home".
    dir: ?[]const u8,

    fn real(arena: Allocator, io: Io, p: []const u8) []const u8 {
        return fs.canonicalize(arena, io, p) catch p;
    }

    /// The account of `cli` that `given` (the value of its variable) names, among the mocks' accounts in `mocks`.
    pub fn of(arena: Allocator, io: Io, cli: Cli, mocks: []const u8, given: ?[]const u8) Allocator.Error!Account {
        const root = real(arena, io, mocks);
        const home = real(arena, io, try cli.homeOf(arena, mocks));
        var dir: ?[]const u8 = null;
        if (given) |g| if (g.len > 0) {
            const d = real(arena, io, g);
            if (under(d, root) == .inside and under(d, home) != .same) dir = d;
        };
        return .{ .cli = cli, .mocks = mocks, .dir = dir };
    }

    /// The account the mock `cli` runs for now, from its environment; null without the mocks' folder.
    pub fn current(arena: Allocator, io: Io, cli: Cli) Allocator.Error!?Account {
        const mocks = mock.mockHome() orelse return null;
        return try of(arena, io, cli, mocks, util.getenv(cli.variable()));
    }

    /// Its folder: that of "home" in the mocks' folder, or its own.
    pub fn folder(a: Account, arena: Allocator) Allocator.Error![]const u8 {
        return a.dir orelse try a.cli.homeOf(arena, a.mocks);
    }

    pub fn isHome(a: Account) bool {
        return a.dir == null;
    }

    fn marker(a: Account, arena: Allocator) Allocator.Error![]const u8 {
        return mock.join(arena, try mock.join(arena, a.mocks, LOGGED_OUT), a.cli.name());
    }

    /// Who it is logged in as, if it is.
    pub fn identity(a: Account, arena: Allocator, io: Io) Allocator.Error!?Identity {
        const dir = a.dir orelse
            return if (fs.exists(io, try a.marker(arena))) null else homeIdentity(a.cli);
        const text = fs.readText(arena, io, try mock.join(arena, dir, a.cli.loginFile())) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return null,
        };
        return Identity.parse(arena, text);
    }

    /// Logs it in as the next account of the mock: writes its login file, as the real CLI does. "home" is logged in
    /// again.
    pub fn logIn(a: Account, arena: Allocator, io: Io, why: *Why) error{ Failed, OutOfMemory }!Identity {
        const dir = a.dir orelse {
            fs.removeQuietly(io, try a.marker(arena));
            return try a.identity(arena, io) orelse return why.fail(arena, "cannot log home in", .{});
        };
        const n = try a.nextNumber(arena, io);
        const plans = a.cli.plans();
        const id: Identity = .{
            .email = try std.fmt.allocPrint(arena, "{s}-{d}@example.com", .{ a.cli.name(), n }),
            .plan = if (plans.len > 0) plans[(n -% 1) % plans.len] else null,
            .n = n,
        };
        const file = try mock.join(arena, dir, a.cli.loginFile());
        var buf: [32]u8 = undefined;
        const value = try json.from(arena, .{
            .mock = true,
            .email = id.email,
            .plan = id.plan,
            .n = id.n,
            .loggedInAt = util.isoTime(&buf, util.nowMs()),
        });
        try mock.writeFile(arena, io, file, try json.stringifyAlloc(arena, value), why);
        return id;
    }

    /// Logs it out: takes its login file away ("home"'s logout is kept until gasho-daemon starts again).
    pub fn logOut(a: Account, arena: Allocator, io: Io, why: *Why) error{ Failed, OutOfMemory }!void {
        const dir = a.dir orelse return mock.writeFile(arena, io, try a.marker(arena), "", why);
        Io.Dir.cwd().deleteFile(io, try mock.join(arena, dir, a.cli.loginFile())) catch |e| switch (e) {
            error.FileNotFound => {},
            else => return why.fail(arena, "{s}", .{try why_mod.osError(arena, e)}),
        };
    }

    /// The number of the next account logged in of the mock (from 1), kept in the mocks' folder.
    fn nextNumber(a: Account, arena: Allocator, io: Io) Allocator.Error!u64 {
        const file = try mock.join(arena, a.mocks, COUNTER);
        var counts: json.Value = json.empty_object;
        if (fs.readText(arena, io, file)) |text| {
            if (json.parse(arena, text)) |v| {
                if (v == .object) counts = v;
            } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
        } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
        const n = (json.Value.asU64(counts.get(a.cli.name())) orelse 0) +% 1;
        try json.put(arena, &counts, a.cli.name(), try json.from(arena, n));
        var why: Why = .{};
        mock.writeFile(arena, io, file, try json.stringifyAlloc(arena, counts), &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => {},
        };
        return n;
    }
};

/// Who "home" of `cli` is, logged in.
pub fn homeIdentity(cli: Cli) Identity {
    return .{ .email = HOME_EMAIL, .plan = cli.homePlan(), .n = 0 };
}

/// Whether a code pasted from the page is one the mock takes.
pub fn codeTaken(code: []const u8) bool {
    const trimmed = mock.trim(code);
    return (std.unicode.utf8CountCodepoints(trimmed) catch trimmed.len) >= MIN_CODE;
}

/// The page a login of `cli` gives to open.
pub fn loginPage(arena: Allocator, cli: Cli) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, LOGIN_PAGE ++ "?agent={s}", .{cli.name()});
}

/// Makes "home" of each mock logged in again, and the folder of agy's "home": at each start of gasho-daemon.
pub fn reset(arena: Allocator, io: Io, mocks: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
    Io.Dir.cwd().deleteTree(io, try mock.join(arena, mocks, LOGGED_OUT)) catch |e|
        return why.fail(arena, "{s}", .{try why_mod.osError(arena, e)});
    const agy = try mock.join(arena, try mock.join(arena, mocks, AGY_HOME), ".gemini/antigravity-cli");
    fs.makeDirs(io, agy, 0o777) catch |e|
        return why.fail(arena, "{s}: {s}", .{ agy, try why_mod.osError(arena, e) });
}

const testing = std.testing;

test "a_folder_outside_the_mocks_folder_is_home_and_one_inside_is_an_account" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    const mocks = try t.join(a, "mock-agents");
    const account = try t.join(a, "mock-agents/accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e");
    try fs.makeDirs(io, account, 0o777);
    try fs.makeDirs(io, try t.join(a, "mock-agents/claude"), 0o777);
    const real = try t.join(a, ".claude");
    try fs.makeDirs(io, real, 0o777);
    const home = struct {
        fn f(al: Allocator, m: []const u8, g: ?[]const u8) !bool {
            return (try Account.of(al, testing.io, .claude, m, g)).isHome();
        }
    }.f;
    try testing.expect(try home(a, mocks, null));
    try testing.expect(try home(a, mocks, real));
    try testing.expect(try home(a, mocks, try mock.join(a, mocks, "claude")));
    try testing.expect(try home(a, mocks, mocks));
    // Through "..", it is still outside.
    try testing.expect(try home(a, mocks, try mock.join(a, mocks, "../.claude")));
    try testing.expect(!try home(a, mocks, account));
}

test "home_is_logged_in_until_it_logs_out_and_again_once_reset" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    const home = try Account.of(a, io, .codex, t.path, null);
    const me = (try home.identity(a, io)).?;
    try testing.expectEqualStrings(HOME_EMAIL, me.email);
    try testing.expectEqualStrings("plus", me.plan.?);
    try testing.expectEqual(0, me.n);
    try home.logOut(a, io, &why);
    try testing.expect(try home.identity(a, io) == null);
    // Another mock's home is not logged out.
    try testing.expect(try (try Account.of(a, io, .claude, t.path, null)).identity(a, io) != null);
    try reset(a, io, t.path, &why);
    try testing.expect(try home.identity(a, io) != null);
    try testing.expect(fs.exists(io, try t.join(a, AGY_HOME ++ "/.gemini/antigravity-cli")));
}

test "each_account_logged_in_gets_an_address_and_a_plan_of_its_own_in_its_login_file" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    const da = try t.join(a, "accounts/claude/a");
    const db = try t.join(a, "accounts/claude/b");
    try fs.makeDirs(io, da, 0o777);
    try fs.makeDirs(io, db, 0o777);
    const first = try Account.of(a, io, .claude, t.path, da);
    try testing.expect(try first.identity(a, io) == null);
    const one = try first.logIn(a, io, &why);
    const two = try (try Account.of(a, io, .claude, t.path, db)).logIn(a, io, &why);
    try testing.expectEqualStrings("claude-1@example.com", one.email);
    try testing.expectEqualStrings("pro", one.plan.?);
    try testing.expectEqualStrings("claude-2@example.com", two.email);
    try testing.expectEqualStrings("team", two.plan.?);
    try testing.expect(one.used()[0] != two.used()[0] or one.used()[1] != two.used()[1]);
    const again = (try first.identity(a, io)).?;
    try testing.expectEqualStrings(one.email, again.email);
    try testing.expectEqual(one.n, again.n);
    try testing.expect(fs.exists(io, try mock.join(a, da, ".credentials.json")));
    try first.logOut(a, io, &why);
    try testing.expect(try first.identity(a, io) == null);
    // agy's login is under its HOME, and tells no plan.
    const g = try t.join(a, "accounts/antigravity/g");
    try fs.makeDirs(io, g, 0o777);
    const agy = try (try Account.of(a, io, .agy, t.path, g)).logIn(a, io, &why);
    try testing.expectEqualStrings("agy-1@example.com", agy.email);
    try testing.expect(agy.plan == null);
    try testing.expect(fs.exists(io, try mock.join(a, g, AGY_TOKEN)));
}

test "a_code_shorter_than_the_pages_is_wrong" {
    try testing.expect(!codeTaken(""));
    try testing.expect(!codeTaken(" abc  "));
    try testing.expect(codeTaken("abcdef"));
    try testing.expect(codeTaken("認可コードです"));
}
