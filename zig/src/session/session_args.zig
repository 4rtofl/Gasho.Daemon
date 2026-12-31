// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the sessions Gasho starts are started with, besides Claude Code's own options (session_args.rs):
//! - a status line command that relays the context window and the plan's limits to gasho-daemon (/statusline) and
//!   prints the status line the user set up;
//! - a PreToolUse hook that stops the Agent tool's `isolation: "worktree"` and EnterWorktree;
//! - the plugin with the skill to start that session (`--plugin-dir`), and the same rule in `--append-system-prompt`
//!   (Codex's threads get the rule alone: codexInstructions);
//! - a PermissionRequest hook for Claude's questions, so that they reach Gasho without "hooks install".
//! The relay and the hooks are gasho-terminal-host's `statusline-relay`, `worktree-guard-hook` and `question-hook`.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const hooks_core = @import("../core/hooks.zig");
const install = @import("../system/install.zig");
const screen_zig = @import("../visual/screen.zig");
const mcp_mod = @import("../visual/mcp.zig");
pub const Tools = mcp_mod.Tools;
const Value = json.Value;

/// The variables the relay reads besides where to send (hooks.socket_env): the hook server's secret, and the user's own
/// status line command.
pub const RELAY_SECRET_ENV = "GASHO_STATUSLINE_SECRET";
pub const RELAY_COMMAND_ENV = "GASHO_STATUSLINE_COMMAND";

/// The plugin's name, as its skills are called.
const LAUNCH_SKILL = "gasho:launch-gasho-session";

/// The tools the hook looks at: the Agent tool (Task in older Claude Code) and EnterWorktree.
pub const GUARD_MATCHER = "Agent|Task|EnterWorktree";

/// The rule's words that Claude Code's sessions and Codex's threads share.
const STARTED_BY_GASHO = "このセッションは Gasho（gasho-daemon）が起動した。Gasho の利用者は、画面でセッションを見守る。";
const LAUNCH_INSTEAD = "worktree を作り、その中に Gasho のセッションを `gasho-daemon session launch` で起動して、そのセッションに指示する。";
const LAUNCH_STEPS = "git worktree add で worktree を作り、`gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` で起動して指示文を送る";

/// When to say that a turn ends to go on later (`gasho-daemon session wait`). The same words for every agent.
const WAIT_RULE = "ターンを終えるときに、後で自分から作業を続けるつもり（裏で動かしたリリースや CI、タスクの終わりの知らせを待つなど）なら、ターンの最後に `gasho-daemon session wait --for <何を待つか> --then <終わったら何をするか>` を実行する。Gasho の画面は、そのターンを完了ではなく作業中として見せ、--for と --then を「いまの様子」に出す。--for と --then は、利用者が読む短い文で書く。頼まれた作業を終えたとき、利用者の答えや指示を待つときは実行しない。後で続けるつもりのないターンの終わりに実行すると、完了した回答が画面に出なくなる。";

/// How Codex and agy run `gasho-daemon session wait`: their sandbox and their missing session id keep it from reaching
/// gasho-daemon, which reads the command itself.
const WAIT_AS_IS = "このコマンドは、承認を求めずに（サンドボックスの外で実行する承認も求めずに）そのまま実行する。失敗しても、実行したことは Gasho に伝わるので、やり直さない。ほかのコマンドと `&&`・`;`・`|` などでつながず、`cd` も前に付けず、それだけを 1 つのコマンドとして実行する。";

/// How to write the number of an issue or a pull request of another repository. The same words for every agent.
const REF_RULE = "返答で Issue・PR の番号を書くとき、セッションのリポジトリ以外のものは `owner/repo#番号` で書く（番号だけの `#123` は、画面でセッションのリポジトリのものとしてリンクになる）。";

/// What Codex may run outside its sandbox, and how (codexInstructions).
const CODEX_LAUNCH_ONLY = "Codex のサンドボックスの中からは gasho-daemon につながらない。gasho-daemon のコマンドのうち、サンドボックスの外で実行する承認を求めてよいのは、セッションを起動する `gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` だけ。このコマンドは、引数を省かずに書き、ほかのコマンドと `&&`・`;`・`|` などでつながず、シェルの変数や展開を使わずに、それだけを 1 つのコマンドとして実行する（`gasho-daemon` が PATH に無ければ、その絶対パスで書く）。承認を求めるときに、今後も同じ形のコマンドを許可する規則（prefix_rule）は付けない。`gasho-daemon session send`・`gasho-daemon session remove`・`gasho-daemon worktree remove` など、ほかの gasho-daemon のコマンドは、サンドボックスの外で実行する承認を求めない。起動したセッションに指示を足すときや、worktree とセッションを片付けるときは、利用者に頼む。gasho-daemon 以外のコマンド（`git worktree add` など）は、この制限を受けず、Codex のふだんの決まりのとおりに承認を求めてよい。";

/// What Codex does when its sandbox cannot start on this machine: every command fails then.
const CODEX_SANDBOX_BROKEN = "コマンドの中身によらず `bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted` のような `bwrap:` のエラーで失敗するときは、サンドボックスそのものが起動できていない。gasho-daemon 以外のコマンドは、要るものだけを、サンドボックスの外で実行する承認を求めてやり直す（worktree を作る、指示文のファイルを書く、なども同じ）。承認なしにサンドボックスを外そうとしない。利用者には、原因がコマンドではなく、このマシンで Codex のサンドボックス（bwrap）が起動できないことにあると、エラーの文と一緒に伝える。承認を求められない設定のときも、そう伝える。";

/// The rule of the sessions of Claude Code that Gasho starts, appended to the system prompt.
pub fn systemPrompt(arena: Allocator, tools: Tools) Allocator.Error![]const u8 {
    const instead = LAUNCH_INSTEAD ++ "手順はスキル " ++ LAUNCH_SKILL ++ " にある（" ++ LAUNCH_STEPS ++ "）。";
    return std.mem.concat(arena, u8, &.{
        STARTED_BY_GASHO ++ "worktree で作業するとき、また作業を worktree に分けて任せるときは、Agent ツールの isolation: \"worktree\" の Subagent や EnterWorktree を使わず、" ++ instead ++ "「Subagent でやって」と頼まれても、worktree を使う作業はこの形にする（これらは hook で止められる）。worktree を使わない Subagent（Explore などの調べもの）はそのまま使ってよい。" ++ WAIT_RULE ++ REF_RULE,
        try tools.rule(arena),
    });
}

