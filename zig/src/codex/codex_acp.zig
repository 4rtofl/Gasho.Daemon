// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The part of codex_acp.rs that does not depend on the ACP sessions (antigravity.rs): the flavor of Codex's sessions
//! over codex-acp (4rtofl/Gasho.Daemon#346), and how its tools and models are named. What they show is what a session
//! of Codex shows over the app-server: its tools named as map.zig names them.
//!
//! `Flavor` is antigravity.rs's struct; it is here until the ACP sessions are ported, which use it from here.
//!
//! What is returned is in `arena`, and may point into the JSON given.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const map = @import("map.zig");
const model_catalog = @import("../session/model_catalog.zig");

const Value = json.Value;

const MAX_TOOL = 2000;
const MAX_SUMMARY = 200;

/// Codex's reasoning efforts, lowest first.
pub const LEVELS = [_][]const u8{ "none", "minimal", "low", "medium", "high", "xhigh" };

/// What a session tells when Codex is not logged in (session/new's -32000 "Authentication required").
pub const LOGIN = "Codex にログインしていません。working server の端末で codex login を実行して、ログインしてください。";

/// What differs between the agents that sessions run over ACP (antigravity.rs's Flavor; its doc comments are there).
pub const Flavor = struct {
    kind: p.AgentKind,
    /// Its name for people, as the messages say it.
    name: []const u8,
    /// Its thinking levels, lowest first.
    levels: []const []const u8,
    /// What a session tells when the agent is not logged in: session/new's -32000.
    login: []const u8,
    /// The rule a conversation is started with goes in session/new's `_meta.antigravity.systemPrompt.append`.
    prompt_in_meta: bool,
    /// The mode a session that is not a chat is put in once its conversation opens. Null: the agent's own.
    mode: ?[]const u8,
    /// One process of the agent runs every session of an account.
    shared: bool,
    /// The rule goes in session/new's and session/load's `systemPrompt` (ACP's, append mode).
    system_prompt: bool,
    /// The agent offers "allow from now on" (an option of kind allow_always).
    always: bool,
    /// A conversation is opened again with session/load only, never session/resume.
    load: bool,
    /// The models are read before a conversation opens (session/options).
    options: bool,
    /// A text typed after "!" in Gasho's screen is run by gasho-daemon.
    shell: bool,
    /// Tools, subagents and compactions show as a session of Codex's shows them (this file).
    as_codex: bool,
    /// The field of the rawInput of a permission it asks for that names the MCP server the tool is of.
    mcp_server_in: ?[]const u8,
};

pub const CODEX: Flavor = .{
    .kind = .codex,
    .name = "Codex",
    .levels = &LEVELS,
    .login = LOGIN,
    .prompt_in_meta = false,
    // Codex keeps the sandbox and approvals it chose for the folder (its config), as over the app-server.
    .mode = null,
    .shared = true,
    .system_prompt = true,
    .always = true,
    .load = true,
    .options = true,
    .shell = true,
    .as_codex = true,
    .mcp_server_in = "server",
};

/// The version on `codex-acp --version`'s line ("@agentclientprotocol/codex-acp 2.16.1"): as antigravity.rs's
/// agy_version_of, the first word of three or more numbers with dots between.
pub fn codexAcpVersionOf(output: []const u8) ?[]const u8 {
    if (!std.unicode.utf8ValidateSlice(output)) return null;
    var view: std.unicode.Utf8Iterator = .{ .bytes = output, .i = 0 };
    var start: usize = 0;
    while (true) {
        const at = view.i;
        const c = view.nextCodepoint();
        // `split_whitespace`: Unicode's White_Space.
        if (c != null and !model_catalog.isWhite(c.?)) continue;
        if (isVersion(output[start..at])) return output[start..at];
        if (c == null) return null;
        start = view.i;
    }
}

