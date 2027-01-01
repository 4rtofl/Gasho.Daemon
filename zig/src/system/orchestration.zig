// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The parts of orchestration.rs that reading a conversation needs.

const std = @import("std");

pub const DELEGATE = "orchestration_delegate";
pub const COLLECT = "orchestration_collect";
pub const ROSTER = "orchestration_roster";
pub const NAMES = [_][]const u8{ ROSTER, DELEGATE, COLLECT };
/// The control socket's op that calls an orchestration tool.
pub const CALL_OP = "orchestration.call";

/// The tools, as tools/list says them (the text of orchestration.rs's list(), taken from the Rust binary).
const TOOLS_TEXT =
    \\[{"name":"orchestration_roster","title":"任せられるエージェントとモデルを見る","description":"この working server でいま使えるエージェントとモデルを、特徴・対応する Effort・向く役割とともに返す。役割ごとの候補（先頭から順に使う）と Effort の決め方も返す。役割の effort が recommended なら、effort を渡さない子は、役割の recommended.effort（推奨の段階）で起動する。recommended.hard があれば、難しい作業のときだけ、その段階を渡す。recommended の無い役割では、作業の難しさに合わせて effort を渡す。effort が段階（high など）なら、利用者が固定したもので、渡した effort より優先する。候補に effort があれば、その候補では役割のものより優先する。候補に limit があれば、その候補は利用枠が残り少ないか上限に達していて、いまは飛ばされる（limit は理由とリセットの時刻）。ログインしているのにモデルの一覧を読めなかったエージェントがあれば、理由とともに unread に入る。orchestration_delegate の前に呼ぶ。","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"orchestration_delegate","title":"サブタスクを並列に任せる","description":"サブタスクを 1 つ以上（8 つまで）まとめて渡し、それぞれを別のセッションとして並列に起動する。終わりは待たずに、起動できたセッションの ID と、起動できなかったサブタスクの理由を返す。結果は orchestration_collect で受け取る。役割で任せた作業は、候補の利用枠が残り少ないか上限に達していれば、その候補を飛ばして次の候補で起動し、飛ばした候補と理由を rerouted に入れる。使える候補が無ければ起動せず、いちばん早くリセットされる候補とその時刻を返す。agent と model を渡した作業は、ほかのモデルに替えない（残り少なければ起動して limit に書き、上限に達していれば起動せずにリセットの時刻を返す）。","inputSchema":{"type":"object","properties":{"tasks":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","properties":{"prompt":{"type":"string","description":"指示文。任された側はこの会話を知らないので、目的・見るファイル・守ること・返してほしい答えを書く"},"isolation":{"type":"string","enum":["read","worktree"],"description":"read：同じフォルダーで動く。ファイルを変えない作業に。worktree：今のコミットから新しい worktree とブランチを作り、その中で動く。ファイルを変える作業に。コミットしていない変更は入らないので、あれば、結果の warning で知らせ、notIncluded に一覧を入れる。コミットに利用者の確認が要る設定では、変更をコミットせずに worktree に残す"},"name":{"type":"string","description":"サブタスクの短い名前。画面のセッションの名前と、worktree とブランチの名前になる"},"role":{"type":"string","description":"役割（orchestration_roster の role）。その役割の候補のうち、最初の使えるモデルで起動する。agent と model を渡すなら省ける"},"agent":{"type":"string","enum":["claude","codex","antigravity","qwen"],"description":"エージェントを選ぶとき"},"model":{"type":"string","description":"モデルを選ぶとき（orchestration_roster の model）。agent と一緒に渡す"},"account":{"type":"string","description":"orchestration_roster のモデルに account があるとき、その値"},"effort":{"type":"string","enum":["low","medium","high","xhigh","max"],"description":"希望する Effort。役割に推奨の段階（orchestration_roster の recommended）があれば、ふだんは省き、難しい作業のときだけ hard の段階を渡す。推奨の段階が無い役割や、役割を渡さないときは、作業の難しさに合わせて選ぶ（軽い作業は低く、難しい作業は高く）。モデルに無い段階は、近い段階にする。省けば役割の推奨の段階、それも無ければモデルの既定（Claude Code の API 接続や、既定の分からないモデルでは、利用者が Claude Code に保存した段階）。利用者が役割か候補に固定した段階があれば、そちらで起動し、答えの fixedEffort に固定された段階が入る"},"folder":{"type":"string","description":"別のリポジトリ（またはフォルダー）の作業を任せるとき、そのフォルダーの絶対パス。read はそのフォルダーで、worktree はそのリポジトリに作る worktree で動く。省けば、このセッションのフォルダー。渡せるのは、フォルダーの外も利用者に聞かずに触れるセッション（Claude Code の auto・bypassPermissions、Codex の danger-full-access）だけで、ほかは起動せずに理由を返す。設定が変わらない限り、渡し直しても同じ。利用者がまだ信頼していないフォルダーでは Claude Code の子は起動せず、Antigravity の子には任せられない"},"includeUncommitted":{"type":"boolean","description":"true：コミットしていない変更を含めて worktree を作る。isolation が worktree のときだけ渡せる。変更・削除したファイルと、追跡していないファイル（ignore したものは除く）を 1 つのコミットにして、そこから始める。元のフォルダーのファイル・index・ブランチ・stash は変わらない。サブモジュールの中の変更は入らず、結果の notIncluded に出る。結果の base がそのコミット。取り込むときは、ブランチをマージせず、base からの差分だけを、任せた元のリポジトリ（folder を渡したなら、そのリポジトリ）に当てる。省けば、今のコミットから始める"}},"required":["prompt","isolation"],"additionalProperties":false}}},"required":["tasks"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":true}},{"name":"orchestration_collect","title":"任せたサブタスクの結果を受け取る","description":"任せたサブタスクが終わるのを待ち、それぞれの状態（完了・作業中・確認待ち・失敗）と最後の返答を返す。返答が長いと、先頭と末尾だけを返し、省いた続きを読む呼び方を replyCut に書く。失敗（failed）に reply が付くことがある。ターンが途中で中断したときの、途中までの返答で、作業は終わっていない。worktree のものには、ブランチと変更の要約（コミット、差分、コミットせずに残した変更）も付く。すべて終わるか、どれかが確認待ちになるか、待つ時間（長くて 100 秒）が過ぎると返る。作業中のものが残っていたら、もう一度呼ぶ。waitFor を any にすると、どれか 1 つが終わったときにも返る。先に終わった結果から次に進めるときに使う。続きを待つときは、受け取った子を外し、残りの子の ID だけを sessions に渡して呼び直す（終わった子が入っていると、待たずに返る）。役割で任せた作業が途中で利用枠の上限に達すると、次の候補が新しいセッションで続きをする（worktree は同じもの）。そのときは続けているほうだけを返し、替えた理由が rerouted に入る。","inputSchema":{"type":"object","properties":{"sessions":{"type":"array","items":{"type":"string"},"description":"待つサブタスクのセッションの ID。省けば、このセッションが任せたものすべて"},"waitSeconds":{"type":"integer","minimum":0,"maximum":100,"description":"待つ時間（秒）。省けば 100。0 なら待たずに今の状態を返す"},"waitFor":{"type":"string","enum":["all","any"],"description":"all：すべてが終わるまで待つ（省いたとき）。any：どれか 1 つが終わるまで待つ"},"replyFrom":{"type":"integer","minimum":0,"description":"長くて省かれた返答の続きを読むときに、返答のはじめから飛ばす文字数。replyCut にある値を、その子の ID を 1 つだけ sessions に入れて渡す。replyCut が付かなくなるまで続けると、全文がそろう"}},"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]
