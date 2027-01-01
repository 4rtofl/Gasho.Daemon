// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon mcp` (mcp.rs): Gasho's MCP server, on stdio (JSON-RPC, one message a line). The sessions Gasho starts
//! are given it (session_args.zig), with the tools it serves named (`--tools`, Tools): visual_guide and visual_check for
//! the figures of a reply (visuals.zig), set_steps for the steps of a piece of work (steps.zig), the screen tools of the
//! Senjus (senju/tools.zig), g2_guide and g2_check for the interactive cards of a reply (check.zig, guide.zig), and the
//! orchestration tools (system/orchestration.zig). It reads nothing but its input and keeps nothing: an agent starts it,
//! and it ends with its input. The screen and orchestration tools alone reach out: each call goes to gasho-daemon over
//! its control socket (senju/tools.zig's callDaemon), which decides whether it may go.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const screen = @import("screen.zig");
const steps = @import("../session/steps.zig");
const orchestration = @import("../system/orchestration.zig");
const senju = @import("senju.zig");
const visuals = @import("visuals.zig");
const g2_check = @import("check.zig");
const g2_guide = @import("guide.zig");
const daemon_version = @import("embed").daemon_version;

/// The server's name: the agents call its tools mcp__gasho__visual_guide and so on (Claude Code).
pub const SERVER_NAME = "gasho";
/// The word after the program that starts it.
pub const COMMAND = "mcp";
/// The option that names the tools it serves (Tools.words).
pub const TOOLS_OPTION = "--tools";
pub const VISUAL_GUIDE = visuals.VISUAL_GUIDE;
pub const VISUAL_CHECK = visuals.VISUAL_CHECK;
pub const SET_STEPS = "set_steps";

/// senju/tools.rs.
pub const KEY_ENV = senju.tools.KEY_ENV;
pub const SOCKET_ENV = senju.tools.SOCKET_ENV;
pub const TOOL_TIMEOUT_S: i64 = senju.tools.TOOL_TIMEOUT.toSeconds();
pub const SCREEN_NAMES = senju.tools.NAMES;
/// g2.rs.
pub const G2_GUIDE = "g2_guide";
pub const G2_CHECK = "g2_check";
pub const G2_NAMES = [_][]const u8{ G2_GUIDE, G2_CHECK };
/// orchestration.rs.
pub const ORCHESTRATION_NAMES = orchestration.NAMES;
pub const ORCHESTRATION_MAX_WAIT_SECONDS: i64 = 100;

