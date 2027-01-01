// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Mock agents (mock_agents.rs): with GASHO_MOCK_AGENTS=1 (or `run --mock-agents`), gasho-daemon runs mocks of
//! Claude Code's, Codex's and Antigravity's CLIs in place of the real ones, to try the conversation's screens without
//! calling an AI, without logins and without the network. The mocks are this program itself (`gasho-daemon mock-agent
//! claude|codex|agy …`): each speaks what gasho-daemon reads of the real CLI (a terminal and Claude Code's folder, the
//! app-server's WebSocket, ACP), so the daemon's own code for each agent runs as with the real ones; nothing of it
//! changes for the mocks, but one thing (takeOlderPageError). They answer by the scenarios of
//! daemon/src/mock_agents/scenarios/ (scenario.zig), which "/" lists in each agent.
//!
//! The one thing: a read of an older page of a conversation that fails, once (/mock:older-page-error). With the mocks
//! on, the daemon takes a mark the mock left in its folder, and fails that read; with the real agents, it does not look
//! for one.
//!
//! What is turned on writes only under mock-agents/ in the state folder: the commands gasho-daemon runs for the agents
//! (bin/), Claude Code's folder (claude/, where the hooks are put), Codex's (codex/), Antigravity's (agy/, and
//! agy-home/ for its home folder), agy's hooks file, and the accounts saved while the mocks are on, apart from the real
//! ones. At each start the sample conversations are put back there, one of each agent, with the same ids, for the
//! sample folder (GASHO_MOCK_AGENTS_FOLDER, else the home folder). The automations are kept there too, apart from the
//! real ones, with the sample Reactions put back at each start (reactions.zig). Three mock Senjus are registered with
//! the Gasho server, when it is on this machine, for the screen tools (senju.zig).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const config = @import("../../core/config.zig");
const hooks = @import("../../core/hooks.zig");

pub const agy = @import("agy.zig");
pub const claude = @import("claude.zig");
pub const codex = @import("codex.zig");
pub const limits = @import("limits.zig");
pub const login = @import("login.zig");
pub const orchestration = @import("orchestration.zig");
pub const reactions = @import("reactions.zig");
pub const scenario = @import("scenario.zig");
pub const scheduled = @import("scheduled.zig");
pub const screen = @import("screen.zig");
pub const senju = @import("senju.zig");

/// Where the mocks find their folder: the commands in bin/ set it, with the sample folder (FOLDER_ENV) and how long the
/// mocks wait (DELAY_ENV). The sessions' environment has none of them (managed::clean_env).
pub const HOME_ENV = "GASHO_MOCK_HOME";
pub const ENABLE_ENV = "GASHO_MOCK_AGENTS";
pub const FOLDER_ENV = "GASHO_MOCK_AGENTS_FOLDER";
pub const DELAY_ENV = "GASHO_MOCK_AGENTS_DELAY_MS";
pub const ENABLE_FLAG = "--mock-agents";

/// The ids of the sample conversations, the same at each start.
pub const SAMPLE_CLAUDE = "00000000-0000-4000-8000-00000000c1a0";
pub const SAMPLE_CODEX = "00000000-0000-4000-8000-00000000c0de";
pub const SAMPLE_AGY = "00000000-0000-4000-8000-0000000000a9";

/// Whether the mocks are turned on: GASHO_MOCK_AGENTS (1, true, on or yes), or `--mock-agents` among `args`.
pub fn enabled(env: ?[]const u8, args: []const []const u8) bool {
    if (env) |v| {
        const t = trim(v);
        for ([_][]const u8{ "1", "true", "on", "yes" }) |word| if (std.ascii.eqlIgnoreCase(t, word)) return true;
    }
    for (args) |a| if (std.mem.eql(u8, a, ENABLE_FLAG)) return true;
    return false;
}

/// The sample folder: GASHO_MOCK_AGENTS_FOLDER, else the home folder.
pub fn sampleFolder() []const u8 {
    if (util.getenv(FOLDER_ENV)) |f| if (f.len > 0 and std.unicode.utf8ValidateSlice(f)) return f;
    return util.homeDir();
}

/// The mocks' folder, as the commands in bin/ give it.
pub fn mockHome() ?[]const u8 {
    const v = util.getenv(HOME_ENV) orelse return null;
    return if (v.len > 0) v else null;
}

