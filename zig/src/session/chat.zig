// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Sessions started with the profile "chat" (chat.rs; SessionProfile; the plugin Just Chat, 4rtofl/Gasho.Epic#176): a
//! conversation that belongs to no folder, in an empty folder of its own, whose agent may search the web and fetch from
//! it, and nothing else. What a chat is started with is here: Claude Code's arguments, Codex's thread settings, and
//! Antigravity's agent and hook.
//!
//! One exception (4rtofl/Gasho.Epic#1002): a chat of Claude Code may read the files attached to it. It is given Read
//! with a PreToolUse hook (session_args' chat_read_hooks, gasho-terminal-host's chat-read-hook) that denies every file
//! outside the chat's own attachment folder. A chat of Codex reads its files in its read-only sandbox as it is; one of
//! Antigravity has no tool to read with, and takes images only. A chat of Codex over codex-acp (the setting codex-acp)
//! is given the same through codex-acp's CODEX_CONFIG.
//!
//! Antigravity (agy 1.5.29) has no option of ACP to take tools away. A chat of it runs as an agent of its own,
//! AGY_CHAT_AGENT, defined in the chat's folder (`.agents/agents/`, where agy finds the agents of a workspace) and
//! chosen with `agy acp --agent`: its `tools` are AGY_CHAT_TOOLS only (agy gives an agent the tools it lists), and it
//! takes none of the person's MCP servers. A hook of the same folder (`.agents/hooks.json`, PreToolUse of every tool)
//! refuses any other tool all the same. Both are written each time agy starts there (a launch, waking it, opening it
//! again), so that a chat never runs without them. The folder is the chat's own, which nothing else uses; its agent
//! cannot write into it.
//!
//! A session keeps its profile in its record (managed.json, codex-threads.json). Its folder is remembered too
//! (chat-folders.json beside managed.json): a conversation whose record is gone (its Claude Code ended, say) is opened
//! again from its folder as a chat, so it never comes back with every tool.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const Dir = std.Io.Dir;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig");
const why_mod = @import("../base/why.zig");
const p = @import("../proto/protocol.zig");
const session_args = @import("session_args.zig");
const agy_hooks = @import("../agents/agy_hooks.zig");

const Value = json.Value;

/// The tools a chat of Claude Code has: web search and fetching, allowed without asking. The words are given with "=":
/// these options take a list, and would take the next argument for one of their tools.
pub const CLAUDE_CHAT_TOOLS = "WebSearch,WebFetch";

/// The arguments that make a Claude Code a chat: only the tools CLAUDE_CHAT_TOOLS (no Bash, no file tools, no Skill
/// nor Agent), allowed without a question, and no MCP server (`--strict-mcp-config`: neither the person's, nor the
/// folder's, nor the plugins', nor those of claude.ai) but Gasho's when it is given `mcp`, with its tools allowed too
/// and the paragraphs of the rule on them. With `reads`, Read too, which is not allowed here: the hook of
/// session_args' chat_read_hooks decides of each call.
///
/// `mcp` is null or an optional of Gasho's MCP server (session_args.rs's GashoMcp): it has `claudeArgs(arena)` and
/// `tools` with `claudeToolNames(arena)` and `rule(arena)`.
pub fn claudeChatArgs(arena: Allocator, mcp: anytype, reads: bool) Allocator.Error![]const []const u8 {
    const tools = "--tools=" ++ CLAUDE_CHAT_TOOLS;
    var args: std.ArrayList([]const u8) = .empty;
    try args.append(arena, if (reads) tools ++ ",Read" else tools);
    const server = if (@TypeOf(mcp) == @TypeOf(null)) null else mcp;
    if (@TypeOf(server) == @TypeOf(null)) {
        try args.appendSlice(arena, &.{ "--allowedTools=" ++ CLAUDE_CHAT_TOOLS, "--strict-mcp-config" });
        return args.items;
    } else {
        const m = server orelse {
            try args.appendSlice(arena, &.{ "--allowedTools=" ++ CLAUDE_CHAT_TOOLS, "--strict-mcp-config" });
            return args.items;
        };
        // `--allowedTools` once, with every tool: GashoMcp's own is left out.
        try args.append(arena, try std.fmt.allocPrint(arena, "--allowedTools={s},{s}", .{ CLAUDE_CHAT_TOOLS, try std.mem.join(arena, ",", try m.tools.claudeToolNames(arena)) }));
        try args.append(arena, "--strict-mcp-config");
        for (try m.claudeArgs(arena)) |a| {
            if (std.mem.startsWith(u8, a, "--mcp-config=")) try args.append(arena, a);
        }
        try args.append(arena, "--append-system-prompt");
        try args.append(arena, try m.tools.rule(arena));
        return args.items;
    }
}