pub const VISUALS_RULE_TEXT = visuals.RULE_TEXT;
pub const TABLE_RULE_TEXT = visuals.TABLE_RULE_TEXT;
pub const SCREEN_RULE_TEXT = senju.tools.RULE_TEXT;
pub const G2_RULE_TEXT = "返答で、利用者が値を動かす・選ぶ・印を付けると早く済むとき、または形・位置・動き・仕組みを、絵・立体・音で見せると伝わるときは、G2RUSL の動くカードを、1 つの返答に 1 枚だけ置ける。1 文で足りるとき、数の比較や推移を見せるだけのとき（gasho-ui の図）、飾りには使わない。置く前に、必ず次の順に行う。(1) ToolSearch の道具があり、MCP の g2_guide と g2_check がまだ読み込まれていなければ、ToolSearch で 2 つを読み込む。(2) g2_guide を呼び、書き方を読む（この会話で読んでいれば、もう読まない）。(3) G2RUSL の文を書き、g2_check に通す。誤りが返ったら、示された行と桁を直して、もう一度通す。(4) g2_check が返した札の行（[g2:…]）だけを、返答の中の 1 行に、そのまま置く。文そのものは返答に書かない。g2_check を通していない札や、ほかの会話の札は、カードにならない。結論は、カードの外の文に先に書く。";
pub const ORCHESTRATION_RULE_TEXT = "\n\n# オーケストレーション：作業に取りかかる前に必ずすること\n\n作業を頼まれたら、調査や実装に取りかかる前に、必ず次の 3 つをする。依頼の文に、ほかのエージェントやモデルに任せることの指定が無くても、省かない。\n\n1. orchestration_roster（Gasho の MCP の道具）を呼び、いま使える役割とモデルを見る。\n2. 作業のどこを、どの役割・モデルに任せるかを、利用者に短く示す。\n3. 任せないなら、任せない理由を、利用者に短く書く。\n\n示したら、返事を待たずに進めてよい。自分ですぐ終わる小さな作業は、任せない判断でよい（そのときも、理由を書く）。ほかのエージェントから作業を任された Subagent は、この 3 つをせず、任された作業だけをする。\n\n## 任せ方\n\nこのセッションは、作業の一部を、この working server で使えるほかのエージェントやモデルに並列で任せられる（MCP の orchestration_roster・orchestration_delegate・orchestration_collect）。互いに独立した作業が 2 つ以上あるときや、別のモデルの目で設計やレビューを確かめたいときに使い、自分ですぐ終わる作業は任せない。どれに任せるかは、orchestration_roster の役割・モデル・特徴・Effort を見て選ぶ。役割の effort が recommended なら、ふだんは orchestration_delegate に effort を渡さず、役割の recommended の段階で起動する。難しい作業のときだけ、recommended の hard の段階を渡す。recommended の無い役割では、作業の難しさに合わせて effort を渡す。段階が固定されていれば、利用者の設定なので、渡さなくてよい。実装を伴う作業は、コード調査 → 設計 → 設計レビュー → 実装 → コードレビュー の順に任せる。前の段階の結果（調べたこと、設計、レビューの指摘、実装のブランチ名など）は、次の指示文に入れる。小さな作業を任せるときは、要らない段階を省いてよい（取りかかる前の 3 つは省かない）。この名前の役割が orchestration_roster に無ければ、ある役割で進める。orchestration_delegate には、並列に進められる作業をまとめて 1 回で渡す。調べもの・設計・レビューのようにファイルを変えない作業は isolation を read にする（worktree を作らず、このセッションと同じフォルダーで動く）。ファイルを変える作業は worktree にする（作業ごとに worktree とブランチができる。今のコミットから始まり、コミットしていない変更は入らない。あれば、orchestration_delegate の結果の warning と notIncluded に出る。その作業に要る変更なら、includeUncommitted を true にして任せ直すか、先にコミットする）。別のリポジトリの作業は、folder にそのフォルダーの絶対パスを渡して、そこで動かす（渡せるセッションは道具の説明にある）。任された側はこの会話を知らないので、指示文には、目的・見るファイル・守ること・返してほしい答えを書く。結果は orchestration_collect で受け取り、作業中のものが残っていたらもう一度呼ぶ。先に終わった結果から次に進めるときは、waitFor を any にして待ち、受け取ったら、残りの子の ID だけを sessions に渡して呼び直す。長い返答は途中が省かれるので、replyCut にある呼び方で続きを読む。確認待ちのものは、利用者が Gasho の画面で答えるまで進まないので、利用者にそう伝える。worktree の変更は、差分を確かめてから自分で取り込む。includeUncommitted で任せたもの（orchestration_delegate の結果に base がある）は、ブランチをマージしない（持ち込んだ変更が、任せた元のリポジトリに残る同じ変更とぶつかる）。子の worktree（結果の folder）で git add -A をしてから、任せた元のリポジトリ（folder で別のリポジトリを渡したなら、そのリポジトリ）のいちばん上のフォルダーで git -C <子の worktree> diff --cached --binary <base> | git apply を実行し、base からの差分だけを当てる。コミットに利用者の確認が要る設定で動いたものは、変更をコミットせずに worktree に残す（changes の uncommitted に出る）。残った変更はブランチに入っていないので、orchestration_delegate が返した folder で差分と新しいファイルを見て、任せた元のリポジトリに写すか、そこでコミットしてからブランチを取り込む。この道具で任せられる作業には、worktree を自分で作ることも gasho-daemon session launch も使わない。\n\n## 直したあとと、終わったあと\n\nコードレビューの重大な指摘（High など）を直したら、直した差分だけを、もう一度コードレビューに任せてから完了とする。指示文には、元の指摘と、直した差分の見方（ブランチ名や、直す前のコミットなど）を入れる。軽い指摘だけなら、再レビューを省いてよい。\n\n結果をすべて受け取り、取り込みを終えたら、取り込んだもの・取り込んでいないものと、残っている worktree・ブランチ・子のセッションを利用者に示し、片付けるかを聞く。返事があるまで片付けない。取り込んでいない変更のあるものは、そう伝えて残す。片付けるときは、orchestration_delegate の結果の値を使い、worktree の子は gasho-daemon worktree remove <folder>（中のセッションも終わり、ブランチは残る）、read の子は gasho-daemon session remove <session> を実行する。コミットしていない変更や、リモートに無いコミットのある worktree は、断られて消えない。すべて取り込んだと確かめたものだけ、--force を付ける（コミットしていない変更も消えるので、聞くときにそう伝える）。このセッションが Codex なら、自分では実行せず、コマンドを示して利用者に頼む。";

