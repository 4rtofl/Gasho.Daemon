// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of daemon/ask_copy/tests.rs, with stand-ins for claude, codex and agy: shell scripts that write down what
//! they were run with. The agents' own CLIs never run. What the rest of the daemon answers is a stand-in too.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const ask_copy = @import("ask_copy.zig");
const accounts = @import("../system/accounts.zig");
const session_run = @import("session_run.zig");
const transcript = @import("transcript.zig");
const codex = @import("ask_copy_codex.zig");
const Agent = ask_copy.Agent;
const Outcome = ask_copy.Outcome;
const Options = ask_copy.Options;
const testing = std.testing;
const io = testing.io;
const gpa = testing.allocator;

const ACCOUNT = "0f8fad5b-d9cb-469f-a165-70867728950e";
const LEFT_BEFORE = [5][]const u8{
    "11111111-1111-4111-8111-111111111111",
    "22222222-2222-4222-8222-222222222222",
    "33333333-3333-4333-8333-333333333333",
    "44444444-4444-4444-8444-444444444444",
    "55555555-5555-4555-8555-555555555555",
};

const TRANSCRIPT =
    \\{"type":"user","message":{"role":"user","content":"ベンチを作って"}}
    \\{"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 25"}}]}}
    \\{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"…"}]}}
    \\
;

/// Claude Code's answer (--output-format json), after what tells how it was run.
const ANSWERS =
    \\cat > "$n/stdin"
    \\printf '%s' '{"type":"result","subtype":"success","is_error":false,"result":" いま: `sleep 25` を実行中\n"}'
;
/// Runs on, with a process of its own, until it is stopped.
const HANGS = "sleep 120 & echo $! > \"$n/child\"; touch \"$n/hangs\"; wait";

const CHUNKS =
    \\echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"a1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"親の続き"}}}}'
    \\echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"f1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"いま: "}}}}'
    \\echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"f1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sleep 25 の完了待ち"}}}}'
    \\echo '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
;

