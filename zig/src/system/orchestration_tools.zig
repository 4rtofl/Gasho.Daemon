// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The orchestration tools (orchestration.rs; 4rtofl/Gasho.Epic#1735): how they are listed and what their calls take.
//! A call goes to gasho-daemon over the control socket (op orchestration.call), naming its session by the key it was
//! started with; orchestration_call.zig answers it.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const p = @import("../proto/protocol.zig");
const own = @import("orchestration.zig");

const AgentKind = p.AgentKind;
const Isolation = own.Isolation;

/// The control socket's op that calls an orchestration tool.
pub const CALL_OP = "orchestration.call";

pub const ROSTER = "orchestration_roster";
pub const DELEGATE = own.DELEGATE;
pub const COLLECT = own.COLLECT;
pub const NAMES = [_][]const u8{ ROSTER, DELEGATE, COLLECT };
pub const MAX_TASKS = own.MAX_TASKS;

/// How long orchestration_collect waits at most, and by default (seconds). Below the shortest wait of the agents for a
/// tool: Claude Code moves a call on to the background after 2 minutes, agy gives one up after 3.
pub const MAX_WAIT_SECONDS: u64 = 100;
/// The same in Codex over codex-acp, which gives a tool up after Codex's default, 60 seconds.
pub const SHORT_WAIT_SECONDS: u64 = 45;

/// The answer to a call while the person has the tools switched off. It says who did and not to call again: a refusal
/// alone reads as a failure to try again on.
pub const OFF = "利用者が、このセッションのオーケストレーションをオフにしました。orchestration_* の道具は、利用者がもう一度オンにするまで使えません。同じ呼び出しを繰り返さず、この作業は自分で進めてください。すでに任せた子のセッションは、そのまま動いています。";

/// The effort levels a subtask can ask for, lowest first: each is set as the nearest its model has.
pub const EFFORTS = [_][]const u8{ "low", "medium", "high", "xhigh", "max" };

/// A subtask, as orchestration_delegate takes it: for a role, or for an agent (and one of its models).
pub const Task = struct {
    prompt: []const u8,
    isolation: Isolation,
    name: ?[]const u8 = null,
    role: ?[]const u8 = null,
    agent: ?AgentKind = null,
    model: ?[]const u8 = null,
    /// An API connection of Claude Code's, by the id orchestration_roster gives.
    account: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    /// Where it works, or whose repository its worktree is of, instead of the folder of the session that gives it. Left
    /// out when there is none: an older gasho-daemon, which reads what was given too, does not know it.
    folder: ?[]const u8 = null,
    /// Its worktree starts with the uncommitted changes of the repository it is made of. Not written with what was
    /// given: the worktree is made by then, and an older gasho-daemon does not know it.
    include_uncommitted: bool = false,

    /// The role whose candidates it can go to; none when it names the model it is for.
    pub fn byRole(t: Task) ?[]const u8 {
        return if (t.model == null and t.account == null) t.role else null;
    }

    /// As serde writes it.
    pub fn toJson(t: Task, a: Allocator) Allocator.Error!json.Value {
        var out: json.Value = json.empty_object;
        try json.put(a, &out, "prompt", .{ .string = t.prompt });
        try json.put(a, &out, "isolation", .{ .string = @tagName(t.isolation) });
        try json.put(a, &out, "name", text(t.name));
        try json.put(a, &out, "role", text(t.role));
        try json.put(a, &out, "agent", if (t.agent) |x| .{ .string = @tagName(x) } else .null);
        try json.put(a, &out, "model", text(t.model));
        try json.put(a, &out, "account", text(t.account));
        try json.put(a, &out, "effort", text(t.effort));
        if (t.folder) |f| try json.put(a, &out, "folder", .{ .string = f });
        return out;
    }

    fn text(v: ?[]const u8) json.Value {
        return if (v) |s| .{ .string = s } else .null;
    }

    /// As serde reads it (deny_unknown_fields), with its words for what is wrong.
    pub fn read(a: Allocator, v: json.Value, why: *Why) Error!Task {
        const o = try object(a, v, "struct Task", why);
        var out: Task = .{ .prompt = "", .isolation = .read };
        var has_prompt = false;
        var has_isolation = false;
        for (o.keys(), o.values()) |k, x| {
            if (std.mem.eql(u8, k, "prompt")) {
                out.prompt = try string(a, x, why);
                has_prompt = true;
            } else if (std.mem.eql(u8, k, "isolation")) {
                out.isolation = try variant(Isolation, a, x, "`read` or `worktree`", why);
                has_isolation = true;
            } else if (std.mem.eql(u8, k, "name")) {
                out.name = try optional(a, x, why);
            } else if (std.mem.eql(u8, k, "role")) {
                out.role = try optional(a, x, why);
            } else if (std.mem.eql(u8, k, "agent")) {
                out.agent = if (x == .null) null else std.meta.stringToEnum(AgentKind, try string(a, x, why)) orelse .unrecognized;
            } else if (std.mem.eql(u8, k, "model")) {
                out.model = try optional(a, x, why);
            } else if (std.mem.eql(u8, k, "account")) {
                out.account = try optional(a, x, why);
            } else if (std.mem.eql(u8, k, "effort")) {
                out.effort = try optional(a, x, why);
            } else if (std.mem.eql(u8, k, "folder")) {
                out.folder = try optional(a, x, why);
            } else if (std.mem.eql(u8, k, "includeUncommitted")) {
                out.include_uncommitted = if (x == .bool) x.bool else return wrongType(a, x, "a boolean", why);
            } else return why.fail(a, "unknown field `{s}`, expected one of `prompt`, `isolation`, `name`, `role`, `agent`, `model`, `account`, `effort`, `folder`, `includeUncommitted`", .{k});
        }
        if (!has_prompt) return why.fail(a, "missing field `prompt`", .{});
        if (!has_isolation) return why.fail(a, "missing field `isolation`", .{});
        return out;
    }
};

