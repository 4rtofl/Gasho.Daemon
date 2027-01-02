// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The orchestration tools of Gasho's MCP server (`gasho-daemon mcp --tools …,orchestration`; 4rtofl/Gasho.Epic#1735),
// with which a session gives parts of its work to other agents and models: how they are listed, what their calls take,
// and the rule on them. A call goes to gasho-daemon over the control socket (op orchestration.call), naming its session
// by the key it was started with, as a screen tool's does (senju/tools.rs); gasho-daemon answers it
// (daemon/orchestration.rs). Only a session whose start asked for them (session.launch's `orchestration`), or an input
// to it since (session.input's; 4rtofl/Gasho.Daemon#585), has them.
use gasho_protocol::AgentKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod access;
pub mod handoff;
pub mod limits;
pub mod profiles;

/// The control socket's op that calls an orchestration tool.
pub const CALL_OP: &str = "orchestration.call";

pub const ROSTER: &str = "orchestration_roster";
pub const DELEGATE: &str = "orchestration_delegate";
pub const COLLECT: &str = "orchestration_collect";
pub const NAMES: [&str; 3] = [ROSTER, DELEGATE, COLLECT];

/// How many subtasks one call of orchestration_delegate starts at most.
pub const MAX_TASKS: usize = 8;

/// How much of an answer of orchestration_delegate or orchestration_collect the screens are given, in UTF-16 units: they
/// read in it which sessions were started there and why the others were not, or how each goes, so all of it, with room
/// for the paths, the reasons and the replies.
pub const MAX_ANSWER_SHOWN: usize = MAX_TASKS * 4000;

/// Whether `name` is orchestration_delegate or orchestration_collect, as the agents' conversations name them: agy in the
/// second way.
pub fn is_on_subtasks(name: &str) -> bool {
    name.strip_prefix("mcp__gasho__")
        .or_else(|| name.strip_prefix("mcp_gasho_"))
        .is_some_and(|tool| matches!(tool, DELEGATE | COLLECT))
}

/// How long orchestration_collect waits at most, and by default (seconds). Below the shortest wait of the agents for a
/// tool: Claude Code moves a call on to the background after 2 minutes, agy gives one up after 3, and Codex is given
/// senju::tools::TOOL_TIMEOUT.
pub const MAX_WAIT_SECONDS: u64 = 100;
/// The same in Codex over codex-acp, which gives a tool up after Codex's default, 60 seconds.
pub const SHORT_WAIT_SECONDS: u64 = 45;

