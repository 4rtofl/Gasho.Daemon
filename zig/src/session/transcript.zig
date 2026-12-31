// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reads Claude Code transcripts (~/.claude/projects/<dir>/<sessionId>.jsonl) (transcript.rs). The format is internal to
//! Claude Code, so unknown records are ignored rather than rejected. Also the background work a transcript says Claude
//! started (transcript_background.zig), and where a session's transcript is (findTranscript of sessions.ts).
//!
//! A conversation can be over 100 MB: it is read a piece at a time (`TranscriptTail.read`), and a page is read from the
//! lines of its entries only (`TranscriptTail.page`).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const cards_of = @import("../visual/cards.zig");
const media = @import("../repo/media.zig");
const orchestration = @import("../system/orchestration.zig");
const turns_of = @import("turns.zig");
const text_of = @import("transcript_text.zig");
const background_of = @import("transcript_background.zig");

pub const Cards = cards_of.Cards;
pub const Turns = turns_of.Turns;
pub const BackgroundTasks = background_of.BackgroundTasks;
pub const ClaudeState = background_of.ClaudeState;
pub const mayRun = background_of.mayRun;
pub const runningTasks = background_of.runningTasks;
pub const firstLine = background_of.firstLine;
pub const firstCommand = background_of.firstCommand;
pub const cloneValue = background_of.cloneValue;
pub const MAX_TASK_TITLE = background_of.MAX_TASK_TITLE;
pub const modelLabel = text_of.modelLabel;
pub const baseModel = text_of.baseModel;
pub const unwrapPasted = text_of.unwrapPasted;
pub const compactSummaryText = text_of.compactSummaryText;
pub const splitNotices = text_of.splitNotices;
pub const toUrlSessionId = text_of.toUrlSessionId;

const Entry = p.TranscriptEntry;
const Block = p.TranscriptBlock;

/// What Claude and the person wrote is sent whole: an answer with diagrams and tables runs to 9,000 characters, and a
/// message sent from Gasho to 20,000. The limit only stops a runaway text: the screen loads 80 entries at a time, and
/// 80 texts this long still fit in the WebSocket's 16 MB.
const MAX_TEXT = 40000;
const MAX_TOOL = 2000;
/// A compaction's summary is long (10,000 to 25,000 characters) and is read only when its fold is opened.
const MAX_SUMMARY = 40000;

/// /rename (alias /name) and what it printed: the name shows in the session's header, so neither is shown in the chat.
fn isRename(command: []const u8) bool {
    return std.mem.eql(u8, command, "rename") or std.mem.eql(u8, command, "name");
}

/// Claude's question while the transcript has no answer to it (see TranscriptMeta.question).
pub const Question = struct {
    tool_use_id: []const u8,
    /// An object.
    input: json.Value,
    at: ?i64 = null,
    /// Holds the strings above when TranscriptMeta made it.
    arena: std.heap.ArenaAllocator.State = .init,

    pub fn clone(q: Question, a: Allocator) Allocator.Error!Question {
        return .{ .tool_use_id = try a.dupe(u8, q.tool_use_id), .input = try cloneValue(a, q.input), .at = q.at };
    }
};

/// A tool call without a result yet (see TranscriptMeta.open_calls).
pub const OpenCall = struct {
    tool_use_id: []const u8,
    name: []const u8,
    /// An object.
    input: json.Value,
    at: ?i64 = null,
    /// The folder Claude was in when it made the call: its permission dialog shows paths from there.
    cwd: ?[]const u8 = null,
    /// Holds the strings above when TranscriptMeta made it.
    arena: std.heap.ArenaAllocator.State = .init,

    pub fn clone(c: OpenCall, a: Allocator) Allocator.Error!OpenCall {
        return .{
            .tool_use_id = try a.dupe(u8, c.tool_use_id),
            .name = try a.dupe(u8, c.name),
            .input = try cloneValue(a, c.input),
            .at = c.at,
            .cwd = if (c.cwd) |x| try a.dupe(u8, x) else null,
        };
    }
};

/// A set of strings in the order they were put in; it owns them.
pub const StringSet = std.array_hash_map.String(void);

pub fn freeSet(gpa: Allocator, set: *StringSet) void {
    for (set.keys()) |k| gpa.free(k);
    set.deinit(gpa);
    set.* = .empty;
}

/// Puts a copy of `s` unless it is there.
pub fn addToSet(gpa: Allocator, set: *StringSet, s: []const u8) Allocator.Error!void {
    if (set.contains(s)) return;
    try set.ensureUnusedCapacity(gpa, 1);
    set.putAssumeCapacity(try gpa.dupe(u8, s), {});
}

fn cloneSet(gpa: Allocator, set: StringSet) Allocator.Error!StringSet {
    var out: StringSet = .empty;
    errdefer freeSet(gpa, &out);
    for (set.keys()) |k| try addToSet(gpa, &out, k);
    return out;
}

/// How many open calls are kept: a turn that leaves more open is not waiting on a dialog for the oldest.
const MAX_OPEN_CALLS = 20;
/// How many of the files Claude sent are remembered: the latest ones, which the conversation shows.
const MAX_SENT_FILES = 2000;
const MAX_CAPTION = 2000;