fn isVersion(word: []const u8) bool {
    var parts = std.mem.splitScalar(u8, word, '.');
    var n: usize = 0;
    while (parts.next()) |part| : (n += 1) {
        if (part.len == 0) return false;
        for (part) |c| {
            if (!std.ascii.isDigit(c)) return false;
        }
    }
    return n >= 3;
}

fn strAt(v: ?Value, key: []const u8) ?[]const u8 {
    return util.nonEmpty(v orelse return null, key);
}

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn rawOf(update: Value) ?Value {
    const r = update.get("rawInput") orelse return null;
    return if (r == .object) r else null;
}

pub const ToolCall = struct { name: []const u8, input: Value, summary: []const u8 };

fn object1(arena: Allocator, key: []const u8, value: []const u8) Allocator.Error!Value {
    var o = json.empty_object;
    try json.put(arena, &o, key, .{ .string = value });
    return o;
}

/// A tool call of codex-acp as a session of Codex names it (map.toolOf): its name, its input, what it is about. A
/// command is Bash, as the agent wrote it (the actions Codex reads, searches and lists with are commands of its, shown
/// by their title); a file change is apply_patch; an MCP tool is mcp__<server>__<tool>; a web search is WebSearch;
/// looking at an image is Read. Others keep codex-acp's title.
pub fn toolCall(arena: Allocator, update: Value) Allocator.Error!?ToolCall {
    _ = strAt(update, "toolCallId") orelse return null;
    const title = strAt(update, "title") orelse "";
    const raw = rawOf(update);
    if (strAt(update, "name")) |n| {
        if (eq(n, "view_image")) {
            if (strAt(raw, "path")) |path| return .{ .name = "Read", .input = try object1(arena, "file_path", path), .summary = path };
        }
    }
    if (strAt(raw, "server")) |server| if (strAt(raw, "tool")) |tool| {
        var input = json.empty_object;
        if (raw.?.get("arguments")) |a| {
            if (a == .object) input = a;
        }
        return .{ .name = try std.fmt.allocPrint(arena, "mcp__{s}__{s}", .{ server, tool }), .input = input, .summary = title };
    };
    // A web search, as the app-server's session shows one (map's webSearch): what it searches for and its action's
    // fields, once they are known.
    if (isWebSearch(update)) {
        const query = strAt(raw, "query");
        var input = json.empty_object;
        if (query) |q| try json.put(arena, &input, "query", .{ .string = q });
        if (raw) |r| {
            if (json.Value.asObject(r.get("action"))) |action| {
                for (action.keys(), action.values()) |k, v| {
                    if (eq(k, "type") or v == .null or input.object.contains(k)) continue;
                    try json.put(arena, &input, k, v);
                }
            }
        }
        return .{ .name = "WebSearch", .input = input, .summary = query orelse title };
    }
    const kind = strAt(update, "kind") orelse "";
    if (eq(kind, "execute")) {
        const command = if (strAt(raw, "command")) |c| (try map.unwrapped(arena, c)) orelse c else title;
        return .{ .name = "Bash", .input = try object1(arena, "command", command), .summary = command };
    }
    // A command Codex read as reading, searching or listing files.
    if (eq(kind, "read") or eq(kind, "search") or eq(kind, "list")) {
        return .{ .name = "Bash", .input = try object1(arena, "command", title), .summary = title };
    }
    if (eq(kind, "edit") or eq(kind, "delete") or eq(kind, "move")) {
        var paths: std.ArrayList([]const u8) = .empty;
        for (json.Value.asArray(update.get("locations")) orelse &.{}) |l| {
            if (strAt(l, "path")) |x| try paths.append(arena, x);
        }
        const files = try std.mem.join(arena, ", ", paths.items);
        var input = json.empty_object;
        if (raw) |r| {
            for (r.object.keys(), r.object.values()) |k, v| try json.put(arena, &input, k, v);
        }
        try json.put(arena, &input, "files", .{ .string = files });
        return .{ .name = "apply_patch", .input = input, .summary = files };
    }
    return .{
        .name = if (title.len == 0) "tool" else title,
        .input = raw orelse json.empty_object,
        .summary = title,
    };
}

