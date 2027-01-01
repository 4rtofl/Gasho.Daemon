// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! orchestration_delegate (daemon/orchestration/delegate.rs): each subtask is given to a session of its own, in the
//! folder of the session that gives it or in a new worktree of its repository, on the model asked for or the first of its
//! role's that can be used. A call can name another folder only where its session goes without asking the person
//! (Giver.leavesItsFolder), and nothing of it can take a subtask further than its session may go
//! (orchestration_access.zig).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const Daemon = @import("../core/daemon.zig").Daemon;
const agents_daemon = @import("../agents/daemon.zig");
const settings = @import("../core/settings.zig");
const p = @import("../proto/protocol.zig");
const dialogs = @import("../session/dialogs.zig");
const input = @import("../session/input.zig");
const launch = @import("../session/launch.zig");
const managed = @import("../session/managed.zig");
const reading = @import("../session/reading.zig");
const messages = @import("../plugins/messages.zig");
const screen = @import("../visual/screen.zig");
const git = @import("../repo/git.zig");
const worktrees = @import("../repo/worktrees.zig");
const accounts = @import("accounts.zig");
const accounts_area = @import("accounts_area.zig");
const own = @import("orchestration.zig");
const access = @import("orchestration_access.zig");
const profiles = @import("orchestration_profiles.zig");
const limits = @import("orchestration_limits.zig");
const tools = @import("orchestration_tools.zig");
const state = @import("orchestration_state.zig");
const known = @import("orchestration_known.zig");
const call = @import("orchestration_call.zig");
const collect = @import("orchestration_collect.zig");
const reroute = @import("orchestration_reroute.zig");
const handoff = @import("orchestration_handoff.zig");

const AgentKind = p.AgentKind;
const Access = own.Access;
const Isolation = own.Isolation;
const Subtask = own.Subtask;
const Offer = call.Offer;

/// What is left of an input's length for a subtask's instructions, after what Gasho says before them.
pub const MAX_PROMPT: usize = input.MAX_INPUT - 1000;
/// The effort levels the agents have, lowest first: a subtask's is set as the nearest its model has.
const LEVELS = [_][]const u8{ "none", "minimal", "low", "medium", "high", "xhigh", "max" };
/// How often, and how many times, the screen of a Claude Code is read for its permission mode, which a frame being
/// drawn may not show.
const MODE_STEP_MS: i64 = 200;
const MODE_TRIES: usize = 10;
/// What a subtask is told first in the worktree of the session that had it before.
pub const GOING_ON = "この作業は、別のモデルが途中まで進め、利用枠の上限で止まりました。そこまでの変更は、コミットか、コミットしていない変更として、この worktree に残っています。消さずに、git log・git status・git diff で確かめてから、続きを進めてください。";
/// What the session that gives a subtask is told when its uncommitted changes are not in the worktree of it.
const NOT_INCLUDED = "コミットしていない変更（notIncluded）は、このサブタスクの worktree に入っていません。この作業に要る変更なら、includeUncommitted を true にして任せ直すか、先にコミットしてください。";
/// The same of what was not included with the uncommitted changes that it asked for.
const NOT_CARRIED = "次の変更（notIncluded）は、このサブタスクの worktree に持ち込めませんでした。サブモジュールや、フォルダーの中にある別のリポジトリの変更は入りません。";

/// A subtask without a session.
pub const Unstarted = struct {
    name: []const u8,
    /// Why it did not start; none while it is starting.
    @"error": ?[]const u8 = null,
};

const Starting = struct {
    number: u64,
    /// The session that gave it.
    by: []const u8,
    name: []const u8,
    @"error": ?[]const u8 = null,

    fn free(s: Starting, gpa: Allocator) void {
        gpa.free(s.by);
        gpa.free(s.name);
        if (s.@"error") |e| gpa.free(e);
    }
};

