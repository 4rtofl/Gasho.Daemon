// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The parts of the sessions over ACP (antigravity.rs) that ask nothing of a session: the flavors and their texts, what
//! is read of the agent's messages, and what is said back to it.
//!
//! What is returned is in `arena`, and may point into the JSON given.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const map = @import("../codex/map.zig");
const codex_acp = @import("../codex/codex_acp.zig");
const rpc_mod = @import("../codex/rpc.zig");
const cards = @import("../visual/cards.zig");
const mcp = @import("../visual/mcp.zig");
const permissions = @import("../session/permissions.zig");
const simplify = @import("../visual/simplify.zig");

const Value = json.Value;
pub const Failure = rpc_mod.Failure;
pub const Flavor = codex_acp.Flavor;
pub const CODEX = codex_acp.CODEX;

pub fn oom() noreturn {
    @panic("oom");
}

/// How long starting agy, its initialize, and opening a conversation may take: session/new and session/load take about
/// 2 s.
pub const OPEN_TIMEOUT: Io.Duration = .fromSeconds(30);
/// How long the other requests may take; a turn (session/prompt) takes as long as it takes.
pub const REQUEST_TIMEOUT: Io.Duration = .fromSeconds(15);
/// How long a listing of the past conversations is used again before agy is asked again.
pub const LIST_FRESH_MS: i64 = 60_000;
/// The entries kept of a session's conversation: the latest.
pub const MAX_ENTRIES: usize = 2000;
pub const MAX_TOOL: usize = 2000;
pub const MAX_SUMMARY: usize = 200;
/// What is kept of each of the outputs of a command after "!".
pub const MAX_SHELL: usize = 20_000;
/// The thinking levels as agy names them, lowest first ("xhigh" is its "Extra").
pub const LEVELS = [_][]const u8{ "low", "medium", "high", "xhigh" };
/// Qwen Code's (its reasoning_effort), lowest first: "none" turns thinking off. Its "default" (the provider's own) is
/// no level of these: Gasho shows no effort for it.
pub const QWEN_LEVELS = [_][]const u8{ "none", "low", "medium", "high", "xhigh", "max" };
/// The thinking level that turns thinking off: only asked for by name, never the nearest to an effort level.
const NO_THINKING = "none";
/// Qwen Code's thinking level that stands for none of its own (the provider's default).
pub const DEFAULT_LEVEL = "default";

pub const NO_SESSION = "このセッションは見つかりません。";
pub const NOT_WORKING = "作業中ではありません。";
/// Why Plan and the orchestration tools were not switched.
pub const WORKING = "作業中です。終わってから、もう一度切り替えてください。";
/// What a session of Antigravity tells when agy is not logged in (session/new's -32000 "Authentication required").
pub const LOGIN =
    "Antigravity にログインしていません。working server の端末で agy acp --login を実行して、ログインしてください。";
/// What a session of Qwen Code tells when Qwen Code has no model to use (session/new's -32000 "Authentication required").
pub const QWEN_LOGIN = "Qwen Code に使うモデルが設定されていません。working server の ~/.qwen/settings.json の modelProviders に、接続先とモデルを書いてください（書き方は gasho-daemon の docs/qwen-code.md）。";
/// What a session of Qwen Code tells when its model has no API key: session/new's -32000 with "Missing credentials".
/// gasho-daemon starts Qwen Code with a few variables only (managed.cleanEnv), so the key is read from Qwen Code's own
/// ~/.qwen/.env.
pub const QWEN_NO_KEY = "Qwen Code の API キーが見つかりません。working server の ~/.qwen/.env に、~/.qwen/settings.json の envKey に書いた名前でキーを書いてください（書き方は gasho-daemon の docs/qwen-code.md）。";
pub const NO_ALWAYS = "Antigravity には「今後も許可」がありません。「許可」か「拒否」で答えてください。";
pub const ANSWERED = "この確認は、すでに答えが出ています。";
/// What a session in a relay says before its last turn read again (read_again), when the relay could not keep all that
/// the agent said while gasho-daemon was away.
pub const RELAY_READ_AGAIN = "gasho-daemon が離れていたあいだのエージェントの出力の一部が、中継に取っておける量を超えたため、このターンを読み直しました。";
/// What a session in a relay says when the relay could not keep all that the agent said while gasho-daemon was away
/// (acp_relay.zig's `keep`), and the conversation cannot be read again.
pub const RELAY_GAP = "gasho-daemon が離れていたあいだのエージェントの出力の一部は、中継に取っておける量を超えたため、この会話に入っていません。";
/// The mode in which agy and Qwen Code only plan.
pub const PLAN = "plan";
pub const NOT_ANSWERED = "答えませんでした";

pub const ANTIGRAVITY: Flavor = .{
    .kind = .antigravity,
    .name = "Antigravity",
    .levels = &LEVELS,
    .login = LOGIN,
    .prompt_in_meta = true,
    .mode = "auto",
    .shared = false,
    .system_prompt = false,
    .always = false,
    .load = false,
    .options = false,
    .shell = false,
    .as_codex = false,
    .mcp_server_in = "ServerName",
};