/// The tools a session is given (Tools of mcp.rs).
pub const Tools = struct {
    visuals: bool = false,
    steps: bool = false,
    /// The screen tools: decided at each start, not saved.
    screen: bool = false,
    /// The tables of a reply.
    table: bool = false,
    /// The interactive cards of a reply.
    g2rusl: bool = false,
    /// Started without the screen tools: it is never given them.
    no_screen: bool = false,
    /// The orchestration tools.
    orchestration: bool = false,

    /// The figures' and the steps' tools: what the sessions started now are given, besides the screen tools.
    pub const ALL: Tools = .{ .visuals = true, .steps = true };

    pub fn eql(a: Tools, b: Tools) bool {
        return std.meta.eql(a, b);
    }

    /// Whether there is any: a session given none is not given the server.
    pub fn any(self: Tools) bool {
        return self.visuals or self.steps or self.screen or self.g2rusl or self.orchestration;
    }

    /// Whether gasho-daemon answers some of them: the server is then given a key that names its session.
    pub fn needsKey(self: Tools) bool {
        return self.screen or self.orchestration;
    }

    /// The same, with what the start of a session asks for. `o` has `no_screen`, `tables`, `g2rusl` and
    /// `orchestration` (StartOptions of mcp.rs).
    pub fn asked(self: Tools, o: anytype) Tools {
        var t = self;
        t.screen = self.screen and !o.no_screen;
        t.no_screen = o.no_screen;
        t.table = o.tables and self.visuals;
        t.g2rusl = o.g2rusl and self.any();
        t.orchestration = o.orchestration;
        return t;
    }

    /// The same, never with the screen tools (`--no-screen`).
    pub fn withoutScreen(self: Tools) Tools {
        var t = self;
        t.screen = false;
        t.no_screen = true;
        return t;
    }

    /// The tools of a session that starts again with these, when a session started now would be given `now`.
    pub fn again(self: Tools, now: Tools) Tools {
        var t = now;
        t.screen = now.screen and !self.no_screen;
        t.no_screen = self.no_screen;
        t.table = self.table;
        t.g2rusl = self.g2rusl;
        t.orchestration = self.orchestration;
        return t;
    }

    /// The words of `--tools` ("visuals,steps"; "table" with the figures' alone).
    pub fn words(self: Tools, arena: Allocator) Allocator.Error![]const u8 {
        var w: std.ArrayList([]const u8) = .empty;
        if (self.visuals) try w.append(arena, "visuals");
        if (self.steps) try w.append(arena, "steps");
        if (self.screen) try w.append(arena, "screen");
        if (self.visuals and self.table) try w.append(arena, "table");
        if (self.g2rusl) try w.append(arena, "g2rusl");
        if (self.orchestration) try w.append(arena, "orchestration");
        return std.mem.join(arena, ",", w.items);
    }

    /// The tools that `gasho-daemon mcp` is started with: those `--tools` names (a word it does not know is left out),
    /// and without the option the figures' alone.
    pub fn ofArgs(args: []const []const u8) Tools {
        var named: ?[]const u8 = null;
        var i: usize = 0;
        while (i < args.len) : (i += 1) {
            const a = args[i];
            if (std.mem.startsWith(u8, a, "--tools=")) {
                named = a["--tools=".len..];
            } else if (std.mem.eql(u8, a, TOOLS_OPTION)) {
                i += 1;
                named = if (i < args.len) args[i] else "";
            }
        }
        const list = named orelse return .{ .visuals = true };
        const has = struct {
            fn f(l: []const u8, name: []const u8) bool {
                var it = std.mem.splitScalar(u8, l, ',');
                while (it.next()) |x| if (std.mem.eql(u8, std.mem.trim(u8, x, " \t\r\n"), name)) return true;
                return false;
            }
        }.f;
        return .{
            .visuals = has(list, "visuals"),
            .steps = has(list, "steps"),
            .screen = has(list, "screen"),
            .table = has(list, "table"),
            .g2rusl = has(list, "g2rusl"),
            .orchestration = has(list, "orchestration"),
        };
    }

    /// The names of its tools on the server.
    fn names(self: Tools, arena: Allocator) Allocator.Error![]const []const u8 {
        var n: std.ArrayList([]const u8) = .empty;
        if (self.visuals) try n.appendSlice(arena, &.{ VISUAL_GUIDE, VISUAL_CHECK });
        if (self.steps) try n.append(arena, SET_STEPS);
        if (self.screen) try n.appendSlice(arena, &SCREEN_NAMES);
        if (self.g2rusl) try n.appendSlice(arena, &G2_NAMES);
        if (self.orchestration) try n.appendSlice(arena, &ORCHESTRATION_NAMES);
        return n.items;
    }

    /// The names Claude Code gives its tools (mcp__<server>__<tool>): allowed without asking.
    pub fn claudeToolNames(self: Tools, arena: Allocator) Allocator.Error![]const []const u8 {
        const list = try self.names(arena);
        const out = try arena.alloc([]const u8, list.len);
        for (list, out) |t, *o| o.* = try std.fmt.allocPrint(arena, "mcp__{s}__{s}", .{ SERVER_NAME, t });
        return out;
    }

    /// The paragraphs of the rule on its tools.
    pub fn rule(self: Tools, arena: Allocator) Allocator.Error![]const u8 {
        var r: std.ArrayList(u8) = .empty;
        if (self.visuals) {
            try r.appendSlice(arena, VISUALS_RULE_TEXT);
            if (self.table) try r.appendSlice(arena, TABLE_RULE_TEXT);
        }
        if (self.steps) try r.appendSlice(arena, steps.RULE_TEXT);
        if (self.screen) try r.appendSlice(arena, SCREEN_RULE_TEXT);
        if (self.g2rusl) try r.appendSlice(arena, G2_RULE_TEXT);
        if (self.orchestration) try r.appendSlice(arena, ORCHESTRATION_RULE_TEXT);
        return r.items;
    }

    /// As it is saved in managed.json (serde: what is false is left out; `screen` is not saved).
    pub fn toJson(self: Tools, arena: Allocator) Allocator.Error!json.Value {
        var v = json.empty_object;
        const fields = [_]struct { []const u8, bool }{
            .{ "visuals", self.visuals },    .{ "steps", self.steps },
            .{ "tables", self.table },       .{ "g2rusl", self.g2rusl },
            .{ "noScreen", self.no_screen }, .{ "orchestration", self.orchestration },
        };
        for (fields) |f| if (f[1]) try json.put(arena, &v, f[0], .{ .bool = true });
        return v;
    }

    /// The saved form read back; null when it is not an object of booleans.
    pub fn fromJson(v: json.Value) ?Tools {
        if (v != .object) return null;
        var t: Tools = .{};
        const fields = [_]struct { []const u8, *bool }{
            .{ "visuals", &t.visuals },    .{ "steps", &t.steps },
            .{ "tables", &t.table },       .{ "g2rusl", &t.g2rusl },
            .{ "noScreen", &t.no_screen }, .{ "orchestration", &t.orchestration },
        };
        for (fields) |f| if (v.get(f[0])) |x| switch (x) {
            .bool => |b| f[1].* = b,
            else => return null,
        };
        return t;
    }
};

