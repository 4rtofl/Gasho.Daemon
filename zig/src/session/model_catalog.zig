// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The models Claude Code offers an account (4rtofl/Gasho.Epic#1159), as its SDK's initialize reply lists them: Claude
//! Code is started in print mode with the account's CLAUDE_CONFIG_DIR, is sent one initialize request on stdin, which is
//! then closed, and answers with `models` before it ends. No model is asked anything, so it uses nothing of the plan's
//! usage. It starts without hooks (whose SessionEnd would reach gasho-daemon as a session that never was), without MCP
//! servers, and keeps no transcript. The models are kept by account in accounts.rs.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const protocol = @import("../proto/protocol.zig");
const terminal_env = @import("terminal_env.zig");

/// The models of Claude Code's /model picker by the value `--model` and `/model` take: the aliases.
pub const ALIASES = [_][]const u8{ "default", "opus", "fable", "sonnet", "haiku" };

/// The id of gasho-daemon's initialize request, which its answer carries back.
pub const REQUEST_ID = "gasho-model-catalog";

/// How Claude Code is started to answer it.
pub const ARGS = [_][]const u8{
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--settings",
    "{\"disableAllHooks\":true}",
};

/// How long it is given to answer (it takes about a second).
const TIMEOUT_MS: i64 = 30_000;

/// The longest value of a model taken.
const MAX_VALUE: usize = 200;

/// The line sent to Claude Code's stdin.
pub const REQUEST = "{\"type\":\"control_request\",\"request_id\":\"" ++ REQUEST_ID ++ "\",\"request\":{\"subtype\":\"initialize\"}}\n";

pub fn request() []const u8 {
    return REQUEST;
}

/// The alias a model is, when it is one of the /model picker's five.
pub fn alias(model: protocol.SessionModel) ?[]const u8 {
    for (ALIASES) |a| if (std.mem.eql(u8, a, model)) return a;
    return null;
}

/// Whether a model's value is one `--model` and `/model` can be given: an alias or a model's ID ("claude-mythos-5-2",
/// "claude-opus-4-6[1m]"). Not one that is empty, would be read as an option, or has a blank or another character.
pub fn isValue(v: []const u8) bool {
    if (v.len == 0 or v.len > MAX_VALUE or v[0] == '-') return false;
    for (v) |b| {
        if (!std.ascii.isAlphanumeric(b) and std.mem.findScalar(u8, "-._:[]@/", b) == null) return false;
    }
    return true;
}

/// `str::parse::<u32>`: digits, with "+" before them allowed.
fn parseU32(s: []const u8) ?u32 {
    var t = s;
    if (t.len > 1 and t[0] == '+') t = t[1..];
    if (t.len == 0) return null;
    var n: u32 = 0;
    for (t) |c| {
        if (!std.ascii.isDigit(c)) return null;
        n = std.math.mul(u32, n, 10) catch return null;
        n = std.math.add(u32, n, c - '0') catch return null;
    }
    return n;
}

/// The effort level that the model `id` runs at when none is asked for or saved, which the reply does not tell (as of
/// Claude Code 2.1.358): <https://code.claude.com/docs/en/model-config>, "Adjust effort level". Null for one that has
/// no levels, or that the page does not name.
pub fn defaultEffort(id: []const u8) ?protocol.EffortLevel {
    var trimmed = id;
    while (std.mem.endsWith(u8, trimmed, "[1m]")) trimmed = trimmed[0 .. trimmed.len - "[1m]".len];
    if (!std.mem.startsWith(u8, trimmed, "claude-")) return null;
    var parts = std.mem.splitScalar(u8, trimmed["claude-".len..], '-');
    const family = parts.next().?;
    const major = parseU32(parts.next() orelse return null) orelse return null;
    // "claude-opus-5-20260101" has a date there.
    var minor: u32 = 0;
    if (parts.next()) |n| {
        if (parseU32(n)) |v| if (v < 100) {
            minor = v;
        };
    }
    const version = [2]u32{ major, minor };
    const Is = struct {
        fn one(v: [2]u32, a: u32, b: u32) bool {
            return v[0] == a and v[1] == b;
        }
    };
    const opus = std.mem.eql(u8, family, "opus");
    const sonnet = std.mem.eql(u8, family, "sonnet");
    const fable = std.mem.eql(u8, family, "fable");
    const haiku = std.mem.eql(u8, family, "haiku");
    const from_5_5 = major > 5 or (major == 5 and minor >= 5);
    if ((opus or sonnet) and from_5_5) return .medium;
    if ((fable and Is.one(version, 5, 2)) or (haiku and Is.one(version, 5, 5))) return .medium;
    if (opus and Is.one(version, 4, 7)) return .xhigh;
    if ((opus and (Is.one(version, 4, 6) or Is.one(version, 4, 8) or Is.one(version, 5, 0))) or
        (sonnet and (Is.one(version, 4, 6) or Is.one(version, 5, 0))) or
        (fable and (Is.one(version, 5, 0) or Is.one(version, 5, 1)))) return .high;
    return null;
}

