// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Pure functions of the system work (orchestration/access.rs, orchestration/limits.rs, accounts/codex_acp.rs) that the
//! sessions over ACP need, which this branch does not have yet. They are copied as the branch of the system work has
//! them: once it is merged, the callers take its own (system/orchestration_access.zig, orchestration_limits.zig,
//! accounts/codex_acp.zig) and this file goes.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");
const orchestration = @import("../system/orchestration.zig");

const Value = json.Value;
const Access = orchestration.Access;
const Subtask = orchestration.Subtask;

/// Of a session over ACP, by its mode (configOptions' category "mode").
pub fn ofAcp(mode: ?[]const u8) Access {
    const m = mode orelse return .read;
    if (is(m, &.{"default"})) return .ask;
    if (is(m, &.{ "accept-edits", "agent" })) return .edit;
    if (is(m, &.{ "auto", "agent-full-access" })) return .auto;
    return .read;
}

fn is(s: []const u8, any: []const []const u8) bool {
    for (any) |a| if (std.mem.eql(u8, s, a)) return true;
    return false;
}

/// Whether a session over ACP in `mode` asks about each change and each command: a subtask may be left in it.
pub fn asksAboutEach(mode: []const u8) bool {
    return is(mode, &.{ "default", "plan", "read-only" });
}

/// The mode its session over ACP is put in (Antigravity, Qwen Code, Codex over codex-acp).
pub fn acpMode(s: Subtask, agent: p.AgentKind) []const u8 {
    const access: Access = if (s.isolation == .read) .ask else s.access;
    if (agent == .codex) return if (access == .edit or access == .auto) "agent" else "read-only";
    return switch (access) {
        .edit => if (agent == .qwen) "auto-edit" else "accept-edits",
        .auto => "auto",
        else => "default",
    };
}

/// What an agent said of the limit that a turn stopped at (the window, which only Claude Code says, is left out).
pub const Hit = struct {
    resets_at: ?i64 = null,
};

/// The error codex-acp answers a prompt with at a usage limit.
pub const CODEX_ACP_SPENT: i64 = -32003;

pub fn qwenHit(message: []const u8, data: ?Value) ?Hit {
    if (data) |d| if (d.get("subscriptionQuota")) |quota| {
        const at = Value.asInt(quota.get("resetAt"));
        return .{ .resets_at = if (at) |s| s *| 1000 else null };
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
        total +|= n *| unit;
        any = true;
    }
    return if (any) total else null;
}

/// What codex-acp's auth/status (or auth/status_update) says of the login of its account: its plan, and whether a login
/// is required. null when it cannot tell yet ("unknown"). The plan is in `a`.
pub const AuthState = struct { plan: ?[]const u8 = null, login_required: bool = false };

pub fn codexAcpStateOf(a: Allocator, status: Value) Allocator.Error!?AuthState {
    const state_ = Value.asString(status.get("state")) orelse return null;
    if (std.mem.eql(u8, state_, "authenticated")) {
        var account: ?Value = null;
        if (status.get("accounts")) |list| if (list == .array) {
            for (list.array.items) |x| if (Value.asBool(x.get("active")) == true) {
                account = x;
                break;
            };
            if (account == null and list.array.items.len > 0) account = list.array.items[0];
        };
        var plan: ?[]const u8 = null;
        if (account) |x| {
            if (Value.asString(x.get("label"))) |label| if (std.mem.startsWith(u8, label, "ChatGPT ")) {
                plan = try std.ascii.allocLowerString(a, label["ChatGPT ".len..]);
            };
        }
        return .{ .plan = planOf(plan) };
    }
    if (std.mem.eql(u8, state_, "not_required")) return .{};
    if (std.mem.eql(u8, state_, "unauthenticated")) return .{ .login_required = true };
    return null;
}

/// accounts.rs's plan_of: a plan's name as the Gasho server takes it.
fn planOf(plan: ?[]const u8) ?[]const u8 {
    const t = plan orelse return null;
    if (t.len == 0 or t.len > 32 or !std.ascii.isLower(t[0])) return null;
    for (t) |b| if (!(std.ascii.isLower(b) or std.ascii.isDigit(b) or b == '_' or b == '-')) return null;
    return t;
}

test "a_limit_of_agy_is_read_from_the_last_line_with_when_it_resets" {
    const hit = antigravityHit("done\n⚠ Individual quota reached. Resets in 4h20m47s.\n", 1000).?;
    try std.testing.expectEqual(1000 + 4 * 3_600_000 + 20 * 60_000 + 47_000, hit.resets_at.?);
    try std.testing.expectEqual(null, antigravityHit("Resource has been exhausted (e.g. check quota)", 0));
}