// ---- the server -------------------------------------------------------------------------------------------------------

/// The versions of MCP this server speaks, the newest first: it answers in the one the client asks for, else the
/// newest.
const PROTOCOL_VERSIONS = [_][]const u8{ "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05" };

/// g2_guide and g2_check, as tools/list says them (mcp.rs's g2_tools, taken from the Rust binary).
const G2_TOOLS_TEXT =
    \\[{"name":"g2_guide","title":"動くカードの書き方を読む","description":"返答に置く G2RUSL の動くカード（利用者が値を動かす・選ぶ・印を付ける部品、絵・立体・音）の書き方の全文を返す。宣言と式、部品と属性の一覧、関数、上限、決まり、例。1 つの会話で 1 度読めばよい。","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"g2_check","title":"動くカードの文を検査する","description":"G2RUSL の文を検査し、誤り（置けない）と警告（置けるが勧めない）を、行と桁・直し方つきで返す。誤りが無ければ、返答に置く札の行（[g2:…]）と、カードを出せない画面に出る文を返す。返答には、札の行だけをそのまま置く。","inputSchema":{"type":"object","properties":{"source":{"type":"string","description":"G2RUSL の文の全体。宣言（data・state・let・live）のあとに、部品を 1 つ"}},"required":["source"]},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]
;

const CallError = error{ OutOfMemory, Canceled };

/// The tools it serves, as tools/list says them.
fn toolList(arena: Allocator, on: Tools) Allocator.Error!json.Value {
    var list: json.Array = .empty;
    if (on.visuals) try list.appendSlice(arena, try visuals.tools(arena));
    if (on.steps) try list.append(arena, try steps.tool(arena, SET_STEPS));
    if (on.screen) try list.appendSlice(arena, try senju.tools.list(arena));
    if (on.g2rusl) {
        const g2 = json.parse(arena, G2_TOOLS_TEXT) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => unreachable,
        };
        try list.appendSlice(arena, g2.array.items);
    }
    if (on.orchestration) try list.appendSlice(arena, try orchestration.list(arena));
    return .{ .array = list };
}

fn textResult(arena: Allocator, text: []const u8, is_error: bool) Allocator.Error!json.Value {
    return senju.tools.textAnswer(arena, text, is_error);
}

/// An error of JSON-RPC that a method answers.
const Refused = struct { code: i64, message: []const u8 };
const Outcome = union(enum) { result: json.Value, refused: Refused };

fn call(arena: Allocator, io: Io, on: Tools, params: json.Value) CallError!Outcome {
    const name = json.Value.asString(params.get("name")) orelse "";
    const args = params.get("arguments") orelse json.empty_object;
    const served = for (try on.names(arena)) |n| {
        if (std.mem.eql(u8, n, name)) break true;
    } else false;
    if (!served) return unknownTool(arena, name);
    if (std.mem.eql(u8, name, SET_STEPS)) {
        const a = try steps.answer(arena, args);
        return .{ .result = try textResult(arena, a.text, a.is_error) };
    }
    if (std.mem.eql(u8, name, VISUAL_GUIDE)) {
        const about = json.Value.asString(args.get("about"));
        return .{ .result = try textResult(arena, try visuals.guide(arena, about, on.table), false) };
    }
    if (std.mem.eql(u8, name, VISUAL_CHECK)) {
        const block = json.Value.asString(args.get("block")) orelse
            return .{ .result = try textResult(arena, "block に、ブロックの中身の JSON を文字列で渡します。", true) };
        return .{ .result = try visuals.check.checkAnswer(arena, block, on.table) };
    }
    if (std.mem.eql(u8, name, G2_GUIDE)) return .{ .result = try textResult(arena, try g2_guide.guide(arena), false) };
    if (std.mem.eql(u8, name, G2_CHECK)) {
        const source = json.Value.asString(args.get("source")) orelse
            return .{ .result = try textResult(arena, "source に、G2RUSL の文の全体を文字列で渡します。", true) };
        const got = try g2_check.answer(arena, source);
        var answer = try textResult(arena, got.text, false);
        try json.put(arena, &answer, "structuredContent", got.told);
        return .{ .result = answer };
    }
    for (SCREEN_NAMES) |n| if (std.mem.eql(u8, n, name)) {
        return .{ .result = try senju.tools.callDaemon(arena, io, senju.tools.CALL_OP, name, args, .ofProcess()) };
    };
    for (ORCHESTRATION_NAMES) |n| if (std.mem.eql(u8, n, name)) {
        return .{ .result = try senju.tools.callDaemon(arena, io, orchestration.CALL_OP, name, args, .ofProcess()) };
    };
    return unknownTool(arena, name);
}

fn unknownTool(arena: Allocator, name: []const u8) Allocator.Error!Outcome {
    return .{ .refused = .{ .code = -32602, .message = try std.fmt.allocPrint(arena, "Unknown tool: {s}", .{name}) } };
}

fn errorMessage(arena: Allocator, id: json.Value, code: i64, message: []const u8) Allocator.Error!json.Value {
    return json.from(arena, .{ .jsonrpc = @as([]const u8, "2.0"), .id = id, .@"error" = .{ .code = code, .message = message } });
}

/// The answer to one message, from a server with the tools `on`: null for a notification, and for an answer to a
/// request of ours (none is sent). In `arena`.
pub fn handle(arena: Allocator, io: Io, on: Tools, msg: json.Value) CallError!?json.Value {
    if (msg != .object) return try errorMessage(arena, .null, -32600, "Invalid Request");
    const id = msg.get("id") orelse return null;
    const method = json.Value.asString(msg.get("method")) orelse {
        // An answer (result or error) has no method; a request without one is not valid.
        if (msg.get("result") != null or msg.get("error") != null) return null;
        return try errorMessage(arena, id, -32600, "Invalid Request");
    };
    const params = msg.get("params") orelse .null;
    const outcome: Outcome = if (std.mem.eql(u8, method, "initialize")) blk: {
        const asked = json.Value.asString(params.get("protocolVersion"));
        const version = if (asked) |v| for (PROTOCOL_VERSIONS) |known| {
            if (std.mem.eql(u8, known, v)) break v;
        } else PROTOCOL_VERSIONS[0] else PROTOCOL_VERSIONS[0];
        break :blk .{ .result = try json.from(arena, .{
            .protocolVersion = version,
            .capabilities = .{ .tools = json.empty_object },
            .serverInfo = .{ .name = @as([]const u8, SERVER_NAME), .title = @as([]const u8, "Gasho"), .version = @as([]const u8, daemon_version) },
            .instructions = try on.rule(arena),
        }) };
    } else if (std.mem.eql(u8, method, "ping"))
        .{ .result = json.empty_object }
    else if (std.mem.eql(u8, method, "tools/list"))
        .{ .result = try json.from(arena, .{ .tools = try toolList(arena, on) }) }
    else if (std.mem.eql(u8, method, "tools/call"))
        try call(arena, io, on, params)
    else
        .{ .refused = .{ .code = -32601, .message = try std.fmt.allocPrint(arena, "Method not found: {s}", .{method}) } };
    return switch (outcome) {
        .result => |r| try json.from(arena, .{ .jsonrpc = @as([]const u8, "2.0"), .id = id, .result = r }),
        .refused => |e| try errorMessage(arena, id, e.code, e.message),
    };
}

/// The answer to a line of input: a message, or a batch of them. In `arena`.
pub fn answerLine(arena: Allocator, io: Io, on: Tools, raw: []const u8) CallError!?json.Value {
    const line = screen.trimWhite(raw);
    if (line.len == 0) return null;
    const msg = json.parse(arena, line) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return try errorMessage(arena, .null, -32700, "Parse error"),
    };
    if (msg == .array) {
        var answers: json.Array = .empty;
        for (msg.array.items) |m| if (try handle(arena, io, on, m)) |a| try answers.append(arena, a);
        if (answers.items.len == 0) return null;
        return .{ .array = answers };
    }
    return handle(arena, io, on, msg);
}