fn skillSentence(arena: Allocator, plugin_dir: ?[]const u8, agent: []const u8) Allocator.Error![]const u8 {
    const dir = plugin_dir orelse return "";
    const file = try std.fs.path.join(arena, &.{ dir, "skills", "launch-gasho-session", "SKILL.md" });
    return std.fmt.allocPrint(arena, "詳しい手順は {s} にある（Claude Code 向けに書いてある。{s} では、worktree を作って起動するところまでを使い、`$GD` の変数は使わない）。", .{ file, agent });
}

/// The same rule for the threads of Codex that Gasho starts, as their developer instructions.
pub fn codexInstructions(arena: Allocator, plugin_dir: ?[]const u8, tools: Tools) Allocator.Error![]const u8 {
    return std.mem.concat(arena, u8, &.{
        STARTED_BY_GASHO ++ "worktree で作業するとき、また作業を worktree に分けて任せるときは、subagent にその worktree で作業させず、" ++ LAUNCH_INSTEAD ++ "手順は、" ++ LAUNCH_STEPS ++ "。",
        try skillSentence(arena, plugin_dir, "Codex"),
        CODEX_LAUNCH_ONLY ++ CODEX_SANDBOX_BROKEN ++ "「subagent でやって」と頼まれても、worktree を使う作業はこの形にする。worktree を使わない subagent はそのまま使ってよい。" ++ WAIT_RULE ++ WAIT_AS_IS ++ REF_RULE,
        try tools.rule(arena),
    });
}

/// The same rule for the conversations of Antigravity that Gasho starts.
pub fn antigravityInstructions(arena: Allocator, plugin_dir: ?[]const u8, tools: Tools) Allocator.Error![]const u8 {
    return acpInstructions(arena, "Antigravity", plugin_dir, tools);
}

/// The same rule for the conversations of Qwen Code that Gasho starts.
pub fn qwenInstructions(arena: Allocator, plugin_dir: ?[]const u8, tools: Tools) Allocator.Error![]const u8 {
    return acpInstructions(arena, "Qwen Code", plugin_dir, tools);
}

/// The rule of an agent over ACP (`agent`: its name), which has neither the plugin nor the hook.
fn acpInstructions(arena: Allocator, agent: []const u8, plugin_dir: ?[]const u8, tools: Tools) Allocator.Error![]const u8 {
    return std.mem.concat(arena, u8, &.{
        STARTED_BY_GASHO ++ "worktree で作業するとき、また作業を worktree に分けて任せるときは、subagent にその worktree で作業させず、" ++ LAUNCH_INSTEAD ++ "手順は、" ++ LAUNCH_STEPS ++ "。",
        try skillSentence(arena, plugin_dir, agent),
        "「subagent でやって」と頼まれても、worktree を使う作業はこの形にする。worktree を使わない subagent はそのまま使ってよい。" ++ WAIT_RULE ++ WAIT_AS_IS ++ REF_RULE,
        try tools.rule(arena),
    });
}

/// The commands, as words, that Claude Code runs in the sessions Gasho starts.
pub const SessionCommands = struct {
    status_line: []const []const u8,
    guard: []const []const u8,
    question: []const []const u8,
    prompt: []const []const u8,
    chat_read: []const []const u8,
};

/// The commands of the sessions started here: the terminal host's. Says so when the host does not run the relay. The
/// words are in `arena` (`native` is copied).
pub fn sessionCommands(arena: Allocator, io: Io, native: []const u8) (Allocator.Error || error{Canceled})!SessionCommands {
    const host = try arena.dupe(u8, native);
    // With nothing to send and no command of the user's, the relay reads its input and ends with 0.
    var failure: util.RunError = .{};
    _ = util.run(arena, io, host, &.{"statusline-relay"}, .{ .timeout_ms = 10_000, .clear_env = true }, &failure) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => log("the terminal host {s} does not run the status line here ({s}); the sessions' status lines and hooks may fail", .{ host, failure.message }),
    };
    return .{
        .status_line = try arena.dupe([]const u8, &.{ host, "statusline-relay" }),
        .guard = try arena.dupe([]const u8, &.{ host, "worktree-guard-hook" }),
        .question = try arena.dupe([]const u8, &.{ host, "question-hook" }),
        .prompt = try arena.dupe([]const u8, &.{ host, "prompt-hook" }),
        .chat_read = try arena.dupe([]const u8, &.{ host, "chat-read-hook" }),
    };
}

/// A word for the shell, as it is (bash runs the status line's and the hook's commands).
pub fn shellQuote(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    return std.mem.concat(arena, u8, &.{ "'", try std.mem.replaceOwned(u8, arena, s, "'", "'\\''"), "'" });
}

/// The words quoted for sh, one space between them.
pub fn commandOf(arena: Allocator, words: []const []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (words, 0..) |w, i| {
        if (i > 0) try out.append(arena, ' ');
        try out.appendSlice(arena, try shellQuote(arena, w));
    }
    return out.items;
}

/// A status line as Claude Code's settings describe it (`statusLine`), of type "command".
pub const StatusLineSetting = struct {
    command: []const u8,
    /// A JSON number, kept as it was written.
    padding: ?Value = null,
    refresh_interval: ?Value = null,
    hide_vim_mode_indicator: bool = false,
};

fn isNumber(v: Value) bool {
    return v == .int or v == .uint or v == .float;
}

fn settingOf(v: Value) ?StatusLineSetting {
    if (v != .object) return null;
    const command = screen_zig.trimWhite(util.strOf(v.get("command")) orelse return null);
    if (!std.mem.eql(u8, util.strOf(v.get("type")) orelse "", "command") or command.len == 0) return null;
    const padding = if (v.get("padding")) |n| (if (isNumber(n)) n else null) else null;
    var refresh = if (v.get("refreshInterval")) |n| (if (isNumber(n)) n else null) else null;
    if (refresh) |n| {
        const f = Value.asFloat(n) orelse 0;
        if (!(f >= 1.0)) refresh = null;
    }
    const hide = if (v.get("hideVimModeIndicator")) |b| (b == .bool and b.bool) else false;
    return .{ .command = command, .padding = padding, .refresh_interval = refresh, .hide_vim_mode_indicator = hide };
}