/// Why files sent to a chat of Claude Code that has no Read (ManagedSession::reads_attachments) are refused.
pub const CANNOT_READ_FILES = "このチャットには、ファイルを送れません。新しいチャットで送ってください。";

/// Why files other than images sent to a chat of Antigravity are refused: it would get a link to a file it has no tool
/// to read.
pub const AGY_IMAGES_ONLY = "Antigravity のチャットに添付できるのは、画像（PNG・JPEG・GIF・WebP）だけです。";

/// The text typed into a chat of Claude Code for a message (`body`, trimmed), and into any session of its for an
/// automation's (InputFrom::Automation): one that starts with "!" is pasted after a space. A paste that starts with "!"
/// puts Claude Code's prompt box in shell mode, and Enter runs the rest in the session's folder; "!" alone leaves the
/// box in shell mode, and the next input runs. After a space, Claude Code 2.1.339 sends it as a message, as it does
/// while Claude works, and records it with the space (" !ls"). Other texts are typed as they are.
pub fn claudeChatText(arena: Allocator, body: []const u8) Allocator.Error![]const u8 {
    if (std.mem.startsWith(u8, body, "!")) return std.mem.concat(arena, u8, &.{ " ", body });
    return body;
}

/// What a thread of Codex that is a chat is started, opened again or forked with (thread/start, thread/resume,
/// thread/fork): the sandbox read-only, approvals never (a command that the sandbox stops fails, and nothing asks to
/// run outside it), and live web search (`web_search` of Codex's config, as `codex --search` sets it). `params` is an
/// object.
pub fn codexChatParams(arena: Allocator, params: *Value) Allocator.Error!void {
    try json.put(arena, params, "sandbox", .{ .string = "read-only" });
    try json.put(arena, params, "approvalPolicy", .{ .string = "never" });
    const config = params.object.get("config");
    if (config == null or config.? != .object) try json.put(arena, params, "config", json.empty_object);
    try json.put(arena, params.object.getPtr("config").?, "web_search", .{ .string = "live" });
}

/// The variable a process of codex-acp that runs chats of Codex is started with (4rtofl/Gasho.Daemon#349): Codex's
/// config for every thread it starts or opens (CODEX_CONFIG, codex-acp's src/index.ts), the same as codexChatParams
/// gives a thread over the app-server. codex-acp has no way to give one session approvals "never" nor live web search,
/// so its chats run in a process of their own; their mode is never picked, which would bring the mode's approvals.
pub fn codexAcpChatEnv() util.EnvVar {
    return .{ "CODEX_CONFIG", "{\"sandbox_mode\":\"read-only\",\"approval_policy\":\"never\",\"web_search\":\"live\"}" };
}

/// The tools a chat of Antigravity has, by agy's names: searching the web, which reads its pages too. agy 1.5.29's CLI
/// has no read_url_content (its agents do not get it when they list it, and agy warns that a tool it does not have may
/// stop the agent); agy itself takes Claude Code's WebSearch and WebFetch for search_web.
pub const AGY_CHAT_TOOLS = [1][]const u8{"search_web"};

/// The name of the agent of agy that a chat of Antigravity runs as (`agy acp --agent`).
pub const AGY_CHAT_AGENT = "gasho-chat";

/// The name of the hook of a chat's folder in its hooks file.
const AGY_CHAT_HOOK = "gasho-chat";

/// The words `agy acp` is started with for a chat.
pub fn agyChatArgs() []const []const u8 {
    return &.{ "acp", "--agent", AGY_CHAT_AGENT };
}