/// The subtasks being started: those that take longer than orchestration_delegate waits are told of by
/// orchestration_collect.
pub const Subtasks = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    unstarted: std.ArrayList(Starting) = .empty,
    /// git makes one worktree at a time: two at once can want the same lock.
    worktrees: Io.Mutex = .init,

    pub fn deinit(s: *Subtasks) void {
        for (s.unstarted.items) |u| u.free(s.gpa);
        s.unstarted.deinit(s.gpa);
    }

    fn lock(s: *Subtasks) void {
        s.mutex.lockUncancelable(s.io);
    }

    fn unlock(s: *Subtasks) void {
        s.mutex.unlock(s.io);
    }

    pub fn begin(s: *Subtasks, by: []const u8, name: []const u8) Allocator.Error!u64 {
        s.lock();
        defer s.unlock();
        var number: u64 = 0;
        for (s.unstarted.items) |u| number = @max(number, u.number + 1);
        const own_by = try s.gpa.dupe(u8, by);
        errdefer s.gpa.free(own_by);
        const own_name = try s.gpa.dupe(u8, name);
        errdefer s.gpa.free(own_name);
        try s.unstarted.append(s.gpa, .{ .number = number, .by = own_by, .name = own_name });
        return number;
    }

    /// Gives the session that it is of now (in `a`), which may not be the one that gave it any more (handOn).
    pub fn end(s: *Subtasks, a: Allocator, number: u64, err: ?[]const u8) Allocator.Error!?[]const u8 {
        s.lock();
        defer s.unlock();
        const at = for (s.unstarted.items, 0..) |u, i| {
            if (u.number == number) break i;
        } else return null;
        const by = try a.dupe(u8, s.unstarted.items[at].by);
        if (err) |e| {
            const text = try s.gpa.dupe(u8, e);
            if (s.unstarted.items[at].@"error") |old| s.gpa.free(old);
            s.unstarted.items[at].@"error" = text;
        } else s.unstarted.orderedRemove(at).free(s.gpa);
        return by;
    }

    /// Those that `from` gave are `to`'s from now on.
    pub fn handOn(s: *Subtasks, from: []const u8, to: []const u8) Allocator.Error!void {
        s.lock();
        defer s.unlock();
        for (s.unstarted.items) |*u| {
            if (!std.mem.eql(u8, u.by, from)) continue;
            const text = try s.gpa.dupe(u8, to);
            s.gpa.free(u.by);
            u.by = text;
        }
    }

    fn any(s: *Subtasks, by: []const u8, with_error: bool) bool {
        s.lock();
        defer s.unlock();
        for (s.unstarted.items) |u| {
            if (std.mem.eql(u8, u.by, by) and (u.@"error" != null) == with_error) return true;
        }
        return false;
    }

    /// Whether one that `by` gave is still starting.
    pub fn starting(s: *Subtasks, by: []const u8) bool {
        return s.any(by, false);
    }

    /// Whether one that `by` gave did not start, which is yet to be told (take).
    pub fn failed(s: *Subtasks, by: []const u8) bool {
        return s.any(by, true);
    }

    /// Appends those that `by` gave without a session to `out` (in `a`): the name of each, with why it did not start,
    /// which is told once.
    pub fn take(s: *Subtasks, a: Allocator, by: []const u8, out: *std.ArrayList(Unstarted)) Allocator.Error!void {
        s.lock();
        defer s.unlock();
        var i: usize = 0;
        while (i < s.unstarted.items.len) {
            const u = s.unstarted.items[i];
            if (!std.mem.eql(u8, u.by, by)) {
                i += 1;
                continue;
            }
            try out.append(a, .{ .name = try a.dupe(u8, u.name), .@"error" = if (u.@"error") |e| try a.dupe(u8, e) else null });
            if (u.@"error" == null) i += 1 else s.unstarted.orderedRemove(i).free(s.gpa);
        }
    }
};

/// The session that gives subtasks.
pub const Giver = struct {
    at: p.SessionParent,
    agent: AgentKind,
    access: Access,
    /// It is kept itself to what a session of another agent could do (Subtask.foreign).
    foreign: bool = false,
    /// The subtask works in another folder than it (Task.folder).
    elsewhere: bool = false,

    /// What a subtask of it is kept to on `agent`, in a worktree made at `base` if it has one of its own.
    pub fn keeps(g: Giver, isolation: Isolation, agent: AgentKind, base: ?[]const u8) Subtask {
        return .{
            .access = g.access,
            .isolation = isolation,
            .foreign = g.foreign or g.agent != agent or g.elsewhere,
            .elsewhere = g.elsewhere,
            .base = base,
        };
    }

    /// Whether it works on what is outside of its folder without asking the person, and so may have a subtask do so.
    /// Antigravity asks in its auto mode too, and `--restricted` holds the file tools of a foreign one to its folder.
    pub fn leavesItsFolder(g: Giver) bool {
        return g.access == .auto and g.agent != .antigravity and !g.foreign;
    }

    pub fn dupe(g: Giver, a: Allocator) Allocator.Error!Giver {
        var out = g;
        out.at = .{ .session_id = try a.dupe(u8, g.at.session_id), .cwd = try a.dupe(u8, g.at.cwd) };
        return out;
    }
};

/// Why a session that does not leave its folder gives no subtask in `folder`.
fn heldToItsFolder(a: Allocator, folder: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(a, "このセッションの設定では、フォルダーの外を利用者の確認なしには触れないため、別のフォルダーの作業は任せられません（{s}）。変更が要るなら、そのリポジトリでオーケストレーションを On にしたセッションを起動するよう、利用者に頼んでください。調べものやレビューなら、folder を渡さず、指示文にパスを書いて試せます（このセッションと任せた先の設定によっては、読めないことがあります）。", .{folder});
}

/// The real path of `folder`, which a task of `giver` names; none when it is the giver's own.
pub fn otherFolder(a: Allocator, io: Io, giver: Giver, folder: []const u8, why: *Why) !?[]const u8 {
    if (!std.fs.path.isAbsolute(folder)) return why.fail(a, "folder は、絶対パスで渡してください：{s}", .{folder});
    const real: ?[]const u8 = fs.canonicalize(a, io, folder) catch null;
    if (real) |r| {
        if (fs.canonicalize(a, io, giver.at.cwd)) |mine| {
            if (std.mem.eql(u8, r, mine)) return null;
        } else |_| {}
    }
    if (!giver.leavesItsFolder()) return why.fail(a, "{s}", .{try heldToItsFolder(a, folder)});
    const r = real orelse return why.fail(a, "このフォルダーがありません：{s}", .{folder});
    const is_dir = if (Io.Dir.cwd().statFile(io, r, .{})) |st| st.kind == .directory else |_| false;
    if (!is_dir) return why.fail(a, "このフォルダーがありません：{s}", .{folder});
    return r;
}