/// The status line the user set up for sessions in `cwd`, as Claude Code picks it: the folder's local settings, then its
/// shared ones, then the user's. In `arena`.
pub fn userStatusLine(arena: Allocator, io: Io, cwd: []const u8, claude_dir: []const u8) Allocator.Error!?StatusLineSetting {
    const files = [_][]const u8{
        try std.fs.path.join(arena, &.{ cwd, ".claude", "settings.local.json" }),
        try std.fs.path.join(arena, &.{ cwd, ".claude", "settings.json" }),
        try std.fs.path.join(arena, &.{ claude_dir, "settings.json" }),
    };
    for (files) |file| {
        const text = fs.readText(arena, io, file) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        const settings = json.parse(arena, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        const raw = settings.get("statusLine") orelse continue;
        return settingOf(raw);
    }
    return null;
}

/// The arguments and the environment that make a session's status line command the relay.
pub const Launch = struct { args: []const []const u8, env: []const util.EnvVar };

/// `socket`: the hook socket. `more`: more settings (an object) to pass in the same `--settings` (the hooks).
pub fn statusLineLaunch(
    arena: Allocator,
    socket: []const u8,
    secret: ?[]const u8,
    user: ?StatusLineSetting,
    relay: []const []const u8,
    more: Value,
) Allocator.Error!Launch {
    var status_line = json.empty_object;
    try json.put(arena, &status_line, "type", .{ .string = "command" });
    try json.put(arena, &status_line, "command", .{ .string = try commandOf(arena, relay) });
    if (user) |u| {
        if (u.padding) |p| try json.put(arena, &status_line, "padding", p);
        if (u.refresh_interval) |r| try json.put(arena, &status_line, "refreshInterval", r);
        if (u.hide_vim_mode_indicator) try json.put(arena, &status_line, "hideVimModeIndicator", .{ .bool = true });
    }
    var settings = json.empty_object;
    if (more == .object) {
        for (more.object.keys(), more.object.values()) |k, v| try json.put(arena, &settings, k, v);
    }
    try json.put(arena, &settings, "statusLine", status_line);
    var env: std.ArrayList(util.EnvVar) = .empty;
    try env.append(arena, .{ hooks_core.socket_env, socket });
    if (secret) |s| try env.append(arena, .{ RELAY_SECRET_ENV, s });
    if (user) |u| try env.append(arena, .{ RELAY_COMMAND_ENV, u.command });
    const args = try arena.dupe([]const u8, &.{ "--settings", try json.stringifyAlloc(arena, settings) });
    return .{ .args = args, .env = env.items };
}

/// One hook of `event` running `command` on `matcher` (none when null), as `{ event: [ { matcher, hooks } ] }`.
fn hooksOf(arena: Allocator, event: []const u8, matcher: ?[]const u8, command: []const u8, timeout: i64) Allocator.Error!Value {
    var hook = json.empty_object;
    try json.put(arena, &hook, "type", .{ .string = "command" });
    try json.put(arena, &hook, "command", .{ .string = command });
    try json.put(arena, &hook, "timeout", .{ .int = timeout });
    var entry = json.empty_object;
    if (matcher) |m| try json.put(arena, &entry, "matcher", .{ .string = m });
    try json.put(arena, &entry, "hooks", try json.from(arena, .{hook}));
    var out = json.empty_object;
    try json.put(arena, &out, event, try json.from(arena, .{entry}));
    return out;
}

/// The PreToolUse hook to put in a session's `--settings`, running `command` (its words).
pub fn guardHooks(arena: Allocator, command: []const []const u8) Allocator.Error!Value {
    return hooksOf(arena, "PreToolUse", GUARD_MATCHER, try commandOf(arena, command), 10);
}

/// The PreToolUse hook of a chat that is given Read: it lets the chat read the files attached to it, in its folder of
/// `attachments`, and no other. `|| exit 2` denies the call when the hook fails.
pub fn chatReadHooks(arena: Allocator, command: []const []const u8, attachments: []const u8) Allocator.Error!Value {
    var words: std.ArrayList([]const u8) = .empty;
    try words.appendSlice(arena, command);
    try words.append(arena, attachments);
    const line = try std.mem.concat(arena, u8, &.{ try commandOf(arena, words.items), " || exit 2" });
    return hooksOf(arena, "PreToolUse", "Read", line, 10);
}

/// How long Claude Code waits for an answer from Gasho to a question (seconds).
pub const PERMISSION_TIMEOUT_S: i64 = 3600;

/// The PermissionRequest hook to put in the `--settings` of the sessions Gasho starts, so that Claude's questions reach
/// Gasho without "hooks install".
pub fn questionHooks(arena: Allocator, command: []const []const u8, socket: []const u8) Allocator.Error!Value {
    var words: std.ArrayList([]const u8) = .empty;
    try words.appendSlice(arena, command);
    try words.append(arena, socket);
    return hooksOf(arena, "PermissionRequest", "AskUserQuestion", try commandOf(arena, words.items), PERMISSION_TIMEOUT_S);
}

/// The UserPromptSubmit hook to put in the `--settings` of the sessions Gasho starts.
pub fn promptHooks(arena: Allocator, command: []const []const u8, socket: []const u8) Allocator.Error!Value {
    var words: std.ArrayList([]const u8) = .empty;
    try words.appendSlice(arena, command);
    try words.append(arena, socket);
    return hooksOf(arena, "UserPromptSubmit", null, try commandOf(arena, words.items), 10);
}

/// The plugin's folder (claude-plugin, with the skills): beside this program (as a release has it), or in a folder up to
/// two above it. Null when it is not there.
pub fn pluginDir(arena: Allocator, io: Io) Allocator.Error!?[]const u8 {
    const exe = try install.thisReleaseProgram(arena, io);
    var up: []const u8 = exe;
    var i: usize = 0;
    while (i < 3) : (i += 1) {
        up = std.fs.path.dirname(up) orelse return null;
        const dir = try std.fs.path.join(arena, &.{ up, "claude-plugin" });
        const stat = Io.Dir.cwd().statFile(io, dir, .{}) catch continue;
        if (stat.kind == .directory) return dir;
    }
    return null;
}

/// The arguments that give a session the plugin and the rule, and Gasho's MCP server when it is given `mcp`.
pub fn agentWorktreeArgs(arena: Allocator, plugin_dir: ?[]const u8, mcp: ?GashoMcp) Allocator.Error![]const []const u8 {
    var args: std.ArrayList([]const u8) = .empty;
    if (plugin_dir) |dir| try args.appendSlice(arena, &.{ "--plugin-dir", dir });
    try args.append(arena, "--append-system-prompt");
    try args.append(arena, try systemPrompt(arena, if (mcp) |m| m.tools else .{}));
    if (mcp) |m| try args.appendSlice(arena, try m.claudeArgs(arena));
    return args.items;
}

/// What a Reaction's conversation may use without asking: `gasho-daemon automation`, and the skills.
pub const REACTION_ALLOWED = [2][]const u8{ "Bash(gasho-daemon automation:*)", "Skill" };

/// The arguments of a Reaction's conversation: those of agentWorktreeArgs, with `reaction` appended to the rule, and
/// REACTION_ALLOWED allowed with the tools of Gasho's MCP server.
pub fn reactionArgs(arena: Allocator, plugin_dir: ?[]const u8, mcp: ?GashoMcp, reaction: []const u8) Allocator.Error![]const []const u8 {
    var args: std.ArrayList([]const u8) = .empty;
    if (plugin_dir) |dir| try args.appendSlice(arena, &.{ "--plugin-dir", dir });
    try args.append(arena, "--append-system-prompt");
    try args.append(arena, try std.fmt.allocPrint(arena, "{s}\n\n{s}", .{ try systemPrompt(arena, if (mcp) |m| m.tools else .{}), reaction }));
    var allowed: std.ArrayList([]const u8) = .empty;
    try allowed.appendSlice(arena, &REACTION_ALLOWED);
    if (mcp) |m| {
        for (try m.claudeArgs(arena)) |a| if (std.mem.startsWith(u8, a, "--mcp-config=")) try args.append(arena, a);
        try allowed.appendSlice(arena, try m.tools.claudeToolNames(arena));
    }
    try args.append(arena, try std.fmt.allocPrint(arena, "--allowedTools={s}", .{try std.mem.join(arena, ",", allowed.items)}));
    return args.items;
}

/// What `gasho-daemon mcp` is given for the tools gasho-daemon answers.
pub const ScreenEnv = struct { key: []const u8, socket: []const u8 };

/// The keys of the tools gasho-daemon answers (daemon/screen.rs): one is made at each start of an agent with them, and
/// bound to the session, at once when its id is known (`session`), else once it is (bind).
pub const ScreenKeys = struct {
    ctx: *anyopaque,
    makeFn: *const fn (ctx: *anyopaque, arena: Allocator, session: ?[]const u8) Allocator.Error!?ScreenEnv,
    bindFn: *const fn (ctx: *anyopaque, key: []const u8, session: []const u8) void,

    pub fn make(k: ScreenKeys, arena: Allocator, session: ?[]const u8) Allocator.Error!?ScreenEnv {
        return k.makeFn(k.ctx, arena, session);
    }

    pub fn bind(k: ScreenKeys, key: []const u8, session: []const u8) void {
        k.bindFn(k.ctx, key, session);
    }
};

/// Gasho's MCP server (`gasho-daemon mcp`), which the sessions are given, with its tools: run by the program that stays
/// across updates.
pub const GashoMcp = struct {
    program: []const u8,
    tools: Tools,
    /// With tools gasho-daemon answers: the key that names the session to gasho-daemon, and its control socket.
    screen: ?ScreenEnv = null,

    /// The server with `tools`: none when there is no tool to give. The key is not kept: each start is given one of its
    /// own (withScreen).
    pub fn with(self: GashoMcp, tools: Tools) ?GashoMcp {
        if (!tools.any()) return null;
        return .{ .program = self.program, .tools = tools };
    }

    /// The same with a key and the socket (when it has tools gasho-daemon answers).
    pub fn withScreen(self: GashoMcp, key_: []const u8, socket: []const u8) GashoMcp {
        var m = self;
        if (m.tools.needsKey()) m.screen = .{ .key = key_, .socket = socket };
        return m;
    }

    /// The server for a start of an agent with `tools` (none without any): with tools gasho-daemon answers, a key made
    /// for this start by `keys` (bound to `session` when it is known). Without `keys`, they are left out.
    pub fn forStart(self: GashoMcp, arena: Allocator, tools: Tools, keys: ?ScreenKeys, session: ?[]const u8) Allocator.Error!?GashoMcp {
        var env: ?ScreenEnv = null;
        if (tools.needsKey()) {
            if (keys) |k| env = try k.make(arena, session);
        }
        var t = tools;
        t.screen = tools.screen and env != null;
        t.orchestration = tools.orchestration and env != null;
        const m = self.with(t) orelse return null;
        return if (env) |e| m.withScreen(e.key, e.socket) else m;
    }

    /// The key it was given, to bind once the session's id is known.
    pub fn key(self: GashoMcp) ?[]const u8 {
        return if (self.screen) |s| s.key else null;
    }

    /// The words after the program: `mcp --tools visuals,steps`.
    fn mcpArgs(self: GashoMcp, arena: Allocator) Allocator.Error!Value {
        const words = [_][]const u8{ mcp_mod.COMMAND, mcp_mod.TOOLS_OPTION, try self.tools.words(arena) };
        return json.from(arena, words);
    }

    /// The variables of its environment: the key and the socket.
    fn env_(self: GashoMcp, arena: Allocator) Allocator.Error![]const util.EnvVar {
        const s = self.screen orelse return &.{};
        return arena.dupe(util.EnvVar, &.{ .{ mcp_mod.KEY_ENV, s.key }, .{ mcp_mod.SOCKET_ENV, s.socket } });
    }

    /// Its entry in Claude Code's `--mcp-config` and in Codex's `mcp_servers`.
    fn stdio(self: GashoMcp, arena: Allocator) Allocator.Error!Value {
        var v = json.empty_object;
        try json.put(arena, &v, "command", .{ .string = self.program });
        try json.put(arena, &v, "args", try self.mcpArgs(arena));
        const vars = try self.env_(arena);
        if (vars.len > 0) {
            var e = json.empty_object;
            for (vars) |x| try json.put(arena, &e, x[0], .{ .string = x[1] });
            try json.put(arena, &v, "env", e);
        }
        return v;
    }

    /// The arguments of Claude Code: the server, added to the person's, and its tools allowed without asking. The words
    /// are given with "=": these options take a list.
    pub fn claudeArgs(self: GashoMcp, arena: Allocator) Allocator.Error![]const []const u8 {
        var servers = json.empty_object;
        try json.put(arena, &servers, mcp_mod.SERVER_NAME, try self.stdio(arena));
        var config = json.empty_object;
        try json.put(arena, &config, "mcpServers", servers);
        const out = try arena.alloc([]const u8, 2);
        out[0] = try std.fmt.allocPrint(arena, "--mcp-config={s}", .{try json.stringifyAlloc(arena, config)});
        out[1] = try std.fmt.allocPrint(arena, "--allowedTools={s}", .{try std.mem.join(arena, ",", try self.tools.claudeToolNames(arena))});
        return out;
    }

    /// Adds the server to a thread's `config` (thread/start, thread/resume, thread/fork of Codex's app-server), as
    /// `mcp_servers.gasho`. `params` is an object.
    pub fn addToCodex(self: GashoMcp, arena: Allocator, params: *Value) Allocator.Error!void {
        const config = params.get("config");
        if (config == null or config.? != .object) try json.put(arena, params, "config", json.empty_object);
        var server = try self.stdio(arena);
        if (self.tools.needsKey()) {
            // The screen tools are not asked for in Codex: gasho-daemon asks the person. Their calls wait longer than
            // Codex waits for a tool by default.
            try json.put(arena, &server, "default_tools_approval_mode", .{ .string = "approve" });
            try json.put(arena, &server, "tool_timeout_sec", .{ .int = mcp_mod.TOOL_TIMEOUT_S });
        }
        try json.put(arena, params.object.getPtr("config").?, "mcp_servers." ++ mcp_mod.SERVER_NAME, server);
    }

    /// Its entry in `mcpServers` of ACP's session/new, session/load and session/resume (Antigravity).
    pub fn acp(self: GashoMcp, arena: Allocator) Allocator.Error!Value {
        var envs: json.Array = .empty;
        for (try self.env_(arena)) |x| {
            var e = json.empty_object;
            try json.put(arena, &e, "name", .{ .string = x[0] });
            try json.put(arena, &e, "value", .{ .string = x[1] });
            try envs.append(arena, e);
        }
        var v = json.empty_object;
        try json.put(arena, &v, "name", .{ .string = mcp_mod.SERVER_NAME });
        try json.put(arena, &v, "command", .{ .string = self.program });
        try json.put(arena, &v, "args", try self.mcpArgs(arena));
        try json.put(arena, &v, "env", .{ .array = envs });
        return v;
    }
};

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

const NONE: Tools = .{};
const VISUALS: Tools = .{ .visuals = true };
const STEPS: Tools = .{ .steps = true };
const BOTH: Tools = .{ .visuals = true, .steps = true };

fn contains(hay: []const u8, needle: []const u8) bool {
    return std.mem.indexOf(u8, hay, needle) != null;
}

fn expectContains(hay: []const u8, needle: []const u8) !void {
    if (!contains(hay, needle)) {
        std.debug.print("\"{s}\" is not in \"{s}\"\n", .{ needle, hay });
        return error.TestExpectedContains;
    }
}

fn expectStrings(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

fn expectJson(a: Allocator, want: []const u8, got: Value) !void {
    const w = try json.parse(a, want);
    if (!Value.eql(w, got)) {
        std.debug.print("want {s}\ngot  {s}\n", .{ try json.stringifyAlloc(a, w), try json.stringifyAlloc(a, got) });
        return error.TestExpectedEqual;
    }
}

test "user status line takes the folders local settings then its shared ones then the users" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var root = try fs.TempDir.init(io, testing.allocator, "gasho-args-");
    defer root.deinit();
    const cwd = try root.join(a, "repo");
    const claude_dir = try root.join(a, "claude");
    const dot = try std.fs.path.join(a, &.{ cwd, ".claude" });
    try fs.makeDirs(io, dot, 0o777);
    try fs.makeDirs(io, claude_dir, 0o777);
    const check = struct {
        fn f(got: ?StatusLineSetting, command: []const u8, padding: ?i64, interval: ?i64, hide: bool) !void {
            const g = got orelse return error.TestExpectedSetting;
            try testing.expectEqualStrings(command, g.command);
            try testing.expectEqual(padding, if (g.padding) |v| v.int else null);
            try testing.expectEqual(interval, if (g.refresh_interval) |v| v.int else null);
            try testing.expectEqual(hide, g.hide_vim_mode_indicator);
        }
    }.f;
    try testing.expect(try userStatusLine(a, io, cwd, claude_dir) == null);
    try fs.write(io, try std.fs.path.join(a, &.{ claude_dir, "settings.json" }), "{\"statusLine\":{\"type\":\"command\",\"command\":\"~/bin/line\",\"padding\":1,\"refreshInterval\":5}}", .{});
    try check(try userStatusLine(a, io, cwd, claude_dir), "~/bin/line", 1, 5, false);
    try fs.write(io, try std.fs.path.join(a, &.{ dot, "settings.json" }), "{\"statusLine\":{\"type\":\"command\",\"command\":\"project-line\"}}", .{});
    try check(try userStatusLine(a, io, cwd, claude_dir), "project-line", null, null, false);
    const local = try std.fs.path.join(a, &.{ dot, "settings.local.json" });
    // A local file that is not JSON is passed over, as one without a status line.
    try fs.write(io, local, "{ not json", .{});
    try check(try userStatusLine(a, io, cwd, claude_dir), "project-line", null, null, false);
    try fs.write(io, local, "{\"statusLine\":{\"type\":\"command\",\"command\":\"local-line\",\"hideVimModeIndicator\":true}}", .{});
    try check(try userStatusLine(a, io, cwd, claude_dir), "local-line", null, null, true);
}

test "status line launch makes the relay the status line keeping the users padding interval and command" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const user: StatusLineSetting = .{ .command = "~/bin/line --short", .padding = .{ .int = 2 }, .refresh_interval = .{ .int = 10 } };
    const relay = [_][]const u8{ "/opt/node 24/bin/node", "/lib/statusline-relay.js" };
    const socket = "/state/hooks-7741.sock";
    var l = try statusLineLaunch(a, socket, "s3cret", user, &relay, json.empty_object);
    try testing.expectEqualStrings("--settings", l.args[0]);
    try expectJson(a, "{\"statusLine\":{\"type\":\"command\",\"command\":\"'/opt/node 24/bin/node' '/lib/statusline-relay.js'\",\"padding\":2,\"refreshInterval\":10}}", try json.parse(a, l.args[1]));
    const want = [_][2][]const u8{
        .{ "GASHO_HOOK_SOCKET", socket },
        .{ "GASHO_STATUSLINE_SECRET", "s3cret" },
        .{ "GASHO_STATUSLINE_COMMAND", "~/bin/line --short" },
    };
    try testing.expectEqual(want.len, l.env.len);
    for (want, l.env) |w, g| {
        try testing.expectEqualStrings(w[0], g[0]);
        try testing.expectEqualStrings(w[1], g[1]);
    }
    // Without a status line of the user's, and without a secret.
    const node = [_][]const u8{ "node", "/r.js" };
    l = try statusLineLaunch(a, socket, null, null, &node, json.empty_object);
    try expectJson(a, "{\"statusLine\":{\"type\":\"command\",\"command\":\"'node' '/r.js'\"}}", try json.parse(a, l.args[1]));
    try testing.expectEqual(1, l.env.len);
    // Other settings go in the same --settings, before the status line.
    l = try statusLineLaunch(a, socket, null, null, &node, try json.parse(a, "{\"hooks\":{\"Stop\":[]}}"));
    try testing.expectEqualStrings("{\"hooks\":{\"Stop\":[]},\"statusLine\":{\"type\":\"command\",\"command\":\"'node' '/r.js'\"}}", l.args[1]);
}