/// `gasho-daemon mock-agent <agent> …`: the exit code.
pub fn main(gpa: Allocator, io: Io, args: []const []const u8) u8 {
    const rest = if (args.len > 1) args[1..] else &.{};
    const agent = if (args.len > 0) args[0] else "";
    const code: i32 = if (std.mem.eql(u8, agent, "claude"))
        claude.main(gpa, io, rest)
    else if (std.mem.eql(u8, agent, "codex"))
        codex.main(gpa, io, rest)
    else if (std.mem.eql(u8, agent, "agy"))
        agy.main(gpa, io, rest)
    else if (std.mem.eql(u8, agent, "qwen"))
        agy.qwenMain(gpa, io, rest)
    else other: {
        eprint(io, "usage: gasho-daemon mock-agent claude|codex|agy|qwen …\n", .{});
        break :other 2;
    };
    return @intCast(std.math.clamp(code, 0, 255));
}

/// `eprintln!`.
pub fn eprint(io: Io, comptime fmt: []const u8, args: anytype) void {
    var buf: [1024]u8 = undefined;
    var w = Io.File.stderr().writerStreaming(io, &buf);
    w.interface.print(fmt, args) catch return;
    w.interface.flush() catch {};
}

/// `print!` to stdout, flushed.
pub fn print(io: Io, comptime fmt: []const u8, args: anytype) void {
    var buf: [4096]u8 = undefined;
    var w = Io.File.stdout().writerStreaming(io, &buf);
    w.interface.print(fmt, args) catch return;
    w.interface.flush() catch {};
}

/// `Path::join`. In `arena`.
pub fn join(arena: Allocator, base: []const u8, part: []const u8) Allocator.Error![]const u8 {
    if (std.mem.startsWith(u8, part, "/") or base.len == 0) return arena.dupe(u8, part);
    const sep: []const u8 = if (std.mem.endsWith(u8, base, "/")) "" else "/";
    return std.mem.concat(arena, u8, &.{ base, sep, part });
}

/// `char::is_whitespace` (Unicode's White_Space).
pub fn isSpace(c: u21) bool {
    return switch (c) {
        0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// `str::trim_start`.
pub fn trimStart(s: []const u8) []const u8 {
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch return s[i..];
        if (i + n > s.len) break;
        const c = std.unicode.utf8Decode(s[i..][0..n]) catch break;
        if (!isSpace(c)) break;
        i += n;
    }
    return s[i..];
}

/// `str::trim_end`.
pub fn trimEnd(s: []const u8) []const u8 {
    var end = s.len;
    while (end > 0) {
        var i = end - 1;
        while (i > 0 and s[i] & 0xc0 == 0x80) i -= 1;
        const c = std.unicode.utf8Decode(s[i..end]) catch break;
        if (!isSpace(c)) break;
        end = i;
    }
    return s[0..end];
}

/// `str::trim`.
pub fn trim(s: []const u8) []const u8 {
    return trimEnd(trimStart(s));
}

/// `s` in single quotes, for /bin/sh.
fn quoted(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "'{s}'", .{try std.mem.replaceOwned(u8, arena, s, "'", "'\\''")});
}

/// The command that runs the mock `agent` with this program, its folder, the sample folder `folder` and `delay`
/// (DELAY_ENV) set.
fn commandText(
    arena: Allocator,
    program: []const u8,
    home: []const u8,
    folder: []const u8,
    delay: ?[]const u8,
    agent: []const u8,
) Allocator.Error![]const u8 {
    const delay_line = if (delay) |d|
        try std.fmt.allocPrint(arena, "export " ++ DELAY_ENV ++ "={s}\n", .{try quoted(arena, d)})
    else
        "";
    return std.fmt.allocPrint(
        arena,
        "#!/bin/sh\n# Written by gasho-daemon for its mock agents (GASHO_MOCK_AGENTS); written again at each start.\n" ++
            HOME_ENV ++ "={s}\n" ++ FOLDER_ENV ++ "={s}\nexport " ++ HOME_ENV ++ " " ++ FOLDER_ENV ++
            "\n{s}exec {s} mock-agent {s} \"$@\"\n",
        .{ try quoted(arena, home), try quoted(arena, folder), delay_line, try quoted(arena, program), agent },
    );
}

pub const Error = error{ Failed, OutOfMemory };