pub const Delegate = struct {
    tasks: []const Task,

    pub fn read(a: Allocator, v: json.Value, why: *Why) Error!Delegate {
        const o = try object(a, v, "struct Delegate", why);
        var tasks: ?[]const Task = null;
        for (o.keys(), o.values()) |k, x| {
            if (!std.mem.eql(u8, k, "tasks")) return why.fail(a, "unknown field `{s}`, expected `tasks`", .{k});
            if (x != .array) return wrongType(a, x, "a sequence", why);
            const out = try a.alloc(Task, x.array.items.len);
            for (x.array.items, out) |item, *to| to.* = try Task.read(a, item, why);
            tasks = out;
        }
        return .{ .tasks = tasks orelse return why.fail(a, "missing field `tasks`", .{}) };
    }
};

/// Which of the subtasks asked for orchestration_collect waits to end.
pub const WaitFor = enum { all, any };

pub const Collect = struct {
    /// The subtasks to wait for (their session ids); all of the session's when absent.
    sessions: ?[]const []const u8 = null,
    wait_seconds: ?u64 = null,
    wait_for: WaitFor = .all,
    /// With one subtask in `sessions`: how many characters of its reply to pass over, to read on in one that was too
    /// long to be told whole.
    reply_from: ?usize = null,

    pub fn read(a: Allocator, v: json.Value, why: *Why) Error!Collect {
        const o = try object(a, v, "struct Collect", why);
        var out: Collect = .{};
        for (o.keys(), o.values()) |k, x| {
            if (std.mem.eql(u8, k, "sessions")) {
                if (x == .null) continue;
                if (x != .array) return wrongType(a, x, "a sequence", why);
                const ids = try a.alloc([]const u8, x.array.items.len);
                for (x.array.items, ids) |item, *to| to.* = try string(a, item, why);
                out.sessions = ids;
            } else if (std.mem.eql(u8, k, "waitSeconds")) {
                out.wait_seconds = if (x == .null) null else try unsigned(a, x, "u64", why);
            } else if (std.mem.eql(u8, k, "waitFor")) {
                out.wait_for = try variant(WaitFor, a, x, "`all` or `any`", why);
            } else if (std.mem.eql(u8, k, "replyFrom")) {
                out.reply_from = if (x == .null) null else @intCast(try unsigned(a, x, "usize", why));
            } else return why.fail(a, "unknown field `{s}`, expected one of `sessions`, `waitSeconds`, `waitFor`, `replyFrom`", .{k});
        }
        return out;
    }
};

pub const Error = error{ Failed, OutOfMemory };

fn object(a: Allocator, v: json.Value, comptime expected: []const u8, why: *Why) Error!json.Object {
    return switch (v) {
        .object => |o| o,
        else => wrongType(a, v, expected, why),
    };
}

fn string(a: Allocator, v: json.Value, why: *Why) Error![]const u8 {
    return util.strOf(v) orelse wrongType(a, v, "a string", why);
}