/// The model a subtask runs on, and the effort level it starts at (none: the model's own).
pub const Pick = struct {
    offer: Offer,
    effort: ?[]const u8 = null,
    /// The level the person fixed for the role or its candidate, which `effort` is the nearest to.
    fixed: ?p.OrchestrationEffort = null,
    /// The candidates of its role passed over for their usage limits, the best first.
    rerouted: []const p.OrchestrationRerouted = &.{},
    /// The usage limit that the model is near, which the task asked for itself.
    limit: ?p.OrchestrationLimit = null,
};

fn indexOf(list: []const []const u8, x: []const u8) ?usize {
    for (list, 0..) |item, i| if (std.mem.eql(u8, item, x)) return i;
    return null;
}

/// The level of LEVELS that `choices` has nearest to `effort` (antigravity.rs's level_for): the same, or the highest it
/// has below it ("max" asks for its highest), else the lowest. Turning thinking off is never the nearest.
fn levelFor(effort: []const u8, choices: []const []const u8) ?[]const u8 {
    if (std.mem.eql(u8, effort, "none")) return if (indexOf(choices, "none") != null) "none" else null;
    const wanted = if (std.mem.eql(u8, effort, "max")) LEVELS.len - 1 else indexOf(&LEVELS, effort) orelse return null;
    var i = wanted + 1;
    while (i > 1) {
        i -= 1;
        if (indexOf(choices, LEVELS[i]) != null) return LEVELS[i];
    }
    for (LEVELS[1..]) |l| if (indexOf(choices, l) != null) return l;
    return null;
}

/// The level of `levels` nearest to `effort`. "none" is what turns thinking off, and else the lowest: levelFor gives it
/// for no other.
pub fn nearest(effort: []const u8, levels: []const []const u8) ?[]const u8 {
    return levelFor(effort, levels) orelse levelFor("minimal", levels);
}

/// Why no candidate of `role` can be used: the usage limits they are all under, and which is reset first.
fn noneLeft(a: Allocator, role: []const u8, limited: []const p.OrchestrationRerouted) Allocator.Error![]const u8 {
    if (limited.len == 0) {
        return std.fmt.allocPrint(a, "役割「{s}」の候補に、いま使えるモデルがありません。orchestration_roster で選んで、agent と model を渡してください。", .{role});
    }
    var first: ?p.OrchestrationRerouted = null;
    for (limited) |r| {
        const at = r.limit.resets_at orelse continue;
        if (first) |f| if (f.limit.resets_at.? <= at) continue;
        first = r;
    }
    const first_text: []const u8 = text: {
        const f = first orelse break :text "分かりません";
        const time = try limits.localTime(a, f.limit.resets_at.?) orelse break :text "分かりません";
        break :text try std.fmt.allocPrint(a, "{s}（{s}）", .{ try limits.called(a, f.from), time });
    };
    const reasons = try a.alloc([]const u8, limited.len);
    for (limited, reasons) |r, *to| to.* = try std.fmt.allocPrint(a, "{s}：{s}", .{ try limits.called(a, r.from), try limits.reasonOf(a, r.limit) });
    return std.fmt.allocPrint(a, "役割「{s}」の候補は、利用枠のため、いまどれも使えません。いちばん早くリセットされるのは {s} です。{s}", .{ role, first_text, try std.mem.join(a, "。", reasons) });
}

fn has(list: []const p.OrchestrationModel, x: p.OrchestrationModel) bool {
    for (list) |m| if (call.sameModel(m, x)) return true;
    return false;
}

/// The model for `task` among those `offered`: the one it names, else the first candidate of its role (of its agent's,
/// when it names one) that is not one of those `tried` nor under a usage limit (`limit_on`). Its effort level is the one
/// fixed for its role in `guide`, else the one it asks for, else the one recommended for its role, else the model's own
/// as far as it has to be asked for (Offer.default_effort).
pub fn pick(a: Allocator, task: tools.Task, guide: *const profiles.Guide, offered: []const Offer, tried: []const p.OrchestrationModel, limit_on: call.LimitOn, why: *Why) error{ Failed, OutOfMemory }!Pick {
    const role: ?*const profiles.Role = if (task.role) |name|
        guide.role(name) orelse return why.fail(a, "この役割はありません：{s}（orchestration_roster の role から選んでください）", .{name})
    else
        null;
    var rerouted: []const p.OrchestrationRerouted = &.{};
    const offer: Offer = if (task.account) |account| found: {
        for (offered) |o| {
            if (task.agent) |x| if (x != o.agent) continue;
            if (o.account) |mine| if (std.mem.eql(u8, mine, account)) break :found o;
        }
        return why.fail(a, "この account のモデルは、いま使えません：{s}", .{account});
    } else if (task.model) |model| found: {
        const agent = task.agent orelse return why.fail(a, "model は、agent と一緒に渡してください。", .{});
        for (offered) |o| {
            if (o.agent == agent and std.mem.eql(u8, o.model, model) and o.account == null) break :found o;
        }
        return why.fail(a, "このモデルは、いま使えるモデルにありません：{s}（orchestration_roster で確かめてください）", .{model});
    } else if (role) |r| found: {
        var limited: std.ArrayList(p.OrchestrationRerouted) = .empty;
        var free: ?Offer = null;
        for (try call.candidates(a, r, offered, limit_on)) |c| {
            const from = c.offer.modelOf();
            if (task.agent) |x| if (x != c.offer.agent) continue;
            if (c.limit) |limit| {
                try limited.append(a, .{ .from = from, .limit = limit });
            } else if (!has(tried, from)) {
                free = c.offer;
                break;
            }
        }
        const chosen = free orelse return why.fail(a, "{s}", .{try noneLeft(a, r.name, limited.items)});
        var kept: std.ArrayList(p.OrchestrationRerouted) = .empty;
        for (limited.items) |x| if (!has(tried, x.from)) try kept.append(a, x);
        rerouted = kept.items;
        break :found chosen;
    } else return why.fail(a, "role か、agent と model を渡してください。", .{});
    if (task.effort) |e| if (indexOf(&tools.EFFORTS, e) == null) {
        return why.fail(a, "この effort はありません：{s}（{s} のどれか）", .{ e, try std.mem.join(a, "・", &tools.EFFORTS) });
    };
    const limit: ?p.OrchestrationLimit = if (task.byRole() != null) null else try limit_on.of(a, offer);
    if (limit) |l| if (l.kind == .reached) {
        return why.fail(a, "{s}。モデルを指定した委譲なので、ほかのモデルには替えていません。リセットのあとに任せ直すか、ほかのモデルか役割を選んでください。", .{try limits.reasonOf(a, l)});
    };
    var fixed: ?p.OrchestrationEffort = if (role) |r| call.ownEffort(r, offer) orelse r.effort else null;
    if (fixed == .recommended) fixed = null;
    const effort: ?[]const u8 = if (fixed) |e|
        @tagName(e)
    else if (task.effort) |e|
        e
    else if (role != null and role.?.recommended != null)
        @tagName(role.?.recommended.?.effort)
    else
        offer.default_effort;
    return .{
        .offer = offer,
        .effort = if (effort) |e| nearest(e, offer.efforts) else null,
        .fixed = fixed,
        .rerouted = rerouted,
        .limit = limit,
    };
}