/// `str::trim` (Unicode White_Space).
fn trimWhite(s: []const u8) []const u8 {
    var start: usize = 0;
    var end: usize = s.len;
    while (start < end) {
        const n = std.unicode.utf8ByteSequenceLength(s[start]) catch break;
        if (start + n > end) break;
        const c = std.unicode.utf8Decode(s[start..][0..n]) catch break;
        if (!isWhite(c)) break;
        start += n;
    }
    while (end > start) {
        var i = end - 1;
        while (i > start and (s[i] & 0xC0) == 0x80) i -= 1;
        const c = std.unicode.utf8Decode(s[i..end]) catch break;
        if (!isWhite(c)) break;
        end = i;
    }
    return s[start..end];
}

/// Unicode's White_Space property.
pub fn isWhite(c: u21) bool {
    return switch (c) {
        0x09...0x0D, 0x20, 0x85, 0xA0, 0x1680, 0x2000...0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000 => true,
        else => false,
    };
}

/// One of the reply's `models` as Gasho tells it. Null without a value `--model` can take, or without a name.
fn modelOf(arena: Allocator, m: json.Value) Allocator.Error!?protocol.CatalogModel {
    const T = struct {
        fn text(v: json.Value, k: []const u8) ?[]const u8 {
            const s = json.Value.asString(v.get(k)) orelse return null;
            const t = trimWhite(s);
            return if (t.len == 0) null else t;
        }
        fn yes(v: json.Value, k: []const u8) ?bool {
            return if (json.Value.asBool(v.get(k)) orelse false) true else null;
        }
    };
    const value = T.text(m, "value") orelse return null;
    if (!isValue(value)) return null;
    const display_name = T.text(m, "displayName") orelse return null;
    // supportedEffortLevels, as far as Gasho knows the levels; none for a model that says it takes no effort.
    var levels: std.ArrayList(protocol.EffortLevel) = .empty;
    for (json.Value.asArray(m.get("supportedEffortLevels")) orelse &.{}) |l| {
        const name = json.Value.asString(l) orelse continue;
        const level = std.meta.stringToEnum(protocol.EffortLevel, name) orelse continue;
        if (level != .unrecognized) try levels.append(arena, level);
    }
    const takes_effort = json.Value.asBool(m.get("supportsEffort")) != false;
    return .{
        .description = T.text(m, "description"),
        .display_name = display_name,
        .effort_levels = if (takes_effort and levels.items.len > 0) levels.items else null,
        .fast = T.yes(m, "supportsFastMode"),
        .overflow = T.yes(m, "overflow"),
        .resolved_model = T.text(m, "resolvedModel"),
        .value = value,
    };
}

/// The models of Claude Code's answer to gasho-daemon's initialize request, in Claude Code's order, among the lines of
/// its output (a JSON message each). Null when no line answers it, or the answer has no model. The result points into
/// `arena` and `stdout`.
pub fn catalogOf(arena: Allocator, stdout: []const u8) Allocator.Error!?[]const protocol.CatalogModel {
    var lines = std.mem.splitScalar(u8, stdout, '\n');
    while (lines.next()) |raw| {
        const line = std.mem.trimEnd(u8, raw, "\r");
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const r = v.get("response") orelse json.Value.null;
        const kind = json.Value.asString(v.get("type")) orelse "";
        const id = json.Value.asString(r.get("request_id")) orelse "";
        if (!std.mem.eql(u8, kind, "control_response") or !std.mem.eql(u8, id, REQUEST_ID)) continue;
        if (!std.mem.eql(u8, json.Value.asString(r.get("subtype")) orelse "", "success")) return null;
        var out: std.ArrayList(protocol.CatalogModel) = .empty;
        const models = if (r.get("response")) |inner| json.Value.asArray(inner.get("models")) orelse &.{} else &.{};
        next: for (models) |m| {
            const model = try modelOf(arena, m) orelse continue;
            for (out.items) |o| if (std.mem.eql(u8, o.value, model.value)) continue :next;
            try out.append(arena, model);
        }
        return if (out.items.len == 0) null else out.items;
    }
    return null;
}