/// One run of a stand-in.
const Ran = struct {
    dir: []const u8,
    args: []const []const u8,
    cwd: []const u8,
};

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    /// Its real path.
    dir: []const u8,
    claude_bin: []const u8,
    codex_bin: []const u8,
    agy_bin: []const u8,
    claude_dir: []const u8,
    agy_home: []const u8,
    /// Antigravity's session a1's account.
    agy_account: ?[]const u8 = null,
    /// Codex's session c1 and Antigravity's a1 are there.
    others: bool = false,
    /// The real accounts, and the account s1 runs with, where a test has them.
    accounts: ?*accounts.Accounts = null,
    saved: ?[]const u8 = null,
    copies: *ask_copy.AskCopies,

    /// Without any agent, and with the transcript of Claude Code's session s1 of /work/app.
    fn init(f: *Fixture) !void {
        f.arena = .init(gpa);
        const a = f.arena.allocator();
        f.tmp = try fs.TempDir.init(io, gpa, "gasho-copy-");
        f.dir = try fs.canonicalize(a, io, f.tmp.path);
        f.agy_account = null;
        f.others = false;
        f.accounts = null;
        f.saved = null;
        for ([_][]const u8{ "ran", "bin", "claude-dir/projects/-work-app" }) |d| try fs.makeDirs(io, try f.path(d), 0o755);
        f.claude_bin = try f.path("bin/claude");
        f.codex_bin = try f.path("bin/codex");
        f.agy_bin = try f.path("bin/agy");
        f.claude_dir = try f.path("claude-dir");
        f.agy_home = try f.path("agy-home");
        try fs.write(io, try f.transcriptFile(), TRANSCRIPT, .{});
        f.copies = try ask_copy.AskCopies.create(gpa, io, try f.path("plugin-data"));
    }

    fn deinit(f: *Fixture) void {
        f.copies.destroy();
        f.tmp.deinit();
        f.arena.deinit();
    }

    fn path(f: *Fixture, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(f.arena.allocator(), "{s}/{s}", .{ f.dir, name });
    }

    fn fmt(f: *Fixture, comptime s: []const u8, args: anytype) ![]const u8 {
        return std.fmt.allocPrint(f.arena.allocator(), s, args);
    }

    fn projects(f: *Fixture) ![]const u8 {
        return f.path("claude-dir/projects");
    }

    fn transcriptFile(f: *Fixture) ![]const u8 {
        return f.path("claude-dir/projects/-work-app/s1.jsonl");
    }

    fn copiesDir(f: *Fixture) ![]const u8 {
        return f.path("plugin-data/_copies");
    }

    fn brain(f: *Fixture) ![]const u8 {
        return f.path("agy-home/.gemini/antigravity-cli/brain");
    }

    /// Makes the stand-in for `name`: it writes down how it is run in $n, then does `body`.
    fn agent(f: *Fixture, name: []const u8, body: []const u8) !void {
        const text = try f.fmt(
            "#!/bin/sh\nn=\"{s}/ran/${{0##*/}}-$1-$$\"\nmkdir \"$n\"\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > \"$n/args\"\npwd > \"$n/cwd\"\nenv > \"$n/env\"\necho $$ > \"$n/pid\"\ntouch \"$n/ready\"\n{s}\n",
            .{ f.dir, body },
        );
        try util.writeProgram(io, try f.fmt("{s}/bin/{s}", .{ f.dir, name }), text);
    }

    /// A `codex` with the MCP servers `servers`, that does `body` when it is asked.
    fn codexAgent(f: *Fixture, servers: []const u8, body: []const u8) !void {
        try f.agent("codex", try f.fmt("if [ \"$1\" = mcp ]; then printf '%s' '{s}'; exit 0; fi\n{s}", .{ servers, body }));
    }

    /// An `agy` that forks a conversation into f1 (with its brain/f1/ in `brain_dir`), and does `prompted` when asked.
    fn agy(f: *Fixture, brain_dir: []const u8, forking: []const u8, prompted: []const u8) !void {
        const body = try std.mem.concat(f.arena.allocator(), u8, &.{
            \\[ "$1" = acp ] || exit 0
            \\while IFS= read -r line; do
            \\  printf '%s\n' "$line" >> "$n/stdin"
            \\  id=${line#*'"id":'}; id=${id%%,*}
            \\  case "$line" in
            \\  *'"method":"initialize"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"protocolVersion":1}}';;
            \\  *'"method":"session/fork"'*)
            \\
            ,
            forking,
            "\n    mkdir -p \"",
            brain_dir,
            "/f1\"\n",
            \\    echo '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"f1","configOptions":[{"id":"model","category":"model","currentValue":"gemini-a","options":[{"value":"gemini-a"},{"value":"gemini-b"}]}]}}';;
            \\  *'"method":"session/set_config_option"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{}}';;
            \\  *'"method":"session/prompt"'*)
            \\
            ,
            prompted,
            "\n    ;;\n  esac\ndone",
        });
        try f.agent("agy", body);
    }

    fn of(ctx: *anyopaque) *Fixture {
        return @ptrCast(@alignCast(ctx));
    }
    fn codexSession(ctx: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?session_run.CodexSession {
        return if (of(ctx).others and std.mem.eql(u8, id, "c1")) .{ .account = null } else null;
    }
    fn acpSession(ctx: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?session_run.AcpSession {
        return if (of(ctx).others and std.mem.eql(u8, id, "a1")) .{ .antigravity = true, .saved = of(ctx).agy_account } else null;
    }
    fn agyAccount(_: *anyopaque, _: Allocator, saved: ?[]const u8) Allocator.Error![]const u8 {
        return saved orelse "home";
    }
    fn isTracked(_: *anyopaque, id: []const u8) bool {
        return std.mem.eql(u8, id, "s1") or std.mem.eql(u8, id, "s9");
    }
    fn claudeAccountOf(ctx: *anyopaque, _: Allocator, _: []const u8) Allocator.Error!?[]const u8 {
        return of(ctx).saved;
    }
    fn defaultAccount(_: *anyopaque, _: Allocator, _: Agent) Allocator.Error![]const u8 {
        return "home";
    }
    fn usable(ctx: *anyopaque, arena: Allocator, _: Agent, account: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
        if (of(ctx).accounts) |x| return x.usable(arena, .claude, account, why);
    }
    fn prepare(ctx: *anyopaque, arena: Allocator, _: Agent, account: []const u8) Allocator.Error![]const util.EnvVar {
        if (of(ctx).accounts) |x| return x.env(arena, .claude, account);
        if (std.mem.eql(u8, account, "home")) return &.{};
        const home = try std.fmt.allocPrint(arena, "{s}/accounts/antigravity/{s}", .{ of(ctx).dir, account });
        const out = try arena.alloc(util.EnvVar, 1);
        out[0] = .{ "HOME", home };
        return out;
    }
    fn copyModel(_: *anyopaque, _: Allocator, agent_: Agent, _: []const u8) Allocator.Error!?[]const u8 {
        return if (agent_ == .antigravity) "gemini-b" else null;
    }
    fn sessionCwd(ctx: *anyopaque, _: Allocator, id: []const u8) Allocator.Error!?[]const u8 {
        return if (isTracked(ctx, id)) "/work/app" else null;
    }
    fn acpHas(ctx: *anyopaque, id: []const u8) bool {
        return of(ctx).others and std.mem.eql(u8, id, "a1");
    }

    const run_vtable: session_run.Host.VTable = .{
        .codexSession = codexSession,
        .acpSession = acpSession,
        .agyAccount = agyAccount,
        .isTracked = isTracked,
        .claudeAccountOf = claudeAccountOf,
        .defaultAccount = defaultAccount,
        .usable = usable,
        .prepare = prepare,
    };
    const vtable: ask_copy.Host.VTable = .{ .copyModel = copyModel, .sessionCwd = sessionCwd, .acpHas = acpHas };

    fn host(f: *Fixture) ask_copy.Host {
        return .{
            .run = .{ .ctx = f, .claude_bin = f.claude_bin, .codex_bin = f.codex_bin, .agy_bin = f.agy_bin, .vtable = &run_vtable },
            .ctx = f,
            .vtable = &vtable,
            .claude_dir = f.claude_dir,
            .agy_home = f.agy_home,
        };
    }

    /// The runs so far of the stand-in for `name` whose first argument is `first`.
    fn ran(f: *Fixture, name: []const u8, first: []const u8) ![]const Ran {
        const a = f.arena.allocator();
        const start = try f.fmt("{s}-{s}-", .{ name, first });
        var all: std.ArrayList(Ran) = .empty;
        for (try listed(a, try f.path("ran"))) |entry| {
            const dir = try f.fmt("{s}/ran/{s}", .{ f.dir, entry });
            if (!std.mem.startsWith(u8, entry, start) or !fs.exists(io, try f.fmt("{s}/ready", .{dir}))) continue;
            var args: std.ArrayList([]const u8) = .empty;
            var split = std.mem.splitScalar(u8, try f.read(dir, "args"), 0);
            while (split.next()) |x| try args.append(a, x);
            _ = args.pop();
            try all.append(a, .{ .dir = dir, .args = args.items, .cwd = std.mem.trimEnd(u8, try f.read(dir, "cwd"), "\n") });
        }
        return all.items;
    }

    fn only(f: *Fixture, name: []const u8, first: []const u8) !Ran {
        const all = try f.ran(name, first);
        try testing.expectEqual(@as(usize, 1), all.len);
        return all[0];
    }

    fn read(f: *Fixture, dir: []const u8, name: []const u8) ![]const u8 {
        return fs.readFile(f.arena.allocator(), io, try f.fmt("{s}/{s}", .{ dir, name })) catch "";
    }

    fn env(f: *Fixture, r: Ran, key: []const u8) !?[]const u8 {
        var lines = std.mem.splitScalar(u8, try f.read(r.dir, "env"), '\n');
        while (lines.next()) |l| {
            if (l.len > key.len and l[key.len] == '=' and std.mem.startsWith(u8, l, key)) return l[key.len + 1 ..];
        }
        return null;
    }

    /// How many runs of `name` hang now or did.
    fn hanging(f: *Fixture, name: []const u8, first: []const u8) !usize {
        var n: usize = 0;
        for (try f.ran(name, first)) |r| if (fs.exists(io, try f.fmt("{s}/hangs", .{r.dir}))) {
            n += 1;
        };
        return n;
    }

    fn untilHanging(f: *Fixture, name: []const u8, first: []const u8, count: usize) !void {
        for (0..1500) |_| {
            if (try f.hanging(name, first) == count) return;
            try io.sleep(.fromMilliseconds(20), .awake);
        }
        return error.TimedOut;
    }

    /// Nothing of the copies is left: no folder, link or conversation, and no process. The session's own transcript is
    /// as it was.
    fn expectNothingLeft(f: *Fixture) !void {
        const a = f.arena.allocator();
        try expectNames(&.{}, try listed(a, try f.copiesDir()));
        try expectNames(&.{"-work-app"}, try listed(a, try f.projects()));
        try expectNames(&.{"s1.jsonl"}, try listed(a, try f.path("claude-dir/projects/-work-app")));
        try testing.expectEqualStrings(TRANSCRIPT, try fs.readFile(a, io, try f.transcriptFile()));
        try expectNames(&.{}, try listed(a, try f.brain()));
        for (try listed(a, try f.path("ran"))) |entry| {
            for ([_][]const u8{ "pid", "child" }) |file| {
                const text = fs.readFile(a, io, try f.fmt("{s}/ran/{s}/{s}", .{ f.dir, entry, file })) catch continue;
                const pid = try std.fmt.parseInt(std.posix.pid_t, std.mem.trim(u8, text, " \n"), 10);
                try untilGone(pid, 1500);
            }
        }
    }

    fn ask(f: *Fixture, id: []const u8) !Outcome {
        return f.askWith(id, "いまの様子は？", .{});
    }

    fn askWith(f: *Fixture, id: []const u8, prompt: []const u8, options: Options) !Outcome {
        return f.copies.ask(f.host(), f.arena.allocator(), id, prompt, options, null);
    }
};

/// A copy asked beside the test.
const Asking = struct {
    stop: ask_copy.Stop = .{},
    arena: std.heap.ArenaAllocator,
    future: Io.Future(Answered) = undefined,

    const Answered = @typeInfo(@TypeOf(ask_copy.AskCopies.ask)).@"fn".return_type.?;

    fn run(copies: *ask_copy.AskCopies, host: ask_copy.Host, arena: Allocator, id: []const u8, stop: *ask_copy.Stop) Answered {
        return copies.ask(host, arena, id, "いまの様子は？", .{}, stop);
    }

    fn start(f: *Fixture, id: []const u8) !*Asking {
        const s = try f.arena.allocator().create(Asking);
        s.* = .{ .arena = .init(gpa) };
        s.future = try io.concurrent(run, .{ f.copies, f.host(), s.arena.allocator(), id, &s.stop });
        return s;
    }

    fn expect(s: *Asking, want: Outcome) !void {
        defer s.arena.deinit();
        try testing.expectEqualDeep(want, try s.future.await(io));
    }
};

fn say(text: []const u8) Outcome {
    return .{ .say = text };
}

fn alive(pid: std.posix.pid_t) bool {
    return std.c.kill(pid, @fromBackingInt(0)) == 0;
}

fn untilGone(pid: std.posix.pid_t, times: usize) !void {
    for (0..times) |_| {
        if (!alive(pid)) return;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    return error.StillThere;
}

/// What is in a folder, in order; nothing when it is not there.
fn listed(a: Allocator, dir: []const u8) ![]const []const u8 {
    var all: std.ArrayList([]const u8) = .empty;
    var d = Io.Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch return all.items;
    defer d.close(io);
    var it = d.iterate();
    while (try it.next(io)) |e| try all.append(a, try a.dupe(u8, e.name));
    std.mem.sort([]const u8, all.items, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    return all.items;
}

fn expectNames(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn expectArgs(want: []const []const u8, got: []const []const u8) !void {
    try expectNames(want, got);
}

test "a copy runs with the api connection of its session" {
    const KEY = "sk-gasho-test-key-not-real";
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const a = f.arena.allocator();
    try f.agent("claude", ANSWERS);
    const x = try accounts.Accounts.load(gpa, io, .{
        .state_dir = f.dir,
        .claude_home = f.claude_dir,
        .claude_json = try f.path(".claude.json"),
        .codex_home = try f.path("codex-home"),
        .agy_home = f.agy_home,
        .claude_bin = f.claude_bin,
        .codex_bin = f.codex_bin,
        .agy_bin = f.agy_bin,
        .codex_acp = null,
    });
    defer x.deinit();
    var why: Why = .{};
    const conn = try accounts.ApiConn.checked(a, "Local", "https://api.example.com", "qwen", null, &why);
    const id = try x.addApi(a, conn, KEY, &why);
    f.accounts = x;
    f.saved = id;
    _ = try f.ask("s1");
    const ran = try f.only("claude", "-p");
    try testing.expectEqualStrings("https://api.example.com", (try f.env(ran, "ANTHROPIC_BASE_URL")).?);
    try testing.expectEqualStrings(KEY, (try f.env(ran, "ANTHROPIC_AUTH_TOKEN")).?);
    try testing.expect(std.mem.endsWith(u8, (try f.env(ran, "CLAUDE_CONFIG_DIR")).?, id));
    try f.expectNothingLeft();

    // Without its key: why, as ctx.session.run says it, and nothing runs.
    try std.Io.Dir.cwd().deleteFile(io, try f.fmt("{s}/accounts/api-keys/{s}", .{ f.dir, id }));
    try testing.expectError(error.Failed, session_run.pluginRun(f.host().run, a, "s1", &why));
    try testing.expectEqualDeep(Outcome{ .say = why.text }, try f.ask("s1"));
    try testing.expectEqual(1, (try f.ran("claude", "-p")).len);
}

test "claude code forks the session from a link to its transcript without tools or a saved session" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.agent("claude", try f.fmt(
        "p=\"{s}/$(pwd | sed 's/[^a-zA-Z0-9]/-/g')\"\nreadlink \"$p/s1.jsonl\" > \"$n/link\"\ncp copy.json \"$n/left\"\n{s}",
        .{ try f.projects(), ANSWERS },
    ));
    try testing.expectEqualDeep(Outcome{ .answer = "いま: `sleep 25` を実行中" }, try f.ask("s1"));
    const r = try f.only("claude", "-p");
    try expectArgs(&.{
        "-p",
        "いまの様子は？",
        "--resume",
        "s1",
        "--fork-session",
        "--no-session-persistence",
        "--tools",
        "",
        "--model",
        "claude-opus-5-5",
        "--effort",
        "low",
        "--output-format",
        "json",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--settings",
        "{\"disableAllHooks\":true}",
    }, r.args);
    try testing.expectEqualStrings("", try f.read(r.dir, "stdin"));
    try testing.expectEqualStrings(try f.copiesDir(), std.fs.path.dirname(r.cwd).?);
    try testing.expectEqualStrings(try f.transcriptFile(), std.mem.trimEnd(u8, try f.read(r.dir, "link"), "\n"));
    const a = f.arena.allocator();
    const project = try ask_copy.projectOf(a, r.cwd, f.claude_dir);
    try testing.expectEqualStrings(try f.fmt("{{\"claudeProject\":\"{s}\"}}", .{project}), try f.read(r.dir, "left"));
    try f.expectNothingLeft();
}

test "claude code answers with the model and the effort asked for and a question is never an option" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try f.agent("claude", ANSWERS);
    _ = try f.askWith("s1", "--dangerously-skip-permissions", .{ .model = "haiku", .effort = "high" });
    const r = try f.only("claude", "-p");
    try testing.expectEqualStrings("\n--dangerously-skip-permissions", r.args[1]);
    try expectArgs(&.{ "--model", "haiku", "--effort", "high" }, r.args[8..12]);
    try testing.expectEqualDeep(say(ask_copy.BAD_MODEL), try f.askWith("s1", "x", .{ .model = "a b", .effort = "low" }));
    try testing.expectEqualDeep(say(ask_copy.BAD_MODEL), try f.askWith("s1", "x", .{ .model = "--x", .effort = "low" }));
    try testing.expectEqualDeep(say(ask_copy.BAD_EFFORT), try f.askWith("s1", "x", .{ .model = "haiku", .effort = "--x" }));
    try testing.expectEqual(@as(usize, 1), (try f.ran("claude", "-p")).len);
}

test "codex forks the session by its id, ephemeral, in a read-only sandbox and without tools" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    const a = f.arena.allocator();
    try f.codexAgent("[]", "cat > \"$n/stdin\"; echo 'いま: テストを実行中'");
    try testing.expectEqualDeep(Outcome{ .answer = "いま: テストを実行中" }, try f.ask("c1"));
    const r = try f.only("codex", "exec");
    var off: std.ArrayList([]const u8) = .empty;
    for ([_][]const u8{
        "features.shell_tool=false",    "features.unified_exec=false",   "features.view_image=false",
        "features.apps=false",          "features.browser_use=false",    "features.browser_use_external=false",
        "features.computer_use=false",  "features.in_app_browser=false", "features.image_generation=false",
        "features.multi_agent=false",   "features.multi_agent_v2=false", "features.plugins=false",
        "features.remote_plugin=false", "features.tool_suggest=false",   "features.skill_search=false",
        "features.goals=false",         "features.sleep_tool=false",     "features.code_mode_host=false",
        "features.hooks=false",         "agents.enabled=false",          "tools.experimental_request_user_input.enabled=false",
        "web_search=\"disabled\"",
    }) |c| try off.appendSlice(a, &.{ "-c", c });
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(a, &.{ "exec", "fork", "c1", "いまの様子は？", "--ephemeral", "--skip-git-repo-check", "-c", "sandbox_mode=\"read-only\"", "-c", "approval_policy=\"never\"" });
    try args.appendSlice(a, off.items);
    try expectArgs(args.items, r.args);
    try testing.expectEqualStrings("", try f.read(r.dir, "stdin"));
    try testing.expectEqualStrings(try f.copiesDir(), std.fs.path.dirname(r.cwd).?);
    try f.expectNothingLeft();

    try args.appendSlice(a, &.{ "-c", "model=\"gpt-6.2\"" });
    try expectArgs(args.items, try codex.arguments(a, "いまの様子は？", "c1", "gpt-6.2", &.{}));
    const list = try f.only("codex", "mcp");
    var listing: std.ArrayList([]const u8) = .empty;
    try listing.appendSlice(a, &.{ "mcp", "list", "--json" });
    try listing.appendSlice(a, off.items);
    try expectArgs(listing.items, list.args);
    try testing.expectEqualStrings(r.cwd, list.cwd);
}

test "codex runs without the person's mcp servers or not at all" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    try f.codexAgent("[{\"name\":\"docs\",\"enabled\":true},{\"name\":\"a.b\"}]", "echo ok");
    try testing.expectEqualDeep(Outcome{ .answer = "ok" }, try f.ask("c1"));
    const r = try f.only("codex", "exec");
    try expectArgs(&.{ "-c", "mcp_servers={\"docs\"={enabled=false},\"a.b\"={enabled=false}}" }, r.args[54..]);
    try f.codexAgent("not JSON", "echo ok");
    try testing.expect(try f.ask("c1") == .log);
    try testing.expectEqual(@as(usize, 1), (try f.ran("codex", "exec")).len);
    try f.expectNothingLeft();
}