/// The name of a subtask's session: the one it was given, else the start of its instructions.
pub fn nameOf(a: Allocator, task: tools.Task) ![]const u8 {
    if (task.name) |n| if (try dialogs.titleName(a, n)) |x| return x;
    var lines = std.mem.splitScalar(u8, task.prompt, '\n');
    const first: []const u8 = while (lines.next()) |l| {
        if (js.trim(l).len > 0) break std.mem.trimEnd(u8, l, "\r");
    } else "";
    var end: usize = 0;
    var left: usize = 40;
    while (end < first.len and left > 0) : (left -= 1) {
        end += 1;
        while (end < first.len and first[end] & 0xc0 == 0x80) end += 1;
    }
    return try dialogs.titleName(a, first[0..end]) orelse "サブタスク";
}

/// The name of a subtask's worktree and of its branch: what of its name every file system and git take, and a few letters
/// that no other has.
pub fn folderName(a: Allocator, io: Io, name: []const u8) Allocator.Error![]const u8 {
    var slug: std.ArrayList(u8) = .empty;
    var apart = false;
    for (name) |c| {
        if (!std.ascii.isAlphanumeric(c)) {
            apart = slug.items.len > 0;
            continue;
        }
        if (apart) try slug.append(a, '-');
        apart = false;
        try slug.append(a, std.ascii.toLower(c));
    }
    var short: []const u8 = slug.items[0..@min(slug.items.len, 40)];
    if (short.len == 0) short = "subtask";
    return std.fmt.allocPrint(a, "{s}-{s}", .{ std.mem.trimEnd(u8, short, "-"), try managed.randomHex(a, io, 3) });
}

/// Where a subtask works.
pub const Place = union(enum) {
    /// The folder of the session that gives it.
    shared,
    /// Another folder.
    other,
    /// A worktree of its own on `branch`. `commits`: a commit does not stop it to ask the person.
    worktree: struct { branch: []const u8, commits: bool },
};

/// The first message of a subtask's session. It never starts with "!" or "/", which an agent may take for a command.
pub fn message(a: Allocator, prompt: []const u8, place: Place) Allocator.Error![]const u8 {
    const where: []const u8 = switch (place) {
        .shared => "ファイルは変えないでください。ここは任せた側と同じフォルダーで、ほかの作業も並行して進んでいます。",
        .other => "ファイルは変えないでください。ここは任せた側とは別のフォルダーで、ほかの作業が並行して進んでいることもあります。",
        .worktree => |w| try std.fmt.allocPrint(a, "ここは、このサブタスクのために作った worktree です（ブランチ {s}）。変更はこの中だけで行い、{s}。別の worktree やセッションは作らないでください。", .{
            w.branch,
            if (w.commits) "終わったらコミットしてください" else "コミットはしないでください（ここでのコミットは、利用者の確認で止まることがあります）。変えたファイルは、そのまま残して終えてください",
        }),
    };
    return std.fmt.allocPrint(a, "Gasho の別のセッションから任されたサブタスクです。最後の返答がそのまま任せた側に渡るので、分かったこと・変えたこと・確かめたことを、最後の返答にまとめてください。{s}\n\n{s}", .{ where, prompt });
}

