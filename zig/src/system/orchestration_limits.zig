// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The usage limits of the agents' plans, as the orchestration goes by them (orchestration/limits.rs;
//! 4rtofl/Gasho.Epic#1737): which models each window of a plan is the limit of, whether a turn stopped at one, and how
//! it is told. A turn is taken to have stopped at a limit only by what its agent says of nothing else: too many requests
//! at a time and an overloaded model end by themselves, and are failures like any other.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const access = @import("orchestration_access.zig");
const schedule = @import("automations_schedule.zig");

const AgentKind = p.AgentKind;

pub const FIVE_HOURS: i64 = 5 * 60;
pub const WEEK: i64 = 7 * 24 * 60;
/// A window that a turn stopped at was used up to this share at least when it was read: it may have been read a little
/// before, and is told rounded.
const SPENT: f64 = 95.0;

/// The models that a window is the limit of.
pub const Models = union(enum) {
    all,
    /// Those with this word in their name ("Opus").
    family: []const u8,
    /// Those called one of these.
    named: []const []const u8,

    /// Whether the model `id`, shown as `name`, is one of them.
    pub fn have(m: Models, id: []const u8, name: []const u8) bool {
        return switch (m) {
            .all => true,
            .family => |word| std.ascii.findIgnoreCase(id, word) != null or std.ascii.findIgnoreCase(name, word) != null,
            .named => |names| for (names) |n| {
                if (std.ascii.eqlIgnoreCase(n, id) or std.ascii.eqlIgnoreCase(n, name)) break true;
            } else false,
        };
    }

    pub fn eql(a: Models, b: Models) bool {
        return switch (a) {
            .all => b == .all,
            .family => |f| b == .family and std.mem.eql(u8, f, b.family),
            .named => |n| b == .named and n.len == b.named.len and for (n, b.named) |x, y| {
                if (!std.mem.eql(u8, x, y)) break false;
            } else true,
        };
    }
};

/// One of the usage limits of a plan, as far as its agent told it.
pub const Window = struct {
    models: Models,
    minutes: ?i64 = null,
    /// The model or the group of models it is the limit of, as the agent names it.
    name: ?[]const u8 = null,
    /// The share used.
    percent: ?f64 = null,
    /// When it can be used again (ms).
    resets_at: ?i64 = null,

    fn read(models: Models, name: ?[]const u8, minutes: i64, w: p.PlanUsageWindow) Window {
        return .{ .models = models, .minutes = minutes, .name = name, .percent = w.percent, .resets_at = w.resets_at };
    }

    /// Whether nothing of it is left, as it was read.
    pub fn usedUp(w: Window) bool {
        const x = w.percent orelse return false;
        return x >= 100.0;
    }

    pub fn told(w: Window, agent: AgentKind, account: []const u8, kind: p.OrchestrationLimitKind) p.OrchestrationLimit {
        return .{
            .agent = agent,
            .account = account,
            .window = .{ .minutes = w.minutes, .name = w.name },
            .kind = kind,
            .percent = w.percent,
            .resets_at = w.resets_at,
        };
    }

    /// A copy whose texts live in `a`.
    pub fn dupe(w: Window, a: Allocator) Allocator.Error!Window {
        var out = w;
        if (w.name) |n| out.name = try a.dupe(u8, n);
        out.models = switch (w.models) {
            .all => .all,
            .family => |f| .{ .family = try a.dupe(u8, f) },
            .named => |n| named: {
                const names = try a.alloc([]const u8, n.len);
                for (n, names) |x, *to| to.* = try a.dupe(u8, x);
                break :named .{ .named = names };
            },
        };
        return out;
    }
};

pub fn windowsOfClaude(arena: Allocator, u: p.PlanUsage) Allocator.Error![]Window {
    var out: std.ArrayList(Window) = .empty;
    if (u.five_hour) |w| try out.append(arena, .read(.all, null, FIVE_HOURS, w));
    if (u.seven_day) |w| try out.append(arena, .read(.all, null, WEEK, w));
    if (u.seven_day_sonnet) |w| try out.append(arena, .read(.{ .family = "Sonnet" }, "Sonnet", WEEK, w));
    // Claude Code does not tell how long the limit of one model is.
    for (u.models) |m| try out.append(arena, .{
        .models = .{ .family = m.name },
        .name = m.name,
        .percent = m.percent,
        .resets_at = m.resets_at,
    });
    return out.items;
}