/// The section of the rule on the orchestration tools, the last of it. What a session does before it takes up work comes
/// first: told only that it may give work on, one did it all alone without a thought of it (4rtofl/Gasho.Epic#1928).
/// The subagents of its own agent can read this too (Claude Code gives them the MCP server's instructions).
pub const RULE_TEXT: &str = "\n\n\
# オーケストレーション：作業に取りかかる前に必ずすること\n\n\
作業を頼まれたら、調査や実装に取りかかる前に、必ず次の 3 つをする。依頼の文に、ほかのエージェントやモデルに任せることの指定が無くても、省かない。\n\n\
1. orchestration_roster（Gasho の MCP の道具）を呼び、いま使える役割とモデルを見る。\n\
2. 作業のどこを、どの役割・モデルに任せるかを、利用者に短く示す。\n\
3. 任せないなら、任せない理由を、利用者に短く書く。\n\n\
示したら、返事を待たずに進めてよい。自分ですぐ終わる小さな作業は、任せない判断でよい（そのときも、理由を書く）。ほかのエージェントから作業を任された Subagent は、この 3 つをせず、任された作業だけをする。\n\n\
## 任せ方\n\n\
このセッションは、作業の一部を、この working server で使えるほかのエージェントやモデルに並列で任せられる（MCP の orchestration_roster・orchestration_delegate・orchestration_collect）。互いに独立した作業が 2 つ以上あるときや、別のモデルの目で設計やレビューを確かめたいときに使い、自分ですぐ終わる作業は任せない。どれに任せるかは、orchestration_roster の役割・モデル・特徴・Effort を見て選ぶ。役割の effort が recommended なら、ふだんは orchestration_delegate に effort を渡さず、役割の recommended の段階で起動する。難しい作業のときだけ、recommended の hard の段階を渡す。recommended の無い役割では、作業の難しさに合わせて effort を渡す。段階が固定されていれば、そちらが優先されるので、渡さなくてよい。実装を伴う作業は、コード調査 → 設計 → 設計レビュー → 実装 → コードレビュー の順に任せる。前の段階の結果（調べたこと、設計、レビューの指摘、実装のブランチ名など）は、次の指示文に入れる。小さな作業を任せるときは、要らない段階を省いてよい（取りかかる前の 3 つは省かない）。この名前の役割が orchestration_roster に無ければ、ある役割で進める。orchestration_delegate には、並列に進められる作業をまとめて 1 回で渡す。調べもの・設計・レビューのようにファイルを変えない作業は isolation を read にする（worktree を作らず、このセッションと同じフォルダーで動く）。ファイルを変える作業は worktree にする（作業ごとに worktree とブランチができる。今のコミットから始まり、コミットしていない変更は入らない。あれば、orchestration_delegate の結果の warning と notIncluded に出る。その作業に要る変更なら、includeUncommitted を true にして任せ直すか、先にコミットする）。別のリポジトリの作業は、folder にそのフォルダーの絶対パスを渡して、そこで動かす（渡せるセッションは道具の説明にある）。任された側はこの会話を知らないので、指示文には、目的・見るファイル・守ること・返してほしい答えを書く。結果は orchestration_collect で受け取り、作業中のものが残っていたらもう一度呼ぶ。先に終わった結果から次に進めるときは、waitFor を any にして待ち、受け取ったら、残りの子の ID だけを sessions に渡して呼び直す。長い返答は途中が省かれるので、replyCut にある呼び方で続きを読む。確認待ちのものは、利用者が Gasho の画面で答えるまで進まないので、利用者にそう伝える。folder が利用者のまだ信頼していないフォルダーのとき、Claude Code の子は、利用者が画面で信頼すると答えるまで起動せずに確認待ちになる。答えの前に任せ直さず、断られたら、どう進めるかを利用者に聞く。worktree の変更は、差分を確かめてから自分で取り込む。includeUncommitted で任せたもの（orchestration_delegate の結果に base がある）は、ブランチをマージしない（持ち込んだ変更が、任せた元のリポジトリに残る同じ変更とぶつかる）。子の worktree（結果の folder）で git add -A をしてから、任せた元のリポジトリ（folder で別のリポジトリを渡したなら、そのリポジトリ）のいちばん上のフォルダーで git -C <子の worktree> diff --cached --binary <base> | git apply を実行し、base からの差分だけを当てる。コミットに利用者の確認が要る設定で動いたものは、変更をコミットせずに worktree に残す（changes の uncommitted に出る）。残った変更はブランチに入っていないので、orchestration_delegate が返した folder で差分と新しいファイルを見て、任せた元のリポジトリに写すか、そこでコミットしてからブランチを取り込む。この道具で任せられる作業には、worktree を自分で作ることも gasho-daemon session launch も使わない。\n\n\
## 直したあとと、終わったあと\n\n\
コードレビューの指摘は、実装した子のセッションに `gasho-daemon session send <session>` で送り返して直させる（数行で済むもの、自分で実装したもの、子がもう無いときは、自分で直してよい）。重大な指摘を直さないと決めたら、理由を利用者に示す。このセッションが Codex なら、送り返さず、自分で直すか、指摘と直す差分の見方を指示文に入れて新しい子に任せる。このセッションが Antigravity なら、`gasho-daemon session send` は、run_command に BypassSandbox: true を付けて実行する（サンドボックスの中からは gasho-daemon につながらない）。実行を断られたら、繰り返さず、自分で直すか、利用者に伝える。\n\n\
コードレビューの重大な指摘（High など）を直したら、直した差分だけを、もう一度コードレビューに任せてから完了とする。指示文には、元の指摘と、直した差分の見方（ブランチ名や、直す前のコミットなど）を入れる。軽い指摘だけなら、再レビューを省いてよい。\n\n\
結果をすべて受け取り、取り込みを終えたら、取り込んだもの・取り込んでいないものと、残っている worktree・ブランチ・子のセッションを利用者に示し、片付けるかを聞く。返事があるまで片付けない。取り込んでいない変更のあるものは、そう伝えて残す。片付けるときは、orchestration_delegate の結果の値を使い、worktree の子は gasho-daemon worktree remove <folder>（中のセッションも終わり、ブランチは残る）、read の子は gasho-daemon session remove <session> を実行する。コミットしていない変更や、リモートに無いコミットのある worktree は、断られて消えない。すべて取り込んだと確かめたものだけ、--force を付ける（コミットしていない変更も消えるので、聞くときにそう伝える）。このセッションが Codex なら、自分では実行せず、コマンドを示して利用者に頼む。";