/// How far the session `id` goes without asking the person, now.
pub fn accessOf(d: *Daemon, a: Allocator, id: []const u8) !Access {
    if (d.codex.sessions) |s| if (s.has(id)) return s.access(id);
    if (agents_daemon.of(d, id)) |x| return x.access(id);
    const l = d.session.launched orelse return .read;
    const m = try l.record(a, id) orelse return .read;
    if (m.hibernated) |h| return access.ofClaude(h.permission_mode);
    for (0..MODE_TRIES) |_| {
        var why: @import("../base/why.zig").Why = .{};
        const shot = l.terminals.screen(a, m.terminal, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => null,
        };
        if (shot) |s| if (try screen.modeShown(a, s.plain)) |mode| return access.ofClaude(mode);
        try d.io.sleep(.fromMilliseconds(MODE_STEP_MS), .awake);
    }
    // One that stopped at its usage limit may show that, or a list of what to do about it, in the place of its mode.
    const c = d.session.central.?;
    var noted: ?Access = null;
    if (try reading.transcriptFile(c, a, m.session_id)) |file| {
        if (messages.readTail(a, d.io, file, messages.tail_bytes)) |text| {
            noted = try access.notedByClaude(a, text);
        } else |_| {}
    }
    const told: ?Access = if (reading.modeInHooks(c, a, m.session_id)) |mode| access.ofClaude(mode) else null;
    // The narrower: either may be from before its mode was changed.
    if (noted) |x| {
        if (told) |y| return if (@backingInt(x) <= @backingInt(y)) x else y;
        return x;
    }
    if (told) |y| return y;
    log("neither the screen, the transcript nor a hook of {s} tells its permission mode; it is taken for one that changes nothing", .{id});
    return .read;
}

/// The session `me`, as the one that gives a subtask now. In `a`.
pub fn giverOf(d: *Daemon, a: Allocator, me: []const u8, why: *Why) !Giver {
    const l = d.session.launched orelse return why.fail(a, "このセッションのフォルダーが分かりません。", .{});
    const at = try launch.parentAt(l, a, me) orelse return why.fail(a, "このセッションのフォルダーが分かりません。", .{});
    return .{
        .at = at,
        .agent = if (d.codex.sessions != null and d.codex.sessions.?.has(me)) .codex else if (agents_daemon.of(d, me)) |x| x.flavor().kind else .claude,
        .access = try accessOf(d, a, me),
        .foreign = if (try collect.keptTo(d, a, me)) |k| k.foreign else false,
    };
}

/// The model for `task` now, which works in `cwd` (pick), and not one of those `tried`. In the place of one passed over,
/// one that would go further than the giver is passed over too: it is then one of `tried`. So is, in another folder, the
/// first of its role: which agents can work there is not the giver's to know.
pub fn pickNow(d: *Daemon, a: Allocator, giver: Giver, task: tools.Task, cwd: []const u8, tried: *std.ArrayList(p.OrchestrationModel), why: *Why) !Pick {
    const guide = try state.guide(d, a);
    const offered = try call.offered(d, a);
    const again = tried.items.len > 0;
    var further: []const u8 = "";
    while (true) {
        const spared: call.Spared = .{ .d = d, .from = guide.limits.worker };
        var none: Why = .{};
        const picked = pick(a, task, &guide, offered, tried.items, spared.limitOn(), &none) catch |e| switch (e) {
            error.Failed => return why.fail(a, "{s}{s}", .{ none.text, further }),
            else => return e,
        };
        // Of the first of its role, or of the one it names, startSubtaskIn tells it.
        if (!again and picked.rerouted.len == 0 and !(giver.elsewhere and task.byRole() != null)) return picked;
        const sub = giver.keeps(task.isolation, picked.offer.agent, null);
        const kept = try keptFrom(d, a, sub, picked.offer.agent, cwd) orelse return picked;
        const model = picked.offer.modelOf();
        further = try std.fmt.allocPrint(a, "{s} {s} には、{s}任せていません。", .{ further, try limits.called(a, model), kept });
        try tried.append(a, model);
    }
}

/// How long a call of the session `id` is answered in at the latest (ms). codex-acp takes no other limit than Codex's
/// default for a tool, a minute.
pub fn longestWait(d: *Daemon, id: []const u8) i64 {
    if (d.agents.codex_acp) |s| if (s.has(id)) return tools.SHORT_WAIT_SECONDS * 1000;
    return tools.MAX_WAIT_SECONDS * 1000;
}

const Started = union(enum) {
    ok: json.Value,
    failed: []const u8,
};
const Start = state.Detached(Started);

const Running = struct { name: []const u8, number: u64, start: *Start };