test "antigravity forks the session over acp, refuses every permission and goes on" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    const a = f.arena.allocator();
    const asks = try std.mem.concat(a, u8, &.{
        \\echo '{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{"sessionId":"f1","options":[{"optionId":"allow","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'
        \\IFS= read -r reply; printf '%s\n' "$reply" >> "$n/replies"
        \\echo '{"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{"sessionId":"f1","options":[{"optionId":"allow","kind":"allow_once"}]}}'
        \\IFS= read -r reply; printf '%s\n' "$reply" >> "$n/replies"
        \\
        ,
        CHUNKS,
    });
    try f.agy(try f.brain(), "", asks);
    try testing.expectEqualDeep(Outcome{ .answer = "いま: sleep 25 の完了待ち" }, try f.ask("a1"));
    const acp = try f.only("agy", "acp");
    try expectArgs(&.{"acp"}, acp.args);
    try testing.expectEqualStrings(try f.copiesDir(), std.fs.path.dirname(acp.cwd).?);
    var sent: std.ArrayList(json.Value) = .empty;
    var lines = std.mem.tokenizeScalar(u8, try f.read(acp.dir, "stdin"), '\n');
    while (lines.next()) |l| {
        const m = try json.parse(a, l);
        if (m.get("method") != null) try sent.append(a, m);
    }
    const methods = [_][]const u8{ "initialize", "session/fork", "session/set_config_option", "session/prompt" };
    try testing.expectEqual(methods.len, sent.items.len);
    for (methods, sent.items) |want, m| try testing.expectEqualStrings(want, m.get("method").?.string);
    const params = struct {
        fn of(al: Allocator, m: json.Value) ![]const u8 {
            return json.stringifyAlloc(al, m.get("params").?);
        }
    }.of;
    try testing.expectEqualStrings("{\"fs\":{\"readTextFile\":false,\"writeTextFile\":false},\"terminal\":false}", try json.stringifyAlloc(a, sent.items[0].get("params").?.get("clientCapabilities").?));
    try testing.expectEqualStrings(try f.fmt("{{\"sessionId\":\"a1\",\"cwd\":\"{s}\",\"mcpServers\":[]}}", .{acp.cwd}), try params(a, sent.items[1]));
    try testing.expectEqualStrings("{\"sessionId\":\"f1\",\"configId\":\"model\",\"value\":\"gemini-b\"}", try params(a, sent.items[2]));
    try testing.expectEqualStrings("{\"sessionId\":\"f1\",\"prompt\":[{\"type\":\"text\",\"text\":\"いまの様子は？\"}]}", try params(a, sent.items[3]));
    try testing.expectEqualStrings(
        "{\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"no\"}}}\n" ++
            "{\"jsonrpc\":\"2.0\",\"id\":100,\"result\":{\"outcome\":{\"outcome\":\"cancelled\"}}}\n",
        try f.read(acp.dir, "replies"),
    );
    try expectArgs(&.{ "conversations", "clean", "--yes", "f1" }, (try f.only("agy", "conversations")).args);
    try f.expectNothingLeft();
}