/// What a session is told of its orchestration tools with its next message, once the person has switched them on in it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tell {
    /// It was started without them, and so without the rule.
    Rule,
    /// It has the rule, and they refused since.
    Again,
}

impl Tell {
    pub fn text(self) -> String {
        match self {
            Tell::Rule => format!(
                "利用者が、このセッションの途中でオーケストレーションをオンにしました。ここから先の作業では、次の規則に従ってください。{RULE_TEXT}"
            ),
            Tell::Again => "利用者が、このセッションのオーケストレーションをもう一度オンにしました。orchestration_* の道具をまた使えます。はじめに渡したオーケストレーションの規則に、また従ってください。".into(),
        }
    }
}

/// How the person has switched the orchestration tools of a session that has them.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Switched {
    /// Its calls are refused (OFF).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tell: Option<Tell>,
}

impl Switched {
    /// As it is right after a session started without the tools was given them.
    pub const GIVEN: Switched = Switched {
        off: false,
        tell: Some(Tell::Rule),
    };

    pub fn is_default(&self) -> bool {
        *self == Switched::default()
    }

    pub fn on(&mut self) {
        if std::mem::take(&mut self.off) {
            self.tell.get_or_insert(Tell::Again);
        }
    }

    pub fn off(&mut self) {
        self.off = true;
        // Not told yet: nothing to take back. The rule is still to be told, once they are on.
        if self.tell == Some(Tell::Again) {
            self.tell = None;
        }
    }

    pub fn set(&mut self, on: bool) {
        if on { self.on() } else { self.off() }
    }

    /// What is to be told with the next message.
    pub fn due(&self) -> Option<Tell> {
        self.tell.filter(|_| !self.off)
    }
}

/// Why an input's `orchestration: true` did not give its session the tools.
pub fn not_given(why: &str) -> String {
    format!("オーケストレーションをオンにできませんでした：{why}")
}

/// The answer to a call while the person has the tools switched off. It says who did and not to call again: a refusal
/// alone reads as a failure to try again on.
pub const OFF: &str = "利用者が、このセッションのオーケストレーションをオフにしました。orchestration_* の道具は、利用者がもう一度オンにするまで使えません。同じ呼び出しを繰り返さず、この作業は自分で進めてください。すでに任せた子のセッションは、そのまま動いています。";

/// How a subtask is kept apart from the session that gives it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Isolation {
    /// In the folder itself, for work that changes no file.
    Read,
    /// In a worktree of its own, on a branch of its own.
    Worktree,
}

/// A subtask, as orchestration_delegate takes it: for a role, or for an agent (and one of its models).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Task {
    pub prompt: String,
    pub isolation: Isolation,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub agent: Option<AgentKind>,
    #[serde(default)]
    pub model: Option<String>,
    /// An API connection of Claude Code's, by the id orchestration_roster gives.
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Where it works, or whose repository its worktree is of, instead of the folder of the session that gives it. Left
    /// out when there is none: an older gasho-daemon, which reads what was given too, does not know it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Its worktree starts with the uncommitted changes of the repository it is made of. Not written with what was
    /// given: the worktree is made by then, and an older gasho-daemon does not know it.
    #[serde(default, skip_serializing)]
    pub include_uncommitted: bool,
}