/// Whether an account offered `models` is taken to be in the Cyber Verification Program (4rtofl/Gasho.Epic#1442): it is
/// offered a model of Claude Mythos, which every tier of the program includes and other accounts are not offered.
pub fn hasMythos(models: []const protocol.CatalogModel) bool {
    const M = struct {
        fn mythos(id: []const u8) bool {
            return std.mem.startsWith(u8, id, "claude-mythos");
        }
    };
    for (models) |m| {
        if (M.mythos(m.value)) return true;
        if (m.resolved_model) |r| if (M.mythos(r)) return true;
    }
    return false;
}

/// Makes the empty folder an agent is asked in for the models it offers.
pub fn makeFolder(arena: Allocator, io: Io, dir: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
    fs.makeDirs(io, dir, 0o700) catch |e| return why.fail(arena, "cannot make {s} {s}", .{ dir, try why_mod.osError(arena, e) });
}

/// Asks Claude Code (`bin`, with the account's `env`) for the models it offers, in the empty folder `cwd`. It runs as
/// accounts.rs `command_with` runs the agents' commands: gasho-daemon's cleaned environment with `env` alone, in a group
/// of its own.
pub fn read(
    arena: Allocator,
    io: Io,
    bin: []const u8,
    env: []const util.EnvVar,
    cwd: []const u8,
    why: *Why,
) error{ Failed, OutOfMemory, Canceled }![]const protocol.CatalogModel {
    try makeFolder(arena, io, cwd, why);
    var all: std.ArrayList(util.EnvVar) = .empty;
    try all.appendSlice(arena, try terminal_env.ownCleanEnv(arena));
    try all.appendSlice(arena, env);
    try all.append(arena, .{ "NO_COLOR", "1" });
    var failure: util.RunError = .{};
    const stdout = util.run(arena, io, bin, &ARGS, .{
        .cwd = cwd,
        .timeout_ms = TIMEOUT_MS,
        .max_buffer = 8 * 1024 * 1024,
        .env = all.items,
        .own_group = true,
        .clear_env = true,
        .stdin = REQUEST,
    }, &failure) catch |e| switch (e) {
        error.Failed => blk: {
            // It may answer and still end with another code.
            if (try catalogOf(arena, failure.stdout) != null) break :blk failure.stdout;
            const text = js.trim(if (failure.stderr.len == 0) failure.message else failure.stderr);
            var lines = std.mem.splitScalar(u8, text, '\n');
            why.text = try arena.dupe(u8, std.mem.trimEnd(u8, lines.first(), "\r"));
            return error.Failed;
        },
        else => |other| return other,
    };
    return try catalogOf(arena, stdout) orelse why.fail(arena, "Claude Code did not answer with its models", .{});
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

/// The `models` of Claude Code 2.1.353's initialize reply for an account of the Cyber Verification Program, as it gave
/// them on 2026-12-20 (the reply's account, commands and the rest are left out). For the tests (of other files too).
pub const MODELS_2_1_353 =
    \\[
    \\  {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)", "description": "Opus 5.5 · For complex work and everyday tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5", "description": "For complex work and everyday tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "fable", "resolvedModel": "claude-fable-5-2", "displayName": "Fable 5.2", "description": "For your toughest challenges", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5", "description": "Most efficient for simpler tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5", "description": "Fastest for quick answers", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "claude-fable-5-1", "resolvedModel": "claude-fable-5-1", "displayName": "Fable 5.1", "description": "For your toughest challenges", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "claude-haiku-4-5-20251001", "resolvedModel": "claude-haiku-4-5-20251001", "displayName": "Haiku 4.5", "description": "Fastest for quick answers", "overflow": true, "supportsThinkingOff": true},
    \\  {"value": "claude-sonnet-5", "resolvedModel": "claude-sonnet-5", "displayName": "Sonnet 5", "description": "Most efficient for simpler tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": true},
    \\  {"value": "claude-opus-5", "resolvedModel": "claude-opus-5", "displayName": "Opus 5", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": true},
    \\  {"value": "claude-fable-5", "resolvedModel": "claude-fable-5", "displayName": "Fable 5", "description": "For your toughest challenges", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "claude-opus-4-8", "resolvedModel": "claude-opus-4-8", "displayName": "Opus 4.8", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": true},
    \\  {"value": "claude-opus-4-7", "resolvedModel": "claude-opus-4-7", "displayName": "Opus 4.7", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": true},
    \\  {"value": "claude-opus-4-6", "resolvedModel": "claude-opus-4-6", "displayName": "Opus 4.6", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": true},
    \\  {"value": "claude-mythos-5-2", "resolvedModel": "claude-mythos-5-2", "displayName": "Mythos 5.2", "description": "", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
    \\  {"value": "claude-mythos-5-1", "resolvedModel": "claude-mythos-5-1", "displayName": "Mythos 5.1", "description": "", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false}
    \\]
;

/// Claude Code's line that answers gasho-daemon's initialize request with `models` (a JSON array). For the tests.
pub fn reply(arena: Allocator, models: []const u8) ![]const u8 {
    const m = try json.parse(arena, models);
    const line = try json.from(arena, .{
        .type = "control_response",
        .response = .{
            .subtype = "success",
            .request_id = REQUEST_ID,
            .response = .{ .commands = json.Value{ .array = .empty }, .models = m, .pid = 1, .claude_code_version = "2.1.353" },
        },
    });
    return json.stringifyAlloc(arena, line);
}

/// The catalog of Claude Code 2.1.353's reply. For the tests.
pub fn catalog_2_1_353(arena: Allocator) ![]const protocol.CatalogModel {
    return (try catalogOf(arena, try reply(arena, MODELS_2_1_353))).?;
}

const ALL = [_]protocol.EffortLevel{ .low, .medium, .high, .xhigh, .max };

fn expectModel(expected: protocol.CatalogModel, got: protocol.CatalogModel) !void {
    try testing.expectEqualDeep(expected, got);
}

fn find(catalog: []const protocol.CatalogModel, value: []const u8) protocol.CatalogModel {
    for (catalog) |m| if (std.mem.eql(u8, m.value, value)) return m;
    unreachable;
}

test "the models of claude code s initialize reply are the accounts catalog in its order mythos among them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // What Claude Code wrote before the reply (another message) and after it changes nothing.
    const other = "{\"type\":\"system\",\"subtype\":\"commands_changed\"}";
    const stdout = try std.fmt.allocPrint(a, "{s}\n{s}\n{s}\n", .{ other, try reply(a, MODELS_2_1_353), other });
    const catalog = (try catalogOf(a, stdout)).?;
    const values = [_][]const u8{
        "default",          "opus",                      "fable",           "sonnet",            "haiku",
        "claude-fable-5-1", "claude-haiku-4-5-20251001", "claude-sonnet-5", "claude-opus-5",     "claude-fable-5",
        "claude-opus-4-8",  "claude-opus-4-7",           "claude-opus-4-6", "claude-mythos-5-2", "claude-mythos-5-1",
    };
    try testing.expectEqual(values.len, catalog.len);
    for (values, catalog) |v, m| try testing.expectEqualStrings(v, m.value);
    try expectModel(.{
        .display_name = "Mythos 5.2",
        .effort_levels = &ALL,
        .fast = true,
        .overflow = true,
        .resolved_model = "claude-mythos-5-2",
        .value = "claude-mythos-5-2",
    }, find(catalog, "claude-mythos-5-2"));
    try expectModel(.{
        .description = "Opus 5.5 · For complex work and everyday tasks",
        .display_name = "Default (recommended)",
        .effort_levels = &ALL,
        .fast = true,
        .resolved_model = "claude-opus-5-5",
        .value = "default",
    }, catalog[0]);
    // The five of the picker are not among the other models; the ten after them are.
    var overflow: usize = 0;
    for (catalog) |m| if (m.overflow == true) {
        overflow += 1;
    };
    try testing.expectEqual(@as(usize, 10), overflow);
    // Sonnet 5.5 has no fast mode; Haiku 4.5 takes no effort; Opus 4.6 has no xhigh.
    try testing.expectEqual(@as(?bool, null), find(catalog, "sonnet").fast);
    try testing.expect(find(catalog, "claude-haiku-4-5-20251001").effort_levels == null);
    try testing.expectEqualSlices(protocol.EffortLevel, &.{ .low, .medium, .high, .max }, find(catalog, "claude-opus-4-6").effort_levels.?);
}

test "a model of a family gasho does not know is told as claude code names it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var catalog = (try catalogOf(a, try reply(a,
        \\[
        \\  {"value": "opus", "displayName": "Opus 5.5"},
        \\  {"value": "claude-zephyr-9-1", "resolvedModel": "claude-zephyr-9-1", "displayName": "Zephyr 9.1", "description": "New", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "ultra", "max"], "supportsFastMode": false}
        \\]
    ))).?;
    try expectModel(.{
        .description = "New",
        .display_name = "Zephyr 9.1",
        // A level Gasho does not know is left out.
        .effort_levels = &.{ .low, .max },
        .overflow = true,
        .resolved_model = "claude-zephyr-9-1",
        .value = "claude-zephyr-9-1",
    }, catalog[1]);
    // A model that says it takes no effort has none, whatever levels it lists.
    catalog = (try catalogOf(a, try reply(a,
        \\[{"value": "claude-x-1", "displayName": "X 1", "supportsEffort": false, "supportedEffortLevels": ["low"]}]
    ))).?;
    try testing.expect(catalog[0].effort_levels == null);
}