test "a copy runs with the account of its session and its conversation is removed with it" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    f.agy_account = ACCOUNT;
    const a = f.arena.allocator();
    try fs.makeDirs(io, try f.fmt("{s}/accounts/antigravity/{s}", .{ f.dir, ACCOUNT }), 0o755);
    try f.agy("$HOME/.gemini/antigravity-cli/brain", "", CHUNKS);
    // canAskCopy: the session can be run.
    var why: Why = .{};
    _ = try session_run.sessionRunnable(f.host().run, a, "a1", &why);
    try testing.expectEqualDeep(Outcome{ .answer = "いま: sleep 25 の完了待ち" }, try f.ask("a1"));
    const home = (try f.env(try f.only("agy", "acp"), "HOME")).?;
    try testing.expect(std.mem.endsWith(u8, home, ACCOUNT));
    try testing.expectEqualStrings(home, (try f.env(try f.only("agy", "conversations"), "HOME")).?);
    const brain = try f.fmt("{s}/.gemini/antigravity-cli/brain", .{home});
    try testing.expect(fs.exists(io, brain));
    try expectNames(&.{}, try listed(a, brain));
    try f.expectNothingLeft();
}

test "nothing is left when the time is up" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    try f.agent("claude", HANGS);
    try f.agy(try f.brain(), "", HANGS);
    // 10 "seconds" of 300 ms each: less than 10 was asked for.
    f.copies.second_ms.store(300, .seq_cst);
    for ([_][]const u8{ "s1", "a1" }) |id| {
        try testing.expectEqualDeep(say("10 秒のうちに答えが返らなかったので、止めました。"), try f.askWith(id, "x", .{ .timeout_ms = 1000 }));
        try f.expectNothingLeft();
    }
}