/// Session facts collected from transcript records. It owns what it holds: `init`, `deinit`. A string read from it is
/// good until the next record is taken (copy it to keep it, or to use it outside the lock).
pub const TranscriptMeta = struct {
    gpa: Allocator,
    /// The G2RUSL texts Claude passed through g2_check (visual/cards.zig): the cards its replies place by their tickets.
    cards: Cards = .{},
    title: ?[]const u8 = null,
    /// The name given with /rename or --name (`custom-title`; the last one counts).
    custom_title: ?[]const u8 = null,
    git_branch: ?[]const u8 = null,
    pr_links: std.ArrayList(p.PrLink) = .empty,
    cost_usd: ?f64 = null,
    bridge_session_id: ?[]const u8 = null,
    last_activity_at: ?i64 = null,
    /// "Opus 5.5": the model of the latest reply or model switch.
    model: ?[]const u8 = null,
    /// The model as Claude Code last named it in full ("Opus 4.6 (1M context)"), which a reply's record does not.
    /// Dropped once a reply comes from another model.
    named_model: ?[]const u8 = null,
    /// The effort level of the latest reply or effort change, and ultracode after /effort ultracode on|off.
    /// `ultracode_records` counts the outputs of /effort ultracode read, so that a new one can be told from earlier
    /// ones (as `fast_records`).
    effort: ?p.EffortLevel = null,
    ultracode: ?bool = null,
    ultracode_records: i64 = 0,
    /// Whether fast mode is on, as the latest output of /fast says ("Fast mode ON"), and why the latest /fast did not
    /// switch it (Claude Code's words), if it did not. `fast_records` counts the outputs of /fast read, so that a new
    /// one can be told from earlier ones.
    fast: ?bool = null,
    fast_refused: ?[]const u8 = null,
    fast_records: i64 = 0,
    /// The last command read was /fast: the output that follows is its.
    after_fast: bool = false,
    /// When Claude last scheduled work to run later in its process (CronCreate, ScheduleWakeup).
    scheduled_at: ?i64 = null,
    /// How many times the transcript says the model was switched for this session only.
    session_switches: ?i64 = null,
    /// Claude's latest question (AskUserQuestion) while the transcript has no answer to it. Cleared by the call's result
    /// or by a new message from the person.
    question: ?Question = null,
    /// Claude's tool calls that the transcript has no result for yet, oldest first (the main conversation's only); null
    /// rather than empty. See `openCalls`.
    open_calls: ?std.ArrayList(OpenCall) = null,
    /// Work Claude started in the background (see BackgroundTasks).
    background: BackgroundTasks = .{},
    /// The files Claude sent to the person (SendUserFile), by their absolute paths, the latest last: the only files the
    /// Gasho screen may read to show or download them (media.get).
    sent_files: ?StringSet = null,
    /// The scratchpads Claude Code told the model of (`environment`), oldest first: one for each time its process was
    /// started, again or woken. The clean-up keeps their folders (claude_tmp.rs).
    scratchpads: StringSet = .empty,
    /// The calls of orchestration_delegate and orchestration_collect: a result names its call only, and theirs are shown
    /// whole.
    on_subtasks: StringSet = .empty,

    pub fn init(gpa: Allocator) TranscriptMeta {
        return .{ .gpa = gpa };
    }

    pub fn deinit(m: *TranscriptMeta) void {
        const gpa = m.gpa;
        m.cards.deinit(gpa);
        inline for (.{ &m.title, &m.custom_title, &m.git_branch, &m.bridge_session_id, &m.model, &m.named_model, &m.fast_refused }) |f| {
            if (f.*) |s| gpa.free(s);
        }
        for (m.pr_links.items) |l| {
            gpa.free(l.url);
            gpa.free(l.repository);
        }
        m.pr_links.deinit(gpa);
        m.clearQuestion();
        m.clearOpenCalls();
        m.background.deinit(gpa);
        if (m.sent_files) |*s| freeSet(gpa, s);
        freeSet(gpa, &m.scratchpads);
        freeSet(gpa, &m.on_subtasks);
        m.* = .{ .gpa = gpa };
    }

    pub fn openCalls(m: *const TranscriptMeta) ?[]const OpenCall {
        return if (m.open_calls) |c| c.items else null;
    }

    fn set(m: *TranscriptMeta, field: *?[]const u8, value: []const u8) Allocator.Error!void {
        const new = try m.gpa.dupe(u8, value);
        if (field.*) |old| m.gpa.free(old);
        field.* = new;
    }

    fn unset(m: *TranscriptMeta, field: *?[]const u8) void {
        if (field.*) |old| m.gpa.free(old);
        field.* = null;
    }

    fn clearQuestion(m: *TranscriptMeta) void {
        if (m.question) |q| q.arena.promote(m.gpa).deinit();
        m.question = null;
    }

    fn clearOpenCalls(m: *TranscriptMeta) void {
        if (m.open_calls) |*calls| {
            for (calls.items) |c| c.arena.promote(m.gpa).deinit();
            calls.deinit(m.gpa);
        }
        m.open_calls = null;
    }

    fn addOpenCall(m: *TranscriptMeta, id: []const u8, name: []const u8, input: json.Value, at: ?i64, cwd: ?[]const u8) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(m.gpa);
        errdefer arena.deinit();
        var call = try (OpenCall{ .tool_use_id = id, .name = name, .input = input, .at = at, .cwd = cwd }).clone(arena.allocator());
        call.arena = arena.state;
        if (m.open_calls == null) m.open_calls = .empty;
        const calls = &m.open_calls.?;
        try calls.append(m.gpa, call);
        if (calls.items.len > MAX_OPEN_CALLS) calls.orderedRemove(0).arena.promote(m.gpa).deinit();
    }

    fn askQuestion(m: *TranscriptMeta, id: []const u8, input: json.Value, at: ?i64) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(m.gpa);
        errdefer arena.deinit();
        var q = try (Question{ .tool_use_id = id, .input = input, .at = at }).clone(arena.allocator());
        q.arena = arena.state;
        m.clearQuestion();
        m.question = q;
    }

    fn removeOpenCall(m: *TranscriptMeta, done: ?[]const u8) void {
        const calls = if (m.open_calls) |*c| c else return;
        var i: usize = 0;
        while (i < calls.items.len) {
            if (done != null and std.mem.eql(u8, calls.items[i].tool_use_id, done.?)) {
                calls.orderedRemove(i).arena.promote(m.gpa).deinit();
            } else i += 1;
        }
        if (calls.items.len == 0) m.clearOpenCalls();
    }
};