pub fn windowsOfCodex(arena: Allocator, l: p.CodexLimits) Allocator.Error![]Window {
    var out: std.ArrayList(Window) = .empty;
    for ([_]?p.CodexLimitWindow{ l.primary, l.secondary }) |set| {
        const w = set orelse continue;
        try out.append(arena, .{ .models = .all, .minutes = w.minutes, .percent = w.percent, .resets_at = w.resets_at });
    }
    return out.items;
}

pub fn windowsOfAntigravity(arena: Allocator, u: p.AntigravityUsage) Allocator.Error![]Window {
    var out: std.ArrayList(Window) = .empty;
    for (u.groups) |g| {
        const models: Models = .{ .named = g.models };
        if (g.five_hour) |w| try out.append(arena, .read(models, g.name, FIVE_HOURS, w));
        if (g.weekly) |w| try out.append(arena, .read(models, g.name, WEEK, w));
    }
    return out.items;
}

/// The window among `windows` that the model `id`, shown as `name`, is to be spared for: used up to `from` percent or
/// beyond, and not reset since it was read. Of several, one used up goes first, then the one that is reset last.
pub fn near(windows: []const Window, id: []const u8, name: []const u8, from: f64, now: i64) ?Window {
    var best: ?Window = null;
    for (windows) |w| {
        if (!w.models.have(id, name)) continue;
        const percent = w.percent orelse continue;
        if (percent < from) continue;
        if (w.resets_at) |t| if (t <= now) continue;
        // The last of equals, as max_by_key takes it.
        if (best) |b| if (before(w, b)) continue;
        best = w;
    }
    return best;
}

/// Whether (used up, reset at) of `a` is less than that of `b`.
fn before(a: Window, b: Window) bool {
    if (a.usedUp() != b.usedUp()) return !a.usedUp();
    return earlier(a.resets_at, b.resets_at);
}

/// As Option's order: none before any.
fn earlier(a: ?i64, b: ?i64) bool {
    const y = b orelse return false;
    const x = a orelse return true;
    return x < y;
}

/// What an agent said of the limit that a turn stopped at.
pub const Hit = struct {
    /// None when it does not say which.
    window: ?Window = null,
    resets_at: ?i64 = null,

    /// The window that the model `id` of `agent`, shown as `name`, stopped at, by what the plan's limits were read as
    /// just after.
    pub fn windowIn(h: Hit, arena: Allocator, read: []const Window, agent: AgentKind, id: []const u8, name: []const u8) Allocator.Error!Window {
        var window: Window = if (h.window) |w| known: {
            var out = w;
            out.percent = for (read) |r| {
                if (r.models.eql(w.models) and r.minutes == w.minutes) break r.percent;
            } else null;
            break :known out;
        } else unsaid: {
            var spent: ?Window = null;
            for (read) |w| {
                if (!w.models.have(id, name)) continue;
                const percent = w.percent orelse continue;
                if (percent < SPENT) continue;
                if (spent) |s| if (earlier(w.resets_at, s.resets_at)) continue;
                spent = w;
            }
            break :unsaid spent orelse .{
                // Each of Codex's limits is of all of its models.
                .models = if (agent == .codex) .all else .{ .named = try arena.dupe([]const u8, &.{ id, name }) },
            };
        };
        window.resets_at = h.resets_at orelse window.resets_at;
        return window;
    }
};

fn isSet(v: json.Value, key: []const u8) bool {
    const x = v.get(key) orelse return false;
    return x == .bool and x.bool;
}

/// The error that the last turn of a session of Claude Code ended with, as its transcript (`tail`, the end of it) has
/// it; none when it did not end with one, or that is not written yet.
pub fn claudeError(arena: Allocator, tail: []const u8) Allocator.Error!?json.Value {
    var rest = tail;
    while (rest.len > 0) {
        var line = rest;
        if (std.mem.endsWith(u8, line, "\n")) line = line[0 .. line.len - 1];
        const at = std.mem.findScalarLast(u8, line, '\n');
        if (at) |i| line = line[i + 1 ..];
        rest = if (at) |i| rest[0 .. i + 1] else "";
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const kind = util.strOf(v.get("type")) orelse continue;
        if (!std.mem.eql(u8, kind, "user") and !std.mem.eql(u8, kind, "assistant")) continue;
        if (isSet(v, "isSidechain") or isSet(v, "isMeta")) continue;
        return if (isSet(v, "isApiErrorMessage")) v else null;
    }
    return null;
}