test "a reply without models another answer or a failure is no catalog" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expect(try catalogOf(a, "") == null);
    try testing.expect(try catalogOf(a, "not json\n") == null);
    try testing.expect(try catalogOf(a, try reply(a, "[]")) == null);
    // Another request's answer.
    const other = try std.mem.replaceOwned(u8, a, try reply(a, MODELS_2_1_353), REQUEST_ID, "someone-else");
    try testing.expect(try catalogOf(a, other) == null);
    // A failure.
    const failed = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"" ++ REQUEST_ID ++ "\",\"error\":\"not logged in\"}}";
    try testing.expect(try catalogOf(a, failed) == null);
    // A model without a value or a name, with a value `--model` could not take, or twice, is left out.
    const catalog = (try catalogOf(a, try reply(a,
        \\[
        \\  {"displayName": "No value"},
        \\  {"value": "claude-a-1"},
        \\  {"value": "-x", "displayName": "An option"},
        \\  {"value": "a b", "displayName": "A blank"},
        \\  {"value": "claude-b-1", "displayName": "B 1"},
        \\  {"value": "claude-b-1", "displayName": "B 1 again"}
        \\]
    ))).?;
    try testing.expectEqual(@as(usize, 1), catalog.len);
    try testing.expectEqualStrings("B 1", catalog[0].display_name);
}