/// Starts the subtasks of `q` for the session `me`, all at once, and says how each went. Those still starting when the
/// call must be answered go on. In `a`.
pub fn delegate(d: *Daemon, a: Allocator, me: []const u8, q: tools.Delegate, why: *Why) !json.Value {
    const o = state.of(d).?;
    const until = state.deadline(d.io, longestWait(d, me));
    if (q.tasks.len == 0 or q.tasks.len > tools.MAX_TASKS) {
        return why.fail(a, "サブタスクは、1 回に 1 つから {d} つまで渡してください。", .{tools.MAX_TASKS});
    }
    const giver = try giverOf(d, a, me, why);
    const unread = try call.readUnknownModels(d, a);
    try known.readLimitsFor(d, a, q.tasks);
    var running: std.ArrayList(Running) = .empty;
    defer for (running.items) |r| r.start.release();
    for (q.tasks) |task| {
        const name = try nameOf(a, task);
        const number = try o.subtasks.begin(giver.at.session_id, name);
        const start = try Start.create(d.gpa, d.io);
        errdefer {
            start.release();
            start.release();
        }
        const inner = start.arena.allocator();
        const own_task = task_copy: {
            const v = try state.copy(inner, try task.toJson(inner));
            var bad: Why = .{};
            var t = tools.Task.read(inner, v, &bad) catch |e| switch (e) {
                error.Failed => unreachable,
                else => return e,
            };
            t.include_uncommitted = task.include_uncommitted;
            break :task_copy t;
        };
        // Of its own: it goes on when the call is given up on.
        try d.tasks.concurrent(d.io, startTask, .{ d, try giver.dupe(inner), own_task, try inner.dupe(u8, name), number, start });
        try running.append(a, .{ .name = name, .number = number, .start = start });
    }
    var list: json.Array = .empty;
    for (running.items) |r| {
        const done = try r.start.wait(until);
        var one: json.Value = json.empty_object;
        if (done) |x| switch (x) {
            .ok => |v| {
                try list.append(a, try state.copy(a, v));
                continue;
            },
            .failed => |err| {
                log("a subtask of {s} did not start: {s}", .{ me, err });
                _ = try o.subtasks.end(a, r.number, null);
                try json.put(a, &one, "name", .{ .string = r.name });
                try json.put(a, &one, "status", .{ .string = "failed" });
                try json.put(a, &one, "error", .{ .string = try a.dupe(u8, err) });
            },
        } else {
            try json.put(a, &one, "name", .{ .string = r.name });
            try json.put(a, &one, "status", .{ .string = "starting" });
        }
        try list.append(a, one);
    }
    var answer: json.Value = json.empty_object;
    try json.put(a, &answer, "tasks", .{ .array = list });
    return call.withUnread(a, answer, unread);
}

fn startTask(d: *Daemon, giver: Giver, task: tools.Task, name: []const u8, number: u64, start: *Start) Io.Cancelable!void {
    const o = state.of(d).?;
    const a = start.arena.allocator();
    var why: Why = .{};
    const result: Started = if (startSubtask(d, a, giver, task, name, &why)) |v|
        .{ .ok = v }
    else |e|
        .{ .failed = if (e == error.Failed) why.text else @errorName(e) };
    after: {
        const by = o.subtasks.end(a, number, if (result == .failed) result.failed else null) catch break :after;
        // The work of the session that gave it was handed on meanwhile.
        const now = by orelse break :after;
        if (std.mem.eql(u8, now, giver.at.session_id) or result != .ok) break :after;
        const id = util.strOf(result.ok.get("session")) orelse break :after;
        handoff.giveTo(d, a, &.{id}, now) catch |e| log("a task failed: {t}", .{e});
    }
    start.finish(result);
}