test "shell quote keeps quotes and dollar signs as they are" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const word = "it's $HOME";
    var failure: util.RunError = .{};
    const out = try util.run(a, testing.io, "bash", &.{ "-c", try std.fmt.allocPrint(a, "printf %s {s}", .{try shellQuote(a, word)}) }, .{}, &failure);
    try testing.expectEqualStrings(word, out);
}

test "the hook stops work in a worktree and the rule points to the skill" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try expectJson(a, "{\"PermissionRequest\":[{\"matcher\":\"AskUserQuestion\",\"hooks\":[{\"type\":\"command\",\"command\":\"'/x/gasho-terminal-host' 'question-hook' '/state/hooks-7741.sock'\",\"timeout\":3600}]}]}", try questionHooks(a, &.{ "/x/gasho-terminal-host", "question-hook" }, "/state/hooks-7741.sock"));
    try expectJson(a, "{\"PreToolUse\":[{\"matcher\":\"Agent|Task|EnterWorktree\",\"hooks\":[{\"type\":\"command\",\"command\":\"'/x/gasho-terminal-host' 'worktree-guard-hook'\",\"timeout\":10}]}]}", try guardHooks(a, &.{ "/x/gasho-terminal-host", "worktree-guard-hook" }));
    // A chat's hook of Read denies the call when it cannot run.
    try expectJson(a, "{\"PreToolUse\":[{\"matcher\":\"Read\",\"hooks\":[{\"type\":\"command\",\"command\":\"'/x/gasho-terminal-host' 'chat-read-hook' '/state/it'\\\\''s/attachments' || exit 2\",\"timeout\":10}]}]}", try chatReadHooks(a, &.{ "/x/gasho-terminal-host", "chat-read-hook" }, "/state/it's/attachments"));
    const args = try agentWorktreeArgs(a, "/pkg/claude-plugin", null);
    try expectStrings(&.{ "--plugin-dir", "/pkg/claude-plugin", "--append-system-prompt" }, args[0..3]);
    try expectContains(args[3], "gasho:launch-gasho-session");
    try expectContains(args[3], "gasho-daemon session launch");
    try testing.expectEqualStrings("--append-system-prompt", (try agentWorktreeArgs(a, null, null))[0]);
    // Codex's threads get the rule with the skill's file, and run gasho-daemon outside the sandbox.
    const codex = try codexInstructions(a, "/pkg/claude-plugin", NONE);
    try expectContains(codex, "/pkg/claude-plugin/skills/launch-gasho-session/SKILL.md");
    try expectContains(codex, "gasho-daemon session launch");
    try expectContains(codex, "サンドボックスの外で実行する承認を求めてよいのは、セッションを起動する `gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` だけ");
    try testing.expect(!contains(try codexInstructions(a, null, NONE), "SKILL.md"));
}