/// Whether a tool call is a web search of Codex (codex-acp's WebSearchReporter): told as it runs, its rawInput names
/// the item's type; replayed, it is a search with an action. Its start does not know yet what it searches for.
pub fn isWebSearch(update: Value) bool {
    const raw = rawOf(update);
    if (strAt(raw, "type")) |t| {
        if (eq(t, "webSearch")) return true;
    }
    const kind = strAt(update, "kind") orelse return false;
    return eq(kind, "search") and raw != null and raw.?.get("action") != null;
}

/// A tool call as the conversation shows it.
pub fn toolUse(arena: Allocator, update: Value) Allocator.Error!?p.TranscriptBlock {
    const call = try toolCall(arena, update) orelse return null;
    return .{ .tool_use = .{
        .id = strAt(update, "toolCallId"),
        .input = try util.clip(arena, try map.stringifyPretty(arena, call.input), MAX_TOOL),
        .name = try util.clip(arena, call.name, MAX_SUMMARY),
        .summary = if (call.summary.len == 0) null else try util.clip(arena, call.summary, MAX_SUMMARY),
    } };
}

/// The name codex-acp makes of a model's id when the model has no display name of its own (its formatModelDisplayName):
/// "gpt-5.2-codex" is "5.2 Codex". Only ASCII letters are made capitals (model ids are ASCII).
pub fn displayNameOf(arena: Allocator, id: []const u8) Allocator.Error![]const u8 {
    const rest = std.mem.cutPrefix(u8, id, "gpt-") orelse id;
    var out: std.ArrayList(u8) = .empty;
    var parts = std.mem.tokenizeAny(u8, rest, "-/");
    while (parts.next()) |part| {
        if (out.items.len > 0) try out.append(arena, ' ');
        try out.append(arena, std.ascii.toUpper(part[0]));
        try out.appendSlice(arena, part[1..]);
    }
    return out.items;
}

