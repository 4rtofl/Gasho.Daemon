// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What Codex's app-server says, in Gasho's terms (codex_map.rs): a thread's status, the items of its conversation, and
//! the approvals it asks for. The app-server's messages are read as JSON, field by field, as the TypeScript version
//! reads only the fields it uses.
//!
//! Nothing is freed one by one: what is returned is in `arena`, and its texts may point into the JSON given. Clone
//! (base/clone.zig) what outlives either.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const clone = @import("../base/clone.zig").clone;
const int = @import("../proto/int.zig");
const p = @import("../proto/protocol.zig");
const orchestration = @import("../system/orchestration.zig");
const skills = @import("../session/skills.zig");
const simplify = @import("../visual/simplify.zig");
const screen = @import("../visual/screen.zig");

const Value = json.Value;
const Entry = p.TranscriptEntry;
const Block = p.TranscriptBlock;

/// As for Claude Code's transcripts (transcript.rs) and hooks (hooks.rs).
const MAX_TEXT = 40000;
const MAX_TOOL = 2000;
const MAX_SUMMARY = 300;
const MAX_HOOK_SUMMARY = 200;
/// The command that compacts a thread (thread/compact/start), offered with Codex's skills after "/".
const COMPACT = "compact";
const COMPACT_DESCRIPTION = "これまでの会話を要約して、コンテキストを空けます";

fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn is(v: ?Value, want: []const u8) bool {
    return eq(Value.asString(v) orelse return false, want);
}

fn get(v: ?Value, key: []const u8) ?Value {
    return (v orelse return null).get(key);
}

fn items(v: ?Value) []const Value {
    return Value.asArray(v) orelse &.{};
}

/// A field that is a non-empty string.
fn strField(v: Value, key: []const u8) ?[]const u8 {
    return util.nonEmpty(v, key);
}

/// An object of the fields of `x`, in their order (`json!`).
fn obj(arena: Allocator, x: anytype) Allocator.Error!Value {
    return json.from(arena, x);
}

fn str(s: []const u8) Value {
    return .{ .string = s };
}

fn strings(arena: Allocator, list: []const []const u8) Allocator.Error!Value {
    var out: json.Array = .empty;
    for (list) |s| try out.append(arena, str(s));
    return .{ .array = out };
}

/// idle, busy, or waiting for an answer. After a system error the thread takes the next input, as an idle one does.
pub fn sessionStatusOf(status: ?Value) p.SessionStatus {
    const kind = Value.asString(get(status, "type")) orelse return .unknown;
    if (eq(kind, "idle") or eq(kind, "systemError")) return .idle;
    if (!eq(kind, "active")) return .unknown;
    for (items(get(status, "activeFlags"))) |f| {
        if (is(f, "waitingOnApproval") or is(f, "waitingOnUserInput")) return .waiting;
    }
    return .busy;
}

/// What turn/start takes as an input: its text (none when it is empty), then the images Codex is to see.
pub fn userInput(arena: Allocator, text: []const u8, images: []const []const u8) Allocator.Error!Value {
    var out: json.Array = .empty;
    if (text.len > 0) try out.append(arena, try obj(arena, .{ .type = "text", .text = text, .text_elements = @as([]const Value, &.{}) }));
    for (images) |path| try out.append(arena, try obj(arena, .{ .type = "localImage", .path = path }));
    return .{ .array = out };
}

/// What an input to a session of Codex asks for. As in Claude Code, a text that starts with "!" is a command for the
/// shell (thread/shellCommand), and "/compact" compacts the thread; the rest is a message, which starts a turn.
pub const InputKind = union(enum) {
    shell: []const u8,
    compact,
    message,
};

pub fn inputKind(text: []const u8) InputKind {
    if (std.mem.cutPrefix(u8, text, "!")) |command| return .{ .shell = js.trim(command) };
    if (eq(js.trim(text), "/" ++ COMPACT)) return .compact;
    return .message;
}

/// The name a message gives after "/" ("/review-agent the last commit" → "review-agent").
pub fn slashName(text: []const u8) ?[]const u8 {
    const rest = std.mem.cutPrefix(u8, text, "/") orelse return null;
    var view: std.unicode.Utf8Iterator = .{ .bytes = rest, .i = 0 };
    var end: usize = 0;
    while (view.nextCodepoint()) |c| {
        if (js.isSpace(c)) break;
        end = view.i;
    }
    return if (end == 0) null else rest[0..end];
}

/// The skills of skills/list that are on, in its order.
const ListedSkills = struct {
    dirs: []const Value,
    of_dir: []const Value = &.{},

    fn init(listed: Value) ListedSkills {
        return .{ .dirs = items(listed.get("data")) };
    }

    fn next(it: *ListedSkills) ?Value {
        while (true) {
            while (it.of_dir.len > 0) {
                const s = it.of_dir[0];
                it.of_dir = it.of_dir[1..];
                if (Value.asBool(s.get("enabled")) != false) return s;
            }
            if (it.dirs.len == 0) return null;
            it.of_dir = items(it.dirs[0].get("skills"));
            it.dirs = it.dirs[1..];
        }
    }
};

/// The file of the skill of this name that skills/list gives, for turn/start to use it.
pub fn skillPath(listed: Value, name: []const u8) ?[]const u8 {
    var it: ListedSkills = .init(listed);
    while (it.next()) |s| {
        if (is(s.get("name"), name)) return Value.asString(s.get("path"));
    }
    return null;
}

/// The order of two texts by their UTF-16 code units, as JavaScript compares them.
fn utf16Less(a: []const u8, b: []const u8) bool {
    var i: usize = 0;
    while (i < a.len and i < b.len and a[i] == b[i]) i += 1;
    if (i == a.len) return i < b.len;
    if (i == b.len) return false;
    // UTF-8 keeps the order of code points; UTF-16 differs only where a character outside the BMP (a lead byte of
    // 0xf0 and more, a surrogate in UTF-16) meets one of U+E000..U+FFFF (lead byte 0xee or 0xef).
    var at = i;
    while (at > 0 and a[at] & 0xc0 == 0x80) at -= 1;
    const x = a[at];
    const y = b[at];
    if (x >= 0xf0 and (y == 0xee or y == 0xef)) return true;
    if (y >= 0xf0 and (x == 0xee or x == 0xef)) return false;
    return a[i] < b[i];
}