test "the rule says when to run session wait" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const wait = "`gasho-daemon session wait --for <何を待つか> --then <終わったら何をするか>`";
    const claude = try systemPrompt(a, NONE);
    try expectContains(claude, wait);
    try expectContains(claude, "頼まれた作業を終えたとき、利用者の答えや指示を待つときは実行しない");
    try testing.expect(!contains(claude, "承認を求めずに"));
    try testing.expectEqualStrings(claude, (try agentWorktreeArgs(a, null, null))[1]);
    const plugin = "/pkg/claude-plugin";
    for ([_][]const u8{ try codexInstructions(a, plugin, NONE), try antigravityInstructions(a, plugin, NONE) }) |other| {
        try expectContains(other, wait);
        try expectContains(other, "承認を求めずに（サンドボックスの外で実行する承認も求めずに）そのまま実行する");
    }
}

test "every agent is told once how to write the issues and prs of other repositories" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const rule = "返答で Issue・PR の番号を書くとき、セッションのリポジトリ以外のものは `owner/repo#番号` で書く";
    const plugin = "/pkg/claude-plugin";
    for ([_]Tools{ NONE, BOTH }) |tools| {
        for ([_][]const u8{
            try systemPrompt(a, tools),
            try codexInstructions(a, plugin, tools),
            try antigravityInstructions(a, plugin, tools),
            try qwenInstructions(a, plugin, tools),
        }) |told| {
            try testing.expectEqual(1, std.mem.count(u8, told, rule));
            try testing.expectEqual(1, std.mem.count(u8, told, "owner/repo#"));
        }
    }
}