test "nothing is left when it is stopped or no longer waited for" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    const a = f.arena.allocator();
    try f.agent("claude", HANGS);
    try f.agy(try f.brain(), "", HANGS);
    for ([_][3][]const u8{ .{ "s1", "claude", "-p" }, .{ "a1", "agy", "acp" } }) |x| {
        var asked = try Asking.start(&f, x[0]);
        try f.untilHanging(x[1], x[2], 1);
        asked.stop.set();
        try asked.expect(say(ask_copy.STOPPED));
        try f.expectNothingLeft();

        // Nobody waits for the answer.
        asked = try Asking.start(&f, x[0]);
        try f.untilHanging(x[1], x[2], 2);
        try testing.expectError(error.Canceled, asked.future.cancel(io));
        asked.arena.deinit();
        for (0..1500) |_| {
            if (f.copies.running.load(.seq_cst) == 0) break;
            try io.sleep(.fromMilliseconds(20), .awake);
        }
        try expectNames(&.{}, try listed(a, try f.copiesDir()));
        try f.expectNothingLeft();
    }
    try testing.expectEqual(@as(usize, 2), (try f.ran("agy", "conversations")).len);

    // gasho-daemon ends.
    const asked = try Asking.start(&f, "s1");
    try f.untilHanging("claude", "-p", 3);
    f.copies.stopAll();
    try f.expectNothingLeft();
    try asked.expect(say(ask_copy.STOPPED));
    try testing.expectEqualDeep(say(ask_copy.STOPPED), try f.ask("s1"));
    try testing.expectEqual(@as(usize, 3), (try f.ran("claude", "-p")).len);
}