/// The files a call of SendUserFile sent to the person (a relative path is from the folder Claude worked in, `cwd`), to
/// show them as they are, or null for a call of another shape. Its files are remembered as the latest the conversation
/// sent (see TranscriptMeta.sent_files), but for a path that could not be made absolute.
fn sentOf(arena: Allocator, input: ?json.Value, cwd: ?[]const u8, meta: *TranscriptMeta) Allocator.Error!?p.SentFiles {
    const files = try media.sentFiles(arena, input, cwd) orelse return null;
    const gpa = meta.gpa;
    if (meta.sent_files == null) meta.sent_files = .empty;
    const remembered = &meta.sent_files.?;
    for (files) |f| {
        // A path kept as the call gave it (not absolute) cannot be found, so is never read.
        if (!std.mem.startsWith(u8, f.path, "/")) continue;
        if (remembered.fetchOrderedRemove(f.path)) |old| gpa.free(old.key);
        try addToSet(gpa, remembered, f.path);
    }
    while (remembered.count() > MAX_SENT_FILES) {
        const oldest = remembered.keys()[0];
        remembered.orderedRemoveAt(0);
        gpa.free(oldest);
    }
    var caption: ?[]const u8 = null;
    var attach = false;
    if (input) |i| {
        if (json.Value.asString(i.get("caption"))) |c| {
            const t = js.trim(c);
            if (t.len != 0) caption = try util.clip(arena, t, MAX_CAPTION);
        }
        attach = std.mem.eql(u8, json.Value.asString(i.get("display")) orelse "", "attach");
    }
    return .{ .files = files, .caption = caption, .attach = if (attach) true else null };
}

fn str(rec: json.Value, key: []const u8) ?[]const u8 {
    return json.Value.asString(rec.get(key));
}

fn isTrue(rec: json.Value, key: []const u8) bool {
    return json.Value.asBool(rec.get(key)) == true;
}

fn eq(a: ?[]const u8, b: []const u8) bool {
    return a != null and std.mem.eql(u8, a.?, b);
}

/// The text of a message record, without its tools' results.
fn messageText(arena: Allocator, rec: json.Value) Allocator.Error![]const u8 {
    const message = rec.get("message") orelse return "";
    const content = message.get("content") orelse return "";
    switch (content) {
        .string => |s| return s,
        .array => |a| {
            const parts = try arena.alloc([]const u8, a.items.len);
            for (a.items, parts) |b, *part| {
                part.* = "";
                if (eq(str(b, "type"), "text")) {
                    if (b.get("text")) |t| {
                        if (t != .null) part.* = try js.stringOf(arena, t);
                    }
                }
            }
            return std.mem.join(arena, "\n", parts);
        },
        else => return "",
    }
}

fn contentToString(arena: Allocator, c: ?json.Value) Allocator.Error![]const u8 {
    const v = c orelse return "";
    switch (v) {
        .null => return "",
        .string => |s| return s,
        .array => |a| {
            const parts = try arena.alloc([]const u8, a.items.len);
            for (a.items, parts) |b, *part| {
                if (b == .object and str(b, "text") != null) {
                    part.* = str(b, "text").?;
                } else if (b == .object and eq(str(b, "type"), "image")) {
                    part.* = "[image]";
                } else {
                    part.* = try js.stringify(arena, b);
                }
            }
            return std.mem.join(arena, "\n", parts);
        },
        else => return js.stringify(arena, v),
    }
}

/// A slash command (such as /model) or what it printed, as a short note; null for other text. Claude Code records these
/// as user messages or as system records; "" for those not shown. A model switch also updates the session's model.
fn commandNote(arena: Allocator, content: []const u8, meta: *TranscriptMeta) Allocator.Error!?[]const u8 {
    if (text_of.commandName(content)) |raw_name| {
        if (raw_name.len != 0) {
            const name = js.trim(raw_name);
            meta.after_fast = std.mem.eql(u8, name, "/fast");
            const bare = if (std.mem.startsWith(u8, name, "/")) name[1..] else name;
            if (isRename(bare)) return "";
            const args = if (text_of.commandArgs(content)) |a| js.trim(a) else "";
            return js.trim(try std.fmt.allocPrint(arena, "{s} {s}", .{ name, args }));
        }
    }
    const output = text_of.commandOutput(content) orelse return null;
    const text = js.trim(output);
    const was_after_fast = meta.after_fast;
    meta.after_fast = false;
    if (was_after_fast) {
        switch (text_of.fastPrinted(text)) {
            .on => |on| {
                meta.fast = on;
                meta.unset(&meta.fast_refused);
            },
            .refused => |why| try meta.set(&meta.fast_refused, why),
        }
        meta.fast_records += 1;
    }
    if (std.mem.startsWith(u8, text, "Session renamed to:") or std.mem.startsWith(u8, text, "Session is named:")) return "";
    const model = text_of.modelSet(text);
    if (model) |m| {
        try meta.set(&meta.model, js.trim(m));
        try meta.set(&meta.named_model, js.trim(m));
    }
    if (model != null and std.mem.find(u8, text, "for this session only") != null) {
        meta.session_switches = (meta.session_switches orelse 0) + 1;
    }
    if (text_of.effortSet(text)) |effort| meta.effort = effort;
    if (text_of.ultracodeSet(text)) |on| {
        meta.ultracode = on;
        meta.ultracode_records += 1;
    }
    return text;
}

fn oneBlock(arena: Allocator, block: Block) Allocator.Error![]const Block {
    const out = try arena.alloc(Block, 1);
    out[0] = block;
    return out;
}