pub const QWEN: Flavor = .{
    .kind = .qwen,
    .name = "Qwen Code",
    .levels = &QWEN_LEVELS,
    .login = QWEN_LOGIN,
    .prompt_in_meta = false,
    .mode = null,
    .shared = false,
    .system_prompt = false,
    .always = false,
    .load = false,
    .options = false,
    .shell = false,
    .as_codex = false,
    .mcp_server_in = null,
};

pub fn fmt(arena: Allocator, comptime format: []const u8, args: anytype) []const u8 {
    return std.fmt.allocPrint(arena, format, args) catch oom();
}

pub fn disconnected(arena: Allocator, flavor: *const Flavor) []const u8 {
    return fmt(arena, "{s} との接続が切れました。", .{flavor.name});
}

/// What a session whose turn stopped with gasho-daemon is told once gasho-daemon starts again.
pub fn turnCut(arena: Allocator, flavor: *const Flavor) []const u8 {
    return fmt(arena, "gasho-daemon と {s} が止まったため、作業中のターンが中断しました。続けるには、もう一度送ってください。", .{flavor.name});
}

pub fn noAlways(arena: Allocator, flavor: *const Flavor) []const u8 {
    return fmt(arena, "{s} には「今後も許可」がありません。「許可」か「拒否」で答えてください。", .{flavor.name});
}

/// An object of the fields of `fields`, in their order, as `json!` writes them (a null stays).
pub fn obj(arena: Allocator, fields: anytype) Value {
    return json.from(arena, fields) catch oom();
}

pub fn put(arena: Allocator, o: *Value, key: []const u8, v: Value) void {
    json.put(arena, o, key, v) catch oom();
}

pub fn str(s: []const u8) Value {
    return .{ .string = s };
}

pub fn strAt(v: Value, key: []const u8) ?[]const u8 {
    return Value.asString(v.get(key));
}

pub fn arrayAt(v: Value, key: []const u8) []const Value {
    return Value.asArray(v.get(key)) orelse &.{};
}