/// The definition of AGY_CHAT_AGENT (a markdown file with YAML front matter; its body is the agent's prompt): the main
/// agent, never a subagent, with AGY_CHAT_TOOLS only and no MCP server of the person's.
pub fn agyChatAgent() []const u8 {
    return "---\n" ++
        "name: " ++ AGY_CHAT_AGENT ++ "\n" ++
        "description: Gasho's chat. It searches the web and reads web pages, and does nothing else.\n" ++
        "mainAgent: true\n" ++
        "subagent: false\n" ++
        "inheritMcp: false\n" ++
        "tools: [" ++ AGY_CHAT_TOOLS[0] ++ "]\n" ++
        "---\n" ++
        "You are a chat assistant in Gasho's Just Chat. Answer the person's questions in the language they write in.\n" ++
        "\n" ++
        "You can search the web and read its pages (search_web), and nothing else: you cannot read, " ++
        "write or list files, run commands, start other agents, or use any other tool. When a question needs " ++
        "something you cannot do, say so and answer from what you know and what the web says.\n";
}

/// The hooks file of a chat's folder: `program antigravity-hook chat` before every tool call.
pub fn agyChatHooks(arena: Allocator, program: []const u8) Allocator.Error!Value {
    var words: std.ArrayList([]const u8) = .empty;
    try words.append(arena, try util.utf8Lossy(arena, program));
    try words.appendSlice(arena, &agy_hooks.HOOK_WORDS);
    try words.append(arena, agy_hooks.CHAT_WORD);
    const command = try session_args.commandOf(arena, words.items);
    const hook = try json.from(arena, .{ .type = @as([]const u8, "command"), .command = command, .timeout = @as(i64, 10) });
    const entry = try json.from(arena, .{ .matcher = @as([]const u8, "*"), .hooks = .{hook} });
    var events = json.empty_object;
    try json.put(arena, &events, "PreToolUse", try json.from(arena, .{entry}));
    var out = json.empty_object;
    try json.put(arena, &out, AGY_CHAT_HOOK, events);
    return out;
}

/// Writes the agent and the hook of a chat of Antigravity into its folder `dir` (`.agents/agents/` and
/// `.agents/hooks.json`), over what is there; `program` is the gasho-daemon the hook runs.
pub fn prepareAgyChat(arena: Allocator, io: Io, dir: []const u8, program: []const u8) !void {
    const agents = try std.fs.path.join(arena, &.{ dir, ".agents", "agents" });
    try fs.makeDirs(io, agents, 0o777);
    try fs.replacePrivate(io, arena, try std.fs.path.join(arena, &.{ agents, AGY_CHAT_AGENT ++ ".md" }), agyChatAgent());
    const hooks = try json.prettyAlloc(arena, try agyChatHooks(arena, program));
    try fs.replacePrivate(io, arena, try std.fs.path.join(arena, &.{ dir, ".agents", "hooks.json" }), try std.mem.concat(arena, u8, &.{ hooks, "\n" }));
}

/// The profile a saved record names. A profile this version does not know (saved by a newer one) is taken for a chat:
/// the session is never given more than that.
pub fn profileOf(saved: ?[]const u8) ?p.SessionProfile {
    const s = saved orelse return null;
    return if (s.len > 0) .chat else null;
}

/// The word a profile is saved as.
pub fn wordOf(profile: p.SessionProfile) []const u8 {
    return switch (profile) {
        .chat, .unrecognized => "chat",
    };
}