test "a model value is an alias or a model id that claude code s model flag takes" {
    for ([_][]const u8{ "default", "opus", "claude-mythos-5-2", "claude-opus-4-6[1m]", "claude-haiku-4-5-20251001" }) |ok| {
        try testing.expect(isValue(ok));
    }
    var long: [201]u8 = @splat('a');
    for ([_][]const u8{ "", "-x", "--model", "a b", "opus\n", "opus;rm", &long }) |no| try testing.expect(!isValue(no));
    try testing.expectEqualStrings("opus", alias("opus").?);
    try testing.expectEqualStrings("default", alias("default").?);
    try testing.expect(alias("claude-mythos-5-2") == null);
    try testing.expect(alias("Opus") == null);
}

test "the request is one line of initialize and claude code starts without hooks mcp servers or a transcript" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const line = request();
    try testing.expect(std.mem.endsWith(u8, line, "\n"));
    try testing.expectEqual(@as(usize, 1), std.mem.count(u8, line, "\n"));
    const v = try json.parse(a, std.mem.trimEnd(u8, line, "\n"));
    try testing.expectEqualStrings("control_request", v.get("type").?.string);
    try testing.expectEqualStrings(REQUEST_ID, v.get("request_id").?.string);
    try testing.expectEqualStrings("initialize", v.get("request").?.get("subtype").?.string);
    for ([_][]const u8{ "-p", "--no-session-persistence", "--strict-mcp-config" }) |flag| {
        var has = false;
        for (ARGS) |x| has = has or std.mem.eql(u8, x, flag);
        try testing.expect(has);
    }
    for (ARGS, 0..) |x, i| if (std.mem.eql(u8, x, "--settings")) {
        const s = try json.parse(a, ARGS[i + 1]);
        try testing.expect(s.eql(try json.parse(a, "{\"disableAllHooks\":true}")));
    };
}

// 4rtofl/Gasho.Daemon#507: as https://code.claude.com/docs/en/model-config and `/effort status` of Claude Code 2.1.358
// say them, with none saved.
test "the effort level of a model that none is asked for is known by its id" {
    const cases = [_]struct { []const u8, ?protocol.EffortLevel }{
        .{ "claude-opus-5-6", .medium },
        .{ "claude-opus-5-5[1m]", .medium },
        .{ "claude-sonnet-6", .medium },
        .{ "claude-fable-5-2", .medium },
        .{ "claude-haiku-5-5", .medium },
        .{ "claude-opus-5", .high },
        .{ "claude-opus-5-20260101", .high },
        .{ "claude-fable-5-1", .high },
        .{ "claude-sonnet-4-6", .high },
        .{ "claude-opus-4-7", .xhigh },
        // Without effort levels, or not told of.
        .{ "claude-haiku-4-5-20251001", null },
        .{ "claude-mythos-5-2", null },
        .{ "claude-fable-6", null },
        .{ "qwen3-coder", null },
    };
    for (cases) |c| try testing.expectEqual(c[1], defaultEffort(c[0]));
}