fn textBlock(arena: Allocator, text: []const u8) Allocator.Error![]const Block {
    return oneBlock(arena, .{ .text = .{ .text = text } });
}

fn entryOf(uuid: []const u8, ts: ?[]const u8, role: p.TranscriptEntryRole, blocks: []const Block, side: bool) Entry {
    return .{ .uuid = uuid, .ts = ts, .role = role, .blocks = blocks, .is_sidechain = side };
}

/// The scratchpad that a record of Claude Code's environment names (`attachment` of type `environment`).
fn scratchpadOf(rec: json.Value) ?[]const u8 {
    const a = rec.get("attachment") orelse return null;
    if (!eq(str(a, "type"), "environment")) return null;
    const snapshot = a.get("snapshot") orelse return null;
    const dir = str(snapshot, "scratchpadDirectory") orelse return null;
    return if (dir.len == 0) null else dir;
}

/// Converts one transcript record into a renderable entry (or null) and updates `meta`. The entry is in `arena` and
/// refers to `rec`'s strings.
pub fn parseRecord(arena: Allocator, rec: json.Value, meta: *TranscriptMeta) Allocator.Error!?Entry {
    const gpa = meta.gpa;
    const side = isTrue(rec, "isSidechain");
    const kind = str(rec, "type") orelse return null;
    if (std.mem.eql(u8, kind, "ai-title")) {
        if (str(rec, "aiTitle")) |t| try meta.set(&meta.title, t);
        return null;
    }
    if (std.mem.eql(u8, kind, "custom-title")) {
        if (str(rec, "customTitle")) |raw| {
            const t = js.trim(raw);
            if (t.len != 0) try meta.set(&meta.custom_title, t);
        }
        return null;
    }
    if (std.mem.eql(u8, kind, "pr-link")) {
        const n = rec.get("prNumber") orelse return null;
        const url = str(rec, "prUrl") orelse return null;
        const repo = str(rec, "prRepository") orelse return null;
        if (n != .int and n != .uint and n != .float) return null;
        for (meta.pr_links.items) |l| {
            if (std.mem.eql(u8, l.url, url)) return null;
        }
        const number = p.int.fromJson(n) orelse return null;
        try meta.pr_links.ensureUnusedCapacity(gpa, 1);
        const owned_url = try gpa.dupe(u8, url);
        errdefer gpa.free(owned_url);
        meta.pr_links.appendAssumeCapacity(.{ .number = number, .url = owned_url, .repository = try gpa.dupe(u8, repo) });
        return null;
    }
    if (std.mem.eql(u8, kind, "cost-state")) {
        if (json.Value.asFloat(rec.get("totalCostUSD"))) |c| meta.cost_usd = c;
        return null;
    }
    if (std.mem.eql(u8, kind, "bridge-session")) {
        if (str(rec, "bridgeSessionId")) |b| try meta.set(&meta.bridge_session_id, try toUrlSessionId(arena, b));
        return null;
    }
    if (std.mem.eql(u8, kind, "attachment")) return attachment(arena, rec, meta, side);
    if (std.mem.eql(u8, kind, "queue-operation")) {
        // What Claude Code queued for Claude: Claude Code's notices about background work are recorded here first.
        if (str(rec, "content")) |c| try meta.background.notices(gpa, c);
        return null;
    }
    const is_user = std.mem.eql(u8, kind, "user");
    const is_assistant = std.mem.eql(u8, kind, "assistant");
    const is_system = std.mem.eql(u8, kind, "system");
    if (!is_user and !is_assistant and !is_system) return null;
    // Claude Code's notices come as messages to Claude (not in a tool's result, which could quote one). The subagents'
    // own work is not followed.
    if (is_user and !side) try meta.background.notices(gpa, try messageText(arena, rec));
    if (isTrue(rec, "isMeta")) {
        // A Stop hook kept Claude from ending its turn, and Claude went on: the pages of session-paging show the answer
        // before it. Claude Code passes Claude what the hook said in this message however the hook blocked; a
        // hook_blocking_error is recorded only for a "block" decision, not for exit code 2. Another hook's block
        // (PreToolUse, SubagentStop, ...) does not part the answers. The words are read from Claude Code's records, not
        // promised by it: README.md's "Claude Code の会話の記録での Stop の hook の止め" says what breaks if they change.
        if (is_user and !side and std.mem.startsWith(u8, try messageText(arena, rec), "Stop hook feedback:")) {
            var e = entryOf(str(rec, "uuid") orelse "", str(rec, "timestamp"), .system, &.{}, side);
            e.stop_blocked = true;
            return e;
        }
        return null;
    }
    if (str(rec, "gitBranch")) |branch| {
        if (branch.len != 0) try meta.set(&meta.git_branch, branch);
    }
    const ts = str(rec, "timestamp");
    const at: ?i64 = if (ts) |t| js.dateParse(t) else null;
    if (at) |t| {
        if (t > (meta.last_activity_at orelse 0)) meta.last_activity_at = t;
    }
    const uuid = str(rec, "uuid") orelse "";

    if (is_system) {
        if (eq(str(rec, "subtype"), "compact_boundary")) {
            var text: []const u8 = str(rec, "content") orelse "";
            if (text.len == 0) text = "Conversation compacted";
            var e = entryOf(uuid, ts, .system, try textBlock(arena, text), side);
            e.compaction = .mark;
            return e;
        }
        const run: ?[]const u8 = if (rec.get("commandRun")) |r| str(r, "command") else null;
        if (run) |c| {
            if (isRename(c)) return null;
            meta.after_fast = std.mem.eql(u8, c, "fast");
        }
        const raw = str(rec, "content") orelse return null;
        const t = try commandNote(arena, raw, meta) orelse raw;
        if (t.len == 0) return null;
        return entryOf(uuid, ts, .system, try textBlock(arena, try util.clip(arena, t, MAX_TEXT)), side);
    }

    const message = rec.get("message");
    const content: ?json.Value = if (message) |m| m.get("content") else null;
    if (is_assistant and !side) {
        if (message) |m| {
            if (str(m, "model")) |model| {
                if (!std.mem.startsWith(u8, model, "<")) {
                    const label = try modelLabel(arena, model);
                    if (meta.named_model) |n| {
                        if (!std.mem.eql(u8, baseModel(n), label)) meta.unset(&meta.named_model);
                    }
                    try meta.set(&meta.model, label);
                    // Each reply records the effort level it was made with.
                    if (str(rec, "effort")) |e| {
                        if (text_of.effortOf(e)) |level| meta.effort = level;
                    }
                }
            }
        }
    }
    if (isTrue(rec, "isCompactSummary")) {
        // The summary a compaction left, recorded as a user message: a system entry that goes with the compaction's mark.
        const summary = compactSummaryText(try contentToString(arena, content));
        if (summary.len == 0) return null;
        var e = entryOf(uuid, ts, .system, try textBlock(arena, try util.clip(arena, summary, MAX_SUMMARY)), side);
        e.compaction = .summary;
        return e;
    }
    if (is_user) {
        // Claude Code's notices about background work are shown as notes, not as something the user said.
        var whole: ?[]const u8 = null;
        if (content) |c| switch (c) {
            .string => |s| whole = s,
            .array => |a| {
                const all_text = for (a.items) |b| {
                    if (!eq(str(b, "type"), "text")) break false;
                } else true;
                if (all_text) whole = try contentToString(arena, content);
            },
            else => {},
        };
        if (whole) |text| {
            const split = try splitNotices(arena, text);
            if (split.notes.len != 0 and (try unwrapPasted(arena, split.rest)).len == 0) {
                const joined = try std.mem.join(arena, "\n", split.notes);
                return entryOf(uuid, ts, .system, try textBlock(arena, try util.clip(arena, joined, MAX_TEXT)), side);
            }
        }
        if (json.Value.asString(content)) |c| {
            if (try commandNote(arena, c, meta)) |note| {
                // Slash commands (such as /model) and their output are shown as notes, not as something the user said.
                if (note.len == 0) return null;
                return entryOf(uuid, ts, .system, try textBlock(arena, try util.clip(arena, note, MAX_TEXT)), side);
            }
        }
    }
    var builder: Blocks = .{ .arena = arena, .is_user = is_user };
    // What Claude Code kept about a tool's result goes with the record: it says which one only when it holds one.
    var results: usize = 0;
    if (json.Value.asArray(content)) |a| {
        for (a) |b| {
            if (eq(str(b, "type"), "tool_result")) results += 1;
        }
    }
    if (content) |c| switch (c) {
        .string => |s| try builder.text(s),
        .array => |a| for (a.items) |b| {
            if (b != .object) continue;
            const block_type = str(b, "type") orelse continue;
            if (std.mem.eql(u8, block_type, "text")) {
                try builder.text(str(b, "text") orelse "");
            } else if (std.mem.eql(u8, block_type, "tool_use")) {
                const id = str(b, "id");
                const name = str(b, "name");
                const input = b.get("input");
                const own_id: ?[]const u8 = if (id != null and id.?.len != 0) id else null;
                const object_input: ?json.Value = if (input != null and input.? == .object) input else null;
                if (is_assistant and !side and eq(name, "AskUserQuestion")) {
                    if (own_id != null and object_input != null) try meta.askQuestion(own_id.?, object_input.?, at);
                }
                if (is_assistant and !side and name != null and cards_of.isCheck(name.?)) {
                    if (own_id) |i| try meta.cards.called(gpa, i, input);
                }
                if (is_assistant and !side) try meta.background.call(gpa, id, name orelse "", input, at);
                if (is_assistant and at != null and (eq(name, "CronCreate") or eq(name, "ScheduleWakeup"))) {
                    meta.scheduled_at = at;
                }
                if (is_assistant and !side and own_id != null) {
                    const cwd = str(rec, "cwd");
                    try meta.addOpenCall(own_id.?, name orelse "", object_input orelse json.empty_object, at, if (cwd != null and cwd.?.len != 0) cwd else null);
                }
                if (id != null and name != null and orchestration.isOnSubtasks(name.?)) {
                    try addToSet(gpa, &meta.on_subtasks, id.?);
                }
                const shown: []const u8 = if (input == null or input.? == .null) "{}" else try js.stringify(arena, input.?);
                const sent = if (is_assistant and eq(name, media.SEND_FILE_TOOL)) try sentOf(arena, input, str(rec, "cwd"), meta) else null;
                try builder.blocks.append(arena, .{ .tool_use = .{
                    .id = id,
                    .name = name orelse "tool",
                    .input = try util.clip(arena, shown, MAX_TOOL),
                    .summary = try util.inputSummary(arena, input, 300),
                    .sent = sent,
                } });
            } else if (std.mem.eql(u8, block_type, "tool_result")) {
                const done = str(b, "tool_use_id");
                if (meta.question) |q| {
                    if (eq(done, q.tool_use_id)) meta.clearQuestion();
                }
                meta.removeOpenCall(done);
                const result_text = try contentToString(arena, b.get("content"));
                const is_error = isTrue(b, "is_error");
                if (is_user and !side) {
                    if (done) |i| try meta.cards.answered(gpa, i, is_error);
                    const kept = if (results == 1) rec.get("toolUseResult") else null;
                    try meta.background.result(gpa, done, kept, result_text, is_error, at);
                }
                const is_whole = done != null and meta.on_subtasks.contains(done.?);
                try builder.blocks.append(arena, .{ .tool_result = .{
                    .tool_use_id = done,
                    .content = try util.clip(arena, result_text, if (is_whole) orchestration.MAX_ANSWER_SHOWN else MAX_TOOL),
                    .is_error = is_error,
                } });
            } else if (std.mem.eql(u8, block_type, "image")) {
                try builder.blocks.append(arena, .image);
            }
            // thinking and other block types are not shown.
        },
        else => {},
    };
    if (builder.blocks.items.len == 0) return null;
    // The person wrote something (or stopped Claude) since the question: it is no longer waiting for an answer.
    if (is_user and !side) {
        for (builder.blocks.items) |b| {
            if (b == .text) {
                meta.clearQuestion();
                meta.clearOpenCalls();
                break;
            }
        }
    }
    var e = entryOf(uuid, ts, if (is_user) .user else .assistant, builder.blocks.items, side);
    if (builder.interrupted) e.interrupted = true;
    return e;
}