fn skillLess(_: void, a: p.SkillInfo, b: p.SkillInfo) bool {
    return utf16Less(a.name, b.name);
}

fn short(v: ?Value) ?[]const u8 {
    const d = Value.asString(v) orelse return null;
    return if (js.trim(d).len == 0) null else d;
}

/// What "/" offers in a session of Codex: compacting the thread, then the skills of skills/list by name. A skill
/// named "compact" is left out, as "/compact" compacts.
pub fn skillsOf(arena: Allocator, listed: Value) Allocator.Error![]const p.SkillInfo {
    var taken: std.array_hash_map.String(void) = .empty;
    try taken.put(arena, COMPACT, {});
    var out: std.ArrayList(p.SkillInfo) = .empty;
    try out.append(arena, .{ .name = COMPACT, .description = COMPACT_DESCRIPTION });
    var it: ListedSkills = .init(listed);
    while (it.next()) |s| {
        const name = strField(s, "name") orelse continue;
        if ((try taken.getOrPut(arena, name)).found_existing) continue;
        const description = short(get(s.get("interface"), "shortDescription")) orelse
            short(s.get("shortDescription")) orelse short(s.get("description"));
        try out.append(arena, .{
            .name = name,
            .description = if (description) |d| try skills.oneLine(arena, d) else null,
        });
    }
    std.mem.sort(p.SkillInfo, out.items[1..], {}, skillLess);
    return out.items;
}

/// What turn/start takes for a message that names a skill after "/": its text as typed, its images, and the skill.
pub fn skillInput(arena: Allocator, text: []const u8, images: []const []const u8, name: []const u8, path: []const u8) Allocator.Error!Value {
    var input = try userInput(arena, text, images);
    try input.array.append(arena, try obj(arena, .{ .type = "skill", .name = name, .path = path }));
    return input;
}

/// What thread/settings/update takes, and Codex tells, as the `serviceTier` of a thread with Fast on.
pub const FAST_TIER = "priority";

/// One of the models Codex offers (model/list).
pub const CodexModel = struct {
    /// What turn/start and config's `model` take for it.
    id: []const u8,
    name: []const u8,
    efforts: []const []const u8,
    default_effort: ?[]const u8,
    /// The one Codex uses when the person's config names none.
    is_default: bool,
    /// It has the service tier FAST_TIER, which Codex names Fast.
    fast: bool,

    /// The model as Gasho lists it to switch to.
    pub fn agentModel(m: CodexModel) p.AgentModel {
        return .{
            .id = m.id,
            .name = m.name,
            .efforts = m.efforts,
            .default_effort = m.default_effort,
            .fast = if (m.fast) true else null,
        };
    }
};

/// The models of a page of model/list: each with what turn/start takes for it, its name, and its effort levels. One
/// that is hidden is left out, as Codex's own picker leaves it out. What Gasho lists and what it takes come both from
/// here, so that they agree.
pub fn modelsOf(arena: Allocator, page: Value) Allocator.Error![]const CodexModel {
    var out: std.ArrayList(CodexModel) = .empty;
    for (items(page.get("data"))) |m| {
        if (Value.asBool(m.get("hidden")) == true) continue;
        const id = strField(m, "model") orelse strField(m, "id") orelse continue;
        var efforts: std.ArrayList([]const u8) = .empty;
        for (items(m.get("supportedReasoningEfforts"))) |e| {
            if (strField(e, "reasoningEffort")) |x| try efforts.append(arena, x);
        }
        var fast = false;
        for (items(m.get("serviceTiers"))) |t| {
            if (is(t.get("id"), FAST_TIER)) fast = true;
        }
        try out.append(arena, .{
            .name = strField(m, "displayName") orelse id,
            .efforts = efforts.items,
            .default_effort = strField(m, "defaultReasoningEffort"),
            .is_default = Value.asBool(m.get("isDefault")) == true,
            .fast = fast,
            .id = id,
        });
    }
    return out.items;
}

/// `new Date(ms).toISOString()` of a number; none for anything else (and for a time Date cannot hold).
fn tsOf(arena: Allocator, ms: ?Value) Allocator.Error!?[]const u8 {
    const x = Value.asFloat(ms) orelse return null;
    if (!(std.math.isFinite(x) and @abs(x) <= 8.64e15)) return null;
    var buf: [40]u8 = undefined;
    return try arena.dupe(u8, util.isoTime(&buf, @trunc(x)));
}

/// `${v}` of a field that may be missing.
pub fn textOf(arena: Allocator, v: ?Value) Allocator.Error![]const u8 {
    return js.stringOf(arena, v orelse return "undefined");
}

fn itemId(arena: Allocator, item: Value) Allocator.Error![]const u8 {
    return textOf(arena, item.get("id"));
}

fn entry(uuid: []const u8, ts: ?[]const u8, role: p.TranscriptEntryRole, blocks: []const Block) Entry {
    return .{ .uuid = uuid, .ts = ts, .role = role, .blocks = blocks };
}

fn one(arena: Allocator, x: anytype) Allocator.Error![]const @TypeOf(x) {
    return arena.dupe(@TypeOf(x), &.{x});
}

fn textBlock(text: []const u8) Block {
    return .{ .text = .{ .text = text } };
}

fn idOf(arena: Allocator, item: Value) Allocator.Error!?[]const u8 {
    return if (item.get("id")) |v| try js.stringOf(arena, v) else null;
}