/// Writes `text` to `file`, with its folder.
pub fn writeFile(arena: Allocator, io: Io, file: []const u8, text: []const u8, why: *Why) Error!void {
    if (std.fs.path.dirname(file)) |d| fs.makeDirs(io, d, 0o777) catch |e|
        return why.fail(arena, "{s}: {s}", .{ d, try why_mod.osError(arena, e) });
    fs.write(io, file, text, .{ .mode = 0o666 }) catch |e|
        return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) });
}

/// Turns the mocks on for `cfg`: writes the commands that run them, points the agents' programs and Claude Code's
/// folder at them, puts gasho-daemon's hooks into the mocks' Claude Code settings, and puts the sample conversations
/// back for `folder`. `program` is this gasho-daemon, as the commands and the hooks run it; `delay` is its DELAY_ENV.
/// What is set in `cfg` is in `arena`, which must live as long as it. The mocks' folder.
pub fn prepare(
    arena: Allocator,
    io: Io,
    cfg: *config.DaemonConfig,
    program: []const u8,
    folder: []const u8,
    delay: ?[]const u8,
    why: *Why,
) Error![]const u8 {
    const home = try join(arena, cfg.state_dir, "mock-agents");
    const bin = try join(arena, home, "bin");
    for ([_][]const u8{ "claude", "codex", "agy", "qwen" }) |agent| {
        const file = try join(arena, bin, agent);
        try writeFile(arena, io, file, try commandText(arena, program, home, folder, delay, agent), why);
        fs.setMode(io, file, 0o755) catch |e|
            return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) });
    }
    cfg.claude_bin = try join(arena, bin, "claude");
    cfg.codex_bin = try join(arena, bin, "codex");
    cfg.agy_bin = try join(arena, bin, "agy");
    cfg.qwen_bin = try join(arena, bin, "qwen");
    cfg.claude_dir = try join(arena, home, "claude");
    // The accounts and the accounts' "home" are the mocks' own: their folders link to "home"'s entries, which must not
    // be a real CLI's (login.rs).
    cfg.codex_home = try join(arena, home, "codex");
    cfg.agy_home = try join(arena, home, login.AGY_HOME);
    cfg.accounts_dir = home;
    // The automations too: the samples run with the mocks only, and the real ones do not run with the mocks.
    cfg.automations_dir = home;
    cfg.reactions_dir = try join(arena, home, "reactions");
    try login.reset(arena, io, home, why);
    // gasho-daemon watches it from its start.
    const sessions = try join(arena, cfg.claude_dir, "sessions");
    fs.makeDirs(io, sessions, 0o777) catch |e|
        return why.fail(arena, "{s}: {s}", .{ sessions, try why_mod.osError(arena, e) });
    cfg.agy_hooks_file = try join(arena, home, "agy-hooks.json");
    cfg.mock_home = home;
    _ = try hooks.installHooks(arena, io, try join(arena, cfg.claude_dir, "settings.json"), program, cfg.hook_port, why);
    // "/" lists the scenarios of Claude Code from its folder; Codex's and Antigravity's mocks answer with theirs.
    try claude.writeCommands(arena, io, cfg.claude_dir, why);
    try putSamples(arena, io, home, folder, why);
    try reactions.putSampleReactions(arena, io, home, folder, why);
    // Beside managed.json, where gasho-daemon keeps them (launch.rs's Launched).
    try scheduled.putSampleMessages(arena, io, try join(arena, cfg.state_dir, "scheduled-messages.json"), why);
    return home;
}

/// The marks of the sessions whose next read of an older page fails (failOlderPage), in the mocks' folder: a file per
/// session, with what the read fails with.
const OLDER_PAGE_ERRORS = "older-page-errors";

/// Makes the next read of an older page of the session `session_id` fail with `message`, once: a mark in the mocks'
/// folder `home`, for takeOlderPageError.
pub fn failOlderPage(
    arena: Allocator,
    io: Io,
    home: []const u8,
    session_id: []const u8,
    message: []const u8,
    why: *Why,
) Error!void {
    try writeFile(arena, io, try join(arena, try join(arena, home, OLDER_PAGE_ERRORS), session_id), message, why);
}

/// What the read of an older page of the session `session_id` fails with: the mark failOlderPage left in the mocks'
/// folder `home`, taken away so that the next read goes through. Null without one. In `arena`.
pub fn takeOlderPageError(arena: Allocator, io: Io, home: []const u8, session_id: []const u8) Allocator.Error!?[]const u8 {
    const file = try join(arena, try join(arena, home, OLDER_PAGE_ERRORS), session_id);
    const message = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return null,
    };
    Io.Dir.cwd().deleteFile(io, file) catch return null;
    return message;
}