/// The blocks of a message's entry as they are made.
const Blocks = struct {
    arena: Allocator,
    is_user: bool,
    blocks: std.ArrayList(Block) = .empty,
    interrupted: bool = false,

    fn text(b: *Blocks, raw: []const u8) Allocator.Error!void {
        const t = if (b.is_user) try unwrapPasted(b.arena, (try splitNotices(b.arena, raw)).rest) else raw;
        if (t.len == 0) return;
        if (std.mem.startsWith(u8, t, "[Request interrupted by user")) b.interrupted = true;
        try b.blocks.append(b.arena, .{ .text = .{ .text = try util.clip(b.arena, t, MAX_TEXT) } });
    }
};

fn attachment(arena: Allocator, rec: json.Value, meta: *TranscriptMeta, side: bool) Allocator.Error!?Entry {
    const a: json.Value = rec.get("attachment") orelse .null;
    const kind = str(a, "type");
    // A message the person sent while Claude worked, which Claude got before the turn ended: Claude Code records no
    // user message for it, only this.
    if (eq(kind, "queued_command") and eq(str(a, "commandMode"), "prompt") and !side) {
        const human = if (a.get("origin")) |o| eq(str(o, "kind"), "human") else false;
        if (human) {
            if (str(a, "prompt")) |prompt| {
                var message: json.Object = .empty;
                try message.put(arena, "role", .{ .string = "user" });
                try message.put(arena, "content", .{ .string = prompt });
                var user: json.Object = try rec.object.clone(arena);
                try user.put(arena, "type", .{ .string = "user" });
                try user.put(arena, "message", .{ .object = message });
                var e = try parseRecord(arena, .{ .object = user }, meta) orelse return null;
                e.queued = true;
                return e;
            }
        }
    }
    // Claude Code tells the model which model it is at the start of a turn.
    if (eq(kind, "model") and !side) {
        if (a.get("identity")) |identity| {
            const name: ?[]const u8 = str(identity, "marketingName") orelse
                if (str(identity, "modelId")) |id| try modelLabel(arena, id) else null;
            if (name) |n| {
                if (n.len != 0) {
                    try meta.set(&meta.model, n);
                    try meta.set(&meta.named_model, n);
                }
            }
        }
    }
    if (scratchpadOf(rec)) |dir| try addToSet(meta.gpa, &meta.scratchpads, dir);
    // A notice queued for Claude, such as one that background work has ended.
    if (str(a, "prompt")) |prompt| {
        if (!side) try meta.background.notices(meta.gpa, prompt);
    }
    return null;
}