fn toolUse(arena: Allocator, item: Value, name: []const u8, input: Value, summary: ?[]const u8) Allocator.Error!Entry {
    return entry(
        try std.fmt.allocPrint(arena, "{s}:use", .{try itemId(arena, item)}),
        try tsOf(arena, item.get("startedAtMs")),
        .assistant,
        try one(arena, @as(Block, .{ .tool_use = .{
            .id = try idOf(arena, item),
            .input = try util.clip(arena, try js.stringify(arena, input), MAX_TOOL),
            .name = name,
            .summary = summary,
        } })),
    );
}

/// `completedAtMs`, else `startedAtMs`.
fn endedAt(item: Value) ?Value {
    const at = item.get("completedAtMs") orelse return item.get("startedAtMs");
    return if (at == .null) item.get("startedAtMs") else at;
}

fn toolResult(arena: Allocator, item: Value, content: []const u8, is_error: bool) Allocator.Error!Entry {
    return entry(
        try std.fmt.allocPrint(arena, "{s}:result", .{try itemId(arena, item)}),
        try tsOf(arena, endedAt(item)),
        .user,
        try one(arena, @as(Block, .{ .tool_result = .{
            .content = content,
            .is_error = is_error,
            .tool_use_id = try idOf(arena, item),
        } })),
    );
}

/// `{ ...a, key: v }` for the fields that are there: JSON has no undefined, so a field that is missing stays out.
fn put(arena: Allocator, o: *Value, key: []const u8, v: ?Value) Allocator.Error!void {
    if (v) |x| try json.put(arena, o, key, x);
}

fn changesOf(item: Value) []const Value {
    return items(item.get("changes"));
}

fn fileChangeInput(arena: Allocator, item: Value) Allocator.Error!Value {
    var changes: json.Array = .empty;
    for (changesOf(item)) |c| {
        var o = json.empty_object;
        try put(arena, &o, "path", c.get("path"));
        try put(arena, &o, "kind", get(c.get("kind"), "type"));
        try put(arena, &o, "move_path", movePathOf(c));
        try put(arena, &o, "diff", c.get("diff"));
        try changes.append(arena, o);
    }
    var o = json.empty_object;
    try json.put(arena, &o, "changes", .{ .array = changes });
    return o;
}

/// The paths of the files a change changes, as `String(path)`.
fn pathsOf(arena: Allocator, item: Value) Allocator.Error![]const []const u8 {
    const changes = changesOf(item);
    const out = try arena.alloc([]const u8, changes.len);
    for (changes, out) |c, *o| o.* = try textOf(arena, c.get("path"));
    return out;
}

/// Where an update moves its file to (`kind.move_path`), when it renames it.
fn movePathOf(change: Value) ?Value {
    const kind = change.get("kind") orelse return null;
    const to = kind.get("move_path") orelse kind.get("movePath") orelse return null;
    return if (to == .null) null else to;
}

/// The files a change changes as a card names them: `a.txt`, or `a.txt → b.txt` for one it moves.
fn shownPathsOf(arena: Allocator, item: Value) Allocator.Error![]const []const u8 {
    const changes = changesOf(item);
    const out = try arena.alloc([]const u8, changes.len);
    for (changes, out) |c, *o| {
        const path = try textOf(arena, c.get("path"));
        o.* = if (movePathOf(c)) |to|
            try std.fmt.allocPrint(arena, "{s} → {s}", .{ path, try textOf(arena, to) })
        else
            path;
    }
    return out;
}

fn refused(status: ?Value) bool {
    return is(status, "failed") or is(status, "declined");
}

/// A call of a tool, in the terms of Claude Code's conversation: the name Claude Code shows for such a tool, its input,
/// and what it worked on (the summary of the call, and of the hooks of its start and end).
pub const ToolCall = struct {
    name: []const u8,
    input: Value,
    summary: []const u8,
    /// Shown as soon as it starts: what it works on is known then.
    shown_at_start: bool,

    /// What the hooks of its start and end say it worked on, as those of Claude Code's tools do (hooks.rs).
    pub fn hookSummary(c: ToolCall, arena: Allocator) Allocator.Error![]const u8 {
        return util.clip(arena, c.summary, MAX_HOOK_SUMMARY);
    }
};

/// The command as the agent wrote it. Codex runs it with a shell, quoted as one word (`/bin/zsh -lc 'ls -la'`,
/// `/bin/zsh -lc "sed -n '1p' a"`); none for a command quoted otherwise.
pub fn unwrapped(arena: Allocator, command: []const u8) Allocator.Error!?[]const u8 {
    const space = std.mem.findScalar(u8, command, ' ') orelse return null;
    if (!std.mem.endsWith(u8, command[0..space], "sh")) return null;
    const rest = command[space + 1 ..];
    const word = std.mem.cutPrefix(u8, rest, "-lc ") orelse std.mem.cutPrefix(u8, rest, "-c ") orelse return null;
    if (std.mem.cutPrefix(u8, word, "'")) |w| {
        if (std.mem.cutSuffix(u8, w, "'")) |inner| {
            return if (std.mem.findScalar(u8, inner, '\'') == null) inner else null;
        }
    }
    const opened = std.mem.cutPrefix(u8, word, "\"") orelse return null;
    const inner = std.mem.cutSuffix(u8, opened, "\"") orelse return null;
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < inner.len) : (i += 1) {
        switch (inner[i]) {
            '\\' => {
                i += 1;
                if (i >= inner.len) return null;
                switch (inner[i]) {
                    '"', '\\', '$', '`' => try out.append(arena, inner[i]),
                    else => return null,
                }
            },
            '"', '$', '`' => return null,
            else => try out.append(arena, inner[i]),
        }
    }
    return out.items;
}

/// The subagents a call about subagents is about: the ids of their threads.
pub fn agentsOf(arena: Allocator, item: Value) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    for (items(item.get("receiverThreadIds"))) |v| {
        if (Value.asString(v)) |s| try out.append(arena, s);
    }
    return out.items;
}