test "a fork antigravity makes while it is being stopped is removed too" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    try f.agy(try f.brain(), "touch \"$n/forking\"; sleep 1", CHUNKS);
    const asked = try Asking.start(&f, "a1");
    for (0..1500) |_| {
        const all = try f.ran("agy", "acp");
        if (all.len > 0 and fs.exists(io, try f.fmt("{s}/forking", .{all[0].dir}))) break;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    asked.stop.set();
    try asked.expect(say(ask_copy.STOPPED));
    try expectArgs(&.{ "conversations", "clean", "--yes", "f1" }, (try f.only("agy", "conversations")).args);
    try f.expectNothingLeft();
}

test "eight copies run at once and the others wait for their turn within their time" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const go = try f.path("go");
    try f.agent("claude", try f.fmt("while [ ! -e '{s}' ]; do sleep 0.05; done\n{s}", .{ go, ANSWERS }));
    var asked: [9]*Asking = undefined;
    for (&asked) |*x| x.* = try Asking.start(&f, "s1");
    for (0..1500) |_| {
        if ((try f.ran("claude", "-p")).len == 8) break;
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    try io.sleep(.fromMilliseconds(300), .awake);
    try testing.expectEqual(@as(usize, 8), (try f.ran("claude", "-p")).len);
    try fs.write(io, go, "", .{});
    for (asked) |x| try x.expect(.{ .answer = "いま: `sleep 25` を実行中" });
    try testing.expectEqual(@as(usize, 9), (try f.ran("claude", "-p")).len);
    try f.expectNothingLeft();

    f.copies.taken.store(8, .seq_cst);
    f.copies.second_ms.store(1, .seq_cst);
    try testing.expectEqualDeep(say("90 秒のうちに答えが返らなかったので、止めました。"), try f.ask("s1"));
    try testing.expectEqual(@as(usize, 9), (try f.ran("claude", "-p")).len);
    f.copies.taken.store(0, .seq_cst);
}