/// The folders chats have been started in (chat-folders.json): any session opened again in one is a chat.
pub const ChatFolders = struct {
    gpa: Allocator,
    file: []const u8,
    /// In the order of their bytes; each owned.
    folders: std.ArrayList([]const u8) = .empty,
    mutex: Io.Mutex = .init,
    /// Held from a change of the list until the file has it, so that the file ends with the last list. Taken before
    /// `mutex`, which is free meanwhile: reading the list does not wait for the file.
    saving: Io.Mutex = .init,

    /// Reads `file`; none when there is none yet, or when it cannot be read (logged).
    pub fn load(gpa: Allocator, io: Io, file: []const u8) Allocator.Error!ChatFolders {
        var self: ChatFolders = .{ .gpa = gpa, .file = try gpa.dupe(u8, file) };
        errdefer self.deinit();
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const why: []const u8 = why: {
            const text = fs.readText(a, io, file) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.FileNotFound => return self,
                error.InvalidUtf8 => break :why "stream did not contain valid UTF-8",
                else => {
                    if (e == error.Canceled) io.recancel();
                    break :why try why_mod.osError(a, e);
                },
            };
            var diag: json.Diagnostic = .{};
            const v = json.parseWith(a, text, &diag) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Syntax => break :why try std.fmt.allocPrint(a, "{f}", .{diag}),
            };
            const list = Value.asArray(v) orelse break :why "invalid type: expected a sequence of strings";
            for (list) |item| if (item != .string) break :why "invalid type: expected a string";
            for (list) |item| try self.insert(item.string);
            return self;
        };
        log.log("cannot read {s}; starting without the chats' folders {s}", .{ file, why });
        return self;
    }

    pub fn deinit(self: *ChatFolders) void {
        for (self.folders.items) |f| self.gpa.free(f);
        self.folders.deinit(self.gpa);
        self.gpa.free(self.file);
        self.* = undefined;
    }

    fn position(self: *const ChatFolders, folder: []const u8) struct { usize, bool } {
        var lo: usize = 0;
        var hi = self.folders.items.len;
        while (lo < hi) {
            const mid = lo + (hi - lo) / 2;
            switch (std.mem.order(u8, self.folders.items[mid], folder)) {
                .lt => lo = mid + 1,
                .gt => hi = mid,
                .eq => return .{ mid, true },
            }
        }
        return .{ lo, false };
    }

    fn insert(self: *ChatFolders, folder: []const u8) Allocator.Error!void {
        const at, const there = self.position(folder);
        if (there) return;
        const copy = try self.gpa.dupe(u8, folder);
        errdefer self.gpa.free(copy);
        try self.folders.insert(self.gpa, at, copy);
    }

    /// Whether `folder` is a chat's, as it was named or with its symbolic links followed (an agent may record the
    /// folder it ran in either way).
    pub fn contains(self: *ChatFolders, io: Io, folder: []const u8) bool {
        var buf: [std.c.PATH_MAX]u8 = undefined;
        self.mutex.lockUncancelable(io);
        defer self.mutex.unlock(io);
        if (self.position(folder)[1]) return true;
        const r = real(io, folder, &buf) orelse return false;
        return self.position(r)[1];
    }

    /// Remembers `folder` as a chat's (also with its symbolic links followed), and saves the list. The folders that
    /// are gone are left out then. One change at a time, until it is saved.
    pub fn add(self: *ChatFolders, io: Io, folder: []const u8) Allocator.Error!void {
        var buf: [std.c.PATH_MAX]u8 = undefined;
        const followed = real(io, folder, &buf);
        var names_buf: [2][]const u8 = .{ folder, followed orelse folder };
        const names: []const []const u8 = names_buf[0..if (followed != null) 2 else 1];
        var arena: std.heap.ArenaAllocator = .init(self.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        self.saving.lockUncancelable(io);
        defer self.saving.unlock(io);
        var list: std.ArrayList([]const u8) = .empty;
        {
            self.mutex.lockUncancelable(io);
            defer self.mutex.unlock(io);
            const all = for (names) |n| {
                if (!self.position(n)[1]) break false;
            } else true;
            if (all) return;
            for (names) |n| try self.insert(n);
            var i: usize = 0;
            while (i < self.folders.items.len) {
                const f = self.folders.items[i];
                const named = for (names) |n| {
                    if (std.mem.eql(u8, n, f)) break true;
                } else false;
                if (named or fs.exists(io, f)) {
                    i += 1;
                } else self.gpa.free(self.folders.orderedRemove(i));
            }
            for (self.folders.items) |f| try list.append(a, try a.dupe(u8, f));
        }
        const text = try json.stringifyAlloc(a, try json.from(a, @as([]const []const u8, list.items)));
        fs.replacePrivate(io, a, self.file, try std.mem.concat(a, u8, &.{ text, "\n" })) catch |e| {
            if (e == error.Canceled) io.recancel();
            log.log("could not save {s} {s}", .{ self.file, try why_mod.osError(a, e) });
        };
    }
};