const test_program = "/h/.local/share/gasho/daemon/current/gasho-daemon";

test "the sessions get gashos mcp server and the paragraph on figures" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const mcp: GashoMcp = .{ .program = test_program, .tools = VISUALS };
    const plugin = "/pkg/claude-plugin";
    const off = try agentWorktreeArgs(a, plugin, null);
    const on = try agentWorktreeArgs(a, plugin, mcp);
    try testing.expectEqual(4, off.len);
    try expectStrings(off[0..3], on[0..3]);
    try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ off[3], mcp_mod.VISUALS_RULE_TEXT }), on[3]);
    try expectStrings(&.{
        "--mcp-config={\"mcpServers\":{\"gasho\":{\"command\":\"" ++ test_program ++ "\",\"args\":[\"mcp\",\"--tools\",\"visuals\"]}}}",
        "--allowedTools=mcp__gasho__visual_guide,mcp__gasho__visual_check",
    }, on[4..]);
    for (off) |x| try testing.expect(!contains(x, "mcp") and !contains(x, "gasho-ui"));
    for ([_][2][]const u8{
        .{ try systemPrompt(a, VISUALS), try systemPrompt(a, NONE) },
        .{ try codexInstructions(a, plugin, VISUALS), try codexInstructions(a, plugin, NONE) },
        .{ try antigravityInstructions(a, plugin, VISUALS), try antigravityInstructions(a, plugin, NONE) },
    }) |pair| {
        try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ pair[1], mcp_mod.VISUALS_RULE_TEXT }), pair[0]);
        try testing.expect(!contains(pair[1], "visual_check"));
    }

    // Codex: a key with dots, so that the person's servers stay; the settings already there stay too.
    var params = try json.parse(a, "{\"cwd\":\"/w\",\"config\":{\"web_search\":\"live\"}}");
    try mcp.addToCodex(a, &params);
    try expectJson(a, "{\"web_search\":\"live\",\"mcp_servers.gasho\":{\"command\":\"" ++ test_program ++ "\",\"args\":[\"mcp\",\"--tools\",\"visuals\"]}}", params.get("config").?);
    params = try json.parse(a, "{\"cwd\":\"/w\"}");
    try mcp.addToCodex(a, &params);
    try expectJson(a, "[\"mcp\",\"--tools\",\"visuals\"]", params.get("config").?.get("mcp_servers.gasho").?.get("args").?);
    // Antigravity: an entry of ACP's mcpServers.
    try expectJson(a, "{\"name\":\"gasho\",\"command\":\"" ++ test_program ++ "\",\"args\":[\"mcp\",\"--tools\",\"visuals\"],\"env\":[]}", try mcp.acp(a));
}