/// Serves the tools `on` on `input` until it ends, answering on `output`. error.InvalidUtf8: a line is not UTF-8.
pub fn serve(gpa: Allocator, io: Io, on: Tools, input: *Io.Reader, output: *Io.Writer) !void {
    var line: Io.Writer.Allocating = .init(gpa);
    defer line.deinit();
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    while (true) {
        line.clearRetainingCapacity();
        _ = try input.streamDelimiterEnding(&line.writer, '\n');
        const ended = input.bufferedLen() == 0;
        if (ended and line.written().len == 0) return;
        if (!ended) input.toss(1);
        if (!std.unicode.utf8ValidateSlice(line.written())) return error.InvalidUtf8;
        _ = arena_state.reset(.retain_capacity);
        const arena = arena_state.allocator();
        if (try answerLine(arena, io, on, line.written())) |a| {
            try output.writeAll(try json.stringifyAlloc(arena, a));
            try output.writeByte('\n');
            try output.flush();
        }
        if (ended) return;
    }
}

/// `gasho-daemon mcp [--tools visuals,steps,screen,table,g2rusl,orchestration]`. The exit code.
pub fn main(gpa: Allocator, io: Io, args: []const []const u8) u8 {
    var in_buf: [64 * 1024]u8 = undefined;
    var out_buf: [64 * 1024]u8 = undefined;
    var in = Io.File.stdin().readerStreaming(io, &in_buf);
    var out = Io.File.stdout().writerStreaming(io, &out_buf);
    serve(gpa, io, .ofArgs(args), &in.interface, &out.interface) catch |e| {
        const why = switch (e) {
            error.InvalidUtf8 => "stream did not contain valid UTF-8",
            error.ReadFailed => @errorName(in.err orelse e),
            error.WriteFailed => @errorName(out.err orelse e),
            else => @errorName(e),
        };
        var err_buf: [512]u8 = undefined;
        var err = Io.File.stderr().writerStreaming(io, &err_buf);
        err.interface.print("gasho-daemon mcp: {s}\n", .{why}) catch {};
        err.interface.flush() catch {};
        return 1;
    };
    return 0;
}