/// How much of a transcript is read and parsed at a time. A long conversation runs to hundreds of MB, and parsing it
/// whole stops the daemon for seconds: between pieces, it answers the hooks and the terminals.
const READ_BYTES = 1024 * 1024;

fn lineValue(arena: Allocator, bytes: []const u8) Allocator.Error!?json.Value {
    const line = try util.utf8Lossy(arena, bytes);
    if (js.trim(line).len == 0) return null;
    return json.parse(arena, line) catch |e| switch (e) {
        error.Syntax => null,
        error.OutOfMemory => error.OutOfMemory,
    };
}

/// An entry read, with where its line starts in the buffer and whether it is a slash command's own record (Turns.take).
const Parsed = struct { entry: Entry, at: usize, command: bool };

/// Reads the records of the complete lines of `buf`.
fn parseLines(arena: Allocator, buf: []const u8, meta: *TranscriptMeta, out: *std.ArrayList(Parsed)) Allocator.Error!void {
    var start: usize = 0;
    while (std.mem.findScalarPos(u8, buf, start, '\n')) |nl| {
        const at = start;
        start = nl + 1;
        const rec = try lineValue(arena, buf[at..nl]) orelse continue;
        if (rec != .object) continue;
        const entry = try parseRecord(arena, rec, meta) orelse continue;
        const content: ?json.Value = rec.get("content") orelse
            if (rec.get("message")) |m| m.get("content") else null;
        const command = if (json.Value.asString(content)) |c| text_of.commandName(c) != null else false;
        try out.append(arena, .{ .entry = entry, .at = at, .command = command });
    }
}

/// A page of a conversation: up to `limit` entries before an entry, where they start, and how many there are.
pub const Page = struct {
    entries: []Entry,
    start: i64,
    total: i64,
};