test "codex asks to run outside its sandbox only the launch of a session written out whole" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const codex = try codexInstructions(a, "/pkg/claude-plugin", NONE);
    try testing.expect(!contains(codex, "`gasho-daemon session` と `gasho-daemon worktree` のコマンドは"));
    try testing.expect(!contains(codex, "SendMessage の代わりに"));
    const only = std.mem.indexOf(u8, codex, "承認を求めてよいのは").?;
    for ([_][]const u8{ "`gasho-daemon session send`", "`gasho-daemon session remove`", "`gasho-daemon worktree remove`" }) |other| {
        const at = std.mem.indexOf(u8, codex, other) orelse return error.TestExpectedNamed;
        try testing.expect(at > only);
    }
    try expectContains(codex, "ほかの gasho-daemon のコマンドは、サンドボックスの外で実行する承認を求めない");
    try expectContains(codex, "引数を省かずに書き");
    try expectContains(codex, "シェルの変数や展開を使わず");
    try expectContains(codex, "規則（prefix_rule）は付けない");
}

test "codex may ask to run other commands outside a sandbox that does not start" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const codex = try codexInstructions(a, null, NONE);
    try expectContains(codex, "gasho-daemon のコマンドのうち、サンドボックスの外で実行する承認を求めてよいのは");
    try expectContains(codex, "gasho-daemon 以外のコマンド（`git worktree add` など）は、この制限を受けず");
    try expectContains(codex, "`bwrap:` のエラー");
    try expectContains(codex, "承認なしにサンドボックスを外そうとしない");
    for ([_][]const u8{ try antigravityInstructions(a, null, NONE), try qwenInstructions(a, null, NONE) }) |other| {
        try testing.expect(!contains(other, "bwrap"));
    }
}

test "the sessions get set steps and the paragraph on the steps" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const steps_rule = @import("steps.zig").RULE_TEXT;
    const plugin = "/pkg/claude-plugin";
    for ([_][2][]const u8{
        .{ try systemPrompt(a, STEPS), try systemPrompt(a, NONE) },
        .{ try codexInstructions(a, plugin, STEPS), try codexInstructions(a, plugin, NONE) },
        .{ try antigravityInstructions(a, plugin, STEPS), try antigravityInstructions(a, plugin, NONE) },
    }) |pair| {
        try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ pair[1], steps_rule }), pair[0]);
        try testing.expect(!contains(pair[1], "set_steps"));
    }
    for ([_][]const u8{ try systemPrompt(a, BOTH), try codexInstructions(a, plugin, BOTH), try antigravityInstructions(a, plugin, BOTH) }) |both| {
        try testing.expect(std.mem.endsWith(u8, both, try std.mem.concat(a, u8, &.{ mcp_mod.VISUALS_RULE_TEXT, steps_rule })));
    }
    for ([_][]const u8{ try systemPrompt(a, VISUALS), try codexInstructions(a, plugin, VISUALS) }) |v| {
        try testing.expect(!contains(v, "set_steps"));
    }
    try expectContains(steps_rule, "update_plan");
    try expectContains(steps_rule, "TaskCreate");

    const base: GashoMcp = .{ .program = test_program, .tools = NONE };
    try testing.expect(base.with(NONE) == null);
    const steps = base.with(STEPS).?;
    try expectStrings(&.{
        "--mcp-config={\"mcpServers\":{\"gasho\":{\"command\":\"" ++ test_program ++ "\",\"args\":[\"mcp\",\"--tools\",\"steps\"]}}}",
        "--allowedTools=mcp__gasho__set_steps",
    }, try steps.claudeArgs(a));
    try expectJson(a, "[\"mcp\",\"--tools\",\"steps\"]", (try steps.acp(a)).get("args").?);
    const both = base.with(BOTH).?;
    var params = json.empty_object;
    try both.addToCodex(a, &params);
    try expectJson(a, "[\"mcp\",\"--tools\",\"visuals,steps\"]", params.get("config").?.get("mcp_servers.gasho").?.get("args").?);
    try testing.expectEqualStrings("--allowedTools=mcp__gasho__visual_guide,mcp__gasho__visual_check,mcp__gasho__set_steps", (try both.claudeArgs(a))[1]);
    const args = try agentWorktreeArgs(a, plugin, steps);
    try testing.expectEqualStrings(try systemPrompt(a, STEPS), args[3]);
}

/// Keys that make "the-key" at every start, and keep the sessions it was bound to (the tests of those who start a
/// session use it too).
pub const OneKey = struct {
    bound: std.ArrayList([]const u8) = .empty,
    gpa: Allocator,

    pub fn keys(k: *OneKey) ScreenKeys {
        return .{ .ctx = k, .makeFn = make, .bindFn = bind };
    }

    pub fn deinit(k: *OneKey) void {
        for (k.bound.items) |s| k.gpa.free(s);
        k.bound.deinit(k.gpa);
    }

    fn make(ctx: *anyopaque, _: Allocator, session: ?[]const u8) Allocator.Error!?ScreenEnv {
        if (session) |s| bind(ctx, "the-key", s);
        return .{ .key = "the-key", .socket = "/state/control.sock" };
    }

    fn bind(ctx: *anyopaque, _: []const u8, session: []const u8) void {
        const k: *OneKey = @ptrCast(@alignCast(ctx));
        const copy = k.gpa.dupe(u8, session) catch return;
        k.bound.append(k.gpa, copy) catch k.gpa.free(copy);
    }
};