fn optional(a: Allocator, v: json.Value, why: *Why) Error!?[]const u8 {
    return if (v == .null) null else try string(a, v, why);
}

fn variant(comptime E: type, a: Allocator, v: json.Value, comptime expected: []const u8, why: *Why) Error!E {
    const s = util.strOf(v) orelse return wrongType(a, v, "string or map", why);
    return std.meta.stringToEnum(E, s) orelse why.fail(a, "unknown variant `{s}`, expected " ++ expected, .{s});
}

fn unsigned(a: Allocator, v: json.Value, comptime expected: []const u8, why: *Why) Error!u64 {
    return switch (v) {
        .int => |i| if (i >= 0) @intCast(i) else why.fail(a, "invalid value: integer `{d}`, expected " ++ expected, .{i}),
        .uint => |u| u,
        else => wrongType(a, v, expected, why),
    };
}

fn wrongType(a: Allocator, v: json.Value, comptime expected: []const u8, why: *Why) Error {
    return switch (v) {
        .null => why.fail(a, "invalid type: null, expected " ++ expected, .{}),
        .bool => |b| why.fail(a, "invalid type: boolean `{}`, expected " ++ expected, .{b}),
        .int => |i| why.fail(a, "invalid type: integer `{d}`, expected " ++ expected, .{i}),
        .uint => |u| why.fail(a, "invalid type: integer `{d}`, expected " ++ expected, .{u}),
        .float => |f| why.fail(a, "invalid type: floating point `{d}`, expected " ++ expected, .{f}),
        .string => |s| why.fail(a, "invalid type: string \"{s}\", expected " ++ expected, .{s}),
        .array => why.fail(a, "invalid type: sequence, expected " ++ expected, .{}),
        .object => why.fail(a, "invalid type: map, expected " ++ expected, .{}),
    };
}