/// Starts one subtask, and sends it its instructions. A worktree made for one that does not start is taken away.
pub fn startSubtask(d: *Daemon, a: Allocator, giver_given: Giver, task_given: tools.Task, name: []const u8, why: *Why) !json.Value {
    const o = state.of(d).?;
    var task = task_given;
    if (task.folder) |f| task.folder = try otherFolder(a, d.io, giver_given, f, why);
    var giver = giver_given;
    giver.elsewhere = task.folder != null;
    const folder = task.folder orelse giver.at.cwd;
    var tried: std.ArrayList(p.OrchestrationModel) = .empty;
    const picked = try pickNow(d, a, giver, task, folder, &tried, why);
    if (js.trim(task.prompt).len == 0) return why.fail(a, "prompt が空です。", .{});
    if (util.jsLen(task.prompt) > MAX_PROMPT) {
        return why.fail(a, "prompt が長すぎます（{d} 文字まで）。長い材料は、ファイルのパスで渡してください。", .{MAX_PROMPT});
    }
    var made: ?worktrees.Added = null;
    var left: []const []const u8 = &.{};
    var left_unknown: ?[]const u8 = null;
    switch (task.isolation) {
        .read => if (task.include_uncommitted) {
            return why.fail(a, "includeUncommitted は、isolation が worktree のときだけ渡せます。read は同じフォルダーで動くので、渡さなくても、コミットしていない変更が見えます。", .{});
        },
        .worktree => {
            if (giver.access == .read) return why.fail(a, "このセッションは、ファイルを変えない設定（計画モードや読み取り専用のサンドボックス）で動いているため、worktree のサブタスクは任せられません。", .{});
            var at: ?[]const u8 = null;
            var git_why: []const u8 = "";
            if (task.include_uncommitted) {
                const carried = worktrees.carryUncommitted(a, d.io, folder, &git_why) catch |e| switch (e) {
                    error.Failed => return why.fail(a, "コミットしていない変更を持ち込めなかったため、起動していません：{s}", .{git_why}),
                    else => return e,
                };
                at = carried.commit;
                left = carried.left;
            } else {
                if (worktrees.uncommittedChanges(a, d.io, folder, &git_why)) |files| {
                    left = files;
                } else |e| switch (e) {
                    error.Failed => left_unknown = git_why,
                    else => return e,
                }
            }
            try o.subtasks.worktrees.lock(d.io);
            defer o.subtasks.worktrees.unlock(d.io);
            var add_why: []const u8 = "";
            made = worktrees.addWorktree(a, d.io, folder, try folderName(a, d.io, name), at, &add_why) catch |e| switch (e) {
                error.Failed => return why.fail(a, "{s}", .{add_why}),
                else => return e,
            };
        },
    }
    const on = picked.offer.modelOf();
    const given: reroute.Given = .{
        .task = task,
        .name = name,
        .cwd = if (made) |m| m.cwd else folder,
        .branch = if (made) |m| m.worktree.branch else null,
        .base = if (made) |m| m.base else null,
        .on = on,
        .tried = try a.dupe(p.OrchestrationModel, &.{on}),
        .rerouted = picked.rerouted,
    };
    const started = startSubtaskIn(d, a, giver, given, picked, null, why) catch |e| {
        if (made) |m| {
            var left_why: []const u8 = "";
            if (worktrees.removeWorktree(a, d.io, m.worktree, true, true, &left_why)) |_| {} else |x| switch (x) {
                error.Failed => log("left the worktree of a subtask that did not start: {s}", .{left_why}),
                else => return x,
            }
        }
        return e;
    };
    log("{s} gave the subtask {s} ({s})", .{ giver.at.session_id, started.id, name });
    var answer: json.Value = json.empty_object;
    try json.put(a, &answer, "name", .{ .string = name });
    try json.put(a, &answer, "status", .{ .string = "started" });
    try json.put(a, &answer, "session", .{ .string = started.id });
    try json.put(a, &answer, "agent", .{ .string = @tagName(picked.offer.agent) });
    try json.put(a, &answer, "model", .{ .string = picked.offer.model });
    try json.put(a, &answer, "isolation", .{ .string = @tagName(task.isolation) });
    if (picked.effort) |e| {
        // A model that no session has run on yet may lack the level: its agent took the nearest.
        const set = try state.infoOf(d, a, started.id);
        const level = if (set) |s| s.agent_effort orelse e else e;
        try json.put(a, &answer, "effort", .{ .string = level });
    }
    if (picked.fixed) |e| try json.put(a, &answer, "fixedEffort", .{ .string = @tagName(e) });
    if (picked.offer.account) |x| try json.put(a, &answer, "account", .{ .string = x });
    if (picked.rerouted.len > 0) try json.put(a, &answer, "rerouted", try reroute.passed(a, picked.rerouted));
    if (picked.limit) |l| try json.put(a, &answer, "limit", .{ .string = try limits.reasonOf(a, l) });
    var warnings: std.ArrayList([]const u8) = .empty;
    if (started.warning) |w| try warnings.append(a, w);
    if (left_unknown) |e| {
        try warnings.append(a, try std.fmt.allocPrint(a, "コミットしていない変更があるかを調べられませんでした（{s}）。あっても、このサブタスクの worktree には入っていません。", .{e}));
    } else if (left.len > 0) {
        try warnings.append(a, if (task.include_uncommitted) NOT_CARRIED else NOT_INCLUDED);
        var files: json.Array = .empty;
        for (left) |x| try files.append(a, .{ .string = x });
        try json.put(a, &answer, "notIncluded", .{ .array = files });
    }
    if (warnings.items.len > 0) try json.put(a, &answer, "warning", .{ .string = try std.mem.join(a, " ", warnings.items) });
    if (made) |m| {
        try json.put(a, &answer, "folder", .{ .string = m.worktree.path });
        try json.put(a, &answer, "branch", if (m.worktree.branch) |b| .{ .string = b } else .null);
        if (task.include_uncommitted) try json.put(a, &answer, "base", .{ .string = m.base });
    } else if (task.folder) |f| {
        try json.put(a, &answer, "folder", .{ .string = f });
    }
    return answer;
}

pub const StartedIn = struct { id: []const u8, warning: ?[]const u8 };

/// The session of a subtask, started with its instructions on the model of `picked`: its id, and what was not as asked.
/// `still`: why it is not to work after all is looked at once more when it is ready to; it is removed then.
pub fn startSubtaskIn(d: *Daemon, a: Allocator, giver: Giver, given: reroute.Given, picked: Pick, still: ?reroute.Still, why: *Why) !StartedIn {
    const o = state.of(d).?;
    const l = o.launched();
    const offer = picked.offer;
    const sub = giver.keeps(given.task.isolation, offer.agent, given.base);
    if (try keptFrom(d, a, sub, offer.agent, given.cwd)) |kept| {
        return why.fail(a, "{s}、このエージェントには任せられません。別のエージェントを選んでください。", .{kept});
    }
    // A session of Claude Code works in a folder that Claude Code trusts already; a worktree is that of a commit of it,
    // and with another agent's session the settings of the folder are not read (Subtask.claudeArgs). Of another folder
    // nothing is known: whether to trust it is the person's to say.
    const trust = !giver.elsewhere and (giver.agent == .claude or given.task.isolation == .worktree);
    const started = try launch.launch(l, a, .{
        .cwd = given.cwd,
        .name = given.name,
        .trust = trust,
        .agent = offer.agent,
        .effort = picked.effort,
        // An API connection runs its own.
        .model = if (offer.account == null) offer.model else null,
        .launched_by = giver.at.session_id,
        .account = offer.account,
        // Not the orchestration tools, so that a subtask gives none; nor the person's screen.
        .options = .{ .no_screen = true, .subtask = sub },
    });
    const id = (if (started.ok) started.session_id else null) orelse {
        var text = started.@"error" orelse "起動できませんでした。";
        if (started.needs_trust == true) if (given.task.folder) |f| {
            text = try std.fmt.allocPrint(a, "{s}利用者が {s} で Claude Code を一度起動し、信頼すると、任せられます。", .{ text, f });
        };
        return why.fail(a, "{s}", .{text});
    };
    // Only Claude Code in auto mode is known to commit without asking. The git folder of a worktree is outside of it:
    // Codex's sandbox keeps it read-only, agy's does not show it, and Qwen Code says nothing of it. By the mode it is in:
    // with a model that auto mode does not take, Claude Code starts in its manual one.
    const place: Place = if (given.branch) |branch|
        .{ .worktree = .{ .branch = branch, .commits = offer.agent == .claude and try accessOf(d, a, id) == .auto } }
    else if (giver.elsewhere)
        .other
    else
        .shared;
    const prompt = if (given.branch != null and given.before.len > 0)
        try std.fmt.allocPrint(a, "{s}\n\n{s}", .{ GOING_ON, given.task.prompt })
    else
        given.task.prompt;
    // Before it can stop at a usage limit.
    try reroute.keepGiven(d, a, id, given);
    if (still) |s| if (!try s.asItStopped(d, a)) return drop(d, a, id, reroute.Still.WENT_ON, why);
    const request = try std.fmt.allocPrint(a, "orchestration-{s}", .{try managed.randomHex(a, d.io, 8)});
    const sent = try input.inputFrom(l, a, request, id, try message(a, prompt, place), .{}, &.{}, .automation);
    if (!sent.ok) {
        return drop(d, a, id, try std.fmt.allocPrint(a, "指示文を送れませんでした：{s}", .{sent.@"error" orelse ""}), why);
    }
    // The input can take a while to be typed.
    if (still) |s| if (!try s.asItStopped(d, a)) return drop(d, a, id, reroute.Still.WENT_ON, why);
    return .{ .id = id, .warning = started.warning };
}