;

/// The tools, as tools/list says them. In `arena`.
pub fn list(arena: std.mem.Allocator) std.mem.Allocator.Error![]const @import("../base/json.zig").Value {
    const v = @import("../base/json.zig").parse(arena, TOOLS_TEXT) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => unreachable,
    };
    return v.array.items;
}

/// How many subtasks one call of orchestration_delegate starts at most.
pub const MAX_TASKS = 8;

/// How much of an answer of orchestration_delegate or orchestration_collect the screens are given, in UTF-16 units: they
/// read in it which sessions were started there and why the others were not, or how each goes, so all of it, with room
/// for the paths, the reasons and the replies.
pub const MAX_ANSWER_SHOWN = MAX_TASKS * 4000;

/// Whether `name` is orchestration_delegate or orchestration_collect, as the agents' conversations name them: agy in the
/// second way.
pub fn isOnSubtasks(name: []const u8) bool {
    const tool = if (std.mem.startsWith(u8, name, "mcp__gasho__"))
        name["mcp__gasho__".len..]
    else if (std.mem.startsWith(u8, name, "mcp_gasho_"))
        name["mcp_gasho_".len..]
    else
        return false;
    return std.mem.eql(u8, tool, DELEGATE) or std.mem.eql(u8, tool, COLLECT);
}