/// The tools, as tools/list says them: the text of a JSON array.
pub const LIST =
    \\[{"name":"orchestration_roster","title":"任せられるエージェントとモデルを見る","description":"この working server でいま使えるエージェントとモデルを、特徴・対応する Effort・向く役割とともに返す。役割ごとの候補（先頭から順に使う）と Effort の決め方も返す。役割の effort が recommended なら、effort を渡さない子は、役割の recommended.effort（推奨の段階）で起動する。recommended.hard があれば、難しい作業のときだけ、その段階を渡す。recommended の無い役割では、作業の難しさに合わせて effort を渡す。effort が段階（high など）なら、利用者が固定したもので、渡した effort より優先する。候補に effort があれば、その候補では役割のものより優先する。候補に limit があれば、その候補は利用枠が残り少ないか上限に達していて、いまは飛ばされる（limit は理由とリセットの時刻）。ログインしているのにモデルの一覧を読めなかったエージェントがあれば、理由とともに unread に入る。orchestration_delegate の前に呼ぶ。","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"orchestration_delegate","title":"サブタスクを並列に任せる","description":"サブタスクを 1 つ以上（8 つまで）まとめて渡し、それぞれを別のセッションとして並列に起動する。終わりは待たずに、起動できたセッションの ID と、起動できなかったサブタスクの理由を返す。結果は orchestration_collect で受け取る。役割で任せた作業は、候補の利用枠が残り少ないか上限に達していれば、その候補を飛ばして次の候補で起動し、飛ばした候補と理由を rerouted に入れる。使える候補が無ければ起動せず、いちばん早くリセットされる候補とその時刻を返す。agent と model を渡した作業は、ほかのモデルに替えない（残り少なければ起動して limit に書き、上限に達していれば起動せずにリセットの時刻を返す）。","inputSchema":{"type":"object","properties":{"tasks":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","properties":{"prompt":{"type":"string","description":"指示文。任された側はこの会話を知らないので、目的・見るファイル・守ること・返してほしい答えを書く"},"isolation":{"type":"string","enum":["read","worktree"],"description":"read：同じフォルダーで動く。ファイルを変えない作業に。worktree：今のコミットから新しい worktree とブランチを作り、その中で動く。ファイルを変える作業に。コミットしていない変更は入らないので、あれば、結果の warning で知らせ、notIncluded に一覧を入れる。コミットに利用者の確認が要る設定では、変更をコミットせずに worktree に残す"},"name":{"type":"string","description":"サブタスクの短い名前。画面のセッションの名前と、worktree とブランチの名前になる"},"role":{"type":"string","description":"役割（orchestration_roster の role）。その役割の候補のうち、最初の使えるモデルで起動する。agent と model を渡すなら省ける"},"agent":{"type":"string","enum":["claude","codex","antigravity","qwen"],"description":"エージェントを選ぶとき"},"model":{"type":"string","description":"モデルを選ぶとき（orchestration_roster の model）。agent と一緒に渡す"},"account":{"type":"string","description":"orchestration_roster のモデルに account があるとき、その値"},"effort":{"type":"string","enum":["low","medium","high","xhigh","max"],"description":"希望する Effort。役割に推奨の段階（orchestration_roster の recommended）があれば、ふだんは省き、難しい作業のときだけ hard の段階を渡す。推奨の段階が無い役割や、役割を渡さないときは、作業の難しさに合わせて選ぶ（軽い作業は低く、難しい作業は高く）。モデルに無い段階は、近い段階にする。省けば役割の推奨の段階、それも無ければモデルの既定（Claude Code の API 接続や、既定の分からないモデルでは、利用者が Claude Code に保存した段階）。利用者が役割か候補に固定した段階があれば、そちらで起動し、答えの fixedEffort に固定された段階が入る"},"folder":{"type":"string","description":"別のリポジトリ（またはフォルダー）の作業を任せるとき、そのフォルダーの絶対パス。read はそのフォルダーで、worktree はそのリポジトリに作る worktree で動く。省けば、このセッションのフォルダー。渡せるのは、フォルダーの外も利用者に聞かずに触れるセッション（Claude Code の auto・bypassPermissions、Codex の danger-full-access）だけで、ほかは起動せずに理由を返す。設定が変わらない限り、渡し直しても同じ。利用者がまだ信頼していないフォルダーでは Claude Code の子は起動せず、Antigravity の子には任せられない"},"includeUncommitted":{"type":"boolean","description":"true：コミットしていない変更を含めて worktree を作る。isolation が worktree のときだけ渡せる。変更・削除したファイルと、追跡していないファイル（ignore したものは除く）を 1 つのコミットにして、そこから始める。元のフォルダーのファイル・index・ブランチ・stash は変わらない。サブモジュールの中の変更は入らず、結果の notIncluded に出る。結果の base がそのコミット。取り込むときは、ブランチをマージせず、base からの差分だけを、任せた元のリポジトリ（folder を渡したなら、そのリポジトリ）に当てる。省けば、今のコミットから始める"}},"required":["prompt","isolation"],"additionalProperties":false}}},"required":["tasks"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":true}},{"name":"orchestration_collect","title":"任せたサブタスクの結果を受け取る","description":"任せたサブタスクが終わるのを待ち、それぞれの状態（完了・作業中・確認待ち・失敗）と最後の返答を返す。返答が長いと、先頭と末尾だけを返し、省いた続きを読む呼び方を replyCut に書く。失敗（failed）に reply が付くことがある。ターンが途中で中断したときの、途中までの返答で、作業は終わっていない。worktree のものには、ブランチと変更の要約（コミット、差分、コミットせずに残した変更）も付く。すべて終わるか、どれかが確認待ちになるか、待つ時間（長くて 100 秒）が過ぎると返る。作業中のものが残っていたら、もう一度呼ぶ。waitFor を any にすると、どれか 1 つが終わったときにも返る。先に終わった結果から次に進めるときに使う。続きを待つときは、受け取った子を外し、残りの子の ID だけを sessions に渡して呼び直す（終わった子が入っていると、待たずに返る）。役割で任せた作業が途中で利用枠の上限に達すると、次の候補が新しいセッションで続きをする（worktree は同じもの）。そのときは続けているほうだけを返し、替えた理由が rerouted に入る。","inputSchema":{"type":"object","properties":{"sessions":{"type":"array","items":{"type":"string"},"description":"待つサブタスクのセッションの ID。省けば、このセッションが任せたものすべて"},"waitSeconds":{"type":"integer","minimum":0,"maximum":100,"description":"待つ時間（秒）。省けば 100。0 なら待たずに今の状態を返す"},"waitFor":{"type":"string","enum":["all","any"],"description":"all：すべてが終わるまで待つ（省いたとき）。any：どれか 1 つが終わるまで待つ"},"replyFrom":{"type":"integer","minimum":0,"description":"長くて省かれた返答の続きを読むときに、返答のはじめから飛ばす文字数。replyCut にある値を、その子の ID を 1 つだけ sessions に入れて渡す。replyCut が付かなくなるまで続けると、全文がそろう"}},"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]
;