/// The fields of a web search's action, less its type and nulls, that `input` does not have.
fn addAction(arena: Allocator, input: *Value, action: ?Value) Allocator.Error!void {
    const o = Value.asObject(action) orelse return;
    for (o.keys(), o.values()) |k, v| {
        if (eq(k, "type") or v == .null or input.object.contains(k)) continue;
        try json.put(arena, input, k, v);
    }
}

/// The tool call an item is; none for the rest (messages, reasoning). A command is Claude Code's Bash, as the agent
/// wrote it; a file change is Codex's apply_patch, about the files it changes; an MCP tool is named as Claude Code
/// names one; starting a subagent is Agent (the other calls about subagents keep Codex's names); a web search is
/// WebSearch, and looking at an image is Read.
pub fn toolOf(arena: Allocator, item: Value) Allocator.Error!?ToolCall {
    var input = json.empty_object;
    const kind = strField(item, "type") orelse return null;
    var name: []const u8 = undefined;
    var summary: ?[]const u8 = null;
    var shown_at_start = true;
    if (eq(kind, "commandExecution")) {
        if (item.get("command")) |c| {
            const typed: ?[]const u8 = if (c == .string) try unwrapped(arena, c.string) else null;
            try json.put(arena, &input, "command", if (typed) |t| str(t) else c);
        }
        name = "Bash";
    } else if (eq(kind, "fileChange")) {
        name = "apply_patch";
        input = try fileChangeInput(arena, item);
        summary = try std.mem.join(arena, ", ", try pathsOf(arena, item));
    } else if (eq(kind, "mcpToolCall")) {
        name = try std.fmt.allocPrint(arena, "mcp__{s}__{s}", .{ try textOf(arena, item.get("server")), try textOf(arena, item.get("tool")) });
        if (item.get("arguments")) |a| {
            if (a == .object) input = a;
        }
    } else if (eq(kind, "collabAgentToolCall")) {
        const prompt = strField(item, "prompt");
        // The model and effort of a subagent are not known until it has started: only what it is asked is shown, so
        // that the call reads the same when it starts and once it has.
        if (is(item.get("tool"), "spawnAgent")) {
            if (prompt) |x| try json.put(arena, &input, "prompt", str(x));
            name = "Agent";
        } else {
            const agents = try agentsOf(arena, item);
            summary = prompt orelse try std.mem.join(arena, ", ", agents);
            try json.put(arena, &input, "agents", try strings(arena, agents));
            if (prompt) |x| try json.put(arena, &input, "prompt", str(x));
            name = try textOf(arena, item.get("tool"));
        }
    } else if (eq(kind, "webSearch")) {
        // What it searches for is known once it has.
        if (strField(item, "query")) |q| try json.put(arena, &input, "query", str(q));
        try addAction(arena, &input, item.get("action"));
        name = "WebSearch";
        shown_at_start = false;
    } else if (eq(kind, "imageView")) {
        try put(arena, &input, "file_path", item.get("path"));
        name = "Read";
    } else return null;
    return .{
        .name = name,
        .input = input,
        .summary = summary orelse try util.inputSummary(arena, input, std.math.maxInt(usize)),
        .shown_at_start = shown_at_start,
    };
}

const Result = struct { []const u8, bool };

/// An MCP tool's result: the text it gave, else its structured content, or its error.
fn mcpResult(arena: Allocator, item: Value) Allocator.Error!Result {
    if (Value.asString(get(item.get("error"), "message"))) |m| return .{ m, true };
    const result = item.get("result");
    var texts: std.ArrayList([]const u8) = .empty;
    for (items(get(result, "content"))) |c| {
        if (!is(c.get("type"), "text")) continue;
        if (Value.asString(c.get("text"))) |t| try texts.append(arena, t);
    }
    var text: []const u8 = "";
    if (texts.items.len == 0) {
        if (get(result, "structuredContent")) |v| {
            if (v != .null) text = try js.stringify(arena, v);
        }
    } else text = try std.mem.join(arena, "\n", texts.items);
    return .{ text, refused(item.get("status")) };
}

/// What the subagents a call is about did: each one's state, and what it said last.
fn agentsSaid(arena: Allocator, item: Value) Allocator.Error![]const u8 {
    const states = Value.asObject(item.get("agentsStates")) orelse return "";
    var parts: std.ArrayList([]const u8) = .empty;
    for (states.keys(), states.values()) |id, state| {
        const status = try textOf(arena, state.get("status"));
        try parts.append(arena, if (strField(state, "message")) |m|
            try std.fmt.allocPrint(arena, "{s}: {s}\n{s}", .{ id, status, m })
        else
            try std.fmt.allocPrint(arena, "{s}: {s}", .{ id, status }));
    }
    return std.mem.join(arena, "\n\n", parts.items);
}

/// A command run with "!" (thread/shellCommand), as Claude Code records one of its shell mode, which the browsers show
/// as such: the command as typed, then what it printed. Codex gives stdout and stderr together; a command that failed
/// has all of it as stderr, as Claude Code records a failed one.
fn userShell(arena: Allocator, item: Value) Allocator.Error![]const Entry {
    // Codex runs it wrapped ("/bin/zsh -lc '…'"); its one action holds it as typed.
    const actions = Value.asArray(item.get("commandActions"));
    const command = Value.asString(if (actions != null and actions.?.len == 1)
        actions.?[0].get("command")
    else
        item.get("command")) orelse "";
    const output = try util.clip(arena, Value.asString(item.get("aggregatedOutput")) orelse "", MAX_TEXT);
    const failed = refused(item.get("status")) or exitedBadly(item);
    const stdout: []const u8 = if (failed) "" else output;
    const stderr: []const u8 = if (failed) output else "";
    const id = try itemId(arena, item);
    return arena.dupe(Entry, &.{
        entry(
            try std.fmt.allocPrint(arena, "{s}:use", .{id}),
            try tsOf(arena, item.get("startedAtMs")),
            .user,
            try one(arena, textBlock(try std.fmt.allocPrint(arena, "<bash-input>{s}</bash-input>", .{command}))),
        ),
        entry(
            try std.fmt.allocPrint(arena, "{s}:result", .{id}),
            try tsOf(arena, endedAt(item)),
            .user,
            try one(arena, textBlock(try std.fmt.allocPrint(arena, "<bash-stdout>{s}</bash-stdout><bash-stderr>{s}</bash-stderr>", .{ stdout, stderr }))),
        ),
    });
}