/// Follows a transcript from its start: reads what was appended since the last read, and keeps where each entry's line
/// starts, so that a page of entries is read from those lines only. Not for two tasks at once.
pub const TranscriptTail = struct {
    gpa: Allocator,
    file: []const u8,
    /// Bytes read; the last `rest.items.len` of them are a line not complete yet.
    offset: u64 = 0,
    rest: std.ArrayList(u8) = .empty,
    /// Where the line of each entry read starts, by the entry's index.
    starts: std.ArrayList(u64) = .empty,
    /// The turns of the entries read.
    turn_list: Turns = .{},
    /// As TranscriptMeta.on_subtasks, of the entries read: a page may have a result without its call.
    on_subtasks: StringSet = .empty,
    /// How often the file was opened to read what was appended (for the tests).
    opened: usize = 0,

    /// `file` is copied.
    pub fn init(gpa: Allocator, file: []const u8) Allocator.Error!TranscriptTail {
        return .{ .gpa = gpa, .file = try gpa.dupe(u8, file) };
    }

    pub fn deinit(t: *TranscriptTail) void {
        t.gpa.free(t.file);
        t.rest.deinit(t.gpa);
        t.starts.deinit(t.gpa);
        t.turn_list.deinit(t.gpa);
        freeSet(t.gpa, &t.on_subtasks);
    }

    /// The turns of the entries read so far, oldest first.
    pub fn turns(t: *const TranscriptTail) []const p.TranscriptTurn {
        return t.turn_list.list();
    }

    /// The entries appended since the last read, a piece of the file at a time (each given to `each`); `meta` takes what
    /// they say, and is given with them as it is by then. The entries (and what they refer to) are in the `arena` given
    /// with them, which is freed when `each` returns; `each` may change them and allocate there. A file that cannot be
    /// read gives nothing.
    pub fn read(
        t: *TranscriptTail,
        io: Io,
        meta: *TranscriptMeta,
        context: anytype,
        comptime each: fn (@TypeOf(context), Allocator, *TranscriptMeta, []Entry) Allocator.Error!void,
    ) (Allocator.Error || Io.Cancelable)!void {
        t.opened += 1;
        const fh = Io.Dir.cwd().openFile(io, t.file, .{}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return,
        };
        defer fh.close(io);
        const size = fh.length(io) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return,
        };
        if (size < t.offset) {
            // The file was rewritten; start over.
            t.offset = 0;
            t.rest.clearRetainingCapacity();
            t.starts.clearRetainingCapacity();
            t.turn_list.deinit(t.gpa);
        }
        // Between reads, only the line not complete yet is kept.
        defer t.rest.shrinkAndFree(t.gpa, t.rest.items.len);
        while (t.offset < size) {
            const want: usize = @intCast(@min(READ_BYTES, size - t.offset));
            try t.rest.ensureUnusedCapacity(t.gpa, want);
            const n = fh.readPositional(io, &.{t.rest.unusedCapacitySlice()[0..want]}, t.offset) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break,
            };
            if (n == 0) break;
            const before = t.rest.items.len;
            const base = t.offset - before;
            t.rest.items.len += n;
            t.offset += n;
            const nl = std.mem.findScalarLast(u8, t.rest.items[before..], '\n') orelse continue;
            const complete = before + nl + 1;
            var arena: std.heap.ArenaAllocator = .init(t.gpa);
            defer arena.deinit();
            const a = arena.allocator();
            var parsed: std.ArrayList(Parsed) = .empty;
            // The complete lines leave `rest` whatever happens: meta has taken them.
            defer {
                const left = t.rest.items.len - complete;
                @memmove(t.rest.items[0..left], t.rest.items[complete..]);
                t.rest.items.len = left;
            }
            try parseLines(a, t.rest.items[0..complete], meta, &parsed);
            const out = try a.alloc(Entry, parsed.items.len);
            try t.starts.ensureUnusedCapacity(t.gpa, out.len);
            for (parsed.items, out) |one, *entry| {
                _ = try t.turn_list.take(t.gpa, one.entry, @intCast(t.starts.items.len), one.command);
                for (one.entry.blocks) |b| {
                    if (b == .tool_use and orchestration.isOnSubtasks(b.tool_use.name)) {
                        if (b.tool_use.id) |id| try addToSet(t.gpa, &t.on_subtasks, id);
                    }
                }
                entry.* = one.entry;
                t.starts.appendAssumeCapacity(base + one.at);
            }
            if (out.len != 0) try each(context, a, meta, out);
            // Between pieces, the rest of the daemon goes on.
            try io.checkCancel();
        }
    }

    /// `read` when only what the lines say about the session is wanted.
    pub fn readQuietly(t: *TranscriptTail, io: Io, meta: *TranscriptMeta) (Allocator.Error || Io.Cancelable)!void {
        const Nothing = struct {
            fn each(_: void, _: Allocator, _: *TranscriptMeta, _: []Entry) Allocator.Error!void {}
        };
        return t.read(io, meta, {}, Nothing.each);
    }

    /// Up to `limit` entries just before the entry `before` (the latest without it), of those read so far, in `arena`.
    /// The errors are those of reading the file.
    pub fn page(t: *const TranscriptTail, io: Io, arena: Allocator, before: ?i64, limit: i64) !Page {
        const total: i64 = @intCast(t.starts.items.len);
        const end = std.math.clamp(before orelse total, 0, total);
        const start = @max(end -| limit, 0);
        if (start >= end) return .{ .entries = &.{}, .start = start, .total = total };
        const from = t.starts.items[@intCast(start)];
        const to = if (end < total) t.starts.items[@intCast(end)] else t.offset - t.rest.items.len;
        // An entry is made from its own line, and by the calls its results are of; what the lines say about the session
        // was taken when they were read.
        var meta: TranscriptMeta = .init(t.gpa);
        defer meta.deinit();
        meta.on_subtasks = try cloneSet(t.gpa, t.on_subtasks);
        const buf = try readRange(io, arena, t.file, from, to - from);
        var parsed: std.ArrayList(Parsed) = .empty;
        try parseLines(arena, buf, &meta, &parsed);
        const entries = try arena.alloc(Entry, parsed.items.len);
        for (parsed.items, entries) |one, *entry| entry.* = one.entry;
        return .{ .entries = entries, .start = start, .total = total };
    }
};