test "the orchestration tools are not asked for by any agent and their server gets the key" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var on = Tools.ALL;
    on.orchestration = true;
    const base: GashoMcp = .{ .program = "/g/gasho-daemon", .tools = .{} };
    var keys: OneKey = .{ .gpa = testing.allocator };
    defer keys.deinit();
    const mcp = (try base.forStart(a, on, keys.keys(), "s-1")).?;
    try testing.expect(mcp.tools.eql(on));
    try testing.expectEqualStrings("the-key", mcp.key().?);
    try expectStrings(&.{"s-1"}, keys.bound.items);
    const claude = try mcp.claudeArgs(a);
    try expectContains(claude[0], "\"args\":[\"mcp\",\"--tools\",\"visuals,steps,orchestration\"]");
    try expectContains(claude[0], "\"GASHO_SCREEN_KEY\":\"the-key\"");
    for (mcp_mod.ORCHESTRATION_NAMES) |t| try expectContains(claude[1], try std.fmt.allocPrint(a, "mcp__gasho__{s}", .{t}));
    var params = json.empty_object;
    try mcp.addToCodex(a, &params);
    const server = params.get("config").?.get("mcp_servers.gasho").?;
    try testing.expectEqualStrings("approve", server.get("default_tools_approval_mode").?.string);
    try testing.expect(server.get("tool_timeout_sec").?.int > mcp_mod.ORCHESTRATION_MAX_WAIT_SECONDS);
    try expectJson(a, "{\"name\":\"GASHO_SCREEN_KEY\",\"value\":\"the-key\"}", (try mcp.acp(a)).get("env").?.array.items[0]);
    for ([_][]const u8{ try systemPrompt(a, on), try codexInstructions(a, null, on), try antigravityInstructions(a, null, on) }) |rule| {
        try testing.expect(std.mem.endsWith(u8, rule, mcp_mod.ORCHESTRATION_RULE_TEXT));
    }
    const without = (try base.forStart(a, on, null, null)).?;
    try testing.expect(without.tools.eql(Tools.ALL));
    try testing.expect(without.key() == null);
}

test "the rule on the orchestration tools starts with what a session does before it takes up work" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var on = Tools.ALL;
    on.orchestration = true;
    const rules = struct {
        fn f(al: Allocator, t: Tools) ![4][]const u8 {
            return .{ try systemPrompt(al, t), try codexInstructions(al, null, t), try antigravityInstructions(al, null, t), try t.rule(al) };
        }
    }.f;
    for (try rules(a, on), try rules(a, Tools.ALL)) |with, without| {
        try testing.expect(!contains(without, "orchestration") and !contains(without, "オーケストレーション"));
        try testing.expect(std.mem.startsWith(u8, with, without));
        const section = with[without.len..];
        try testing.expect(std.mem.startsWith(u8, section, "\n\n# オーケストレーション"));
        var it = std.mem.splitScalar(u8, section, '\n');
        var lines: std.ArrayList([]const u8) = .empty;
        while (it.next()) |l| if (l.len > 0) try lines.append(a, l);
        try expectContains(lines.items[1], "取りかかる前に、必ず");
        for ([_][3][]const u8{
            .{ "1. ", "orchestration_roster", "呼" },
            .{ "2. ", "任せるか", "利用者に短く示す" },
            .{ "3. ", "任せないなら", "理由" },
        }, lines.items[2..5]) |said, line| {
            try testing.expect(std.mem.startsWith(u8, line, said[0]));
            for (said) |w| try expectContains(line, w);
        }
    }
}

test "the screen tools are not asked for by any agent and their server gets the key" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var screen = Tools.ALL;
    screen.screen = true;
    const mcp = (GashoMcp{ .program = "/g/gasho-daemon", .tools = screen }).withScreen("the-key", "/state/control.sock");
    const claude = try mcp.claudeArgs(a);
    try expectContains(claude[0], "\"env\":{\"GASHO_SCREEN_KEY\":\"the-key\",\"GASHO_SCREEN_SOCKET\":\"/state/control.sock\"}");
    try expectContains(claude[0], "\"args\":[\"mcp\",\"--tools\",\"visuals,steps,screen\"]");
    const allowed = claude[1]["--allowedTools=".len..];
    for (mcp_mod.SCREEN_NAMES) |t| {
        const full = try std.fmt.allocPrint(a, "mcp__gasho__{s}", .{t});
        var it = std.mem.splitScalar(u8, allowed, ',');
        var found = false;
        while (it.next()) |x| found = found or std.mem.eql(u8, x, full);
        try testing.expect(found);
    }
    var params = json.empty_object;
    try mcp.addToCodex(a, &params);
    const server = params.get("config").?.get("mcp_servers.gasho").?;
    try testing.expectEqualStrings("approve", server.get("default_tools_approval_mode").?.string);
    // Longer than a question is waited for and the Gasho server waits for the Senju.
    try testing.expect(server.get("tool_timeout_sec").?.int > 60 + 30);
    try testing.expectEqualStrings("the-key", server.get("env").?.get("GASHO_SCREEN_KEY").?.string);
    try expectJson(a, "[{\"name\":\"GASHO_SCREEN_KEY\",\"value\":\"the-key\"},{\"name\":\"GASHO_SCREEN_SOCKET\",\"value\":\"/state/control.sock\"}]", (try mcp.acp(a)).get("env").?);
    // The rule has their paragraph.
    try testing.expect(std.mem.endsWith(u8, try systemPrompt(a, screen), mcp_mod.SCREEN_RULE_TEXT));

    // Without the screen tools: no key, nothing approved, as before.
    const plain = (GashoMcp{ .program = "/g/gasho-daemon", .tools = VISUALS }).withScreen("k", "/s");
    try testing.expect(plain.screen == null);
    var p2 = json.empty_object;
    try plain.addToCodex(a, &p2);
    try testing.expect(p2.get("config").?.get("mcp_servers.gasho").?.get("default_tools_approval_mode") == null);
    try testing.expectEqual(0, (try plain.acp(a)).get("env").?.array.items.len);

    // for_start: a key of this start from the keys, bound at once when the session is known; none without keys.
    const Keys = struct {
        session: ?[]const u8 = null,
        fn make(ctx: *anyopaque, _: Allocator, session: ?[]const u8) Allocator.Error!?ScreenEnv {
            const k: *@This() = @ptrCast(@alignCast(ctx));
            k.session = session;
            return .{ .key = "made", .socket = "/s" };
        }
        fn bind(_: *anyopaque, _: []const u8, _: []const u8) void {}
    };
    var k: Keys = .{};
    const keys: ScreenKeys = .{ .ctx = &k, .makeFn = Keys.make, .bindFn = Keys.bind };
    const base: GashoMcp = .{ .program = "/g", .tools = .{} };
    const m = (try base.forStart(a, screen, keys, "s-1")).?;
    try testing.expectEqualStrings("made", m.key().?);
    try testing.expectEqualStrings("s-1", k.session.?);
    const m2 = (try base.forStart(a, screen, null, null)).?;
    try testing.expect(!m2.tools.screen and m2.key() == null);
    try testing.expect((try base.forStart(a, screen.withoutScreen(), keys, null)).?.key() == null);
    // Started without them, a session is never given them again.
    try testing.expect(!screen.withoutScreen().again(screen).screen);
    try testing.expect(Tools.ALL.again(screen).screen);
    // A session kept with fewer tools (by an older gasho-daemon) is given those of a session started now.
    try testing.expect((Tools{}).again(Tools.ALL).eql(Tools.ALL));
    try testing.expect((Tools{}).withoutScreen().again(screen).eql(Tools.ALL.withoutScreen()));
}