fn exitedBadly(item: Value) bool {
    const code = Value.asFloat(item.get("exitCode")) orelse return false;
    return code != 0.0;
}

/// What a tool call gave once it ended, and whether it failed.
fn resultOf(arena: Allocator, item: Value) Allocator.Error!Result {
    const status = item.get("status");
    const kind = Value.asString(item.get("type")) orelse return .{ "", false };
    if (eq(kind, "commandExecution")) {
        const output = Value.asString(item.get("aggregatedOutput")) orelse "";
        return .{ output, refused(status) or exitedBadly(item) };
    }
    if (eq(kind, "fileChange")) return .{ try std.mem.join(arena, "\n", try pathsOf(arena, item)), refused(status) };
    if (eq(kind, "mcpToolCall")) return mcpResult(arena, item);
    if (eq(kind, "collabAgentToolCall")) return .{ try agentsSaid(arena, item), refused(status) };
    if (eq(kind, "webSearch")) {
        const results = item.get("results") orelse return .{ "", false };
        return .{ if (results == .null) "" else try js.stringify(arena, results), false };
    }
    return .{ "", false };
}

/// Whether a tool call failed (or was declined).
pub fn toolFailed(arena: Allocator, item: Value) Allocator.Error!bool {
    return (try resultOf(arena, item))[1];
}

/// The entries of an item. A tool call shows as a call when it starts (or once it has, see toolOf), and with its
/// result when it ends; the rest shows once it is complete. Reasoning is not shown.
pub fn entriesOfItem(arena: Allocator, item: Value, started: bool) Allocator.Error![]const Entry {
    const ts = try tsOf(arena, item.get("startedAtMs"));
    const in_progress = started or is(item.get("status"), "inProgress");
    // A command run with "!" is recorded once it has ended, as Claude Code records one.
    if (is(item.get("type"), "commandExecution") and is(item.get("source"), "userShell")) {
        if (in_progress) return &.{};
        return userShell(arena, item);
    }
    if (try toolOf(arena, item)) |call| {
        if (started and !call.shown_at_start) return &.{};
        const most: usize = if (orchestration.isOnSubtasks(call.name)) orchestration.MAX_ANSWER_SHOWN else MAX_TOOL;
        const use = try toolUse(arena, item, call.name, call.input, try util.clip(arena, call.summary, MAX_SUMMARY));
        if (in_progress) return one(arena, use);
        const content, const is_error = try resultOf(arena, item);
        return arena.dupe(Entry, &.{ use, try toolResult(arena, item, try util.clip(arena, content, most), is_error) });
    }
    const kind: ?[]const u8 = Value.asString(item.get("type"));
    const k = kind orelse "";
    if (eq(k, "contextCompaction")) {
        if (started) return &.{};
        var e = entry(try itemId(arena, item), ts, .system, try one(arena, textBlock("Conversation compacted")));
        e.compaction = .mark;
        return one(arena, e);
    }
    if (eq(k, "userMessage")) {
        if (started) return &.{};
        const content = items(item.get("content"));
        const text = try textsOf(arena, content);
        var blocks: std.ArrayList(Block) = .empty;
        if (text.len > 0) try blocks.append(arena, textBlock(try util.clip(arena, text, MAX_TEXT)));
        // An image sent from Gasho is also mentioned in the text, which shows it as Claude Code's attachments show;
        // one sent otherwise (from Codex's own screen) shows as an image.
        for (content) |c| {
            if (!is(c.get("type"), "localImage")) continue;
            const path = Value.asString(c.get("path")) orelse continue;
            if (!try mentions(arena, text, path)) try blocks.append(arena, .image);
        }
        if (blocks.items.len == 0) return &.{};
        return one(arena, entry(try itemId(arena, item), ts, .user, blocks.items));
    }
    // The plan a turn in Plan ends with: Codex asks nothing about it.
    if (eq(k, "agentMessage") or eq(k, "plan")) {
        const text = Value.asString(item.get("text")) orelse return &.{};
        if (started or text.len == 0) return &.{};
        return one(arena, entry(try itemId(arena, item), ts, .assistant, try one(arena, textBlock(try util.clip(arena, text, MAX_TEXT)))));
    }
    if (eq(k, "reasoning")) return &.{};
    if (started) return &.{};
    var input = json.empty_object;
    if (Value.asObject(item)) |o| {
        for (o.keys(), o.values()) |key, v| {
            if (eq(key, "type") or eq(key, "id") or eq(key, "startedAtMs") or eq(key, "completedAtMs")) continue;
            try json.put(arena, &input, key, v);
        }
    }
    var e = try toolUse(arena, item, try textOf(arena, item.get("type")), input, null);
    e.uuid = try itemId(arena, item);
    return one(arena, e);
}

/// Whether a line of `text` is "@path" (blanks around it apart).
fn mentions(arena: Allocator, text: []const u8, path: []const u8) Allocator.Error!bool {
    const line = try std.fmt.allocPrint(arena, "@{s}", .{path});
    var lines = std.mem.splitScalar(u8, text, '\n');
    while (lines.next()) |l| {
        if (eq(screen.trimWhite(l), line)) return true;
    }
    return false;
}

/// What the id of the entry with the error that a turn ended with ends in, which tells it from what else gasho-daemon
/// says in a conversation.
pub const TURN_ERROR = ":error";

/// The error that a turn ended with, when the entry is that.
pub fn turnError(e: Entry) ?[]const u8 {
    if (e.blocks.len == 0) return null;
    return switch (e.blocks[0]) {
        .text => |t| if (e.role == .system and std.mem.endsWith(u8, e.uuid, TURN_ERROR)) t.text else null,
        else => null,
    };
}