fn readRange(io: Io, arena: Allocator, file: []const u8, start: u64, length: u64) ![]u8 {
    const fh = try Io.Dir.cwd().openFile(io, file, .{});
    defer fh.close(io);
    const buf = try arena.alloc(u8, @intCast(length));
    const n = try fh.readPositionalAll(io, buf, start);
    return buf[0..n];
}

/// Reads a transcript to its end for what it says about the session; browsers load its entries a page at a time. Both
/// are the caller's to `deinit`.
pub fn followTranscript(gpa: Allocator, io: Io, file: []const u8) (Allocator.Error || Io.Cancelable)!struct { TranscriptTail, TranscriptMeta } {
    var tail = try TranscriptTail.init(gpa, file);
    errdefer tail.deinit();
    var meta: TranscriptMeta = .init(gpa);
    errdefer meta.deinit();
    try tail.readQuietly(io, &meta);
    return .{ tail, meta };
}

/// The scratchpads a transcript names, as TranscriptMeta.scratchpads, read without following it: only the lines that
/// name one are parsed. Nothing when it cannot be read. The caller's to `freeSet`.
pub fn scratchpadsIn(gpa: Allocator, io: Io, file: []const u8) (Allocator.Error || Io.Cancelable)!StringSet {
    var found: StringSet = .empty;
    errdefer freeSet(gpa, &found);
    const fh = Io.Dir.cwd().openFile(io, file, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return found,
    };
    defer fh.close(io);
    var buf: std.ArrayList(u8) = .empty;
    defer buf.deinit(gpa);
    var offset: u64 = 0;
    while (true) {
        try buf.ensureUnusedCapacity(gpa, READ_BYTES);
        const n = fh.readPositional(io, &.{buf.unusedCapacitySlice()[0..READ_BYTES]}, offset) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => break,
        };
        const before = buf.items.len;
        buf.items.len += n;
        offset += n;
        // The last line counts without its end.
        const end = n == 0;
        var start: usize = 0;
        var from = before;
        while (std.mem.findScalarPos(u8, buf.items, from, '\n')) |nl| {
            try scratchpadLine(gpa, buf.items[start..nl], &found);
            start = nl + 1;
            from = start;
        }
        if (end) {
            if (start < buf.items.len) try scratchpadLine(gpa, buf.items[start..], &found);
            break;
        }
        const left = buf.items.len - start;
        @memmove(buf.items[0..left], buf.items[start..]);
        buf.items.len = left;
    }
    return found;
}

fn scratchpadLine(gpa: Allocator, line: []const u8, found: *StringSet) Allocator.Error!void {
    if (std.mem.find(u8, line, "\"scratchpadDirectory\"") == null) return;
    // serde_json reads no line that is not UTF-8 here.
    if (!std.unicode.utf8ValidateSlice(line)) return;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const rec = json.parse(arena.allocator(), line) catch |e| switch (e) {
        error.Syntax => return,
        error.OutOfMemory => return error.OutOfMemory,
    };
    if (!eq(str(rec, "type"), "attachment")) return;
    if (scratchpadOf(rec)) |dir| try addToSet(gpa, found, dir);
}

/// How many bytes of entries one transcript.append holds at most: the hub closes the connection on a message over 16 MB.
const MAX_APPEND_BYTES = 4 * 1024 * 1024;

/// Entries in runs that each fit in one transcript.append, in order; an entry larger than that goes alone. The runs are
/// slices of `entries`.
pub fn appendBatches(arena: Allocator, entries: []const Entry, max_bytes: ?usize) Allocator.Error![]const []const Entry {
    const max = max_bytes orelse MAX_APPEND_BYTES;
    var out: std.ArrayList([]const Entry) = .empty;
    var first: usize = 0;
    var bytes: usize = 0;
    var scratch: std.heap.ArenaAllocator = .init(arena);
    defer scratch.deinit();
    for (entries, 0..) |entry, i| {
        _ = scratch.reset(.retain_capacity);
        const size = entrySize(scratch.allocator(), entry) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => 0,
        };
        if (i > first and bytes + size > max) {
            try out.append(arena, entries[first..i]);
            first = i;
            bytes = 0;
        }
        bytes += size;
    }
    if (entries.len > first) try out.append(arena, entries[first..]);
    return out.items;
}

fn entrySize(arena: Allocator, entry: Entry) !usize {
    return (try p.stringify(arena, entry)).len;
}

/// Where Claude Code keeps a session's transcript, in any folder of ~/.claude/projects (findTranscript), in `arena`. A
/// link to it is given only when there is no other: a copy of the session that is asked has one, for a while
/// (ask_copy/claude.rs).
pub fn findTranscript(arena: Allocator, io: Io, claude_dir: []const u8, session_id: []const u8) (Allocator.Error || Io.Cancelable)!?[]const u8 {
    const projects = try std.fmt.allocPrint(arena, "{s}/projects", .{claude_dir});
    var dir = Io.Dir.cwd().openDir(io, projects, .{ .iterate = true }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return null,
    };
    defer dir.close(io);
    var dirs: std.ArrayList([]const u8) = .empty;
    var it = dir.iterate();
    while (it.next(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => null,
    }) |d| {
        if (d.kind == .directory) try dirs.append(arena, try arena.dupe(u8, d.name));
    }
    var link: ?[]const u8 = null;
    for (dirs.items) |d| {
        const file = try std.fmt.allocPrint(arena, "{s}/{s}/{s}.jsonl", .{ projects, d, session_id });
        _ = Io.Dir.cwd().statFile(io, file, .{}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => continue,
        };
        const own = Io.Dir.cwd().statFile(io, file, .{ .follow_symlinks = false }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => null,
        };
        if (own == null or own.?.kind != .sym_link) return file;
        if (link == null) link = file;
    }
    return link;
}

test {
    _ = @import("transcript_tests.zig");
}