/// `folder` with its symbolic links followed, when that is another name for it.
fn real(io: Io, folder: []const u8, buf: *[std.c.PATH_MAX]u8) ?[]const u8 {
    const n = Dir.cwd().realPathFile(io, folder, buf) catch |e| {
        if (e == error.Canceled) io.recancel();
        return null;
    };
    const r = buf[0..n];
    return if (std.mem.eql(u8, r, folder)) null else r;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn expectArgs(want: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g);
}

test "a chat of claude code has web search and fetching only, and no mcp server" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try expectArgs(&.{ "--tools=WebSearch,WebFetch", "--allowedTools=WebSearch,WebFetch", "--strict-mcp-config" }, try claudeChatArgs(a, null, false));
    // With Read, which the hook alone allows.
    try expectArgs(&.{ "--tools=WebSearch,WebFetch,Read", "--allowedTools=WebSearch,WebFetch", "--strict-mcp-config" }, try claudeChatArgs(a, null, true));
}

/// Stands for Gasho's MCP server (session_args.rs's GashoMcp) with the words it would give.
const FakeMcp = struct {
    tools: struct {
        names: []const []const u8,
        paragraphs: []const u8,

        pub fn claudeToolNames(t: @This(), _: Allocator) Allocator.Error![]const []const u8 {
            return t.names;
        }

        pub fn rule(t: @This(), _: Allocator) Allocator.Error![]const u8 {
            return t.paragraphs;
        }
    },

    pub fn claudeArgs(_: FakeMcp, _: Allocator) Allocator.Error![]const []const u8 {
        return &.{ "--mcp-config={\"mcpServers\":{}}", "--allowedTools=left-out" };
    }
};

// Given the figures' tools, a chat has Gasho's MCP server alone (still --strict-mcp-config), its tools allowed with the
// web's, and the paragraph on the figures of a reply.
test "a chat of claude code given the figures' tools has gasho's mcp server alone" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const mcp: ?FakeMcp = .{ .tools = .{ .names = &.{ "mcp__gasho__visual_guide", "mcp__gasho__visual_check" }, .paragraphs = "figures" } };
    try expectArgs(&.{
        "--tools=WebSearch,WebFetch",
        "--allowedTools=WebSearch,WebFetch,mcp__gasho__visual_guide,mcp__gasho__visual_check",
        "--strict-mcp-config",
        "--mcp-config={\"mcpServers\":{}}",
        "--append-system-prompt",
        "figures",
    }, try claudeChatArgs(a, mcp, false));
}

test "a chat of claude code given set_steps has it and its paragraph" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const steps = @import("steps.zig");
    const mcp: ?FakeMcp = .{ .tools = .{ .names = &.{"mcp__gasho__set_steps"}, .paragraphs = steps.RULE_TEXT } };
    const got = try claudeChatArgs(a, mcp, false);
    try testing.expectEqualStrings("--allowedTools=WebSearch,WebFetch,mcp__gasho__set_steps", got[1]);
    try testing.expectEqualStrings(steps.RULE_TEXT, got[5]);
}

test "a text for the shell is typed into a chat of claude code after a space, and the rest as it is" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings(" !ls -a", try claudeChatText(a, "!ls -a"));
    try testing.expectEqualStrings(" !", try claudeChatText(a, "!"));
    try testing.expectEqualStrings(" !a\nb", try claudeChatText(a, "!a\nb"));
    try testing.expectEqualStrings("天気は？ !", try claudeChatText(a, "天気は？ !"));
    try testing.expectEqualStrings("/compact", try claudeChatText(a, "/compact"));
}