/// What a turn's end adds to the conversation: the mark of an interrupted turn, the error of a failed one.
pub fn entriesOfTurnEnd(arena: Allocator, turn: Value) Allocator.Error![]const Entry {
    const ts = if (Value.asFloat(turn.get("completedAt"))) |s| try tsOf(arena, .{ .float = s * 1000.0 }) else null;
    const id = try textOf(arena, turn.get("id"));
    const status = Value.asString(turn.get("status")) orelse return &.{};
    if (eq(status, "interrupted")) {
        var e = entry(try std.fmt.allocPrint(arena, "{s}:interrupted", .{id}), ts, .user, try one(arena, textBlock("[Request interrupted by user]")));
        e.interrupted = true;
        return one(arena, e);
    }
    if (eq(status, "failed")) {
        const message = errorMessage(turn) orelse return &.{};
        return one(arena, entry(
            try std.fmt.allocPrint(arena, "{s}" ++ TURN_ERROR, .{id}),
            ts,
            .system,
            try one(arena, textBlock(try util.clip(arena, message, MAX_TEXT))),
        ));
    }
    return &.{};
}

/// The message of a turn's error (`turn.error?.message`), when it says one.
pub fn errorMessage(turn: Value) ?[]const u8 {
    const m = Value.asString(get(turn.get("error"), "message")) orelse return null;
    return if (m.len == 0) null else m;
}

/// An item of a conversation and the turn it is of.
pub const TurnItem = struct { turn_id: []const u8, item: Value };

/// A whole conversation, from its turns and its items (each of them in order).
pub fn transcriptOf(arena: Allocator, turns: []const Value, all: []const TurnItem) Allocator.Error![]const Entry {
    var entries: std.ArrayList(Entry) = .empty;
    for (turns) |turn| {
        if (Value.asString(turn.get("id"))) |id| {
            for (all) |i| {
                if (eq(i.turn_id, id)) try entries.appendSlice(arena, try entriesOfItem(arena, i.item, false));
            }
        }
        try entries.appendSlice(arena, try entriesOfTurnEnd(arena, turn));
    }
    return entries.items;
}

/// Whether the text of a message's entry (entriesOfItem) is not the whole message.
pub fn wasCut(text: []const u8) bool {
    return util.jsLen(text) > MAX_TEXT;
}

/// The whole text of an item that is a message, the person's or the agent's.
pub fn wholeText(arena: Allocator, item: Value) Allocator.Error!?[]const u8 {
    const kind = Value.asString(item.get("type")) orelse return null;
    if (eq(kind, "userMessage")) return try textsOf(arena, Value.asArray(item.get("content")) orelse return null);
    if (eq(kind, "agentMessage") or eq(kind, "plan")) return Value.asString(item.get("text"));
    return null;
}

/// The texts of a userMessage's content, as the person wrote them: one of a thread that ran over codex-acp has what was
/// told with the message in it.
fn textsOf(arena: Allocator, content: []const Value) Allocator.Error![]const u8 {
    var texts: std.ArrayList([]const u8) = .empty;
    for (content) |c| {
        if (!is(c.get("type"), "text")) continue;
        if (Value.asString(c.get("text"))) |t| try texts.append(arena, t);
    }
    return simplify.withoutNote(arena, try std.mem.join(arena, "\n", texts.items));
}

/// The last thing the agent said in a turn.
pub fn lastAgentText(turn_items: ?Value) ?[]const u8 {
    var i = Value.asArray(turn_items) orelse return null;
    while (i.len > 0) {
        const x = i[i.len - 1];
        i = i[0 .. i.len - 1];
        if (!is(x.get("type"), "agentMessage") and !is(x.get("type"), "plan")) continue;
        if (strField(x, "text")) |t| return t;
    }
    return null;
}

pub fn eventSummary(arena: Allocator, text: ?[]const u8) Allocator.Error!?[]const u8 {
    const t = text orelse return null;
    if (t.len == 0) return null;
    return try util.clip(arena, t, MAX_SUMMARY);
}

/// An approval or a question Codex waits for an answer to.
pub const CodexRequest = struct {
    /// The JSON-RPC id to answer.
    id: Value,
    method: []const u8,
    /// An object.
    params: Value,
    info: p.PermissionRequestInfo,
    /// What "always" is answered with: the allow from now on that Codex offers for this request, when the card can
    /// show what it allows (`info.always` names it). None: "always" cannot be answered.
    always_reply: ?Value,
};

/// `JSON.stringify(v, null, 2)`, with the keys in the order they have.
pub fn stringifyPretty(arena: Allocator, v: Value) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try writePretty(arena, v, 0, &out);
    return out.items;
}

fn newLine(arena: Allocator, out: *std.ArrayList(u8), depth: usize) Allocator.Error!void {
    try out.append(arena, '\n');
    for (0..depth) |_| try out.appendSlice(arena, "  ");
}

fn writePretty(arena: Allocator, v: Value, depth: usize, out: *std.ArrayList(u8)) Allocator.Error!void {
    if (v == .array and v.array.items.len > 0) {
        try out.append(arena, '[');
        for (v.array.items, 0..) |x, i| {
            if (i > 0) try out.append(arena, ',');
            try newLine(arena, out, depth + 1);
            try writePretty(arena, x, depth + 1, out);
        }
        try newLine(arena, out, depth);
        try out.append(arena, ']');
    } else if (v == .object and v.object.count() > 0) {
        try out.append(arena, '{');
        for (v.object.keys(), v.object.values(), 0..) |k, x, i| {
            if (i > 0) try out.append(arena, ',');
            try newLine(arena, out, depth + 1);
            try out.appendSlice(arena, try js.stringify(arena, str(k)));
            try out.appendSlice(arena, ": ");
            try writePretty(arena, x, depth + 1, out);
        }
        try newLine(arena, out, depth);
        try out.append(arena, '}');
    } else {
        try out.appendSlice(arena, try js.stringify(arena, v));
    }
}