/// Puts the sample conversations back in the mocks' folder `home`, for `folder`.
pub fn putSamples(arena: Allocator, io: Io, home: []const u8, folder: []const u8, why: *Why) Error!void {
    const now = util.nowMs();
    try claude.writeSample(arena, io, try join(arena, home, "claude"), folder, SAMPLE_CLAUDE, why);
    try (try codex.storeOf(arena, try join(arena, home, "codex"))).save(arena, io, try scenario.sampleConversation(
        arena,
        SAMPLE_CODEX,
        folder,
        now,
        .codex,
    ), why);
    try (try agy.storeIn(arena, try join(arena, home, "agy"))).save(arena, io, try scenario.sampleConversation(
        arena,
        SAMPLE_AGY,
        folder,
        now,
        .antigravity,
    ), why);
}

const testing = std.testing;

test "the_mocks_are_on_by_the_environment_or_the_flag_of_run_only" {
    try testing.expect(enabled("1", &.{}));
    try testing.expect(enabled(" TRUE ", &.{}));
    try testing.expect(enabled(null, &.{ "run", ENABLE_FLAG }));
    try testing.expect(!enabled(null, &.{"run"}));
    try testing.expect(!enabled("0", &.{}));
    try testing.expect(!enabled("", &.{}));
}

test "the_command_of_a_mock_runs_this_program_with_its_folder_quoted_for_the_shell" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const t = try commandText(arena.allocator(), "/opt/it's/gasho-daemon", "/s/mock-agents", "/w/見本", null, "codex");
    try testing.expect(std.mem.startsWith(u8, t, "#!/bin/sh\n"));
    try testing.expect(std.mem.find(u8, t, DELAY_ENV) == null);
    try testing.expect(std.mem.find(u8, t, "GASHO_MOCK_HOME='/s/mock-agents'\nGASHO_MOCK_AGENTS_FOLDER='/w/見本'\n" ++
        "export GASHO_MOCK_HOME GASHO_MOCK_AGENTS_FOLDER\n") != null);
    try testing.expect(std.mem.endsWith(u8, t, "exec '/opt/it'\\''s/gasho-daemon' mock-agent codex \"$@\"\n"));
}

fn testConfig(arena: Allocator, dir: []const u8) !config.DaemonConfig {
    const j = struct {
        fn f(a: Allocator, d: []const u8, part: []const u8) ![]const u8 {
            return join(a, d, part);
        }
    }.f;
    return .{
        .hub_url = "ws://127.0.0.1:1",
        .server = null,
        .machine_id = "m",
        .token = "t",
        .hook_port = 0,
        .hook_secret = null,
        .claude_dir = try j(arena, dir, "home/.claude"),
        .claude_bin = "claude",
        .codex_bin = "codex",
        .agy_bin = "agy",
        .qwen_bin = "qwen",
        .codex_acp_bin = "codex-acp",
        .agy_hooks_file = try j(arena, dir, "home/.gemini/config/hooks.json"),
        .agy_home = try j(arena, dir, "home"),
        .codex_home = null,
        .accounts_dir = null,
        .automations_dir = null,
        .reactions_dir = try j(arena, dir, "reactions"),
        .poll_interval_ms = 60_000,
        .state_dir = try j(arena, dir, "state"),
        .plugin_data_dir = try j(arena, dir, "plugin-data"),
        .plugin_cache_dir = try j(arena, dir, "plugin-cache"),
        .run_plugins = false,
        .gh_bin = "gh",
        .attachments_dir = try j(arena, dir, "attachments"),
        .claude_tmp_dir = try j(arena, dir, "claude-tmp"),
        .hibernate_after_ms = null,
        .mock_home = null,
    };
}