fn asI64(v: ?json.Value) ?i64 {
    const x = v orelse return null;
    return switch (x) {
        .int => |i| i,
        .uint => |u| std.math.cast(i64, u),
        else => null,
    };
}

fn isText(v: ?json.Value, text: []const u8) bool {
    const s = util.strOf(v) orelse return false;
    return std.mem.eql(u8, s, text);
}

/// The text of the first block of `error`'s message.
pub fn errorText(err: json.Value) ?[]const u8 {
    const message = err.get("message") orelse return null;
    const content = message.get("content") orelse return null;
    if (content != .array or content.array.items.len == 0) return null;
    return util.strOf(content.array.items[0].get("text"));
}

/// The usage limit that `error` (claudeError) is about. Claude Code has the same `error` ("rate_limit") for too many
/// requests at a time, which it says is no limit of the plan ("not your usage limit").
pub fn claudeHit(err: json.Value) ?Hit {
    const of_plan = isText(err.get("apiError"), "usage_limit_reached") or (isText(err.get("error"), "rate_limit") and
        if (errorText(err)) |t| std.mem.startsWith(u8, t, "You've hit your ") and std.mem.find(u8, t, " limit") != null else false);
    if (!of_plan) return null;
    const info = if (err.get("apiErrorParams")) |x| x.get("rate_limit_info") else null;
    const resets_at: ?i64 = if (info) |i| (if (asI64(i.get("resetsAt"))) |s| s *| 1000 else null) else null;
    const kind = if (info) |i| util.strOf(i.get("rateLimitType")) else null;
    var window: ?Window = null;
    if (kind) |k| {
        const known = [_]struct { []const u8, ?[]const u8, i64 }{
            .{ "five_hour", null, FIVE_HOURS },
            .{ "seven_day", null, WEEK },
            .{ "seven_day_opus", "Opus", WEEK },
            .{ "seven_day_sonnet", "Sonnet", WEEK },
        };
        for (known) |x| {
            if (!std.mem.eql(u8, k, x[0])) continue;
            window = .{
                .models = if (x[1]) |f| .{ .family = f } else .all,
                .minutes = x[2],
                .name = x[1],
                .resets_at = resets_at,
            };
        }
    }
    return .{ .window = window, .resets_at = resets_at };
}

/// Whether Codex ended `turn` (turn/completed's) at a limit of the plan, or at what the person or their organization
/// lets it spend. "rateLimitExceeded" and "serverOverloaded" are others, which pass.
pub fn codexSpent(turn: json.Value) bool {
    const err = turn.get("error") orelse return false;
    const info = util.strOf(err.get("codexErrorInfo")) orelse return false;
    const spent = [_][]const u8{
        "usageLimitExceeded",
        "apiKeySpendLimitExceeded",
        "projectSpendLimitExceeded",
        "organizationSpendLimitExceeded",
    };
    for (spent) |x| if (std.mem.eql(u8, info, x)) return true;
    return false;
}

/// codex-acp's code for the same, as the error of session/prompt.
pub const CODEX_ACP_SPENT: i64 = -32003;

/// The usage limit that Qwen Code (0.30.0) stopped at, by its error of session/prompt: it adds `subscriptionQuota` to
/// `data` for the quota of its own plan, and begins with "Quota exhausted: " when the server of its model says that a
/// quota is used up until a time. Neither its code tells it (-32603 is that of any failure, 429 also that of too many
/// requests at a time) nor another error of that server.
pub fn qwenHit(message: []const u8, data: ?json.Value) ?Hit {
    if (data) |d| if (d.get("subscriptionQuota")) |quota| {
        return .{ .resets_at = if (asI64(quota.get("resetAt"))) |s| s *| 1000 else null };
    };
    const details = if (data) |d| util.strOf(d.get("details")) else null;
    const says = "Quota exhausted: ";
    const said = std.mem.startsWith(u8, message, says) or (if (details) |t| std.mem.startsWith(u8, t, says) else false);
    return if (said) .{} else null;
}