/// Removes the session `id` of a subtask that is not to work after all.
fn drop(d: *Daemon, a: Allocator, id: []const u8, text: []const u8, why: *Why) !StartedIn {
    const o = state.of(d).?;
    _ = try launch.remove(o.launched(), a, id);
    o.reroutes.forget(id);
    return why.fail(a, "{s}", .{text});
}

/// Why `agent` is not given what is kept to `sub`, in `cwd`, if it is not: the start of a sentence.
pub fn keptFrom(d: *Daemon, a: Allocator, sub: Subtask, agent: AgentKind, cwd: []const u8) !?[]const u8 {
    if (sub.elsewhere) return goesByItsFolder(d, a, agent, cwd);
    if (sub.confined()) {
        const further = try goesFurther(d, a, agent, cwd) orelse return null;
        return try std.fmt.allocPrint(a, "{s}、このセッションの権限より広く動けてしまうので", .{further});
    }
    return null;
}

fn qwenHome(a: Allocator) Allocator.Error![]const u8 {
    return std.fs.path.join(a, &.{ util.homeDir(), ".qwen" });
}

/// Why a subtask of `agent` in `cwd`, another folder than that of the session that gives it, would go by the settings
/// there, if it may. Not Claude Code (Subtask.claudeArgs) nor Codex (orchestration_access.codexParams).
fn goesByItsFolder(d: *Daemon, a: Allocator, agent: AgentKind, cwd: []const u8) !?[]const u8 {
    switch (agent) {
        .codex => if ((try settings.read(a, d.io, d.cfg.state_dir)).codex_acp) {
            return "設定 codex-acp が入っていて、フォルダーを信頼していないものとして Codex を起動できないので";
        },
        // It has a list of the folders the person trusts (1.6.4). What `agy acp` does in others was not tried.
        .antigravity => return "Antigravity が、利用者の信頼していないフォルダーの設定をどう扱うか分かっていないので",
        .qwen => {
            const real = try realFolders(a, d.io, cwd);
            const why = try access.setInFolder(a, d.io, agent, try qwenHome(a), real.folder, real.top) orelse return null;
            return try std.fmt.allocPrint(a, "{s}、このセッションの権限より広く動けてしまうので", .{why});
        },
        else => {},
    }
    return null;
}

/// Why a confined subtask of `agent` in `cwd` would go further than the session that gives it, if it would.
pub fn goesFurther(d: *Daemon, a: Allocator, agent: AgentKind, cwd: []const u8) !?[]const u8 {
    if (agent == .codex and (try settings.read(a, d.io, d.cfg.state_dir)).codex_acp) {
        return "設定 codex-acp が入っていて、Codex の MCP サーバーと確認の相手をセッションごとに変えられないため";
    }
    const home: []const u8 = switch (agent) {
        .codex, .antigravity => home: {
            const x = accounts_area.of(d) orelse return null;
            if (agent == .codex) break :home try x.homeDir(a, .codex);
            break :home try std.fs.path.join(a, &.{ try x.homeDir(a, .antigravity), ".gemini/antigravity-cli" });
        },
        .qwen => try qwenHome(a),
        else => return null,
    };
    const real = try realFolders(a, d.io, cwd);
    return access.alreadyAllowed(a, d.io, agent, home, real.folder, real.top);
}

const Real = struct { folder: []const u8, top: []const u8 };

/// `cwd` by its real path, as git names the top folder, and that of its repository (itself outside of one).
fn realFolders(a: Allocator, io: Io, cwd: []const u8) !Real {
    const folder: []const u8 = fs.canonicalize(a, io, cwd) catch cwd;
    const top = if (try git.worktreeOf(a, io, folder)) |w| w.path else folder;
    return .{ .folder = folder, .top = top };
}