/// The models of Codex a working server offers while its sessions run over codex-acp: codex-acp's, by its ids, named as
/// the app-server names them (with their efforts and default effort) where it lists the same id, so that a model reads
/// the same on either path. One the app-server does not list keeps codex-acp's name, unless codex-acp made it from the
/// id: then the id, as the app-server names such a model. Without codex-acp's list (not read yet), the app-server's.
pub fn mergeModels(
    arena: Allocator,
    acp: ?[]const p.AgentModel,
    server: ?[]const p.AgentModel,
) Allocator.Error!?[]const p.AgentModel {
    const list = acp orelse return server;
    if (list.len == 0) return server;
    const out = try arena.alloc(p.AgentModel, list.len);
    for (list, out) |m, *o| {
        o.* = m;
        for (server orelse &.{}) |s| {
            if (eq(s.id, m.id)) {
                o.* = s;
                break;
            }
        } else if (eq(m.name, try displayNameOf(arena, m.id))) {
            o.name = m.id;
        }
    }
    return out;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

test "the_version_is_read_from_what_codex_acp_version_prints" {
    try testing.expectEqualStrings("2.16.1", codexAcpVersionOf("@agentclientprotocol/codex-acp 2.16.1\n").?);
    try testing.expectEqualStrings("2.17.0", codexAcpVersionOf("2.17.0\n").?);
    try testing.expectEqual(null, codexAcpVersionOf("codex-acp"));
}

test "codexs_tools_are_named_as_a_session_of_codex_names_them" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const cases = [_]struct { []const u8, []const u8, ?[]const u8 }{
        .{ "{\"toolCallId\":\"1\",\"kind\":\"execute\",\"title\":\"ls -la\",\"rawInput\":{\"command\":\"/bin/zsh -lc 'ls -la'\",\"cwd\":\"/w\"}}", "Bash", "{\"command\":\"ls -la\"}" },
        .{ "{\"toolCallId\":\"2\",\"kind\":\"read\",\"title\":\"Read file 'a.txt'\",\"locations\":[{\"path\":\"a.txt\"}]}", "Bash", "{\"command\":\"Read file 'a.txt'\"}" },
        .{ "{\"toolCallId\":\"3\",\"kind\":\"execute\",\"title\":\"gasho: set_steps\",\"rawInput\":{\"server\":\"gasho\",\"tool\":\"set_steps\",\"arguments\":{\"steps\":[]}}}", "mcp__gasho__set_steps", "{\"steps\":[]}" },
        .{ "{\"toolCallId\":\"4\",\"kind\":\"edit\",\"title\":\"Edit files\",\"locations\":[{\"path\":\"/w/a.rs\"}]}", "apply_patch", null },
        .{ "{\"toolCallId\":\"5\",\"kind\":\"search\",\"title\":\"Searching the Web\",\"rawInput\":{\"query\":\"acp\",\"action\":null}}", "WebSearch", "{\"query\":\"acp\"}" },
        .{ "{\"toolCallId\":\"7\",\"kind\":\"search\",\"title\":\"Web search\",\"rawInput\":{\"type\":\"webSearch\",\"id\":\"7\",\"query\":\"\",\"action\":null}}", "WebSearch", "{}" },
        .{ "{\"toolCallId\":\"8\",\"title\":\"Find in page for 'acp' in https://example.com/\",\"rawInput\":{\"type\":\"webSearch\",\"id\":\"8\",\"query\":\"\",\"action\":{\"type\":\"findInPage\",\"url\":\"https://example.com/\",\"pattern\":\"acp\"}}}", "WebSearch", "{\"url\":\"https://example.com/\",\"pattern\":\"acp\"}" },
        .{ "{\"toolCallId\":\"6\",\"name\":\"view_image\",\"kind\":\"read\",\"title\":\"View Image /w/a.png\",\"rawInput\":{\"path\":\"/w/a.png\"}}", "Read", "{\"file_path\":\"/w/a.png\"}" },
    };
    for (cases) |case| {
        const block = (try toolUse(a, try json.parse(a, case[0]))).?.tool_use;
        try testing.expectEqualStrings(case[1], block.name);
        const input = try json.parse(a, block.input);
        if (case[2]) |want| try testing.expectEqualStrings(want, try json.stringifyAlloc(a, input));
    }
}

test "the_models_are_named_as_the_app_server_names_them" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const acp = [_]p.AgentModel{
        .{ .id = "gpt-5.2-codex", .name = "5.2 Codex", .efforts = &.{ "low", "medium", "high", "xhigh" } },
        .{ .id = "gpt-5.1-mini", .name = "5.1 Mini", .efforts = &.{"medium"} },
        .{ .id = "o3", .name = "Reasoner", .efforts = &.{} },
    };
    const server = [_]p.AgentModel{.{ .id = "gpt-5.2-codex", .name = "gpt-5.2-codex", .efforts = &.{"low"}, .default_effort = "medium" }};
    const merged = (try mergeModels(a, &acp, &server)).?;
    try testing.expectEqualStrings("gpt-5.2-codex", merged[0].name);
    try testing.expectEqualStrings("medium", merged[0].default_effort.?);
    try testing.expectEqualStrings("gpt-5.1-mini", merged[1].name);
    try testing.expectEqualStrings("Reasoner", merged[2].name);
    const alone = (try mergeModels(a, &acp, null)).?;
    try testing.expectEqualStrings("gpt-5.2-codex", alone[0].name);
    try testing.expectEqualStrings("gpt-5.1-mini", alone[1].name);
    // Without codex-acp's, the app-server's stands.
    try testing.expectEqual(@as([]const p.AgentModel, &server).ptr, (try mergeModels(a, null, &server)).?.ptr);
    try testing.expectEqual(null, try mergeModels(a, &.{}, null));
}