fn optionsOf(q: Value) []const Value {
    return items(q.get("options"));
}

fn optionalClip(arena: Allocator, s: []const u8) Allocator.Error!?[]const u8 {
    return if (s.len == 0) null else try util.clip(arena, s, MAX_SUMMARY);
}

/// The request as Gasho's cards show it; none for one they cannot answer. `item`: the item it is about, as it started
/// (a file change's request does not say what it changes). All of it is copied into `arena`.
pub fn requestOf(
    arena: Allocator,
    id: Value,
    method: []const u8,
    params_given: Value,
    item: ?Value,
    now: i64,
) Allocator.Error!?CodexRequest {
    const params = try clone(arena, params_given);
    const reason = strField(params, "reason");
    var tool_name: []const u8 = undefined;
    var input = json.empty_object;
    var summary: ?[]const u8 = null;
    var always: ?[]const u8 = null;
    var always_reply: ?Value = null;
    var questions: ?[]const p.AskedQuestion = null;
    if (eq(method, "item/commandExecution/requestApproval")) {
        const command = Value.asString(params.get("command")) orelse "";
        tool_name = "Bash";
        try json.put(arena, &input, "command", str(command));
        try put(arena, &input, "cwd", params.get("cwd"));
        if (reason) |r| try json.put(arena, &input, "reason", str(r));
        summary = try util.clip(arena, command, MAX_SUMMARY);
        if (try commandAlways(arena, params)) |got| {
            always = got[0];
            var o = json.empty_object;
            try json.put(arena, &o, "decision", got[1]);
            always_reply = o;
        }
    } else if (eq(method, "item/fileChange/requestApproval")) {
        tool_name = "apply_patch";
        const joined = if (item) |i| try std.mem.join(arena, ", ", try shownPathsOf(arena, i)) else "";
        if (item) |i| input = try fileChangeInput(arena, i);
        // Only what Codex offers (availableDecisions): Codex 0.162.0 lists none for a file change, so it has no
        // "always". Then only when the card names every file it allows; a root to grant (grantRoot) would allow
        // more than those files.
        var offered = false;
        for (items(params.get("availableDecisions"))) |d| {
            if (is(d, "acceptForSession")) offered = true;
        }
        var files_known = false;
        if (item) |i| {
            const changes = changesOf(i);
            files_known = changes.len > 0;
            for (changes) |c| {
                if (strField(c, "path") == null) files_known = false;
            }
        }
        const no_root = if (params.get("grantRoot")) |g| g == .null else true;
        if (offered and files_known and no_root) {
            always = try std.fmt.allocPrint(arena, "このセッションの間、{s}", .{joined});
            always_reply = try obj(arena, .{ .decision = "acceptForSession" });
        }
        if (reason) |r| try json.put(arena, &input, "reason", str(r));
        summary = try optionalClip(arena, joined);
    } else if (eq(method, "item/permissions/requestApproval")) {
        tool_name = "Permissions";
        const why = Value.asString(params.get("reason")) orelse "";
        try put(arena, &input, "permissions", params.get("permissions"));
        try put(arena, &input, "cwd", params.get("cwd"));
        if (reason) |r| try json.put(arena, &input, "reason", str(r));
        // "Always" grants what is asked for the rest of the session: only when the card shows all of it.
        const grants = try granted(arena, params);
        const shown_whole = util.jsLen(try stringifyPretty(arena, input)) <= MAX_TOOL;
        if (shown_whole and grants.object.count() > 0) {
            always = "このセッションの間、要求された権限";
            var o = json.empty_object;
            try json.put(arena, &o, "permissions", grants);
            try json.put(arena, &o, "scope", str("session"));
            always_reply = o;
        }
        summary = try optionalClip(arena, why);
    } else if (eq(method, "item/tool/requestUserInput")) {
        tool_name = "AskUserQuestion";
        var asked: std.ArrayList(p.AskedQuestion) = .empty;
        // In the order JSON.stringify writes them: question, header, options (label, description).
        var shown: json.Array = .empty;
        for (items(params.get("questions"))) |q| {
            var options: std.ArrayList(p.AskedOption) = .empty;
            var shown_options: json.Array = .empty;
            for (optionsOf(q)) |o| {
                const label = try textOf(arena, o.get("label"));
                const description = strField(o, "description");
                try options.append(arena, .{ .label = label, .description = description });
                var so = json.empty_object;
                try json.put(arena, &so, "label", str(label));
                if (description) |d| try json.put(arena, &so, "description", str(d));
                try shown_options.append(arena, so);
            }
            const question = try textOf(arena, q.get("question"));
            const header = strField(q, "header");
            try asked.append(arena, .{ .header = header, .options = options.items, .question = question });
            var sq = json.empty_object;
            try json.put(arena, &sq, "question", str(question));
            if (header) |h| try json.put(arena, &sq, "header", str(h));
            try json.put(arena, &sq, "options", .{ .array = shown_options });
            try shown.append(arena, sq);
        }
        try json.put(arena, &input, "questions", .{ .array = shown });
        summary = try util.clip(arena, if (asked.items.len > 0) asked.items[0].question else "", MAX_SUMMARY);
        questions = asked.items;
    } else return null;
    const owned_id = try clone(arena, id);
    return .{
        .id = owned_id,
        .method = try arena.dupe(u8, method),
        .params = params,
        .info = .{
            .always = always,
            .at = now,
            .id = try std.fmt.allocPrint(arena, "codex-{s}", .{try js.stringOf(arena, owned_id)}),
            .input = try util.clip(arena, try stringifyPretty(arena, input), MAX_TOOL),
            .questions = questions,
            .summary = summary,
            .tool_name = tool_name,
        },
        .always_reply = always_reply,
    };
}

const Always = struct { []const u8, Value };