pub fn eq(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

pub fn eqOpt(a: ?[]const u8, b: []const u8) bool {
    return if (a) |x| eq(x, b) else false;
}

pub fn clip(arena: Allocator, s: []const u8, max: usize) []const u8 {
    return util.clip(arena, s, max) catch oom();
}

pub fn prettyClip(arena: Allocator, v: Value, max: usize) []const u8 {
    return clip(arena, map.stringifyPretty(arena, v) catch oom(), max);
}

// ---- configOptions --------------------------------------------------------------------------------------------------

pub const Choice = struct { value: []const u8, name: []const u8 };
pub const Select = struct { current: []const u8, choices: []const Choice };

/// A select of configOptions by its category: its current value, and its choices (value, name).
pub fn selectOf(arena: Allocator, config: []const Value, category: []const u8) ?Select {
    const o = for (config) |o| {
        if (eqOpt(strAt(o, "category"), category)) break o;
    } else return null;
    const current = strAt(o, "currentValue") orelse return null;
    var choices: std.ArrayList(Choice) = .empty;
    for (arrayAt(o, "options")) |c| {
        // A group of options holds its own.
        const inner: []const Value = Value.asArray(c.get("options")) orelse &.{c};
        for (inner) |x| {
            const value = strAt(x, "value") orelse continue;
            choices.append(arena, .{ .value = value, .name = strAt(x, "name") orelse "" }) catch oom();
        }
    }
    return .{ .current = current, .choices = choices.items };
}

pub fn values(arena: Allocator, choices: []const Choice) []const []const u8 {
    const out = arena.alloc([]const u8, choices.len) catch oom();
    for (choices, out) |c, *o| o.* = c.value;
    return out;
}

pub fn contains(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (eq(x, y)) return true;
    return false;
}

/// configOptions with a model and no thought_level: the model has no thinking levels.
pub fn withoutLevels(arena: Allocator, config: []const Value) bool {
    return selectOf(arena, config, "model") != null and selectOf(arena, config, "thought_level") == null;
}

/// A model of agy's, as Gasho learnt it from configOptions: its id and name, and its thinking levels and default one
/// once a session has run on it.
pub const KnownModel = struct {
    id: []const u8 = "",
    name: []const u8 = "",
    levels: ?[]const []const u8 = null,
    default_level: ?[]const u8 = null,

    fn eql(a: KnownModel, b: KnownModel) bool {
        if (!eq(a.id, b.id) or !eq(a.name, b.name)) return false;
        if ((a.default_level == null) != (b.default_level == null)) return false;
        if (a.default_level) |x| if (!eq(x, b.default_level.?)) return false;
        if ((a.levels == null) != (b.levels == null)) return false;
        const x = a.levels orelse return true;
        const y = b.levels.?;
        if (x.len != y.len) return false;
        for (x, y) |i, j| if (!eq(i, j)) return false;
        return true;
    }

    /// The model as Gasho lists it to switch to: the thinking levels of a model no session has run on yet are all of
    /// agy's, and what is asked of it goes to the nearest it has (levelFor); one known to have none has none.
    pub fn agentModel(m: KnownModel, arena: Allocator, levels: []const []const u8) p.AgentModel {
        const efforts = arena.dupe([]const u8, m.levels orelse levels) catch oom();
        // Lowest first; a level Gasho does not know after those it does.
        std.mem.sort([]const u8, efforts, levels, struct {
            fn position(all: []const []const u8, x: []const u8) usize {
                for (all, 0..) |l, i| if (eq(l, x)) return i;
                return all.len;
            }
            fn lessThan(all: []const []const u8, a: []const u8, b: []const u8) bool {
                return position(all, a) < position(all, b);
            }
        }.lessThan);
        return .{
            .id = m.id,
            .name = if (m.name.len == 0) m.id else m.name,
            .efforts = efforts,
            .default_effort = m.default_level,
            .fast = null,
        };
    }
};

/// Learns agy's models from configOptions: the list as it gives it, and the thinking levels of its current model (none
/// for a model without thought_level, as agy's Orchestrator models are). `fresh`: the level is the model's default (a
/// conversation just started, or switched from a model without levels: agy 1.5.26 then takes the model's default).
/// Returns what is known now, in `arena` (the strings may be those of `known` and `options`), or null when nothing
/// changed.
pub fn learn(arena: Allocator, known: []const KnownModel, options: Value, fresh: bool) ?[]const KnownModel {
    if (options != .array) return null;
    const list = options.array.items;
    var out = arena.dupe(KnownModel, known) catch oom();
    const model = selectOf(arena, list, "model");
    if (model) |m| if (m.choices.len > 0) {
        out = arena.alloc(KnownModel, m.choices.len) catch oom();
        for (m.choices, out) |c, *o| {
            const was: ?KnownModel = for (known) |k| {
                if (eq(k.id, c.value)) break k;
            } else null;
            o.* = .{
                .id = c.value,
                .name = c.name,
                .levels = if (was) |w| w.levels else null,
                .default_level = if (was) |w| w.default_level else null,
            };
        }
    };
    if (model) |m| {
        for (out) |*k| {
            if (!eq(k.id, m.current)) continue;
            if (selectOf(arena, list, "thought_level")) |level| {
                var levels: std.ArrayList([]const u8) = .empty;
                for (level.choices) |c| {
                    if (!eq(c.value, DEFAULT_LEVEL)) levels.append(arena, c.value) catch oom();
                }
                if (levels.items.len > 0) k.levels = levels.items;
                if (fresh) k.default_level = if (eq(level.current, DEFAULT_LEVEL)) null else level.current;
            } else {
                k.levels = &.{};
                k.default_level = null;
            }
            break;
        }
    }
    if (out.len == known.len) {
        for (out, known) |a, b| {
            if (!a.eql(b)) break;
        } else return null;
    }
    return out;
}

/// The thinking level of the agent (its `levels`) for an effort level: the same, or the highest it has below it
/// ("max" asks for its highest). Turning thinking off is never the nearest: only asked for by its name.
pub fn levelFor(levels: []const []const u8, effort: []const u8, choices: []const []const u8) ?[]const u8 {
    if (eq(effort, NO_THINKING)) {
        return if (contains(levels, NO_THINKING) and contains(choices, NO_THINKING)) NO_THINKING else null;
    }
    const wanted = if (eq(effort, "max")) levels.len - 1 else wanted: {
        for (levels, 0..) |l, i| if (eq(l, effort)) break :wanted i;
        return null;
    };
    // The nearest below (or the same), else the lowest it has.
    var i = wanted + 1;
    while (i > 0) {
        i -= 1;
        if (!eq(levels[i], NO_THINKING) and contains(choices, levels[i])) return levels[i];
    }
    for (levels) |l| if (!eq(l, NO_THINKING) and contains(choices, l)) return l;
    return null;
}

// ---- time -----------------------------------------------------------------------------------------------------------

fn parseInt(s: []const u8) ?i64 {
    // Rust's i64 parse: a sign and digits only.
    if (s.len == 0) return null;
    const digits = if (s[0] == '+' or s[0] == '-') s[1..] else s;
    if (digits.len == 0) return null;
    for (digits) |c| if (!std.ascii.isDigit(c)) return null;
    return std.fmt.parseInt(i64, s, 10) catch null;
}

/// "2026-12-08T02:32:55Z" (or with a fraction, or an offset) as ms since the epoch.
pub fn msOfIso(s: []const u8) ?i64 {
    const t = std.mem.findScalar(u8, s, 'T') orelse return null;
    var d = std.mem.splitScalar(u8, s[0..t], '-');
    const year = parseInt(d.next() orelse return null) orelse return null;
    const m = parseInt(d.next() orelse return null) orelse return null;
    const day = parseInt(d.next() orelse return null) orelse return null;
    const time = s[t + 1 ..];
    const cut = std.mem.findAny(u8, time, "Z+-") orelse time.len;
    const offset = time[cut..];
    var c = std.mem.splitScalar(u8, time[0..cut], ':');
    const h = parseInt(c.next() orelse return null) orelse return null;
    const min = parseInt(c.next() orelse return null) orelse return null;
    const sec = std.fmt.parseFloat(f64, c.next() orelse "0") catch return null;
    var off: i64 = 0;
    if (offset.len > 0 and !eq(offset, "Z")) {
        const sign: i64 = if (offset[0] == '-') -1 else 1;
        var parts = std.mem.splitScalar(u8, offset[1..], ':');
        const oh = parseInt(parts.next() orelse return null) orelse return null;
        const om = parseInt(parts.next() orelse "0") orelse return null;
        off = sign *% (oh *% 60 +% om);
    }
    // Howard Hinnant's days_from_civil. The numbers come from the agent: as Rust's release build, they wrap.
    const y = if (m <= 2) year -% 1 else year;
    const era = @divFloor(y, 400);
    const yoe = y - era * 400;
    const mp = @mod(m +% 9, 12);
    const doy = @divTrunc(153 * mp + 2, 5) +% day -% 1;
    const doe = yoe * 365 + @divTrunc(yoe, 4) - @divTrunc(yoe, 100) +% doy;
    const days = era *% 146_097 +% doe -% 719_468;
    const frac: i64 = std.math.lossyCast(i64, @round(sec * 1000.0));
    const seconds = days *% 86_400 +% h *% 3600 +% min *% 60 -% off *% 60;
    return seconds *% 1000 +% frac;
}

// ---- tools ----------------------------------------------------------------------------------------------------------

/// What a tool did, as its result shows: the text agy gave, the files it wrote, or its raw output, `most` of it.
pub fn resultText(arena: Allocator, update: Value, most: usize) []const u8 {
    var parts: std.ArrayList([]const u8) = .empty;
    for (arrayAt(update, "content")) |c| {
        const kind = strAt(c, "type") orelse continue;
        if (eq(kind, "content")) {
            if (c.get("content")) |inner| if (strAt(inner, "text")) |t| parts.append(arena, t) catch oom();
        } else if (eq(kind, "diff")) {
            parts.append(arena, fmt(arena, "{s} に書き込みました。", .{strAt(c, "path") orelse ""})) catch oom();
        }
    }
    if (parts.items.len == 0) {
        if (update.get("rawOutput")) |raw| {
            if (raw == .object and raw.object.count() > 0) {
                parts.append(arena, map.stringifyPretty(arena, raw) catch oom()) catch oom();
            }
        }
    }
    return clip(arena, std.mem.join(arena, "\n", parts.items) catch oom(), most);
}

pub fn rawInput(update: Value) ?Value {
    return update.get("rawInput") orelse update.get("args");
}

/// The command a tool's call runs: agy's run_command's CommandLine, or Qwen Code's run_shell_command's command.
pub fn commandLine(update: Value) ?[]const u8 {
    const input = rawInput(update) orelse return null;
    if (strAt(input, "CommandLine")) |c| return c;
    if (eqOpt(metaTool(update), "run_shell_command")) return strAt(input, "command");
    return null;
}

/// The name Qwen Code gives a tool in its call's _meta (agy gives none).
pub fn metaTool(update: Value) ?[]const u8 {
    return strAt(update.get("_meta") orelse return null, "toolName");
}

/// Whether the call is still being prepared, its input not yet given: Qwen Code first tells a call so (_meta.phase
/// "preparing"), then gives its input in a tool_call_update.
pub fn preparing(update: Value) bool {
    return eqOpt(strAt(update.get("_meta") orelse return false, "phase"), "preparing");
}

/// The tool of Gasho's MCP server that agy calls: it names an MCP server's tool within what its own tool is given
/// (`input`).
pub fn gashoToolIn(input: Value) ?[]const u8 {
    if (!eqOpt(strAt(input, "ServerName"), mcp.SERVER_NAME)) return null;
    return strAt(input, "ToolName");
}

/// What a call of Gasho's g2_check is given, as far as the update tells: agy names the tool as gashoToolIn reads it,
/// Qwen Code in _meta, and codex-acp as codex_acp.toolCall reads it. null for another tool, and for an update that does
/// not say which it is of.
pub fn checkedCard(arena: Allocator, codex: bool, update: Value) ?Value {
    if (codex) {
        const call = (codex_acp.toolCall(arena, update) catch oom()) orelse return null;
        return if (cards.isCheck(call.name)) call.input else null;
    }
    const input = rawInput(update);
    if (metaTool(update)) |name| if (cards.isCheck(name)) return input orelse .null;
    const i = input orelse return null;
    if (!eqOpt(gashoToolIn(i), cards.CHECK)) return null;
    return i.get("Arguments") orelse .null;
}

/// A tool's call as the conversation shows it.
pub fn toolUse(arena: Allocator, update: Value) ?p.TranscriptBlock {
    const id = strAt(update, "toolCallId") orelse return null;
    const title = strAt(update, "title") orelse "";
    var name: []const u8 = strAt(update, "name") orelse "";
    if (name.len == 0) name = metaTool(update) orelse title;
    const input = rawInput(update) orelse json.empty_object;
    return .{ .tool_use = .{
        .id = id,
        .input = prettyClip(arena, input, MAX_TOOL),
        .name = clip(arena, name, MAX_SUMMARY),
        .sent = null,
        .summary = if (title.len > 0) clip(arena, title, MAX_SUMMARY) else null,
    } };
}

// ---- what is told ---------------------------------------------------------------------------------------------------

pub fn hookEvent(id: []const u8, cwd: []const u8, event: []const u8, summary: ?[]const u8, tool: ?[]const u8) p.HookEvent {
    return .{
        .at = util.nowMs(),
        .automatic = null,
        .cwd = cwd,
        .event = event,
        .notification = null,
        .notification_type = if (tool != null) "permission_prompt" else null,
        .session_id = id,
        .summary = summary,
        .tool_name = tool,
    };
}

/// A tool's start or end, told as Claude Code's hooks are (PreToolUse, PostToolUse, PostToolUseFailure).
pub fn toolEvent(arena: Allocator, id: []const u8, cwd: []const u8, event: []const u8, tool: []const u8, summary: []const u8) p.HookEvent {
    var e = hookEvent(id, cwd, event, clip(arena, summary, MAX_SUMMARY), null);
    e.tool_name = tool;
    return e;
}

/// What can be said of an error of agy: a login it asks for, a conversation it does not have, or its message.
pub fn messageOf(arena: Allocator, flavor: *const Flavor, e: Failure) []const u8 {
    if (e == .failed) {
        const f = e.failed;
        if (f.code) |code| {
            if (code == -32000) {
                if (flavor.kind == .qwen and std.mem.find(u8, f.message, "Missing credentials") != null) return QWEN_NO_KEY;
                return flavor.login;
            }
            if (code == -32002) return fmt(arena, "{s} にこの会話がありません（閉じられたか、消えました）。", .{flavor.name});
        }
        // How the ACP library that agents are written with answers for any exception: why is only in its data.
        if (f.data) |data| if (eq(f.message, "Internal error")) return strAt(data, "details") orelse f.message;
    }
    return e.message();
}

pub fn isCode(e: Failure, code: i64) bool {
    return e == .failed and e.failed.code != null and e.failed.code.? == code;
}

/// The clientInfo and clientCapabilities of initialize: Gasho, as itself. Questions come as forms, and a login from the
/// terminal is offered when agy is not logged in. agy is not given the files nor a terminal of this side. A flavor shown
/// as Codex (as_codex) takes subagents as sessions of their own, and is told of compactions.
pub fn hello(arena: Allocator, flavor: *const Flavor, version: []const u8) Value {
    const e = json.empty_object;
    var capabilities = obj(arena, .{
        .fs = .{ .readTextFile = false, .writeTextFile = false },
        .terminal = false,
        .elicitation = .{ .form = e },
        .auth = .{ .terminal = true },
    });
    if (flavor.as_codex) {
        put(arena, &capabilities, "subagents", e);
        // The positions of a session (session-cursors.md): a fork is made at the end of its last turn.
        put(arena, &capabilities, "session", obj(arena, .{ .compaction = e, .cursors = e }));
    }
    return obj(arena, .{
        .protocolVersion = 1,
        .clientInfo = .{ .name = "gasho-daemon", .title = "Gasho", .version = version },
        .clientCapabilities = capabilities,
    });
}

/// Whether initialize's agentCapabilities offer a capability of sessions (sessionCapabilities.<name>).
pub fn offers(caps: Value, name: []const u8) bool {
    const s = caps.get("sessionCapabilities") orelse return false;
    const c = s.get(name) orelse return false;
    return c == .object;
}

/// ACP's systemPrompt of session/new and session/load: the rule, appended to the agent's own.
pub fn systemPrompt(arena: Allocator, rule: []const u8) Value {
    const content = [_]Value{obj(arena, .{ .type = "text", .text = rule })};
    return obj(arena, .{ .mode = "append", .content = @as([]const Value, &content) });
}

// ---- what is asked --------------------------------------------------------------------------------------------------

pub const QuestionKeys = struct { key: []const u8, values: []const []const u8, other: ?[]const u8 };

pub const Ask = union(enum) {
    /// session/request_permission: the options to allow once, to reject once, and to allow from now on (when offered).
    permission: struct { allow: ?[]const u8, deny: ?[]const u8, always: ?[]const u8 },
    /// elicitation/create: each question's key, the values of its options, and the key of its free answer.
    question: []const QuestionKeys,
};

pub const Asked = struct { info: p.PermissionRequestInfo, ask: Ask };

/// The option that allows a call of a tool of Gasho's MCP server once, when the agent asks for one (the field
/// `server_in` of its rawInput is Gasho's; Flavor.mcp_server_in): such a call is not asked for.
pub fn gashoToolAllowed(server_in: []const u8, params: Value) ?[]const u8 {
    const input = (params.get("toolCall") orelse return null).get("rawInput") orelse return null;
    if (!eqOpt(strAt(input, server_in), mcp.SERVER_NAME)) return null;
    for (Value.asArray(params.get("options")) orelse return null) |o| {
        if (eqOpt(strAt(o, "kind"), "allow_once")) return strAt(o, "optionId");
    }
    return null;
}

fn optionOf(options: []const Value, kind: []const u8) ?[]const u8 {
    for (options) |o| if (eqOpt(strAt(o, "kind"), kind)) return strAt(o, "optionId");
    return null;
}

fn requestId(arena: Allocator, io: Io) []const u8 {
    return fmt(arena, "agy-{s}", .{permissions.randomUuid(arena, io) catch oom()});
}

/// A permission agy asks for, as Gasho's cards show it: allowed once or rejected once (agy offers nothing else), or
/// allowed from now on when the flavor offers it (codex-acp's allow_always: for the session, or Codex's rule). A tool of
/// a flavor shown as Codex is named as a session of Codex names it.
pub fn permissionOf(arena: Allocator, io: Io, flavor: *const Flavor, params: Value) ?Asked {
    const tool = params.get("toolCall") orelse return null;
    const options = Value.asArray(params.get("options")) orelse return null;
    var title: []const u8 = strAt(tool, "title") orelse "";
    var name: []const u8 = undefined;
    var input: Value = undefined;
    const call = if (flavor.as_codex) codex_acp.toolCall(arena, tool) catch oom() else null;
    if (call) |c| {
        name = c.name;
        input = c.input;
        if (c.summary.len > 0) title = c.summary;
    } else {
        name = strAt(tool, "name") orelse "";
        if (name.len == 0) name = if (title.len == 0) flavor.name else title;
        input = rawInput(tool) orelse json.empty_object;
    }
    const always: ?Always = if (flavor.always) alwaysOf(arena, tool, options) else null;
    return .{
        .info = .{
            .always = if (always) |a| a.said else null,
            .at = util.nowMs(),
            .id = requestId(arena, io),
            .input = prettyClip(arena, input, MAX_TOOL),
            .summary = if (title.len > 0) clip(arena, title, MAX_SUMMARY) else null,
            .tool_name = clip(arena, name, MAX_SUMMARY),
        },
        .ask = .{ .permission = .{
            .allow = optionOf(options, "allow_once"),
            .deny = denyOf(flavor, options) orelse optionOf(options, "reject_once"),
            .always = if (always) |a| a.option else null,
        } },
    };
}

/// The questions of Qwen Code's ask_user_question, which it asks as the permission to use that tool: its input has them
/// as that of Claude Code's AskUserQuestion does.
pub fn questionsIn(arena: Allocator, params: Value) ?[]const p.AskedQuestion {
    const tool = params.get("toolCall") orelse return null;
    if (!eqOpt(strAt(tool.get("_meta") orelse return null, "toolName"), "ask_user_question")) return null;
    const input = tool.get("rawInput") orelse return null;
    if (input != .object) return null;
    return permissions.askedQuestions(arena, input) catch oom();
}

const Always = struct { option: []const u8, said: []const u8 };

/// The option that answers "allow from now on", and how the card names it. Codex's rule for such commands
/// (codex-acp's accept_execpolicy_amendment) is taken first, as the app-server's session offers it (map.commandAlways):
/// it stays in Codex's rules and allows every command that starts so, in every session of Codex, and its name says so.
/// Else not asking again in the session (codex-acp's allow_for_session, an MCP tool's allow_session,
/// allow_permissions_session); else an MCP tool's allow_always, which stays for its calls to come. One Gasho cannot name
/// (allowing a host from now on) is not offered: the card would say less than it allows.
fn alwaysOf(arena: Allocator, tool: Value, options: []const Value) ?Always {
    const byId = struct {
        fn find(all: []const Value, id: []const u8) ?Value {
            for (all) |o| {
                if (eqOpt(strAt(o, "kind"), "allow_always") and eqOpt(strAt(o, "optionId"), id)) return o;
            }
            return null;
        }
    }.find;
    if (byId(options, "accept_execpolicy_amendment")) |rule| {
        // Its name quotes how the commands start: "... commands that start with `<prefix>`".
        const name = strAt(rule, "name") orelse "";
        var prefix: ?[]const u8 = null;
        if (std.mem.findScalar(u8, name, '`')) |a| {
            const b = std.mem.findScalarLast(u8, name, '`').?;
            if (a < b) prefix = name[a + 1 .. b];
        }
        const said = if (prefix) |x|
            fmt(arena, "ずっと・すべての Codex で、「{s}」で始まるコマンド", .{x})
        else
            "ずっと・すべての Codex で、同じ形のコマンド";
        return .{ .option = "accept_execpolicy_amendment", .said = said };
    }
    for ([_][]const u8{ "allow_for_session", "allow_session", "allow_permissions_session" }) |id| {
        if (byId(options, id) == null) continue;
        const said = if (eqOpt(strAt(tool, "kind"), "execute"))
            "このセッションの間、同じコマンド"
        else
            "このセッションの間、同じ操作";
        return .{ .option = id, .said = said };
    }
    if (byId(options, "allow_always") == null) return null;
    return .{ .option = "allow_always", .said = "ずっと・すべての Codex で、このツール" };
}

/// The option that answers "deny" for a flavor shown as Codex: codex-acp offers two to reject once a command, and
/// "decline" goes on without running it as the app-server's session's "deny" does, where "cancel" ends the turn. The
/// order of the options is Codex's (its availableDecisions).
fn denyOf(flavor: *const Flavor, options: []const Value) ?[]const u8 {
    if (!flavor.as_codex) return null;
    for (options) |o| {
        if (eqOpt(strAt(o, "kind"), "reject_once") and eqOpt(strAt(o, "optionId"), "decline")) return strAt(o, "optionId");
    }
    return null;
}

/// A question agy asks (elicitation/create, a form): each property with options is a question; "<key>_other" is the
/// free answer to "<key>".
pub fn questionOf(arena: Allocator, io: Io, params: Value) ?Asked {
    if (strAt(params, "mode")) |m| if (!eq(m, "form")) return null;
    const schema = params.get("requestedSchema") orelse return null;
    const props_v = schema.get("properties") orelse return null;
    if (props_v != .object) return null;
    const props = props_v.object;
    var questions: std.ArrayList(p.AskedQuestion) = .empty;
    var keys: std.ArrayList(QuestionKeys) = .empty;
    for (props.keys(), props.values()) |key, prop| {
        if (std.mem.endsWith(u8, key, "_other") and props.contains(key[0 .. key.len - "_other".len])) continue;
        var vals: std.ArrayList([]const u8) = .empty;
        var opts: std.ArrayList(p.AskedOption) = .empty;
        if (Value.asArray(prop.get("oneOf") orelse prop.get("anyOf"))) |choices| {
            for (choices) |o| {
                const c = o.get("const") orelse continue;
                const value = Value.asString(c) orelse (json.stringifyAlloc(arena, c) catch oom());
                vals.append(arena, value) catch oom();
                opts.append(arena, .{ .label = strAt(o, "title") orelse value }) catch oom();
            }
        }
        const other = fmt(arena, "{s}_other", .{key});
        questions.append(arena, .{
            .options = opts.items,
            .question = strAt(prop, "title") orelse strAt(prop, "description") orelse key,
        }) catch oom();
        keys.append(arena, .{ .key = key, .values = vals.items, .other = if (props.contains(other)) other else null }) catch oom();
    }
    if (questions.items.len == 0) return null;
    const message = strAt(params, "message") orelse "";
    var shown: std.ArrayList(Value) = .empty;
    for (questions.items) |q| {
        const labels = arena.alloc([]const u8, q.options.len) catch oom();
        for (q.options, labels) |o, *l| l.* = o.label;
        shown.append(arena, obj(arena, .{ .question = q.question, .options = @as([]const []const u8, labels) })) catch oom();
    }
    return .{
        .info = .{
            .at = util.nowMs(),
            .id = requestId(arena, io),
            .input = prettyClip(arena, obj(arena, .{ .questions = @as([]const Value, shown.items) }), MAX_TOOL),
            .questions = questions.items,
            .summary = if (message.len > 0) clip(arena, message, MAX_SUMMARY) else null,
            .tool_name = "AskUserQuestion",
        },
        .ask = .{ .question = keys.items },
    };
}

pub const Reply = union(enum) { ok: Value, err: []const u8 };

fn answerAt(answers: ?[]const p.QuestionAnswer, i: usize) ?p.QuestionAnswer {
    const a = answers orelse return null;
    return if (i < a.len) a[i] else null;
}

fn written(a: ?p.QuestionAnswer) ?[]const u8 {
    const t = (a orelse return null).text orelse return null;
    // Rust's str::trim.
    const trimmed = js.trim(t);
    return if (trimmed.len > 0) trimmed else null;
}

pub fn replyOf(arena: Allocator, ask: Ask, decision: p.PermissionDecision, answers: ?[]const p.QuestionAnswer) Reply {
    switch (ask) {
        .permission => |x| {
            const option = switch (decision) {
                .allow => x.allow orelse return .{ .err = "この確認は、許可できません。" },
                // "cancelled" would cancel the whole turn; rejecting always would be more than was asked.
                .deny => x.deny orelse return .{ .err = "この確認は、拒否できません。" },
                .always => x.always orelse return .{ .err = NO_ALWAYS },
                else => return .{ .err = NO_ALWAYS },
            };
            return .{ .ok = obj(arena, .{ .outcome = .{ .outcome = "selected", .optionId = option } }) };
        },
        .question => |keys| switch (decision) {
            .deny => return .{ .ok = obj(arena, .{ .action = "decline" }) },
            .allow => {
                var content = json.empty_object;
                for (keys, 0..) |k, i| {
                    const a = answerAt(answers, i);
                    if (a) |x| if (x.picked.len > 0) {
                        const n = x.picked[0];
                        if (n >= 0 and n < k.values.len) put(arena, &content, k.key, str(k.values[@intCast(n)]));
                    };
                    if (written(a)) |text| put(arena, &content, k.other orelse k.key, str(text));
                }
                return .{ .ok = obj(arena, .{ .action = "accept", .content = content }) };
            },
            else => return .{ .err = NO_ALWAYS },
        },
    }
}

/// What the result of ask_question says: each question and its answer (the option picked, and what was written).
pub fn answerText(arena: Allocator, info: p.PermissionRequestInfo, decision: p.PermissionDecision, answers: ?[]const p.QuestionAnswer) []const u8 {
    if (decision != .allow) return NOT_ANSWERED;
    var lines: std.ArrayList([]const u8) = .empty;
    for (info.questions orelse &.{}, 0..) |q, i| {
        const a = answerAt(answers, i);
        var said: std.ArrayList([]const u8) = .empty;
        if (a) |x| for (x.picked) |k| {
            if (k >= 0 and k < q.options.len) said.append(arena, q.options[@intCast(k)].label) catch oom();
        };
        if (written(a)) |t| said.append(arena, t) catch oom();
        const all = if (said.items.len == 0) NOT_ANSWERED else std.mem.join(arena, "、", said.items) catch oom();
        lines.append(arena, fmt(arena, "「{s}」→「{s}」", .{ q.question, all })) catch oom();
    }
    return if (lines.items.len == 0) NOT_ANSWERED else std.mem.join(arena, "\n", lines.items) catch oom();
}

pub fn cancelled(arena: Allocator, ask: Ask) Value {
    return switch (ask) {
        .permission => obj(arena, .{ .outcome = .{ .outcome = "cancelled" } }),
        .question => obj(arena, .{ .action = "cancel" }),
    };
}

// ---- other things ---------------------------------------------------------------------------------------------------

/// A path as a file: URI, its bytes other than the unreserved ones and "/" percent-encoded (RFC 3986).
pub fn fileUri(arena: Allocator, path: []const u8) []const u8 {
    var uri: std.ArrayList(u8) = .empty;
    uri.appendSlice(arena, "file://") catch oom();
    for (path) |b| {
        if (std.ascii.isAlphanumeric(b) or std.mem.findScalar(u8, "-._~/", b) != null) {
            uri.append(arena, b) catch oom();
        } else {
            uri.print(arena, "%{X:0>2}", .{b}) catch oom();
        }
    }
    return uri.items;
}

/// What "/" offers, from an available_commands_update: the commands agy listed, by name.
pub fn commandsOf(arena: Allocator, update: Value) []const p.SkillInfo {
    var out: std.ArrayList(p.SkillInfo) = .empty;
    for (arrayAt(update, "availableCommands")) |c| {
        const name = strAt(c, "name") orelse continue;
        out.append(arena, .{
            .name = name,
            .description = if (strAt(c, "description")) |d| clip(arena, d, MAX_SUMMARY) else null,
        }) catch oom();
    }
    return out.items;
}

/// The version on `agy --version`'s line ("1.5.25").
pub fn agyVersionOf(output: []const u8) ?[]const u8 {
    return codex_acp.codexAcpVersionOf(output);
}

// ---- what was said --------------------------------------------------------------------------------------------------

/// A message of the person's in a conversation: what was sent to the agent, as Gasho records it and as the agent gives
/// it again. Not a tool's result, a compaction, nor a command run after "!" (Gasho's own entries: the agent has it with
/// the next message).
pub fn saidByPerson(e: p.TranscriptEntry) bool {
    if (e.role != .user or e.compaction != null) return false;
    if (e.blocks.len == 0 or e.blocks[0] != .text) return false;
    const text = e.blocks[0].text.text;
    for (e.blocks) |b| if (b == .tool_result) return false;
    return !(std.mem.startsWith(u8, text, "<bash-stdout>") or
        (std.mem.startsWith(u8, text, "<bash-input>") and std.mem.endsWith(u8, text, "</bash-input>")));
}

fn countSaid(entries: []const p.TranscriptEntry) usize {
    var n: usize = 0;
    for (entries) |e| {
        if (saidByPerson(e)) n += 1;
    }
    return n;
}

/// What of a conversation the agent gave again (session/load's replay) goes after what Gasho kept of it: all of it when
/// Gasho kept nothing (a past conversation opened again); else the turns after Gasho's record, those that went on
/// elsewhere (over Codex's app-server, or in the agent's own client: 4rtofl/Gasho.Daemon#347). They are told apart by
/// the person's messages (saidByPerson): Gasho's record has `kept` of them and `dropped` it let go of, and the replay is
/// taken from the one after them. Gasho's record is fuller than the replay (its images, the commands after "!", the
/// calls of subagents), and the screen cannot be told to take back entries it was sent: the replay is never laid over
/// it.
pub fn mergeReplayed(kept: []const p.TranscriptEntry, dropped: usize, replayed: []const p.TranscriptEntry) []const p.TranscriptEntry {
    if (kept.len == 0 and dropped == 0) return replayed;
    const had = dropped + countSaid(kept);
    var seen: usize = 0;
    for (replayed, 0..) |e, i| {
        if (saidByPerson(e)) seen += 1;
        if (seen > had) return replayed[i..];
    }
    return &.{};
}

/// The last turn Gasho has of a conversation (that of its last message of the person's), as the agent gives it when read
/// again: what follows that message in the replay (saidByPerson counts them as mergeReplayed does).
pub fn lastTurnAgain(kept: []const p.TranscriptEntry, dropped: usize, replayed: []const p.TranscriptEntry) []const p.TranscriptEntry {
    const had = dropped + countSaid(kept);
    if (had == 0) return replayed;
    var seen: usize = 0;
    for (replayed, 0..) |e, i| {
        if (saidByPerson(e)) seen += 1;
        if (seen == had) return replayed[i + 1 ..];
    }
    return &.{};
}