/// The usage limit that agy says a turn stopped at: it ends the turn without an error, with a line of its own at the end
/// of what it said (`said`, at `at`): "⚠ Individual quota reached. … Resets in 4h20m47s." It says "Resource has been
/// exhausted (e.g. check quota)" also while there is quota left.
pub fn antigravityHit(said: []const u8, at: i64) ?Hit {
    var lines = std.mem.splitBackwardsScalar(u8, said, '\n');
    const last = while (lines.next()) |l| {
        const t = std.mem.trim(u8, l, " \t\r\n\x0b\x0c");
        if (t.len > 0) break t;
    } else return null;
    if (!(std.mem.startsWith(u8, last, "⚠") and std.mem.find(u8, last, "quota reached") != null)) return null;
    const marker = "Resets in ";
    const left = if (std.mem.find(u8, last, marker)) |i| durationMs(last[i + marker.len ..]) else null;
    return .{ .resets_at = if (left) |ms| at +| ms else null };
}

/// "4h20m47s." as milliseconds.
pub fn durationMs(text: []const u8) ?i64 {
    var total: i64 = 0;
    var number: ?i64 = null;
    var any = false;
    for (text) |c| {
        if (std.ascii.isDigit(c)) {
            const tens = std.math.mul(i64, number orelse 0, 10) catch return null;
            number = std.math.add(i64, tens, c - '0') catch return null;
            continue;
        }
        const unit: i64 = switch (c) {
            'd' => 86_400_000,
            'h' => 3_600_000,
            'm' => 60_000,
            's' => 1000,
            else => break,
        };
        const n = number orelse return null;
        number = null;
        total +|= std.math.mul(i64, n, unit) catch return null;
        any = true;
    }
    return if (any) total else null;
}

/// A model, as the reasons name it.
pub fn called(arena: Allocator, m: p.OrchestrationModel) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{s} の {s}", .{ access.nameOf(m.agent), m.model });
}

/// `limit` in words, for the session that gives the subtasks and for the person.
pub fn reasonOf(arena: Allocator, limit: p.OrchestrationLimit) Allocator.Error![]const u8 {
    var window: std.ArrayList(u8) = .empty;
    try window.appendSlice(arena, access.nameOf(limit.agent));
    if (limit.window.name) |n| try window.print(arena, " の {s}", .{n});
    if (limit.window.minutes) |m| {
        if (m == WEEK) {
            try window.appendSlice(arena, " の週の利用枠");
        } else if (@rem(m, 60) == 0) {
            try window.print(arena, " の {d} 時間の利用枠", .{@divTrunc(m, 60)});
        } else {
            try window.print(arena, " の {d} 分の利用枠", .{m});
        }
    } else try window.appendSlice(arena, " の利用枠");
    const how = if (limit.kind == .near)
        (if (limit.percent) |x|
            try std.fmt.allocPrint(arena, "{s}を {d}% まで使っています", .{ window.items, @floor(x) })
        else
            try std.fmt.allocPrint(arena, "{s}が残りわずかです", .{window.items}))
    else
        try std.fmt.allocPrint(arena, "{s}の上限に達しています", .{window.items});
    const resets = if (limit.resets_at) |t| try localTime(arena, t) else null;
    if (resets) |t| return std.fmt.allocPrint(arena, "{s}（リセット：{s}）", .{ how, t });
    return std.fmt.allocPrint(arena, "{s}（リセットの時刻は分かりません）", .{how});
}

/// "12/25 21:42", on the clock of the machine.
pub fn localTime(arena: Allocator, ms: i64) Allocator.Error!?[]const u8 {
    var secs: i64 = @divFloor(ms, 1000);
    var tm = std.mem.zeroes(schedule.Tm);
    if (schedule.localtime_r(&secs, &tm) == null) return null;
    return try std.fmt.allocPrint(arena, "{d}/{d} {d}:{d:0>2}", .{
        tm.mon + 1,
        tm.mday,
        tm.hour,
        @as(u32, @intCast(tm.min)),
    });
}