/// wasm_plugins's NO_SESSION.
pub const no_session = "このセッションは見つかりません。";

/// The line of the API error that the end of a transcript ends with (orchestration/limits.rs's claude_error).
pub fn claudeError(arena: std.mem.Allocator, tail: []const u8) !?@import("../base/json.zig").Value {
    _ = .{ arena, tail };
    @panic("unported: orchestration::limits::claude_error");
}

/// The steps that the last set_steps call of these entries has (orchestration/handoff.rs's last_steps).
pub fn lastSteps(arena: std.mem.Allocator, entries: []const @import("../proto/protocol.zig").TranscriptEntry) !?@import("../base/json.zig").Value {
    _ = .{ arena, entries };
    @panic("unported: orchestration::handoff::last_steps");
}

// ---- kept with a session (managed.json) ----

/// What a session is told of its orchestration tools with its next message, once the person has switched them on in it.
pub const Tell = enum {
    /// It was started without them, and so without the rule.
    rule,
    /// It has the rule, and they refused since.
    again,
};

/// How the person has switched the orchestration tools of a session that has them.
pub const Switched = struct {
    /// Its calls are refused (OFF).
    off: bool = false,
    tell: ?Tell = null,

    /// As it is right after a session started without the tools was given them.
    pub const given: Switched = .{ .off = false, .tell = .rule };

    pub fn isDefault(s: Switched) bool {
        return !s.off and s.tell == null;
    }

    pub fn switchOn(s: *Switched) void {
        if (s.off) {
            s.off = false;
            if (s.tell == null) s.tell = .again;
        }
    }

    pub fn switchOff(s: *Switched) void {
        s.off = true;
        // Not told yet: nothing to take back. The rule is still to be told, once they are on.
        if (s.tell == .again) s.tell = null;
    }

    pub fn set(s: *Switched, on: bool) void {
        if (on) s.switchOn() else s.switchOff();
    }

    /// What is to be told with the next message.
    pub fn due(s: Switched) ?Tell {
        return if (s.off) null else s.tell;
    }
};

/// How far a session goes without asking the person, the narrowest first (orchestration/access.rs).
pub const Access = enum { read, ask, edit, auto };

/// How a subtask is kept apart from the session that gives it.
pub const Isolation = enum { read, worktree };

/// What the session of a subtask is kept to: saved with it, and so also when it starts again or is forked.
pub const Subtask = struct {
    access: Access,
    isolation: Isolation,
    foreign: bool = false,
    elsewhere: bool = false,
    base: ?[]const u8 = null,
    commander: bool = false,

    /// Whether what its agent is allowed besides its mode would let it go further than the session that gave it.
    pub fn confined(s: Subtask) bool {
        return s.foreign and @backingInt(s.access) < @backingInt(Access.auto);
    }

    /// What its Claude Code is started with. `--restricted` leaves out the settings of the person and of the folder,
    /// with the commands they allow and the hooks they run, and holds the file tools to the folder.
    pub fn claudeArgs(s: Subtask, arena: std.mem.Allocator) std.mem.Allocator.Error![]const []const u8 {
        const writes = "Edit,Write,NotebookEdit";
        const reads_only = s.isolation == .read;
        const mode: []const u8 = switch (s.access) {
            // The person takes its plan before it changes anything. Not with the tools of `--restricted` below, which
            // lack the one that shows a plan.
            .read => if (s.commander and !s.foreign) "plan" else "manual",
            .ask => "manual",
            .edit => "acceptEdits",
            .auto => "auto",
        };
        var args: std.ArrayList([]const u8) = .empty;
        try args.appendSlice(arena, &.{ "--permission-mode", mode });
        if (s.foreign) {
            try args.append(arena, "--restricted");
            const tools = "--tools=Read,Grep,Glob,Bash,WebFetch,WebSearch,AskUserQuestion";
            try args.append(arena, if (reads_only) tools else tools ++ "," ++ writes);
        }
        if (reads_only) try args.append(arena, "--disallowedTools=" ++ writes);
        return args.items;
    }
};