test "with_the_mocks_on_the_accounts_and_every_home_are_the_mocks_own_and_without_them_nothing_changes" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    var cfg = try testConfig(a, t.path);
    // Without the mocks: the accounts in the state folder, and the homes the person has.
    try testing.expectEqualStrings(try t.join(a, "state"), cfg.accountsStateDir());
    try testing.expect(cfg.codex_home == null);
    try testing.expectEqualStrings(try t.join(a, "home"), cfg.agy_home);
    // A logout of "home" before is forgotten at the start.
    const home = try t.join(a, "state/mock-agents");
    try writeFile(a, io, try t.join(a, "state/mock-agents/" ++ login.LOGGED_OUT ++ "/claude"), "", &why);
    const program = try t.join(a, "gasho-daemon");
    try testing.expectEqualStrings(try t.join(a, "state"), cfg.automationsStateDir());
    try testing.expect(cfg.mock_home == null);
    try testing.expectEqualStrings(home, try prepare(a, io, &cfg, program, "/w", null, &why));
    try testing.expectEqualStrings(home, cfg.mock_home.?);
    try testing.expectEqualStrings(home, cfg.accountsStateDir());
    // The automations are the mocks' own, with the sample Reactions.
    try testing.expectEqualStrings(home, cfg.automationsStateDir());
    try testing.expectEqualStrings(try join(a, home, "reactions"), cfg.reactions_dir);
    const kept = try fs.readText(a, io, try join(a, home, "automations.json"));
    try testing.expect(std.mem.find(u8, kept, "\"draft\": true") != null);
    try testing.expect(!fs.exists(io, try t.join(a, "state/automations.json")));
    try testing.expectEqualStrings(try join(a, home, "claude"), cfg.claude_dir);
    try testing.expectEqualStrings(try join(a, home, "codex"), cfg.codex_home.?);
    try testing.expectEqualStrings(try join(a, home, login.AGY_HOME), cfg.agy_home);
    try testing.expect(fs.exists(io, try join(a, cfg.agy_home, ".gemini/antigravity-cli")));
    try testing.expect(!fs.exists(io, try join(a, home, login.LOGGED_OUT)));
    // Nothing of the person's homes was made.
    try testing.expect(!fs.exists(io, try t.join(a, "home")));
}

// The sessions' environment is clean of them (managed::clean_env): /mock:reaction's folder comes from the command, and
// so does how long the mocks wait.
test "a_mock_started_with_a_clean_environment_has_the_sample_folder_and_the_delay_of_the_start" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    var cfg = try testConfig(a, t.path);
    // In place of this program: says what the mock would read.
    const program = try t.join(a, "gasho-daemon");
    try util.writeProgram(io, program, "#!/bin/sh\nprintf '%s\\n' \"$" ++ HOME_ENV ++ "\" \"$" ++ FOLDER_ENV ++
        "\" \"$" ++ DELAY_ENV ++ "\" \"$*\"\n");
    const home = try prepare(a, io, &cfg, program, "/w/見本 's", "1200", &why);
    const terminal_env = @import("../../session/terminal_env.zig");
    const env = try terminal_env.cleanEnv(a, {}, struct {
        fn get(_: void, name: [:0]const u8) ?[]const u8 {
            return if (std.mem.eql(u8, name, "PATH")) "/usr/bin:/bin" else null;
        }
    }.get);
    var map: std.process.Environ.Map = .init(a);
    for (env) |v| try map.put(v[0], v[1]);
    const out = try std.process.run(a, io, .{ .argv = &.{ cfg.claude_bin, "-p" }, .environ_map = &map });
    try testing.expect(out.term.success());
    try testing.expectEqualStrings(
        try std.fmt.allocPrint(a, "{s}\n/w/見本 's\n1200\nmock-agent claude -p\n", .{home}),
        out.stdout,
    );
}

test "the_samples_are_put_back_in_place_with_the_same_ids_at_each_start" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    var why: Why = .{};
    try putSamples(a, io, t.path, "/w", &why);
    try putSamples(a, io, t.path, "/w", &why);
    const kept_codex = try (try codex.storeOf(a, try t.join(a, "codex"))).all(a, io);
    try testing.expectEqual(1, kept_codex.len);
    try testing.expectEqualStrings(SAMPLE_CODEX, kept_codex[0].id);
    const kept_agy = try (try agy.storeIn(a, try t.join(a, "agy"))).all(a, io);
    try testing.expectEqual(1, kept_agy.len);
    try testing.expectEqualStrings(SAMPLE_AGY, kept_agy[0].id);
    const history = @import("../../session/history.zig");
    const projects = try t.join(a, try std.fmt.allocPrint(a, "claude/projects/{s}", .{try history.projectDirName(a, "/w")}));
    var dir = try Io.Dir.cwd().openDir(io, projects, .{ .iterate = true });
    defer dir.close(io);
    var it = dir.iterate();
    var count: usize = 0;
    while (try it.next(io)) |e| {
        try testing.expectEqualStrings(SAMPLE_CLAUDE ++ ".jsonl", e.name);
        count += 1;
    }
    try testing.expectEqual(1, count);
}