test "a chat of codex is read-only, never asks, and searches the web, keeping the config it has" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var params = try json.parse(a, "{\"cwd\":\"/c\",\"config\":{\"model_reasoning_effort\":\"high\"}}");
    try codexChatParams(a, &params);
    try testing.expect(params.eql(try json.parse(a, "{\"cwd\":\"/c\",\"sandbox\":\"read-only\",\"approvalPolicy\":\"never\",\"config\":{\"model_reasoning_effort\":\"high\",\"web_search\":\"live\"}}")));
    params = try json.parse(a, "{\"threadId\":\"t\"}");
    try codexChatParams(a, &params);
    try testing.expect(params.get("config").?.eql(try json.parse(a, "{\"web_search\":\"live\"}")));
    const env = codexAcpChatEnv();
    try testing.expectEqualStrings("CODEX_CONFIG", env[0]);
    try testing.expectEqualStrings(env[1], try json.stringifyAlloc(a, try json.parse(a, env[1])));
}

test "a chat of antigravity runs as its agent, with web search and fetching only and no mcp server" {
    try expectArgs(&.{ "acp", "--agent", "gasho-chat" }, agyChatArgs());
    const agent = agyChatAgent();
    try testing.expect(std.mem.startsWith(u8, agent, "---\n"));
    const end = std.mem.find(u8, agent[4..], "\n---\n").?;
    const front = agent[4..][0..end];
    const body = agent[4 + end + 5 ..];
    try testing.expect(std.mem.startsWith(u8, front, "name: gasho-chat\n"));
    for ([_][]const u8{ "mainAgent: true", "subagent: false", "inheritMcp: false", "tools: [search_web]" }) |line| {
        var lines = std.mem.splitScalar(u8, front, '\n');
        while (lines.next()) |l| {
            if (std.mem.eql(u8, l, line)) break;
        } else return error.TestExpectedEqual;
    }
    try testing.expect(std.mem.find(u8, body, "nothing else") != null);
}

test "the hook of a chat's folder runs gasho-daemon before every tool call" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const hooks = try agyChatHooks(a, "/opt/gasho daemon/gasho-daemon");
    try testing.expectEqualStrings(
        "{\"gasho-chat\":{\"PreToolUse\":[{\"matcher\":\"*\",\"hooks\":[{\"type\":\"command\",\"command\":\"'/opt/gasho daemon/gasho-daemon' 'antigravity-hook' 'chat'\",\"timeout\":10}]}]}}",
        try json.stringifyAlloc(a, hooks),
    );
}

test "the agent and the hook are written into a chat's folder over what is there" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-chat-");
    defer t.deinit();
    const agents = try t.join(a, ".agents/agents");
    try fs.makeDirs(io, agents, 0o700);
    const file = try std.fs.path.join(a, &.{ agents, "gasho-chat.md" });
    try fs.write(io, file, "---\nname: gasho-chat\ntools: [run_command]\n---\n", .{ .mode = 0o666 });
    try prepareAgyChat(a, io, t.path, "/g/gasho-daemon");
    try testing.expectEqualStrings(agyChatAgent(), try fs.readFile(a, io, file));
    const st = try Dir.cwd().statFile(io, file, .{});
    try testing.expectEqual(@as(u32, 0o600), @as(u32, st.permissions.toMode()) & 0o777);
    const hooks = try json.parse(a, try fs.readFile(a, io, try t.join(a, ".agents/hooks.json")));
    try testing.expect(hooks.eql(try agyChatHooks(a, "/g/gasho-daemon")));
}

test "a profile this version does not know is taken for a chat" {
    try testing.expectEqual(@as(?p.SessionProfile, .chat), profileOf("chat"));
    try testing.expectEqual(@as(?p.SessionProfile, .chat), profileOf("later"));
    try testing.expectEqual(@as(?p.SessionProfile, null), profileOf(""));
    try testing.expectEqual(@as(?p.SessionProfile, null), profileOf(null));
    try testing.expectEqualStrings("chat", wordOf(.chat));
}