fn leave(f: *Fixture, dir: []const u8, left: []const u8) !void {
    try fs.makeDirs(io, dir, 0o755);
    try fs.write(io, try f.fmt("{s}/lock", .{dir}), "", .{});
    try fs.write(io, try f.fmt("{s}/copy.json", .{dir}), left, .{});
}

test "the clean-up of another gasho-daemon leaves what runs, and removes what one that ended left" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    const a = f.arena.allocator();
    try f.agent("claude", HANGS);
    try f.agy(try f.brain(), "", HANGS);
    const other = try ask_copy.AskCopies.create(gpa, io, try f.path("plugin-data"));
    defer other.destroy();
    const claude_asked = try Asking.start(&f, "s1");
    const agy_asked = try Asking.start(&f, "a1");
    try f.untilHanging("claude", "-p", 1);
    try f.untilHanging("agy", "acp", 1);
    try other.sweep(f.host());
    try testing.expectEqual(@as(usize, 2), (try listed(a, try f.copiesDir())).len);
    claude_asked.stop.set();
    agy_asked.stop.set();
    try claude_asked.expect(say(ask_copy.STOPPED));
    try agy_asked.expect(say(ask_copy.STOPPED));
    try f.expectNothingLeft();

    // What a killed gasho-daemon leaves: the folder unlocked, the link and the conversation.
    const dir = try f.fmt("{s}/{s}", .{ try f.copiesDir(), LEFT_BEFORE[0] });
    const project = try ask_copy.projectOf(a, dir, f.claude_dir);
    try fs.makeDirs(io, project, 0o755);
    try Io.Dir.cwd().symLink(io, try f.transcriptFile(), try f.fmt("{s}/s1.jsonl", .{project}), .{});
    try fs.makeDirs(io, try f.fmt("{s}/f1", .{try f.brain()}), 0o755);
    try leave(&f, dir, try f.fmt("{{\"claudeProject\":\"{s}\",\"agyConversation\":\"f1\",\"agyAccount\":\"home\"}}", .{project}));
    try f.agent("agy", "");
    const before = (try f.ran("agy", "conversations")).len;
    try other.sweep(f.host());
    try testing.expectEqual(before + 1, (try f.ran("agy", "conversations")).len);
    try f.expectNothingLeft();
}

test "the clean-up at the start removes only what has the shape of a copy's" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    const a = f.arena.allocator();
    try f.agent("agy", "");
    var dirs: [5][]const u8 = undefined;
    for (LEFT_BEFORE, &dirs) |name, *d| d.* = try f.fmt("{s}/{s}", .{ try f.copiesDir(), name });
    const project = try ask_copy.projectOf(a, dirs[0], f.claude_dir);
    try fs.makeDirs(io, try f.fmt("{s}/memory", .{project}), 0o755);
    try Io.Dir.cwd().symLink(io, try f.transcriptFile(), try f.fmt("{s}/s1.jsonl", .{project}), .{});
    for ([_][]const u8{ "f9", "a1" }) |c| try fs.makeDirs(io, try f.fmt("{s}/{s}", .{ try f.brain(), c }), 0o755);
    try leave(&f, dirs[0], try f.fmt("{{\"claudeProject\":\"{s}\",\"agyConversation\":\"f9\"}}", .{project}));
    try leave(&f, dirs[1], try f.fmt("{{\"claudeProject\":\"{s}/-work-app\",\"agyConversation\":\"../a1\"}}", .{try f.projects()}));
    try leave(&f, dirs[2], "{\"agyConversation\":\"a1\"}");
    try fs.makeDirs(io, dirs[3], 0o755);
    try fs.makeDirs(io, dirs[4], 0o755);
    try fs.write(io, try f.fmt("{s}/notes.txt", .{dirs[4]}), "", .{});
    try fs.makeDirs(io, try f.fmt("{s}/notes", .{try f.copiesDir()}), 0o755);

    try f.copies.sweep(f.host());
    try expectNames(&.{ LEFT_BEFORE[4], "notes" }, try listed(a, try f.copiesDir()));
    try expectNames(&.{"-work-app"}, try listed(a, try f.projects()));
    try testing.expectEqualStrings(TRANSCRIPT, try fs.readFile(a, io, try f.transcriptFile()));
    try expectNames(&.{"a1"}, try listed(a, try f.brain()));
    try expectArgs(&.{ "conversations", "clean", "--yes", "f9" }, (try f.only("agy", "conversations")).args);
}

test "a copy's folder is no session's, and its link is not the session's transcript" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const a = f.arena.allocator();
    try f.agent("claude", HANGS);
    const asked = try Asking.start(&f, "s1");
    try f.untilHanging("claude", "-p", 1);
    const r = try f.only("claude", "-p");
    try testing.expect(try f.copies.holds(a, r.cwd));
    try testing.expect(!try f.copies.holds(a, "/work/app"));
    try testing.expectEqual(@as(usize, 2), (try listed(a, try f.projects())).len);
    try testing.expectEqualStrings(try f.transcriptFile(), (try transcript.findTranscript(a, io, f.claude_dir, "s1")).?);
    asked.stop.set();
    try asked.expect(say(ask_copy.STOPPED));
    try f.expectNothingLeft();
}