/// The rule Codex proposes, as the card names it.
fn ruleOf(arena: Allocator, amendment: ?Value) Allocator.Error!?[]const u8 {
    const a = Value.asArray(amendment) orelse return null;
    if (a.len == 0) return null;
    return try std.fmt.allocPrint(arena, "ずっと・すべての Codex で、「{s}」で始まるコマンド", .{try join(arena, a, " ")});
}

/// The allow from now on that Codex offers for a command, as the card names it, and the decision that answers it:
/// the rule Codex proposes for such commands, else not asking again for this command (or this host) in the session.
/// A Codex that does not list what it offers (availableDecisions) offers the rule it proposes, if any.
/// A rule stays in Codex's rules (`~/.codex/rules`) and allows every command that starts so, in every Codex session,
/// Gasho's or not: its name says so, so that it is not taken for one that lasts the session.
fn commandAlways(arena: Allocator, params: Value) Allocator.Error!?Always {
    const offered = Value.asArray(params.get("availableDecisions")) orelse {
        const amendment = params.get("proposedExecpolicyAmendment");
        const rule = try ruleOf(arena, amendment) orelse return null;
        var inner = json.empty_object;
        try json.put(arena, &inner, "execpolicy_amendment", amendment.?);
        var outer = json.empty_object;
        try json.put(arena, &outer, "acceptWithExecpolicyAmendment", inner);
        return .{ rule, outer };
    };
    for (offered) |d| {
        if (try ruleOf(arena, get(d.get("acceptWithExecpolicyAmendment"), "execpolicy_amendment"))) |rule| return .{ rule, d };
    }
    for (offered) |d| {
        if (!is(d, "acceptForSession")) continue;
        const host = if (params.get("networkApprovalContext")) |n| strField(n, "host") else null;
        const what = if (host) |h| try std.fmt.allocPrint(arena, "{s} への接続", .{h}) else "同じコマンド";
        return .{ try std.fmt.allocPrint(arena, "このセッションの間、{s}", .{what}), d };
    }
    return null;
}

/// The permissions a request asks for, as they are granted: those it names.
fn granted(arena: Allocator, params: Value) Allocator.Error!Value {
    var out = json.empty_object;
    if (Value.asObject(params.get("permissions"))) |o| {
        for (o.keys(), o.values()) |k, v| {
            if (v != .null) try json.put(arena, &out, k, v);
        }
    }
    return out;
}

/// `a.join(sep)`.
fn join(arena: Allocator, a: []const Value, sep: []const u8) Allocator.Error![]const u8 {
    const parts = try arena.alloc([]const u8, a.len);
    for (a, parts) |x, *o| o.* = if (x == .null) "" else try js.stringOf(arena, x);
    return std.mem.join(arena, sep, parts);
}

const NO_ALWAYS = "この確認には「今後も許可」を使えません。";
const CANNOT_ANSWER = "この確認には答えられません。";

pub const ReplyError = error{ Failed, OutOfMemory };

fn alwaysReply(arena: Allocator, r: CodexRequest, why: *Why) ReplyError!Value {
    return r.always_reply orelse why.fail(arena, NO_ALWAYS, .{});
}

fn decided(arena: Allocator, decision: []const u8) Allocator.Error!Value {
    return obj(arena, .{ .decision = decision });
}

fn grantReply(arena: Allocator, permissions: Value) Allocator.Error!Value {
    var o = json.empty_object;
    try json.put(arena, &o, "permissions", permissions);
    try json.put(arena, &o, "scope", str("turn"));
    return o;
}

/// What to answer a request with, for Gasho's answer; the error when that answer cannot be given to this request.
pub fn replyOf(
    arena: Allocator,
    r: CodexRequest,
    decision: p.PermissionDecision,
    answers: ?[]const p.QuestionAnswer,
    why: *Why,
) ReplyError!Value {
    // A decision this version does not know takes the way replyOf of codex-map.ts gives it (as "always" for a
    // command, "decline" for a file change, as "allow" for the rest), as the answers to Claude Code's sessions do.
    if (eq(r.method, "item/commandExecution/requestApproval")) {
        return switch (decision) {
            .allow => decided(arena, "accept"),
            .deny => decided(arena, "decline"),
            else => alwaysReply(arena, r, why),
        };
    }
    if (eq(r.method, "item/fileChange/requestApproval")) {
        return switch (decision) {
            .always => alwaysReply(arena, r, why),
            .allow => decided(arena, "accept"),
            else => decided(arena, "decline"),
        };
    }
    if (eq(r.method, "item/permissions/requestApproval")) {
        return switch (decision) {
            .always => alwaysReply(arena, r, why),
            .deny => grantReply(arena, json.empty_object),
            else => grantReply(arena, try granted(arena, r.params)),
        };
    }
    if (eq(r.method, "item/tool/requestUserInput")) {
        var replies = json.empty_object;
        if (decision != .deny) {
            for (items(r.params.get("questions")), 0..) |q, i| {
                const a: ?p.QuestionAnswer = if (answers != null and i < answers.?.len) answers.?[i] else null;
                const options = optionsOf(q);
                var chosen: json.Array = .empty;
                if (a) |x| {
                    for (x.picked) |k| {
                        if (k < 0 or k >= options.len) continue;
                        const o = options[@intCast(k)];
                        if (o == .null) continue;
                        try chosen.append(arena, o.get("label") orelse .null);
                    }
                    if (x.text) |t| {
                        const trimmed = js.trim(t);
                        if (trimmed.len > 0) try chosen.append(arena, str(trimmed));
                    }
                }
                var one_reply = json.empty_object;
                try json.put(arena, &one_reply, "answers", .{ .array = chosen });
                try json.put(arena, &replies, try textOf(arena, q.get("id")), one_reply);
            }
        }
        var o = json.empty_object;
        try json.put(arena, &o, "answers", replies);
        return o;
    }
    return why.fail(arena, CANNOT_ANSWER, .{});
}

test {
    _ = @import("map_test.zig");
}