test "the folders of chats are kept across a restart, without those that are gone" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const al = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-chat-");
    defer t.deinit();
    const file = try t.join(al, "chat-folders.json");
    const a = try t.join(al, "a");
    const b = try t.join(al, "b");
    try fs.makeDirs(io, a, 0o700);
    try fs.makeDirs(io, b, 0o700);
    var folders = try ChatFolders.load(testing.allocator, io, file);
    defer folders.deinit();
    try testing.expect(!folders.contains(io, a));
    try folders.add(io, a);
    try folders.add(io, b);
    {
        var again = try ChatFolders.load(testing.allocator, io, file);
        defer again.deinit();
        try testing.expect(again.contains(io, a));
    }
    try Dir.cwd().deleteDir(io, a);
    const c = try t.join(al, "c");
    try folders.add(io, c);
    var again = try ChatFolders.load(testing.allocator, io, file);
    defer again.deinit();
    try testing.expect(!again.contains(io, a));
    try testing.expect(again.contains(io, b));
    try testing.expect(again.contains(io, c));
}

test "a chat's folder is known by the name with its symbolic links followed too" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-chat-");
    defer t.deinit();
    const target = try t.join(a, "data");
    try fs.makeDirs(io, target, 0o700);
    const link = try t.join(a, "link");
    try Dir.cwd().symLink(io, target, link, .{});
    const chat = try std.fs.path.join(a, &.{ link, "chat" });
    try fs.makeDirs(io, chat, 0o700);
    var folders = try ChatFolders.load(testing.allocator, io, try t.join(a, "chat-folders.json"));
    defer folders.deinit();
    try folders.add(io, chat);
    try testing.expect(folders.contains(io, try fs.canonicalize(a, io, chat)));
    try testing.expect(folders.contains(io, chat));
    try testing.expect(!folders.contains(io, target));
}

/// `count` folders in `dir`, for chats.
fn chatsIn(a: Allocator, io: Io, dir: []const u8, count: usize) ![]const []const u8 {
    const chats = try a.alloc([]const u8, count);
    for (chats, 0..) |*c, n| {
        c.* = try std.fmt.allocPrint(a, "{s}/chat-{d}", .{ dir, n });
        try fs.makeDirs(io, c.*, 0o700);
    }
    return chats;
}

// 4rtofl/Gasho.Epic#1582
test "the folders of chats started at once are all saved" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-chat-");
    defer t.deinit();
    const chats = try chatsIn(a, io, t.path, 4);
    // Saves overlap for a moment only: over this many rounds, some do.
    for (1..201) |round| {
        const file = try std.fmt.allocPrint(a, "{s}/chat-folders-{d}.json", .{ t.path, round });
        var folders = try ChatFolders.load(testing.allocator, io, file);
        defer folders.deinit();
        var at_once: std.atomic.Value(usize) = .init(0);
        const Adding = struct {
            fn run(f: *ChatFolders, ready: *std.atomic.Value(usize), want: usize, chat: []const u8) void {
                _ = ready.fetchAdd(1, .seq_cst);
                while (ready.load(.seq_cst) < want) std.atomic.spinLoopHint();
                f.add(testing.io, chat) catch {};
            }
        };
        var threads: [4]std.Thread = undefined;
        for (&threads, chats) |*th, chat| th.* = try std.Thread.spawn(.{}, Adding.run, .{ &folders, &at_once, chats.len, chat });
        for (threads) |th| th.join();
        var saved = try ChatFolders.load(testing.allocator, io, file);
        defer saved.deinit();
        for (chats) |chat| try testing.expect(saved.contains(io, chat));
    }
}

test "folders that cannot be saved are logged and kept, and are saved whole at the next change" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-chat-");
    defer t.deinit();
    const chats = try chatsIn(a, io, t.path, 2);
    const missing = try t.join(a, "missing");
    const file = try std.fs.path.join(a, &.{ missing, "chat-folders.json" });
    var folders = try ChatFolders.load(testing.allocator, io, file);
    defer folders.deinit();
    try folders.add(io, chats[0]);
    const why = try std.fmt.allocPrint(a, "could not save {s} ", .{file});
    for (log.captured.items) |line| {
        if (std.mem.startsWith(u8, line, why)) break;
    } else return error.TestExpectedEqual;
    try testing.expect(folders.contains(io, chats[0]));

    try fs.makeDirs(io, missing, 0o700);
    try folders.add(io, chats[1]);
    var saved = try ChatFolders.load(testing.allocator, io, file);
    defer saved.deinit();
    try testing.expect(saved.contains(io, chats[0]) and saved.contains(io, chats[1]));
}