test "claude code says why it gave no answer and leaves nothing" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    try testing.expectEqualDeep(say("Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。"), try f.ask("s1"));
    for ([_][2][]const u8{
        .{ "echo '{\"type\":\"result\",\"is_error\":true,\"result\":\"Not logged in · Please run /login\"}'; exit 1", "このマシンの Claude Code にログインしてから、もう一度覗いてください（claude を開いて /login）。" },
        .{ "echo 'No conversation found with session ID: s1' >&2; exit 1", "覗けませんでした（No conversation found with session ID: s1）。" },
        .{ "echo '{\"type\":\"result\",\"is_error\":true,\"result\":\"5-hour limit reached\"}'; exit 1", "覗けませんでした（5-hour limit reached）。" },
        .{ "exit 1", "覗けませんでした。" },
        .{ "echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"\"}'", "Claude Code が何も答えませんでした。" },
    }) |x| {
        try f.agent("claude", x[0]);
        try testing.expectEqualDeep(say(x[1]), try f.ask("s1"));
        try f.expectNothingLeft();
    }
    // No transcript: nothing runs.
    const before = (try f.ran("claude", "-p")).len;
    try testing.expectEqualDeep(say("このセッションの会話の記録が見つかりません。"), try f.ask("s9"));
    try testing.expectEqual(before, (try f.ran("claude", "-p")).len);
    try f.expectNothingLeft();
}

test "codex says why it gave no answer" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    try testing.expectEqualDeep(say("Codex が見つかりません（gasho-daemon の GASHO_CODEX_BIN）。"), try f.ask("c1"));
    for ([_][2][]const u8{
        .{ "printf 'Reading prompt\\nERROR: unexpected status 401 Unauthorized\\nbye\\n' >&2; exit 1", "このマシンの Codex にログインしてから、もう一度覗いてください（codex login）。" },
        .{ "printf 'error: no such thread\\nbye\\n' >&2; exit 1", "覗けませんでした（error: no such thread）。" },
        .{ "exit 1", "覗けませんでした。" },
        .{ "exit 0", "Codex が何も答えませんでした。" },
    }) |x| {
        try f.codexAgent("[]", x[0]);
        try testing.expectEqualDeep(say(x[1]), try f.ask("c1"));
        try f.expectNothingLeft();
    }
}

test "antigravity says why it gave no answer and leaves nothing" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.others = true;
    try testing.expectEqualDeep(say("Antigravity (agy) が見つかりません（gasho-daemon の GASHO_AGY_BIN）。"), try f.ask("a1"));
    const brain = try f.brain();
    const answer = struct {
        fn of(fx: *Fixture, what: []const u8) ![]const u8 {
            return fx.fmt("echo '{{\"jsonrpc\":\"2.0\",\"id\":'$id',{s}}}'", .{what});
        }
    }.of;
    for ([_][2][]const u8{
        .{ try answer(&f, "\"error\":{\"code\":-32000,\"message\":\"Authentication required\"}"), "このマシンの Antigravity にログインしてから、もう一度覗いてください（agy login）。" },
        .{ try answer(&f, "\"error\":{\"code\":-32603,\"message\":\"boom\"}"), "覗けませんでした（boom）。" },
        .{ try answer(&f, "\"result\":{\"stopReason\":\"cancelled\"}"), "Antigravity が答えるのを止めました。" },
        .{ try answer(&f, "\"result\":{\"stopReason\":\"end_turn\"}"), "Antigravity が何も答えませんでした。" },
        .{ "echo 'panic: x' >&2; exit 2", "Antigravity が答える前に終わりました（panic: x）。" },
        .{ "exit 2", "Antigravity が答える前に終わりました（終了コード 2）。" },
    }) |x| {
        try f.agy(brain, "", x[0]);
        try testing.expectEqualDeep(say(x[1]), try f.ask("a1"));
        try f.expectNothingLeft();
    }
}

// 4rtofl/Gasho.Daemon#469: a CLI, and a child of it that holds none of its output, which both ignore SIGTERM.
test "an agent that ignores SIGTERM does not outlive gasho-daemon" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const stubborn = "i=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";
    try f.agent("claude", "trap '' TERM\n(" ++ stubborn ++ ") </dev/null >/dev/null 2>&1 & echo $! > \"$n/child\"\ntouch \"$n/hangs\"\n" ++ stubborn);
    const asked = try Asking.start(&f, "s1");
    try f.untilHanging("claude", "-p", 1);
    const r = try f.only("claude", "-p");
    const started = Io.Clock.awake.now(io);
    f.copies.stopAll();
    try testing.expect(started.untilNow(io, .awake).nanoseconds < 10 * std.time.ns_per_s);
    for ([_][]const u8{ "pid", "child" }) |file| {
        const pid = try std.fmt.parseInt(std.posix.pid_t, std.mem.trim(u8, try f.read(r.dir, file), " \n"), 10);
        try untilGone(pid, 50);
    }
    try asked.expect(say(ask_copy.STOPPED));
    try f.expectNothingLeft();
}