impl Task {
    /// The role whose candidates it can go to; none when it names the model it is for.
    pub fn by_role(&self) -> Option<&String> {
        self.role
            .as_ref()
            .filter(|_| self.model.is_none() && self.account.is_none())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delegate {
    pub tasks: Vec<Task>,
}

/// Which of the subtasks asked for orchestration_collect waits to end.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WaitFor {
    #[default]
    All,
    Any,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Collect {
    /// The subtasks to wait for (their session ids); all of the session's when absent.
    #[serde(default)]
    pub sessions: Option<Vec<String>>,
    #[serde(default)]
    pub wait_seconds: Option<u64>,
    #[serde(default)]
    pub wait_for: WaitFor,
    /// With one subtask in `sessions`: how many characters of its reply to pass over, to read on in one that was too
    /// long to be told whole.
    #[serde(default)]
    pub reply_from: Option<usize>,
}

/// The effort levels a subtask can ask for, lowest first: each is set as the nearest its model has.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The tools, as tools/list says them.
pub fn list() -> Vec<Value> {
    vec![
        json!({
            "name": ROSTER,
            "title": "任せられるエージェントとモデルを見る",
            "description": "この working server でいま使えるエージェントとモデルを、特徴・対応する Effort・向く役割とともに返す。役割ごとの候補（先頭から順に使う）と Effort の決め方も返す。役割の effort が recommended なら、effort を渡さない子は、役割の recommended.effort（推奨の段階）で起動する。recommended.hard があれば、難しい作業のときだけ、その段階を渡す。recommended の無い役割では、作業の難しさに合わせて effort を渡す。effort が段階（high など）なら、利用者が固定したもので、渡した effort より優先する。候補に effort があれば、その候補では役割のものより優先する。候補に limit があれば、その候補は利用枠が残り少ないか上限に達していて、いまは飛ばされる（limit は理由とリセットの時刻）。ログインしているのにモデルの一覧を読めなかったエージェントがあれば、理由とともに unread に入る。orchestration_delegate の前に呼ぶ。",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
        json!({
            "name": DELEGATE,
            "title": "サブタスクを並列に任せる",
            "description": format!("サブタスクを 1 つ以上（{MAX_TASKS} つまで）まとめて渡し、それぞれを別のセッションとして並列に起動する。終わりは待たずに、起動できたセッションの ID と、起動できなかったサブタスクの理由を返す。利用者がフォルダーを信頼するのを待つもの（waiting）は、まだ起動していないので、利用者に伝える。結果は orchestration_collect で受け取る。役割で任せた作業は、候補の利用枠が残り少ないか上限に達していれば、その候補を飛ばして次の候補で起動し、飛ばした候補と理由を rerouted に入れる。使える候補が無ければ起動せず、いちばん早くリセットされる候補とその時刻を返す。agent と model を渡した作業は、ほかのモデルに替えない（残り少なければ起動して limit に書き、上限に達していれば起動せずにリセットの時刻を返す）。"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_TASKS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "prompt": { "type": "string", "description": "指示文。任された側はこの会話を知らないので、目的・見るファイル・守ること・返してほしい答えを書く" },
                                "isolation": { "type": "string", "enum": ["read", "worktree"], "description": "read：同じフォルダーで動く。ファイルを変えない作業に。worktree：今のコミットから新しい worktree とブランチを作り、その中で動く。ファイルを変える作業に。コミットしていない変更は入らないので、あれば、結果の warning で知らせ、notIncluded に一覧を入れる。コミットに利用者の確認が要る設定では、変更をコミットせずに worktree に残す" },
                                "name": { "type": "string", "description": "サブタスクの短い名前。画面のセッションの名前と、worktree とブランチの名前になる" },
                                "role": { "type": "string", "description": "役割（orchestration_roster の role）。その役割の候補のうち、最初の使えるモデルで起動する。agent と model を渡すなら省ける" },
                                "agent": { "type": "string", "enum": ["claude", "codex", "antigravity", "qwen"], "description": "エージェントを選ぶとき" },
                                "model": { "type": "string", "description": "モデルを選ぶとき（orchestration_roster の model）。agent と一緒に渡す" },
                                "account": { "type": "string", "description": "orchestration_roster のモデルに account があるとき、その値" },
                                "effort": { "type": "string", "enum": EFFORTS, "description": "希望する Effort。役割に推奨の段階（orchestration_roster の recommended）があれば、ふだんは省き、難しい作業のときだけ hard の段階を渡す。推奨の段階が無い役割や、役割を渡さないときは、作業の難しさに合わせて選ぶ（軽い作業は低く、難しい作業は高く）。モデルに無い段階は、近い段階にする。省けば役割の推奨の段階、それも無ければモデルの既定（Claude Code の API 接続や、既定の分からないモデルでは、利用者が Claude Code に保存した段階）。役割か候補に固定された段階があれば、そちらで起動し、答えの fixedEffort に固定された段階が入る" },
                                "folder": { "type": "string", "description": "別のリポジトリ（またはフォルダー）の作業を任せるとき、そのフォルダーの絶対パス。read はそのフォルダーで、worktree はそのリポジトリに作る worktree で動く。省けば、このセッションのフォルダー。渡せるのは、フォルダーの外も利用者に聞かずに触れるセッション（Claude Code の auto・bypassPermissions、Codex の danger-full-access、および git リポジトリの中（.git などの保護された場所を除く）なら agy 1.6.7 以上の Antigravity の auto（strict や ask・deny の規則が無いとき））だけで、ほかは起動せずに理由を返す。設定が変わらない限り、渡し直しても同じ。利用者がまだ信頼していないフォルダーでは、Claude Code の子は確認待ち（waiting）になり、利用者が Gasho の画面で信頼すると答えてから起動する（確認を出せる画面がつながっていなければ、起動せずに理由を返す）。引数で信頼を渡すことはできず、任せ直しても変わらない。Antigravity の子には任せられない" },
                                "includeUncommitted": { "type": "boolean", "description": "true：コミットしていない変更を含めて worktree を作る。isolation が worktree のときだけ渡せる。変更・削除したファイルと、追跡していないファイル（ignore したものは除く）を 1 つのコミットにして、そこから始める。元のフォルダーのファイル・index・ブランチ・stash は変わらない。サブモジュールの中の変更は入らず、結果の notIncluded に出る。結果の base がそのコミット。取り込むときは、ブランチをマージせず、base からの差分だけを、任せた元のリポジトリ（folder を渡したなら、そのリポジトリ）に当てる。省けば、今のコミットから始める" }
                            },
                            "required": ["prompt", "isolation"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["tasks"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true }
        }),
        json!({
            "name": COLLECT,
            "title": "任せたサブタスクの結果を受け取る",
            "description": format!("任せたサブタスクが終わるのを待ち、それぞれの状態（完了・作業中・確認待ち・失敗）と最後の返答を返す。返答が長いと、先頭と末尾だけを返し、省いた続きを読む呼び方を replyCut に書く。失敗（failed）に reply が付くことがある。ターンが途中で中断したときの、途中までの返答で、作業は終わっていない。worktree のものには、ブランチと変更の要約（コミット、差分、コミットせずに残した変更）も付く。利用者がフォルダーを信頼するのを待つものは、session の無い確認待ちとして返り、断られると失敗として 1 回だけ返る。すべて終わるか、どれかが確認待ちになるか、待つ時間（長くて {MAX_WAIT_SECONDS} 秒）が過ぎると返る。作業中のものが残っていたら、もう一度呼ぶ。waitFor を any にすると、どれか 1 つが終わったときにも返る。先に終わった結果から次に進めるときに使う。続きを待つときは、受け取った子を外し、残りの子の ID だけを sessions に渡して呼び直す（終わった子が入っていると、待たずに返る）。役割で任せた作業が途中で利用枠の上限に達すると、次の候補が新しいセッションで続きをする（worktree は同じもの）。そのときは続けているほうだけを返し、替えた理由が rerouted に入る。"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "sessions": { "type": "array", "items": { "type": "string" }, "description": "待つサブタスクのセッションの ID。省けば、このセッションが任せたものすべて" },
                    "waitSeconds": { "type": "integer", "minimum": 0, "maximum": MAX_WAIT_SECONDS, "description": format!("待つ時間（秒）。省けば {MAX_WAIT_SECONDS}。0 なら待たずに今の状態を返す") },
                    "waitFor": { "type": "string", "enum": ["all", "any"], "description": "all：すべてが終わるまで待つ（省いたとき）。any：どれか 1 つが終わるまで待つ" },
                    "replyFrom": { "type": "integer", "minimum": 0, "description": "長くて省かれた返答の続きを読むときに、返答のはじめから飛ばす文字数。replyCut にある値を、その子の ID を 1 つだけ sessions に入れて渡す。replyCut が付かなくなるまで続けると、全文がそろう" }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
    ]
}

#[cfg(test)]
pub(crate) mod tests;
